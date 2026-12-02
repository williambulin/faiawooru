//! Everything the backend knows, independent of the platform: rules and the mode (persisted), per-app and
//! per-interface traffic history, the request log, pending prompts and a small DNS cache.
//!
//! Platform backends feed it events (`traffic`, `connection`, `dns`) from their own threads, ask it for
//! decisions (`decision_for`), and are told to re-apply the firewall whenever the rules or the mode change.

use crate::store::Store;
use faiawooru_api::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};

/// What a platform has to provide.
pub trait Backend: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    /// Makes the firewall match `mode` and `rules`. Called at start and after every change.
    fn apply(&self, mode: Mode, rules: &HashMap<AppId, Decision>) -> Result<(), String>;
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

const MAX_REQUESTS: usize = 5000;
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
    mode: Mode,
    rules: HashMap<AppId, Decision>,
    names: HashMap<AppId, String>,
    apps: HashMap<AppId, AppStats>,
    interfaces: Vec<InterfaceStats>,
    /// Local address → interface id.
    local_addresses: HashMap<IpAddr, String>,
    requests: VecDeque<Request>,
    next_request: u64,
    prompts: Vec<Prompt>,
    next_prompt: u64,
    dns: HashMap<IpAddr, String>,
    dns_order: VecDeque<IpAddr>,
    error: Option<String>,
}

pub struct Engine {
    state: Mutex<State>,
    backend: OnceLock<Box<dyn Backend>>,
    store: Store,
}

impl Engine {
    pub fn new(store: Store) -> Self {
        let saved = store.load();
        let state = State {
            mode: saved.mode,
            rules: saved.rules.iter().map(|r| (r.app.clone(), r.decision)).collect(),
            names: saved.rules.iter().map(|r| (r.app.clone(), r.name.clone())).collect(),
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

    pub fn mode(&self) -> Mode {
        self.lock().mode
    }

    pub fn decision_for(&self, app: &AppId) -> Option<Decision> {
        let state = self.lock();
        state.rules.get(app).copied().or_else(|| {
            // A rule for the whole executable also covers its services.
            app.service.as_ref().and_then(|_| state.rules.get(&AppId::exe(app.path.clone())).copied())
        })
    }

    /// Whether a new connection from `app` may go out right now.
    pub fn allows(&self, app: &AppId) -> bool {
        match self.decision_for(app) {
            Some(decision) => decision == Decision::Allow,
            None => self.mode() == Mode::AllowAll,
        }
    }

    /// Bytes moved by `app`. `local` picks the interface.
    pub fn record_traffic(&self, app: &AppId, local: Option<IpAddr>, rx: u64, tx: u64) {
        let name = self.name_for(app);
        let mut state = self.lock();
        let iface = local.and_then(|a| state.local_addresses.get(&a).cloned()).unwrap_or_default();
        let stats = state.apps.entry(app.clone()).or_insert_with(|| AppStats::new(name));
        let entry = stats.current.entry(iface).or_default();
        entry.0 += rx;
        entry.1 += tx;
        stats.last_seen_ms = now_ms();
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
        }

        // Blocked attempts repeat (TCP retries); log each flow once a second at most.
        let duplicate = state.requests.iter().rev().take(50).any(|r| {
            r.app == *app && r.remote == remote.to_string() && r.port == port && r.action == action && now - r.time_ms < 1000
        });
        if !duplicate {
            let id = state.next_request;
            state.next_request += 1;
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
            });
            if state.requests.len() > MAX_REQUESTS {
                state.requests.pop_front();
            }
        }

