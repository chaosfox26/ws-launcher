//! The gear menu (SPEC-C 6.8, 7): rows, sub-panels, selects, text fields, the CDN status pill and tag.

use super::app::App;
use super::icons::{self, Icon};
use super::logic::{self, GameDirStatus, SourceMode};
use super::paint;
use super::theme::*;
use super::widgets::{self, lh, pointer_cursor};
use crate::model::Command;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, Id, Margin, Order, Rect, Response, Sense, Stroke,
    TextFormat, Ui, Vec2,
};
use egui::text::LayoutJob;

const PANEL_X: f32 = 9.0;
const PANEL_W: f32 = 188.0;
const INDENT: f32 = 24.0;
const CHILD_W: f32 = 164.0;

/// Reserve a full-width (204) strip of height `h`; returns the strip and the response for `sense`.
/// Clickable widgets in this window use `Sense::CLICK`, never `Sense::click()`: the latter is keyboard
/// focusable, so Tab would land on a row or button and Enter or Space would then press it.
fn strip(ui: &mut Ui, h: f32, sense: Sense) -> (Rect, Response) {
    ui.allocate_exact_size(vec2(MENU_ROW_W, h), sense)
}

fn gap(ui: &mut Ui, h: f32) {
    if h > 0.0 {
        ui.allocate_exact_size(vec2(MENU_ROW_W, h), Sense::hover());
    }
}

