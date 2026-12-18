//! Linux only: Proton choice, the GE-Proton listing and download, and the app-menu entry
//! (SPEC-B 6.5, 7). The Windows build does not compile this file.

use super::play::proton_folder_name;
use super::{lock, texts, Ctl};
use crate::model::{ProtonOption, ProtonRelease, State};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::time::Duration;
use wslauncher_core::config::LauncherConfig;
use wslauncher_core::CancelToken;

/// The Proton functions the controller needs (SPEC-B 7). Real: `platform::linux::proton`; tests replace it.
pub trait ProtonOps: Send + Sync {
    /// Installed Protons, in display order (SPEC-B 7.1).
    fn find(&self, data_root: &Path) -> Vec<ProtonOption>;
    /// Which Proton Play uses (SPEC-B 7.3).
    fn resolve(&self, saved: &str, options: &[ProtonOption]) -> Option<ProtonOption>;
    /// GE-Proton releases that are not installed yet (SPEC-B 7.4).
    fn list_releases(
        &self,
        installed: &[ProtonOption],
        cancel: &CancelToken,
    ) -> Result<Vec<ProtonRelease>, String>;
    /// Download and unpack a release; `progress(percent, label)`. Returns the new Proton folder.
    fn download(
        &self,
        tag: &str,
        data_root: &Path,
        progress: &dyn Fn(f64, &str),
        cancel: &CancelToken,
    ) -> Result<PathBuf, String>;
    /// Why Proton's prefix and downloads are not kept in the data folder (it is on a drive that refuses
    /// the symbolic links Proton needs, typically FAT or exFAT), or `None` when they are (audit #9). The
    /// controller tells the player once per run.
    fn storage_notice(&self, _data_root: &Path) -> Option<String> {
        None
    }
}

/// Writes or removes the desktop entry for (`in the app menu`, `look`) (SPEC-B 8).
pub type AppMenuFn = Arc<dyn Fn(bool, &str) -> Result<(), String> + Send + Sync>;

pub struct RealProton;

impl ProtonOps for RealProton {
    fn find(&self, data_root: &Path) -> Vec<ProtonOption> {
        crate::platform::linux::proton::find_protons(data_root)
    }
    fn resolve(&self, saved: &str, options: &[ProtonOption]) -> Option<ProtonOption> {
        crate::platform::linux::proton::resolve_proton(saved, options)
    }
    fn list_releases(
        &self,
        installed: &[ProtonOption],
        cancel: &CancelToken,
    ) -> Result<Vec<ProtonRelease>, String> {
        crate::platform::linux::proton::list_releases(installed, cancel)
    }
    fn download(
        &self,
        tag: &str,
        data_root: &Path,
        progress: &dyn Fn(f64, &str),
        cancel: &CancelToken,
    ) -> Result<PathBuf, String> {
        crate::platform::linux::proton::download_and_install(tag, data_root, progress, cancel)
    }
    fn storage_notice(&self, data_root: &Path) -> Option<String> {
        crate::platform::linux::storage::notice(data_root)
    }
}

pub fn real_app_menu_sync() -> AppMenuFn {
    Arc::new(|enabled, look| {
        let exe = std::env::current_exe().map_err(|_| texts::OWN_PATH_UNKNOWN.to_string())?;
        crate::platform::linux::desktop_entry::sync(enabled, &exe, look)
    })
}

/// The cached release list and what the menu says about it (SPEC-B 7.4).
#[derive(Default)]
pub struct ReleaseCache {
    /// `None` until a listing succeeded. Only releases that are not installed.
    pub releases: Option<Vec<ProtonRelease>>,
    pub note: String,
    pub listing: bool,
    /// Why the last automatic download (Play with no Proton) failed, kept for the rest of the run so Play
    /// does not start the same 500 MB download again and again (audit #9). A successful download clears it.
    pub auto_failed: Option<String>,
    /// The "your data folder cannot hold Proton's files" reason was already shown in this run.
    pub storage_told: bool,
}

/// How often a wait for the release listing looks at the cancel token.
const LISTING_POLL: Duration = Duration::from_millis(50);

