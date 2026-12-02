//! The frontend's view of the backend: polls the API once a second on a background thread and keeps the
//! latest answers in a GPUI entity the windows observe. Also starts the backend when nothing answers.

use faiawooru_api::{
    AppId, Client, ClientError, Decision, Mode, Prompt, Request, Status, Traffic,
};
use gpui::*;
use std::collections::VecDeque;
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
    pub connection: Connection,
    pub status: Option<Status>,
    pub traffic: Traffic,
    pub requests: VecDeque<Request>,
    pub prompts: Vec<Prompt>,
    /// The interface tab: `None` for all.
    pub interface: Option<String>,
    /// Bumped on every poll, so views can tell new data from old.
    pub generation: u64,
    started_daemon: bool,
    _poll: Task<()>,
}

struct Poll {
    status: Result<Status, ClientError>,
    traffic: Option<Traffic>,
    prompts: Option<Vec<Prompt>>,
    requests: Option<Vec<Request>>,
}

impl Backend {
    pub fn new(token: String, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            loop {
                let Some((client, interface, after)) = this
                    .read_with(cx, |b, _| {
                        (b.client.clone(), b.interface.clone(), b.requests.back().map(|r| r.id).unwrap_or(0))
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
                            return Poll { status, traffic: None, prompts: None, requests: None };
                        }
                        Poll {
                            status,
                            traffic: client.traffic(interface.as_deref(), GRAPH_POINTS).ok(),
                            prompts: client.prompts().ok(),
                            requests: client.requests(after, 1000).ok(),
                        }
                    })
                    .await;
                if this.update(cx, |b, cx| b.apply(result, cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        });
        Self {
            client: Client::local(token),
            connection: Connection::Connecting,
            status: None,
            traffic: Traffic::default(),
            requests: VecDeque::new(),
            prompts: Vec::new(),
            interface: None,
            generation: 0,
            started_daemon: false,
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
        if let Some(requests) = poll.requests {
            self.requests.extend(requests);
            while self.requests.len() > MAX_REQUESTS {
                self.requests.pop_front();
            }
        }
        self.generation += 1;
        let entity = cx.entity();
        // After this update: opening the window renders it, and rendering reads this entity.
        cx.defer(move |cx| crate::prompt::sync(entity, cx));
        cx.notify();
    }

    /// Tries to start the backend again after a failure.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.started_daemon = false;
        self.connection = Connection::Connecting;
        cx.notify();
    }

    pub fn mode(&self) -> Mode {
        self.status.as_ref().map(|s| s.mode).unwrap_or_default()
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

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if let Some(status) = self.status.as_mut() {
            status.mode = mode; // right away, the poll confirms
        }
        self.act(cx, move |c| c.set_mode(mode), |b, status, _| b.status = Some(status));
    }

    pub fn set_rule(&mut self, app: AppId, decision: Option<Decision>, cx: &mut Context<Self>) {
        for entry in self.traffic.apps.iter_mut().filter(|a| a.app == app) {
            entry.rule = decision;
        }
        self.act(cx, move |c| c.set_rule(app, decision), |_, _, _| {});
    }

    pub fn answer(&mut self, prompt: u64, decision: Decision, cx: &mut Context<Self>) {
        self.prompts.retain(|p| p.id != prompt);
        let entity = cx.entity();
        // After this update: opening the window renders it, and rendering reads this entity.
        cx.defer(move |cx| crate::prompt::sync(entity, cx));
        self.act(cx, move |c| c.answer(prompt, decision), |_, _, _| {});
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
