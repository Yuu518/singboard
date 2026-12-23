use super::*;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CachedDelay {
    Testing { server_delay: Option<u64> },
    Failed { server_delay: Option<u64> },
    Success(u64),
}

fn resolve_cached_delay(
    name: &str,
    server_delay: Option<u64>,
    testing: bool,
    cache: &mut HashMap<String, CachedDelay>,
) -> Option<u64> {
    if testing {
        return None;
    }
    match cache.get(name).copied() {
        None => server_delay,
        Some(CachedDelay::Testing { .. }) => {
            cache.remove(name);
            server_delay
        }
        Some(CachedDelay::Failed {
            server_delay: baseline,
        }) => {
            if server_delay.is_some_and(|d| d > 0 && Some(d) != baseline) {
                cache.remove(name);
                server_delay
            } else {
                Some(0)
            }
        }
        Some(CachedDelay::Success(d)) => {
            if server_delay.is_some_and(|sd| sd > 0) {
                cache.remove(name);
                server_delay
            } else {
                Some(d)
            }
        }
    }
}

pub(super) fn reconcile_group_delays(
    groups: &mut [Group],
    cache: &mut HashMap<String, CachedDelay>,
    is_testing: impl Fn(&str) -> bool,
) {
    let mut resolved = HashMap::new();
    for group in groups.iter_mut() {
        for node in &mut group.nodes {
            let testing = is_testing(&node.name);
            let delay = resolve_cached_delay(&node.name, node.delay, testing, cache);
            node.delay = delay;
            if delay.is_some_and(|d| d > 0) {
                resolved.insert(node.name.clone(), delay);
            } else {
                resolved.entry(node.name.clone()).or_insert(delay);
            }
        }
    }
    let mut cleared = HashMap::new();
    let mut changed = true;
    for _ in 0..groups.len() {
        if !changed {
            break;
        }
        changed = false;
        for group in groups.iter() {
            if group.now.is_empty() || is_testing(&group.name) {
                continue;
            }
            if matches!(cache.get(&group.name), Some(CachedDelay::Failed { .. })) {
                let now_delay = resolved.get(&group.now).copied().flatten();
                if let Some(d) = now_delay.filter(|&d| d > 0) {
                    cache.remove(&group.name);
                    resolved.insert(group.name.clone(), Some(d));
                    cleared.insert(group.name.clone(), d);
                    changed = true;
                }
            }
        }
    }
    if !cleared.is_empty() {
        for group in groups.iter_mut() {
            for node in &mut group.nodes {
                if let Some(&d) = cleared.get(&node.name) {
                    node.delay = Some(d);
                }
            }
        }
    }
}

