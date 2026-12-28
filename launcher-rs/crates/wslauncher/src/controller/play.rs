//! Play (SPEC-B 3.1, 3.5.1): the preconditions and the toasts. Starting the process is the platform's
//! job (`ControllerOptions::play`).

use super::{texts, Ctl};
use crate::platform::PlayRequest;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use wslauncher_core::install::install_incomplete;

impl Ctl {
    /// `Play()`.
    pub(super) fn play(self: &Arc<Self>) {
        self.play_checked(true);
    }

    /// `allow_download` is false for the second pass after a Proton download that Play itself asked for,
    /// so a Proton that still cannot be found does not start download after download.
    pub(super) fn play_checked(self: &Arc<Self>, allow_download: bool) {
        if self.exit.is_cancelled() {
            return; // the window is closing: start nothing
        }
        let cfg = self.cfg_snapshot();
        // Play looks again (the client may have been added or removed since the folder was picked) and
        // keeps the answer for the state; the search runs here, not under any lock. The window is told
        // only when the answer changed what it shows.
        let dir = cfg.game_directory().unwrap_or("").to_string();
        let found = self.refresh_client(&dir);
        let unfinished = !dir.trim().is_empty() && install_incomplete(Path::new(&dir));
        if self.shown_installed.load(Ordering::SeqCst) != (found.is_some() && !unfinished) {
            self.push_state();
        }
        if unfinished {
            self.toast(texts::INSTALL_NOT_FINISHED_PLAY);
            return;
        }
        let Some(client) = found else {
            self.toast(texts::NO_CLIENT_FOUND);
            return;
        };

        #[cfg(target_os = "linux")]
        let Some(proton) = self.proton_for_play(&cfg, allow_download) else {
            return;
        };
        #[cfg(target_os = "macos")]
        if !self.wine_for_play(allow_download) {
            return;
        }
        #[cfg(windows)]
        let _ = allow_download;

        let prefix = cfg.proton_prefix().trim();
        let request = PlayRequest {
            client,
            host: cfg.play_host().to_string(),
            language: cfg.language().to_string(),
            data_root: self.opts.portable.root().to_path_buf(),
            #[cfg(target_os = "linux")]
            proton_dir: proton.path.clone(),
            #[cfg(not(target_os = "linux"))]
            proton_dir: String::new(),
            proton_prefix: if cfg!(target_os = "linux") {
                prefix.to_string()
            } else {
                String::new()
            },
        };

        // Close takes the same gate to stop the games, so either this game is started (and recorded)
        // before they are stopped, or `exit` is seen here and nothing starts.
        let started = {
            let _gate = super::lock(&self.play_gate);
            if self.exit.is_cancelled() {
                return;
            }
            (self.opts.play)(&request)
        };
        match started {
            Ok(()) => {
                #[cfg(target_os = "linux")]
                self.toast(texts::launching_proton(
                    &proton_folder_name(&proton.path),
                    &request.host,
                ));
                #[cfg(not(target_os = "linux"))]
                self.toast(texts::launching_windows(&request.host));
            }
            // The platform's own text (for example `Could not launch the client: ...`).
            Err(message) => self.toast(message),
        }
    }
}

/// The last component of a Proton folder path (`Path.GetFileName`).
#[cfg(target_os = "linux")]
pub(super) fn proton_folder_name(path: &str) -> String {
    std::path::Path::new(path.trim_end_matches('/'))
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}
