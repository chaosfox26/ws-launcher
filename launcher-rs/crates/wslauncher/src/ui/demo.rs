//! Fake controller for looking at the UI without the real backend (`WSLauncher --ui-demo`).
//! It answers every `Command` plausibly: source modes, CDN probe, an install progress animation that can
//! be cancelled, toasts, dialog requests and (Linux) Proton rows.
//!
//! `WSLAUNCHER_DEMO_SCRIPT` words understood here (the UI reads the same variable for menus/panels):
//! `install` (a frozen install at 37% so a screenshot is stable), `toast`, `confirm`, `offline`,
//! `noclient`, `bezgelor`, `custom`, `mirror`, `win` (hide the Linux-only rows), `longtoast`.
//! All paths in here are made-up placeholders.

use super::logic;
use crate::model::{
    Command, Event, HostOp, HostReply, HostRequest, HostResult, ProgressMsg, ProtonOption,
    ProtonRelease, State, UiLink,
};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEMO_GAME_DIR: &str = "/demo/Games/WildStar";
const DEMO_MIRROR: &str = "/demo/mirrors/wildstar";
const DEMO_PROTON_DIR: &str = "/demo/proton";

pub fn start(wake: Arc<dyn Fn() + Send + Sync>) -> UiLink {
    let (cmd_tx, cmd_rx) = channel::<Command>();
    let (evt_tx, evt_rx) = channel::<Event>();
    std::thread::Builder::new()
        .name("ui-demo".into())
        .spawn(move || Demo::new(evt_tx, wake).run(cmd_rx))
        .expect("demo thread starts");
    UiLink { cmd_tx, evt_rx }
}

