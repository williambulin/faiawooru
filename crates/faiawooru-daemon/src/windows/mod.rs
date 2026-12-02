//! Windows backend: WFP for blocking (see `wfp`), ETW (Microsoft-Windows-Kernel-Network) for per-app traffic
//! and connections, ETW (Microsoft-Windows-DNS-Client) for host names, IP Helper for interfaces.

mod etw;
mod wfp;

use crate::engine::{Backend, Engine};
use faiawooru_api::*;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, HLOCAL, LocalFree};
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{LookupAccountNameW, PSID, SID_NAME_USE};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, QueryDosDeviceW, VerQueryValueW};
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

pub fn start(engine: Arc<Engine>, dry_run: bool) -> Result<Box<dyn Backend>, String> {
    let procs = Arc::new(Procs::default());
    if dry_run {
        return Ok(Box::new(WindowsBackend { wfp: Mutex::new(None), trace: Mutex::new(None), procs, dry_run }));
    }
    let mut wfp = wfp::Wfp::open().map_err(|e| format!("{e} (faiawooru-daemon needs to run as administrator)"))?;
    if let Err(e) = wfp.subscribe(engine.clone(), procs.clone()) {
        log!("no blocked-connection events, so no prompts: {e}");
    }
    let trace = match etw::start(engine, procs.clone()) {
        Ok(trace) => Some(trace),
        Err(e) => {
            log!("no per-app traffic: {e}");
            None
        }
    };
    Ok(Box::new(WindowsBackend { wfp: Mutex::new(Some(wfp)), trace: Mutex::new(trace), procs, dry_run }))
}

struct WindowsBackend {
    wfp: Mutex<Option<wfp::Wfp>>,
    trace: Mutex<Option<etw::Trace>>,
    procs: Arc<Procs>,
    /// No firewall and no tracing: only the API and the interfaces (for UI work without admin rights).
    dry_run: bool,
}

impl Backend for WindowsBackend {
    fn capabilities(&self) -> Capabilities {
        let tracing = self.trace.lock().map(|t| t.is_some()).unwrap_or(false);
        if self.dry_run {
            return Capabilities {
                platform: "windows".into(),
                can_block: false,
                per_app_traffic: false,
                can_stall: false,
                note: Some("Dry run: the backend runs without the firewall or traffic monitoring.".into()),
            };
        }
        Capabilities {
            platform: "windows".into(),
            can_block: true,
            per_app_traffic: tracing,
            // WFP refuses a connect at once (WSAEACCES); dropping it silently needs a kernel callout driver.
            can_stall: false,
            note: (!tracing).then(|| "The ETW network trace could not start; per-app traffic is unavailable.".into()),
        }
    }

    fn apply(&self, policy: &crate::engine::Policy) -> Result<(), String> {
        match self.wfp.lock().unwrap().as_mut() {
            Some(wfp) => wfp.apply(policy, &self.procs),
            None if self.dry_run => Ok(()),
            None => Err("the firewall is shut down".into()),
        }
    }

    fn interfaces(&self) -> Vec<(Interface, u64, u64)> {
        interfaces()
    }

    fn friendly_name(&self, app: &AppId) -> String {
        if let Some(service) = &app.service {
            return self.procs.service_display_name(service).unwrap_or_else(|| service.clone());
        }
        if app.path.eq_ignore_ascii_case("system") {
            return "System (kernel)".into();
        }
        file_description(&app.path).unwrap_or_else(|| app.file_name().to_string())
    }

    fn shutdown(&self) {
        if let Some(trace) = self.trace.lock().unwrap().take() {
            trace.stop();
        }
        if let Some(mut wfp) = self.wfp.lock().unwrap().take() {
            wfp.close();
        }
    }
}

fn wide_to_string(words: &[u16]) -> String {
    let end = words.iter().position(|&w| w == 0).unwrap_or(words.len());
    String::from_utf16_lossy(&words[..end])
}

unsafe fn pwstr_to_string(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string().unwrap_or_default() } }
}

// ---- processes --------------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct Procs {
    inner: Mutex<ProcsInner>,
}

#[derive(Default)]
struct ProcsInner {
    by_pid: HashMap<u32, (AppId, Instant)>,
    /// pid → services it hosts.
    services: HashMap<u32, Vec<String>>,
    display_names: HashMap<String, String>,
    services_at: Option<Instant>,
    /// "\device\harddiskvolume3" → "c:"
    devices: Vec<(String, String)>,
}

