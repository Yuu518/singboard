#![windows_subsystem = "windows"]

mod chrome;
mod commands;
pub(crate) use singboard_core::{settings, tools};
#[path = "../../../crates/core/src/core_actions.rs"]
mod core_actions;
mod editor;
mod emoji;
mod glass;
mod maintenance;
mod search;
mod service;
mod setup_wizard;
mod taildrop_share;
mod theme;
mod tray_menu;
mod wallpaper_editor;
mod window_state;
mod workspace;

use glass::Wallpaper;
use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use singboard_core::{Feed, Subscription};
use std::{path::Path, sync::Arc, time::Duration};
use tray_icon::{TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, MessageBoxW, SW_HIDE, SW_RESTORE, SW_SHOW, ShowWindow,
};
use workspace::{Page, Workspace};

struct Overview {
    title_opacity: f32,
    title_tick: std::time::Instant,
    nav_pos: f32,
    nav_vel: f32,
    nav_tick: std::time::Instant,
    nav_initialized: bool,
    modal_fade: f32,
    modal_tick: std::time::Instant,
    workspace: Entity<Workspace>,
    wizard: Entity<setup_wizard::SetupWizard>,
    brand: Arc<gpui::Image>,
    wallpaper: Wallpaper,
    background: Arc<RenderImage>,
    prev_background: Option<Arc<RenderImage>>,
    material_busy: bool,
    visible: bool,
    stream: Option<Subscription>,
}

impl Overview {
    fn suspend(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.stream = None;
        self.workspace.update(cx, |state, _| state.suspend());
    }

    fn resume(&mut self, endpoint: &(String, String), connected: bool, cx: &mut Context<Self>) {
        if self.visible {
            return;
        }
        self.visible = true;
        if connected && self.stream.is_none() {
            self.stream = Subscription::start(&endpoint.0, &endpoint.1, Feed::Traffic).ok();
        }
        self.workspace.update(cx, |state, cx| state.resume(cx));
        cx.notify();
    }
}

fn should_connect(prefs: &settings::Settings) -> bool {
    prefs.setup_completed
        || std::env::var_os("SINGBOARD_CLASH_URL").is_some()
        || (!prefs.singbox_path.trim().is_empty()
            && !prefs.working_dir.trim().is_empty()
            && prefs.active().is_some())
}