impl App {
    pub(super) fn draw_menu(&mut self, ctx: &egui::Context) {
        if !self.menu.open {
            return;
        }
        egui::Area::new(Id::unique("wsl-menu"))
            .order(Order::Foreground)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(pos2(MENU_RIGHT, MENU_BOTTOM))
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(MENU_BG)
                    .stroke(Stroke::new(1.0, MENU_BORDER))
                    .corner_radius(9)
                    .inner_margin(Margin::same(5))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 20],
                        blur: 50,
                        spread: 0,
                        color: Color32::from_black_alpha(153),
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ui.spacing_mut().scroll = egui::style::ScrollStyle {
                            floating_allocated_width: 0.0,
                            bar_width: 6.0,
                            floating_width: 4.0,
                            ..egui::style::ScrollStyle::thin()
                        };
                        ui.set_width(MENU_ROW_W);
                        // an Area's content may only grow to last frame's size, so give the scroll
                        // area its own room: it then shrinks to the content or scrolls past 556
                        let room = Rect::from_min_size(
                            ui.next_widget_position(),
                            vec2(MENU_ROW_W, MENU_MAX_H - 12.0),
                        );
                        ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("wsl-menu-scroll")
                                .max_width(MENU_ROW_W)
                                .max_height(MENU_MAX_H - 12.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_min_width(MENU_ROW_W);
                                    ui.set_max_width(MENU_ROW_W);
                                    self.menu_rows(ui);
                                });
                        });
                    });
            });
    }

    fn menu_rows(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let s = self.state.clone();

        // 1. Game Directory
        let r = self.row(
            ui,
            Icon::GameDir,
            "Game Directory",
            "Where WildStar is installed",
        );
        if r.clicked() {
            self.menu.panels.gamedir = true;
            self.send(Command::PickGameDir);
        }
        if self.menu.panels.gamedir {
            self.panel_gamedir(ui, &s);
        }

        // 2. Source
        let r = self.row(
            ui,
            Icon::Source,
            "Source",
            "Where Install downloads the game",
        );
        if r.clicked() {
            // folding hides the URL field before it could report that it lost the keyboard
            self.flush_and_drop_field_focus(&ctx);
            self.menu.panels.source = !self.menu.panels.source;
            if self.menu.panels.source {
                self.send(Command::ProbeCdn);
                self.menu.scroll_cdn = true;
            }
        }
        if self.menu.panels.source {
            self.panel_source(ui, &s);
        }

        // 3. Install a client
        let r = self.row(
            ui,
            Icon::Install,
            "Install a client",
            "Compile a fresh copy into a folder you choose",
        );
        if r.clicked() {
            self.close_menu(&ctx);
            // the same guard as the footer button, so the two cannot queue two Installs
            let now = ctx.input(|i| i.time);
            if logic::primary_click_accepted(logic::ButtonMode::Install, self.last_primary, now) {
                self.last_primary = Some(now);
                self.send(Command::Install);
            }
            return;
        }

        // 4. Language
        let r = self.row(ui, Icon::Language, "Language", "What the client starts in");
        if r.clicked() {
            self.menu.panels.lang = !self.menu.panels.lang;
        }
        if self.menu.panels.lang {
            self.panel_language(ui);
        }

        // 5. Server
        let sub = logic::server_row_sub(self.server_custom, &self.menu.host_saved);
        let r = self.row(ui, Icon::Server, "Server", &sub);
        if r.clicked() {
            // folding hides the host field before it could report that it lost the keyboard
            self.flush_and_drop_field_focus(&ctx);
            self.menu.panels.server = !self.menu.panels.server;
            if self.menu.panels.server && self.server_custom {
                self.menu.focus_server = true;
            }
        }
        if self.menu.panels.server {
            self.panel_server(ui);
        }

        // 6. Proton (Linux build: the state carries the list)
        if s.proton_options.is_some() {
            let sub = logic::proton_sub(&s);
            let r = self.row(ui, Icon::Proton, "Proton", &sub);
            if r.clicked() {
                self.menu.panels.proton = !self.menu.panels.proton;
                if self.menu.panels.proton {
                    self.send(Command::ListProtonReleases);
                }
            }
            if self.menu.panels.proton {
                self.panel_proton(ui, &s);
            }
        }

        // 7. Look
        let sub = logic::look_sub(self.look);
        let r = self.row(ui, Icon::Look, "Look", sub);
        if r.clicked() {
            self.menu.panels.look = !self.menu.panels.look;
        }
        if self.menu.panels.look {
            self.panel_look(ui);
        }

        // 8. App menu (Linux build)
        if let Some(in_menu) = s.app_menu {
            let r = self.row(ui, Icon::AppMenu, "App menu", logic::appmenu_sub(in_menu));
            if r.clicked() {
                self.send(Command::SetAppMenu(!in_menu));
            }
        }

        // 9. About / Licences: copyright, no warranty, the AGPL (release-licence-notices-4)
        let r = self.row(ui, Icon::About, "About / Licences", logic::ABOUT_SUB);
        if r.clicked() {
            self.menu.panels.about = !self.menu.panels.about;
        }
        if self.menu.panels.about {
            self.panel_about(ui);
        }
    }

    /// One menu row: icon, title, subtitle. 204 wide; height follows the text.
    fn row(&mut self, ui: &mut Ui, icon: Icon, title: &str, sub: &str) -> Response {
        let painter = ui.painter().clone();
        let tg = paint::text_line(&painter, title, sans_bold(12.5), INK, 0.0);
        let sg = paint::text_wrapped(&painter, sub, sans(10.0), FAINT, 164.0, Some(lh(10.0)));
        let h = 14.0 + lh(12.5) + sg.size().y;
        let (rect, resp) = ui.allocate_exact_size(vec2(MENU_ROW_W, h), Sense::CLICK);
        pointer_cursor(&resp);
        if resp.hovered() {
            paint::solid(
                ui.painter(),
                rect,
                paint::Radii::all(6.0),
                Color32::from_white_alpha(13),
            );
        }
        icons::paint(
            ui,
            icon,
            Rect::from_center_size(
                pos2(rect.min.x + 8.0 + 7.5, rect.center().y),
                Vec2::splat(15.0),
            ),
            Color32::WHITE,
            0.0,
        );
        let p = ui.painter();
        p.galley(
            pos2(
                rect.min.x + 32.0,
                rect.min.y + 7.0 + (lh(12.5) - tg.size().y) / 2.0,
            ),
            tg,
            INK,
        );
        p.galley(
            pos2(rect.min.x + 32.0, rect.min.y + 7.0 + lh(12.5)),
            sg,
            FAINT,
        );
        resp
    }

    // ---------------------------------------------------------------------------------------
    // 7.1 Game Directory
    // ---------------------------------------------------------------------------------------
    fn panel_gamedir(&mut self, ui: &mut Ui, s: &crate::model::State) {
        let painter = ui.painter().clone();
        gap(ui, 1.0);
        let text = logic::gamedir_text(s);
        let g = paint::text_wrapped(
            &painter,
            &text,
            mono(9.5),
            PATH_TXT,
            PANEL_W - 14.0,
            Some(9.5 * 1.35),
        );
        let bh = (g.size().y + 8.0 + 2.0).min(44.0);
        let (strip_r, _) = strip(ui, bh, Sense::hover());
        let rect = Rect::from_min_size(strip_r.min + vec2(PANEL_X, 0.0), vec2(PANEL_W, bh));
        painter.rect_filled(rect, 6.0, FIELD_BG);
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, RO_BORDER),
            egui::StrokeKind::Inside,
        );
        painter
            .with_clip_rect(rect.shrink(1.0))
            .galley(rect.min + vec2(7.0, 5.0), g, PATH_TXT);

        gap(ui, 4.0);
        let fmt = |color: Color32, bold: bool| TextFormat {
            font_id: if bold { sans_bold(9.5) } else { sans(9.5) },
            color,
            line_height: Some(lh(9.5)),
            ..Default::default()
        };
        let mut job = LayoutJob::default();
        job.wrap.max_width = PANEL_W;
        match logic::gamedir_status(s) {
            GameDirStatus::ClientFound => {
                job.append("Status: ", 0.0, fmt(FAINT, false));
                job.append("client found — ready to Play", 0.0, fmt(ST_FOUND, false));
            }
            GameDirStatus::EmptyFolder => {
                job.append("Status: ", 0.0, fmt(FAINT, false));
                job.append("empty folder — hit ", 0.0, fmt(ST_EMPTY, false));
                job.append("Install", 0.0, fmt(ST_EMPTY, true));
                job.append(" to download the client here", 0.0, fmt(ST_EMPTY, false));
            }
            GameDirStatus::Nothing => {}
        }
        if !job.sections.is_empty() {
            let sg = painter.layout_job(job);
            let (r, _) = strip(ui, sg.size().y, Sense::hover());
            painter.galley(r.min + vec2(PANEL_X, 0.0), sg, FAINT);
        }
        gap(ui, 6.0);
    }

    // ---------------------------------------------------------------------------------------
    // 7.2 Source
    // ---------------------------------------------------------------------------------------
    fn panel_source(&mut self, ui: &mut Ui, s: &crate::model::State) {
        let ctx = ui.ctx().clone();
        let painter = ui.painter().clone();
        let now = ctx.input(|i| i.time);
        gap(ui, 1.0);

        // -- CDN option --
        let kind = logic::cdn_kind(s);
        let dimmed = logic::cdn_option_dimmed(s);
        let op = if dimmed { 0.45 } else { 1.0 };
        let pill_text = logic::pill_text(kind, s.cdn_ms);
        let tg = paint::text_line(&painter, "WS Launcher CDN", sans_bold(11.5), INK, 0.0);
        let sub = "Downloads the game data (about 17.7 GB), resumes if interrupted";
        let sg = paint::text_wrapped(&painter, sub, sans(9.5), FAINT, 160.0, Some(9.5 * 1.2));
        let col_h = 11.5 * 1.2 + 3.0 + widgets::PILL_H + 1.0 + sg.size().y;
        let h = 12.0 + col_h;
        let (r, resp) = strip(ui, h, Sense::CLICK);
        if self.menu.scroll_cdn {
            ui.scroll_to_rect(r, Some(Align::Center));
            self.menu.scroll_cdn = false;
        }
        let opt = Rect::from_min_size(r.min + vec2(PANEL_X, 0.0), vec2(PANEL_W, h));
        if dimmed {
            ctx.set_cursor_icon(egui::CursorIcon::NotAllowed);
        } else {
            pointer_cursor(&resp);
        }
        widgets::radio(
            &painter,
            pos2(opt.min.x + 2.0 + 7.5, opt.center().y),
            self.mode == SourceMode::Cdn,
            dimmed,
        );
        let tx = opt.min.x + 2.0 + 15.0 + 9.0;
        let mut y = opt.min.y + 6.0;
        painter.galley_with_override_text_color(
            pos2(tx, y + (11.5 * 1.2 - tg.size().y) / 2.0 - 1.0),
            tg,
            paint::alpha(INK, op),
        );
        y += 11.5 * 1.2 + 3.0;
        widgets::pill(&painter, pos2(tx, y), kind, &pill_text, op);
        if resp.hovered() && !s.cdn_detail.is_empty() {
            resp.clone().on_hover_text(s.cdn_detail.clone());
        }
        y += widgets::PILL_H + 1.0;
        painter.galley_with_override_text_color(pos2(tx, y), sg, paint::alpha(FAINT, op));
        if resp.clicked() {
            self.mode = SourceMode::Cdn;
            self.send(logic::source_mode_command(SourceMode::Cdn));
        }

        // -- CDN tag box --
        gap(ui, 1.0);
        let tag_sz = widgets::tag_size(&painter);
        let detail_g = (!s.cdn_detail.is_empty()).then(|| {
            paint::text_wrapped(
                &painter,
                &s.cdn_detail,
                mono(9.5),
                RO_TXT,
                CHILD_W - 14.0,
                Some(9.5 * 1.362),
            )
        });
        let inner_w = CHILD_W - 14.0;
        let mut bh = 10.0 + tag_sz.y;
        let mut detail_beside = false;
        if let Some(g) = &detail_g {
            let single = paint::text_line(&painter, &s.cdn_detail, mono(9.5), RO_TXT, 0.0);
            if tag_sz.x + 7.0 + single.size().x <= inner_w {
                detail_beside = true;
            } else {
                bh += 4.0 + g.size().y;
            }
        }
        let (r, _) = strip(ui, bh, Sense::hover());
        let boxr = Rect::from_min_size(r.min + vec2(PANEL_X + INDENT, 0.0), vec2(CHILD_W, bh));
        painter.rect_filled(boxr, 6.0, FIELD_BG);
        painter.rect_stroke(
            boxr,
            6.0,
            Stroke::new(1.0, RO_BORDER),
            egui::StrokeKind::Inside,
        );
        let animate = true;
        widgets::nx_tag(&painter, boxr.min + vec2(7.0, 5.0), now, animate);
        if let Some(g) = detail_g {
            if detail_beside {
                painter.galley(
                    boxr.min + vec2(7.0 + tag_sz.x + 7.0, 5.0 + (tag_sz.y - g.size().y) / 2.0),
                    g,
                    RO_TXT,
                );
            } else {
                painter.galley(boxr.min + vec2(7.0, 5.0 + tag_sz.y + 4.0), g, RO_TXT);
            }
        }
        gap(ui, 5.0);

        // -- Custom option + field --
        self.option(
            ui,
            SourceMode::Custom,
            "Custom",
            "Another mirror's https:// address (with a manifest.json)",
        );
        gap(ui, 1.0);
        let (r, _) = strip(ui, widgets::FIELD_H, Sense::hover());
        let frect = Rect::from_min_size(
            r.min + vec2(PANEL_X + INDENT, 0.0),
            vec2(CHILD_W, widgets::FIELD_H),
        );
        let enabled = self.mode == SourceMode::Custom;
        let url_id = Id::unique("wsl-url");
        let out = widgets::text_field(
            ui,
            url_id,
            frect,
            &mut self.menu.url_buf,
            "https://…/wildstar-16042/",
            enabled,
            None,
        );
        if out.changed {
            self.menu.url_dirty = true;
        }
        // asked for only after the field was drawn: a click elsewhere (the Custom option) makes the
        // field give the keyboard up while it is drawn, which would undo a request made before it
        if self.menu.focus_url {
            ctx.memory_mut(|m| m.request_focus(url_id));
            self.menu.focus_url = false;
        }
        if out.escape {
            // like the host field: Escape throws the edit away
            self.menu.url_buf = self.menu.url_saved.clone();
            self.menu.url_dirty = false;
            ctx.memory_mut(|m| m.surrender_focus(url_id));
        } else if out.lost_focus {
            self.send_url_edit();
        }
        gap(ui, 3.0);

        // -- Local mirror --
        let note = logic::mirror_note_text(s);
        self.option(ui, SourceMode::Mirror, "Local mirror", &note);
        gap(ui, 1.0);
        let path_text = logic::mirror_path_text(s);
        let g = paint::text_wrapped(
            &painter,
            &path_text,
            mono(9.5),
            RO_TXT,
            CHILD_W - 14.0,
            Some(9.5 * 1.362),
        );
        let bh = g.size().y + 10.0;
        let (r, _) = strip(ui, bh, Sense::hover());
        let boxr = Rect::from_min_size(r.min + vec2(PANEL_X + INDENT, 0.0), vec2(CHILD_W, bh));
        painter.rect_filled(boxr, 6.0, FIELD_BG);
        painter.rect_stroke(
            boxr,
            6.0,
            Stroke::new(1.0, RO_BORDER),
            egui::StrokeKind::Inside,
        );
        painter
            .with_clip_rect(boxr.shrink(1.0))
            .galley(boxr.min + vec2(7.0, 5.0), g, RO_TXT);
        gap(ui, 5.0);

        // -- Choose mirror folder… --
        let label = "Choose mirror folder…";
        let sz = widgets::sb_button_size(&painter, label);
        let (r, _) = strip(ui, sz.y, Sense::hover());
        let brect = Rect::from_min_size(r.min + vec2(PANEL_X, 0.0), sz);
        if widgets::sb_button(ui, brect, Id::unique("wsl-mirror-pick"), label).clicked() {
            self.send(Command::PickMirror);
        }
        gap(ui, 5.0);

        // -- Clear download cache… (asks first; removes what a web install downloaded) --
        let label = "Clear download cache…";
        let sz = widgets::sb_button_size(&painter, label);
        let (r, _) = strip(ui, sz.y, Sense::hover());
        let brect = Rect::from_min_size(r.min + vec2(PANEL_X, 0.0), sz);
        if widgets::sb_button(ui, brect, Id::unique("wsl-cache-clear"), label).clicked() {
            self.send(Command::ClearDownloadCache);
        }
        gap(ui, 6.0);
    }

    /// A radio option (Custom, Local mirror): radio, title, sub text; the whole row selects the mode.
    fn option(&mut self, ui: &mut Ui, mode: SourceMode, title: &str, sub: &str) {
        if radio_row(ui, self.mode == mode, title, sub) {
            self.mode = mode;
            self.send(logic::source_mode_command(mode));
            if mode == SourceMode::Custom {
                self.menu.focus_url = true;
            }
        }
    }
}