pub(super) fn reconcile_provider_delays(
    providers: &mut [(String, Value)],
    cache: &mut HashMap<String, CachedDelay>,
    is_testing: impl Fn(&str) -> bool,
) {
    for (_, provider) in providers.iter_mut() {
        let Some(list) = provider["proxies"].as_array_mut() else {
            continue;
        };
        for node in list {
            let Some(name) = node["name"].as_str().map(str::to_owned) else {
                continue;
            };
            let server_delay = node["history"]
                .as_array()
                .and_then(|h| h.last())
                .and_then(|v| v["delay"].as_u64());
            let testing = is_testing(&name);
            let delay = resolve_cached_delay(&name, server_delay, testing, cache);
            if delay != server_delay {
                match delay {
                    Some(d) => {
                        if let Some(history) = node["history"].as_array_mut() {
                            history.push(serde_json::json!({ "delay": d }));
                        } else {
                            node["history"] = serde_json::json!([{ "delay": d }]);
                        }
                    }
                    None => {
                        node["history"] = serde_json::json!([]);
                    }
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct ProxyUi {
    query: String,
    collapsed: HashSet<String>,
    orders: HashMap<String, HashMap<String, usize>>,
    hovered: Option<String>,
    hover_motion: HashMap<(bool, String), (Instant, f32, bool)>,
    pointer: Option<Point<Pixels>>,
    pub(super) batches: HashMap<(bool, String), (Task<()>, HashSet<String>)>,
    pub(super) testing_groups: HashMap<String, (usize, usize)>,
    pub(super) testing_providers: HashMap<String, (usize, usize)>,
    pub(super) testing_nodes: HashMap<String, usize>,
    motion: HashMap<(bool, String), (Instant, f32, bool)>,
    reveal: Option<(String, Rc<Cell<Option<Bounds<Pixels>>>>)>,
}

impl ProxyUi {
    pub(super) fn is_node_testing(&self, name: &str) -> bool {
        self.testing_nodes.contains_key(name)
    }

    pub(super) fn mark_node_testing(&mut self, name: &str) {
        *self.testing_nodes.entry(name.to_owned()).or_insert(0) += 1;
    }

    pub(super) fn unmark_node_testing(&mut self, name: &str) {
        if let Some(count) = self.testing_nodes.get_mut(name) {
            if *count <= 1 {
                self.testing_nodes.remove(name);
            } else {
                *count -= 1;
            }
        }
    }
    fn set_hover(&mut self, provider: bool, name: &str, hovered: bool) {
        let key = (provider, name.to_owned());
        let current = self.hover_value(&key, None);
        if self.hover_motion.get(&key).is_some_and(|(_, _, t)| *t == hovered) {
            return;
        }
        self.hover_motion.insert(key, (Instant::now(), current, hovered));
    }

    fn hover_value(&self, key: &(bool, String), window: Option<&Window>) -> f32 {
        let Some((started, from, target)) = self.hover_motion.get(key) else {
            return 0.;
        };
        let end = if *target { 1. } else { 0. };
        let elapsed = started.elapsed().as_secs_f32();
        if elapsed >= 0.20 {
            return end;
        }
        if let Some(window) = window {
            window.request_animation_frame();
        }
        let u = (elapsed / 0.20).clamp(0., 1.);
        let ease = 1. - (1. - u) * (1. - u);
        (from + (end - from) * ease).clamp(0., 1.)
    }

    fn hover_level(&self, provider: bool, name: &str, window: &Window) -> f32 {
        self.hover_value(&(provider, name.to_owned()), Some(window))
    }

    pub(super) fn cancel_reveal(&mut self) {
        self.reveal = None;
    }

    pub(super) fn search_changed(&mut self, q: String) {
        if q != self.query {
            self.query = q;
            self.collapsed.clear();
            self.motion.clear();
            self.reveal = None;
        }
    }

    pub(super) fn reset_order(&mut self) {
        self.orders.clear();
    }

    fn fraction(
        &self,
        provider: bool,
        name: &str,
        open: bool,
        dot_count: usize,
        window: Option<&Window>,
    ) -> (f32, f32, f32, Option<f32>) {
        let end = if open { 1. } else { 0. };
        let Some((started, from, target)) = self.motion.get(&(provider, name.to_owned())) else {
            return (end, end, end, None);
        };
        if *target != open {
            return (end, end, end, None);
        }
        let elapsed = started.elapsed().as_secs_f32();
        let total = if open {
            0.27
        } else {
            0.06 + dot_count.min(30) as f32 * 0.012 + 0.35
        };
        if elapsed >= total {
            return (end, end, end, None);
        }
        if let Some(window) = window {
            window.request_animation_frame();
        }
        let h_t = super::scrolling::ease_ios((elapsed / 0.26).clamp(0., 1.));
        let height = end + (from - end) * (1. - h_t);
        let opacity = if open {
            let ot = super::scrolling::ease_standard(((elapsed - 0.04) / 0.22).clamp(0., 1.));
            from + (1. - from) * ot
        } else {
            let ot = super::scrolling::ease_standard((elapsed / 0.18).clamp(0., 1.));
            from * (1. - ot)
        };
        let chev_t = super::scrolling::ease_standard((elapsed / 0.20).clamp(0., 1.));
        let chev = end + (from - end) * (1. - chev_t);
        (height, opacity.clamp(0., 1.), chev, Some(elapsed))
    }
}

fn rank(delay: Option<u64>) -> u64 {
    match delay {
        Some(0) => u64::MAX - 1,
        Some(d) => d,
        None => u64::MAX,
    }
}

fn dot_motion(elapsed: Option<f32>, open: bool, i: usize) -> (f32, f32) {
    elapsed.map_or(
        if open { (0., 0.3) } else { (1., 1.) },
        |t| {
            if open {
                let op = (1. - t / 0.10).clamp(0., 1.);
                let sc = 1. - 0.7 * (t / 0.12).clamp(0., 1.);
                (op, sc)
            } else {
                let delay = 0.06 + i.min(30) as f32 * 0.012;
                let op = ((t - delay) / 0.20).clamp(0., 1.);
                let st = ((t - delay) / 0.34).clamp(0., 1.);
                let sc = 0.3 + 0.7 * super::scrolling::ease_spring_pop(st);
                (op, sc)
            }
        },
    )
}

fn chevron(progress: f32, p: crate::theme::Palette) -> Svg {
    svg()
        .path("chevron")
        .size(px(14.))
        .text_color(p.muted())
        .with_transformation(Transformation::rotate(radians(
            std::f32::consts::FRAC_PI_2 * progress,
        )))
}

fn format_latency(delay: Option<u64>) -> String {
    match delay {
        None => "未测".into(),
        Some(0) => "失败".into(),
        Some(d) => format!("{d}ms"),
    }
}

fn latency_badge_style(delay: Option<u64>, p: crate::theme::Palette) -> (Rgba, Rgba) {
    match delay {
        None => (p.fill(), p.muted()),
        Some(0) => (p.danger_soft(), p.danger()),
        Some(1..=299) => (p.success_soft(), p.success_ink()),
        Some(300..=799) => (p.warning_soft(), p.warning_ink()),
        Some(_) => (p.danger_soft(), p.danger()),
    }
}

fn latency_badge(
    spin_id: SharedString,
    delay: Option<u64>,
    testing: bool,
    palette: crate::theme::Palette,
    medium: bool,
) -> Div {
    let (bg, fg) = if testing {
        (palette.primary_soft(), palette.accent())
    } else {
        latency_badge_style(delay, palette)
    };
    div()
        .relative()
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded_full()
        .bg(bg)
        .text_xs()
        .when(medium, |el| el.font_weight(FontWeight::MEDIUM))
        .text_color(fg)
        .child(
            div()
                .when(testing, |el| el.opacity(0.))
                .child(format_latency(delay)),
        )
        .when(testing, |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(super::settings::loading_spinner(spin_id, px(12.), fg)),
            )
        })
}

fn dot_color(delay: Option<u64>, p: crate::theme::Palette) -> Option<Rgba> {
    match delay {
        None => None,
        Some(0) => Some(p.danger_fill()),
        Some(1..=299) => Some(p.success_dot()),
        Some(300..=799) => Some(p.warning_dot()),
        Some(_) => Some(p.danger_fill()),
    }
}

fn format_type(kind: &str) -> String {
    kind.to_lowercase()
        .replace("shadowsocks", "ss")
        .replace("hysteria", "hy")
        .replace("wireguard", "wg")
}

fn node_type_desc(node: &singboard_core::clash::Node, ipv6: bool) -> String {
    let mut parts = Vec::new();
    let t = format_type(&node.kind);
    if !t.is_empty() {
        parts.push(t);
    }
    if node.udp {
        parts.push(if node.xudp { "xudp" } else { "udp" }.into());
    }
    if ipv6 {
        parts.push("IPv6".into());
    }
    parts.join(" / ")
}

fn raw_node_type_desc(node: &Value, ipv6: bool) -> String {
    let mut parts = Vec::new();
    let t = format_type(node["type"].as_str().unwrap_or(""));
    if !t.is_empty() {
        parts.push(t);
    }
    if node["udp"].as_bool().unwrap_or(false) {
        parts.push(
            if node["xudp"].as_bool().unwrap_or(false) {
                "xudp"
            } else {
                "udp"
            }
            .into(),
        );
    }
    if ipv6 {
        parts.push("IPv6".into());
    }
    parts.join(" / ")
}

fn format_speed_compact(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B/s".into();
    }
    let v = bytes as f64;
    if v < 1024. {
        format!("{bytes} B/s")
    } else if v < 1048576. {
        format!("{:.1} KB/s", v / 1024.)
    } else if v < 1073741824. {
        format!("{:.1} MB/s", v / 1048576.)
    } else {
        format!("{:.1} GB/s", v / 1073741824.)
    }
}

fn format_expire(ts: i64) -> String {
    if ts <= 0 {
        return "无期限".into();
    }
    let secs = ts as u64;
    let days = secs / 86400;
    let mut y = 1970u64;
    let mut rem = days;
    loop {
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let dy = if leap { 366 } else { 365 };
        if rem < dy {
            break;
        }
        rem -= dy;
        y += 1;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let md = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut m = 1u64;
    for &d in &md {
        if rem < d {
            break;
        }
        rem -= d;
        m += 1;
    }
    format!("{y:04}-{m:02}-{:02}", rem + 1)
}

impl Workspace {
    pub(super) fn freeze_proxy_order(&mut self, name: &str) {
        if !self.sort || self.proxy_ui.orders.contains_key(name) {
            return;
        }
        if let Some(g) = self.groups.iter().find(|g| g.name == name) {
            let mut nodes = g.nodes.iter().collect::<Vec<_>>();
            nodes.sort_by_key(|n| rank(n.delay));
            self.proxy_ui.orders.insert(
                name.into(),
                nodes
                    .into_iter()
                    .enumerate()
                    .map(|(i, n)| (n.name.clone(), i))
                    .collect(),
            );
        }
    }

    pub(super) fn release_proxy_order(&mut self) {
        let groups = &self.groups;
        let state = &mut self.proxy_ui;
        state.orders.retain(|name, _| {
            state.hovered.as_ref() == Some(name)
                || state.testing_groups.contains_key(name)
                || groups
                    .iter()
                    .find(|g| &g.name == name)
                    .is_some_and(|g| g.nodes.iter().any(|n| state.testing_nodes.contains_key(&n.name)))
        });
    }

    fn toggle_proxy(
        &mut self,
        provider: bool,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = !provider && !self.proxy_ui.query.is_empty();
        let group = if provider {
            &mut self.expanded_providers
        } else if search {
            &mut self.proxy_ui.collapsed
        } else {
            &mut self.expanded
        };
        let inserted = if group.remove(&name) {
            false
        } else {
            group.insert(name.clone());
            true
        };
        let open = if search { !inserted } else { inserted };
        let (from, _, _, _) = self.proxy_ui.fraction(provider, &name, !open, 0, None);
        let now = Instant::now();
        self.proxy_ui
            .motion
            .retain(|_, (started, _, _)| now.duration_since(*started).as_secs_f32() < 1.2);
        self.proxy_ui
            .motion
            .insert((provider, name.clone()), (now, from, open));
        if !provider && !search {
            let mut saved: Vec<String> = self.expanded.iter().cloned().collect();
            saved.sort();
            singboard_core::runtime().spawn(async move {
                if let Ok(dir) = crate::service::data_dir() {
                    let _ = crate::settings::Settings::edit(&dir, |p| {
                        p.expanded_proxy_groups = saved;
                        Ok(())
                    });
                }
            });
            self.proxy_ui.reveal = None;
            if open {
                let target_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
                self.proxy_ui.reveal = Some((name.clone(), target_bounds.clone()));
                let popup = window.window_handle();
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(280))
                        .await;
                    let _ = popup.update(cx, |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.page == Page::Proxies
                                && !this.show_providers
                                && this.expanded.contains(&name)
                                && this
                                    .proxy_ui
                                    .reveal
                                    .as_ref()
                                    .is_some_and(|(g, b)| g == &name && Rc::ptr_eq(b, &target_bounds))
                            {
                                if let Some(bounds) = target_bounds.get() {
                                    this.scroll_bounds_nearest(bounds);
                                    cx.notify();
                                }
                                this.proxy_ui.reveal = None;
                            }
                        });
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }
    fn group_speed(&self, name: &str) -> (u64, u64) {
        let m = self.metrics();
        let entry = &m["chainSpeeds"][name];
        (
            entry[0].as_u64().unwrap_or(0),
            entry[1].as_u64().unwrap_or(0),
        )
    }

    pub(super) fn proxy_page(&self, window: &Window, cx: &Context<Self>) -> Div {
        let palette = crate::theme::Palette::get(cx);
        let translucent = true;
        let filter = self.filter.as_ref().expect("搜索框已初始化");
        let query = filter.read(cx).text.trim().to_lowercase();
        let width = f32::from(window.viewport_size().width) - 256.;
        let text_scale = crate::theme::effective_text_scale(cx);
        let min_col_w = 180. * text_scale.max(1.0);
        let cols = (((width - 40. + 8.) / (min_col_w + 8.)).floor() as usize).max(1);
        let tile_line_h = (18. * text_scale).ceil();
        let tile_title_h = tile_line_h * 2.;
        let tile_bottom_h = (16. * text_scale + 2.).ceil();
        let tile_h = 22. + 4. + tile_title_h + tile_bottom_h;
        let row_stride = tile_h + 8.;

        let has_providers = !self.providers.is_empty() || self.show_providers;
        let seg_count = if has_providers { 2 } else { 1 };
        let seg_active = usize::from(has_providers && self.show_providers);
        let tab_slider = self.segment_slider("proxies-tabs");
        tab_slider.prepare(seg_count);
        let tab_sel = crate::glass::nav_selection_style(palette, self.glass_tint, cx);
        let mut tabs = tab_slider
            .track_element(seg_active, true, tab_sel, palette)
            .child(
                div()
                    .id("proxy-tab-groups")
                    .relative()
                    .h(crate::theme::text_px(24.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .px(px(11.))
                    .rounded_full()
                    .child(tab_slider.slot_measure(0))
                    .child(super::settings::segment_label(
                        "代理组",
                        Some(self.groups.len()),
                        !self.show_providers,
                        tab_sel.ink,
                        palette,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.show_providers {
                            this.apply(Action::Providers, cx);
                        }
                    })),
            );
        if has_providers {
            tabs = tabs.child(
                div()
                    .id("proxy-tab-providers")
                    .relative()
                    .h(crate::theme::text_px(24.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .px(px(11.))
                    .rounded_full()
                    .child(tab_slider.slot_measure(1))
                    .child(super::settings::segment_label(
                        "代理提供商",
                        Some(self.providers.len()),
                        self.show_providers,
                        tab_sel.ink,
                        palette,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.show_providers {
                            this.apply(Action::Providers, cx);
                        }
                    })),
            );
        }

        let header = div()
            .w_full()
            .px(px(20.))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_3()
                    .items_center()
                    .child(
                        crate::glass::backdrop_heading("代理", palette, cx)
                            .text_size(crate::theme::text_px(26.))
                            .line_height(rems(32. / 16.))
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(tabs)
                    .when(self.show_providers, |el| {
                        let names: Vec<String> = self
                            .providers
                            .iter()
                            .filter(|(_, item)| {
                                !item["vehicleType"]
                                    .as_str()
                                    .unwrap_or("")
                                    .eq_ignore_ascii_case("inline")
                            })
                            .map(|(name, _)| name.clone())
                            .collect();
                        let update_state = self.provider_update_state(true);
                        let progress = update_state.all;
                        let spinning = progress.is_some();
                        let disabled = spinning
                            || !update_state.updating.is_empty()
                            || names.is_empty();
                        let label = match progress {
                            Some((done, total)) => format!("更新中 {done}/{total}"),
                            None => "全部更新".into(),
                        };
                        el.child(
                            super::settings::backdrop_action_pill(
                                "proxy-prov-update-all",
                                super::settings::refresh_icon(
                                    "proxy-prov-update-all-spin",
                                    px(13.),
                                    if spinning {
                                        palette.accent()
                                    } else {
                                        palette.ink().opacity(0.78)
                                    },
                                    spinning,
                                ),
                                label,
                                spinning,
                                disabled,
                                palette,
                            )
                            .aria_label(if spinning {
                                "正在更新全部代理提供商"
                            } else {
                                "更新全部代理提供商"
                            })
                            .when(!disabled, |d| {
                                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                    this.update_all_providers(true, names.clone(), cx);
                                }))
                            }),
                        )
                    }),
            )
            .when(!self.show_providers, |el| {
                el.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(192.)).flex_none().child(filter.clone()))
                        .child(
                            div()
                                .id("sort-delay")
                                .relative()
                                .overflow_hidden()
                                .flex_none()
                                .rounded_full()
                                .size(px(32.))
                                .border_1()
                                .border_color(if self.sort {
                                    palette.selection_border().opacity(0.6)
                                } else {
                                    palette.control_rim()
                                })
                                .cursor_pointer()
                                .child(crate::glass::control_layer(palette, px(999.), !self.sort))
                                .child(
                                    div()
                                        .relative()
                                        .size_full()
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(self.sort, |v| v.bg(palette.primary_soft()))
                                        .when(!self.sort, |v| v.hover(|s| s.bg(palette.fill_strong())))
                                        .child(
                                            svg().path("sort").size(px(16.)).text_color(if self.sort {
                                                palette.accent()
                                            } else {
                                                palette.ink()
                                            }),
                                        ),
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.apply(Action::Sort, cx)),
                                ),
                        ),
                )
            });

        if self.show_providers {
            let mut list = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(12.))
                .pt(px(2.))
                .pb_4();
            if self.providers.is_empty() {
                list = list.child(
                    div()
                        .py_10()
                        .flex()
                        .justify_center()
                        .child(
                            crate::glass::backdrop_text("暂无代理提供商", true, palette, cx)
                                .text_sm(),
                        ),
                );
            } else {
                for (pi, (name, item)) in self.providers.iter().enumerate() {
                    let open = self.expanded_providers.contains(name);
                    let proxies_arr = item["proxies"].as_array().cloned().unwrap_or_default();
                    let (fraction, grid_opacity, chev_prog, elapsed) =
                        self.proxy_ui.fraction(true, name, open, proxies_arr.len(), Some(window));
                    let tested = proxies_arr
                        .iter()
                        .filter(|n| {
                            n["history"]
                                .as_array()
                                .and_then(|h| h.last())
                                .and_then(|v| v["delay"].as_u64())
                                .is_some()
                        })
                        .count();
                    let updated =
                        super::format_rfc3339_relative(item["updatedAt"].as_str().unwrap_or(""));
                    let sub = &item["subscriptionInfo"];
                    let total_bytes = sub["Total"].as_u64().unwrap_or(0);
                    let expire = sub["Expire"].as_i64();
                    let usage = if total_bytes > 0 {
                        let used = sub["Download"].as_u64().unwrap_or(0)
                            + sub["Upload"].as_u64().unwrap_or(0);
                        let pct = (used as f64 / total_bytes as f64) * 100.;
                        Some(format!(
                            "{} / {} ({pct:.2}%)",
                            fmt_bytes(used),
                            fmt_bytes(total_bytes)
                        ))
                    } else {
                        None
                    };
                    let toggle_name = name.clone();
                    let provider_hover_name = name.clone();
                    let provider_move_name = name.clone();
                    let hover_t = self.proxy_ui.hover_level(true, &name, window);
                    let vehicle = item["vehicleType"].as_str().unwrap_or("");
                    let mut card = glass_card(palette, translucent, self.glass_tint)
                        .id(("provider-card", pi))
                        .top(px(-1.5 * hover_t))
                        .shadow(crate::glass::card_hover_shadows(palette.0, hover_t))
                        .border_color(crate::glass::card_hover_rim(palette, hover_t))
                        .on_hover(cx.listener(move |this, hovered, _, cx| {
                            this.proxy_ui.set_hover(true, &provider_hover_name, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                            let moved = this.proxy_ui.pointer.is_none_or(|p| {
                                (f32::from(p.x - event.position.x)).abs() >= 1.5
                                    || (f32::from(p.y - event.position.y)).abs() >= 1.5
                            });
                            if !moved {
                                return;
                            }
                            this.proxy_ui.pointer = Some(event.position);
                            if this
                                .proxy_ui
                                .hover_motion
                                .get(&(true, provider_move_name.clone()))
                                .is_some_and(|(_, _, active)| *active)
                            {
                                cx.notify();
                            }
                        }))
                        .child(crate::glass::hover_glow_layer(
                            self.proxy_ui.pointer,
                            hover_t,
                            palette.0,
                            px(17.),
                        ))
                        .w_full()
                        .overflow_hidden()
                        .flex()
                        .flex_col();
                    let title_left = div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(crate::emoji::text(name.clone())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(palette.muted())
                                .child(format!(
                                    "{} 个节点 ({tested} 已测试)",
                                    proxies_arr.len()
                                )),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(palette.muted())
                                .child(chevron(chev_prog, palette)),
                        );
                    let checking = self.proxy_ui.testing_providers.get(name).copied();
                    let hc_btn = if checking.is_some() {
                        let name = name.clone();
                        super::settings::speedtest_action_pill(
                            ("pp-hc", pi),
                            SharedString::from(format!("pp-hc-spin-{pi}")),
                            checking,
                            false,
                            false,
                            palette,
                        )
                        .aria_label("取消健康检查")
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.cancel_batch(true, &name, cx);
                        }))
                    } else {
                        let name = name.clone();
                        super::settings::speedtest_action_pill(
                            ("pp-hc", pi),
                            SharedString::from(format!("pp-hc-spin-{pi}")),
                            None,
                            false,
                            false,
                            palette,
                        )
                        .aria_label("健康检查")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.test_provider(name.clone(), cx);
                        }))
                    };
                    let mut actions = div().flex_none().flex().items_center().gap(px(6.)).child(hc_btn);
                    if !vehicle.eq_ignore_ascii_case("inline") {
                        let update_state = self.provider_update_state(true);
                        let updating = update_state.updating.contains(name);
                        let disabled = updating || update_state.all.is_some();
                        let update_name = name.clone();
                        actions = actions.child(
                            super::settings::card_action_pill(
                                ("pp-up", pi),
                                super::settings::refresh_icon(
                                    SharedString::from(format!("pp-up-spin-{name}")),
                                    px(13.),
                                    if updating {
                                        palette.accent()
                                    } else {
                                        palette.ink().opacity(0.78)
                                    },
                                    updating,
                                ),
                                if updating { "更新中" } else { "更新" },
                                updating,
                                disabled,
                                palette,
                            )
                            .aria_label(if updating { "正在更新" } else { "更新" })
                            .when(!disabled, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.update_provider(true, update_name.clone(), cx);
                                }))
                            }),
                        );
                    }
                    let mut head = div()
                        .id(("pp-toggle", pi))
                        .cursor_pointer()
                        .px_5()
                        .py_4()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.toggle_proxy(true, toggle_name.clone(), w, cx)
                        }))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(title_left)
                                .child(actions),
                        );
                    if let Some(exp) = expire.filter(|_| total_bytes > 0) {
                        head = head.child(
                            div()
                                .text_xs()
                                .text_color(palette.muted())
                                .child(format!("到期: {}", format_expire(exp))),
                        );
                    }
                    if let Some(u) = usage {
                        head =
                            head.child(div().text_xs().text_color(palette.muted()).child(u));
                    }
                    if !updated.is_empty() {
                        head = head.child(
                            div()
                                .text_xs()
                                .text_color(palette.muted())
                                .child(format!("更新于 {updated}")),
                        );
                    }
                    if fraction < 1. && !proxies_arr.is_empty() {
                        let dots_per_row = (((width - 82.).max(80.) + 6.) / 20.).floor().max(1.) as usize;
                        let dot_rows = proxies_arr.len().div_ceil(dots_per_row);
                        let dots_full_h = dot_rows as f32 * 20. - 2.;
                        let mut dots = div().flex_none().w_full().flex().flex_wrap().gap(px(6.)).pt(px(4.));
                        for (ni, node) in proxies_arr.iter().enumerate() {
                            let n_name = node["name"].as_str().unwrap_or("");
                            let delay = node["history"]
                                .as_array()
                                .and_then(|h| h.last())
                                .and_then(|v| v["delay"].as_u64());
                            let node_testing = self.proxy_ui.is_node_testing(n_name);
                            let fill = dot_color(delay, palette);
                            let (dot_op, dot_scale) = dot_motion(elapsed, open, ni);
                            dots = dots.child(
                                div()
                                    .size(px(14.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .size(px(14. * dot_scale.max(0.2)))
                                            .opacity(dot_op)
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when_some(fill, |d, c| d.bg(c))
                                            .when(fill.is_none(), |d| {
                                                d.border_1().border_color(if node_testing {
                                                    palette.accent()
                                                } else {
                                                    palette.line()
                                                })
                                            })
                                            .when(delay == Some(0), |d| {
                                                d.child(
                                                    svg()
                                                        .path("x-small")
                                                        .size(px(8. * dot_scale.max(0.2)))
                                                        .text_color(rgb(0xffffff)),
                                                )
                                            }),
                                    ),
                            );
                        }
                        let dots_box = div()
                            .w_full()
                            .when(fraction > 0., |el| {
                                el.h(px(dots_full_h * (1. - fraction))).overflow_hidden()
                            })
                            .child(dots);
                        head = head.child(dots_box);
                    }
                    card = card.child(head);
                    if fraction > 0. && !proxies_arr.is_empty() {
                        let total_rows = proxies_arr.len().div_ceil(cols);
                        let full_height = total_rows as f32 * row_stride + 8.;
                        let animating = fraction < 0.999;
                        let clip_height = full_height * fraction;
                        let shown_rows = if animating {
                            ((clip_height / row_stride).ceil() as usize + 1).min(total_rows)
                        } else {
                            total_rows
                        };
                        let mut grid = div()
                            .flex_none()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .px_5()
                            .pb_4();
                        for (row_idx, chunk) in proxies_arr.chunks(cols).take(shown_rows).enumerate() {
                            let mut row = div()
                                .w_full()
                                .h(px(tile_h))
                                .flex_none()
                                .grid()
                                .grid_cols(cols as u16)
                                .gap(px(8.));
                            for (col_idx, node) in chunk.iter().enumerate() {
                                let ni = row_idx * cols + col_idx;
                                let n_name = node["name"].as_str().unwrap_or("").to_owned();
                                let is_v6 = self.ipv6 && self.ipv6_nodes.contains(&n_name);
                                let n_desc = raw_node_type_desc(node, is_v6);
                                let delay = node["history"]
                                    .as_array()
                                    .and_then(|h| h.last())
                                    .and_then(|v| v["delay"].as_u64());
                                let testing = self.proxy_ui.is_node_testing(&n_name);
                                let test_name = n_name.clone();
                                let url = item["testUrl"]
                                    .as_str()
                                    .filter(|u| !u.trim().is_empty())
                                    .unwrap_or(&self.latency_test_url)
                                    .to_owned();
                                let badge = latency_badge(
                                    SharedString::from(format!("pp-delay-spin-{pi}-{ni}")),
                                    delay,
                                    testing,
                                    palette,
                                    true,
                                );
                                row = row.child(
                                    div()
                                        .id(SharedString::from(format!("pp-node-{pi}-{ni}")))
                                        .w_full()
                                        .min_w_0()
                                        .h(px(tile_h))
                                        .p(px(10.))
                                        .rounded(px(12.))
                                        .bg(palette.tile())
                                        .border_1()
                                        .border_color(if testing {
                                            palette.selection_border()
                                        } else {
                                            palette.control_rim()
                                        })
                                        .when(!testing, |el| {
                                            el.cursor_pointer()
                                                .hover(|s| s.bg(palette.fill_strong()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.test_node(
                                                        test_name.clone(),
                                                        url.clone(),
                                                        None,
                                                        cx,
                                                    );
                                                }))
                                        })
                                        .flex()
                                        .flex_col()
                                        .justify_between()
                                        .gap(px(4.))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .h(px(tile_title_h))
                                                .flex_none()
                                                .overflow_hidden()
                                                .text_sm()
                                                .line_height(px(tile_line_h))
                                                .child(crate::emoji::text(n_name)),
                                        )
                                        .child(
                                            div()
                                                .h(px(tile_bottom_h))
                                                .w_full()
                                                .flex_none()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_xs()
                                                        .text_color(palette.muted())
                                                        .truncate()
                                                        .child(n_desc),
                                                )
                                                .child(badge),
                                        ),
                                );
                            }
                            grid = grid.child(row);
                        }
                        card = card.child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .opacity(grid_opacity)
                                .when(animating, |el| el.h(px(clip_height)))
                                .child(grid),
                        );
                    }
                    list = list.child(card);
                }
            }
            return div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(header)
                .child(self.scroll_pane("proxy-providers", list, cx));
        }

        let mut list = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .pt(px(2.))
            .pb_4();
        let mut matched = false;
        for (gi, g) in self.groups.iter().enumerate() {
            let whole = query.is_empty() || g.name.to_lowercase().contains(&query);
            let mut nodes = g
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| whole || n.name.to_lowercase().contains(&query))
                .collect::<Vec<_>>();
            if nodes.is_empty() && !whole {
                continue;
            }
            matched = true;
            if self.sort {
                if let Some(order) = self.proxy_ui.orders.get(&g.name) {
                    nodes.sort_by_key(|(_, n)| order.get(&n.name).copied().unwrap_or(usize::MAX));
                } else {
                    nodes.sort_by_key(|(_, n)| rank(n.delay));
                }
            }
            let open = if query.is_empty() {
                self.expanded.contains(&g.name)
            } else {
                !self.proxy_ui.collapsed.contains(&g.name)
            };
            let (fraction, grid_opacity, chev_prog, elapsed) =
                self.proxy_ui.fraction(false, &g.name, open, nodes.len(), Some(window));
            let selectable = g.kind.eq_ignore_ascii_case("selector");
            let id = g.name.clone();
            let now_node = g.nodes.iter().find(|n| n.name == g.now);
            let now_delay = now_node.and_then(|n| n.delay);
            let show_now_badge = !g.now.is_empty()
                && (now_delay.is_some_and(|d| d > 0)
                    || !now_node.is_some_and(|n| n.kind.eq_ignore_ascii_case("direct")));
            let (dl_spd, ul_spd) = self.group_speed(&g.name);
            let has_speed = dl_spd > 0 || ul_spd > 0;

            let hover_name = g.name.clone();
            let move_name = g.name.clone();
            let hover_t = self.proxy_ui.hover_level(false, &g.name, window);
            let mut card = glass_card(palette, translucent, self.glass_tint)
                .id(("proxy-card", gi))
                .top(px(-1.5 * hover_t))
                .shadow(crate::glass::card_hover_shadows(palette.0, hover_t))
                .border_color(crate::glass::card_hover_rim(palette, hover_t))
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.proxy_ui.set_hover(false, &hover_name, *hovered);
                    if *hovered {
                        this.proxy_ui.hovered = Some(hover_name.clone());
                        this.freeze_proxy_order(&hover_name);
                    } else if this.proxy_ui.hovered.as_ref() == Some(&hover_name) {
                        this.proxy_ui.hovered = None;
                    }
                    this.release_proxy_order();
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    let moved = this.proxy_ui.pointer.is_none_or(|p| {
                        (f32::from(p.x - event.position.x)).abs() >= 1.5
                            || (f32::from(p.y - event.position.y)).abs() >= 1.5
                    });
                    if !moved {
                        return;
                    }
                    this.proxy_ui.pointer = Some(event.position);
                    if this.proxy_ui.hovered.as_ref() == Some(&move_name) {
                        cx.notify();
                    }
                }))
                .child(crate::glass::hover_glow_layer(
                    self.proxy_ui.pointer,
                    hover_t,
                    palette.0,
                    px(17.),
                ))
                .flex_none()
                .w_full()
                .overflow_hidden()
                .flex()
                .flex_col();

            let count_text = if !query.is_empty() {
                format!("{} ({}/{})", g.kind, nodes.len(), g.nodes.len())
            } else {
                format!("{} ({})", g.kind, g.nodes.len())
            };

            let mut current = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_sm()
                .text_color(palette.muted())
                .child(
                    svg()
                        .path("arrow-right")
                        .size(px(14.))
                        .flex_none()
                        .text_color(palette.muted()),
                )
                .child(div().min_w_0().truncate().child(crate::emoji::text(g.now.clone())));
            if show_now_badge {
                current = current.child(latency_badge(
                    SharedString::from(format!("now-delay-spin-{gi}")),
                    now_delay,
                    self.proxy_ui.is_node_testing(&g.now),
                    palette,
                    false,
                ));
            }
            if let Some((group, previous, _)) =
                self.undo.as_ref().filter(|(group, _, _)| group == &g.name)
            {
                let grp = group.clone();
                let prev = previous.clone();
                current = current.child(
                    div()
                        .id(("undo-node", gi))
                        .flex_none()
                        .cursor_pointer()
                        .px_2()
                        .py(px(1.))
                        .rounded_full()
                        .hover(|s| s.bg(palette.fill()))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent())
                        .child("撤销")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.apply(
                                Action::Run(Command::Select {
                                    group: grp.clone(),
                                    name: prev.clone(),
                                }),
                                cx,
                            );
                        })),
                );
            }

            let header_left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(crate::emoji::text(g.name.clone())),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(palette.muted())
                                        .child(format!(
                                            "{count_text}{}",
                                            if selectable { "" } else { " · 自动" }
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(palette.muted())
                                        .child(chevron(chev_prog, palette)),
                                ),
                        )
                        .child(current),
                );

            let group_test = g.name.clone();
            let group_progress = self.proxy_ui.testing_groups.get(&g.name).copied();
            let group_test_btn = if group_progress.is_some() {
                super::settings::speedtest_action_pill(
                    ("group-test", gi),
                    SharedString::from(format!("group-test-spin-{gi}")),
                    group_progress,
                    false,
                    false,
                    palette,
                )
                .aria_label("取消测速")
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.cancel_batch(false, &group_test, cx);
                }))
            } else {
                super::settings::speedtest_action_pill(
                    ("group-test", gi),
                    SharedString::from(format!("group-test-spin-{gi}")),
                    None,
                    false,
                    false,
                    palette,
                )
                .aria_label("延迟测试")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.test_group(group_test.clone(), cx);
                }))
            };
            let header_right = div()
                .flex_none()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(4.))
                .child(group_test_btn)
                .child(
                    div()
                        .min_w(crate::theme::text_px(80.))
                        .flex()
                        .flex_col()
                        .items_end()
                        .pr_1()
                        .text_xs()
                        .line_height(crate::theme::text_px(16.))
                        .whitespace_nowrap()
                        .text_color(palette.muted())
                        .when(!has_speed, |el| el.opacity(0.))
                        .child(format!("↓{}", format_speed_compact(dl_spd)))
                        .child(format!("↑{}", format_speed_compact(ul_spd))),
                );

            let mut card_head = div()
                .id(("expand", gi))
                .cursor_pointer()
                .px_5()
                .py_4()
                .flex()
                .flex_col()
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.toggle_proxy(false, id.clone(), w, cx)
                }))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap_3()
                        .child(header_left)
                        .child(header_right),
                );
            if fraction < 1. && !nodes.is_empty() {
                let dots_per_row = (((width - 82.).max(80.) + 6.) / 20.).floor().max(1.) as usize;
                let dot_rows = nodes.len().div_ceil(dots_per_row);
                let dots_full_h = dot_rows as f32 * 20. + 2.;
                let mut dots = div().flex_none().w_full().flex().gap(px(6.)).flex_wrap().pt(px(8.));
                for (pos, (ni, node)) in nodes.iter().enumerate() {
                    let (dot_op, dot_scale) = dot_motion(elapsed, open, pos);
                    let selected = node.name == g.now;
                    let fill = dot_color(node.delay, palette);
                    let failed = node.delay == Some(0);
                    let node_testing = self.proxy_ui.is_node_testing(&node.name);
                    let mut slot = div()
                        .id(SharedString::from(format!("dot-{gi}-{ni}")))
                        .size(px(14.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(14. * dot_scale.max(0.2)))
                                .opacity(dot_op)
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when_some(fill, |v, c| v.bg(c))
                                .when(fill.is_none(), |v| {
                                    v.border_1().border_color(if node_testing {
                                        palette.accent()
                                    } else {
                                        palette.line()
                                    })
                                })
                                .when(selected && failed, |v| {
                                    v.border_2().border_color(palette.ink())
                                })
                                .when(selected && !failed, |v| {
                                    v.child(div().size(px(6. * dot_scale.max(0.2))).rounded_full().bg(if fill.is_some() {
                                        rgb(0xffffff)
                                    } else {
                                        palette.muted()
                                    }))
                                })
                                .when(failed, |v| {
                                    v.child(svg().path("x-small").size(px(8. * dot_scale.max(0.2))).text_color(rgb(0xffffff)))
                                }),
                        );
                    if selectable && !selected {
                        let group = g.name.clone();
                        let name = node.name.clone();
                        slot = slot
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.run(
                                    Command::Select {
                                        group: group.clone(),
                                        name: name.clone(),
                                    },
                                    cx,
                                )
                            }));
                    }
                    dots = dots.child(slot);
                }
                let dots_box = div()
                    .w_full()
                    .when(fraction > 0., |el| {
                        el.h(px(dots_full_h * (1. - fraction))).overflow_hidden()
                    })
                    .child(dots);
                card_head = card_head.child(dots_box);
            }
            card = card.child(card_head);

            if fraction > 0. && !nodes.is_empty() {
                let total_rows = nodes.len().div_ceil(cols);
                let full_height = total_rows as f32 * row_stride + 12.;
                let animating = fraction < 0.999;
                let clip_height = full_height * fraction;
                let shown_rows = if animating {
                    ((clip_height / row_stride).ceil() as usize + 1).min(total_rows)
                } else {
                    total_rows
                };
                let mut grid = div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px_5()
                    .pb_4()
                    .pt_1();
                for chunk in nodes.chunks(cols).take(shown_rows) {
                    let mut row = div()
                        .w_full()
                        .h(px(tile_h))
                        .flex_none()
                        .grid()
                        .grid_cols(cols as u16)
                        .gap(px(8.));
                    for &(ni, node) in chunk {
                        let selected = node.name == g.now;
                        let testing = self.proxy_ui.is_node_testing(&node.name);
                        let name = node.name.clone();
                        let group = g.name.clone();
                        let is_v6 = self.ipv6 && self.ipv6_nodes.contains(&name);
                        let type_desc = node_type_desc(node, is_v6);
                        let show_lat = node.delay.is_some_and(|d| d > 0)
                            || !node.kind.eq_ignore_ascii_case("direct");
                        let reveal_cell = if selected {
                            self.proxy_ui
                                .reveal
                                .as_ref()
                                .filter(|(g_name, _)| g_name == &g.name)
                                .map(|(_, cell)| cell.clone())
                        } else {
                            None
                        };
                        let mut tile = div()
                            .id(SharedString::from(format!("node-{gi}-{ni}")))
                            .relative()
                            .when_some(reveal_cell, |el, cell| {
                                el.child(
                                    canvas(
                                        |_, _, _| (),
                                        move |bounds, _, _, _| {
                                            cell.set(Some(bounds));
                                        },
                                    )
                                    .absolute()
                                    .inset_0()
                                    .size_full(),
                                )
                            })
                            .w_full()
                            .min_w_0()
                            .h(px(tile_h))
                            .p(px(10.))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .gap(px(4.))
                            .rounded(px(12.))
                            .overflow_hidden()
                            .border_1()
                            .bg(if selected {
                                palette.primary_soft()
                            } else {
                                palette.tile()
                            })
                            .border_color(if selected || testing {
                                palette.selection_border()
                            } else {
                                palette.control_rim()
                            })
                            .when(!selected && selectable, |el| {
                                el.hover(|s| s.bg(palette.fill_strong()))
                            })
                            .text_color(if selected {
                                palette.accent()
                            } else {
                                palette.ink()
                            })
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .h(px(tile_title_h))
                                    .flex_none()
                                    .overflow_hidden()
                                    .text_sm()
                                    .line_height(px(tile_line_h))
                                    .font_weight(if selected {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .child(crate::emoji::text(name.clone())),
                            );
                        if selectable && !selected {
                            tile = tile
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run(
                                        Command::Select {
                                            group: group.clone(),
                                            name: name.clone(),
                                        },
                                        cx,
                                    )
                                }));
                        }
                        let mut bottom = div()
                            .h(px(tile_bottom_h))
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(if selected {
                                        palette.accent()
                                    } else {
                                        palette.muted()
                                    })
                                    .truncate()
                                    .child(type_desc),
                            );
                        if show_lat {
                            let test_name = node.name.clone();
                            let url = g.test_url.clone();
                            let group_for_test = g.name.clone();
                            bottom = bottom.child(
                                latency_badge(
                                    SharedString::from(format!("delay-spin-{gi}-{ni}")),
                                    node.delay,
                                    testing,
                                    palette,
                                    true,
                                )
                                .id(SharedString::from(format!("delay-{gi}-{ni}")))
                                .when(!testing, |el| {
                                    el.cursor_pointer().on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.test_node(
                                                test_name.clone(),
                                                url.clone(),
                                                Some(group_for_test.clone()),
                                                cx,
                                            );
                                        },
                                    ))
                                }),
                            );
                        }
                        row = row.child(tile.child(bottom));
                    }
                    grid = grid.child(row);
                }
                card = card.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .opacity(grid_opacity)
                        .when(animating, |el| el.h(px(clip_height)))
                        .child(grid),
                );
            }
            list = list.child(card);
        }
        if !matched && self.load_error.is_empty() {
            list = list.child(
                div()
                    .py_12()
                    .flex()
                    .justify_center()
                    .child(
                        crate::glass::backdrop_text(
                            if self.busy {
                                "正在读取代理组…"
                            } else if query.is_empty() {
                                "当前配置里没有代理组"
                            } else {
                                "没有找到匹配的节点或代理组"
                            },
                            true,
                            palette,
                            cx,
                        )
                        .text_sm(),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(header)
            .when(!self.load_error.is_empty(), |v| {
                v.child(
                    div()
                        .px(px(20.))
                        .flex_none()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            crate::glass::backdrop_pill(
                                self.load_error.clone(),
                                true,
                                palette,
                                cx,
                            )
                            .text_xs(),
                        )
                        .child(self.button("retry", "刷新", Action::Refresh, cx)),
                )
            })
            .child(self.scroll_pane("proxy-groups", list, cx))
    }
}

