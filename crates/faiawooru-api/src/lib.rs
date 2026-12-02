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
//! | POST   | `/shutdown`          |                                    | `()`                 |

use serde::{Deserialize, Serialize};
use std::fmt;

/// Where the backend listens unless told otherwise.
pub const DEFAULT_PORT: u16 = 47390;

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
}

/// What the firewall identifies an app by: its executable, plus the service name for processes that host
/// services (svchost.exe on Windows, a systemd unit on Linux) so services can be told apart.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    /// Set when the firewall could not be applied; the UI shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
    pub decision: Decision,
}

/// `decision: None` removes the rule.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetRule {
    pub app: AppId,
    pub decision: Option<Decision>,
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

        pub fn answer(&self, prompt: u64, decision: Decision) -> Result<()> {
            self.send("POST", &format!("/prompts/{prompt}"), Answer { decision })
        }

        pub fn rules(&self) -> Result<Vec<Rule>> {
            self.get("/rules")
        }

        pub fn set_rule(&self, app: AppId, decision: Option<Decision>) -> Result<Vec<Rule>> {
            self.send("PUT", "/rules", SetRule { app, decision })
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
