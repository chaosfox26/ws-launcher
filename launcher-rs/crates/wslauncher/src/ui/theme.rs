//! Colours, fixed rectangles and fonts (SPEC-C 1 to 5 and Appendix B).

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

// ---- window / frame ----
pub const WIN_W: f32 = 1024.0;
pub const WIN_H: f32 = 708.0;
pub const FRAME_H: f32 = 686.0;
pub const FRAME_RADIUS: f32 = 12.0;
pub const TITLE_Y: f32 = 1.0;
pub const TITLE_H: f32 = 54.0;
pub const BANNER_Y: f32 = 55.0;
pub const BANNER_H: f32 = 556.0;
pub const FOOTER_Y: f32 = 611.0;
pub const FOOTER_H: f32 = 74.0;

// ---- colours ----
pub const WIN_BG: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x22);
pub const WIN_BORDER: Color32 = Color32::from_rgb(0x34, 0x38, 0x3f);
pub const LINE: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x34);
pub const BANNER_BASE: Color32 = Color32::from_rgb(0x0a, 0x0b, 0x0d);
pub const TITLE_TOP: Color32 = Color32::from_rgb(0x23, 0x26, 0x2d);
pub const TITLE_BOT: Color32 = Color32::from_rgb(0x19, 0x1b, 0x20);
pub const FOOT_TOP: Color32 = Color32::from_rgb(0x1a, 0x1c, 0x21);
pub const FOOT_BOT: Color32 = Color32::from_rgb(0x14, 0x15, 0x19);
pub const GREEN_TOP: Color32 = Color32::from_rgb(0x6a, 0xb0, 0x04);
pub const GREEN_BOT: Color32 = Color32::from_rgb(0x5c, 0x9a, 0x03);
pub const RED_TOP: Color32 = Color32::from_rgb(0xe0, 0x57, 0x4e);
pub const RED_BOT: Color32 = Color32::from_rgb(0xc0, 0x39, 0x2b);
pub const BLUE: Color32 = Color32::from_rgb(0x2a, 0xac, 0xe3);
pub const INK: Color32 = Color32::from_rgb(0xee, 0xf2, 0xf7);
pub const MUTED: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xb2);
pub const FAINT: Color32 = Color32::from_rgb(0x6b, 0x74, 0x82);
pub const MENU_BG: Color32 = Color32::from_rgb(0x20, 0x24, 0x2c);
pub const MENU_BORDER: Color32 = Color32::from_rgb(0x36, 0x3b, 0x44);
pub const FIELD_BG: Color32 = Color32::from_rgb(0x12, 0x15, 0x1b);
pub const FIELD_BORDER: Color32 = Color32::from_rgb(0x36, 0x3b, 0x44);
pub const RO_BORDER: Color32 = Color32::from_rgb(0x2c, 0x31, 0x3a);
pub const PATH_TXT: Color32 = Color32::from_rgb(0xbf, 0xe2, 0xf2);
pub const RO_TXT: Color32 = Color32::from_rgb(0x8f, 0x9a, 0xa8);
pub const SELECT_TXT: Color32 = Color32::from_rgb(0xcf, 0xd6, 0xe2);
pub const PROG_LEFT: Color32 = Color32::from_rgb(0xdf, 0xe6, 0xee);
pub const PROG_RIGHT: Color32 = Color32::from_rgb(0xc4, 0xcc, 0xd6);
pub const TOAST_TXT: Color32 = Color32::from_rgb(0xdf, 0xe6, 0xee);
pub const RADIO_RING: Color32 = Color32::from_rgb(0x4a, 0x50, 0x60);
pub const RADIO_OFF_RING: Color32 = Color32::from_rgb(0x3a, 0x3f, 0x4c);
pub const ST_EMPTY: Color32 = Color32::from_rgb(0x7f, 0xb4, 0xde);
pub const ST_FOUND: Color32 = Color32::from_rgb(0x6a, 0xb0, 0x4c);
pub const PILL_LIVE: Color32 = Color32::from_rgb(0x6f, 0xe3, 0x9a);
pub const PILL_LIVE_BORDER: Color32 = Color32::from_rgb(0x2c, 0x6b, 0x45);
pub const PILL_OFF: Color32 = Color32::from_rgb(0xff, 0x7a, 0x7a);
pub const PILL_OFF_BORDER: Color32 = Color32::from_rgb(0x6b, 0x2c, 0x2c);
pub const PILL_CHECK: Color32 = Color32::from_rgb(0x8f, 0x9a, 0xa8);
pub const PILL_CHECK_BORDER: Color32 = Color32::from_rgb(0x3a, 0x3f, 0x4c);
pub const SB_BG: Color32 = Color32::from_rgb(0x25, 0x2a, 0x33);
pub const SB_BORDER: Color32 = Color32::from_rgb(0x3a, 0x40, 0x4b);
pub const SB_TXT: Color32 = Color32::from_rgb(0xdf, 0xe6, 0xee);
pub const SB_HOVER_BG: Color32 = Color32::from_rgb(0x2e, 0x34, 0x40);
pub const SB_HOVER_BORDER: Color32 = Color32::from_rgb(0x4a, 0x51, 0x5e);
// "WS LAUNCHER CDN" tag: neon blue to neon purple letters, blue inner and purple outer glow (owner, 17 Dec 2026)
pub const TAG_A: [u8; 3] = [0x4d, 0xe8, 0xff];
pub const TAG_B: [u8; 3] = [0xc4, 0x6b, 0xff];
pub const GLOW_BLUE: [u8; 3] = [0, 200, 255];
pub const GLOW_PURPLE: [u8; 3] = [170, 60, 255];
pub const DIALOG_BG: Color32 = Color32::from_rgb(0x15, 0x19, 0x20);
pub const DIALOG_TITLE: Color32 = Color32::from_rgb(0xe8, 0xee, 0xf5);
pub const DIALOG_BODY: Color32 = Color32::from_rgb(0x87, 0x94, 0xa5);

