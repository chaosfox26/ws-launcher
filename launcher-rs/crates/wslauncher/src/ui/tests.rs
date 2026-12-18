//! Headless interaction tests: the whole window is driven through egui's `Context::run_ui` with synthetic
//! pointer and key events (no window, no GPU). They check which `Command`s the UI sends for which clicks
//! (SPEC-B 10.5) and how the menu opens, folds and closes (SPEC-C 6.8).

use super::app::App;
use super::dev::Dev;
use super::logic;
use super::theme::*;
use crate::model::*;
use eframe::egui::{
    self, pos2, Event as EguiEvent, Id, Key, Modifiers, PointerButton, RawInput, Rect,
    ViewportCommand,
};
use std::sync::mpsc::{channel, Receiver, Sender};

struct H {
    ctx: egui::Context,
    app: App,
    cmd_rx: Receiver<Command>,
    evt_tx: Sender<Event>,
    t: f64,
    last_cmds: Vec<ViewportCommand>,
    /// Every viewport command seen so far (`last_cmds` only keeps the latest frame).
    seen_cmds: Vec<ViewportCommand>,
    /// The window's size in physical pixels, as the window system gave it (native scale 1.0). The
    /// screen rect egui sees is this divided by the zoom factor, as in the real backend.
    window_px: egui::Vec2,
    /// The biggest window the monitor allows, in physical pixels: `InnerSize` requests are clamped to it.
    monitor_px: egui::Vec2,
}

fn base_state() -> State {
    State {
        game_directory: Some("/demo/Games/WildStar".into()),
        client_found: true,
        host: "bezgelor.com".into(),
        server_mode: "bezgelor".into(),
        custom_host: "bezgelor.com".into(),
        source_mode: "cdn".into(),
        language: "en".into(),
        look: "nexus".into(),
        mirror_note: "Not set".into(),
        cdn_available: true,
        cdn_status: "live".into(),
        cdn_ms: 142,
        cdn_detail: "build 16042 · 103 files · 17.7 GB".into(),
        proton_active: "GE-Proton11-19".into(),
        proton_options: Some(vec![ProtonOption {
            path: "/demo/proton/GE-Proton11-19".into(),
            label: "GE-Proton11-19 — downloaded".into(),
        }]),
        app_menu: Some(false),
        ..State::default()
    }
}

impl H {
    fn new() -> H {
        H::on_monitor(egui::vec2(WIN_W, WIN_H))
    }

    /// A launcher whose window the monitor clamps to `monitor` physical pixels (a short screen).
    fn on_monitor(monitor: egui::Vec2) -> H {
        let ctx = egui::Context::default();
        let (cmd_tx, cmd_rx) = channel();
        let (evt_tx, evt_rx) = channel();
        let app = App::new(&ctx, UiLink { cmd_tx, evt_rx }, Dev::off());
        let mut h = H {
            ctx,
            app,
            cmd_rx,
            evt_tx,
            t: 1.0,
            last_cmds: vec![],
            seen_cmds: vec![],
            window_px: egui::vec2(WIN_W, WIN_H).min(monitor),
            monitor_px: monitor,
        };
        h.frames(2);
        h
    }

    fn frame_with(&mut self, events: Vec<EguiEvent>) {
        self.frame_shapes(events);
    }

