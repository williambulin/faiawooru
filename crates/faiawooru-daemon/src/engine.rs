//! Everything the backend knows, independent of the platform: rules and the zone modes (persisted), per-app and
//! per-interface traffic history, the request log, pending prompts and a small DNS cache.
//!
//! Platform backends feed it events (`traffic`, `connection`, `dns`) from their own threads, ask it for
//! decisions (`decision_for`), and are told to re-apply the firewall whenever the rules or the mode change.

use crate::store::{Seen, Store, Usage};
use faiawooru_api::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};

/// What a platform has to provide.
pub trait Backend: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    /// Makes the firewall match the policy. Called at start and after every change.
    fn apply(&self, policy: &Policy) -> Result<(), String>;
    /// The interfaces with their cumulative (rx, tx) byte counters.
    fn interfaces(&self) -> Vec<(Interface, u64, u64)>;
    /// Called once a second before the history moves on (for backends that poll).
    fn tick(&self, _engine: &Engine) {}
    /// A friendly name for an app.
    fn friendly_name(&self, app: &AppId) -> String {
        app.service.clone().unwrap_or_else(|| app.file_name().to_string())
    }
    /// Removes everything the firewall added. Must be safe to call twice.
    fn shutdown(&self);
}

/// What the firewall should do, for backends that install filters ahead of time (Windows; Linux decides per
/// connection through `Engine::verdict` instead).
#[allow(dead_code)]
pub struct Policy {
    pub modes: ZoneModes,
    /// Whether the tailnet zone is active: without it, tailnet addresses are part of the internet.
    pub tailnet: bool,
    pub rules: HashMap<AppId, ZoneRules>,
    /// Destination rules, with the addresses their host covers right now (from the DNS answers seen).
    pub hosts: Vec<(AppId, Vec<IpAddr>, Decision)>,
}

const MAX_REQUESTS: usize = 5000;
/// Destinations listed per prompt.
const MAX_PROMPT_DESTINATIONS: usize = 100;
/// Destinations remembered per app.
const MAX_DESTINATIONS: usize = 300;

/// Whether a destination rule's `host` (a name, covering its subdomains, or an address) covers a connection to
/// `remote`, whose name (from DNS) may be known.
fn host_matches(host: &str, remote: IpAddr, name: Option<&str>) -> bool {
    if let Ok(address) = host.parse::<IpAddr>() {
        return address == remote;
    }
    name.is_some_and(|name| name_matches(host, name))
}

fn name_matches(host: &str, name: &str) -> bool {
    let (host, name) = (host.to_ascii_lowercase(), name.to_ascii_lowercase());
    name == host || name.ends_with(&format!(".{host}"))
}

const MAX_DNS: usize = 20000;
/// Seconds without traffic or rule after which an app disappears from the list.
const FORGET_AFTER_MS: u64 = HISTORY_SECONDS as u64 * 1000;

/// Seconds of (rx, tx), oldest first, always `HISTORY_SECONDS` long.
#[derive(Clone)]
struct Ring {
    rx: VecDeque<u64>,
    tx: VecDeque<u64>,
}

impl Ring {
    fn new() -> Self {
        Self { rx: VecDeque::from(vec![0; HISTORY_SECONDS]), tx: VecDeque::from(vec![0; HISTORY_SECONDS]) }
    }

    fn push(&mut self, rx: u64, tx: u64) {
        self.rx.pop_front();
        self.tx.pop_front();
        self.rx.push_back(rx);
        self.tx.push_back(tx);
    }

    fn is_empty(&self) -> bool {
        self.rx.iter().chain(&self.tx).all(|&v| v == 0)
    }
}

/// Sums rings and folds them into `points` buckets.
fn series<'a>(rings: impl Iterator<Item = &'a Ring>, points: usize) -> (Series, u64, u64) {
    let points = points.clamp(1, HISTORY_SECONDS);
    let per = HISTORY_SECONDS.div_ceil(points);
    let mut rx = vec![0u64; HISTORY_SECONDS];
    let mut tx = vec![0u64; HISTORY_SECONDS];
    for ring in rings {
        for (i, (r, t)) in ring.rx.iter().zip(&ring.tx).enumerate() {
            rx[i] += r;
            tx[i] += t;
        }
    }
    let (rx_rate, tx_rate) = (rx[HISTORY_SECONDS - 1], tx[HISTORY_SECONDS - 1]);
    // Buckets aligned to the newest second, so the last bucket is always complete.
    let fold = |v: &[u64]| -> Vec<u64> {
        let mut out: Vec<u64> = v.rchunks(per).map(|c| c.iter().sum()).collect();
        out.reverse();
        out
    };
    (Series { bucket_seconds: per as u32, rx: fold(&rx), tx: fold(&tx) }, rx_rate, tx_rate)
}

struct AppStats {
    name: String,
    /// Per interface id ("" when the interface is unknown).
    history: HashMap<String, Ring>,
    /// Bytes in the second being counted.
    current: HashMap<String, (u64, u64)>,
    last_seen_ms: u64,
    blocked_attempts: u64,
    /// Connections per second, for the count over the window.
    connects: VecDeque<u32>,
    current_connects: u32,
}

