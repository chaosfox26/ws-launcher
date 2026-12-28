//! Controller tests: the real controller is driven through its channels like the window would, with a
//! temp data folder, a recording `play` function, a fake Proton, and a synthetic mirror (local, or served
//! by the in-process stand-in server of wslauncher-core). Nothing is started, nothing leaves 127.0.0.1.

#[path = "../../../wslauncher-core/tests/support/mod.rs"]
#[allow(clippy::duplicate_mod)] // the same stand-in server is also included by cli/install tests
mod support;

use super::*;
use crate::model::HostResult;
#[cfg(target_os = "linux")]
use crate::model::ProtonOption;
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::RecvTimeoutError;
use support::StandIn;
use wslauncher_core::mirror::local::testutil::{build_mirror, MirrorOptions, SyntheticMirror};
use wslauncher_core::text::{format_gb, mirror_cache_id, CDN_HOST};

const WAIT: Duration = Duration::from_secs(40);
/// A port nobody listens on: the CDN probe of a test run is refused at once, never goes to the internet.
const DEAD_CDN: &str = "http://127.0.0.1:1/";

// ---- fakes ----------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
use crate::model::ProtonRelease;

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq)]
enum Download {
    Instant,
    /// Waits until the job is cancelled (so a test can observe the busy state and cancel it).
    UntilCancelled,
    Fails,
    /// The download code itself blows up (a bug): the job thread panics.
    Panics,
    /// Waits for `FakeProton::release`, ignoring the cancel token, then succeeds (a download that was
    /// already done when the window closed).
    UntilReleased,
}

#[cfg(target_os = "linux")]
struct FakeProton {
    root: tempfile::TempDir,
    installed: Mutex<Vec<ProtonOption>>,
    releases: Mutex<Result<Vec<ProtonRelease>, String>>,
    list_calls: AtomicUsize,
    download_calls: AtomicUsize,
    find_calls: AtomicUsize,
    mode: Mutex<Download>,
    /// Lets a `Download::UntilReleased` download return.
    release: std::sync::atomic::AtomicBool,
    /// What `list_releases` does.
    list_mode: Mutex<ListMode>,
    /// Lets a `ListMode::BlocksIgnoringCancel` listing return.
    list_release: std::sync::atomic::AtomicBool,
    /// What the platform says about the drive under the data folder (audit #9).
    notice: Mutex<Option<String>>,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq)]
enum ListMode {
    Normal,
    /// The listing code blows up (a bug): the listing thread must survive it.
    Panics,
    /// Waits for `FakeProton::list_release` and ignores the cancel token, like one HTTP request that
    /// cannot be interrupted.
    BlocksIgnoringCancel,
}

#[cfg(target_os = "linux")]
impl FakeProton {
    fn new(with_one_installed: bool) -> Arc<FakeProton> {
        let fake = Arc::new(FakeProton {
            root: tempfile::tempdir().unwrap(),
            installed: Mutex::new(Vec::new()),
            releases: Mutex::new(Ok(vec![
                ProtonRelease {
                    tag: "GE-Proton-T2".into(),
                    mb: 400,
                },
                ProtonRelease {
                    tag: "GE-Proton-T1".into(),
                    mb: 300,
                },
            ])),
            list_calls: AtomicUsize::new(0),
            download_calls: AtomicUsize::new(0),
            find_calls: AtomicUsize::new(0),
            mode: Mutex::new(Download::Instant),
            release: std::sync::atomic::AtomicBool::new(false),
            list_mode: Mutex::new(ListMode::Normal),
            list_release: std::sync::atomic::AtomicBool::new(false),
            notice: Mutex::new(None),
        });
        if with_one_installed {
            fake.install("GE-Proton-Fake");
        }
        fake
    }

    fn install(&self, name: &str) -> PathBuf {
        let dir = self.root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("proton"), b"#!/bin/sh\n").unwrap();
        lock(&self.installed).push(ProtonOption {
            path: dir.to_string_lossy().into_owned(),
            label: name.to_string(),
        });
        dir
    }
}

#[cfg(target_os = "linux")]
impl ProtonOps for FakeProton {
    fn find(&self, _data_root: &Path) -> Vec<ProtonOption> {
        // Counted before the lock is taken, so a test that holds the lock can see the caller arrive.
        self.find_calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.installed).clone()
    }
    fn resolve(&self, saved: &str, options: &[ProtonOption]) -> Option<ProtonOption> {
        if saved.trim().is_empty() {
            options.first().cloned()
        } else {
            options.iter().find(|o| o.path == saved).cloned()
        }
    }
    fn list_releases(
        &self,
        _installed: &[ProtonOption],
        _cancel: &CancelToken,
    ) -> Result<Vec<ProtonRelease>, String> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        let mode = *lock(&self.list_mode);
        match mode {
            ListMode::Normal => {}
            ListMode::Panics => panic!("stand-in listing bug"),
            ListMode::BlocksIgnoringCancel => {
                let end = std::time::Instant::now() + Duration::from_secs(30);
                while !self.list_release.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        lock(&self.releases).clone()
    }
    fn storage_notice(&self, _data_root: &Path) -> Option<String> {
        lock(&self.notice).clone()
    }
    fn download(
        &self,
        tag: &str,
        _data_root: &Path,
        progress: &dyn Fn(f64, &str),
        cancel: &CancelToken,
    ) -> Result<PathBuf, String> {
        self.download_calls.fetch_add(1, Ordering::SeqCst);
        let mode = *lock(&self.mode);
        match mode {
            Download::Fails => Err(format!("the server said no for {CDN_HOST}")),
            Download::Panics => panic!("stand-in download bug"),
            Download::UntilReleased => {
                let end = std::time::Instant::now() + Duration::from_secs(30);
                while !self.release.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                progress(100.0, "ready");
                Ok(self.install(tag))
            }
            Download::UntilCancelled => {
                let end = std::time::Instant::now() + Duration::from_secs(30);
                while !cancel.is_cancelled() && std::time::Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err("stopped".to_string())
            }
            Download::Instant => {
                progress(50.0, "Downloading half");
                let dir = self.install(tag);
                progress(100.0, "ready");
                Ok(dir)
            }
        }
    }
}

// ---- the harness: the test plays the window ---------------------------------------------------------------

struct H {
    link: UiLink,
    /// Everything received so far, in order.
    log: Vec<Event>,
    /// Answers for the next dialogs, in order.
    script: VecDeque<HostResult>,
    /// Every dialog request that arrived.
    requests: Vec<HostRequest>,
    exe: tempfile::TempDir,
    plays: Arc<Mutex<Vec<PlayRequest>>>,
    play_result: Arc<Mutex<Result<(), String>>>,
    wakes: Arc<AtomicUsize>,
    #[cfg(target_os = "linux")]
    proton: Arc<FakeProton>,
    #[cfg(target_os = "linux")]
    syncs: Arc<Mutex<Vec<(bool, String)>>>,
    #[cfg(target_os = "linux")]
    sync_result: Arc<Mutex<Result<(), String>>>,
}

impl H {
    fn new() -> H {
        Self::build(None, false, |_| {})
    }

    fn with_config(json: &str) -> H {
        Self::build(Some(json), false, |_| {})
    }

    fn tweaked(tweak: impl FnOnce(&mut ControllerOptions)) -> H {
        Self::build(None, false, tweak)
    }

    /// `config`: text of a `config.json` to place before the controller starts. `unwritable`: the exe
    /// folder cannot hold a `data` folder, so the per-user fallback is used.
    fn build(
        config: Option<&str>,
        unwritable: bool,
        tweak: impl FnOnce(&mut ControllerOptions),
    ) -> H {
        let exe = tempfile::tempdir().unwrap();
        let fallback = exe.path().join("fallback").join("WSLauncher");
        if unwritable {
            std::fs::write(exe.path().join("data"), b"x").unwrap();
        } else if let Some(c) = config {
            std::fs::create_dir_all(exe.path().join("data")).unwrap();
            std::fs::write(exe.path().join("data").join("config.json"), c).unwrap();
        }
        if unwritable {
            if let Some(c) = config {
                std::fs::create_dir_all(&fallback).unwrap();
                std::fs::write(fallback.join("config.json"), c).unwrap();
            }
        }
        let portable = Portable::with_exe_dir(exe.path(), &fallback);
        assert_eq!(portable.is_portable(), !unwritable);

        let plays: Arc<Mutex<Vec<PlayRequest>>> = Arc::default();
        let play_result: Arc<Mutex<Result<(), String>>> = Arc::new(Mutex::new(Ok(())));
        let wakes = Arc::new(AtomicUsize::new(0));

        let mut opts = ControllerOptions::with_portable(portable, None);
        let (p, r) = (plays.clone(), play_result.clone());
        opts.play = Arc::new(move |req: &PlayRequest| {
            lock(&p).push(req.clone());
            lock(&r).clone()
        });
        opts.stop_games = Arc::new(|| {}); // never touch real processes from a test
        opts.open_url = Arc::new(|_| Ok(())); // never open a real browser from a test
        opts.cdn_url = DEAD_CDN.to_string();
        opts.free_space = Arc::new(|_| 0); // unknown: the space check is skipped unless a test sets it
        opts.probe_timeout = Duration::from_secs(5);
        opts.http.no_proxy = true;
        opts.http.sleeper = Arc::new(|_, _| {});
        opts.http.connect_timeout = Duration::from_secs(5);
        opts.http.read_timeout = Duration::from_secs(10);
        opts.http.manifest_timeout = Duration::from_secs(10);

        #[cfg(target_os = "linux")]
        let proton = FakeProton::new(true);
        #[cfg(target_os = "linux")]
        let syncs: Arc<Mutex<Vec<(bool, String)>>> = Arc::default();
        #[cfg(target_os = "linux")]
        let sync_result: Arc<Mutex<Result<(), String>>> = Arc::new(Mutex::new(Ok(())));
        #[cfg(target_os = "linux")]
        {
            opts.proton = proton.clone();
            let (s, r) = (syncs.clone(), sync_result.clone());
            opts.app_menu_sync = Arc::new(move |on, look| {
                lock(&s).push((on, look.to_string()));
                lock(&r).clone()
            });
        }
        #[cfg(target_os = "macos")]
        {
            opts.wine = Arc::new(FakeWine::new(true, Ok(())));
        }
        tweak(&mut opts);

        let w = wakes.clone();
        let link = start_with(
            opts,
            Arc::new(move || {
                w.fetch_add(1, Ordering::SeqCst);
            }),
        );
        H {
            link,
            log: Vec::new(),
            script: VecDeque::new(),
            requests: Vec::new(),
            exe,
            plays,
            play_result,
            wakes,
            #[cfg(target_os = "linux")]
            proton,
            #[cfg(target_os = "linux")]
            syncs,
            #[cfg(target_os = "linux")]
            sync_result,
        }
    }

    fn data(&self) -> PathBuf {
        self.exe.path().join("data")
    }

    /// The saved source mode, or the default when nothing was saved yet (no `config.json`).
    fn config_source_mode_or_default(&self) -> String {
        match std::fs::read_to_string(self.data().join("config.json")) {
            Ok(text) => LauncherConfig::from_json(&text, self.exe.path())
                .unwrap()
                .unwrap()
                .source_mode()
                .to_string(),
            Err(_) => "cdn".to_string(),
        }
    }

    fn config(&self) -> LauncherConfig {
        let text = std::fs::read_to_string(self.data().join("config.json"))
            .expect("config.json was written");
        LauncherConfig::from_json(&text, self.exe.path())
            .unwrap()
            .unwrap()
    }

    fn send(&self, c: Command) {
        self.link.cmd_tx.send(c).unwrap();
    }

    fn answer(&mut self, results: impl IntoIterator<Item = HostResult>) {
        self.script.extend(results);
    }

    /// The next event; dialogs are answered from the script on the way.
    fn next(&mut self) -> Event {
        let ev = match self.link.evt_rx.recv_timeout(WAIT) {
            Ok(ev) => ev,
            Err(e) => panic!(
                "no event within {WAIT:?} ({e:?}); log so far: {:#?}",
                self.log
            ),
        };
        if let Event::Host(req) = &ev {
            self.requests.push(req.clone());
            let result = self
                .script
                .pop_front()
                .unwrap_or_else(|| panic!("a dialog nobody scripted: {req:?}"));
            self.send(Command::HostReply(HostReply {
                id: req.id.clone(),
                result,
            }));
        }
        self.log.push(ev.clone());
        ev
    }

    /// Events up to and including the first one `stop` accepts.
    fn until(&mut self, mut stop: impl FnMut(&Event) -> bool) -> Vec<Event> {
        let mut got = Vec::new();
        loop {
            let ev = self.next();
            let done = stop(&ev);
            got.push(ev);
            if done {
                return got;
            }
        }
    }

    fn toast(&mut self) -> String {
        match self.until(|e| matches!(e, Event::Toast(_))).pop() {
            Some(Event::Toast(t)) => t,
            _ => unreachable!(),
        }
    }

    fn state(&mut self) -> State {
        match self.until(|e| matches!(e, Event::State(_))).pop() {
            Some(Event::State(s)) => *s,
            _ => unreachable!(),
        }
    }

    fn state_where(&mut self, mut pred: impl FnMut(&State) -> bool) -> State {
        match self
            .until(|e| matches!(e, Event::State(s) if pred(s)))
            .pop()
        {
            Some(Event::State(s)) => *s,
            _ => unreachable!(),
        }
    }

    /// Everything queued before this point has been handled: `setHost` with the saved value pushes a
    /// state and does nothing else. Returns the events received on the way (the state is the last).
    fn barrier(&mut self) -> Vec<Event> {
        self.send(Command::SetHost("bezgelor.com".into()));
        self.until(|e| matches!(e, Event::State(_)))
    }

    /// The window went away: the controller must finish all its threads, which closes the event channel.
    fn expect_shutdown(&mut self) {
        let end = std::time::Instant::now() + WAIT;
        loop {
            match self.link.evt_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(ev) => self.log.push(ev),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    assert!(
                        std::time::Instant::now() < end,
                        "the controller did not shut down; log: {:#?}",
                        self.log
                    )
                }
            }
        }
    }
}

/// The end of every test: the temporary folders must outlive every thread that writes into them.
///
/// Without this the controller's threads were still running when the test ended and its folders were
/// removed, and a thread that saved a setting or created a folder after the removal brought the folder
/// back (a `data` or `fallback` folder under /tmp that nothing cleaned up), or the removal failed half way
/// through. A stand-in that was blocked on purpose (a listing, a download) also kept the stand-in Proton
/// folder alive past the end of the test process.
impl Drop for H {
    fn drop(&mut self) {
        // Let a stand-in that was held on purpose go, so its thread can end.
        #[cfg(target_os = "linux")]
        {
            self.proton.release.store(true, Ordering::SeqCst);
            self.proton.list_release.store(true, Ordering::SeqCst);
        }
        // The window is gone: the controller ends all its threads, which closes the event channel.
        // (When the test already did this, the send fails and nothing else happens.)
        let _ = self.link.cmd_tx.send(Command::Close);
        let end = std::time::Instant::now() + DROP_WAIT;
        loop {
            match self.link.evt_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if std::time::Instant::now() >= end {
                        break;
                    }
                }
            }
        }
        // A stand-in thread that outlives the controller (a listing nobody waits for) holds the Proton
        // stand-in; its folder is removed when the last holder lets go.
        #[cfg(target_os = "linux")]
        while Arc::strong_count(&self.proton) > 1 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// How long the end of a test waits for the controller's threads (a failed wait leaves the folder, it does
