//! The Install command (SPEC-B 4.4, SPEC-A 8.1-8.3): checks in the C# order, dialogs through the window,
//! then the background job. Runs on the command thread until the job is launched, so dialogs hold the
//! queue (only `Close`, `HostReply` and `CancelInstall` skip it); once the job thread runs, the queue serves
//! `CancelInstall` again.

use super::{space, texts, Ctl};
use crate::model::ProgressMsg;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wslauncher_core::client::same_filesystem;
use wslauncher_core::config::LauncherConfig;
use wslauncher_core::install::{install, install_incomplete, probe_install_folder};
use wslauncher_core::mirror::http::{http_cache_dir, HttpMirrorSource};
use wslauncher_core::mirror::local::LocalMirrorSource;
use wslauncher_core::mirror::state::mirror_state;
use wslauncher_core::mirror::MirrorSource;
use wslauncher_core::text::{format_gb, mirror_cache_id, source_name, CDN_BASE_URL};
use wslauncher_core::{Error, Progress};

impl Ctl {
    /// The http(s) address Install downloads from, or `None` for the local mirror (`MirrorUrl`, with the
    /// CDN address taken from the options so tests can aim it at a stand-in).
    fn install_url(&self, cfg: &LauncherConfig) -> Option<String> {
        match cfg.mirror_url() {
            Some(u) if u == CDN_BASE_URL => Some(self.opts.cdn_url.clone()),
            other => other,
        }
    }

    /// `SourceName` (SPEC-A 8.3).
    fn source_label(&self, url: &str) -> String {
        if url == self.opts.cdn_url || url == CDN_BASE_URL {
            texts::CDN_AS_SOURCE.to_string()
        } else {
            source_name(url)
        }
    }

    /// The cache folder of a web source: one per address, beside the launcher (SPEC-A 8.4).
    fn cache_dir_for(&self, url: &str) -> std::path::PathBuf {
        debug_assert_eq!(
            http_cache_dir(self.opts.portable.root(), url)
                .file_name()
                .and_then(|n| n.to_str()),
            Some(format!("mirror-{}", mirror_cache_id(url)).as_str())
        );
        http_cache_dir(self.opts.portable.root(), url)
    }