    /// One frame; returns what it painted.
    fn frame_shapes(&mut self, events: Vec<EguiEvent>) -> Vec<egui::epaint::ClippedShape> {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                self.window_px / self.ctx.zoom_factor(),
            )),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        self.t += 0.05;
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| app.frame(ui));
        self.last_cmds = out
            .viewport_output
            .values()
            .flat_map(|v| v.commands.clone())
            .collect();
        let shapes = std::mem::take(&mut out.shapes);
        out.drop_without_applying_deltas();
        // the window system answers a resize request (egui-winit turns points into pixels with the
        // current scale and the monitor clamps the result)
        for c in self.last_cmds.clone() {
            if let ViewportCommand::InnerSize(size) = c {
                self.window_px = (size * self.ctx.pixels_per_point()).min(self.monitor_px);
            }
            self.seen_cmds.push(c);
        }
        shapes
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame_with(vec![]);
        }
    }

    fn click(&mut self, x: f32, y: f32) {
        let p = pos2(x, y);
        self.frame_with(vec![EguiEvent::PointerMoved(p)]);
        self.frame_with(vec![EguiEvent::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        self.frame_with(vec![EguiEvent::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        self.frames(3);
    }

    fn key(&mut self, key: Key) {
        self.frame_with(vec![EguiEvent::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        self.frames(2);
    }

    fn push(&mut self, e: Event) {
        self.evt_tx.send(e).expect("app alive");
        self.frames(3);
    }

    fn state(&mut self, s: State) {
        self.push(Event::State(Box::new(s)));
    }

    fn cmds(&self) -> Vec<Command> {
        self.cmd_rx.try_iter().collect()
    }

    fn menu_rect(&self) -> Rect {
        self.ctx
            .memory(|m| m.area_rect(Id::unique("wsl-menu")))
            .expect("menu area exists")
    }

    /// Centre y of menu row `i` (rows are 45 tall, the Install row 59; nothing unfolded; all 9 rows).
    fn row_y(&self, i: usize) -> f32 {
        let heights = [44.6, 44.6, 58.3, 44.6, 44.6, 44.6, 44.6, 58.3, 44.6];
        let top = self.menu_rect().min.y + 6.0;
        top + heights[..i].iter().sum::<f32>() + heights[i] / 2.0
    }

    /// Click the select under menu row `row` (already unfolded), then entry `entry` of its list.
    fn pick_from_select(&mut self, row: usize, entry: usize) {
        let heights = [44.6, 44.6, 58.3, 44.6, 44.6, 44.6, 44.6, 58.3, 44.6];
        let r = self.menu_rect();
        let x = r.min.x + 6.0 + 9.0 + 24.0 + 60.0;
        let field_y = self.row_y(row) + heights[row] / 2.0 + 2.0 + 13.85;
        self.click(x, field_y);
        assert!(
            self.app.menu.select_open.is_some(),
            "the select opened (menu {r:?})"
        );
        let item_y = field_y + 13.85 + 3.0 + 3.0 + entry as f32 * 22.0 + 11.0;
        self.click(x, item_y);
        assert!(
            self.app.menu.select_open.is_none(),
            "the list closed after picking"
        );
    }

    /// The centre of a widget this frame drew, by its id name (for example the confirm's OK button).
    fn centre_of(&self, name: &'static str) -> egui::Pos2 {
        self.ctx
            .read_response(Id::unique(name))
            .unwrap_or_else(|| panic!("{name} was not drawn"))
            .rect
            .center()
    }

    /// The rectangle of a widget this frame drew.
    fn rect_of(&self, name: &'static str) -> Rect {
        self.ctx
            .read_response(Id::unique(name))
            .unwrap_or_else(|| panic!("{name} was not drawn"))
            .rect
    }

    fn gear(&mut self) {
        self.click(982.0, 649.0);
    }

    /// Give the keyboard to the field with this id name and let the focus settle.
    fn focus(&mut self, name: &'static str) {
        self.ctx.memory_mut(|m| m.request_focus(Id::unique(name)));
        self.frames(2);
    }

    fn has_focus(&self, name: &'static str) -> bool {
        self.ctx.memory(|m| m.has_focus(Id::unique(name)))
    }

    /// Type text into whatever has the keyboard.
    fn type_text(&mut self, text: &str) {
        self.frame_with(vec![EguiEvent::Text(text.into())]);
        self.frames(2);
    }

    fn press(&mut self, key: Key, modifiers: Modifiers) {
        self.frame_with(vec![EguiEvent::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        self.frames(2);
    }

    /// Centre y of the Custom option in the Source panel (Source unfolded, nothing else).
    fn custom_option_y(&self) -> f32 {
        self.menu_rect().min.y + 6.0 + 44.6 + 44.6 + 1.0 + 67.4 + 1.0 + 53.5 + 5.0 + 24.0
    }
}

const GEAR: (f32, f32) = (982.0, 649.0);

#[test]
fn connected_is_sent_first() {
    let h = H::new();
    assert_eq!(h.cmds(), vec![Command::Connected]);
}

#[test]
fn gear_toggles_the_menu() {
    let mut h = H::new();
    h.state(base_state());
    assert!(!h.app.menu.open);
    h.gear();
    assert!(h.app.menu.open);
    let r = h.menu_rect();
    assert!(
        (r.max.x - MENU_RIGHT).abs() < 1.5 && (r.max.y - MENU_BOTTOM).abs() < 1.5,
        "menu anchored bottom-right: {r:?}"
    );
    assert!((r.width() - 216.0).abs() < 1.5, "menu is 216 wide: {r:?}");
    h.gear();
    assert!(!h.app.menu.open);
}

#[test]
fn menu_height_matches_the_page() {
    // all 8 page rows nothing unfolded: 400 tall on Linux (SPEC-C 7); 6 rows without Proton/App menu: 296.
    // The "About / Licences" row (release-licence-notices-4) is not on the page: one more row, 44.6 tall.
    const ABOUT_ROW: f32 = 44.6;
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    let r = h.menu_rect();
    assert!(
        (r.height() - (400.0 + ABOUT_ROW)).abs() < 6.0,
        "linux menu height {}",
        r.height()
    );
    h.gear();
    let mut s = base_state();
    s.proton_options = None;
    s.app_menu = None;
    h.state(s);
    h.gear();
    let r = h.menu_rect();
    assert!(
        (r.height() - (296.0 + ABOUT_ROW)).abs() < 6.0,
        "windows menu height {}",
        r.height()
    );
}

#[test]
fn outside_click_closes_and_folds() {
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    h.click(900.0, h.row_y(3)); // Language row
    assert!(h.app.menu.panels.lang);
    h.click(300.0, 300.0);
    assert!(!h.app.menu.open);
    assert!(!h.app.menu.panels.lang, "closing folds every sub-panel");
}

#[test]
fn clicks_inside_the_menu_keep_it_open() {
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    h.click(900.0, h.row_y(3));
    h.click(900.0, h.row_y(3));
    assert!(h.app.menu.open);
}

#[test]
fn rows_send_their_commands() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.gear();
    // Game Directory: opens its panel and sends pickGameDir
    h.click(900.0, h.row_y(0));
    assert_eq!(h.cmds(), vec![Command::PickGameDir]);
    assert!(h.app.menu.panels.gamedir);
    h.gear();
    h.gear();
    // Source: toggles the panel and probes the CDN on open
    h.click(900.0, h.row_y(1));
    assert_eq!(h.cmds(), vec![Command::ProbeCdn]);
    assert!(h.app.menu.panels.source);
    h.click(900.0, h.menu_rect().min.y + 6.0 + 22.0 + 44.6 * 0.0 + 0.0); // Game Directory row again
    h.cmds();
    h.gear();
    h.gear();
    // Install a client: closes the menu and sends install
    h.click(900.0, h.row_y(2));
    assert_eq!(h.cmds(), vec![Command::Install]);
    assert!(!h.app.menu.open);
}

#[test]
fn proton_row_requests_releases_and_app_menu_toggles() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.gear();
    h.click(900.0, h.row_y(7)); // App menu (currently off): switch on
    assert_eq!(h.cmds(), vec![Command::SetAppMenu(true)]);
    assert!(h.app.menu.open, "the menu stays open");
    let mut s = base_state();
    s.app_menu = Some(true);
    h.state(s);
    h.click(900.0, h.row_y(7));
    assert_eq!(h.cmds(), vec![Command::SetAppMenu(false)]);
    h.click(900.0, h.row_y(5)); // Proton
    assert_eq!(h.cmds(), vec![Command::ListProtonReleases]);
    assert!(h.app.menu.panels.proton);
}

#[test]
fn primary_button_follows_the_state() {
    let mut h = H::new();
    let mut s = base_state();
    s.client_found = true;
    h.state(s.clone());
    assert_eq!(logic::button_mode(&h.app.state), logic::ButtonMode::Play);
    h.cmds();
    h.click(880.0, 649.0);
    assert_eq!(h.cmds(), vec![Command::Play]);
    h.t += 1.5; // past the double-click guard on Install / Play
    s.client_found = false;
    h.state(s.clone());
    assert_eq!(logic::button_mode(&h.app.state), logic::ButtonMode::Install);
    h.click(880.0, 649.0);
    assert_eq!(h.cmds(), vec![Command::Install]);
    s.installing = true;
    h.state(s);
    assert_eq!(logic::button_mode(&h.app.state), logic::ButtonMode::Cancel);
    h.click(880.0, 649.0);
    assert_eq!(h.cmds(), vec![Command::CancelInstall]);
}

#[test]
fn clicking_play_also_closes_an_open_menu() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.gear();
    assert!(h.app.menu.open);
    h.click(880.0, 649.0);
    assert!(!h.app.menu.open);
    assert_eq!(h.cmds(), vec![Command::Play]);
}

#[test]
fn close_button_sends_close_once_and_closes() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.click(994.0, 27.0);
    assert_eq!(h.cmds(), vec![Command::Close]);
    h.click(994.0, 27.0);
    assert_eq!(h.cmds(), vec![], "Close is only sent once");
}

#[test]
fn close_button_asks_the_window_to_close() {
    let mut h = H::new();
    h.state(base_state());
    let p = pos2(994.0, 27.0);
    h.frame_with(vec![EguiEvent::PointerMoved(p)]);
    h.frame_with(vec![EguiEvent::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    h.frame_with(vec![EguiEvent::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(h.last_cmds, vec![ViewportCommand::Close]);
    assert_eq!(h.cmds(), vec![Command::Connected, Command::Close]);
}

#[test]
fn minimize_button_minimizes() {
    let mut h = H::new();
    h.state(base_state());
    let p = pos2(958.0, 27.0);
    h.frame_with(vec![EguiEvent::PointerMoved(p)]);
    h.frame_with(vec![EguiEvent::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    h.frame_with(vec![EguiEvent::PointerButton {
        pos: p,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(h.last_cmds, vec![ViewportCommand::Minimized(true)]);
}

#[test]
fn toast_shows_and_replaces() {
    let mut h = H::new();
    h.state(base_state());
    h.push(Event::Toast("first".into()));
    assert_eq!(h.app.toast.text, "first");
    let now = h.t;
    assert!(h.app.toast.alpha(now) > 0.0);
    h.push(Event::Toast("second".into()));
    assert_eq!(h.app.toast.text, "second");
    // 4.2 s later it is gone (+ the fade)
    h.t += 5.0;
    h.frames(1);
    assert_eq!(h.app.toast.alpha(h.t), 0.0);
}

fn confirm(id: &str, text: &str) -> Event {
    Event::Host(HostRequest {
        id: id.into(),
        op: HostOp::Confirm {
            title: "Install".into(),
            text: text.into(),
        },
    })
}

#[test]
fn confirm_ok_and_cancel_answer_when_their_buttons_are_clicked() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.push(confirm("a", "Install WildStar into:\n\n/demo"));
    assert_eq!(h.app.confirms.len(), 1);
    let ok = h.centre_of("wsl-confirm-ok");
    h.click(ok.x, ok.y);
    assert_eq!(h.cmds(), vec![reply("a", true)]);
    assert!(h.app.confirms.is_empty());

    h.push(confirm("b", "x"));
    let cancel = h.centre_of("wsl-confirm-cancel");
    h.click(cancel.x, cancel.y);
    assert_eq!(h.cmds(), vec![reply("b", false)]);
    assert!(h.app.confirms.is_empty());
}

#[test]
fn a_question_the_controller_gave_up_on_is_taken_down_and_its_answer_is_not_sent() {
    // ui-state-11, concurrency-4: after the controller's timeout the confirm must not stay on screen
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.push(confirm("old", "Install WildStar into:\n\n/demo"));
    h.push(confirm("next", "Another question"));
    assert_eq!(h.app.confirms.len(), 2);
    h.push(Event::HostWithdrawn("old".into()));
    assert_eq!(h.app.confirms.len(), 1, "only the withdrawn one went");
    // the question that is left is the other one, and it still answers
    let ok = h.centre_of("wsl-confirm-ok");
    h.click(ok.x, ok.y);
    assert_eq!(h.cmds(), vec![reply("next", true)]);
    // withdrawing something that is not (or no longer) on screen changes nothing
    h.push(Event::HostWithdrawn("never-asked".into()));
    assert!(h.app.confirms.is_empty());
    assert_eq!(h.cmds(), vec![]);
}

static PICKER_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PICKER_RELEASE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A stand-in for the desktop-portal folder dialog that cannot be ended (O17): it only returns when the
/// test lets it go, long after the window is gone.
fn picker_that_never_returns(
    _title: &str,
    _start: &str,
    _slot: &super::folder_dialog::SharedDialog,
) -> super::folder_dialog::Picked {
    use std::sync::atomic::Ordering::SeqCst;
    PICKER_STARTED.store(true, SeqCst);
    while !PICKER_RELEASE.load(SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    super::folder_dialog::Picked::Folder("/late/answer".into())
}

#[test]
fn closing_the_window_does_not_wait_for_a_folder_picker_that_never_returns() {
    // O17 (proof only): rfd 0.18 cannot end the portal dialog. The window's exit must not wait for it.
    use std::sync::atomic::Ordering::SeqCst;
    let mut h = H::new();
    h.app.picker = picker_that_never_returns;
    h.state(base_state());
    h.cmds();
    h.push(Event::Host(HostRequest {
        id: "pick-1".into(),
        op: HostOp::PickFolder {
            title: "Choose a folder".into(),
            start: String::new(),
        },
    }));
    h.frames(2);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !PICKER_STARTED.load(SeqCst) {
        assert!(
            std::time::Instant::now() < end,
            "the stand-in picker never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // A stand-in controller: it ends (its event sender goes) when it sees `Close`, like the real one.
    let cmd_rx = std::mem::replace(&mut h.cmd_rx, channel().1);
    let evt_tx = std::mem::replace(&mut h.evt_tx, channel().0);
    let controller = std::thread::spawn(move || {
        let mut seen = Vec::new();
        while let Ok(c) = cmd_rx.recv() {
            let close = c == Command::Close;
            seen.push(c);
            if close {
                break;
            }
        }
        drop(evt_tx);
        seen
    });
    let began = std::time::Instant::now();
    eframe::App::on_exit(&mut h.app, None);
    let took = began.elapsed();
    let seen = controller.join().unwrap();
    // let the stand-in picker end (its late answer goes to a channel nobody reads: it must not panic)
    PICKER_RELEASE.store(true, SeqCst);
    assert!(
        seen.contains(&Command::Close),
        "the controller was told: {seen:?}"
    );
    assert!(
        took < std::time::Duration::from_secs(3),
        "exit waited for the picker: {took:?}"
    );
}

#[test]
fn the_confirm_buttons_answer_inside_their_own_area_only() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.push(confirm("a", "Install?"));
    let ok = h.rect_of("wsl-confirm-ok");
    let cancel = h.rect_of("wsl-confirm-cancel");
    assert!(
        cancel.max.x < ok.min.x,
        "Cancel is left of OK: {cancel:?} {ok:?}"
    );
    // the gap between the two buttons answers nothing
    let gap_x = (cancel.max.x + ok.min.x) / 2.0;
    h.click(gap_x, ok.center().y);
    assert_eq!(
        h.cmds(),
        vec![],
        "the gap between the buttons is not a button"
    );
    assert_eq!(h.app.confirms.len(), 1);
    // just above the buttons answers nothing either
    h.click(ok.center().x, ok.min.y - 4.0);
    assert_eq!(h.cmds(), vec![]);
    // the corners just inside each button do answer
    h.click(ok.min.x + 2.0, ok.min.y + 2.0);
    assert_eq!(h.cmds(), vec![reply("a", true)]);
    h.push(confirm("b", "Install?"));
    let cancel = h.rect_of("wsl-confirm-cancel");
    h.click(cancel.max.x - 2.0, cancel.max.y - 2.0);
    assert_eq!(h.cmds(), vec![reply("b", false)]);
}

#[test]
fn confirm_answers_enter_and_escape_from_the_keyboard() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.push(confirm("a", "Install WildStar into:\n\n/demo"));
    assert_eq!(h.app.confirms.len(), 1);
    h.key(Key::Enter);
    assert_eq!(h.cmds(), vec![reply("a", true)]);
    h.push(confirm("b", "x"));
    h.key(Key::Escape);
    assert_eq!(h.cmds(), vec![reply("b", false)]);
    assert!(h.app.confirms.is_empty());
}

#[test]
fn a_confirm_blocks_clicks_on_the_window_behind_it() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.push(confirm("c", "Install?"));
    // a click on Play while the dialog is up must not reach the Play button
    h.click(880.0, 649.0);
    assert_eq!(h.cmds(), vec![], "the dialog is modal");
    assert_eq!(h.app.confirms.len(), 1);
}

#[test]
fn state_updates_progress_and_modes() {
    let mut h = H::new();
    let mut s = base_state();
    s.installing = true;
    h.state(s.clone());
    h.push(Event::Progress(ProgressMsg {
        phase: "download".into(),
        percent: 40.0,
        label: "Downloading x".into(),
    }));
    let v = logic::progress_view(&h.app.state, h.app.progress.as_ref());
    assert_eq!(
        (v.left.as_str(), v.right.as_str(), v.percent),
        ("Downloading x", "Download", 40.0)
    );
    assert_eq!(logic::button_mode(&h.app.state), logic::ButtonMode::Cancel);
    s.installing = false;
    h.state(s);
    assert!(
        h.app.progress.is_none(),
        "an idle state push resets the bar"
    );
    assert_eq!(logic::button_mode(&h.app.state), logic::ButtonMode::Play);
}

#[test]
fn source_mode_applies_locally_and_sends() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.gear();
    h.click(900.0, h.row_y(1)); // Source
    h.cmds();
    // find the Custom option: it is below the CDN option and tag box; click through the rect search
    let r = h.menu_rect();
    // CDN option ~67 tall, tag box ~54, then Custom: click y offsets from the menu top: rows 0 (45) + Source (45) + ...
    let y_custom = r.min.y + 6.0 + 44.6 + 44.6 + 1.0 + 67.4 + 1.0 + 53.5 + 5.0 + 24.0;
    h.click(880.0, y_custom);
    let c = h.cmds();
    assert_eq!(
        c,
        vec![Command::SetSourceMode("custom".into())],
        "got {c:?} (menu {r:?})"
    );
    assert_eq!(h.app.mode, logic::SourceMode::Custom);
}

#[test]
fn server_save_rules() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    let ctx = h.ctx.clone();
    // unchanged: nothing sent
    h.app.menu.host_buf = " bezgelor.com ".into();
    h.app.save_server(&ctx);
    assert_eq!(h.cmds(), vec![]);
    // empty: reverts
    h.app.menu.host_buf = "   ".into();
    h.app.save_server(&ctx);
    assert_eq!(h.app.menu.host_buf, "bezgelor.com");
    assert_eq!(h.cmds(), vec![]);
    // new value: sent, subtitle follows, "Saved." note armed
    h.app.menu.host_buf = " play.example.com ".into();
    h.app.save_server(&ctx);
    assert_eq!(h.cmds(), vec![Command::SetHost("play.example.com".into())]);
    assert_eq!(
        logic::server_sub(&h.app.menu.host_saved),
        "Play connects to play.example.com"
    );
    assert!(h.app.menu.saved_note_until > h.t);
}

#[test]
fn look_state_switches_the_logo_and_the_window_icon() {
    let mut h = H::new();
    h.state(base_state());
    // the Nexus look is the start look and the window was built with its icon: no icon command yet
    let icons = |h: &H| -> Vec<std::sync::Arc<egui::IconData>> {
        h.seen_cmds
            .iter()
            .filter_map(|c| match c {
                ViewportCommand::Icon(Some(i)) => Some(i.clone()),
                _ => None,
            })
            .collect()
    };
    assert!(icons(&h).is_empty(), "no icon change for the same look");
    let mut s = base_state();
    s.look = "bezgelor".into();
    h.state(s.clone());
    assert_eq!(h.app.look, logic::Look::Bezgelor);
    let sent = icons(&h);
    assert_eq!(sent.len(), 1, "exactly one icon command for the switch");
    let want = super::assets::icon_data(logic::Look::Bezgelor);
    assert_eq!(
        (sent[0].width, sent[0].height, &sent[0].rgba),
        (want.width, want.height, &want.rgba),
        "the Bezgelor icon is the one sent"
    );
    let nexus = super::assets::icon_data(logic::Look::Nexus);
    assert_ne!(nexus.rgba, want.rgba, "the two looks have different icons");
    // the same look again changes nothing
    h.state(s.clone());
    assert_eq!(icons(&h).len(), 1);
    // and back
    s.look = "nexus".into();
    h.state(s);
    let sent = icons(&h);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].rgba, nexus.rgba, "back to the Nexus icon");
}

#[test]
fn the_cdn_address_is_never_in_state_text() {
    // the UI draws only what State carries; make sure the labels we build never echo an address
    let s = base_state();
    let all = [
        logic::pill_text(logic::cdn_kind(&s), s.cdn_ms),
        s.cdn_detail.clone(),
        logic::mirror_path_text(&s),
        logic::gamedir_text(&s),
    ];
    for t in all {
        assert!(!t.contains("http"), "{t}");
    }
    let _ = GEAR;
}

#[test]
fn language_select_sends_set_language() {
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    h.click(900.0, h.row_y(3));
    h.cmds();
    h.pick_from_select(3, 1); // Deutsch
    assert_eq!(h.cmds(), vec![Command::SetLanguage("de".into())]);
    assert_eq!(h.app.menu.lang_sel, "de");
}

#[test]
fn look_select_applies_at_once_and_sends() {
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    h.click(900.0, h.row_y(6));
    h.cmds();
    h.pick_from_select(6, 1); // Bezgelor
    assert_eq!(h.cmds(), vec![Command::SetLook("bezgelor".into())]);
    assert_eq!(h.app.look, logic::Look::Bezgelor);
}

#[test]
fn proton_select_sets_or_downloads() {
    let mut h = H::new();
    let mut s = base_state();
    s.proton_releases = Some(vec![ProtonRelease {
        tag: "GE-Proton11-20".into(),
        mb: 480,
    }]);
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(5));
    h.cmds();
    // entries: Automatic, GE-Proton11-19, group label, GE-Proton11-20 (download)
    h.pick_from_select(5, 1);
    assert_eq!(
        h.cmds(),
        vec![Command::SetProton("/demo/proton/GE-Proton11-19".into())]
    );
    assert!(h.app.menu.open);
    h.pick_from_select(5, 3);
    assert_eq!(
        h.cmds(),
        vec![Command::DownloadProton("GE-Proton11-20".into())]
    );
    assert!(!h.app.menu.open, "picking a download closes the menu");
}

#[test]
fn custom_url_is_sent_on_blur() {
    let mut h = H::new();
    let mut s = base_state();
    s.source_mode = "custom".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(1)); // Source
    h.cmds();
    // closing the menu while the field has focus flushes the edit (typed for real: only a typed edit
    // counts as unsent since ui-state-2)
    h.focus("wsl-url");
    h.type_text("https://example.org/wildstar-16042/");
    h.click(300.0, 300.0);
    assert_eq!(
        h.cmds(),
        vec![Command::SetSourceUrl(
            "https://example.org/wildstar-16042/".into()
        )]
    );
}

/// Where the footer button (Install / Play / Cancel) is: its right part, left of the gear.
const FOOTER_BUTTON: (f32, f32) = (SPLIT_RIGHT - COG_W - 30.0, SPLIT_Y + 24.0);

#[test]
fn footer_install_flushes_the_url_field_first() {
    let mut h = H::new();
    let mut s = base_state();
    s.client_found = false;
    s.source_mode = "custom".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(1)); // Source
    h.cmds();
    h.focus("wsl-url");
    h.type_text("https://example.org/wildstar-16042/");
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    let cmds = h.cmds();
    assert!(
        cmds.len() >= 2,
        "expected the flush and the button command, got {cmds:?}"
    );
    assert_eq!(
        cmds[..2],
        [
            Command::SetSourceUrl("https://example.org/wildstar-16042/".into()),
            Command::Install
        ],
        "the typed address reaches the controller before Install"
    );
}

#[test]
fn footer_play_flushes_the_host_field_first() {
    let mut h = H::new();
    let mut s = base_state();
    s.server_mode = "custom".into();
    h.state(s);
    h.gear();
    h.app.menu.panels.server = true;
    h.frames(2);
    h.cmds();
    h.app.menu.host_buf = "play.example.org".into();
    h.ctx
        .memory_mut(|m| m.request_focus(Id::unique("wsl-host")));
    h.frames(2);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    let cmds = h.cmds();
    assert!(
        cmds.len() >= 2,
        "expected the flush and the button command, got {cmds:?}"
    );
    assert_eq!(
        cmds[..2],
        [Command::SetHost("play.example.org".into()), Command::Play],
        "the typed server reaches the controller before Play"
    );
}

#[test]
fn a_double_click_on_play_starts_one_game() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::Play], "the second click is ignored");
    // a click after the debounce window counts again
    h.t += 2.0;
    h.frames(2);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::Play]);
}

