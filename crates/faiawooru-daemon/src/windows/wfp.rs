//! The Windows Filtering Platform part: our own sublayer with filters for the rules, plus a catch-all block while
//! enforcing, all on the outbound ALE connect layers (TCP connects and the first packet of UDP flows).
//!
//! Within the sublayer the heaviest matching filter decides:
//! 15 loopback (permit) > 14 destination rules (app + remote address) > 13 app rules for the tailnet's ranges >
//! 12 the tailnet's mode > 11 app rules for the LAN's ranges > 10 the LAN's mode > 9 app rules for the internet
//! (any address: the zones above caught theirs already) > 1 the internet's mode (block, unless it allows).
//! The tailnet filters sit above the LAN ones because fc00::/7 contains the tailnet's IPv6 range; without a
//! Tailscale adapter there are none, and tailnet addresses fall through to the internet.
//! Destination rules for host names cover the addresses seen in DNS answers for them; new answers re-apply.
//!
//! Everything is added through a *dynamic* session: when the daemon exits, crashes or is killed, the Base
//! Filtering Engine deletes it all, so faiawooru can never leave the machine offline behind its back.
//!
//! Blocked attempts are reported through a net event subscription (classify drops whose filter is ours).

use super::Procs;
use crate::engine::{Engine, Policy};
use faiawooru_api::{Action, AppId, Decision, LAN_NETWORKS, Protocol, TAILNET_NETWORKS, Zone, ZoneMode};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, mpsc};
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::NetworkManagement::WindowsFilteringPlatform::*;
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::PSECURITY_DESCRIPTOR;
use windows::Win32::System::Rpc::RPC_C_AUTHN_WINNT;
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};

/// Keep in sync with faiawooru-undo.ps1.
pub const SUBLAYER_KEY: GUID = GUID::from_u128(0x3f6e1b7a_5c2d_4e8f_9a41_7d2c8b0e6f12);

const LAYERS: [GUID; 2] = [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6];

const WEIGHT_INTERNET_MODE: u8 = 1;
const WEIGHT_INTERNET_RULE: u8 = 9;
const WEIGHT_LAN_MODE: u8 = 10;
const WEIGHT_LAN_RULE: u8 = 11;
const WEIGHT_TAILNET_MODE: u8 = 12;
const WEIGHT_TAILNET_RULE: u8 = 13;
const WEIGHT_HOST: u8 = 14;
const WEIGHT_LOOPBACK: u8 = 15;

/// The networks of the zones matched by address, with their (rule, mode) weights; the internet is the rest.
fn zone_networks(zone: Zone) -> (&'static [(&'static str, u8)], u8, u8) {
    match zone {
        Zone::Lan => (LAN_NETWORKS, WEIGHT_LAN_RULE, WEIGHT_LAN_MODE),
        Zone::Tailnet => (TAILNET_NETWORKS, WEIGHT_TAILNET_RULE, WEIGHT_TAILNET_MODE),
        Zone::Internet => (&[], WEIGHT_INTERNET_RULE, WEIGHT_INTERNET_MODE),
    }
}

fn action_for(decision: Decision) -> (FWP_ACTION_TYPE, &'static str) {
    match decision {
        Decision::Allow => (FWP_ACTION_PERMIT, "allow"),
        Decision::Deny => (FWP_ACTION_BLOCK, "block"),
    }
}

pub struct Wfp {
    engine: HANDLE,
    filters: Vec<u64>,
    /// Ids of every filter of ours, read by the net event callback.
    ours: Arc<Mutex<HashSet<u64>>>,
    subscription: Option<(HANDLE, *mut Subscriber)>,
}

// The engine handle may be used from any thread; access is serialized by the Mutex around Wfp.
unsafe impl Send for Wfp {}

fn check(what: &str, code: u32) -> Result<(), String> {
    if code == 0 { Ok(()) } else { Err(format!("{what} failed: {code:#010x}")) }
}

