//! Starting the backend by itself, with the rights it needs and without a password / UAC prompt:
//! - Windows: a scheduled task "faiawooru-daemon" run at logon with the highest privileges. The frontend also
//!   uses it to start the backend on demand (`schtasks /Run`), which needs no UAC prompt either.
//! - Linux: a systemd unit, `faiawooru-daemon.service`, enabled at boot.
//! - macOS: a LaunchDaemon, `/Library/LaunchDaemons/com.faiawooru.daemon.plist`.
//!
//! The daemon runs with the rights to install these, so the frontend asks it through the API.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The token file the daemon was started with; the autostart entry passes the same one.
static TOKEN_FILE: OnceLock<PathBuf> = OnceLock::new();

pub fn init(token_file: &Path) {
    let _ = TOKEN_FILE.set(token_file.to_path_buf());
}

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

fn token() -> Result<&'static PathBuf, String> {
    TOKEN_FILE.get().ok_or_else(|| "no token file".to_string())
}

#[allow(dead_code)]
fn run(command: &mut Command) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command.output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let mut message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if message.is_empty() {
            message = String::from_utf8_lossy(&output.stdout).trim().to_string();
        }
        Err(message)
    }
}

#[allow(dead_code)]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;

    pub const TASK: &str = "faiawooru-daemon";

    pub fn enabled() -> Option<bool> {
        Some(run(Command::new("schtasks").args(["/Query", "/TN", TASK])).is_ok())
    }

    pub fn set(enabled: bool) -> Result<(), String> {
        if !enabled {
            return run(Command::new("schtasks").args(["/Delete", "/TN", TASK, "/F"])).map(|_| ());
        }
        let user = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap_or_default(),
            std::env::var("USERNAME").map_err(|_| "unknown user")?
        );
        let exe = exe()?;
        let token = token()?;
        // Through XML: schtasks' flags can't turn off the defaults that would stop a long-running task (the
        // 72-hour limit, stopping on battery).
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>faiawooru backend: the per-app firewall</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>--token-file "{token}"</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
            user = xml_escape(&user),
            command = xml_escape(&exe.to_string_lossy()),
            token = xml_escape(&token.to_string_lossy()),
        );
        let path = std::env::temp_dir().join("faiawooru-task.xml");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(xml.encode_utf16().flat_map(|u| u.to_le_bytes()));
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        let result = run(Command::new("schtasks").args(["/Create", "/F", "/TN", TASK, "/XML"]).arg(&path));
        let _ = std::fs::remove_file(&path);
        result.map(|_| ())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    const UNIT: &str = "/etc/systemd/system/faiawooru-daemon.service";

    pub fn enabled() -> Option<bool> {
        if !Path::new("/run/systemd/system").exists() {
            return None; // not systemd
        }
        Some(run(Command::new("systemctl").args(["is-enabled", "--quiet", "faiawooru-daemon.service"])).is_ok())
    }

    pub fn set(enabled: bool) -> Result<(), String> {
        if !enabled {
            let _ = run(Command::new("systemctl").args(["disable", "faiawooru-daemon.service"]));
            let _ = std::fs::remove_file(UNIT);
            run(Command::new("systemctl").arg("daemon-reload"))?;
            return Ok(());
        }
        let quote = |p: &Path| format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""));
        let unit = format!(
            "[Unit]
Description=faiawooru backend (per-app firewall)
After=network-pre.target
Wants=network-pre.target

[Service]
ExecStart={} --token-file {}
Restart=on-failure
# The nftables table goes away with the daemon; make sure of it even after a crash.
ExecStopPost=-/usr/bin/nft delete table inet faiawooru

[Install]
WantedBy=multi-user.target
",
            quote(&exe()?),
            quote(token()?)
        );
        std::fs::write(UNIT, unit).map_err(|e| e.to_string())?;
        run(Command::new("systemctl").arg("daemon-reload"))?;
        run(Command::new("systemctl").args(["enable", "faiawooru-daemon.service"])).map(|_| ())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    const PLIST: &str = "/Library/LaunchDaemons/com.faiawooru.daemon.plist";

    pub fn enabled() -> Option<bool> {
        Some(Path::new(PLIST).exists())
    }

    pub fn set(enabled: bool) -> Result<(), String> {
        if !enabled {
            return std::fs::remove_file(PLIST).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e.to_string()),
            });
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.faiawooru.daemon</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>--token-file</string><string>{}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#,
            xml_escape(&exe()?.to_string_lossy()),
            xml_escape(&token()?.to_string_lossy())
        );
        std::fs::write(PLIST, plist).map_err(|e| e.to_string())
    }
}

pub use imp::{enabled, set};