#[test]
fn a_double_click_on_install_queues_one_install() {
    let mut h = H::new();
    let mut s = base_state();
    s.client_found = false;
    h.state(s);
    h.cmds();
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::Install]);
}

#[test]
fn the_install_row_in_the_menu_shares_the_double_click_guard_with_the_footer_button() {
    let mut h = H::new();
    let mut s = base_state();
    s.client_found = false;
    h.state(s);
    h.cmds();
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    h.gear();
    h.click(900.0, h.row_y(2)); // Install a client, right after
    assert_eq!(
        h.cmds(),
        vec![Command::Install],
        "one Install for the two clicks"
    );
    assert!(!h.app.menu.open, "the menu still closes");
    // the other way round: the row first, then the footer button
    h.t += 2.0;
    h.frames(2);
    h.gear();
    h.click(900.0, h.row_y(2));
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::Install]);
}

#[test]
fn cancel_is_never_debounced() {
    let mut h = H::new();
    let mut s = base_state();
    s.client_found = false;
    h.state(s.clone());
    h.cmds();
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1); // Install
    s.installing = true;
    h.state(s);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1); // Cancel, right after
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1); // and again
    assert_eq!(
        h.cmds(),
        vec![
            Command::Install,
            Command::CancelInstall,
            Command::CancelInstall
        ]
    );
}