#[derive(Clone, Debug)]
enum Pending {
    GameDir,
    Mirror,
    InstallFolder,
    InstallConfirm(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum JobKind {
    Install,
    Proton,
}

struct Job {
    kind: JobKind,
    pct: f64,
    frozen: bool,
    tag: String,
}

struct Demo {
    tx: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
    state: State,
    script: Vec<String>,
    stages: Vec<Vec<String>>,
    stage: usize,
    connects: u32,
    pending: HashMap<String, Pending>,
    next_id: u32,
    job: Option<Job>,
    probe_done_at: Option<Instant>,
    releases_at: Option<Instant>,
    linux_rows: bool,
    installed_proton: Vec<String>,
}

impl Demo {
    fn new(tx: Sender<Event>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let stages = std::env::var("WSLAUNCHER_DEMO_SCRIPT")
            .map(|v| logic::script_stages(&v))
            .unwrap_or_else(|_| vec![vec![]]);
        Self::build(tx, wake, stages, 0)
    }

    /// A fresh demo whose behaviour flags are the words of stage `stage` (a dev screenshot run walks the
    /// stages; every `Connected` after the first one moves to the next stage).
    fn build(
        tx: Sender<Event>,
        wake: Arc<dyn Fn() + Send + Sync>,
        stages: Vec<Vec<String>>,
        stage: usize,
    ) -> Self {
        let script = stages.get(stage).cloned().unwrap_or_default();
        let has = |w: &str| script.iter().any(|x| x == w);
        let linux_rows = cfg!(target_os = "linux") && !has("win");
        let state = State {
            game_directory: Some(DEMO_GAME_DIR.to_string()),
            client_found: !has("noclient"),
            installing: false,
            host: "bezgelor.com".to_string(),
            server_mode: "bezgelor".to_string(),
            custom_host: String::new(),
            source_mode: if has("custom") {
                "custom"
            } else if has("mirror") {
                "mirror"
            } else {
                "cdn"
            }
            .to_string(),
            custom_source_url: if has("custom") {
                "https://example.org/wildstar-16042/".to_string()
            } else {
                String::new()
            },
            language: "en".to_string(),
            look: if has("bezgelor") { "bezgelor" } else { "nexus" }.to_string(),
            app_menu: linux_rows.then_some(false),
            mirror_root: if has("mirror") {
                DEMO_MIRROR.to_string()
            } else {
                String::new()
            },
            mirror_ready: has("mirror"),
            mirror_note: if has("mirror") { "Ready" } else { "Not set" }.to_string(),
            cdn_available: true,
            cdn_status: "checking".to_string(),
            cdn_ms: 0,
            cdn_detail: String::new(),
            source_problem: None,
            proton_path: String::new(),
            proton_active: "GE-Proton11-19".to_string(),
            proton_options: linux_rows.then(|| {
                vec![
                    ProtonOption {
                        path: format!("{DEMO_PROTON_DIR}/GE-Proton11-19"),
                        label: "GE-Proton11-19 — downloaded".into(),
                    },
                    ProtonOption {
                        path: format!("{DEMO_PROTON_DIR}/proton-demo"),
                        label: "proton-demo (11.0) — system".into(),
                    },
                ]
            }),
            proton_releases: None,
            proton_releases_note: String::new(),
        };
        Demo {
            tx,
            wake,
            state,
            script,
            stages,
            stage,
            connects: 0,
            pending: HashMap::new(),
            next_id: 1,
            job: None,
            probe_done_at: None,
            releases_at: None,
            linux_rows,
            installed_proton: vec![],
        }
    }

    fn has(&self, w: &str) -> bool {
        self.script.iter().any(|x| x == w)
    }

    fn emit(&self, ev: Event) {
        let _ = self.tx.send(ev);
        (self.wake)();
    }

    fn push_state(&self) {
        self.emit(Event::State(Box::new(self.state.clone())));
    }

    fn toast(&self, t: &str) {
        self.emit(Event::Toast(t.to_string()));
    }

    fn progress(&self, phase: &str, percent: f64, label: &str) {
        self.emit(Event::Progress(ProgressMsg {
            phase: phase.into(),
            percent,
            label: label.into(),
        }));
    }

    fn ask(&mut self, op: HostOp, p: Pending) {
        let id = format!("{:032x}", self.next_id);
        self.next_id += 1;
        self.pending.insert(id.clone(), p);
        self.emit(Event::Host(HostRequest { id, op }));
    }

    fn start_probe(&mut self) {
        self.state.cdn_status = "checking".into();
        self.state.cdn_ms = 0;
        self.state.cdn_detail = String::new();
        self.push_state();
        let ms = if self.script.is_empty() && self.stages.len() <= 1 {
            700
        } else {
            150
        };
        self.probe_done_at = Some(Instant::now() + Duration::from_millis(ms));
    }

    fn finish_probe(&mut self) {
        if self.has("offline") {
            self.state.cdn_status = "offline".into();
            self.state.cdn_ms = 0;
            self.state.cdn_detail = "no reply in 8 s".into();
        } else {
            self.state.cdn_status = "live".into();
            self.state.cdn_ms = 142;
            self.state.cdn_detail = "build 16042 · 103 files · 17.7 GB".into();
        }
        self.push_state();
    }

    fn run(mut self, rx: Receiver<Command>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Close) => break,
                Ok(cmd) => self.handle(cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.tick();
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.probe_done_at.is_some_and(|t| now >= t) {
            self.probe_done_at = None;
            self.finish_probe();
        }
        if self.releases_at.is_some_and(|t| now >= t) {
            self.releases_at = None;
            self.state.proton_releases_note = String::new();
            let all = [("GE-Proton11-20", 480u32), ("GE-Proton11-21", 481)];
            self.state.proton_releases = Some(
                all.iter()
                    .filter(|(t, _)| !self.installed_proton.contains(&t.to_string()))
                    .map(|(t, mb)| ProtonRelease {
                        tag: t.to_string(),
                        mb: *mb,
                    })
                    .collect(),
            );
            self.push_state();
        }
        self.tick_job();
    }

    fn tick_job(&mut self) {
        let Some(job) = &mut self.job else { return };
        if job.frozen {
            return;
        }
        job.pct += 0.6;
        let pct = job.pct;
        let (kind, tag) = (job.kind, job.tag.clone());
        if pct >= 100.0 {
            self.finish_job();
            return;
        }
        match kind {
            JobKind::Install => {
                if pct < 3.0 {
                    self.progress("prepare", pct, "Reading mirror manifest…");
                } else if pct < 70.0 {
                    let done = 17.7 * (pct - 3.0) / 67.0;
                    self.progress(
                        "download",
                        (pct - 3.0) / 67.0 * 100.0,
                        &format!("Downloading data.pack · {done:.1} / 17.7 GB · 52 MB/s"),
                    );
                } else {
                    self.progress("compile", (pct - 70.0) / 30.0 * 100.0, "Compiling client…");
                }
            }
            JobKind::Proton => {
                if pct < 80.0 {
                    let mb = (480.0 * pct / 80.0) as u32;
                    self.progress("proton", pct, &format!("Downloading {tag}: {mb} of 480 MB"));
                } else {
                    self.progress("proton", pct, &format!("Unpacking {tag}…"));
                }
            }
        }
    }

    fn finish_job(&mut self) {
        let Some(job) = self.job.take() else { return };
        self.state.installing = false;
        match job.kind {
            JobKind::Install => {
                self.progress("done", 100.0, "Install complete.");
                self.state.client_found = true;
                self.push_state();
                self.toast("Compiled a clean WildStar 16042 install. Press Play to launch against bezgelor.com.");
            }
            JobKind::Proton => {
                self.progress("proton", 100.0, &format!("{} is ready.", job.tag));
                self.installed_proton.push(job.tag.clone());
                if let Some(opts) = &mut self.state.proton_options {
                    opts.push(ProtonOption {
                        path: format!("{DEMO_PROTON_DIR}/{}", job.tag),
                        label: format!("{} — downloaded", job.tag),
                    });
                }
                self.state.proton_active = job.tag.clone();
                self.state.proton_releases = Some(vec![]);
                self.push_state();
                self.toast(&format!("{} downloaded. Play will use it.", job.tag));
            }
        }
    }

    fn start_job(&mut self, kind: JobKind, tag: &str, frozen: bool) {
        self.state.installing = true;
        self.job = Some(Job {
            kind,
            pct: if frozen { 37.0 } else { 0.0 },
            frozen,
            tag: tag.to_string(),
        });
        self.push_state();
        match kind {
            JobKind::Install => {
                if frozen {
                    self.progress(
                        "download",
                        37.0,
                        "Downloading data.pack · 6.1 / 17.7 GB · 52 MB/s",
                    );
                } else {
                    self.progress("prepare", 0.0, "Reading mirror manifest…");
                }
            }
            JobKind::Proton => self.progress("proton", 0.0, "Getting GE-Proton…"),
        }
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Connected => {
                if self.connects > 0 && self.stages.len() > 1 {
                    // a dev screenshot run asks for the next stage: start over with its flags
                    let next = (self.stage + 1).min(self.stages.len() - 1);
                    let (tx, wake, stages, n) = (
                        self.tx.clone(),
                        self.wake.clone(),
                        self.stages.clone(),
                        self.connects + 1,
                    );
                    *self = Demo::build(tx, wake, stages, next);
                    self.connects = n;
                } else {
                    self.connects += 1;
                }
                self.push_state();
                self.start_probe();
                self.run_script_on_connect();
            }
            Command::Close => {}
            Command::PickGameDir => {
                let start = self.state.game_directory.clone().unwrap_or_default();
                self.ask(
                    HostOp::PickFolder {
                        title: "Pick your WildStar folder (an existing install to Play, or an empty folder to Install into)".into(),
                        start,
                    },
                    Pending::GameDir,
                );
            }
            Command::PickMirror => {
                self.ask(
                    HostOp::PickFolder {
                        title: "Choose the mirror folder Install compiles from (holds 16042, layouts, blocks.pack and blocks.idx)".into(),
                        start: self.state.mirror_root.clone(),
                    },
                    Pending::Mirror,
                );
            }
            Command::ClearDownloadCache => {
                self.toast("There is no downloaded game data to remove.")
            }
            Command::SetLanguage(l) => self.state.language = logic::language_value(&l).to_string(),
            Command::SetSourceMode(m) => {
                if m != "custom" && m != "mirror" && self.state.cdn_status == "offline" {
                    self.toast("The WS Launcher CDN is not serving right now.");
                } else {
                    self.state.source_mode = m.clone();
                    if m == "cdn" {
                        self.start_probe();
                    } else {
                        self.push_state();
                    }
                }
            }
            Command::ProbeCdn => {
                if self.probe_done_at.is_none() && self.state.cdn_status != "live" {
                    self.start_probe();
                }
            }
            Command::SetSourceUrl(u) => self.state.custom_source_url = u,
            Command::SetHost(h) => {
                let host = h
                    .trim()
                    .trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_end_matches('/')
                    .to_string();
                if host.is_empty() {
                    self.toast("Enter a server address.");
                } else {
                    self.state.custom_host = host.clone();
                    if self.state.server_mode == "custom" {
                        self.state.host = host.clone();
                    }
                    self.push_state();
                    self.toast(&format!("Server set to {host}."));
                }
            }
            Command::SetServerMode(m) => {
                self.state.server_mode = m;
                self.state.host =
                    if self.state.server_mode == "custom" && !self.state.custom_host.is_empty() {
                        self.state.custom_host.clone()
                    } else {
                        "bezgelor.com".to_string()
                    };
                self.push_state();
            }
            Command::OpenRegister => {
                self.toast("Demo: Register would open https://bezgelor.com/register")
            }
            Command::SetProton(p) => {
                self.state.proton_path = p.clone();
                let name = self
                    .state
                    .proton_options
                    .as_ref()
                    .and_then(|o| o.iter().find(|o| o.path == p))
                    .map(|o| o.path.rsplit('/').next().unwrap_or("").to_string());
                if let Some(name) = name {
                    self.state.proton_active = name.clone();
                    self.push_state();
                    self.toast(&format!("Proton: {name}. Play will use it."));
                } else {
                    self.push_state();
                    self.toast("Proton: automatic (GE-Proton11-19).");
                }
            }
            Command::ListProtonReleases => {
                self.state.proton_releases_note = "Looking for GE-Proton releases…".into();
                self.push_state();
                self.releases_at = Some(Instant::now() + Duration::from_millis(800));
            }
            Command::DownloadProton(tag) => {
                if self.job.is_none() {
                    self.start_job(JobKind::Proton, &tag, false);
                }
            }
            Command::SetLook(l) => {
                self.state.look = logic::look_value(logic::look_of(&l)).to_string();
                self.push_state();
            }
            Command::SetAppMenu(on) => {
                self.state.app_menu = Some(on);
                self.push_state();
                self.toast(if on {
                    "WS Launcher is in your app menu."
                } else {
                    "WS Launcher is out of your app menu."
                });
            }
            Command::Install => {
                if self.job.is_some() {
                    return;
                }
                if self.has("install") {
                    // script: jump straight to a frozen install
                    self.start_job(JobKind::Install, "", true);
                    return;
                }
                self.ask(
                    HostOp::PickFolder {
                        title: "Choose the folder to install into. An empty folder is expected."
                            .into(),
                        start: self.state.game_directory.clone().unwrap_or_default(),
                    },
                    Pending::InstallFolder,
                );
            }
            Command::CancelInstall => {
                if self.job.take().is_some() {
                    self.state.installing = false;
                    self.push_state();
                    self.toast("Install canceled.");
                }
            }
            Command::Play => {
                let host = self.state.host.clone();
                if !self.state.client_found {
                    self.toast("No client found. Open the cog → Game Directory to pick an install, or Install one.");
                } else if self.linux_rows {
                    self.toast(&format!(
                        "Launching WildStar through {} → {host}…",
                        self.state.proton_active
                    ));
                } else {
                    self.toast(&format!("Launching WildStar → {host}…"));
                }
            }
            Command::HostReply(r) => self.host_reply(r),
        }
    }

    fn host_reply(&mut self, r: HostReply) {
        let Some(p) = self.pending.remove(&r.id) else {
            return;
        };
        match (p, r.result) {
            (Pending::GameDir, HostResult::Path(path)) => {
                self.state.client_found = path.to_lowercase().contains("wildstar");
                self.state.game_directory = Some(path);
                self.push_state();
                if !self.state.client_found {
                    self.toast(
                        "No client here yet — hit Install to put WildStar into this folder.",
                    );
                }
            }
            (Pending::Mirror, HostResult::Path(path)) => {
                self.state.mirror_root = path;
                self.state.mirror_ready = true;
                self.state.mirror_note = "Ready".into();
                self.push_state();
                self.toast("Mirror set. Install will compile from it.");
            }
            (Pending::InstallFolder, HostResult::Path(dir)) => {
                let text = if self.state.source_mode == "mirror" {
                    format!(
                        "Install WildStar into:\n\n{dir}\n\nFrom mirror:\n{}\n\nThis writes about 18.2 GB and takes a few minutes.",
                        self.state.mirror_root
                    )
                } else {
                    format!(
                        "Install WildStar into:\n\n{dir}\n\nDownloads 17.7 GB of the 17.7 GB game data from the WS Launcher CDN, checks it, then builds the client (about 17.7 GB, with English, German and French). The download resumes if it is interrupted."
                    )
                };
                self.ask(
                    HostOp::Confirm {
                        title: "Install".into(),
                        text,
                    },
                    Pending::InstallConfirm(dir),
                );
            }
            (Pending::InstallFolder, HostResult::Cancelled) => {
                self.toast("No install directory was chosen.")
            }
            (Pending::InstallConfirm(dir), HostResult::Confirmed(true)) => {
                self.state.game_directory = Some(dir);
                self.start_job(JobKind::Install, "", false);
            }
            (Pending::InstallConfirm(_), HostResult::Confirmed(false)) => {
                self.toast("Install canceled.")
            }
            _ => {}
        }
    }

    fn run_script_on_connect(&mut self) {
        if self.has("toast") {
            self.toast("Mirror set. Install will compile from it.");
        }
        if self.has("longtoast") {
            self.toast(&format!(
                "Mirror at {DEMO_MIRROR} cannot be used: No 16042/ folder — this is not a mirror. Cog → Source to change it."
            ));
        }
        if self.has("confirm") {
            self.ask(
                HostOp::Confirm {
                    title: "Install".into(),
                    text: format!(
                        "Install WildStar into:\n\n{DEMO_GAME_DIR}\n\nFrom mirror:\n{DEMO_MIRROR}\n\nThis writes about 18.2 GB and takes a few minutes."
                    ),
                },
                Pending::InstallConfirm(DEMO_GAME_DIR.into()),
            );
        }
        if self.has("install") {
            self.start_job(JobKind::Install, "", true);
        }
    }
}
