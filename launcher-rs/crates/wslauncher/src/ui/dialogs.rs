//! Toast (SPEC-C 8) and the in-window confirm dialog (SPEC-C 9.2, 9.3).

use super::app::App;
use super::paint::{self, Radii};
use super::theme::*;
use crate::model::{Command, HostReply, HostResult};
use eframe::egui::{
    self, epaint::Shadow, pos2, vec2, Align, Align2, Color32, Id, Key, Margin, Order, Rect, Sense,
    Stroke, StrokeKind,
};
use egui::text::LayoutJob;

impl App {
    pub(super) fn draw_toast(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let a = self.toast.alpha(now);
        if a <= 0.0 || self.toast.text.is_empty() {
            return;
        }
        let text = self.toast.text.clone();
        egui::Area::new(Id::unique("wsl-toast"))
            .order(Order::Tooltip)
            .fixed_pos(pos2(WIN_W / 2.0, TOAST_TOP))
            .pivot(Align2::CENTER_TOP)
            .interactable(false)
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_opacity(a);
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(16, 18, 22, 240))
                    .stroke(Stroke::new(1.0, MENU_BORDER))
                    .corner_radius(9)
                    .inner_margin(Margin::symmetric(14, 9))
                    .shadow(Shadow {
                        offset: [0, 14],
                        blur: 34,
                        spread: 0,
                        color: Color32::from_black_alpha(140),
                    })
                    .show(ui, |ui| {
                        let mut job = LayoutJob::default();
                        job.wrap.max_width = TOAST_MAX_W - 30.0;
                        job.halign = Align::Center;
                        job.append(
                            &text,
                            0.0,
                            egui::TextFormat {
                                font_id: sans(12.5),
                                color: TOAST_TXT,
                                line_height: Some(super::widgets::lh(12.5)),
                                ..Default::default()
                            },
                        );
                        let g = ui.painter().layout_job(job);
                        let (rect, _) = ui.allocate_exact_size(g.rect.size(), Sense::hover());
                        ui.painter()
                            .galley(rect.min - g.rect.min.to_vec2(), g, TOAST_TXT);
                    });
            });
    }

    pub(super) fn draw_confirm(&mut self, ctx: &egui::Context) {
        let Some(req) = self.confirms.front() else {
            return;
        };
        let (id, title, text) = (req.id.clone(), req.title.clone(), req.text.clone());
        let mut answer: Option<bool> = None;
        egui::Area::new(Id::unique("wsl-confirm"))
            .order(Order::Foreground)
            .fixed_pos(pos2(0.0, 0.0))
            .constrain(false)
            .show(ctx, |ui| {
                let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(WIN_W, FRAME_H));
                // the scrim swallows every pointer event below the dialog
                ui.allocate_rect(screen, Sense::CLICK | Sense::DRAG);
                let p = ui.painter().clone();
                paint::solid(
                    &p,
                    screen,
                    Radii::all(FRAME_RADIUS),
                    Color32::from_rgba_unmultiplied(6, 8, 11, 184),
                );

                let card_w = 420.0;
                let inner_w = card_w - 44.0;
                let tg = paint::text_line(&p, &title, sans_black(15.0), DIALOG_TITLE, 15.0 * 0.03);
                let bg = paint::text_wrapped(
                    &p,
                    &text,
                    sans(11.0),
                    DIALOG_BODY,
                    inner_w,
                    Some(11.0 * 1.45),
                );
                let card_h = 20.0 + tg.size().y + 10.0 + bg.size().y + 18.0 + 28.0 + 18.0;
                let card =
                    Rect::from_center_size(pos2(WIN_W / 2.0, FRAME_H / 2.0), vec2(card_w, card_h));
                p.add(
                    Shadow {
                        offset: [0, 22],
                        blur: 60,
                        spread: 0,
                        color: Color32::from_black_alpha(179),
                    }
                    .as_shape(card, 11),
                );
                p.rect_filled(card, 11.0, DIALOG_BG);
                p.rect_stroke(
                    card,
                    11.0,
                    Stroke::new(1.0, MENU_BORDER),
                    StrokeKind::Inside,
                );
                let mut y = card.min.y + 20.0;
                let x = card.min.x + 22.0;
                let th = tg.size().y;
                p.galley(pos2(x, y), tg, DIALOG_TITLE);
                y += th + 10.0;
                let bh = bg.size().y;
                p.galley(pos2(x, y), bg, DIALOG_BODY);
                y += bh + 18.0;

                // buttons, right-aligned, gap 8: [Cancel] [OK]
                let ok_w = 64.0;
                let cancel_w = 78.0;
                let ok_r = Rect::from_min_size(pos2(card.max.x - 22.0 - ok_w, y), vec2(ok_w, 28.0));
                let cancel_r =
                    Rect::from_min_size(pos2(ok_r.min.x - 8.0 - cancel_w, y), vec2(cancel_w, 28.0));
                let cancel = ui.interact(cancel_r, Id::unique("wsl-confirm-cancel"), Sense::CLICK);
                let ok = ui.interact(ok_r, Id::unique("wsl-confirm-ok"), Sense::CLICK);
                if cancel.hovered() || ok.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let (bgc, bdc) = if cancel.hovered() {
                    (SB_HOVER_BG, SB_HOVER_BORDER)
                } else {
                    (SB_BG, SB_BORDER)
                };
                p.rect_filled(cancel_r, 6.0, bgc);
                p.rect_stroke(cancel_r, 6.0, Stroke::new(1.0, bdc), StrokeKind::Inside);
                let cg = paint::text_line(&p, "CANCEL", sans_bold(11.5), SB_TXT, 11.5 * 0.04);
                p.galley(paint::center_in(cancel_r, &cg), cg, SB_TXT);
                paint::gradient_v(&p, ok_r, Radii::all(6.0), GREEN_TOP, GREEN_BOT);
                let og = paint::text_line(&p, "OK", sans_bold(11.5), Color32::WHITE, 11.5 * 0.04);
                p.galley(paint::center_in(ok_r, &og), og, Color32::WHITE);

                if ok.clicked() {
                    answer = Some(true);
                }
                if cancel.clicked() {
                    answer = Some(false);
                }
                ui.input(|i| {
                    if i.key_pressed(Key::Enter) {
                        answer = Some(true);
                    } else if i.key_pressed(Key::Escape) {
                        answer = Some(false);
                    }
                });
            });
        if let Some(ok) = answer {
            self.confirms.pop_front();
            self.send(Command::HostReply(HostReply {
                id,
                result: HostResult::Confirmed(ok),
            }));
        }
    }
}