const PID_TTL: Duration = Duration::from_secs(15);
const SERVICES_TTL: Duration = Duration::from_secs(10);

impl Procs {
    /// The app behind a process id.
    pub fn app(&self, pid: u32) -> AppId {
        let mut inner = self.inner.lock().unwrap();
        if let Some((app, at)) = inner.by_pid.get(&pid) {
            if at.elapsed() < PID_TTL {
                return app.clone();
            }
        }
        let app = match pid {
            0 | 4 => AppId::exe("System"),
            _ => match image_path(pid) {
                Some(path) => {
                    let path = path.to_lowercase();
                    let service = if path.ends_with("\\svchost.exe") { inner.single_service(pid) } else { None };
                    AppId { path, service }
                }
                None => AppId::exe(format!("pid {pid}")),
            },
        };
        if inner.by_pid.len() > 4096 {
            inner.by_pid.retain(|_, (_, at)| at.elapsed() < PID_TTL);
        }
        inner.by_pid.insert(pid, (app.clone(), Instant::now()));
        app
    }

    /// The app for a WFP app id (an NT device path), using the pid when known to tell services apart.
    pub fn app_from_wfp(&self, app_id: &str, pid: Option<u32>) -> AppId {
        if let Some(pid) = pid {
            let app = self.app(pid);
            if !app.path.starts_with("pid ") {
                return app;
            }
        }
        if app_id.is_empty() || app_id.eq_ignore_ascii_case("system") {
            return AppId::exe("System");
        }
        let lower = app_id.to_lowercase();
        let mut inner = self.inner.lock().unwrap();
        if inner.devices.is_empty() || !inner.devices.iter().any(|(d, _)| lower.starts_with(d.as_str())) {
            inner.devices = dos_devices();
        }
        for (device, drive) in &inner.devices {
            if let Some(rest) = lower.strip_prefix(device.as_str()) {
                if rest.starts_with('\\') {
                    return AppId::exe(format!("{drive}{rest}"));
                }
            }
        }
        AppId::exe(lower)
    }

    pub fn service_display_name(&self, service: &str) -> Option<String> {
        let mut inner = self.inner.lock().unwrap();
        inner.refresh_services();
        inner.display_names.get(&service.to_lowercase()).cloned()
    }

    /// Which process owns a local TCP / UDP port.
    pub fn pid_for_local_port(&self, protocol: Protocol, port: u16) -> Option<u32> {
        owner_of_port(protocol, port)
    }
}

impl ProcsInner {
    fn refresh_services(&mut self) {
        if self.services_at.is_some_and(|at| at.elapsed() < SERVICES_TTL) {
            return;
        }
        self.services_at = Some(Instant::now());
        let (services, names) = running_services();
        self.services = services;
        self.display_names = names;
    }

    /// The service a svchost process hosts, when it hosts exactly one (the norm since Windows 10 1703 on
    /// machines with 3.5 GB of RAM or more).
    fn single_service(&mut self, pid: u32) -> Option<String> {
        self.refresh_services();
        if !self.services.contains_key(&pid) {
            // Started since the last refresh.
            self.services_at = None;
            self.refresh_services();
        }
        match self.services.get(&pid).map(|s| s.as_slice()) {
            Some([one]) => Some(one.clone()),
            _ => None,
        }
    }
}

fn image_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buffer[..len as usize]))
    }
}

/// pid → service names (lowercase), and service name → display name.
fn running_services() -> (HashMap<u32, Vec<String>>, HashMap<String, String>) {
    let mut by_pid: HashMap<u32, Vec<String>> = HashMap::new();
    let mut names = HashMap::new();
    unsafe {
        let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) else {
            return (by_pid, names);
        };
        let mut buffer = vec![0u8; 256 * 1024];
        let mut needed = 0u32;
        let mut count = 0u32;
        let mut resume = 0u32;
        loop {
            let result = EnumServicesStatusExW(
                manager,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                Some(&mut buffer),
                &mut needed,
                &mut count,
                Some(&mut resume),
                PCWSTR::null(),
            );
            let services =
                std::slice::from_raw_parts(buffer.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
            for service in services {
                let name = pwstr_to_string(service.lpServiceName).to_lowercase();
                let display = pwstr_to_string(service.lpDisplayName);
                let pid = service.ServiceStatusProcess.dwProcessId;
                if pid != 0 {
                    by_pid.entry(pid).or_default().push(name.clone());
                }
                names.insert(name, display);
            }
            match result {
                Ok(()) => break,
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_MORE_DATA.to_hresult() => {
                    if needed as usize > buffer.len() {
                        buffer.resize(needed as usize, 0);
                    }
                }
                Err(_) => break,
            }
        }
        let _ = CloseServiceHandle(manager);
    }
    (by_pid, names)
}

