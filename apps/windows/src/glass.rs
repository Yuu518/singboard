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
    thumb: Option<Arc<RenderImage>>,
    ink: Option<WallpaperInk>,
    nav_backdrop: [f32; 3],
}

const SOLID_FLOOR: f32 = 0.88;
const SOLID_ALPHA_MAX: f32 = 0.96;

fn glass_surface(backdrop: [f32; 3], wash: gpui::Rgba, dark: bool) -> [f32; 3] {
    let u = ((wash.a - 0.82) / 0.06).clamp(0., 1.);
    let scatter = (if dark { 0.07 } else { 0.14 }) * (1. - u * u * (3. - 2. * u));
    let level = 0.2126 * backdrop[0] + 0.7152 * backdrop[1] + 0.0722 * backdrop[2];
    let transmission = if dark { 1. - 0.16 * (level + wash.a) } else { 1. };
    let pigment = [wash.r, wash.g, wash.b];
    std::array::from_fn(|i| {
        let diffuse = mix(pigment[i], 2. * backdrop[i] - level, scatter).clamp(0., 1.);
        mix(backdrop[i] * transmission, diffuse, wash.a)
    })
}

fn lift_alpha(alpha: f32, base: f32, floor: f32, max: f32) -> f32 {
    if floor <= base || alpha >= max {
        return alpha;
    }
    max - (max - alpha) * (max - floor) / (max - base)
}

fn legible_wash(
    wash: gpui::Rgba,
    palette: crate::theme::Palette,
    cx: &App,
) -> gpui::Rgba {
    if !solid_glass(cx) {
        return wash;
    }
    let base = palette.card_tinted(true, 0.).a;
    gpui::Rgba {
        a: lift_alpha(wash.a, base, SOLID_FLOOR, SOLID_ALPHA_MAX),
        ..wash
    }
}

pub fn solid_glass(cx: &App) -> bool {
    cx.try_global::<crate::theme::Appearance>()
        .is_some_and(|appearance| appearance.accessibility.solid())
}

fn solid_wash(wash: gpui::Rgba, cx: &App) -> gpui::Rgba {
    if solid_glass(cx) {
        gpui::Rgba {
            a: wash.a.max(SOLID_FLOOR),
            ..wash
        }
    } else {
        wash
    }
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

struct WallpaperInk {
    sample: [f32; 3],
    light: crate::theme::AdaptiveInk,
    modal: crate::theme::AdaptiveInk,
}

impl WallpaperInk {
    fn card(&self, tint: f32) -> crate::theme::AdaptiveInk {
        if self.modal.light {
            return self.modal;
        }
        let palette = crate::theme::Palette::from_base(crate::theme::PaletteBase(false, true, None));
        let wash = palette.card_tinted(true, tint);
        let rgb = glass_surface(self.sample, wash, false);
        if relative_luminance(rgb) < 0.18 { self.light } else { self.modal }
    }
}

fn compute_adaptive_ink(sample: &RgbaImage, dark: bool) -> Option<WallpaperInk> {
    let w = sample.width();
    let h = sample.height();
    let total = (w * h) as usize;
    if total == 0 {
        return None;
    }
    let cx0 = w * 18 / 100;
    let cx1 = (w * 95 / 100).max(cx0 + 1).min(w);
    let cy0 = h * 8 / 100;
    let cy1 = (h * 94 / 100).max(cy0 + 1).min(h);
    let mut lumas = Vec::with_capacity(total * 2);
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
            let l = relative_luminance([r, g, b]);
            let weight = if in_y && x >= cx0 && x < cx1 { 2 } else { 1 };
            for _ in 0..weight {
                lumas.push((l, [r, g, b]));
            }
        }
    }
    let count = lumas.len();
    let (_, p30, _) = lumas.select_nth_unstable_by(count * 30 / 100, |a, b| a.0.total_cmp(&b.0));
    let avg = [sr / total as f32, sg / total as f32, sb / total as f32];
    let (h, s, _) = rgb_to_hsl(avg);
    let color = |light| {
        let out = if light {
            hsl_to_rgb(h, (s * 0.18).min(0.12), if dark { 0.968 } else { 0.975 })
        } else {
            hsl_to_rgb(h, (s * 0.30).min(0.22), 0.105)
        };
        let to_u8 = |v: f32| (v * 255.).round().clamp(0., 255.) as u32;
        let rgb = (to_u8(out[0]) << 16) | (to_u8(out[1]) << 8) | to_u8(out[2]);
        crate::theme::AdaptiveInk { light, rgb }
    };
    Some(WallpaperInk {
        sample: p30.1,
        light: color(true),
        modal: color(dark),
    })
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
            thumb: None,
            ink: None,
            nav_backdrop: [0.91, 0.94, 0.99],
        };
        wallpaper.set_dark(false);
        wallpaper
    }

    pub fn modal_ink(&self) -> Option<crate::theme::AdaptiveInk> {
        self.ink.as_ref().map(|ink| ink.modal)
    }

    pub fn adaptive_ink(&self, tint: f32, solid: bool) -> Option<crate::theme::AdaptiveInk> {
        self.ink.as_ref().map(|ink| if solid { ink.modal } else { ink.card(tint) })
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
                    Rgba([
                        (f32::from(src[0]) * a + 255. * (1. - a)).round() as u8,
                        (f32::from(src[1]) * a + 255. * (1. - a)).round() as u8,
                        (f32::from(src[2]) * a + 255. * (1. - a)).round() as u8,
                        255,
                    ])
                }
            }),
            None => default_backdrop(dark),
        };
        let sample = image::imageops::thumbnail(&self.clear, 32, 32);
        self.nav_backdrop = sample_region_rgb(&sample, 0, (sample.width() * 22 / 100).max(1), sample.height() * 8 / 100, (sample.height() * 65 / 100).max(1));
        self.ink = compute_adaptive_ink(&sample, dark);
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
    thumb: Option<Arc<RenderImage>>,
    custom: bool,
    nav_backdrop: [f32; 3],
    tint: f32,
}

impl Global for CardBackdrop {}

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

