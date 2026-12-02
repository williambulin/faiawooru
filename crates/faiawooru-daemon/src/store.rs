//! The mode and the rules, kept in a JSON file only administrators / root can write.

use faiawooru_api::{Mode, Rule};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Default)]
pub struct Saved {
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub rules: Vec<Rule>,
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

    pub fn load(&self) -> Saved {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                log!("{} is unreadable ({e}); starting from scratch", self.path.display());
                Saved::default()
            }),
            Err(_) => Saved::default(),
        }
    }

    pub fn save(&self, mode: Mode, rules: Vec<Rule>) {
        let saved = Saved { mode, rules };
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self.path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&saved)?)?;
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = result {
            log!("could not save {}: {e}", self.path.display());
        }
    }
}
