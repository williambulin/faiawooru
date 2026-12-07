//! The frontend's view of the backend: polls the API once a second on a background thread and keeps the
//! latest answers in a GPUI entity the windows observe. Also starts the backend when nothing answers.

use faiawooru_api::{
    AppId, Choice, Client, ClientError, Decision, Destination, TopDestination, Prompt, Request, Status, Traffic, Zone, ZoneMode,
    ZoneModes, ZoneRules,
};
use gpui::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Points per graph (600 s / 150 = 4 s buckets).
pub const GRAPH_POINTS: usize = 150;
const MAX_REQUESTS: usize = 2000;

#[derive(Clone, PartialEq)]
pub enum Connection {
    Connecting,
    /// The backend was started and is expected to answer soon (UAC / polkit prompt in between).
    Starting(Instant),
    Connected,
    Failed(String),
}

pub struct Backend {
    client: Client,
    /// The backend's port on 127.0.0.1 (DEFAULT_PORT unless FAIAWOORU_PORT says otherwise).
    pub port: u16,
    pub connection: Connection,
    pub status: Option<Status>,
    pub traffic: Traffic,
    pub requests: VecDeque<Request>,
    pub prompts: Vec<Prompt>,
    /// The interface tab: `None` for all.
    pub interface: Option<String>,
    /// Bumped on every poll, so views can tell new data from old.
    pub generation: u64,
    /// App icons by executable path; `None` when the backend has none.
    pub icons: HashMap<String, Option<Arc<Image>>>,
    icons_loading: bool,
    /// Whether this frontend starts at login (the backend's own entry is in `status.autostart`).
    pub login: bool,
    /// Apps whose destination list is open; their destinations are polled with the rest.
    pub expanded: HashSet<AppId>,
    pub destinations: HashMap<AppId, Vec<Destination>>,
    /// Why an app's destinations couldn't be loaded.
    pub destination_errors: HashMap<AppId, String>,
    /// Destination rules set from the request list this session, to show them there: (app, host) → decision.
    pub host_decisions: HashMap<(AppId, String), Decision>,
    /// Apps put out of the way with the eye button: dimmed and listed last. Kept in `hidden-apps.txt`.
    pub hidden: std::collections::HashSet<AppId>,
    /// This app's own settings (the backend's are in `status`). Kept in `ui-settings.txt`.
    pub ui: UiSettings,
    /// Every destination by host, polled while a panel shows them (`watch_top`).
    pub top: Option<Vec<TopDestination>>,
    pub watch_top: bool,
    started_daemon: bool,
    _poll: Task<()>,
}

struct Poll {
    status: Result<Status, ClientError>,
    traffic: Option<Traffic>,
    prompts: Option<Vec<Prompt>>,
    requests: Option<Vec<Request>>,
    destinations: Vec<(AppId, Vec<Destination>)>,
    top: Option<Vec<TopDestination>>,
}

