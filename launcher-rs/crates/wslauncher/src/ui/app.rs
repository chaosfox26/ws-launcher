//! The egui application: state, event handling and the per-frame sequence.

use super::assets::{self, Assets};
use super::dev::Dev;
use super::folder_dialog::{self, Picked, SharedDialog};
use super::logic::{self, Look, SourceMode, ToastTimer, Tween};
use super::theme::*;
use crate::model::{
    Command, Event, HostOp, HostReply, HostRequest, HostResult, ProgressMsg, State, UiLink,
};
use eframe::egui::{self, Pos2, Rect};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// Which gear-menu sub-panels are unfolded (SPEC-C 7). Closing the menu folds them all.
#[derive(Clone, Copy, Debug, Default)]
pub struct Panels {
    pub gamedir: bool,
    pub source: bool,
    pub lang: bool,
    pub server: bool,
    pub proton: bool,
    pub look: bool,
    pub about: bool,
}

#[derive(Default)]
pub struct MenuState {
    pub open: bool,
    pub panels: Panels,
    /// Which select (by key) has its list open.
    pub select_open: Option<&'static str>,
    /// Scroll the CDN option into view on the next draw (after opening Source).
    pub scroll_cdn: bool,
    /// Focus the custom URL field on the next draw.
    pub focus_url: bool,
    /// Focus and select the server field on the next draw.
    pub focus_server: bool,
    pub url_buf: String,
    /// The custom URL has been typed into since it was last sent: an unsent edit. Only this flag
    /// lets the URL go to the controller, and a state push never overwrites the field while it is set.
    pub url_dirty: bool,
    /// The custom URL the controller is known to have (the last state push, or what we sent last);
    /// Escape puts this back.
    pub url_saved: String,
    pub host_buf: String,
    /// The last saved host (what the Server row's subtitle shows).
    pub host_saved: String,
    /// "Saved." note visible until this time.
    pub saved_note_until: f64,
    pub lang_sel: String,
    pub proton_sel: String,
}

pub struct ConfirmReq {
    pub id: String,
    pub title: String,
    pub text: String,
}

/// The folder picker the window calls on its own thread: title, start folder, the slot for a dialog child.
/// A field so a test can put a picker that never returns in its place.
pub(super) type Picker = fn(&str, &str, &SharedDialog) -> Picked;

pub struct App {
    /// Kept so that `on_exit` (which eframe calls without a context) can still flush field edits.
    ctx: egui::Context,
    pub(super) cmd_tx: Sender<Command>,
    evt_rx: Receiver<Event>,
    pub(super) state: State,
    pub(super) have_state: bool,
    pub(super) progress: Option<ProgressMsg>,
    pub(super) assets: Assets,
    pub(super) toast: ToastTimer,
    pub(super) menu: MenuState,
    pub(super) confirms: VecDeque<ConfirmReq>,
    pub(super) fill: Tween,
    /// Local copies applied immediately on click (the host may push them back).
    pub(super) mode: SourceMode,
    /// Server choice: false = Bezgelor (built in), true = Custom.
    pub(super) server_custom: bool,
    pub(super) look: Look,
    pub(super) gear_rect: Rect,
    pub(super) closing: bool,
    pub(super) dev: Dev,
    icon_look: Look,
    pub(super) started: f64,
    /// When the footer button last sent Install or Play (for the double-click guard).
    pub(super) last_primary: Option<f64>,
    /// When Register last opened the sign-up page (a double click must open it once).
    pub(super) last_register: Option<f64>,
    /// The window-fit state for short screens (ui-render-6).
    fit: Fit,
    /// The `kdialog`/`zenity` child of an open folder dialog, so closing the launcher can end it.
    folder_dialog: SharedDialog,
    /// What a folder question calls (the real dialog; tests replace it).
    pub(super) picker: Picker,
    /// The id of the folder question that is open, so a question the controller gave up on can end it.
    picking: Option<String>,
    /// Notices from the folder-dialog thread (a pick that was refused); shown as toasts.
    pub(super) notice_tx: Sender<String>,
    notice_rx: Receiver<String>,
    #[cfg(target_os = "macos")]
    restore_watch: logic::RestoreWatch,
}