pub(super) fn linked_proxy_names(
    groups: &[singboard_core::clash::Group],
    name: &str,
) -> Vec<String> {
    let mut visited = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    let mut result = Vec::new();
    if visited.insert(name.to_owned()) {
        queue.push_back(name.to_owned());
        result.push(name.to_owned());
    }
    let mut cur = name.to_owned();
    while let Some(g) = groups.iter().find(|g| g.name == cur) {
        if g.now.is_empty() || !visited.insert(g.now.clone()) {
            break;
        }
        queue.push_back(g.now.clone());
        result.push(g.now.clone());
        cur = g.now.clone();
    }
    while let Some(target) = queue.pop_front() {
        for g in groups {
            if g.now == target && visited.insert(g.name.clone()) {
                queue.push_back(g.name.clone());
                result.push(g.name.clone());
            }
        }
    }
    result
}

pub(super) fn changed_group_selections(
    prev: &[singboard_core::clash::Group],
    next: &[singboard_core::clash::Group],
) -> Vec<(String, String)> {
    let previous: HashMap<&str, &str> = prev
        .iter()
        .map(|g| (g.name.as_str(), g.now.as_str()))
        .collect();
    next.iter()
        .filter_map(|g| {
            let old = previous.get(g.name.as_str())?;
            (*old != g.now.as_str() && !g.now.is_empty()).then(|| (g.name.clone(), g.now.clone()))
        })
        .collect()
}