impl Wfp {
    pub fn open() -> Result<Self, String> {
        let name = HSTRING::from("faiawooru");
        let session = FWPM_SESSION0 {
            displayData: FWPM_DISPLAY_DATA0 { name: PWSTR(name.as_ptr() as *mut _), description: PWSTR::null() },
            flags: FWPM_SESSION_FLAG_DYNAMIC,
            // Wait for other transactions instead of failing at once.
            txnWaitTimeoutInMSec: 5000,
            ..Default::default()
        };
        let mut engine = HANDLE::default();
        unsafe {
            check(
                "FwpmEngineOpen0",
                FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, Some(&session), &mut engine),
            )?;
        }
        let sublayer_name = HSTRING::from("faiawooru");
        let sublayer = FWPM_SUBLAYER0 {
            subLayerKey: SUBLAYER_KEY,
            displayData: FWPM_DISPLAY_DATA0 {
                name: PWSTR(sublayer_name.as_ptr() as *mut _),
                description: PWSTR::null(),
            },
            weight: 0x8000,
            ..Default::default()
        };
        unsafe {
            if let Err(e) = check("FwpmSubLayerAdd0", FwpmSubLayerAdd0(engine, &sublayer, None)) {
                let _ = FwpmEngineClose0(engine);
                return Err(e);
            }
            // Drop events are what tells us an app tried; make sure Windows collects them (it does by default).
            let mut on = FWP_VALUE0 { r#type: FWP_UINT32, ..Default::default() };
            on.Anonymous.uint32 = 1;
            let _ = FwpmEngineSetOption0(engine, FWPM_ENGINE_COLLECT_NET_EVENTS, &on);
        }
        Ok(Self { engine, filters: Vec::new(), ours: Arc::new(Mutex::new(HashSet::new())), subscription: None })
    }

    /// Replaces all our filters, in one transaction.
    pub fn apply(&mut self, policy: &Policy, procs: &Procs) -> Result<(), String> {
        unsafe {
            check("FwpmTransactionBegin0", FwpmTransactionBegin0(self.engine, 0))?;
        }
        let result = (|| {
            for &id in &self.filters {
                unsafe {
                    let _ = FwpmFilterDeleteById0(self.engine, id);
                }
            }
            let mut added = Vec::new();
            for layer in LAYERS {
                let v6 = layer == FWPM_LAYER_ALE_AUTH_CONNECT_V6;
                added.push(self.add_loopback(layer)?);
                let zones: Vec<Zone> = Zone::ALL.into_iter().filter(|z| *z != Zone::Tailnet || policy.tailnet).collect();
                // This family's networks of a zone.
                let networks = |zone: Zone| -> Vec<Remote> {
                    zone_networks(zone)
                        .0
                        .iter()
                        .filter_map(|(network, prefix)| {
                            let address = network.parse::<IpAddr>().ok()?;
                            (address.is_ipv6() == v6).then_some(Remote::Network(address, *prefix))
                        })
                        .collect()
                };
                // Each zone's mode, for every app.
                for &zone in &zones {
                    let (_, _, weight) = zone_networks(zone);
                    let (action, what) = match policy.modes.get(zone) {
                        ZoneMode::Allow => (FWP_ACTION_PERMIT, "allow"),
                        ZoneMode::Block | ZoneMode::Ask => (FWP_ACTION_BLOCK, "block"),
                    };
                    let name = format!("{what}: {}", zone.label());
                    if zone == Zone::Internet {
                        // Unmatched traffic goes through anyway, so allowing needs no filter.
                        if action == FWP_ACTION_BLOCK {
                            added.push(self.add_filter(layer, &name, action, weight, &mut [])?);
                        }
                    } else {
                        for remote in networks(zone) {
                            added.push(self.add_remote_filter(layer, &name, remote, action, weight)?);
                        }
                    }
                }
                // Each app's rules per zone.
                for (app, rules) in &policy.rules {
                    for &zone in &zones {
                        let Some(decision) = rules.get(zone) else { continue };
                        let (_, weight, _) = zone_networks(zone);
                        let (action, what) = action_for(decision);
                        let what = format!("{what} {}", zone.label());
                        let remotes = if zone == Zone::Internet { vec![Remote::Any] } else { networks(zone) };
                        for remote in remotes {
                            // A rule for an app that's gone (uninstalled) must not take the others down.
                            match self.add_app_filter(layer, app, remote, action, weight, &what, procs) {
                                Ok(id) => added.push(id),
                                Err(e) => log!("skipping a rule for {app}: {e}"),
                            }
                        }
                    }
                }
                for (app, addresses, decision) in &policy.hosts {
                    let (action, what) = match decision {
                        Decision::Deny => (FWP_ACTION_BLOCK, "block destination"),
                        Decision::Allow => (FWP_ACTION_PERMIT, "allow destination"),
                    };
                    for address in addresses.iter().filter(|a| a.is_ipv6() == v6) {
                        match self.add_app_filter(layer, app, Remote::Address(*address), action, WEIGHT_HOST, what, procs) {
                            Ok(id) => added.push(id),
                            Err(e) => log!("skipping a destination rule for {app}: {e}"),
                        }
                    }
                }
            }
            Ok(added)
        })();
        match result {
            Ok(added) => unsafe {
                check("FwpmTransactionCommit0", FwpmTransactionCommit0(self.engine))?;
                let mut ours = self.ours.lock().unwrap();
                // Keep the old ids a little: drop events for them may still be in flight.
                ours.extend(added.iter().copied());
                self.filters = added;
                Ok(())
            },
            Err(e) => unsafe {
                let _ = FwpmTransactionAbort0(self.engine);
                Err(e)
            },
        }
    }