/// `list_releases` that gives up the moment `cancel` is cancelled (the real listing is one HTTP request
/// that cannot be interrupted, up to 20 s). The listing runs on a thread of its own that holds only the
/// Proton functions, never the controller; when the wait is abandoned that thread finishes by itself.
/// A panic in the listing comes back as an error text (audit controller-5, concurrency-2).
fn list_watching(
    proton: Arc<dyn ProtonOps>,
    installed: Vec<ProtonOption>,
    cancel: &CancelToken,
) -> Result<Vec<ProtonRelease>, String> {
    let (tx, rx) = mpsc::channel();
    // The listing's own token: cancelled when this wait is abandoned, so the platform code can stop early.
    let inner = CancelToken::new();
    let worker_token = inner.clone();
    let spawned = std::thread::Builder::new()
        .name("wsl-proton-fetch".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                proton.list_releases(&installed, &worker_token)
            }))
            .unwrap_or_else(|_| Err(texts::LISTING_INTERNAL_ERROR.to_string()));
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        return Err(texts::LISTING_NOT_STARTED.to_string());
    }
    loop {
        match rx.recv_timeout(LISTING_POLL) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                inner.cancel();
                return Err(texts::LISTING_STOPPED.to_string());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(texts::LISTING_INTERNAL_ERROR.to_string())
            }
        }
    }
}

/// Resets the "a listing is running" flag when the listing thread ends, however it ends.
struct ListingGuard(Weak<Ctl>);

impl Drop for ListingGuard {
    fn drop(&mut self) {
        if let Some(ctl) = self.0.upgrade() {
            lock(&ctl.releases).listing = false;
        }
    }
}

impl Ctl {
    fn proton_options(&self) -> Vec<ProtonOption> {
        self.opts.proton.find(self.opts.portable.root())
    }

    /// The Proton fields of a state snapshot, plus `app_menu` (both rows exist on Linux only).
    pub(super) fn fill_proton_state(&self, state: &mut State, cfg: &LauncherConfig) {
        let options = self.proton_options();
        let active = self
            .opts
            .proton
            .resolve(cfg.proton_path(), &options)
            .map(|p| proton_folder_name(&p.path))
            .unwrap_or_default();
        let cache = lock(&self.releases);
        state.app_menu = Some(cfg.app_menu);
        state.proton_path = cfg.proton_path().to_string();
        state.proton_active = active;
        state.proton_options = Some(options);
        state.proton_releases = cache.releases.clone();
        state.proton_releases_note = cache.note.clone();
    }

    /// Play's Proton choice (SPEC-B 3.5.1). `None` means "handled": a toast was shown or a download started.
    pub(super) fn proton_for_play(
        self: &Arc<Self>,
        cfg: &LauncherConfig,
        allow_download: bool,
    ) -> Option<ProtonOption> {
        let saved = cfg.proton_path();
        let options = self.proton_options();
        if let Some(found) = self.opts.proton.resolve(saved, &options) {
            self.tell_storage_notice_once();
            return Some(found);
        }
        if !saved.trim().is_empty() {
            self.toast(texts::proton_chosen_gone(&proton_folder_name(saved)));
        } else if allow_download {
            // An automatic download that already failed in this run is not started again; the player is
            // told why and where to go instead (audit #9).
            let failed_before = lock(&self.releases).auto_failed.clone();
            match failed_before {
                Some(reason) => self.toast(texts::proton_auto_failed_before(&reason)),
                // No Proton on this machine: fetch the newest GE-Proton, then come back and play.
                None => self.start_proton_download(None, true),
            }
        } else {
            self.toast(texts::PROTON_STILL_MISSING);
        }
        None
    }

    /// Say once per run why Proton's files are not kept in the data folder (audit #9). Nothing is said, and
    /// nothing is remembered, while the data folder can hold them.
    fn tell_storage_notice_once(&self) {
        if lock(&self.releases).storage_told {
            return;
        }
        if let Some(notice) = self.opts.proton.storage_notice(self.opts.portable.root()) {
            let first = !std::mem::replace(&mut lock(&self.releases).storage_told, true);
            if first {
                self.toast(notice);
            }
        }
    }

