//! macOS backend: monitoring only, for now.
//!
//! Per-app blocking on macOS needs a Network Extension content filter (NEFilterDataProvider), which has to be a
//! signed, notarized system extension inside an app bundle with Apple-granted entitlements; that can't be done
//! from a plain daemon. Until then the backend reports `can_block: false`, rules are stored but not enforced.
//!
//! Per-app traffic comes from `nettop` (cumulative bytes per process, sampled once a second); interface
//! counters from getifaddrs (AF_LINK entries carry `if_data`).

use crate::engine::{Backend, Engine};
use faiawooru_api::*;
use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, Mutex};

pub fn start(_engine: Arc<Engine>, _dry_run: bool) -> Result<Box<dyn Backend>, String> {
    Ok(Box::new(MacBackend { previous: Mutex::new(None) }))
}

struct MacBackend {
    /// pid → cumulative (rx, tx) at the last sample.
    previous: Mutex<Option<HashMap<u32, (u64, u64)>>>,
}

impl Backend for MacBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            platform: "macos".into(),
            can_block: false,
            per_app_traffic: true,
            can_stall: false,
            note: Some("Blocking on macOS needs a signed Network Extension; faiawooru only monitors there for now.".into()),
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
        .map(|(name, (addresses, rx, tx, up))| {
            let kind = if name.starts_with("utun") || name.starts_with("ipsec") || name.starts_with("ppp") {
                InterfaceKind::Vpn
            } else if name.starts_with("en") {
                InterfaceKind::Ethernet
            } else {
                InterfaceKind::Other
            };
            (Interface { id: name.clone(), name, kind, addresses, up }, rx, tx)
        })
        .collect()
}
