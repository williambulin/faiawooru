//! The faiawooru backend API: the types both sides exchange as JSON, and (feature `client`) a small blocking
//! client. The backend (`faiawooru-daemon`) serves it over HTTP; the GPUI frontend is just one client of it, so
//! another computer can manage a machine later on. For now the backend only listens on, and only answers,
//! loopback.
//!
//! Every request carries `Authorization: Bearer <token>`. The token lives in a file only the user can read
//! (see [`token_path`]) so that other users and sandboxed processes can't ask the backend to let them out.
//!
//! Endpoints (all under `/api/v1`):
//!
//! | method | path                 | body / query                       | returns              |
//! |--------|----------------------|------------------------------------|----------------------|
//! | GET    | `/status`            |                                    | [`Status`]           |
//! | PUT    | `/mode`              | [`SetMode`]                        | [`Status`]           |
//! | GET    | `/traffic`           | `?interface=<id>&points=<n>`       | [`Traffic`]          |
//! | GET    | `/requests`          | `?after=<id>&limit=<n>`            | `Vec<`[`Request`]`>` |
//! | GET    | `/prompts`           |                                    | `Vec<`[`Prompt`]`>`  |
//! | POST   | `/prompts/<id>`      | [`Answer`]                         | `()`                 |
//! | GET    | `/rules`             |                                    | `Vec<`[`Rule`]`>`    |
//! | PUT    | `/rules`             | [`SetRule`]                        | `Vec<`[`Rule`]`>`    |
//! | PUT    | `/autostart`         | [`SetAutostart`]                   | [`Status`]           |
//! | PUT    | `/stall`             | [`SetStall`]                       | [`Status`]           |
//! | GET    | `/destinations`      | `?path=<exe>&service=<name>`       | `Vec<`[`Destination`]`>` |
//! | PUT    | `/destinations`      | [`SetHostRule`]                    | `Vec<`[`Destination`]`>` |
//! | GET    | `/icon`              | `?path=<executable>`               | PNG / SVG bytes      |
//! | POST   | `/shutdown`          |                                    | `()`                 |

use serde::{Deserialize, Serialize};
use std::fmt;

/// Where the backend listens unless told otherwise.
pub const DEFAULT_PORT: u16 = 47390;

/// Bumped whenever endpoints or fields are added, so a frontend can tell it is talking to an older backend.
/// 1: the first API (also what a backend without the field reports). 2: autostart, icons, stall, lifetime usage,
/// destinations and destination rules, local-only rules, prompt choices. 3: `Choice::Skip`; AllowHost / BlockHost
/// only set the destination rule.
pub const API_VERSION: u32 = 3;

/// Seconds of history the backend keeps per app and per interface.
pub const HISTORY_SECONDS: usize = 600;

/// What happens to apps without a rule.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Nothing is blocked unless it has a deny rule. Apps are only recorded. The default, so starting
    /// faiawooru never cuts the connection by surprise.
    #[default]
    AllowAll,
    /// Everything without an allow rule is blocked, system services included, and the user is asked.
    Enforce,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
    /// Only the local network: private and link-local addresses, multicast, and Tailscale (100.64.0.0/10,
    /// fd7a:115c:a1e0::/48). Not used for destination rules.
    Local,
}

/// The local network as `Decision::Local` means it: (address, prefix length).
pub const LOCAL_NETWORKS: &[(&str, u8)] = &[
    ("10.0.0.0", 8),
    ("172.16.0.0", 12),
    ("192.168.0.0", 16),
    ("169.254.0.0", 16),
    ("100.64.0.0", 10),
    ("224.0.0.0", 4),
    ("255.255.255.255", 32),
    ("fc00::", 7),
    ("fe80::", 10),
    ("ff00::", 8),
];

