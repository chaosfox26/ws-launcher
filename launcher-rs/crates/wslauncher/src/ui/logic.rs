//! Pure UI logic: everything that turns `State` / `ProgressMsg` into the words and modes the window
//! shows (SPEC-C 7, 8, 11). No egui in here, so it can be unit-tested.

use crate::model::{Command, Event, ProgressMsg, State};
use std::sync::mpsc::Receiver;
use std::time::Duration;

// ---------------------------------------------------------------------------------------------
// Primary button and the progress area (SPEC-C 11.1)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonMode {
    Install,
    Play,
    Cancel,
}

pub fn button_mode(s: &State) -> ButtonMode {
    if s.installing {
        ButtonMode::Cancel
    } else if s.client_found {
        ButtonMode::Play
    } else {
        ButtonMode::Install
    }
}

/// The label as the page sets it; the window draws it upper-case.
pub fn button_label(mode: ButtonMode) -> &'static str {
    match mode {
        ButtonMode::Cancel => "Cancel",
        ButtonMode::Play => "Play",
        ButtonMode::Install => "Install",
    }
}

/// How long the window waits for the controller to finish after `Close` (the game stop can take about
/// 5 s: a bounded wineserver wait, then SIGTERM).
pub const CONTROLLER_END_WAIT: Duration = Duration::from_secs(8);

