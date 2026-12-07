//! macOS: the administrator password dialog (through osascript) to start the backend as root, and the filter's
//! page in System Settings.

pub fn launch_daemon() -> Result<(), String> {
    let daemon = super::daemon_path()?;
    let token = super::token_file()?;
    let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace('\'', "'\\''");
    let shell = format!(
        "'{}' --token-file '{}' > /dev/null 2>&1 &",
        quote(&daemon.to_string_lossy()),
        quote(&token.to_string_lossy())
    );
    let script = format!("do shell script \"{}\" with administrator privileges", shell.replace('"', "\\\""));
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not start the backend: {e}"))
}

/// Opens System Settings → General → Login Items & Extensions → Network Extensions, where the user turns the
/// faiawooru filter on.
pub fn open_filter_settings() {
    let url = "x-apple.systempreferences:com.apple.LoginItems-Settings.extension\
               ?extensionPointIdentifier=com.apple.system_extension.network_extension.extension-point";
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
}