/// not fail the test).
const DROP_WAIT: Duration = Duration::from_secs(10);

/// Regression for the folders left in the system temp folder: the tests that left one before the end of
/// every test waited for the controller (see `impl Drop for H`) are run again, each in a child process
/// with its own empty temp folder, and that folder must be empty afterwards. A child process is used so
/// that nothing else the other tests do can end up in the folder, and so that the process really ends
/// (a thread that was still running when the process ended is what used to leave the folder behind).
#[test]
fn controller_tests_leave_no_temporary_folder_behind() {
    // Not under the parent's own filter by accident: the child runs one test by its exact name.
    let exe = std::env::current_exe().unwrap();
    let names = [
        "controller::tests::a_usable_saved_server_gives_no_startup_note",
        "controller::tests::install_from_a_missing_or_unset_mirror_says_why",
        "controller::tests::setters_persist_to_config_json_and_push_state_only_where_the_spec_says",
        #[cfg(target_os = "linux")]
        "controller::tests::linux::a_listing_that_is_still_waiting_for_the_network_does_not_hold_up_exit",
        #[cfg(target_os = "linux")]
        "controller::tests::linux::cancel_during_getting_proton_does_not_wait_for_a_listing_that_cannot_be_interrupted",
    ];
    for round in 0..3 {
        for name in names {
            let scratch = tempfile::tempdir().unwrap();
            let run = std::process::Command::new(&exe)
                .args(["--exact", name, "--test-threads=1"])
                .env("TMPDIR", scratch.path())
                .stderr(std::process::Stdio::null())
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(
                run.status.success(),
                "{name} failed in its own process: {said}"
            );
            // `--exact` with a name that matches nothing also exits 0: the test must really have run.
            assert!(
                said.contains("1 passed"),
                "{name} did not run in its own process: {said}"
            );
            let left: Vec<_> = std::fs::read_dir(scratch.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert!(
                left.is_empty(),
                "{name} (round {round}) left {left:?} in the temp folder"
            );
        }
    }
}

fn toasts(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| {
            if let Event::Toast(t) = e {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect()
}

fn progress_events(events: &[Event]) -> Vec<&ProgressMsg> {
    events
        .iter()
        .filter_map(|e| {
            if let Event::Progress(p) = e {
                Some(p)
            } else {
                None
            }
        })
        .collect()
}

fn states(events: &[Event]) -> Vec<&State> {
    events
        .iter()
        .filter_map(|e| {
            if let Event::State(s) = e {
                Some(&**s)
            } else {
                None
            }
        })
        .collect()
}

fn path_of(p: &Path) -> HostResult {
    HostResult::Path(p.to_string_lossy().into_owned())
}

/// A local synthetic mirror in its own temp folder.
fn local_mirror() -> (tempfile::TempDir, SyntheticMirror) {
    let dir = tempfile::tempdir().unwrap();
    let mirror = build_mirror(dir.path(), &MirrorOptions::default()).unwrap();
    (dir, mirror)
}

/// The space a local install of this synthetic mirror needs: its archives plus the allowance for the rest.
fn local_need(mirror: &SyntheticMirror) -> u64 {
    mirror
        .archives
        .iter()
        .map(|a| a.bytes.len() as u64)
        .sum::<u64>()
        + space::LOCAL_EXTRA_BYTES
}

/// The same mirror, served over HTTP by the stand-in (the web source). `padding` bytes of an extra file make
/// a download that takes a moment when the server delays its chunks.
struct Web {
    _dir: tempfile::TempDir,
    mirror: SyntheticMirror,
    server: StandIn,
}

fn web_mirror(padding: usize) -> Web {
    let (dir, mirror) = local_mirror();
    if padding > 0 {
        std::fs::write(
            dir.path().join("padding.bin"),
            support::pseudo_bytes(77, padding),
        )
        .unwrap();
    }
    support::write_manifest_for_dir(dir.path()).unwrap();
    let server = StandIn::start_dir(dir.path(), 0).unwrap();
    Web {
        _dir: dir,
        mirror,
        server,
    }
}

/// Settings of a harness that downloads from `web` as if it were the CDN.
fn cdn_is(web: &Web) -> impl FnOnce(&mut ControllerOptions) {
    let url = web.server.url();
    move |o| o.cdn_url = url
}

fn local_install_config(mirror: &Path) -> String {
    format!(
        r#"{{"SourceMode":"mirror","MirrorRoot":{}}}"#,
        serde_json_string(&mirror.to_string_lossy())
    )
}

fn serde_json_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

// ---- connect, state, settings ----------------------------------------------------------------------------

#[test]
fn connected_pushes_state_then_probes_and_the_probe_pushes_start_and_end() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    h.send(Command::Connected);
    let first = h.state();
    assert_eq!(first.host, "bezgelor.com");
    assert_eq!(first.language, "en");
    assert_eq!(first.look, "nexus");
    assert_eq!(first.source_mode, "cdn");
    assert_eq!(first.cdn_status, "checking");
    assert!(first.cdn_available);
    assert!(!first.installing);
    assert!(!first.client_found);
    assert_eq!(first.source_problem, None);
    assert_eq!(first.mirror_note, "Folder is missing");
    assert!(first.mirror_root.ends_with("mirror"));
    #[cfg(target_os = "linux")]
    {
        assert_eq!(first.app_menu, Some(false));
        assert_eq!(first.proton_options.as_ref().map(Vec::len), Some(1));
        assert_eq!(first.proton_active, "GE-Proton-Fake");
        assert_eq!(first.proton_releases, None);
        assert_eq!(first.proton_releases_note, "");
    }
    let live = h.state_where(|s| s.cdn_status == "live");
    assert!(
        live.cdn_detail.starts_with("build 16042 · "),
        "detail: {}",
        live.cdn_detail
    );
    assert!(live.cdn_detail.ends_with(" GB"));
    // The probe pushed `checking` first and the result last: exactly two pushes after the first.
    let states: Vec<&str> = h
        .log
        .iter()
        .filter_map(|e| {
            if let Event::State(s) = e {
                Some(s.cdn_status.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(states, ["checking", "checking", "live"]);
    // `emit` queues the event first and wakes the window after it, so the counter may lag the third state
    // by one: wait for it (with a deadline) instead of asserting once (audit critic-1).
    wait_until("the window to be woken for all three states", || {
        h.wakes.load(Ordering::SeqCst) >= 3
    });
    // The web server saw the probe and nothing else.
    let paths: Vec<_> = web.server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["manifest.json"]);
    assert_eq!(
        web.server.requests()[0]
            .headers
            .get("cache-control")
            .map(String::as_str),
        Some("no-cache")
    );
}

#[test]
fn an_unreachable_cdn_shows_offline_with_the_reason() {
    let mut h = H::new();
    h.send(Command::Connected);
    let off = h.state_where(|s| s.cdn_status == "offline");
    assert_eq!(off.cdn_detail, "cannot connect");
}

#[test]
fn the_probe_command_respects_the_20_second_reuse_and_the_source_menu_forces_it() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    h.send(Command::ProbeCdn);
    h.state_where(|s| s.cdn_status == "live");
    // A second, non-forced probe within 20 s changes nothing and pushes nothing...
    h.send(Command::ProbeCdn);
    let events = h.barrier();
    assert_eq!(
        states(&events).len(),
        1,
        "only the barrier's own state: {events:?}"
    );
    assert_eq!(web.server.requests_for("manifest.json").len(), 1);
    // ...but switching the source to cdn forces one: state, then checking, then the result.
    h.send(Command::SetSourceMode("cdn".into()));
    h.state_where(|s| {
        s.cdn_status == "live" && web.server.requests_for("manifest.json").len() == 2
    });
    assert_eq!(web.server.requests_for("manifest.json").len(), 2);
}

#[test]
fn not_writable_notice_comes_once_on_the_first_connection() {
    let mut h = H::build(None, true, |_| {});
    h.send(Command::Connected);
    let t = h.toast();
    let root = h.exe.path().join("fallback").join("WSLauncher");
    assert_eq!(
        t,
        format!(
            "This folder is not writable, so settings are stored at {}.",
            root.display()
        )
    );
    h.send(Command::Connected);
    h.send(Command::Connected);
    let events = h.barrier();
    assert!(toasts(&events).is_empty(), "no second notice: {events:?}");
    // The settings really live in the fallback folder.
    assert!(root.join("config.json").is_file());
}

#[test]
fn a_corrupt_config_is_set_aside_and_said_on_the_first_connection() {
    let mut h = H::with_config("{ this is not json");
    h.send(Command::Connected);
    let t = h.toast();
    assert!(
        t.starts_with("The saved settings could not be read ("),
        "{t}"
    );
    assert!(t.contains("config.json.bad"), "{t}");
    assert!(h.data().join("config.json.bad").is_file());
    assert_eq!(h.config().host(), "bezgelor.com");
}

#[test]
fn a_replaced_custom_server_address_is_said_once_on_the_first_connection() {
    // audit config-7: the core replaces an unusable saved address by the default server; the player is told.
    let mut h = H::with_config(r#"{"Host": "my_server.lan", "ServerMode": "custom"}"#);
    h.send(Command::Connected);
    let t = h.toast();
    assert!(t.contains("\"my_server.lan\""), "{t}");
    assert!(t.contains("bezgelor.com"), "{t}");
    assert_eq!(h.config().host(), "bezgelor.com");
    // Said once: later connections and the next start (the file was rewritten) are quiet.
    h.send(Command::Connected);
    h.send(Command::Connected);
    let events = h.barrier();
    assert!(toasts(&events).is_empty(), "no second note: {events:?}");
}

#[test]
fn a_replaced_address_is_shown_escaped_and_cut() {
    // The address is data from a file anyone could have edited: no control character reaches the window,
    // and a very long one is cut.
    let long = format!("a b\\u001b[31m{}", "x".repeat(300));
    let mut h = H::with_config(&format!(r#"{{"Host": "{long}"}}"#));
    h.send(Command::Connected);
    let t = h.toast();
    assert!(t.contains("is not a usable address"), "{t}");
    assert!(!t.contains('\u{1b}'), "{t:?}");
    assert!(
        t.ends_with("Set the server again if you meant another one."),
        "{t}"
    );
    assert!(
        t.chars().count() < 300,
        "cut: {} characters",
        t.chars().count()
    );
}

#[test]
fn a_usable_saved_server_gives_no_startup_note() {
    let mut h = H::with_config(r#"{"Host": "play.example.test"}"#);
    h.send(Command::Connected);
    let events = h.barrier();
    assert!(toasts(&events).is_empty(), "{events:?}");
}

#[test]
fn setters_persist_to_config_json_and_push_state_only_where_the_spec_says() {
    let mut h = H::new();
    // No push for the language and the custom address.
    h.send(Command::SetLanguage("de".into()));
    h.send(Command::SetSourceUrl(
        "  https://mirror.example.test/wildstar/  ".into(),
    ));
    let events = h.barrier();
    assert_eq!(
        states(&events).len(),
        1,
        "only the barrier pushed: {events:?}"
    );
    assert_eq!(h.config().language(), "de");
    assert_eq!(
        h.config().custom_source_url(),
        "https://mirror.example.test/wildstar/"
    );

    // Anything but en/de/fr becomes en (and the old value is gone).
    h.send(Command::SetLanguage("Klingon".into()));
    h.barrier();
    assert_eq!(h.config().language(), "en");

    // Source mode pushes a state, saves it, and `custom` with an address has no problem.
    h.send(Command::SetSourceMode("custom".into()));
    let s = h.state();
    assert_eq!(
        (s.source_mode.as_str(), s.source_problem.clone()),
        ("custom", None)
    );
    assert_eq!(s.custom_source_url, "https://mirror.example.test/wildstar/");
    assert_eq!(h.config().source_mode(), "custom");
    h.send(Command::SetSourceMode(" \"mirror\" ".into()));
    assert_eq!(h.state().source_mode, "mirror");
    assert_eq!(h.config().source_mode(), "mirror");

    // Look: saved, state pushed.
    h.send(Command::SetLook("bezgelor".into()));
    assert_eq!(h.state().look, "bezgelor");
    assert_eq!(h.config().look(), "bezgelor");
    h.send(Command::SetLook("whatever".into()));
    assert_eq!(h.state().look, "nexus");
}

#[test]
fn set_host_normalises_toasts_the_change_and_refuses_bad_input() {
    let mut h = H::new();
    h.send(Command::SetHost("https://Play.Example.com:8443/x/y".into()));
    let events = h.until(|e| matches!(e, Event::State(_)));
    // The toast comes before the state, like the C#.
    assert_eq!(toasts(&events), ["Server set to play.example.com:8443."]);
    assert!(
        matches!(events.last(), Some(Event::State(s)) if s.custom_host == "play.example.com:8443")
    );
    assert_eq!(h.config().host(), "play.example.com:8443");

    // Surrounding spaces alone are not a "change": the C# compares with the trimmed input.
    h.send(Command::SetHost("  game.example.test ".into()));
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert!(toasts(&events).is_empty(), "{events:?}");
    assert_eq!(h.config().host(), "game.example.test");
    // A pasted server-list entry reduces to its host and says so.
    h.send(Command::SetHost(
        r#"{"Hostname":"list.example.test"}"#.into(),
    ));
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert_eq!(toasts(&events), ["Server set to list.example.test."]);
    h.send(Command::SetHost("game.example.test".into()));
    h.state();

    // A bad one: the problem is toasted, the state is re-pushed with the OLD host, nothing is saved.
    h.send(Command::SetHost("bad host!".into()));
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert_eq!(
        toasts(&events),
        ["\"bad host!\" is not a server address (only letters, digits, '.', '-' and ':' are allowed)."]
    );
    assert!(matches!(events.last(), Some(Event::State(s)) if s.custom_host == "game.example.test"));
    assert_eq!(h.config().host(), "game.example.test");
    h.send(Command::SetHost("   ".into()));
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert_eq!(toasts(&events), ["Enter a server address."]);
}

#[test]
fn a_failed_save_is_said_as_a_command_failed_toast_and_the_queue_goes_on() {
    let mut h = H::new();
    h.send(Command::SetLanguage("fr".into()));
    h.barrier();
    // The settings file can no longer be replaced: a folder sits where it should be.
    std::fs::remove_file(h.data().join("config.json")).unwrap();
    std::fs::create_dir(h.data().join("config.json")).unwrap();
    h.send(Command::SetLanguage("de".into()));
    let t = h.toast();
    assert!(t.starts_with("setLanguage failed: "), "{t}");
    // The controller still answers.
    let events = h.barrier();
    assert_eq!(states(&events).len(), 1);
}

#[test]
fn commands_run_in_the_order_they_were_sent() {
    let mut h = H::new();
    for host in ["a.test", "b.test", "c.test", "d.test"] {
        h.send(Command::SetHost(host.into()));
    }
    let hosts: Vec<String> = (0..4).map(|_| h.state().custom_host).collect();
    assert_eq!(hosts, ["a.test", "b.test", "c.test", "d.test"]);
}

// ---- pickers ---------------------------------------------------------------------------------------------

#[test]
fn pick_game_dir_saves_any_folder_and_says_when_there_is_no_client() {
    let mut h = H::new();
    let dir = tempfile::tempdir().unwrap();
    h.answer([path_of(dir.path())]);
    h.send(Command::PickGameDir);
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert_eq!(
        h.requests[0].op,
        HostOp::PickFolder {
            title: "Pick your WildStar folder (an existing install to Play, or an empty folder to Install into)"
                .to_string(),
            start: String::new(), // no game folder yet: nothing to start in
        }
    );
    assert_eq!(
        toasts(&events),
        ["No client here yet — hit Install to put WildStar into this folder."]
    );
    let s = states(&events)[0].clone();
    assert_eq!(
        s.game_directory.as_deref(),
        Some(dir.path().to_str().unwrap())
    );
    assert!(!s.client_found);
    assert_eq!(h.config().game_directory(), dir.path().to_str());

    // With a client in it: no toast, client found, and the dialog now starts in the saved folder.
    let with_client = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(with_client.path().join("Client64")).unwrap();
    std::fs::write(
        with_client.path().join("Client64").join("WildStar64.exe"),
        b"x",
    )
    .unwrap();
    h.answer([path_of(with_client.path())]);
    h.send(Command::PickGameDir);
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert!(toasts(&events).is_empty());
    assert!(states(&events)[0].client_found);
    assert!(
        matches!(&h.requests[1].op, HostOp::PickFolder { start, .. } if start == dir.path().to_str().unwrap())
    );

    // Cancelled: nothing changes, nothing is pushed.
    h.answer([HostResult::Cancelled]);
    h.send(Command::PickGameDir);
    let events = h.barrier();
    assert_eq!(states(&events).len(), 1);
    assert_eq!(h.config().game_directory(), with_client.path().to_str());
}

#[test]
fn pick_mirror_saves_whatever_was_chosen_and_judges_it() {
    let mut h = H::new();
    let (mdir, _m) = local_mirror();
    h.answer([path_of(mdir.path())]);
    h.send(Command::PickMirror);
    let events = h.until(|e| matches!(e, Event::Toast(_)));
    assert!(matches!(&h.requests[0].op, HostOp::PickFolder { title, .. }
        if title == "Choose the mirror folder Install compiles from (holds 16042, layouts, blocks.pack and blocks.idx)"));
    // state first, then the toast (C# order)
    // A ready mirror also becomes the Source, so the toast is true (audit player-docs-accuracy-3).
    assert!(
        matches!(&events[..], [Event::Host(_), Event::State(s), Event::Toast(t)]
        if s.mirror_ready && s.mirror_note == "Ready" && s.source_mode == "mirror"
            && t == "Mirror set, and Source is now Local mirror. Install will compile from it.")
    );
    assert_eq!(h.config().mirror_root(), mdir.path().to_str());
    assert_eq!(h.config().source_mode(), "mirror");

    // An unusable folder is remembered, but Source stays where the player had it.
    h.send(Command::SetSourceMode("custom".into()));
    h.state();
    let empty = tempfile::tempdir().unwrap();
    h.answer([path_of(empty.path())]);
    h.send(Command::PickMirror);
    let t = h.until(|e| matches!(e, Event::Toast(_)));
    assert_eq!(
        toasts(&t),
        ["That folder is not usable as a mirror: No 16042/ folder — this is not a mirror."]
    );
    assert_eq!(
        h.config().mirror_root(),
        empty.path().to_str(),
        "saved even though unusable"
    );
    assert_eq!(h.config().source_mode(), "custom", "Source did not move");
}

#[test]
fn a_ready_mirror_chosen_while_source_is_the_cdn_switches_source_so_install_compiles_from_it() {
    let (mdir, _m) = local_mirror();
    let mut h = H::new();
    assert_eq!(h.config_source_mode_or_default(), "cdn");
    h.answer([path_of(mdir.path())]);
    h.send(Command::PickMirror);
    h.until(|e| matches!(e, Event::Toast(_)));
    // The next Install asks the mirror's questions and reads nothing from the web.
    h.answer([HostResult::Cancelled]);
    h.send(Command::Install);
    h.barrier();
    assert!(
        matches!(&h.requests.last().unwrap().op, HostOp::PickFolder { title, .. }
            if title == "Choose the folder to install into. An empty folder is expected."),
        "{:?}",
        h.requests
    );
    assert!(!h
        .log
        .iter()
        .any(|e| matches!(e, Event::Toast(t) if t == "Checking the download source…")));
}

#[test]
fn a_dialog_nobody_answers_counts_as_cancel_after_the_timeout_and_the_queue_continues() {
    let mut h = H::tweaked(|o| o.dialog_timeout = Duration::from_millis(300));
    h.send(Command::PickGameDir);
    // The request arrives; the test (the "window") says nothing.
    let req = loop {
        if let Event::Host(r) = h.link.evt_rx.recv_timeout(WAIT).unwrap() {
            break r;
        }
    };
    assert!(matches!(req.op, HostOp::PickFolder { .. }));
    // Later commands wait behind the dialog, then run.
    h.send(Command::SetHost("later.test".into()));
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert_eq!(states(&events).last().unwrap().custom_host, "later.test");
    assert_eq!(h.config().game_directory(), None);
    // The window is told to take the question down, and why (audit ui-state-11, concurrency-4).
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::HostWithdrawn(id) if *id == req.id)),
        "{events:?}"
    );
    assert!(toasts(&events).contains(
        &"The question was not answered in time, so it was closed. Start the action again if you still want it."
    ));
}

#[test]
fn a_confirm_that_timed_out_is_withdrawn_and_a_late_ok_changes_nothing() {
    let (mdir, _m) = local_mirror();
    let mut h = H::build(Some(&local_install_config(mdir.path())), false, |o| {
        o.dialog_timeout = Duration::from_millis(500)
    });
    let target = tempfile::tempdir().unwrap();
    // The folder question is answered by hand below; the confirm is left alone.
    h.send(Command::Install);
    let mut confirm = None;
    let events = loop {
        let ev = h.link.evt_rx.recv_timeout(WAIT).unwrap();
        match &ev {
            Event::Host(r) if matches!(r.op, HostOp::PickFolder { .. }) => {
                h.send(Command::HostReply(HostReply {
                    id: r.id.clone(),
                    result: path_of(target.path()),
                }));
            }
            Event::Host(r) => confirm = Some(r.id.clone()),
            Event::HostWithdrawn(_) => break ev,
            _ => {}
        }
    };
    let confirm = confirm.expect("the confirm was asked");
    assert!(matches!(&events, Event::HostWithdrawn(id) if *id == confirm));
    // An OK that arrives after the withdrawal is dropped: nothing is saved, nothing starts.
    h.send(Command::HostReply(HostReply {
        id: confirm,
        result: HostResult::Confirmed(true),
    }));
    let events = h.barrier();
    assert!(!states(&events).iter().any(|s| s.installing));
    assert_eq!(h.config().game_directory(), None);
    assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
}

// ---- every text the controller makes up is in texts.rs (audit controller-12) -------------------------------

#[test]
fn the_controller_makes_up_no_player_text_outside_texts_rs() {
    let sources = [
        ("mod.rs", include_str!("mod.rs")),
        ("install.rs", include_str!("install.rs")),
        ("play.rs", include_str!("play.rs")),
        ("proton.rs", include_str!("proton.rs")),
        ("cache.rs", include_str!("cache.rs")),
        ("space.rs", include_str!("space.rs")),
    ];
    // A text reaches the player through a toast, a progress label, a failure text or a refusal text. Each of
    // these taking a string literal (or a `format!`) directly would be a text outside texts.rs.
    let patterns = [
        "toast(\"",
        "toast(format!(",
        "Err(format!(",
        "register_failed(\"",
        "proton_failed(\"",
        "could_not_list_releases(\"",
        "command_failed(name, \"",
        ".to_string())?;",
    ];
    let mut found = Vec::new();
    for (name, text) in sources {
        // only the program, not the test module that sits at the end of some files (`#[cfg(test)] mod x;`
        // lines that only name a file are not a cut)
        let cut = text
            .match_indices("#[cfg(test)]\nmod ")
            .map(|(at, _)| at)
            .find(|at| text[*at..].lines().nth(1).is_some_and(|l| l.ends_with('{')))
            .unwrap_or(text.len());
        let program = &text[..cut];
        for (n, line) in program.lines().enumerate() {
            let code = line.trim();
            if code.starts_with("//") {
                continue;
            }
            if patterns
                .iter()
                .any(|p| code.contains(p) && !code.contains("texts::"))
            {
                found.push(format!("{name}:{}: {code}", n + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "texts outside texts.rs:\n{}",
        found.join("\n")
    );
}

// ---- Install: local mirror -----------------------------------------------------------------------------

#[test]
fn full_local_install_through_the_controller() {
    let (mdir, mirror) = local_mirror();
    let need_gb = format_gb(local_need(&mirror));
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::SetHost("play.example.test".into()));
    h.state();
    h.send(Command::SetServerMode("custom".into()));
    h.state();
    h.send(Command::SetLanguage("fr".into()));
    h.send(Command::Install);

    // Everything from the click to the end: dialogs, busy state, progress, result, idle state.
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(h.requests.len(), 2);
    assert_eq!(
        h.requests[0].op,
        HostOp::PickFolder {
            title: "Choose the folder to install into. An empty folder is expected.".to_string(),
            start: String::new(),
        }
    );
    assert_eq!(
        h.requests[1].op,
        HostOp::Confirm {
            title: "Install".to_string(),
            text: format!(
                "Install WildStar into:\n\n{}\n\nFrom mirror:\n{}\n\nThis writes about {need_gb} GB and takes a few minutes.",
                target.path().display(),
                mdir.path().display()
            ),
        }
    );
    // Order: picker, confirm, busy state, progress..., toast, idle state.
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match e {
            Event::Host(_) => "host",
            Event::State(s) if s.installing => "busy",
            Event::State(_) => "idle",
            Event::Progress(_) => "progress",
            Event::Toast(_) => "toast",
            Event::HostWithdrawn(_) => "withdrawn",
        })
        .collect();
    assert_eq!(&kinds[..3], ["host", "host", "busy"]);
    assert_eq!(&kinds[kinds.len() - 2..], ["toast", "idle"]);
    assert!(
        kinds[3..kinds.len() - 2].iter().all(|k| *k == "progress"),
        "{kinds:?}"
    );

    let progress = progress_events(&events);
    assert_eq!(
        progress[0],
        &ProgressMsg {
            phase: "prepare".into(),
            percent: 0.0,
            label: "Reading mirror manifest…".into()
        }
    );
    assert_eq!(
        progress.last().unwrap(),
        &&ProgressMsg {
            phase: "done".into(),
            percent: 100.0,
            label: "Install complete.".into()
        }
    );
    assert!(progress
        .iter()
        .any(|p| p.phase == "compile" && p.label == "Compiling client…"));
    assert!(progress
        .iter()
        .any(|p| p.phase == "compile" && p.label == "Compiling launcher data…"));

    // Result message: the host as it was at confirm time.
    assert_eq!(
        toasts(&events),
        ["Compiled a clean WildStar 16042 install. Press Play to launch against play.example.test."]
    );
    let end = states(&events).pop().unwrap().clone();
    assert!(end.client_found);
    assert_eq!(end.game_directory.as_deref(), target.path().to_str());
    assert_eq!(h.config().game_directory(), target.path().to_str());

    // The files really are there, with the mirror's bytes.
    let exe = mirror
        .loose
        .iter()
        .find(|f| f.rel_path == "Client64/WildStar64.exe")
        .unwrap();
    assert_eq!(
        std::fs::read(target.path().join("Client64").join("WildStar64.exe")).unwrap(),
        exe.bytes
    );
    // Nothing was fetched from anywhere: a local install leaves no cache.
    assert!(!h.data().join("cache").exists());
}

#[test]
fn install_refuses_a_folder_that_already_holds_a_client_and_asks_nothing_more() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let target = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(target.path().join("Client64")).unwrap();
    std::fs::write(
        target.path().join("Client64").join("WildStar64.exe"),
        b"old",
    )
    .unwrap();
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    let t = h.toast();
    assert_eq!(
        t,
        format!(
            "{} already contains a client. Choose an empty folder — this would overwrite it.",
            target.path().display()
        )
    );
    let events = h.barrier();
    assert_eq!(h.requests.len(), 1, "no confirm was asked");
    assert!(!states(&events).iter().any(|s| s.installing));
    assert_eq!(
        std::fs::read(target.path().join("Client64").join("WildStar64.exe")).unwrap(),
        b"old"
    );
    assert_eq!(h.config().game_directory(), None);
}

#[test]
fn a_client_copied_into_the_saved_folder_is_shown_when_install_refuses_that_folder() {
    // Reviewer finding (W2a): the refusal used to leave the window on "Install" for a folder that
    // does hold a client now.
    let (mdir, _m) = local_mirror();
    let target = tempfile::tempdir().unwrap();
    let config = format!(
        r#"{{"SourceMode":"mirror","MirrorRoot":{},"GameDirectory":{}}}"#,
        serde_json_string(&mdir.path().to_string_lossy()),
        serde_json_string(&target.path().to_string_lossy())
    );
    let mut h = H::with_config(&config);
    let events = h.barrier();
    assert!(!states(&events).last().unwrap().client_found);
    make_client(target.path()); // copied in while the window was open
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::Toast(_)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Toast(t) if t.contains("already contains a client"))),
        "the refusal is still said"
    );
    assert!(
        states(&events).iter().any(|s| s.client_found),
        "the window was told that the folder holds a client"
    );
}

#[test]
fn install_refuses_a_folder_that_holds_files_and_asks_nothing_more() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let target = tempfile::tempdir().unwrap();
    std::fs::write(target.path().join("holiday.jpg"), b"mine").unwrap();
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    assert_eq!(
        h.toast(),
        format!(
            "{} is not empty. Choose an empty folder, or make a new folder for WildStar inside it, so none of its files are overwritten.",
            target.path().display()
        )
    );
    let events = h.barrier();
    assert_eq!(h.requests.len(), 1, "no confirm was asked");
    assert!(!states(&events).iter().any(|s| s.installing));
    assert_eq!(h.config().game_directory(), None);
    assert_eq!(
        std::fs::read(target.path().join("holiday.jpg")).unwrap(),
        b"mine"
    );
    // A new folder inside it is fine (the install makes it).
    h.answer([
        path_of(&target.path().join("WildStar")),
        HostResult::Confirmed(false),
    ]);
    h.send(Command::Install);
    h.barrier();
    assert_eq!(h.requests.len(), 3, "the folder and the confirm were asked");
}

#[test]
fn install_refuses_the_launchers_own_data_folder_and_the_folder_around_it() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    for dir in [h.data(), h.data().join("logs"), h.exe.path().to_path_buf()] {
        std::fs::create_dir_all(&dir).unwrap();
        h.answer([path_of(&dir)]);
        h.send(Command::Install);
        let t = h.toast();
        assert!(
            t.contains("launcher's own data folder"),
            "{} gave: {t}",
            dir.display()
        );
        assert_eq!(h.requests.len(), 1);
        h.requests.clear();
    }
    assert_eq!(h.config().game_directory(), None);
}

#[test]
fn a_declined_confirm_installs_nothing_and_saves_nothing() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    let events = h.barrier();
    assert_eq!(h.requests.len(), 2);
    assert!(toasts(&events).is_empty());
    assert!(progress_events(&events).is_empty());
    assert_eq!(h.config().game_directory(), None);
    assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
}

