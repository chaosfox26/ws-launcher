//! The brain behind the window: a port of the command loop of `LinuxLauncher.cs` (SPEC-B 4, 5, 6, 7, 10).
//! Owner: worker "ctrl".
//!
//! Shape (one `Ctl` shared by every thread):
//! * a **router** thread reads the UI's commands. `Close`, `HostReply` and `CancelInstall` are handled right
//!   there (they skip the queue, SPEC-B 10.4); everything else goes into a FIFO queue;
//! * a **command** thread takes the queue one command at a time, so a dialog (folder picker, confirm)
//!   blocks later commands exactly like the C# queue did. Long jobs (the install, a Proton download, a
//!   CDN probe, a release listing) run on their own threads and report back through events;
//! * every outgoing event goes through `Ctl::emit`, the ONE place where the CDN address is scrubbed from
//!   everything the player can see (SPEC-B 0 item 4, 5.5).
//!
//! The data folder, the "play" function, the CDN address, the HTTP tunables and (on Linux) the Proton
//! functions come from `ControllerOptions`, so tests run the real controller against temp folders and
//! stand-ins without launching anything.
#![allow(dead_code)] // some items are used by one platform only (Proton, the app menu) or by the tests only

pub(crate) mod cache;
mod install;
mod play;
#[cfg(target_os = "linux")]
mod proton;
pub mod space;
#[cfg(test)]
mod tests;
pub mod texts;
#[cfg(target_os = "macos")]
mod wine;

use crate::model::{
    Command, Event, HostOp, HostReply, HostRequest, HostResult, ProgressMsg, State, UiLink,
};
use crate::platform::PlayRequest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use wslauncher_core::client::{self, client_binary_is_valid, find_client_binary};
use wslauncher_core::config::LauncherConfig;
use wslauncher_core::install::install_incomplete;
use wslauncher_core::mirror::http::HttpOptions;
use wslauncher_core::mirror::state::mirror_state;
use wslauncher_core::portable::Portable;
use wslauncher_core::probe::{ProbeState, PROBE_REUSE, PROBE_TIMEOUT};
use wslauncher_core::text::{hide_cdn_host_str, CDN_AVAILABLE, CDN_BASE_URL};
use wslauncher_core::CancelToken;

#[cfg(target_os = "linux")]
pub use proton::{AppMenuFn, ProtonOps};
#[cfg(target_os = "macos")]
pub use wine::WineOps;

/// Called whenever an `Event` was queued, so the window repaints.
pub type Wake = Arc<dyn Fn() + Send + Sync>;
/// Starts the game (SPEC-B 3). Real: `platform::play`. Tests: a recorder.
pub type PlayFn = Arc<dyn Fn(&PlayRequest) -> Result<(), String> + Send + Sync>;
/// Opens a web page in the default browser; `Err` is the reason it could not.
pub type OpenUrlFn = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;
/// Bytes available to the user on the drive holding the path (0 = unknown, which skips the check).
pub type FreeSpaceFn = Arc<dyn Fn(&Path) -> u64 + Send + Sync>;

/// How long a dialog may wait for the window's answer before it counts as "cancel" (SPEC-B 10.3).
pub const DIALOG_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Everything the controller takes from outside. `start` uses `ControllerOptions::real()`.
#[derive(Clone)]
pub struct ControllerOptions {
    /// The data folder (settings, cache, logs). Real: `Portable::global()`.
    pub portable: Portable,
    /// Where the ClientConnector seed file is looked for (SPEC-A 2.5). Real: the per-user config folder.
    pub user_config_dir: Option<PathBuf>,
    /// Starts the game. Real: `platform::play`.
    pub play: PlayFn,
    /// Exit: closes the games `play` started (owner's ruling, 16 Dec 2026). Real: `platform::stop_started_games`.
    pub stop_games: Arc<dyn Fn() + Send + Sync>,
    /// Register: opens a web page in the default browser. Real: `platform::open_url`.
    pub open_url: OpenUrlFn,
    /// The CDN address (with trailing `/`). Real: `CDN_BASE_URL`. The probe, `Source = cdn` installs, the
    /// "the WS Launcher CDN" name and the scrubbing all use it (and the real address is always scrubbed).
    pub cdn_url: String,
    pub probe_timeout: Duration,
    pub probe_reuse: Duration,
    /// Tunables of the web download (tests: no proxy, no sleeping).
    pub http: HttpOptions,
    pub dialog_timeout: Duration,
    pub free_space: FreeSpaceFn,
    /// The drive questions about the install folder and the download cache (links, FAT). Real: the core's.
    pub folder_checks: space::FolderChecks,
    /// Linux: Proton discovery, listing and download. Real: `platform::linux::proton`.
    #[cfg(target_os = "linux")]
    pub proton: Arc<dyn ProtonOps>,
    /// Linux: write or remove the desktop entry for (`in app menu`, `look`). Real: `desktop_entry::sync`.
    #[cfg(target_os = "linux")]
    pub app_menu_sync: AppMenuFn,
    /// macOS: the Wine that Play uses. Real: `platform::macos::wine`.
    #[cfg(target_os = "macos")]
    pub wine: Arc<dyn WineOps>,
}