/// The string SID of NT SERVICE\<name>.
pub fn service_sid(service: &str) -> Result<String, String> {
    let account = HSTRING::from(format!("NT SERVICE\\{service}"));
    let mut sid = vec![0u8; 256];
    let mut sid_len = sid.len() as u32;
    let mut domain = vec![0u16; 256];
    let mut domain_len = domain.len() as u32;
    let mut kind = SID_NAME_USE::default();
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            &account,
            Some(PSID(sid.as_mut_ptr() as *mut _)),
            &mut sid_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut kind,
        )
        .map_err(|e| format!("no SID for service {service}: {e}"))?;
        let mut string = PWSTR::null();
        ConvertSidToStringSidW(PSID(sid.as_mut_ptr() as *mut _), &mut string).map_err(|e| e.to_string())?;
        let out = pwstr_to_string(string);
        let _ = LocalFree(Some(HLOCAL(string.0 as *mut _)));
        Ok(out)
    }
}

/// NT device names of the drive letters: ("\device\harddiskvolume3", "c:").
fn dos_devices() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let drive = format!("{}:", letter as char);
        let mut target = [0u16; 512];
        let len = unsafe { QueryDosDeviceW(&HSTRING::from(drive.as_str()), Some(&mut target)) };
        if len > 0 {
            out.push((wide_to_string(&target).to_lowercase(), drive.to_lowercase()));
        }
    }
    out
}

