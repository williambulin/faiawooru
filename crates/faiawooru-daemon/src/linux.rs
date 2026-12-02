//! Linux backend (any distro with nftables; developed for CachyOS / Arch).
//!
//! Blocking: an nftables table `inet faiawooru` sends the first packet of every new outgoing TCP / UDP flow to
//! NFQUEUE 4747. The daemon finds the owning process (/proc/net/* → socket inode → /proc/<pid>/fd), decides
//! from the rules and the mode, and accepts or blocks it. Blocking either drops the packet (the app's connection
//! times out: the "stall" setting) or marks it and sends it round again, to a rule that rejects it at once
//! (TCP reset / ICMP admin-prohibited). The queue rule has `bypass`: when no daemon listens
//! (it crashed, it was killed) packets go through, and the table is deleted on a normal exit.
//!
//! Host names: DNS answers coming in (UDP source port 53) go through NFQUEUE 4748, are read and accepted.
//!
//! Traffic: once a second, sock_diag (the netlink interface behind `ss`) lists every TCP socket with its byte
//! counters; the differences go to the socket's process. UDP isn't counted per app.

use crate::engine::{Backend, Engine};
use faiawooru_api::*;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const QUEUE_CONNECT: u16 = 4747;
const QUEUE_DNS: u16 = 4748;
const TABLE: &str = "faiawooru";
/// Packets the daemon refused; the table's first rules reject them.
const REJECT_MARK: u32 = 0x4747;

pub fn start(engine: Arc<Engine>, dry_run: bool) -> Result<Box<dyn Backend>, String> {
    if dry_run {
        return Ok(Box::new(LinuxBackend {
            sockets: Arc::new(Sockets::default()),
            traffic: Mutex::new(TrafficState::default()),
            dry_run,
        }));
    }
    if unsafe { libc::geteuid() } != 0 {
        return Err("faiawooru-daemon needs to run as root on Linux".into());
    }
    let sockets = Arc::new(Sockets::default());
    install_table()?;

    let queue = {
        let (engine, sockets) = (engine.clone(), sockets.clone());
        let mut queue = open_queue(QUEUE_CONNECT, 128)?;
        std::thread::spawn(move || {
            loop {
                let mut message = match queue.recv() {
                    Ok(m) => m,
                    Err(e) => {
                        log!("NFQUEUE {QUEUE_CONNECT}: {e}");
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };
                let accept = decide(&engine, &sockets, message.get_payload());
                if accept {
                    message.set_verdict(nfq::Verdict::Accept);
                } else if engine.stall() {
                    message.set_verdict(nfq::Verdict::Drop);
                } else {
                    message.set_nfmark(REJECT_MARK);
                    message.set_verdict(nfq::Verdict::Repeat);
                }
                let _ = queue.verdict(message);
            }
        })
    };
    let _ = queue;
    {
        let engine = engine.clone();
        let mut queue = open_queue(QUEUE_DNS, 1500)?;
        std::thread::spawn(move || {
            loop {
                let Ok(mut message) = queue.recv() else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                if let Some(payload) = udp_payload(message.get_payload()) {
                    if let Some((name, addresses)) = crate::dns::parse_response(payload) {
                        engine.dns(&name, addresses);
                    }
                }
                message.set_verdict(nfq::Verdict::Accept);
                let _ = queue.verdict(message);
            }
        });
    }
    Ok(Box::new(LinuxBackend { sockets, traffic: Mutex::new(TrafficState::default()), dry_run }))
}

fn nft(script: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not run nft (is nftables installed?): {e}"))?;
    child.stdin.take().unwrap().write_all(script.as_bytes()).map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).trim().to_string()) }
}

