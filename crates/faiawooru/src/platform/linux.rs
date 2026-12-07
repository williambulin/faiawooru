//! Linux: pkexec to start the backend as root.

use std::process::{Command, Stdio};

/// Starts the backend as root through polkit (the desktop shows its password dialog).
pub fn launch_daemon() -> Result<(), String> {
    let daemon = super::daemon_path()?;
    let token = super::token_file()?;
    Command::new("pkexec")
        .arg(daemon)
        .arg("--token-file")
        .arg(token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not run pkexec to start the backend: {e}"))
}
