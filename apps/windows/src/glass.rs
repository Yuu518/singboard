use gpui::{prelude::*, *};
use image::{Frame, Rgba, RgbaImage};
use std::f32::consts::PI;
use std::path::Path;
use std::sync::{Arc, OnceLock};

struct Bloom {
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    cos_a: f32,
    sin_a: f32,
    rgb: [f32; 3],
    strength: f32,
}

impl Bloom {
    fn new(cx: f32, cy: f32, rx: f32, ry: f32, angle: f32, rgb: [u8; 3], strength: f32) -> Self {
        Self {
            cx,
            cy,
            rx,
            ry,
            cos_a: angle.cos(),
            sin_a: angle.sin(),
            rgb: [f32::from(rgb[0]), f32::from(rgb[1]), f32::from(rgb[2])],
            strength,
        }
    }

    #[inline]
    fn weight(&self, u: f32, v: f32) -> f32 {
        let dx = u - self.cx;
        let dy = v - self.cy;
        let rx = (dx * self.cos_a + dy * self.sin_a) / self.rx;
        let ry = (-dx * self.sin_a + dy * self.cos_a) / self.ry;
        let d2 = rx * rx + ry * ry;
        if d2 >= 1.0 {
            0.0
        } else {
            let t = 1.0 - d2;
            t * t * t * self.strength
        }
    }
}

#[inline]
fn hash_dither(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    let a = (h & 0xFF) as f32 / 255.0;
    let b = ((h >> 8) & 0xFF) as f32 / 255.0;
    (a - b) * 1.35
}

#[inline]
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn default_backdrop(dark: bool) -> RgbaImage {
    const W: u32 = 960;
    const H: u32 = 600;

    let (c_tl, c_tr, c_bl, c_br, blooms, ribbon_core, ribbon_skirt, core_k, skirt_k) = if dark {
        (
            [5.0f32, 8.0, 18.0],
            [10.0f32, 11.0, 24.0],
            [6.0f32, 13.0, 22.0],
            [13.0f32, 9.0, 23.0],
            [
                Bloom::new(0.12, 0.16, 0.68, 0.52, -0.36, [18, 130, 255], 0.58),
                Bloom::new(0.86, 0.18, 0.62, 0.50, 0.42, [118, 86, 255], 0.48),
                Bloom::new(0.20, 0.88, 0.68, 0.46, 0.24, [16, 198, 228], 0.42),
                Bloom::new(0.82, 0.80, 0.58, 0.46, -0.32, [194, 72, 238], 0.38),
            ],
            [126.0f32, 208.0, 255.0],
            [144.0f32, 112.0, 255.0],
            0.30f32,
            0.20f32,
        )
    } else {
        (
            [231.0f32, 240.0, 253.0],
            [238.0f32, 237.0, 252.0],
            [230.0f32, 245.0, 250.0],
            [243.0f32, 237.0, 249.0],
            [
                Bloom::new(0.13, 0.16, 0.65, 0.48, -0.35, [77, 166, 255], 0.52),
                Bloom::new(0.86, 0.18, 0.60, 0.48, 0.42, [133, 120, 255], 0.42),
                Bloom::new(0.22, 0.88, 0.68, 0.46, 0.25, [59, 208, 238], 0.38),
                Bloom::new(0.80, 0.78, 0.58, 0.45, -0.30, [235, 142, 220], 0.32),
            ],
            [255.0f32, 255.0, 255.0],
            [156.0f32, 214.0, 255.0],
            0.54f32,
            0.26f32,
        )
    };

    let inv_w = 1.0 / (W - 1) as f32;
    let inv_h = 1.0 / (H - 1) as f32;

    let mut wave = Vec::with_capacity(W as usize);
    for x in 0..W {
        let u = x as f32 * inv_w;
        let crest = 0.52 - 0.18 * (u - 0.5)
            + 0.085 * (u * PI * 2.1 - 0.4).sin()
            + 0.035 * (u * PI * 3.7 + 0.8).cos();
        let crest2 = 0.30 + 0.14 * (u - 0.5) + 0.065 * (u * PI * 1.7 + 1.1).cos();
        wave.push((crest, crest2));
    }

    RgbaImage::from_fn(W, H, |x, y| {
        let u = x as f32 * inv_w;
        let v = y as f32 * inv_h;
        let us = u * u * (3.0 - 2.0 * u);
        let vs = v * v * (3.0 - 2.0 * v);

        let mut rgb = [0.0f32; 3];
        for i in 0..3 {
            let top = mix(c_tl[i], c_tr[i], us);
            let bot = mix(c_bl[i], c_br[i], us);
            rgb[i] = mix(top, bot, vs);
        }

        for bloom in &blooms {
            let w = bloom.weight(u, v);
            if w > 0.0 {
                for i in 0..3 {
                    rgb[i] = mix(rgb[i], bloom.rgb[i], w);
                }
            }
        }

        let (crest, crest2) = wave[x as usize];
        let dv1 = (v - crest) / 0.095;
        let core = (-dv1 * dv1).exp() * core_k;
        let dv2 = (v - crest2) / 0.19;
        let skirt = (-dv2 * dv2).exp() * skirt_k;

        for i in 0..3 {
            rgb[i] = mix(rgb[i], ribbon_skirt[i], skirt);
            rgb[i] = mix(rgb[i], ribbon_core[i], core);
        }

        let dither = hash_dither(x, y);
        Rgba([
            (rgb[0] + dither).clamp(0.0, 255.0).round() as u8,
            (rgb[1] + dither).clamp(0.0, 255.0).round() as u8,
            (rgb[2] + dither).clamp(0.0, 255.0).round() as u8,
            255,
        ])
    })
}

pub struct Wallpaper {
    pub custom: bool,
    source: Option<RgbaImage>,
    dark: Option<bool>,
    clear: RgbaImage,
    material_source: Option<Arc<RgbaImage>>,
    thumb: Option<Arc<RenderImage>>,
    tone_light: bool,
    header_tone_light: bool,
    contrast: bool,
    busy: bool,
    adaptive_ink: Option<crate::theme::AdaptiveInk>,
    modal_ink: Option<crate::theme::AdaptiveInk>,
    nav_backdrop: [f32; 3],
    material_key: Option<(u16, u16)>,
}

#[derive(Clone, Copy)]
struct BackdropMetrics {
    tone_light: bool,
    header_tone_light: bool,
    contrast: bool,
    busy: bool,
}

fn night_tone_map(rgb: [f32; 3]) -> [f32; 3] {
    let l = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    let safe_l = l.max(0.0001);
    let target_l = l * (0.94 / (1.0 + 0.52 * safe_l.powf(1.25)));
    let scale = target_l / safe_l;
    [
        (rgb[0] * scale).clamp(0., 1.),
        (rgb[1] * scale).clamp(0., 1.),
        (rgb[2] * scale).clamp(0., 1.),
    ]
}

fn card_glass_alpha(dark: bool, tint: f32) -> f32 {
    let t = tint.clamp(0., 1.);
    if dark {
        0.14 + 0.22 * t + 0.46 * t * t
    } else {
        0.05 + 0.16 * t + 0.59 * t * t
    }
}

fn compute_modal_ink(sample: &RgbaImage, dark: bool) -> crate::theme::AdaptiveInk {
    let total = (sample.width() * sample.height()) as usize;
    if total == 0 {
        return crate::theme::AdaptiveInk {
            light: dark,
            rgb: if dark { 0xf3f5fa } else { 0x1c1c1e },
        };
    }
    let mut sr = 0.0f32;
    let mut sg = 0.0f32;
    let mut sb = 0.0f32;
    for p in sample.pixels() {
        sr += f32::from(p[0]) / 255.;
        sg += f32::from(p[1]) / 255.;
        sb += f32::from(p[2]) / 255.;
    }
    let avg = [sr / total as f32, sg / total as f32, sb / total as f32];
    let (h, s, _) = rgb_to_hsl(avg);
    let out = if dark {
        hsl_to_rgb(h, (s * 0.18).min(0.12), 0.968)
    } else {
        hsl_to_rgb(h, (s * 0.30).min(0.22), 0.105)
    };
    let to_u8 = |v: f32| (v * 255.).round().clamp(0., 255.) as u32;
    let rgb = (to_u8(out[0]) << 16) | (to_u8(out[1]) << 8) | to_u8(out[2]);
    crate::theme::AdaptiveInk { light: dark, rgb }
}