#[test]
fn install_source_problems_are_toasted_with_the_cog_hint_and_stop_before_any_dialog() {
    let mut h = H::with_config(r#"{"SourceMode":"custom","CustomSourceUrl":""}"#);
    h.send(Command::Install);
    assert_eq!(
        h.toast(),
        "Enter a mirror address under Source first. (Cog → Source)"
    );
    h.send(Command::SetSourceUrl("magnet:?xt=abc".into()));
    h.send(Command::Install);
    assert_eq!(
        h.toast(),
        "Torrents are not supported. Enter the https:// address of a mirror folder that has a manifest.json. (Cog → Source)"
    );
    h.send(Command::SetSourceUrl("ftp://example.test/x".into()));
    h.send(Command::Install);
    assert_eq!(
        h.toast(),
        "The custom source must be an http:// or https:// address. (Cog → Source)"
    );
    assert!(h.requests.is_empty());
}

#[test]
fn install_from_a_missing_or_unset_mirror_says_why() {
    let mut h =
        H::with_config(r#"{"SourceMode":"mirror","MirrorRoot":"/nonexistent/wsl-test-mirror"}"#);
    h.send(Command::Install);
    assert_eq!(
        h.toast(),
        "Mirror at /nonexistent/wsl-test-mirror cannot be used: Folder is missing. Cog → Source to change it."
    );
    let mut h = H::with_config(r#"{"SourceMode":"mirror","MirrorRoot":"  "}"#);
    h.send(Command::Install);
    assert_eq!(
        h.toast(),
        "No mirror folder set. Cog → Source → Choose mirror folder."
    );
    assert!(h.requests.is_empty());
}

#[test]
fn free_space_is_checked_with_the_decimal_gb_texts_before_the_confirm() {
    let (mdir, m) = local_mirror();
    let mut h = H::build(Some(&local_install_config(mdir.path())), false, |o| {
        o.free_space = Arc::new(|_| 100_000_000)
    });
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    // What the mirror's layouts say it writes (audit install-5), in decimal GB as the C# prints it.
    assert_eq!(
        h.toast(),
        format!(
            "Only 0.1 GB free on that drive; this needs about {} GB.",
            format_gb(local_need(&m))
        )
    );
    assert_eq!(h.requests.len(), 1, "no confirm");
    // Unknown free space (0) skips the check, so the confirm is asked.
    let mut h = H::with_config(&local_install_config(mdir.path()));
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    h.barrier();
    assert_eq!(h.requests.len(), 2);
}

#[test]
fn close_while_a_dialog_is_open_ends_the_controller_without_waiting_for_an_answer() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    h.send(Command::Install);
    let req = loop {
        if let Event::Host(r) = h.link.evt_rx.recv_timeout(WAIT).unwrap() {
            break r;
        }
    };
    assert!(matches!(req.op, HostOp::PickFolder { .. }));
    h.send(Command::Close); // the window closes with the dialog still open
    h.expect_shutdown();
    assert_eq!(h.config().game_directory(), None);
}

/// The folder question the controller sent (the window's side of the conversation).
fn next_folder_question(h: &H) -> HostRequest {
    loop {
        if let Event::Host(r) = h.link.evt_rx.recv_timeout(WAIT).unwrap() {
            assert!(matches!(r.op, HostOp::PickFolder { .. }), "{r:?}");
            return r;
        }
    }
}

/// O17 (proof only): rfd 0.18 gives no handle to end the desktop-portal folder dialog, so a picker can
/// stay open for good. Here the window's picker is a stand-in that never answers. Closing the window must
/// still end the controller at once (not after the 30 minutes the question is allowed), and an answer
/// that the picker sends much later must do nothing.
#[test]
fn a_folder_picker_that_never_returns_does_not_hold_up_shutdown_and_a_late_answer_is_ignored() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let chosen = tempfile::tempdir().unwrap();
    assert_eq!(
        DIALOG_TIMEOUT,
        Duration::from_secs(30 * 60),
        "the question may stay open for 30 minutes, so a prompt end is not the timeout"
    );
    h.send(Command::Install);
    let question = next_folder_question(&h);
    // The picker has the question and never answers. The window closes.
    let closed_at = std::time::Instant::now();
    h.send(Command::Close);
    h.expect_shutdown();
    let took = closed_at.elapsed();
    assert!(
        took < Duration::from_secs(10),
        "the controller waited for a picker that never returns: {took:?}"
    );
    // The picker finally answers with a folder. The controller is gone, so the answer goes nowhere.
    let late = h.link.cmd_tx.send(Command::HostReply(HostReply {
        id: question.id,
        result: path_of(chosen.path()),
    }));
    assert!(late.is_err(), "the late answer reached a controller");
    assert_eq!(h.config().game_directory(), None, "nothing was saved");
    assert_eq!(
        std::fs::read_dir(chosen.path()).unwrap().count(),
        0,
        "nothing was installed into the late folder"
    );
}

/// O17, the other way a picker is left behind: the question times out while the picker is still open. The
/// window is told to take the question down, and the answer the picker sends afterwards changes nothing.
#[test]
fn a_late_folder_answer_after_the_question_timed_out_changes_nothing() {
    let (mdir, _m) = local_mirror();
    let mut h = H::build(Some(&local_install_config(mdir.path())), false, |o| {
        o.dialog_timeout = Duration::from_millis(300);
    });
    let chosen = tempfile::tempdir().unwrap();
    h.send(Command::Install);
    let question = next_folder_question(&h);
    // Nobody answers: the controller withdraws the question and says so.
    let events = h.until(|e| matches!(e, Event::HostWithdrawn(_)));
    assert!(matches!(events.last(), Some(Event::HostWithdrawn(id)) if *id == question.id));
    // The picker answers late.
    h.send(Command::HostReply(HostReply {
        id: question.id,
        result: path_of(chosen.path()),
    }));
    let after = h.barrier();
    assert!(
        after.iter().all(|e| !matches!(e, Event::Host(_))),
        "the late answer started another question: {after:?}"
    );
    assert_eq!(h.config().game_directory(), None, "nothing was saved");
    assert_eq!(
        std::fs::read_dir(chosen.path()).unwrap().count(),
        0,
        "nothing was installed into the late folder"
    );
}

#[test]
fn close_stops_the_games_this_launcher_started() {
    let stops = Arc::new(AtomicUsize::new(0));
    let st = stops.clone();
    let h = H::tweaked(move |o| {
        o.stop_games = Arc::new(move || {
            st.fetch_add(1, Ordering::SeqCst);
        });
    });
    h.send(Command::Close);
    let mut h = h;
    h.expect_shutdown();
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}

#[test]
fn server_mode_picks_where_play_connects() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let mut h = H::with_config(&format!(
        r#"{{"GameDirectory":{},"Host":"localhost:6600","ServerMode":"bezgelor"}}"#,
        serde_json_string(&game.path().to_string_lossy())
    ));
    // Bezgelor: the saved Custom server is kept but not used
    assert_eq!(h.config().server_mode(), "bezgelor");
    assert_eq!(h.config().host(), "localhost:6600");
    h.send(Command::Play);
    h.toast();
    assert_eq!(lock(&h.plays)[0].host, "bezgelor.com");
    // Custom: Play goes to the typed server, and the choice is saved
    h.send(Command::SetServerMode("custom".into()));
    let s = h.state();
    assert_eq!(
        (s.server_mode.as_str(), s.host.as_str()),
        ("custom", "localhost:6600")
    );
    assert_eq!(h.config().server_mode(), "custom");
    h.send(Command::Play);
    h.toast();
    assert_eq!(lock(&h.plays)[1].host, "localhost:6600");
}