/// After `Close`: wait until every controller thread has ended, which is when the event channel
/// disconnects (the router runs the game stop before it lets go of its end). Events that still arrive
/// are dropped. Returns `true` when the controller ended, `false` when `cap` ran out first.
pub fn wait_for_controller_end(events: &Receiver<Event>, cap: Duration) -> bool {
    use std::sync::mpsc::RecvTimeoutError;
    let t0 = std::time::Instant::now();
    loop {
        let Some(left) = cap.checked_sub(t0.elapsed()) else {
            return false;
        };
        match events.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(_) => {} // nobody is looking any more
            Err(RecvTimeoutError::Disconnected) => return true,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The command the primary button sends (SPEC-B 10.5).
pub fn button_command(mode: ButtonMode) -> Command {
    match mode {
        ButtonMode::Cancel => Command::CancelInstall,
        ButtonMode::Play => Command::Play,
        ButtonMode::Install => Command::Install,
    }
}

/// A second Install or Play click within this long of the previous accepted one is ignored.
pub const PRIMARY_DEBOUNCE_S: f64 = 1.0;

/// The double-click guard for the footer button. `last` is when the button (or the Install row) last
/// had a click accepted, Cancel included: if the job ends between the two clicks of a double click on
/// Cancel, the second click lands on Install or Play and must not start it. Cancel itself is never held
/// back, so stopping a job is always possible.
pub fn primary_click_accepted(mode: ButtonMode, last: Option<f64>, now: f64) -> bool {
    match (mode, last) {
        (ButtonMode::Cancel, _) => true,
        (_, last) => click_accepted(last, now),
    }
}

/// A click is a repeat of the one at `last` when it comes within `PRIMARY_DEBOUNCE_S` of it.
pub fn click_accepted(last: Option<f64>, now: f64) -> bool {
    last.is_none_or(|t| now - t >= PRIMARY_DEBOUNCE_S)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgressView {
    pub left: String,
    pub right: String,
    /// 0..=100
    pub percent: f32,
}

/// First letter upper-cased (`download` -> `Download`).
pub fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Labels for the idle bar: `Ready to play` with `ver.16042  100%` (two non-breaking spaces, as the page
/// does; SPEC-C 11.1 says one, but the page source and a render show two), or `Not installed`.
pub fn idle_view(client_found: bool) -> ProgressView {
    ProgressView {
        left: if client_found {
            "Ready to play"
        } else {
            "Not installed"
        }
        .to_string(),
        right: if client_found {
            "ver.16042\u{a0}\u{a0}100%".to_string()
        } else {
            String::new()
        },
        percent: 100.0,
    }
}

/// What the bar shows. While installing, only `progress` messages drive it; a state push with
/// `installing=true` leaves the idle labels in place until the first message (as the page does).
pub fn progress_view(s: &State, progress: Option<&ProgressMsg>) -> ProgressView {
    match (s.installing, progress) {
        (true, Some(p)) => ProgressView {
            left: if p.label.is_empty() {
                "Working…".to_string()
            } else {
                p.label.clone()
            },
            right: capitalize_first(&p.phase),
            percent: p.percent.clamp(0.0, 100.0) as f32,
        },
        _ => idle_view(s.client_found),
    }
}

// ---------------------------------------------------------------------------------------------
// CDN status pill (SPEC-C 7.3)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CdnKind {
    Live,
    Checking,
    Offline,
}

pub fn cdn_kind(s: &State) -> CdnKind {
    match s.cdn_status.as_str() {
        "live" => CdnKind::Live,
        "checking" => CdnKind::Checking,
        "offline" => CdnKind::Offline,
        _ => {
            if s.cdn_available {
                CdnKind::Live
            } else {
                CdnKind::Offline
            }
        }
    }
}

/// Pill text as the page sets it (`live · 142 ms`); the window draws it upper-case.
pub fn pill_text(kind: CdnKind, ms: u64) -> String {
    match kind {
        CdnKind::Live => {
            if ms > 0 {
                format!("live · {ms} ms")
            } else {
                "live".to_string()
            }
        }
        CdnKind::Checking => "checking…".to_string(),
        CdnKind::Offline => "offline".to_string(),
    }
}

/// The CDN option dims when the CDN is not serving.
pub fn cdn_option_dimmed(s: &State) -> bool {
    !s.cdn_available || cdn_kind(s) == CdnKind::Offline
}

// ---------------------------------------------------------------------------------------------
// Source modes
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceMode {
    Cdn,
    Custom,
    Mirror,
}

pub fn source_mode(value: &str) -> SourceMode {
    match value {
        "custom" => SourceMode::Custom,
        "mirror" => SourceMode::Mirror,
        _ => SourceMode::Cdn,
    }
}

pub fn source_mode_value(mode: SourceMode) -> &'static str {
    match mode {
        SourceMode::Cdn => "cdn",
        SourceMode::Custom => "custom",
        SourceMode::Mirror => "mirror",
    }
}

pub fn source_mode_command(mode: SourceMode) -> Command {
    Command::SetSourceMode(source_mode_value(mode).to_string())
}

pub fn mirror_path_text(s: &State) -> String {
    if s.mirror_root.is_empty() {
        "No folder chosen.".to_string()
    } else {
        s.mirror_root.clone()
    }
}

pub fn mirror_note_text(s: &State) -> String {
    s.mirror_note.clone()
}

// ---------------------------------------------------------------------------------------------
// Menu rows and panels (SPEC-C 7)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameDirStatus {
    ClientFound,
    EmptyFolder,
    Nothing,
}

pub fn gamedir_text(s: &State) -> String {
    match s.game_directory.as_deref() {
        Some(d) if !d.is_empty() => d.to_string(),
        _ => "No folder selected.".to_string(),
    }
}

pub fn gamedir_status(s: &State) -> GameDirStatus {
    if s.client_found {
        GameDirStatus::ClientFound
    } else if s.game_directory.as_deref().is_some_and(|d| !d.is_empty()) {
        GameDirStatus::EmptyFolder
    } else {
        GameDirStatus::Nothing
    }
}

pub fn server_sub(host: &str) -> String {
    if host.is_empty() {
        "Where Play connects".to_string()
    } else {
        format!("Play connects to {host}")
    }
}

/// The Server row's subtitle: Bezgelor's address in Bezgelor mode, else the Custom server.
pub fn server_row_sub(custom: bool, custom_host: &str) -> String {
    if custom {
        server_sub(custom_host)
    } else {
        server_sub(wslauncher_core::text::DEFAULT_HOST)
    }
}

pub fn proton_sub(s: &State) -> String {
    if s.proton_active.is_empty() {
        "No Proton found".to_string()
    } else {
        format!("Play uses {}", s.proton_active)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Nexus,
    Bezgelor,
}

/// Anything other than `bezgelor` is `nexus` (SPEC-C 10).
pub fn look_of(value: &str) -> Look {
    if value == "bezgelor" {
        Look::Bezgelor
    } else {
        Look::Nexus
    }
}

pub fn look_value(look: Look) -> &'static str {
    match look {
        Look::Nexus => "nexus",
        Look::Bezgelor => "bezgelor",
    }
}

pub fn look_sub(look: Look) -> &'static str {
    match look {
        Look::Nexus => "Nexus Unleashed logo and icon",
        Look::Bezgelor => "Bezgelor logo and icon",
    }
}

pub fn look_name(look: Look) -> &'static str {
    match look {
        Look::Nexus => "Nexus Unleashed",
        Look::Bezgelor => "Bezgelor",
    }
}

