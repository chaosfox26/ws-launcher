//! Developer helpers driven by environment variables (only the UI reads them):
//!   WSLAUNCHER_WINDOW_POS=x,y            initial window position (logical px)
//!   WSLAUNCHER_SCREENSHOT=<a.png>        after WSLAUNCHER_EXIT_AFTER_FRAMES frames: screenshot, save the PNG, exit
//!   WSLAUNCHER_EXIT_AFTER_FRAMES=<n>     frames to run (without WSLAUNCHER_SCREENSHOT the window just closes then)
//!   WSLAUNCHER_DEMO_SCRIPT=menu,source   words that open menus/panels once the first state has arrived:
//!                                menu, gamedir, source, lang, server, proton, look, selectlang,
//!                                selectproton. The demo controller reads the same variable for its
//!                                own behaviour words.
//! Several screenshots in one run (so one window shows many states): put `;` between paths in
//! WSLAUNCHER_SCREENSHOT and `/` between stages in WSLAUNCHER_DEMO_SCRIPT. Each stage lasts WSLAUNCHER_STAGE_MS (default 700),
//! starts with the menu folded, then applies its words (the demo controller moves to the same stage).

use super::app::MenuState;
use super::logic;
use crate::model::Command;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// The first frames are left alone so the first state can arrive.
const WARMUP: u64 = 3;

pub struct Dev {
    pub window_pos: Option<(f32, f32)>,
    shots: Vec<PathBuf>,
    exit_after: Option<u64>,
    stage_s: f64,
    active: bool,
    frames: u64,
    t0: Option<f64>,
    stages: Vec<Vec<String>>,
    applied: Option<usize>,
    shot_requested: Option<usize>,
    shot_done: Arc<AtomicBool>,
}