fn install_table() -> Result<(), String> {
    let _ = remove_table();
    let ruleset = |queue: &dyn Fn(u16) -> String| {
        format!(
            "table inet {TABLE} {{
  chain output {{
    type filter hook output priority filter - 5; policy accept;
    meta mark {REJECT_MARK:#x} meta l4proto tcp reject with tcp reset
    meta mark {REJECT_MARK:#x} reject with icmpx admin-prohibited
    oifname \"lo\" accept
    meta l4proto {{ tcp, udp }} ct state new {}
  }}
  chain input {{
    type filter hook input priority filter - 5; policy accept;
    iifname \"lo\" accept
    udp sport 53 {}
  }}
}}
",
            queue(QUEUE_CONNECT),
            queue(QUEUE_DNS)
        )
    };
    // nft ≥ 1.0 syntax first, then the older one.
    nft(&ruleset(&|n| format!("queue flags bypass to {n}")))
        .or_else(|_| nft(&ruleset(&|n| format!("queue num {n} bypass"))))
        .map_err(|e| format!("could not install the nftables table: {e}"))?;
    log!("nftables table inet {TABLE} installed");
    Ok(())
}

fn remove_table() -> Result<(), String> {
    nft(&format!("delete table inet {TABLE}\n"))
}

fn open_queue(number: u16, copy: u16) -> Result<nfq::Queue, String> {
    let mut queue = nfq::Queue::open().map_err(|e| format!("NFQUEUE: {e}"))?;
    queue.bind(number).map_err(|e| format!("NFQUEUE bind {number}: {e}"))?;
    let _ = queue.set_fail_open(number, true);
    let _ = queue.set_copy_range(number, copy);
    let _ = queue.set_queue_max_len(number, 4096);
    Ok(queue)
}

struct LinuxBackend {
    sockets: Arc<Sockets>,
    traffic: Mutex<TrafficState>,
    /// No nftables table: only monitoring and the API.
    dry_run: bool,
}

impl Backend for LinuxBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            platform: "linux".into(),
            can_block: !self.dry_run,
            per_app_traffic: true,
            can_stall: !self.dry_run,
            note: Some("Per-app traffic counts TCP only on Linux.".into()),
        }
    }

    /// Decisions are taken live from the engine for each new flow, so there is nothing to install.
    fn apply(&self, _policy: &crate::engine::Policy) -> Result<(), String> {
        Ok(())
    }

    fn interfaces(&self) -> Vec<(Interface, u64, u64)> {
        interfaces()
    }

    fn tick(&self, engine: &Engine) {
        let mut state = self.traffic.lock().unwrap();
        let Ok(sockets) = tcp_sockets() else { return };
        let first = state.previous.is_empty() && !state.started;
        state.started = true;
        let mut next = HashMap::with_capacity(sockets.len());
        for socket in sockets {
            if socket.inode == 0 {
                continue;
            }
            let (prx, ptx) = state.previous.get(&socket.inode).copied().unwrap_or((0, 0));
            next.insert(socket.inode, (socket.rx, socket.tx));
            if first {
                continue;
            }
            let (drx, dtx) = (socket.rx.saturating_sub(prx), socket.tx.saturating_sub(ptx));
            if drx == 0 && dtx == 0 {
                continue;
            }
            let Some(pid) = self.sockets.pid_for_inode(socket.inode) else { continue };
            let app = app_for_pid(pid);
            engine.record_traffic(&app, Some(socket.local), drx, dtx);
        }
        state.previous = next;
    }

    fn friendly_name(&self, app: &AppId) -> String {
        match &app.service {
            Some(unit) => unit.strip_suffix(".service").unwrap_or(unit).to_string(),
            None => app.file_name().to_string(),
        }
    }

    fn shutdown(&self) {
        if self.dry_run {
            return;
        }
        match remove_table() {
            Ok(()) => log!("nftables table removed"),
            Err(e) => log!("could not remove the nftables table: {e}"),
        }
    }
}

#[derive(Default)]
struct TrafficState {
    started: bool,
    previous: HashMap<u32, (u64, u64)>,
}

// ---- deciding about a packet ---------------------------------------------------------------------------------

struct Packet {
    protocol: Protocol,
    source: IpAddr,
    destination: IpAddr,
    source_port: u16,
    destination_port: u16,
}