#[test]
fn leaving_the_window_sends_close_and_waits_for_the_controller() {
    let ctx = egui::Context::default();
    let (cmd_tx, cmd_rx) = channel();
    let (evt_tx, evt_rx) = channel::<Event>();
    let mut app = App::new(&ctx, UiLink { cmd_tx, evt_rx }, Dev::off());
    let controller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(evt_tx); // the controller's last thread ends
    });
    let t0 = std::time::Instant::now();
    eframe::App::on_exit(&mut app, None);
    assert!(
        t0.elapsed() >= std::time::Duration::from_millis(300),
        "on_exit returned before the controller ended: {:?}",
        t0.elapsed()
    );
    assert_eq!(
        cmd_rx.try_iter().collect::<Vec<_>>(),
        vec![Command::Connected, Command::Close]
    );
    controller.join().unwrap();
}

#[test]
fn leaving_after_a_close_was_already_sent_does_not_send_a_second_one_and_still_waits() {
    // The usual path: the close button or the window's X sent Close and set `closing` before on_exit.
    let ctx = egui::Context::default();
    let (cmd_tx, cmd_rx) = channel();
    let (evt_tx, evt_rx) = channel::<Event>();
    let mut app = App::new(&ctx, UiLink { cmd_tx, evt_rx }, Dev::off());
    app.closing = true;
    let controller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(evt_tx);
    });
    let t0 = std::time::Instant::now();
    eframe::App::on_exit(&mut app, None);
    assert!(
        t0.elapsed() >= std::time::Duration::from_millis(300),
        "on_exit did not wait for the controller: {:?}",
        t0.elapsed()
    );
    assert_eq!(
        cmd_rx.try_iter().filter(|c| *c == Command::Close).count(),
        0,
        "no second Close"
    );
    controller.join().unwrap();
}