impl Backend {
    pub fn new(token: String, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            loop {
                let Some((client, interface, after, expanded, watch_top)) = this
                    .read_with(cx, |b, _| {
                        (
                            b.client.clone(),
                            b.interface.clone(),
                            b.requests.back().map(|r| r.id).unwrap_or(0),
                            b.expanded.iter().cloned().collect::<Vec<_>>(),
                            b.watch_top,
                        )
                    })
                    .ok()
                else {
                    return;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let status = client.status();
                        if status.is_err() {
                            return Poll {
                                status,
                                traffic: None,
                                prompts: None,
                                requests: None,
                                destinations: Vec::new(),
                                top: None,
                            };
                        }
                        Poll {
                            status,
                            traffic: client.traffic(interface.as_deref(), GRAPH_POINTS).ok(),
                            prompts: client.prompts().ok(),
                            requests: client.requests(after, 1000).ok(),
                            destinations: expanded
                                .into_iter()
                                .filter_map(|app| client.destinations(&app).ok().map(|d| (app, d)))
                                .collect(),
                            top: watch_top.then(|| client.top_destinations().ok()).flatten(),
                        }
                    })
                    .await;
                if this.update(cx, |b, cx| b.apply(result, cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        });
        // FAIAWOORU_PORT: talk to a backend on another port (a `--demo` one, say) and never start one.
        let port = std::env::var("FAIAWOORU_PORT").ok();
        Self {
            port: port.as_deref().and_then(|p| p.parse().ok()).unwrap_or(faiawooru_api::DEFAULT_PORT),
            client: match &port {
                Some(port) => Client::new(format!("http://127.0.0.1:{port}"), token),
                None => Client::local(token),
            },
            connection: Connection::Connecting,
            status: None,
            traffic: Traffic::default(),
            requests: VecDeque::new(),
            prompts: Vec::new(),
            interface: None,
            generation: 0,
            icons: HashMap::new(),
            icons_loading: false,
            login: crate::platform::login::enabled(),
            expanded: HashSet::new(),
            destinations: HashMap::new(),
            destination_errors: HashMap::new(),
            host_decisions: HashMap::new(),
            hidden: load_hidden(),
            ui: UiSettings::load(),
            top: None,
            watch_top: false,
            started_daemon: port.is_some(),
            _poll: poll,
        }
    }

    fn apply(&mut self, poll: Poll, cx: &mut Context<Self>) {
        match poll.status {
            Ok(status) => {
                self.connection = Connection::Connected;
                // The interface tab may have disappeared (VPN disconnected).
                if let Some(id) = &self.interface {
                    if !status.interfaces.iter().any(|i| &i.id == id) {
                        self.interface = None;
                    }
                }
                // A different backend (restarted, rebuilt): what it couldn't give before, it may now.
                if self.status.as_ref().is_none_or(|old| old.api != status.api) {
                    self.icons.retain(|_, icon| icon.is_some());
                    self.destination_errors.clear();
                }
                self.status = Some(status);
            }
            Err(ClientError::Unreachable(e)) => {
                self.status = None;
                match &self.connection {
                    Connection::Starting(at) if at.elapsed() < Duration::from_secs(60) => {}
                    Connection::Starting(_) => {
                        self.connection = Connection::Failed(format!(
                            "The backend didn't start ({e}). Is faiawooru-daemon next to faiawooru?"
                        ))
                    }
                    _ if !self.started_daemon => {
                        self.started_daemon = true;
                        self.connection = Connection::Starting(Instant::now());
                        if let Err(e) = crate::platform::launch_daemon() {
                            self.connection = Connection::Failed(e);
                        }
                    }
                    _ => self.connection = Connection::Failed(format!("Lost the backend: {e}")),
                }
            }
            Err(ClientError::Api(code, e)) => {
                self.status = None;
                self.connection = Connection::Failed(if code == 401 {
                    "The backend rejected our token (it was started by another user or session).".into()
                } else {
                    e
                });
            }
        }
        if let Some(traffic) = poll.traffic {
            if traffic.interface == self.interface {
                self.traffic = traffic;
            }
        }
        if let Some(prompts) = poll.prompts {
            self.prompts = prompts;
        }
        if let Some(top) = poll.top {
            self.top = Some(top);
        }
        for (app, destinations) in poll.destinations {
            if self.expanded.contains(&app) {
                self.destination_errors.remove(&app);
                self.destinations.insert(app, destinations);
            }
        }
        if let Some(requests) = poll.requests {
            self.requests.extend(requests);
            while self.requests.len() > MAX_REQUESTS {
                self.requests.pop_front();
            }
        }
        self.generation += 1;
        self.fetch_icons(cx);
        let entity = cx.entity();
        // After this update: opening the window renders it, and rendering reads this entity.
        cx.defer(move |cx| crate::prompt::sync(entity, cx));
        cx.notify();
    }