/// A radio row: radio, title, sub text. The whole row is the click target; true when clicked.
fn radio_row(ui: &mut Ui, selected: bool, title: &str, sub: &str) -> bool {
    {
        let painter = ui.painter().clone();
        let tg = paint::text_line(&painter, title, sans_bold(11.5), INK, 0.0);
        let sg = paint::text_wrapped(&painter, sub, sans(9.5), FAINT, 160.0, Some(9.5 * 1.2));
        let h = 12.0 + 11.5 * 1.2 + sg.size().y;
        let (r, resp) = strip(ui, h, Sense::CLICK);
        pointer_cursor(&resp);
        let opt = Rect::from_min_size(r.min + vec2(PANEL_X, 0.0), vec2(PANEL_W, h));
        widgets::radio(
            &painter,
            pos2(opt.min.x + 2.0 + 7.5, opt.center().y),
            selected,
            false,
        );
        let tx = opt.min.x + 2.0 + 15.0 + 9.0;
        let y = opt.min.y + 6.0;
        painter.galley(
            pos2(tx, y + (11.5 * 1.2 - tg.size().y) / 2.0 - 1.0),
            tg,
            INK,
        );
        painter.galley(pos2(tx, y + 11.5 * 1.2), sg, FAINT);
        resp.clicked()
    }
}