pub const FILL_STOPS: [(f32, [u8; 3]); 4] = [
    (0.0, [0x0e, 0x9f, 0xf2]),
    (0.4, [0x9c, 0xe9, 0xff]),
    (0.6, [0x9c, 0xe9, 0xff]),
    (1.0, [0x0e, 0x9f, 0xf2]),
];

// ---- progress ----
pub const TRACK_X: f32 = 21.0;
pub const TRACK_Y: f32 = 566.0;
pub const TRACK_W: f32 = 982.0;
pub const TRACK_H: f32 = 6.0;
pub const PROGRESS_EASE_S: f32 = 0.25;
/// Clear space between a progress label and the logo.
pub const LABEL_LOGO_GAP: f32 = 14.0;

// ---- footer ----
pub const SPLIT_RIGHT: f32 = 1005.0;
pub const SPLIT_Y: f32 = 625.0;
pub const SPLIT_H: f32 = 48.0;
pub const COG_W: f32 = 46.0;
pub const LOGO_BOTTOM: f32 = 708.0;
pub const LOGO_CX: f32 = 512.0;
pub const LOGO_W_NEXUS: f32 = 322.0;
pub const LOGO_W_BEZ: f32 = 300.0;
pub const GEAR_HOVER_S: f32 = 0.2;

// ---- menu ----
pub const MENU_RIGHT: f32 = 1005.0;
pub const MENU_BOTTOM: f32 = 599.0;
pub const MENU_MAX_H: f32 = 568.0;
pub const MENU_ROW_W: f32 = 204.0;

// ---- toast ----
pub const TOAST_TOP: f32 = 65.0;
pub const TOAST_MAX_W: f32 = 715.0;

// ---- fonts ----
pub const FONT_BOLD: &str = "sans-bold";
pub const FONT_BLACK: &str = "sans-black";
pub const FONT_MONO: &str = "mono";
pub const FONT_MONO_BOLD: &str = "mono-bold";

pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn sans_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_BOLD.into()))
}
pub fn sans_black(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_BLACK.into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_MONO.into()))
}
pub fn mono_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_MONO_BOLD.into()))
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

pub fn rgba(rgb: [u8; 3], a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        rgb[0],
        rgb[1],
        rgb[2],
        (a.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// Install the embedded Noto fonts (SPEC-C 5.1). The egui default fonts stay behind them as fallback
/// for symbols Noto lacks, and system fonts for other scripts come last (`sysfonts`).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let embedded: [(&str, &'static [u8]); 5] = [
        (
            "noto-sans",
            include_bytes!("../../../../assets/fonts/NotoSans-Regular.ttf"),
        ),
        (
            "noto-sans-bold",
            include_bytes!("../../../../assets/fonts/NotoSans-Bold.ttf"),
        ),
        (
            "noto-sans-black",
            include_bytes!("../../../../assets/fonts/NotoSans-Black.ttf"),
        ),
        (
            "noto-mono",
            include_bytes!("../../../../assets/fonts/NotoSansMono-Regular.ttf"),
        ),
        (
            "noto-mono-bold",
            include_bytes!("../../../../assets/fonts/NotoSansMono-Bold.ttf"),
        ),
    ];
    for (name, bytes) in embedded {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let prop_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    // Noto Sans has no arrow (U+2192, used in "Cog → Source" toasts); Noto Sans Mono does, so it is the
    // first fallback behind each sans face.
    let chain = |first: &str, second: Option<&str>, tail: &[String]| -> Vec<String> {
        let mut v = vec![first.to_owned()];
        v.extend(second.map(str::to_owned));
        v.extend(tail.iter().cloned());
        v
    };
    fonts.families.insert(
        FontFamily::Proportional,
        chain("noto-sans", Some("noto-mono"), &prop_tail),
    );
    fonts.families.insert(
        FontFamily::Name(FONT_BOLD.into()),
        chain("noto-sans-bold", Some("noto-mono-bold"), &prop_tail),
    );
    fonts.families.insert(
        FontFamily::Name(FONT_BLACK.into()),
        chain("noto-sans-black", Some("noto-mono-bold"), &prop_tail),
    );
    fonts.families.insert(
        FontFamily::Name(FONT_MONO.into()),
        chain("noto-mono", None, &mono_tail),
    );
    fonts.families.insert(
        FontFamily::Name(FONT_MONO_BOLD.into()),
        chain("noto-mono-bold", None, &mono_tail),
    );
    // folder names in Chinese, Japanese, Korean, Arabic, Hebrew, Thai or Hindi: system fonts, last of all
    super::sysfonts::install(&mut fonts);
    ctx.set_fonts(fonts);
}
