use once_cell::sync::Lazy;

/// Branding constants and helpers for the GeoSeek Greenfield application.
/// Canonical company domain identifier used for configuration directories.
pub const STORAGE_DOMAIN: &str = "com";

/// Company/organisation identifier used for configuration directories.
pub const STORAGE_ORG: &str = "GeoSeek";

/// Application identifier used for configuration directories.
pub const STORAGE_APP_NAME: &str = "Geoseek Greenfield";

/// Public-facing product name for UI labels.
pub const PRODUCT_NAME: &str = "Geoseek Greenfield";

/// Short form of the product name that fits tight UI spaces.
pub const PRODUCT_SHORT: &str = "GeoSeek";

static WINDOW_ICON: Lazy<(Vec<u8>, u32, u32)> = Lazy::new(|| {
    decode_png(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../geoseek_icon.png"
    )))
});

static UI_LOGO: Lazy<(Vec<u8>, u32, u32)> = Lazy::new(|| {
    decode_png(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../geoseek_logo_wh.png"
    )))
});

/// Raw RGBA data for the application window icon.
pub fn window_icon_rgba() -> (&'static [u8], u32, u32) {
    let (data, width, height) = &*WINDOW_ICON;
    (data.as_slice(), *width, *height)
}

/// Semi-transparent UI logo in RGBA format for HUD overlays.
pub fn ui_logo_rgba(alpha: f32) -> (Vec<u8>, u32, u32) {
    let (data, width, height) = &*UI_LOGO;
    let mut tinted = data.clone();
    let factor = alpha.clamp(0.0, 1.0);
    for pixel in tinted.chunks_exact_mut(4) {
        let a = pixel[3] as f32 * factor;
        pixel[3] = a.round().clamp(0.0, 255.0) as u8;
    }
    (tinted, *width, *height)
}

fn decode_png(bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let image = image::load_from_memory(bytes).expect("Failed to decode branding PNG");
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    (rgba.into_raw(), width, height)
}
