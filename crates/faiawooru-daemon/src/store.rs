//! The mode and the rules, kept in a JSON file only administrators / root can write.

use faiawooru_api::{AppId, HostRule, Mode, Rule};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Default)]
pub struct Saved {
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub stall: bool,
    #[serde(default)]
    pub host_rules: Vec<HostRule>,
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

    pub fn save(&self, mode: Mode, rules: Vec<Rule>, stall: bool, host_rules: Vec<HostRule>) {
        let saved = Saved { mode, rules, stall, host_rules };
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
