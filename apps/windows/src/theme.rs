use gpui::{App, Global, Hsla, Rems, Rgba, Window, WindowAppearance, px, rems, rgb, rgba, transparent_black};
use gpui_component::{Theme, ThemeMode};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::OnceLock;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    NONCLIENTMETRICSW, SPI_GETHIGHCONTRAST, SPI_GETNONCLIENTMETRICS, SystemParametersInfoW,
};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

pub fn text_scale() -> f32 {
    let raw = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Accessibility")
        .and_then(|key| key.get_value::<u32, _>("TextScaleFactor"))
        .unwrap_or(100);
    (raw as f32 / 100.).clamp(1., 2.25)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Accessibility {
    pub reduce_transparency: bool,
    pub high_contrast: bool,
}

impl Accessibility {
    fn read() -> Self {
        let transparency = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
            .and_then(|key| key.get_value::<u32, _>("EnableTransparency"))
            .unwrap_or(1);
        let mut contrast: HIGHCONTRASTW = unsafe { std::mem::zeroed() };
        contrast.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&mut contrast as *mut HIGHCONTRASTW).cast(),
                0,
            )
        };
        Self {
            reduce_transparency: transparency == 0,
            high_contrast: ok != 0 && contrast.dwFlags & HCF_HIGHCONTRASTON != 0,
        }
    }

    pub fn solid(self) -> bool {
        self.reduce_transparency || self.high_contrast
    }
}

pub fn text_px(size: f32) -> Rems {
    rems(size / 16.)
}

pub fn system_ui_font() -> &'static str {
    static FONT: OnceLock<String> = OnceLock::new();
    FONT.get_or_init(|| {
        let mut metrics: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
        metrics.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETNONCLIENTMETRICS,
                metrics.cbSize,
                (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
                0,
            )
        };
        if ok != 0 {
            let face = &metrics.lfMessageFont.lfFaceName;
            let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
            let name = String::from_utf16_lossy(&face[..len]).trim().to_owned();
            if !name.is_empty() {
                return name;
            }
        }
        "Segoe UI".into()
    })
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Light,
    Dark,
    Auto,
}

pub const MODES: [(Mode, &str); 3] = [
    (Mode::Light, "浅色"),
    (Mode::Dark, "深色"),
    (Mode::Auto, "跟随系统"),
];

pub fn effective_text_scale(cx: &App) -> f32 {
    let user = cx.global::<Appearance>().font_scale.clamp(0.9, 1.4);
    (text_scale() * user).clamp(0.9, 2.25)
}

#[derive(Clone, Copy, PartialEq)]
pub struct AdaptiveInk {
    pub light: bool,
    pub rgb: u32,
}

pub const THEME_TRANSITION_SECS: f32 = 0.32;

pub struct Appearance {
    pub mode: Mode,
    pub dark: bool,
    pub font_scale: f32,
    pub font_transition_at: Option<std::time::Instant>,
    pub theme_transition: Option<(std::time::Instant, PaletteBase, PaletteBase)>,
    pub theme_progress: f32,
    pub accessibility: Accessibility,
    wallpaper: bool,
    adaptive_ink: Option<AdaptiveInk>,
    modal_ink: Option<AdaptiveInk>,
    text_scale: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            dark: false,
            font_scale: 1.0,
            font_transition_at: None,
            theme_transition: None,
            theme_progress: 1.0,
            accessibility: Accessibility::default(),
            wallpaper: false,
            adaptive_ink: None,
            modal_ink: None,
            text_scale: 0.0,
        }
    }
}

impl Global for Appearance {}

fn settings_path() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join("Singboard/native/theme.json"))
        .ok_or_else(|| "无法定位本地应用数据目录".into())
}

fn hwnd(window: &Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as _),
        _ => None,
    }
}

pub fn set_caption(window: &Window, dark: bool) {
    if let Some(hwnd) = hwnd(window) {
        let dark = i32::from(dark);
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as _,
                (&dark as *const i32).cast(),
                4,
            );
        }
    }
}