fn compute_adaptive_ink(sample: &RgbaImage, dark: bool) -> crate::theme::AdaptiveInk {
    let w = sample.width();
    let h = sample.height();
    let total = (w * h) as usize;
    if total == 0 {
        return crate::theme::AdaptiveInk {
            light: dark,
            rgb: if dark { 0xf3f5fa } else { 0x1c1c1e },
        };
    }
    let ta = card_glass_alpha(dark, 0.25);
    let (tr, tg, tb) = if dark {
        (0.055f32, 0.067, 0.102)
    } else {
        (1.0f32, 1.0, 1.0)
    };
    let cx0 = w * 18 / 100;
    let cx1 = (w * 95 / 100).max(cx0 + 1).min(w);
    let cy0 = h * 8 / 100;
    let cy1 = (h * 94 / 100).max(cy0 + 1).min(h);
    let mut lumas = Vec::with_capacity(total * 2);
    let mut sum = 0.0f32;
    let mut sr = 0.0f32;
    let mut sg = 0.0f32;
    let mut sb = 0.0f32;
    for y in 0..h {
        let in_y = y >= cy0 && y < cy1;
        for x in 0..w {
            let p = sample.get_pixel(x, y);
            let r = f32::from(p[0]) / 255.;
            let g = f32::from(p[1]) / 255.;
            let b = f32::from(p[2]) / 255.;
            sr += r;
            sg += g;
            sb += b;
            let cr = r * (1. - ta) + tr * ta;
            let cg = g * (1. - ta) + tg * ta;
            let cb = b * (1. - ta) + tb * ta;
            let l = relative_luminance([cr, cg, cb]);
            let weight = if in_y && x >= cx0 && x < cx1 { 2 } else { 1 };
            for _ in 0..weight {
                lumas.push(l);
                sum += l;
            }
        }
    }
    let count = lumas.len();
    let mean = sum / count as f32;
    lumas.sort_by(|a, b| a.total_cmp(b));
    let p30 = lumas[(count * 30 / 100).min(count - 1)];
    let p80 = lumas[(count * 80 / 100).min(count - 1)];
    let light = if !dark {
        mean <= 0.34 || p30 < 0.22 || (p30 < 0.30 && (p80 - p30) >= 0.24)
    } else {
        true
    };
    let avg = [sr / total as f32, sg / total as f32, sb / total as f32];
    let (h, s, _) = rgb_to_hsl(avg);
    let out = if light {
        hsl_to_rgb(h, (s * 0.18).min(0.12), if dark { 0.968 } else { 0.975 })
    } else {
        hsl_to_rgb(h, (s * 0.30).min(0.22), 0.105)
    };
    let to_u8 = |v: f32| (v * 255.).round().clamp(0., 255.) as u32;
    let rgb = (to_u8(out[0]) << 16) | (to_u8(out[1]) << 8) | to_u8(out[2]);
    crate::theme::AdaptiveInk { light, rgb }
}

fn analyze_backdrop(sample: &RgbaImage, dark: bool) -> BackdropMetrics {
    let w = sample.width();
    let h = sample.height();
    let total = (w * h) as usize;
    if total == 0 {
        return BackdropMetrics {
            tone_light: !dark,
            header_tone_light: !dark,
            contrast: false,
            busy: false,
        };
    }
    let mut lumas = Vec::with_capacity(total);
    let mut sum = 0.0f32;
    for p in sample.pixels() {
        let l = relative_luminance([
            f32::from(p[0]) / 255.,
            f32::from(p[1]) / 255.,
            f32::from(p[2]) / 255.,
        ]);
        lumas.push(l);
        sum += l;
    }
    let mean = sum / total as f32;
    let var = lumas
        .iter()
        .map(|&l| {
            let d = l - mean;
            d * d
        })
        .sum::<f32>()
        / total as f32;
    let std_dev = var.sqrt();
    lumas.sort_by(|a, b| a.total_cmp(b));
    let p20 = lumas[(total * 20 / 100).min(total - 1)];
    let p80 = lumas[(total * 80 / 100).min(total - 1)];

    let hx0 = (w * 18 / 100).min(w - 1);
    let hx1 = (w * 60 / 100).clamp(hx0 + 1, w);
    let hy0 = (h * 2 / 100).min(h - 1);
    let hy1 = (h * 20 / 100).clamp(hy0 + 1, h);
    let mut header_sum = 0.0f32;
    let mut header_count = 0u32;
    for y in hy0..hy1 {
        for x in hx0..hx1 {
            let p = sample.get_pixel(x, y);
            header_sum += relative_luminance([
                f32::from(p[0]) / 255.,
                f32::from(p[1]) / 255.,
                f32::from(p[2]) / 255.,
            ]);
            header_count += 1;
        }
    }
    let header_mean = header_sum / header_count.max(1) as f32;

    let tone_light = mean > 0.179;
    let header_tone_light = header_mean > 0.179;
    let contrast = tone_light == dark;
    let high_spread = (p80 - p20) >= 0.16 || std_dev >= 0.11;
    let opposing_patch = if dark { p80 > 0.24 } else { p20 < 0.28 };
    BackdropMetrics {
        tone_light,
        header_tone_light,
        contrast,
        busy: high_spread || opposing_patch,
    }
}

fn material_sigma(source: &RgbaImage, tint: f32, viewport: Size<Pixels>) -> (f32, (u16, u16)) {
    let scale = (f32::from(viewport.width) / source.width() as f32)
        .max(f32::from(viewport.height) / source.height() as f32)
        .max(0.01);
    let css_blur = card_blur_sigma(tint);
    let sigma = (css_blur / scale).clamp(0.75, 42.);
    let key = (
        (tint * 100.).round() as u16,
        (sigma * 4.).round().max(1.) as u16,
    );
    (sigma, key)
}

fn build_material(source: &RgbaImage, tint: f32, sigma: f32) -> Arc<RenderImage> {
    let saturate = glass_saturation(tint);
    let (mut working, eff_sigma) = if tint >= 0.5 && source.width().max(source.height()) > 640 {
        let down = 640. / source.width().max(source.height()) as f32;
        let resized = image::imageops::resize(
            source,
            (source.width() as f32 * down).round().max(1.) as u32,
            (source.height() as f32 * down).round().max(1.) as u32,
            image::imageops::FilterType::Triangle,
        );
        (resized, (sigma * down).clamp(0.75, 42.))
    } else {
        (source.clone(), sigma)
    };
    for pixel in working.pixels_mut() {
        let y = 0.213 * f32::from(pixel[0])
            + 0.715 * f32::from(pixel[1])
            + 0.072 * f32::from(pixel[2]);
        for channel in &mut pixel.0[..3] {
            *channel = (y + (f32::from(*channel) - y) * saturate)
                .round()
                .clamp(0., 255.) as u8;
        }
    }
    let blurred = image::imageops::blur(&working, eff_sigma);
    render_image(blurred)
}

impl Wallpaper {
    pub fn load(file: Option<&Path>) -> Result<Self, String> {
        let source = file
            .map(|path| {
                image::open(path)
                    .map(|image| image.thumbnail(1440, 1000).into_rgba8())
                    .map_err(|e| format!("壁纸读取失败：{e}"))
            })
            .transpose()?;
        Ok(Self::from_source(source))
    }

    fn from_source(source: Option<RgbaImage>) -> Self {
        let mut wallpaper = Self {
            custom: source.is_some(),
            source,
            dark: None,
            clear: RgbaImage::default(),
            material_source: None,
            thumb: None,
            tone_light: true,
            header_tone_light: true,
            contrast: false,
            busy: false,
            adaptive_ink: None,
            modal_ink: None,
            nav_backdrop: [0.91, 0.94, 0.99],
            material_key: None,
        };
        wallpaper.set_dark(false);
        wallpaper
    }

    pub fn modal_ink(&self) -> Option<crate::theme::AdaptiveInk> {
        self.modal_ink
    }

    pub fn adaptive_ink(&self) -> Option<crate::theme::AdaptiveInk> {
        self.adaptive_ink
    }

    pub fn set_dark(&mut self, dark: bool) -> bool {
        if self.dark == Some(dark) {
            return false;
        }
        self.dark = Some(dark);
        self.clear = match &self.source {
            Some(source) => RgbaImage::from_fn(source.width(), source.height(), |x, y| {
                let src = *source.get_pixel(x, y);
                let a = f32::from(src[3]) / 255.;
                if dark {
                    let mapped = night_tone_map([
                        f32::from(src[0]) / 255. * a,
                        f32::from(src[1]) / 255. * a,
                        f32::from(src[2]) / 255. * a,
                    ]);
                    Rgba([
                        (mapped[0] * 255.).round().clamp(0., 255.) as u8,
                        (mapped[1] * 255.).round().clamp(0., 255.) as u8,
                        (mapped[2] * 255.).round().clamp(0., 255.) as u8,
                        255,
                    ])
                } else {
                    let alpha = a * 0.91;
                    Rgba([
                        (f32::from(src[0]) * alpha + 255. * (1. - alpha)).round() as u8,
                        (f32::from(src[1]) * alpha + 255. * (1. - alpha)).round() as u8,
                        (f32::from(src[2]) * alpha + 255. * (1. - alpha)).round() as u8,
                        255,
                    ])
                }
            }),
            None => default_backdrop(dark),
        };
        self.material_key = None;
        let sample = image::imageops::thumbnail(&self.clear, 32, 32);
        self.nav_backdrop = sample_region_rgb(&sample, 0, (sample.width() * 22 / 100).max(1), sample.height() * 8 / 100, (sample.height() * 65 / 100).max(1));
        if self.custom {
            let metrics = analyze_backdrop(&sample, dark);
            self.tone_light = metrics.tone_light;
            self.header_tone_light = metrics.header_tone_light;
            self.contrast = metrics.contrast;
            self.busy = metrics.busy;
        } else {
            self.tone_light = !dark;
            self.header_tone_light = !dark;
            self.contrast = false;
            self.busy = false;
        }
        self.adaptive_ink = Some(compute_adaptive_ink(&sample, dark));
        self.modal_ink = Some(compute_modal_ink(&sample, dark));
        let factor = (1280. / self.clear.width().max(self.clear.height()) as f32).min(1.);
        let scaled = image::imageops::resize(
            &self.clear,
            (self.clear.width() as f32 * factor).round().max(1.) as u32,
            (self.clear.height() as f32 * factor).round().max(1.) as u32,
            image::imageops::FilterType::Triangle,
        );
        self.material_source = Some(Arc::new(scaled));
        self.thumb = self.source.as_ref().map(|src| {
            let preview = image::imageops::resize(
                src,
                96,
                56,
                image::imageops::FilterType::Triangle,
            );
            render_image(preview)
        });
        true
    }