    fn add_loopback(&self, layer: GUID) -> Result<u64, String> {
        let mut condition = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_FLAGS,
            matchType: FWP_MATCH_FLAGS_ALL_SET,
            conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT32, ..Default::default() },
        };
        condition.conditionValue.Anonymous.uint32 = FWP_CONDITION_FLAG_IS_LOOPBACK;
        self.add_filter(layer, "allow loopback", FWP_ACTION_PERMIT, WEIGHT_LOOPBACK, &mut [condition])
    }

    #[allow(clippy::too_many_arguments)]
    fn add_app_filter(
        &self,
        layer: GUID,
        app: &AppId,
        remote: Remote,
        action: FWP_ACTION_TYPE,
        weight: u8,
        what: &str,
        procs: &Procs,
    ) -> Result<u64, String> {
        let mut app_id = AppIdBlob::new(app, procs)?;
        let mut conditions = vec![FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_ALE_APP_ID,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_BYTE_BLOB_TYPE, ..Default::default() },
        }];
        conditions[0].conditionValue.Anonymous.byteBlob = app_id.blob();
        // A service: also match the service SID in the process token, like Windows Firewall's service rules.
        let mut service_sd = match &app.service {
            Some(service) => Some(ServiceSd::new(service)?),
            None => None,
        };
        if let Some(sd) = service_sd.as_mut() {
            let mut condition = FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_ALE_USER_ID,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_SECURITY_DESCRIPTOR_TYPE, ..Default::default() },
            };
            condition.conditionValue.Anonymous.sd = sd.blob();
            conditions.push(condition);
        }
        // app_id and service_sd back the conditions: alive until the filter is added.
        self.add_with_remote(layer, &format!("{what} {app}"), conditions, remote, action, weight)
    }

    /// A filter for every app, on the remote side only.
    fn add_remote_filter(
        &self,
        layer: GUID,
        what: &str,
        remote: Remote,
        action: FWP_ACTION_TYPE,
        weight: u8,
    ) -> Result<u64, String> {
        self.add_with_remote(layer, what, Vec::new(), remote, action, weight)
    }

    /// Adds `conditions` plus one on the remote address, whose values must outlive FwpmFilterAdd0 (so here).
    fn add_with_remote(
        &self,
        layer: GUID,
        what: &str,
        mut conditions: Vec<FWPM_FILTER_CONDITION0>,
        remote: Remote,
        action: FWP_ACTION_TYPE,
        weight: u8,
    ) -> Result<u64, String> {
        let mut v6_address = FWP_BYTE_ARRAY16::default();
        let mut v4_network = FWP_V4_ADDR_AND_MASK::default();
        let mut v6_network = FWP_V6_ADDR_AND_MASK::default();
        let mut condition = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
            matchType: FWP_MATCH_EQUAL,
            ..Default::default()
        };
        let target = match remote {
            Remote::Any => String::new(),
            Remote::Address(IpAddr::V4(a)) => {
                condition.conditionValue.r#type = FWP_UINT32;
                condition.conditionValue.Anonymous.uint32 = u32::from(a); // host byte order
                conditions.push(condition);
                format!(" → {a}")
            }
            Remote::Address(IpAddr::V6(a)) => {
                v6_address.byteArray16 = a.octets();
                condition.conditionValue.r#type = FWP_BYTE_ARRAY16_TYPE;
                condition.conditionValue.Anonymous.byteArray16 = &mut v6_address;
                conditions.push(condition);
                format!(" → {a}")
            }
            Remote::Network(IpAddr::V4(a), prefix) => {
                v4_network.addr = u32::from(a);
                v4_network.mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) };
                condition.conditionValue.r#type = FWP_V4_ADDR_MASK;
                condition.conditionValue.Anonymous.v4AddrMask = &mut v4_network;
                conditions.push(condition);
                format!(" → {a}/{prefix}")
            }
            Remote::Network(IpAddr::V6(a), prefix) => {
                v6_network.addr = a.octets();
                v6_network.prefixLength = prefix;
                condition.conditionValue.r#type = FWP_V6_ADDR_MASK;
                condition.conditionValue.Anonymous.v6AddrMask = &mut v6_network;
                conditions.push(condition);
                format!(" → {a}/{prefix}")
            }
        };
        self.add_filter(layer, &format!("{what}{target}"), action, weight, &mut conditions)
    }

    fn add_filter(
        &self,
        layer: GUID,
        name: &str,
        action: FWP_ACTION_TYPE,
        weight: u8,
        conditions: &mut [FWPM_FILTER_CONDITION0],
    ) -> Result<u64, String> {
        let name = HSTRING::from(format!("faiawooru: {name}"));
        let mut filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 { name: PWSTR(name.as_ptr() as *mut _), description: PWSTR::null() },
            layerKey: layer,
            subLayerKey: SUBLAYER_KEY,
            weight: FWP_VALUE0 { r#type: FWP_UINT8, ..Default::default() },
            numFilterConditions: conditions.len() as u32,
            filterCondition: if conditions.is_empty() { std::ptr::null_mut() } else { conditions.as_mut_ptr() },
            action: FWPM_ACTION0 { r#type: action, ..Default::default() },
            ..Default::default()
        };
        filter.weight.Anonymous.uint8 = weight;
        let mut id = 0u64;
        unsafe {
            check("FwpmFilterAdd0", FwpmFilterAdd0(self.engine, &filter, None, Some(&mut id)))?;
        }
        Ok(id)
    }

    /// Starts reporting drops by our filters to `engine`.
    pub fn subscribe(&mut self, engine: Arc<Engine>, procs: Arc<Procs>) -> Result<(), String> {
        let (sender, receiver) = mpsc::channel::<Dropped>();
        // The callback runs on an RPC thread and must return quickly; the lookups happen here.
        std::thread::spawn(move || {
            while let Ok(dropped) = receiver.recv() {
                let pid = procs.pid_for_local_port(dropped.protocol, dropped.local_port);
                let app = procs.app_from_wfp(&dropped.app_id, pid);
                engine.connection(&app, pid, dropped.protocol, dropped.local, dropped.remote, dropped.remote_port, Action::Blocked);
            }
        });
        let subscriber = Box::into_raw(Box::new(Subscriber { ours: self.ours.clone(), sender }));
        let mut template = FWPM_NET_EVENT_ENUM_TEMPLATE0::default();
        let subscription = FWPM_NET_EVENT_SUBSCRIPTION0 { enumTemplate: &mut template, ..Default::default() };
        let mut handle = HANDLE::default();
        unsafe {
            let code = FwpmNetEventSubscribe0(
                self.engine,
                &subscription,
                Some(on_net_event),
                Some(subscriber as *const _),
                &mut handle,
            );
            if code != 0 {
                drop(Box::from_raw(subscriber));
                return check("FwpmNetEventSubscribe0", code);
            }
        }
        self.subscription = Some((handle, subscriber));
        Ok(())
    }

    pub fn close(&mut self) {
        unsafe {
            if let Some((handle, subscriber)) = self.subscription.take() {
                let _ = FwpmNetEventUnsubscribe0(self.engine, handle);
                drop(Box::from_raw(subscriber));
            }
            if !self.engine.is_invalid() {
                // Closing a dynamic session deletes the sublayer and every filter in it.
                let _ = FwpmEngineClose0(self.engine);
                self.engine = HANDLE::default();
            }
        }
    }
}

