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
//! | PUT    | `/modes`             | [`SetZoneMode`]                    | [`Status`]           |
//! | GET    | `/traffic`           | `?interface=<id>&points=<n>`       | [`Traffic`]          |
//! | GET    | `/requests`          | `?after=<id>&limit=<n>`            | `Vec<`[`Request`]`>` |
//! | GET    | `/prompts`           |                                    | `Vec<`[`Prompt`]`>`  |
//! | POST   | `/prompts/<id>`      | [`Answer`]                         | `()`                 |
//! | GET    | `/rules`             |                                    | `Vec<`[`Rule`]`>`    |
//! | PUT    | `/rules`             | [`SetRule`]                        | `Vec<`[`Rule`]`>`    |
//! | PUT    | `/autostart`         | [`SetAutostart`]                   | [`Status`]           |
//! | PUT    | `/stall`             | [`SetStall`]                       | [`Status`]           |
//! | GET    | `/destinations`      | `?path=<exe>&service=<name>`       | `Vec<`[`Destination`]`>` |
//! | GET    | `/destinations/top`  |                                    | `Vec<`[`TopDestination`]`>` |
//! | PUT    | `/destinations`      | [`SetHostRule`]                    | `Vec<`[`Destination`]`>` |
//! | PUT    | `/destinations/temporary` | [`AllowHostFor`]              | `Vec<`[`Destination`]`>` |
//! | GET    | `/icon`              | `?path=<executable>`               | PNG / SVG bytes      |
//! | POST   | `/shutdown`          |                                    | `()`                 |

use serde::{Deserialize, Serialize};
use std::fmt;

/// Where the backend listens unless told otherwise.
pub const DEFAULT_PORT: u16 = 47390;

/// Bumped whenever endpoints or fields are added, so a frontend can tell it is talking to an older backend.
/// 1: the first API (also what a backend without the field reports). 2: autostart, icons, stall, lifetime usage,
/// destinations and destination rules, local-only rules, prompt choices. 3: `Choice::Skip`; AllowHost / BlockHost
/// only set the destination rule. 4: zones: per-zone modes (`PUT /modes`) and per-app, per-zone rules.
/// 5: `GET /destinations/top`. 6: temporary allows (`Choice::AllowHostFor`, `PUT /destinations/temporary`).
pub const API_VERSION: u32 = 7;

/// Seconds of history the backend keeps per app and per interface.
pub const HISTORY_SECONDS: usize = 600;

/// Where a connection goes. Each connection is in exactly one zone: the tailnet first (while it is active),
/// then the local network, else the internet.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    /// The local network: private and link-local addresses, multicast and broadcast.
    Lan,
    /// Tailscale (100.64.0.0/10, fd7a:115c:a1e0::/48), only while a Tailscale adapter is present: without one
    /// those addresses are someone else's (100.64/10 is also carrier-grade NAT) and count as the internet.
    Tailnet,
    /// Everything else.
    Internet,
}

impl Zone {
    pub const ALL: [Zone; 3] = [Zone::Lan, Zone::Tailnet, Zone::Internet];

    pub fn label(self) -> &'static str {
        match self {
            Zone::Lan => "Local network",
            Zone::Tailnet => "Tailnet",
            Zone::Internet => "Internet",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Zone::Lan => "LAN",
            Zone::Tailnet => "Tailnet",
            Zone::Internet => "Internet",
        }
    }
}

/// The local network zone: (address, prefix length).
pub const LAN_NETWORKS: &[(&str, u8)] = &[
    ("10.0.0.0", 8),
    ("172.16.0.0", 12),
    ("192.168.0.0", 16),
    ("169.254.0.0", 16),
    ("224.0.0.0", 4),
    ("255.255.255.255", 32),
    ("fc00::", 7),
    ("fe80::", 10),
    ("ff00::", 8),
];

/// The tailnet zone (checked before [`LAN_NETWORKS`], which contains its IPv6 range).
pub const TAILNET_NETWORKS: &[(&str, u8)] = &[("100.64.0.0", 10), ("fd7a:115c:a1e0::", 48)];