/// Fitting the fixed-size window to a screen that is shorter than it (ui-render-6). Zoom first; the
/// zoom only takes effect on the next frame, and the window can only be sized in points at the new zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fit {
    /// Looking at the size the window system gave us.
    Watching,
    /// Zoom set to this; waiting for it to be live, then the window is resized.
    Zooming(f32),
    /// Done: the window fits (or the first seconds are over).
    Done,
}

/// The window is only checked against the screen during its first seconds: the window system can clamp
/// it a moment after the first frame.
const FIT_WINDOW_S: f64 = 3.0;
/// Never zoom further out than this (text would be unreadable).
const MIN_FIT_ZOOM: f32 = 0.5;

impl App {
    pub fn new(ctx: &egui::Context, link: UiLink, dev: Dev) -> Self {
        install_style(ctx);
        super::theme::install_fonts(ctx);
        egui_extras::install_image_loaders(ctx);
        let assets = Assets::new(ctx);
        let (notice_tx, notice_rx) = channel();
        let app = App {
            ctx: ctx.clone(),
            cmd_tx: link.cmd_tx,
            evt_rx: link.evt_rx,
            state: State::default(),
            have_state: false,
            progress: None,
            assets,
            toast: ToastTimer::default(),
            menu: MenuState::default(),
            confirms: VecDeque::new(),
            fill: Tween::new(100.0, PROGRESS_EASE_S),
            mode: SourceMode::Cdn,
            server_custom: false,
            look: Look::Nexus,
            gear_rect: Rect::NOTHING,
            closing: false,
            dev,
            icon_look: Look::Nexus,
            started: 0.0,
            last_primary: None,
            last_register: None,
            fit: Fit::Watching,
            folder_dialog: SharedDialog::default(),
            picker: folder_dialog::pick_folder,
            picking: None,
            notice_tx,
            notice_rx,
            #[cfg(target_os = "macos")]
            restore_watch: logic::RestoreWatch::default(),
        };
        // the window is ready: the controller pushes state, probes the CDN, shows the not-writable notice
        app.send(Command::Connected);
        app
    }

    pub(super) fn send(&self, cmd: Command) {
        // a closed channel means the controller is gone; nothing to do
        let _ = self.cmd_tx.send(cmd);
    }

    /// Drain everything the controller queued.
    pub(super) fn pump_events(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        while let Ok(ev) = self.evt_rx.try_recv() {
            match ev {
                Event::State(s) => self.apply_state(ctx, *s),
                Event::Progress(p) => self.progress = Some(p),
                Event::Toast(t) => self.toast.show(t, now),
                Event::Host(h) => self.handle_host(ctx, h),
                Event::HostWithdrawn(id) => self.withdraw_host(&id),
            }
        }
        while let Ok(notice) = self.notice_rx.try_recv() {
            self.toast.show(notice, now);
        }
    }

