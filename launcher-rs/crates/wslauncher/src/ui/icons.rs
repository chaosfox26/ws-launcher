//! Menu and gear icons (SPEC-C Appendix A), as SVG with explicit colours (the loader has no `currentColor`).

use eframe::egui::{self, Color32, Rect, Vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    GameDir,
    Source,
    Install,
    Language,
    Server,
    Proton,
    Look,
    AppMenu,
    About,
    Gear,
}

macro_rules! stroke_svg {
    ($body:literal) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#9aa3b2" stroke-width="1.6">"##,
            $body,
            "</svg>"
        )
    };
}

const GAME_DIR: &str = stroke_svg!(r#"<path d="M3 7h6l2 2h10v10H3z"/>"#);
const SOURCE: &str = stroke_svg!(r#"<path d="M12 3v10M8 11l4 4 4-4M5 20h14"/>"#);
const INSTALL: &str = stroke_svg!(r#"<path d="M12 3v12M7.5 10.5 12 15l4.5-4.5M4 20h16"/>"#);
const LANGUAGE: &str = stroke_svg!(
    r#"<path d="M3 5h11M9 3v2c0 5-2.5 8-6 9M6 10c0 3 3 5.5 8 6M14 20l4-9 4 9M15.5 17h5"/>"#
);
const SERVER: &str = stroke_svg!(
    r#"<rect x="3" y="4" width="18" height="6" rx="1.5"/><rect x="3" y="14" width="18" height="6" rx="1.5"/><path d="M7 7h.01M7 17h.01"/>"#
);
const PROTON: &str = stroke_svg!(
    r#"<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M12 12l8-4.5M12 12v9M12 12L4 7.5"/>"#
);
const LOOK: &str = stroke_svg!(
    r##"<circle cx="12" cy="12" r="8.5"/><path d="M12 3.5a8.5 8.5 0 0 0 0 17z" fill="#9aa3b2" stroke="none"/>"##
);
const APP_MENU: &str = stroke_svg!(
    r#"<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><path d="M17 14v6M14 17h6"/>"#
);
const ABOUT: &str =
    stroke_svg!(r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5.5M12 7.5h.01"/>"#);
const GEAR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff" stroke="none"><path d="M19.43 12.98c.04-.32.07-.65.07-.98s-.03-.66-.07-.98l2.11-1.65a.5.5 0 0 0 .12-.64l-2-3.46a.5.5 0 0 0-.61-.22l-2.49 1a7.3 7.3 0 0 0-1.69-.98l-.38-2.65A.49.49 0 0 0 14 2h-4a.49.49 0 0 0-.49.42l-.38 2.65c-.61.25-1.17.58-1.69.98l-2.49-1a.5.5 0 0 0-.61.22l-2 3.46a.5.5 0 0 0 .12.64l2.11 1.65c-.04.32-.07.65-.07.98s.03.66.07.98l-2.11 1.65a.5.5 0 0 0-.12.64l2 3.46c.13.22.39.3.61.22l2.49-1c.52.4 1.08.73 1.69.98l.38 2.65c.04.24.25.42.49.42h4c.24 0 .45-.18.49-.42l.38-2.65c.61-.25 1.17-.59 1.69-.98l2.49 1c.22.08.48 0 .61-.22l2-3.46a.5.5 0 0 0-.12-.64l-2.11-1.65zM12 15.5A3.5 3.5 0 1 1 12 8.5a3.5 3.5 0 0 1 0 7z"/></svg>"##;

impl Icon {
    fn svg(self) -> &'static str {
        match self {
            Icon::GameDir => GAME_DIR,
            Icon::Source => SOURCE,
            Icon::Install => INSTALL,
            Icon::Language => LANGUAGE,
            Icon::Server => SERVER,
            Icon::Proton => PROTON,
            Icon::Look => LOOK,
            Icon::AppMenu => APP_MENU,
            Icon::About => ABOUT,
            Icon::Gear => GEAR,
        }
    }

    fn uri(self) -> &'static str {
        match self {
            Icon::GameDir => "bytes://wsl-gamedir.svg",
            Icon::Source => "bytes://wsl-source.svg",
            Icon::Install => "bytes://wsl-install.svg",
            Icon::Language => "bytes://wsl-language.svg",
            Icon::Server => "bytes://wsl-server.svg",
            Icon::Proton => "bytes://wsl-proton.svg",
            Icon::Look => "bytes://wsl-look.svg",
            Icon::AppMenu => "bytes://wsl-appmenu.svg",
            Icon::About => "bytes://wsl-about.svg",
            Icon::Gear => "bytes://wsl-gear.svg",
        }
    }
}

/// Paint an icon into `rect`, optionally tinted and rotated (radians, around the centre).
pub fn paint(ui: &egui::Ui, icon: Icon, rect: Rect, tint: Color32, rotation: f32) {
    let mut img = egui::Image::from_bytes(icon.uri(), icon.svg().as_bytes())
        .fit_to_exact_size(Vec2::new(rect.width(), rect.height()))
        .tint(tint);
    if rotation != 0.0 {
        img = img.rotate(rotation, Vec2::splat(0.5));
    }
    img.paint_at(ui, rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svgs_are_well_formed() {
        for i in [
            Icon::GameDir,
            Icon::Source,
            Icon::Install,
            Icon::Language,
            Icon::Server,
            Icon::Proton,
            Icon::Look,
            Icon::AppMenu,
            Icon::About,
            Icon::Gear,
        ] {
            let s = i.svg();
            assert!(
                s.starts_with("<svg") && s.ends_with("</svg>"),
                "{}",
                i.uri()
            );
            assert!(!s.contains("currentColor"));
        }
    }
}