#[test]
fn register_opens_the_bezgelor_sign_up_page_and_says_so_if_it_cannot() {
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let o = opened.clone();
    let mut h = H::tweaked(move |opts| {
        opts.open_url = Arc::new(move |u: &str| {
            lock(&o).push(u.to_string());
            Err("no browser".to_string())
        });
    });
    h.send(Command::OpenRegister);
    assert_eq!(
        h.toast(),
        "Could not open the browser (no browser). Sign up at https://bezgelor.com/register"
    );
    assert_eq!(*lock(&opened), ["https://bezgelor.com/register"]);
}

#[test]
fn a_slow_browser_opener_does_not_block_the_command_queue() {
    let mut h = H::tweaked(|opts| {
        opts.open_url = Arc::new(|_| {
            std::thread::sleep(Duration::from_millis(1500));
            Err("no browser".to_string())
        });
    });
    h.send(Command::OpenRegister);
    let started = std::time::Instant::now();
    let events = h.barrier();
    assert!(
        started.elapsed() < Duration::from_millis(1000),
        "the queue waited for the opener: {:?}",
        started.elapsed()
    );
    assert!(toasts(&events).is_empty(), "the failure toast comes later");
    assert_eq!(
        h.toast(),
        "Could not open the browser (no browser). Sign up at https://bezgelor.com/register"
    );
}

/// Waits until `cond` holds (at most 10 s).
fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !cond() {
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn close_waits_for_a_game_being_started_and_stops_it_afterwards() {
    // `play` blocks while it is inside the gate; Close must wait for it, so the game is recorded
    // BEFORE the games are stopped (and therefore stopped with them).
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let entered = Arc::new(AtomicBool::new(false));
    let go = Arc::new(AtomicBool::new(false));
    let (o_play, o_stop, e, g) = (order.clone(), order.clone(), entered.clone(), go.clone());
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let mut h = H::build(
        Some(&format!(
            r#"{{"GameDirectory":{}}}"#,
            serde_json_string(&game.path().to_string_lossy())
        )),
        false,
        move |o| {
            o.play = Arc::new(move |_| {
                e.store(true, Ordering::SeqCst);
                let end = std::time::Instant::now() + Duration::from_secs(10);
                while !g.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
                lock(&o_play).push("play");
                Ok(())
            });
            o.stop_games = Arc::new(move || lock(&o_stop).push("stop"));
        },
    );
    h.send(Command::Play);
    wait_until("play to start", || entered.load(Ordering::SeqCst));
    h.send(Command::Close);
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        lock(&order).is_empty(),
        "the games were stopped while a game was still being started: {:?}",
        lock(&order)
    );
    go.store(true, Ordering::SeqCst);
    h.expect_shutdown();
    assert_eq!(*lock(&order), ["play", "stop"]);
}

#[test]
fn a_connection_that_ends_with_close_does_not_wait_for_other_threads() {
    // The window waits for the event channel to close. A thread that is still busy with something that
    // has nothing to do with the games (here the browser opener) must not hold that up.
    let entered = Arc::new(AtomicBool::new(false));
    let go = Arc::new(AtomicBool::new(false));
    let (e, g) = (entered.clone(), go.clone());
    let mut h = H::tweaked(move |o| {
        o.open_url = Arc::new(move |_| {
            e.store(true, Ordering::SeqCst);
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while !g.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        });
    });
    h.barrier();
    h.send(Command::OpenRegister);
    wait_until("the opener to start", || entered.load(Ordering::SeqCst));
    h.send(Command::Close);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match h.link.evt_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => assert!(
                std::time::Instant::now() < end,
                "the event channel stayed open while only the opener was running"
            ),
        }
    }
    go.store(true, Ordering::SeqCst);
}

#[test]
fn a_connection_that_ends_with_close_does_not_wait_for_a_running_cdn_probe() {
    // A server that takes the connection and never answers: the probe sits there until its timeout.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", silent.local_addr().unwrap());
    let mut h = H::tweaked(move |o| {
        o.cdn_url = url;
        o.probe_timeout = Duration::from_secs(20);
    });
    h.send(Command::Connected);
    h.until(|e| matches!(e, Event::State(s) if s.cdn_status == "checking"));
    h.send(Command::Close);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match h.link.evt_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => assert!(
                std::time::Instant::now() < end,
                "the event channel stayed open while only the CDN probe was running"
            ),
        }
    }
    drop(silent);
}

// ---- Install: web source (stand-in server plays the CDN) -------------------------------------------------

#[test]
fn full_web_install_from_the_cdn_stand_in_removes_the_pack_afterwards() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));

    // The confirm names the CDN by its tag name, never by address, and shows the download size.
    let HostOp::Confirm { title, text } = &h.requests[1].op else {
        panic!("{:?}", h.requests)
    };
    assert_eq!(title, "Install");
    assert!(
        text.starts_with(&format!(
            "Install WildStar into:\n\n{}\n\nDownloads ",
            target.path().display()
        )),
        "{text}"
    );
    assert!(
        text.contains(" GB game data from the WS Launcher CDN, checks it, then builds the client "),
        "{text}"
    );
    assert!(
        text.ends_with("The download resumes if it is interrupted."),
        "{text}"
    );
    assert!(!text.contains("127.0.0.1"));

    let progress = progress_events(&events);
    assert!(progress
        .iter()
        .any(|p| p.phase == "download" && p.label == "Reading the mirror's file list…"));
    assert!(progress
        .iter()
        .any(|p| p.phase == "download" && p.label.starts_with("Downloading ")));
    assert!(progress
        .iter()
        .any(|p| p.phase == "download" && p.label == "Download complete."));
    assert_eq!(
        toasts(&events),
        [
            "Checking the download source…",
            "Compiled a clean WildStar 16042 install. Press Play to launch against bezgelor.com. The downloaded game data was removed to free space."
        ]
    );
    // Same bytes as the synthetic mirror.
    for f in &web.mirror.loose {
        assert_eq!(
            std::fs::read(target.path().join(&f.rel_path)).unwrap(),
            f.bytes,
            "{}",
            f.rel_path
        );
    }
    // The cache folder is the documented one; the pack is gone, the small files stay.
    let cache = h
        .data()
        .join("cache")
        .join(format!("mirror-{}", mirror_cache_id(&web.server.url())));
    assert!(cache.join("blocks.idx").is_file());
    assert!(!cache.join("blocks.pack").exists());
    assert!(!cache.join("blocks.pack.sha256").exists());
    assert_eq!(h.config().game_directory(), target.path().to_str());
}

