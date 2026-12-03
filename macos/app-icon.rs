// Writes Faiawooru.app's icon set from the same drawing as the tray icon and the Windows .ico
// (crates/faiawooru/src/platform/icon_art.rs). Built and run by scripts/macos-app.sh, which turns the folder into
// AppIcon.icns with iconutil:
//
//     rustc -O macos/app-icon.rs -o <bin> && <bin> <dir>/AppIcon.iconset
//
// macOS app icons keep a margin around the shape: the drawing fills 824 of 1024 px, centered.

include!("../crates/faiawooru/src/platform/icon_art.rs");

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: app-icon <dir>.iconset"));
    std::fs::create_dir_all(&dir).unwrap();
    for points in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let size = points * scale;
            let name = if scale == 1 { format!("icon_{points}x{points}.png") } else { format!("icon_{points}x{points}@2x.png") };
            std::fs::write(dir.join(name), png(size, &with_margin(size))).unwrap();
        }
    }
}

/// The drawing at 824/1024 of `size`, centered on a transparent square.
fn with_margin(size: usize) -> Vec<u8> {
    let body = (size * 824 + 512) / 1024;
    let offset = (size - body) / 2;
    let art = draw_icon(body, false);
    let mut out = vec![0u8; size * size * 4];
    for y in 0..body {
        let from = y * body * 4;
        let to = ((y + offset) * size + offset) * 4;
        out[to..to + body * 4].copy_from_slice(&art[from..from + body * 4]);
    }
    out
}

/// A minimal RGBA PNG: zlib with stored (uncompressed) blocks, which iconutil compresses anyway.
fn png(size: usize, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(size * (size * 4 + 1));
    for row in rgba.chunks(size * 4) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push((i + 1 == blocks.len()) as u8);
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(size as u32).to_be_bytes());
    ihdr.extend_from_slice(&(size as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8 bits, RGBA

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    for (kind, data) in [(b"IHDR", &ihdr), (b"IDAT", &zlib), (b"IEND", &Vec::new())] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