        let undecided = !state.rules.contains_key(app)
            && !app.service.as_ref().is_some_and(|_| state.rules.contains_key(&AppId::exe(app.path.clone())));
        if action == Action::Blocked && state.mode == Mode::Enforce && undecided {
            if let Some(prompt) = state.prompts.iter_mut().find(|p| p.app == *app) {
                prompt.attempts += 1;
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
                    attempts: 1,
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
        for address in addresses {
            if state.dns.insert(address, host.clone()).is_none() {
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
    }

    fn reapply(&self) {
        let (mode, rules) = {
            let state = self.lock();
            (state.mode, state.rules.clone())
        };
        let result = match self.backend() {
            Some(backend) => backend.apply(mode, &rules),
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
            .map(|(app, decision)| Rule {
                app: app.clone(),
                name: state.names.get(app).cloned().unwrap_or_else(|| app.file_name().to_string()),
                decision: *decision,
            })
            .collect();
        let mode = state.mode;
        drop(state);
        self.store.save(mode, rules);
    }

    /// `--demo`: pretend to enforce, so blocked attempts turn into prompts (the backend still blocks nothing).
    pub fn demo_enforce(&self) {
        self.lock().mode = Mode::Enforce;
    }

    pub fn shutdown(&self) {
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
            mode: state.mode,
            capabilities,
            interfaces: state.interfaces.iter().map(|i| i.info.clone()).collect(),
            pending_prompts: state.prompts.len(),
            error: state.error.clone(),
        }
    }

    pub fn set_mode(&self, mode: Mode) -> Result<Status, String> {
        if mode == Mode::Enforce && !self.backend().is_some_and(|b| b.capabilities().can_block) {
            return Err("this backend can't block connections, so it can't enforce".into());
        }
        {
            let mut state = self.lock();
            if state.mode == mode {
                drop(state);
                return Ok(self.status());
            }
            log!("mode: {mode:?}");
            state.mode = mode;
            if mode == Mode::AllowAll {
                state.prompts.clear();
            }
        }
        self.save();
        self.reapply();
        Ok(self.status())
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
                    rule: state.rules.get(app).copied(),
                    rx_rate,
                    tx_rate,
                    rx_total: history.rx.iter().sum(),
                    tx_total: history.tx.iter().sum(),
                    history,
                    last_seen_ms: stats.last_seen_ms,
                    blocked_attempts: stats.blocked_attempts,
                    connections: stats.connects.iter().sum(),
                })
            })
            .collect();
        // Apps with a rule but no traffic yet still show up (on "all"), so they can be switched.
        if interface.is_none() {
            for (app, decision) in &state.rules {
                if !state.apps.contains_key(app) {
                    apps.push(AppTraffic {
                        app: app.clone(),
                        name: state.names.get(app).cloned().unwrap_or_else(|| app.file_name().to_string()),
                        rule: Some(*decision),
                        rx_rate: 0,
                        tx_rate: 0,
                        rx_total: 0,
                        tx_total: 0,
                        history: series(std::iter::empty(), points).0,
                        last_seen_ms: 0,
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
        Traffic { interface: interface.map(String::from), total, rx_rate, tx_rate, apps }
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
        self.lock().prompts.clone()
    }

    pub fn answer(&self, id: u64, decision: Decision) -> Result<(), String> {
        let app = {
            let mut state = self.lock();
            let index = state.prompts.iter().position(|p| p.id == id).ok_or("no such prompt")?;
            let prompt = state.prompts.remove(index);
            state.names.insert(prompt.app.clone(), prompt.name.clone());
            prompt.app
        };
        self.set_rule(app, Some(decision));
        Ok(())
    }

    pub fn rules(&self) -> Vec<Rule> {
        let state = self.lock();
        let mut rules: Vec<Rule> = state
            .rules
            .iter()
            .map(|(app, decision)| Rule {
                app: app.clone(),
                name: state.names.get(app).cloned().unwrap_or_else(|| app.file_name().to_string()),
                decision: *decision,
            })
            .collect();
        rules.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        rules
    }

    pub fn set_rule(&self, app: AppId, decision: Option<Decision>) -> Vec<Rule> {
        let name = self.name_for(&app);
        {
            let mut state = self.lock();
            log!("rule: {app} ({name}) → {decision:?}");
            match decision {
                Some(d) => {
                    state.rules.insert(app.clone(), d);
                }
                None => {
                    state.rules.remove(&app);
                }
            }
            // Deciding about an app answers its prompt too.
            let covered: HashSet<AppId> = state.rules.keys().cloned().collect();
            state.prompts.retain(|p| !covered.contains(&p.app));
        }
        self.save();
        self.reapply();
        self.rules()
    }
}
