//! Textures baked at start-up: banner art, vignette, progress gradient, brand logos (+ drop shadow).
//! Images are scaled once to physical pixels (Lanczos) so they are drawn 1:1 and stay crisp; egui has
//! no mip-maps (SPEC-C 6.2).

use super::logic::Look;
use super::theme::*;
use eframe::egui::{self, Color32, ColorImage, IconData, TextureHandle, TextureOptions, Vec2};
use image::imageops::FilterType;

const BG_JPG: &[u8] = include_bytes!("../../../../assets/bg.jpg");
const LOGO_NEXUS: &[u8] = include_bytes!("../../../../assets/logo-nexus.png");
const LOGO_BEZGELOR: &[u8] = include_bytes!("../../../../assets/logo-bezgelor.png");
const ICON_NEXUS: &[u8] = include_bytes!("../../../../assets/nexus-256.png");
const ICON_BEZGELOR: &[u8] = include_bytes!("../../../../assets/bezgelor-256.png");

pub struct Logo {
    pub tex: TextureHandle,
    pub shadow: TextureHandle,
    /// Logo size in points.
    pub size: Vec2,
    /// Extra border of the shadow texture, in points.
    pub shadow_pad: f32,
}

pub struct Assets {
    ppp: f32,
    pub bg: TextureHandle,
    pub vignette: TextureHandle,
    pub fill_grad: TextureHandle,
    logos: [Option<Logo>; 2],
}

fn look_index(look: Look) -> usize {
    match look {
        Look::Nexus => 0,
        Look::Bezgelor => 1,
    }
}

impl Assets {
    pub fn new(ctx: &egui::Context) -> Self {
        let ppp = ctx.pixels_per_point();
        // both logos up front, so switching Look never stalls a frame
        let logos = [
            Some(load_logo(ctx, Look::Nexus, ppp)),
            Some(load_logo(ctx, Look::Bezgelor, ppp)),
        ];
        Assets {
            ppp,
            bg: load_bg(ctx, ppp),
            vignette: load_vignette(ctx),
            fill_grad: load_fill_gradient(ctx),
            logos,
        }
    }

    /// Rebuild the pixel-size dependent textures when the display scale changed (window moved to another screen).
    pub fn refresh_scale(&mut self, ctx: &egui::Context) {
        let ppp = ctx.pixels_per_point();
        if (ppp - self.ppp).abs() > 0.01 {
            self.ppp = ppp;
            self.bg = load_bg(ctx, ppp);
            self.logos = [None, None];
        }
    }

    pub fn logo(&mut self, ctx: &egui::Context, look: Look) -> &Logo {
        let i = look_index(look);
        if self.logos[i].is_none() {
            self.logos[i] = Some(load_logo(ctx, look, self.ppp));
        }
        self.logos[i].as_ref().expect("logo just loaded")
    }
}

fn decode(bytes: &[u8]) -> image::DynamicImage {
    image::load_from_memory(bytes).expect("embedded image decodes")
}

/// `bg.jpg` covered into the 1022 x 556 banner (object-fit: cover, centred), at physical pixel size.
fn load_bg(ctx: &egui::Context, ppp: f32) -> TextureHandle {
    let img = decode(BG_JPG).to_rgb8();
    let tw = (1022.0 * ppp).round() as u32;
    let th = (BANNER_H * ppp).round() as u32;
    // object-fit: cover into 1022 x 556 crops 9.45 output px at the top and bottom, which is 17.75 source
    // rows; cropping whole source rows (18) keeps the scale within .05% of the page.
    let crop =
        (((1080.0f32 - 556.0 / (1022.0 / 1920.0)) / 2.0).round() as u32).min(img.height() / 4);
    let src =
        image::imageops::crop_imm(&img, 0, crop, img.width(), img.height() - 2 * crop).to_image();
    let resized = image::imageops::resize(&src, tw, th, FilterType::Lanczos3);
    let ci = ColorImage::from_rgb([tw as usize, th as usize], resized.as_raw());
    ctx.load_texture("bg", ci, TextureOptions::LINEAR)
}