impl AppStats {
    fn new(name: String) -> Self {
        Self {
            name,
            history: HashMap::new(),
            current: HashMap::new(),
            last_seen_ms: now_ms(),
            blocked_attempts: 0,
            connects: VecDeque::from(vec![0; HISTORY_SECONDS]),
            current_connects: 0,
        }
    }
}

struct InterfaceStats {
    info: Interface,
    ring: Ring,
    last: Option<(u64, u64)>,
}

#[derive(Default)]
struct State {
    modes: ZoneModes,
    /// A Tailscale adapter is present, so the tailnet zone is active.
    tailnet: bool,
    stall: bool,
    /// Cached: asking the OS takes a process launch.
    autostart: Option<bool>,
    /// Lifetime bytes per app, persisted.
    usage: HashMap<AppId, Usage>,
    usage_dirty: bool,
    /// Destination rules per app: host (name or address) → decision.
    host_rules: HashMap<AppId, HashMap<String, Decision>>,
    /// Temporary allows per app: host → until (unix ms). Not saved: a restart ends them.
    temp_allows: HashMap<AppId, HashMap<String, u64>>,
    /// Blocked attempts per second, oldest first, `HISTORY_SECONDS` long; and in the current second.
    blocked: VecDeque<u64>,
    blocked_now: u64,
    /// A DNS answer gave a ruled host a new address: the firewall needs it (done on the next tick).
    reapply_pending: bool,
    ticks: u64,
    rules: HashMap<AppId, ZoneRules>,
    names: HashMap<AppId, String>,
    apps: HashMap<AppId, AppStats>,
    interfaces: Vec<InterfaceStats>,
    /// Local address → interface id.
    local_addresses: HashMap<IpAddr, String>,
    requests: VecDeque<Request>,
    next_request: u64,
    prompts: Vec<Prompt>,
    next_prompt: u64,
    /// Apps and zones whose prompt was skipped: not asked about again until the backend restarts (they stay
    /// blocked).
    skipped: HashSet<(AppId, Zone)>,
    dns: HashMap<IpAddr, String>,
    dns_order: VecDeque<IpAddr>,
    error: Option<String>,
}

impl State {
    /// The app's own rule for `zone` (a rule for a whole executable also covers its services).
    fn app_rule(&self, app: &AppId, zone: Zone) -> Option<Decision> {
        self.rules.get(app).and_then(|r| r.get(zone)).or_else(|| {
            app.service.as_ref().and_then(|_| self.rules.get(&AppId::exe(app.path.clone())).and_then(|r| r.get(zone)))
        })
    }

    fn zone(&self, remote: IpAddr) -> Zone {
        zone_of(remote, self.tailnet)
    }

    /// A prompt destination's own rule and temporary allow (set on exactly its host).
    fn prompt_destination_state(&self, app: &AppId, host: &str) -> (Option<Decision>, Option<u64>) {
        let now = now_ms();
        (
            self.host_rules.get(app).and_then(|r| r.get(host).copied()),
            self.temp_allows.get(app).and_then(|t| t.get(host).copied()).filter(|until| *until > now),
        )
    }

    /// Fills in the destinations' rules, and drops `app`'s prompts whose destinations are all decided.
    fn settle_prompts(&mut self, app: &AppId) {
        let now = now_ms();
        let mut prompts = std::mem::take(&mut self.prompts);
        for prompt in prompts.iter_mut().filter(|p| p.app == *app) {
            for d in &mut prompt.destinations {
                (d.rule, d.allowed_until_ms) = self.prompt_destination_state(app, &d.host);
            }
        }
        prompts.retain(|p| p.app != *app || p.destinations.iter().any(|d| !d.decided(now)));
        self.prompts = prompts;
    }

    /// The most specific destination rule of the app (or its executable) covering `remote`.
    fn host_rule(&self, app: &AppId, remote: IpAddr) -> Option<Decision> {
        let name = self.dns.get(&remote).map(String::as_str);
        let exe = app.service.as_ref().map(|_| AppId::exe(app.path.clone()));
        // A temporary allow wins while it lasts: it was asked for on purpose, for now.
        let now = now_ms();
        let temporary = [Some(app), exe.as_ref()].into_iter().flatten().any(|a| {
            self.temp_allows
                .get(a)
                .is_some_and(|t| t.iter().any(|(host, until)| *until > now && host_matches(host, remote, name)))
        });
        if temporary {
            return Some(Decision::Allow);
        }
        [Some(app), exe.as_ref()].into_iter().flatten().find_map(|a| {
            self.host_rules
                .get(a)?
                .iter()
                .filter(|(host, _)| host_matches(host, remote, name))
                .max_by_key(|(host, _)| host.len())
                .map(|(_, decision)| *decision)
        })
    }