// ---------------------------------------------------------------------------------------------
// Audit fixes, window batch 1 (ui-state-1, 2, 4, 5, 7, 8, 12)
// ---------------------------------------------------------------------------------------------

const TYPED_URL: &str = "https://example.org/wildstar-16042/";

/// A custom-source state with the Source panel open and the gear menu showing.
fn open_source_panel(h: &mut H) {
    let mut s = base_state();
    s.source_mode = "custom".into();
    s.custom_source_url = "https://old.example/ws/".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(1)); // Source
    assert!(h.app.menu.panels.source);
    h.cmds();
}

fn set_urls(cmds: &[Command]) -> Vec<String> {
    cmds.iter()
        .filter_map(|c| match c {
            Command::SetSourceUrl(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn folding_the_source_panel_sends_the_address_being_typed() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.app.menu.url_buf.clear();
    h.focus("wsl-url");
    h.type_text(TYPED_URL);
    h.click(900.0, h.row_y(1)); // the Source row folds the panel
    assert!(!h.app.menu.panels.source, "the panel folded");
    assert!(h.app.menu.open, "the menu stays open (ui-state-4)");
    assert_eq!(
        set_urls(&h.cmds()),
        vec![TYPED_URL.to_string()],
        "the edit reached the controller"
    );
    assert!(!h.has_focus("wsl-url"), "the field gave up the keyboard");
}

#[test]
fn folding_the_server_panel_saves_the_host_being_typed() {
    let mut h = H::new();
    let mut s = base_state();
    s.server_mode = "custom".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(4)); // Server opens and takes the keyboard
    assert!(h.app.menu.panels.server);
    h.cmds();
    h.type_text("play.example.org");
    h.click(900.0, h.row_y(4)); // Server row folds it again
    assert!(!h.app.menu.panels.server);
    assert!(h.app.menu.open);
    assert!(
        h.cmds()
            .iter()
            .any(|c| matches!(c, Command::SetHost(v) if v.contains("play.example.org"))),
        "the typed host was saved"
    );
}

#[test]
fn an_old_address_is_never_sent_after_a_new_one() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.app.menu.url_buf.clear();
    h.focus("wsl-url");
    h.type_text(TYPED_URL);
    // click the Custom option: the field blurs, then the option asks for the keyboard again
    let y = h.custom_option_y();
    let p = pos2(880.0, y);
    h.frame_with(vec![EguiEvent::PointerMoved(p)]);
    for pressed in [true, false] {
        h.frame_with(vec![EguiEvent::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
    // a state push that was computed before the controller saw the new address
    let mut stale = base_state();
    stale.source_mode = "custom".into();
    stale.custom_source_url = "https://old.example/ws/".into();
    h.push(Event::State(Box::new(stale)));
    h.click(300.0, 300.0); // closes the menu: everything blurs
    let urls = set_urls(&h.cmds());
    assert_eq!(
        urls,
        vec![TYPED_URL.to_string()],
        "only the new address is ever sent"
    );
}

#[test]
fn escape_in_the_url_field_reverts_instead_of_saving() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.focus("wsl-url");
    h.type_text("x");
    assert!(h.app.menu.url_buf.ends_with('x'));
    h.key(Key::Escape);
    assert_eq!(h.app.menu.url_buf, "https://old.example/ws/");
    assert!(!h.has_focus("wsl-url"));
    assert_eq!(set_urls(&h.cmds()), Vec::<String>::new(), "nothing sent");
    // and a later state push does not bring the edit back or send anything
    let mut s = base_state();
    s.source_mode = "custom".into();
    s.custom_source_url = "https://old.example/ws/".into();
    h.state(s);
    h.click(300.0, 300.0);
    assert_eq!(set_urls(&h.cmds()), Vec::<String>::new());
}

#[test]
fn a_state_push_does_not_overwrite_an_unsent_edit() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.focus("wsl-url");
    h.type_text("zzz");
    let typed = h.app.menu.url_buf.clone();
    let mut s = base_state();
    s.source_mode = "custom".into();
    s.custom_source_url = "https://other.example/".into();
    h.state(s);
    assert_eq!(h.app.menu.url_buf, typed, "the edit survived the push");
}

#[test]
fn choosing_custom_puts_the_cursor_in_the_url_field() {
    let mut h = H::new();
    h.state(base_state()); // Source is the CDN
    h.gear();
    h.click(900.0, h.row_y(1));
    h.cmds();
    let y = h.custom_option_y();
    h.click(880.0, y);
    assert_eq!(h.app.mode, logic::SourceMode::Custom);
    assert!(h.has_focus("wsl-url"), "the URL field has the keyboard");
}

#[test]
fn opening_the_server_panel_puts_the_cursor_in_the_host_field() {
    let mut h = H::new();
    let mut s = base_state();
    s.server_mode = "custom".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(4));
    assert!(h.has_focus("wsl-host"), "the host field has the keyboard");
}

#[test]
fn tab_never_lands_on_a_menu_row_so_enter_cannot_trigger_one() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.focus("wsl-url");
    h.type_text("a");
    h.press(Key::Tab, Modifiers::NONE);
    h.press(Key::Enter, Modifiers::NONE);
    h.press(Key::Space, Modifiers::NONE);
    let cmds = h.cmds();
    assert!(
        !cmds.iter().any(|c| matches!(
            c,
            Command::SetSourceMode(_) | Command::PickMirror | Command::PickGameDir
        )),
        "no row or button was triggered from the keyboard: {cmds:?}"
    );
    assert_eq!(h.app.mode, logic::SourceMode::Custom);
}