/// The two vignette layers of SPEC-C 6.3 composited into one translucent texture.
fn load_vignette(ctx: &egui::Context) -> TextureHandle {
    let (w, h) = (256usize, 140usize);
    let (cx, cy) = (0.5f32, 0.4f32);
    let (rx, ry) = (1.2f32, 0.9f32);
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let fx = (x as f32 + 0.5) / w as f32;
            let fy = (y as f32 + 0.5) / h as f32;
            // radial layer (underneath)
            let d = (((fx - cx) / rx).powi(2) + ((fy - cy) / ry).powi(2)).sqrt();
            let a_r = 0.45 * ((d - 0.55) / 0.45).clamp(0.0, 1.0);
            // linear layer (on top): .35 -> 0 over 0..22%, 0 until 72%, then up to .6
            let a_l = if fy < 0.22 {
                0.35 * (1.0 - fy / 0.22)
            } else if fy > 0.72 {
                0.6 * (fy - 0.72) / 0.28
            } else {
                0.0
            };
            let (cl, cr) = ([10.0f32, 11.0, 13.0], [8.0f32, 9.0, 11.0]);
            let a = a_l + a_r * (1.0 - a_l);
            let mut c = [0u8; 3];
            for k in 0..3 {
                c[k] = (cl[k] * a_l + cr[k] * a_r * (1.0 - a_l))
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
            let a8 = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            // premultiplied colour must not exceed alpha
            px.push(Color32::from_rgba_premultiplied(
                c[0].min(a8),
                c[1].min(a8),
                c[2].min(a8),
                a8,
            ));
        }
    }
    let ci = ColorImage::new([w, h], px);
    ctx.load_texture("vignette", ci, TextureOptions::LINEAR)
}

fn load_fill_gradient(ctx: &egui::Context) -> TextureHandle {
    let w = 256usize;
    let mut px = Vec::with_capacity(w);
    for i in 0..w {
        let t = i as f32 / (w - 1) as f32;
        let mut c = [0u8; 3];
        for k in 0..FILL_STOPS.len() - 1 {
            let (t0, c0) = FILL_STOPS[k];
            let (t1, c1) = FILL_STOPS[k + 1];
            if t >= t0 && t <= t1 {
                let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
                for j in 0..3 {
                    c[j] = (c0[j] as f32 + (c1[j] as f32 - c0[j] as f32) * f).round() as u8;
                }
                break;
            }
        }
        px.push(Color32::from_rgb(c[0], c[1], c[2]));
    }
    let ci = ColorImage::new([w, 1], px);
    ctx.load_texture("fill-gradient", ci, TextureOptions::LINEAR)
}

