//! The zone modes and the rules, kept in a JSON file only administrators / root can write.
//!
//! Files from before zones (one `mode`, one `decision` per app) are read and converted: Allow all → every zone
//! Allow, Ask & block → every zone Ask; allow / deny → the same in every zone; local only → LAN and tailnet
//! allowed, internet blocked (the tailnet was part of "local" then).

use faiawooru_api::{AppId, Decision, HostRule, Rule, ZoneModes, ZoneMode, ZoneRules};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Default)]
pub struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modes: Option<ZoneModes>,
    /// Before zones.
    #[serde(default, skip_serializing)]
    mode: Option<LegacyMode>,
    #[serde(default)]
    rules: Vec<SavedRule>,
    #[serde(default)]
    pub stall: bool,
    #[serde(default)]
    pub host_rules: Vec<HostRule>,
}

#[derive(Serialize, Deserialize)]
struct SavedRule {
    app: AppId,
    name: String,
    #[serde(default)]
    zones: ZoneRules,
    /// Before zones.
    #[serde(default, skip_serializing)]
    decision: Option<LegacyDecision>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum LegacyMode {
    AllowAll,
    Enforce,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum LegacyDecision {
    Allow,
    Deny,
    Local,
}

impl Saved {
    pub fn modes(&self) -> ZoneModes {
        self.modes.unwrap_or(match self.mode {
            Some(LegacyMode::Enforce) => ZoneModes::all(ZoneMode::Ask),
            _ => ZoneModes::all(ZoneMode::Allow),
        })
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.rules
            .iter()
            .map(|r| Rule {
                app: r.app.clone(),
                name: r.name.clone(),
                zones: match r.decision {
                    Some(LegacyDecision::Allow) => ZoneRules::all(Some(Decision::Allow)),
                    Some(LegacyDecision::Deny) => ZoneRules::all(Some(Decision::Deny)),
                    Some(LegacyDecision::Local) => ZoneRules {
                        lan: Some(Decision::Allow),
                        tailnet: Some(Decision::Allow),
                        internet: Some(Decision::Deny),
                    },
                    None => r.zones,
                },
            })
            .filter(|r| !r.zones.is_empty())
            .collect()
    }
}

/// Bytes an app moved since it was first seen, kept across restarts in `usage.json`.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Usage {
    pub app: AppId,
    pub name: String,
    pub rx: u64,
    pub tx: u64,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    /// Where it connected or tried to.
    #[serde(default)]
    pub destinations: Vec<Seen>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Seen {
    /// A host name when known, else the address.
    pub host: String,
    pub addresses: Vec<String>,
    pub attempts: u64,
    pub blocked: u64,
    pub last_ms: u64,
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// The system-wide default location.
    pub fn default_path() -> PathBuf {
        let dir = if cfg!(target_os = "windows") {
            PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into())).join("faiawooru")
        } else if cfg!(target_os = "macos") {
            PathBuf::from("/Library/Application Support/faiawooru")
        } else {
            PathBuf::from("/var/lib/faiawooru")
        };
        dir.join("state.json")
    }

    fn usage_path(&self) -> PathBuf {
        self.path.with_file_name("usage.json")
    }

    pub fn load_usage(&self) -> Vec<Usage> {
        std::fs::read(self.usage_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save_usage(&self, usage: &[Usage]) {
        write_atomic(&self.usage_path(), &serde_json::to_vec(usage).unwrap_or_default());
    }

    pub fn load(&self) -> Saved {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                log!("{} is unreadable ({e}); starting from scratch", self.path.display());
                Saved::default()
            }),
            Err(_) => Saved::default(),
        }
    }

    pub fn save(&self, modes: ZoneModes, rules: Vec<Rule>, stall: bool, host_rules: Vec<HostRule>) {
        let rules = rules
            .into_iter()
            .map(|r| SavedRule { app: r.app, name: r.name, zones: r.zones, decision: None })
            .collect();
        let saved = Saved { modes: Some(modes), mode: None, rules, stall, host_rules };
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved).unwrap_or_default());
    }
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) {
    let result = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        log!("could not save {}: {e}", path.display());
    }
}