#[test]
fn the_source_panel_has_a_clear_download_cache_button_that_sends_its_command() {
    let mut h = H::new();
    open_source_panel(&mut h);
    let id = Id::unique("wsl-cache-clear");
    let menu = h.menu_rect();
    // The button is the last thing in the panel: scroll the menu until it is inside it.
    for _ in 0..40 {
        let r = h.ctx.read_response(id).expect("the button was drawn").rect;
        if menu.contains_rect(r) {
            break;
        }
        h.frame_with(vec![
            EguiEvent::PointerMoved(menu.center()),
            EguiEvent::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -3.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.frames(2);
    }
    let r = h.ctx.read_response(id).expect("the button was drawn").rect;
    assert!(
        menu.contains_rect(r),
        "the button can be scrolled into view: {r:?} in {menu:?}"
    );
    h.click(r.center().x, r.center().y);
    assert_eq!(h.cmds(), vec![Command::ClearDownloadCache]);
}

#[test]
fn clicking_the_source_row_to_fold_keeps_the_menu_open() {
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    h.click(900.0, h.row_y(1));
    assert!(h.app.menu.panels.source);
    h.click(900.0, h.row_y(1));
    assert!(!h.app.menu.panels.source);
    assert!(h.app.menu.open, "folding a panel is not an outside click");
}

#[test]
fn the_close_button_flushes_the_typed_address_before_close() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.app.menu.url_buf.clear();
    h.focus("wsl-url");
    h.type_text(TYPED_URL);
    h.click(994.0, 27.0); // the close button, outside the menu
    let cmds = h.cmds();
    let close = cmds
        .iter()
        .position(|c| *c == Command::Close)
        .expect("Close sent");
    let url = cmds
        .iter()
        .position(|c| *c == Command::SetSourceUrl(TYPED_URL.into()))
        .expect("the edit was sent");
    assert!(url < close, "edit before Close, got {cmds:?}");
}

#[test]
fn a_window_close_request_flushes_the_typed_address_before_close() {
    let mut h = H::new();
    open_source_panel(&mut h);
    h.app.menu.url_buf.clear();
    h.focus("wsl-url");
    h.type_text(TYPED_URL);
    let ctx = h.ctx.clone();
    h.app.request_close(&ctx);
    let cmds = h.cmds();
    assert_eq!(
        cmds,
        vec![Command::SetSourceUrl(TYPED_URL.into()), Command::Close]
    );
}

#[test]
fn leaving_with_a_typed_host_saves_it_before_close() {
    let mut h = H::new();
    let mut s = base_state();
    s.server_mode = "custom".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(4));
    h.cmds();
    h.type_text("play.example.org");
    let H {
        mut app,
        cmd_rx,
        evt_tx,
        ..
    } = h;
    drop(evt_tx); // the controller has nothing left to do: on_exit does not wait
    eframe::App::on_exit(&mut app, None);
    let cmds: Vec<Command> = cmd_rx.try_iter().collect();
    let host = cmds
        .iter()
        .position(|c| matches!(c, Command::SetHost(v) if v.contains("play.example.org")))
        .expect("host saved");
    let close = cmds
        .iter()
        .position(|c| *c == Command::Close)
        .expect("Close sent");
    assert!(host < close, "host before Close, got {cmds:?}");
}

// ---------------------------------------------------------------------------------------------
// Batch 2: double clicks, long labels, confirm over open fields, zoom, short screens, dev script
// ---------------------------------------------------------------------------------------------

/// Where the Register button is (bottom left).
const REGISTER_BUTTON: (f32, f32) = (60.0, SPLIT_Y + 24.0);

fn confirm_request(id: &str) -> Event {
    Event::Host(HostRequest {
        id: id.into(),
        op: HostOp::Confirm {
            title: "Install".into(),
            text: "Install WildStar into:\n\n/demo".into(),
        },
    })
}

fn reply(id: &str, ok: bool) -> Command {
    Command::HostReply(HostReply {
        id: id.into(),
        result: HostResult::Confirmed(ok),
    })
}

#[test]
fn a_second_click_after_cancel_does_not_start_anything() {
    // ui-state-3: Cancel counts as an accepted click, so when the job ends between a double click's two
    // clicks the second one cannot start a new Install, Play or download
    let mut h = H::new();
    let mut s = base_state();
    s.client_found = false;
    s.installing = true;
    h.state(s.clone());
    h.cmds();
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1); // Cancel
    s.installing = false; // the install ended right away: the button is Install again
    h.state(s);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1); // the second click of the double click
    assert_eq!(
        h.cmds(),
        vec![Command::CancelInstall],
        "nothing new started"
    );
    // a click after the guard time works again
    h.t += 2.0;
    h.frames(2);
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::Install]);
}

#[test]
fn a_double_click_on_register_opens_the_sign_up_page_once() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.click(REGISTER_BUTTON.0, REGISTER_BUTTON.1);
    h.click(REGISTER_BUTTON.0, REGISTER_BUTTON.1);
    assert_eq!(
        h.cmds(),
        vec![Command::OpenRegister],
        "the second click is ignored"
    );
    h.t += 2.0;
    h.frames(2);
    h.click(REGISTER_BUTTON.0, REGISTER_BUTTON.1);
    assert_eq!(
        h.cmds(),
        vec![Command::OpenRegister],
        "a later click counts again"
    );
}

#[test]
fn a_long_progress_label_is_cut_short_before_the_logo() {
    // ui-render-5: the label may use the space left of the logo only, and ends in an ellipsis
    let h = H::new();
    let long = "Retrying in 30 seconds after the connection to the download server was reset by the peer, again and again".repeat(2);
    let painter = h.ctx.layer_painter(egui::LayerId::background());
    let mut width = 0.0;
    let mut text = String::new();
    h.ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    pos2(0.0, 0.0),
                    egui::vec2(WIN_W, WIN_H),
                )),
                ..Default::default()
            },
            |_| {
                let g =
                    super::paint::text_line_fitted(&painter, &long, sans(14.0), PROG_LEFT, 300.0);
                width = g.size().x;
                text = g.rows.iter().map(|r| r.row.text()).collect();
            },
        )
        .drop_without_applying_deltas();
    assert!(width <= 300.5, "fits the room: {width}");
    assert!(text.ends_with('…'), "ends in an ellipsis: {text:?}");
    assert!(text.starts_with("Retrying in 30"));
}

#[test]
fn a_short_progress_label_is_not_changed() {
    let h = H::new();
    let painter = h.ctx.layer_painter(egui::LayerId::background());
    let mut text = String::new();
    h.ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    pos2(0.0, 0.0),
                    egui::vec2(WIN_W, WIN_H),
                )),
                ..Default::default()
            },
            |_| {
                let g = super::paint::text_line_fitted(
                    &painter,
                    "Downloading",
                    sans(14.0),
                    PROG_LEFT,
                    300.0,
                );
                text = g.rows.iter().map(|r| r.row.text()).collect();
            },
        )
        .drop_without_applying_deltas();
    assert_eq!(text, "Downloading");
}