fn parse_packet(data: &[u8]) -> Option<(Packet, usize)> {
    let version = data.first()? >> 4;
    let (protocol, source, destination, header) = match version {
        4 => {
            let ihl = (data[0] & 0x0f) as usize * 4;
            let protocol = *data.get(9)?;
            let source = Ipv4Addr::from(<[u8; 4]>::try_from(data.get(12..16)?).ok()?);
            let destination = Ipv4Addr::from(<[u8; 4]>::try_from(data.get(16..20)?).ok()?);
            (protocol, IpAddr::V4(source), IpAddr::V4(destination), ihl)
        }
        6 => {
            // Extension headers aren't followed: TCP / UDP right after the fixed header covers real traffic.
            let protocol = *data.get(6)?;
            let source = Ipv6Addr::from(<[u8; 16]>::try_from(data.get(8..24)?).ok()?);
            let destination = Ipv6Addr::from(<[u8; 16]>::try_from(data.get(24..40)?).ok()?);
            (protocol, IpAddr::V6(source), IpAddr::V6(destination), 40)
        }
        _ => return None,
    };
    let protocol = match protocol {
        6 => Protocol::Tcp,
        17 => Protocol::Udp,
        _ => return None,
    };
    let ports = data.get(header..header + 4)?;
    let packet = Packet {
        protocol,
        source,
        destination,
        source_port: u16::from_be_bytes([ports[0], ports[1]]),
        destination_port: u16::from_be_bytes([ports[2], ports[3]]),
    };
    Some((packet, header))
}

fn udp_payload(data: &[u8]) -> Option<&[u8]> {
    let (packet, header) = parse_packet(data)?;
    (packet.protocol == Protocol::Udp).then(|| data.get(header + 8..)).flatten()
}

/// Accept or drop the first packet of a new outgoing flow.
fn decide(engine: &Engine, sockets: &Sockets, data: &[u8]) -> bool {
    let Some((packet, _)) = parse_packet(data) else { return true };
    let pid = sockets.pid_for_flow(&packet);
    let app = match pid {
        Some(pid) => app_for_pid(pid),
        None => AppId::exe("kernel"),
    };
    let allowed = engine.verdict(&app, packet.destination);
    let action = if allowed { Action::Allowed } else { Action::Blocked };
    engine.connection(
        &app,
        pid,
        packet.protocol,
        Some(packet.source),
        packet.destination,
        packet.destination_port,
        action,
    );
    allowed
}

fn app_for_pid(pid: u32) -> AppId {
    let path = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string())
        .unwrap_or_else(|_| format!("pid {pid}"));
    // System services are told apart by their systemd unit.
    let service = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok().and_then(|cgroup| {
        cgroup.lines().find_map(|line| {
            let path = line.rsplit(':').next()?;
            let unit = path.strip_prefix("/system.slice/")?.split('/').next()?;
            unit.ends_with(".service").then(|| unit.to_string())
        })
    });
    AppId { path, service }
}

// ---- sockets → processes -------------------------------------------------------------------------------------

#[derive(Default)]
pub struct Sockets {
    inner: Mutex<SocketsInner>,
}

#[derive(Default)]
struct SocketsInner {
    inode_to_pid: HashMap<u32, u32>,
    scanned_at: Option<Instant>,
}

impl Sockets {
    fn pid_for_flow(&self, packet: &Packet) -> Option<u32> {
        let inode = socket_inode(packet)?;
        self.pid_for_inode(inode)
    }

    fn pid_for_inode(&self, inode: u32) -> Option<u32> {
        let mut inner = self.inner.lock().unwrap();
        if let Some(pid) = inner.inode_to_pid.get(&inode) {
            if std::path::Path::new(&format!("/proc/{pid}")).exists() {
                return Some(*pid);
            }
        }
        // Rescan, at most every 50 ms (a burst of new sockets shares one scan).
        if inner.scanned_at.is_none_or(|at| at.elapsed() > Duration::from_millis(50)) {
            inner.inode_to_pid = scan_socket_inodes();
            inner.scanned_at = Some(Instant::now());
        }
        inner.inode_to_pid.get(&inode).copied()
    }
}

/// Every socket inode → the pid holding it.
fn scan_socket_inodes() -> HashMap<u32, u32> {
    let mut out = HashMap::new();
    let Ok(processes) = std::fs::read_dir("/proc") else { return out };
    for process in processes.flatten() {
        let Some(pid) = process.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(process.path().join("fd")) else { continue };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path()) {
                let target = target.to_string_lossy();
                if let Some(inode) = target.strip_prefix("socket:[").and_then(|t| t.strip_suffix(']')) {
                    if let Ok(inode) = inode.parse() {
                        out.entry(inode).or_insert(pid);
                    }
                }
            }
        }
    }
    out
}