/// The FileDescription from an executable's version resource ("Google Chrome", "Microsoft Edge"...).
fn file_description(path: &str) -> Option<String> {
    unsafe {
        let path = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).ok()?;
        let mut pointer = std::ptr::null_mut();
        let mut len = 0u32;
        let mut languages: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(data.as_ptr() as *const _, &HSTRING::from("\\VarFileInfo\\Translation"), &mut pointer, &mut len)
            .as_bool()
        {
            let pairs = std::slice::from_raw_parts(pointer as *const u16, len as usize / 2);
            languages.extend(pairs.chunks_exact(2).map(|p| (p[0], p[1])));
        }
        languages.extend([(0x0409, 0x04b0), (0x0409, 0x04e4)]);
        for (language, codepage) in languages {
            let key = HSTRING::from(format!("\\StringFileInfo\\{language:04x}{codepage:04x}\\FileDescription"));
            if VerQueryValueW(data.as_ptr() as *const _, &key, &mut pointer, &mut len).as_bool() && len > 1 {
                let text = wide_to_string(std::slice::from_raw_parts(pointer as *const u16, len as usize));
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
        None
    }
}

/// The pid owning a local port, from the TCP and UDP tables.
fn owner_of_port(protocol: Protocol, port: u16) -> Option<u32> {
    let port_be = (port.to_be() as u32) & 0xffff;
    for family in [AF_INET.0 as u32, AF_INET6.0 as u32] {
        let mut size = 0u32;
        unsafe {
            let table_class_tcp = TCP_TABLE_OWNER_PID_ALL;
            let table_class_udp = UDP_TABLE_OWNER_PID;
            let mut buffer: Vec<u8> = Vec::new();
            for _ in 0..3 {
                let code = match protocol {
                    Protocol::Tcp => GetExtendedTcpTable(
                        Some(buffer.as_mut_ptr() as *mut _),
                        &mut size,
                        false,
                        family,
                        table_class_tcp,
                        0,
                    ),
                    Protocol::Udp => GetExtendedUdpTable(
                        Some(buffer.as_mut_ptr() as *mut _),
                        &mut size,
                        false,
                        family,
                        table_class_udp,
                        0,
                    ),
                };
                if code == ERROR_INSUFFICIENT_BUFFER.0 {
                    buffer.resize(size as usize + 4096, 0);
                    continue;
                }
                if code != 0 || buffer.is_empty() {
                    buffer.clear();
                }
                break;
            }
            if buffer.is_empty() {
                continue;
            }
            let count = *(buffer.as_ptr() as *const u32) as usize;
            let found = match (protocol, family == AF_INET.0 as u32) {
                (Protocol::Tcp, true) => {
                    let rows = std::slice::from_raw_parts(
                        (*(buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID)).table.as_ptr(),
                        count,
                    );
                    rows.iter().find(|r| r.dwLocalPort & 0xffff == port_be).map(|r| r.dwOwningPid)
                }
                (Protocol::Tcp, false) => {
                    let rows = std::slice::from_raw_parts(
                        (*(buffer.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID)).table.as_ptr(),
                        count,
                    );
                    rows.iter().find(|r| r.dwLocalPort & 0xffff == port_be).map(|r| r.dwOwningPid)
                }
                (Protocol::Udp, true) => {
                    let rows = std::slice::from_raw_parts(
                        (*(buffer.as_ptr() as *const MIB_UDPTABLE_OWNER_PID)).table.as_ptr(),
                        count,
                    );
                    rows.iter().find(|r| r.dwLocalPort & 0xffff == port_be).map(|r| r.dwOwningPid)
                }
                (Protocol::Udp, false) => {
                    let rows = std::slice::from_raw_parts(
                        (*(buffer.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID)).table.as_ptr(),
                        count,
                    );
                    rows.iter().find(|r| r.dwLocalPort & 0xffff == port_be).map(|r| r.dwOwningPid)
                }
            };
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

// ---- interfaces ----------------------------------------------------------------------------------------------

fn interfaces() -> Vec<(Interface, u64, u64)> {
    let mut out = Vec::new();
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 32 * 1024u32;
        let mut buffer: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buffer.resize(size as usize / 8 + 1, 0);
            let code = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            );
            if code == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if code != 0 {
                return out;
            }
            break;
        }
        let mut adapter = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(a) = adapter.as_ref() {
            adapter = a.Next;
            let index = a.Anonymous1.Anonymous.IfIndex;
            let name = pwstr_to_string(a.FriendlyName);
            let description = pwstr_to_string(a.Description);
            let up = a.OperStatus == windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
            let lower = format!("{name} {description}").to_lowercase();
            let kind = match a.IfType {
                24 => InterfaceKind::Loopback,
                // Hyper-V / WSL switches.
                _ if lower.starts_with("vethernet") => InterfaceKind::Other,
                _ if ["tailscale", "wireguard", "vpn", "tap-", "openvpn", "zerotier", "wintun", "nordlynx", "mullvad"]
                    .iter()
                    .any(|k| lower.contains(k)) =>
                {
                    InterfaceKind::Vpn
                }
                6 => InterfaceKind::Ethernet,
                71 => InterfaceKind::Wifi,
                243 | 244 => InterfaceKind::Cellular,
                23 | 53 | 131 => InterfaceKind::Vpn,
                _ => InterfaceKind::Other,
            };
            if kind == InterfaceKind::Loopback || !up {
                continue;
            }
            let mut addresses = Vec::new();
            let mut unicast = a.FirstUnicastAddress;
            while let Some(u) = unicast.as_ref() {
                unicast = u.Next;
                let sockaddr = u.Address.lpSockaddr;
                if sockaddr.is_null() {
                    continue;
                }
                let ip = match (*sockaddr).sa_family {
                    AF_INET => {
                        let v4 = &*(sockaddr as *const SOCKADDR_IN);
                        IpAddr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes())
                    }
                    AF_INET6 => {
                        let v6 = &*(sockaddr as *const SOCKADDR_IN6);
                        IpAddr::from(v6.sin6_addr.u.Byte)
                    }
                    _ => continue,
                };
                addresses.push(ip.to_string());
            }
            let mut row = MIB_IF_ROW2 { InterfaceIndex: index, ..Default::default() };
            let (rx, tx) = if GetIfEntry2(&mut row).is_ok() { (row.InOctets, row.OutOctets) } else { (0, 0) };
            out.push((Interface { id: index.to_string(), name, kind, addresses, up }, rx, tx));
        }
    }
    out
}
