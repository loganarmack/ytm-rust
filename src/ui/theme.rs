use std::sync::Arc;

use egui::epaint::Shadow;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Style, Visuals,
};

// ── Palette ────────────────────────────────────────────────────────────────
// Near-black neutrals with a faint cool tint, one warm accent.
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(9, 9, 11);
pub const BG_CANVAS: Color32 = Color32::from_rgb(15, 15, 18);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(24, 24, 28);
pub const BG_HOVER: Color32 = Color32::from_rgb(34, 34, 39);
pub const BG_ACTIVE: Color32 = Color32::from_rgb(44, 44, 50);
pub const BG_PLAYER: Color32 = Color32::from_rgb(19, 19, 22);
pub const BORDER: Color32 = Color32::from_rgb(38, 38, 44);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(242, 242, 245);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(163, 163, 173);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(112, 112, 122);

pub const ACCENT: Color32 = Color32::from_rgb(255, 56, 92);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(255, 86, 117);
pub const DANGER_BG: Color32 = Color32::from_rgb(58, 20, 26);
pub const SUCCESS: Color32 = Color32::from_rgb(72, 199, 116);

pub const RADIUS_SM: u8 = 6;
pub const RADIUS_MD: u8 = 10;
pub const RADIUS_LG: u8 = 14;

const SEMIBOLD: &str = "semibold";
const BOLD: &str = "bold";

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

/// Use the system's Segoe UI (no bundled font bytes, so no extra binary
/// size); fall back to egui's built-in font everywhere if it's missing.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var("WINDIR")
        .map(|w| std::path::PathBuf::from(w).join("Fonts"))
        .unwrap_or_else(|_| std::path::PathBuf::from(r"C:\Windows\Fonts"));

    let mut load = |key: &str, file: &str| -> bool {
        match std::fs::read(dir.join(file)) {
            Ok(bytes) => {
                fonts
                    .font_data
                    .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
                true
            }
            Err(_) => false,
        }
    };
    let has_regular = load("segoe", "segoeui.ttf");
    let has_semibold = load("segoe-sb", "seguisb.ttf");
    let has_bold = load("segoe-b", "segoeuib.ttf");

    let fallback: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let family = |primary: Option<&str>| -> Vec<String> {
        let mut v: Vec<String> = primary.map(|p| vec![p.to_owned()]).unwrap_or_default();
        v.extend(fallback.iter().cloned());
        v
    };
    let regular_key = has_regular.then_some("segoe");
    fonts
        .families
        .insert(FontFamily::Proportional, family(regular_key));
    fonts.families.insert(
        FontFamily::Name(SEMIBOLD.into()),
        family(if has_semibold { Some("segoe-sb") } else { regular_key }),
    );
    fonts.families.insert(
        FontFamily::Name(BOLD.into()),
        family(if has_bold { Some("segoe-b") } else { regular_key }),
    );
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context) {
    install_fonts(ctx);

    let mut style = Style::default();
    let mut v = Visuals::dark();

    v.panel_fill = BG_CANVAS;
    v.window_fill = BG_ELEVATED;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_corner_radius = CornerRadius::same(RADIUS_LG);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 36,
        spread: 0,
        color: Color32::from_black_alpha(150),
    };
    v.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(140),
    };
    v.menu_corner_radius = CornerRadius::same(RADIUS_MD);
    v.extreme_bg_color = Color32::from_rgb(12, 12, 14);
    v.faint_bg_color = BG_ELEVATED;
    v.hyperlink_color = ACCENT_HOVER;
    v.override_text_color = None;

    let r = CornerRadius::same(RADIUS_SM);
    v.widgets.noninteractive.bg_fill = BG_ELEVATED;
    v.widgets.noninteractive.weak_bg_fill = BG_ELEVATED;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = r;

    v.widgets.inactive.bg_fill = BG_HOVER;
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = r;

    v.widgets.hovered.bg_fill = BG_ACTIVE;
    v.widgets.hovered.weak_bg_fill = BG_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.hovered.corner_radius = r;
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = BG_ACTIVE;
    v.widgets.active.weak_bg_fill = BG_ACTIVE;
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = r;
    v.widgets.active.expansion = 0.0;

    v.widgets.open = v.widgets.active;

    v.selection.bg_fill = Color32::from_rgb(120, 32, 50);
    v.selection.stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.text_cursor.stroke = Stroke::new(1.5_f32, ACCENT);

    style.visuals = v;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.interact_size.y = 30.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 8.0,
        floating_width: 3.0,
        floating_allocated_width: 0.0,
        dormant_background_opacity: 0.0,
        dormant_handle_opacity: 0.25,
        active_background_opacity: 0.0,
        active_handle_opacity: 0.6,
        interact_background_opacity: 0.0,
        interact_handle_opacity: 0.8,
        ..egui::style::ScrollStyle::floating()
    };
    style
        .text_styles
        .insert(egui::TextStyle::Body, regular(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, regular(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, regular(12.0));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, bold(26.0));

    ctx.set_style(style);
}

/// Load a CJK fallback font the first time such text is drawn. These fonts
/// are 9–13 MB each, so we only pay for them if the library needs them.
pub fn ensure_script_fonts(ctx: &egui::Context, text: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static CJK: AtomicBool = AtomicBool::new(false);
    static HANGUL: AtomicBool = AtomicBool::new(false);

    if text.is_ascii() {
        return;
    }
    let (mut cjk, mut hangul) = (false, false);
    for c in text.chars() {
        match c as u32 {
            0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF => hangul = true,
            0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FA1F => cjk = true,
            _ => {}
        }
    }
    let load = |flag: &AtomicBool, name: &str, file: &str| {
        if flag.swap(true, Ordering::Relaxed) {
            return;
        }
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let Ok(bytes) = std::fs::read(std::path::Path::new(&dir).join("Fonts").join(file)) else {
            return;
        };
        let families = [
            FontFamily::Proportional,
            FontFamily::Name(SEMIBOLD.into()),
            FontFamily::Name(BOLD.into()),
        ]
        .into_iter()
        .map(|family| egui::epaint::text::InsertFontFamily {
            family,
            priority: egui::epaint::text::FontPriority::Lowest,
        })
        .collect();
        ctx.add_font(egui::epaint::text::FontInsert::new(
            name,
            FontData::from_owned(bytes),
            families,
        ));
    };
    if cjk {
        load(&CJK, "cjk-fallback", "msgothic.ttc");
    }
    if hangul {
        load(&HANGUL, "hangul-fallback", "malgun.ttf");
    }
}
