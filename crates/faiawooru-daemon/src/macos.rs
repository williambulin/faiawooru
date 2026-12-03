//! macOS backend.
//!
//! Blocking goes through the content filter system extension in Faiawooru.app (`macos/Filter`): it holds each
//! new outgoing flow and asks this daemon over XPC, which answers through `Engine::verdict` like the Linux
//! NFQUEUE path. The daemon connects to the extension's Mach service and says hello; without that connection
//! (extension not installed, not allowed yet, or this daemon not running) the extension lets everything
//! through, and the backend reports `can_block: false`.
//!
//! Per-app traffic comes from `nettop` (cumulative bytes per process, sampled once a second); interface
//! counters from getifaddrs (AF_LINK entries carry `if_data`).

use crate::engine::{Backend, Engine};
use faiawooru_api::*;
use std::collections::HashMap;
use std::net::IpAddr;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn start(engine: Arc<Engine>, dry_run: bool) -> Result<Box<dyn Backend>, String> {
    let link = Arc::new(Link::default());
    if !dry_run {
        let link = link.clone();
        std::thread::spawn(move || filter::run(engine, link));
    }
    Ok(Box::new(MacBackend { previous: Mutex::new(None), link }))
}

struct MacBackend {
    /// pid → cumulative (rx, tx) at the last sample.
    previous: Mutex<Option<HashMap<u32, (u64, u64)>>>,
    link: Arc<Link>,
}

/// The XPC connection to the filter extension.
#[derive(Default)]
struct Link {
    connected: AtomicBool,
    /// Which connection attempt is the current one (events of older ones are ignored).
    generation: AtomicU64,
    /// The current connection (an `xpc_connection_t`), to cancel it before connecting again.
    connection: Mutex<usize>,
}

impl Backend for MacBackend {
    fn capabilities(&self) -> Capabilities {
        let connected = self.link.connected.load(Ordering::SeqCst);
        Capabilities {
            platform: "macos".into(),
            can_block: connected,
            per_app_traffic: true,
            can_stall: false,
            note: (!connected).then(|| {
                "The faiawooru filter is off, so faiawooru only monitors. Turn on \"faiawooru filter\" in System \
                 Settings → Login Items & Extensions → Network Extensions (Faiawooru.app has to be in /Applications)."
                    .into()
            }),
        }
    }

    fn apply(&self, _policy: &crate::engine::Policy) -> Result<(), String> {
        Ok(())
    }

    fn interfaces(&self) -> Vec<(Interface, u64, u64)> {
        interfaces()
    }

    fn tick(&self, engine: &Engine) {
        let Some(sample) = nettop() else { return };
        let mut previous = self.previous.lock().unwrap();
        if let Some(old) = previous.as_ref() {
            for (pid, (rx, tx)) in &sample {
                let (orx, otx) = old.get(pid).copied().unwrap_or((0, 0));
                let (drx, dtx) = (rx.saturating_sub(orx), tx.saturating_sub(otx));
                if drx > 0 || dtx > 0 {
                    engine.record_traffic(&app_for_pid(*pid), None, drx, dtx);
                }
            }
        }
        *previous = Some(sample);
    }

    fn shutdown(&self) {}
}

/// `nettop -P -L 1 -x -J bytes_in,bytes_out`: CSV lines "name.pid,bytes_in,bytes_out,".
fn nettop() -> Option<HashMap<u32, (u64, u64)>> {
    let output = Command::new("/usr/bin/nettop").args(["-P", "-L", "1", "-x", "-J", "bytes_in,bytes_out"]).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = HashMap::new();
    for line in text.lines().skip(1) {
        let mut fields = line.split(',');
        let (Some(process), Some(rx), Some(tx)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Some(pid) = process.rsplit('.').next().and_then(|p| p.parse().ok()) else { continue };
        out.insert(pid, (rx.parse().unwrap_or(0), tx.parse().unwrap_or(0)));
    }
    Some(out)
}

fn app_for_pid(pid: u32) -> AppId {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let len = unsafe { libc::proc_pidpath(pid as i32, buffer.as_mut_ptr() as *mut _, buffer.len() as u32) };
    if len > 0 {
        AppId::exe(String::from_utf8_lossy(&buffer[..len as usize]).into_owned())
    } else {
        AppId::exe(format!("pid {pid}"))
    }
}

fn interfaces() -> Vec<(Interface, u64, u64)> {
    let mut by_name: HashMap<String, (Vec<String>, u64, u64, bool)> = HashMap::new();
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return Vec::new();
        }
        let mut entry = list;
        while let Some(e) = entry.as_ref() {
            entry = e.ifa_next;
            if e.ifa_addr.is_null() {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(e.ifa_name).to_string_lossy().into_owned();
            let slot = by_name.entry(name).or_default();
            slot.3 |= e.ifa_flags & libc::IFF_UP as u32 != 0;
            match (*e.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let a = &*(e.ifa_addr as *const libc::sockaddr_in);
                    slot.0.push(std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)).to_string());
                }
                libc::AF_INET6 => {
                    let a = &*(e.ifa_addr as *const libc::sockaddr_in6);
                    slot.0.push(std::net::Ipv6Addr::from(a.sin6_addr.s6_addr).to_string());
                }
                libc::AF_LINK if !e.ifa_data.is_null() => {
                    let data = &*(e.ifa_data as *const libc::if_data);
                    slot.1 = data.ifi_ibytes as u64;
                    slot.2 = data.ifi_obytes as u64;
                }
                _ => {}
            }
        }
        libc::freeifaddrs(list);
    }
    by_name
        .into_iter()
        .filter(|(name, (addresses, _, _, up))| *up && !addresses.is_empty() && name != "lo0")
        .map(|(id, (addresses, rx, tx, up))| {
            let kind = if id.starts_with("utun") || id.starts_with("ipsec") || id.starts_with("ppp") {
                InterfaceKind::Vpn
            } else if id.starts_with("en") {
                InterfaceKind::Ethernet
            } else {
                InterfaceKind::Other
            };
            // Tailscale's interface is a plain utunN here; the engine recognizes it by name ("Tailscale", like
            // on Windows) to turn the tailnet zone on. It's the tunnel carrying this machine's tailnet address.
            let tailscale = kind == InterfaceKind::Vpn && addresses.iter().any(|a| is_tailnet_address(a));
            let name = if tailscale { "Tailscale".to_string() } else { id.clone() };
            (Interface { id, name, kind, addresses, up }, rx, tx)
        })
        .collect()
}