impl ControllerOptions {
    /// The defaults for the real program: the process-wide data folder, the real platform code.
    pub fn real() -> Self {
        Self::with_portable(Portable::global().clone(), client::user_config_dir())
    }

    /// Real behaviour for everything except the data folder (tests start from this and replace what
    /// they need to).
    pub fn with_portable(portable: Portable, user_config_dir: Option<PathBuf>) -> Self {
        ControllerOptions {
            portable,
            user_config_dir,
            play: Arc::new(crate::platform::play),
            stop_games: Arc::new(crate::platform::stop_started_games),
            open_url: Arc::new(crate::platform::open_url),
            cdn_url: CDN_BASE_URL.to_string(),
            probe_timeout: PROBE_TIMEOUT,
            probe_reuse: PROBE_REUSE,
            http: HttpOptions::default(),
            dialog_timeout: DIALOG_TIMEOUT,
            free_space: Arc::new(client::free_space),
            folder_checks: space::FolderChecks::real(),
            #[cfg(target_os = "linux")]
            proton: Arc::new(proton::RealProton),
            #[cfg(target_os = "linux")]
            app_menu_sync: proton::real_app_menu_sync(),
            #[cfg(target_os = "macos")]
            wine: Arc::new(wine::RealWine),
        }
    }
}

/// Start the controller thread(s). `wake` is called whenever an `Event` was queued (UI repaint).
pub fn start(wake: Wake) -> UiLink {
    start_with(ControllerOptions::real(), wake)
}

/// `start` with explicit options.
pub fn start_with(opts: ControllerOptions, wake: Wake) -> UiLink {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
    let (evt_tx, evt_rx) = mpsc::channel::<Event>();
    let (queue_tx, queue_rx) = mpsc::channel::<Command>();
    let ctl = Arc::new(Ctl::new(opts, evt_tx, wake));

    let commands = ctl.clone();
    std::thread::Builder::new()
        .name("wsl-commands".into())
        .spawn(move || commands.command_loop(queue_rx))
        .expect("could not start the controller thread");
    std::thread::Builder::new()
        .name("wsl-router".into())
        .spawn(move || ctl.router_loop(cmd_rx, queue_tx))
        .expect("could not start the controller router");

    UiLink { cmd_tx, evt_rx }
}

/// Lock that ignores poisoning (a panicking job must not freeze the launcher).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The wire name of a command (the C# `cmd` string), used in "`<cmd>` failed: ..." toasts.
fn command_name(cmd: &Command) -> &'static str {
    match cmd {
        Command::Connected => "__connected",
        Command::Close => "close",
        Command::PickGameDir => "pickGameDir",
        Command::PickMirror => "pickMirror",
        Command::ClearDownloadCache => "clearDownloadCache",
        Command::SetLanguage(_) => "setLanguage",
        Command::SetSourceMode(_) => "setSourceMode",
        Command::ProbeCdn => "probeCdn",
        Command::SetSourceUrl(_) => "setSourceUrl",
        Command::SetHost(_) => "setHost",
        Command::SetServerMode(_) => "setServerMode",
        Command::OpenRegister => "openRegister",
        Command::SetProton(_) => "setProton",
        Command::ListProtonReleases => "listProtonReleases",
        Command::DownloadProton(_) => "downloadProton",
        Command::SetLook(_) => "setLook",
        Command::SetAppMenu(_) => "setAppMenu",
        Command::Install => "install",
        Command::CancelInstall => "cancelInstall",
        Command::Play => "play",
        Command::HostReply(_) => "hostReply",
    }
}