    fn apply_state(&mut self, ctx: &egui::Context, s: State) {
        if !s.installing {
            self.progress = None;
        }
        self.mode = logic::source_mode(&s.source_mode);
        self.server_custom = s.server_mode == "custom";
        self.look = logic::look_of(&s.look);
        let focused =
            |id: &str| ctx.memory(|m| m.focused().is_some_and(|f| f == egui::Id::unique(id)));
        // an edit that has not been sent yet is the player's, not the controller's: keep it
        if !focused("wsl-url") && !self.menu.url_dirty {
            self.menu.url_buf = s.custom_source_url.clone();
            self.menu.url_saved = s.custom_source_url.clone();
        }
        if !focused("wsl-host") {
            self.menu.host_saved = s.custom_host.clone();
            self.menu.host_buf = s.custom_host.clone();
        }
        if self.menu.select_open != Some("lang") {
            self.menu.lang_sel = logic::language_value(&s.language).to_string();
        }
        self.menu.proton_sel = logic::proton_selected(&s);
        self.state = s;
        self.have_state = true;
        if self.look != self.icon_look {
            self.icon_look = self.look;
            ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(
                assets::icon_data(self.look),
            ))));
        }
    }

    /// The controller stopped waiting for this question (nobody answered in time): take it down, so an OK
    /// clicked later cannot silently do nothing (audit ui-state-11, concurrency-4). A folder dialog that is
    /// a `kdialog`/`zenity` program is ended; one the desktop portal owns cannot be, and its late answer is
    /// ignored by the controller.
    pub(super) fn withdraw_host(&mut self, id: &str) {
        self.confirms.retain(|c| c.id != id);
        if self.picking.as_deref() == Some(id) {
            self.picking = None;
            folder_dialog::cancel_running(&self.folder_dialog);
        }
    }

    fn handle_host(&mut self, ctx: &egui::Context, req: HostRequest) {
        match req.op {
            HostOp::PickFolder { title, start } => {
                self.picking = Some(req.id.clone());
                let tx = self.cmd_tx.clone();
                let notices = self.notice_tx.clone();
                let dialog = self.folder_dialog.clone();
                let picker = self.picker;
                let ctx = ctx.clone();
                let id = req.id;
                std::thread::spawn(move || {
                    let (result, notice) = host_result_of(picker(&title, &start, &dialog));
                    if let Some(n) = notice {
                        let _ = notices.send(n.to_string());
                    }
                    let _ = tx.send(Command::HostReply(HostReply { id, result }));
                    ctx.request_repaint();
                });
            }
            HostOp::Confirm { title, text } => {
                self.confirms.push_back(ConfirmReq {
                    id: req.id,
                    title,
                    text,
                });
            }
        }
    }

    /// Fold the menu shut (SPEC-C 6.8). Sends a pending custom-URL edit first.
    pub(super) fn close_menu(&mut self, ctx: &egui::Context) {
        if !self.menu.open && !self.menu_has_unfolded() {
            return;
        }
        self.flush_and_drop_field_focus(ctx);
        self.menu.open = false;
        self.menu.panels = Panels::default();
        self.menu.select_open = None;
    }

    /// Send an edit the player is still typing: the custom URL (`SetSourceUrl`) and the server host
    /// (`saveServer`). Called before anything that acts on them (closing the menu or the window, folding
    /// their panel, the footer button), so the controller sees the edit first. Nothing is sent when
    /// nothing was edited, so this is safe to call at any time.
    pub(super) fn flush_field_edits(&mut self, ctx: &egui::Context) {
        self.send_url_edit();
        self.save_server(ctx);
    }

    /// Send the custom URL if it was typed into since the last send (the only thing that sends it).
    pub(super) fn send_url_edit(&mut self) {
        if self.menu.url_dirty {
            self.menu.url_dirty = false;
            self.menu.url_saved = self.menu.url_buf.clone();
            self.send(Command::SetSourceUrl(self.menu.url_buf.clone()));
        }
    }

    /// Flush both field edits and take the keyboard away from them. Used before a click folds the Server or
    /// Source panel: the field is not drawn again, so its own "focus lost" would never be seen.
    pub(super) fn flush_and_drop_field_focus(&mut self, ctx: &egui::Context) {
        self.flush_field_edits(ctx);
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("wsl-url")));
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("wsl-host")));
    }

    fn menu_has_unfolded(&self) -> bool {
        let p = self.menu.panels;
        p.gamedir || p.source || p.lang || p.server || p.proton || p.look || p.about
    }

    pub(super) fn toggle_menu(&mut self, ctx: &egui::Context) {
        if self.menu.open {
            self.close_menu(ctx);
        } else {
            // the gear folds the panels first, then opens (SPEC-C 6.8)
            self.menu.panels = Panels::default();
            self.menu.open = true;
        }
    }

    /// `saveServer` (SPEC-C 7.5).
    pub(super) fn save_server(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        match logic::server_save(&self.menu.host_buf, &self.menu.host_saved) {
            logic::ServerSave::Revert => self.menu.host_buf = self.menu.host_saved.clone(),
            logic::ServerSave::Unchanged => {}
            logic::ServerSave::Send(v) => {
                self.send(Command::SetHost(v.clone()));
                self.menu.host_saved = v.clone();
                self.menu.host_buf = v;
                self.menu.saved_note_until = now + 2.5;
            }
        }
    }
}

