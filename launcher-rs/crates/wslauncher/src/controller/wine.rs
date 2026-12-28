//! macOS only: Play needs Wine, and fetches it the first time (the Linux build does the same with Proton).

use super::{texts, Ctl};
use std::path::Path;
use std::sync::Arc;
use wslauncher_core::CancelToken;

/// The Wine functions the controller needs. Real: `platform::macos::wine`; tests replace it.
pub trait WineOps: Send + Sync {
    fn is_ready(&self, data_root: &Path) -> bool;
    /// Download and set up; `progress(percent, label)`.
    fn install(
        &self,
        data_root: &Path,
        progress: &dyn Fn(f64, &str),
        cancel: &CancelToken,
    ) -> Result<(), String>;
}

pub struct RealWine;

impl WineOps for RealWine {
    fn is_ready(&self, data_root: &Path) -> bool {
        crate::platform::macos::wine::is_ready(data_root)
    }
    fn install(
        &self,
        data_root: &Path,
        progress: &dyn Fn(f64, &str),
        cancel: &CancelToken,
    ) -> Result<(), String> {
        crate::platform::macos::wine::install(data_root, progress, cancel)
    }
}

impl Ctl {
    /// True when Play may go on. False means "handled": the setup was started (it plays when it is done), or a
    /// toast said why not.
    pub(super) fn wine_for_play(self: &Arc<Self>, allow_download: bool) -> bool {
        if self.opts.wine.is_ready(self.opts.portable.root()) {
            return true;
        }
        if allow_download {
            self.start_wine_setup();
        } else {
            self.toast(texts::WINE_STILL_MISSING);
        }
        false
    }

    /// Shares the busy flag and the cancel token with installs, so the window shows progress and Cancel.
    fn start_wine_setup(self: &Arc<Self>) {
        let Some(token) = self.begin_job() else {
            return; // busy: silently ignored
        };
        self.push_state();
        self.progress("wine", 0.0, texts::GETTING_WINE);
        let ctl = self.clone();
        let started = std::thread::Builder::new()
            .name("wsl-wine".into())
            .spawn(move || {
                // A panic must not skip `end_job`, or the launcher would stay on Cancel for good.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ctl.opts.wine.install(
                        ctl.opts.portable.root(),
                        &|percent, label| ctl.progress("wine", percent, label),
                        &token,
                    )
                }))
                .unwrap_or_else(|_| Err(texts::WINE_INTERNAL_ERROR.to_string()));
                match result {
                    // The game starts before the job ends: until then the window shows Cancel, so no Play
                    // click can start a second game.
                    Ok(()) if !token.is_cancelled() => {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            ctl.play_checked(false)
                        }));
                    }
                    _ if token.is_cancelled() => ctl.toast(texts::WINE_CANCELLED),
                    Ok(()) => {}
                    Err(e) => ctl.toast(texts::wine_failed(&e)),
                }
                ctl.end_job();
                ctl.push_state();
            });
        if started.is_err() {
            self.end_job();
            self.toast(texts::wine_failed(texts::WINE_INTERNAL_ERROR));
            self.push_state();
        }
    }
}
