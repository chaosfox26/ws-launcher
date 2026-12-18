//! The window itself: frame, title bar, banner, progress, footer with the Play split button, brand logo.

use super::app::App;
use super::icons::{self, Icon};
use super::logic::{self, ButtonMode};
use super::paint::{self, Radii};
use super::theme::*;
use super::widgets::pointer_cursor;
use crate::model::Command;
use eframe::egui::{
    self, pos2, vec2, Color32, Id, Mesh, PointerButton, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2,
};

impl App {
    pub(super) fn draw_window(&mut self, ui: &mut Ui, modal: bool) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let painter = ui.painter().clone();

        // ---- frame ----
        let frame = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIN_W, FRAME_H));
        paint::solid(&painter, frame, Radii::all(FRAME_RADIUS), WIN_BG);

        // ---- title bar ----
        let title = Rect::from_min_size(pos2(1.0, TITLE_Y), vec2(1022.0, TITLE_H - 1.0));
        paint::gradient_v(&painter, title, Radii::top(11.0), TITLE_TOP, TITLE_BOT);
        painter.rect_filled(
            Rect::from_min_size(pos2(1.0, 54.0), vec2(1022.0, 1.0)),
            0.0,
            LINE,
        );

        // drag: a press-and-drag anywhere on the bar that is not a button
        let drag = ui.interact(
            title,
            Id::unique("wsl-titlebar"),
            Sense::CLICK | Sense::DRAG,
        );
        if !modal && drag.drag_started_by(PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        // ---- banner ----
        let banner = Rect::from_min_size(pos2(1.0, BANNER_Y), vec2(1022.0, BANNER_H));
        painter.rect_filled(banner, 0.0, BANNER_BASE);
        let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(self.assets.bg.id(), banner, full_uv, Color32::WHITE);
        painter.image(self.assets.vignette.id(), banner, full_uv, Color32::WHITE);
        // the logo overhangs the banner's bottom edge: the progress labels keep clear of it
        let look = self.look;
        let logo_w = self.assets.logo(&ctx, look).size.x;
        self.draw_progress(&painter, now, logo_w);

        // ---- footer ----
        let footer = Rect::from_min_size(pos2(1.0, FOOTER_Y), vec2(1022.0, FOOTER_H - 1.0));
        paint::gradient_v(&painter, footer, Radii::bottom(11.0), FOOT_TOP, FOOT_BOT);
        painter.rect_filled(
            Rect::from_min_size(pos2(1.0, FOOTER_Y), vec2(1022.0, 1.0)),
            0.0,
            LINE,
        );

        // frame border over everything inside
        painter.rect_stroke(
            frame,
            FRAME_RADIUS,
            Stroke::new(1.0, WIN_BORDER),
            StrokeKind::Inside,
        );

        // ---- brand logo (overhangs the ledge; never takes input) ----
        let logo = self.assets.logo(&ctx, look);
        let lw = logo.size.x;
        let lrect = Rect::from_min_size(
            pos2(LOGO_CX - lw / 2.0, LOGO_BOTTOM - logo.size.y),
            logo.size,
        );
        let srect = lrect.expand(logo.shadow_pad).translate(vec2(0.0, 5.0));
        painter.image(logo.shadow.id(), srect, full_uv, Color32::WHITE);
        painter.image(logo.tex.id(), lrect, full_uv, Color32::WHITE);

        // ---- window buttons ----
        self.draw_window_buttons(ui, modal);

        // ---- Play split ----
        self.draw_play_split(ui, modal, now);

        // ---- Register (bottom left, mirrors Play) ----
        self.draw_register(ui, modal);
    }

    /// The Register button: opens the Bezgelor sign-up page in the browser. A dark button with a
    /// blue outline, so the green Play button stays the main action.
    fn draw_register(&mut self, ui: &mut Ui, modal: bool) {
        let painter = ui.painter().clone();
        let spacing = 16.0 * 0.09;
        let g = paint::text_line(&painter, "REGISTER", sans_black(16.0), INK, spacing);
        let w = g.size().x + spacing + 30.0 + 22.0;
        let rect = Rect::from_min_size(pos2(1024.0 - SPLIT_RIGHT, SPLIT_Y), vec2(w, SPLIT_H));
        let sense = if modal { Sense::hover() } else { Sense::CLICK };
        let r = ui.interact(rect, Id::unique("wsl-register"), sense);
        pointer_cursor(&r);
        let hov = ui.ctx().animate_bool_with_time(
            Id::unique("wsl-register-hover"),
            r.hovered() && !modal,
            GEAR_HOVER_S,
        );
        let drop = if r.is_pointer_button_down_on() {
            2.0
        } else {
            3.0
        };
        paint::solid(
            &painter,
            rect.translate(vec2(0.0, drop)),
            Radii::all(6.0),
            Color32::from_black_alpha(89),
        );
        paint::solid(
            &painter,
            rect,
            Radii::all(6.0),
            Color32::from_rgb(0x16, 0x1b, 0x26),
        );
        paint::solid(
            &painter,
            rect,
            Radii::all(6.0),
            alpha(BLUE, 0.10 + 0.18 * hov),
        );
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.5, alpha(BLUE, 0.75 + 0.25 * hov)),
            StrokeKind::Inside,
        );
        let tp = pos2(rect.min.x + 20.0, rect.center().y - g.size().y / 2.0);
        painter.galley(tp, g.clone(), INK);
        // a small "opens elsewhere" arrow after the label
        let c = pos2(rect.max.x - 22.0, rect.center().y);
        let st = Stroke::new(1.6, alpha(INK, 0.85 + 0.15 * hov));
        painter.line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], st);
        painter.line_segment([c + vec2(-1.0, -4.0), c + vec2(4.0, -4.0)], st);
        painter.line_segment([c + vec2(4.0, -4.0), c + vec2(4.0, 1.0)], st);
        if !modal {
            let r = r.on_hover_text(
                "Create a Bezgelor account (opens bezgelor.com/register in your browser)",
            );
            if r.clicked() {
                // a double click opens the page once
                let now = ui.ctx().input(|i| i.time);
                if logic::click_accepted(self.last_register, now) {
                    self.last_register = Some(now);
                    self.send(Command::OpenRegister);
                }
            }
        }
    }

    fn draw_progress(&mut self, painter: &egui::Painter, now: f64, logo_w: f32) {
        let view = logic::progress_view(&self.state, self.progress.as_ref());
        self.fill.set(view.percent, now);
        let pct = self.fill.value(now).clamp(0.0, 100.0);

        let track = Rect::from_min_size(pos2(TRACK_X, TRACK_Y), vec2(TRACK_W, TRACK_H));
        paint::solid(
            painter,
            track,
            Radii::all(4.0),
            Color32::from_black_alpha(140),
        );
        painter.rect_stroke(
            track,
            4.0,
            Stroke::new(1.0, Color32::from_white_alpha(20)),
            StrokeKind::Inside,
        );

        let inner = track.shrink(1.0);
        let fill_w = inner.width() * pct / 100.0;
        if fill_w > 0.5 {
            let full = pct >= 99.95;
            let fill = Rect::from_min_size(inner.min, vec2(fill_w, inner.height()));
            let radii = Radii {
                nw: 3.0,
                ne: if full { 3.0 } else { 0.0 },
                se: if full { 3.0 } else { 0.0 },
                sw: 3.0,
            };
            paint::gradient_h_tex(painter, fill, radii, self.assets.fill_grad.id());
        }
        // glow: only the part that leaks to the right of the fill, clipped by the track
        if pct < 99.5 {
            let x0 = inner.min.x + fill_w;
            let x1 = (x0 + 14.0).min(inner.max.x);
            if x1 > x0 {
                let c = paint::rgba(GLOW_BLUE, 0.3);
                let mut m = Mesh::default();
                let (a, b) = (inner.min.y, inner.max.y);
                m.colored_vertex(pos2(x0, a), c);
                m.colored_vertex(pos2(x1, a), Color32::TRANSPARENT);
                m.colored_vertex(pos2(x1, b), Color32::TRANSPARENT);
                m.colored_vertex(pos2(x0, b), c);
                m.add_triangle(0, 1, 2);
                m.add_triangle(0, 2, 3);
                painter.add(Shape::mesh(m));
            }
        }

        // labels
        // each label gets the room between the window edge and the logo, and is cut with an ellipsis
        // when it needs more (a retry reason can be long)
        let (logo_l, logo_r) = (LOGO_CX - logo_w / 2.0, LOGO_CX + logo_w / 2.0);
        let room_left = (logo_l - LABEL_LOGO_GAP - 21.0).max(0.0);
        let lg = paint::text_line_fitted(painter, &view.left, sans(14.0), PROG_LEFT, room_left);
        paint::text_with_shadow(painter, pos2(21.0, 580.0), lg, PROG_LEFT);
        if !view.right.is_empty() {
            let room_right = (1003.0 - (logo_r + LABEL_LOGO_GAP)).max(0.0);
            let rg =
                paint::text_line_fitted(painter, &view.right, sans(14.0), PROG_RIGHT, room_right);
            let x = 1003.0 - rg.size().x;
            paint::text_with_shadow(painter, pos2(x, 580.0), rg, PROG_RIGHT);
        }
    }

    fn draw_window_buttons(&mut self, ui: &mut Ui, modal: bool) {
        let ctx = ui.ctx().clone();
        let min_r = Rect::from_min_size(pos2(943.0, 12.5), vec2(30.0, 30.0));
        let close_r = Rect::from_min_size(pos2(979.0, 12.5), vec2(30.0, 30.0));
        let sense = if modal { Sense::hover() } else { Sense::CLICK };
        let min = ui.interact(min_r, Id::unique("wsl-min"), sense);
        let close = ui.interact(close_r, Id::unique("wsl-close"), sense);
        pointer_cursor(&min);
        pointer_cursor(&close);
        let p = ui.painter();
        if min.hovered() {
            paint::solid(p, min_r, Radii::all(7.0), Color32::from_white_alpha(15));
        }
        let gcol = if min.hovered() { INK } else { MUTED };
        let c = min_r.center();
        p.line_segment(
            [c + vec2(-4.5, 0.0), c + vec2(4.5, 0.0)],
            Stroke::new(1.5, gcol),
        );
        if close.hovered() {
            paint::solid(
                p,
                close_r,
                Radii::all(7.0),
                Color32::from_rgb(0xc0, 0x39, 0x2b),
            );
        }
        let xcol = if close.hovered() {
            Color32::WHITE
        } else {
            MUTED
        };
        let c = close_r.center();
        let s = Stroke::new(1.5, xcol);
        p.line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, 4.5)], s);
        p.line_segment([c + vec2(-4.5, 4.5), c + vec2(4.5, -4.5)], s);

        if min.clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if close.clicked() {
            self.request_close(&ctx);
        }
    }

    fn draw_play_split(&mut self, ui: &mut Ui, modal: bool, _now: f64) {
        let ctx = ui.ctx().clone();
        let mode = logic::button_mode(&self.state);
        let label = logic::button_label(mode).to_uppercase();
        let (top, bot) = if mode == ButtonMode::Cancel {
            (RED_TOP, RED_BOT)
        } else {
            (GREEN_TOP, GREEN_BOT)
        };

        let painter = ui.painter().clone();
        // CSS puts the letter-spacing after the last glyph too, so the box is wider than the glyphs
        let spacing = 19.0 * 0.09;
        let g = paint::text_line(&painter, &label, sans_black(19.0), Color32::WHITE, spacing);
        let w = g.size().x + spacing + 76.0;
        let total = Rect::from_min_size(
            pos2(SPLIT_RIGHT - COG_W - w, SPLIT_Y),
            vec2(w + COG_W, SPLIT_H),
        );
        let prim = Rect::from_min_size(total.min, vec2(w, SPLIT_H));
        let cog = Rect::from_min_size(pos2(total.min.x + w, total.min.y), vec2(COG_W, SPLIT_H));
        self.gear_rect = cog;

        let sense = if modal { Sense::hover() } else { Sense::CLICK };
        let rp = ui.interact(prim, Id::unique("wsl-primary"), sense);
        let rc = ui.interact(cog, Id::unique("wsl-gear"), sense);
        pointer_cursor(&rp);
        pointer_cursor(&rc);
        let pressed = rp.is_pointer_button_down_on() || rc.is_pointer_button_down_on();

        // one shared hard shadow
        let drop = if pressed { 2.0 } else { 3.0 };
        paint::solid(
            &painter,
            total.translate(vec2(0.0, drop)),
            Radii::all(6.0),
            Color32::from_black_alpha(89),
        );
        paint::gradient_v(&painter, prim, Radii::left(6.0), top, bot);
        paint::gradient_v(&painter, cog, Radii::right(6.0), top, bot);
        // seam: dark line, then a light hairline just right of it
        painter.rect_filled(
            Rect::from_min_size(cog.min, vec2(1.0, SPLIT_H)),
            0.0,
            Color32::from_black_alpha(71),
        );
        painter.rect_filled(
            Rect::from_min_max(
                pos2(cog.min.x + 1.0, cog.min.y + 6.0),
                pos2(cog.min.x + 2.0, cog.max.y - 6.0),
            ),
            0.0,
            Color32::from_white_alpha(33),
        );

        // label: 38 px of padding to its left (so it sits a hair left of centre, as in the page)
        let tp = pos2(prim.min.x + 38.0, prim.center().y - g.size().y / 2.0);
        painter.galley(tp, g, Color32::WHITE);

        // gear: rotates 30 degrees and brightens on hover over .2 s
        let hov = ctx.animate_bool_with_time(
            Id::unique("wsl-gear-hover"),
            rc.hovered() && !modal,
            GEAR_HOVER_S,
        );
        let e = logic::ease(hov);
        let icon_rect = Rect::from_center_size(
            pos2(cog.min.x + 1.0 + (COG_W - 1.0) / 2.0, cog.center().y),
            Vec2::splat(18.0),
        );
        let a = 0.88 + 0.12 * e;
        icons::paint(
            ui,
            Icon::Gear,
            icon_rect,
            Color32::from_white_alpha((a * 255.0) as u8),
            30f32.to_radians() * e,
        );

        if !modal {
            if rp.clicked() {
                let now = ctx.input(|i| i.time);
                if logic::primary_click_accepted(mode, self.last_primary, now) {
                    // Cancel too: see `primary_click_accepted`
                    self.last_primary = Some(now);
                    // the field being typed in reaches the controller before the command that reads it
                    self.flush_field_edits(&ctx);
                    self.send(logic::button_command(mode));
                }
            }
            if rc.clicked() {
                self.toggle_menu(&ctx);
            }
        }
    }
}