#[test]
fn a_custom_source_is_named_by_its_host_and_a_declined_confirm_downloads_no_pack() {
    let web = web_mirror(0);
    let mut h = H::new();
    h.send(Command::SetSourceMode("custom".into()));
    h.state();
    h.send(Command::SetSourceUrl(web.server.url()));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    h.barrier();
    let HostOp::Confirm { text, .. } = &h.requests[1].op else {
        panic!()
    };
    assert!(
        text.contains(" GB game data from 127.0.0.1, checks it"),
        "{text}"
    );
    // The manifest was asked for (the size and the space check need it); no file was downloaded.
    // (Seen once in 28 full runs: the stand-in logged the manifest twice. The whole log is printed now, so
    // the next time says where the second request came from.)
    let requests = web.server.requests();
    let paths: Vec<_> = requests.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["manifest.json"], "requests seen: {requests:#?}");
    assert_eq!(h.config().game_directory(), None);
}

#[test]
fn an_unreachable_download_source_is_a_toast_with_the_cdn_named_not_addressed() {
    let web = web_mirror(0);
    web.server.set(|b| {
        b.status_override.insert("manifest.json".into(), 404);
    });
    let mut h = H::tweaked(cdn_is(&web));
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    assert!(
        t.starts_with("Could not reach the download source the WS Launcher CDN: "),
        "{t}"
    );
    assert!(t.contains("404"), "{t}");
    assert!(!t.contains("127.0.0.1"), "{t}");
    assert!(h.requests.is_empty(), "no folder was asked for");
    // A closed port too.
    let mut h = H::new();
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    assert!(
        t.starts_with("Could not reach the download source the WS Launcher CDN: "),
        "{t}"
    );
}

#[test]
fn a_web_install_says_it_is_checking_the_source_before_asking_for_a_folder() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    // The first thing the window hears is the notice; the folder dialog comes after it.
    assert_eq!(h.toast(), "Checking the download source…");
    assert!(
        h.requests.is_empty(),
        "the notice came before the folder request"
    );
    h.barrier();
    assert_eq!(h.requests.len(), 2);
}

#[test]
fn a_local_install_says_nothing_about_checking_a_source() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    let events = h.barrier();
    assert!(toasts(&events).is_empty(), "{:?}", toasts(&events));
}

#[test]
fn web_install_space_rule_adds_the_download_when_cache_and_target_share_a_drive() {
    let web = web_mirror(0);
    // Exactly 18 GiB plus one byte free: the game alone fits, so only the "download shares the drive" rule
    // (which adds the few KB still to fetch) can make this refuse. With a small free-space stub the
    // test passed whether or not the rule worked (audit controller-9).
    const FREE: u64 = 18 * 1024 * 1024 * 1024 + 1;
    let mut h = H::build(None, false, |o| {
        o.cdn_url = web.server.url();
        o.free_space = Arc::new(|_| FREE);
    });
    let target = tempfile::tempdir().unwrap(); // same file system as the cache (both under the temp folder)
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    // 18 GiB + 1 byte and 18 GiB + the few KB still to download both read 19.3 GB.
    assert_eq!(
        t,
        "Only 19.3 GB free on that drive; this needs about 19.3 GB."
    );
    assert_eq!(h.requests.len(), 1);
}

// This test needs a second file system and gets it from /dev/shm. Where that is missing it FAILS with a
// plain message instead of passing without checking anything (audit controller-10).
#[cfg(target_os = "linux")]
#[test]
fn web_install_checks_the_cache_drive_separately_when_the_target_is_on_another_drive() {
    use std::os::unix::fs::MetadataExt;
    let other = tempfile::tempdir_in("/dev/shm").unwrap_or_else(|e| {
        panic!(
            "NOT RUN: /dev/shm is not usable here ({e}), so there is no second file system to test the \
             cache-drive rule with. This test cannot pass without it."
        )
    });
    let web = web_mirror(0);
    let url = web.server.url();
    // Plenty of room for the game, 1000 bytes under the launcher's data folder (where the cache lives).
    let mut h = H::tweaked(move |o| {
        let root = o.portable.root().to_path_buf();
        o.cdn_url = url;
        o.free_space = Arc::new(move |p: &Path| {
            if p.starts_with(&root) {
                1000
            } else {
                100_000_000_000
            }
        });
    });
    // Only meaningful when the two folders really are on different file systems.
    assert_ne!(
        std::fs::metadata(other.path()).unwrap().dev(),
        std::fs::metadata(h.exe.path()).unwrap().dev(),
        "NOT RUN: /dev/shm and the temp folder are on the same file system, so the cache-drive rule cannot \
         be tested here (set TMPDIR to a folder on another file system)"
    );
    h.answer([path_of(other.path())]);
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    assert!(
        t.starts_with("Only 0.0 GB free beside the launcher; the download needs "),
        "{t}"
    );
    assert!(t.ends_with(" GB there."), "{t}");
    assert_eq!(h.requests.len(), 1, "no confirm");
}

#[test]
fn cancel_stops_a_running_web_install_and_keeps_the_partial_file_to_resume() {
    let web = web_mirror(3 * 1024 * 1024);
    web.server
        .set(|b| b.chunk_delay = Duration::from_millis(60));
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    h.until(|e| matches!(e, Event::Progress(p) if p.label.starts_with("Downloading padding.bin")));
    h.send(Command::CancelInstall);
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(toasts(&events), ["Install canceled."]);
    let cache = h
        .data()
        .join("cache")
        .join(format!("mirror-{}", mirror_cache_id(&web.server.url())));
    assert!(
        cache.join("padding.bin.part").is_file(),
        "the partial download stays"
    );
    assert!(!target
        .path()
        .join("Client64")
        .join("WildStar64.exe")
        .exists());
    // Idle again: a new install can start (a dialog arrives).
    h.answer([HostResult::Cancelled]);
    h.send(Command::Install);
    h.barrier();
    assert_eq!(
        h.requests.len(),
        3,
        "the first install's two dialogs plus the new picker"
    );
}

#[test]
fn close_cancels_a_running_install_and_the_controller_shuts_down() {
    let web = web_mirror(3 * 1024 * 1024);
    web.server
        .set(|b| b.chunk_delay = Duration::from_millis(60));
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    h.until(|e| matches!(e, Event::Progress(p) if p.label.starts_with("Downloading padding.bin")));
    h.send(Command::Close);
    h.expect_shutdown();
    // The job stopped early: no client, and it said so before the channel closed.
    assert!(
        h.log
            .iter()
            .any(|e| matches!(e, Event::Toast(t) if t == "Install canceled.")),
        "{:#?}",
        h.log
    );
    assert!(!target
        .path()
        .join("Client64")
        .join("WildStar64.exe")
        .exists());
}

#[test]
fn a_panic_in_the_install_job_ends_the_job_says_so_and_a_new_install_is_accepted() {
    // The stand-in drops the connection once, so the downloader calls the sleeper, which blows up on
    // the install job thread.
    let web = web_mirror(3 * 1024 * 1024);
    web.server.set(|b| {
        b.drop_once_after = Some(1_000_000);
        b.fault_path = Some("padding.bin".into());
    });
    let url = web.server.url();
    let mut h = H::tweaked(move |o| {
        o.cdn_url = url;
        o.http.sleeper = Arc::new(|_, _| panic!("stand-in install bug"));
    });
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert!(states(&events)[0].installing);
    assert_eq!(
        toasts(&events),
        [
            "Checking the download source…",
            "The install stopped because of an internal error."
        ]
    );
    // not stuck: the next Install is taken up (its dialogs appear), not silently ignored
    let target2 = tempfile::tempdir().unwrap();
    h.answer([path_of(target2.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::State(s) if s.installing));
    assert!(!events.is_empty());
    assert_eq!(
        h.requests.len(),
        4,
        "the second install asked its two dialogs"
    );
    h.until(|e| matches!(e, Event::State(s) if !s.installing));
}

#[test]
fn a_second_install_while_one_runs_is_ignored() {
    let web = web_mirror(3 * 1024 * 1024);
    web.server
        .set(|b| b.chunk_delay = Duration::from_millis(60));
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    h.until(|e| matches!(e, Event::Progress(p) if p.label.starts_with("Downloading padding.bin")));
    h.send(Command::Install); // silently ignored: no dialog
    h.send(Command::CancelInstall);
    h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(h.requests.len(), 2, "only the first install asked anything");
}

// ---- an unfinished install, the client cache, a blocked config.json, Close and Cancel (audit wave 2) --------

const UNFINISHED: &str = ".wslauncher-install-incomplete";

fn game_config(dir: &Path) -> String {
    format!(
        r#"{{"GameDirectory":{}}}"#,
        serde_json_string(&dir.to_string_lossy())
    )
}

#[test]
fn a_folder_with_the_unfinished_marker_is_not_installed_and_play_refuses_it() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path()); // the client is already there, as after a cancel in the middle of "Compiling client"
    std::fs::write(game.path().join(UNFINISHED), b"").unwrap();
    let mut h = H::with_config(&game_config(game.path()));
    let events = h.barrier();
    assert!(
        !states(&events).last().unwrap().client_found,
        "a marked folder must not be offered for Play"
    );
    h.send(Command::Play);
    assert_eq!(
        h.toast(),
        "The install in this folder was not finished, so the game cannot be played yet. Hit Install to finish it."
    );
    assert!(lock(&h.plays).is_empty(), "no game may start");
    // Once the marker is gone (the install finished) the same folder plays; the window is told.
    std::fs::remove_file(game.path().join(UNFINISHED)).unwrap();
    h.send(Command::Play);
    h.state_where(|s| s.client_found);
    wait_until("the game to start", || !lock(&h.plays).is_empty());
}

#[test]
fn picking_a_folder_with_the_unfinished_marker_says_so_and_shows_no_client() {
    let mut h = H::new();
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    std::fs::write(game.path().join(UNFINISHED), b"").unwrap();
    h.answer([path_of(game.path())]);
    h.send(Command::PickGameDir);
    let events = h.until(|e| matches!(e, Event::State(_)));
    assert_eq!(
        toasts(&events),
        ["The install in this folder was not finished. Hit Install to finish it."]
    );
    assert!(!states(&events)[0].client_found);
    assert_eq!(h.config().game_directory(), game.path().to_str());
}

#[test]
fn install_goes_ahead_over_a_folder_with_the_unfinished_marker() {
    let (mdir, mirror) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let target = tempfile::tempdir().unwrap();
    make_client(target.path()); // left behind by the stopped install
    std::fs::write(
        target.path().join("Client64").join("WildStar64.exe"),
        b"cut short",
    )
    .unwrap();
    std::fs::write(target.path().join(UNFINISHED), b"").unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(
        h.requests.len(),
        2,
        "the folder was not refused: it asked to confirm"
    );
    let end = states(&events).pop().unwrap().clone();
    assert!(end.client_found, "{:#?}", toasts(&events));
    assert!(
        !target.path().join(UNFINISHED).exists(),
        "the marker goes when the install is verified"
    );
    let exe = mirror
        .loose
        .iter()
        .find(|f| f.rel_path == "Client64/WildStar64.exe")
        .unwrap();
    assert_eq!(
        std::fs::read(target.path().join("Client64").join("WildStar64.exe")).unwrap(),
        exe.bytes
    );
    assert_eq!(h.config().game_directory(), target.path().to_str());
}

#[test]
fn the_state_never_searches_the_folder_again_and_play_and_pick_refresh_the_answer() {
    let game = tempfile::tempdir().unwrap();
    let mut h = H::with_config(&game_config(game.path()));
    let events = h.barrier();
    assert!(!states(&events).last().unwrap().client_found);
    // A client shows up behind the launcher's back. State updates only use the remembered answer ("no
    // client here" is remembered too), so they do not walk the folder again...
    make_client(game.path());
    let events = h.barrier();
    assert!(
        !states(&events).last().unwrap().client_found,
        "a state update must not search the folder"
    );
    // ...Play looks again, finds it, starts the game and tells the window.
    h.send(Command::Play);
    h.state_where(|s| s.client_found);
    wait_until("the game to start", || !lock(&h.plays).is_empty());
    // A remembered client that was deleted is noticed by the cheap check at the next state update.
    std::fs::remove_dir_all(game.path().join("Client64")).unwrap();
    let events = h.barrier();
    assert!(!states(&events).last().unwrap().client_found);
}

#[cfg(unix)]
fn make_read_only(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_config_json_that_cannot_be_set_aside_is_not_overwritten_by_the_next_change() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = H::build(Some("{ this is not json"), false, |o| {
        make_read_only(o.portable.root()); // renaming inside the data folder is now refused
    });
    let config = h.data().join("config.json");
    // The test must not run with rights that ignore folder permissions (root): fail loudly if so.
    assert!(
        std::fs::write(h.data().join("probe.tmp"), b"x").is_err(),
        "NOT RUN: this account can write into a read-only folder, so the blocked case cannot be set up"
    );
    h.send(Command::SetLanguage("de".into()));
    let t = h.toast();
    assert!(
        t.starts_with(
            "setLanguage failed: The settings could not be saved, and the old settings file was left untouched."
        ),
        "{t}"
    );
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        "{ this is not json"
    );
    // Still stuck on the next change: refused again, nothing written.
    h.send(Command::SetLook("bezgelor".into()));
    assert!(h.toast().contains("left untouched"));
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        "{ this is not json"
    );
    // Once the file can be moved (the other program let go), the next change sets it aside and saves.
    std::fs::set_permissions(h.data(), std::fs::Permissions::from_mode(0o755)).unwrap();
    h.send(Command::SetLanguage("fr".into()));
    assert_eq!(
        h.toast(),
        "The old settings file was moved aside as config.json.bad. Settings are saved again."
    );
    assert_eq!(h.config().language(), "fr");
    assert_eq!(
        std::fs::read_to_string(h.data().join("config.json.bad")).unwrap(),
        "{ this is not json"
    );
    // And from then on saving is plain again.
    h.send(Command::SetLanguage("de".into()));
    h.barrier();
    assert_eq!(h.config().language(), "de");
}

