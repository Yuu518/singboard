use crate::service::CoreState;
use super::{Overview, workspace::PAGES};
use gpui::{prelude::*, *};
use std::borrow::Cow;

pub struct Assets;
const ICONS: &[(&str, &[u8])] = &[
    ("profile-active", include_bytes!("../../android/assets/icons/profile-active.svg")),
    ("select-caret", include_bytes!("../../android/assets/icons/select-caret.svg")),
    ("glass-clear", include_bytes!("../../android/assets/icons/glass-clear.svg")),
    ("glass-tinted", include_bytes!("../../android/assets/icons/glass-tinted.svg")),
    ("overview", include_bytes!("../assets/overview.svg")),
    ("proxies", include_bytes!("../../android/assets/icons/proxies.svg")),
    ("connections", include_bytes!("../../android/assets/icons/connections.svg")),
    ("logs", include_bytes!("../../android/assets/icons/logs.svg")),
    ("rules", include_bytes!("../../android/assets/icons/rules.svg")),
    ("tailscale", include_bytes!("../../android/assets/icons/tailscale.svg")),
    ("config", include_bytes!("../assets/config.svg")),
    ("settings", include_bytes!("../../android/assets/icons/settings.svg")),
    ("topology-pause", include_bytes!("../../android/assets/icons/topology-pause.svg")),
    ("topology-play", include_bytes!("../../android/assets/icons/topology-play.svg")),
    ("pause", include_bytes!("../../android/assets/icons/pause.svg")),
    ("play", include_bytes!("../../android/assets/icons/play.svg")),
    ("arrow-down", include_bytes!("../../android/assets/icons/arrow-down.svg")),
    ("toast-info", include_bytes!("../../android/assets/icons/toast-info.svg")),
    ("toast-error", include_bytes!("../../android/assets/icons/toast-error.svg")),
    ("x-small", include_bytes!("../../android/assets/icons/x-small.svg")),
    ("power", include_bytes!("../../android/assets/icons/power.svg")),
    ("search", include_bytes!("../../android/assets/icons/search.svg")),
    ("sort", include_bytes!("../../android/assets/icons/sort.svg")),
    ("minimize", include_bytes!("../assets/minimize.svg")),
    ("maximize", include_bytes!("../assets/maximize.svg")),
    ("close", include_bytes!("../assets/close.svg")),
    ("refresh", include_bytes!("../../android/assets/icons/refresh.svg")),
    ("chevron", include_bytes!("../../android/assets/icons/chevron.svg")),
    ("arrow-right", include_bytes!("../../android/assets/icons/arrow-right.svg")),
    ("dot-failed", include_bytes!("../../android/assets/icons/dot-failed.svg")),
    ("bolt", include_bytes!("../../android/assets/icons/bolt.svg")),
    ("layers", include_bytes!("../../android/assets/icons/layers.svg")),
    ("reject", include_bytes!("../../android/assets/icons/reject.svg")),
    ("hijack", include_bytes!("../../android/assets/icons/hijack.svg")),
    ("sniff", include_bytes!("../../android/assets/icons/sniff.svg")),
    ("resolve", include_bytes!("../../android/assets/icons/resolve.svg")),
    ("tune", include_bytes!("../../android/assets/icons/tune.svg")),
    ("remote", include_bytes!("../../android/assets/icons/remote.svg")),
    ("inline", include_bytes!("../../android/assets/icons/inline.svg")),
    ("file", include_bytes!("../../android/assets/icons/file.svg")),
    ("check", include_bytes!("../../android/assets/icons/check.svg")),
    ("close-detail", include_bytes!("../../android/assets/icons/close-detail.svg")),
    ("chevron-down", include_bytes!("../../android/assets/icons/chevron-down.svg")),
    ("edit", include_bytes!("../../android/assets/icons/edit.svg")),
    ("plus", include_bytes!("../../android/assets/icons/plus.svg")),
    ("check-settings", include_bytes!("../../android/assets/icons/check-settings.svg")),
    ("cancel", include_bytes!("../../android/assets/icons/cancel.svg")),
    ("trash", include_bytes!("../../android/assets/icons/trash.svg")),
    ("profile-remote", include_bytes!("../../android/assets/icons/profile-remote.svg")),
    ("folder", include_bytes!("../../android/assets/icons/folder.svg")),
    ("hero-next", include_bytes!("../../android/assets/icons/hero-next.svg")),
    ("hero-restart", include_bytes!("../../android/assets/icons/hero-restart.svg")),
    ("hero-power", include_bytes!("../../android/assets/icons/hero-power.svg")),
    ("download", include_bytes!("../../android/assets/icons/download.svg")),
    ("upload", include_bytes!("../../android/assets/icons/upload.svg")),
    ("rotate-left", include_bytes!("../../android/assets/icons/rotate-left.svg")),
    ("rotate-right", include_bytes!("../../android/assets/icons/rotate-right.svg")),
    ("flip-x", include_bytes!("../../android/assets/icons/flip-x.svg")),
    ("flip-y", include_bytes!("../../android/assets/icons/flip-y.svg")),
    ("back", include_bytes!("../../android/assets/icons/back.svg")),
    ("tray-power", include_bytes!("../../android/assets/icons/tray-power.svg")),
    ("tray-restart", include_bytes!("../../android/assets/icons/tray-restart.svg")),
    ("spinner", include_bytes!("../assets/spinner.svg")),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, data)) = ICONS.iter().find(|(key, _)| *key == path) {
            return Ok(Some(Cow::Borrowed(*data)));
        }
        gpui_kit_assets::Assets.load(path)
    }
    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(
            ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        Ok(paths)
    }
}