fn image_layer(image: Arc<RenderImage>, fit: ObjectFit) -> Img {
    img(image)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .object_fit(fit)
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_progress = theme::Appearance::tick_theme_transition(cx.reduce_motion(), cx);
        let dark = cx.global::<theme::Appearance>().dark;
        if self.wallpaper.set_dark(dark) {
            let old = std::mem::replace(&mut self.background, self.wallpaper.background());
            if theme_progress.is_some() && !cx.reduce_motion() {
                if let Some(stale) = self.prev_background.replace(old) {
                    cx.drop_image(stale, Some(window));
                }
            } else {
                cx.drop_image(old, Some(window));
            }
        }
        if theme_progress.is_some() {
            window.request_animation_frame();
        } else if let Some(stale) = self.prev_background.take() {
            cx.drop_image(stale, Some(window));
        }
        theme::Appearance::sync_adaptive_ink(
            self.wallpaper.adaptive_ink(),
            self.wallpaper.modal_ink(),
            cx,
        );
        let palette = theme::Palette::get(cx);
        if theme_progress.is_some() {
            let ui_theme = gpui_component::Theme::global_mut(cx);
            ui_theme.foreground = Hsla::from(palette.ink());
            ui_theme.muted_foreground = Hsla::from(palette.muted());
            ui_theme.caret = Hsla::from(palette.accent());
        }
        window.set_glyph_shadow(if self.wallpaper.custom && palette.uses_light_ink() {
            Some(hsla(0., 0., 0., 0.56))
        } else {
            None
        });
        let modal_open = !self.wizard.read(cx).visible && self.workspace.read(cx).has_modal();
        let modal_target = if modal_open { 1. } else { 0. };
        let dt = self.modal_tick.elapsed().as_secs_f32().min(0.05);
        self.modal_tick = std::time::Instant::now();
        if cx.reduce_motion() {
            self.modal_fade = modal_target;
        } else if (modal_target - self.modal_fade).abs() > 0.002 {
            let step = dt / if modal_open { 0.18 } else { 0.14 };
            self.modal_fade = if modal_open {
                (self.modal_fade + step).min(1.)
            } else {
                (self.modal_fade - step).max(0.)
            };
            if (modal_target - self.modal_fade).abs() > 0.002 {
                window.request_animation_frame();
            } else {
                self.modal_fade = modal_target;
            }
        } else {
            self.modal_fade = modal_target;
        }
        self.update_card_backdrop(modal_open || self.modal_fade > 0.002, window, cx);
        let modal_eased = self.modal_fade * self.modal_fade * (3. - 2. * self.modal_fade);
        let font_reveal = if cx.reduce_motion() {
            if cx.global::<theme::Appearance>().font_transition_at.is_some() {
                cx.global_mut::<theme::Appearance>().font_transition_at = None;
            }
            1.
        } else if let Some(started) = cx.global::<theme::Appearance>().font_transition_at {
            let elapsed = started.elapsed().as_secs_f32();
            let duration = 0.22;
            if elapsed < duration {
                window.request_animation_frame();
                let u = 1. - elapsed / duration;
                let eased = 1. - u * u * u;
                0.62 + 0.38 * eased
            } else {
                cx.global_mut::<theme::Appearance>().font_transition_at = None;
                1.
            }
        } else {
            1.
        };
        let content_opacity = (1. - 0.40 * modal_eased) * font_reveal;
        let blurred_bg = (modal_eased > 0.002)
            .then(|| glass::backdrop_image(cx))
            .flatten();
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family(theme::system_ui_font())
            .text_color(palette.ink())
            .bg(palette.page())
            .on_mouse_move(cx.listener(|_, event: &MouseMoveEvent, _, cx| {
                if !cx.reduce_motion() && glass::update_pointer(Some(event.position), cx) {
                    cx.notify();
                }
            }))
            .when_some(self.prev_background.clone(), |root, prev| {
                root.child(image_layer(prev, ObjectFit::Cover))
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .when(
                        self.prev_background.is_some() && theme_progress.is_some(),
                        |el| el.opacity(theme_progress.unwrap_or(1.)),
                    )
                    .child(image_layer(self.background.clone(), ObjectFit::Cover)),
            )
            .when_some(blurred_bg, |root, image| {
                root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .size_full()
                        .opacity(modal_eased * 0.92)
                        .child(image_layer(image, ObjectFit::Cover)),
                )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .when(content_opacity < 0.999, |el| el.opacity(content_opacity))
                    .child(
                        div()
                            .absolute()
                            .left(px(216.))
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .child(self.workspace.clone()),
                    )
                    .child(self.navigation(window, cx)),
            )
            .children(self.workspace.update(cx, |state, cx| state.page_overlay(window, cx)))
            .child(self.wizard.clone())
            .when(!self.wizard.read(cx).visible, |root| {
                root.children(self.workspace.update(cx, |state, cx| state.panel_update_overlay(window, cx)))
            })
            .children(self.workspace.read(cx).toasts.clone())
    }
}

fn close_window(window: &mut Window, cx: &mut App) {
    let _ = window_state::save(window.window_bounds());
    if maintenance::preferences()
        .ok()
        .and_then(|p| p.close_to_tray)
        .unwrap_or(false)
    {
        visibility(window, false)
    } else {
        editor::quit_in_window(window, cx)
    }
}

fn is_window_visible(window: &Window) -> bool {
    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        if let RawWindowHandle::Win32(handle) = handle.as_raw() {
            let hwnd = handle.hwnd.get() as _;
            return unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
        }
    }
    true
}

fn visibility(window: &Window, show: bool) {
    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        if let RawWindowHandle::Win32(handle) = handle.as_raw() {
            let hwnd = handle.hwnd.get() as _;
            unsafe {
                let cmd = if !show {
                    SW_HIDE
                } else if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                ShowWindow(hwnd, cmd);
            }
        }
    }
    if show {
        window.activate_window();
    }
}

