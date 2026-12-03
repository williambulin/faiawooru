//! App icons for the API's `/icon` endpoint, so a remote frontend sees the managed machine's icons.
//! - Windows: the executable's own icon (48 px), as PNG.
//! - Linux: the icon of the .desktop entry that launches the executable, from the icon theme (PNG or SVG).
//! - macOS: the icon of the outermost .app bundle the executable is in (64 px), as PNG; none for executables
//!   outside a bundle (command-line tools, system daemons), which get the frontend's letter instead.

use std::collections::HashMap;
use std::sync::Mutex;

pub struct Icon {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
}

static CACHE: Mutex<Option<HashMap<String, Option<std::sync::Arc<Icon>>>>> = Mutex::new(None);

pub fn get(path: &str) -> Option<std::sync::Arc<Icon>> {
    if let Some(cached) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return cached.clone();
    }
    let icon = load(path).map(std::sync::Arc::new);
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_string(), icon.clone());
    icon
}

#[cfg(target_os = "windows")]
fn load(path: &str) -> Option<Icon> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Shell::SHDefExtractIconW;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
    use windows::core::HSTRING;

    const SIZE: u32 = 48;
    if !std::path::Path::new(path).is_file() {
        return None;
    }
    unsafe {
        let mut icon = HICON::default();
        SHDefExtractIconW(&HSTRING::from(path), 0, 0, Some(&mut icon), None, SIZE).ok().ok()?;
        if icon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let got = GetIconInfo(icon, &mut info);
        let result = (|| {
            got.ok()?;
            let dc = CreateCompatibleDC(None);
            let read = |bitmap: HBITMAP| -> Option<(Vec<u8>, usize, usize)> {
                let mut header = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, ..Default::default() },
                    ..Default::default()
                };
                if GetDIBits(dc, bitmap, 0, 0, None, &mut header, DIB_RGB_COLORS) == 0 {
                    return None;
                }
                let (w, h) = (header.bmiHeader.biWidth as usize, header.bmiHeader.biHeight.unsigned_abs() as usize);
                header.bmiHeader.biBitCount = 32;
                header.bmiHeader.biCompression = BI_RGB.0;
                header.bmiHeader.biHeight = -(h as i32); // top-down
                let mut pixels = vec![0u8; w * h * 4];
                let lines = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as *mut _), &mut header, DIB_RGB_COLORS);
                (lines != 0).then_some((pixels, w, h))
            };
            let color = if info.hbmColor.is_invalid() { None } else { read(info.hbmColor) };
            let mask = read(info.hbmMask);
            let _ = DeleteDC(dc);
            let (mut pixels, w, h) = color?;
            // Old icons have no alpha channel: take the transparency from the AND mask.
            if pixels.chunks_exact(4).all(|p| p[3] == 0) {
                if let Some((mask, mw, _)) = mask.filter(|(_, mw, mh)| *mw == w && *mh >= h) {
                    for y in 0..h {
                        for x in 0..w {
                            let transparent = mask[(y * mw + x) * 4] != 0;
                            pixels[(y * w + x) * 4 + 3] = if transparent { 0 } else { 255 };
                        }
                    }
                }
            }
            // BGRA → RGBA
            for p in pixels.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            encode_png(&pixels, w as u32, h as u32)
        })();
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor.into());
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask.into());
        }
        let _ = DestroyIcon(icon);
        result.map(|bytes| Icon { bytes, content_type: "image/png" })
    }
}

#[cfg(target_os = "windows")]
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(rgba).ok()?;
    Some(out)
}

#[cfg(target_os = "linux")]
fn load(path: &str) -> Option<Icon> {
    use std::path::{Path, PathBuf};
    let binary = Path::new(path).file_name()?.to_string_lossy().into_owned();
    // The .desktop entry whose Exec runs this binary (or whose name / StartupWMClass is it).
    let mut dirs: Vec<PathBuf> = vec!["/usr/share/applications".into(), "/usr/local/share/applications".into()];
    dirs.push("/var/lib/flatpak/exports/share/applications".into());
    if let Ok(entries) = std::fs::read_dir("/home") {
        for home in entries.flatten() {
            dirs.push(home.path().join(".local/share/applications"));
        }
    }
    let mut icon_name = None;
    'search: for dir in &dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let file = entry.path();
            if file.extension().is_none_or(|e| e != "desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let field = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)).map(|v| v.trim().to_string());
            let exec_binary = field("Exec=").and_then(|exec| {
                let first = exec.split_whitespace().find(|w| !w.contains('='))?.trim_matches('"').to_string();
                Path::new(&first).file_name().map(|n| n.to_string_lossy().into_owned())
            });
            let stem = file.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            let matches = exec_binary.as_deref() == Some(binary.as_str())
                || field("StartupWMClass=").is_some_and(|c| c.eq_ignore_ascii_case(&binary))
                || stem == binary.to_lowercase();
            if matches {
                if let Some(icon) = field("Icon=") {
                    icon_name = Some(icon);
                    break 'search;
                }
            }
        }
    }
    let name = icon_name.unwrap_or(binary);
    let read = |file: PathBuf| -> Option<Icon> {
        let bytes = std::fs::read(&file).ok()?;
        let content_type = match file.extension()?.to_str()? {
            "png" => "image/png",
            "svg" => "image/svg+xml",
            _ => return None,
        };
        Some(Icon { bytes, content_type })
    };
    if name.starts_with('/') {
        return read(PathBuf::from(&name));
    }
    let themes = ["hicolor", "breeze", "Papirus", "Adwaita"];
    let sizes = ["48x48", "64x64", "scalable", "128x128", "256x256", "32x32"];
    for base in ["/usr/share/icons", "/usr/local/share/icons", "/var/lib/flatpak/exports/share/icons"] {
        for theme in themes {
            for size in sizes {
                for ext in ["png", "svg"] {
                    let file = PathBuf::from(format!("{base}/{theme}/{size}/apps/{name}.{ext}"));
                    if file.exists() {
                        return read(file);
                    }
                }
            }
        }
    }
    ["png", "svg"].iter().find_map(|ext| read(PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}"))))
}

#[cfg(target_os = "macos")]
fn load(path: &str) -> Option<Icon> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

    const SIZE: isize = 64;
    let bundle = app_bundle(path)?;
    objc2::rc::autoreleasepool(|_| unsafe {
        let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&bundle));
        // Drawn into a bitmap of our size: the image itself holds every size from 16 to 1024 px.
        let bitmap = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            SIZE,
            SIZE,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        image.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE as f64, SIZE as f64)));
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let png = bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?;
        Some(Icon { bytes: png.to_vec(), content_type: "image/png" })
    })
}

/// The outermost `.app` an executable is in: `/Applications/Foo.app/Contents/Frameworks/Foo Helper.app/...`
/// is Foo's.
#[cfg(target_os = "macos")]
fn app_bundle(path: &str) -> Option<String> {
    let path = std::path::Path::new(path);
    let bundle = path.ancestors().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"))).last()?;
    // The real bundle: asked through a symlink (/Applications/Safari.app), the icon gets an alias arrow.
    let bundle = std::fs::canonicalize(bundle).ok()?;
    bundle.is_dir().then(|| bundle.to_string_lossy().into_owned())
}