/// Everything the controller threads share.
pub(crate) struct Ctl {
    opts: ControllerOptions,
    cfg: Mutex<LauncherConfig>,
    /// `Some(reason)` while an unusable `config.json` that could not be set aside is still on disk: every
    /// save goes through `LauncherConfig::save_guarded`, which retries and refuses to overwrite it.
    blocked: Mutex<Option<String>>,
    /// The client search answer per game folder (a hit, or `None` for "no client here"). The tree walk
    /// is never done while a state is built; it runs on folder pick, at install end, on Play and at start.
    clients: Mutex<HashMap<String, Option<PathBuf>>>,
    /// The `client_found` of the last state that was built: Play pushes a new state only when its fresh
    /// look at the folder disagrees with what the window shows.
    shown_installed: AtomicBool,
    evt: Mutex<Sender<Event>>,
    wake: Wake,
    /// Held while a state snapshot is built and queued, so two threads cannot deliver snapshots out of order.
    push_lock: Mutex<()>,
    /// `Some(token)` while an install or a Proton download runs: this IS the shared `installing` flag.
    job: Mutex<Option<CancelToken>>,
    /// Shared with the probe thread, which must not keep the whole `Ctl` (and so the event channel)
    /// alive while the window closes.
    probe: Arc<ProbeState>,
    connected_once: AtomicBool,
    /// Cancelled by `Close`: stops dialogs waiting, jobs running and listings.
    exit: CancelToken,
    /// Held while the game is being started and while `Close` stops the games, so a game can never be
    /// started after `Close` already stopped the running ones (and then be left running).
    play_gate: Mutex<()>,
    pending: Mutex<HashMap<String, Sender<HostResult>>>,
    /// Said once, on the first connection: what happened while the settings were loaded.
    startup_notes: Mutex<Vec<String>>,
    #[cfg(target_os = "linux")]
    releases: Mutex<proton::ReleaseCache>,
}

impl Ctl {
    fn new(opts: ControllerOptions, evt: Sender<Event>, wake: Wake) -> Ctl {
        let outcome =
            LauncherConfig::load_detailed(&opts.portable, opts.user_config_dir.as_deref());
        let mut notes = Vec::new();
        if let Some(problem) = &outcome.problem {
            notes.push(texts::settings_unreadable(
                problem,
                outcome.set_aside.as_deref(),
            ));
        }
        if let Some(e) = &outcome.save_error {
            notes.push(texts::settings_not_saved(e));
        }
        // What the load changed on its own, for example a saved Custom server address that cannot be
        // used and was replaced by the default server (audit config-7). The core wrote each note in
        // plain English and already escaped and cut the address it names.
        notes.extend(outcome.notes.iter().cloned());
        let blocked = outcome.blocked.clone();
        let probe = Arc::new(ProbeState::with_timing(
            opts.cdn_url.clone(),
            opts.probe_reuse,
            opts.probe_timeout,
        ));
        Ctl {
            cfg: Mutex::new(outcome.config),
            blocked: Mutex::new(blocked),
            clients: Mutex::new(HashMap::new()),
            shown_installed: AtomicBool::new(false),
            evt: Mutex::new(evt),
            wake,
            push_lock: Mutex::new(()),
            job: Mutex::new(None),
            probe,
            connected_once: AtomicBool::new(false),
            exit: CancelToken::new(),
            play_gate: Mutex::new(()),
            pending: Mutex::new(HashMap::new()),
            startup_notes: Mutex::new(notes),
            #[cfg(target_os = "linux")]
            releases: Mutex::new(proton::ReleaseCache::default()),
            opts,
        }
    }

    // ---- threads ---------------------------------------------------------------------------------------