pub(super) fn ancestor_group_names(
    groups: &[singboard_core::clash::Group],
    group_name: &str,
) -> Vec<String> {
    let mut visited = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    let mut result = Vec::new();
    if visited.insert(group_name.to_owned()) {
        queue.push_back(group_name.to_owned());
        result.push(group_name.to_owned());
    }
    while let Some(target) = queue.pop_front() {
        for g in groups {
            if g.now == target && visited.insert(g.name.clone()) {
                queue.push_back(g.name.clone());
                result.push(g.name.clone());
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{
        CachedDelay, ancestor_group_names, changed_group_selections, linked_proxy_names,
        reconcile_group_delays, reconcile_provider_delays,
    };
    use singboard_core::clash::Group;
    use std::collections::HashMap;

    fn group(name: &str, now: &str) -> Group {
        Group {
            name: name.into(),
            kind: "Selector".into(),
            now: now.into(),
            nodes: Vec::new(),
            test_url: String::new(),
        }
    }

    #[test]
    fn linked_proxy_names_propagates_up_and_down_nested_groups() {
        let groups = vec![
            group("Global", "Proxy"),
            group("Proxy", "Premium-JP"),
            group("Premium-JP", "TYO(Softbank)"),
            group("Backup", "TYO(Softbank)"),
            group("Other", "HK"),
        ];
        let from_leaf = linked_proxy_names(&groups, "TYO(Softbank)");
        assert!(from_leaf.contains(&"TYO(Softbank)".to_owned()));
        assert!(from_leaf.contains(&"Premium-JP".to_owned()));
        assert!(from_leaf.contains(&"Proxy".to_owned()));
        assert!(from_leaf.contains(&"Global".to_owned()));
        assert!(from_leaf.contains(&"Backup".to_owned()));
        assert!(!from_leaf.contains(&"Other".to_owned()));

        let from_mid = linked_proxy_names(&groups, "Premium-JP");
        assert!(from_mid.contains(&"TYO(Softbank)".to_owned()));
        assert!(from_mid.contains(&"Proxy".to_owned()));
        assert!(from_mid.contains(&"Global".to_owned()));
        assert!(from_mid.contains(&"Backup".to_owned()));

        assert_eq!(
            linked_proxy_names(&groups, "TYO(IX-Softbank)"),
            vec!["TYO(IX-Softbank)".to_owned()]
        );
    }

    #[test]
    fn linked_and_ancestor_names_handle_cycles() {
        let groups = vec![group("A", "B"), group("B", "A")];
        let linked = linked_proxy_names(&groups, "A");
        assert_eq!(linked.len(), 2);
        let ancestors = ancestor_group_names(&groups, "A");
        assert_eq!(ancestors.len(), 2);
    }

    #[test]
    fn reconcile_preserves_failed_delays_across_reloads_until_new_success() {
        let mut cache = HashMap::from([
            ("Dead".into(), CachedDelay::Failed { server_delay: None }),
            ("Stale".into(), CachedDelay::Failed { server_delay: Some(85) }),
            ("Recovered".into(), CachedDelay::Failed { server_delay: Some(85) }),
            ("Testing".into(), CachedDelay::Testing { server_delay: Some(40) }),
        ]);
        let mut groups = vec![Group {
            name: "Proxy".into(),
            kind: "Selector".into(),
            now: "Dead".into(),
            test_url: String::new(),
            nodes: vec![
                singboard_core::clash::Node {
                    name: "Dead".into(),
                    kind: "Trojan".into(),
                    delay: None,
                    udp: false,
                    xudp: false,
                },
                singboard_core::clash::Node {
                    name: "Stale".into(),
                    kind: "Trojan".into(),
                    delay: Some(85),
                    udp: false,
                    xudp: false,
                },
                singboard_core::clash::Node {
                    name: "Recovered".into(),
                    kind: "Trojan".into(),
                    delay: Some(64),
                    udp: false,
                    xudp: false,
                },
                singboard_core::clash::Node {
                    name: "Testing".into(),
                    kind: "Trojan".into(),
                    delay: Some(40),
                    udp: false,
                    xudp: false,
                },
            ],
        }];
        reconcile_group_delays(&mut groups, &mut cache, |n| n == "Testing");
        assert_eq!(groups[0].nodes[0].delay, Some(0));
        assert_eq!(groups[0].nodes[1].delay, Some(0));
        assert_eq!(groups[0].nodes[2].delay, Some(64));
        assert_eq!(groups[0].nodes[3].delay, None);
        assert!(cache.contains_key("Dead"));
        assert!(cache.contains_key("Stale"));
        assert!(!cache.contains_key("Recovered"));

        let mut providers = vec![(
            "Sub".into(),
            serde_json::json!({
                "proxies": [
                    { "name": "Dead", "history": [] },
                    { "name": "Stale", "history": [{ "delay": 85 }] }
                ]
            }),
        )];
        reconcile_provider_delays(&mut providers, &mut cache, |_| false);
        assert_eq!(providers[0].1["proxies"][0]["history"][0]["delay"], 0);
        assert_eq!(
            providers[0].1["proxies"][1]["history"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["delay"],
            0
        );
    }

    #[test]
    fn reconcile_clears_group_failure_when_selected_node_recovers() {
        let mut cache = HashMap::from([
            ("Auto".into(), CachedDelay::Failed { server_delay: None }),
            ("Global".into(), CachedDelay::Failed { server_delay: None }),
        ]);
        let mut groups = vec![
            Group {
                name: "Global".into(),
                kind: "Selector".into(),
                now: "Auto".into(),
                test_url: String::new(),
                nodes: vec![singboard_core::clash::Node {
                    name: "Auto".into(),
                    kind: "URLTest".into(),
                    delay: None,
                    udp: false,
                    xudp: false,
                }],
            },
            Group {
                name: "Auto".into(),
                kind: "URLTest".into(),
                now: "SG-1".into(),
                test_url: String::new(),
                nodes: vec![singboard_core::clash::Node {
                    name: "SG-1".into(),
                    kind: "Trojan".into(),
                    delay: Some(45),
                    udp: false,
                    xudp: false,
                }],
            },
        ];
        reconcile_group_delays(&mut groups, &mut cache, |_| false);
        assert_eq!(groups[0].nodes[0].delay, Some(45));
        assert!(!cache.contains_key("Auto"));
        assert!(!cache.contains_key("Global"));
    }

    #[test]
    fn changed_group_selections_detects_auto_group_switches() {
        let prev = vec![
            group("Auto", "HK-1"),
            group("Fallback", "JP-1"),
            group("Proxy", "Auto"),
        ];
        let next = vec![
            group("Auto", "SG-1"),
            group("Fallback", "JP-1"),
            group("Proxy", "Auto"),
            group("NewGroup", "US-1"),
        ];
        assert_eq!(
            changed_group_selections(&prev, &next),
            vec![("Auto".to_owned(), "SG-1".to_owned())]
        );
    }
}