    /// `StartInstall`. Every early `return Ok(())` is a "toast and stop" of the C#.
    pub(super) fn start_install(self: &Arc<Self>) -> Result<(), String> {
        if self.is_busy() {
            return Ok(());
        }
        let cfg = self.cfg_snapshot();
        let url = self.install_url(&cfg);
        let local = url.is_none();

        // 2. The source must be usable.
        if let Some(problem) = cfg.source_problem() {
            self.toast(texts::source_problem(&problem));
            return Ok(());
        }
        // 3. A local mirror must be a mirror.
        let mirror_root = cfg.mirror_root().unwrap_or("").to_string();
        // The local source is opened here, before any folder is asked for: a mirror that cannot be read is
        // said at once, and its layouts give the space the install needs (audit install-5).
        let mut local_source: Option<Arc<LocalMirrorSource>> = None;
        if local {
            let (ready, note) = mirror_state(&mirror_root);
            if !ready {
                self.toast(if mirror_root.trim().is_empty() {
                    texts::NO_MIRROR_SET.to_string()
                } else {
                    texts::mirror_cannot_be_used(&mirror_root, &note)
                });
                return Ok(());
            }
            match LocalMirrorSource::open(&mirror_root) {
                Ok(m) => local_source = Some(Arc::new(m)),
                Err(e) => {
                    self.toast(texts::mirror_could_not_open(&mirror_root, &e.to_string()));
                    return Ok(());
                }
            }
        }

        // 4. Ask the server first: the size shown and the space check need its file list.
        let mut http: Option<Arc<HttpMirrorSource>> = None;
        let (mut total, mut remaining) = (0u64, 0u64);
        let mut manifest_warnings: Vec<String> = Vec::new();
        if let Some(url) = &url {
            // The file list can take a while to arrive, and nothing else is on screen yet.
            self.toast(texts::CHECKING_SOURCE);
            let opened = HttpMirrorSource::with_options(
                url,
                self.cache_dir_for(url),
                self.opts.http.clone(),
            )
            .and_then(|src| {
                let sizes = src.load_manifest_with(&self.exit)?;
                Ok((src, sizes))
            });
            match opened {
                Ok((src, sizes)) => {
                    // A manifest whose sizes no mirror could have is refused before anything else is asked.
                    if let Some(problem) = space::absurd_total_problem(sizes.0) {
                        self.toast(problem);
                        return Ok(());
                    }
                    manifest_warnings = src.warnings();
                    http = Some(Arc::new(src));
                    (total, remaining) = sizes;
                }
                Err(e) => {
                    self.toast(texts::could_not_reach(
                        &self.source_label(url),
                        &e.to_string(),
                    ));
                    return Ok(());
                }
            }
        }

        // 5. Which folder.
        let Some(dir) = self.pick_folder(
            texts::PICK_INSTALL_TITLE,
            cfg.game_directory().unwrap_or(""),
        ) else {
            return Ok(());
        };

        // 5b. A folder that is, holds or lies inside the mirror or the download cache, a link in it, or a
        //     FAT drive (and a download cache on one) is refused now, not after the download (audit
        //     install-2, fs-kinds-2). The same questions are asked again by the write test before the confirm.
        let cache_dir: Option<PathBuf> = url.as_deref().map(|u| self.cache_dir_for(u));
        let mirror_path = (!mirror_root.trim().is_empty()).then(|| Path::new(&mirror_root));
        if let Some(problem) = space::install_folder_problem(
            &self.opts.folder_checks,
            Path::new(&dir),
            mirror_path,
            cache_dir.as_deref(),
            texts::CACHE_ON_FAT_HINT,
        ) {
            self.toast(problem);
            return Ok(());
        }

        // 6. A folder that already holds a client is refused, unless an earlier install there was never
        //    finished (it carries the marker): that one is installed over (audit #2).
        let unfinished = install_incomplete(Path::new(&dir));
        //    The answer is remembered, and when the folder is the saved one the window is told, so a client
        //    that was copied in while the window was open shows PLAY instead of staying on Install.
        if self.refresh_client(&dir).is_some() && !unfinished {
            if cfg.game_directory() == Some(dir.as_str()) {
                self.push_state();
            }
            self.toast(texts::already_contains_client(&dir));
            return Ok(());
        }
        // 6b. "An empty folder is expected" is enforced: a folder that holds files, the launcher's own data
        //     folder and anything around or inside it are refused (audit player-docs-accuracy-4).
        if let Some(problem) = space::install_folder_content_problem(
            Path::new(&dir),
            self.opts.portable.root(),
            unfinished,
        ) {
            self.toast(problem);
            return Ok(());
        }

        // 7. Free space, with the "same file system" meaning of SameDrive (SPEC-B 0 item 3).
        let install_bytes = match &local_source {
            Some(m) => space::local_install_bytes(m.as_ref()),
            None => space::WEB_INSTALL_BYTES,
        };
        let free = (self.opts.free_space)(Path::new(&dir));
        let same_drive = http
            .as_ref()
            .is_some_and(|h| same_filesystem(Path::new(&dir), h.cache_dir()));
        let need_here = space::need_here(install_bytes, remaining, same_drive);
        if free > 0 && free < need_here {
            self.toast(texts::only_free_here(
                &format_gb(free),
                &format_gb(need_here),
            ));
            return Ok(());
        }
        if let Some(h) = http.as_ref().filter(|_| !same_drive) {
            let cache_free = (self.opts.free_space)(h.cache_dir());
            if cache_free > 0 && cache_free < remaining {
                self.toast(texts::only_free_cache(
                    &format_gb(cache_free),
                    &format_gb(remaining),
                ));
                return Ok(());
            }
        }

        // 7b. Can the folder be written? Found now, not after the download (audit failure-paths-4). The probe
        //     removes what it made, so a player who then declines is left with nothing new.
        if let Err(e) = probe_install_folder(Path::new(&dir)) {
            self.toast(e.to_string());
            return Ok(());
        }

        // 8. Confirm, with what the manifest warned about (audit install-3).
        let from = match &url {
            None => texts::confirm_from_local(&mirror_root, &format_gb(install_bytes)),
            Some(u) if remaining > 0 => texts::confirm_from_web(
                &format_gb(remaining),
                &format_gb(total),
                &self.source_label(u),
            ),
            Some(u) => texts::confirm_from_web_cached(&self.source_label(u)),
        };
        let confirm_body = format!(
            "{}{}",
            texts::confirm_text(&dir, &from),
            texts::confirm_warnings(&manifest_warnings)
        );
        if !self.confirm(texts::CONFIRM_TITLE, &confirm_body) {
            return Ok(());
        }

        // 9. The folder is saved at confirm time, before the install succeeds (SPEC-B 4.4 step 9).
        // The state pushed below must describe this folder, so it is searched first (outside every lock).
        self.refresh_client(&dir);
        let saved = self.save_with(|c| c.game_directory = Some(dir.clone()));
        // Host and language as they are at this moment.
        let after = self.cfg_snapshot();
        let (host, language) = (after.play_host().to_string(), after.language().to_string());

        // 10. The source object.
        let mirror: Arc<dyn MirrorSource> = match (&http, &local_source) {
            (Some(h), _) => h.clone(),
            (None, Some(m)) => m.clone(),
            // `local` implies a source, and a web install has `http`; the saved folder is still shown.
            (None, None) => {
                self.push_state();
                return saved;
            }
        };

        // 11. Busy, with a token Cancel and Close can reach.
        let Some(token) = self.begin_job() else {
            // A Proton download slipped in while the dialogs were open. The folder is saved already, so the
            // window is told (audit controller-4).
            self.push_state();
            return saved;
        };
        self.push_state();

        // 12. The job. Not awaited: the queue keeps serving Cancel and the settings meanwhile.
        let ctl = self.clone();
        let job = std::thread::Builder::new()
            .name("wsl-install".into())
            .spawn(move || {
                // A panic in the install must not skip `end_job`, or the launcher would stay on Cancel
                // for good: catch it, say so, and let the tail below always run.
                let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let report = |p: Progress| {
                        ctl.emit(crate::model::Event::Progress(ProgressMsg {
                            phase: p.phase.as_str().to_string(),
                            percent: p.percent,
                            label: p.label,
                        }))
                    };
                    let outcome = install(&*mirror, &dir, &host, &language, &report, &token);
                    let (ok, message) = match outcome {
                        Ok(r) => (r.ok, r.message),
                        Err(e) => (false, e.to_string()),
                    };
                    // A failure starts with "Install failed:"; a cancel keeps its own short text (audit net-5).
                    let message = if ok || message == Error::Cancelled.to_string() {
                        message
                    } else {
                        texts::install_failed(&message)
                    };
                    // A finished install no longer needs the big pack; a failed or cancelled one keeps it to resume.
                    let mut extra = String::new();
                    if ok {
                        if let Some(h) = &http {
                            match h.delete_pack() {
                                Ok(()) => extra = texts::PACK_REMOVED_SUFFIX.to_string(),
                                Err(e) => extra = texts::pack_not_removed(&e.to_string()),
                            }
                        }
                    }
                    (ok, format!("{message}{extra}"))
                }));
                let (ok, text) =
                    work.unwrap_or_else(|_| (false, texts::INSTALL_INTERNAL_ERROR.to_string()));
                drop(mirror);
                drop(http);
                // A better client may exist now (or the install failed): search again before the state is
                // pushed, outside every lock.
                ctl.refresh_client(&dir);
                ctl.toast(text);
                // The downloads of other sources are of no use to the install that just worked: offer to
                // remove them (audit failure-paths-10). The busy flag is still held, so no new install can
                // start on a cache while the question is open; a panic in here must not skip `end_job`.
                if ok {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        ctl.offer_to_clear_other_caches(cache_dir.as_deref())
                    }));
                }
                ctl.end_job();
                ctl.push_state();
            });
        if let Err(e) = job {
            self.end_job();
            self.push_state();
            return Err(texts::install_not_started(&e.to_string()));
        }
        saved
    }
}
