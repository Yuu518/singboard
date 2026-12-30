use super::*;
use gpui_component::scroll::ScrollableElement;
use singboard_core::commands::rule_lookup::{self, is_destination, parse_condition_items, split_payload_terms, split_raw_values};
use singboard_core::commands::srs::{ProviderMatch, RuleEntry, srs_list_provider};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

#[derive(Default)]
pub(super) struct RuleBrowser {
    pub(super) matched: HashMap<String, ProviderMatch>,
    decisions: Vec<Option<bool>>,
    references: Vec<Vec<String>>,
    relations: Vec<HashMap<String, bool>>,
    pub(super) toggling: HashSet<String>,
    pub(super) searching: bool,
    pub(super) pre_expanded: bool,
    criteria: Option<(String, Vec<String>, bool, u64)>,
    read_revision: u64,
    status: String,
    search_task: Option<Task<()>>,
    pub(super) detail: Option<RuleDetail>,
    pub(super) inspect: Option<RuleInspect>,
}

pub(super) struct RuleDetail {
    tag: String,
    pub(super) search: Entity<crate::search::Search>,
    entries: Vec<RuleEntry>,
    type_counts: Vec<(String, usize)>,
    active_type: Option<String>,
    shown: Vec<usize>,
    query: String,
    status: String,
    match_status: String,
    source_fallback: bool,
    source: Option<String>,
    pub(super) scroll: UniformListScrollHandle,
    task: Option<Task<()>>,
}

pub(super) struct RuleInspect {
    pub(super) index: usize,
    pub(super) rule: Value,
    pub(super) scroll: ScrollHandle,
}

const SOURCE_NOTICE: &str = "当前按源配置查询，未重启的修改可能与运行中的规则不同";

struct RulePaths {
    dir: String,
    config: String,
    core: String,
    source_fallback: bool,
}

fn service_rule_paths(snapshot: crate::service::Snapshot) -> Result<RulePaths, String> {
    let source_fallback = std::fs::File::open(&snapshot.config).is_err();
    let config = if source_fallback {
        let source = if snapshot.config_pending {
            singboard_core::service_api::running_config(&snapshot.source_config)
                .ok_or("无法确认待切换前的运行配置")?
        } else {
            snapshot.source_config
        };
        std::fs::File::open(&source)
            .map_err(|e| format!("无法读取服务配置及源配置：{e}"))?;
        source
    } else {
        snapshot.config
    };
    Ok(RulePaths {
        dir: snapshot.working_dir,
        config: config.to_string_lossy().into_owned(),
        core: snapshot.source_core.to_string_lossy().into_owned(),
        source_fallback,
    })
}

fn rule_paths() -> Result<RulePaths, String> {
    if let Some(snapshot) = crate::service::snapshot()? {
        return service_rule_paths(snapshot);
    }
    let prefs = crate::maintenance::preferences()?;
    Ok(RulePaths {
        dir: prefs.working_dir,
        config: prefs.config_path,
        core: prefs.singbox_path,
        source_fallback: false,
    })
}

pub(super) fn lookup_query(q: &str) -> bool {
    let (host, prefix) = q.split_once('/').map_or((q, None), |(h, p)| (h, Some(p)));
    if let Ok(addr) = host.parse::<IpAddr>() {
        return prefix.is_none_or(|p| {
            p.parse::<u8>()
                .is_ok_and(|n| n <= if addr.is_ipv4() { 32 } else { 128 })
        });
    }
    let name = q.trim_end_matches('.');
    name.rsplit_once('.').is_some_and(|(_, t)| {
        t.len() >= 2 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) && name.split('.').all(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClausePart {
    Op(&'static str),
    RuleSets {
        negated: bool,
        sets: Vec<(String, String)>,
    },
    Item {
        negated: bool,
        label: Option<&'static str>,
        values: Vec<String>,
        mono: bool,
    },
    Final,
    AllTraffic,
}

#[derive(Clone)]
enum RuleAction {
    Route {
        outbound: String,
        final_node: Option<String>,
        direct: bool,
        reject_final: bool,
    },
    Reject(&'static str),
    Stop(&'static str),
    Pass(&'static str),
}

impl RuleAction {
    fn is_preprocessing(&self) -> bool {
        matches!(self, Self::Pass(_) | Self::Stop(_))
    }

    fn summary_label(&self) -> String {
        match self {
            Self::Route { outbound, .. } => outbound.clone(),
            Self::Reject(l) | Self::Stop(l) | Self::Pass(l) => (*l).to_owned(),
        }
    }
}

struct RuleTrace {
    query: String,
    winner: Option<usize>,
    passed: HashSet<usize>,
    shadowed: HashSet<usize>,
    pending: bool,
}

impl RuleBrowser {
    pub(super) fn begin_read(&mut self) -> u64 {
        self.read_revision = self.read_revision.wrapping_add(1);
        self.read_revision
    }

    pub(super) fn current_read(&self, revision: u64) -> bool {
        self.read_revision == revision
    }

    fn replace_rules(&mut self, current: &mut Vec<Value>, mut next: Vec<Value>) -> bool {
        if !self.toggling.is_empty() {
            let pending: HashMap<String, bool> = current
                .iter()
                .filter_map(|r| {
                    let u = rule_uuid(r)?;
                    self.toggling
                        .contains(u)
                        .then(|| (u.to_owned(), is_rule_disabled(r)))
                })
                .collect();
            for r in &mut next {
                if let Some(u) = rule_uuid(r)
                    && let Some(&disabled) = pending.get(u)
                {
                    r["disabled"] = Value::Bool(disabled);
                }
            }
        }
        if *current == next {
            return false;
        }
        *current = next;
        true
    }

    fn sync_inspect(&mut self, current: &[Value]) -> Option<RuleInspect> {
        if let Some(inspect) = &mut self.inspect {
            let index = match rule_uuid(&inspect.rule) {
                Some(u) => current.iter().position(|r| rule_uuid(r) == Some(u)),
                None => Some(inspect.index),
            };
            if let Some(i) = index && let Some(rule) = current.get(i) {
                inspect.index = i;
                inspect.rule = rule.clone();
            } else {
                return self.inspect.take();
            }
        }
        None
    }

    fn update_search(
        &mut self,
        current: &mut Vec<Value>,
        next: Option<Vec<Value>>,
        criteria: (String, Vec<String>, bool, u64),
    ) -> (bool, bool) {
        let changed = next.is_some_and(|next| self.replace_rules(current, next));
        if !changed && self.criteria.as_ref() == Some(&criteria) {
            return (false, false);
        }
        self.search_task = None;
        self.status.clear();
        self.matched.clear();
        self.decisions.clear();
        self.references.clear();
        self.relations.clear();
        let (query, _, providers, _) = &criteria;
        self.searching = !query.is_empty() && (*providers || lookup_query(query));
        self.criteria = Some(criteria);
        if self.searching {
            self.status = "正在查找命中的规则提供商…".into();
        }
        (changed, self.searching)
    }

    fn rule_tags(&self, idx: usize, payload: &str) -> Vec<String> {
        self.references.get(idx).cloned().unwrap_or_else(|| rule_lookup::rule_set_tags(payload, None))
    }

    fn matches_query(&self, idx: usize, r: &Value, query: &str) -> bool {
        if ["payload", "type", "proxy", "condition", "route", "chain"]
            .iter()
            .any(|key| !r[key].is_null() && r[key].to_string().to_lowercase().contains(query))
        {
            return true;
        }
        self.decisions.get(idx) == Some(&Some(true))
            || self.references.get(idx).is_some_and(|tags| {
                tags.iter().any(|tag| self.matched.get(tag).is_some_and(|hit| hit.matched))
            })
    }

    fn trace(&self, rules: &[Value], query: &str) -> RuleTrace {
        let mut winner = None;
        let mut passed = HashSet::new();
        let mut shadowed = HashSet::new();
        for (i, r) in rules.iter().enumerate() {
            if is_rule_disabled(r) {
                continue;
            }
            match self.decisions.get(i) {
                Some(Some(true)) => {}
                Some(Some(false)) => continue,
                _ if winner.is_none() && !matches!(parse_rule_action(r), RuleAction::Pass(_)) => break,
                _ => continue,
            }
            let action = parse_rule_action(r);
            if matches!(action, RuleAction::Pass(_)) {
                if winner.is_none() {
                    passed.insert(i);
                }
            } else if winner.is_none() {
                winner = Some(i);
            } else {
                shadowed.insert(i);
            }
        }
        RuleTrace {
            query: query.to_owned(),
            winner,
            passed,
            shadowed,
            pending: self.searching,
        }
    }
}

fn field_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "domain" => "域名",
        "domain_suffix" => "域名后缀",
        "domain_keyword" => "域名关键词",
        "domain_regex" => "域名正则",
        "ip_cidr" => "IP 段",
        "source_ip_cidr" => "来源 IP 段",
        "default_interface_address" => "默认网卡地址",
        "port" => "端口",
        "source_port" => "来源端口",
        "port_range" => "端口范围",
        "source_port_range" => "来源端口范围",
        "protocol" => "协议",
        "network" => "网络",
        "process_name" => "进程",
        "process_path" => "进程路径",
        "package_name" => "应用",
        "inbound" => "入站",
        "clash_mode" => "模式",
        "network_type" => "网络类型",
        "wifi_ssid" => "Wi-Fi",
        "wifi_bssid" => "Wi-Fi BSSID",
        "query_type" => "DNS 查询类型",
        "process_path_regex" => "进程路径正则",
        "package_name_regex" => "应用正则",
        "network_is_expensive" => "计费网络",
        "network_is_constrained" => "受限网络",
        "user" => "用户",
        _ => return None,
    })
}

fn rule_type_order(rule_type: &str) -> u8 {
    match rule_type {
        "domain_suffix" => 0,
        "domain" => 1,
        "domain_keyword" => 2,
        "domain_regex" => 3,
        "ip_cidr" => 4,
        "source_ip_cidr" => 5,
        _ => 6,
    }
}

fn rule_type_badge_colors(rule_type: &str, p: crate::theme::Palette) -> (Rgba, Rgba) {
    match rule_type {
        "domain_suffix" => (p.primary_soft(), p.accent()),
        "domain" => (p.success_soft(), p.success_ink()),
        "domain_keyword" => (p.warning_soft(), p.warning_ink()),
        "domain_regex" => (p.tcp_soft(), p.tcp()),
        "ip_cidr" | "source_ip_cidr" => (p.udp_soft(), p.udp()),
        _ => (p.fill(), p.muted()),
    }
}

fn sort_rule_entries(entries: &mut [RuleEntry]) {
    entries.sort_by(|a, b| {
        rule_type_order(&a.rule_type)
            .cmp(&rule_type_order(&b.rule_type))
            .then_with(|| a.rule_type.cmp(&b.rule_type))
            .then_with(|| {
                if matches!(a.rule_type.as_str(), "ip_cidr" | "source_ip_cidr") {
                    std::cmp::Ordering::Equal
                } else {
                    a.value
                        .to_ascii_lowercase()
                        .cmp(&b.value.to_ascii_lowercase())
                        .then_with(|| a.value.cmp(&b.value))
                }
            })
    });
}

fn collect_type_counts(entries: &[RuleEntry]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for entry in entries {
        if let Some(last) = counts.last_mut().filter(|(t, _)| t == &entry.rule_type) {
            last.1 += 1;
        } else {
            counts.push((entry.rule_type.clone(), 1));
        }
    }
    counts
}

fn rebuild_rule_detail_shown(d: &mut RuleDetail) {
    let q = &d.query;
    d.shown = d
        .entries
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            if let Some(active) = &d.active_type
                && &r.rule_type != active
            {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            r.value.to_lowercase().contains(q)
                || r.rule_type.to_lowercase().contains(q)
                || field_label(&r.rule_type).is_some_and(|label| label.to_lowercase().contains(q))
                || (r.rule_type == "domain_suffix"
                    && q.ends_with(&format!(".{}", r.value.trim_start_matches('.'))))
        })
        .map(|(i, _)| i)
        .collect();
}

fn is_mono_field(key: &str) -> bool {
    matches!(
        key,
        "ip_cidr"
            | "source_ip_cidr"
            | "default_interface_address"
            | "port"
            | "source_port"
            | "port_range"
            | "source_port_range"
            | "domain"
            | "domain_suffix"
            | "domain_regex"
            | "process_path"
    )
}

fn is_upper_field(key: &str) -> bool {
    matches!(key, "protocol" | "network")
}

fn item_to_clause(key: &str, raw: &str, negated: bool) -> ClausePart {
    let list = split_raw_values(key, raw);
    if key == "rule_set" {
        let sets = list
            .into_iter()
            .map(|full| {
                let short = full.rsplit('/').next().unwrap_or(full).to_owned();
                (short, full.to_owned())
            })
            .collect();
        return ClausePart::RuleSets { negated, sets };
    }
    if key == "ip_is_private" {
        return ClausePart::Item {
            negated,
            label: None,
            values: vec![if raw == "true" { "私有 IP" } else { "非私有 IP" }.into()],
            mono: false,
        };
    }
    if key == "ip_version" {
        return ClausePart::Item {
            negated,
            label: None,
            values: vec![format!("IPv{raw}")],
            mono: false,
        };
    }
    let Some(label) = field_label(key) else {
        return ClausePart::Item {
            negated,
            label: None,
            values: vec![format!("{key}={raw}")],
            mono: true,
        };
    };
    let values = list
        .into_iter()
        .map(|val| {
            if is_upper_field(key) {
                val.to_uppercase()
            } else {
                val.to_owned()
            }
        })
        .collect();
    ClausePart::Item {
        negated,
        label: Some(label),
        values,
        mono: is_mono_field(key),
    }
}

fn term_to_clauses(term: &str, relations: Option<&HashMap<String, bool>>) -> Vec<ClausePart> {
    let mut body = term.trim();
    let mut negated = false;
    if let Some(inner) = body.strip_prefix("!(").and_then(|s| s.strip_suffix(')')) {
        negated = true;
        body = inner;
    } else if let Some(inner) = body.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        body = inner;
    }
    let items = parse_condition_items(body);
    if items.is_empty() || split_payload_terms(body).len() > 1 {
        return vec![ClausePart::Item {
            negated,
            label: None,
            values: vec![body.to_owned()],
            mono: true,
        }];
    }
    let mut out = Vec::new();
    let grouped = negated && items.len() > 1;
    if grouped {
        out.push(ClausePart::Op("非（"));
    }
    let (destinations, others): (Vec<_>, Vec<_>) = items.into_iter().partition(|(key, value)| {
        is_destination(key) || (key == "rule_set" && relations.and_then(|r| r.get(value)) == Some(&true))
    });
    let wrap = destinations.len() > 1 && (!grouped || !others.is_empty());
    let has_destination = !destinations.is_empty();
    if wrap {
        out.push(ClausePart::Op("（"));
    }
    for (i, (k, v)) in destinations.into_iter().enumerate() {
        if i > 0 {
            out.push(ClausePart::Op("或"));
        }
        out.push(item_to_clause(&k, &v, negated && !grouped));
    }
    if wrap {
        out.push(ClausePart::Op("）"));
    }
    for (i, (k, v)) in others.into_iter().enumerate() {
        if has_destination || i > 0 {
            let mixed = has_destination && k == "rule_set" && relations.and_then(|r| r.get(&v)).is_none();
            out.push(ClausePart::Op(if mixed { "关联" } else { "且" }));
        }
        out.push(item_to_clause(&k, &v, negated && !grouped));
    }
    if grouped {
        out.push(ClausePart::Op("）"));
    }
    out
}

fn parse_condition_clauses(rule: &Value, relations: Option<&HashMap<String, bool>>) -> Vec<ClausePart> {
    if rule["condition"].as_str() == Some("最终回退") {
        return vec![ClausePart::Final];
    }
    let payload = rule["payload"].as_str().unwrap_or("").trim();
    if payload.is_empty() {
        return vec![ClausePart::AllTraffic];
    }
    let mut parts = Vec::new();
    for (op, term) in split_payload_terms(payload) {
        if let Some(op_str) = op {
            parts.push(ClausePart::Op(op_str));
        }
        parts.extend(term_to_clauses(term, relations));
    }
    parts
}

fn is_direct_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    lower == "direct"
        || lower.contains("direct")
        || label.contains("直连")
}

fn parse_rule_action(rule: &Value) -> RuleAction {
    let proxy = rule["proxy"].as_str().unwrap_or("");
    if proxy == "reject" {
        return RuleAction::Reject("拒绝");
    }
    if proxy == "reject(drop)" {
        return RuleAction::Reject("丢弃");
    }
    if proxy.starts_with("reject") {
        return RuleAction::Reject("拒绝");
    }
    if proxy == "hijack-dns" {
        return RuleAction::Stop("劫持 DNS");
    }
    if proxy.starts_with("sniff") {
        return RuleAction::Pass("嗅探");
    }
    if proxy == "resolve(match_only)" {
        return RuleAction::Pass("解析 · 仅匹配");
    }
    if proxy.starts_with("resolve") {
        return RuleAction::Pass("解析");
    }
    if proxy.starts_with("route-options") {
        return RuleAction::Pass("路由选项");
    }
    let outbound = proxy
        .strip_prefix("route(")
        .and_then(|s| s.strip_suffix(')'))
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .unwrap_or(proxy)
        .to_owned();
    let chain: Vec<&str> = rule["chain"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let final_node = if chain.len() > 1 {
        chain.last().map(|s| (*s).to_owned())
    } else {
        None
    };
    let reject_final = final_node
        .as_deref()
        .is_some_and(|n| n.to_ascii_lowercase().contains("reject"));
    let direct = !reject_final
        && (final_node.as_deref().is_some_and(is_direct_label)
            || (final_node.is_none() && is_direct_label(&outbound)));
    RuleAction::Route {
        outbound,
        final_node,
        direct,
        reject_final,
    }
}

fn vehicle_label(vehicle: &str) -> String {
    match vehicle.to_lowercase().as_str() {
        "remote" | "http" => "远程".into(),
        "local" | "file" => "本地".into(),
        "inline" => "内联".into(),
        other => other.to_owned(),
    }
}

fn format_label(behavior: &str) -> String {
    match behavior.to_lowercase().as_str() {
        "binary" => "二进制".into(),
        "source" => "源文件".into(),
        other => other.to_owned(),
    }
}

fn provider_name_parts(name: &str) -> (&str, &str) {
    match name.rfind('/') {
        Some(idx) => (&name[..=idx], &name[idx + 1..]),
        None => ("", name),
    }
}

fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn format_compact_count(n: u64) -> String {
    if n >= 10_000 {
        let s = format!("{:.1}", n as f64 / 1000.0);
        format!("{}k", s.strip_suffix(".0").unwrap_or(&s))
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn render_action_capsule(action: &RuleAction, p: crate::theme::Palette) -> AnyElement {
    match action {
        RuleAction::Route {
            outbound,
            final_node,
            direct,
            reject_final,
        } => {
            let (bg, fg) = if *reject_final {
                (p.danger_soft(), p.danger())
            } else if *direct {
                (p.success_soft(), p.success_ink())
            } else {
                (p.primary_soft(), p.accent())
            };
            div()
                .flex_none()
                .max_w(px(320.))
                .h(crate::theme::text_px(24.))
                .px(px(10.))
                .rounded_full()
                .bg(bg)
                .flex()
                .items_center()
                .gap(px(5.))
                .text_xs()
                .when(*direct, |el| {
                    el.child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(p.success_dot()),
                    )
                })
                .when(*reject_final, |el| {
                    el.child(svg().path("reject").size(px(12.)).text_color(p.danger()))
                })
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(crate::emoji::text(outbound.clone())),
                )
                .when_some(final_node.clone(), |el, node| {
                    el.child(
                        div()
                            .truncate()
                            .text_color(if *reject_final {
                                p.danger()
                            } else if *direct {
                                p.success_ink().opacity(0.75)
                            } else {
                                p.muted()
                            })
                            .child(crate::emoji::text(format!("› {node}"))),
                    )
                })
                .into_any_element()
        }
        RuleAction::Reject(label) => div()
            .flex_none()
            .h(crate::theme::text_px(24.))
            .px(px(10.))
            .rounded_full()
            .bg(p.danger_soft())
            .flex()
            .items_center()
            .gap(px(4.))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.danger())
            .child(svg().path("reject").size(px(13.)).text_color(p.danger()))
            .child(*label)
            .into_any_element(),
        RuleAction::Stop(label) => div()
            .flex_none()
            .h(crate::theme::text_px(24.))
            .px(px(10.))
            .rounded_full()
            .bg(p.fill())
            .flex()
            .items_center()
            .gap(px(4.))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.muted())
            .child(svg().path("hijack").size(px(13.)).text_color(p.muted()))
            .child(*label)
            .into_any_element(),
        RuleAction::Pass(label) => div()
            .flex_none()
            .h(crate::theme::text_px(24.))
            .px(px(10.))
            .rounded_full()
            .bg(p.hover())
            .border_1()
            .border_color(p.line())
            .flex()
            .items_center()
            .gap(px(4.))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.muted())
            .child(
                svg()
                    .path(match *label {
                        "嗅探" => "sniff",
                        "路由选项" => "tune",
                        _ => "resolve",
                    })
                    .size(px(13.))
                    .text_color(p.muted()),
            )
            .child(*label)
            .into_any_element(),
    }
}

