//! Drawing helpers: anti-aliased gradient shapes, shadows, text with letter-spacing and text-shadow.

use eframe::egui::{
    self, epaint::Vertex, Color32, FontId, Galley, Mesh, Painter, Pos2, Rect, Shape, TextureId,
    Vec2,
};
use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

pub use super::theme::{alpha, rgba};

// ---------------------------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------------------------

/// Per-corner radii (CSS order is nw, ne, se, sw).
#[derive(Clone, Copy, Debug)]
pub struct Radii {
    pub nw: f32,
    pub ne: f32,
    pub se: f32,
    pub sw: f32,
}

impl Radii {
    pub fn all(r: f32) -> Self {
        Radii {
            nw: r,
            ne: r,
            se: r,
            sw: r,
        }
    }
    pub fn top(r: f32) -> Self {
        Radii {
            nw: r,
            ne: r,
            se: 0.0,
            sw: 0.0,
        }
    }
    pub fn bottom(r: f32) -> Self {
        Radii {
            nw: 0.0,
            ne: 0.0,
            se: r,
            sw: r,
        }
    }
    pub fn left(r: f32) -> Self {
        Radii {
            nw: r,
            ne: 0.0,
            se: 0.0,
            sw: r,
        }
    }
    pub fn right(r: f32) -> Self {
        Radii {
            nw: 0.0,
            ne: r,
            se: r,
            sw: 0.0,
        }
    }
}

fn arc(points: &mut Vec<Pos2>, c: Pos2, r: f32, a0: f32, a1: f32) {
    if r <= 0.01 {
        points.push(c);
        return;
    }
    let n = ((r * 1.2).ceil() as usize).clamp(4, 16);
    for i in 0..=n {
        let a = a0 + (a1 - a0) * (i as f32 / n as f32);
        points.push(c + r * Vec2::new(a.cos(), a.sin()));
    }
}

/// Outline of a rounded rectangle, clockwise on screen.
pub fn rrect_points(rect: Rect, r: Radii) -> Vec<Pos2> {
    let (x0, y0, x1, y1) = (rect.min.x, rect.min.y, rect.max.x, rect.max.y);
    let mut p = Vec::new();
    arc(
        &mut p,
        Pos2::new(x0 + r.nw, y0 + r.nw),
        r.nw,
        PI,
        PI + FRAC_PI_2,
    );
    arc(
        &mut p,
        Pos2::new(x1 - r.ne, y0 + r.ne),
        r.ne,
        PI + FRAC_PI_2,
        2.0 * PI,
    );
    arc(
        &mut p,
        Pos2::new(x1 - r.se, y1 - r.se),
        r.se,
        0.0,
        FRAC_PI_2,
    );
    arc(&mut p, Pos2::new(x0 + r.sw, y1 - r.sw), r.sw, FRAC_PI_2, PI);
    p.dedup_by(|a, b| (a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4);
    p
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// Fill a convex outline. `vertex` gives each vertex's colour and uv (uv is ignored without a texture).
/// Edges are feathered by one physical pixel, like egui's own shapes.
pub fn fill_convex(
    painter: &Painter,
    pts: &[Pos2],
    texture: Option<TextureId>,
    vertex: &dyn Fn(Pos2) -> (Color32, Pos2),
) {
    let n = pts.len();
    if n < 3 {
        return;
    }
    let ppp = painter.ctx().pixels_per_point();
    let feather = 1.0 / ppp;
    let area: f32 = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    let sign = if area > 0.0 { 1.0 } else { -1.0 };
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let cur = pts[i];
        let next = pts[(i + 1) % n];
        let edge_n = |a: Pos2, b: Pos2| {
            let d = (b - a).normalized();
            Vec2::new(d.y, -d.x) * sign
        };
        let n1 = edge_n(prev, cur);
        let n2 = edge_n(cur, next);
        let sum = n1 + n2;
        let len = sum.length();
        let nn = if len < 1e-4 { n2 } else { sum / len };
        let miter = (1.0 / nn.dot(n1).max(0.5)).min(2.0);
        normals.push(nn * miter);
    }
    let centroid = pts.iter().fold(Vec2::ZERO, |a, p| a + p.to_vec2()) / n as f32;
    let centroid = centroid.to_pos2();

    let mut mesh = match texture {
        Some(t) => Mesh::with_texture(t),
        None => Mesh::default(),
    };
    let mk = |pos: Pos2, src: Pos2, transparent: bool| {
        let (c, uv) = vertex(src);
        let uv = if texture.is_some() {
            uv
        } else {
            epaint_white_uv()
        };
        Vertex {
            pos,
            uv,
            color: if transparent { Color32::TRANSPARENT } else { c },
        }
    };
    mesh.vertices.push(mk(centroid, centroid, false));
    for i in 0..n {
        mesh.vertices
            .push(mk(pts[i] - normals[i] * (feather * 0.5), pts[i], false));
    }
    for i in 0..n {
        mesh.vertices
            .push(mk(pts[i] + normals[i] * (feather * 0.5), pts[i], true));
    }
    for i in 0..n {
        let j = (i + 1) % n;
        let (ia, ja) = (1 + i as u32, 1 + j as u32);
        let (ib, jb) = ((1 + n + i) as u32, (1 + n + j) as u32);
        mesh.add_triangle(0, ia, ja);
        mesh.add_triangle(ia, ja, ib);
        mesh.add_triangle(ja, jb, ib);
    }
    painter.add(Shape::mesh(mesh));
}

fn epaint_white_uv() -> Pos2 {
    egui::epaint::WHITE_UV
}

/// Vertical two-colour gradient in a rounded rectangle.
pub fn gradient_v(painter: &Painter, rect: Rect, radii: Radii, top: Color32, bottom: Color32) {
    let (y0, h) = (rect.min.y, rect.height().max(0.001));
    fill_convex(painter, &rrect_points(rect, radii), None, &|p: Pos2| {
        (lerp_color(top, bottom, (p.y - y0) / h), Pos2::ZERO)
    });
}

/// Solid anti-aliased rounded rectangle (egui's own `rect_filled` does the same; this keeps per-corner radii).
pub fn solid(painter: &Painter, rect: Rect, radii: Radii, color: Color32) {
    fill_convex(painter, &rrect_points(rect, radii), None, &|_| {
        (color, Pos2::ZERO)
    });
}

/// A filled rectangle textured with a horizontal gradient strip; `uv.x` is the position along the rect.
pub fn gradient_h_tex(painter: &Painter, rect: Rect, radii: Radii, tex: TextureId) {
    let (x0, w) = (rect.min.x, rect.width().max(0.001));
    fill_convex(
        painter,
        &rrect_points(rect, radii),
        Some(tex),
        &|p: Pos2| {
            (
                Color32::WHITE,
                Pos2::new(((p.x - x0) / w).clamp(0.0, 1.0), 0.5),
            )
        },
    );
}

/// A ring (radio buttons).
pub fn ring(painter: &Painter, c: Pos2, radius: f32, width: f32, color: Color32) {
    painter.circle_stroke(c, radius - width / 2.0, egui::Stroke::new(width, color));
}

// ---------------------------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------------------------

/// Lay out text on one line with optional letter spacing.
pub fn text_line(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    spacing: f32,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            extra_letter_spacing: spacing,
            ..egui::TextFormat::simple(font, color)
        },
    );
    painter.layout_job(job)
}