    /// Fetches the icons of the listed apps that aren't known yet, a batch at a time.
    fn fetch_icons(&mut self, cx: &mut Context<Self>) {
        // A backend from before /icon answers 404 for everything; don't remember that as "no icon".
        if self.icons_loading || self.status.is_none() || self.outdated() {
            return;
        }
        let missing: Vec<String> = self
            .traffic
            .apps
            .iter()
            .map(|a| a.app.path.clone())
            .filter(|p| !self.icons.contains_key(p))
            .collect::<HashSet<_>>()
            .into_iter()
            .take(24)
            .collect();
        if missing.is_empty() {
            return;
        }
        self.icons_loading = true;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let fetched = cx
                .background_executor()
                .spawn(async move {
                    missing.into_iter().filter_map(|p| client.icon(&p).ok().map(|icon| (p, icon))).collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |b, cx| {
                b.icons_loading = false;
                for (path, icon) in fetched {
                    let image = icon.and_then(|(bytes, kind)| {
                        let format = if kind.contains("svg") {
                            ImageFormat::Svg
                        } else if kind.contains("png") {
                            ImageFormat::Png
                        } else {
                            return None;
                        };
                        Some(Arc::new(Image::from_bytes(format, bytes)))
                    });
                    b.icons.insert(path, image);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Start at login": this frontend's login item, and the backend's own entry where it has one.
    pub fn autostart(&self) -> bool {
        self.login && self.status.as_ref().and_then(|s| s.autostart).unwrap_or(true)
    }

    pub fn set_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Err(e) = crate::platform::login::set(enabled) {
            eprintln!("faiawooru: could not change the login item: {e}");
        }
        self.login = crate::platform::login::enabled();
        if let Some(status) = self.status.as_mut().filter(|s| s.autostart.is_some()) {
            status.autostart = Some(enabled);
        }
        self.act(cx, move |c| c.set_autostart(enabled), |b, status, _| b.status = Some(status));
    }

    pub fn set_stall(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(status) = self.status.as_mut() {
            status.stall = enabled;
        }
        self.act(cx, move |c| c.set_stall(enabled), |b, status, _| b.status = Some(status));
    }

    /// Tries to start the backend again after a failure.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        // With FAIAWOORU_PORT the backend is someone else's to start.
        self.started_daemon = std::env::var_os("FAIAWOORU_PORT").is_some();
        self.connection = Connection::Connecting;
        cx.notify();
    }

    pub fn modes(&self) -> ZoneModes {
        self.status.as_ref().map(|s| s.modes).unwrap_or_default()
    }

    /// The zones in use: the tailnet only while a Tailscale adapter is present.
    pub fn zones(&self) -> Vec<Zone> {
        let tailnet = self.status.as_ref().is_some_and(|s| s.tailnet);
        Zone::ALL.into_iter().filter(|z| *z != Zone::Tailnet || tailnet).collect()
    }

    pub fn select_interface(&mut self, interface: Option<String>, cx: &mut Context<Self>) {
        if self.interface != interface {
            self.interface = interface;
            self.traffic = Traffic { interface: self.interface.clone(), ..Default::default() };
            cx.notify();
        }
    }

    /// Runs a request off the UI thread, then applies what comes back.
    fn act<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        request: impl FnOnce(&Client) -> Result<T, ClientError> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { request(&client) }).await;
            let _ = this.update(cx, |b, cx| {
                match result {
                    Ok(value) => done(b, value, cx),
                    Err(e) => eprintln!("faiawooru: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_zone_mode(&mut self, zone: Zone, mode: ZoneMode, cx: &mut Context<Self>) {
        if let Some(status) = self.status.as_mut() {
            status.modes.set(zone, mode); // right away, the poll confirms
        }
        self.act(cx, move |c| c.set_zone_mode(zone, mode), |b, status, _| b.status = Some(status));
    }

    /// The app's rule for `zone` (every zone when `None`).
    pub fn set_rule(&mut self, app: AppId, zone: Option<Zone>, decision: Option<Decision>, cx: &mut Context<Self>) {
        for entry in self.traffic.apps.iter_mut().filter(|a| a.app == app) {
            match zone {
                Some(zone) => entry.rules.set(zone, decision),
                None => entry.rules = ZoneRules::all(decision),
            }
        }
        // Deciding about an app in a zone answers its prompts there (the backend does the same).
        if decision.is_some() {
            self.prompts.retain(|p| !(p.app == app && zone.is_none_or(|z| z == p.zone)));
        }
        self.act(cx, move |c| c.set_rule(app, zone, decision), |_, _, _| {});
    }

    /// Opens or closes an app's destination list.
    pub fn toggle_expanded(&mut self, app: AppId, cx: &mut Context<Self>) {
        if self.expanded.remove(&app) {
            self.destinations.remove(&app);
            cx.notify();
            return;
        }
        self.expanded.insert(app.clone());
        self.destination_errors.remove(&app);
        cx.notify();
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let key = app.clone();
            let result = cx.background_executor().spawn(async move { client.destinations(&app) }).await;
            let _ = this.update(cx, |b, cx| {
                if b.expanded.contains(&key) {
                    match result {
                        Ok(list) => {
                            b.destinations.insert(key, list);
                        }
                        Err(e) => {
                            b.destination_errors.insert(key, e.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the backend is older than this frontend (it was started from an older build).
    pub fn outdated(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.api < faiawooru_api::API_VERSION)
    }

    /// Stops the backend and starts it again (from the executable next to this one), e.g. after a rebuild.
    pub fn restart_backend(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.connection = Connection::Connecting;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let _ = cx.background_executor().spawn(async move { client.shutdown() }).await;
            // Give it a moment to let go of the port before the next poll starts a new one.
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |b, cx| b.retry(cx));
        })
        .detach();
    }

    pub fn set_host_rule(&mut self, app: AppId, host: String, decision: Option<Decision>, cx: &mut Context<Self>) {
        match decision {
            Some(d) => self.host_decisions.insert((app.clone(), host.clone()), d),
            None => self.host_decisions.remove(&(app.clone(), host.clone())),
        };
        if let Some(list) = self.destinations.get_mut(&app) {
            for destination in list.iter_mut().filter(|d| d.host == host) {
                destination.rule = decision;
            }
        }
        for destination in self.top.iter_mut().flatten().filter(|d| d.app == app && d.host == host) {
            destination.rule = decision;
        }
        self.settle_prompts(&app, &host, |d| d.rule = decision, cx);
        let key = app.clone();
        self.act(cx, move |c| c.set_host_rule(app, host, decision), move |b, list, _| {
            if b.expanded.contains(&key) {
                b.destinations.insert(key, list);
            }
        });
    }

    /// A temporary allow of `host` for `app`, for `minutes`; 0 ends it.
    pub fn allow_host_for(&mut self, app: AppId, host: String, minutes: u32, cx: &mut Context<Self>) {
        let until = (minutes > 0).then(|| faiawooru_api::now_ms() + u64::from(minutes) * 60_000);
        if let Some(list) = self.destinations.get_mut(&app) {
            for destination in list.iter_mut().filter(|d| d.host == host) {
                destination.allowed_until_ms = until;
            }
        }
        for destination in self.top.iter_mut().flatten().filter(|d| d.app == app && d.host == host) {
            destination.allowed_until_ms = until;
        }
        self.settle_prompts(&app, &host, |d| d.allowed_until_ms = until, cx);
        cx.notify();
        let key = app.clone();
        self.act(cx, move |c| c.allow_host_for(app, host, minutes), move |b, list, _| {
            if b.expanded.contains(&key) {
                b.destinations.insert(key, list);
            }
        });
    }

    /// Applies a change to `app`'s prompt destinations for `host`; prompts with every destination decided go
    /// (as the backend does).
    fn settle_prompts(
        &mut self,
        app: &AppId,
        host: &str,
        change: impl Fn(&mut faiawooru_api::PromptDestination),
        cx: &mut Context<Self>,
    ) {
        let now = faiawooru_api::now_ms();
        for prompt in self.prompts.iter_mut().filter(|p| p.app == *app) {
            for destination in prompt.destinations.iter_mut().filter(|d| d.host == host) {
                change(destination);
            }
        }
        let before = self.prompts.len();
        self.prompts.retain(|p| p.app != *app || p.destinations.is_empty() || p.destinations.iter().any(|d| !d.decided(now)));
        if self.prompts.len() != before {
            let entity = cx.entity();
            cx.defer(move |cx| crate::prompt::sync(entity, cx));
        }
    }

    pub fn answer(&mut self, prompt: u64, choice: Choice, cx: &mut Context<Self>) {
        self.prompts.retain(|p| p.id != prompt);
        let entity = cx.entity();
        // After this update: opening the window renders it, and rendering reads this entity.
        cx.defer(move |cx| crate::prompt::sync(entity, cx));
        self.act(cx, move |c| c.answer(prompt, choice), |_, _, _| {});
    }

    pub fn set_ui(&mut self, ui: UiSettings, cx: &mut Context<Self>) {
        self.ui = ui;
        ui.save();
        cx.notify();
    }

    pub fn toggle_hidden(&mut self, app: AppId, cx: &mut Context<Self>) {
        if !self.hidden.remove(&app) {
            self.hidden.insert(app);
        }
        save_hidden(&self.hidden);
        cx.notify();
    }

    /// Stops the backend (and so the firewall), then quits.
    pub fn shutdown_and_quit(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |_, cx| {
            let _ = cx.background_executor().spawn(async move { client.shutdown() }).await;
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }
}

/// The API token, created on first run in a file only this user can read.
pub fn load_or_create_token() -> Result<String, String> {
    let path = faiawooru_api::token_path().ok_or("no config directory")?;
    if let Ok(token) = std::fs::read_to_string(&path) {
        let token = token.trim().to_string();
        if token.len() >= 32 {
            return Ok(token);
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| e.to_string())?;
        file.write_all(token.as_bytes()).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, &token).map_err(|e| e.to_string())?;
    Ok(token)
}

/// `hidden-apps.txt` next to the token: one app per line, `path` or `path<TAB>service`.
fn hidden_path() -> Option<std::path::PathBuf> {
    faiawooru_api::token_path().and_then(|p| p.parent().map(|d| d.join("hidden-apps.txt")))
}

fn load_hidden() -> std::collections::HashSet<AppId> {
    let Some(text) = hidden_path().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Default::default();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| match line.split_once('\t') {
            Some((path, service)) => AppId { path: path.to_string(), service: Some(service.to_string()) },
            None => AppId { path: line.to_string(), service: None },
        })
        .collect()
}

fn save_hidden(hidden: &std::collections::HashSet<AppId>) {
    let Some(path) = hidden_path() else { return };
    let mut lines: Vec<String> = hidden
        .iter()
        .map(|a| match &a.service {
            Some(service) => format!("{}\t{service}", a.path),
            None => a.path.clone(),
        })
        .collect();
    lines.sort();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, lines.join("\n"));
}

/// The app's own settings, in `ui-settings.txt` next to the token: `key=true|false` lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiSettings {
    /// The prompt lists each destination with its own switch (else one line sums them up).
    pub prompt_destinations: bool,
    /// The prompt shows the app's rule per zone (else only Block / Allow for the asked zone).
    pub prompt_zones: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self { prompt_destinations: true, prompt_zones: true }
    }
}

impl UiSettings {
    fn path() -> Option<std::path::PathBuf> {
        faiawooru_api::token_path().and_then(|p| p.parent().map(|d| d.join("ui-settings.txt")))
    }

    fn load() -> Self {
        let mut settings = Self::default();
        let text = Self::path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let on = value.trim() == "true";
            match key.trim() {
                "prompt_destinations" => settings.prompt_destinations = on,
                "prompt_zones" => settings.prompt_zones = on,
                _ => {}
            }
        }
        settings
    }

    fn save(self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = format!("prompt_destinations={}\nprompt_zones={}\n", self.prompt_destinations, self.prompt_zones);
        let _ = std::fs::write(path, text);
    }
}