    pub fn background(&self) -> Arc<RenderImage> {
        render_image(self.clear.clone())
    }
}

#[derive(Default)]
pub struct CardBackdrop {
    image: Option<Arc<RenderImage>>,
    source: Option<Arc<RgbaImage>>,
    thumb: Option<Arc<RenderImage>>,
    owner: Option<AnyWindowHandle>,
    custom: bool,
    tone_light: bool,
    header_tone_light: bool,
    contrast: bool,
    busy: bool,
    nav_backdrop: [f32; 3],
    tint: f32,
}

impl Global for CardBackdrop {}

struct GlassGrain(bool);

impl Global for GlassGrain {}

struct GlassPointer {
    pos: Option<Point<Pixels>>,
    updated: std::time::Instant,
}

impl Global for GlassPointer {}

pub fn update_pointer(position: Option<Point<Pixels>>, cx: &mut App) -> bool {
    let now = std::time::Instant::now();
    let prev = cx.try_global::<GlassPointer>().map(|p| (p.pos, p.updated));
    let changed = match (prev, position) {
        (None, None) | (Some((None, _)), None) => false,
        (Some((Some(a), updated)), Some(b)) => {
            if now.duration_since(updated) < std::time::Duration::from_millis(33) {
                return false;
            }
            let dx = f32::from(a.x) - f32::from(b.x);
            let dy = f32::from(a.y) - f32::from(b.y);
            dx * dx + dy * dy >= 16.0 * 16.0
        }
        _ => true,
    };
    if changed {
        cx.set_global(GlassPointer {
            pos: position,
            updated: now,
        });
    }
    changed
}

fn pointer_light_dir(bounds: Bounds<Pixels>, cx: &App) -> [f32; 2] {
    let base = (-0.62f32, -0.78f32);
    let Some(pos) = cx.try_global::<GlassPointer>().and_then(|p| p.pos) else {
        return [base.0, base.1];
    };
    let cx_p = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
    let cy_p = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
    let hw = (f32::from(bounds.size.width) * 0.5).max(80.);
    let hh = (f32::from(bounds.size.height) * 0.5).max(80.);
    let dx = ((f32::from(pos.x) - cx_p) / (hw * 1.8)).clamp(-1., 1.);
    let dy = ((f32::from(pos.y) - cy_p) / (hh * 1.8)).clamp(-1., 1.);
    let dist2 = dx * dx + dy * dy;
    let influence = (1. - dist2 * 0.35).clamp(0.15, 1.) * 0.28;
    let lx = base.0 + dx * influence;
    let ly = base.1 + dy * influence * 0.50;
    let len = (lx * lx + ly * ly).sqrt().max(0.001);
    [lx / len, ly / len]
}

fn lens_strength(tint: f32) -> f32 {
    let t = tint.clamp(0., 1.);
    1. - t * (0.35 + 0.30 * t)
}

fn card_blur_sigma(tint: f32) -> f32 {
    let t = tint.clamp(0., 1.);
    0.8 + t * (2. + t * (6.4 + 4.8 * t))
}

fn floating_blur_sigma(tint: f32) -> f32 {
    0.28 + 0.82 * card_blur_sigma(tint)
}

fn glass_saturation(tint: f32) -> f32 {
    1.10 + 0.12 * tint
}

fn floating_refract_factor(lens: f32) -> f32 {
    1. - 0.85 * (1. - lens)
}

fn floating_disp_factor(lens: f32) -> f32 {
    1. - 0.92 * (1. - lens)
}

fn glass_specular(tint: f32, floating: bool) -> f32 {
    let t = tint.clamp(0., 1.);
    1. - t * (0.10 + 0.20 * t) * if floating { 0.8 } else { 1. }
}

impl crate::Overview {
    pub fn update_card_backdrop(
        &mut self,
        need_blur: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tint = self.workspace.read(cx).glass_tint.clamp(0., 1.);
        let grain = tint >= 0.65;
        if cx
            .try_global::<GlassGrain>()
            .is_none_or(|current| current.0 != grain)
        {
            cx.set_global(GlassGrain(grain));
        }
        let source = self.wallpaper.material_source.clone();
        let owner = window.window_handle();
        let current = cx.try_global::<CardBackdrop>();
        let same_source = current.is_some_and(|c| match (&c.source, &source) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        });
        if !same_source {
            let stale = current.and_then(|c| c.image.clone());
            let stale_thumb = current.and_then(|c| c.thumb.clone());
            cx.set_global(CardBackdrop {
                source: source.clone(),
                thumb: self.wallpaper.thumb.clone(),
                owner: Some(owner),
                custom: self.wallpaper.custom,
                tone_light: self.wallpaper.tone_light,
                header_tone_light: self.wallpaper.header_tone_light,
                contrast: self.wallpaper.contrast,
                busy: self.wallpaper.busy,
                nav_backdrop: self.wallpaper.nav_backdrop,
                tint,
                image: None,
            });
            if let Some(stale) = stale {
                cx.drop_image(stale, Some(window));
            }
            if let Some(stale_thumb) = stale_thumb {
                cx.drop_image(stale_thumb, Some(window));
            }
        } else if current.is_some_and(|b| {
            (b.tint - tint).abs() > 1e-4
                || b.custom != self.wallpaper.custom
                || b.tone_light != self.wallpaper.tone_light
                || b.header_tone_light != self.wallpaper.header_tone_light
                || b.contrast != self.wallpaper.contrast
                || b.busy != self.wallpaper.busy
                || b.nav_backdrop != self.wallpaper.nav_backdrop
        }) {
            let backdrop = cx.global_mut::<CardBackdrop>();
            backdrop.tint = tint;
            backdrop.thumb = self.wallpaper.thumb.clone();
            backdrop.custom = self.wallpaper.custom;
            backdrop.tone_light = self.wallpaper.tone_light;
            backdrop.header_tone_light = self.wallpaper.header_tone_light;
            backdrop.contrast = self.wallpaper.contrast;
            backdrop.busy = self.wallpaper.busy;
            backdrop.nav_backdrop = self.wallpaper.nav_backdrop;
        }
        if !need_blur {
            return;
        }
        let Some(source) = source else { return };
        if self.material_busy {
            return;
        }
        let (sigma, key) = material_sigma(&source, tint, window.viewport_size());
        if self.wallpaper.material_key == Some(key)
            && cx.try_global::<CardBackdrop>().is_some_and(|b| b.image.is_some())
        {
            return;
        }
        self.material_busy = true;
        self.wallpaper.material_key = Some(key);
        let original = source.clone();
        let job = cx
            .background_executor()
            .spawn(async move { build_material(&source, tint, sigma) });
        cx.spawn_in(window, async move |weak, cx| {
            let image = job.await;
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    view.material_busy = false;
                    if view
                        .wallpaper
                        .material_source
                        .as_ref()
                        .is_some_and(|s| Arc::ptr_eq(s, &original))
                    {
                        let stale = cx.global_mut::<CardBackdrop>().image.replace(image);
                        if let Some(stale) = stale {
                            cx.drop_image(stale, Some(window));
                        }
                        window.refresh();
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
}

pub fn card_shadows(dark: bool) -> Vec<BoxShadow> {
    if dark {
        vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.34),
                offset: point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(-2.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.56),
                offset: point(px(0.), px(12.)),
                blur_radius: px(28.),
                spread_radius: px(-10.),
                inset: false,
            },
        ]
    } else {
        vec![BoxShadow {
            color: hsla(0., 0., 0., 0.13),
            offset: point(px(0.), px(8.)),
            blur_radius: px(22.),
            spread_radius: px(-10.),
            inset: false,
        }]
    }
}

pub fn card_hover_rim(palette: crate::theme::Palette, hover: f32) -> gpui::Rgba {
    let h = hover.clamp(0., 1.);
    if palette.0 {
        rgba(0xffffff00 | (0x22 + (28. * h).round() as u32))
    } else if palette.uses_light_ink() {
        rgba(0xffffff00 | (0x36 + (30. * h).round() as u32))
    } else {
        rgba(0x00000000 | (0x10 + (10. * h).round() as u32))
    }
}

pub fn card_hover_shadows(dark: bool, hover: f32) -> Vec<BoxShadow> {
    let h = hover.clamp(0., 1.);
    if h <= 0.001 {
        return card_shadows(dark);
    }
    if dark {
        vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.34 + 0.16 * h),
                offset: point(px(0.), px(2. + 1. * h)),
                blur_radius: px(8. + 4. * h),
                spread_radius: px(-2.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.56 + 0.22 * h),
                offset: point(px(0.), px(12. + 8. * h)),
                blur_radius: px(28. + 14. * h),
                spread_radius: px(-10. - 2. * h),
                inset: false,
            },
        ]
    } else {
        vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.05 * h),
                offset: point(px(0.), px(2.)),
                blur_radius: px(4.),
                spread_radius: px(0.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.13 + 0.11 * h),
                offset: point(px(0.), px(8. + 8. * h)),
                blur_radius: px(22. + 10. * h),
                spread_radius: px(-10. - 2. * h),
                inset: false,
            },
        ]
    }
}

