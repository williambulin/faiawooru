//! Windows: UAC elevation for the backend, and the Run key for "start at login".

use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWMINNOACTIVE};
use windows::core::{HSTRING, PCWSTR, w};

/// Starts the backend elevated: through its scheduled task when "start at login" set one up (no UAC prompt),
/// otherwise Windows shows the UAC prompt.
pub fn launch_daemon() -> std::result::Result<(), String> {
    use std::os::windows::process::CommandExt;
    let task = std::process::Command::new("schtasks")
        .args(["/Run", "/TN", "faiawooru-daemon"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if task.is_ok_and(|s| s.success()) {
        return Ok(());
    }
    let daemon = super::daemon_path()?;
    let token = super::token_file()?;
    let file = HSTRING::from(daemon.as_os_str());
    let parameters = HSTRING::from(format!("--token-file \"{}\"", token.display()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: if cfg!(debug_assertions) { SW_SHOWMINNOACTIVE.0 } else { SW_HIDE.0 },
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| format!("could not start the backend: {e}"))
}

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

/// Whether the Run key starts this frontend at login.
pub fn login_enabled() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("faiawooru"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn set_login(enabled: bool) -> std::result::Result<(), String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
    unsafe {
        let result = if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let value: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                w!("faiawooru"),
                REG_SZ.0,
                Some(value.as_ptr() as *const _),
                (value.len() * 2) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("faiawooru")) {
                e if e == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND => windows::Win32::Foundation::ERROR_SUCCESS,
                e => e,
            }
        };
        result.ok().map_err(|e| e.to_string())
    }
}