    /// `setProton` (SPEC-B 7.6).
    pub(super) fn set_proton(&self, value: &str) -> Result<(), String> {
        let chosen = value.trim();
        let options = self.proton_options();
        if !chosen.is_empty() && !options.iter().any(|p| p.path == chosen) {
            self.toast(texts::PROTON_PICK_ANOTHER);
            self.push_state();
            return Ok(());
        }
        let saved = self.save_with(|c| c.proton_path = Some(chosen.to_string()));
        let active = self.opts.proton.resolve(chosen, &options);
        self.toast(if chosen.is_empty() {
            texts::proton_automatic(
                &active
                    .map(|p| proton_folder_name(&p.path))
                    .unwrap_or_else(|| texts::NONE_FOUND.to_string()),
            )
        } else {
            texts::proton_chosen(&proton_folder_name(chosen))
        });
        self.push_state();
        saved
    }

    /// `listProtonReleases` (SPEC-B 7.4): fetch once, when the Proton panel opens.
    pub(super) fn list_proton_releases(self: &Arc<Self>) {
        {
            let mut cache = lock(&self.releases);
            if cache.releases.is_some() || cache.listing {
                return;
            }
            cache.listing = true;
            cache.note = texts::LOOKING_FOR_RELEASES.to_string();
        }
        self.push_state();
        // The thread gets a `Weak` handle plus the few things it needs, never the controller itself: a
        // listing that is still waiting for the network must not hold up the window's exit (audit
        // controller-5, concurrency-2).
        let weak = Arc::downgrade(self);
        let proton = self.opts.proton.clone();
        let root = self.opts.portable.root().to_path_buf();
        let exit = self.exit.clone();
        let started = std::thread::Builder::new()
            .name("wsl-proton-list".into())
            .spawn(move || {
                let _reset = ListingGuard(weak.clone());
                let listed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let installed = proton.find(&root);
                    list_watching(proton.clone(), installed, &exit)
                }))
                .unwrap_or_else(|_| Err(texts::LISTING_INTERNAL_ERROR.to_string()));
                // The window may be gone already: then nobody is left to tell.
                let Some(ctl) = weak.upgrade() else {
                    return;
                };
                {
                    let mut cache = lock(&ctl.releases);
                    match listed {
                        Ok(list) => {
                            cache.releases = Some(list);
                            cache.note.clear();
                        }
                        Err(e) => cache.note = texts::could_not_list_releases(&e),
                    }
                    cache.listing = false;
                }
                if !ctl.exit.is_cancelled() {
                    ctl.push_state();
                }
            });
        if started.is_err() {
            {
                let mut cache = lock(&self.releases);
                cache.listing = false;
                cache.note = texts::could_not_list_releases(texts::LISTING_NOT_STARTED);
            }
            // The window shows "Looking for releases…" until it is told otherwise.
            self.push_state();
        }
    }

    /// The tag to download: the asked one, or the newest (SPEC-B 7.5). Uses the cached list or fetches it.
    fn release_tag(&self, wanted: Option<&str>, cancel: &CancelToken) -> Result<String, String> {
        let cached = lock(&self.releases).releases.clone();
        let list = match cached {
            Some(l) => l,
            None => {
                let l = list_watching(self.opts.proton.clone(), self.proton_options(), cancel)?;
                lock(&self.releases).releases = Some(l.clone());
                l
            }
        };
        match wanted {
            None => list
                .first()
                .map(|r| r.tag.clone())
                .ok_or_else(|| texts::NO_RELEASE_FOUND.to_string()),
            Some(tag) => list
                .iter()
                .find(|r| r.tag == tag)
                .map(|r| r.tag.clone())
                .ok_or_else(|| texts::not_in_release_list(tag)),
        }
    }

    /// `StartProtonDownload` (SPEC-B 7.5). Shares the busy flag and the cancel token with installs.
    pub(super) fn start_proton_download(self: &Arc<Self>, tag: Option<String>, then_play: bool) {
        let Some(token) = self.begin_job() else {
            return; // busy: silently ignored
        };
        self.tell_storage_notice_once();
        self.push_state();
        self.progress(
            "proton",
            0.0,
            if then_play {
                texts::GETTING_PROTON_FOR_PLAY
            } else {
                texts::GETTING_PROTON
            },
        );

        let ctl = self.clone();
        let started = std::thread::Builder::new()
            .name("wsl-proton".into())
            .spawn(move || {
                // A panic in the download must not skip `end_job`, or the launcher would stay on Cancel
                // for good: catch it, say so, and let the tail below always run.
                let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let result = ctl.release_tag(tag.as_deref(), &token).and_then(|release| {
                        let dir = ctl.opts.proton.download(
                            &release,
                            ctl.opts.portable.root(),
                            &|percent, label| ctl.progress("proton", percent, label),
                            &token,
                        )?;
                        Ok((release, dir))
                    });

                    let mut played = false;
                    let mut failure = None;
                    let message = match result {
                        Ok((release, dir)) => {
                            if let Some(list) = lock(&ctl.releases).releases.as_mut() {
                                list.retain(|r| r.tag != release); // installed now: the menu stops offering it
                            }
                            lock(&ctl.releases).auto_failed = None;
                            played = then_play;
                            if then_play {
                                // Stays on Automatic, which prefers the downloaded one (SPEC-B 7.5).
                                texts::proton_downloaded(&release)
                            } else {
                                let dir = dir.to_string_lossy().into_owned();
                                match ctl.save_with(|c| c.proton_path = Some(dir)) {
                                    Ok(()) => texts::proton_downloaded_play_uses_it(&release),
                                    Err(e) => format!(
                                        "{} {}",
                                        texts::proton_downloaded(&release),
                                        texts::settings_not_saved(&e)
                                    ),
                                }
                            }
                        }
                        Err(_) if token.is_cancelled() => texts::PROTON_CANCELLED.to_string(),
                        Err(e) => {
                            failure = Some(e.clone());
                            texts::proton_failed(&e)
                        }
                    };
                    (message, played, failure)
                }));
                let (message, played, failure) = work.unwrap_or_else(|_| {
                    (
                        texts::proton_failed(texts::PROTON_INTERNAL_ERROR),
                        false,
                        Some(texts::PROTON_INTERNAL_ERROR.to_string()),
                    )
                });
                // An automatic download that failed is not started again by the next Play (audit #9). A
                // cancel by the player is not a failure.
                if then_play {
                    if let Some(reason) = failure {
                        lock(&ctl.releases).auto_failed = Some(reason);
                    }
                }
                ctl.toast(message);
                // The game starts BEFORE the job ends and the idle state is pushed: until then the window
                // still shows Cancel, so no Play click can start a second game (audit controller-8). A
                // panic here must not skip `end_job`.
                if played {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ctl.play_checked(false)
                    }));
                }
                ctl.end_job();
                ctl.push_state();
            });
        if started.is_err() {
            self.end_job();
            self.toast(texts::proton_failed(texts::DOWNLOAD_NOT_STARTED));
            self.push_state();
        }
    }

    /// `setAppMenu` (SPEC-B 6.5).
    pub(super) fn set_app_menu(&self, enabled: bool) {
        let result = self.save_with(|c| c.app_menu = enabled).and_then(|()| {
            let look = self.cfg_snapshot().look();
            (self.opts.app_menu_sync)(enabled, look)
        });
        self.toast(match result {
            Ok(()) if enabled => texts::APP_MENU_IN.to_string(),
            Ok(()) => texts::APP_MENU_OUT.to_string(),
            Err(e) => texts::app_menu_failed(&e),
        });
        self.push_state();
    }

    /// The look changed: the desktop entry's icon follows it (errors ignored, as in the C#).
    pub(super) fn look_changed(&self) {
        let cfg = self.cfg_snapshot();
        let _ = (self.opts.app_menu_sync)(cfg.app_menu, cfg.look());
    }

    /// Window start: the entry exists (hidden unless the app menu is on) so the taskbar finds the icon.
    pub(super) fn ensure_desktop_entry(&self) {
        let cfg = self.cfg_snapshot();
        if let Err(e) = (self.opts.app_menu_sync)(cfg.app_menu, cfg.look()) {
            eprintln!("Desktop entry not written: {e}");
        }
    }
}