/// Whether `address` is in `network`/`prefix`.
pub fn in_network(address: std::net::IpAddr, network: &str, prefix: u8) -> bool {
    use std::net::IpAddr;
    match (address, network.parse::<IpAddr>()) {
        (IpAddr::V4(a), Ok(IpAddr::V4(n))) => {
            let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), Ok(IpAddr::V6(n))) => {
            let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix as u32) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// The zone of a connection to `address`; `tailnet` says whether the tailnet zone is active.
pub fn zone_of(address: std::net::IpAddr, tailnet: bool) -> Zone {
    let within = |list: &[(&str, u8)]| list.iter().any(|(n, p)| in_network(address, n, *p));
    if tailnet && within(TAILNET_NETWORKS) {
        Zone::Tailnet
    } else if address.is_loopback() || within(LAN_NETWORKS) {
        Zone::Lan
    } else {
        Zone::Internet
    }
}

/// What happens in a zone to apps without a rule for it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ZoneMode {
    Block,
    /// Blocked, and the user is asked.
    Ask,
    /// The default, so starting faiawooru never cuts the connection by surprise.
    #[default]
    Allow,
}

/// One [`ZoneMode`] per zone.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ZoneModes {
    pub lan: ZoneMode,
    pub tailnet: ZoneMode,
    pub internet: ZoneMode,
}

impl ZoneModes {
    pub fn all(mode: ZoneMode) -> Self {
        Self { lan: mode, tailnet: mode, internet: mode }
    }

    pub fn get(&self, zone: Zone) -> ZoneMode {
        match zone {
            Zone::Lan => self.lan,
            Zone::Tailnet => self.tailnet,
            Zone::Internet => self.internet,
        }
    }

    pub fn set(&mut self, zone: Zone, mode: ZoneMode) {
        match zone {
            Zone::Lan => self.lan = mode,
            Zone::Tailnet => self.tailnet = mode,
            Zone::Internet => self.internet = mode,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
}

/// An app's rule per zone; `None` follows the zone's mode.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ZoneRules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan: Option<Decision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<Decision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internet: Option<Decision>,
}

impl ZoneRules {
    pub fn all(decision: Option<Decision>) -> Self {
        Self { lan: decision, tailnet: decision, internet: decision }
    }

    pub fn get(&self, zone: Zone) -> Option<Decision> {
        match zone {
            Zone::Lan => self.lan,
            Zone::Tailnet => self.tailnet,
            Zone::Internet => self.internet,
        }
    }

    pub fn set(&mut self, zone: Zone, decision: Option<Decision>) {
        match zone {
            Zone::Lan => self.lan = decision,
            Zone::Tailnet => self.tailnet = decision,
            Zone::Internet => self.internet = decision,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lan.is_none() && self.tailnet.is_none() && self.internet.is_none()
    }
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
    /// What happens in each zone to apps without a rule for it.
    #[serde(default)]
    pub modes: ZoneModes,
    /// Whether the tailnet zone is active (a Tailscale adapter is present).
    #[serde(default)]
    pub tailnet: bool,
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
    #[serde(default)]
    pub rules: ZoneRules,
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
    /// A temporary allow (no rule) until then, unix ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_until_ms: Option<u64>,
    /// The zone of its (last) address.
    #[serde(default = "internet")]
    pub zone: Zone,
}

/// One app's destination, for the top-destinations list (one entry per app and host).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TopDestination {
    pub app: AppId,
    pub name: String,
    pub host: String,
    /// The addresses seen for it (a few).
    pub addresses: Vec<String>,
    pub zone: Zone,
    /// Connection attempts; `blocked` of them were blocked.
    pub attempts: u64,
    pub blocked: u64,
    pub last_ms: u64,
    /// The app's rule for this destination; `None` follows the app.
    pub rule: Option<Decision>,
    /// A temporary allow (no rule) until then, unix ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_until_ms: Option<u64>,
}

fn internet() -> Zone {
    Zone::Internet
}

/// `decision: None` removes the rule (the destination inherits the app's). `host` is a host name (which also
/// covers its subdomains) or an address.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetHostRule {
    pub app: AppId,
    pub host: String,
    pub decision: Option<Decision>,
}