fn light_proximity(dx: f32, dy: f32) -> f32 {
    let t = (1. - dx.hypot(dy) / 144.).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

const CARD_LIGHT: [f32; 2] = [-0.62, -0.78];

fn pointer_light_dir(bounds: Bounds<Pixels>, cx: &App) -> [f32; 2] {
    pointer_light(bounds, cx).0
}

fn pointer_light(bounds: Bounds<Pixels>, cx: &App) -> ([f32; 2], f32) {
    let [base_x, base_y] = CARD_LIGHT;
    if cx.reduce_motion() {
        return (CARD_LIGHT, 0.);
    }
    let Some(pos) = cx.try_global::<GlassPointer>().and_then(|p| p.pos) else {
        return (CARD_LIGHT, 0.);
    };
    let hw = f32::from(bounds.size.width) * 0.5;
    let hh = f32::from(bounds.size.height) * 0.5;
    let x = f32::from(pos.x - bounds.origin.x) - hw;
    let y = f32::from(pos.y - bounds.origin.y) - hh;
    let dx = (x / hw.max(64.)).clamp(-1., 1.);
    let dy = (y / hh.max(64.)).clamp(-1., 1.);
    let proximity = light_proximity((x.abs() - hw).max(0.), (y.abs() - hh).max(0.));
    let influence = 0.28 * proximity;
    let lx = base_x + dx * influence;
    let ly = base_y + dy * influence * 0.50;
    let len = (lx * lx + ly * ly).sqrt().max(0.001);
    ([lx / len, ly / len], proximity)
}

fn lens_strength(tint: f32) -> f32 {
    let t = tint.clamp(0., 1.);
    1. - t * (0.35 + 0.30 * t)
}

fn glass_depth(short_side: f32, floating: bool) -> f32 {
    let thickness = (short_side / 240.).clamp(0., 1.);
    if floating {
        0.22 + 0.14 * thickness
    } else {
        0.065 + 0.065 * thickness
    }
}

fn glass_clarity(tint: f32) -> f32 {
    let u = (1. - tint * 4.).clamp(0., 1.);
    u * u * (3. - 2. * u)
}

fn surface_clarity(tint: f32, cx: &App) -> f32 {
    if solid_glass(cx) { 0. } else { glass_clarity(tint) }
}

fn card_blur_sigma(tint: f32) -> f32 {
    let t = tint.clamp(0., 1.);
    0.8 + t * (2. + t * (6.4 + 4.8 * t)) - 0.40 * glass_clarity(t)
}

fn floating_blur_sigma(tint: f32) -> f32 {
    0.28 + 0.82 * card_blur_sigma(tint) - 0.10 * glass_clarity(tint)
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tint = self.workspace.read(cx).glass_tint.clamp(0., 1.);
        let current = cx.try_global::<CardBackdrop>();
        let same_source = current.is_some_and(|c| match (&c.thumb, &self.wallpaper.thumb) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        });
        if !same_source {
            let stale_thumb = current.and_then(|c| c.thumb.clone());
            cx.set_global(CardBackdrop {
                thumb: self.wallpaper.thumb.clone(),
                custom: self.wallpaper.custom,
                nav_backdrop: self.wallpaper.nav_backdrop,
                tint,
            });
            if let Some(stale_thumb) = stale_thumb {
                cx.drop_image(stale_thumb, Some(window));
            }
        } else if current.is_some_and(|b| {
            (b.tint - tint).abs() > 1e-4
                || b.custom != self.wallpaper.custom
                || b.nav_backdrop != self.wallpaper.nav_backdrop
        }) {
            let backdrop = cx.global_mut::<CardBackdrop>();
            backdrop.tint = tint;
            backdrop.thumb = self.wallpaper.thumb.clone();
            backdrop.custom = self.wallpaper.custom;
            backdrop.nav_backdrop = self.wallpaper.nav_backdrop;
        }
    }
}

pub fn card_shadows(palette: crate::theme::Palette) -> Vec<BoxShadow> {
    card_hover_shadows(palette, 0.)
}

pub fn card_hover_rim(palette: crate::theme::Palette, hover: f32) -> gpui::Rgba {
    let h = hover.clamp(0., 1.);
    let mut rim = palette.card_rim();
    if !palette.0 {
        rim.a = (rim.a + h * 0.045).min(1.);
    }
    rim
}

pub fn card_hover_shadows(palette: crate::theme::Palette, hover: f32) -> Vec<BoxShadow> {
    let h = hover.clamp(0., 1.);
    let density = palette.dark_mix();
    let mut shadows = Vec::with_capacity(2);
    if h > 0.001 {
        shadows.push(BoxShadow {
            color: hsla(0., 0., 0., h * (0.05 + 0.11 * density)),
            offset: point(px(0.), px(2. + h * density)),
            blur_radius: px(4. + (4. + 4. * h) * density),
            spread_radius: px(-2. * density),
            inset: false,
        });
    }
    shadows.push(BoxShadow {
        color: hsla(0., 0., 0., 0.08 + 0.11 * density + h * (0.11 + 0.11 * density)),
        offset: point(px(0.), px(8. + 4. * density + 8. * h)),
        blur_radius: px(22. + 6. * density + h * (10. + 4. * density)),
        spread_radius: px(-12. - 2. * h),
        inset: false,
    });
    shadows
}

pub const PAGE_EDGE_HEIGHT: f32 = 24.;

struct PageBackdrop {
    image: Arc<RenderImage>,
    prev: Option<Arc<RenderImage>>,
    progress: f32,
    viewport: Size<Pixels>,
    toolbar: ControlTone,
    section: ControlTone,
    tint: f32,
    dark: bool,
}

impl Global for PageBackdrop {}

pub fn sync_page_backdrop(
    image: &Arc<RenderImage>,
    prev: Option<&Arc<RenderImage>>,
    progress: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = window.viewport_size();
    let dark = crate::theme::Palette::get(cx).0;
    let tint = current_tint(cx);
    let previous = cx.try_global::<PageBackdrop>();
    let current = previous.is_some_and(|b| {
        Arc::ptr_eq(&b.image, image)
            && b.prev.as_ref().map(Arc::as_ptr) == prev.map(Arc::as_ptr)
            && b.progress == progress
            && b.viewport == viewport
            && b.dark == dark
            && b.tint == tint
    });
    let mut toolbar = previous.map(|b| b.toolbar).unwrap_or_default();
    let mut section = previous.map(|b| b.section).unwrap_or_default();
    if !current && viewport.width > px(216.) && viewport.height > px(0.) {
        section.update(section_sample(image, prev, progress, viewport), dark);
        let bounds = Bounds::new(point(px(216.), px(8.)), size(viewport.width - px(216.), px(72.)));
        let sample = backdrop_sample(image, prev, progress, viewport, bounds);
        let wash = crate::theme::Palette::get(cx).floating(tint);
        toolbar.update(glass_surface(sample, wash, dark), dark);
    }
    if !current {
        cx.set_global(PageBackdrop {
            image: image.clone(),
            prev: prev.cloned(),
            progress,
            viewport,
            toolbar,
            section,
            tint,
            dark,
        });
    }
}

