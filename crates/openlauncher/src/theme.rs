//! OpenLauncher's dark theme, typography, widget helpers, and asset loaders for egui.
//!
//! Matches the visual palette and styling of `ocm/ui_theme.py` and `ocm/appicon.py`.

use std::path::Path;
use std::sync::Arc;

use egui::{
    Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    IconData, Margin, RichText, Stroke, TextStyle, TextureHandle, TextureOptions, Vec2, Visuals,
};

pub const BG: Color32 = Color32::from_rgb(0x12, 0x12, 0x14);
pub const SIDE: Color32 = Color32::from_rgb(0x0c, 0x0c, 0x0e);
pub const CARD: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1f);
pub const CARD2: Color32 = Color32::from_rgb(0x23, 0x23, 0x28);
pub const BORDER: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x33);
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xec, 0xf1);
pub const MUTED: Color32 = Color32::from_rgb(0x9b, 0x9b, 0xa7);
pub const FAINT: Color32 = Color32::from_rgb(0x6b, 0x6b, 0x76);
pub const ACCENT: Color32 = Color32::from_rgb(0xe1, 0x32, 0x3f);
pub const ACCENT_HI: Color32 = Color32::from_rgb(0xf2, 0x50, 0x5c);
#[allow(dead_code)]
pub const ACCENT_LO: Color32 = Color32::from_rgb(0xa8, 0x22, 0x2d);
pub const OK: Color32 = Color32::from_rgb(0x38, 0xc9, 0x83);
pub const WARN: Color32 = Color32::from_rgb(0xf0, 0xa3, 0x3a);
pub const BAD: Color32 = Color32::from_rgb(0xef, 0x4b, 0x56);
pub const LOG: Color32 = Color32::from_rgb(0x0e, 0x0e, 0x10);

const HOVER_BG: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x35);
const NAV_ON: Color32 = Color32::from_rgb(0x1d, 0x1d, 0x22);

/// Configure egui's dark visuals, typography, and Windows system fonts (with Simplified Chinese fallback).
pub fn configure_egui(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.faint_bg_color = CARD;
    visuals.extreme_bg_color = LOG;
    visuals.code_bg_color = LOG;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.window_corner_radius = CornerRadius::same(4);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.hyperlink_color = ACCENT_HI;
    visuals.warn_fg_color = WARN;
    visuals.error_fg_color = BAD;

    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.weak_bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(4);

    visuals.widgets.inactive.bg_fill = CARD2;
    visuals.widgets.inactive.weak_bg_fill = CARD2;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);

    visuals.widgets.hovered.bg_fill = HOVER_BG;
    visuals.widgets.hovered.weak_bg_fill = HOVER_BG;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = BORDER;
    visuals.widgets.active.weak_bg_fill = BORDER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_HI);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    visuals.widgets.open.bg_fill = CARD2;
    visuals.widgets.open.weak_bg_fill = CARD2;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT);
    visuals.widgets.open.corner_radius = CornerRadius::same(4);

    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(13.5, FontFamily::Proportional),
        );
        style
            .text_styles
            .insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(22.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        );
    });

    configure_fonts(ctx);
}

fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_any = false;

    // Primary Proportional font: Segoe UI
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
        loaded_any = true;
    }

    // Symbol fallback: Segoe UI Symbol (renders ⌂, ▾, ▴, ⚙, ≡, ▶, ✓, ✗ cleanly without □ boxes)
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
        fonts.font_data.insert(
            "segoe_ui_symbol".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        let prop = fonts.families.entry(FontFamily::Proportional).or_default();
        let insert_at = if prop.first().map(String::as_str) == Some("segoe_ui") {
            1
        } else {
            0
        };
        prop.insert(insert_at, "segoe_ui_symbol".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("segoe_ui_symbol".to_owned());
        loaded_any = true;
    }

    // Primary Monospace font: Cascadia Mono, falling back to Consolas
    let mono_bytes = std::fs::read(r"C:\Windows\Fonts\CascadiaMono.ttf")
        .or_else(|_| std::fs::read(r"C:\Windows\Fonts\consola.ttf"));
    if let Ok(bytes) = mono_bytes {
        fonts
            .font_data
            .insert("win_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "win_mono".to_owned());
        loaded_any = true;
    }

    // Simplified Chinese fallback: Microsoft YaHei appended to both Proportional and Monospace
    let cjk_bytes = std::fs::read(r"C:\Windows\Fonts\msyh.ttc")
        .or_else(|_| std::fs::read(r"C:\Windows\Fonts\msyh.ttf"));
    if let Ok(bytes) = cjk_bytes {
        fonts
            .font_data
            .insert("msyh".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("msyh".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("msyh".to_owned());
        loaded_any = true;
    }

    if loaded_any {
        ctx.set_fonts(fonts);
    }
}

/// Flat card container: 1px `BORDER`, `CARD` fill, 16px inner margin, slight 4px corner radius.
pub fn card_frame() -> Frame {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .inner_margin(Margin::same(16))
        .corner_radius(CornerRadius::same(4))
}

/// Primary hero call-to-action button (red `ACCENT`, white bold 14pt, generous padding).
pub fn hero_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .color(Color32::WHITE)
            .strong()
            .size(14.0),
    )
    .fill(ACCENT)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(4))
    .min_size(Vec2::new(180.0, 44.0))
}

/// Red accent button (white bold text).
pub fn accent_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).strong())
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(4))
        .min_size(Vec2::new(0.0, 32.0))
}

/// Secondary button (`CARD2` fill).
pub fn secondary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(TEXT))
        .fill(CARD2)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(4))
        .min_size(Vec2::new(0.0, 28.0))
}

/// Sidebar navigation button (`active` highlights with elevated surface and bold text).
pub fn nav_button(text: &str, active: bool) -> egui::Button<'_> {
    let label = if active {
        RichText::new(text).color(TEXT).strong()
    } else {
        RichText::new(text).color(MUTED)
    };
    egui::Button::new(label)
        .fill(if active { NAV_ON } else { SIDE })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(4))
        .min_size(Vec2::new(180.0, 34.0))
}

/// Load the window / taskbar icon from `assets/openlauncher-40.png` or `assets/openlauncher.ico`.
pub fn load_window_icon(root: &Path) -> Option<IconData> {
    let assets = root.join("assets");
    let candidates = [
        assets.join("openlauncher-40.png"),
        assets.join("openlauncher.ico"),
        assets.join("openlauncher.png"),
    ];
    for path in &candidates {
        if let Ok(img) = image::open(path) {
            let rgba = img.to_rgba8();
            let (width, height) = rgba.dimensions();
            return Some(IconData {
                rgba: rgba.into_raw(),
                width,
                height,
            });
        }
    }
    None
}

/// Load the sidebar brand logo texture from `assets/openlauncher-40.png`.
pub fn load_logo_texture(ctx: &egui::Context, root: &Path) -> Option<TextureHandle> {
    let assets = root.join("assets");
    let candidates = [
        assets.join("openlauncher-40.png"),
        assets.join("openlauncher.png"),
    ];
    for path in &candidates {
        if let Ok(img) = image::open(path) {
            let rgba = img.to_rgba8();
            let (width, height) = rgba.dimensions();
            let color_image =
                ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
            return Some(ctx.load_texture(
                "openlauncher_logo",
                color_image,
                TextureOptions::LINEAR,
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn configure_egui_and_load_assets() {
        let ctx = egui::Context::default();
        configure_egui(&ctx);
        assert_eq!(ctx.style().visuals.panel_fill, BG);
        assert_eq!(ctx.style().visuals.window_fill, BG);
        assert_eq!(ctx.style().visuals.extreme_bg_color, LOG);
        assert_eq!(ctx.style().visuals.selection.bg_fill, ACCENT);

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let icon = load_window_icon(&root).expect("openlauncher window icon");
        assert!(icon.width > 0 && icon.height > 0);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);

        let tex = load_logo_texture(&ctx, &root).expect("openlauncher logo texture");
        assert!(tex.size()[0] > 0 && tex.size()[1] > 0);
    }
}