fn load_logo(ctx: &egui::Context, look: Look, ppp: f32) -> Logo {
    let (bytes, width_pts) = match look {
        Look::Nexus => (LOGO_NEXUS, LOGO_W_NEXUS),
        Look::Bezgelor => (LOGO_BEZGELOR, LOGO_W_BEZ),
    };
    let img = decode(bytes).to_rgba8();
    let w_pts = width_pts;
    let h_pts = width_pts * img.height() as f32 / img.width() as f32;
    let (tw, th) = ((w_pts * ppp).round() as u32, (h_pts * ppp).round() as u32);

    // premultiply, scale, keep premultiplied
    let mut pm = img.clone();
    for p in pm.pixels_mut() {
        let a = p.0[3] as u32;
        for c in p.0.iter_mut().take(3) {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
    let scaled = image::imageops::resize(&pm, tw, th, FilterType::Lanczos3);
    let mut pixels = Vec::with_capacity((tw * th) as usize);
    let mut alpha = vec![0f32; (tw * th) as usize];
    for (i, p) in scaled.pixels().enumerate() {
        let a = p.0[3];
        pixels.push(Color32::from_rgba_premultiplied(
            p.0[0].min(a),
            p.0[1].min(a),
            p.0[2].min(a),
            a,
        ));
        alpha[i] = a as f32 / 255.0;
    }
    let ci = ColorImage::new([tw as usize, th as usize], pixels);
    let tex = ctx.load_texture(
        format!("logo-{}", look_index(look)),
        ci,
        TextureOptions::LINEAR,
    );

    // drop-shadow(0 5px 14px rgba(0,0,0,.55)): the CSS filter's blur value is the gaussian standard
    // deviation itself (measured against a Chrome render: sigma 14, not 7); tint black x .55
    let pad_pts = 42.0f32;
    let pad = (pad_pts * ppp).round() as usize;
    let (sw, sh) = (tw as usize + 2 * pad, th as usize + 2 * pad);
    let mut plane = vec![0f32; sw * sh];
    for y in 0..th as usize {
        for x in 0..tw as usize {
            plane[(y + pad) * sw + x + pad] = alpha[y * tw as usize + x];
        }
    }
    gaussian_blur(&mut plane, sw, sh, 14.0 * ppp);
    let spx: Vec<Color32> = plane
        .iter()
        .map(|a| Color32::from_black_alpha((a * 0.55 * 255.0).round().clamp(0.0, 255.0) as u8))
        .collect();
    let sci = ColorImage::new([sw, sh], spx);
    let shadow = ctx.load_texture(
        format!("logo-shadow-{}", look_index(look)),
        sci,
        TextureOptions::LINEAR,
    );

    Logo {
        tex,
        shadow,
        size: Vec2::new(w_pts, h_pts),
        shadow_pad: pad as f32 / ppp,
    }
}

/// Separable gaussian blur of a single plane.
fn gaussian_blur(plane: &mut [f32], w: usize, h: usize, sigma: f32) {
    let radius = (sigma * 3.0).ceil() as i32;
    let mut k: Vec<f32> = (-radius..=radius)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f32 = k.iter().sum();
    for v in &mut k {
        *v /= sum;
    }
    let mut tmp = vec![0f32; plane.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (i, kv) in k.iter().enumerate() {
                let xx = x as i32 + i as i32 - radius;
                if xx >= 0 && (xx as usize) < w {
                    acc += plane[y * w + xx as usize] * kv;
                }
            }
            tmp[y * w + x] = acc;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (i, kv) in k.iter().enumerate() {
                let yy = y as i32 + i as i32 - radius;
                if yy >= 0 && (yy as usize) < h {
                    acc += tmp[yy as usize * w + x] * kv;
                }
            }
            plane[y * w + x] = acc;
        }
    }
}

/// Window / taskbar icon for a Look (SPEC-C 10).
pub fn icon_data(look: Look) -> IconData {
    let bytes = match look {
        Look::Nexus => ICON_NEXUS,
        Look::Bezgelor => ICON_BEZGELOR,
    };
    let img = decode(bytes).to_rgba8();
    IconData {
        width: img.width(),
        height: img.height(),
        rgba: img.into_raw(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every start decodes these with `expect()`: a truncated or wrong file must fail here, not in a
    /// player's window (ui-render-10). Same decoder as `decode`, with the file's name in the message.
    fn try_decode(name: &str, bytes: &[u8]) -> image::DynamicImage {
        image::load_from_memory(bytes).unwrap_or_else(|e| panic!("{name} does not decode: {e}"))
    }

    #[test]
    fn every_embedded_image_decodes_to_real_pixels() {
        for (name, bytes) in [
            ("bg.jpg", BG_JPG),
            ("logo-nexus.png", LOGO_NEXUS),
            ("logo-bezgelor.png", LOGO_BEZGELOR),
            ("nexus-256.png", ICON_NEXUS),
            ("bezgelor-256.png", ICON_BEZGELOR),
        ] {
            let img = try_decode(name, bytes);
            assert!(img.width() > 0 && img.height() > 0, "{name} has no pixels");
        }
    }

    #[test]
    fn both_window_icons_are_square_and_fully_filled() {
        for look in [Look::Nexus, Look::Bezgelor] {
            let icon = icon_data(look);
            assert_eq!(icon.width, icon.height, "{look:?} icon is not square");
            assert_eq!(
                icon.rgba.len(),
                icon.width as usize * icon.height as usize * 4,
                "{look:?} icon buffer does not match its size"
            );
            assert!(
                icon.rgba.chunks(4).any(|px| px[3] > 0),
                "{look:?} icon is fully transparent"
            );
        }
    }

    #[test]
    fn a_truncated_png_is_caught_by_the_decode_check() {
        // proves the check above would have failed for the audit's case (a cut-off icon)
        let cut = &ICON_NEXUS[..ICON_NEXUS.len() / 2];
        assert!(image::load_from_memory(cut).is_err());
    }
}