impl Appearance {
    pub fn load() -> Self {
        let previous = settings_path()
            .ok()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let prefs = crate::maintenance::preferences().ok();
        let mode = prefs
            .as_ref()
            .and_then(|p| p.theme.clone())
            .and_then(|v| serde_json::from_value(serde_json::Value::String(v)).ok())
            .unwrap_or(previous);
        let font_scale = prefs
            .and_then(|p| p.font_scale)
            .unwrap_or(1.0)
            .clamp(0.9, 1.4);
        Self {
            mode,
            font_scale,
            ..Default::default()
        }
    }

    pub fn select(
        mode: Mode,
        window: &Window,
        wallpaper: bool,
        cx: &mut App,
    ) -> Result<(), String> {
        singboard_core::settings::Settings::edit(&crate::service::data_dir()?, |prefs| {
            prefs.theme =
                Some(serde_json::from_value(serde_json::json!(mode)).map_err(|e| e.to_string())?);
            Ok(())
        })?;
        cx.global_mut::<Self>().mode = mode;
        Self::apply(window, wallpaper, cx);
        Ok(())
    }

    pub fn select_font_scale(
        scale: f32,
        window: &Window,
        wallpaper: bool,
        cx: &mut App,
    ) -> Result<(), String> {
        let scale = scale.clamp(0.9, 1.4);
        let changed = (cx.global::<Self>().font_scale - scale).abs() > 0.001;
        singboard_core::settings::Settings::set_font_scale(&crate::service::data_dir()?, scale)?;
        {
            let state = cx.global_mut::<Self>();
            state.font_scale = scale;
            if changed {
                state.font_transition_at = Some(std::time::Instant::now());
            }
        }
        Self::apply(window, wallpaper, cx);
        Ok(())
    }

    pub fn sync_system(window: &Window, wallpaper: bool, cx: &mut App) {
        let next = effective_text_scale(cx);
        let state = cx.global::<Self>();
        if (state.text_scale - next).abs() > 0.001 || state.accessibility != Accessibility::read() {
            Self::apply(window, wallpaper, cx);
        }
    }

    pub fn sync_adaptive_ink(
        ink: Option<AdaptiveInk>,
        modal_ink: Option<AdaptiveInk>,
        cx: &mut App,
    ) {
        let changed = {
            let state = cx.global_mut::<Self>();
            let diff = state.adaptive_ink != ink || state.modal_ink != modal_ink;
            if diff {
                state.adaptive_ink = ink;
                state.modal_ink = modal_ink;
                true
            } else {
                false
            }
        };
        if changed {
            let palette = Palette::get(cx);
            let theme = Theme::global_mut(cx);
            theme.foreground = Hsla::from(palette.ink());
            theme.muted_foreground = Hsla::from(palette.muted());
            theme.caret = Hsla::from(palette.accent());
            apply_editor_highlight_theme(theme, palette);
        }
    }

    pub fn apply(window: &Window, wallpaper: bool, cx: &mut App) {
        let scale = effective_text_scale(cx);
        let (dark, adaptive_ink) = {
            let theme = cx.global_mut::<Self>();
            let prev_dark = theme.dark;
            let prev_base = PaletteBase(theme.dark, theme.wallpaper, theme.adaptive_ink);
            let prev_modal = PaletteBase(theme.dark, theme.wallpaper, theme.modal_ink);
            let initialized = theme.text_scale > 0.0;
            theme.wallpaper = wallpaper;
            theme.text_scale = scale;
            theme.accessibility = Accessibility::read();
            theme.dark = match theme.mode {
                Mode::Light => false,
                Mode::Dark => true,
                Mode::Auto => matches!(
                    window.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ),
            };
            if initialized && theme.dark != prev_dark {
                theme.theme_transition = Some((std::time::Instant::now(), prev_base, prev_modal));
                theme.theme_progress = 0.0;
            }
            (theme.dark, theme.adaptive_ink)
        };
        set_caption(window, dark);
        let mode = if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, None, cx);
        let theme = Theme::global_mut(cx);
        theme.font_family = system_ui_font().into();
        theme.font_size = px(16. * scale);
        theme.mono_font_size = px(13. * scale);
        let mut palette = Palette::from_base(PaletteBase(dark, wallpaper, adaptive_ink));
        palette.4 = cx.global::<Self>().accessibility.high_contrast;
        let theme = Theme::global_mut(cx);
        theme.foreground = Hsla::from(palette.ink());
        theme.muted_foreground = Hsla::from(palette.muted());
        theme.caret = Hsla::from(palette.accent());
        apply_editor_highlight_theme(theme, palette);
        cx.refresh_windows();
    }

    pub fn tick_theme_transition(reduce_motion: bool, cx: &mut App) -> Option<f32> {
        let state = cx.global_mut::<Self>();
        let (started, _, _) = state.theme_transition?;
        if reduce_motion {
            state.theme_transition = None;
            state.theme_progress = 1.0;
            return None;
        }
        let u = (started.elapsed().as_secs_f32() / THEME_TRANSITION_SECS).clamp(0., 1.);
        if u >= 1.0 {
            state.theme_transition = None;
            state.theme_progress = 1.0;
            None
        } else {
            let eased = if u < 0.5 {
                4. * u * u * u
            } else {
                1. - (-2. * u + 2.).powi(3) * 0.5
            };
            state.theme_progress = eased;
            Some(eased)
        }
    }
}