fn install_style(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.override_text_color = None;
    style.visuals.window_shadow = egui::epaint::Shadow::NONE;
    style.visuals.popup_shadow = egui::epaint::Shadow::NONE;
    style.visuals.selection.bg_fill = paint_alpha(BLUE, 0.45);
    style.visuals.text_cursor.stroke = egui::Stroke::new(1.0, PATH_TXT);
    style.spacing.item_spacing = egui::vec2(0.0, 0.0);
    style.animation_time = 0.0;
    // the window is a fixed size: Ctrl and + or - would push the buttons out of it and rebuild every texture
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(0x3a, 0x3f, 0x4c);
    style.visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(0x4a, 0x50, 0x60);
    style.visuals.widgets.active.bg_fill = egui::Color32::from_rgb(0x5a, 0x60, 0x70);
    ctx.set_global_style(style);
}

fn paint_alpha(c: egui::Color32, a: f32) -> egui::Color32 {
    super::theme::alpha(c, a)
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    /// Read the controller's events here too, not only in `ui`. While the window is minimized or covered
    /// eframe runs no `ui` pass, only this one, and the Install folder picker and confirm would wait
    /// until the window came back (ui-state-10). Nothing is drawn here.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_events(ctx);
        #[cfg(target_os = "macos")]
        {
            let (minimized, occluded) =
                ctx.input(|i| (i.viewport().minimized, i.viewport().occluded));
            if self.restore_watch.restored(minimized, occluded) {
                // the window is already up: this only corrects what egui believes
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.request_repaint();
            }
        }
    }

    /// The window is going away: give the controller time to stop the game it started (`Close`
    /// runs the game stop on the controller's router thread; `process::exit` would cut it off).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // a folder dialog that is still open would answer nobody
        folder_dialog::end_dialog(&self.folder_dialog);
        let ctx = self.ctx.clone();
        self.send_close(&ctx);
        logic::wait_for_controller_end(&self.evt_rx, logic::CONTROLLER_END_WAIT);
    }
}

impl App {
    /// One frame: events in, window drawn, input out. (Also what the headless tests drive.)
    pub(super) fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.started == 0.0 {
            self.started = ctx.input(|i| i.time).max(1e-6);
        }
        self.assets.refresh_scale(&ctx);
        self.pump_events(&ctx);
        let now = ctx.input(|i| i.time);
        self.dev
            .apply_script_once(now, self.have_state, &mut self.menu, &self.cmd_tx);

        self.fit_window_to_screen(&ctx);
        let modal = !self.confirms.is_empty();
        if modal {
            self.hold_input_for_confirm(&ctx);
        }
        // where the menu was before this frame changes it (a click on a row can fold a panel and shrink it)
        let menu_before = self.menu_area_rect(&ctx);
        self.draw_window(ui, modal);
        self.draw_menu(&ctx);
        self.draw_toast(&ctx);
        self.draw_confirm(&ctx);
        self.send_blurred_url_edit(&ctx);
        self.handle_outside_click(&ctx, modal, menu_before);
        self.handle_close_request(&ctx);
        self.schedule_repaints(&ctx);
        self.dev.after_frame(&ctx);
    }
}

