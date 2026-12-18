//! Small custom widgets used by the gear menu: radio, status pill, glowing tag, text field, select, button.

use super::logic::{self, CdnKind, EntryKind, SelectEntry};
use super::paint;
use super::theme::*;
use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, Id, Key, Margin, Order, Painter, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

/// CSS `line-height: normal` for Noto Sans.
pub fn lh(size: f32) -> f32 {
    size * 1.362
}

pub fn pointer_cursor(resp: &Response) {
    if resp.hovered() {
        resp.ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
}

// ---------------------------------------------------------------------------------------------
// Radio (SPEC-C 7.2): 15 px, 2 px ring, 5 px dot
// ---------------------------------------------------------------------------------------------

pub fn radio(painter: &Painter, center: Pos2, on: bool, dimmed: bool) {
    // an offline CDN option is dimmed to .45 as a whole; its ring is then the darker off colour
    let op = if dimmed { 0.45 } else { 1.0 };
    let ring = if dimmed {
        RADIO_OFF_RING
    } else if on {
        BLUE
    } else {
        RADIO_RING
    };
    paint::ring(painter, center, 7.5, 2.0, paint::alpha(ring, op));
    if on {
        painter.circle_filled(center, 2.5, paint::alpha(BLUE, op));
    }
}

// ---------------------------------------------------------------------------------------------
// Status pill (SPEC-C 7.3)
// ---------------------------------------------------------------------------------------------

pub const PILL_H: f32 = 14.8;

fn pill_colors(kind: CdnKind) -> (Color32, Color32) {
    match kind {
        CdnKind::Live => (PILL_LIVE, PILL_LIVE_BORDER),
        CdnKind::Offline => (PILL_OFF, PILL_OFF_BORDER),
        CdnKind::Checking => (PILL_CHECK, PILL_CHECK_BORDER),
    }
}

/// Width of the pill for this text (so the caller can lay out around it).
pub fn pill_width(painter: &Painter, kind: CdnKind, text: &str) -> f32 {
    let g = paint::text_line(
        painter,
        &text.to_uppercase(),
        super::theme::sans_bold(9.0),
        Color32::WHITE,
        9.0 * 0.13,
    );
    let dot = if kind == CdnKind::Live { 11.0 } else { 0.0 };
    // + the letter-spacing CSS also puts after the last glyph
    g.size().x + 9.0 * 0.13 + 12.0 + 2.0 + dot
}

/// Draw the pill with its top-left at `pos`. `opacity` dims it with the option.
pub fn pill(painter: &Painter, pos: Pos2, kind: CdnKind, text: &str, opacity: f32) {
    let (txt, border) = pill_colors(kind);
    let g = paint::text_line(
        painter,
        &text.to_uppercase(),
        super::theme::sans_bold(9.0),
        txt,
        9.0 * 0.13,
    );
    let w = pill_width(painter, kind, text);
    let rect = Rect::from_min_size(pos, vec2(w, PILL_H));
    painter.rect_stroke(
        rect,
        9.0,
        Stroke::new(1.0, paint::alpha(border, opacity)),
        StrokeKind::Inside,
    );
    let mut x = rect.min.x + 1.0 + 6.0;
    if kind == CdnKind::Live {
        let c = pos2(x + 3.0, rect.center().y);
        // glow 0 0 6px
        for (r, a) in [(6.0, 0.10), (5.0, 0.14), (4.0, 0.2)] {
            painter.circle_filled(c, r, paint::alpha(PILL_LIVE, a * opacity));
        }
        painter.circle_filled(c, 3.0, paint::alpha(PILL_LIVE, opacity));
        x += 11.0;
    }
    let pos = pos2(x, rect.center().y - g.size().y / 2.0);
    painter.galley_with_override_text_color(pos, g, paint::alpha(txt, opacity));
}

// ---------------------------------------------------------------------------------------------
// Glowing "WS LAUNCHER CDN" tag (SPEC-C 7.3)
// ---------------------------------------------------------------------------------------------

/// Taste knob for the glow strength (1.0 = the CSS drop-shadow's own numbers).
const GLOW_GAIN: f32 = 1.0;

const TAG_TEXT: &str = "WS LAUNCHER CDN";

fn tag_gradient(g: f32) -> Color32 {
    // 3 stops A, B, A over g in [0,1]
    let t = if g < 0.5 { g * 2.0 } else { (1.0 - g) * 2.0 };
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(
        mix(TAG_A[0], TAG_B[0]),
        mix(TAG_A[1], TAG_B[1]),
        mix(TAG_A[2], TAG_B[2]),
    )
}

fn tag_galley(painter: &Painter, phase: f32) -> std::sync::Arc<egui::Galley> {
    let font = mono_bold(10.0);
    let n = TAG_TEXT.chars().count();
    let mut job = egui::text::LayoutJob::default();
    for (i, ch) in TAG_TEXT.chars().enumerate() {
        let u = i as f32 / (n.max(2) - 1) as f32;
        let color = tag_gradient(((u + phase) / 2.0).clamp(0.0, 1.0));
        job.append(
            &ch.to_string(),
            0.0,
            egui::TextFormat {
                extra_letter_spacing: 1.6,
                ..egui::TextFormat::simple(font.clone(), color)
            },
        );
    }
    painter.layout_job(job)
}

pub fn tag_size(painter: &Painter) -> Vec2 {
    tag_galley(painter, 0.0).size()
}

/// The most copies of the text one glow layer may draw. Every copy is a whole text shape that is built
/// and tessellated again every frame (the tag animates at about 30 fps), and the old lattice drew 414 to
/// 907 copies for the two layers. The copies sit on a coarser lattice instead: a gaussian this wide
/// sampled every 0.5 sigma or so still adds up to a smooth halo.
pub(super) const GLOW_MAX_COPIES: usize = 64;

/// Offsets (whole pixels, symmetric around zero) and weights (sum 1) of the copies that add up to the
/// glyphs blurred with a gaussian of standard deviation `sigma`.
pub(super) fn glow_samples(sigma: f32) -> Vec<(Vec2, f32)> {
    let reach = (sigma * 2.2).ceil() as i32;
    let build = |step: i32| -> Vec<(Vec2, f32)> {
        let n = reach / step;
        let mut samples = Vec::new();
        for ix in -n..=n {
            for iy in -n..=n {
                let (dx, dy) = ((ix * step) as f32, (iy * step) as f32);
                let d2 = dx * dx + dy * dy;
                if d2 <= (reach * reach) as f32 {
                    samples.push((vec2(dx, dy), (-d2 / (2.0 * sigma * sigma)).exp()));
                }
            }
        }
        samples
    };
    let mut step = ((sigma / 3.0).floor() as i32).max(1);
    let mut samples = build(step);
    while samples.len() > GLOW_MAX_COPIES && step < reach {
        step += 1;
        samples = build(step);
    }
    let total: f32 = samples.iter().map(|(_, w)| w).sum();
    for (_, w) in &mut samples {
        *w /= total;
    }
    samples
}

/// Glow by stacking offset copies of the glyphs on a lattice, weighted by a gaussian: the sum of the
/// copies is the glyph shape blurred with `sigma` (CSS `drop-shadow(0 0 B)` has sigma = B).
/// Offsets are whole pixels (egui snaps text to the pixel grid anyway).
fn glow(
    painter: &Painter,
    pos: Pos2,
    galley: &std::sync::Arc<egui::Galley>,
    rgb: [u8; 3],
    alpha: f32,
    sigma: f32,
) {
    for (off, w) in glow_samples(sigma) {
        let c = paint::rgba(rgb, alpha * w);
        painter.galley_with_override_text_color(pos + off, galley.clone(), c);
    }
}

/// Draw the tag at `pos` (top-left) for animation time `t` seconds (`animate=false` = the static base state).
pub fn nx_tag(painter: &Painter, pos: Pos2, t: f64, animate: bool) {
    let (s, glow1_blur, glow1_a, glow2_blur, glow2_a) = if animate {
        let s = logic::nxglow_s(t);
        (
            s,
            3.0 + 3.0 * s,
            0.7 + 0.3 * s,
            7.0 + 6.0 * s,
            0.4 + 0.35 * s,
        )
    } else {
        (0.0, 4.0, 0.85, 9.0, 0.55)
    };
    // a gaussian spreads the alpha out, and a copy of a thin glyph covers little of it: scale up
    let (glow1_a, glow2_a) = (glow1_a * GLOW_GAIN, glow2_a * GLOW_GAIN);
    let galley = tag_galley(painter, s);
    // CSS `drop-shadow(0 0 B)`: B is the gaussian standard deviation
    glow(painter, pos, &galley, GLOW_PURPLE, glow2_a, glow2_blur);
    glow(painter, pos, &galley, GLOW_BLUE, glow1_a, glow1_blur);
    painter.galley(pos, galley, Color32::WHITE);
}

// ---------------------------------------------------------------------------------------------
// Text field (SPEC-C 7.2 custom URL, 7.5 server): mono 9.5, padding 4x6, border 1 turning blue on focus
// ---------------------------------------------------------------------------------------------

pub const FIELD_H: f32 = 22.9;

pub struct FieldOutcome {
    /// The text was edited this frame.
    pub changed: bool,
    pub lost_focus: bool,
    pub enter: bool,
    pub escape: bool,
}

pub fn text_field(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    buf: &mut String,
    hint: &str,
    enabled: bool,
    max_len: Option<usize>,
) -> FieldOutcome {
    let focused = ui.memory(|m| m.has_focus(id));
    let opacity = if enabled { 1.0 } else { 0.45 };
    let border = if focused { BLUE } else { FIELD_BORDER };
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 6.0, paint::alpha(FIELD_BG, opacity));
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, paint::alpha(border, opacity)),
        StrokeKind::Inside,
    );
    let inner = Rect::from_min_max(rect.min + vec2(7.0, 5.0), rect.max - vec2(7.0, 4.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(inner.expand2(vec2(0.0, 1.0)).intersect(ui.clip_rect()));
    let style = child.style_mut();
    style.visuals.selection.bg_fill = paint::alpha(BLUE, 0.45);
    style.visuals.selection.stroke = Stroke::new(1.0, INK);
    style.visuals.text_cursor.stroke = Stroke::new(1.0, PATH_TXT);
    let mut edit = egui::TextEdit::singleline(buf)
        .id(id)
        .font(mono(9.5))
        .text_color(paint::alpha(PATH_TXT, opacity))
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .desired_width(inner.width())
        .interactive(enabled)
        .hint_text(
            RichText::new(hint)
                .color(paint::alpha(FAINT, opacity))
                .font(mono(9.5)),
        )
        .align(egui::Align2::LEFT_CENTER);
    if let Some(n) = max_len {
        edit = edit.char_limit(n);
    }
    let resp = child.put(inner, edit);
    let (enter, escape) = if resp.has_focus() || resp.lost_focus() {
        ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)))
    } else {
        (false, false)
    };
    FieldOutcome {
        changed: resp.changed(),
        lost_focus: resp.lost_focus(),
        enter: enter && (resp.has_focus() || resp.lost_focus()),
        escape,
    }
}