fn section_sample(
    image: &RenderImage,
    prev: Option<&Arc<RenderImage>>,
    progress: f32,
    viewport: Size<Pixels>,
) -> [f32; 3] {
    let content = Bounds::new(point(px(216.), px(0.)), size(viewport.width - px(216.), viewport.height));
    backdrop_sample(image, prev, progress, viewport, content)
}

fn backdrop_sample(
    image: &RenderImage,
    prev: Option<&Arc<RenderImage>>,
    progress: f32,
    viewport: Size<Pixels>,
    bounds: Bounds<Pixels>,
) -> [f32; 3] {
    let rgb = sample_cover(image, viewport, bounds);
    let Some(prev) = prev else { return rgb };
    let old = sample_cover(prev, viewport, bounds);
    std::array::from_fn(|i| mix(old[i], rgb[i], progress))
}

fn sample_cover(image: &RenderImage, viewport: Size<Pixels>, bounds: Bounds<Pixels>) -> [f32; 3] {
    let size = image.size(0);
    let cover = ObjectFit::Cover.get_bounds(Bounds::new(Point::default(), viewport), size);
    let bytes = image.as_bytes(0).unwrap();
    let (w, h) = (size.width.0 as usize, size.height.0 as usize);
    let left = (bounds.left() - cover.left()) / cover.size.width;
    let top = (bounds.top() - cover.top()) / cover.size.height;
    let dx = bounds.size.width / cover.size.width / 12.;
    let dy = bounds.size.height / cover.size.height / 4.;
    let mut sum = [0.; 3];
    for y in 0..4 {
        let v = top + dy * (y as f32 + 0.5);
        let row = ((v * h as f32) as usize).min(h - 1);
        for x in 0..12 {
            let u = left + dx * (x as f32 + 0.5);
            let col = ((u * w as f32) as usize).min(w - 1);
            let index = (row * w + col) * 4;
            for i in 0..3 {
                sum[i] += f32::from(bytes[index + 2 - i]);
            }
        }
    }
    sum.map(|value| value / (48. * 255.))
}

#[derive(Clone, Copy, Default)]
struct ControlTone {
    sample: Option<[f32; 3]>,
    light_ink: bool,
}

impl ControlTone {
    fn update(&mut self, sample: [f32; 3], dark: bool) {
        let luma = relative_luminance(sample);
        let threshold = match (dark, self.sample) {
            (true, None) => 0.29,
            (true, Some(_)) if self.light_ink => 0.32,
            (true, Some(_)) => 0.26,
            (false, None) => 0.20,
            (false, Some(_)) if self.light_ink => 0.26,
            (false, Some(_)) => 0.16,
        };
        self.light_ink = luma < threshold;
        self.sample = Some(sample);
    }
}

pub fn toolbar_palette(palette: crate::theme::Palette, cx: &App) -> crate::theme::Palette {
    match cx.try_global::<PageBackdrop>() {
        Some(b) if b.toolbar.sample.is_some() && !solid_glass(cx) => {
            palette.control(b.toolbar.light_ink)
        }
        _ => palette,
    }
}

fn page_edge_alpha(depth: f32) -> f32 {
    let t = depth.clamp(0., 1.);
    1. - t * t * (3. - 2. * t)
}