impl Drop for Wfp {
    fn drop(&mut self) {
        self.close();
    }
}

/// What a filter matches on the remote side.
#[derive(Clone, Copy)]
enum Remote {
    Any,
    Address(IpAddr),
    Network(IpAddr, u8),
}

/// What the net event callback hands to the worker thread.
struct Dropped {
    app_id: String,
    protocol: Protocol,
    local: Option<IpAddr>,
    local_port: u16,
    remote: IpAddr,
    remote_port: u16,
}

struct Subscriber {
    ours: Arc<Mutex<HashSet<u64>>>,
    sender: mpsc::Sender<Dropped>,
}

unsafe extern "system" fn on_net_event(context: *mut core::ffi::c_void, event: *const FWPM_NET_EVENT1) {
    let (Some(subscriber), Some(event)) = (unsafe { (context as *const Subscriber).as_ref() }, unsafe { event.as_ref() })
    else {
        return;
    };
    if event.r#type != FWPM_NET_EVENT_TYPE_CLASSIFY_DROP {
        return;
    }
    let Some(drop) = (unsafe { event.Anonymous.classifyDrop.as_ref() }) else { return };
    if !subscriber.ours.lock().map(|o| o.contains(&drop.filterId)).unwrap_or(false) {
        return; // dropped by Windows Firewall or someone else
    }
    let header = &event.header;
    let protocol = match header.ipProtocol {
        6 => Protocol::Tcp,
        17 => Protocol::Udp,
        _ => return,
    };
    let (local, remote) = unsafe {
        if header.ipVersion == FWP_IP_VERSION_V4 {
            (
                IpAddr::V4(Ipv4Addr::from(header.Anonymous1.localAddrV4)),
                IpAddr::V4(Ipv4Addr::from(header.Anonymous2.remoteAddrV4)),
            )
        } else {
            (
                IpAddr::V6(Ipv6Addr::from(header.Anonymous1.localAddrV6.byteArray16)),
                IpAddr::V6(Ipv6Addr::from(header.Anonymous2.remoteAddrV6.byteArray16)),
            )
        }
    };
    let app_id = if header.flags & FWPM_NET_EVENT_FLAG_APP_ID_SET != 0 && !header.appId.data.is_null() {
        let words = unsafe {
            std::slice::from_raw_parts(header.appId.data as *const u16, header.appId.size as usize / 2)
        };
        let end = words.iter().position(|&w| w == 0).unwrap_or(words.len());
        String::from_utf16_lossy(&words[..end])
    } else {
        String::new()
    };
    let _ = subscriber.sender.send(Dropped {
        app_id,
        protocol,
        local: Some(local),
        local_port: header.localPort,
        remote,
        remote_port: header.remotePort,
    });
}