// ---------------------------------------------------------------------------------------------
// Select (SPEC-C 7.4, 7.6, 7.7): closed field + our own dark list
// ---------------------------------------------------------------------------------------------

pub const SELECT_H: f32 = 27.7;
pub const SELECT_W: f32 = 164.0;
const POPUP_ROW_H: f32 = 22.0;

pub fn popup_id() -> Id {
    Id::unique("wsl-select-popup")
}

/// Draw a select at `rect`. `open` holds which select (by key) has its list open. Returns the picked value.
pub fn select(
    ui: &mut Ui,
    key: &'static str,
    open: &mut Option<&'static str>,
    rect: Rect,
    shown_text: &str,
    entries: &[SelectEntry],
    selected: &str,
) -> Option<String> {
    let id = Id::unique(("wsl-select", key));
    let resp = ui.interact(rect, id, Sense::CLICK);
    pointer_cursor(&resp);
    let is_open = *open == Some(key);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 6.0, FIELD_BG);
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, if is_open { BLUE } else { FIELD_BORDER }),
        StrokeKind::Inside,
    );
    let clip = Rect::from_min_max(rect.min + vec2(7.0, 0.0), rect.max - vec2(22.0, 0.0));
    let g = paint::text_line(&painter, shown_text, sans(11.5), SELECT_TXT, 0.0);
    painter
        .with_clip_rect(clip.intersect(painter.clip_rect()))
        .galley(
            pos2(clip.min.x, rect.center().y - g.size().y / 2.0),
            g,
            SELECT_TXT,
        );
    // chevron
    let c = pos2(rect.max.x - 12.0, rect.center().y);
    let stroke = Stroke::new(1.5, SELECT_TXT);
    painter.line_segment([c + vec2(-3.5, -1.5), c + vec2(0.0, 2.0)], stroke);
    painter.line_segment([c + vec2(0.0, 2.0), c + vec2(3.5, -1.5)], stroke);

    if resp.clicked() {
        *open = if is_open { None } else { Some(key) };
    }
    if !(*open == Some(key)) {
        return None;
    }

    // the list
    let ctx = ui.ctx().clone();
    let widest = entries
        .iter()
        .map(|e| {
            let f = if e.kind == EntryKind::Group {
                sans_bold(10.0)
            } else {
                sans(11.5)
            };
            paint::text_line(&painter, &e.text, f, Color32::WHITE, 0.0)
                .size()
                .x
        })
        .fold(0.0f32, f32::max);
    let width = (widest + 28.0).clamp(rect.width(), 330.0);
    let list_h: f32 = entries.iter().map(|_| POPUP_ROW_H).sum::<f32>() + 8.0;
    let below = rect.max.y + 3.0;
    let screen = ctx.content_rect();
    let pos = if below + list_h.min(260.0) > screen.max.y - 4.0 {
        pos2(rect.min.x, (rect.min.y - 3.0 - list_h.min(260.0)).max(4.0))
    } else {
        pos2(rect.min.x, below)
    };
    let mut picked = None;
    let area = egui::Area::new(popup_id())
        .order(Order::Tooltip)
        .fixed_pos(pos)
        .constrain(true)
        .show(&ctx, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgb(0x1a, 0x1e, 0x25))
                .stroke(Stroke::new(1.0, MENU_BORDER))
                .corner_radius(6)
                .inner_margin(Margin::same(3))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 8],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_black_alpha(150),
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let room =
                        Rect::from_min_size(ui.next_widget_position(), vec2(width - 8.0, 250.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(250.0)
                            .auto_shrink([true, true])
                            .show(ui, |ui| {
                                ui.set_width(width - 8.0);
                                for e in entries {
                                    let (r, resp) = ui.allocate_exact_size(
                                        vec2(width - 8.0, POPUP_ROW_H),
                                        if e.kind == EntryKind::Normal {
                                            Sense::CLICK
                                        } else {
                                            Sense::hover()
                                        },
                                    );
                                    let p = ui.painter();
                                    match e.kind {
                                        EntryKind::Group => {
                                            let g = paint::text_line(
                                                p,
                                                &e.text,
                                                sans_bold(10.0),
                                                FAINT,
                                                0.0,
                                            );
                                            p.galley(
                                                pos2(
                                                    r.min.x + 6.0,
                                                    r.center().y - g.size().y / 2.0 + 2.0,
                                                ),
                                                g,
                                                FAINT,
                                            );
                                        }
                                        EntryKind::Note => {
                                            let g = paint::text_line(
                                                p,
                                                &e.text,
                                                sans(11.0),
                                                FAINT,
                                                0.0,
                                            );
                                            p.galley(
                                                pos2(
                                                    r.min.x + 12.0,
                                                    r.center().y - g.size().y / 2.0,
                                                ),
                                                g,
                                                FAINT,
                                            );
                                        }
                                        EntryKind::Normal => {
                                            if resp.hovered() {
                                                p.rect_filled(
                                                    r,
                                                    4.0,
                                                    Color32::from_white_alpha(18),
                                                );
                                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                            }
                                            let on = e.value == selected;
                                            let col = if on { BLUE } else { SELECT_TXT };
                                            let g = paint::text_line(
                                                p,
                                                &e.text,
                                                if on { sans_bold(11.5) } else { sans(11.5) },
                                                col,
                                                0.0,
                                            );
                                            p.with_clip_rect(r.shrink2(vec2(4.0, 0.0))).galley(
                                                pos2(
                                                    r.min.x + 8.0,
                                                    r.center().y - g.size().y / 2.0,
                                                ),
                                                g,
                                                col,
                                            );
                                            if resp.clicked() {
                                                picked = Some(e.value.clone());
                                            }
                                        }
                                    }
                                }
                            });
                    });
                });
        });

    let popup_rect = area.response.rect;
    let (clicked_elsewhere, esc) = ctx.input(|i| {
        let outside = i.pointer.any_click()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !popup_rect.contains(p) && !rect.contains(p));
        (outside, i.key_pressed(Key::Escape))
    });
    if picked.is_some() || clicked_elsewhere || esc {
        *open = None;
    }
    picked
}

// ---------------------------------------------------------------------------------------------
// "Choose mirror folder…" button (.sb)
// ---------------------------------------------------------------------------------------------

pub fn sb_button_size(painter: &Painter, text: &str) -> Vec2 {
    let g = paint::text_line(painter, text, sans(12.0), SB_TXT, 0.0);
    vec2(g.size().x + 26.0 + 2.0, lh(12.0) + 14.0 + 2.0)
}

pub fn sb_button(ui: &mut Ui, rect: Rect, id: Id, text: &str) -> Response {
    let resp = ui.interact(rect, id, Sense::CLICK);
    pointer_cursor(&resp);
    let (bg, border) = if resp.hovered() {
        (SB_HOVER_BG, SB_HOVER_BORDER)
    } else {
        (SB_BG, SB_BORDER)
    };
    let p = ui.painter();
    p.rect_filled(rect, 8.0, bg);
    p.rect_stroke(rect, 8.0, Stroke::new(1.0, border), StrokeKind::Inside);
    let g = paint::text_line(p, text, sans(12.0), SB_TXT, 0.0);
    p.galley(paint::center_in(rect, &g), g, SB_TXT);
    resp
}