fn endpoint(prefs: &settings::Settings) -> (String, String) {
    let api = prefs.active();
    match std::env::var("SINGBOARD_CLASH_URL") {
        Ok(url) => (
            url,
            std::env::var("SINGBOARD_CLASH_SECRET").unwrap_or_default(),
        ),
        Err(_) => (
            api.map_or("http://127.0.0.1:9090", |p| p.url.as_str())
                .into(),
            std::env::var("SINGBOARD_CLASH_SECRET")
                .unwrap_or_else(|_| api.map(|p| p.secret.clone()).unwrap_or_default()),
        ),
    }
}

fn build_tray(rgba: &[u8], w: u32, h: u32) -> Result<tray_icon::TrayIcon, String> {
    let icon = tray_icon::Icon::from_rgba(rgba.to_vec(), w, h).map_err(|e| e.to_string())?;
    TrayIconBuilder::new()
        .with_tooltip("Singboard · GPUI Fast")
        .with_icon(icon)
        .build()
        .map_err(|e| e.to_string())
}

fn log_startup_error(detail: &str) {
    if let Ok(dir) = service::data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("startup.log"), detail);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|v| v == maintenance::APPLY) {
        if !(args.len() == 4 || (args.len() == 6 && args[4] == "--wallpaper")) {
            return Err("无效的更新参数".into());
        }
        return maintenance::apply(
            Path::new(&args[1]),
            args[2]
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or("进程标识无效")?,
            args[3].to_str().ok_or("校验值无效")?,
            &args[4..],
        );
    }
    if args
        .first()
        .is_some_and(|v| v == service::admin::ADMIN_FLAG)
    {
        let pipe = args.get(1).and_then(|a| a.to_str()).ok_or("缺少管理端点")?;
        let pid = args
            .get(2)
            .and_then(|a| a.to_str())
            .and_then(|v| v.parse().ok())
            .ok_or("缺少管理进程标识")?;
        return service::run_child(pipe, pid);
    }
    if args.first().is_some_and(|v| v == "--install-service") {
        if args.len() != 3 {
            return Err("用法：--install-service <核心路径> <配置路径>".into());
        }
        return service::install(Path::new(&args[1]), Path::new(&args[2]));
    }
    if args
        .first()
        .is_some_and(|v| v == taildrop_share::DELEGATE_FLAG)
    {
        return taildrop_share::run_delegate();
    }
    if args.first().is_some_and(|v| v == taildrop_share::SEND_FLAG) {
        return taildrop_share::run_send(&args[1..]);
    }
    let hidden = args.iter().any(|a| a == "--hidden");
    if let Some(digest) = args
        .iter()
        .position(|a| a == maintenance::CLEANUP)
        .and_then(|i| args.get(i + 1))
        .and_then(|a| a.to_str())
    {
        maintenance::finish(digest);
    }
    let cli_wallpaper = args
        .iter()
        .position(|a| a == "--wallpaper")
        .map(|i| {
            args.get(i + 1)
                .map(std::path::PathBuf::from)
                .ok_or("--wallpaper 缺少文件路径")
        })
        .transpose()?;
    let wallpaper_file = cli_wallpaper.or_else(wallpaper_editor::saved_path);
    settings::repair_auto_launch();
    taildrop_share::repair();
    let Some(instance) = window_state::instance(hidden)? else {
        return Ok(());
    };
    let _taildrop_host = taildrop_share::start_host();
    let mut wallpaper = Wallpaper::load(wallpaper_file.as_deref())?;
    let prefs = maintenance::preferences()?;
    let (base, secret) = endpoint(&prefs);
    let initial_connect = should_connect(&prefs);
    let stream = if initial_connect && !hidden {
        Some(Subscription::start(&base, &secret, Feed::Traffic)?)
    } else {
        None
    };
    let start = match prefs.start_page.trim_matches('/') {
        "overview" | "home" => Page::Overview,
        "connections" => Page::Connections,
        "rules" => Page::Rules,
        "logs" => Page::Logs,
        "config" => Page::Config,
        "settings" => Page::Settings,
        _ => Page::Proxies,
    };
    let initial_appearance = theme::Appearance::load();
    if initial_appearance.mode == theme::Mode::Dark {
        wallpaper.set_dark(true);
    }
    let mut workspace = Workspace::new(&base, &secret, &prefs, initial_connect, !hidden)?;
    workspace.page = start;
    workspace.custom_wallpaper = wallpaper.custom;
    workspace.glass_tint = prefs.glass_tint.unwrap_or(0.25);
    if !hidden {
        workspace.prewarm(start);
    }
    gpui_platform::application()
        .with_assets(chrome::Assets)
        .run(move |cx: &mut App| {
            let _ = cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(
                emoji::FONT_DATA,
            )]);
            gpui_component::init(cx);
            editor::init(cx);
            wallpaper_editor::init(cx);
            gpui_component::set_locale("zh-CN");
            cx.set_global(initial_appearance);
            let workspace = cx.new(|cx| {
                let mut workspace = workspace;
                if !hidden {
                    workspace.open(start, cx);
                    workspace.sync_service(cx);
                    if prefs.panel_auto_check_update.unwrap_or(true) {
                        workspace.check_update(cx);
                    }
                }
                workspace
            });
            tray_menu::init(cx);
            let icon =
                image::load_from_memory(include_bytes!("../resources/icons/32x32.png"))
                    .unwrap()
                    .into_rgba8();
            let (w, h) = icon.dimensions();
            let icon_rgba = icon.into_raw();
            let mut tray = build_tray(&icon_rgba, w, h).ok();
            let show_wizard = !hidden && !initial_connect;
            let wizard_prefs = prefs.clone();
            let bounds = window_state::restore(cx);
            let max_window_attempts = if hidden { 10 } else { 1 };
            let pending = Arc::new(std::sync::Mutex::new(Some((wallpaper, stream))));
            let overview_slot: Arc<std::sync::Mutex<Option<Entity<Overview>>>> =
                Arc::new(std::sync::Mutex::new(None));
            cx.spawn(async move |cx| {
                let mut opened = None;
                for attempt in 0..max_window_attempts {
                    if attempt > 0 {
                        cx.background_executor()
                            .timer(Duration::from_millis(500))
                            .await;
                    }
                    let pending_cb = pending.clone();
                    let overview_cb = overview_slot.clone();
                    let workspace_cb = workspace.clone();
                    let wizard_prefs_cb = wizard_prefs.clone();
                    let task = cx.update(|cx| {
                        cx.open_window(
                            WindowOptions {
                                show: !hidden,
                                focus: !hidden,
                                inactive_frame_interval: Some(Duration::from_millis(50)),
                                window_bounds: Some(bounds),
                                window_min_size: Some(size(px(800.), px(500.))),
                                titlebar: Some(TitlebarOptions {
                                    title: Some("singboard".into()),
                                    appears_transparent: true,
                                    ..Default::default()
                                }),
                                ..Default::default()
                            },
                            move |window, cx| {
                                let (wallpaper, stream) = pending_cb
                                    .lock()
                                    .unwrap()
                                    .take()
                                    .expect("主窗口初始化状态");
                                window.on_window_should_close(cx, |window, cx| {
                                    close_window(window, cx);
                                    false
                                });
                                let custom = wallpaper.custom;
                                theme::Appearance::apply(window, custom, cx);
                                let wizard = cx.new(|cx| {
                                    setup_wizard::SetupWizard::new(
                                        &wizard_prefs_cb,
                                        workspace_cb.clone(),
                                        show_wizard,
                                        window,
                                        cx,
                                    )
                                });
                                let view = cx.new(|cx| {
                                    cx.observe_window_appearance(
                                        window,
                                        |view: &mut Overview, window, cx| {
                                            theme::Appearance::apply(
                                                window,
                                                view.wallpaper.custom,
                                                cx,
                                            );
                                        },
                                    )
                                    .detach();
                                    cx.observe_window_activation(
                                        window,
                                        |view: &mut Overview, window, cx| {
                                            if window.is_window_active() {
                                                theme::Appearance::sync_text_scale(
                                                    window,
                                                    view.wallpaper.custom,
                                                    cx,
                                                );
                                            }
                                        },
                                    )
                                    .detach();
                                    cx.observe(&workspace_cb, |_, _, cx| cx.notify()).detach();
                                    cx.observe(&wizard, |_, _, cx| cx.notify()).detach();
                                    Overview {
                                        title_opacity: 0.,
                                        title_tick: std::time::Instant::now(),
                                        nav_pos: 0.,
                                        nav_vel: 0.,
                                        nav_tick: std::time::Instant::now(),
                                        nav_initialized: false,
                                        modal_fade: 0.,
                                        modal_tick: std::time::Instant::now(),
                                        workspace: workspace_cb.clone(),
                                        wizard,
                                        brand: Arc::new(gpui::Image::from_bytes(
                                            ImageFormat::Png,
                                            include_bytes!("../../android/assets/favicon.png")
                                                .to_vec(),
                                        )),
                                        background: wallpaper.background(),
                                        prev_background: None,
                                        material_busy: false,
                                        visible: !hidden,
                                        wallpaper,
                                        stream,
                                    }
                                });
                                *overview_cb.lock().unwrap() = Some(view.clone());
                                cx.new(|cx| gpui_component::Root::new(view, window, cx))
                            },
                        )
                    });
                    match task.await {
                        Ok(handle) => {
                            opened = Some(handle);
                            break;
                        }
                        Err(error) => {
                            let consumed = pending.lock().unwrap().is_none();
                            if consumed || attempt + 1 == max_window_attempts {
                                log_startup_error(&format!("创建 GPUI 窗口失败：{error}"));
                                cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                    }
                }
                let Some(handle) = opened else {
                    cx.update(|cx| cx.quit());
                    return;
                };
                let Some(overview) = overview_slot.lock().unwrap().take() else {
                    cx.update(|cx| cx.quit());
                    return;
                };
                let mut tray_retry = std::time::Instant::now();
                let mut tray_attempts = 0u32;
                let mut revision = settings::Settings::revision();
                let mut wp_rev = wallpaper_editor::revision();
                let mut current = (base, secret);
                let mut connected = initial_connect;
                let mut geometry = bounds;
                let mut observed = bounds;
                let mut moved = std::time::Instant::now();
                let mut win_visible = !hidden;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(if win_visible { 120 } else { 360 }))
                        .await;
                    if tray.is_none() {
                        let wait = if tray_attempts < 30 {
                            Duration::from_secs(1)
                        } else {
                            Duration::from_secs(5)
                        };
                        if tray_retry.elapsed() >= wait {
                            tray_retry = std::time::Instant::now();
                            tray_attempts = tray_attempts.saturating_add(1);
                            tray = build_tray(&icon_rgba, w, h).ok();
                        }
                    }
                    let mut show = instance.requested();
                    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                        if let TrayIconEvent::Click { button, button_state: tray_icon::MouseButtonState::Up, position, .. } = event {
                            match button {
                                tray_icon::MouseButton::Left => show = true,
                                tray_icon::MouseButton::Right => {
                                    let _ = cx.update(|cx| {
                                        let ws = overview.read(cx).workspace.clone();
                                        tray_menu::open(position.x as i32, position.y as i32, handle.into(), ws, cx);
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    let _ = &tray;
                    if handle
                        .update(cx, |_, window, cx| {
                            overview.update(cx, |panel, cx| {
                                if show {
                                    visibility(window, true);
                                }
                                let shown = is_window_visible(window);
                                win_visible = shown;
                                panel.workspace.update(cx, |state, cx| state.poll_due_remote_profiles(cx));
                                if !shown {
                                    panel.suspend(cx);
                                    return;
                                }
                                if !panel.visible {
                                    panel.resume(&current, connected, cx);
                                    singboard_core::runtime()
                                        .spawn_blocking(taildrop_share::repair);
                                }
                                let now = window.window_bounds();
                                if now != observed {
                                    observed = now;
                                    moved = std::time::Instant::now();
                                }
                                if geometry != observed
                                    && moved.elapsed() >= Duration::from_millis(450)
                                {
                                    geometry = observed;
                                    singboard_core::runtime()
                                        .spawn_blocking(move || window_state::save(observed));
                                }
                                let saved = settings::Settings::revision();
                                if revision != saved
                                    && let Ok(prefs) = maintenance::preferences()
                                {
                                    let next = endpoint(&prefs);
                                    let want_connect = should_connect(&prefs);
                                    let mut applied = true;
                                    panel.workspace.update(cx, |state, cx| {
                                        if want_connect && (!connected || current != next) {
                                            match Subscription::start(&next.0, &next.1, Feed::Traffic) {
                                                Ok(stream) => {
                                                    if state.switch_endpoint(&next.0, &next.1, &prefs, cx).is_ok() {
                                                        panel.stream = Some(stream);
                                                        current = next;
                                                        connected = true;
                                                    } else {
                                                        applied = false;
                                                    }
                                                }
                                                Err(_) => {
                                                    applied = false;
                                                }
                                            }
                                        } else {
                                            state.preferences(&prefs, cx);
                                        }
                                    });
                                    let appearance = theme::Appearance::load();
                                    let current_appearance = cx.global::<theme::Appearance>();
                                    if appearance.mode != current_appearance.mode
                                        || (appearance.font_scale - current_appearance.font_scale).abs() > 0.001
                                    {
                                        let state = cx.global_mut::<theme::Appearance>();
                                        state.mode = appearance.mode;
                                        state.font_scale = appearance.font_scale;
                                        theme::Appearance::apply(window, panel.wallpaper.custom, cx);
                                    }
                                    let tint_val = prefs.glass_tint.unwrap_or(0.25);
                                    panel.workspace.update(cx, |state, cx| {
                                        state.glass_tint = tint_val;
                                        cx.notify();
                                    });
                                    if applied {
                                        revision = saved;
                                    }
                                    cx.notify();
                                }
                                let wp_saved = wallpaper_editor::revision();
                                if wp_rev != wp_saved {
                                    wp_rev = wp_saved;
                                    if let Ok(mut next_wp) =
                                        Wallpaper::load(wallpaper_editor::saved_path().as_deref())
                                    {
                                        let dark = cx.global::<theme::Appearance>().dark;
                                        next_wp.set_dark(dark);
                                        let custom = next_wp.custom;
                                        let old_bg = std::mem::replace(
                                            &mut panel.background,
                                            next_wp.background(),
                                        );
                                        cx.drop_image(old_bg, Some(&mut *window));
                                        if let Some(stale) = panel.prev_background.take() {
                                            cx.drop_image(stale, Some(&mut *window));
                                        }
                                        panel.wallpaper = next_wp;
                                        panel.workspace.update(cx, |state, cx| {
                                            state.custom_wallpaper = custom;
                                            cx.notify();
                                        });
                                        theme::Appearance::apply(window, custom, cx);
                                        cx.notify();
                                    }
                                }
                                let want_reconnect = panel
                                    .workspace
                                    .update(cx, |state, _| state.take_traffic_reconnect());
                                if want_reconnect && connected {
                                    panel.stream =
                                        Subscription::start(&current.0, &current.1, Feed::Traffic)
                                            .ok();
                                }
                                if let Some(stream) = &panel.stream {
                                    let batch = stream.drain();
                                    panel.workspace.update(cx, |state, cx| {
                                        state.push_traffic(batch.status, batch.failures, batch.has_frame, batch.traffic, cx);
                                        state.tick(cx);
                                    });
                                } else {
                                    panel.workspace.update(cx, |state, cx| {
                                        state.tick(cx);
                                    });
                                }
                            });
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            })
            .detach();
        });
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        let message = format!("{error}\0").encode_utf16().collect::<Vec<_>>();
        let title = "Singboard\0".encode_utf16().collect::<Vec<_>>();
        unsafe {
            MessageBoxW(std::ptr::null_mut(), message.as_ptr(), title.as_ptr(), 0x10);
        }
        std::process::exit(1);
    }
}