    /// (allowed, to be asked about): the most specific destination rule, else the app's rule for the zone, else
    /// the zone's mode.
    fn verdict(&self, app: &AppId, remote: IpAddr) -> (bool, bool) {
        if remote.is_loopback() {
            return (true, false);
        }
        let zone = self.zone(remote);
        match self.host_rule(app, remote).or_else(|| self.app_rule(app, zone)) {
            Some(decision) => (decision == Decision::Allow, false),
            None => match self.modes.get(zone) {
                ZoneMode::Allow => (true, false),
                ZoneMode::Block => (false, false),
                ZoneMode::Ask => (false, true),
            },
        }
    }
}

pub struct Engine {
    state: Mutex<State>,
    backend: OnceLock<Box<dyn Backend>>,
    store: Store,
}

impl Engine {
    pub fn new(store: Store) -> Self {
        let saved = store.load();
        let rules = saved.rules();
        let state = State {
            modes: saved.modes(),
            stall: saved.stall,
            autostart: crate::autostart::enabled(),
            usage: store.load_usage().into_iter().map(|u| (u.app.clone(), u)).collect(),
            host_rules: {
                let mut map: HashMap<AppId, HashMap<String, Decision>> = HashMap::new();
                for rule in &saved.host_rules {
                    map.entry(rule.app.clone()).or_default().insert(rule.host.clone(), rule.decision);
                }
                map
            },
            blocked: VecDeque::from(vec![0; HISTORY_SECONDS]),
            rules: rules.iter().map(|r| (r.app.clone(), r.zones)).collect(),
            names: rules.iter().map(|r| (r.app.clone(), r.name.clone())).collect(),
            next_request: 1,
            next_prompt: 1,
            ..Default::default()
        };
        Self { state: Mutex::new(state), backend: OnceLock::new(), store }
    }

    pub fn set_backend(&self, backend: Box<dyn Backend>) {
        let _ = self.backend.set(backend);
        self.refresh_interfaces();
        self.reapply();
    }

