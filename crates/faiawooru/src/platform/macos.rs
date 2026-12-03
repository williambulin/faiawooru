//! macOS: a menu bar item (an accessory app, no Dock icon) and the administrator password dialog (through
//! osascript) to start the backend as root.

use crate::Event;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSString};
use std::sync::OnceLock;

static ON_EVENT: OnceLock<Box<dyn Fn(Event) + Send + Sync>> = OnceLock::new();

fn send(event: Event) {
    if let Some(on_event) = ON_EVENT.get() {
        on_event(event);
    }
}

pub fn bring_to_front(_window: &gpui::Window) {}

pub fn keep_on_top(_window: &gpui::Window) {}

pub fn keep_hidden(_window: &gpui::Window) {}

pub fn utc_offset_seconds() -> i64 {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() { 0 } else { tm.tm_gmtoff as i64 }
    }
}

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

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `MenuTarget` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FaiawooruMenuTarget"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(open:))]
        fn open(&self, _sender: Option<&AnyObject>) {
            send(Event::Toggle(None));
        }

        #[unsafe(method(openWindow:))]
        fn open_window(&self, _sender: Option<&AnyObject>) {
            send(Event::OpenWindow);
        }

        #[unsafe(method(quitUi:))]
        fn quit_ui(&self, _sender: Option<&AnyObject>) {
            send(Event::QuitUi);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            send(Event::Quit);
        }
    }
);

pub fn start_tray(on_event: impl Fn(Event) + Send + Sync + 'static) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("the tray must be added on the main thread")?;
    ON_EVENT.set(Box::new(on_event)).map_err(|_| "tray added twice")?;
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let target: Retained<MenuTarget> = unsafe { msg_send![MenuTarget::alloc(mtm), init] };
    let menu = NSMenu::new(mtm);
    let item = |title: &str, action, key: &str| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        unsafe { item.setTarget(Some(&target)) };
        item
    };
    menu.addItem(&item("Open faiawooru", sel!(open:), ""));
    menu.addItem(&item("Open in a Window", sel!(openWindow:), ""));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&item("Close the Window Only (Keep the Firewall)", sel!(quitUi:), ""));
    menu.addItem(&item("Quit and Remove All Firewall Rules", sel!(quit:), "q"));

    let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = status.button(mtm) {
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("shield.lefthalf.filled"),
            Some(&NSString::from_str("faiawooru")),
        );
        if let Some(image) = image {
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
    }
    status.setMenu(Some(&menu));
    std::mem::forget((status, menu, target));
    Ok(())
}