impl App {
    /// A screen shorter than the fixed-size window cuts off the footer (Play, the gear, Register), and
    /// the window cannot be resized by hand. Zoom the whole content down to fit and ask for the window
    /// at the zoomed size (ui-render-6). Keyboard zoom is off, so this is the only zoom there is.
    fn fit_window_to_screen(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        match self.fit {
            Fit::Done => {}
            Fit::Zooming(target) => {
                // the zoom factor changes at the start of the next frame, and egui turns the window's
                // size in points into pixels with the factor that is live, so wait for it
                if (ctx.zoom_factor() - target).abs() < 1e-3 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                        WIN_W, WIN_H,
                    )));
                    self.fit = Fit::Watching;
                }
            }
            Fit::Watching => {
                if now - self.started > FIT_WINDOW_S {
                    self.fit = Fit::Done;
                    return;
                }
                let avail = ctx.content_rect().size();
                if avail.x <= 0.0 || avail.y <= 0.0 {
                    return;
                }
                // a little slack: the window's pixel size rounds
                let need = (avail.y / WIN_H).min(avail.x / WIN_W);
                if need < 0.985 {
                    let zoom = ctx.zoom_factor();
                    let target = (zoom * need).max(MIN_FIT_ZOOM);
                    if target < zoom - 1e-3 {
                        ctx.set_zoom_factor(target);
                        self.fit = Fit::Zooming(target);
                    } else {
                        self.fit = Fit::Done; // as small as it goes
                    }
                }
            }
        }
    }

    /// While a confirm dialog is up nothing behind it may take input (ui-state-9, ui-render-3): an open
    /// list is drawn above the dialog's scrim and would still pick, and a focused field would take the
    /// typing and answer Enter and Escape as well. A half-typed address or host is sent first, so it is
    /// not lost.
    fn hold_input_for_confirm(&mut self, ctx: &egui::Context) {
        self.menu.select_open = None;
        self.menu.focus_url = false;
        self.menu.focus_server = false;
        self.flush_and_drop_field_focus(ctx);
    }

    /// The menu's area as the last frame left it, when it is open.
    fn menu_area_rect(&self, ctx: &egui::Context) -> Option<Rect> {
        if !self.menu.open {
            return None;
        }
        ctx.memory(|m| m.area_rect(egui::Id::unique("wsl-menu")))
    }

    /// A typed URL whose field no longer has the keyboard (the player clicked or tabbed away, or the field
    /// was not drawn on the frame it lost it) is sent now.
    fn send_blurred_url_edit(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|m| m.has_focus(egui::Id::unique("wsl-url")));
        if self.menu.url_dirty && !focused {
            self.send_url_edit();
        }
    }

    /// Click anywhere outside the menu (and the gear) closes it (SPEC-C 6.8). `menu_before` is the menu
    /// area from before this frame drew it: a click on the Source row folds a panel and shrinks the
    /// menu under the pointer, and that click was still inside.
    fn handle_outside_click(
        &mut self,
        ctx: &egui::Context,
        modal: bool,
        menu_before: Option<Rect>,
    ) {
        if !self.menu.open || modal {
            return;
        }
        let click: Option<Pos2> = ctx.input(|i| {
            if i.pointer.primary_clicked() {
                i.pointer.interact_pos()
            } else {
                None
            }
        });
        let Some(pos) = click else { return };
        if self.gear_rect.contains(pos) {
            return; // the gear toggles on its own
        }
        let inside = menu_before.is_some_and(|r| r.contains(pos))
            || match ctx.layer_id_at(pos) {
                Some(layer) => layer.order != egui::Order::Background,
                None => false,
            };
        if !inside {
            self.close_menu(ctx);
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.send_close(ctx);
        }
    }

    pub(super) fn request_close(&mut self, ctx: &egui::Context) {
        self.send_close(ctx);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Tell the controller we are leaving, once. A field edit the player is still typing goes first:
    /// the controller stops reading commands after `Close`, so it would be lost behind it.
    fn send_close(&mut self, ctx: &egui::Context) {
        if !self.closing {
            self.flush_field_edits(ctx);
            self.closing = true;
            self.send(Command::Close);
        }
    }

    fn schedule_repaints(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.toast.active(now) || self.fill.active(now) {
            ctx.request_repaint();
        }
        if self.menu.open && self.menu.panels.source {
            // the glowing tag: about 30 fps while the Source panel is open
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
        if self.dev.wants_repaint() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
}

/// The reply for the controller, and a notice for the player, for what the folder dialog returned. A
/// folder whose name is not valid text is refused as a cancel, with the reason (failure-paths-12).
pub(super) fn host_result_of(picked: Picked) -> (HostResult, Option<&'static str>) {
    match picked {
        Picked::Folder(p) => (HostResult::Path(p), None),
        Picked::Cancelled => (HostResult::Cancelled, None),
        Picked::NotText => (HostResult::Cancelled, Some(folder_dialog::NOT_TEXT_NOTICE)),
    }
}