#[test]
fn a_setting_sent_just_before_close_is_still_saved_even_behind_an_open_dialog() {
    let mut h = H::new();
    h.send(Command::PickGameDir);
    // The folder dialog is open, so it holds the command queue.
    loop {
        if let Event::Host(_) = h.link.evt_rx.recv_timeout(WAIT).unwrap() {
            break;
        }
    }
    h.send(Command::SetLanguage("de".into()));
    h.send(Command::SetHost("later.test".into()));
    h.send(Command::SetLook("bezgelor".into()));
    h.send(Command::Close);
    h.expect_shutdown();
    let cfg = h.config();
    assert_eq!(cfg.language(), "de");
    assert_eq!(cfg.look(), "bezgelor");
    assert_eq!(cfg.host(), "later.test");
    assert_eq!(cfg.game_directory(), None, "the dialog was never answered");
}

#[test]
fn cancel_does_not_wait_behind_an_open_folder_dialog() {
    let web = web_mirror(3 * 1024 * 1024);
    web.server
        .set(|b| b.chunk_delay = Duration::from_millis(60));
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    h.until(|e| matches!(e, Event::Progress(p) if p.label.starts_with("Downloading padding.bin")));
    // A folder dialog now holds the command queue, unanswered.
    h.send(Command::PickGameDir);
    let dialog = loop {
        if let Event::Host(r) = h.link.evt_rx.recv_timeout(WAIT).unwrap() {
            break r;
        }
    };
    h.send(Command::CancelInstall);
    // The install stops while the dialog is still open (the router handles Cancel itself).
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(toasts(&events), ["Install canceled."]);
    h.send(Command::HostReply(HostReply {
        id: dialog.id,
        result: HostResult::Cancelled,
    }));
    h.barrier();
}

// ---- Play ------------------------------------------------------------------------------------------------

fn make_client(dir: &Path) {
    std::fs::create_dir_all(dir.join("Client64")).unwrap();
    std::fs::write(dir.join("Client64").join("WildStar64.exe"), b"exe").unwrap();
}

#[test]
fn play_without_a_client_says_so_and_starts_nothing() {
    let mut h = H::new();
    h.send(Command::Play);
    assert_eq!(
        h.toast(),
        "No client found. Open the cog → Game Directory to pick an install, or Install one."
    );
    assert!(lock(&h.plays).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn play_builds_the_request_and_toasts_the_launch() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let mut h = H::with_config(&format!(
        r#"{{"GameDirectory":{},"Host":"play.example.test","Language":"de","ProtonPrefix":"/some/prefix"}}"#,
        serde_json_string(&game.path().to_string_lossy())
    ));
    h.send(Command::Play);
    assert_eq!(
        h.toast(),
        "Launching WildStar through GE-Proton-Fake → play.example.test…"
    );
    let plays = lock(&h.plays).clone();
    assert_eq!(plays.len(), 1);
    assert_eq!(
        plays[0].client,
        game.path().join("Client64").join("WildStar64.exe")
    );
    assert_eq!(plays[0].host, "play.example.test");
    assert_eq!(plays[0].language, "de");
    assert_eq!(plays[0].data_root, h.data());
    assert_eq!(
        plays[0].proton_dir,
        h.proton
            .root
            .path()
            .join("GE-Proton-Fake")
            .to_string_lossy()
    );
    assert_eq!(plays[0].proton_prefix, "/some/prefix");
    // The twelve tokens the platform will build from it, in order.
    assert_eq!(
        crate::platform::play_args(&plays[0].host, &plays[0].language).join(" "),
        "/auth play.example.test /authNc play.example.test /lang de /patcher play.example.test /SettingsKey WildStar /realmDataCenterId 9"
    );
}

#[cfg(windows)]
#[test]
fn play_on_windows_has_no_proton() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let mut h = H::with_config(&format!(
        r#"{{"GameDirectory":{}}}"#,
        serde_json_string(&game.path().to_string_lossy())
    ));
    h.send(Command::Play);
    assert_eq!(h.toast(), "Launching WildStar → bezgelor.com…");
    assert_eq!(lock(&h.plays)[0].proton_dir, "");
}

#[test]
fn a_failing_start_is_toasted_with_the_platform_text_and_the_cdn_address_never_shows() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let mut h = H::with_config(&format!(
        r#"{{"GameDirectory":{}}}"#,
        serde_json_string(&game.path().to_string_lossy())
    ));
    *lock(&h.play_result) = Err(format!("Could not launch the client: cannot reach {CDN_HOST} or https://{CDN_HOST}/wildstar-16042/x"));
    h.send(Command::Play);
    let t = h.toast();
    assert_eq!(
        t,
        "Could not launch the client: cannot reach WS Launcher CDN or WS Launcher CDN/x"
    );
    for e in &h.log {
        if let Event::Toast(t) = e {
            assert!(!t.to_ascii_lowercase().contains("cloudfront"));
        }
    }
}

// ---- Proton and the app menu (Linux) ---------------------------------------------------------------------

// ---- install folder rules, the write test, space and warnings, the download cache (audit wave 2, batch 2) ----

/// The text of the refusal for an install folder that is, holds or lies inside `what`.
fn clash_text(dir: &Path, what: &str) -> String {
    format!(
        "The install folder {} is, contains or is inside {what} (",
        dir.display()
    )
}

#[test]
fn the_mirror_folder_a_folder_holding_it_and_a_folder_inside_it_are_refused_as_install_folders() {
    let (mdir, mirror) = local_mirror();
    let exe = mirror.wildstar_exe.clone().unwrap();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let inside = mdir.path().join("sub").join("deeper");
    let parent = mdir.path().parent().unwrap().to_path_buf();
    for target in [mdir.path().to_path_buf(), parent, inside.clone()] {
        let requests_before = h.requests.len();
        h.answer([path_of(&target)]);
        h.send(Command::Install);
        let t = h.toast();
        assert!(
            t.starts_with(&clash_text(&target, "the local mirror folder")),
            "{target:?}: {t}"
        );
        assert_eq!(
            h.requests.len(),
            requests_before + 1,
            "no confirm was asked"
        );
    }
    assert_eq!(h.config().game_directory(), None);
    assert_eq!(
        std::fs::read(mdir.path().join("Wildstar.exe")).unwrap(),
        exe
    );
    assert!(!inside.exists(), "nothing was created");
    assert!(!mdir.path().join("Client64").exists());
}

#[test]
fn the_download_cache_folder_is_refused_as_the_install_folder() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    let cache = h
        .data()
        .join("cache")
        .join(format!("mirror-{}", mirror_cache_id(&web.server.url())));
    h.answer([path_of(&cache)]);
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    assert!(
        t.starts_with(&clash_text(&cache, "the download cache folder")),
        "{t}"
    );
    assert_eq!(h.requests.len(), 1, "no confirm");
    assert!(
        web.server.requests_for("blocks.pack").is_empty(),
        "nothing was downloaded"
    );
}

#[test]
fn a_fat_install_folder_is_refused_at_the_pick_and_the_confirm_is_never_asked() {
    let (mdir, _m) = local_mirror();
    let mut h = H::build(Some(&local_install_config(mdir.path())), false, |o| {
        o.folder_checks.refusal = |p| {
            Some(format!(
                "The install folder {} is on a FAT32 drive. FAT32 cannot hold a file of 4 GB or more.",
                p.display()
            ))
        }
    });
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    let t = h.toast();
    assert!(
        t.contains("is on a FAT32 drive. FAT32 cannot hold a file of 4 GB or more."),
        "{t}"
    );
    assert_eq!(h.requests.len(), 1, "no confirm");
    assert_eq!(h.config().game_directory(), None);
}

#[test]
fn a_download_cache_on_a_fat_drive_is_refused_with_the_4_gb_reason() {
    let web = web_mirror(0);
    let url = web.server.url();
    let mut h = H::tweaked(move |o| {
        o.cdn_url = url;
        o.folder_checks.fat_name = |_| Some("FAT32");
    });
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path())]);
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    assert!(
        t.contains("is on a FAT32 drive. FAT32 cannot hold a file of 4 GB or more"),
        "{t}"
    );
    assert!(t.ends_with(texts::CACHE_ON_FAT_HINT), "{t}");
    assert_eq!(h.requests.len(), 1, "no confirm");
    assert!(web.server.requests_for("blocks.pack").is_empty());
}

#[test]
fn the_real_fat_question_says_no_to_the_ordinary_drive_the_tests_run_on() {
    // Without this, the stand-ins above could hide a real function that always says "FAT".
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!((space::FolderChecks::real().fat_name)(tmp.path()), None);
    assert_eq!((space::FolderChecks::real().refusal)(tmp.path()), None);
}

#[test]
fn a_folder_that_cannot_be_written_is_said_before_the_confirm() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    // A plain file where a parent folder should be: not even root can create anything below it.
    let scratch = tempfile::tempdir().unwrap();
    let blocker = scratch.path().join("a-file");
    std::fs::write(&blocker, b"x").unwrap();
    let target = blocker.join("game");
    h.answer([path_of(&target)]);
    h.send(Command::Install);
    let t = h.toast();
    assert!(
        t.starts_with(&format!("Could not write to {}", target.display())),
        "{t}"
    );
    assert!(t.ends_with("Pick a folder you can write to."), "{t}");
    assert_eq!(h.requests.len(), 1, "no confirm");
    assert_eq!(h.config().game_directory(), None);
}

#[test]
fn the_write_test_leaves_nothing_behind_when_the_confirm_is_declined() {
    // `a_declined_confirm_installs_nothing_and_saves_nothing` counts the files in the folder; this one
    // also covers a folder the probe had to create.
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let scratch = tempfile::tempdir().unwrap();
    let target = scratch.path().join("new").join("game");
    h.answer([path_of(&target), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    h.barrier();
    assert_eq!(h.requests.len(), 2, "the confirm was asked");
    assert!(
        !scratch.path().join("new").exists(),
        "the probe removed what it made"
    );
}

/// A manifest that lists the four required files, the pack with the given size.
fn manifest_with_pack_size(pack: u64) -> Vec<u8> {
    let zero = "0".repeat(64);
    format!(
        r#"{{"version":"16042","files":[
{{"path":"blocks.pack","size":{pack},"sha256":"{zero}"}},
{{"path":"blocks.idx","size":4096,"sha256":"{zero}"}},
{{"path":"16042/Patch.index.bin","size":20,"sha256":"{zero}"}},
{{"path":"16042/Bootstrap.index.bin","size":20,"sha256":"{zero}"}}]}}"#
    )
    .into_bytes()
}

#[test]
fn a_manifest_with_absurd_sizes_is_refused_before_a_folder_is_asked_for() {
    let server = support::start_mirror(support::small_mirror(1000));
    server.put("manifest.json", manifest_with_pack_size(u64::MAX / 2));
    let url = server.url();
    let mut h = H::tweaked(move |o| o.cdn_url = url);
    h.send(Command::Install);
    assert_eq!(h.toast(), "Checking the download source…");
    let t = h.toast();
    assert!(
        t.starts_with("The download source says its game data is "),
        "{t}"
    );
    assert!(t.contains("The source is wrong or damaged"), "{t}");
    assert!(h.requests.is_empty(), "no folder was asked for");
    assert!(server.requests_for("blocks.pack").is_empty());
}

#[test]
fn the_manifest_warnings_are_part_of_the_install_confirm() {
    // `small_mirror` has no layouts: the manifest does not list them, so the install would be incomplete.
    let server = support::start_mirror(support::small_mirror(1000));
    let url = server.url();
    let mut h = H::tweaked(move |o| o.cdn_url = url);
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    h.barrier();
    let HostOp::Confirm { text, .. } = &h.requests[1].op else {
        panic!("{:?}", h.requests)
    };
    assert!(
        text.contains(
            "\n\nWarning: The mirror's manifest does not list layouts/ClientData.layout: that part of the client will not be rebuilt."
        ),
        "{text}"
    );
    assert_eq!(text.matches("Warning: ").count(), 5, "{text}");
}

#[test]
fn a_manifest_with_nothing_to_warn_about_adds_nothing_to_the_confirm() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(false)]);
    h.send(Command::Install);
    h.barrier();
    let HostOp::Confirm { text, .. } = &h.requests[1].op else {
        panic!("{:?}", h.requests)
    };
    assert!(!text.contains("Warning"), "{text}");
}

#[test]
fn a_failed_install_starts_with_install_failed_and_a_cancel_does_not() {
    let (mdir, _m) = local_mirror();
    // The main archive's partner layout is gone: the core refuses to call that an install.
    std::fs::remove_file(mdir.path().join("layouts").join("LauncherData.layout")).unwrap();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    // Leftovers of another source would be offered after a good install, never after a failed one.
    let leftover = make_source_cache(&h.data(), "aaaaaaaaaaaa", 300_000_000);
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(h.requests.len(), 2, "no offer: {:?}", h.requests);
    assert!(leftover.exists());
    let t = toasts(&events);
    assert_eq!(t.len(), 1, "{t:?}");
    assert!(t[0].starts_with("Install failed: "), "{}", t[0]);
    assert!(
        !t[0].starts_with("Install failed: Install failed"),
        "{}",
        t[0]
    );
    // The cancel text is covered by `cancel_stops_a_running_web_install_...`: it stays "Install canceled.".
}

