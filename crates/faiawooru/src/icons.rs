//! UI icons: small 24×24 line drawings, served to GPUI's `svg()` element as `icons/<name>.svg`.
//! GPUI uses them as masks and paints them in the element's text color.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

const ICONS: [(&str, &str); 8] = [
    ("close", r#"<path d="M5 5l14 14M19 5L5 19"/>"#),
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