/// The WFP app id of an executable: what `FwpmGetAppIdFromFileName0` returns (the NT device path), or the
/// literal "System" for the kernel.
struct AppIdBlob {
    allocated: *mut FWP_BYTE_BLOB,
    owned: Option<(Vec<u16>, FWP_BYTE_BLOB)>,
}

impl AppIdBlob {
    fn new(app: &AppId, _procs: &Procs) -> Result<Self, String> {
        if app.path.eq_ignore_ascii_case("system") {
            let mut words: Vec<u16> = "System".encode_utf16().chain([0]).collect();
            let blob = FWP_BYTE_BLOB { size: (words.len() * 2) as u32, data: words.as_mut_ptr() as *mut u8 };
            return Ok(Self { allocated: std::ptr::null_mut(), owned: Some((words, blob)) });
        }
        let mut allocated: *mut FWP_BYTE_BLOB = std::ptr::null_mut();
        let path = HSTRING::from(app.path.as_str());
        unsafe {
            check("FwpmGetAppIdFromFileName0", FwpmGetAppIdFromFileName0(&path, &mut allocated))?;
        }
        Ok(Self { allocated, owned: None })
    }

    fn blob(&mut self) -> *mut FWP_BYTE_BLOB {
        match &mut self.owned {
            Some((_, blob)) => blob,
            None => self.allocated,
        }
    }
}

impl Drop for AppIdBlob {
    fn drop(&mut self) {
        if !self.allocated.is_null() {
            unsafe { FwpmFreeMemory0(&mut self.allocated as *mut _ as *mut *mut core::ffi::c_void) };
        }
    }
}

/// A self-relative security descriptor granting "match" to a service's SID (NT SERVICE\<name>).
struct ServiceSd {
    sd: PSECURITY_DESCRIPTOR,
    blob: FWP_BYTE_BLOB,
}

impl ServiceSd {
    fn new(service: &str) -> Result<Self, String> {
        let sid = super::service_sid(service)?;
        // CC = 0x1 = FWP_ACTRL_MATCH_FILTER.
        let sddl = HSTRING::from(format!("D:(A;;CC;;;{sid})"));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let mut size = 0u32;
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, Some(&mut size))
                .map_err(|e| format!("security descriptor for {service}: {e}"))?;
        }
        Ok(Self { sd, blob: FWP_BYTE_BLOB { size, data: sd.0 as *mut u8 } })
    }

    fn blob(&mut self) -> *mut FWP_BYTE_BLOB {
        &mut self.blob
    }
}

impl Drop for ServiceSd {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.sd.0)));
        }
    }
}
