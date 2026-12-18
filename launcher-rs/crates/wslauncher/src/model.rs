//! The contract between the UI and the controller (replaces the C# WebSocket bridge, SPEC-B section 10).
//! The UI renders `State`, shows `Progress`/`Toast`, answers `HostRequest`s, and sends `Command`s.
//! The controller (controller/mod.rs) owns the settings, the install job, the CDN probe, Play and Proton.
//! Nothing in here depends on egui or on the OS.

/// Commands from the UI (SPEC-B 10.2). `drag` and `minimize` are handled by the window itself.
/// `close` is `Command::Close`: the UI sends it, then closes the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Sent once when the window is ready: pushes state, probes the CDN, shows the not-writable notice.
    Connected,
    Close,
    PickGameDir,
    PickMirror,
    /// Source -> "Clear download cache": remove the downloaded game data of every web source (after a
    /// confirm). Refused while an install or a Proton download runs.
    ClearDownloadCache,
    SetLanguage(String),   // en | de | fr
    SetSourceMode(String), // cdn | custom | mirror
    ProbeCdn,
    SetSourceUrl(String),
    SetHost(String),
    SetServerMode(String), // bezgelor | custom
    /// Open the Bezgelor sign-up page in the default browser.
    OpenRegister,
    SetProton(String), // folder path or "" (automatic); Linux only
    ListProtonReleases,
    DownloadProton(String), // release tag, e.g. GE-Proton11-19
    SetLook(String),        // nexus | bezgelor
    SetAppMenu(bool),       // Linux only
    Install,
    CancelInstall,
    Play,
    /// Answer to an `Event::Host` request.
    HostReply(HostReply),
}

/// Messages from the controller to the UI (SPEC-B 10.3).
#[derive(Clone, Debug)]
pub enum Event {
    State(Box<State>),
    Progress(ProgressMsg),
    Toast(String),
    Host(HostRequest),
    /// The controller stopped waiting for the answer to the `Event::Host` request with this `id` (nobody
    /// answered in time). The window takes the dialog down; an answer sent later is ignored (audit
    /// ui-state-11, concurrency-4).
    HostWithdrawn(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProgressMsg {
    /// prepare | download | compile | done | proton
    pub phase: String,
    pub percent: f64,
    pub label: String,
}

/// A dialog only the window can show (native folder picker, confirm). The UI must answer with
/// `Command::HostReply` carrying the same `id`.
#[derive(Clone, Debug, PartialEq)]
pub struct HostRequest {
    pub id: String,
    pub op: HostOp,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostOp {
    PickFolder {
        title: String,
        start: String,
    },
    /// OK / Cancel dialog; `text` has `\n` line breaks.
    Confirm {
        title: String,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostReply {
    pub id: String,
    pub result: HostResult,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostResult {
    /// Folder chosen.
    Path(String),
    /// Folder dialog cancelled.
    Cancelled,
    /// Confirm answered.
    Confirmed(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProtonOption {
    pub path: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProtonRelease {
    pub tag: String,
    pub mb: u32,
}

/// Full state snapshot (SPEC-B 10.3 `state`). Field names follow the C# JSON names in snake_case.
/// `None` for the Linux-only fields means "this build has no such row" (Windows build).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct State {
    pub game_directory: Option<String>,
    pub client_found: bool,
    /// An install OR a Proton download is running.
    pub installing: bool,
    /// The server Play connects to (Bezgelor's, or the Custom one).
    pub host: String,
    /// bezgelor | custom
    pub server_mode: String,
    /// The Custom server as saved (the Custom field shows it).
    pub custom_host: String,
    /// cdn | custom | mirror
    pub source_mode: String,
    pub custom_source_url: String,
    /// en | de | fr
    pub language: String,
    /// nexus | bezgelor
    pub look: String,
    /// `None` on Windows (row hidden).
    pub app_menu: Option<bool>,
    pub mirror_root: String,
    pub mirror_ready: bool,
    pub mirror_note: String,
    pub cdn_available: bool,
    /// checking | live | offline
    pub cdn_status: String,
    pub cdn_ms: u64,
    pub cdn_detail: String,
    pub source_problem: Option<String>,
    pub proton_path: String,
    pub proton_active: String,
    /// `None` on Windows (row hidden).
    pub proton_options: Option<Vec<ProtonOption>>,
    /// `None` until fetched.
    pub proton_releases: Option<Vec<ProtonRelease>>,
    pub proton_releases_note: String,
}

/// What the UI gets from `controller::start`.
pub struct UiLink {
    pub cmd_tx: std::sync::mpsc::Sender<Command>,
    pub evt_rx: std::sync::mpsc::Receiver<Event>,
}