#[test]
fn a_confirm_closes_an_open_list_and_a_pick_cannot_get_through() {
    // ui-state-9: the list sits above the dialog's scrim, so it has to go when a confirm is queued
    let mut h = H::new();
    h.state(base_state());
    h.gear();
    h.click(900.0, h.row_y(3)); // Language
    let heights = [44.6, 44.6, 58.3, 44.6, 44.6, 44.6, 44.6, 58.3, 44.6];
    let x = h.menu_rect().min.x + 6.0 + 9.0 + 24.0 + 60.0;
    let field_y = h.row_y(3) + heights[3] / 2.0 + 2.0 + 13.85;
    h.click(x, field_y);
    assert_eq!(h.app.menu.select_open, Some("lang"), "the list is open");
    h.cmds();
    h.push(confirm_request("a"));
    assert_eq!(h.app.menu.select_open, None, "the list closed");
    // a click where the second entry was
    h.click(x, field_y + 13.85 + 3.0 + 3.0 + 22.0 + 11.0);
    assert_eq!(h.cmds(), vec![], "no list pick got through");
    h.key(Key::Escape);
    assert_eq!(
        h.cmds(),
        vec![reply("a", false)],
        "one Escape answers the dialog and nothing else"
    );
}

#[test]
fn a_confirm_takes_the_keyboard_from_a_text_field() {
    // ui-render-3: typed text must not go into a field hidden behind the dialog, and one Enter must not
    // both save the field and answer the dialog
    let mut h = H::new();
    open_source_panel(&mut h);
    h.focus("wsl-url");
    h.type_text("zz");
    let typed = h.app.menu.url_buf.clone();
    h.push(confirm_request("b"));
    assert!(!h.has_focus("wsl-url"), "the field let go of the keyboard");
    assert_eq!(
        set_urls(&h.cmds()),
        vec![typed.clone()],
        "the typed address was kept (sent once)"
    );
    h.type_text("more text");
    assert_eq!(
        h.app.menu.url_buf, typed,
        "nothing was typed into the hidden field"
    );
    h.key(Key::Tab);
    assert!(
        !h.has_focus("wsl-url"),
        "Tab cannot bring the keyboard back"
    );
    h.type_text("more text");
    assert_eq!(h.app.menu.url_buf, typed);
    h.key(Key::Enter);
    assert_eq!(
        h.cmds(),
        vec![reply("b", true)],
        "Enter only answers the dialog"
    );
}

#[test]
fn a_confirm_takes_the_keyboard_from_the_host_field() {
    let mut h = H::new();
    let mut s = base_state();
    s.server_mode = "custom".into();
    h.state(s);
    h.gear();
    h.click(900.0, h.row_y(4)); // Server opens and takes the keyboard
    h.cmds();
    h.type_text("play.example.org");
    h.push(confirm_request("c"));
    assert!(!h.has_focus("wsl-host"));
    assert!(
        !h.app.menu.focus_server,
        "no pending request for the keyboard"
    );
    let cmds = h.cmds();
    assert!(
        cmds.iter()
            .any(|c| matches!(c, Command::SetHost(v) if v.contains("play.example.org"))),
        "the host being typed was saved first: {cmds:?}"
    );
    h.key(Key::Escape);
    assert_eq!(h.cmds(), vec![reply("c", false)]);
}

#[test]
fn the_keyboard_cannot_zoom_the_fixed_size_window() {
    // ui-render-1
    let mut h = H::new();
    h.state(base_state());
    for key in [Key::Plus, Key::Equals, Key::Minus] {
        h.press(key, Modifiers::COMMAND);
    }
    assert_eq!(h.ctx.zoom_factor(), 1.0);
    assert!(!h.ctx.options(|o| o.zoom_with_keyboard));
}

#[test]
fn a_short_screen_zooms_the_window_to_fit() {
    // ui-render-6: a 1024 x 617 window (the clamped size on a 1920 x 1080 screen at 175 %) used to cut
    // off Play, the gear and Register
    let mut h = H::on_monitor(egui::vec2(WIN_W, 617.0));
    h.frames(8);
    let want = 617.0 / WIN_H;
    assert!(
        (h.ctx.zoom_factor() - want).abs() < 0.002,
        "zoom {} should be about {want}",
        h.ctx.zoom_factor()
    );
    assert!(
        h.seen_cmds
            .contains(&ViewportCommand::InnerSize(egui::vec2(WIN_W, WIN_H))),
        "the window was asked to take the zoomed size: {:?}",
        h.seen_cmds
    );
    let content = h.ctx.content_rect();
    assert!(
        (content.width() - WIN_W).abs() < 1.0 && (content.height() - WIN_H).abs() < 1.0,
        "the whole window is visible: {content:?}"
    );
    // the footer is reachable again
    h.state(base_state());
    h.cmds();
    h.click(FOOTER_BUTTON.0, FOOTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::Play]);
    h.gear();
    assert!(h.app.menu.open);
    h.t += 2.0;
    h.click(REGISTER_BUTTON.0, REGISTER_BUTTON.1);
    assert_eq!(h.cmds(), vec![Command::OpenRegister]);
}

#[test]
fn a_tall_enough_screen_is_not_zoomed() {
    let mut h = H::new();
    h.frames(8);
    assert_eq!(h.ctx.zoom_factor(), 1.0);
    assert!(!h
        .seen_cmds
        .iter()
        .any(|c| matches!(c, ViewportCommand::InnerSize(_))));
}

#[test]
fn a_normal_start_leaves_the_menu_alone() {
    // ui-state-6: with no developer script the first state must not fold the menu
    let mut h = H::new();
    h.gear();
    assert!(h.app.menu.open);
    h.state(base_state());
    assert!(h.app.menu.open, "the first state did not close the menu");
}

#[test]
fn the_real_progress_label_stops_before_the_logo() {
    // ui-render-5, through the whole window: no progress label reaches the logo
    let mut h = H::new();
    let mut s = base_state();
    s.installing = true;
    h.state(s);
    h.push(Event::Progress(ProgressMsg {
        phase: "download".into(),
        percent: 40.0,
        label: "Download failed, trying again in 30 seconds: the server closed the connection \
                before the file was complete and no reason was given at all"
            .into(),
    }));
    let look = h.app.look;
    let ctx = h.ctx.clone();
    let logo_w = h.app.assets.logo(&ctx, look).size.x;
    let logo_left = LOGO_CX - logo_w / 2.0;
    let shapes = h.frame_shapes(vec![]);
    let mut widest = 0.0f32;
    let mut seen = 0;
    for cs in &shapes {
        if let egui::epaint::Shape::Text(t) = &cs.shape {
            if (t.pos.y - 580.0).abs() < 4.0 && t.pos.x < 100.0 {
                seen += 1;
                widest = widest.max(t.pos.x + t.galley.size().x);
            }
        }
    }
    assert!(seen > 0, "the label was painted");
    assert!(
        widest <= logo_left - LABEL_LOGO_GAP + 0.5,
        "label ends at {widest}, the logo starts at {logo_left}"
    );
}

#[test]
fn the_glow_lattice_is_small_symmetric_and_adds_up_to_one() {
    // ui-render-9: the glowing tag used to draw 414 to 907 copies of its text every frame
    use super::widgets::{glow_samples, GLOW_MAX_COPIES};
    let mut s = 3.0f32;
    while s <= 13.0 {
        let samples = glow_samples(s);
        assert!(
            samples.len() <= GLOW_MAX_COPIES,
            "sigma {s}: {}",
            samples.len()
        );
        assert!(samples.len() >= 9, "sigma {s}: still a blur");
        let sum: f32 = samples.iter().map(|(_, w)| w).sum();
        assert!(
            (sum - 1.0).abs() < 1e-4,
            "sigma {s}: weights add up to {sum}"
        );
        let (cx, cy) = samples
            .iter()
            .fold((0.0, 0.0), |(x, y), (o, w)| (x + o.x * w, y + o.y * w));
        assert!(
            cx.abs() < 1e-3 && cy.abs() < 1e-3,
            "sigma {s}: centred, got {cx},{cy}"
        );
        s += 0.5;
    }
}