fn window_image_slice(image: Arc<RenderImage>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
            let image_bounds = gpui::ObjectFit::Cover.get_bounds(viewport, image.size(0));
            let _ = window.paint_image(
                bounds,
                image_bounds,
                Corners::all(px(0.)),
                image.clone(),
                0,
                false,
            );
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn page_edge_layer(scrolled: f32, palette: crate::theme::Palette, cx: &App) -> AnyElement {
    let reveal = (scrolled / PAGE_EDGE_HEIGHT).clamp(0., 1.);
    if reveal <= 0.002 {
        return div().into_any_element();
    }
    let edge = div().absolute().top_0().left_0().right_0();
    if cx.global::<crate::theme::Appearance>().accessibility.high_contrast {
        return edge
            .h(px(1.))
            .bg(palette.line())
            .opacity(reveal)
            .into_any_element();
    }
    let Some(backdrop) = cx.try_global::<PageBackdrop>() else {
        return div().into_any_element();
    };
    let mut images = Vec::new();
    if let Some(prev) = &backdrop.prev {
        images.push((prev.clone(), 1. - backdrop.progress));
        images.push((backdrop.image.clone(), backdrop.progress));
    } else {
        images.push((backdrop.image.clone(), 1.));
    }
    images.retain(|(_, weight)| *weight > 0.002);
    let steps = PAGE_EDGE_HEIGHT as usize;
    edge.h(px(PAGE_EDGE_HEIGHT))
        .children((0..steps).flat_map(|step| {
            let alpha = reveal * page_edge_alpha((step as f32 + 0.5) / steps as f32);
            images
                .iter()
                .map(move |(image, weight)| {
                    div()
                        .absolute()
                        .top(px(step as f32))
                        .left_0()
                        .right_0()
                        .h(px(1.))
                        .opacity(alpha * weight)
                        .child(window_image_slice(image.clone()))
                })
                .collect::<Vec<_>>()
        }))
        .into_any_element()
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

fn compute_nav_selection(
    backdrop: [f32; 3],
    surface: gpui::Rgba,
    dark: bool,
) -> NavSelectionStyle {
    let (bg, border) = if dark {
        (rgba(0x00000099), rgba(0xffffff38))
    } else {
        (rgba(0xd6d6e099), rgba(0x35353b26))
    };
    let pill = alpha_blend_rgb(bg, alpha_blend_rgb(surface, backdrop));
    let light = contrast_ratio([1.; 3], pill) > contrast_ratio([0.; 3], pill);
    let ink = if light { rgba(0xf9fafeff) } else { rgba(0x121318ff) };
    let ink = if contrast_ratio([ink.r, ink.g, ink.b], pill) >= 7. {
        ink
    } else if light {
        rgba(0xffffffff)
    } else {
        rgba(0x000000ff)
    };
    NavSelectionStyle { bg, border, ink }
}

pub fn nav_selection_style(
    palette: crate::theme::Palette,
    tint: f32,
    cx: &App,
) -> NavSelectionStyle {
    let fallback = if palette.0 {
        [0.06, 0.08, 0.15]
    } else {
        [0.91, 0.94, 0.99]
    };
    let backdrop = cx
        .try_global::<CardBackdrop>()
        .map_or(fallback, |b| b.nav_backdrop);
    let surface = legible_wash(palette.floating(tint), palette, cx);
    compute_nav_selection(backdrop, surface, palette.0)
}

pub fn floating_tabs(cx: &App) -> (crate::theme::Palette, NavSelectionStyle) {
    let palette = toolbar_palette(crate::theme::Palette::get(cx), cx);
    let sample = cx.try_global::<PageBackdrop>().and_then(|b| b.toolbar.sample).filter(|_| !solid_glass(cx));
    let tint = current_tint(cx);
    let style = match sample {
        Some(rgb) => compute_nav_selection(rgb, gpui::Rgba::default(), palette.0),
        None => nav_selection_style(palette, tint, cx),
    };
    (palette, style)
}

fn compute_chip_selection(
    backdrop: [f32; 3],
    surface: gpui::Rgba,
    dark: bool,
) -> ChipSelectionStyle {
    let style = compute_nav_selection(backdrop, surface, dark);
    ChipSelectionStyle {
        tint: style.bg,
        border: style.border,
        ink: style.ink,
    }
}

pub fn adaptive_selection_chip(
    palette: crate::theme::Palette,
    cx: &App,
) -> ChipSelectionStyle {
    let fallback = if palette.0 {
        [0.06, 0.08, 0.15]
    } else {
        [0.91, 0.94, 0.99]
    };
    let (backdrop, tint) = cx
        .try_global::<CardBackdrop>()
        .map_or((fallback, 0.5), |b| (b.nav_backdrop, b.tint));
    let surface = legible_wash(palette.card_tinted(true, tint), palette, cx);
    compute_chip_selection(backdrop, surface, palette.0)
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
            let tint = current_tint(cx).clamp(0., 1.);
            let dm = palette.dark_mix();
            let wash = solid_wash(palette.adaptive_pill_glass(tint), cx);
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
                clarity: surface_clarity(tint, cx),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark_mix: dm,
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

pub fn backdrop_muted(palette: crate::theme::Palette, _cx: &App) -> gpui::Rgba {
    palette.muted()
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
            let dm = palette.dark_mix();
            let wash = solid_wash(palette.backdrop_pill_glass(tint), cx);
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
                clarity: surface_clarity(tint, cx),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark_mix: dm,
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
    let content = content.into_any_element();
    let title = BackdropLabel {
        key: "page-title".into(),
        surface: LabelSurface::Title,
        palette,
        build: Box::new(move |p| div().min_w_0().text_color(p.ink()).child(content)),
    };
    build_backdrop_pill(title, false, px(12.), px(4.), palette, cx)
}

pub fn backdrop_text(
    content: impl IntoElement,
    muted: bool,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    backdrop_pill(content, muted, palette, cx)
}

#[derive(Clone, Copy)]
enum LabelSurface {
    Sidebar,
    Title,
    Wallpaper,
}

impl LabelSurface {
    fn sample(self, page: &PageBackdrop, mut rect: Bounds<Pixels>, palette: crate::theme::Palette) -> [f32; 3] {
        match self {
            Self::Wallpaper => rect.origin.y = rect.top().max(px(48.)),
            Self::Title => rect.origin.y = (px(48.) - rect.size.height) * 0.5,
            Self::Sidebar => {}
        }
        let rgb = backdrop_sample(&page.image, page.prev.as_ref(), page.progress, page.viewport, rect);
        match self {
            Self::Wallpaper => rgb,
            Self::Title => glass_surface(rgb, palette.backdrop_pill_glass(page.tint), page.dark),
            Self::Sidebar => glass_surface(rgb, palette.floating(page.tint), page.dark),
        }
    }
}

#[derive(IntoElement)]
struct BackdropLabel {
    key: ElementId,
    surface: LabelSurface,
    palette: crate::theme::Palette,
    build: Box<dyn FnOnce(crate::theme::Palette) -> Div>,
}

impl RenderOnce for BackdropLabel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if solid_glass(cx) || !cx.try_global::<CardBackdrop>().is_some_and(|b| b.custom) {
            return (self.build)(self.palette);
        }
        let tone = window.use_keyed_state(
            (self.key, "backdrop-label"),
            cx,
            |_, _| ControlTone::default(),
        );
        let current = *tone.read(cx);
        let palette = if current.sample.is_some() {
            self.palette.control(current.light_ink)
        } else {
            self.palette
        };
        (self.build)(palette)
            .on_children_prepainted(move |bounds, _, cx| {
                let Some(rect) = bounds.into_iter().reduce(|a, b| a.union(&b)) else { return };
                let Some(page) = cx.try_global::<PageBackdrop>() else { return };
                if rect.size.width <= px(0.) || rect.size.height <= px(0.)
                    || !Bounds::new(Point::default(), page.viewport).contains(&rect.center())
                {
                    return;
                }
                let rgb = self.surface.sample(page, rect, self.palette);
                if current.sample != Some(rgb) {
                    let dark = page.dark;
                    tone.update(cx, |state, cx| {
                        state.update(rgb, dark);
                        if current.sample.is_none() || current.light_ink != state.light_ink {
                            cx.notify();
                        }
                    });
                }
            })
    }
}

pub fn sidebar_label(
    key: impl Into<ElementId>,
    palette: crate::theme::Palette,
    build: impl FnOnce(crate::theme::Palette) -> Div + 'static,
) -> impl IntoElement {
    BackdropLabel {
        key: key.into(),
        surface: LabelSurface::Sidebar,
        palette,
        build: Box::new(build),
    }
}

pub fn section_heading(text: &'static str, palette: crate::theme::Palette, cx: &App) -> Div {
    let custom = cx.try_global::<CardBackdrop>().is_some_and(|b| b.custom);
    let palette = match cx.try_global::<PageBackdrop>() {
        Some(page) if custom && !solid_glass(cx) && page.section.sample.is_some() => {
            palette.control(page.section.light_ink)
        }
        _ => palette,
    };
    div()
        .flex()
        .items_center()
        .when(custom, |el| el.py(px(3.)))
        .text_color(palette.ink())
        .child(text)
}

pub fn backdrop_heading(
    text: impl Into<SharedString>,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    let text = text.into();
    backdrop_plain(text.clone(), text, palette, cx)
}

pub fn backdrop_plain(
    key: impl Into<SharedString>,
    content: impl IntoElement,
    palette: crate::theme::Palette,
    cx: &App,
) -> Div {
    let content = content.into_any_element();
    div().flex().items_center().child(BackdropLabel {
        key: ElementId::from(key.into()),
        surface: LabelSurface::Wallpaper,
        palette: toolbar_palette(palette, cx),
        build: Box::new(move |p| div().text_color(p.ink()).child(content)),
    })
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
    let palette = crate::theme::Palette::get(cx);
    let color = legible_wash(wash, palette, cx);
    let lens = lens_strength(tint);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
    let short_side = w.min(h);
    let panel = r >= 18. && r < short_side * 0.5;
    const PANEL_DIAGONAL_SCALE: f32 = 1.1676;
    let optical_radius = if panel { r * PANEL_DIAGONAL_SCALE } else { r };
    let rim = if floating {
        r.min(22.).min(short_side * 0.36).max(6.)
    } else {
        r.min(if panel { 18. } else { 16. }).min(short_side * 0.26).max(5.)
    };
    let reach = if panel {
        rim.min(if floating { 21. } else { 16. }) * 0.90
    } else {
        rim
    };
    let depth = glass_depth(short_side, floating);
    let (light_dir, proximity) = if floating {
        pointer_light(bounds, cx)
    } else {
        (CARD_LIGHT, 0.)
    };
    let (blur_sigma, refract_amount, dispersion, specular) = if floating {
        let rf = floating_refract_factor(lens);
        let df = floating_disp_factor(lens);
        let sf = glass_specular(tint, true);
        (
            floating_blur_sigma(tint),
            (reach * 0.60 * rf).min(15.5 * rf),
            0.062 * df,
            sf,
        )
    } else {
        (
            card_blur_sigma(tint),
            reach * (0.49 + 0.05 * (short_side / 240.).clamp(0., 1.)) * lens,
            0.055 * (1. - 1.1 * (1. - lens)),
            glass_specular(tint, false) * 0.81,
        )
    };
    window.paint_liquid_glass(PaintLiquidGlass {
        bounds,
        corner_radii: px(optical_radius).into(),
        tint_color: color,
        blur_sigma,
        rim_width: rim,
        refract_amount,
        dispersion,
        depth,
        specular: specular * (1. + 0.12 * proximity),
        saturation: glass_saturation(tint),
        clarity: surface_clarity(tint, cx),
        light_dir,
        squircle_n: if panel { 2.4 } else { 2.0 },
        dark_mix: palette.dark_mix(),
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

pub fn modal_backdrop_layer(progress: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds: bounds.dilate(px(4.)),
                corner_radii: Corners::all(px(0.)),
                tint_color: rgba(0x00000000),
                blur_sigma: (4. + 8. * current_tint(cx)) * progress,
                rim_width: 1.,
                refract_amount: 0.,
                dispersion: 0.,
                depth: 0.,
                specular: 0.,
                saturation: 1.,
                clarity: 0.,
                light_dir: [0., -1.],
                squircle_n: 2.0,
                dark_mix: 0.,
            });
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
            let dark_mix = crate::theme::Palette::get(cx).dark_mix();
            let lens = lens_strength(tint);
            let rf = floating_refract_factor(lens);
            let df = floating_disp_factor(lens);
            let sf = glass_specular(tint, true);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
            let rim = r.min(22.).min(w.min(h) * 0.36).max(6.);
            window.paint_liquid_glass(PaintLiquidGlass {
                bounds,
                corner_radii: px(r).into(),
                tint_color: solid_wash(wash, cx),
                blur_sigma: 0.9 + floating_blur_sigma(tint) * 1.08,
                rim_width: rim,
                refract_amount: (rim * 0.60 * rf).min(14.0 * rf),
                dispersion: 0.058 * df,
                depth: glass_depth(w.min(h), true) + 0.07,
                specular: sf,
                saturation: glass_saturation(tint),
                clarity: 0.,
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark_mix,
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
    paint_glass_thumb(
        center,
        size(40. + 8. * press, 26. + 6. * press),
        1.,
        (press, flow),
        palette,
        window,
        cx,
    );
}

pub fn paint_switch_thumb(
    center: Point<Pixels>,
    (press, flow): (f32, f32),
    palette: crate::theme::Palette,
    window: &mut Window,
    cx: &App,
) {
    paint_glass_thumb(
        center,
        size(18. + 10. * press, 18. + 6. * press),
        0.72,
        (press, flow),
        palette,
        window,
        cx,
    );
}

fn paint_glass_thumb(
    center: Point<Pixels>,
    extent: Size<f32>,
    scale: f32,
    (press, flow): (f32, f32),
    palette: crate::theme::Palette,
    window: &mut Window,
    cx: &App,
) {
    let stretch = 1. + 0.16 * flow.abs();
    let width = px(extent.width * stretch);
    let height = px(extent.height / stretch);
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
            offset: point(px(0.), px(2. * scale)),
            blur_radius: px((6. + 2. * press) * scale),
            spread_radius: px(-scale),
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
            rim_width: 11. * scale,
            refract_amount: 6.4 * scale * press,
            dispersion: 0.09 * press,
            depth: press,
            specular: press,
            saturation: 1. + 0.04 * press,
            clarity: 0.,
            light_dir: light,
            squircle_n: 2.,
            dark_mix: palette.dark_mix(),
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

fn navigation_lens(motion: f32, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return 0.;
    }
    let m = motion.clamp(0., 1.);
    m * m * (3. - 2. * m)
}

pub fn nav_pill_layer(
    bg: gpui::Rgba,
    border: gpui::Rgba,
    radius: Pixels,
    motion: f32,
    dark_mix: f32,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let tint = current_tint(cx);
            let lens = lens_strength(tint);
            let m = navigation_lens(motion, cx.reduce_motion());
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let r = f32::from(radius).min(w * 0.5).min(h * 0.5).max(0.);
            if m > 0.001 {
                let rim = r.clamp(5., 14.);
                window.paint_liquid_glass(PaintLiquidGlass {
                    bounds,
                    corner_radii: px(r).into(),
                    tint_color: rgba(0x00000000),
                    blur_sigma: (0.2 + 0.7 * tint) * m,
                    rim_width: rim,
                    refract_amount: (13. * lens.max(0.45)).min(rim * 0.72) * m,
                    dispersion: 0.10 * lens.max(0.45) * m,
                    depth: 0.80 * m,
                    specular: m,
                    saturation: 1. + 0.16 * m,
                    clarity: 0.,
                    light_dir: pointer_light_dir(bounds, cx),
                    squircle_n: 2.0,
                    dark_mix,
                });
            }
            window.paint_quad(quad(
                bounds,
                px(r),
                bg,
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

fn inset_fill(
    radius: Pixels,
    fills: impl Fn(&App) -> [Option<gpui::Rgba>; 2] + 'static,
    border: Option<gpui::Rgba>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let r = radius
                .min(bounds.size.width * 0.5)
                .min(bounds.size.height * 0.5)
                .max(px(0.));
            for fill in fills(cx).into_iter().flatten() {
                window.paint_quad(quad(
                    bounds,
                    r,
                    fill,
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
            if let Some(border) = border {
                window.paint_quad(quad(
                    bounds,
                    r,
                    transparent_black(),
                    px(0.75),
                    border,
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub fn inset_layer(
    palette: crate::theme::Palette,
    radius: Pixels,
    extra_fill: bool,
) -> impl IntoElement {
    inset_fill(
        radius,
        move |cx| {
            [
                Some(palette.control_glass(current_tint(cx))),
                extra_fill.then(|| palette.control_extra_fill()),
            ]
        },
        None,
    )
}

pub fn inset_pill_layer(
    palette: crate::theme::Palette,
    radius: Pixels,
    tint_overlay: Option<gpui::Rgba>,
    border: gpui::Rgba,
) -> impl IntoElement {
    inset_fill(
        radius,
        move |cx| {
            [
                Some(palette.adaptive_pill_glass(current_tint(cx))),
                tint_overlay,
            ]
        },
        Some(border),
    )
}

pub fn inset_rim_layer(palette: crate::theme::Palette) -> impl IntoElement {
    let wash = if palette.0 {
        rgba(0xffffff18)
    } else {
        rgba(0xffffff38)
    };
    inset_fill(px(999.), move |_| [Some(wash), None], Some(palette.control_rim()))
}

pub fn control_layer(
    palette: crate::theme::Palette,
    radius: Pixels,
    extra_fill: bool,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let tint = current_tint(cx).clamp(0., 1.);
            let dm = palette.dark_mix();
            let wash = solid_wash(palette.control_glass(tint), cx);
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
                clarity: surface_clarity(tint, cx),
                light_dir: pointer_light_dir(bounds, cx),
                squircle_n: 2.0,
                dark_mix: dm,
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
        .child(inset_layer(p, px(9.), true))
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
        .child(inset_layer(p, px(9.), true))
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

fn grain_opacity(tint: f32) -> f32 {
    let u = ((tint - 0.65) / 0.35).clamp(0., 1.);
    u * u * (3. - 2. * u)
}

#[derive(IntoElement)]
struct GrainLayer(Pixels);

impl RenderOnce for GrainLayer {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let opacity = cx.try_global::<CardBackdrop>().map_or(0., |b| grain_opacity(b.tint));
        div()
            .absolute()
            .inset_0()
            .size_full()
            .when(opacity > 0., |layer| layer.opacity(opacity).child(grain_tile(self.0)))
    }
}

pub fn grain_layer(radius: Pixels) -> impl IntoElement {
    GrainLayer(radius)
}

fn grain_tile(radius: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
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
    fn light_wallpaper_preserves_opaque_colors_outside_glass() {
        let original = image::Rgba([9, 42, 162, 255]);
        let wallpaper = Wallpaper::from_source(Some(image::RgbaImage::from_pixel(32, 32, original)));
        assert_eq!(wallpaper.clear.get_pixel(16, 16), &original);
    }

    #[test]
    fn glass_grain_fades_in_continuously_at_higher_tints() {
        assert_eq!(super::grain_opacity(0.25), 0.);
        assert_eq!(super::grain_opacity(0.65), 0.);
        assert!((super::grain_opacity(0.825) - 0.5).abs() < 0.001);
        assert_eq!(super::grain_opacity(1.), 1.);
        let mut prev = 0.;
        for i in 1..=200 {
            let opacity = super::grain_opacity(i as f32 / 200.);
            assert!((0.0..=0.022).contains(&(opacity - prev)));
            prev = opacity;
        }
    }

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
    fn scrolling_headings_stay_stable_while_sidebar_ink_tracks_its_glass() {
        use super::{ControlTone, LabelSurface, PageBackdrop, section_sample};
        use crate::theme::{Palette, PaletteBase};
        use gpui::{Bounds, point, px, size};

        let mut wallpaper = Wallpaper::from_source(Some(image::RgbaImage::from_fn(512, 240, |x, y| {
            let bright = if x < 216 { y < 120 } else { !(24..48).contains(&y) };
            let value = if bright { 255 } else { 0 };
            image::Rgba([value, value, value, 255])
        })));
        let label = |x, y| Bounds::new(point(px(x), px(y)), size(px(64.), px(16.)));
        for dark in [false, true] {
            wallpaper.set_dark(dark);
            let mut page = PageBackdrop {
                image: wallpaper.background(),
                prev: None,
                progress: 1.,
                viewport: size(px(512.), px(240.)),
                toolbar: ControlTone::default(),
                section: ControlTone::default(),
                tint: 0.,
                dark,
            };
            let section = section_sample(&page.image, None, 1., page.viewport);
            page.section.update(section, dark);
            assert_eq!(page.section.light_ink, dark);
            for step in 0..=100 {
                page.tint = step as f32 / 100.;
                let ink = wallpaper.adaptive_ink(page.tint, false);
                let palette = Palette::from_base(PaletteBase(dark, true, ink));
                for surface in [LabelSurface::Wallpaper, LabelSurface::Title] {
                    let sample = |y| surface.sample(&page, label(240., y), palette);
                    assert_eq!(sample(48.), sample(24.));
                    assert_eq!(sample(16.), sample(22.));
                }
                let mut tone = ControlTone::default();
                for y in [40., 160.] {
                    let rgb = LabelSurface::Sidebar.sample(&page, label(30., y), palette);
                    tone.update(rgb, dark);
                    if step == 0 || step == 100 {
                        assert_eq!(tone.light_ink, dark || (step == 0 && y > 120.));
                    }
                }
            }
        }
    }

    #[test]
    fn floating_controls_follow_the_visible_backdrop_without_flicker() {
        let sample = |dark| {
            let image = super::render_image(image::RgbaImage::from_fn(1200, 200, |x, y| {
                let majority = (316..950).contains(&x) && y < 80;
                let value = if majority == dark { 12 } else { 244 };
                image::Rgba([value, value, value, 255])
            }));
            let viewport = gpui::size(gpui::px(1000.), gpui::px(200.));
            let left = gpui::Bounds::from_corners(
                gpui::point(gpui::px(237.), gpui::px(44.)),
                gpui::point(gpui::px(293.), gpui::px(76.)),
            );
            let right = left + gpui::point(gpui::px(650.), gpui::px(0.));
            let mut heading = super::ControlTone::default();
            heading.update(super::backdrop_sample(&image, None, 1., viewport, left), false);
            assert_eq!(heading.light_ink, dark);
            heading.update(super::backdrop_sample(&image, None, 1., viewport, right), false);
            assert_ne!(heading.light_ink, dark);
            let toolbar = gpui::Bounds::new(
                gpui::point(gpui::px(216.), gpui::px(8.)),
                gpui::size(gpui::px(784.), gpui::px(72.)),
            );
            super::backdrop_sample(&image, None, 1., viewport, toolbar)
        };
        let mut tone = super::ControlTone::default();
        tone.update(sample(true), false);
        assert!(tone.light_ink);
        let page = crate::theme::Palette::from_base(crate::theme::PaletteBase(false, true, None));
        let dark = page.control(tone.light_ink);
        assert!(dark.ink().r > 0.95);
        assert_eq!(dark.dark_mix(), page.dark_mix());
        assert_eq!(dark.control_glass(0.25), page.control_glass(0.25));
        let night = crate::theme::Palette::from_base(crate::theme::PaletteBase(true, true, None));
        let label = night.control(false);
        assert!(label.ink().r < 0.1);
        assert_eq!(label.dark_mix(), night.dark_mix());
        assert_eq!(label.floating(0.25), night.floating(0.25));
        assert!(!page.uses_light_ink());
        tone.update([0.50; 3], false);
        assert!(tone.light_ink);
        tone.update(sample(false), false);
        assert!(!tone.light_ink);
        tone.update([0.49; 3], false);
        assert!(!tone.light_ink);

        let mut night = super::ControlTone::default();
        night.update([0.55; 3], true);
        assert!(night.light_ink);
        night.update([0.59; 3], true);
        assert!(night.light_ink);
        night.update([0.85; 3], true);
        assert!(!night.light_ink);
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
            let opposite = super::compute_nav_selection(backdrop.map(|v| 1. - v), surface, dark);
            assert_eq!(style.bg, opposite.bg);
            assert_eq!(style.border, opposite.border);
            let surface_rgb = super::alpha_blend_rgb(surface, backdrop);
            let pill_rgb = super::alpha_blend_rgb(style.bg, surface_rgb);
            if dark {
                assert!(super::relative_luminance(pill_rgb) < super::relative_luminance(surface_rgb));
            }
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
    fn glass_cards_reserve_the_outline_for_interaction() {
        for dark in [false, true] {
            let palette =
                crate::theme::Palette::from_base(crate::theme::PaletteBase(dark, true, None));
            let idle = super::card_hover_rim(palette, 0.);
            let hover = super::card_hover_rim(palette, 1.);
            assert_eq!(idle.a, 0.);
            let plain =
                crate::theme::Palette::from_base(crate::theme::PaletteBase(dark, false, None));
            assert!(plain.card_rim().a > 0.);
            if dark {
                assert_eq!(hover, idle);
            } else {
                assert!(hover.a > 0. && hover.a < palette.rim().a);
            }
            assert_eq!(super::card_hover_rim(palette, -1.), idle);
            assert_eq!(super::card_hover_rim(palette, 2.), hover);
        }
    }

    #[test]
    fn glass_depth_and_lighting_follow_size_and_distance() {
        for floating in [false, true] {
            let small = super::glass_depth(28., floating);
            let large = super::glass_depth(240., floating);
            assert!(small > 0. && small < super::glass_depth(90., floating));
            assert!(super::glass_depth(90., floating) < large);
            assert_eq!(large, super::glass_depth(600., floating));
        }
        assert!(super::glass_depth(28., true) > super::glass_depth(240., false));
        assert_eq!(super::light_proximity(0., 0.), 1.);
        assert!((0.0..1.0).contains(&super::light_proximity(18., 0.)));
        assert_eq!(super::light_proximity(180., 0.), 0.);
    }

    #[test]
    fn navigation_lens_fades_out_at_rest_and_with_reduced_motion() {
        assert_eq!(super::navigation_lens(0., false), 0.);
        assert_eq!(super::navigation_lens(1., true), 0.);
        assert!(super::navigation_lens(0.1, false) < super::navigation_lens(0.5, false));
        assert_eq!(super::navigation_lens(1.2, false), 1.);
    }

    #[test]
    fn clear_glass_preserves_detail_and_rejoins_the_default_blur_curve() {
        assert!(super::card_blur_sigma(0.) < 0.5);
        assert!(super::floating_blur_sigma(0.) < 0.6);
        assert!((super::card_blur_sigma(0.25) - 1.775).abs() < 0.00001);
        assert!((super::floating_blur_sigma(0.25) - 1.7355).abs() < 0.00001);
        for curve in [super::card_blur_sigma, super::floating_blur_sigma] {
            let left = curve(0.25) - curve(0.249);
            let right = curve(0.251) - curve(0.25);
            assert!((left - right).abs() < 0.0001);
        }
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
        assert!(!super::compute_adaptive_ink(&bright, false).unwrap().card(0.25).light);
        let dark_split = image::RgbaImage::from_fn(16, 16, |x, _| {
            if x < 6 {
                image::Rgba([24, 18, 40, 255])
            } else {
                image::Rgba([240, 232, 245, 255])
            }
        });
        let colors = super::compute_adaptive_ink(&dark_split, false).unwrap();
        assert!(colors.card(0.25).light);
        assert!(!colors.modal.light);
        assert!(super::compute_adaptive_ink(&bright, true).unwrap().card(0.25).light);

        let ink = colors.card(0.25);
        let palette = crate::theme::Palette::from_base(crate::theme::PaletteBase(false, true, Some(ink)));
        assert!(palette.ink().r > 0.95);
        assert_eq!(palette.card_tinted(true, 0.25).r, 1.);
        assert_eq!(palette.backdrop_pill_glass(0.25).r, 1.);
        let modal_ink = colors.modal;
        let modal_palette =
            crate::theme::Palette::from_base(crate::theme::PaletteBase(false, true, Some(modal_ink)));
        let modal_pop = modal_palette.popover(0.25);
        assert!(modal_pop.r > 0.95 && modal_pop.g > 0.95 && modal_pop.b > 0.95);
    }

    #[test]
    fn tint_sweep_preserves_glass_theme_when_ink_changes() {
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
                let ink = wallpaper.adaptive_ink(0.25, false).unwrap();
                assert_eq!(ink.light, dark || dark_width > 0);
                let mut prev = (0., 0.);
                for step in 0..=200 {
                    let t = step.min(200 - step) as f32 / 100.;
                    let current = wallpaper.adaptive_ink(t, false);
                    if t <= 0.25 {
                        assert_eq!(current.unwrap().light, ink.light);
                        assert_eq!(current.unwrap().rgb, ink.rgb);
                    }
                    if t >= 0.8 {
                        assert_eq!(current.unwrap().light, dark);
                    }
                    assert_eq!(wallpaper.adaptive_ink(t, true).unwrap().light, dark);
                    let palette = crate::theme::Palette::from_base(crate::theme::PaletteBase(
                        dark, true, current,
                    ));
                    let card = palette.card_tinted(true, t);
                    let float = palette.floating(t);
                    let popup = palette.popover(t).a;
                    let (base, span, floor) = if dark { (0.14, 0.68, 0.62) } else { (0.05, 0.75, 0.58) };
                    assert!(((popup - floor) / 0.26 - (card.a - base) / span).abs() < 0.00001);
                    assert_eq!(card.a, float.a);
                    assert_eq!(card.a, palette.control_glass(t).a);
                    assert_eq!(card.a, palette.adaptive_pill_glass(t).a);
                    assert_eq!(card.a, palette.backdrop_pill_glass(t).a);
                    let opposite = palette.control(!palette.uses_light_ink());
                    assert_eq!(card, opposite.card_tinted(true, t));
                    assert_eq!(float, opposite.floating(t));
                    assert_eq!(palette.control_glass(t), opposite.control_glass(t));
                    assert_eq!(palette.adaptive_pill_glass(t), opposite.adaptive_pill_glass(t));
                    assert_eq!(palette.backdrop_pill_glass(t), opposite.backdrop_pill_glass(t));
                    assert_eq!(palette.dark_mix(), opposite.dark_mix());
                    assert_eq!(card.r < 0.15, dark);
                    assert_eq!(float.r < 0.15, dark);
                    assert_eq!(palette.control_glass(t).r < 0.15, dark);
                    assert_eq!(palette.adaptive_pill_glass(t).r < 0.15, dark);
                    assert_eq!(palette.backdrop_pill_glass(t).r < 0.15, dark);
                    if dark {
                        assert_eq!(palette.backdrop_pill_glass(t), float);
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
    fn tint_attenuates_backdrop_contrast_and_retains_color() {
        for dark in [false, true] {
            let palette = crate::theme::Palette::from_base(crate::theme::PaletteBase(dark, true, None));
            let mut previous = 1.;
            for step in 0..=100 {
                let wash = palette.card_tinted(true, step as f32 / 100.);
                let cool = super::glass_surface([0.11, 0.20, 0.25], wash, dark);
                let warm = super::glass_surface([0.94, 0.84, 0.12], wash, dark);
                let range = warm[1] - cool[1];
                assert!(range > 0. && range < previous);
                assert!(warm[0] - warm[2] > if dark { 0.10 } else { 0.25 });
                previous = range;
            }
        }
    }

    #[test]
    fn glass_material_layout_has_only_theme_mix_for_appearance() {
        assert_eq!(std::mem::size_of::<gpui::LiquidGlass>(), 120);
        assert_eq!(std::mem::offset_of!(gpui::LiquidGlass, dark_mix), 4);
    }

    #[test]
    fn foreground_uses_the_current_tint_on_dim_wallpaper() {
        let sample = image::RgbaImage::from_pixel(32, 32, image::Rgba([74, 78, 82, 255]));
        let ink = super::compute_adaptive_ink(&sample, false).unwrap();
        assert!(ink.card(0.).light);
        assert!(ink.card(0.25).light);
        assert!(!ink.card(0.5).light);
        assert!(!ink.card(1.).light);
    }

    #[test]
    fn accessibility_preserves_tint_steps_on_both_themes() {
        for dark in [false, true] {
            let palette = crate::theme::Palette::from_base(crate::theme::PaletteBase(dark, true, None));
            let base = palette.card_tinted(true, 0.).a;
            let mut previous = 0.;
            for step in 0..=100 {
                let alpha = palette.card_tinted(true, step as f32 / 100.).a;
                let lifted = super::lift_alpha(alpha, base, super::SOLID_FLOOR, super::SOLID_ALPHA_MAX);
                assert!(lifted >= super::SOLID_FLOOR - 0.001 && lifted <= super::SOLID_ALPHA_MAX);
                assert!(lifted > previous);
                previous = lifted;
            }
        }
    }

    #[test]
    fn page_edge_hides_content_at_the_header_and_clears_smoothly() {
        let alphas: Vec<f32> = (0..=24)
            .map(|i| super::page_edge_alpha(i as f32 / 24.))
            .collect();
        assert_eq!(alphas[0], 1.);
        assert_eq!(alphas[24], 0.);
        assert!(alphas.windows(2).all(|w| w[1] < w[0] && w[0] - w[1] < 0.07));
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

    #[test]
    fn painting_text_does_not_change_the_glass_below_it() {
        use gpui::{ScaledPixels, point, size};
        let rect = |x, y, w, h| gpui::Bounds::new(
            point(ScaledPixels(x), ScaledPixels(y)),
            size(ScaledPixels(w), ScaledPixels(h)),
        );
        let bounds = rect(20., 40., 800., 200.);
        let mut scene = gpui::Scene::default();
        scene.insert_primitive(gpui::LiquidGlass {
            bounds,
            content_mask: gpui::ContentMask { bounds },
            tint_color: gpui::rgba(0x0e121c44),
            opacity: 1.,
            ..Default::default()
        });
        let label = |x, y| gpui::MonochromeSprite {
            order: 0,
            animation: Default::default(),
            tile: gpui::AtlasTile {
                texture_id: gpui::AtlasTextureId { index: 0, kind: gpui::AtlasTextureKind::Monochrome },
                tile_id: gpui::TileId(0),
                padding: 0,
                bounds: Default::default(),
            },
            bounds: rect(x, y, 14., 16.),
            content_mask: gpui::ContentMask { bounds },
            color: gpui::white(),
            transformation: Default::default(),
        };
        let material = scene.liquid_glasses[0];
        scene.insert_primitive(label(50., 65.));
        scene.insert_primitive(label(790., 65.));
        scene.insert_primitive(label(450., 205.));
        scene.finish();
        let glass = &scene.liquid_glasses[0];
        assert_eq!(glass.bounds, material.bounds);
        assert_eq!(glass.tint_color, material.tint_color);
        assert_eq!(glass.clarity, material.clarity);
    }

    #[test]
    fn a_scene_with_only_glass_is_not_empty() {
        use gpui::{ScaledPixels, point, size};
        let bounds = gpui::Bounds::new(
            point(ScaledPixels(0.), ScaledPixels(0.)),
            size(ScaledPixels(64.), ScaledPixels(64.)),
        );
        let mut scene = gpui::Scene::default();
        assert!(scene.is_empty());
        scene.insert_primitive(gpui::LiquidGlass {
            bounds,
            content_mask: gpui::ContentMask { bounds },
            opacity: 1.,
            ..Default::default()
        });
        assert!(!scene.is_empty());
    }
}