fn rule_uuid(rule: &Value) -> Option<&str> {
    rule["uuid"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_rule_disabled(rule: &Value) -> bool {
    rule["disabled"].as_bool().unwrap_or(false)
}

fn render_rule_switch(
    enabled: bool,
    toggling: bool,
    uuid: String,
    p: crate::theme::Palette,
    cx: &Context<Workspace>,
) -> AnyElement {
    let label = if enabled {
        "临时禁用此规则"
    } else {
        "重新启用此规则"
    };
    pill_switch(format!("rule-toggle-{uuid}"), enabled, !toggling, p)
        .role(Role::Button)
        .aria_label(label)
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(label).build(window, cx))
        .when(toggling, |el| {
            el.opacity(0.55).on_click(|_, _, cx| cx.stop_propagation())
        })
        .when(!toggling, |el| {
            el.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.apply(
                    Action::Run(Command::ToggleRule { uuid: uuid.clone() }),
                    cx,
                );
            }))
        })
        .into_any_element()
}

fn render_rail_dot(
    action: &RuleAction,
    is_final: bool,
    is_disabled: bool,
    p: crate::theme::Palette,
) -> AnyElement {
    if is_disabled {
        return div()
            .size(px(9.))
            .rounded_full()
            .bg(p.card(false))
            .border_2()
            .border_color(p.muted().opacity(0.45))
            .into_any_element();
    }
    if is_final {
        return div()
            .size(px(10.))
            .rounded(px(3.))
            .bg(p.ink())
            .into_any_element();
    }
    match action {
        RuleAction::Reject(_)
        | RuleAction::Route {
            reject_final: true, ..
        } => div()
            .size(px(14.))
            .rounded_full()
            .bg(p.danger_soft())
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(8.)).rounded_full().bg(p.danger_fill()))
            .into_any_element(),
        RuleAction::Route { direct: true, .. } => div()
            .size(px(14.))
            .rounded_full()
            .bg(p.success_soft())
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(8.)).rounded_full().bg(p.success_dot()))
            .into_any_element(),
        RuleAction::Route { .. } => div()
            .size(px(14.))
            .rounded_full()
            .bg(p.primary_soft())
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(8.)).rounded_full().bg(p.accent()))
            .into_any_element(),
        RuleAction::Pass(_) => div()
            .size(px(9.))
            .rounded_full()
            .bg(p.card(false))
            .border_2()
            .border_color(p.muted())
            .into_any_element(),
        RuleAction::Stop(_) => div()
            .size(px(9.))
            .rounded_full()
            .bg(p.muted())
            .into_any_element(),
    }
}

impl Workspace {
    pub(super) fn rule_disabled_by_uuid(&self, uuid: &str) -> Option<bool> {
        self.rules
            .iter()
            .find(|r| rule_uuid(r) == Some(uuid))
            .map(is_rule_disabled)
    }

    pub(super) fn set_rule_disabled(&mut self, uuid: &str, disabled: bool) {
        for r in &mut self.rules {
            if rule_uuid(r) == Some(uuid) {
                r["disabled"] = Value::Bool(disabled);
            }
        }
        if let Some(inspect) = &mut self.rule_browser.inspect
            && rule_uuid(&inspect.rule) == Some(uuid)
        {
            inspect.rule["disabled"] = Value::Bool(disabled);
        }
    }

    pub(super) fn apply_rules(&mut self, next: Vec<Value>, cx: &mut Context<Self>) -> bool {
        self.update_rule_search(Some(next), cx)
    }