impl App {
    // ---------------------------------------------------------------------------------------
    // 7.4 Language
    // ---------------------------------------------------------------------------------------
    fn panel_language(&mut self, ui: &mut Ui) {
        gap(ui, 2.0);
        let (r, _) = strip(ui, widgets::SELECT_H, Sense::hover());
        let rect = Rect::from_min_size(
            r.min + vec2(PANEL_X + INDENT, 0.0),
            vec2(widgets::SELECT_W, widgets::SELECT_H),
        );
        let entries = logic::language_entries();
        let cur = self.menu.lang_sel.clone();
        let shown = entries
            .iter()
            .find(|e| e.value == cur)
            .map(|e| e.text.clone())
            .unwrap_or_default();
        if let Some(v) = widgets::select(
            ui,
            "lang",
            &mut self.menu.select_open,
            rect,
            &shown,
            &entries,
            &cur,
        ) {
            self.menu.lang_sel = v.clone();
            self.send(Command::SetLanguage(v));
        }
        gap(ui, 9.0);
    }

    // ---------------------------------------------------------------------------------------
    // 7.5 Server
    // ---------------------------------------------------------------------------------------
    fn panel_server(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let painter = ui.painter().clone();
        gap(ui, 1.0);
        if radio_row(
            ui,
            !self.server_custom,
            "Bezgelor",
            "The Bezgelor server (bezgelor.com). Nothing to type.",
        ) && self.server_custom
        {
            self.server_custom = false;
            self.send(Command::SetServerMode("bezgelor".into()));
        }
        gap(ui, 3.0);
        if radio_row(
            ui,
            self.server_custom,
            "Custom",
            "Any server: a host name, an IP address or localhost, with :port if needed",
        ) && !self.server_custom
        {
            self.server_custom = true;
            self.menu.focus_server = true;
            self.send(Command::SetServerMode("custom".into()));
        }
        gap(ui, 1.0);
        let (r, _) = strip(ui, widgets::FIELD_H, Sense::hover());
        let frect = Rect::from_min_size(
            r.min + vec2(PANEL_X + INDENT, 0.0),
            vec2(CHILD_W, widgets::FIELD_H),
        );
        let id = Id::unique("wsl-host");
        let focus_now = self.menu.focus_server;
        let out = widgets::text_field(
            ui,
            id,
            frect,
            &mut self.menu.host_buf,
            "localhost or play.example.com",
            self.server_custom,
            Some(253),
        );
        if focus_now {
            // asked for after the field was drawn (see the URL field), then select the whole text
            ctx.memory_mut(|m| m.request_focus(id));
            self.menu.focus_server = false;
            if let Some(mut st) = egui::TextEdit::load_state(&ctx, id) {
                let len = self.menu.host_buf.chars().count();
                st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(len),
                )));
                st.store(&ctx, id);
            }
        }
        if out.escape {
            self.menu.host_buf = self.menu.host_saved.clone();
            ctx.memory_mut(|m| m.surrender_focus(id));
        } else if out.enter || out.lost_focus {
            self.save_server(&ctx);
        }
        gap(ui, 4.0);
        let now = ctx.input(|i| i.time);
        if now < self.menu.saved_note_until {
            let g = paint::text_line(&painter, "Saved.", sans(9.5), FAINT, 0.0);
            let (r, _) = strip(ui, g.size().y, Sense::hover());
            painter.galley(r.min + vec2(PANEL_X, 0.0), g, FAINT);
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        gap(ui, 6.0);
    }

    // ---------------------------------------------------------------------------------------
    // 7.6 Proton
    // ---------------------------------------------------------------------------------------
    fn panel_proton(&mut self, ui: &mut Ui, s: &crate::model::State) {
        gap(ui, 2.0);
        let (r, _) = strip(ui, widgets::SELECT_H, Sense::hover());
        let rect = Rect::from_min_size(
            r.min + vec2(PANEL_X + INDENT, 0.0),
            vec2(widgets::SELECT_W, widgets::SELECT_H),
        );
        let entries = logic::proton_entries(s);
        let cur = self.menu.proton_sel.clone();
        let shown = entries
            .iter()
            .find(|e| e.kind == logic::EntryKind::Normal && e.value == cur)
            .or_else(|| entries.first())
            .map(|e| e.text.clone())
            .unwrap_or_default();
        if let Some(v) = widgets::select(
            ui,
            "proton",
            &mut self.menu.select_open,
            rect,
            &shown,
            &entries,
            &cur,
        ) {
            let pick = logic::proton_pick(&v);
            if let logic::ProtonPick::Set(p) = &pick {
                self.menu.proton_sel = p.clone();
            }
            self.send(logic::proton_pick_command(&pick));
            if matches!(pick, logic::ProtonPick::Download(_)) {
                let ctx = ui.ctx().clone();
                self.close_menu(&ctx);
            }
        }
        gap(ui, 9.0);
    }

    // ---------------------------------------------------------------------------------------
    // About / Licences
    // ---------------------------------------------------------------------------------------
    fn panel_about(&mut self, ui: &mut Ui) {
        let painter = ui.painter().clone();
        gap(ui, 2.0);
        for (i, line) in logic::ABOUT_LINES.iter().enumerate() {
            let (font, color) = if i == 0 {
                (sans_bold(10.5), INK)
            } else {
                (sans(9.5), FAINT)
            };
            let g = paint::text_wrapped(&painter, line, font, color, PANEL_W, Some(lh(9.5)));
            let (r, _) = strip(ui, g.size().y, Sense::hover());
            painter.galley(r.min + vec2(PANEL_X, 0.0), g, color);
            gap(ui, 4.0);
        }
        gap(ui, 5.0);
    }

    // ---------------------------------------------------------------------------------------
    // 7.7 Look
    // ---------------------------------------------------------------------------------------
    fn panel_look(&mut self, ui: &mut Ui) {
        gap(ui, 2.0);
        let (r, _) = strip(ui, widgets::SELECT_H, Sense::hover());
        let rect = Rect::from_min_size(
            r.min + vec2(PANEL_X + INDENT, 0.0),
            vec2(widgets::SELECT_W, widgets::SELECT_H),
        );
        let entries = logic::look_entries();
        let cur = logic::look_value(self.look).to_string();
        let shown = logic::look_name(self.look).to_string();
        if let Some(v) = widgets::select(
            ui,
            "look",
            &mut self.menu.select_open,
            rect,
            &shown,
            &entries,
            &cur,
        ) {
            // applies at once; the host stores it
            self.look = logic::look_of(&v);
            self.send(Command::SetLook(v));
        }
        gap(ui, 9.0);
    }
}