/// The inode of the local socket a packet came from, from /proc/net/{tcp,udp}{,6}.
fn socket_inode(packet: &Packet) -> Option<u32> {
    let files: &[&str] = match (packet.protocol, packet.source.is_ipv4()) {
        (Protocol::Tcp, true) => &["/proc/net/tcp", "/proc/net/tcp6"],
        (Protocol::Tcp, false) => &["/proc/net/tcp6"],
        (Protocol::Udp, true) => &["/proc/net/udp", "/proc/net/udp6"],
        (Protocol::Udp, false) => &["/proc/net/udp6"],
    };
    let mut fallback = None;
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 {
                continue;
            }
            let (Some(local_port), Some(remote_port)) = (port_of(fields[1]), port_of(fields[2])) else { continue };
            if local_port != packet.source_port {
                continue;
            }
            let Ok(inode) = fields[9].parse::<u32>() else { continue };
            if inode == 0 {
                continue;
            }
            if remote_port == packet.destination_port {
                return Some(inode);
            }
            // An unconnected UDP socket: remote 0.
            if remote_port == 0 {
                fallback.get_or_insert(inode);
            }
        }
    }
    fallback
}

fn port_of(address: &str) -> Option<u16> {
    u16::from_str_radix(address.rsplit(':').next()?, 16).ok()
}

// ---- sock_diag -----------------------------------------------------------------------------------------------

struct TcpSocket {
    inode: u32,
    local: IpAddr,
    rx: u64,
    tx: u64,
}

const NETLINK_SOCK_DIAG: i32 = 4;
const SOCK_DIAG_BY_FAMILY: u16 = 20;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const INET_DIAG_INFO: u16 = 2;

fn tcp_sockets() -> Result<Vec<TcpSocket>, String> {
    let mut out = Vec::new();
    for family in [libc::AF_INET as u8, libc::AF_INET6 as u8] {
        dump_family(family, &mut out)?;
    }
    Ok(out)
}

fn dump_family(family: u8, out: &mut Vec<TcpSocket>) -> Result<(), String> {
    unsafe {
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, NETLINK_SOCK_DIAG);
        if fd < 0 {
            return Err("netlink socket".into());
        }
        struct Fd(i32);
        impl Drop for Fd {
            fn drop(&mut self) {
                unsafe { libc::close(self.0) };
            }
        }
        let fd = Fd(fd);

        // nlmsghdr (16) + inet_diag_req_v2 (56)
        let mut request = [0u8; 72];
        request[0..4].copy_from_slice(&72u32.to_ne_bytes());
        request[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        let flags = (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16;
        request[6..8].copy_from_slice(&flags.to_ne_bytes());
        request[8..12].copy_from_slice(&1u32.to_ne_bytes());
        request[16] = family;
        request[17] = libc::IPPROTO_TCP as u8;
        request[18] = 1 << (INET_DIAG_INFO - 1);
        // All states but LISTEN (bit 10) and TIME_WAIT (bit 6), which move no data.
        let states: u32 = 0xffff_ffff & !(1 << 10) & !(1 << 6);
        request[20..24].copy_from_slice(&states.to_ne_bytes());

        let mut address: libc::sockaddr_nl = std::mem::zeroed();
        address.nl_family = libc::AF_NETLINK as u16;
        let sent = libc::sendto(
            fd.0,
            request.as_ptr() as *const _,
            request.len(),
            0,
            &address as *const _ as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_nl>() as u32,
        );
        if sent < 0 {
            return Err("netlink sendto".into());
        }

        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let received = libc::recv(fd.0, buffer.as_mut_ptr() as *mut _, buffer.len(), 0);
            if received <= 0 {
                return Err("netlink recv".into());
            }
            let data = &buffer[..received as usize];
            let mut offset = 0;
            while offset + 16 <= data.len() {
                let len = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
                let kind = u16::from_ne_bytes(data[offset + 4..offset + 6].try_into().unwrap());
                if len < 16 || offset + len > data.len() {
                    break;
                }
                match kind {
                    NLMSG_DONE => return Ok(()),
                    NLMSG_ERROR => return Err("sock_diag error".into()),
                    _ => {}
                }
                if let Some(socket) = parse_diag(family, &data[offset + 16..offset + len]) {
                    out.push(socket);
                }
                offset += (len + 3) & !3;
            }
        }
    }
}