impl Dev {
    /// No dev helpers at all (tests).
    #[cfg(test)]
    pub fn off() -> Dev {
        Dev {
            window_pos: None,
            shots: vec![],
            exit_after: None,
            stage_s: 0.7,
            active: false,
            frames: 0,
            t0: None,
            stages: vec![vec![]],
            applied: None,
            shot_requested: None,
            shot_done: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn from_env() -> Dev {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let exit_after: Option<u64> =
            var("WSLAUNCHER_EXIT_AFTER_FRAMES").and_then(|v| v.trim().parse().ok());
        let shots: Vec<PathBuf> = var("WSLAUNCHER_SCREENSHOT")
            .map(|v| {
                v.split(';')
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        let stages = var("WSLAUNCHER_DEMO_SCRIPT")
            .map(|v| logic::script_stages(&v))
            .unwrap_or_else(|| vec![vec![]]);
        let stage_ms = logic::parse_stage_ms(var("WSLAUNCHER_STAGE_MS").as_deref());
        Dev {
            window_pos: var("WSLAUNCHER_WINDOW_POS").and_then(|v| logic::parse_pos(&v)),
            active: exit_after.is_some() || !shots.is_empty(),
            exit_after,
            stage_s: stage_ms / 1000.0,
            shots,
            frames: 0,
            t0: None,
            stages,
            applied: None,
            shot_requested: None,
            shot_done: Arc::new(AtomicBool::new(false)),
        }
    }

    fn staged(&self) -> bool {
        self.stages.len() > 1 || self.shots.len() > 1
    }

    fn stage_index(&self, now: f64) -> usize {
        match (self.staged(), self.t0) {
            (true, Some(t0)) => {
                (((now - t0) / self.stage_s).max(0.0) as usize).min(self.stages.len().max(1) - 1)
            }
            _ => 0,
        }
    }

    /// Open the menu/panels named by the current stage once the first state has arrived.
    pub fn apply_script_once(
        &mut self,
        now: f64,
        have_state: bool,
        menu: &mut MenuState,
        tx: &Sender<Command>,
    ) {
        // no script: leave the menu alone (the reset below would close it on every normal start)
        if self.stages.iter().all(Vec::is_empty) {
            return;
        }
        let s = self.stage_index(now);
        if !have_state || self.frames < WARMUP || s >= self.stages.len() || self.applied == Some(s)
        {
            return;
        }
        self.applied = Some(s);
        if s > 0 {
            // tell the demo controller to move on to this stage's behaviour flags
            let _ = tx.send(Command::Connected);
        }
        menu.open = false;
        menu.panels = Default::default();
        menu.select_open = None;
        for w in &self.stages[s] {
            match w.as_str() {
                "menu" => menu.open = true,
                "gamedir" => {
                    menu.open = true;
                    menu.panels.gamedir = true;
                }
                "source" => {
                    menu.open = true;
                    menu.panels.source = true;
                    let _ = tx.send(Command::ProbeCdn);
                }
                "lang" => {
                    menu.open = true;
                    menu.panels.lang = true;
                }
                "server" => {
                    menu.open = true;
                    menu.panels.server = true;
                }
                "proton" => {
                    menu.open = true;
                    menu.panels.proton = true;
                    let _ = tx.send(Command::ListProtonReleases);
                }
                "look" => {
                    menu.open = true;
                    menu.panels.look = true;
                }
                "about" => {
                    menu.open = true;
                    menu.panels.about = true;
                }
                "selectlang" => {
                    menu.open = true;
                    menu.panels.lang = true;
                    menu.select_open = Some("lang");
                }
                "selectproton" => {
                    menu.open = true;
                    menu.panels.proton = true;
                    menu.select_open = Some("proton");
                }
                _ => {}
            }
        }
    }

    pub fn wants_repaint(&self) -> bool {
        self.active
    }

    fn request_shot(&mut self, ctx: &egui::Context, s: usize) {
        let path = match self.shots.get(s).or_else(|| self.shots.first()) {
            Some(p) if s < self.shots.len() => p.clone(),
            Some(base) => {
                let stem = base
                    .file_stem()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                base.with_file_name(format!("{stem}_{s}.png"))
            }
            None => return,
        };
        self.shot_requested = Some(s);
        self.shot_done.store(false, Ordering::SeqCst);
        let done = self.shot_done.clone();
        ctx.request_screenshot(move |img| {
            save_png(&path, &img);
            done.store(true, Ordering::SeqCst);
        });
    }

    /// Count frames; take the screenshots / exit when asked.
    pub fn after_frame(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        self.frames += 1;
        if self.frames == WARMUP {
            self.t0 = Some(now);
        }
        if !self.active {
            return;
        }
        let last = self.stages.len().max(1) - 1;
        if !self.staged() {
            let n = self.exit_after.unwrap_or(30);
            if self.frames < n {
                return;
            }
            if self.shots.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if self.shot_requested.is_none() {
                self.request_shot(ctx, 0);
            } else if self.shot_done.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        let Some(t0) = self.t0 else { return };
        let s = self.stage_index(now);
        // shoot just before the stage ends
        let due = t0 + (s as f64 + 1.0) * self.stage_s - 0.06;
        let started = self.shot_requested.is_some_and(|p| p >= s);
        if now >= due && !started && !self.shots.is_empty() {
            self.request_shot(ctx, s);
        }
        let end = t0 + (last as f64 + 1.0) * self.stage_s;
        let finished = if self.shots.is_empty() {
            now >= end
        } else {
            self.shot_requested == Some(last) && self.shot_done.load(Ordering::SeqCst)
        };
        if finished {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn save_png(path: &std::path::Path, img: &egui::ColorImage) {
    let (w, h) = (img.width() as u32, img.height() as u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for p in img.pixels() {
        let [r, g, b, a] = p.to_srgba_unmultiplied();
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    match image::RgbaImage::from_raw(w, h, rgba) {
        Some(buf) => {
            if let Err(e) = buf.save(path) {
                eprintln!("WSLAUNCHER_SCREENSHOT: cannot save {}: {e}", path.display());
            }
        }
        None => eprintln!("WSLAUNCHER_SCREENSHOT: bad image size"),
    }
}