    /// Reads the UI's commands. `Close` and `HostReply` never wait in the queue.
    fn router_loop(self: Arc<Self>, cmd_rx: Receiver<Command>, queue_tx: Sender<Command>) {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                Command::Close => break,
                Command::HostReply(reply) => self.complete_host_request(reply),
                // Cancel must not wait behind a folder dialog that holds the command queue (audit controller-7).
                Command::CancelInstall => self.cancel_install(),
                other => {
                    if queue_tx.send(other).is_err() {
                        break;
                    }
                }
            }
        }
        // `Close`, or the UI dropped its sender: either way the window is gone.
        self.close();
    }

    /// Runs the queued commands one at a time.
    fn command_loop(self: Arc<Self>, queue_rx: Receiver<Command>) {
        self.startup();
        while let Ok(cmd) = queue_rx.recv() {
            if self.exit.is_cancelled() {
                // The window is closing. Settings the player changed just before still get saved; nothing
                // else runs (audit controller-3). The loop ends when the router drops the queue.
                self.apply_setting_after_exit(cmd);
                continue;
            }
            let name = command_name(&cmd);
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.dispatch(cmd)));
            match outcome {
                Ok(Ok(())) => {}
                // Said, not swallowed (SPEC-B 12.3).
                Ok(Err(message)) => self.toast(texts::command_failed(name, &message)),
                Err(_) => self.toast(texts::command_failed(name, texts::COMMAND_INTERNAL_ERROR)),
            }
        }
    }

    /// `Close`: the window is going away. Cancel everything that could still be running.
    fn close(&self) {
        self.exit.cancel();
        if let Some(token) = lock(&self.job).as_ref() {
            token.cancel();
        }
        // Wake every dialog nobody will answer.
        let pending: Vec<_> = lock(&self.pending).drain().collect();
        for (_, tx) in pending {
            let _ = tx.send(HostResult::Cancelled);
        }
        // Last, under the play gate: a game that is being started right now is finished (and recorded)
        // before it is stopped, and any later Play sees `exit` and refuses.
        let _gate = lock(&self.play_gate);
        (self.opts.stop_games)();
    }

    fn startup(&self) {
        // The one client search for the saved folder; build_state only reads the answer.
        if let Some(dir) = self.cfg_snapshot().game_directory().map(str::to_string) {
            self.refresh_client(&dir);
            // What the first state will say, so Play does not push a state for nothing.
            self.shown_installed
                .store(self.is_installed(&dir), Ordering::SeqCst);
        }
        #[cfg(target_os = "linux")]
        self.ensure_desktop_entry();
    }

    /// After `Close`: apply a plain setting command (no dialog, no job, no state push) and drop the rest.
    /// A failure to save has nobody left to tell, so it is ignored.
    fn apply_setting_after_exit(&self, cmd: Command) {
        let _ = match cmd {
            Command::SetLanguage(v) => self.save_with(|c| c.set_language(&v)),
            Command::SetSourceUrl(v) => self.save_with(|c| c.set_custom_source_url(&v)),
            Command::SetServerMode(v) => self.save_with(|c| c.set_server_mode(&v)),
            Command::SetLook(v) => self.save_with(|c| c.set_look(&v)),
            Command::SetSourceMode(v) => {
                let mode = wslauncher_core::text::normalize_source_mode(v.trim().trim_matches('"'));
                if mode == "cdn" && !CDN_AVAILABLE {
                    Ok(())
                } else {
                    self.save_with(|c| c.set_source_mode(mode))
                }
            }
            Command::SetHost(v) => {
                if wslauncher_core::text::normalize_host(&v).is_ok() {
                    self.save_with(|c| {
                        let _ = c.set_host(&v);
                    })
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        };
    }

    /// `CancelInstall`: ask the running install or Proton download to stop. Called by the router.
    fn cancel_install(&self) {
        if let Some(token) = lock(&self.job).as_ref() {
            token.cancel();
        }
    }

    // ---- commands --------------------------------------------------------------------------------------

    fn dispatch(self: &Arc<Self>, cmd: Command) -> Result<(), String> {
        match cmd {
            Command::Connected => self.connected(),
            // Handled by the router; a copy that still arrives here is ignored.
            Command::Close | Command::HostReply(_) => Ok(()),
            Command::PickGameDir => self.pick_game_dir(),
            Command::PickMirror => self.pick_mirror(),
            Command::ClearDownloadCache => self.clear_download_cache(),
            Command::SetLanguage(v) => self.save_with(|c| c.set_language(&v)),
            Command::SetSourceMode(v) => self.set_source_mode(&v),
            Command::ProbeCdn => {
                self.spawn_probe(false);
                Ok(())
            }
            Command::SetSourceUrl(v) => self.save_with(|c| c.set_custom_source_url(&v)),
            Command::SetHost(v) => self.set_host(&v),
            Command::SetServerMode(v) => {
                let saved = self.save_with(|c| c.set_server_mode(&v));
                self.push_state();
                saved
            }
            Command::OpenRegister => {
                self.spawn_open_register();
                Ok(())
            }
            Command::SetLook(v) => self.set_look(&v),
            Command::Install => self.start_install(),
            // Handled by the router (it must not wait behind a dialog); a copy that arrives here still works.
            Command::CancelInstall => {
                self.cancel_install();
                Ok(())
            }
            Command::Play => {
                self.play();
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Command::SetProton(v) => self.set_proton(&v),
            #[cfg(target_os = "linux")]
            Command::ListProtonReleases => {
                self.list_proton_releases();
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Command::DownloadProton(v) => {
                self.start_proton_download(Some(v.trim().to_string()), false);
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Command::SetAppMenu(v) => {
                self.set_app_menu(v);
                Ok(())
            }
            #[cfg(not(target_os = "linux"))]
            other @ (Command::SetProton(_)
            | Command::ListProtonReleases
            | Command::DownloadProton(_)
            | Command::SetAppMenu(_)) => {
                self.toast(texts::not_part_of_launcher(command_name(&other)));
                Ok(())
            }
        }
    }

    /// `__connected` (SPEC-B 10.2): state, a non-forced probe, and once per run the notices.
    fn connected(self: &Arc<Self>) -> Result<(), String> {
        self.push_state();
        self.spawn_probe(false);
        if !self.connected_once.swap(true, Ordering::SeqCst) {
            let mut notes = Vec::new();
            if !self.opts.portable.is_portable() {
                notes.push(texts::not_writable(
                    &self.opts.portable.root().to_string_lossy(),
                ));
            }
            notes.extend(std::mem::take(&mut *lock(&self.startup_notes)));
            if !notes.is_empty() {
                self.toast(notes.join(" "));
            }
        }
        Ok(())
    }

    /// Apply `change` to the settings and write them (SPEC-B 6.6: every change is saved at once).
    /// The in-memory value stays changed even when the write fails; the failure is reported.
    fn save_with(&self, change: impl FnOnce(&mut LauncherConfig)) -> Result<(), String> {
        let moved = {
            let mut cfg = lock(&self.cfg);
            change(&mut cfg);
            let mut blocked = lock(&self.blocked);
            // While the unusable file cannot be set aside this refuses to write and says why (audit config-2).
            cfg.save_guarded(&self.opts.portable, &mut blocked)
                .map_err(|e| texts::settings_not_saved_blocked(&e))?
        };
        if let Some(old) = moved {
            self.toast(texts::old_settings_set_aside(&old));
        }
        Ok(())
    }

    /// Search `dir` for a client and remember the answer (also "none"). Call it OUTSIDE `push_lock`.
    fn refresh_client(&self, dir: &str) -> Option<PathBuf> {
        let found = find_client_binary(dir);
        lock(&self.clients).insert(dir.to_string(), found.clone());
        found
    }

    /// The remembered client of `dir`, still checked cheaply; never walks the folder.
    fn cached_client(&self, dir: &str) -> Option<PathBuf> {
        let found = lock(&self.clients).get(dir).cloned().flatten()?;
        client_binary_is_valid(Path::new(dir), &found).then_some(found)
    }

    /// Is the game installed in `dir`: a remembered client, and no half-finished install marker.
    fn is_installed(&self, dir: &str) -> bool {
        self.cached_client(dir).is_some() && !install_incomplete(Path::new(dir))
    }

    fn cfg_snapshot(&self) -> LauncherConfig {
        lock(&self.cfg).clone()
    }

    fn set_source_mode(self: &Arc<Self>, value: &str) -> Result<(), String> {
        let mode = wslauncher_core::text::normalize_source_mode(value.trim().trim_matches('"'));
        if mode == "cdn" && !CDN_AVAILABLE {
            self.toast(texts::CDN_NOT_SERVING);
            self.push_state();
            return Ok(());
        }
        let saved = self.save_with(|c| c.set_source_mode(mode));
        self.push_state();
        if mode == "cdn" {
            self.spawn_probe(true);
        }
        saved
    }

    fn set_host(&self, value: &str) -> Result<(), String> {
        let host = match wslauncher_core::text::normalize_host(value) {
            Ok(h) => h,
            Err(problem) => {
                self.toast(problem);
                self.push_state();
                return Ok(());
            }
        };
        let saved = self.save_with(|c| {
            let _ = c.set_host(value);
        });
        if host != value.trim() {
            self.toast(texts::server_set(&host));
        }
        self.push_state();
        saved
    }

    fn set_look(&self, value: &str) -> Result<(), String> {
        let saved = self.save_with(|c| c.set_look(value));
        #[cfg(target_os = "linux")]
        self.look_changed();
        self.push_state();
        saved
    }

    // ---- folders ---------------------------------------------------------------------------------------

    fn pick_game_dir(&self) -> Result<(), String> {
        let start = self
            .cfg_snapshot()
            .game_directory()
            .unwrap_or("")
            .to_string();
        let Some(dir) = self.pick_folder(texts::PICK_GAME_DIR_TITLE, &start) else {
            return Ok(());
        };
        // The search runs before the folder is saved and outside every lock; the state only reads its answer.
        let found = self.refresh_client(&dir);
        let saved = self.save_with(|c| c.game_directory = Some(dir.clone()));
        if install_incomplete(Path::new(&dir)) {
            self.toast(texts::INSTALL_NOT_FINISHED_HERE);
        } else if found.is_none() {
            self.toast(texts::NO_CLIENT_HERE);
        }
        self.push_state();
        saved
    }

    fn pick_mirror(&self) -> Result<(), String> {
        let start = self.cfg_snapshot().mirror_root().unwrap_or("").to_string();
        let Some(dir) = self.pick_folder(texts::PICK_MIRROR_TITLE, &start) else {
            return Ok(());
        };
        let (ready, note) = mirror_state(&dir);
        // A folder that is ready also becomes the Source, so the next Install really compiles from it and
        // does not download 17.7 GB from the CDN (audit player-docs-accuracy-3). One that is not usable is
        // only remembered; Source stays as it was.
        let saved = self.save_with(|c| {
            c.mirror_root = Some(dir.clone());
            if ready {
                c.set_source_mode("mirror");
            }
        });
        self.push_state();
        self.toast(if ready {
            texts::MIRROR_SET.to_string()
        } else {
            texts::mirror_not_usable(&note)
        });
        saved
    }

    // ---- Register --------------------------------------------------------------------------------------

    /// Opens the sign-up page on its own thread: the opener is given a couple of seconds to prove it
    /// worked, and the command queue must not wait for that. A failure is said as a toast.
    fn spawn_open_register(self: &Arc<Self>) {
        // The thread holds only a `Weak` (the window may close while the browser is being started: the
        // controller, and with it the event channel, must not wait for the opener).
        let ctl = Arc::downgrade(self);
        let open = self.opts.open_url.clone();
        let spawned = std::thread::Builder::new()
            .name("wsl-register".into())
            .spawn(move || {
                if let Err(e) = open(texts::REGISTER_URL) {
                    if let Some(ctl) = ctl.upgrade() {
                        ctl.toast(texts::register_failed(&e));
                    }
                }
            });
        if spawned.is_err() {
            self.toast(texts::register_failed(texts::BROWSER_NOT_STARTED));
        }
    }

    // ---- CDN probe -------------------------------------------------------------------------------------

    /// Fire-and-forget CDN probe (SPEC-B 5.2). The rules (one at a time, 20 s reuse, `force`) live in
    /// `ProbeState`; it calls back when the status turns `checking` and when the result is in.
    fn spawn_probe(self: &Arc<Self>, force: bool) {
        // Only a `Weak` goes into the thread, as for Register: a probe that is still waiting for the
        // network must not hold the window's exit up.
        let ctl = Arc::downgrade(self);
        let probe = self.probe.clone();
        let spawned = std::thread::Builder::new()
            .name("wsl-probe".into())
            .spawn(move || {
                probe.probe_notify(force, &|| {
                    if let Some(ctl) = ctl.upgrade() {
                        ctl.push_state();
                    }
                });
            });
        if spawned.is_err() {
            self.toast(texts::CDN_CHECK_NOT_STARTED);
        }
    }

    // ---- state and events ------------------------------------------------------------------------------

    /// The shared `installing` flag: an install or a Proton download is running.
    fn is_busy(&self) -> bool {
        lock(&self.job).is_some()
    }

    /// Claim the busy flag. `None` when a job already runs.
    fn begin_job(&self) -> Option<CancelToken> {
        let mut job = lock(&self.job);
        if job.is_some() {
            return None;
        }
        let token = CancelToken::new();
        if self.exit.is_cancelled() {
            token.cancel();
        }
        *job = Some(token.clone());
        Some(token)
    }

    fn end_job(&self) {
        *lock(&self.job) = None;
    }

    /// `PushState` (SPEC-B 10.3): a full snapshot, built now and queued in order.
    fn push_state(&self) {
        let _order = lock(&self.push_lock);
        let state = self.build_state();
        self.emit(Event::State(Box::new(state)));
    }

    fn build_state(&self) -> State {
        let cfg = self.cfg_snapshot();
        let snap = self.probe.snapshot();
        let mirror_root = cfg.mirror_root().unwrap_or("").to_string();
        let (mirror_ready, mirror_note) = mirror_state(&mirror_root);
        // No folder walk here: the answer was remembered when the folder was picked, installed into or played.
        let client_found = cfg.game_directory().is_some_and(|d| self.is_installed(d));
        self.shown_installed.store(client_found, Ordering::SeqCst);
        #[allow(unused_mut)]
        let mut state = State {
            game_directory: cfg.game_directory.clone(),
            client_found,
            installing: self.is_busy(),
            host: cfg.play_host().to_string(),
            server_mode: cfg.server_mode().to_string(),
            custom_host: cfg.host().to_string(),
            source_mode: cfg.source_mode().to_string(),
            custom_source_url: cfg.custom_source_url().to_string(),
            language: cfg.language().to_string(),
            look: cfg.look().to_string(),
            app_menu: None,
            mirror_root,
            mirror_ready,
            mirror_note,
            cdn_available: CDN_AVAILABLE,
            cdn_status: snap.status.as_str().to_string(),
            cdn_ms: snap.ms,
            cdn_detail: snap.detail,
            source_problem: cfg.source_problem(),
            ..State::default()
        };
        #[cfg(target_os = "linux")]
        self.fill_proton_state(&mut state, &cfg);
        state
    }

    fn toast(&self, text: impl Into<String>) {
        self.emit(Event::Toast(text.into()));
    }

    fn progress(&self, phase: &str, percent: f64, label: &str) {
        self.emit(Event::Progress(ProgressMsg {
            phase: phase.to_string(),
            percent,
            label: label.to_string(),
        }));
    }

    /// THE single exit for events: scrub the CDN address out of every text the player can see, queue it,
    /// wake the window.
    fn emit(&self, event: Event) {
        let event = self.scrub_event(event);
        let _ = lock(&self.evt).send(event);
        (self.wake)();
    }

    fn scrub(&self, text: &str) -> String {
        scrub_cdn(text, &self.opts.cdn_url)
    }

    fn scrub_event(&self, event: Event) -> Event {
        match event {
            Event::Toast(t) => Event::Toast(self.scrub(&t)),
            Event::Progress(mut p) => {
                p.label = self.scrub(&p.label);
                Event::Progress(p)
            }
            Event::Host(mut req) => {
                match &mut req.op {
                    HostOp::PickFolder { title, .. } => *title = self.scrub(title),
                    HostOp::Confirm { title, text } => {
                        *title = self.scrub(title);
                        *text = self.scrub(text);
                    }
                }
                Event::Host(req)
            }
            // Only an id: nothing the player reads.
            Event::HostWithdrawn(id) => Event::HostWithdrawn(id),
            Event::State(mut s) => {
                // Only the texts that can carry a failure message. Paths and the custom address are the
                // player's own input and stay as typed.
                s.cdn_detail = self.scrub(&s.cdn_detail);
                s.mirror_note = self.scrub(&s.mirror_note);
                s.proton_releases_note = self.scrub(&s.proton_releases_note);
                s.source_problem = s.source_problem.take().map(|p| self.scrub(&p));
                Event::State(s)
            }
        }
    }

    // ---- dialogs ---------------------------------------------------------------------------------------

    /// Ask the window to show a dialog and wait for its answer. `None`: timeout, close, or no answer.
    fn ask_host(&self, op: HostOp) -> Option<HostResult> {
        if self.exit.is_cancelled() {
            return None;
        }
        let id = new_request_id();
        let (tx, rx) = mpsc::channel();
        lock(&self.pending).insert(id.clone(), tx);
        // `close` sets `exit` first and drains `pending` afterwards, so one of the two checks sees it.
        if self.exit.is_cancelled() {
            lock(&self.pending).remove(&id);
            return None;
        }
        self.emit(Event::Host(HostRequest { id: id.clone(), op }));
        let waited = rx.recv_timeout(self.opts.dialog_timeout);
        lock(&self.pending).remove(&id);
        match waited {
            Ok(answer) => Some(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Nobody answered. The window must not keep a question that nobody is waiting for: an OK
                // clicked on it later would silently do nothing (audit ui-state-11, concurrency-4).
                // `pending` no longer holds the id, so a late answer is dropped.
                if !self.exit.is_cancelled() {
                    self.emit(Event::HostWithdrawn(id));
                    self.toast(texts::QUESTION_TIMED_OUT);
                }
                None
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }

    fn complete_host_request(&self, reply: HostReply) {
        if let Some(tx) = lock(&self.pending).remove(&reply.id) {
            let _ = tx.send(reply.result);
        }
    }

    /// The native folder picker. The start folder is only passed on when it exists (SPEC-B 10.3).
    fn pick_folder(&self, title: &str, start: &str) -> Option<String> {
        let start = if !start.is_empty() && Path::new(start).is_dir() {
            start
        } else {
            ""
        };
        match self.ask_host(HostOp::PickFolder {
            title: title.to_string(),
            start: start.to_string(),
        })? {
            HostResult::Path(p) if !p.is_empty() => Some(p),
            _ => None,
        }
    }

    fn confirm(&self, title: &str, text: &str) -> bool {
        matches!(
            self.ask_host(HostOp::Confirm {
                title: title.to_string(),
                text: text.to_string()
            }),
            Some(HostResult::Confirmed(true))
        )
    }
}

use texts::CDN_REPLACEMENT;

/// `HideCdnHost`, stricter than the C# (SPEC-B 5.5): the whole CDN address (with or without the closing
/// `/`), the configured CDN address, and then the bare host name, whatever the letter case.
fn scrub_cdn(text: &str, configured_cdn: &str) -> String {
    let mut out = text.to_string();
    let with_slash = format!("{CDN_REPLACEMENT}/");
    for needle in [CDN_BASE_URL, configured_cdn] {
        // Longest form first, so `https://host/path/manifest.json` keeps its `/` after the name.
        if needle.ends_with('/') {
            out = replace_ignore_case(&out, needle, &with_slash);
        }
        let bare = needle.trim_end_matches('/');
        if !bare.is_empty() {
            out = replace_ignore_case(&out, bare, CDN_REPLACEMENT);
        }
    }
    hide_cdn_host_str(&out)
}

fn replace_ignore_case(text: &str, needle: &str, with: &str) -> String {
    let (hay, pin) = (text.as_bytes(), needle.as_bytes());
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut i) = (0, 0);
    while i + pin.len() <= hay.len() {
        // A match of a whole UTF-8 needle always starts on a character boundary.
        if hay[i..i + pin.len()].eq_ignore_ascii_case(pin) {
            out.push_str(&text[copied..i]);
            out.push_str(with);
            i += pin.len();
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// A unique request id (32 hex digits, like the C# `Guid.ToString("N")`).
fn new_request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{:016x}{:016x}",
        (nanos as u64) ^ ((std::process::id() as u64) << 40),
        n
    )
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn scrub_hides_the_host_the_url_and_any_case() {
        let host = wslauncher_core::text::CDN_HOST;
        assert_eq!(
            scrub_cdn(&format!("fail at {host}"), CDN_BASE_URL),
            "fail at WS Launcher CDN"
        );
        assert_eq!(
            scrub_cdn(
                &format!("GET {CDN_BASE_URL}manifest.json failed"),
                CDN_BASE_URL
            ),
            "GET WS Launcher CDN/manifest.json failed"
        );
        assert_eq!(
            scrub_cdn(
                &format!("x https://{}/wildstar-16042 y", host.to_ascii_uppercase()),
                CDN_BASE_URL
            ),
            "x WS Launcher CDN y"
        );
        assert_eq!(scrub_cdn("nothing here", CDN_BASE_URL), "nothing here");
        assert_eq!(
            scrub_cdn("http://127.0.0.1:9/ x", "http://127.0.0.1:9/"),
            "WS Launcher CDN/ x"
        );
    }

    #[test]
    fn request_ids_are_unique_32_hex() {
        let a = new_request_id();
        let b = new_request_id();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