pub fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0., 1.);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[derive(Clone, Copy)]
pub struct PaletteBase(pub bool, pub bool, pub Option<AdaptiveInk>);

impl PaletteBase {
    fn uses_light_ink(self) -> bool {
        self.2.map_or(self.0, |ink| ink.light)
    }
    fn choose(self, light: u32, dark: u32) -> u32 {
        if self.0 { dark } else { light }
    }
    fn choose_ink(self, dark_text: u32, light_text: u32) -> u32 {
        if self.uses_light_ink() {
            light_text
        } else {
            dark_text
        }
    }
    fn page(self) -> Rgba {
        rgb(self.choose(0xeef2fa, 0x080b13))
    }
    fn ink(self) -> Rgba {
        if let Some(ink) = self.2 {
            rgb(ink.rgb)
        } else {
            rgb(self.choose(0x1c1c1e, 0xf3f5fa))
        }
    }
    fn muted(self) -> Rgba {
        if let Some(ink) = self.2 {
            let alpha = if ink.light {
                if self.0 { 0xe6 } else { 0xeb }
            } else if self.1 {
                0xeb
            } else {
                0xd1
            };
            rgba((ink.rgb << 8) | alpha)
        } else if self.1 {
            rgba(self.choose(0x1c1c1ee0, 0xd8e0f0c8))
        } else {
            rgba(self.choose(0x1c1c1ec4, 0xc8d2e6b8))
        }
    }
    fn accent(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgb(0x9bd0ff)
        } else {
            rgb(self.choose_ink(0x0057bd, 0x64b5ff))
        }
    }
    fn primary_fill(self) -> Rgba {
        rgb(self.choose(0x0071eb, 0x0a84ff))
    }
    fn primary_soft(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0x0a84ff3d)
        } else {
            rgba(self.choose(0x007aff24, 0x0a84ff38))
        }
    }
    fn success_dot(self) -> Rgba {
        rgb(self.choose(0x34c759, 0x30d158))
    }
    fn success_ink(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgb(0x63f08b)
        } else {
            rgb(self.choose_ink(0x1b7a34, 0x30d158))
        }
    }
    fn success_soft(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0x34c75938)
        } else {
            rgba(self.choose(0x34c75924, 0x30d1582e))
        }
    }
    fn warning_dot(self) -> Rgba {
        rgb(self.choose(0xff9500, 0xff9f0a))
    }
    fn warning_ink(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgb(0xffbe4d)
        } else {
            rgb(self.choose_ink(0xa65c00, 0xff9f0a))
        }
    }
    fn warning_soft(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0xff9f0a38)
        } else {
            rgba(self.choose(0xff950024, 0xff9f0a2e))
        }
    }
    fn danger(self) -> Rgba {
        rgb(self.choose_ink(0xb5150b, 0xff8f87))
    }
    fn danger_fill(self) -> Rgba {
        rgb(self.choose(0xd92b20, 0xff453a))
    }
    fn danger_soft(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0xff453a38)
        } else {
            rgba(self.choose(0xff3b301f, 0xff453a2e))
        }
    }
    fn tcp(self) -> Rgba {
        rgb(self.choose_ink(0x006a8e, 0x64d2ff))
    }
    fn tcp_soft(self) -> Rgba {
        rgba(self.choose(0x007aff1f, 0x64d2ff26))
    }
    fn udp(self) -> Rgba {
        rgb(self.choose_ink(0x8e2fbf, 0xd38df5))
    }
    fn udp_soft(self) -> Rgba {
        rgba(self.choose(0xaf52de1f, 0xbf5af229))
    }
    fn row_error(self) -> Rgba {
        rgba(self.choose(0xff3b3014, 0xff453a1c))
    }
    fn row_warn(self) -> Rgba {
        rgba(self.choose(0xff950014, 0xff9f0a1c))
    }
    fn hover(self) -> Rgba {
        if self.uses_light_ink() {
            rgba(0xffffff1c)
        } else {
            rgba(0x76768012)
        }
    }
    fn selection_border(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0x7cc4ff99)
        } else {
            rgba(self.choose(0x007aff66, 0x58a6ff85))
        }
    }
    fn fill(self) -> Rgba {
        rgba(self.choose(0x7676801f, 0x94a6c822))
    }
    fn fill_strong(self) -> Rgba {
        rgba(self.choose(0x76768033, 0x94a6c838))
    }
    fn line(self) -> Rgba {
        if self.uses_light_ink() {
            rgba(0xffffff24)
        } else {
            rgba(0x3c3c431f)
        }
    }
    fn rim(self) -> Rgba {
        rgba(self.choose(0x00000010, 0xffffff22))
    }
    fn control_rim(self) -> Rgba {
        rgba(self.choose(0x00000010, 0xffffff28))
    }
    fn segment_track(self) -> Rgba {
        rgba(self.choose(0x3c3c430f, 0x06091254))
    }
    fn thumb(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0xffffff24)
        } else {
            rgba(self.choose(0xffffffcc, 0xffffff2e))
        }
    }
    fn thumb_rim(self) -> Rgba {
        if !self.0 && self.uses_light_ink() {
            rgba(0xffffff6e)
        } else {
            rgba(self.choose(0xffffffeb, 0xffffff48))
        }
    }
    fn tile(self) -> Rgba {
        rgba(self.choose(0xffffff38, 0x1b22344d))
    }
    fn toggle_off(self) -> Rgba {
        rgba(self.choose(0x7878803d, 0x94a6c83d))
    }
    fn card(self, translucent: bool) -> Rgba {
        if translucent {
            rgba(self.choose(0xffffffc4, 0x111520d8))
        } else {
            rgb(self.choose(0xffffff, 0x141824))
        }
    }
    fn glass_density(self, tint: f32) -> f32 {
        let t = tint.clamp(0., 1.);
        if self.0 {
            t * (0.22 + 0.46 * t) / 0.68
        } else {
            t * (0.16 + 0.59 * t) / 0.75
        }
    }
    fn glass_wash(self, tint: f32, dark_rgb: u32) -> Rgba {
        let density = self.glass_density(tint);
        if self.0 {
            self.glass_rgb(dark_rgb, 0.14 + 0.68 * density)
        } else {
            self.glass_rgb(0xffffff, 0.05 + 0.75 * density)
        }
    }
    fn card_tinted(self, translucent: bool, tint: f32) -> Rgba {
        if !translucent {
            return self.card(false);
        }
        self.glass_wash(tint, 0x0e111a)
    }
    fn floating(self, tint: f32) -> Rgba {
        self.glass_wash(tint, 0x1c2029)
    }
    fn control_glass(self, tint: f32) -> Rgba {
        self.glass_wash(tint, 0x0b0e18)
    }
    fn control_extra_fill(self) -> Rgba {
        if self.0 {
            rgba(0x05070e48)
        } else {
            self.fill()
        }
    }
    fn popover(self, tint: f32) -> Rgba {
        let density = self.glass_density(tint);
        if self.0 {
            self.glass_rgb(0x161b28, 0.62 + 0.26 * density)
        } else {
            self.glass_rgb(0xffffff, 0.58 + 0.26 * density)
        }
    }
    fn glass_rgb(self, rgb_hex: u32, alpha: f32) -> Rgba {
        Rgba {
            a: alpha.clamp(0., 1.),
            ..rgb(rgb_hex)
        }
    }
}