fn hover_glow_sprite() -> &'static Arc<RenderImage> {
    static SPRITE: OnceLock<Arc<RenderImage>> = OnceLock::new();
    SPRITE.get_or_init(|| {
        const SIZE: u32 = 256;
        let half = (SIZE - 1) as f32 * 0.5;
        let image = RgbaImage::from_fn(SIZE, SIZE, |x, y| {
            let dx = (x as f32 - half) / half;
            let dy = (y as f32 - half) / half;
            let r = (dx * dx + dy * dy).sqrt().min(1.);
            let alpha = if r < 0.45 {
                let t = r / 0.45;
                let s = t * t * (3. - 2. * t);
                1.0 - 0.65 * s
            } else {
                let t = (r - 0.45) / 0.55;
                let s = t * t * (3. - 2. * t);
                0.35 * (1.0 - s)
            };
            Rgba([255, 255, 255, (alpha * 255.).round().clamp(0., 255.) as u8])
        });
        render_image(image)
    })
}

pub fn hover_glow_layer(
    pointer: Option<Point<Pixels>>,
    glow: f32,
    dark: bool,
    radius: Pixels,
) -> AnyElement {
    let g = glow.clamp(0., 1.);
    if g <= 0.005 {
        return div().into_any_element();
    }
    let glow_alpha = g * if dark { 0.13 } else { 0.22 };
    div()
        .absolute()
        .inset_0()
        .size_full()
        .overflow_hidden()
        .rounded(radius)
        .child(
            div()
                .absolute()
                .inset_0()
                .size_full()
                .opacity(glow_alpha)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let center = pointer.unwrap_or_else(|| {
                                point(
                                    bounds.origin.x + bounds.size.width * 0.5,
                                    bounds.origin.y + bounds.size.height * 0.5,
                                )
                            });
                            let r = px(200.);
                            let sprite_bounds = Bounds::new(
                                point(center.x - r, center.y - r),
                                size(r * 2., r * 2.),
                            );
                            let _ = window.paint_image(
                                sprite_bounds,
                                sprite_bounds,
                                Corners::all(px(0.)),
                                hover_glow_sprite().clone(),
                                0,
                                false,
                            );
                        },
                    )
                    .size_full(),
                ),
        )
        .into_any_element()
}

pub fn float_shadows(dark: bool) -> Vec<BoxShadow> {
    if dark {
        vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.32),
                offset: point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(-2.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.52),
                offset: point(px(0.), px(10.)),
                blur_radius: px(26.),
                spread_radius: px(-10.),
                inset: false,
            },
        ]
    } else {
        vec![BoxShadow {
            color: hsla(0., 0., 0., 0.14),
            offset: point(px(0.), px(8.)),
            blur_radius: px(22.),
            spread_radius: px(-10.),
            inset: false,
        }]
    }
}

pub fn modal_shadows(dark: bool) -> Vec<BoxShadow> {
    if dark {
        vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.62),
                offset: point(px(0.), px(18.)),
                blur_radius: px(44.),
                spread_radius: px(-10.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.36),
                offset: point(px(0.), px(4.)),
                blur_radius: px(12.),
                spread_radius: px(-2.),
                inset: false,
            },
        ]
    } else {
        vec![
            BoxShadow {
                color: hsla(222. / 360., 0.45, 0.11, 0.22),
                offset: point(px(0.), px(18.)),
                blur_radius: px(42.),
                spread_radius: px(-10.),
                inset: false,
            },
            BoxShadow {
                color: hsla(222. / 360., 0.45, 0.11, 0.12),
                offset: point(px(0.), px(4.)),
                blur_radius: px(12.),
                spread_radius: px(-2.),
                inset: false,
            },
        ]
    }
}

pub fn current_tint(cx: &App) -> f32 {
    cx.try_global::<CardBackdrop>().map_or(0.25, |b| b.tint)
}

pub fn wallpaper_thumb(cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<CardBackdrop>().and_then(|b| b.thumb.clone())
}

pub fn backdrop_image(cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<CardBackdrop>().and_then(|b| b.image.clone())
}

#[derive(Clone, Copy)]
pub struct NavSelectionStyle {
    pub bg: gpui::Rgba,
    pub border: gpui::Rgba,
    pub ink: gpui::Rgba,
}

pub struct ChipSelectionStyle {
    pub tint: gpui::Rgba,
    pub border: gpui::Rgba,
    pub ink: gpui::Rgba,
}

fn sample_region_rgb(image: &RgbaImage, x0: u32, x1: u32, y0: u32, y1: u32) -> [f32; 3] {
    let w = image.width();
    let h = image.height();
    if w == 0 || h == 0 {
        return [0.5, 0.5, 0.5];
    }
    let sx0 = x0.min(w - 1);
    let sx1 = x1.clamp(sx0 + 1, w);
    let sy0 = y0.min(h - 1);
    let sy1 = y1.clamp(sy0 + 1, h);
    let mut sum = [0.0f32; 3];
    let mut count = 0u32;
    for y in sy0..sy1 {
        for x in sx0..sx1 {
            let p = image.get_pixel(x, y);
            sum[0] += f32::from(p[0]) / 255.;
            sum[1] += f32::from(p[1]) / 255.;
            sum[2] += f32::from(p[2]) / 255.;
            count += 1;
        }
    }
    let inv = 1. / count.max(1) as f32;
    [sum[0] * inv, sum[1] * inv, sum[2] * inv]
}

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * srgb_to_linear(rgb[0])
        + 0.7152 * srgb_to_linear(rgb[1])
        + 0.0722 * srgb_to_linear(rgb[2])
}

fn contrast_ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn alpha_blend_rgb(fg: gpui::Rgba, bg: [f32; 3]) -> [f32; 3] {
    let a = fg.a.clamp(0., 1.);
    [
        fg.r * a + bg[0] * (1. - a),
        fg.g * a + bg[1] * (1. - a),
        fg.b * a + bg[2] * (1. - a),
    ]
}