impl Overview {
    pub fn navigation(&mut self, window: &mut Window, cx: &Context<Self>) -> Div {
        let palette = crate::theme::Palette::get(cx);
        let ws = self.workspace.read(cx);
        let active = ws.page;
        let tint = ws.glass_tint;
        let target = ws.header_scroll_progress();
        let dt = self.title_tick.elapsed().as_secs_f32().min(0.05);
        self.title_tick = std::time::Instant::now();
        let blend = if cx.reduce_motion() { 1. } else { 1. - (-16. * dt).exp() };
        self.title_opacity += (target - self.title_opacity) * blend;
        if (target - self.title_opacity).abs() > 0.002 {
            window.request_animation_frame();
        } else {
            self.title_opacity = target;
        }
        let opacity = self.title_opacity;
        let page_title = PAGES.iter().find(|(page, _)| *page == active).map(|(_, label)| *label).unwrap_or("");
        let local_running = ws.local_state == CoreState::Running;
        let local_stopped = ws.local_state.is_stopped();
        let transition = ws.service_transition();
        let status_label = if local_running && transition.is_none() {
            ws.uptime().unwrap_or_else(|| "运行中".into())
        } else {
            ws.core_status_label().to_owned()
        };
        let (dot_color, halo_color) = if transition.is_some() {
            (palette.warning_dot(), palette.warning_soft())
        } else if local_running {
            (palette.success_dot(), palette.success_soft())
        } else if local_stopped {
            (palette.danger_fill(), palette.danger_soft())
        } else {
            (palette.warning_dot(), palette.warning_soft())
        };
        let sidebar_radius = px(26.);
        let inner = sidebar_radius - px(1.);
        let mut sidebar = div()
            .absolute()
            .top(px(8.))
            .bottom(px(8.))
            .left(px(8.))
            .w(px(208.))
            .rounded(sidebar_radius)
            .overflow_hidden()
            .border_1()
            .border_color(palette.card_rim())
            .shadow(crate::glass::card_shadows(palette))
            .flex()
            .flex_col()
            .text_color(palette.ink())
            .child(crate::glass::floating_layer(palette.floating(tint), inner, 0.38))
            .child(crate::glass::grain_layer(inner))
            .child(
                div()
                    .h(px(48.))
                    .pl_4()
                    .gap(px(10.))
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(img(self.brand.clone()).size(px(24.)).rounded_md())
                    .child(
                        div()
                            .text_size(crate::theme::text_px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::glass::sidebar_label("brand", palette, |p| {
                                div().text_color(p.ink()).child("singboard")
                            })),
                    ),
            );
        let has_tailscale = ws.has_tailscale_endpoints();
        let nav_sel = crate::glass::nav_selection_style(palette, tint, cx);
        let visible_pages: Vec<(usize, super::workspace::Page, &str)> = PAGES
            .into_iter()
            .enumerate()
            .filter(|(_, (page, _))| *page != super::workspace::Page::Tailscale || has_tailscale)
            .map(|(i, (page, label))| (i, page, label))
            .collect();
        let target_idx = visible_pages
            .iter()
            .position(|(_, page, _)| *page == active)
            .unwrap_or(0) as f32;
        let nav_dt = self.nav_tick.elapsed().as_secs_f32().min(0.05);
        self.nav_tick = std::time::Instant::now();
        if !self.nav_initialized || cx.reduce_motion() {
            self.nav_pos = target_idx;
            self.nav_vel = 0.;
            self.nav_initialized = true;
        } else {
            let stiffness = 460.0f32;
            let damping = 0.78f32;
            let resistance = 2.0 * damping * stiffness.sqrt();
            let mut rem = nav_dt;
            while rem > 0.0 {
                let h = rem.min(1.0 / 240.0);
                let accel = -stiffness * (self.nav_pos - target_idx) - resistance * self.nav_vel;
                self.nav_vel += accel * h;
                self.nav_pos += self.nav_vel * h;
                rem -= h;
            }
            if (self.nav_pos - target_idx).abs() < 0.001 && self.nav_vel.abs() < 0.01 {
                self.nav_pos = target_idx;
                self.nav_vel = 0.;
            } else {
                window.request_animation_frame();
            }
        }
        let max_idx = (visible_pages.len().saturating_sub(1)) as f32;
        let clamped_pos = self.nav_pos.clamp(-0.18, max_idx + 0.18);
        let speed = (self.nav_vel.abs() / 12.0).clamp(0.0, 1.0);
        let text_scale = crate::theme::effective_text_scale(cx);
        let item_h = 35.0 * text_scale;
        let stride = item_h + 2.0;
        let stretch_y = speed * 4.5;
        let pill_top = 4.0 + clamped_pos * stride - stretch_y * 0.5;
        let pill_h = item_h + stretch_y;
        let mut nav = div()
            .relative()
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .flex_1()
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .right(px(8.))
                    .top(px(pill_top))
                    .h(px(pill_h))
                    .rounded(px(14.))
                    .overflow_hidden()
                    .child(crate::glass::nav_pill_layer(
                        nav_sel.bg,
                        nav_sel.border,
                        px(12.),
                        speed,
                        palette.dark_mix(),
                    )),
            );
        for (i, page, label) in visible_pages {
            let selected = page == active;
            nav = nav.child(
                div()
                    .id(("nav", i))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px_3()
                    .h(crate::theme::text_px(35.))
                    .rounded(px(14.))
                    .text_size(crate::theme::text_px(13.))
                    .cursor_pointer()
                    .when(selected, |item| {
                        item.text_color(nav_sel.ink)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!selected, |item| item.hover(|s| s.bg(palette.hover())))
                    .child(
                        crate::glass::sidebar_label(("nav-copy", i), palette, move |p| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .text_color(if selected { nav_sel.ink } else { p.ink() })
                                .child(
                                    svg()
                                        .path(match page {
                                            super::workspace::Page::Overview => "overview",
                                            super::workspace::Page::Proxies => "proxies",
                                            super::workspace::Page::Connections => "connections",
                                            super::workspace::Page::Logs => "logs",
                                            super::workspace::Page::Rules => "rules",
                                            super::workspace::Page::Tailscale => "tailscale",
                                            super::workspace::Page::Config => "config",
                                            super::workspace::Page::Settings => "settings",
                                        })
                                        .size(px(18.))
                                        .text_color(if selected {
                                            nav_sel.ink
                                        } else {
                                            p.muted()
                                        }),
                                )
                                .child(label)
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.workspace.update(cx, |state, cx| state.open(page, cx));
                        cx.notify();
                    })),
            );
        }
        let pill_mix = (1. - tint.clamp(0., 1.)).clamp(0., 1.);
        let dark_pill = palette.0;
        let pill_bg = if dark_pill {
            Rgba {
                r: 1.,
                g: 1.,
                b: 1.,
                a: 0.08 + 0.04 * pill_mix,
            }
        } else {
            let v = 0.46 + 0.54 * pill_mix;
            Rgba {
                r: v,
                g: v,
                b: (0.50 + 0.50 * pill_mix).min(1.),
                a: 0.11 + 0.17 * pill_mix,
            }
        };
        let pill_hover = if dark_pill {
            Rgba {
                r: 1.,
                g: 1.,
                b: 1.,
                a: 0.14 + 0.06 * pill_mix,
            }
        } else {
            let v = 0.46 + 0.54 * pill_mix;
            Rgba {
                r: v,
                g: v,
                b: (0.50 + 0.50 * pill_mix).min(1.),
                a: 0.18 + 0.24 * pill_mix,
            }
        };
        let pill_border = if dark_pill {
            Rgba {
                r: 1.,
                g: 1.,
                b: 1.,
                a: 0.15 + 0.10 * pill_mix,
            }
        } else {
            let v = pill_mix;
            Rgba {
                r: v,
                g: v,
                b: v,
                a: 0.07 + 0.48 * pill_mix,
            }
        };
        let pill_shadows = if palette.0 {
            vec![BoxShadow {
                color: hsla(0., 0., 0., 0.16 + 0.14 * pill_mix),
                offset: point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(-2.),
                inset: false,
            }]
        } else {
            vec![BoxShadow {
                color: hsla(0., 0., 0., 0.04 + 0.06 * pill_mix),
                offset: point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(-2.),
                inset: false,
            }]
        };
        sidebar = sidebar.child(nav).child(
            div().p_3().flex().child(
                div()
                    .id("sidebar-status-pill")
                    .min_w_0().max_w_full()
                    .flex()
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py(px(5.))
                    .rounded_full()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(pill_border)
                    .shadow(pill_shadows)
                    .hover(move |s| s.bg(pill_hover))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        div()
                            .size(px(14.)).flex_none()
                            .rounded_full()
                            .bg(halo_color)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(px(8.)).rounded_full().bg(dot_color)),
                    )
                    .child(crate::glass::sidebar_label("status", palette, move |p| {
                        div().min_w_0().truncate().text_color(p.ink()).child(status_label)
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let action = if local_running { "stop" } else { "start" };
                        this.workspace.update(cx, |state, cx| {
                            if local_running || local_stopped {
                                state.tray_service(action, cx);
                            } else {
                                state.open(super::workspace::Page::Settings, cx);
                            }
                        });
                    })),
            ),
        );
        let palette = crate::glass::toolbar_palette(palette, cx);
        let mut bar = div()
            .absolute()
            .left(px(216.))
            .right_0()
            .top_0()
            .h(px(48.))
            .pl(px(20.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .when(opacity > 0.01, |el| {
                        el.child(
                            crate::glass::backdrop_title_pill(page_title, palette, cx)
                                .mt(px(if cx.reduce_motion() { 0. } else { 6. * (1. - opacity) }))
                                .opacity(opacity)
                                .text_size(crate::theme::text_px(15.))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                    }),
            );
        for (i, glyph) in ["minimize", "maximize", "close"].into_iter().enumerate() {
            let caption_shadows = vec![
                BoxShadow {
                    color: hsla(0., 0., 0., if palette.0 { 0.24 } else { 0.08 }),
                    offset: point(px(0.), px(1.5)),
                    blur_radius: px(6.),
                    spread_radius: px(-1.5),
                    inset: false,
                },
                BoxShadow {
                    color: hsla(0., 0., 1., if palette.0 { 0.24 } else { 0.62 }),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.),
                    inset: true,
                },
            ];
            bar = bar.child(
                div()
                    .id(("caption", i))
                    .when(i == 1, |d| d.window_control_area(WindowControlArea::Max))
                    .relative()
                    .size(px(28.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(palette.fill())
                    .shadow(caption_shadows)
                    .cursor_pointer()
                    .child(crate::glass::control_layer(palette, px(14.), false))
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .group(SharedString::from(format!("caption-btn-{i}")))
                            .hover(move |style| {
                                if i == 2 {
                                    style.bg(rgba(0xf45d56ff))
                                } else {
                                    style.bg(palette.fill())
                                }
                            })
                            .child(
                                svg()
                                    .path(glyph)
                                    .size(px(12.))
                                    .text_color(palette.muted())
                                    .group_hover(
                                        SharedString::from(format!("caption-btn-{i}")),
                                        move |s| {
                                            s.text_color(if i == 2 {
                                                rgb(0xffffff)
                                            } else {
                                                palette.ink()
                                            })
                                        },
                                    ),
                            ),
                    )
                    .on_click(move |_, win, cx| match i {
                        0 => win.minimize_window(),
                        1 => win.zoom_window(),
                        _ => super::close_window(win, cx),
                    }),
            );
        }
        div()
            .absolute()
            .inset_0()
            .size_full()
            .child(sidebar)
            .child(bar)
    }
}