/// A cache folder of some source holding `bytes` of downloaded pack (a sparse file: it costs no disk).
fn make_source_cache(data: &Path, id: &str, bytes: u64) -> PathBuf {
    let dir = data.join("cache").join(format!("mirror-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    let pack = std::fs::File::create(dir.join("blocks.pack.part")).unwrap();
    pack.set_len(bytes).unwrap();
    std::fs::write(dir.join("download.lock"), b"").unwrap();
    std::fs::write(dir.join("blocks.pack.part.hash"), b"abc").unwrap();
    dir
}

#[test]
fn clear_download_cache_says_so_when_there_is_nothing_to_clear() {
    let mut h = H::new();
    h.send(Command::ClearDownloadCache);
    assert_eq!(h.toast(), "There is no downloaded game data to remove.");
    assert!(h.requests.is_empty(), "nothing to ask about");
    // Folders that hold only the downloader's own files count as nothing, and are tidied away.
    let dir = h.data().join("cache").join("mirror-empty");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("download.lock"), b"").unwrap();
    h.send(Command::ClearDownloadCache);
    assert_eq!(h.toast(), "There is no downloaded game data to remove.");
    assert!(!dir.exists());
}

#[test]
fn clear_download_cache_asks_first_then_removes_every_source_s_download() {
    let mut h = H::new();
    let a = make_source_cache(&h.data(), "aaaaaaaaaaaa", 150_000_000);
    let b = make_source_cache(&h.data(), "bbbbbbbbbbbb", 250_000_000);
    h.answer([HostResult::Confirmed(false)]);
    h.send(Command::ClearDownloadCache);
    h.barrier();
    let HostOp::Confirm { title, text } = &h.requests[0].op else {
        panic!("{:?}", h.requests)
    };
    assert_eq!(title, "Clear download cache");
    assert!(
        text.contains("It uses 0.4 GB beside the launcher"),
        "{text}"
    );
    assert!(a.exists() && b.exists(), "declined: nothing was removed");
    h.answer([HostResult::Confirmed(true)]);
    h.send(Command::ClearDownloadCache);
    assert_eq!(h.toast(), "Removed the downloaded game data (0.4 GB).");
    assert!(!a.exists() && !b.exists());
    assert!(
        h.data().join("cache").is_dir(),
        "only the source folders go"
    );
}

#[test]
fn clear_download_cache_leaves_a_download_another_window_is_running() {
    let mut h = H::new();
    let busy = make_source_cache(&h.data(), "aaaaaaaaaaaa", 150_000_000);
    let idle = make_source_cache(&h.data(), "bbbbbbbbbbbb", 150_000_000);
    let holder = std::fs::OpenOptions::new()
        .write(true)
        .open(busy.join("download.lock"))
        .unwrap();
    holder.try_lock().unwrap();
    h.answer([HostResult::Confirmed(true)]);
    h.send(Command::ClearDownloadCache);
    assert_eq!(
        h.toast(),
        format!(
            "Removed the downloaded game data (0.2 GB).{}",
            texts::CACHE_IN_USE_SUFFIX
        )
    );
    assert!(
        busy.join("blocks.pack.part").is_file(),
        "the running download is untouched"
    );
    assert!(!idle.exists());
    drop(holder);
}

#[test]
fn clear_download_cache_waits_while_an_install_runs() {
    let web = web_mirror(3 * 1024 * 1024);
    web.server
        .set(|b| b.chunk_delay = Duration::from_millis(60));
    let mut h = H::tweaked(cdn_is(&web));
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    h.until(|e| matches!(e, Event::Progress(p) if p.label.starts_with("Downloading padding.bin")));
    h.send(Command::ClearDownloadCache);
    h.until(|e| matches!(e, Event::Toast(t) if t == texts::CACHE_BUSY));
    let cache = h
        .data()
        .join("cache")
        .join(format!("mirror-{}", mirror_cache_id(&web.server.url())));
    assert!(cache.is_dir(), "the running download's cache is untouched");
    h.send(Command::CancelInstall);
    h.until(|e| matches!(e, Event::State(s) if !s.installing));
}

#[test]
fn after_a_good_install_the_downloads_of_other_sources_are_offered_for_removal() {
    let (mdir, _m) = local_mirror();
    let mut h = H::with_config(&local_install_config(mdir.path()));
    let old = make_source_cache(&h.data(), "aaaaaaaaaaaa", 300_000_000);
    let small = make_source_cache(&h.data(), "bbbbbbbbbbbb", 1000);
    let target = tempfile::tempdir().unwrap();
    // The install is confirmed; the offer is declined first, then (below) accepted.
    h.answer([
        path_of(target.path()),
        HostResult::Confirmed(true),
        HostResult::Confirmed(false),
    ]);
    h.send(Command::Install);
    // The offer comes before the idle state: the install job holds the busy flag while the question is open.
    h.until(|e| matches!(e, Event::Host(_)));
    h.until(|e| matches!(e, Event::State(s) if !s.installing));
    let HostOp::Confirm { title, text } = &h.requests[2].op else {
        panic!("{:?}", h.requests)
    };
    assert_eq!(title, "Free up space");
    assert!(
        text.contains("still use 0.3 GB beside the launcher"),
        "{text}"
    );
    assert!(old.exists(), "declined: kept");
    assert!(
        small.exists(),
        "a few files are not worth a question and are not removed"
    );

    // Accepted on the next successful install.
    let target2 = tempfile::tempdir().unwrap();
    h.answer([
        path_of(target2.path()),
        HostResult::Confirmed(true),
        HostResult::Confirmed(true),
    ]);
    h.send(Command::Install);
    let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert!(toasts(&events).contains(&"Removed the downloaded game data (0.3 GB)."));
    assert!(!old.exists());
    assert!(small.exists());
}

#[test]
fn a_web_install_never_offers_to_remove_its_own_cache() {
    let web = web_mirror(0);
    let mut h = H::tweaked(cdn_is(&web));
    // The cache of the source being installed from is big (a resumable download): it is not "other".
    let own = h
        .data()
        .join("cache")
        .join(format!("mirror-{}", mirror_cache_id(&web.server.url())));
    std::fs::create_dir_all(&own).unwrap();
    let junk = std::fs::File::create(own.join("junk.bin")).unwrap();
    junk.set_len(300_000_000).unwrap();
    let target = tempfile::tempdir().unwrap();
    h.answer([path_of(target.path()), HostResult::Confirmed(true)]);
    h.send(Command::Install);
    // The offer, if there were one, would come before the idle state.
    h.until(|e| matches!(e, Event::State(s) if !s.installing));
    assert_eq!(h.requests.len(), 2, "no third dialog: {:?}", h.requests);
    assert!(own.join("junk.bin").exists());
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    fn with_game(extra: &str) -> (H, tempfile::TempDir) {
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let h = H::with_config(&format!(
            r#"{{"GameDirectory":{}{extra}}}"#,
            serde_json_string(&game.path().to_string_lossy())
        ));
        (h, game)
    }

    #[test]
    fn a_chosen_proton_that_is_gone_stops_play_with_its_folder_name() {
        let (mut h, _g) = with_game(r#","ProtonPath":"/nowhere/GE-Proton-Old""#);
        h.send(Command::Play);
        assert_eq!(
            h.toast(),
            "The chosen Proton (GE-Proton-Old) is gone. Cog → Proton to pick another."
        );
        assert!(lock(&h.plays).is_empty());
        assert_eq!(
            h.proton.download_calls.load(Ordering::SeqCst),
            0,
            "no download for a saved choice"
        );
    }

    #[test]
    fn set_proton_validates_saves_and_toasts() {
        let mut h = H::new();
        let other = h.proton.install("GE-Proton-Other");
        h.send(Command::SetProton("/nowhere/x".into()));
        let events = h.until(|e| matches!(e, Event::State(_)));
        assert_eq!(
            toasts(&events),
            ["That Proton is no longer there. Pick another one."]
        );
        assert_eq!(h.config().proton_path(), "");

        h.send(Command::SetProton(other.to_string_lossy().into_owned()));
        let events = h.until(|e| matches!(e, Event::State(_)));
        assert_eq!(
            toasts(&events),
            ["Proton: GE-Proton-Other. Play will use it."]
        );
        let s = states(&events)[0].clone();
        assert_eq!(s.proton_path, other.to_string_lossy());
        assert_eq!(s.proton_active, "GE-Proton-Other");
        assert_eq!(h.config().proton_path(), other.to_string_lossy());

        h.send(Command::SetProton("".into()));
        let events = h.until(|e| matches!(e, Event::State(_)));
        assert_eq!(toasts(&events), ["Proton: automatic (GE-Proton-Fake)."]);
        assert_eq!(h.config().proton_path(), "");
    }

    #[test]
    fn listing_releases_pushes_the_note_then_the_list_and_fetches_only_once() {
        let mut h = H::new();
        h.send(Command::ListProtonReleases);
        let first = h.state();
        assert_eq!(
            first.proton_releases_note,
            "Looking for GE-Proton releases…"
        );
        assert_eq!(first.proton_releases, None);
        let done = h.state();
        assert_eq!(done.proton_releases_note, "");
        assert_eq!(
            done.proton_releases,
            Some(vec![
                ProtonRelease {
                    tag: "GE-Proton-T2".into(),
                    mb: 400
                },
                ProtonRelease {
                    tag: "GE-Proton-T1".into(),
                    mb: 300
                }
            ])
        );
        h.send(Command::ListProtonReleases);
        let events = h.barrier();
        assert_eq!(states(&events).len(), 1);
        assert_eq!(h.proton.list_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failed_listing_says_why_and_the_next_open_tries_again() {
        let mut h = H::new();
        *lock(&h.proton.releases) = Err("GitHub is down".to_string());
        h.send(Command::ListProtonReleases);
        h.state();
        let failed = h.state();
        assert_eq!(
            failed.proton_releases_note,
            "Could not list GE-Proton releases: GitHub is down"
        );
        assert_eq!(failed.proton_releases, None);
        *lock(&h.proton.releases) = Ok(vec![]);
        h.send(Command::ListProtonReleases);
        h.state();
        let ok = h.state();
        assert_eq!(ok.proton_releases, Some(vec![]));
        assert_eq!(h.proton.list_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn downloading_from_the_menu_shares_the_busy_flag_saves_the_choice_and_drops_it_from_the_list()
    {
        let mut h = H::new();
        h.send(Command::ListProtonReleases);
        h.state();
        h.state();
        h.send(Command::DownloadProton("GE-Proton-T1".into()));
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing && s.proton_path.ends_with("GE-Proton-T1")));
        // busy state first, then the zero progress, the fake's progress, the toast, the idle state
        assert!(matches!(&events[0], Event::State(s) if s.installing));
        let p = progress_events(&events);
        assert_eq!(
            p[0],
            &ProgressMsg {
                phase: "proton".into(),
                percent: 0.0,
                label: "Getting GE-Proton…".into()
            }
        );
        assert_eq!(
            p[1],
            &ProgressMsg {
                phase: "proton".into(),
                percent: 50.0,
                label: "Downloading half".into()
            }
        );
        assert_eq!(
            toasts(&events),
            ["GE-Proton-T1 downloaded. Play will use it."]
        );
        let end = states(&events).pop().unwrap().clone();
        assert_eq!(
            end.proton_releases,
            Some(vec![ProtonRelease {
                tag: "GE-Proton-T2".into(),
                mb: 400
            }])
        );
        assert_eq!(
            h.config().proton_path(),
            h.proton.root.path().join("GE-Proton-T1").to_string_lossy()
        );
    }

    #[test]
    fn a_proton_download_blocks_installs_and_other_downloads_and_cancel_ends_it() {
        let mut h = H::new();
        *lock(&h.proton.mode) = Download::UntilCancelled;
        h.send(Command::DownloadProton("GE-Proton-T2".into()));
        let busy = h.state();
        assert!(busy.installing, "a Proton download is `installing` too");
        // The download itself runs on the job thread, which may not have reached it yet (F6: this read
        // raced and failed 2 runs in 8). Wait for it, bounded, before asking for a second one.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while h.proton.download_calls.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < end
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        h.send(Command::DownloadProton("GE-Proton-T1".into())); // ignored
        h.send(Command::Install); // ignored: no dialog
        let events = h.barrier();
        assert!(matches!(states(&events).last(), Some(s) if s.installing));
        assert!(h.requests.is_empty());
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 1);
        h.send(Command::CancelInstall);
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(toasts(&events), ["Proton download cancelled."]);
        assert_eq!(
            h.config().proton_path(),
            "",
            "a cancelled download changes nothing"
        );
    }

    #[test]
    fn close_cancels_a_running_proton_download() {
        let mut h = H::new();
        *lock(&h.proton.mode) = Download::UntilCancelled;
        h.send(Command::DownloadProton("GE-Proton-T2".into()));
        assert!(h.state().installing);
        h.send(Command::Close);
        h.expect_shutdown();
        assert!(h
            .log
            .iter()
            .any(|e| matches!(e, Event::Toast(t) if t == "Proton download cancelled.")));
    }

    #[test]
    fn a_failed_download_and_an_unknown_tag_are_said() {
        let mut h = H::new();
        *lock(&h.proton.mode) = Download::Fails;
        h.send(Command::DownloadProton("GE-Proton-T1".into()));
        // the failure text passes the scrubber like every other text
        let t = h.toast();
        assert_eq!(
            t,
            "Proton download failed: the server said no for WS Launcher CDN"
        );
        h.until(|e| matches!(e, Event::State(s) if !s.installing));
        h.send(Command::DownloadProton("GE-Proton-Nope".into()));
        let t = h.toast();
        assert_eq!(
            t,
            "Proton download failed: GE-Proton-Nope is not in the release list."
        );
    }

    #[test]
    fn play_with_no_proton_downloads_the_newest_then_plays() {
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let mut h = H::with_config(&format!(
            r#"{{"GameDirectory":{}}}"#,
            serde_json_string(&game.path().to_string_lossy())
        ));
        lock(&h.proton.installed).clear(); // nothing installed anywhere
        h.send(Command::Play);
        let events = h.until(|e| matches!(e, Event::Toast(t) if t.starts_with("Launching")));
        assert!(matches!(&events[0], Event::State(s) if s.installing));
        let p = progress_events(&events);
        assert_eq!(p[0].label, "No Proton found: getting GE-Proton…");
        assert_eq!(p[0].phase, "proton");
        assert_eq!(
            toasts(&events),
            [
                "GE-Proton-T2 downloaded.",
                "Launching WildStar through GE-Proton-T2 → bezgelor.com…"
            ]
        );
        assert_eq!(h.config().proton_path(), "", "stays on Automatic");
        let plays = lock(&h.plays).clone();
        assert_eq!(plays.len(), 1);
        assert_eq!(
            plays[0].proton_dir,
            h.proton.root.path().join("GE-Proton-T2").to_string_lossy()
        );
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_panic_in_the_proton_download_job_ends_the_job_says_so_and_a_new_download_is_accepted() {
        let mut h = H::new();
        *lock(&h.proton.mode) = Download::Panics;
        h.send(Command::DownloadProton("GE-Proton-T2".into()));
        assert!(h.state().installing);
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(
            toasts(&events),
            ["Proton download failed: an internal error stopped the download"]
        );
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 1);
        // not stuck: the next download is taken up, not silently ignored
        h.send(Command::DownloadProton("GE-Proton-T1".into()));
        assert!(h.state().installing, "a second job was accepted");
        h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn close_during_the_download_play_asked_for_starts_no_game() {
        let stops = Arc::new(AtomicUsize::new(0));
        let st = stops.clone();
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let mut h = H::build(
            Some(&format!(
                r#"{{"GameDirectory":{}}}"#,
                serde_json_string(&game.path().to_string_lossy())
            )),
            false,
            move |o| {
                o.stop_games = Arc::new(move || {
                    st.fetch_add(1, Ordering::SeqCst);
                });
            },
        );
        lock(&h.proton.installed).clear(); // no Proton: Play fetches one first
        *lock(&h.proton.mode) = Download::UntilReleased;
        h.send(Command::Play);
        assert!(h.state().installing);
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while h.proton.download_calls.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < end
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 1);
        h.send(Command::Close);
        // wait until Close ran stop_games, then let the (uncancellable) download finish
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while stops.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        h.proton.release.store(true, Ordering::SeqCst);
        h.expect_shutdown();
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert!(
            lock(&h.plays).is_empty(),
            "no game may start after Close: {:?}",
            lock(&h.plays)
        );
    }

    #[test]
    fn close_between_the_first_check_and_the_start_starts_no_game() {
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let stops = Arc::new(AtomicUsize::new(0));
        let st = stops.clone();
        let mut h = H::build(
            Some(&format!(
                r#"{{"GameDirectory":{}}}"#,
                serde_json_string(&game.path().to_string_lossy())
            )),
            false,
            move |o| {
                o.stop_games = Arc::new(move || {
                    st.fetch_add(1, Ordering::SeqCst);
                });
            },
        );
        h.barrier();
        // Play passes its first exit check, then waits inside the Proton lookup (the test holds that
        // lock); Close arrives in that window.
        let held = lock(&h.proton.installed);
        let finds_before = h.proton.find_calls.load(Ordering::SeqCst);
        h.send(Command::Play);
        // Wait until Play has really reached the Proton lookup (it counts the call before it blocks on the
        // lock) instead of sleeping and hoping it got there (audit controller-11).
        wait_until("Play to reach the Proton lookup", || {
            h.proton.find_calls.load(Ordering::SeqCst) > finds_before
        });
        h.send(Command::Close);
        wait_until("Close to stop the games", || {
            stops.load(Ordering::SeqCst) == 1
        });
        drop(held);
        h.expect_shutdown();
        assert!(
            lock(&h.plays).is_empty(),
            "a game started after Close: {:?}",
            lock(&h.plays)
        );
    }

    #[test]
    fn set_app_menu_saves_syncs_and_toasts_and_the_look_follows_the_entry() {
        let mut h = H::new();
        h.send(Command::SetAppMenu(true));
        let events = h.until(|e| matches!(e, Event::State(_)));
        assert_eq!(toasts(&events), ["WS Launcher is in your app menu."]);
        assert_eq!(states(&events)[0].app_menu, Some(true));
        assert!(h.config().app_menu);
        h.send(Command::SetLook("bezgelor".into()));
        h.state();
        h.send(Command::SetAppMenu(false));
        let events = h.until(|e| matches!(e, Event::State(_)));
        assert_eq!(toasts(&events), ["WS Launcher is out of your app menu."]);
        // startup entry (hidden), on, the look change, off
        let syncs = lock(&h.syncs).clone();
        assert_eq!(
            syncs,
            [
                (false, "nexus".to_string()),
                (true, "nexus".to_string()),
                (true, "bezgelor".to_string()),
                (false, "bezgelor".to_string())
            ]
        );
        *lock(&h.sync_result) = Err("no home".to_string());
        h.send(Command::SetAppMenu(true));
        let events = h.until(|e| matches!(e, Event::State(_)));
        assert_eq!(toasts(&events), ["App menu: no home"]);
    }
    // ---- the release listing, the download that plays, and automatic downloads (audit wave 2) ----------------

    #[test]
    fn a_listing_that_is_still_waiting_for_the_network_does_not_hold_up_exit() {
        let mut h = H::new();
        *lock(&h.proton.list_mode) = ListMode::BlocksIgnoringCancel;
        h.send(Command::ListProtonReleases);
        assert_eq!(
            h.state().proton_releases_note,
            "Looking for GE-Proton releases…"
        );
        wait_until("the listing to start", || {
            h.proton.list_calls.load(Ordering::SeqCst) == 1
        });
        h.send(Command::Close);
        // The listing cannot be interrupted, but it holds no controller handle: the event channel closes now,
        // not when the 20 s request ends (it is still blocked at this point).
        let t0 = std::time::Instant::now();
        h.expect_shutdown();
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "exit waited for the listing: {:?}",
            t0.elapsed()
        );
        assert!(
            !h.proton.list_release.load(Ordering::SeqCst),
            "the listing was still blocked when the controller ended"
        );
        h.proton.list_release.store(true, Ordering::SeqCst);
    }

    #[test]
    fn a_panic_in_the_listing_is_said_and_the_next_open_lists_again() {
        let mut h = H::new();
        *lock(&h.proton.list_mode) = ListMode::Panics;
        h.send(Command::ListProtonReleases);
        h.state();
        let failed = h.state();
        assert_eq!(
            failed.proton_releases_note,
            "Could not list GE-Proton releases: an internal error stopped the listing"
        );
        assert_eq!(failed.proton_releases, None);
        // The flag was reset: a second open starts a new listing and it works.
        *lock(&h.proton.list_mode) = ListMode::Normal;
        h.send(Command::ListProtonReleases);
        h.state();
        let ok = h.state();
        assert_eq!(ok.proton_releases_note, "");
        assert_eq!(ok.proton_releases.as_ref().map(Vec::len), Some(2));
        assert_eq!(h.proton.list_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn cancel_during_getting_proton_does_not_wait_for_a_listing_that_cannot_be_interrupted() {
        let mut h = H::new();
        *lock(&h.proton.list_mode) = ListMode::BlocksIgnoringCancel;
        h.send(Command::DownloadProton("GE-Proton-T2".into()));
        assert!(h.state().installing);
        wait_until("the listing to start", || {
            h.proton.list_calls.load(Ordering::SeqCst) == 1
        });
        let t0 = std::time::Instant::now();
        h.send(Command::CancelInstall);
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(toasts(&events), ["Proton download cancelled."]);
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "Cancel waited for the listing: {:?}",
            t0.elapsed()
        );
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 0);
        h.proton.list_release.store(true, Ordering::SeqCst);
    }

    #[test]
    fn the_game_starts_before_the_window_goes_idle_after_a_download_play_asked_for() {
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let mut h = H::with_config(&game_config(game.path()));
        lock(&h.proton.installed).clear();
        h.send(Command::Play);
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        let launching = events
            .iter()
            .position(|e| matches!(e, Event::Toast(t) if t.starts_with("Launching")))
            .expect("the game was started");
        let idle = events.len() - 1;
        assert!(
            launching < idle,
            "the window showed Play again before the game was started: {events:?}"
        );
        assert_eq!(lock(&h.plays).len(), 1);
        // Nothing after the idle state starts a second game (a Play click could only come after it).
        let events = h.barrier();
        assert!(!toasts(&events).iter().any(|t| t.starts_with("Launching")));
        assert_eq!(lock(&h.plays).len(), 1);
    }

    #[test]
    fn an_automatic_download_that_failed_is_not_started_again_by_the_next_play() {
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let mut h = H::with_config(&game_config(game.path()));
        lock(&h.proton.installed).clear();
        *lock(&h.proton.mode) = Download::Fails;
        h.send(Command::Play);
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(
            toasts(&events),
            ["Proton download failed: the server said no for WS Launcher CDN"]
        );
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 1);
        // The next Play does not fetch 500 MB again; it says why and where to go.
        h.send(Command::Play);
        let t = h.toast();
        assert!(
            t.starts_with("No Proton is installed, and getting GE-Proton failed earlier ("),
            "{t}"
        );
        assert!(t.contains("the server said no"), "{t}");
        assert!(t.ends_with("Cog → Proton to try the download again or to pick a Proton."));
        h.barrier();
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 1);
        assert!(lock(&h.plays).is_empty());
        // The cog's own download is still allowed, and a good one lifts the block.
        *lock(&h.proton.mode) = Download::Instant;
        h.send(Command::DownloadProton("GE-Proton-T1".into()));
        h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 2);
        // Back to Automatic with nothing installed: Play fetches one again, the block is gone.
        h.send(Command::SetProton("".into()));
        h.until(|e| matches!(e, Event::State(_)));
        lock(&h.proton.installed).clear();
        h.send(Command::Play);
        h.until(|e| matches!(e, Event::Toast(t) if t.starts_with("Launching")));
        assert_eq!(h.proton.download_calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn an_automatic_download_the_player_cancelled_is_not_counted_as_a_failure() {
        let game = tempfile::tempdir().unwrap();
        make_client(game.path());
        let mut h = H::with_config(&game_config(game.path()));
        lock(&h.proton.installed).clear();
        *lock(&h.proton.mode) = Download::UntilCancelled;
        h.send(Command::Play);
        assert!(h.state().installing);
        wait_until("the download to start", || {
            h.proton.download_calls.load(Ordering::SeqCst) == 1
        });
        h.send(Command::CancelInstall);
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(toasts(&events), ["Proton download cancelled."]);
        // Play tries again: the player stopped it, nothing failed.
        h.send(Command::Play);
        assert!(h.state().installing);
        wait_until("the second download to start", || {
            h.proton.download_calls.load(Ordering::SeqCst) == 2
        });
        h.send(Command::CancelInstall);
        h.until(|e| matches!(e, Event::State(s) if !s.installing));
    }

    #[test]
    fn a_drive_that_cannot_hold_protons_files_is_explained_once_per_run() {
        let (mut h, _g) = with_game("");
        *lock(&h.proton.notice) = Some(
            "The data folder (/mnt/x) is on a drive that does not allow symbolic links.".into(),
        );
        h.send(Command::Play);
        let events = h.until(|e| matches!(e, Event::Toast(t) if t.starts_with("Launching")));
        assert_eq!(
            toasts(&events),
            [
                "The data folder (/mnt/x) is on a drive that does not allow symbolic links.",
                "Launching WildStar through GE-Proton-Fake → bezgelor.com…"
            ]
        );
        // The second Play only launches.
        h.send(Command::Play);
        let events = h.until(|e| matches!(e, Event::Toast(t) if t.starts_with("Launching")));
        assert_eq!(
            toasts(&events),
            ["Launching WildStar through GE-Proton-Fake → bezgelor.com…"]
        );
    }

    #[test]
    fn a_download_from_the_cog_also_explains_a_drive_that_cannot_hold_protons_files() {
        let mut h = H::new();
        *lock(&h.proton.notice) = Some("Proton lives in the per-user folder.".into());
        h.send(Command::DownloadProton("GE-Proton-T1".into()));
        let events = h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(
            toasts(&events),
            [
                "Proton lives in the per-user folder.",
                "GE-Proton-T1 downloaded. Play will use it."
            ]
        );
    }
}

// ---- Wine (macOS) ------------------------------------------------------------------------------------

/// Stands in for the real Wine setup: no download, no processes.
#[cfg(target_os = "macos")]
struct FakeWine {
    ready: std::sync::atomic::AtomicBool,
    result: Result<(), String>,
    installs: AtomicUsize,
}

#[cfg(target_os = "macos")]
impl FakeWine {
    fn new(ready: bool, result: Result<(), String>) -> FakeWine {
        FakeWine {
            ready: ready.into(),
            result,
            installs: AtomicUsize::new(0),
        }
    }
}

#[cfg(target_os = "macos")]
impl WineOps for FakeWine {
    fn is_ready(&self, _data_root: &Path) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
    fn install(
        &self,
        _data_root: &Path,
        progress: &dyn Fn(f64, &str),
        _cancel: &wslauncher_core::CancelToken,
    ) -> Result<(), String> {
        self.installs.fetch_add(1, Ordering::SeqCst);
        progress(50.0, "Downloading Wine");
        if self.result.is_ok() {
            self.ready.store(true, Ordering::SeqCst);
        }
        self.result.clone()
    }
}

#[cfg(target_os = "macos")]
fn with_wine(game: &Path, wine: Arc<FakeWine>) -> H {
    let config = format!(
        r#"{{"GameDirectory":{}}}"#,
        serde_json_string(&game.to_string_lossy())
    );
    H::build(Some(&config), false, move |opts| opts.wine = wine)
}

#[cfg(target_os = "macos")]
#[test]
fn the_first_play_sets_wine_up_and_then_starts_the_game_once() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let wine = Arc::new(FakeWine::new(false, Ok(())));
    let mut h = with_wine(game.path(), wine.clone());
    h.send(Command::Play);
    assert!(h.toast().starts_with("Launching WildStar"));
    assert_eq!(lock(&h.plays).len(), 1);
    h.send(Command::Play);
    h.toast();
    assert_eq!(lock(&h.plays).len(), 2);
    assert_eq!(wine.installs.load(Ordering::SeqCst), 1, "set up once");
}

