//! faiawooru-daemon: the privileged half of faiawooru. It owns the firewall and the traffic monitor and
//! serves the API the GUI (or, later, another computer) talks to.
//!
//!     faiawooru-daemon --token-file <path> [--port 47390] [--state <path>] [--dry-run]
//!
//! `--dry-run` runs without the firewall and the traffic monitor (no admin rights needed), for UI work;
//! `--demo` adds made-up traffic and a prompt on top.
//!
//! Needs administrator rights on Windows and root on Linux. Whatever it adds to the firewall goes away when it
//! exits, also when it crashes (Windows: a dynamic WFP session; Linux: the NFQUEUE rule fails open and the
//! table is deleted on exit).

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
mod log;
mod autostart;
mod demo;
mod dns;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod engine;
mod icons;
mod server;
mod store;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use engine::Engine;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Args {
    token_file: Option<PathBuf>,
    port: u16,
    state: PathBuf,
    dry_run: bool,
    demo: bool,
}

fn args() -> Result<Args, String> {
    let mut args = Args { token_file: None, port: faiawooru_api::DEFAULT_PORT, state: store::Store::default_path(), dry_run: false, demo: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--token-file" => args.token_file = Some(PathBuf::from(value()?)),
            "--port" => args.port = value()?.parse().map_err(|_| "bad --port")?,
            "--state" => args.state = PathBuf::from(value()?),
            "--dry-run" => args.dry_run = true,
            "--demo" => {
                args.dry_run = true;
                args.demo = true;
            }
            "-h" | "--help" => {
                println!("faiawooru-daemon --token-file <path> [--port {}] [--state <path>] [--dry-run] [--demo]", faiawooru_api::DEFAULT_PORT);
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    // The demo's made-up rules and usage must never land in the real state.
    if args.demo && !std::env::args().any(|a| a == "--state") {
        args.state = std::env::temp_dir().join("faiawooru-demo").join("state.json");
    }
    Ok(args)
}

fn main() {
    if let Err(e) = run() {
        log!("fatal: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = args()?;
    log::init();
    log!("faiawooru-daemon {} starting", env!("CARGO_PKG_VERSION"));

    let token_file = args.token_file.ok_or("--token-file is required")?;
    let token = std::fs::read_to_string(&token_file)
        .map_err(|e| format!("could not read the token from {}: {e}", token_file.display()))?
        .trim()
        .to_string();
    if token.len() < 32 {
        return Err("the API token is too short".into());
    }

    autostart::init(&token_file);
    let stop = Arc::new(AtomicBool::new(false));
    install_stop_handler(stop.clone());

    let engine = Arc::new(Engine::new(store::Store::new(args.state)));

    #[cfg(target_os = "windows")]
    let backend = windows::start(engine.clone(), args.dry_run)?;
    #[cfg(target_os = "linux")]
    let backend = linux::start(engine.clone(), args.dry_run)?;
    #[cfg(target_os = "macos")]
    let backend = macos::start(engine.clone(), args.dry_run)?;
    engine.set_backend(backend);
    if args.demo {
        demo::start(engine.clone());
    }

    // One tick a second moves the histories on.
    let ticker = {
        let (engine, stop) = (engine.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut next = Instant::now() + Duration::from_secs(1);
            while !stop.load(Ordering::SeqCst) {
                let now = Instant::now();
                if now < next {
                    std::thread::sleep((next - now).min(Duration::from_millis(200)));
                    continue;
                }
                next += Duration::from_secs(1);
                if next < now {
                    next = now + Duration::from_secs(1);
                }
                engine.tick();
            }
        })
    };

    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, args.port));
    let result = server::run(engine.clone(), address, token, stop.clone());
    stop.store(true, Ordering::SeqCst);
    let _ = ticker.join();
    engine.shutdown();
    log!("stopped");
    result
}

#[cfg(unix)]
fn install_stop_handler(stop: Arc<AtomicBool>) {
    static STOP: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
    let _ = STOP.set(stop);
    extern "C" fn on_signal(_: libc_signal::c_int) {
        if let Some(stop) = STOP.get() {
            stop.store(true, Ordering::SeqCst);
        }
    }
    unsafe {
        for signal in [libc_signal::SIGINT, libc_signal::SIGTERM, libc_signal::SIGHUP] {
            libc_signal::signal(signal, on_signal as *const () as libc_signal::sighandler_t);
        }
    }
}

#[cfg(unix)]
mod libc_signal {
    pub use libc::{SIGHUP, SIGINT, SIGTERM, c_int, sighandler_t, signal};
}

#[cfg(windows)]
fn install_stop_handler(stop: Arc<AtomicBool>) {
    use ::windows::core::BOOL;
    use ::windows::Win32::System::Console::SetConsoleCtrlHandler;
    static STOP: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
    let _ = STOP.set(stop);
    unsafe extern "system" fn on_ctrl(_: u32) -> BOOL {
        if let Some(stop) = STOP.get() {
            stop.store(true, Ordering::SeqCst);
        }
        // Give the main thread a moment to clean up before Windows ends the process.
        std::thread::sleep(Duration::from_millis(500));
        BOOL(1)
    }
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(on_ctrl), true);
    }
}