fn is_tailnet_address(address: &str) -> bool {
    address.parse().is_ok_and(|a| TAILNET_NETWORKS.iter().any(|(network, prefix)| in_network(a, network, *prefix)))
}

/// The daemon's side of the filter extension's XPC protocol (see `macos/Filter/Bridge.swift`):
/// - daemon → extension `{type: "hello"}`, answered `{ok: true}`: this connection decides from now on;
/// - extension → daemon `{type: "flow", address, port, protocol, host?, token?}` per new outgoing flow,
///   answered `{allow: bool}`. `token` is the socket owner's audit token.
mod filter {
    use super::*;
    use block2::RcBlock;
    use std::ffi::{CStr, c_char, c_void};

    const SERVICE: &CStr = c"6GNA923MZR.com.williambulin.faiawooru.filter";

    pub fn run(engine: Arc<Engine>, link: Arc<Link>) {
        let mut said_missing = false;
        loop {
            if !link.connected.load(Ordering::SeqCst) {
                if unsafe { connect(&engine, &link) } {
                    log!("connected to the filter extension: blocking is on");
                    said_missing = false;
                } else if !said_missing {
                    log!("the filter extension isn't reachable (not installed or not allowed yet); only monitoring");
                    said_missing = true;
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    unsafe fn connect(engine: &Arc<Engine>, link: &Arc<Link>) -> bool {
        unsafe {
            let generation = link.generation.fetch_add(1, Ordering::SeqCst) + 1;
            {
                let mut current = link.connection.lock().unwrap();
                if *current != 0 {
                    ffi::xpc_connection_cancel(*current as ffi::Object);
                    ffi::xpc_release(*current as ffi::Object);
                    *current = 0;
                }
            }
            let connection =
                ffi::xpc_connection_create_mach_service(SERVICE.as_ptr(), std::ptr::null_mut(), ffi::MACH_SERVICE_PRIVILEGED);
            if connection.is_null() {
                return false;
            }
            let handler = {
                let (engine, link) = (engine.clone(), link.clone());
                RcBlock::new(move |event: ffi::Object| on_event(&engine, &link, generation, event))
            };
            ffi::xpc_connection_set_event_handler(connection, &handler);
            ffi::xpc_connection_resume(connection);

            let hello = ffi::xpc_dictionary_create(std::ptr::null(), std::ptr::null(), 0);
            ffi::xpc_dictionary_set_string(hello, c"type".as_ptr(), c"hello".as_ptr());
            let reply = ffi::xpc_connection_send_message_with_reply_sync(connection, hello);
            ffi::xpc_release(hello);
            let ok = ffi::is(reply, &raw const ffi::_xpc_type_dictionary);
            ffi::xpc_release(reply);
            if ok {
                *link.connection.lock().unwrap() = connection as usize;
                link.connected.store(true, Ordering::SeqCst);
            } else {
                ffi::xpc_connection_cancel(connection);
                ffi::xpc_release(connection);
            }
            ok
        }
    }

    unsafe fn on_event(engine: &Engine, link: &Link, generation: u64, event: ffi::Object) {
        unsafe {
            if ffi::is(event, &raw const ffi::_xpc_type_error) {
                // Interrupted (the extension restarted) or invalid (it went away): say hello again.
                if link.generation.load(Ordering::SeqCst) == generation && link.connected.swap(false, Ordering::SeqCst) {
                    log!("lost the filter extension");
                }
                return;
            }
            if !ffi::is(event, &raw const ffi::_xpc_type_dictionary) {
                return;
            }
            if string(event, c"type").as_deref() != Some("flow") {
                return;
            }
            let allow = decide(engine, event);
            let reply = ffi::xpc_dictionary_create_reply(event);
            if !reply.is_null() {
                ffi::xpc_dictionary_set_bool(reply, c"allow".as_ptr(), allow);
                ffi::xpc_connection_send_message(ffi::xpc_dictionary_get_remote_connection(event), reply);
                ffi::xpc_release(reply);
            }
        }
    }

    /// Whether a new outgoing flow may go out. Anything that can't be read goes through.
    unsafe fn decide(engine: &Engine, event: ffi::Object) -> bool {
        unsafe {
            let Some(address) = string(event, c"address") else { return true };
            // IPv6 link-local addresses come with their interface ("fe80::1%en0").
            let Ok(remote) = address.split('%').next().unwrap_or_default().parse::<IpAddr>() else { return true };
            let port = ffi::xpc_dictionary_get_int64(event, c"port".as_ptr()) as u16;
            let protocol = match ffi::xpc_dictionary_get_int64(event, c"protocol".as_ptr()) {
                17 => Protocol::Udp,
                _ => Protocol::Tcp,
            };
            let pid = audit_token_pid(event);
            let app = match pid {
                Some(pid) => app_for_pid(pid),
                None => AppId::exe("unknown"),
            };
            // The name the app asked for, when it connected by name: lets host rules match.
            if let Some(host) = string(event, c"host") {
                if host.parse::<IpAddr>().is_err() {
                    engine.dns(&host, [remote]);
                }
            }
            let allowed = engine.verdict(&app, remote);
            let action = if allowed { Action::Allowed } else { Action::Blocked };
            engine.connection(&app, pid, protocol, None, remote, port, action);
            allowed
        }
    }

    /// `audit_token_t` is eight u32s; the pid is the sixth (what `audit_token_to_pid` reads).
    unsafe fn audit_token_pid(event: ffi::Object) -> Option<u32> {
        unsafe {
            let mut length = 0usize;
            let data = ffi::xpc_dictionary_get_data(event, c"token".as_ptr(), &mut length);
            if data.is_null() || length < 32 {
                return None;
            }
            let pid = std::ptr::read_unaligned((data as *const u32).add(5));
            (pid != 0).then_some(pid)
        }
    }

    unsafe fn string(dictionary: ffi::Object, key: &CStr) -> Option<String> {
        unsafe {
            let value = ffi::xpc_dictionary_get_string(dictionary, key.as_ptr());
            (!value.is_null()).then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
        }
    }

    /// libxpc (part of libSystem).
    #[allow(non_upper_case_globals)]
    mod ffi {
        use super::*;

        pub type Object = *mut c_void;
        pub const MACH_SERVICE_PRIVILEGED: u64 = 1 << 1;

        pub unsafe fn is(object: Object, kind: *const u8) -> bool {
            unsafe { xpc_get_type(object) == kind as *const c_void }
        }

        unsafe extern "C" {
            pub static _xpc_type_dictionary: u8;
            pub static _xpc_type_error: u8;

            pub fn xpc_connection_create_mach_service(name: *const c_char, queue: *mut c_void, flags: u64) -> Object;
            pub fn xpc_connection_set_event_handler(connection: Object, handler: &block2::Block<dyn Fn(Object)>);
            pub fn xpc_connection_resume(connection: Object);
            pub fn xpc_connection_cancel(connection: Object);
            pub fn xpc_connection_send_message(connection: Object, message: Object);
            pub fn xpc_connection_send_message_with_reply_sync(connection: Object, message: Object) -> Object;
            pub fn xpc_dictionary_create(keys: *const *const c_char, values: *const Object, count: usize) -> Object;
            pub fn xpc_dictionary_create_reply(original: Object) -> Object;
            pub fn xpc_dictionary_get_remote_connection(dictionary: Object) -> Object;
            pub fn xpc_dictionary_set_string(dictionary: Object, key: *const c_char, value: *const c_char);
            pub fn xpc_dictionary_set_bool(dictionary: Object, key: *const c_char, value: bool);
            pub fn xpc_dictionary_get_string(dictionary: Object, key: *const c_char) -> *const c_char;
            pub fn xpc_dictionary_get_int64(dictionary: Object, key: *const c_char) -> i64;
            pub fn xpc_dictionary_get_data(dictionary: Object, key: *const c_char, length: *mut usize) -> *const c_void;
            pub fn xpc_get_type(object: Object) -> *const c_void;
            pub fn xpc_release(object: Object);
        }
    }
}