/// Whether `address` is in [`LOCAL_NETWORKS`] (or loopback).
pub fn is_local(address: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    if address.is_loopback() {
        return true;
    }
    LOCAL_NETWORKS.iter().any(|(network, prefix)| match (address, network.parse::<IpAddr>()) {
        (IpAddr::V4(a), Ok(IpAddr::V4(n))) => {
            let mask = if *prefix == 0 { 0 } else { u32::MAX << (32 - *prefix as u32) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), Ok(IpAddr::V6(n))) => {
            let mask = if *prefix == 0 { 0 } else { u128::MAX << (128 - *prefix as u32) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    })
}

/// What the firewall identifies an app by: its executable, plus the service name for processes that host
/// services (svchost.exe on Windows, a systemd unit on Linux) so services can be told apart.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct AppId {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

impl AppId {
    pub fn exe(path: impl Into<String>) -> Self {
        Self { path: path.into(), service: None }
    }

    /// The file name without its directory (and without `.exe`).
    pub fn file_name(&self) -> &str {
        let name = self.path.rsplit(['/', '\\']).next().unwrap_or(&self.path);
        name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name)
    }
}

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.service {
            Some(service) => write!(f, "{} ({service})", self.path),
            None => f.write_str(&self.path),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceKind {
    Ethernet,
    Wifi,
    Vpn,
    Cellular,
    Loopback,
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Interface {
    /// Stable for the backend's lifetime (an index on Windows, the name on Linux / macOS).
    pub id: String,
    /// What the user calls it: "Ethernet", "Wi-Fi", "Tailscale", "wlan0"...
    pub name: String,
    pub kind: InterfaceKind,
    pub addresses: Vec<String>,
    pub up: bool,
}

/// What the backend can do on this platform.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Capabilities {
    pub platform: String,
    /// Whether apps can actually be blocked (false on macOS for now: that needs a signed Network Extension).
    pub can_block: bool,
    /// Whether traffic is counted per app (true everywhere, TCP only on Linux).
    pub per_app_traffic: bool,
    /// Whether blocked connections can be dropped silently, so they time out instead of failing at once
    /// (Linux; on Windows that needs a kernel driver).
    #[serde(default)]
    pub can_stall: bool,
    /// Why something is missing, for the UI to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Status {
    pub version: String,
    pub mode: Mode,
    pub capabilities: Capabilities,
    pub interfaces: Vec<Interface>,
    pub pending_prompts: usize,
    /// [`API_VERSION`] of the backend (1 when missing: backends from before the field).
    #[serde(default = "api_v1")]
    pub api: u32,
    /// Whether the backend starts by itself at boot / login; `None` where that isn't supported.
    #[serde(default)]
    pub autostart: Option<bool>,
    /// Blocked connections are dropped silently (the app sees a time-out) instead of refused at once.
    #[serde(default)]
    pub stall: bool,
    /// Set when the firewall could not be applied; the UI shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn api_v1() -> u32 {
    1
}

/// Bytes per bucket, oldest first. Each bucket covers `bucket_seconds`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Series {
    pub bucket_seconds: u32,
    pub rx: Vec<u64>,
    pub tx: Vec<u64>,
}

impl Series {
    pub fn peak(&self) -> u64 {
        self.rx.iter().zip(&self.tx).map(|(r, t)| r.max(t)).copied().max().unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppTraffic {
    pub app: AppId,
    /// A friendly name (file description on Windows, the binary name elsewhere).
    pub name: String,
    pub rule: Option<Decision>,
    /// Bytes per second over the last full second.
    pub rx_rate: u64,
    pub tx_rate: u64,
    /// Bytes over the whole history window.
    pub rx_total: u64,
    pub tx_total: u64,
    /// How many destination rules the app has.
    #[serde(default)]
    pub host_rules: u32,
    /// Bytes since the backend first saw the app, across restarts (all interfaces).
    #[serde(default)]
    pub lifetime_rx: u64,
    #[serde(default)]
    pub lifetime_tx: u64,
    pub history: Series,
    /// Unix milliseconds.
    pub last_seen_ms: u64,
    pub blocked_attempts: u64,
    pub connections: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Traffic {
    /// The interface this is for; `None` for all of them.
    pub interface: Option<String>,
    pub total: Series,
    pub rx_rate: u64,
    pub tx_rate: u64,
    /// Sorted by bytes over the window, busiest first.
    pub apps: Vec<AppTraffic>,
    /// Blocked attempts per bucket over the window (all interfaces), oldest first.
    #[serde(default)]
    pub blocked: Vec<u64>,
}

/// Somewhere an app connected or tried to: a host name when a DNS answer for it was seen, else an address.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Destination {
    pub host: String,
    /// The addresses seen for it (a few).
    pub addresses: Vec<String>,
    pub attempts: u64,
    pub blocked: u64,
    pub last_ms: u64,
    /// The rule for this destination; `None` inherits the app's.
    pub rule: Option<Decision>,
}

/// `decision: None` removes the rule (the destination inherits the app's). `host` is a host name (which also
/// covers its subdomains) or an address.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetHostRule {
    pub app: AppId,
    pub host: String,
    pub decision: Option<Decision>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HostRule {
    pub app: AppId,
    pub host: String,
    pub decision: Decision,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Protocol::Tcp => "TCP",
            Protocol::Udp => "UDP",
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allowed,
    Blocked,
}

/// One outgoing connection (or the first packet of a UDP flow).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Request {
    pub id: u64,
    pub time_ms: u64,
    pub app: AppId,
    pub name: String,
    pub pid: Option<u32>,
    pub protocol: Protocol,
    pub remote: String,
    pub port: u16,
    /// The host name, when a DNS answer for the address was seen.
    pub host: Option<String>,
    pub interface: Option<String>,
    pub action: Action,
}

/// An app without a rule tried to connect while enforcing: the user decides.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: u64,
    pub app: AppId,
    pub name: String,
    pub time_ms: u64,
    pub protocol: Protocol,
    pub remote: String,
    pub port: u16,
    pub host: Option<String>,
    /// How many attempts were blocked while the prompt waited.
    pub attempts: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rule {
    pub app: AppId,
    pub name: String,
    pub decision: Decision,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetMode {
    pub mode: Mode,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Answer {
    pub choice: Choice,
}

/// The answers to a prompt.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// The app may connect anywhere.
    AllowAll,
    /// Only to the local network (see [`Decision::Local`]).
    AllowLocal,
    /// The destination it asked for, which gets an Allow destination rule. The app itself stays undecided, so
    /// it is asked about again when it tries somewhere else.
    AllowHost,
    /// A Block destination rule for the destination it asked for; the app itself stays undecided.
    BlockHost,
    /// Nowhere.
    BlockAll,
    /// No decision: the app stays blocked (or follows the mode) and isn't asked about again until the backend
    /// restarts.
    Skip,
}

/// `decision: None` removes the rule.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetRule {
    pub app: AppId,
    pub decision: Option<Decision>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetAutostart {
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetStall {
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ApiError {
    pub error: String,
}

/// Where the frontend keeps the API token: in the user's own config directory.
pub fn token_path() -> Option<std::path::PathBuf> {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
    };
    base.map(|b| b.join("faiawooru").join("api-token"))
}

/// Unix milliseconds now.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(feature = "client")]
pub use client::{Client, ClientError};

#[cfg(feature = "client")]
mod client {
    use super::*;
    use std::time::Duration;

    /// A blocking client; call it off the UI thread.
    #[derive(Clone)]
    pub struct Client {
        base: String,
        token: String,
        agent: ureq::Agent,
    }

    #[derive(Debug)]
    pub enum ClientError {
        /// Nothing answered: the backend isn't running.
        Unreachable(String),
        /// It answered with an error.
        Api(u16, String),
    }

    impl fmt::Display for ClientError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                ClientError::Unreachable(e) => write!(f, "backend unreachable: {e}"),
                ClientError::Api(code, e) => write!(f, "backend error {code}: {e}"),
            }
        }
    }

    impl std::error::Error for ClientError {}

    type Result<T> = std::result::Result<T, ClientError>;

    impl Client {
        pub fn new(base: impl Into<String>, token: impl Into<String>) -> Self {
            let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();
            Self { base: base.into().trim_end_matches('/').to_string(), token: token.into(), agent }
        }

        pub fn local(token: impl Into<String>) -> Self {
            Self::new(format!("http://127.0.0.1:{DEFAULT_PORT}"), token)
        }

        fn url(&self, path: &str) -> String {
            format!("{}/api/v1{path}", self.base)
        }

        fn auth(&self, request: ureq::Request) -> ureq::Request {
            request.set("Authorization", &format!("Bearer {}", self.token))
        }

        fn handle<T: serde::de::DeserializeOwned>(
            result: std::result::Result<ureq::Response, ureq::Error>,
        ) -> Result<T> {
            match result {
                Ok(response) => {
                    response.into_json().map_err(|e| ClientError::Api(200, format!("bad response: {e}")))
                }
                Err(ureq::Error::Status(code, response)) => {
                    let message = response
                        .into_json::<ApiError>()
                        .map(|e| e.error)
                        .unwrap_or_else(|_| "unknown error".into());
                    Err(ClientError::Api(code, message))
                }
                Err(e) => Err(ClientError::Unreachable(e.to_string())),
            }
        }

        fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
            Self::handle(self.auth(self.agent.get(&self.url(path))).call())
        }

        fn send<T: serde::de::DeserializeOwned>(&self, method: &str, path: &str, body: impl Serialize) -> Result<T> {
            Self::handle(self.auth(self.agent.request(method, &self.url(path))).send_json(body))
        }

        pub fn status(&self) -> Result<Status> {
            self.get("/status")
        }

        pub fn set_mode(&self, mode: Mode) -> Result<Status> {
            self.send("PUT", "/mode", SetMode { mode })
        }

        pub fn traffic(&self, interface: Option<&str>, points: usize) -> Result<Traffic> {
            match interface {
                Some(id) => self.get(&format!("/traffic?interface={}&points={points}", encode(id))),
                None => self.get(&format!("/traffic?points={points}")),
            }
        }

        pub fn requests(&self, after: u64, limit: usize) -> Result<Vec<Request>> {
            self.get(&format!("/requests?after={after}&limit={limit}"))
        }

        pub fn prompts(&self) -> Result<Vec<Prompt>> {
            self.get("/prompts")
        }

        pub fn answer(&self, prompt: u64, choice: Choice) -> Result<()> {
            self.send("POST", &format!("/prompts/{prompt}"), Answer { choice })
        }

        pub fn destinations(&self, app: &AppId) -> Result<Vec<Destination>> {
            let mut path = format!("/destinations?path={}", encode(&app.path));
            if let Some(service) = &app.service {
                path.push_str(&format!("&service={}", encode(service)));
            }
            self.get(&path)
        }

        pub fn set_host_rule(&self, app: AppId, host: String, decision: Option<Decision>) -> Result<Vec<Destination>> {
            self.send("PUT", "/destinations", SetHostRule { app, host, decision })
        }

        pub fn rules(&self) -> Result<Vec<Rule>> {
            self.get("/rules")
        }

        pub fn set_rule(&self, app: AppId, decision: Option<Decision>) -> Result<Vec<Rule>> {
            self.send("PUT", "/rules", SetRule { app, decision })
        }

        pub fn set_autostart(&self, enabled: bool) -> Result<Status> {
            self.send("PUT", "/autostart", SetAutostart { enabled })
        }

        pub fn set_stall(&self, enabled: bool) -> Result<Status> {
            self.send("PUT", "/stall", SetStall { enabled })
        }

        /// An app's icon: the image bytes and their content type (`image/png` or `image/svg+xml`), or `None`
        /// when the backend has none for it.
        pub fn icon(&self, path: &str) -> Result<Option<(Vec<u8>, String)>> {
            let request = self.auth(self.agent.get(&self.url(&format!("/icon?path={}", encode(path)))));
            match request.call() {
                Ok(response) => {
                    let kind = response.content_type().to_string();
                    let mut bytes = Vec::new();
                    std::io::Read::read_to_end(&mut std::io::Read::take(response.into_reader(), 4 << 20), &mut bytes)
                        .map_err(|e| ClientError::Unreachable(e.to_string()))?;
                    Ok(Some((bytes, kind)))
                }
                Err(ureq::Error::Status(404, _)) => Ok(None),
                Err(e) => Self::handle::<()>(Err(e)).map(|_| None),
            }
        }

        pub fn shutdown(&self) -> Result<()> {
            self.send("POST", "/shutdown", ())
        }
    }

    /// Percent-encodes a query value.
    fn encode(value: &str) -> String {
        value
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
}