/// An inet_diag_msg followed by attributes.
fn parse_diag(family: u8, msg: &[u8]) -> Option<TcpSocket> {
    if msg.len() < 72 {
        return None;
    }
    // id: sport(2) dport(2) src(16) dst(16) if(4) cookie(8), starting at 4.
    let local = if family == libc::AF_INET as u8 {
        IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(&msg[8..12]).ok()?))
    } else {
        IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&msg[8..24]).ok()?))
    };
    let inode = u32::from_ne_bytes(msg[68..72].try_into().ok()?);
    let mut offset = 72;
    while offset + 4 <= msg.len() {
        let len = u16::from_ne_bytes(msg[offset..offset + 2].try_into().ok()?) as usize;
        let kind = u16::from_ne_bytes(msg[offset + 2..offset + 4].try_into().ok()?);
        if len < 4 || offset + len > msg.len() {
            break;
        }
        if kind == INET_DIAG_INFO {
            let info = &msg[offset + 4..offset + len];
            // struct tcp_info: tcpi_bytes_acked at 120, tcpi_bytes_received at 128 (Linux ≥ 4.1).
            if info.len() >= 136 {
                let tx = u64::from_ne_bytes(info[120..128].try_into().ok()?);
                let rx = u64::from_ne_bytes(info[128..136].try_into().ok()?);
                return Some(TcpSocket { inode, local, rx, tx });
            }
        }
        offset += (len + 3) & !3;
    }
    None
}

// ---- interfaces ----------------------------------------------------------------------------------------------

fn interfaces() -> Vec<(Interface, u64, u64)> {
    let mut addresses: HashMap<String, Vec<String>> = HashMap::new();
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) == 0 {
            let mut entry = list;
            while let Some(e) = entry.as_ref() {
                entry = e.ifa_next;
                if e.ifa_addr.is_null() {
                    continue;
                }
                let name = std::ffi::CStr::from_ptr(e.ifa_name).to_string_lossy().into_owned();
                let ip = match (*e.ifa_addr).sa_family as i32 {
                    libc::AF_INET => {
                        let a = &*(e.ifa_addr as *const libc::sockaddr_in);
                        IpAddr::V4(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)))
                    }
                    libc::AF_INET6 => {
                        let a = &*(e.ifa_addr as *const libc::sockaddr_in6);
                        IpAddr::V6(Ipv6Addr::from(a.sin6_addr.s6_addr))
                    }
                    _ => continue,
                };
                addresses.entry(name).or_default().push(ip.to_string());
            }
            libc::freeifaddrs(list);
        }
    }
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else { return out };
    let mut seen = HashSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !seen.insert(name.clone()) || name.starts_with("veth") {
            continue;
        }
        let dir = entry.path();
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).map(|s| s.trim().to_string()).unwrap_or_default();
        let operstate = read("operstate");
        let up = operstate == "up" || operstate == "unknown";
        if !up {
            continue;
        }
        let kind = if name == "lo" {
            InterfaceKind::Loopback
        } else if dir.join("wireless").exists() || dir.join("phy80211").exists() {
            InterfaceKind::Wifi
        } else if ["tailscale", "wg", "tun", "tap", "ppp", "nordlynx", "zt", "proton", "mullvad", "vpn"]
            .iter()
            .any(|p| name.starts_with(p))
            || read("type") == "65534"
        {
            InterfaceKind::Vpn
        } else if name.starts_with("ww") {
            InterfaceKind::Cellular
        } else if read("type") == "1" && !name.starts_with("docker") && !name.starts_with("br-") && !name.starts_with("virbr") {
            InterfaceKind::Ethernet
        } else {
            InterfaceKind::Other
        };
        if kind == InterfaceKind::Loopback {
            continue;
        }
        let rx = read("statistics/rx_bytes").parse().unwrap_or(0);
        let tx = read("statistics/tx_bytes").parse().unwrap_or(0);
        let addresses = addresses.remove(&name).unwrap_or_default();
        out.push((Interface { id: name.clone(), name, kind, addresses, up }, rx, tx));
    }
    out
}