pub fn appmenu_sub(in_menu: bool) -> &'static str {
    if in_menu {
        "In your app menu. Click to remove it"
    } else {
        "Add WS Launcher to your app menu"
    }
}

/// The "About / Licences" row's subtitle.
pub const ABOUT_SUB: &str = "Copyright and licence";

/// What the About panel says (release-licence-notices-4): who holds the copyright, that there is no
/// warranty, which licence applies, and where the full texts are. The first line is the heading.
pub const ABOUT_LINES: [&str; 5] = [
    "WS Launcher is free software",
    "Copyright (C) 2026 ChaosFox.",
    "This program comes with ABSOLUTELY NO WARRANTY, to the extent the law allows.",
    "You may share and change it under the GNU Affero General Public License, version 3 only (AGPL-3.0-only).",
    "The licence text is the file LICENSE, and the notices for the fonts and other parts it uses are in THIRD-PARTY-NOTICES.txt. Both sit beside the program.",
];

/// Language options `(value, label)` (SPEC-C 7.4).
pub const LANGUAGES: [(&str, &str); 3] = [("en", "English"), ("de", "Deutsch"), ("fr", "Français")];

/// Anything other than en/de/fr shows as English.
pub fn language_value(value: &str) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(v, _)| *v == value)
        .map(|(v, _)| *v)
        .unwrap_or("en")
}

pub const LOOKS: [(&str, &str); 2] = [("nexus", "Nexus Unleashed"), ("bezgelor", "Bezgelor")];

// ---------------------------------------------------------------------------------------------
// Select entries (drop-down lists)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A pickable option.
    Normal,
    /// The `Download GE-Proton` group label (not pickable).
    Group,
    /// A disabled option (the releases note).
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectEntry {
    pub value: String,
    pub text: String,
    pub kind: EntryKind,
}

impl SelectEntry {
    pub fn new(value: &str, text: &str) -> Self {
        SelectEntry {
            value: value.to_string(),
            text: text.to_string(),
            kind: EntryKind::Normal,
        }
    }
}

pub fn language_entries() -> Vec<SelectEntry> {
    LANGUAGES
        .iter()
        .map(|(v, t)| SelectEntry::new(v, t))
        .collect()
}

pub fn look_entries() -> Vec<SelectEntry> {
    LOOKS.iter().map(|(v, t)| SelectEntry::new(v, t)).collect()
}

/// The Proton list (SPEC-C 7.6): Automatic, each found Proton, then the `Download GE-Proton` group.
pub fn proton_entries(s: &State) -> Vec<SelectEntry> {
    let mut v = Vec::new();
    let auto = if s.proton_active.is_empty() {
        "Automatic".to_string()
    } else {
        format!("Automatic — {}", s.proton_active)
    };
    v.push(SelectEntry::new("", &auto));
    if let Some(opts) = &s.proton_options {
        for o in opts {
            v.push(SelectEntry::new(&o.path, &o.label));
        }
    }
    let has_releases = s.proton_releases.as_ref().is_some_and(|r| !r.is_empty());
    if has_releases || !s.proton_releases_note.is_empty() {
        v.push(SelectEntry {
            value: String::new(),
            text: "Download GE-Proton".to_string(),
            kind: EntryKind::Group,
        });
        if !s.proton_releases_note.is_empty() {
            v.push(SelectEntry {
                value: String::new(),
                text: s.proton_releases_note.clone(),
                kind: EntryKind::Note,
            });
        }
        if let Some(rel) = &s.proton_releases {
            for r in rel {
                v.push(SelectEntry::new(
                    &format!("download:{}", r.tag),
                    &format!("{} ({} MB download)", r.tag, r.mb),
                ));
            }
        }
    }
    v
}

/// The value the Proton select shows: the saved choice when it is in the list, else Automatic.
pub fn proton_selected(s: &State) -> String {
    if s.proton_path.is_empty() {
        return String::new();
    }
    let known = s
        .proton_options
        .as_ref()
        .is_some_and(|o| o.iter().any(|p| p.path == s.proton_path));
    if known {
        s.proton_path.clone()
    } else {
        String::new()
    }
}

/// What choosing a Proton entry does. `download:<tag>` does not change the selection, sends
/// `DownloadProton` and closes the menu; anything else is `SetProton`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtonPick {
    Set(String),
    Download(String),
}

pub fn proton_pick(value: &str) -> ProtonPick {
    match value.strip_prefix("download:") {
        Some(tag) => ProtonPick::Download(tag.to_string()),
        None => ProtonPick::Set(value.to_string()),
    }
}

