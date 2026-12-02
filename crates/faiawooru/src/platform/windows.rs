//! Windows: a notification-area icon on its own thread (left click toggles the popup, right click opens a menu),
//! UAC elevation for the backend, and a few HWND helpers.

use crate::Event;
use crate::panel::Anchor;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Time::SystemTimeToFileTime;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    ShellExecuteExW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

fn hwnd(window: &gpui::Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(raw) => Some(HWND(raw.hwnd.get() as _)),
        _ => None,
    }
}

pub fn bring_to_front(window: &gpui::Window) {
    if let Some(hwnd) = hwnd(window) {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn keep_on_top(window: &gpui::Window) {
    if let Some(hwnd) = hwnd(window) {
        unsafe {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        }
    }
}

/// The window keeping GPUI alive, as an HWND; 0 until `keep_hidden`.
static KEEP_HIDDEN: AtomicIsize = AtomicIsize::new(0);

/// GPUI shows windows whose monitor it thinks went away when the displays change; the tray window hides this
/// one again shortly after (see `window_proc`).
pub fn keep_hidden(window: &gpui::Window) {
    if let Some(hwnd) = hwnd(window) {
        KEEP_HIDDEN.store(hwnd.0 as isize, Ordering::Relaxed);
    }
}

pub fn utc_offset_seconds() -> i64 {
    unsafe {
        let (local, utc) = (GetLocalTime(), GetSystemTime());
        let (mut l, mut u) = Default::default();
        if SystemTimeToFileTime(&local, &mut l).is_err() || SystemTimeToFileTime(&utc, &mut u).is_err() {
            return 0;
        }
        let to_100ns = |f: windows::Win32::Foundation::FILETIME| ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64;
        let seconds = (to_100ns(l) - to_100ns(u)) / 10_000_000;
        // Round to the minute: the two calls are a few microseconds apart.
        (seconds as f64 / 60.0).round() as i64 * 60
    }
}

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

/// Adds the tray icon on a thread of its own, which runs its message loop.
pub fn start_tray(on_event: impl Fn(Event) + Send + Sync + 'static) -> std::result::Result<(), String> {
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let on_event: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(on_event);
        let _ = done.send(tray::add(on_event).map_err(|e| e.to_string()));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    result.recv().unwrap_or_else(|_| Err("tray thread failed".into()))
}

/// The cursor in logical pixels (GPUI's units), using the DPI of the monitor it's on.
fn cursor_anchor() -> Option<Anchor> {
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p).ok()?;
        let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = dpi_x.max(96) as f32 / 96.0;
        Some(Anchor { x: p.x as f32 / scale, y: p.y as f32 / scale })
    }
}

mod tray {
    use super::*;
    use std::cell::RefCell;

    const WM_TRAY: u32 = WM_APP + 1;
    const ID_OPEN: usize = 1;
    const ID_QUIT_UI: usize = 2;
    const ID_QUIT: usize = 3;
    const ID_WINDOW: usize = 4;
    const TIMER_HIDE: usize = 1;

    struct Tray {
        on_event: Arc<dyn Fn(Event) + Send + Sync>,
        data: NOTIFYICONDATAW,
        taskbar_created: u32,
    }

    thread_local! {
        static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    }

    pub fn add(on_event: Arc<dyn Fn(Event) + Send + Sync>) -> Result<()> {
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: w!("faiawooru_tray"),
                ..Default::default()
            };
            RegisterClassW(&class);
            // A hidden top-level window (message-only windows miss the TaskbarCreated broadcast).
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("faiawooru_tray"),
                w!("faiawooru"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: icon(GetSystemMetrics(SM_CXSMICON).max(16) as usize)?,
                ..Default::default()
            };
            let tip: Vec<u16> = "faiawooru".encode_utf16().collect();
            data.szTip[..tip.len()].copy_from_slice(&tip);
            Shell_NotifyIconW(NIM_ADD, &data).ok()?;
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            TRAY.with_borrow_mut(|t| *t = Some(Tray { on_event, data, taskbar_created }));
        }
        Ok(())
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // Copy out first: the menu runs a nested message loop that calls back in here.
        let tray = TRAY.with_borrow(|t| t.as_ref().map(|t| (t.on_event.clone(), t.data, t.taskbar_created)));
        let Some((on_event, data, taskbar_created)) = tray else {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        };
        if msg == taskbar_created {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_ADD, &data);
            }
            return LRESULT(0);
        }
        if msg == WM_DISPLAYCHANGE {
            unsafe {
                SetTimer(Some(hwnd), TIMER_HIDE, 1000, None);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        if msg == WM_TIMER && wparam.0 == TIMER_HIDE {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_HIDE);
                let hidden = HWND(KEEP_HIDDEN.load(Ordering::Relaxed) as _);
                if !hidden.is_invalid() && IsWindowVisible(hidden).as_bool() {
                    let _ = ShowWindowAsync(hidden, SW_HIDE);
                }
            }
            return LRESULT(0);
        }
        if msg != WM_TRAY {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        match lparam.0 as u32 {
            WM_LBUTTONUP => on_event(Event::Toggle(cursor_anchor())),
            WM_RBUTTONUP => match unsafe { menu(hwnd) } {
                ID_OPEN => on_event(Event::Toggle(cursor_anchor())),
                ID_WINDOW => on_event(Event::OpenWindow),
                ID_QUIT_UI => {
                    unsafe {
                        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                    }
                    on_event(Event::QuitUi);
                }
                ID_QUIT => {
                    unsafe {
                        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                    }
                    on_event(Event::Quit);
                }
                _ => {}
            },
            _ => {}
        }
        LRESULT(0)
    }

    unsafe fn menu(hwnd: HWND) -> usize {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return 0 };
            let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, w!("Open faiawooru"));
            let _ = AppendMenuW(menu, MF_STRING, ID_WINDOW, w!("Open in a window"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT_UI, w!("Close the window only (keep the firewall)"));
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("Quit and remove all firewall rules"));
            let _ = SetMenuDefaultItem(menu, ID_OPEN as u32, 0);
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                None,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            chosen.0 as usize
        }
    }

    unsafe fn icon(size: usize) -> Result<HICON> {
        let pixels = crate::platform::draw_icon(size, true);
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
            let mask_bits = vec![0u8; size.div_ceil(16) * 2 * size];
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask_bits.as_ptr() as _));
            let icon =
                CreateIconIndirect(&ICONINFO { fIcon: TRUE, hbmMask: mask, hbmColor: color, ..Default::default() });
            let _ = DeleteObject(color.into());
            let _ = DeleteObject(mask.into());
            icon
        }
    }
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