fn apply_editor_highlight_theme(theme: &mut Theme, palette: Palette) {
    let light_ink = palette.uses_light_ink();
    theme.highlight_theme = if light_ink {
        gpui_component::highlighter::HighlightTheme::default_dark()
    } else {
        gpui_component::highlighter::HighlightTheme::default_light()
    };
    let highlight = std::sync::Arc::make_mut(&mut theme.highlight_theme);
    highlight.style.editor_background = Some(transparent_black());
    highlight.style.editor_gutter_background = Some(transparent_black());
    highlight.style.editor_active_line = Some(Hsla::from(if light_ink {
        rgba(0xffffff16)
    } else {
        rgba(0x76768018)
    }));
    highlight.style.editor_line_number = Some(Hsla::from(palette.muted()));
    highlight.style.editor_active_line_number = Some(Hsla::from(palette.ink()));
}

#[derive(Clone, Copy)]
pub struct Palette(
    pub bool,
    bool,
    Option<AdaptiveInk>,
    Option<(PaletteBase, f32)>,
    bool,
);

impl Palette {
    pub(crate) fn from_base(base: PaletteBase) -> Self {
        Self(base.0, base.1, base.2, None, false)
    }
    fn base(self) -> PaletteBase {
        PaletteBase(self.0, self.1, self.2)
    }
    fn blend(self, f: impl Fn(PaletteBase) -> Rgba) -> Rgba {
        let cur = f(self.base());
        match self.3 {
            Some((prev, t)) if t < 0.999 => lerp_rgba(f(prev), cur, t),
            _ => cur,
        }
    }
    pub fn get(cx: &App) -> Self {
        let appearance = cx.global::<Appearance>();
        let transition = appearance
            .theme_transition
            .map(|(_, prev, _)| (prev, appearance.theme_progress));
        Self(
            appearance.dark,
            appearance.wallpaper,
            appearance.adaptive_ink,
            transition,
            appearance.accessibility.high_contrast,
        )
    }
    pub fn control(mut self, light_ink: bool) -> Self {
        let ink = Some(AdaptiveInk {
            light: light_ink,
            rgb: if light_ink { 0xf9fafe } else { 0x121318 },
        });
        self.2 = ink;
        if let Some((prev, _)) = &mut self.3 {
            prev.2 = ink;
        }
        self
    }
    pub fn modal(cx: &App) -> Self {
        let appearance = cx.global::<Appearance>();
        let transition = appearance
            .theme_transition
            .map(|(_, _, prev_modal)| (prev_modal, appearance.theme_progress));
        Self(
            appearance.dark,
            appearance.wallpaper,
            appearance.modal_ink,
            transition,
            appearance.accessibility.high_contrast,
        )
    }
    fn strengthen(self, color: Rgba, alpha: f32) -> Rgba {
        if self.4 {
            Rgba { a: alpha, ..self.ink() }
        } else {
            color
        }
    }
    pub fn uses_light_ink(self) -> bool {
        self.base().uses_light_ink()
    }
    pub fn dark_mix(self) -> f32 {
        let cur = if self.0 { 1. } else { 0. };
        match self.3 {
            Some((prev, t)) if t < 0.999 => {
                let start = if prev.0 { 1. } else { 0. };
                start + (cur - start) * t.clamp(0., 1.)
            }
            _ => cur,
        }
    }
    pub fn choose(self, light: u32, dark: u32) -> u32 {
        self.base().choose(light, dark)
    }
    pub fn page(self) -> Rgba {
        self.blend(PaletteBase::page)
    }
    pub fn ink(self) -> Rgba {
        self.blend(PaletteBase::ink)
    }
    pub fn muted(self) -> Rgba {
        self.strengthen(self.blend(PaletteBase::muted), 0.94)
    }
    pub fn accent(self) -> Rgba {
        self.blend(PaletteBase::accent)
    }
    pub fn primary_fill(self) -> Rgba {
        self.blend(PaletteBase::primary_fill)
    }
    pub fn primary_soft(self) -> Rgba {
        self.blend(PaletteBase::primary_soft)
    }
    pub fn success_dot(self) -> Rgba {
        self.blend(PaletteBase::success_dot)
    }
    pub fn success_ink(self) -> Rgba {
        self.blend(PaletteBase::success_ink)
    }
    pub fn success_soft(self) -> Rgba {
        self.blend(PaletteBase::success_soft)
    }
    pub fn warning_dot(self) -> Rgba {
        self.blend(PaletteBase::warning_dot)
    }
    pub fn warning_ink(self) -> Rgba {
        self.blend(PaletteBase::warning_ink)
    }
    pub fn warning_soft(self) -> Rgba {
        self.blend(PaletteBase::warning_soft)
    }
    pub fn danger(self) -> Rgba {
        self.blend(PaletteBase::danger)
    }
    pub fn danger_fill(self) -> Rgba {
        self.blend(PaletteBase::danger_fill)
    }
    pub fn danger_soft(self) -> Rgba {
        self.blend(PaletteBase::danger_soft)
    }
    pub fn tcp(self) -> Rgba {
        self.blend(PaletteBase::tcp)
    }
    pub fn tcp_soft(self) -> Rgba {
        self.blend(PaletteBase::tcp_soft)
    }
    pub fn udp(self) -> Rgba {
        self.blend(PaletteBase::udp)
    }
    pub fn udp_soft(self) -> Rgba {
        self.blend(PaletteBase::udp_soft)
    }
    pub fn row_error(self) -> Rgba {
        self.blend(PaletteBase::row_error)
    }
    pub fn row_warn(self) -> Rgba {
        self.blend(PaletteBase::row_warn)
    }
    pub fn hover(self) -> Rgba {
        self.blend(PaletteBase::hover)
    }
    pub fn selection_border(self) -> Rgba {
        self.blend(PaletteBase::selection_border)
    }
    pub fn chart_ink_rgb(self) -> u32 {
        let c = self.ink();
        let to_u8 = |v: f32| (v * 255.).round().clamp(0., 255.) as u32;
        (to_u8(c.r) << 16) | (to_u8(c.g) << 8) | to_u8(c.b)
    }
    pub fn chart_ink(self, alpha: u8) -> Rgba {
        rgba((self.chart_ink_rgb() << 8) | u32::from(alpha))
    }
    pub fn topology_colors(self) -> [u32; 4] {
        if self.0 {
            [0x5e5ce6, 0x64d2ff, 0xbf5af2, 0xff375f]
        } else {
            [0x5856d6, 0x32ade6, 0xaf52de, 0xff2d55]
        }
    }
    pub fn fill(self) -> Rgba {
        self.blend(PaletteBase::fill)
    }
    pub fn fill_strong(self) -> Rgba {
        self.blend(PaletteBase::fill_strong)
    }
    pub fn line(self) -> Rgba {
        self.strengthen(self.blend(PaletteBase::line), 0.45)
    }
    pub fn rim(self) -> Rgba {
        self.strengthen(self.blend(PaletteBase::rim), 0.70)
    }
    pub fn card_rim(self) -> Rgba {
        let mut rim = self.blend(PaletteBase::rim);
        rim.a *= if self.1 { 0. } else { 0.32 };
        self.strengthen(rim, 0.70)
    }
    pub fn control_rim(self) -> Rgba {
        self.strengthen(self.blend(PaletteBase::control_rim), 0.75)
    }
    pub fn segment_track(self) -> Rgba {
        self.blend(PaletteBase::segment_track)
    }
    pub fn thumb(self) -> Rgba {
        self.blend(PaletteBase::thumb)
    }
    pub fn thumb_rim(self) -> Rgba {
        self.blend(PaletteBase::thumb_rim)
    }
    pub fn tile(self) -> Rgba {
        self.blend(PaletteBase::tile)
    }
    pub fn toggle_off(self) -> Rgba {
        self.blend(PaletteBase::toggle_off)
    }
    pub fn card(self, translucent: bool) -> Rgba {
        self.blend(|b| b.card(translucent))
    }
    pub fn card_tinted(self, translucent: bool, tint: f32) -> Rgba {
        self.blend(|b| b.card_tinted(translucent, tint))
    }
    pub fn floating(self, tint: f32) -> Rgba {
        self.blend(|b| b.floating(tint))
    }
    pub fn popover(self, tint: f32) -> Rgba {
        self.blend(|b| b.popover(tint))
    }
    pub fn control_glass(self, tint: f32) -> Rgba {
        self.blend(|b| b.control_glass(tint))
    }
    pub fn control_extra_fill(self) -> Rgba {
        self.blend(PaletteBase::control_extra_fill)
    }
    pub fn adaptive_pill_glass(self, tint: f32) -> Rgba {
        self.floating(tint)
    }
    pub fn backdrop_pill_glass(self, tint: f32) -> Rgba {
        self.floating(tint)
    }
}
