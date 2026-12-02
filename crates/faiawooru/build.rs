// On Windows, draws the app icon into an .ico and embeds it as icon resource 1, which Explorer shows for
// faiawooru.exe and GPUI uses for its windows.

include!("src/platform/icon_art.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/platform/icon_art.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("faiawooru.ico");
    std::fs::write(&ico, ico_file(&[16, 20, 24, 32, 40, 48, 64, 96, 128, 256])).unwrap();
    let rc = out.join("faiawooru.rc");
    let path = ico.display().to_string().replace('\\', "/");
    std::fs::write(&rc, format!("1 ICON \"{path}\"\n")).unwrap();
    embed_resource::compile(&rc, embed_resource::NONE).manifest_optional().unwrap();
}

/// An .ico holding one 32-bit BMP image per size.
fn ico_file(sizes: &[usize]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&size| bmp_image(size)).collect();
    let mut file = Vec::new();
    file.extend_from_slice(&[0, 0, 1, 0]);
    file.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len();
    for (&size, image) in sizes.iter().zip(&images) {
        let side = if size >= 256 { 0 } else { size as u8 };
        file.extend_from_slice(&[side, side, 0, 0]);
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&32u16.to_le_bytes());
        file.extend_from_slice(&(image.len() as u32).to_le_bytes());
        file.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += image.len();
    }
    for image in images {
        file.extend_from_slice(&image);
    }
    file
}

/// A BITMAPINFOHEADER, the BGRA rows bottom-up, then an AND mask.
fn bmp_image(size: usize) -> Vec<u8> {
    let pixels = draw_icon(size, true);
    let mask_row = size.div_ceil(32) * 4;
    let mut image = Vec::new();
    for value in [40u32, size as u32, 2 * size as u32] {
        image.extend_from_slice(&value.to_le_bytes());
    }
    image.extend_from_slice(&1u16.to_le_bytes());
    image.extend_from_slice(&32u16.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&((size * size * 4 + mask_row * size) as u32).to_le_bytes());
    image.extend_from_slice(&[0; 16]);
    for y in (0..size).rev() {
        image.extend_from_slice(&pixels[y * size * 4..(y + 1) * size * 4]);
    }
    for y in (0..size).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..size {
            if pixels[(y * size + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        image.extend_from_slice(&row);
    }
    image
}
