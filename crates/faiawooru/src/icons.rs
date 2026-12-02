//! UI icons: small 24×24 line drawings, served to GPUI's `svg()` element as `icons/<name>.svg`.
//! GPUI uses them as masks and paints them in the element's text color.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

const ICONS: &[(&str, &str)] = &[
    ("close", r#"<path d="M5 5l14 14M19 5L5 19"/>"#),
    ("search", r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L21 21"/>"#),
    ("minimize", r#"<path d="M5 12h14"/>"#),
    ("maximize", r#"<rect x="5" y="5" width="14" height="14" rx="1"/>"#),
    ("restore", r#"<rect x="4" y="8" width="12" height="12" rx="1"/><path d="M8 8V5a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1h-3"/>"#),
    ("expand", r#"<path d="M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7"/>"#),
    ("chevron-up", r#"<path d="M6 15l6-6 6 6"/>"#),
    ("chevron-right", r#"<path d="M9 6l6 6-6 6"/>"#),
    ("check", r#"<path d="M5 12.5l4.5 4.5L19 7.5"/>"#),
    ("block", r#"<circle cx="12" cy="12" r="8.5"/><path d="M6 6l12 12"/>"#),
    ("home", r#"<path d="M4 11l8-7 8 7"/><path d="M6 9.5V20h12V9.5"/><path d="M10 20v-5h4v5"/>"#),
    ("inherit", r#"<path d="M9 5L4 10l5 5"/><path d="M4 10h9a7 7 0 0 1 7 7v2"/>"#),
    ("target", r#"<circle cx="12" cy="12" r="8.5"/><circle cx="12" cy="12" r="4.5"/><circle cx="12" cy="12" r="0.8"/>"#),
    ("chevron-down", r#"<path d="M6 9l6 6 6-6"/>"#),
    ("down", r#"<path d="M12 4v16M5 13l7 7 7-7"/>"#),
    ("up", r#"<path d="M12 20V4M5 11l7-7 7 7"/>"#),
    (
        "wall",
        r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.3h18M3 14.6h18M9 4v5.3M15 4v5.3M6 9.3v5.3M12 9.3v5.3M18 9.3v5.3M9 14.6V20M15 14.6V20"/>"#,
    ),
    ("globe", r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>"#),
    ("power", r#"<path d="M12 3v9"/><path d="M6.3 6.8a8 8 0 1 0 11.4 0"/>"#),
    ("list", r#"<path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01"/>"#),
    ("apps", r#"<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><rect x="14" y="14" width="6" height="6" rx="1"/>"#),
];

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let name = path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg"));
        Ok(ICONS.iter().find(|(n, _)| Some(*n) == name).map(|(_, body)| {
            Cow::Owned(
                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
                )
                .into_bytes(),
            )
        }))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS.iter().map(|(n, _)| format!("icons/{n}.svg").into()).collect())
    }
}
