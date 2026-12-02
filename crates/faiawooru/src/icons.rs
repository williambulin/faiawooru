//! UI icons, served to GPUI's `svg()` element as `icons/<name>.svg`. GPUI uses them as masks and paints them in
//! the element's text color.
//!
//! Material Symbols (outlined, weight 400; Apache 2.0) from `assets/icons`, built into the binary, plus the
//! brick-wall logo drawn here.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

macro_rules! material {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*]
    };
}

const MATERIAL: &[(&str, &[u8])] = material![
    "close", "search", "minimize", "maximize", "restore", "expand", "chevron-up", "chevron-down", "chevron-right",
    "check", "block", "lan", "inherit", "down", "up", "globe", "power", "list", "apps", "settings", "requests",
    "ethernet", "wifi", "vpn", "virtual", "network", "active", "allowed", "lock-open", "shield", "login", "timer",
    "refresh", "restart", "forward", "warning", "error", "info", "skip", "schedule", "dns", "history", "ask",
    "copy", "visibility", "visibility-off",
];

/// Drawn here: a brick wall (the logo).
const WALL: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.3h18M3 14.6h18M9 4v5.3M15 4v5.3M6 9.3v5.3M12 9.3v5.3M18 9.3v5.3M9 14.6V20M15 14.6V20"/></svg>"#;

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let Some(name) = path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg")) else {
            return Ok(None);
        };
        if name == "wall" {
            return Ok(Some(Cow::Borrowed(WALL.as_bytes())));
        }
        Ok(MATERIAL.iter().find(|(n, _)| *n == name).map(|(_, svg)| Cow::Borrowed(*svg)))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(std::iter::once("wall").chain(MATERIAL.iter().map(|(n, _)| *n)).map(|n| format!("icons/{n}.svg").into()).collect())
    }
}