#[cfg(target_os = "macos")]
#[test]
fn a_failed_wine_setup_is_said_starts_nothing_and_can_be_tried_again() {
    let game = tempfile::tempdir().unwrap();
    make_client(game.path());
    let wine = Arc::new(FakeWine::new(false, Err("no internet".into())));
    let mut h = with_wine(game.path(), wine.clone());
    for n in 1..=2 {
        h.send(Command::Play);
        assert_eq!(h.toast(), "Wine setup failed: no internet");
        h.until(|e| matches!(e, Event::State(s) if !s.installing));
        assert_eq!(wine.installs.load(Ordering::SeqCst), n);
    }
    assert!(lock(&h.plays).is_empty());
}

/// The real thing, for a Mac with a desktop session: downloads Wine (230 MB) into a temporary data folder,
/// starts the game, leaves it running for 40 seconds and closes the launcher, which must close the game.
/// `WSLAUNCHER_TEST_GAME=<game folder> WSLAUNCHER_HELPER_EXE=<exe> cargo test real_wine -- --ignored --nocapture`
#[cfg(target_os = "macos")]
#[test]
#[ignore = "downloads Wine and starts the real game"]
fn real_wine_from_nothing_to_a_running_game_and_back() {
    let game = PathBuf::from(std::env::var_os("WSLAUNCHER_TEST_GAME").expect("the game folder"));
    let config = format!(
        r#"{{"GameDirectory":{}}}"#,
        serde_json_string(&game.to_string_lossy())
    );
    let h = H::build(Some(&config), false, |opts| {
        let real = ControllerOptions::with_portable(opts.portable.clone(), None);
        opts.play = real.play;
        opts.stop_games = real.stop_games;
        opts.wine = real.wine;
    });
    let launch_log = h.data().join("runtime").join("launch.log");
    let began = std::time::Instant::now();
    h.send(Command::Play);
    // longer than `WAIT`: poll the events until the first toast
    let toast = loop {
        match h.link.evt_rx.recv_timeout(Duration::from_secs(600)) {
            Ok(Event::Toast(t)) => break t,
            Ok(Event::Progress(p)) => eprintln!("{:5.1}% {}", p.percent, p.label),
            Ok(_) => {}
            Err(e) => panic!("no answer: {e}"),
        }
    };
    eprintln!("{toast} (after {:?})", began.elapsed());
    assert!(toast.starts_with("Launching WildStar"), "{toast}");
    std::thread::sleep(Duration::from_secs(40));
    let log = std::fs::read_to_string(&launch_log).unwrap();
    eprintln!("{log}");
    assert!(log.contains("window shown"), "{log}");
    assert!(!log.contains("client exited"), "{log}");
    let wine = || {
        let ps = std::process::Command::new("/usr/bin/pgrep")
            .args(["-f", &h.data().join("wine").to_string_lossy()])
            .output()
            .unwrap();
        String::from_utf8(ps.stdout).unwrap()
    };
    assert!(!wine().is_empty(), "Wine is running");
    h.send(Command::Close);
    wait_until("Wine is gone", || wine().is_empty());
}
