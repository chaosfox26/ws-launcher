//! The native window (egui). Owner: worker "ui".
//!
//! Layout of this module:
//!   mod.rs      `run`, the window options
//!   app.rs      the egui `App`: state, events, the per-frame sequence
//!   chrome.rs   frame, title bar, banner, progress, footer, Play split, logo
//!   menu.rs     the gear menu with every row and sub-panel
//!   widgets.rs  radio, status pill, glowing tag, text field, select, button
//!   dialogs.rs  toast and the in-window confirm dialog
//!   folder_dialog.rs  the native folder picker and its kdialog/zenity fallback
//!   paint.rs    gradient / shadow / text helpers
//!   assets.rs   baked textures (banner, vignette, logos) and window icons
//!   icons.rs    SVG icons
//!   theme.rs    colours, fixed rectangles, fonts
//!   sysfonts.rs system fonts for scripts the embedded fonts lack (last fallback)
//!   logic.rs    pure text/mode logic (unit-tested)
//!   dev.rs      environment-variable dev helpers (screenshots, script)
//!   demo.rs     a fake controller for `--ui-demo`

mod app;
mod assets;
mod chrome;
pub mod demo;
mod dev;
mod dialogs;
mod folder_dialog;
mod icons;
mod logic;
mod menu;
mod paint;
mod sysfonts;
#[cfg(test)]
mod tests;
mod theme;
mod widgets;

use crate::model::UiLink;
use eframe::egui;
use std::sync::Arc;

/// Open the window and block until it closes. Returns Err(message) if the window cannot be created.
/// `start` is called once, when the window exists, with a `wake` that requests a repaint.
pub fn run(start: &dyn Fn(Arc<dyn Fn() + Send + Sync>) -> UiLink) -> Result<(), String> {
    let dev = dev::Dev::from_env();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("WS Launcher")
        .with_app_id("wslauncher")
        .with_inner_size([theme::WIN_W, theme::WIN_H])
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_icon(Arc::new(assets::icon_data(logic::Look::Nexus)));
    if let Some((x, y)) = dev.window_pos {
        viewport = viewport.with_position([x, y]);
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: dev.window_pos.is_none(),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "WS Launcher",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx.request_repaint());
            let link = start(wake);
            Ok(Box::new(app::App::new(&cc.egui_ctx, link, dev)))
        }),
    )
    .map_err(|e| window_error(&e.to_string()))
}

/// SPEC-C 9.4: with no display at all the message is a plain sentence.
fn window_error(raw: &str) -> String {
    let no_display = cfg!(target_os = "linux")
        && ["DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .all(|k| std::env::var_os(k).is_none_or(|v| v.is_empty()));
    if no_display {
        "WS Launcher needs a desktop session (no display was found).".to_string()
    } else {
        raw.to_string()
    }
}