#[test]
fn the_open_source_panel_paints_the_tag_with_few_text_shapes() {
    let mut h = H::new();
    open_source_panel(&mut h);
    let shapes = h.frame_shapes(vec![]);
    let texts = shapes
        .iter()
        .filter(|c| matches!(c.shape, egui::epaint::Shape::Text(_)))
        .count();
    // two glow layers of at most 64 copies, the tag itself, and the rest of the window's text
    assert!(texts < 260, "{texts} text shapes in one frame");
}

// ---------------------------------------------------------------------------------------------
// Audit fixes, window batch 3 (ui-state-10, failure-paths-12, concurrency-5, ui-render-4 and 10 and 11,
// player-docs-accuracy-6, release-licence-notices-4)
// ---------------------------------------------------------------------------------------------

/// What one frame painted, as one string per text shape.
fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    shapes
        .iter()
        .filter_map(|cs| match &cs.shape {
            egui::epaint::Shape::Text(t) => Some(
                t.galley
                    .rows
                    .iter()
                    .map(|r| r.row.text())
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn events_are_read_in_eframes_logic_pass_while_no_frame_is_drawn() {
    // ui-state-10: a minimized or covered window gets no `ui` pass, only `logic`
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.evt_tx
        .send(confirm("hidden", "Install WildStar into:\n\n/demo"))
        .unwrap();
    let mut s = base_state();
    s.look = "bezgelor".into();
    h.evt_tx.send(Event::State(Box::new(s))).unwrap();
    h.evt_tx.send(Event::Toast("while hidden".into())).unwrap();
    // no h.frames(): only the logic pass runs
    eframe::App::logic(&mut h.app, &h.ctx, &mut eframe::Frame::_new_kittest());
    assert_eq!(h.app.confirms.len(), 1, "the confirm is queued at once");
    assert_eq!(h.app.confirms[0].id, "hidden");
    assert_eq!(h.app.look, logic::Look::Bezgelor, "the state is applied");
    assert_eq!(h.app.toast.text, "while hidden");
    // and when the window comes back the dialog is there to answer
    h.frames(2);
    let ok = h.centre_of("wsl-confirm-ok");
    h.click(ok.x, ok.y);
    assert_eq!(h.cmds(), vec![reply("hidden", true)]);
}

#[test]
fn a_folder_pick_is_passed_on_as_text_and_a_pick_that_is_not_text_is_refused() {
    use super::folder_dialog::{Picked, NOT_TEXT_NOTICE};
    // failure-paths-12: a name that is not valid UTF-8 must not become a different folder
    assert_eq!(
        super::app::host_result_of(Picked::Folder("/data/WildStar".into())),
        (HostResult::Path("/data/WildStar".into()), None)
    );
    assert_eq!(
        super::app::host_result_of(Picked::Cancelled),
        (HostResult::Cancelled, None)
    );
    assert_eq!(
        super::app::host_result_of(Picked::NotText),
        (HostResult::Cancelled, Some(NOT_TEXT_NOTICE))
    );
}

#[test]
fn a_refused_folder_pick_tells_the_player_why() {
    use super::folder_dialog::NOT_TEXT_NOTICE;
    let mut h = H::new();
    h.state(base_state());
    // what the folder-dialog thread does for a pick that is not valid text
    h.app.notice_tx.send(NOT_TEXT_NOTICE.to_string()).unwrap();
    h.frames(2);
    assert_eq!(h.app.toast.text, NOT_TEXT_NOTICE);
    assert!(h.app.toast.alpha(h.t) > 0.0, "and the toast is showing");
}

#[test]
fn the_demo_install_confirm_gives_the_real_client_size() {
    // player-docs-accuracy-6: the client is 17.7 GB (103 files, 17,697,776,612 bytes), not 16.7 GB
    use std::time::Duration;
    let link = super::demo::start(std::sync::Arc::new(|| {}));
    let wait = |link: &UiLink| -> HostRequest {
        loop {
            match link.evt_rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Event::Host(r)) => return r,
                Ok(_) => {}
                Err(e) => panic!("the demo sent no dialog: {e}"),
            }
        }
    };
    link.cmd_tx.send(Command::Connected).unwrap();
    link.cmd_tx.send(Command::Install).unwrap();
    let pick = wait(&link);
    assert!(matches!(pick.op, HostOp::PickFolder { .. }), "{pick:?}");
    link.cmd_tx
        .send(Command::HostReply(HostReply {
            id: pick.id,
            result: HostResult::Path("/demo/Games/WildStar".into()),
        }))
        .unwrap();
    let confirm = wait(&link);
    let HostOp::Confirm { text, .. } = confirm.op else {
        panic!("expected the Install confirm");
    };
    assert!(text.contains("builds the client (about 17.7 GB,"), "{text}");
    assert!(!text.contains("(about 16.7 GB"), "{text}");
    link.cmd_tx.send(Command::Close).unwrap();
}

/// Row `i` of the menu (0-based), for a state with all 9 rows.
const ABOUT_ROW_INDEX: usize = 8;

#[test]
fn the_about_row_shows_copyright_warranty_and_the_licence_without_a_command() {
    let mut h = H::new();
    h.state(base_state());
    h.cmds();
    h.gear();
    let y = h.row_y(ABOUT_ROW_INDEX);
    h.click(900.0, y);
    assert!(h.app.menu.panels.about, "the About row unfolds its panel");
    assert!(h.app.menu.open, "the menu stays open");
    assert_eq!(h.cmds(), vec![], "no controller command is needed");
    let all = painted_text(&h.frame_shapes(vec![])).join("\n");
    for needle in [
        "About / Licences",
        "Copyright (C)",
        "ABSOLUTELY NO WARRANTY",
        "GNU Affero General Public License",
        "AGPL-3.0-only",
        "LICENSE",
        "THIRD-PARTY-NOTICES.txt",
        "beside the program",
    ] {
        assert!(
            all.contains(needle),
            "the panel says {needle:?}; painted: {all}"
        );
    }
    // clicking the row again folds it, closing the menu folds it too
    let y = h.row_y(ABOUT_ROW_INDEX);
    h.click(900.0, y);
    assert!(!h.app.menu.panels.about);
    let y = h.row_y(ABOUT_ROW_INDEX); // the menu shrank, so the row moved
    h.click(900.0, y);
    assert!(h.app.menu.panels.about);
    h.click(300.0, 300.0);
    assert!(!h.app.menu.open);
    assert!(!h.app.menu.panels.about, "closing the menu folds it");
}

#[test]
fn the_about_text_names_the_files_and_the_licence() {
    let all = logic::ABOUT_LINES.join(" ");
    for needle in [
        "Copyright",
        "NO WARRANTY",
        "Affero",
        "LICENSE",
        "THIRD-PARTY-NOTICES.txt",
    ] {
        assert!(all.contains(needle), "{needle}");
    }
}

#[test]
fn the_about_row_is_there_without_the_linux_only_rows_too() {
    let mut h = H::new();
    let mut s = base_state();
    s.proton_options = None;
    s.app_menu = None;
    h.state(s);
    h.gear();
    // rows: Game Directory, Source, Install, Language, Server, Look, About
    let heights = [44.6, 44.6, 58.3, 44.6, 44.6, 44.6, 44.6];
    let top = h.menu_rect().min.y + 6.0;
    let y = top + heights[..6].iter().sum::<f32>() + heights[6] / 2.0;
    h.click(900.0, y);
    assert!(h.app.menu.panels.about);
}