    fn backend(&self) -> Option<&dyn Backend> {
        self.backend.get().map(|b| b.as_ref())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- what backends call --------------------------------------------------------------------------------

    /// Whether blocked connections should be dropped silently (time out) rather than refused.
    pub fn stall(&self) -> bool {
        self.lock().stall
    }

    /// Whether a new connection from `app` to `remote` may go out right now: the most specific destination rule,
    /// else the app's rule for the zone, else the zone's mode.
    pub fn verdict(&self, app: &AppId, remote: IpAddr) -> bool {
        self.lock().verdict(app, remote).0
    }

    /// Bytes moved by `app`. `local` picks the interface.
    pub fn record_traffic(&self, app: &AppId, local: Option<IpAddr>, rx: u64, tx: u64) {
        let name = self.name_for(app);
        let mut state = self.lock();
        let iface = local.and_then(|a| state.local_addresses.get(&a).cloned()).unwrap_or_default();
        let now = now_ms();
        let stats = state.apps.entry(app.clone()).or_insert_with(|| AppStats::new(name.clone()));
        let entry = stats.current.entry(iface).or_default();
        entry.0 += rx;
        entry.1 += tx;
        stats.last_seen_ms = now;
        if rx + tx > 0 {
            let usage = state.usage.entry(app.clone()).or_insert_with(|| Usage {
                app: app.clone(),
                name,
                first_seen_ms: now,
                ..Default::default()
            });
            usage.rx += rx;
            usage.tx += tx;
            usage.last_seen_ms = now;
            state.usage_dirty = true;
        }
    }

    fn save_usage(&self) {
        let usage: Vec<Usage> = {
            let mut state = self.lock();
            if !state.usage_dirty {
                return;
            }
            state.usage_dirty = false;
            state.usage.values().cloned().collect()
        };
        self.store.save_usage(&usage);
    }

    /// A new connection (or a blocked attempt). Logs it, and asks the user when enforcing and the app has no
    /// rule yet.
    #[allow(clippy::too_many_arguments)]
    pub fn connection(
        &self,
        app: &AppId,
        pid: Option<u32>,
        protocol: Protocol,
        local: Option<IpAddr>,
        remote: IpAddr,
        port: u16,
        action: Action,
    ) {
        if remote.is_loopback() {
            return;
        }
        let name = self.name_for(app);
        let mut state = self.lock();
        let interface = local.and_then(|a| state.local_addresses.get(&a).cloned());
        let host = state.dns.get(&remote).cloned();
        let now = now_ms();

        let stats = state.apps.entry(app.clone()).or_insert_with(|| AppStats::new(name.clone()));
        stats.last_seen_ms = now;
        stats.current_connects += 1;
        if action == Action::Blocked {
            stats.blocked_attempts += 1;
            state.blocked_now += 1;
        }

        // Where it went, kept with its lifetime usage.
        {
            let usage = state.usage.entry(app.clone()).or_insert_with(|| Usage {
                app: app.clone(),
                name: name.clone(),
                first_seen_ms: now,
                last_seen_ms: now,
                ..Default::default()
            });
            let key = host.clone().unwrap_or_else(|| remote.to_string());
            let index = match usage.destinations.iter().position(|d| d.host == key) {
                Some(i) => i,
                None => {
                    if usage.destinations.len() >= MAX_DESTINATIONS {
                        if let Some(oldest) =
                            usage.destinations.iter().enumerate().min_by_key(|(_, d)| d.last_ms).map(|(i, _)| i)
                        {
                            usage.destinations.swap_remove(oldest);
                        }
                    }
                    usage.destinations.push(Seen { host: key, ..Default::default() });
                    usage.destinations.len() - 1
                }
            };
            let seen = &mut usage.destinations[index];
            seen.attempts += 1;
            if action == Action::Blocked {
                seen.blocked += 1;
            }
            seen.last_ms = now;
            let address = remote.to_string();
            if !seen.addresses.contains(&address) {
                if seen.addresses.len() >= 8 {
                    seen.addresses.remove(0);
                }
                seen.addresses.push(address);
            }
            state.usage_dirty = true;
        }

        // Blocked attempts repeat (TCP retries); log each flow once a second at most.
        let duplicate = state.requests.iter().rev().take(50).any(|r| {
            r.app == *app && r.remote == remote.to_string() && r.port == port && r.action == action && now - r.time_ms < 1000
        });
        if !duplicate {
            let id = state.next_request;
            state.next_request += 1;
            let zone = state.zone(remote);
            state.requests.push_back(Request {
                id,
                time_ms: now,
                app: app.clone(),
                name: name.clone(),
                pid,
                protocol,
                remote: remote.to_string(),
                port,
                host: host.clone(),
                interface,
                action,
                zone,
            });
            if state.requests.len() > MAX_REQUESTS {
                state.requests.pop_front();
            }
        }

        let ask = state.verdict(app, remote).1;
        let zone = state.zone(remote);
        if action == Action::Blocked && ask && !state.skipped.contains(&(app.clone(), zone)) {
            let key = host.clone().unwrap_or_else(|| remote.to_string());
            let (rule, allowed_until_ms) = state.prompt_destination_state(app, &key);
            let destination = PromptDestination {
                host: key,
                remote: remote.to_string(),
                port,
                protocol,
                attempts: 1,
                last_ms: now,
                rule,
                allowed_until_ms,
            };
            if let Some(prompt) = state.prompts.iter_mut().find(|p| p.app == *app && p.zone == zone) {
                prompt.attempts += 1;
                let full = prompt.destinations.len() >= MAX_PROMPT_DESTINATIONS;
                match prompt.destinations.iter_mut().find(|d| d.host == destination.host) {
                    Some(d) => {
                        d.attempts += 1;
                        d.last_ms = now;
                        d.remote = destination.remote;
                        d.port = port;
                    }
                    None if !full => {
                        log!("asking about {app} ({name}) → also {remote}:{port}");
                        prompt.destinations.push(destination);
                    }
                    None => {}
                }
            } else {
                let id = state.next_prompt;
                state.next_prompt += 1;
                log!("asking about {app} ({name}) → {remote}:{port}");
                state.prompts.push(Prompt {
                    id,
                    app: app.clone(),
                    name,
                    time_ms: now,
                    protocol,
                    remote: remote.to_string(),
                    port,
                    host,
                    zone,
                    attempts: 1,
                    destinations: vec![destination],
                });
            }
        }
    }

    /// A DNS answer: `host` resolved to `addresses`.
    pub fn dns(&self, host: &str, addresses: impl IntoIterator<Item = IpAddr>) {
        let host = host.trim_end_matches('.').to_string();
        if host.is_empty() {
            return;
        }
        let mut state = self.lock();
        let ruled = state
            .host_rules
            .values()
            .flat_map(|r| r.keys())
            .chain(state.temp_allows.values().flat_map(|t| t.keys()))
            .any(|h| name_matches(h, &host));
        for address in addresses {
            let previous = state.dns.insert(address, host.clone());
            if ruled && previous.as_deref() != Some(host.as_str()) {
                state.reapply_pending = true;
            }
            if previous.is_none() {
                state.dns_order.push_back(address);
                if state.dns_order.len() > MAX_DNS {
                    if let Some(old) = state.dns_order.pop_front() {
                        state.dns.remove(&old);
                    }
                }
            }
        }
    }

    fn name_for(&self, app: &AppId) -> String {
        if let Some(name) = self.lock().names.get(app) {
            return name.clone();
        }
        // Outside the lock: may read version resources from disk.
        let name = self.backend().map(|b| b.friendly_name(app)).unwrap_or_else(|| app.file_name().to_string());
        self.lock().names.insert(app.clone(), name.clone());
        name
    }

    // ---- housekeeping -----------------------------------------------------------------------------------------

    fn refresh_interfaces(&self) {
        let Some(backend) = self.backend() else { return };
        let list = backend.interfaces();
        let mut state = self.lock();
        let mut local_addresses = HashMap::new();
        let mut next = Vec::with_capacity(list.len());
        for (info, rx, tx) in list {
            for address in &info.addresses {
                if let Ok(ip) = address.parse::<IpAddr>() {
                    local_addresses.insert(ip, info.id.clone());
                }
            }
            let previous = state.interfaces.iter().position(|i| i.info.id == info.id);
            let mut stats = match previous {
                Some(i) => state.interfaces.swap_remove(i),
                None => InterfaceStats { info: info.clone(), ring: Ring::new(), last: None },
            };
            stats.info = info;
            let (drx, dtx) = match stats.last {
                Some((lrx, ltx)) => (rx.saturating_sub(lrx), tx.saturating_sub(ltx)),
                None => (0, 0),
            };
            stats.last = Some((rx, tx));
            stats.ring.push(drx, dtx);
            next.push(stats);
        }
        next.sort_by(|a, b| {
            let rank = |k: InterfaceKind| match k {
                InterfaceKind::Ethernet => 0,
                InterfaceKind::Wifi => 1,
                InterfaceKind::Cellular => 2,
                InterfaceKind::Vpn => 3,
                InterfaceKind::Other => 4,
                InterfaceKind::Loopback => 5,
            };
            (rank(a.info.kind), &a.info.name).cmp(&(rank(b.info.kind), &b.info.name))
        });
        let tailnet = next.iter().any(|i| i.info.up && i.info.name.to_lowercase().contains("tailscale"));
        if tailnet != state.tailnet {
            log!("tailnet zone: {}", if tailnet { "active" } else { "inactive" });
            state.tailnet = tailnet;
            state.reapply_pending = true;
            state.prompts.clear();
        }
        state.interfaces = next;
        state.local_addresses = local_addresses;
    }

    /// Moves every history one second on. Called once a second.
    pub fn tick(&self) {
        if let Some(backend) = self.backend() {
            backend.tick(self);
        }
        self.refresh_interfaces();
        let now = now_ms();
        let mut state = self.lock();
        // Temporary allows that ran out: the firewall drops them (on the reapply below).
        let before = state.temp_allows.values().map(HashMap::len).sum::<usize>();
        state.temp_allows.retain(|app, hosts| {
            hosts.retain(|host, until| {
                let keep = *until > now;
                if !keep {
                    log!("temporary allow ended: {app} {host}");
                }
                keep
            });
            !hosts.is_empty()
        });
        if state.temp_allows.values().map(HashMap::len).sum::<usize>() != before {
            state.reapply_pending = true;
        }
        let State { apps, rules, .. } = &mut *state;
        for stats in apps.values_mut() {
            let current = std::mem::take(&mut stats.current);
            for iface in current.keys() {
                stats.history.entry(iface.clone()).or_insert_with(Ring::new);
            }
            for (iface, ring) in stats.history.iter_mut() {
                let (rx, tx) = current.get(iface).copied().unwrap_or((0, 0));
                ring.push(rx, tx);
            }
            stats.history.retain(|_, ring| !ring.is_empty());
            stats.connects.pop_front();
            stats.connects.push_back(std::mem::take(&mut stats.current_connects));
        }
        apps.retain(|app, stats| {
            rules.contains_key(app) || !stats.history.is_empty() || now - stats.last_seen_ms < FORGET_AFTER_MS
        });
        let blocked = std::mem::take(&mut state.blocked_now);
        state.blocked.pop_front();
        state.blocked.push_back(blocked);
        state.ticks += 1;
        let save = state.ticks % 60 == 0;
        let reapply = std::mem::take(&mut state.reapply_pending);
        drop(state);
        if reapply {
            self.reapply();
        }
        if save {
            self.save_usage();
        }
    }

    fn reapply(&self) {
        let policy = {
            let state = self.lock();
            let mut hosts = Vec::new();
            // The destination rules, with temporary allows over them (the same host gets one filter, not two).
            let mut merged: HashMap<&AppId, HashMap<&String, Decision>> = HashMap::new();
            for (app, rules) in &state.host_rules {
                merged.entry(app).or_default().extend(rules.iter().map(|(h, d)| (h, *d)));
            }
            for (app, allows) in &state.temp_allows {
                merged.entry(app).or_default().extend(allows.keys().map(|h| (h, Decision::Allow)));
            }
            for (app, rules) in merged {
                for (host, decision) in &rules {
                    let addresses: Vec<IpAddr> = match host.parse::<IpAddr>() {
                        Ok(address) => vec![address],
                        Err(_) => state.dns.iter().filter(|(_, n)| name_matches(host, n)).map(|(a, _)| *a).collect(),
                    };
                    if !addresses.is_empty() {
                        hosts.push((app.clone(), addresses, *decision));
                    }
                }
            }
            Policy { modes: state.modes, tailnet: state.tailnet, rules: state.rules.clone(), hosts }
        };
        let result = match self.backend() {
            Some(backend) => backend.apply(&policy),
            None => Ok(()),
        };
        if let Err(e) = &result {
            log!("could not apply the firewall: {e}");
        }
        self.lock().error = result.err();
    }

    fn save(&self) {
        let state = self.lock();
        let rules = state
            .rules
            .iter()
            .map(|(app, zones)| Rule {
                app: app.clone(),
                name: state.names.get(app).cloned().unwrap_or_else(|| app.file_name().to_string()),
                zones: *zones,
            })
            .collect();
        let (modes, stall) = (state.modes, state.stall);
        let host_rules = state
            .host_rules
            .iter()
            .flat_map(|(app, rules)| {
                rules.iter().map(|(host, decision)| HostRule { app: app.clone(), host: host.clone(), decision: *decision })
            })
            .collect();
        drop(state);
        self.store.save(modes, rules, stall, host_rules);
    }

    /// `--demo`: pretend to enforce (ask in every zone), so blocked attempts turn into prompts (the backend still
    /// blocks nothing).
    pub fn demo_enforce(&self) {
        let mut state = self.lock();
        if state.modes == ZoneModes::default() {
            state.modes = ZoneModes::all(ZoneMode::Ask);
        }
    }

    pub fn shutdown(&self) {
        self.save_usage();
        if let Some(backend) = self.backend() {
            backend.shutdown();
        }
    }

    // ---- the API ----------------------------------------------------------------------------------------------

    pub fn status(&self) -> Status {
        let capabilities = self.backend().map(|b| b.capabilities()).unwrap_or_default();
        let state = self.lock();
        Status {
            version: env!("CARGO_PKG_VERSION").into(),
            api: API_VERSION,
            modes: state.modes,
            tailnet: state.tailnet,
            capabilities,
            interfaces: state.interfaces.iter().map(|i| i.info.clone()).collect(),
            pending_prompts: state.prompts.len(),
            autostart: state.autostart,
            stall: state.stall,
            error: state.error.clone(),
        }
    }

    pub fn set_zone_mode(&self, zone: Zone, mode: ZoneMode) -> Result<Status, String> {
        if mode != ZoneMode::Allow && !self.backend().is_some_and(|b| b.capabilities().can_block) {
            return Err("this backend can't block connections".into());
        }
        {
            let mut state = self.lock();
            if state.modes.get(zone) == mode {
                drop(state);
                return Ok(self.status());
            }
            log!("{zone:?}: {mode:?}");
            state.modes.set(zone, mode);
            if mode != ZoneMode::Ask {
                state.prompts.retain(|p| p.zone != zone);
            }
        }
        self.save();
        self.reapply();
        Ok(self.status())
    }

    pub fn set_stall(&self, enabled: bool) -> Result<Status, String> {
        if enabled && !self.backend().is_some_and(|b| b.capabilities().can_stall) {
            return Err("this backend can't make blocked connections time out".into());
        }
        log!("time out blocked connections: {enabled}");
        self.lock().stall = enabled;
        self.save();
        Ok(self.status())
    }

    pub fn set_autostart(&self, enabled: bool) -> Result<Status, String> {
        let result = crate::autostart::set(enabled);
        let now = crate::autostart::enabled();
        self.lock().autostart = now;
        result.map(|()| {
            log!("start at login: {enabled}");
            self.status()
        })
    }

    /// An app's icon, for paths the backend has seen (so the API can't be used to probe the file system).
    pub fn icon(&self, path: &str) -> Option<std::sync::Arc<crate::icons::Icon>> {
        let known = {
            let state = self.lock();
            state.apps.keys().chain(state.rules.keys()).chain(state.usage.keys()).any(|a| a.path == path)
        };
        known.then(|| crate::icons::get(path)).flatten()
    }

    pub fn traffic(&self, interface: Option<&str>, points: usize) -> Traffic {
        let state = self.lock();
        let (total, rx_rate, tx_rate) = match interface {
            Some(id) => series(state.interfaces.iter().filter(|i| i.info.id == id).map(|i| &i.ring), points),
            None => series(
                state.interfaces.iter().filter(|i| i.info.kind != InterfaceKind::Loopback).map(|i| &i.ring),
                points,
            ),
        };
        let mut apps: Vec<AppTraffic> = state
            .apps
            .iter()
            .filter_map(|(app, stats)| {
                let rings: Vec<&Ring> = match interface {
                    Some(id) => stats.history.get(id).into_iter().collect(),
                    None => stats.history.values().collect(),
                };
                if interface.is_some() && rings.is_empty() {
                    return None;
                }
                let (history, rx_rate, tx_rate) = series(rings.iter().copied(), points);
                Some(AppTraffic {
                    app: app.clone(),
                    name: stats.name.clone(),
                    rules: state.rules.get(app).copied().unwrap_or_default(),
                    rx_rate,
                    tx_rate,
                    rx_total: history.rx.iter().sum(),
                    tx_total: history.tx.iter().sum(),
                    host_rules: state.host_rules.get(app).map_or(0, |r| r.len() as u32),
                    lifetime_rx: state.usage.get(app).map_or(0, |u| u.rx),
                    lifetime_tx: state.usage.get(app).map_or(0, |u| u.tx),
                    history,
                    last_seen_ms: stats.last_seen_ms,
                    blocked_attempts: stats.blocked_attempts,
                    connections: stats.connects.iter().sum(),
                })
            })
            .collect();
        // Apps with a rule or past traffic but none now still show up (on "all"), so they can be switched.
        if interface.is_none() {
            let idle = state.rules.keys().chain(state.usage.keys()).collect::<HashSet<_>>();
            for app in idle {
                if !state.apps.contains_key(app) {
                    let usage = state.usage.get(app);
                    apps.push(AppTraffic {
                        app: app.clone(),
                        name: state
                            .names
                            .get(app)
                            .cloned()
                            .or_else(|| usage.map(|u| u.name.clone()))
                            .unwrap_or_else(|| app.file_name().to_string()),
                        rules: state.rules.get(app).copied().unwrap_or_default(),
                        lifetime_rx: usage.map_or(0, |u| u.rx),
                        lifetime_tx: usage.map_or(0, |u| u.tx),
                        rx_rate: 0,
                        tx_rate: 0,
                        rx_total: 0,
                        tx_total: 0,
                        host_rules: state.host_rules.get(app).map_or(0, |r| r.len() as u32),
                        history: series(std::iter::empty(), points).0,
                        last_seen_ms: usage.map_or(0, |u| u.last_seen_ms),
                        blocked_attempts: 0,
                        connections: 0,
                    });
                }
            }
        }
        apps.sort_by(|a, b| {
            (b.rx_total + b.tx_total)
                .cmp(&(a.rx_total + a.tx_total))
                .then(b.last_seen_ms.cmp(&a.last_seen_ms))
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let per = HISTORY_SECONDS.div_ceil(points.clamp(1, HISTORY_SECONDS));
        let blocked: Vec<u64> = state.blocked.iter().copied().collect();
        let mut blocked: Vec<u64> = blocked.rchunks(per).map(|c| c.iter().sum()).collect();
        blocked.reverse();
        Traffic { interface: interface.map(String::from), total, rx_rate, tx_rate, apps, blocked }
    }

    /// Newest last; only those after `after`, at most `limit` (the newest ones).
    pub fn requests(&self, after: u64, limit: usize) -> Vec<Request> {
        let state = self.lock();
        let mut out: Vec<Request> = state.requests.iter().rev().take_while(|r| r.id > after).take(limit).cloned().collect();
        out.reverse();
        // Names may have resolved after the request was logged.
        for request in &mut out {
            if request.host.is_none() {
                if let Ok(ip) = request.remote.parse::<IpAddr>() {
                    request.host = state.dns.get(&ip).cloned();
                }
            }
        }
        out
    }

    pub fn prompts(&self) -> Vec<Prompt> {
        let state = self.lock();
        let mut prompts = state.prompts.clone();
        for prompt in &mut prompts {
            for d in &mut prompt.destinations {
                (d.rule, d.allowed_until_ms) = state.prompt_destination_state(&prompt.app, &d.host);
            }
        }
        prompts
    }

    pub fn answer(&self, id: u64, choice: Choice) -> Result<(), String> {
        let (prompt, host) = {
            let mut state = self.lock();
            let index = state.prompts.iter().position(|p| p.id == id).ok_or("no such prompt")?;
            let prompt = state.prompts.remove(index);
            state.names.insert(prompt.app.clone(), prompt.name.clone());
            let host = prompt.host.clone().unwrap_or_else(|| prompt.remote.clone());
            log!("answer for {} ({}): {choice:?} {host}", prompt.app, prompt.name);
            if choice == Choice::Skip {
                state.skipped.insert((prompt.app.clone(), prompt.zone));
            }
            (prompt, host)
        };
        match choice {
            Choice::AllowAll => drop(self.set_rules(prompt.app, ZoneRules::all(Some(Decision::Allow)))),
            Choice::AllowOnly(zone) => {
                let mut rules = ZoneRules::all(Some(Decision::Deny));
                rules.set(zone, Some(Decision::Allow));
                drop(self.set_rules(prompt.app, rules))
            }
            Choice::BlockAll => drop(self.set_rules(prompt.app, ZoneRules::all(Some(Decision::Deny)))),
            // Only the destination: the app itself stays undecided, so somewhere new is asked about again.
            Choice::AllowHost => drop(self.set_host_rule(prompt.app, host, Some(Decision::Allow))),
            Choice::BlockHost => drop(self.set_host_rule(prompt.app, host, Some(Decision::Deny))),
            Choice::AllowHostFor(minutes) => drop(self.allow_host_for(prompt.app, host, minutes)),
            Choice::Skip => {}
        }
        Ok(())
    }

    /// Where `app` connected or tried to, newest first, with the destination rules (also those for places not
    /// seen yet).
    pub fn destinations(&self, app: &AppId) -> Vec<Destination> {
        let state = self.lock();
        let rules = state.host_rules.get(app);
        let temp = state.temp_allows.get(app);
        let mut list: Vec<Destination> = state
            .usage
            .get(app)
            .map(|u| {
                u.destinations
                    .iter()
                    .map(|d| Destination {
                        host: d.host.clone(),
                        addresses: d.addresses.clone(),
                        attempts: d.attempts,
                        blocked: d.blocked,
                        last_ms: d.last_ms,
                        rule: rules.and_then(|r| r.get(&d.host).copied()),
                        allowed_until_ms: temp.and_then(|t| t.get(&d.host).copied()),
                        zone: d
                            .addresses
                            .last()
                            .or(Some(&d.host))
                            .and_then(|a| a.parse::<IpAddr>().ok())
                            .map_or(Zone::Internet, |a| state.zone(a)),
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (host, decision) in rules.into_iter().flatten() {
            if !list.iter().any(|d| &d.host == host) {
                list.push(Destination {
                    host: host.clone(),
                    addresses: Vec::new(),
                    attempts: 0,
                    blocked: 0,
                    last_ms: 0,
                    rule: Some(*decision),
                    allowed_until_ms: temp.and_then(|t| t.get(host).copied()),
                    zone: host.parse::<IpAddr>().map_or(Zone::Internet, |a| state.zone(a)),
                });
            }
        }
        list.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then(a.host.cmp(&b.host)));
        list
    }

    /// Every app's destinations (one entry per app and host), most attempts first.
    pub fn top_destinations(&self) -> Vec<TopDestination> {
        let state = self.lock();
        let mut list = Vec::new();
        for usage in state.usage.values() {
            let rules = state.host_rules.get(&usage.app);
            let temp = state.temp_allows.get(&usage.app);
            let name = state.names.get(&usage.app).cloned().unwrap_or_else(|| usage.name.clone());
            for seen in &usage.destinations {
                list.push(TopDestination {
                    app: usage.app.clone(),
                    name: name.clone(),
                    host: seen.host.clone(),
                    addresses: seen.addresses.clone(),
                    zone: seen
                        .addresses
                        .last()
                        .or(Some(&seen.host))
                        .and_then(|a| a.parse::<IpAddr>().ok())
                        .map_or(Zone::Internet, |a| state.zone(a)),
                    attempts: seen.attempts,
                    blocked: seen.blocked,
                    last_ms: seen.last_ms,
                    rule: rules.and_then(|r| r.get(&seen.host).copied()),
                    allowed_until_ms: temp.and_then(|t| t.get(&seen.host).copied()),
                });
            }
        }
        list.sort_by(|a, b| b.attempts.cmp(&a.attempts).then(a.host.cmp(&b.host)).then(a.name.cmp(&b.name)));
        list
    }

    /// Allows `host` for `app` for `minutes` (1 minute to a day), without a rule: afterwards it's back to the rules,
    /// and so asked about again. `minutes: 0` ends it now.
    pub fn allow_host_for(&self, app: AppId, host: String, minutes: u32) -> Vec<Destination> {
        {
            let mut state = self.lock();
            if minutes == 0 {
                log!("temporary allow ended: {app} {host}");
                if let Some(allows) = state.temp_allows.get_mut(&app) {
                    allows.remove(&host);
                    if allows.is_empty() {
                        state.temp_allows.remove(&app);
                    }
                }
            } else {
                let minutes = minutes.min(24 * 60);
                log!("temporary allow: {app} {host} for {minutes} min");
                let until = now_ms() + u64::from(minutes) * 60_000;
                state.temp_allows.entry(app.clone()).or_default().insert(host, until);
            }
            // A prompt goes once all its destinations are decided.
            state.settle_prompts(&app);
        }
        self.reapply();
        self.destinations(&app)
    }

    pub fn set_host_rule(&self, app: AppId, host: String, decision: Option<Decision>) -> Vec<Destination> {
        {
            let mut state = self.lock();
            log!("destination rule: {app} {host} → {decision:?}");
            match decision {
                Some(d) => {
                    state.host_rules.entry(app.clone()).or_default().insert(host, d);
                }
                None => {
                    if let Some(rules) = state.host_rules.get_mut(&app) {
                        rules.remove(&host);
                        if rules.is_empty() {
                            state.host_rules.remove(&app);
                        }
                    }
                }
            }
            // A prompt goes once all its destinations are decided.
            state.settle_prompts(&app);
        }
        self.save();
        self.reapply();
        self.destinations(&app)
    }

    pub fn rules(&self) -> Vec<Rule> {
        let state = self.lock();
        let mut rules: Vec<Rule> = state
            .rules
            .iter()
            .map(|(app, zones)| Rule {
                app: app.clone(),
                name: state.names.get(app).cloned().unwrap_or_else(|| app.file_name().to_string()),
                zones: *zones,
            })
            .collect();
        rules.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        rules
    }

    /// The app's rule for `zone`, or for every zone when `None`.
    pub fn set_rule(&self, app: AppId, zone: Option<Zone>, decision: Option<Decision>) -> Vec<Rule> {
        let mut rules = self.lock().rules.get(&app).copied().unwrap_or_default();
        match zone {
            Some(zone) => rules.set(zone, decision),
            None => rules = ZoneRules::all(decision),
        }
        self.set_rules(app, rules)
    }

    fn set_rules(&self, app: AppId, rules: ZoneRules) -> Vec<Rule> {
        let name = self.name_for(&app);
        {
            let mut state = self.lock();
            log!("rule: {app} ({name}) → {rules:?}");
            if rules.is_empty() {
                state.rules.remove(&app);
            } else {
                state.rules.insert(app.clone(), rules);
            }
            // Deciding about an app in a zone answers its prompt about that zone.
            state.prompts.retain(|p| !(p.app == app && rules.get(p.zone).is_some()));
        }
        self.save();
        self.reapply();
        self.rules()
    }
}