pub fn proton_pick_command(pick: &ProtonPick) -> Command {
    match pick {
        ProtonPick::Set(p) => Command::SetProton(p.clone()),
        ProtonPick::Download(t) => Command::DownloadProton(t.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// Server field (SPEC-C 7.5)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerSave {
    /// Empty: put the saved value back.
    Revert,
    /// Same as saved: nothing to do.
    Unchanged,
    /// Send `SetHost`.
    Send(String),
}

pub fn server_save(text: &str, saved: &str) -> ServerSave {
    let t = text.trim();
    if t.is_empty() {
        ServerSave::Revert
    } else if t == saved {
        ServerSave::Unchanged
    } else {
        ServerSave::Send(t.to_string())
    }
}

// ---------------------------------------------------------------------------------------------
// Toast timing (SPEC-C 8)
// ---------------------------------------------------------------------------------------------

pub const TOAST_SHOW_S: f64 = 4.2;
pub const TOAST_FADE_S: f64 = 0.2;

/// One toast at a time: a new one replaces the text and restarts the 4.2 s timer. Time is passed in
/// (seconds) so the logic is testable.
#[derive(Clone, Debug, Default)]
pub struct ToastTimer {
    pub text: String,
    /// When the current text was shown. `None` = nothing to show.
    shown_at: Option<f64>,
    /// Opacity the toast had when the last message arrived (so a new toast fades from there).
    start_alpha: f32,
}

impl ToastTimer {
    pub fn show(&mut self, text: String, now: f64) {
        self.start_alpha = self.alpha(now);
        self.text = text;
        self.shown_at = Some(now);
    }

    /// Opacity 0..=1 at `now`: fades in over .2 s, holds, fades out over .2 s after the 4.2 s are up.
    pub fn alpha(&self, now: f64) -> f32 {
        let Some(t0) = self.shown_at else { return 0.0 };
        let age = now - t0;
        if age < 0.0 {
            return self.start_alpha;
        }
        let fade_in = (self.start_alpha as f64
            + (1.0 - self.start_alpha as f64) * (age / TOAST_FADE_S))
            .min(1.0);
        if age < TOAST_SHOW_S {
            return fade_in as f32;
        }
        let out = 1.0 - (age - TOAST_SHOW_S) / TOAST_FADE_S;
        out.clamp(0.0, 1.0).min(fade_in) as f32
    }

    /// True while the toast is visible or fading (the window must keep repainting).
    pub fn active(&self, now: f64) -> bool {
        match self.shown_at {
            Some(t0) => now - t0 < TOAST_SHOW_S + TOAST_FADE_S,
            None => false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tag animation (SPEC-C 7.3)
// ---------------------------------------------------------------------------------------------

pub const NXGLOW_PERIOD_S: f64 = 3.2;

/// CSS `cubic-bezier(x1,y1,x2,y2)` timing function, evaluated by bisection on x.
pub fn cubic_bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let bez = |t: f32, a: f32, b: f32| {
        3.0 * (1.0 - t).powi(2) * t * a + 3.0 * (1.0 - t) * t * t * b + t.powi(3)
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if bez(mid, x1, x2) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bez((lo + hi) / 2.0, y1, y2)
}

/// CSS `ease-in-out` = `cubic-bezier(.42,0,.58,1)`.
pub fn ease_in_out(x: f32) -> f32 {
    cubic_bezier(x, 0.42, 0.0, 0.58, 1.0)
}

/// CSS `ease` = `cubic-bezier(.25,.1,.25,1)`.
pub fn ease(x: f32) -> f32 {
    cubic_bezier(x, 0.25, 0.1, 0.25, 1.0)
}

/// A value that glides to a new target over a fixed time with the CSS `ease` curve (progress bar, SPEC-C 6.4).
#[derive(Clone, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    start: f64,
    dur: f32,
}

impl Tween {
    pub fn new(value: f32, dur: f32) -> Self {
        Tween {
            from: value,
            to: value,
            start: 0.0,
            dur,
        }
    }

    pub fn value(&self, now: f64) -> f32 {
        let t = ((now - self.start) / self.dur as f64).clamp(0.0, 1.0) as f32;
        self.from + (self.to - self.from) * ease(t)
    }

    /// Glide to `target` starting from wherever the value is now. No-op when the target is unchanged.
    pub fn set(&mut self, target: f32, now: f64) {
        if (target - self.to).abs() > f32::EPSILON {
            self.from = self.value(now);
            self.to = target;
            self.start = now;
        }
    }

    pub fn active(&self, now: f64) -> bool {
        now - self.start < self.dur as f64 && (self.from - self.to).abs() > f32::EPSILON
    }
}

/// The tag's animation value `s` at time `t` seconds: a triangle wave with eased legs.
pub fn nxglow_s(t: f64) -> f32 {
    let phi = ((t % NXGLOW_PERIOD_S) / NXGLOW_PERIOD_S) as f32;
    let tri = if phi < 0.5 {
        2.0 * phi
    } else {
        2.0 * (1.0 - phi)
    };
    ease_in_out(tri)
}

// ---------------------------------------------------------------------------------------------
// Dev helpers
// ---------------------------------------------------------------------------------------------

/// Words of `WSLAUNCHER_DEMO_SCRIPT` (comma separated; `/` separates screenshot stages, see `dev.rs`).
pub fn script_words(value: &str) -> Vec<String> {
    value
        .split([',', '/'])
        .map(|w| w.trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// `WSLAUNCHER_DEMO_SCRIPT` split into stages at `/`, each stage a list of words.
pub fn script_stages(value: &str) -> Vec<Vec<String>> {
    value.split('/').map(script_words).collect()
}

/// `WSLAUNCHER_WINDOW_POS=x,y`
pub fn parse_pos(value: &str) -> Option<(f32, f32)> {
    let (a, b) = value.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// How long each screenshot-script stage lasts when `WSLAUNCHER_STAGE_MS` does not say otherwise.
pub const DEFAULT_STAGE_MS: f64 = 700.0;

/// `WSLAUNCHER_STAGE_MS`: only a finite number above zero is a stage length. A negative, zero, NaN or
/// infinite value would make the stage index jump or never advance and hang a multi-shot run, so
/// anything else falls back to the default (ui-render-11).
pub fn parse_stage_ms(value: Option<&str>) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .unwrap_or(DEFAULT_STAGE_MS)
}

/// macOS: notices that a minimized window is back on screen.
///
/// egui does not ask macOS whether a window is minimized (it can deadlock there, egui issue 3494), so after
/// a minimize it goes on believing the window is hidden, runs no ui pass, and every click is lost behind
/// the last painted frame. macOS does report when the window is covered and uncovered. The window
/// is only back once it was seen hidden first: right after the minimize it still counts as uncovered.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub struct RestoreWatch {
    was_hidden: bool,
}

#[cfg(any(target_os = "macos", test))]
impl RestoreWatch {
    /// Feed what egui believes on every pass; true when egui must be told that the window is back.
    pub fn restored(&mut self, minimized: Option<bool>, occluded: Option<bool>) -> bool {
        if minimized != Some(true) {
            self.was_hidden = false;
            return false;
        }
        match occluded {
            Some(true) => {
                self.was_hidden = true;
                false
            }
            Some(false) => std::mem::take(&mut self.was_hidden),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_minimized_window_counts_as_restored_only_after_it_was_hidden() {
        let mut w = RestoreWatch::default();
        assert!(!w.restored(Some(false), Some(false)), "on screen");
        assert!(!w.restored(Some(false), Some(true)), "only covered");
        assert!(!w.restored(Some(true), Some(false)), "still folding away");
        assert!(!w.restored(Some(true), None));
        assert!(!w.restored(Some(true), Some(true)), "in the Dock");
        assert!(w.restored(Some(true), Some(false)), "back");
        assert!(!w.restored(Some(false), Some(false)), "said once");
        // a second minimize works the same way
        assert!(!w.restored(Some(true), Some(false)));
        assert!(!w.restored(Some(true), Some(true)));
        assert!(w.restored(Some(true), Some(false)));
    }

    use super::*;
    use crate::model::{ProtonOption, ProtonRelease};

    #[test]
    fn stage_ms_accepts_only_finite_positive_values() {
        assert_eq!(parse_stage_ms(Some("250")), 250.0);
        assert_eq!(parse_stage_ms(Some(" 1500.5 ")), 1500.5);
        for bad in [
            "-5", "0", "-0", "NaN", "nan", "inf", "-inf", "infinity", "abc", "",
        ] {
            assert_eq!(parse_stage_ms(Some(bad)), DEFAULT_STAGE_MS, "{bad:?}");
        }
        assert_eq!(parse_stage_ms(None), DEFAULT_STAGE_MS);
    }

    fn st() -> State {
        State {
            cdn_available: true,
            ..State::default()
        }
    }

    #[test]
    fn idle_labels() {
        let v = idle_view(true);
        assert_eq!(v.left, "Ready to play");
        assert_eq!(v.right, "ver.16042\u{a0}\u{a0}100%");
        assert_eq!(v.percent, 100.0);
        let v = idle_view(false);
        assert_eq!(v.left, "Not installed");
        assert_eq!(v.right, "");
        assert_eq!(v.percent, 100.0);
    }

    #[test]
    fn progress_labels_and_clamp() {
        let mut s = st();
        s.installing = true;
        let p = ProgressMsg {
            phase: "download".into(),
            percent: 137.5,
            label: "Downloading x".into(),
        };
        let v = progress_view(&s, Some(&p));
        assert_eq!(
            (v.left.as_str(), v.right.as_str(), v.percent),
            ("Downloading x", "Download", 100.0)
        );
        let p = ProgressMsg {
            phase: "proton".into(),
            percent: -3.0,
            label: String::new(),
        };
        let v = progress_view(&s, Some(&p));
        assert_eq!(
            (v.left.as_str(), v.right.as_str(), v.percent),
            ("Working…", "Proton", 0.0)
        );
        // installing with no message yet keeps the idle labels
        assert_eq!(progress_view(&s, None), idle_view(false));
        // a stale progress message is ignored once idle
        s.installing = false;
        s.client_found = true;
        assert_eq!(progress_view(&s, Some(&p)), idle_view(true));
    }

    #[test]
    fn button_modes() {
        let mut s = st();
        assert_eq!(button_mode(&s), ButtonMode::Install);
        s.client_found = true;
        assert_eq!(button_mode(&s), ButtonMode::Play);
        s.installing = true;
        assert_eq!(button_mode(&s), ButtonMode::Cancel);
        assert_eq!(button_label(ButtonMode::Cancel), "Cancel");
        assert_eq!(button_command(ButtonMode::Cancel), Command::CancelInstall);
        assert_eq!(button_command(ButtonMode::Play), Command::Play);
        assert_eq!(button_command(ButtonMode::Install), Command::Install);
    }

    #[test]
    fn pill_texts() {
        assert_eq!(pill_text(CdnKind::Live, 142), "live · 142 ms");
        assert_eq!(pill_text(CdnKind::Live, 0), "live");
        assert_eq!(pill_text(CdnKind::Checking, 5), "checking…");
        assert_eq!(pill_text(CdnKind::Offline, 5), "offline");
        let mut s = st();
        s.cdn_status = "checking".into();
        assert_eq!(cdn_kind(&s), CdnKind::Checking);
        s.cdn_status = String::new();
        assert_eq!(cdn_kind(&s), CdnKind::Live);
        s.cdn_available = false;
        assert_eq!(cdn_kind(&s), CdnKind::Offline);
        assert!(cdn_option_dimmed(&s));
        s.cdn_available = true;
        s.cdn_status = "offline".into();
        assert!(cdn_option_dimmed(&s));
        s.cdn_status = "live".into();
        assert!(!cdn_option_dimmed(&s));
    }

    #[test]
    fn source_modes() {
        assert_eq!(source_mode("custom"), SourceMode::Custom);
        assert_eq!(source_mode("mirror"), SourceMode::Mirror);
        assert_eq!(source_mode("cdn"), SourceMode::Cdn);
        assert_eq!(source_mode("nonsense"), SourceMode::Cdn);
        assert_eq!(
            source_mode_command(SourceMode::Mirror),
            Command::SetSourceMode("mirror".into())
        );
        assert_eq!(
            source_mode_command(SourceMode::Cdn),
            Command::SetSourceMode("cdn".into())
        );
        let mut s = st();
        assert_eq!(mirror_path_text(&s), "No folder chosen.");
        s.mirror_root = "/m".into();
        assert_eq!(mirror_path_text(&s), "/m");
    }

    #[test]
    fn gamedir_texts() {
        let mut s = st();
        assert_eq!(gamedir_text(&s), "No folder selected.");
        assert_eq!(gamedir_status(&s), GameDirStatus::Nothing);
        s.game_directory = Some("/g".into());
        assert_eq!(gamedir_text(&s), "/g");
        assert_eq!(gamedir_status(&s), GameDirStatus::EmptyFolder);
        s.client_found = true;
        assert_eq!(gamedir_status(&s), GameDirStatus::ClientFound);
    }

    #[test]
    fn subtitles() {
        assert_eq!(server_sub(""), "Where Play connects");
        assert_eq!(server_sub("bezgelor.com"), "Play connects to bezgelor.com");
        assert_eq!(
            server_row_sub(false, "localhost"),
            "Play connects to bezgelor.com"
        );
        assert_eq!(
            server_row_sub(true, "localhost"),
            "Play connects to localhost"
        );
        let mut s = st();
        assert_eq!(proton_sub(&s), "No Proton found");
        s.proton_active = "GE-Proton11-19".into();
        assert_eq!(proton_sub(&s), "Play uses GE-Proton11-19");
        assert_eq!(look_sub(look_of("bezgelor")), "Bezgelor logo and icon");
        assert_eq!(look_sub(look_of("???")), "Nexus Unleashed logo and icon");
        assert_eq!(appmenu_sub(true), "In your app menu. Click to remove it");
        assert_eq!(appmenu_sub(false), "Add WS Launcher to your app menu");
        assert_eq!(language_value("fr"), "fr");
        assert_eq!(language_value("xx"), "en");
    }

    fn linux_state() -> State {
        State {
            cdn_available: true,
            proton_active: "GE-Proton11-19".into(),
            proton_path: "/p/GE-Proton11-19".into(),
            proton_options: Some(vec![ProtonOption {
                path: "/p/GE-Proton11-19".into(),
                label: "GE-Proton11-19 — downloaded".into(),
            }]),
            proton_releases: Some(vec![ProtonRelease {
                tag: "GE-Proton11-20".into(),
                mb: 480,
            }]),
            ..State::default()
        }
    }

    #[test]
    fn proton_list() {
        let s = linux_state();
        let e = proton_entries(&s);
        assert_eq!(e[0], SelectEntry::new("", "Automatic — GE-Proton11-19"));
        assert_eq!(
            e[1],
            SelectEntry::new("/p/GE-Proton11-19", "GE-Proton11-19 — downloaded")
        );
        assert_eq!(e[2].kind, EntryKind::Group);
        assert_eq!(e[2].text, "Download GE-Proton");
        assert_eq!(
            e[3],
            SelectEntry::new(
                "download:GE-Proton11-20",
                "GE-Proton11-20 (480 MB download)"
            )
        );
        assert_eq!(e.len(), 4);
        assert_eq!(proton_selected(&s), "/p/GE-Proton11-19");
    }

    #[test]
    fn proton_list_note_and_none() {
        let mut s = linux_state();
        s.proton_active = String::new();
        s.proton_releases = None;
        s.proton_releases_note = "Looking for GE-Proton releases…".into();
        let e = proton_entries(&s);
        assert_eq!(e[0].text, "Automatic");
        assert_eq!(e[2].kind, EntryKind::Group);
        assert_eq!(e[3].kind, EntryKind::Note);
        assert_eq!(e[3].text, "Looking for GE-Proton releases…");
        // no releases and no note: no group at all
        s.proton_releases_note = String::new();
        assert_eq!(proton_entries(&s).len(), 2);
        s.proton_releases = Some(vec![]);
        assert_eq!(proton_entries(&s).len(), 2);
        // a saved choice that is no longer listed shows as Automatic
        s.proton_path = "/gone".into();
        assert_eq!(proton_selected(&s), "");
    }

    #[test]
    fn proton_commands() {
        assert_eq!(
            proton_pick_command(&proton_pick("")),
            Command::SetProton(String::new())
        );
        assert_eq!(
            proton_pick_command(&proton_pick("/p/x")),
            Command::SetProton("/p/x".into())
        );
        assert_eq!(
            proton_pick_command(&proton_pick("download:GE-Proton11-20")),
            Command::DownloadProton("GE-Proton11-20".into())
        );
    }

    #[test]
    fn language_and_look_entries() {
        let l = language_entries();
        assert_eq!(
            l.iter()
                .map(|e| (e.value.as_str(), e.text.as_str()))
                .collect::<Vec<_>>(),
            vec![("en", "English"), ("de", "Deutsch"), ("fr", "Français")]
        );
        let k = look_entries();
        assert_eq!(k[0], SelectEntry::new("nexus", "Nexus Unleashed"));
        assert_eq!(k[1], SelectEntry::new("bezgelor", "Bezgelor"));
        assert_eq!(look_value(Look::Bezgelor), "bezgelor");
    }

    #[test]
    fn server_saving() {
        assert_eq!(server_save("   ", "a.com"), ServerSave::Revert);
        assert_eq!(server_save(" a.com ", "a.com"), ServerSave::Unchanged);
        assert_eq!(
            server_save(" b.com ", "a.com"),
            ServerSave::Send("b.com".into())
        );
    }

    #[test]
    fn toast_timing() {
        let mut t = ToastTimer::default();
        assert_eq!(t.alpha(0.0), 0.0);
        assert!(!t.active(0.0));
        t.show("hi".into(), 10.0);
        assert_eq!(t.alpha(10.0), 0.0);
        assert!((t.alpha(10.1) - 0.5).abs() < 1e-3);
        assert_eq!(t.alpha(11.0), 1.0);
        assert_eq!(t.alpha(14.19), 1.0);
        assert!((t.alpha(14.3) - 0.5).abs() < 1e-3);
        assert_eq!(t.alpha(14.5), 0.0);
        assert!(t.active(14.3));
        assert!(!t.active(14.41));
        // a new toast restarts the timer and replaces the text
        t.show("again".into(), 13.0);
        assert_eq!(t.text, "again");
        assert_eq!(t.alpha(17.0), 1.0);
        assert!(t.active(17.3));
        assert!(!t.active(17.5));
    }

    #[test]
    fn easing_and_glow() {
        assert!(ease_in_out(0.0).abs() < 1e-6);
        assert!((ease_in_out(1.0) - 1.0).abs() < 1e-4);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-3);
        assert!(ease_in_out(0.25) < 0.25);
        assert!(nxglow_s(0.0).abs() < 1e-6);
        assert!((nxglow_s(1.6) - 1.0).abs() < 1e-3);
        assert!(nxglow_s(3.2).abs() < 1e-3);
    }

    #[test]
    fn tween_glides() {
        let mut t = Tween::new(100.0, 0.25);
        assert_eq!(t.value(5.0), 100.0);
        t.set(0.0, 10.0);
        assert_eq!(t.value(10.0), 100.0);
        assert!(t.active(10.1));
        let mid = t.value(10.125);
        assert!(mid < 100.0 && mid > 0.0);
        assert!(t.value(10.3).abs() < 1e-3);
        assert!(!t.active(10.3));
        // re-targeting mid-flight starts from the current value
        t.set(50.0, 10.1);
        assert!(t.value(10.1) > 0.0 && t.value(10.1) < 100.0);
        assert!((t.value(11.0) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn dev_helpers() {
        assert_eq!(
            script_words("menu, Source ,,install"),
            vec!["menu", "source", "install"]
        );
        assert_eq!(script_words("menu/lang"), vec!["menu", "lang"]);
        assert_eq!(
            script_stages("menu,source/lang"),
            vec![vec!["menu", "source"], vec!["lang"]]
        );
        assert_eq!(parse_pos("100,1500"), Some((100.0, 1500.0)));
        assert_eq!(parse_pos(" 5 , -2 "), Some((5.0, -2.0)));
        assert_eq!(parse_pos("nope"), None);
        assert_eq!(capitalize_first("compile"), "Compile");
        assert_eq!(capitalize_first(""), "");
    }

    #[test]
    fn wait_for_controller_end_waits_for_the_sender_to_go() {
        let (tx, rx) = std::sync::mpsc::channel::<Event>();
        let t0 = std::time::Instant::now();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(tx);
        });
        assert!(wait_for_controller_end(&rx, Duration::from_secs(5)));
        assert!(
            t0.elapsed() >= Duration::from_millis(300),
            "returned too early"
        );
        h.join().unwrap();
    }

    #[test]
    fn wait_for_controller_end_gives_up_at_the_cap() {
        let (tx, rx) = std::sync::mpsc::channel::<Event>();
        let t0 = std::time::Instant::now();
        assert!(!wait_for_controller_end(&rx, Duration::from_millis(250)));
        let took = t0.elapsed();
        assert!(
            took >= Duration::from_millis(250),
            "gave up too early: {took:?}"
        );
        assert!(
            took < Duration::from_secs(3),
            "did not honour the cap: {took:?}"
        );
        drop(tx);
    }

    #[test]
    fn wait_for_controller_end_drops_events_while_waiting() {
        let (tx, rx) = std::sync::mpsc::channel::<Event>();
        tx.send(Event::Toast("x".into())).unwrap();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let _ = tx.send(Event::Toast("y".into()));
            std::thread::sleep(Duration::from_millis(150));
        });
        assert!(wait_for_controller_end(&rx, Duration::from_secs(5)));
        h.join().unwrap();
    }
}