/// Allows `host` for `app` for `minutes`, without a rule; `minutes: 0` ends it.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AllowHostFor {
    pub app: AppId,
    pub host: String,
    pub minutes: u32,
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
    #[serde(default = "internet")]
    pub zone: Zone,
}

/// An app without a rule tried to connect while enforcing: the user decides. One prompt per app and zone; the
/// places it tries while the prompt waits join its `destinations`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: u64,
    pub app: AppId,
    pub name: String,
    pub time_ms: u64,
    /// The first destination (also the first of `destinations`).
    pub protocol: Protocol,
    pub remote: String,
    pub port: u16,
    pub host: Option<String>,
    /// The zone of the destinations: the one being asked about.
    #[serde(default = "internet")]
    pub zone: Zone,
    /// How many attempts were blocked while the prompt waited, all destinations together.
    pub attempts: u64,
    /// Every place the app tried in this zone while the prompt waited, oldest first. The prompt goes away once
    /// each of them has a destination rule or a temporary allow.
    #[serde(default)]
    pub destinations: Vec<PromptDestination>,
}

/// One place a prompt's app tried to reach.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PromptDestination {
    /// What a destination rule for it is set on: the host name when known, else the address.
    pub host: String,
    pub remote: String,
    pub port: u16,
    pub protocol: Protocol,
    pub attempts: u64,
    pub last_ms: u64,
    /// Its destination rule, if any.
    #[serde(default)]
    pub rule: Option<Decision>,
    /// Allowed without a rule until then (unix ms).
    #[serde(default)]
    pub allowed_until_ms: Option<u64>,
}

impl PromptDestination {
    /// Has a rule or a running temporary allow.
    pub fn decided(&self, now_ms: u64) -> bool {
        self.rule.is_some() || self.allowed_until_ms.is_some_and(|until| until > now_ms)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rule {
    pub app: AppId,
    pub name: String,
    pub zones: ZoneRules,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetZoneMode {
    pub zone: Zone,
    pub mode: ZoneMode,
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
    /// Only within this zone: allowed there, blocked in the others.
    AllowOnly(Zone),
    /// The destination it asked for, which gets an Allow destination rule. The app itself stays undecided, so
    /// it is asked about again when it tries somewhere else.
    AllowHost,
    /// A Block destination rule for the destination it asked for; the app itself stays undecided.
    BlockHost,
    /// The destination, for this many minutes, without a rule: afterwards it's asked about again.
    AllowHostFor(u32),
    /// Nowhere.
    BlockAll,
    /// No decision: the app stays blocked (or follows the mode) and isn't asked about again in the prompt's zone
    /// until the backend restarts.
    Skip,
}

/// The app's rule for `zone` (every zone when `None`); `decision: None` removes it, so the zone's mode applies.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SetRule {
    pub app: AppId,
    #[serde(default)]
    pub zone: Option<Zone>,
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

        pub fn set_zone_mode(&self, zone: Zone, mode: ZoneMode) -> Result<Status> {
            self.send("PUT", "/modes", SetZoneMode { zone, mode })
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

        pub fn top_destinations(&self) -> Result<Vec<TopDestination>> {
            self.get("/destinations/top")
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

        pub fn allow_host_for(&self, app: AppId, host: String, minutes: u32) -> Result<Vec<Destination>> {
            self.send("PUT", "/destinations/temporary", AllowHostFor { app, host, minutes })
        }

        pub fn rules(&self) -> Result<Vec<Rule>> {
            self.get("/rules")
        }

        pub fn set_rule(&self, app: AppId, zone: Option<Zone>, decision: Option<Decision>) -> Result<Vec<Rule>> {
            self.send("PUT", "/rules", SetRule { app, zone, decision })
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