/// Like `text_line`, but never wider than `max_width`: text that does not fit is cut and ends in an
/// ellipsis (`…`). Text that fits is laid out exactly as `text_line` would.
pub fn text_line_fitted(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    job.append(text, 0.0, egui::TextFormat::simple(font, color));
    painter.layout_job(job)
}

/// Lay out text wrapped at `width`; `line_height` is the CSS-style line box height.
pub fn text_wrapped(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    line_height: Option<f32>,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.append(
        text,
        0.0,
        egui::TextFormat {
            line_height,
            ..egui::TextFormat::simple(font, color)
        },
    );
    painter.layout_job(job)
}

/// `text-shadow:0 1px 3px rgba(0,0,0,.8)`: a few offset dark copies, then the text.
pub fn text_with_shadow(painter: &Painter, pos: Pos2, galley: Arc<Galley>, color: Color32) {
    let dark = |a: f32| Color32::from_black_alpha((a * 255.0) as u8);
    // soft halo (blur ~3): four ring offsets at low alpha, then the tight 1px drop
    for (dx, dy, a) in [
        (-1.0, 0.0, 0.16),
        (1.0, 0.0, 0.16),
        (0.0, 1.0, 0.2),
        (-1.0, 1.0, 0.16),
        (1.0, 1.0, 0.16),
        (0.0, 2.0, 0.2),
        (-1.0, 2.0, 0.1),
        (1.0, 2.0, 0.1),
        (0.0, 3.0, 0.08),
    ] {
        painter.galley_with_override_text_color(pos + Vec2::new(dx, dy), galley.clone(), dark(a));
    }
    painter.galley_with_override_text_color(pos + Vec2::new(0.0, 1.0), galley.clone(), dark(0.5));
    painter.galley(pos, galley, color);
}

/// Position that centres a galley inside `rect`.
pub fn center_in(rect: Rect, galley: &Galley) -> Pos2 {
    rect.center() - galley.size() / 2.0
}