fn rgb_to_hsl(rgb: [f32; 3]) -> (f32, f32, f32) {
    let r = rgb[0].clamp(0., 1.);
    let g = rgb[1].clamp(0., 1.);
    let b = rgb[2].clamp(0., 1.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= 1e-5 {
        return (0., 0., l);
    }
    let s = if l > 0.5 {
        d / (2. - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - r).abs() <= 1e-5 {
        (g - b) / d + if g < b { 6. } else { 0. }
    } else if (max - g).abs() <= 1e-5 {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    h /= 6.;
    (h.rem_euclid(1.), s.clamp(0., 1.), l.clamp(0., 1.))
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s <= 1e-5 {
        return [l, l, l];
    }
    let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
    let p = 2. * l - q;
    let hue = |mut t: f32| {
        t = t.rem_euclid(1.);
        if t < 1. / 6. {
            p + (q - p) * 6. * t
        } else if t < 0.5 {
            q
        } else if t < 2. / 3. {
            p + (q - p) * (2. / 3. - t) * 6.
        } else {
            p
        }
    };
    [hue(h + 1. / 3.), hue(h), hue(h - 1. / 3.)]
}

fn make_rgba(rgb: [f32; 3], a: f32) -> gpui::Rgba {
    gpui::Rgba {
        r: rgb[0].clamp(0., 1.),
        g: rgb[1].clamp(0., 1.),
        b: rgb[2].clamp(0., 1.),
        a: a.clamp(0., 1.),
    }
}

pub fn compute_nav_selection(
    backdrop_rgb: [f32; 3],
    surface: gpui::Rgba,
    dark: bool,
) -> NavSelectionStyle {
    let surface_rgb = alpha_blend_rgb(surface, backdrop_rgb);
    let luma = relative_luminance(surface_rgb);
    let (h, s, _) = rgb_to_hsl(surface_rgb);
    let tint_s = if s < 0.08 { 0. } else { (s * 0.30).min(0.18) };

    let (bg, border) = if !dark {
        if luma >= 0.68 {
            let base = hsl_to_rgb(h, (s * 0.42).min(0.22), 0.24);
            let alpha = 0.11 + 0.05 * ((luma - 0.68) / 0.32).clamp(0., 1.);
            (make_rgba(base, alpha), make_rgba(base, alpha * 1.45))
        } else {
            let base = hsl_to_rgb(h, tint_s, 0.96);
            let darkness = ((0.68 - luma) / 0.68).clamp(0., 1.);
            let alpha = 0.56 + 0.26 * darkness;
            (make_rgba(base, alpha), make_rgba([1., 1., 1.], 0.42 + 0.30 * darkness))
        }
    } else if luma < 0.42 {
        let base = hsl_to_rgb(h, (s * 0.35).min(0.20), 0.88);
        let alpha = 0.18 + 0.10 * (1. - (luma / 0.42).clamp(0., 1.));
        (make_rgba(base, alpha), make_rgba(base, (alpha + 0.12).min(0.42)))
    } else {
        let base = hsl_to_rgb(h, tint_s, 0.12);
        let lightness = ((luma - 0.42) / 0.58).clamp(0., 1.);
        let alpha = 0.66 + 0.20 * lightness;
        (make_rgba(base, alpha), make_rgba([1., 1., 1.], 0.26 + 0.12 * lightness))
    };

    let pill_rgb = alpha_blend_rgb(bg, surface_rgb);
    let dark_ink = if tint_s > 0.01 {
        hsl_to_rgb(h, (s * 0.35).min(0.24), 0.11)
    } else {
        [0.09, 0.10, 0.12]
    };
    let light_ink = if tint_s > 0.01 {
        hsl_to_rgb(h, (s * 0.22).min(0.14), 0.97)
    } else {
        [0.98, 0.98, 0.99]
    };
    let dark_cr = contrast_ratio(dark_ink, pill_rgb);
    let light_cr = contrast_ratio(light_ink, pill_rgb);
    let ink_rgb = if dark_cr >= light_cr {
        if dark_cr >= 7.0 {
            dark_ink
        } else {
            [0.06, 0.07, 0.09]
        }
    } else if light_cr >= 7.0 {
        light_ink
    } else {
        [1., 1., 1.]
    };

    NavSelectionStyle {
        bg,
        border,
        ink: make_rgba(ink_rgb, 1.),
    }
}

fn ensure_pill_contrast(
    ink: gpui::Rgba,
    light_ink: bool,
    surface_rgb: [f32; 3],
    h: f32,
    s: f32,
    mut bg: gpui::Rgba,
    mut border: gpui::Rgba,
) -> (gpui::Rgba, gpui::Rgba) {
    let ink_rgb = [ink.r, ink.g, ink.b];
    let pill_rgb = alpha_blend_rgb(bg, surface_rgb);
    if contrast_ratio(ink_rgb, pill_rgb) >= 7.0 {
        return (bg, border);
    }
    let tint_s = if s < 0.08 { 0. } else { (s * 0.28).min(0.18) };
    let target = if light_ink {
        hsl_to_rgb(h, tint_s, 0.10)
    } else {
        hsl_to_rgb(h, tint_s, 0.96)
    };
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..10 {
        let mid = (lo + hi) * 0.5;
        let cand = make_rgba(target, mid);
        let blended = alpha_blend_rgb(cand, surface_rgb);
        if contrast_ratio(ink_rgb, blended) >= 7.0 {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    bg = make_rgba(target, hi.clamp(0.45, 0.94));
    border = if light_ink {
        make_rgba([1., 1., 1.], 0.30 + 0.14 * hi)
    } else {
        make_rgba([1., 1., 1.], 0.45 + 0.30 * hi)
    };
    (bg, border)
}

pub fn nav_selection_style(
    palette: crate::theme::Palette,
    tint: f32,
    cx: &App,
) -> NavSelectionStyle {
    let ink = palette.ink();
    if !palette.0 && palette.uses_light_ink() {
        return NavSelectionStyle {
            bg: rgba(0xffffff24),
            border: rgba(0xffffff66),
            ink,
        };
    }
    let fallback = if palette.0 {
        [0.06, 0.08, 0.15]
    } else {
        [0.91, 0.94, 0.99]
    };
    let backdrop = cx
        .try_global::<CardBackdrop>()
        .map_or(fallback, |b| b.nav_backdrop);
    let surface = palette.floating(tint);
    let dark = palette.0;
    let base = compute_nav_selection(backdrop, surface, dark);
    let surface_rgb = alpha_blend_rgb(surface, backdrop);
    let (h, s, _) = rgb_to_hsl(surface_rgb);
    let (bg, border) = ensure_pill_contrast(
        ink,
        dark,
        surface_rgb,
        h,
        s,
        base.bg,
        base.border,
    );
    NavSelectionStyle { bg, border, ink }
}

pub fn compute_chip_selection(
    backdrop_rgb: [f32; 3],
    surface: gpui::Rgba,
    dark: bool,
) -> ChipSelectionStyle {
    let surface_rgb = alpha_blend_rgb(surface, backdrop_rgb);
    let luma = relative_luminance(surface_rgb);
    let (h, s, _) = rgb_to_hsl(surface_rgb);
    let tint_s = if s < 0.08 { 0. } else { (s * 0.36).min(0.24) };

    let (tint, border) = if !dark {
        if luma >= 0.34 {
            let base = hsl_to_rgb(h, (s * 0.48).min(0.28), 0.22);
            let alpha = 0.16 + 0.06 * ((luma - 0.34) / 0.66).clamp(0., 1.);
            (make_rgba(base, alpha), make_rgba(base, (alpha * 1.65).min(0.42)))
        } else {
            let base = hsl_to_rgb(h, tint_s, 0.94);
            let darkness = ((0.34 - luma) / 0.34).clamp(0., 1.);
            let alpha = 0.44 + 0.22 * darkness;
            (make_rgba(base, alpha), make_rgba([1., 1., 1.], 0.44 + 0.26 * darkness))
        }
    } else if luma < 0.42 {
        let base = hsl_to_rgb(h, (s * 0.40).min(0.24), 0.88);
        let alpha = 0.17 + 0.08 * (1. - (luma / 0.42).clamp(0., 1.));
        (make_rgba(base, alpha), make_rgba(base, (alpha + 0.14).min(0.44)))
    } else {
        let base = hsl_to_rgb(h, tint_s, 0.12);
        let lightness = ((luma - 0.42) / 0.58).clamp(0., 1.);
        let alpha = 0.66 + 0.20 * lightness;
        (make_rgba(base, alpha), make_rgba([1., 1., 1.], 0.30 + 0.14 * lightness))
    };

    let pill_rgb = alpha_blend_rgb(tint, surface_rgb);
    let dark_ink = if tint_s > 0.01 {
        hsl_to_rgb(h, (s * 0.35).min(0.24), 0.11)
    } else {
        [0.09, 0.10, 0.12]
    };
    let light_ink = if tint_s > 0.01 {
        hsl_to_rgb(h, (s * 0.22).min(0.14), 0.97)
    } else {
        [0.98, 0.98, 0.99]
    };
    let dark_cr = contrast_ratio(dark_ink, pill_rgb);
    let light_cr = contrast_ratio(light_ink, pill_rgb);
    let ink_rgb = if dark_cr >= light_cr {
        if dark_cr >= 7.0 {
            dark_ink
        } else {
            [0.06, 0.07, 0.09]
        }
    } else if light_cr >= 7.0 {
        light_ink
    } else {
        [1., 1., 1.]
    };

    ChipSelectionStyle {
        tint,
        border,
        ink: make_rgba(ink_rgb, 1.),
    }
}

pub fn adaptive_selection_chip(
    palette: crate::theme::Palette,
    cx: &App,
) -> ChipSelectionStyle {
    let ink = palette.ink();
    if !palette.0 && palette.uses_light_ink() {
        return ChipSelectionStyle {
            tint: rgba(0xffffff24),
            border: rgba(0xffffff66),
            ink,
        };
    }
    let fallback = if palette.0 {
        [0.06, 0.08, 0.15]
    } else {
        [0.91, 0.94, 0.99]
    };
    let (backdrop, tint) = cx
        .try_global::<CardBackdrop>()
        .map_or((fallback, 0.5), |b| (b.nav_backdrop, b.tint));
    let surface = palette.card_tinted(true, tint);
    let dark = palette.0;
    let base = compute_chip_selection(backdrop, surface, dark);
    let surface_rgb = alpha_blend_rgb(surface, backdrop);
    let (h, s, _) = rgb_to_hsl(surface_rgb);
    let (bg, border) = ensure_pill_contrast(
        ink,
        dark,
        surface_rgb,
        h,
        s,
        base.tint,
        base.border,
    );
    ChipSelectionStyle {
        tint: bg,
        border,
        ink,
    }
}

pub fn adaptive_pill_layer(
    palette: crate::theme::Palette,
    radius: Pixels,
    tint_overlay: Option<gpui::Rgba>,
    border: gpui::Rgba,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let r = radius
                .min(bounds.size.width * 0.5)
                .min(bounds.size.height * 0.5)
                .max(px(0.));
            let backdrop = cx
                .try_global::<CardBackdrop>()
                .filter(|b| b.owner == Some(window.window_handle()));
            let tint = backdrop.map_or(0.25, |b| b.tint).clamp(0., 1.);
            let smoked = !palette.0 && palette.uses_light_ink();
            let extra = if backdrop.is_some_and(|b| b.contrast) {
                0.04 * tint
            } else {
                0.
            } + if smoked && backdrop.is_some_and(|b| b.busy) {
                0.04 * (1. - 0.5 * tint)
            } else {
                0.
            };
            let dm = palette.dark_mix();
            let wash = palette.adaptive_pill_glass(tint, extra);
            let lens = lens_strength(tint);
            let rf = floating_refract_factor(lens);
            let df = floating_disp_factor(lens);
            let sf = glass_specular(tint, true);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let rim = f32::from(r).min(14.).min(w * 0.32).min(h * 0.38).max(4.);
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: r.into(),
                tint_color: wash,
                blur_sigma: floating_blur_sigma(tint) * 0.85,
                rim_width: rim,
                refract_amount: (rim * 0.60 * rf).min(10.5 * rf),
                dispersion: 0.055 * df,
                depth: 0.25 * rf,
                specular: sf,
                saturation: glass_saturation(tint),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark: dm >= 0.5,
            });
            if let Some(overlay) = tint_overlay {
                window.paint_quad(quad(
                    bounds,
                    r,
                    overlay,
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
            window.paint_quad(quad(
                bounds,
                r,
                transparent_black(),
                px(0.75),
                border,
                BorderStyle::Solid,
            ));
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn backdrop_ink(palette: crate::theme::Palette, _cx: &App) -> gpui::Rgba {
    palette.ink()
}

pub fn backdrop_header_ink(palette: crate::theme::Palette, _cx: &App) -> gpui::Rgba {
    palette.ink()
}

pub fn backdrop_muted(palette: crate::theme::Palette, _cx: &App) -> gpui::Rgba {
    palette.muted()
}

fn backdrop_scrim_sprite(light: bool) -> &'static Arc<RenderImage> {
    static LIGHT: OnceLock<Arc<RenderImage>> = OnceLock::new();
    static DARK: OnceLock<Arc<RenderImage>> = OnceLock::new();
    let slot = if light { &LIGHT } else { &DARK };
    slot.get_or_init(|| {
        const W: u32 = 128;
        const H: u32 = 64;
        let cx = (W - 1) as f32 * 0.5;
        let cy = (H - 1) as f32 * 0.5;
        let (rgb, peak) = if light {
            ([255u8, 255, 255], 0.52f32)
        } else {
            ([12u8, 14, 22], 0.46f32)
        };
        let image = RgbaImage::from_fn(W, H, |x, y| {
            let dx = (x as f32 - cx) / cx;
            let dy = (y as f32 - cy) / cy;
            let r2 = dx * dx + dy * dy;
            let alpha = if r2 >= 1.0 {
                0.0
            } else {
                let t = 1.0 - r2;
                t * t * t * peak
            };
            Rgba([rgb[0], rgb[1], rgb[2], (alpha * 255.).round().clamp(0., 255.) as u8])
        });
        render_image(image)
    })
}

fn heading_scrim_layer(light: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let pad_x = px(24.);
            let pad_y = px(10.);
            let sprite_bounds = Bounds::new(
                point(bounds.origin.x - pad_x, bounds.origin.y - pad_y),
                size(bounds.size.width + pad_x * 2., bounds.size.height + pad_y * 2.),
            );
            let _ = window.paint_image(
                sprite_bounds,
                sprite_bounds,
                Corners::all(px(0.)),
                backdrop_scrim_sprite(light).clone(),
                0,
                false,
            );
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn pill_shadows(dark: bool) -> Vec<BoxShadow> {
    if dark {
        vec![BoxShadow {
            color: hsla(0., 0., 0., 0.30),
            offset: point(px(0.), px(2.)),
            blur_radius: px(10.),
            spread_radius: px(-2.),
            inset: false,
        }]
    } else {
        vec![BoxShadow {
            color: hsla(0., 0., 0., 0.08),
            offset: point(px(0.), px(2.)),
            blur_radius: px(8.),
            spread_radius: px(-2.),
            inset: false,
        }]
    }
}

fn pill_layer(palette: crate::theme::Palette) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let backdrop = cx.try_global::<CardBackdrop>();
            let tint = backdrop.map_or(0.25, |b| b.tint).clamp(0., 1.);
            let smoked = !palette.0 && palette.uses_light_ink();
            let extra = if backdrop.is_some_and(|b| b.contrast || b.busy) {
                0.04 * tint
            } else {
                0.
            } + if smoked && backdrop.is_some_and(|b| b.busy) {
                0.05 * (1. - 0.5 * tint)
            } else {
                0.
            };
            let dm = palette.dark_mix();
            let wash = palette.backdrop_pill_glass(tint, extra);
            let r = (bounds.size.width * 0.5)
                .min(bounds.size.height * 0.5)
                .max(px(0.));
            let lens = lens_strength(tint);
            let rf = floating_refract_factor(lens);
            let df = floating_disp_factor(lens);
            let sf = glass_specular(tint, true);
            let rim = f32::from(r).clamp(5., 14.);
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: r.into(),
                tint_color: wash,
                blur_sigma: floating_blur_sigma(tint),
                rim_width: rim,
                refract_amount: (rim * 0.60 * rf).min(11. * rf),
                dispersion: 0.058 * df,
                depth: 0.28 * rf,
                specular: sf,
                saturation: glass_saturation(tint),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark: dm >= 0.5,
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn build_backdrop_pill(
    content: impl IntoElement,
    muted: bool,
    pad_x: Pixels,
    pad_y: Pixels,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    let custom = cx.try_global::<CardBackdrop>().is_some_and(|b| b.custom);
    if !custom {
        let ink = if muted { palette.muted() } else { palette.ink() };
        return div().text_color(ink).child(content);
    }
    let ink = if muted {
        palette.muted()
    } else {
        palette.ink()
    };
    div().flex().items_center().child(
        div()
            .relative()
            .max_w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded_full()
            .px(pad_x)
            .py(pad_y)
            .shadow(pill_shadows(palette.0))
            .child(pill_layer(palette))
            .child(div().relative().min_w_0().text_color(ink).child(content)),
    )
}

pub fn backdrop_pill(
    content: impl IntoElement,
    muted: bool,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    build_backdrop_pill(content, muted, px(10.), px(3.), palette, cx)
}

pub fn backdrop_title_pill(
    content: impl IntoElement,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    build_backdrop_pill(content, false, px(12.), px(4.), palette, cx)
}

pub fn backdrop_text(
    content: impl IntoElement,
    muted: bool,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    backdrop_pill(content, muted, palette, cx)
}

pub fn backdrop_heading(
    text: impl Into<SharedString>,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    let text: SharedString = text.into();
    let ink = backdrop_header_ink(palette, cx);
    let scrim = cx
        .try_global::<CardBackdrop>()
        .filter(|b| b.custom)
        .map(|_| !palette.uses_light_ink());
    div().flex().items_center().child(
        div()
            .relative()
            .when_some(scrim, |el, light| el.child(heading_scrim_layer(light)))
            .child(div().relative().text_color(ink).child(text)),
    )
}

fn paint_glass_surface(
    bounds: Bounds<Pixels>,
    wash: gpui::Rgba,
    radius: Pixels,
    _minimum_alpha: f32,
    floating: bool,
    window: &mut Window,
    cx: &App,
) {
    let backdrop = cx.try_global::<CardBackdrop>();
    let tint = backdrop.map_or(0.25, |b| b.tint).clamp(0., 1.);
    let contrast = backdrop.is_some_and(|b| b.contrast);
    let busy = backdrop.is_some_and(|b| b.busy);
    let palette = crate::theme::Palette::get(cx);
    let smoked = !palette.0 && palette.uses_light_ink();
    let mut color = wash;
    if contrast {
        color.a = (color.a + 0.04 * tint).min(0.84);
    }
    if smoked && busy {
        let boost = if floating { 0.04 } else { 0.05 } * (1. - 0.5 * tint);
        color.a = (color.a + boost).min(0.84);
    }
    let dark = palette.dark_mix() >= 0.5;
    let lens = lens_strength(tint);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
    let clamped = px(r);
    let rim = if floating {
        r.min(22.).min(w * 0.28).min(h * 0.28).max(6.)
    } else {
        r.min(16.).min(w * 0.26).min(h * 0.26).max(5.)
    };
    let (blur_sigma, refract_amount, dispersion, specular, depth) = if floating {
        let rf = floating_refract_factor(lens);
        let df = floating_disp_factor(lens);
        let sf = glass_specular(tint, true);
        (
            floating_blur_sigma(tint),
            (rim * 0.60 * rf).min(15.5 * rf),
            0.062 * df,
            sf,
            0.24 * rf,
        )
    } else {
        (
            card_blur_sigma(tint),
            (rim * 0.54 * lens).min(9.0 * lens),
            0.055 * (1. - 1.1 * (1. - lens)),
            glass_specular(tint, false),
            0.08,
        )
    };
    window.paint_liquid_glass(PaintLiquidGlass {
        bounds,
        corner_radii: clamped.into(),
        tint_color: color,
        blur_sigma,
        rim_width: rim,
        refract_amount,
        dispersion,
        depth,
        specular,
        saturation: glass_saturation(tint),
        light_dir: pointer_light_dir(bounds, cx),
        squircle_n: 2.0,
        dark,
    });
}

pub fn card_layer(wash: gpui::Rgba, radius: Pixels, minimum_alpha: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            paint_glass_surface(bounds, wash, radius, minimum_alpha, false, window, cx);
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn floating_layer(wash: gpui::Rgba, radius: Pixels, minimum_alpha: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            paint_glass_surface(bounds, wash, radius, minimum_alpha, true, window, cx);
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn popover_layer(wash: gpui::Rgba, radius: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let tint = current_tint(cx);
            let dark = crate::theme::Palette::get(cx).dark_mix() >= 0.5;
            let lens = lens_strength(tint);
            let rf = floating_refract_factor(lens);
            let df = floating_disp_factor(lens);
            let sf = glass_specular(tint, true);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
            let rim = r.min(22.).min(w * 0.28).min(h * 0.28).max(6.);
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: px(r).into(),
                tint_color: wash,
                blur_sigma: floating_blur_sigma(tint).max(4.8),
                rim_width: rim,
                refract_amount: (rim * 0.60 * rf).min(14.0 * rf),
                dispersion: 0.058 * df,
                depth: 0.08 * rf,
                specular: sf,
                saturation: glass_saturation(tint),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark,
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn paint_slider_thumb(
    center: Point<Pixels>,
    (press, flow): (f32, f32),
    palette: crate::theme::Palette,
    window: &mut Window,
    cx: &App,
) {
    let stretch = 1. + 0.16 * flow.abs();
    let width = px((40. + 8. * press) * stretch);
    let height = px((26. + 6. * press) / stretch);
    let radius = height * 0.5;
    let bounds = Bounds::new(
        point(center.x - width * 0.5, center.y - radius),
        size(width, height),
    );
    let dark = palette.dark_mix() >= 0.5;
    window.paint_drop_shadows(
        bounds,
        radius.into(),
        &[BoxShadow {
            color: hsla(0., 0., 0., if dark { 0.28 } else { 0.16 }),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6. + 2. * press),
            spread_radius: px(-1.),
            inset: false,
        }],
    );
    if press > 0.001 {
        let mut light = pointer_light_dir(bounds, cx);
        light[0] += 0.24 * flow;
        window.paint_liquid_glass(PaintLiquidGlass {
            bounds,
            corner_radii: radius.into(),
            tint_color: rgba(0x00000000),
            blur_sigma: 0.,
            rim_width: 11.,
            refract_amount: 6.4 * press,
            dispersion: 0.09 * press,
            depth: press,
            specular: press,
            saturation: 1. + 0.04 * press,
            light_dir: light,
            squircle_n: 2.,
            dark,
        });
    }
    let alpha = 1. - (if dark { 0.93 } else { 0.86 }) * press;
    let rim = gpui::Rgba {
        r: press,
        g: press,
        b: press,
        a: 0.09 + (if dark { 0.15 } else { 0.33 }) * press,
    };
    window.paint_quad(quad(
        bounds,
        radius,
        rgb(0xffffff).opacity(alpha),
        px(0.75),
        rim,
        BorderStyle::Solid,
    ));
}

pub fn nav_pill_layer(
    bg: gpui::Rgba,
    border: gpui::Rgba,
    radius: Pixels,
    motion: f32,
    dark: bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let tint = current_tint(cx);
            let lens = lens_strength(tint);
            let m = motion.clamp(0., 1.);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
            let rim = r.min(14.).max(5.);
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: px(r).into(),
                tint_color: bg,
                blur_sigma: (0.4 + 1.4 * tint) * (1. - 0.5 * m),
                rim_width: rim,
                refract_amount: ((5.5 + 7.5 * m) * lens.max(0.45)).min(rim * 0.72),
                dispersion: (0.045 + 0.055 * m) * lens.max(0.45),
                depth: 0.25 + 0.55 * m,
                specular: (0.72 + 0.28 * m).min(1.0),
                saturation: 1.10 + 0.06 * m,
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark,
            });
            window.paint_quad(quad(
                bounds,
                px(r),
                transparent_black(),
                px(0.85),
                border,
                BorderStyle::Solid,
            ));
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn capsule_rim_layer(dark: bool, spec: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r = (w * 0.5).min(h * 0.5);
            if r < 2. {
                return;
            }
            let rim = (r * 0.65).clamp(4.0, 12.0);
            let tint = current_tint(cx);
            let wash = if dark {
                rgba(0xffffff18)
            } else {
                rgba(0xffffff38)
            };
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: px(r).into(),
                tint_color: wash,
                blur_sigma: 0.4 + 1.2 * tint,
                rim_width: rim,
                refract_amount: (rim * 0.72).min(9.5),
                dispersion: 0.075,
                depth: 0.85,
                specular: spec.clamp(0.4, 1.0),
                saturation: 1.12,
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark,
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn control_layer(
    palette: crate::theme::Palette,
    radius: Pixels,
    extra_fill: bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let backdrop = cx.try_global::<CardBackdrop>();
            let tint = backdrop.map_or(0.25, |b| b.tint).clamp(0., 1.);
            let smoked = !palette.0 && palette.uses_light_ink();
            let extra = if backdrop.is_some_and(|b| b.contrast) {
                0.04 * tint
            } else {
                0.
            } + if smoked && backdrop.is_some_and(|b| b.busy) {
                0.04 * (1. - 0.5 * tint)
            } else {
                0.
            };
            let dm = palette.dark_mix();
            let wash = palette.control_glass(tint, extra);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
            let lens = lens_strength(tint);
            let rim = r.min(12.).min(w * 0.35).min(h * 0.38).max(3.5);
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: px(r).into(),
                tint_color: wash,
                blur_sigma: floating_blur_sigma(tint) * 0.85,
                rim_width: rim,
                refract_amount: (rim * 0.52 * lens).min(8.0 * lens),
                dispersion: 0.048 * lens,
                depth: 0.20 * lens,
                specular: 0.9 * glass_specular(tint, false),
                saturation: glass_saturation(tint),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark: dm >= 0.5,
            });
            if extra_fill {
                window.paint_quad(quad(
                    bounds,
                    px(r),
                    palette.control_extra_fill(),
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn glass_input(
    id: impl Into<ElementId>,
    input: &Entity<gpui_component::input::InputState>,
    mono: bool,
    p: crate::theme::Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .w_full()
        .min_w_0()
        .h(crate::theme::text_px(32.))
        .rounded(px(10.))
        .border_1()
        .border_color(p.control_rim())
        .flex()
        .items_center()
        .when(mono, |el| el.font_family("Consolas"))
        .child(control_layer(p, px(9.), true))
        .child(
            div()
                .relative()
                .w_full()
                .min_w_0()
                .child(
                    gpui_component::input::Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .text_color(p.ink())
                        .w_full(),
                ),
        )
}

pub fn glass_multiline_input(
    id: impl Into<ElementId>,
    editor: &Entity<gpui_component::input::EditorState>,
    height: Pixels,
    p: crate::theme::Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .w_full()
        .min_w_0()
        .h(height)
        .rounded(px(10.))
        .border_1()
        .border_color(p.control_rim())
        .font_family("Consolas")
        .child(control_layer(p, px(9.), true))
        .child(
            div()
                .relative()
                .size_full()
                .p_2()
                .child(
                    gpui_component::input::Editor::new(editor)
                        .h_full()
                        .appearance(false)
                        .bordered(false)
                        .text_color(p.ink()),
                ),
        )
}

const GRAIN_TILE: u32 = 160;
const GRAIN_SHEET: u32 = GRAIN_TILE * 6;

fn tiled_grain() -> &'static Arc<RenderImage> {
    static GRAIN: OnceLock<Arc<RenderImage>> = OnceLock::new();
    GRAIN.get_or_init(|| {
        let image = image::load_from_memory(include_bytes!("../../android/assets/glass_grain.png"))
            .expect("glass grain PNG")
            .into_rgba8();
        let tile = RgbaImage::from_fn(GRAIN_SHEET, GRAIN_SHEET, |x, y| {
            *image.get_pixel(x % GRAIN_TILE, y % GRAIN_TILE)
        });
        render_image(tile)
    })
}

pub fn grain_layer(radius: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if !cx.try_global::<GlassGrain>().is_some_and(|grain| grain.0) {
                return;
            }
            let tile = tiled_grain();
            let sheet = px(GRAIN_SHEET as f32);
            let r = radius
                .min(bounds.size.width * 0.5)
                .min(bounds.size.height * 0.5)
                .max(px(0.));
            let image_size = size(bounds.size.width.max(sheet), bounds.size.height.max(sheet));
            let _ = window.paint_image(
                bounds,
                Bounds::new(bounds.origin, image_size),
                r.into(),
                tile.clone(),
                0,
                false,
            );
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn render_image(mut image: RgbaImage) -> Arc<RenderImage> {
    for p in image.pixels_mut() {
        p.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(image)]))
}

#[cfg(test)]
mod tests {
    use super::{GRAIN_SHEET, GRAIN_TILE, Wallpaper, default_backdrop, tiled_grain};

    #[test]
    fn grain_repeats_every_160_pixels_without_changing_its_alpha() {
        let tile = tiled_grain().as_bytes(0).unwrap();
        let sheet = GRAIN_SHEET as usize;
        let stride = GRAIN_TILE as usize;
        assert_eq!(tile.len(), sheet * sheet * 4);
        for y in 0..stride {
            let at = |x: usize, y: usize| &tile[(y * sheet + x) * 4..(y * sheet + x + stride) * 4];
            assert_eq!(at(0, y), at(stride, y));
            assert_eq!(at(0, y), at(0, y + stride));
        }
        let alpha = tile.chunks_exact(4).map(|pixel| pixel[3]);
        assert_eq!((alpha.clone().min(), alpha.max()), (Some(1), Some(10)));
    }

    #[test]
    fn default_backdrop_renders_distinct_light_and_dark_auroras() {
        let light = default_backdrop(false);
        let dark = default_backdrop(true);
        assert_eq!(light.dimensions(), (960, 600));
        assert_eq!(dark.dimensions(), (960, 600));

        let l_tl = light.get_pixel(80, 80).0;
        let l_br = light.get_pixel(820, 500).0;
        assert_ne!(l_tl, l_br);
        assert!(l_tl[2] > l_tl[0]);

        let d_tl = dark.get_pixel(80, 80).0;
        let d_center = dark.get_pixel(480, 300).0;
        assert_ne!(d_tl, d_center);
        assert!(
            u16::from(l_tl[0]) + u16::from(l_tl[1])
                > u16::from(d_tl[0]) + u16::from(d_tl[1]) + 200
        );

        let mut wp = Wallpaper::load(None).unwrap();
        assert!(!wp.custom);
        assert!(wp.set_dark(true));
        assert!(!wp.set_dark(true));
        assert!(wp.set_dark(false));
    }

    #[test]
    fn nav_selection_maintains_high_contrast_across_backdrops() {
        let scenarios = [
            ([0.24, 0.27, 0.46], gpui::Rgba { r: 1., g: 1., b: 1., a: 0.18 }, false),
            ([0.96, 0.97, 0.99], gpui::Rgba { r: 1., g: 1., b: 1., a: 0.55 }, false),
            ([0.72, 0.41, 0.25], gpui::Rgba { r: 1., g: 1., b: 1., a: 0.20 }, false),
            ([0.08, 0.10, 0.18], gpui::Rgba { r: 0.17, g: 0.17, b: 0.19, a: 0.30 }, true),
            ([0.92, 0.93, 0.95], gpui::Rgba { r: 0.17, g: 0.17, b: 0.19, a: 0.15 }, true),
        ];
        for (backdrop, surface, dark) in scenarios {
            let style = super::compute_nav_selection(backdrop, surface, dark);
            let surface_rgb = super::alpha_blend_rgb(surface, backdrop);
            let pill_rgb = super::alpha_blend_rgb(style.bg, surface_rgb);
            let cr = super::contrast_ratio([style.ink.r, style.ink.g, style.ink.b], pill_rgb);
            assert!(cr >= 7.0, "contrast ratio {cr} too low for backdrop {backdrop:?} dark={dark}");
        }
    }

    #[test]
    fn chip_selection_maintains_high_contrast_across_backdrops() {
        let scenarios = [
            ([0.75, 0.88, 0.98], gpui::Rgba { r: 1., g: 1., b: 1., a: 0.24 }, false),
            ([0.96, 0.97, 0.99], gpui::Rgba { r: 1., g: 1., b: 1., a: 0.50 }, false),
            ([0.24, 0.27, 0.46], gpui::Rgba { r: 1., g: 1., b: 1., a: 0.20 }, false),
            ([0.12, 0.16, 0.28], gpui::Rgba { r: 0.17, g: 0.17, b: 0.19, a: 0.30 }, true),
            ([0.92, 0.93, 0.95], gpui::Rgba { r: 0.17, g: 0.17, b: 0.19, a: 0.20 }, true),
        ];
        for (backdrop, surface, dark) in scenarios {
            let style = super::compute_chip_selection(backdrop, surface, dark);
            let surface_rgb = super::alpha_blend_rgb(surface, backdrop);
            let pill = super::alpha_blend_rgb(style.tint, surface_rgb);
            let cr = super::contrast_ratio([style.ink.r, style.ink.g, style.ink.b], pill);
            assert!(cr >= 7.0, "chip contrast ratio {cr} too low for backdrop {backdrop:?} dark={dark}");
        }
    }

    #[test]
    fn analyze_backdrop_flags_busy_split_tone_wallpapers() {
        let calm_light = image::RgbaImage::from_pixel(32, 32, image::Rgba([230, 236, 246, 255]));
        let calm = super::analyze_backdrop(&calm_light, false);
        assert!(calm.tone_light);
        assert!(calm.header_tone_light);
        assert!(!calm.contrast);
        assert!(!calm.busy);

        let split = image::RgbaImage::from_fn(32, 32, |_, y| {
            if y < 10 {
                image::Rgba([40, 44, 72, 255])
            } else {
                image::Rgba([235, 238, 248, 255])
            }
        });
        let mixed = super::analyze_backdrop(&split, false);
        assert!(mixed.tone_light);
        assert!(!mixed.header_tone_light);
        assert!(!mixed.contrast);
        assert!(mixed.busy);
    }

    #[test]
    fn liquid_glass_curves_stay_clear_at_default_and_struct_layout_is_tight() {
        assert_eq!(std::mem::size_of::<gpui::LiquidGlass>(), 120);
        assert_eq!(std::mem::size_of::<gpui::Shadow>(), 128);
        assert!(super::lens_strength(0.25) > 0.70);
        assert!(super::floating_blur_sigma(0.25) < super::card_blur_sigma(0.25));
        assert!(super::floating_blur_sigma(0.25) < 2.5);
        assert!((super::card_blur_sigma(1.0) - 14.0).abs() < 0.00001);
        for i in 1..=200 {
            let t = i as f32 / 200.;
            let previous = (i - 1) as f32 / 200.;
            assert!(super::card_blur_sigma(t) > super::card_blur_sigma(previous));
            assert!(super::floating_blur_sigma(t) > super::floating_blur_sigma(previous));
            let lens = super::lens_strength(t);
            assert!(lens >= 0.349 && lens < super::lens_strength(previous));
            assert!(super::floating_refract_factor(lens) >= lens);
            for floating in [false, true] {
                let spec = super::glass_specular(t, floating);
                assert!(spec >= 0.699 && spec <= super::glass_specular(previous, floating));
            }
        }

        let bright = image::RgbaImage::from_pixel(16, 16, image::Rgba([235, 240, 250, 255]));
        assert!(!super::compute_adaptive_ink(&bright, false).light);
        let dark_split = image::RgbaImage::from_fn(16, 16, |x, _| {
            if x < 6 {
                image::Rgba([24, 18, 40, 255])
            } else {
                image::Rgba([240, 232, 245, 255])
            }
        });
        assert!(super::compute_adaptive_ink(&dark_split, false).light);
        assert!(!super::compute_modal_ink(&dark_split, false).light);
        assert!(super::compute_adaptive_ink(&bright, true).light);

        let smoked_ink = super::compute_adaptive_ink(&dark_split, false);
        let smoked_palette =
            crate::theme::Palette::from_base(crate::theme::PaletteBase(false, true, Some(smoked_ink)));
        let smoked_card = smoked_palette.card_tinted(true, 0.25);
        assert!(smoked_card.r < 0.15 && smoked_card.g < 0.15 && smoked_card.b < 0.20);
        assert!(smoked_card.a > 0.20 && smoked_card.a < 0.28);
        let smoked_pill = smoked_palette.backdrop_pill_glass(0.25, 0.);
        assert!(smoked_pill.r < 0.15 && smoked_pill.a > 0.25 && smoked_pill.a < 0.35);
        let modal_ink = super::compute_modal_ink(&dark_split, false);
        let modal_palette =
            crate::theme::Palette::from_base(crate::theme::PaletteBase(false, true, Some(modal_ink)));
        let modal_pop = modal_palette.popover(0.25);
        assert!(modal_pop.r > 0.95 && modal_pop.g > 0.95 && modal_pop.b > 0.95);
    }

    #[test]
    fn tint_sweep_preserves_wallpaper_ink_and_glass_polarity() {
        for dark_width in [0, 16, 32] {
            let source = image::RgbaImage::from_fn(32, 32, |x, _| {
                if x < dark_width {
                    image::Rgba([24, 18, 40, 255])
                } else {
                    image::Rgba([240, 232, 245, 255])
                }
            });
            let mut wallpaper = super::Wallpaper::from_source(Some(source));
            for dark in [false, true, false] {
                wallpaper.set_dark(dark);
                let ink = wallpaper.adaptive_ink().unwrap();
                assert_eq!(ink.light, dark || dark_width > 0);
                let mut prev = (0., 0.);
                for step in 0..=200 {
                    let t = step.min(200 - step) as f32 / 100.;
                    let current = wallpaper.adaptive_ink();
                    assert!(current == Some(ink));
                    let palette = crate::theme::Palette::from_base(crate::theme::PaletteBase(
                        dark, true, current,
                    ));
                    let card = palette.card_tinted(true, t);
                    let float = palette.floating(t);
                    assert_eq!(card.r < 0.15, ink.light);
                    assert_eq!(float.r < 0.15, ink.light);
                    if dark {
                        assert_eq!(palette.backdrop_pill_glass(t, 0.), float);
                    }
                    if step <= 100 {
                        assert!(card.a >= prev.0 && float.a >= prev.1);
                    } else {
                        assert!(card.a <= prev.0 && float.a <= prev.1);
                    }
                    prev = (card.a, float.a);
                }
            }
        }
    }

    #[test]
    fn night_tone_map_is_monotonic_and_preserves_shadows() {
        let mut prev_l = -1.0f32;
        for step in 0..=20 {
            let v = step as f32 / 20.0;
            let mapped = super::night_tone_map([v, v, v]);
            let l = 0.2126 * mapped[0] + 0.7152 * mapped[1] + 0.0722 * mapped[2];
            assert!(l >= prev_l, "night_tone_map reversed at v={v}: {l} < {prev_l}");
            prev_l = l;
        }
        let shadow = super::night_tone_map([0.12, 0.16, 0.24]);
        assert!(shadow[2] > 0.18, "dark wallpaper shadows lost too much detail: {shadow:?}");
        let bright = super::night_tone_map([0.96, 0.96, 0.96]);
        assert!(bright[0] > 0.55 && bright[0] < 0.66, "bright wallpaper out of target range: {bright:?}");
        assert!((bright[0] - bright[2]).abs() < 1e-5, "neutral white should stay hue-neutral: {bright:?}");
        let skin = super::night_tone_map([0.96, 0.84, 0.80]);
        assert!(skin[0] > skin[1] && skin[1] > skin[2], "warm skin hue flipped: {skin:?}");
    }
}