    pub(super) fn rule_matches_query(&self, idx: usize, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let Some(r) = self.rules.get(idx) else {
            return false;
        };
        self.rule_browser.matches_query(idx, r, query)
    }

    fn compute_rule_trace(&self, query: &str) -> Option<RuleTrace> {
        if self.show_providers || !lookup_query(query) {
            return None;
        }
        Some(self.rule_browser.trace(&self.rules, query))
    }

    pub(super) fn schedule_rule_search(&mut self, cx: &mut Context<Self>) {
        self.update_rule_search(None, cx);
    }

    fn update_rule_search(&mut self, next: Option<Vec<Value>>, cx: &mut Context<Self>) -> bool {
        let q = self
            .filter
            .as_ref()
            .map(|f| f.read(cx).text.trim().to_lowercase())
            .unwrap_or_default();
        let tags = self
            .providers
            .iter()
            .map(|p| p.0.clone())
            .collect::<Vec<_>>();
        let revision = singboard_core::commands::srs::provider_revision();
        let (changed, search) = self.rule_browser.update_search(
            &mut self.rules, next, (q.clone(), tags.clone(), self.show_providers, revision),
        );
        if changed && let Some(inspect) = self.rule_browser.sync_inspect(&self.rules)
            && self.rule_browser.detail.is_none()
        {
            self.leave_dialog(dialog::LeavingDialog::RuleInspect(inspect), cx);
        }
        if !search {
            return changed;
        }
        let local = self.local_endpoint();
        let rules = if self.show_providers { Vec::new() } else { self.rules.clone() };
        self.rule_browser.search_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let result = singboard_core::runtime()
                .spawn_blocking(move || {
                    let paths = local.then(rule_paths).transpose();
                    let source = paths.as_ref().ok().and_then(|p| p.as_ref());
                    let mut result = rule_lookup::search(
                        source.map(|p| (p.dir.as_str(), p.config.as_str(), p.core.as_str())),
                        &tags, &rules, &q,
                    );
                    if source.is_some_and(|p| p.source_fallback) {
                        result.notices.push(SOURCE_NOTICE.to_owned());
                    }
                    if let Err(e) = paths {
                        result.notices.push(e);
                    } else if !local && !tags.is_empty() {
                        result.notices.push("远程端点无法读取本机规则集".into());
                    }
                    result
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.rule_browser.searching = false;
                match result {
                    Ok(result) => {
                        this.rule_browser.matched = result.providers;
                        this.rule_browser.decisions = result.decisions;
                        this.rule_browser.references = result.references;
                        this.rule_browser.relations = result.relations;
                        this.rule_browser.status = result.notices.join("；");
                    }
                    Err(e) => this.rule_browser.status = e.to_string(),
                }
                cx.notify();
            });
        }));
        changed
    }

    pub(super) fn open_rule_inspect(&mut self, index: usize) {
        let Some(rule) = self.rules.get(index).cloned() else {
            return;
        };
        self.leaving_dialog = None;
        self.rule_browser.inspect = Some(RuleInspect {
            index,
            rule,
            scroll: ScrollHandle::new(),
        });
    }

    pub(super) fn open_rule_detail(&mut self, tag: String, cx: &mut Context<Self>) {
        if !self.local_endpoint() {
            self.message("远程端点无法读取本机规则集".into(), true, cx);
            return;
        }
        if !self.providers.iter().any(|p| p.0 == tag) {
            return;
        }
        self.leaving_dialog = None;
        let search = cx.new(crate::search::Search::new);
        search.update(cx, |s, cx| s.set_placeholder("筛选条目或检查域名 / IP", cx));
        cx.observe(&search, |this, field, cx| {
            let q = field.read(cx).text.trim().to_lowercase();
            if let Some(d) = &this.rule_browser.detail
                && d.search == field
                && d.query != q
            {
                this.filter_rule_detail(q, cx);
            }
        })
        .detach();
        let identity = search.entity_id();
        self.rule_browser.detail = Some(RuleDetail {
            tag: tag.clone(),
            search,
            entries: Vec::new(),
            type_counts: Vec::new(),
            active_type: None,
            shown: Vec::new(),
            query: String::new(),
            status: "正在读取…".into(),
            match_status: String::new(),
            source_fallback: false,
            source: None,
            scroll: UniformListScrollHandle::new(),
            task: None,
        });
        cx.spawn(async move |weak, cx| {
            let result = singboard_core::runtime()
                .spawn_blocking(move || {
                    let RulePaths { dir, config, core, source_fallback } = rule_paths()?;
                    srs_list_provider(dir, config, core, tag).map(|entries| (entries, source_fallback))
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|v| v);
            let _ = weak.update(cx, |this, cx| {
                if let Some(d) = &mut this.rule_browser.detail
                    && d.search.entity_id() == identity
                {
                    match result {
                        Ok((details, source_fallback)) => {
                            d.source_fallback = source_fallback;
                            d.source = details.source;
                            let mut entries = details.entries;
                            sort_rule_entries(&mut entries);
                            d.type_counts = collect_type_counts(&entries);
                            d.active_type = None;
                            d.entries = entries;
                            d.status.clear();
                            let q = d.query.clone();
                            this.filter_rule_detail(q, cx);
                        }
                        Err(e) => d.status = e,
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select_rule_detail_type(&mut self, rule_type: Option<String>, cx: &mut Context<Self>) {
        let Some(d) = &mut self.rule_browser.detail else {
            return;
        };
        if d.active_type == rule_type {
            return;
        }
        d.active_type = rule_type;
        rebuild_rule_detail_shown(d);
        d.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.cancel_scroll(scrolling::ScrollTarget::RuleDetail);
        cx.notify();
    }

    fn filter_rule_detail(&mut self, q: String, cx: &mut Context<Self>) {
        if !self.local_endpoint() {
            return;
        }
        let Some(d) = &mut self.rule_browser.detail else {
            return;
        };
        d.query = q.clone();
        d.task = None;
        rebuild_rule_detail_shown(d);
        d.scroll.scroll_to_item(0, ScrollStrategy::Top);
        d.match_status.clear();
        if !q.is_empty() {
            d.match_status = "正在匹配…".into();
            let tag = d.tag.clone();
            d.task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let result = singboard_core::runtime()
                    .spawn_blocking(move || {
                        let RulePaths { dir, config, core, .. } = rule_paths()?;
                        let result = rule_lookup::search(Some((&dir, &config, &core)), std::slice::from_ref(&tag), &[], &q);
                        let mut lines = result.notices;
                        if let Some(hit) = result.providers.get(&tag) {
                            lines.insert(0, if hit.matched { "命中" } else { "未命中" }.into());
                        }
                        Ok::<_, String>(lines.join("；"))
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|v| v);
                let _ = weak.update(cx, |this, cx| {
                    if let Some(d) = &mut this.rule_browser.detail {
                        d.match_status = result.unwrap_or_else(|e| e);
                        cx.notify();
                    }
                });
            }));
        }
        self.cancel_scroll(scrolling::ScrollTarget::RuleDetail);
        cx.notify();
    }

    pub(super) fn rules_page(&self, cx: &Context<Self>) -> Div {
        let palette = crate::theme::Palette::get(cx);
        let translucent = true;
        let tint = self.glass_tint;
        let query = self
            .filter
            .as_ref()
            .map(|f| f.read(cx).text.trim().to_lowercase())
            .unwrap_or_default();
        let rows = self.indices(&query);
        let show_providers = self.show_providers;
        let trace = self.compute_rule_trace(&query);

        let leading_pre = if !show_providers && query.is_empty() {
            rows.iter()
                .take_while(|&&i| {
                    self.rules
                        .get(i)
                        .is_some_and(|r| parse_rule_action(r).is_preprocessing())
                })
                .count()
        } else {
            0
        };
        let has_pre_collapse = leading_pre > 0 && leading_pre < rows.len();
        let visible_rows: Vec<usize> = if has_pre_collapse && !self.rule_browser.pre_expanded {
            rows[leading_pre..].to_vec()
        } else {
            rows.clone()
        };
        let count = visible_rows.len();

        let pre_summary = if has_pre_collapse {
            let mut seen = Vec::new();
            for &idx in &rows[..leading_pre] {
                if let Some(r) = self.rules.get(idx) {
                    let lbl = parse_rule_action(r).summary_label();
                    if !seen.contains(&lbl) {
                        seen.push(lbl);
                    }
                }
            }
            seen.join(" · ")
        } else {
            String::new()
        };

        let has_providers = !self.providers.is_empty() || self.show_providers;
        let seg_count = if has_providers { 2 } else { 1 };
        let seg_active = usize::from(has_providers && self.show_providers);
        let tab_slider = self.segment_slider("rules-tabs");
        tab_slider.prepare(seg_count);
        let (tools, tab_sel) = crate::glass::floating_tabs(cx);
        let mut tabs = tab_slider
            .track_element(seg_active, true, tab_sel, tools)
            .child(
                div()
                    .id("rules-tab-rules")
                    .relative()
                    .h(crate::theme::text_px(24.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .px(px(11.))
                    .rounded_full()
                    .child(tab_slider.slot_measure(0))
                    .child(super::settings::segment_label(
                        "规则",
                        Some(self.rules.len()),
                        !self.show_providers,
                        tab_sel.ink,
                        tools,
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
                    .id("rules-tab-providers")
                    .relative()
                    .h(crate::theme::text_px(24.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .px(px(11.))
                    .rounded_full()
                    .child(tab_slider.slot_measure(1))
                    .child(super::settings::segment_label(
                        "规则提供商",
                        Some(self.providers.len()),
                        self.show_providers,
                        tab_sel.ink,
                        tools,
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
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        crate::glass::backdrop_heading("规则", palette, cx)
                            .text_size(crate::theme::text_px(26.))
                            .line_height(crate::theme::text_px(32.))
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
                        let update_state = self.provider_update_state(false);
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
                                "rules-update-all",
                                super::settings::refresh_icon(
                                    "rules-update-all-spin",
                                    px(13.),
                                    if spinning {
                                        tools.accent()
                                    } else {
                                        tools.ink().opacity(0.78)
                                    },
                                    spinning,
                                ),
                                label,
                                spinning,
                                disabled,
                                tools,
                            )
                            .aria_label(if spinning {
                                "正在更新全部规则提供商"
                            } else {
                                "更新全部规则提供商"
                            })
                            .when(!disabled, |d| {
                                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                    this.update_all_providers(false, names.clone(), cx);
                                }))
                            }),
                        )
                    }),
            );

        let mut provider_usage: HashMap<String, Vec<(usize, String)>> = HashMap::new();
        for (idx, r) in self.rules.iter().enumerate() {
            let payload = r["payload"].as_str().unwrap_or("");
            let tags = self.rule_browser.rule_tags(idx, payload);
            if tags.is_empty() {
                continue;
            }
            let target = parse_rule_action(r).summary_label();
            let mut seen = HashSet::new();
            for tag in tags {
                if seen.insert(tag.clone()) {
                    provider_usage
                        .entry(tag)
                        .or_default()
                        .push((idx + 1, target.clone()));
                }
            }
        }
        let provider_counts: HashMap<String, u64> = self
            .providers
            .iter()
            .map(|(name, item)| (name.clone(), item["ruleCount"].as_u64().unwrap_or(0)))
            .collect();

        let trace_banner = trace.as_ref().and_then(|tr| {
            let winner_idx = tr.winner?;
            let winner_rule = self.rules.get(winner_idx)?;
            let is_final = winner_rule["condition"].as_str() == Some("最终回退");
            let winner_action = parse_rule_action(winner_rule);
            let winner_label = if is_final {
                "最终回退".to_owned()
            } else {
                format!("第 #{} 条", winner_idx + 1)
            };
            Some(
                div()
                    .w_full()
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(14.))
                    .bg(palette.primary_soft())
                    .border_1()
                    .border_color(palette.selection_border())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_xs()
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.accent())
                                    .child("路由试算"),
                            )
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.ink())
                                    .truncate()
                                    .child(tr.query.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(palette.muted())
                                    .child("→ 命中"),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.ink())
                                    .child(winner_label),
                            )
                            .when(!tr.passed.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_color(palette.muted())
                                        .child(format!("（途经 {} 条预处理）", tr.passed.len())),
                                )
                            })
                            .when(tr.pending, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_color(palette.muted())
                                        .child("· 正在核验规则提供商…"),
                                )
                            }),
                    )
                    .child(render_action_capsule(&winner_action, palette)),
            )
        });

        let has_trace_banner = trace_banner.is_some();
        let list_card = glass_card(palette, translucent, tint)
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p(px(4.))
            .flex()
            .flex_col()
            .when(has_pre_collapse, |el| {
                let expanded = self.rule_browser.pre_expanded;
                el.child(
                    div()
                        .id("rules-pre-collapse")
                        .flex_none()
                        .mb(px(4.))
                        .px(px(12.))
                        .h(crate::theme::text_px(32.))
                        .rounded(px(14.))
                        .bg(palette.hover())
                        .border_1()
                        .border_color(palette.line())
                        .hover(|s| s.bg(palette.fill()))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.rule_browser.pre_expanded = !this.rule_browser.pre_expanded;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_xs()
                                .child(
                                    svg()
                                        .path(if expanded { "chevron-down" } else { "chevron" })
                                        .size(px(13.))
                                        .text_color(palette.muted()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.ink())
                                        .child(format!("预处理规则 ({leading_pre})")),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(palette.muted())
                                        .child(pre_summary.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(crate::theme::text_px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent())
                                .child(if expanded { "收起" } else { "展开" }),
                        ),
                )
            })
            .child(if count == 0 {
                div()
                    .flex_1()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(palette.muted())
                    .child(if self.busy {
                        "正在读取…"
                    } else if show_providers {
                        "当前配置里没有规则提供商"
                    } else if query.is_empty() {
                        "当前配置里没有路由规则"
                    } else {
                        "没有找到匹配的规则"
                    })
                    .into_any_element()
            } else if show_providers {
                let usage_map = std::sync::Arc::new(provider_usage);
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .top(self.overscroll_offset(scrolling::ScrollTarget::PageList))
                            .size_full()
                            .child(
                                uniform_list(
                                    "rule-providers-list",
                                    count,
                                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                        let p = crate::theme::Palette::get(cx);
                                        range
                                            .filter_map(|pos| {
                                                visible_rows.get(pos).copied().map(|i| (pos, i))
                                            })
                                            .filter(|&(_, i)| i < this.providers.len())
                                            .map(|(pos, i)| {
                                                let (name, item) = &this.providers[i];
                                                let rule_count =
                                                    item["ruleCount"].as_u64().unwrap_or(0);
                                                let updated = super::format_rfc3339_relative(
                                                    item["updatedAt"].as_str().unwrap_or(""),
                                                );
                                                let vehicle =
                                                    item["vehicleType"].as_str().unwrap_or("");
                                                let behavior =
                                                    item["behavior"].as_str().unwrap_or("");
                                                let is_inline =
                                                    vehicle.eq_ignore_ascii_case("inline");
                                                let (prefix, base) = provider_name_parts(name);
                                                let mut meta_parts = Vec::new();
                                                let v_lbl = vehicle_label(vehicle);
                                                if !v_lbl.is_empty() {
                                                    meta_parts.push(v_lbl);
                                                }
                                                let f_lbl = format_label(behavior);
                                                if !f_lbl.is_empty() {
                                                    meta_parts.push(f_lbl);
                                                }
                                                if !updated.is_empty() {
                                                    meta_parts.push(format!("更新于 {updated}"));
                                                }
                                                let usage_str = match usage_map.get(name) {
                                                    None => "未被路由规则引用".into(),
                                                    Some(u) if u.len() == 1 => {
                                                        format!("第 {} 条 → {}", u[0].0, u[0].1)
                                                    }
                                                    Some(u) => format!(
                                                        "第 {} 条",
                                                        u.iter()
                                                            .map(|x| x.0.to_string())
                                                            .collect::<Vec<_>>()
                                                            .join("、")
                                                    ),
                                                };
                                                meta_parts.push(usage_str);
                                                let icon_glyph = if vehicle
                                                    .eq_ignore_ascii_case("remote")
                                                    || vehicle.eq_ignore_ascii_case("http")
                                                {
                                                    "remote"
                                                } else if is_inline {
                                                    "inline"
                                                } else {
                                                    "file"
                                                };
                                                let inspect_name = name.clone();
                                                let update_name = name.clone();

                                                let rp_row_h = (36.
                                                    * crate::theme::effective_text_scale(cx)
                                                    + 18.)
                                                    .ceil();
                                                let mut line = div()
                                                    .id(("rp-line", i))
                                                    .opacity(scrolling::list_row_opacity(
                                                        &this.page_list_scroll,
                                                        pos,
                                                        rp_row_h,
                                                        cx,
                                                    ))
                                                    .w_full()
                                                    .h(px(rp_row_h))
                                                    .px(px(10.))
                                                    .rounded(px(14.))
                                                    .flex()
                                                    .items_center()
                                                    .gap_3()
                                                    .hover(|s| s.bg(p.hover()))
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.apply(
                                                                Action::RuleDetail(
                                                                    inspect_name.clone(),
                                                                ),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .size(px(30.))
                                                            .flex_none()
                                                            .rounded(px(8.))
                                                            .bg(p.fill())
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_xs()
                                                            .text_color(p.muted())
                                                            .child(
                                                                svg()
                                                                    .path(icon_glyph)
                                                                    .size(px(16.))
                                                                    .text_color(p.muted()),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(1.))
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_baseline()
                                                                    .min_w_0()
                                                                    .text_size(
                                                                        crate::theme::text_px(13.),
                                                                    )
                                                                    .when(!prefix.is_empty(), |el| {
                                                                        el.child(
                                                                            div()
                                                                                .text_color(
                                                                                    p.muted(),
                                                                                )
                                                                                .child(
                                                                                    prefix
                                                                                        .to_owned(),
                                                                                ),
                                                                        )
                                                                    })
                                                                    .child(
                                                                        div()
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                            .truncate()
                                                                            .child(
                                                                                crate::emoji::text(
                                                                                    base.to_owned(),
                                                                                ),
                                                                            ),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(p.muted())
                                                                    .truncate()
                                                                    .child(meta_parts.join(" · ")),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .flex()
                                                            .items_baseline()
                                                            .gap(px(3.))
                                                            .child(
                                                                div()
                                                                    .text_size(
                                                                        crate::theme::text_px(13.),
                                                                    )
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .child(format_count(
                                                                        rule_count,
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(p.muted())
                                                                    .child("条"),
                                                            ),
                                                    );
                                                if !is_inline {
                                                    let update_state =
                                                        this.provider_update_state(false);
                                                    let updating =
                                                        update_state.updating.contains(name);
                                                    let disabled = updating
                                                        || update_state.all.is_some();
                                                    line = line.child(
                                                        div()
                                                            .id(("rp-update", i))
                                                            .role(Role::Button)
                                                            .aria_label(if updating {
                                                                "正在更新"
                                                            } else {
                                                                "更新"
                                                            })
                                                            .tooltip(move |window, cx| {
                                                                gpui_component::tooltip::Tooltip::new(
                                                                    if updating {
                                                                        "正在更新"
                                                                    } else {
                                                                        "更新"
                                                                    },
                                                                )
                                                                .build(window, cx)
                                                            })
                                                            .size(px(28.))
                                                            .flex_none()
                                                            .rounded_full()
                                                            .border_1()
                                                            .border_color(if updating {
                                                                p.selection_border()
                                                            } else {
                                                                p.control_rim()
                                                            })
                                                            .bg(if updating {
                                                                p.primary_soft()
                                                            } else {
                                                                p.fill()
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .when(!disabled, |d| {
                                                                d.cursor_pointer()
                                                                    .hover(|s| {
                                                                        s.bg(p.fill_strong())
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.update_provider(
                                                                                false,
                                                                                update_name.clone(),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                            })
                                                            .when(!updating && disabled, |d| {
                                                                d.opacity(0.45)
                                                            })
                                                            .child(super::settings::refresh_icon(
                                                                SharedString::from(format!(
                                                                    "rp-up-spin-{name}"
                                                                )),
                                                                px(14.),
                                                                if updating {
                                                                    p.accent()
                                                                } else {
                                                                    p.ink().opacity(0.78)
                                                                },
                                                                updating,
                                                            )),
                                                    );
                                                }
                                                line
                                            })
                                            .collect()
                                    }),
                                )
                                .track_scroll(&self.page_list_scroll)
                                .size_full(),
                            ),
                    )
                    .child(self.smooth_scroll_capture(scrolling::ScrollTarget::PageList, cx))
                    .vertical_scrollbar(&self.page_list_scroll)
                    .into_any_element()
            } else {
                let total_rows = count;
                let any_toggleable = self.rules.iter().any(|r| rule_uuid(r).is_some());
                let counts_map = std::sync::Arc::new(provider_counts);
                let trace_arc = std::sync::Arc::new(trace);
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .top(self.overscroll_offset(scrolling::ScrollTarget::PageList))
                            .size_full()
                            .child(
                                uniform_list(
                                    "rules-flow-list",
                                    count,
                                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                        let p = crate::theme::Palette::get(cx);
                                        range
                                            .filter_map(|pos| {
                                                visible_rows.get(pos).copied().map(|i| (pos, i))
                                            })
                                            .filter(|&(_, i)| i < this.rules.len())
                                            .map(|(pos, i)| {
                                                let r = &this.rules[i];
                                                let clauses = parse_condition_clauses(r, this.rule_browser.relations.get(i));
                                                let action = parse_rule_action(r);
                                                let is_first = pos == 0;
                                                let is_last = pos + 1 == total_rows;
                                                let is_final =
                                                    r["condition"].as_str() == Some("最终回退");
                                                let uuid = rule_uuid(r).map(str::to_owned);
                                                let is_disabled = is_rule_disabled(r);
                                                let is_toggling = uuid.as_deref().is_some_and(|u| {
                                                    this.rule_browser.toggling.contains(u)
                                                });

                                                let is_winner = trace_arc
                                                    .as_ref()
                                                    .as_ref()
                                                    .and_then(|t| t.winner)
                                                    == Some(i);
                                                let is_passed = trace_arc
                                                    .as_ref()
                                                    .as_ref()
                                                    .is_some_and(|t| t.passed.contains(&i));
                                                let is_shadowed = trace_arc
                                                    .as_ref()
                                                    .as_ref()
                                                    .is_some_and(|t| t.shadowed.contains(&i));
                                                let winner_num = trace_arc
                                                    .as_ref()
                                                    .as_ref()
                                                    .and_then(|t| t.winner)
                                                    .map(|w| w + 1);

                                                let rule_row_h = (28.
                                                    * crate::theme::effective_text_scale(cx)
                                                    + 16.)
                                                    .ceil();
                                                let rail = div()
                                                    .w(px(14.))
                                                    .h(px(rule_row_h))
                                                    .flex_none()
                                                    .flex()
                                                    .flex_col()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .w(px(1.5))
                                                            .when(!is_first, |el| {
                                                                el.bg(p.ink().opacity(0.18))
                                                            }),
                                                    )
                                                    .child(render_rail_dot(
                                                        &action,
                                                        is_final,
                                                        is_disabled,
                                                        p,
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .w(px(1.5))
                                                            .when(!is_last, |el| {
                                                                el.bg(p.ink().opacity(0.18))
                                                            }),
                                                    );

                                                let mut chips: Vec<AnyElement> = Vec::new();
                                                let mut pill_idx = 0usize;
                                                for part in clauses {
                                                    match part {
                                                        ClausePart::Op(op) => {
                                                            chips.push(
                                                                div()
                                                                    .flex_none()
                                                                    .px(px(2.))
                                                                    .text_size(
                                                                        crate::theme::text_px(11.),
                                                                    )
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.muted())
                                                                    .child(op)
                                                                    .into_any_element(),
                                                            );
                                                        }
                                                        ClausePart::Final => {
                                                            chips.push(
                                                                div()
                                                                    .flex_none()
                                                                    .text_xs()
                                                                    .text_color(p.muted())
                                                                    .child("以上条件均未命中")
                                                                    .into_any_element(),
                                                            );
                                                        }
                                                        ClausePart::AllTraffic => {
                                                            chips.push(
                                                                div()
                                                                    .flex_none()
                                                                    .text_xs()
                                                                    .text_color(p.muted())
                                                                    .child("所有流量")
                                                                    .into_any_element(),
                                                            );
                                                        }
                                                        ClausePart::RuleSets { negated, sets } => {
                                                            if negated {
                                                                chips.push(
                                                                    div()
                                                                        .flex_none()
                                                                        .h(crate::theme::text_px(20.))
                                                                        .px(px(6.))
                                                                        .rounded(px(6.))
                                                                        .bg(p.danger_soft())
                                                                        .flex()
                                                                        .items_center()
                                                                        .text_size(
                                                                            crate::theme::text_px(
                                                                                11.,
                                                                            ),
                                                                        )
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(p.danger())
                                                                        .child("非")
                                                                        .into_any_element(),
                                                                );
                                                            }
                                                            for (short, full) in sets {
                                                                let id_n = pill_idx;
                                                                pill_idx += 1;
                                                                let matched = this
                                                                    .rule_browser
                                                                    .matched
                                                                    .get(&full).is_some_and(|hit| hit.matched);
                                                                let prov_count =
                                                                    counts_map.get(&full).copied();
                                                                let clickable =
                                                                    prov_count.is_some();
                                                                let full_clone = full.clone();
                                                                chips.push(
                                                                    div()
                                                                        .id(SharedString::from(
                                                                            format!(
                                                                                "rset-{i}-{id_n}"
                                                                            ),
                                                                        ))
                                                                        .flex_none()
                                                                        .h(crate::theme::text_px(
                                                                            22.,
                                                                        ))
                                                                        .px(px(9.))
                                                                        .rounded_full()
                                                                        .border_1()
                                                                        .border_color(if matched {
                                                                            p.selection_border()
                                                                        } else {
                                                                            rgba(0x00000000)
                                                                        })
                                                                        .bg(if matched {
                                                                            p.primary_soft()
                                                                        } else {
                                                                            p.fill()
                                                                        })
                                                                        .when(clickable, |el| {
                                                                            el.cursor_pointer()
                                                                                .hover(|s| {
                                                                                    s.bg(
                                                                                        p.fill_strong(),
                                                                                    )
                                                                                })
                                                                                .on_click(cx.listener(
                                                                                    move |this,
                                                                                          _,
                                                                                          _,
                                                                                          cx| {
                                                                                        cx.stop_propagation();
                                                                                        this.apply(
                                                                                            Action::RuleDetail(
                                                                                                full_clone
                                                                                                    .clone(),
                                                                                            ),
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                ))
                                                                        })
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(4.))
                                                                        .text_xs()
                                                                        .font_weight(
                                                                            FontWeight::MEDIUM,
                                                                        )
                                                                        .text_color(if matched {
                                                                            p.accent()
                                                                        } else {
                                                                            p.ink()
                                                                        })
                                                                        .child(
                                                                            svg()
                                                                                .path("layers")
                                                                                .size(px(12.))
                                                                                .text_color(
                                                                                    if matched {
                                                                                        p.accent()
                                                                                    } else {
                                                                                        p.muted()
                                                                                    },
                                                                                ),
                                                                        )
                                                                        .child(short)
                                                                        .when_some(
                                                                            prov_count
                                                                                .filter(|&c| c > 0),
                                                                            |el, cnt| {
                                                                                el.child(
                                                                                    div()
                                                                                        .text_size(
                                                                                            crate::theme::text_px(
                                                                                                11.,
                                                                                            ),
                                                                                        )
                                                                                        .text_color(
                                                                                            if matched {
                                                                                                p.accent()
                                                                                                    .opacity(0.8)
                                                                                            } else {
                                                                                                p.muted()
                                                                                            },
                                                                                        )
                                                                                        .child(
                                                                                            format_compact_count(
                                                                                                cnt,
                                                                                            ),
                                                                                        ),
                                                                                )
                                                                            },
                                                                        )
                                                                        .into_any_element(),
                                                                );
                                                            }
                                                        }
                                                        ClausePart::Item {
                                                            negated,
                                                            label,
                                                            values,
                                                            mono,
                                                        } => {
                                                            if negated {
                                                                chips.push(
                                                                    div()
                                                                        .flex_none()
                                                                        .h(crate::theme::text_px(20.))
                                                                        .px(px(6.))
                                                                        .rounded(px(6.))
                                                                        .bg(p.danger_soft())
                                                                        .flex()
                                                                        .items_center()
                                                                        .text_size(
                                                                            crate::theme::text_px(
                                                                                11.,
                                                                            ),
                                                                        )
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                        .text_color(p.danger())
                                                                        .child("非")
                                                                        .into_any_element(),
                                                                );
                                                            }
                                                            let shown_vals: Vec<&str> = values
                                                                .iter()
                                                                .take(2)
                                                                .map(String::as_str)
                                                                .collect();
                                                            let hidden =
                                                                values.len().saturating_sub(2);
                                                            let mut chip = div()
                                                                .flex_none()
                                                                .max_w(px(340.))
                                                                .h(crate::theme::text_px(22.))
                                                                .px(px(8.))
                                                                .rounded(px(8.))
                                                                .bg(p.hover())
                                                                .border_1()
                                                                .border_color(p.line())
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(5.))
                                                                .text_xs();
                                                            if let Some(lbl) = label {
                                                                chip = chip.child(
                                                                    div()
                                                                        .flex_none()
                                                                        .text_color(p.muted())
                                                                        .child(lbl),
                                                                );
                                                            }
                                                            let mut val_el = div()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_color(p.ink());
                                                            if mono {
                                                                val_el =
                                                                    val_el.font_family("Consolas");
                                                            }
                                                            chip = chip
                                                                .child(val_el.child(shown_vals.join(", ")));
                                                            if hidden > 0 {
                                                                chip = chip.child(
                                                                    div()
                                                                        .flex_none()
                                                                        .px(px(4.))
                                                                        .rounded(px(6.))
                                                                        .bg(p.fill())
                                                                        .text_size(
                                                                            crate::theme::text_px(
                                                                                10.,
                                                                            ),
                                                                        )
                                                                        .text_color(p.muted())
                                                                        .child(format!("+{hidden}")),
                                                                );
                                                            }
                                                            chips.push(chip.into_any_element());
                                                        }
                                                    }
                                                }

                                                const MAX_CHIPS: usize = 6;
                                                let overflow = chips.len().saturating_sub(MAX_CHIPS);
                                                if overflow > 0 {
                                                    chips.truncate(MAX_CHIPS);
                                                    chips.push(
                                                        div()
                                                            .flex_none()
                                                            .h(crate::theme::text_px(20.))
                                                            .px(px(6.))
                                                            .rounded(px(6.))
                                                            .bg(p.fill())
                                                            .flex()
                                                            .items_center()
                                                            .text_size(crate::theme::text_px(11.))
                                                            .text_color(p.muted())
                                                            .child(format!("+{overflow} 项"))
                                                            .into_any_element(),
                                                    );
                                                }

                                                let cond_row = div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.))
                                                    .children(chips);

                                                let trace_badge = if is_winner {
                                                    Some(
                                                        div()
                                                            .flex_none()
                                                            .h(crate::theme::text_px(20.))
                                                            .px(px(7.))
                                                            .rounded_full()
                                                            .bg(p.success_soft())
                                                            .flex()
                                                            .items_center()
                                                            .text_size(crate::theme::text_px(11.))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(p.success_ink())
                                                            .child("生效命中")
                                                            .into_any_element(),
                                                    )
                                                } else if is_passed {
                                                    Some(
                                                        div()
                                                            .flex_none()
                                                            .h(crate::theme::text_px(20.))
                                                            .px(px(7.))
                                                            .rounded_full()
                                                            .bg(p.fill())
                                                            .flex()
                                                            .items_center()
                                                            .text_size(crate::theme::text_px(11.))
                                                            .text_color(p.muted())
                                                            .child("路过")
                                                            .into_any_element(),
                                                    )
                                                } else if is_shadowed {
                                                    let lbl = winner_num
                                                        .map(|w| format!("已被 #{w} 截断"))
                                                        .unwrap_or_else(|| "已截断".into());
                                                    Some(
                                                        div()
                                                            .flex_none()
                                                            .h(crate::theme::text_px(20.))
                                                            .px(px(7.))
                                                            .rounded_full()
                                                            .bg(p.fill())
                                                            .flex()
                                                            .items_center()
                                                            .text_size(crate::theme::text_px(11.))
                                                            .text_color(p.muted())
                                                            .child(lbl)
                                                            .into_any_element(),
                                                    )
                                                } else {
                                                    None
                                                };

                                                div()
                                                    .id(("rule-entry", i))
                                                    .opacity(
                                                        scrolling::list_row_opacity(
                                                            &this.page_list_scroll,
                                                            pos,
                                                            rule_row_h,
                                                            cx,
                                                        ) * if !is_disabled && is_shadowed {
                                                            0.58
                                                        } else {
                                                            1.
                                                        },
                                                    )
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.apply(Action::InspectRule(i), cx);
                                                        },
                                                    ))
                                                    .w_full()
                                                    .h(px(rule_row_h))
                                                    .pl(px(10.))
                                                    .pr(px(12.))
                                                    .rounded(px(14.))
                                                    .border_1()
                                                    .border_color(if is_winner {
                                                        p.selection_border()
                                                    } else {
                                                        rgba(0x00000000)
                                                    })
                                                    .when(is_winner, |el| el.bg(p.primary_soft()))
                                                    .when(!is_winner && is_final, |el| {
                                                        el.bg(p.fill())
                                                    })
                                                    .hover(|s| {
                                                        s.bg(if is_winner {
                                                            p.primary_soft()
                                                        } else {
                                                            p.hover()
                                                        })
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(10.))
                                                    .child(rail)
                                                    .child(
                                                        div()
                                                            .w(px(28.))
                                                            .flex_none()
                                                            .flex()
                                                            .justify_end()
                                                            .text_size(crate::theme::text_px(11.))
                                                            .text_color(p.muted())
                                                            .when(is_disabled, |el| el.opacity(0.45))
                                                            .child(if is_final {
                                                                "回退".to_owned()
                                                            } else {
                                                                format!("{:02}", i + 1)
                                                            }),
                                                    )
                                                    .child(
                                                        cond_row
                                                            .when(is_disabled, |el| el.opacity(0.45)),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .when(is_disabled, |el| el.opacity(0.45))
                                                            .children(trace_badge)
                                                            .child(render_action_capsule(
                                                                &action, p,
                                                            )),
                                                    )
                                                    .when(any_toggleable, |el| {
                                                        el.child(match uuid {
                                                            Some(toggle_uuid) => render_rule_switch(
                                                                !is_disabled,
                                                                is_toggling,
                                                                toggle_uuid,
                                                                p,
                                                                cx,
                                                            ),
                                                            None => div()
                                                                .w(px(SWITCH_WIDTH))
                                                                .flex_none()
                                                                .into_any_element(),
                                                        })
                                                    })
                                            })
                                            .collect()
                                    }),
                                )
                                .track_scroll(&self.page_list_scroll)
                                .size_full(),
                            ),
                    )
                    .child(self.smooth_scroll_capture(scrolling::ScrollTarget::PageList, cx))
                    .vertical_scrollbar(&self.page_list_scroll)
                    .into_any_element()
            });

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(div().w_full().children(self.filter.clone()))
            .children(trace_banner)
            .when(!self.rule_browser.status.is_empty() && (!has_trace_banner || !self.rule_browser.searching), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(palette.muted())
                        .truncate()
                        .child(self.rule_browser.status.clone()),
                )
            })
            .when(!self.load_error.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(palette.danger())
                        .child(self.load_error.clone()),
                )
            })
            .child(list_card)
    }

    pub(crate) fn rule_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        if let Some(el) = self.rule_provider_overlay(window, cx) {
            return Some(el);
        }
        self.rule_inspect_overlay(window, cx)
    }

    fn rule_inspect_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let (inspect, leaving) = match (&self.rule_browser.inspect, &self.leaving_dialog) {
            (Some(inspect), _) => (inspect, false),
            (None, Some((_, dialog::LeavingDialog::RuleInspect(inspect)))) => (inspect, true),
            _ => return None,
        };
        let tint = self.glass_tint;
        let palette = crate::theme::Palette::modal(cx);
        let r = &inspect.rule;
        let is_final = r["condition"].as_str() == Some("最终回退");
        let inspect_uuid = rule_uuid(r).map(str::to_owned);
        let inspect_disabled = is_rule_disabled(r);
        let inspect_toggling = inspect_uuid
            .as_deref()
            .is_some_and(|u| self.rule_browser.toggling.contains(u));
        let clauses = parse_condition_clauses(r, self.rule_browser.relations.get(inspect.index));
        let action = parse_rule_action(r);
        let payload = r["payload"].as_str().unwrap_or("").trim().to_owned();
        let chain: Vec<String> = r["chain"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let mut related_sets: Vec<String> = Vec::new();
        for tag in self.rule_browser.rule_tags(inspect.index, &payload) {
            if !related_sets.contains(&tag) {
                related_sets.push(tag);
            }
        }

        let mut clause_rows: Vec<AnyElement> = Vec::new();
        for part in clauses {
            match part {
                ClausePart::Op(op) => {
                    clause_rows.push(
                        div()
                            .pl(px(4.))
                            .text_size(crate::theme::text_px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.accent())
                            .child(if op == "且" { "AND · 且" } else { "OR · 或" })
                            .into_any_element(),
                    );
                }
                ClausePart::Final => {
                    clause_rows.push(
                        div()
                            .text_xs()
                            .text_color(palette.ink())
                            .child("以上所有规则均未命中时进入此回退规则")
                            .into_any_element(),
                    );
                }
                ClausePart::AllTraffic => {
                    clause_rows.push(
                        div()
                            .text_xs()
                            .text_color(palette.ink())
                            .child("匹配所有流量")
                            .into_any_element(),
                    );
                }
                ClausePart::RuleSets { negated, sets } => {
                    let mut row = div().flex().flex_wrap().items_center().gap(px(6.));
                    if negated {
                        row = row.child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(palette.danger_soft())
                                .text_size(crate::theme::text_px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.danger())
                                .child("不满足"),
                        );
                    }
                    row = row.child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.muted())
                            .child("规则集"),
                    );
                    for (_, full) in sets {
                        row = row.child(
                            div()
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(palette.card(false))
                                .font_family("Consolas")
                                .text_xs()
                                .text_color(palette.ink())
                                .child(full),
                        );
                    }
                    clause_rows.push(row.into_any_element());
                }
                ClausePart::Item {
                    negated,
                    label,
                    values,
                    mono,
                } => {
                    let mut row = div().flex().flex_wrap().items_center().gap(px(6.));
                    if negated {
                        row = row.child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(palette.danger_soft())
                                .text_size(crate::theme::text_px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.danger())
                                .child("不满足"),
                        );
                    }
                    if let Some(lbl) = label {
                        row = row.child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.muted())
                                .child(lbl),
                        );
                    }
                    for val in values {
                        let mut chip = div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(palette.card(false))
                            .text_xs()
                            .text_color(palette.ink());
                        if mono {
                            chip = chip.font_family("Consolas");
                        }
                        row = row.child(chip.child(val));
                    }
                    clause_rows.push(row.into_any_element());
                }
            }
        }

        let copy_payload = if payload.is_empty() {
            r["condition"].as_str().unwrap_or("final").to_owned()
        } else {
            payload.clone()
        };

        let mut body = div()
            .id("rule-inspect-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&inspect.scroll)
            .flex()
            .flex_col()
            .gap_3();

        if let Some(toggle_uuid) = inspect_uuid {
            let toggle = pill_switch(
                "rule-inspect-toggle",
                !inspect_disabled,
                !inspect_toggling,
                palette,
            )
                .role(Role::Button)
                .aria_label(if inspect_disabled {
                    "重新启用此规则"
                } else {
                    "临时禁用此规则"
                })
                .when(inspect_toggling, |el| el.opacity(0.55))
                .when(!inspect_toggling, |el| {
                    el.on_click(cx.listener(move |this, _, _, cx| {
                        this.apply(
                            Action::Run(Command::ToggleRule {
                                uuid: toggle_uuid.clone(),
                            }),
                            cx,
                        );
                    }))
                });
            body = body.child(
                div()
                    .rounded(px(14.))
                    .bg(palette.fill())
                    .px_3()
                    .py(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.ink())
                                    .child("启用此规则"),
                            )
                            .child(
                                div()
                                    .text_size(crate::theme::text_px(11.))
                                    .text_color(palette.muted())
                                    .child(if inspect_disabled {
                                        "已临时禁用，重启核心或重载配置后恢复"
                                    } else {
                                        "关闭后将临时跳过此规则，不修改配置文件"
                                    }),
                            ),
                    )
                    .child(toggle),
            );
        }

        body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.muted())
                            .child("匹配条件"),
                    )
                    .child(
                        div()
                            .rounded(px(14.))
                            .bg(palette.fill())
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .children(clause_rows),
                    ),
            );

        if !related_sets.is_empty() {
            let mut sets_box = div().flex().flex_wrap().gap(px(6.));
            for (idx, tag) in related_sets.into_iter().enumerate() {
                let prov = self.providers.iter().find(|(n, _)| n == &tag);
                let count_text = prov
                    .map(|(_, v)| format!("{} 条", format_count(v["ruleCount"].as_u64().unwrap_or(0))))
                    .unwrap_or_else(|| "未加载".into());
                let clickable = prov.is_some();
                let open_tag = tag.clone();
                sets_box = sets_box.child(
                    div()
                        .id(("inspect-rset", idx))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .bg(palette.fill())
                        .when(clickable, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(palette.fill_strong()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply(Action::RuleDetail(open_tag.clone()), cx);
                                }))
                        })
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_xs()
                        .child(svg().path("layers").size(px(13.)).text_color(palette.muted()))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.ink())
                                .child(tag),
                        )
                        .child(div().text_color(palette.muted()).child(count_text))
                        .when(clickable, |el| {
                            el.child(
                                svg()
                                    .path("chevron")
                                    .size(px(12.))
                                    .text_color(palette.muted()),
                            )
                        }),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.muted())
                            .child("关联规则提供商"),
                    )
                    .child(sets_box),
            );
        }

        let chain_el = if chain.len() > 1 {
            let mut row = div().flex().flex_wrap().items_center().gap(px(6.));
            for (ci, node) in chain.into_iter().enumerate() {
                if ci > 0 {
                    row = row.child(
                        svg()
                            .path("arrow-right")
                            .size(px(12.))
                            .text_color(palette.muted()),
                    );
                }
                row = row.child(
                    div()
                        .h(crate::theme::text_px(24.))
                        .px(px(10.))
                        .rounded_full()
                        .bg(if ci == 0 {
                            palette.primary_soft()
                        } else {
                            palette.fill()
                        })
                        .flex()
                        .items_center()
                        .text_xs()
                        .font_weight(if ci == 0 {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if ci == 0 {
                            palette.accent()
                        } else {
                            palette.ink()
                        })
                        .child(crate::emoji::text(node)),
                );
            }
            row.into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .child(render_action_capsule(&action, palette))
                .into_any_element()
        };

        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.muted())
                        .child("执行动作与代理链"),
                )
                .child(chain_el),
        );

        let copy_str = copy_payload.clone();
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.muted())
                                .child("原始规则"),
                        )
                        .child(
                            div()
                                .id("rule-inspect-copy")
                                .cursor_pointer()
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .hover(|s| s.bg(palette.fill()))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent())
                                .child("复制")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_str.clone(),
                                    ));
                                    this.message("已复制原始规则".into(), false, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .rounded(px(10.))
                        .bg(palette.fill())
                        .px(px(10.))
                        .py(px(8.))
                        .font_family("Consolas")
                        .text_xs()
                        .text_color(palette.muted())
                        .child(copy_payload),
                ),
        );

        let max_h = (f32::from(window.viewport_size().height) * 0.8).max(260.);
        let card = popover_card(palette, tint)
            .id("rule-inspect-card")
            .w(px(580.))
            .max_w_full()
            .max_h(px(max_h))
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .h(crate::theme::text_px(22.))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .bg(palette.fill())
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.muted())
                                    .child(if is_final {
                                        "最终回退".to_owned()
                                    } else {
                                        format!("#{:02}", inspect.index + 1)
                                    }),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.ink())
                                    .child("规则详情"),
                            )
                            .when(inspect_disabled, |el| {
                                el.child(
                                    div()
                                        .h(crate::theme::text_px(20.))
                                        .px(px(7.))
                                        .rounded_full()
                                        .bg(palette.fill())
                                        .flex()
                                        .items_center()
                                        .text_size(crate::theme::text_px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.muted())
                                        .child("已禁用"),
                                )
                            }),
                    )
                    .child(dialog::keyboard_action(
                        div()
                            .id("rule-inspect-close")
                            .cursor_pointer()
                            .p_2()
                            .child(
                                svg()
                                    .path("close-detail")
                                    .size(px(12.))
                                    .text_color(palette.muted()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.apply(Action::CloseRuleInspect, cx);
                            })),
                        Action::CloseRuleInspect,
                        cx,
                    )),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .vertical_scrollbar(&inspect.scroll),
            );

        Some(div().absolute().inset_0().size_full().child(dialog::surface(
            "rule-inspect-pop",
            self.page_dialog("rules-inspect", Action::CloseRuleInspect, cx),
            card,
            580.,
            leaving,
            cx,
        )))
    }

    fn rule_provider_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let (detail, leaving) = match (&self.rule_browser.detail, &self.leaving_dialog) {
            (Some(detail), _) => (detail, false),
            (None, Some((_, dialog::LeavingDialog::Rule(detail)))) => (detail, true),
            _ => return None,
        };
        let tint = self.glass_tint;
        let palette = crate::theme::Palette::modal(cx);
        let uses = self
            .rules
            .iter()
            .enumerate()
            .filter(|(idx, r)| {
                self.rule_browser.rule_tags(*idx, r["payload"].as_str().unwrap_or(""))
                    .contains(&detail.tag)
            })
            .map(|(i, r)| (i + 1, parse_rule_action(r).summary_label()))
            .collect::<Vec<_>>();
        let detail_uses = match uses.as_slice() {
            [] => None,
            [(i, target)] => Some(format!("用于第 {i} 条规则 → {target}")),
            other => Some(format!(
                "用于第 {} 条规则",
                other
                    .iter()
                    .map(|u| u.0.to_string())
                    .collect::<Vec<_>>()
                    .join("、")
            )),
        };
        Some(div().absolute().inset_0().size_full().when_some(
            Some(detail),
            |el, d| {
                let metadata = self
                    .providers
                    .iter()
                    .find(|(name, _)| name == &d.tag)
                    .map(|p| &p.1);
                let vehicle = metadata
                    .and_then(|p| p["vehicleType"].as_str())
                    .unwrap_or("");
                let icon = match vehicle.to_lowercase().as_str() {
                    "remote" | "http" => "remote",
                    "inline" => "inline",
                    _ => "file",
                };
                let meta = metadata
                    .map(|p| {
                        let updated = super::format_rfc3339_relative(
                            p["updatedAt"].as_str().unwrap_or(""),
                        );
                        [
                            vehicle_label(vehicle),
                            format_label(p["behavior"].as_str().unwrap_or("")),
                            format!("{} 条", p["ruleCount"].as_u64().unwrap_or(0)),
                            if updated.is_empty() {
                                String::new()
                            } else {
                                format!("更新于 {updated}")
                            },
                        ]
                        .into_iter()
                        .filter(|v| !v.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ")
                    })
                    .unwrap_or_default();
                let mut card = popover_card(palette, tint)
                    .id("rule-dialog-card")
                    .w(px(672.))
                    .max_w_full()
                    .h(px(f32::from(window.viewport_size().height) * 0.8))
                    .max_h_full()
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(svg().path(icon).size(px(20.)).text_color(palette.muted()))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .child(crate::emoji::text(d.tag.clone())),
                            )
                            .child(dialog::keyboard_action(
                                div()
                                    .id("rule-modal-close")
                                    .cursor_pointer()
                                    .p_2()
                                    .child(
                                        svg()
                                            .path("close-detail")
                                            .size(px(12.))
                                            .text_color(palette.muted()),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply(Action::CloseRuleDetail, cx)
                                    })),
                                Action::CloseRuleDetail,
                                cx,
                            )),
                    )
                    .child(div().text_xs().text_color(palette.muted()).child(meta))
                    .when_some(detail_uses, |e, uses| {
                        e.child(div().text_xs().child(crate::emoji::text(uses)))
                    })
                    .child(d.search.clone())
                    .when(d.source_fallback, |e| {
                        e.child(div().text_xs().text_color(palette.muted()).child(SOURCE_NOTICE))
                    })
                    .when_some(d.source.as_ref().filter(|_| d.query.is_empty()), |e, source| {
                        e.child(div().text_xs().text_color(palette.muted()).child(source.clone()))
                    })
                    .when(!d.match_status.is_empty(), |e| {
                        e.child(
                            div()
                                .text_xs()
                                .text_color(palette.accent())
                                .child(d.match_status.clone()),
                        )
                    });
                if d.status.is_empty() && d.type_counts.len() > 1 {
                    let mut chips = div().flex().flex_wrap().items_center().gap(px(6.));
                    let all_active = d.active_type.is_none();
                    chips = chips.child(
                        div()
                            .id("rule-detail-type-all")
                            .h(crate::theme::text_px(24.))
                            .px(px(10.))
                            .rounded_full()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_xs()
                            .when(all_active, |el| {
                                el.bg(palette.primary_soft())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.accent())
                            })
                            .when(!all_active, |el| {
                                el.bg(palette.fill())
                                    .text_color(palette.muted())
                                    .hover(|s| s.bg(palette.fill_strong()))
                            })
                            .child("全部")
                            .child(
                                div()
                                    .text_size(crate::theme::text_px(11.))
                                    .opacity(0.75)
                                    .child(format_count(d.entries.len() as u64)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_rule_detail_type(None, cx);
                            })),
                    );
                    for (idx, (rule_type, count)) in d.type_counts.iter().enumerate() {
                        let active = d.active_type.as_deref() == Some(rule_type.as_str());
                        let (pill_bg, pill_fg) = rule_type_badge_colors(rule_type, palette);
                        let label = field_label(rule_type).unwrap_or(rule_type).to_owned();
                        let selected = rule_type.clone();
                        chips = chips.child(
                            div()
                                .id(("rule-detail-type", idx))
                                .h(crate::theme::text_px(24.))
                                .px(px(10.))
                                .rounded_full()
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .text_xs()
                                .when(active, |el| {
                                    el.bg(pill_bg)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pill_fg)
                                })
                                .when(!active, |el| {
                                    el.bg(palette.fill())
                                        .text_color(palette.muted())
                                        .hover(|s| s.bg(palette.fill_strong()))
                                })
                                .child(label)
                                .child(
                                    div()
                                        .text_size(crate::theme::text_px(11.))
                                        .opacity(0.75)
                                        .child(format_count(*count as u64)),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_rule_detail_type(Some(selected.clone()), cx);
                                })),
                        );
                    }
                    card = card.child(chips);
                }
                if !d.status.is_empty() {
                    card = card.child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_sm()
                            .text_color(palette.muted())
                            .child(d.status.clone()),
                    );
                } else if d.shown.is_empty() {
                    card = card.child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_sm()
                            .text_color(palette.muted())
                            .child(if d.entries.is_empty() {
                                "这个规则提供商没有规则".into()
                            } else if !d.query.is_empty() {
                                format!("没有包含“{}”的条目", d.query)
                            } else {
                                "没有符合条件的条目".into()
                            }),
                    );
                } else {
                    card = card.child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .rounded(px(14.))
                            .bg(palette.fill())
                            .p(px(4.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .relative()
                                    .top(self.overscroll_offset(scrolling::ScrollTarget::RuleDetail))
                                    .size_full()
                                    .child(
                                        uniform_list(
                                            "rule-detail-entries",
                                            d.shown.len(),
                                            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                                                let p = crate::theme::Palette::modal(cx);
                                                let row_h = f32::from(
                                                    crate::theme::text_px(30.)
                                                        .to_pixels(window.rem_size()),
                                                );
                                                let d = match (
                                                    &this.rule_browser.detail,
                                                    &this.leaving_dialog,
                                                ) {
                                                    (Some(d), _) => d,
                                                    (
                                                        None,
                                                        Some((_, dialog::LeavingDialog::Rule(d))),
                                                    ) => d,
                                                    _ => return Vec::new(),
                                                };
                                                range
                                                    .filter_map(|pos| {
                                                        let item =
                                                            d.entries.get(*d.shown.get(pos)?)?;
                                                        let group_break = pos > 0
                                                            && d.entries[d.shown[pos - 1]].rule_type
                                                                != item.rule_type;
                                                        let (pill_bg, pill_fg) =
                                                            rule_type_badge_colors(
                                                                &item.rule_type,
                                                                p,
                                                            );
                                                        let label = field_label(&item.rule_type)
                                                            .unwrap_or(&item.rule_type)
                                                            .to_owned();
                                                        let copy_value = item.value.clone();
                                                        Some(
                                                            div()
                                                                .opacity(
                                                                    scrolling::list_row_opacity(
                                                                        &d.scroll, pos, row_h, cx,
                                                                    ),
                                                                )
                                                                .w_full()
                                                                .h(crate::theme::text_px(30.))
                                                                .when(group_break, |el| {
                                                                    el.border_t_1()
                                                                        .border_color(p.line())
                                                                })
                                                                .child(
                                                                    div()
                                                                        .id((
                                                                            "rule-detail-row",
                                                                            pos,
                                                                        ))
                                                                        .size_full()
                                                                        .px(px(8.))
                                                                        .rounded(px(10.))
                                                                        .cursor_pointer()
                                                                        .hover(|s| s.bg(p.hover()))
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(10.))
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  _,
                                                                                  cx| {
                                                                                cx.write_to_clipboard(
                                                                                    ClipboardItem::new_string(
                                                                                        copy_value
                                                                                            .clone(),
                                                                                    ),
                                                                                );
                                                                                this.message(
                                                                                    format!(
                                                                                        "已复制 {copy_value}"
                                                                                    ),
                                                                                    false,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        ))
                                                                        .child(
                                                                            div()
                                                                                .w(crate::theme::text_px(
                                                                                    72.,
                                                                                ))
                                                                                .h(crate::theme::text_px(
                                                                                    20.,
                                                                                ))
                                                                                .flex_none()
                                                                                .px(px(6.))
                                                                                .rounded(px(6.))
                                                                                .bg(pill_bg)
                                                                                .flex()
                                                                                .items_center()
                                                                                .justify_center()
                                                                                .text_size(
                                                                                    crate::theme::text_px(
                                                                                        11.,
                                                                                    ),
                                                                                )
                                                                                .font_weight(
                                                                                    FontWeight::MEDIUM,
                                                                                )
                                                                                .text_color(pill_fg)
                                                                                .child(
                                                                                    div()
                                                                                        .truncate()
                                                                                        .child(
                                                                                            label,
                                                                                        ),
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .flex_1()
                                                                                .min_w_0()
                                                                                .truncate()
                                                                                .font_family(
                                                                                    "Consolas",
                                                                                )
                                                                                .text_xs()
                                                                                .text_color(p.ink())
                                                                                .child(
                                                                                    item.value
                                                                                        .clone(),
                                                                                ),
                                                                        ),
                                                                ),
                                                        )
                                                    })
                                                    .collect::<Vec<_>>()
                                            }),
                                        )
                                        .track_scroll(&d.scroll)
                                        .size_full(),
                                    ),
                            )
                            .child(
                                self.smooth_scroll_capture(scrolling::ScrollTarget::RuleDetail, cx),
                            )
                            .vertical_scrollbar(&d.scroll),
                    );
                }
                if d.status.is_empty() {
                    card = card.child(div().text_xs().text_color(palette.muted()).child(
                        if d.query.is_empty() && d.active_type.is_none() {
                            format!("共 {} 条", format_count(d.entries.len() as u64))
                        } else {
                            format!(
                                "显示 {} / 共 {} 条",
                                format_count(d.shown.len() as u64),
                                format_count(d.entries.len() as u64)
                            )
                        },
                    ));
                }
                el.child(dialog::surface(
                    "rule-details-pop",
                    self.page_dialog("rules-detail", Action::CloseRuleDetail, cx),
                    card,
                    672.,
                    leaving,
                    cx,
                ))
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ClausePart, format_compact_count, is_rule_disabled,
        parse_condition_clauses, rule_uuid,
    };
    use serde_json::json;
    use std::collections::HashMap;

    fn eval_rule_for_lookup(rule: &serde_json::Value, q: &str, sets: &HashMap<String, super::ProviderMatch>) -> bool {
        super::rule_lookup::evaluate(rule, q, sets, &Default::default()) == Some(true)
    }

    fn configured_regex(patterns: serde_json::Value, payload: &str, q: &str) -> bool {
        let mut originals = super::rule_lookup::Originals::default();
        originals.collect(&json!({"rules": [{"domain_regex":patterns}]}));
        super::rule_lookup::evaluate(&json!({"payload":payload}), q, &HashMap::new(), &originals) == Some(true)
    }

    #[test]
    fn parses_compound_clauses_and_negation() {
        let rule = json!({
            "payload": "!(rule_set=geosite-cn) && port=[80 443] && network=tcp"
        });
        let clauses = parse_condition_clauses(&rule, None);
        assert_eq!(
            clauses,
            vec![
                ClausePart::RuleSets {
                    negated: true,
                    sets: vec![("geosite-cn".into(), "geosite-cn".into())],
                },
                ClausePart::Op("且"),
                ClausePart::Item {
                    negated: false,
                    label: Some("端口"),
                    values: vec!["80".into(), "443".into()],
                    mono: true,
                },
                ClausePart::Op("且"),
                ClausePart::Item {
                    negated: false,
                    label: Some("网络"),
                    values: vec!["TCP".into()],
                    mono: false,
                },
            ]
        );
    }

    #[test]
    fn rule_lookup_uses_the_service_directory_and_readable_config() {
        let dir = tempfile::tempdir().unwrap();
        let protected = dir.path().join("private.json");
        let source = dir.path().join("source.json");
        let snapshot = crate::service::Snapshot {
            core: dir.path().join("runtime.exe"),
            config: protected.clone(),
            working_dir: dir.path().to_string_lossy().into_owned(),
            source_core: dir.path().join("source.exe"),
            source_config: source.clone(),
            config_pending: false,
        };
        assert!(super::service_rule_paths(snapshot.clone()).is_err());
        std::fs::write(&source, r#"{"route":{"rule_set":[{"tag":"test","type":"inline","rules":[{"domain":"a.test"}]}]}}"#).unwrap();
        let paths = super::service_rule_paths(snapshot.clone()).unwrap();
        assert!(paths.source_fallback);
        assert_eq!(paths.dir, snapshot.working_dir);
        assert!(singboard_core::commands::srs::srs_match_provider(paths.dir, paths.config, paths.core, "test".into(), "a.test".into()).unwrap());
        std::fs::write(&protected, "{}").unwrap();
        let paths = super::service_rule_paths(snapshot).unwrap();
        assert!(!paths.source_fallback);
        assert_eq!(paths.config, protected.to_string_lossy());
    }

    #[test]
    fn lookup_keeps_regex_classes_and_negated_groups() {
        let sets = HashMap::new();
        let matches = |payload: &str, query: &str| eval_rule_for_lookup(&json!({"payload": payload}), query, &sets);
        let pattern = r"domain_regex=[0-9]+\.example\.com$";
        assert!(matches(pattern, "12.example.com"));
        assert!(!matches(pattern, "0-9.org"));
        let mixed = r"domain_regex=[0-9]+\.example\.com$ domain=[a.test b.test]";
        assert!(matches(mixed, "12.example.com"));
        assert!(matches(mixed, "b.test"));
        assert!(!matches(mixed, "z.test"));
        assert!(configured_regex(json!([r"^api[0-9]+\.example\.com$", r"^foo\.example\.com$"]), r"domain_regex=[^api[0-9]+\.example\.com$ ^foo\.example\.com$]", "foo.example.com"));
        assert!(matches(r"domain_regex=(?i)^FOO\.example\.com$", "foo.example.com"));
        assert!(matches("domain_regex=[0-9]", "api5.test"));
        assert!(!matches("domain_regex=[0-9]", "foo.test"));
        assert!(matches("domain=[a.test b.test c.test...]", "c.test"));
        assert!(!matches("!(domain=[a.test b.test c.test...])", "other.test"));
        assert!(matches("!(domain=a.test || domain=b.test)", "z.test"));
        assert!(!matches("!(domain=a.test || domain=b.test)", "b.test"));
        assert!(!matches("!(domain=a.test || rule_set=unknown)", "z.test"));
        assert!(matches("!(domain=a.test && domain=b.test) && domain=z.test", "z.test"));
    }

    #[test]
    fn domain_lookup_groups_destination_items() {
        let rule = json!({ "payload": "domain=exact.net domain_suffix=.example.com ip_cidr=10.0.0.0/8" });
        let sets = HashMap::new();
        assert!(eval_rule_for_lookup(&rule, "exact.net", &sets));
        assert!(eval_rule_for_lookup(&rule, "www.example.com", &sets));
        assert!(eval_rule_for_lookup(&rule, "10.0.0.1", &sets));
        let suffix = json!({ "payload": "domain_suffix=.example.com" });
        assert!(!eval_rule_for_lookup(&suffix, "example.com", &sets));
    }

    #[test]
    fn evaluates_domain_ip_and_rule_set_lookup() {
        let mut matched = HashMap::new();
        matched.insert("geosite-cn".to_owned(), super::ProviderMatch { matched: true, ..Default::default() });

        let suffix_rule = json!({ "payload": "domain_suffix=[openai.com claude.ai]" });
        assert!(eval_rule_for_lookup(&suffix_rule, "api.openai.com", &matched));
        assert!(!eval_rule_for_lookup(&suffix_rule, "evilopenai.com", &matched));

        let cidr_rule = json!({ "payload": "ip_cidr=[10.0.0.0/8 192.168.1.0/24]" });
        assert!(eval_rule_for_lookup(&cidr_rule, "192.168.1.42", &matched));
        assert!(!eval_rule_for_lookup(&cidr_rule, "192.168.2.1", &matched));

        let neg_rule = json!({ "payload": "!(rule_set=geosite-cn)" });
        assert!(!eval_rule_for_lookup(&neg_rule, "www.google.com", &HashMap::new()));
        assert!(!eval_rule_for_lookup(&neg_rule, "www.baidu.com", &matched));
        matched.insert("geosite-cn".into(), super::ProviderMatch::default());
        assert!(eval_rule_for_lookup(&neg_rule, "www.google.com", &matched));
    }

    #[test]
    fn formats_compact_provider_counts() {
        assert_eq!(format_compact_count(248), "248");
        assert_eq!(format_compact_count(1420), "1.4k");
        assert_eq!(format_compact_count(38420), "38.4k");
        assert_eq!(format_compact_count(12000), "12k");
    }

    #[test]
    fn detects_rule_uuid_and_disabled_state() {
        let standard = json!({ "type": "default", "payload": "domain=example.com", "proxy": "direct" });
        assert_eq!(rule_uuid(&standard), None);
        assert!(!is_rule_disabled(&standard));

        let blank_uuid = json!({ "uuid": "   ", "disabled": false });
        assert_eq!(rule_uuid(&blank_uuid), None);
        assert!(!is_rule_disabled(&blank_uuid));

        let ref1nd_enabled = json!({ "uuid": "550e8400-e29b-41d4-a716-446655440000" });
        assert_eq!(rule_uuid(&ref1nd_enabled), Some("550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_rule_disabled(&ref1nd_enabled));

        let ref1nd_disabled = json!({ "uuid": "550e8400-e29b-41d4-a716-446655440000", "disabled": true });
        assert_eq!(rule_uuid(&ref1nd_disabled), Some("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_rule_disabled(&ref1nd_disabled));
    }

    #[test]
    fn lookup_handles_regex_classes_and_incomplete_summaries() {
        let matches = |payload: &str, query: &str| eval_rule_for_lookup(&json!({"payload":payload}), query, &HashMap::new());
        assert!(configured_regex(json!("[^a b]"), "domain_regex=[^a b]", "ccc"));
        assert!(configured_regex(json!("[a-z 0-9]"), "domain_regex=[a-z 0-9]", "abc.test"));
        assert!(!matches("domain_regex=[foo b]", "fox.test"));
        assert!(!matches("!(domain_regex=[a b c])", "zzz.zzz"));
        assert!(!matches("!(domain_regex=[a-b c d])", "zzz.zzz"));
        assert!(!configured_regex(json!([r"foo\.test",r"bar\.test"]), r"domain_regex=[foo\.test bar\.test]", "zzz.com"));
        assert!(configured_regex(json!([r"foo\.test",r"bar\.test"]), r"domain_regex=[foo\.test bar\.test]", "bar.test"));
        let outer = json!({"payload":"domain=a.test domain_suffix=.test && network=tcp"});
        let parts = parse_condition_clauses(&outer, None);
        assert!(matches!(parts.as_slice(), [ClausePart::Op("（"), _, ClausePart::Op("或"), _, ClausePart::Op("）"), ClausePart::Op("且"), _]));
        assert!(!configured_regex(json!("[^a b]"), "domain_regex=[^a b]", "aaa"));
        assert!(!matches("!(domain_regex=[^aaa$ ^bbb$ ^ccc$])", "ddd"));
        assert!(configured_regex(json!(["^aaa$", "^bbb$", "^ccc$"]), "domain_regex=[^aaa$ ^bbb$ ^ccc$]", "bbb"));
        let clauses = parse_condition_clauses(&json!({"payload":"!(domain=a.test domain_suffix=.test)"}), None);
        assert!(matches!(clauses.as_slice(), [ClausePart::Op("非（"), _, ClausePart::Op("或"), _, ClausePart::Op("）")]));
    }

    #[test]
    fn only_single_default_provider_merges_with_outer_destinations() {
        let rule = json!({"payload":"domain=a.test rule_set=b"});
        for (domain, hit, mergeable, expected) in [
            ("b.test", true, true, true), ("a.test", false, true, true),
            ("b.test", true, false, false), ("a.test", false, false, false),
            ("c.test", false, true, false),
        ] {
            let hits = HashMap::from([("b".into(), super::ProviderMatch { matched: hit, mergeable, ..Default::default() })]);
            assert_eq!(eval_rule_for_lookup(&rule, domain, &hits), expected);
            let mut relations = HashMap::new();
            super::rule_lookup::evaluate_with_relations(&rule, "10.1.2.3", &hits, &Default::default(), &mut relations);
            let clauses = parse_condition_clauses(&rule, Some(&relations));
            assert!(clauses.contains(&ClausePart::Op(if mergeable { "或" } else { "且" })));
        }
    }

    #[test]
    fn ambiguous_regex_summaries_are_not_definitive() {
        let matches = |payload: &str, q: &str| eval_rule_for_lookup(&json!({"payload":payload}), q, &HashMap::new());
        assert!(!matches("domain_regex=[^foo bar]", "zzz.test"));
        assert!(!matches("!(domain_regex=[^foo bar])", "zzz.test"));
        assert!(configured_regex(json!("[a-z 0-9_]"), "domain_regex=[a-z 0-9_]", "abc.test"));
        assert!(!matches("!(domain_regex=[^foo bar$ ^x$ ^y$])", "hidden.test"));
    }

    #[test]
    fn regex_anchors_and_private_addresses_use_core_semantics() {
        let matches = |payload: &str, q: &str| eval_rule_for_lookup(&json!({"payload":payload}), q, &HashMap::new());
        assert!(matches(r"domain_regex=\Afoo\.test\z", "foo.test"));
        assert!(!matches("ip_is_private=true", "0.1.2.3"));
        assert!(matches("ip_is_private=true", "0.0.0.0"));
        assert!(!matches("!(domain_regex=(?=bad))", "other.test"));
    }

    #[test]
    fn source_sets_and_unavailable_sets_do_not_create_matches() {
        let rule = json!({"payload":"domain=a.test rule_set=b", "rule_set_ip_cidr_match_source":true});
        let hits = HashMap::from([("b".into(), super::ProviderMatch { matched: true, mergeable: true, depends_on_cidr: true })]);
        assert!(!eval_rule_for_lookup(&rule, "10.1.2.3", &hits));
        assert!(!eval_rule_for_lookup(&json!({"payload":"!(domain=a.test rule_set=b)"}), "b.test", &HashMap::new()));
    }

    #[test]
    fn direct_cidr_queries_test_range_intersection() {
        for (cidr, q, matches) in [
            ("10.2.0.0/16", "10.0.0.0/8", true),
            ("10.0.0.0/8", "10.1.0.0/16", true),
            ("10.2.0.0/16", "10.1.0.0/16", false),
            ("2001:db8:1::/48", "2001:db8::/32", true),
            ("2001:db8:1::/48", "2001:db9::/32", false),
        ] {
            assert_eq!(eval_rule_for_lookup(&json!({"payload":format!("ip_cidr={cidr}")}), q, &HashMap::new()), matches);
        }
    }

    #[test]
    fn provider_hit_remains_visible_when_the_route_is_unknown() {
        let mut browser = super::RuleBrowser::default();
        let rule = json!({"payload":"network=tcp rule_set=b","proxy":"route(foo)"});
        browser.matched.insert("b".into(), super::ProviderMatch { matched: true, ..Default::default() });
        browser.references = super::rule_lookup::search(None, &[], std::slice::from_ref(&rule), "foo.test").references;
        browser.decisions.push(super::rule_lookup::evaluate(&rule, "foo.test", &browser.matched, &Default::default()));
        assert!(browser.matches_query(0, &rule, "foo.test"));
        assert!(browser.trace(&[rule], "foo.test").winner.is_none());
    }

    #[test]
    fn only_unknown_terminal_rules_block_a_later_route() {
        let mut browser = super::RuleBrowser::default();
        browser.decisions = vec![None, Some(true)];
        for (action, expected) in [("route-options", Some(1)), ("sniff", Some(1)), ("reject", None)] {
            let rules = [json!({"proxy":action}), json!({"proxy":"route(foo)"})];
            let trace = browser.trace(&rules, "foo.test");
            assert_eq!(trace.winner, expected);
            assert!(trace.passed.is_empty());
        }
    }

    #[test]
    fn provider_references_must_be_conditions() {
        for body in ["domain_regex=^rule_set=b", "domain_regex=(rule_set=b)"] {
            assert!(super::rule_lookup::rule_set_tags(body, None).is_empty());
        }
        assert_eq!(super::rule_lookup::rule_set_tags("!(network=tcp && (rule_set=[a b] || rule_set=c))", None), ["a", "b", "c"]);
    }

    #[test]
    fn source_cidr_labels_distinguish_each_use_of_the_same_set() {
        let hits = HashMap::from([("b".into(), super::ProviderMatch {
            matched: true, mergeable: true, depends_on_cidr: true,
        })]);
        for (source, label) in [(Some(true), "且"), (Some(false), "或"), (None, "关联")] {
            let rule = json!({"payload":"domain=a.test rule_set=b", "rule_set_ip_cidr_match_source":source});
            let mut relations = HashMap::new();
            super::rule_lookup::evaluate_with_relations(&rule, "10.1.2.3", &hits, &Default::default(), &mut relations);
            let clauses = parse_condition_clauses(&rule, Some(&relations));
            assert!(clauses.contains(&ClausePart::Op(label)));
        }
    }

    #[test]
    fn rule_refresh_restarts_the_active_query_only_for_a_changed_list() {
        let query = "api.example.com";
        for in_flight in [false, true] {
            let mut browser = super::RuleBrowser::default();
            let mut rules = vec![json!({"payload":"domain_suffix=example.com"})];
            let criteria = || (query.to_owned(), vec![], false, 0);
            assert_eq!(browser.update_search(&mut rules, None, criteria()), (false, true));
            browser.searching = in_flight;
            if !in_flight {
                browser.decisions = super::rule_lookup::search(None, &[], &rules, query).decisions;
                assert!(browser.matches_query(0, &rules[0], query));
            }
            let mut next = rules.clone();
            assert_eq!(browser.update_search(&mut rules, Some(next.clone()), criteria()), (false, false));
            assert_eq!(browser.searching, in_flight);
            next.push(json!({"payload":"domain=other.test"}));
            assert_eq!(browser.update_search(&mut rules, Some(next), criteria()), (true, true));
            assert!(browser.searching);
            assert!(browser.decisions.is_empty());
            browser.decisions = super::rule_lookup::search(None, &[], &rules, query).decisions;
            assert_eq!(browser.decisions, [Some(true), Some(false)]);
            assert!(browser.matches_query(0, &rules[0], query));
            assert!(!browser.matches_query(1, &rules[1], query));
        }
    }

    #[test]
    fn explicit_refresh_supersedes_an_older_silent_read_and_follows_the_selected_rule() {
        let mut browser = super::RuleBrowser::default();
        let silent = browser.begin_read();
        let manual = browser.begin_read();
        assert!(browser.current_read(manual));
        assert!(!browser.current_read(silent));
        let rule = json!({"uuid":"b", "payload":"domain=a.test rule_set=b"});
        browser.inspect = Some(super::RuleInspect {
            index: 0, rule: rule.clone(), scroll: super::ScrollHandle::new(),
        });
        assert!(browser.sync_inspect(&[json!({"uuid":"a"}), rule]).is_none());
        assert_eq!(browser.inspect.as_ref().unwrap().index, 1);
        assert!(browser.sync_inspect(&[json!({"uuid":"a"})]).is_some());
        assert!(browser.inspect.is_none());
    }
}
