use crate::{
    commands::config::{DetectedRuntimeFiles, Runtime},
    profiles::{self, Store},
    root,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Command {
    CoreProgressState,
    CancelCoreUpdate {
        #[serde(default)]
        ticket: String,
    },
    NetworkOverview,
    NetworkCacheLoad {
        endpoint: String,
        #[serde(default)]
        core_started_at: Option<u64>,
    },
    NetworkCacheClear,
    NetworkDirect {
        #[serde(default)]
        endpoint: String,
    },
    NetworkProxy {
        #[serde(default)]
        endpoint: String,
        #[serde(default)]
        fingerprint: String,
        #[serde(default)]
        reset_cooldown: bool,
    },
    NetworkSites {
        #[serde(default)]
        endpoint: String,
    },
    RootServiceStatus,
    RootServiceSync,
    ConnectionGeo { ip: String },
    RuleEntries { tag: String },
    RuleMatches {
        tags: Vec<String>,
        query: String,
        #[serde(default)]
        rules: Vec<Value>,
        #[serde(default)]
        remote: bool,
    },
    SetGlassTint {
        tint: f32,
    },
    SetFontScale {
        scale: f32,
    },
    Format {
        text: String,
    },
    Modules {
        text: String,
    },
    Tool {
        action: String,
        values: crate::tools::Values,
        ticket: Option<String>,
    },
    Preferences,
    SelectEndpoint {
        id: String,
    },
    CheckUpdate { installed_apk: Option<std::path::PathBuf> },
    SetProxySort { enabled: bool },
    SetProxyGroupOpen { group: String, open: bool },
    SetTailscaleGroupCollapsed { group: String, collapsed: bool },
    UpdateProgress,
    CancelUpdate { ticket: String },
    DnsLookup { domain: String, record: String, server: Option<String>, geo: bool },
    RemoveDnsHistory { domain: String },
    SetDnsGeo { enabled: bool },
    DownloadUpdate {
        version: String,
        #[serde(default)]
        ticket: String,
    },
    List,
    Add {
        name: String,
        url: String,
        hours: u32,
    },
    Update {
        id: String,
        name: String,
        url: String,
        hours: u32,
    },
    Refresh {
        id: String,
    },
    Preview { id: String },
    FinishPreview { ticket: String, apply: bool },
    Due,
    Remove {
        id: String,
    },
    Open {
        id: String,
    },
    Backup {
        id: String,
    },
    Save {
        id: String,
        expected: String,
        text: String,
    },
    Validate {
        text: String,
    },
    RootOpen,
    RootBackup {
        path: String,
    },
    RootCheck {
        path: String,
        text: String,
    },
    RootSave {
        path: String,
        expected: String,
        text: String,
    },
}

pub(crate) async fn detect_runtime(workdir: &str) -> Result<(DetectedRuntimeFiles, Option<Runtime>), String> {
    use crate::commands::{config, service};
    if !Path::new(workdir).is_absolute() || workdir.chars().any(char::is_control) {
        return Err("请输入有效的绝对路径".into());
    }
    let files = config::detect_runtime_files(Some(workdir.into())).await?;
    let (core, config) = files.selected_paths()?;
    let (core, config) = (core.to_owned(), config.to_owned());
    let status = service::query_status().await?;
    let registration = match status.state.as_str() {
        "running" => {
            let rt = tokio::task::spawn_blocking(runtime_files).await.map_err(|e| e.to_string())??;
            if rt.dir != files.base_dir || rt.core != core || rt.config != config {
                return Err("核心正在运行，请先停止核心再切换工作目录或配置".into());
            }
            None
        }
        "stopped" | "not_installed" => files.found.then(|| Runtime { core, config, dir: files.base_dir.clone() }),
        _ => return Err("无法确认核心状态，请稍后重新识别工作目录".into()),
    };
    Ok((files, registration))
}

async fn root_action(
    dir: &Path,
    action: &str,
    v: &crate::tools::Values,
) -> Result<crate::tools::Reply, String> {
    use crate::{
        commands::{config, service},
        settings::Settings,
        tools::{Reply, value},
    };
    if action == "root_disable" {
        Settings::edit(dir, |p| {
            p.native_root_enabled = false;
            Ok(())
        })?;
        root::set_enabled(false);
        return Ok(Reply::saved("已切换到远程模式"));
    }
    if action == "root_enable" {
        if !root::probe() {
            return Err("无法取得 Root 权限".into());
        }
        let previous = Settings::load(dir)?;
        root::set_enabled(true);
        let result = service::save_selection(previous.root_install_pending, false, || Settings::edit(dir, |p| {
            p.native_root_enabled = true;
            Ok(())
        })).await;
        if result.is_err() {
            root::set_enabled(previous.native_root_enabled);
        }
        result?;
        return Ok(Reply::saved("Root 模式已启用"));
    }
    if !Settings::load(dir)?.native_root_enabled {
        return Err("请先启用 Root 模式".into());
    }
    root::set_enabled(true);
    match action {
        "root_detect" => {
            let (files, registration) = detect_runtime(value(v, "workdir").trim()).await?;
            service::save_detected(!files.found, registration.as_ref(), || Settings::edit(dir, |p| files.save_selection(p))).await?;
            let note = if !files.found {
                "\n尚未安装核心，可在核心更新中下载安装。原开机启动将在新核心登记后恢复"
            } else if registration.is_some() {
                "\n服务脚本已同步"
            } else { "" };
            let work = &files.base_dir;
            let (core, config) = files.selected_paths()?;
            Ok(Reply::saved(format!(
                "工作目录：{work}\n核心：{core}\n配置：{config}{note}"
            )))
        }
        "root_status" => {
            let s = json!(service::service_status().await?);
            Ok(Reply::text(format!(
                "{} · PID {}\n运行 {} 秒 · CPU {}% · 内存 {} MiB\n开机启动：{}",
                s["state"].as_str().unwrap_or("unknown"),
                s["pid"]
                    .as_u64()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into()),
                s["uptimeSeconds"].as_u64().unwrap_or_default(),
                s["cpuPercent"]
                    .as_f64()
                    .map(|v| format!("{v:.1}"))
                    .unwrap_or_else(|| "—".into()),
                s["memoryBytes"].as_u64().unwrap_or(0) / 1048576,
                if service::service_boot_hook_exists().await {
                    "开启"
                } else {
                    "关闭"
                }
            )))
        }
        "root_start" | "root_restart" => {
            let prefs = Settings::load(dir)?;
            let work = prefs.working_dir.trim();
            let core = prefs.singbox_path.trim();
            let cfg = prefs.config_path.trim();
            if !work.is_empty() && !core.is_empty() && !cfg.is_empty() {
                config::validate_config(core.into(), cfg.into(), Some(work.into())).await?;
                let needs_install = match tokio::task::spawn_blocking(runtime_files).await {
                    Ok(Ok(rt)) => rt.dir != work || rt.core != core || rt.config != cfg,
                    _ => true,
                };
                if needs_install || (prefs.root_install_pending && service::service_boot_paused().await) {
                    let runtime = Runtime::from_settings(&prefs)?;
                    service::service_install(&runtime, || finish_registration(dir, core, cfg)).await?;
                } else if prefs.root_install_pending {
                    finish_registration(dir, core, cfg)?;
                } else if service::service_boot_paused().await {
                    service::service_create_boot_hook().await?;
                }
            } else if let Ok(Ok(rt)) = tokio::task::spawn_blocking(runtime_files).await {
                config::validate_config(rt.core, rt.config, Some(rt.dir)).await?;
            }
            if action == "root_restart" {
                service::service_restart().await?;
            } else {
                service::service_start().await?;
            }
            Ok(Reply::text(
                crate::tools::readiness(&Settings::load(dir)?).await,
            ))
        }
        "root_stop" => {
            service::service_stop().await?;
            Ok(Reply::text("核心已停止"))
        }
        "root_boot_status" => Ok(Reply::text(if service::service_boot_paused().await {
            "paused"
        } else if service::service_boot_hook_exists().await {
            "on"
        } else {
            "off"
        })),
        "root_boot" => {
            let prefs = Settings::load(dir)?;
            if prefs.root_install_pending {
                return Err("请先安装核心并完成服务登记，再启用开机启动".into());
            }
            if !prefs.working_dir.trim().is_empty() && Runtime::from_settings(&prefs)? != runtime_files()? {
                return Err("已选工作目录与服务不一致，请先重新识别工作目录".into());
            }
            service::service_create_boot_hook().await?;
            Ok(Reply::text("已启用开机启动"))
        }
        "root_unboot" => {
            service::service_delete_boot_hook().await?;
            Ok(Reply::text("已取消开机启动"))
        }
        _ => Err("未知服务操作".into()),
    }
}

fn finish_registration(dir: &Path, core: &str, config: &str) -> Result<(), String> {
    crate::settings::Settings::edit(dir, |p| {
        if p.singbox_path != core || p.config_path != config {
            return Err("工作目录已变化，请重新识别工作目录".into());
        }
        p.root_install_pending = false;
        Ok(())
    })
}

pub(crate) async fn register_installed_core(dir: &Path, selected: &Runtime) -> Result<(), String> {
    let prefs = crate::settings::Settings::load(dir)?;
    if !prefs.native_root_enabled || !prefs.root_install_pending || Runtime::from_settings(&prefs)? != *selected {
        return Err("工作目录已变化，请重新识别工作目录".into());
    }
    crate::commands::service::service_install(selected, || {
        finish_registration(dir, &selected.core, &selected.config)
    }).await
}

pub(crate) async fn check_staged_core(
    core: String,
    target: String,
    selected: Option<&Runtime>,
) -> Result<Result<(), String>, String> {
    let rt = match selected {
        Some(selected) => selected.clone(),
        None => tokio::task::spawn_blocking(runtime_files).await.map_err(|e| e.to_string())??,
    };
    if rt.core != target {
        return Err("所选核心路径与已登记服务不一致，请先在设置中重新识别工作目录".into());
    }
    crate::commands::config::check_config(&core, &rt.config, Some(&rt.dir)).await
}

fn runtime_files() -> Result<Runtime, String> {
    registered_runtime()?.ok_or_else(|| "未安装 Singboard 服务".into())
}

fn registered_runtime() -> Result<Option<Runtime>, String> {
    root::set_enabled(true);
    let home = root::SERVICE_HOME;
    let env = root::run(&format!(
        "test -f {home}/singboard.sh || {{ echo __missing__; exit 0; }}\nif test -f {home}/service.env; then cat {home}/service.env; fi"
    ))?;
    if env.trim() == "__missing__" {
        return Ok(None);
    }
    let mut values = std::collections::HashMap::new();
    for line in env.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !matches!(key, "CONFIG" | "CORE" | "WORKDIR") {
            continue;
        }
        let value = value
            .strip_prefix('\'')
            .and_then(|v| v.strip_suffix('\''))
            .ok_or("服务路径格式错误")?
            .replace("'\\''", "'");
        if !Path::new(&value).is_absolute() || value.contains(['\n', '\0']) {
            return Err("服务路径无效".into());
        }
        values.insert(key, value);
    }
    let dir = values.remove("WORKDIR").unwrap_or_else(|| home.to_string());
    Ok(Some(Runtime {
        config: values
            .remove("CONFIG")
            .unwrap_or_else(|| format!("{dir}/config.json")),
        core: values
            .remove("CORE")
            .unwrap_or_else(|| format!("{dir}/sing-box")),
        dir,
    }))
}

fn runtime_files_with_fallback(prefs: &crate::settings::Settings) -> Result<Runtime, String> {
    editor_runtime(prefs).or_else(|_| Runtime::from_settings(prefs))
}

fn editor_runtime(prefs: &crate::settings::Settings) -> Result<Runtime, String> {
    if prefs.root_install_pending {
        root::set_enabled(true);
        Runtime::from_settings(prefs)
    } else {
        match registered_runtime()? {
            Some(runtime) => Ok(runtime),
            None => Runtime::from_settings(prefs),
        }
    }
}

fn root_document(runtime: &Runtime, backup: bool, expected: Option<&str>) -> Result<Value, String> {
    if expected.is_some_and(|p| p != runtime.config) {
        return Err("服务配置路径已变化，请重新打开".into());
    }
    let path = Path::new(&runtime.config);
    let previous = profiles::backup_path(path);
    let content = root::fs::read_to_string(if backup { &previous } else { path })?;
    Ok(json!({"path":runtime.config,"text":content,"backup":root::fs::is_file(&previous)}))
}

fn check_root_with_runtime(
    runtime: &Runtime,
    path: &str,
    text: &str,
    expected: Option<&str>,
    prefs: &crate::settings::Settings,
) -> Result<bool, String> {
    if runtime.config != path {
        return Err("服务配置路径已变化，请重新打开".into());
    }
    let target = root::quote(path);
    let dir = root::quote(&runtime.dir);
    let check = crate::commands::config::validation_script(&runtime.core, text, prefs)?;
    let parent = root::quote(
        Path::new(path)
            .parent()
            .and_then(Path::to_str)
            .ok_or("无效的配置目录")?,
    );
    let encoded = STANDARD.encode(text);
    let encoded = encoded
        .as_bytes()
        .chunks(76)
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let mut script = format!(
        "set -e\numask 077\ncd {dir}\ntmp=$(mktemp {parent}/.singboard-edit.XXXXXX)\nold=''\ntrap 'rm -f \"$tmp\"; if [ -n \"$old\" ]; then rm -f \"$old\"; fi' EXIT\nbase64 -d > \"$tmp\" <<'SINGBOARD_CONFIG'\n{}\nSINGBOARD_CONFIG\n{check}",
        encoded
    );
    if let Some(expected) = expected {
        let digest = format!("{:x}", Sha256::digest(expected.as_bytes()));
        let backup = root::quote(&format!("{path}.bak"));
        script.push_str(&format!("actual=$(sha256sum {target}); [ \"${{actual%% *}}\" = {digest} ] || {{ echo '配置已被其他程序修改'; exit 1; }}\ncmp -s \"$tmp\" {target} && exit 0\nold=$(mktemp {parent}/.singboard-backup.XXXXXX)\ncp -p {target} \"$old\" 2>/dev/null || cp {target} \"$old\""));
        script.push_str(&format!("\nchmod --reference={target} \"$tmp\" 2>/dev/null || chmod \"$(stat -c %a {target})\" \"$tmp\" 2>/dev/null || true\nchown \"$(stat -c %u:%g {target})\" \"$tmp\" 2>/dev/null || true\nmv -f \"$old\" {backup}\nmv -f \"$tmp\" {target}\n"));
    }
    let syntax_only = root::run(&script)?.lines().any(|line| line == "__json_only__");
    if expected.is_some() {
        root::fs::forget_shared(Path::new(path));
    }
    Ok(syntax_only)
}

fn validation_message(syntax_only: bool, saving: bool) -> Value {
    json!(if syntax_only && saving {
        "已保存，仅检查了 JSONC 语法，安装核心后请再次校验"
    } else if syntax_only {
        "JSONC 语法通过，安装核心后请再次校验"
    } else if saving {
        "已保存，重启核心后生效"
    } else {
        "sing-box 校验通过"
    })
}

static UPDATE_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn update_cancel() -> &'static tokio::sync::watch::Sender<String> {
    static CANCEL: std::sync::OnceLock<tokio::sync::watch::Sender<String>> = std::sync::OnceLock::new();
    CANCEL.get_or_init(|| tokio::sync::watch::channel(String::new()).0)
}

static PREVIEW: std::sync::Mutex<Option<(String, profiles::PreparedProfile)>> =
    std::sync::Mutex::new(None);

pub async fn request(dir: PathBuf, input: &str) -> Result<Value, String> {
    let store = Store::new(dir.join("subscriptions"));
    let op: Command = serde_json::from_str(input).map_err(|e| e.to_string())?;
    let _operation = match &op {
        Command::Tool { action, .. } if action == "setup" || action.starts_with("root_") => {
            Some(crate::commands::service::runtime_operation().await)
        }
        Command::RootServiceSync | Command::RootCheck { .. } | Command::RootSave { .. } => {
            Some(crate::commands::service::runtime_operation().await)
        }
        _ => None,
    };
    let prefs = crate::settings::Settings::load(&dir)?;
    if matches!(
        op,
        Command::RootOpen
            | Command::RootServiceStatus
            | Command::RootServiceSync
            | Command::RuleEntries { .. }
            | Command::RuleMatches { remote: false, .. }
            | Command::RootCheck { .. }
            | Command::RootSave { .. }
            | Command::RootBackup { .. }
    ) && !prefs.native_root_enabled
    {
        return Err("请先在设置中启用 Root 模式".into());
    }
    let syntax_only = std::sync::atomic::AtomicBool::new(false);
    let limited = || syntax_only.load(std::sync::atomic::Ordering::Relaxed);
    let syntax = |text: String| {
        let directory = dir.clone();
        let checked_syntax = &syntax_only;
        async move {
            let _operation = crate::commands::service::runtime_operation().await;
            let fallback_prefs = crate::settings::Settings::load(&directory)?;
            if fallback_prefs.native_root_enabled && !fallback_prefs.config_path.is_empty()
                && !fallback_prefs.singbox_path.is_empty() {
                let limited = tokio::task::spawn_blocking(move || {
                    let runtime = runtime_files_with_fallback(&fallback_prefs)?;
                    check_root_with_runtime(&runtime, &runtime.config, &text, None, &fallback_prefs)
                })
                .await
                .map_err(|e| e.to_string())??;
                checked_syntax.store(limited, std::sync::atomic::Ordering::Relaxed);
            }
            Ok::<(), String>(())
        }
    };
    let reading_backup = matches!(op, Command::Backup { .. });
    Ok(match op {
        Command::Format{text}=>json!(crate::editor::format(&text)?),
        Command::Modules{text}=>json!(crate::editor::modules(&text)?.into_iter().map(|(name,range)|json!({"name":name,"start":text[..range.start].encode_utf16().count(),"end":text[..range.end].encode_utf16().count()})).collect::<Vec<_>>()),
        Command::CoreProgressState=>json!(crate::core_actions::progress_state()),
        Command::CancelCoreUpdate{ticket}=>{
            let key = (!ticket.is_empty()).then_some(ticket.as_str());
            json!(crate::core_actions::cancel_update(key))
        }
        Command::NetworkOverview=>crate::tools::network_overview().await,
        Command::NetworkCacheLoad { endpoint, core_started_at } => {
            json!(crate::tools::load_network_cache(&dir, &endpoint, core_started_at))
        }
        Command::NetworkCacheClear => {
            crate::tools::clear_network_cache(&dir);
            json!(true)
        }
        Command::NetworkDirect { endpoint } => {
            let data = crate::tools::direct_exit_info().await;
            let updated_at = crate::tools::save_network_slot(&dir, &endpoint, "domestic", data.clone(), "");
            json!({"data": data, "updatedAt": updated_at})
        }
        Command::NetworkProxy { endpoint, fingerprint, reset_cooldown } => {
            let data = crate::tools::proxy_exit_info(reset_cooldown).await;
            let updated_at = crate::tools::save_network_slot(&dir, &endpoint, "abroad", data.clone(), &fingerprint);
            json!({"data": data, "updatedAt": updated_at})
        }
        Command::NetworkSites { endpoint } => {
            let data = crate::tools::site_latencies_overview().await;
            let updated_at = crate::tools::save_network_slot(&dir, &endpoint, "sites", data.clone(), "");
            json!({"data": data, "updatedAt": updated_at})
        }
        Command::RootServiceStatus=>{
            root::set_enabled(true);
            json!(crate::commands::service::service_status().await?)
        }
        Command::RootServiceSync=>{
            root::set_enabled(true);
            json!(crate::commands::service::service_component_sync(&prefs).await?)
        }
        Command::ConnectionGeo { ip } => {
            if crate::tools::public_ip(&ip) { crate::tools::geo_details(&ip).await? } else { Value::Null }
        }
        Command::RuleEntries { tag } => {
            let rule_prefs = prefs.clone();
            tokio::task::spawn_blocking(move || {
                let runtime = runtime_files_with_fallback(&rule_prefs)?;
                crate::commands::srs::srs_list_provider(runtime.dir, runtime.config, runtime.core, tag)
            }).await.map_err(|e| e.to_string()).and_then(|r| r).map(|rows| json!(rows))?
        }
        Command::RuleMatches { tags, query, rules, remote } => {
            let prefs = prefs.clone();
            tokio::task::spawn_blocking(move || {
                let runtime = (!remote).then(|| runtime_files_with_fallback(&prefs)).transpose();
                let paths = runtime.as_ref().ok().and_then(|v| v.as_ref())
                    .map(|r| (r.dir.as_str(), r.config.as_str(), r.core.as_str()));
                let result = crate::commands::rule_lookup::search(paths, &tags, &rules, &query);
                let mut notices = result.notices;
                if let Err(e) = runtime {
                    notices.push(e);
                }
                let mut hits = Vec::new();
                let mut misses = Vec::new();
                let mut mergeable = Vec::new();
                for (tag, hit) in result.providers {
                    if hit.mergeable {
                        mergeable.push(tag.clone());
                    }
                    if hit.matched { hits.push(tag); } else { misses.push(tag); }
                }
                json!({"hits": hits, "misses": misses, "mergeable": mergeable, "relations": result.relations, "errors": notices, "decisions": result.decisions, "references": result.references})
            }).await.map_err(|e| e.to_string())?
        }
        Command::SetGlassTint{tint}=>{
            crate::settings::Settings::set_glass_tint(&dir,tint)?;
            Value::Null
        }
        Command::SetFontScale{scale}=>{
            crate::settings::Settings::set_font_scale(&dir,scale)?;
            Value::Null
        }
        Command::Tool{action,values,ticket}=>{
            let reply=if action.starts_with("core_"){crate::core_actions::run(&dir,&action,&values,ticket.as_deref()).await?}
                else if action.starts_with("root_"){root_action(&dir,&action,&values).await?}
                else{crate::tools::run(&dir,&action,&values).await?};
            json!(reply)
        }
        Command::Preferences => json!(crate::settings::Settings::load(&dir)?),
        Command::SelectEndpoint { id } => {
            crate::settings::Settings::select_endpoint(&dir, &id)?;
            Value::Null
        }
        Command::SetProxySort { enabled } => {
            crate::settings::Settings::edit(&dir, |s| { s.proxy_sort_latency = enabled; Ok(()) })?;
            Value::Null
        }
        Command::SetProxyGroupOpen { group, open } => {
            crate::settings::Settings::edit(&dir, |s| {
                s.expanded_proxy_groups.retain(|existing| existing != &group);
                if open { s.expanded_proxy_groups.push(group); }
                Ok(())
            })?;
            Value::Null
        }
        Command::SetTailscaleGroupCollapsed { group, collapsed } => {
            crate::settings::Settings::edit(&dir, |s| {
                s.tailscale_collapsed_groups.retain(|existing| existing != &group);
                if collapsed { s.tailscale_collapsed_groups.push(group); }
                Ok(())
            })?;
            Value::Null
        }
        Command::CheckUpdate { installed_apk } => {
            let mut info = crate::update::check(&prefs.github_token).await?;
            info.mirror = prefs.core_update_mirror;
            if let Some(path) = installed_apk { info.compare_executable(&path)?; }
            json!(info)
        }
        Command::UpdateProgress => json!(UPDATE_BYTES.load(std::sync::atomic::Ordering::Relaxed)),
        Command::CancelUpdate { ticket } => {
            update_cancel().send_replace(ticket);
            Value::Null
        }
        Command::DnsLookup { domain, record, server, geo } => crate::tools::dns_records(&dir, domain, record, server, geo).await?,
        Command::RemoveDnsHistory { domain } => json!(crate::settings::Settings::dns_history(&dir, &domain, false)?),
        Command::SetDnsGeo { enabled } => {
            crate::settings::Settings::edit(&dir, |s| { s.dns_geo_enabled = enabled; Ok(()) })?;
            Value::Null
        }
        Command::DownloadUpdate { version, ticket } => {
            UPDATE_BYTES.store(0, std::sync::atomic::Ordering::Relaxed);
            let path = dir.join("updates");
            let mut cancel = update_cancel().subscribe();
            let download = crate::update::download_with_progress(&path, &version, &prefs.github_token, &prefs.core_update_mirror, |bytes| {
                UPDATE_BYTES.store(bytes, std::sync::atomic::Ordering::Relaxed);
            });
            let (path, _) = tokio::select! {
                biased;
                _ = cancel.wait_for(|value| !ticket.is_empty() && value == &ticket) => return Err("已取消下载".into()),
                result = download => result?,
            };
            json!(path)
        }
        Command::List => json!(store.list()?),
        Command::Add { name, url, hours } => json!({"profile": store.add(&name, &url, hours, syntax).await?, "syntaxOnly": limited()}),
        Command::Update {
            id,
            name,
            url,
            hours,
        } => json!({
            "changed": store.update(&id, Some((&name, &url, hours)), syntax).await?,
            "syntaxOnly": limited()
        }),
        Command::Refresh { id } => json!(store.update(&id, None, syntax).await?),
        Command::Preview { id } => {
            let prepared = store.prepare(&id, None, syntax).await?;
            if let Some(diff) = prepared.preview() {
                let ticket = uuid::Uuid::new_v4().to_string();
                *PREVIEW.lock().map_err(|e| e.to_string())? = Some((ticket.clone(), prepared));
                json!({"ticket": ticket, "diff": diff, "syntaxOnly": limited()})
            } else {
                json!({"changed": store.apply(prepared)?, "syntaxOnly": limited()})
            }
        }
        Command::FinishPreview { ticket, apply } => {
            let (_, prepared) = PREVIEW.lock().map_err(|e| e.to_string())?
                .take_if(|(key, _)| *key == ticket).ok_or("预览已失效，请重新更新")?;
            json!(apply && store.apply(prepared)?)
        }
        Command::Due => {
            let mut errors = vec![];
            for p in store.list()?.into_iter().filter(|p| p.due()) {
                syntax_only.store(false, std::sync::atomic::Ordering::Relaxed);
                if let Err(e) = store.update(&p.id, None, &syntax).await {
                    errors.push(format!("{} · {e}", p.name));
                } else if limited() {
                    errors.push(format!("{} · 仅检查了 JSONC 语法，安装核心后请再次校验", p.name));
                }
            }
            json!(errors)
        }
        Command::Remove { id } => {
            store.remove(&id)?;
            Value::Null
        }
        Command::Open { id } | Command::Backup { id } => {
            let path = store.path(&id)?;
            let backup = profiles::backup_path(&path);
            let file = if reading_backup { &backup } else { &path };
            json!({"path":path,"text":fs::read_to_string(file).map_err(|e|e.to_string())?,"backup":backup.is_file()})
        }
        Command::Save { id, expected, text } => {
            syntax(text.clone()).await?;
            profiles::save_profile(&store, &id, &expected, &text)?;
            json!(if limited() {
                "已保存，仅检查了 JSONC 语法，安装核心后请再次校验"
            } else {
                "已保存"
            })
        }
        Command::Validate { text } => {
            profiles::validate_jsonc(&text)?;
            json!("JSONC 语法通过")
        }
        Command::RootOpen => root_document(&editor_runtime(&prefs)?, false, None)?,
        Command::RootBackup { path } => root_document(&editor_runtime(&prefs)?, true, Some(&path))?,
        Command::RootCheck { path, text } => validation_message(check_root_with_runtime(&editor_runtime(&prefs)?, &path, &text, None, &prefs)?, false),
        Command::RootSave {
            path,
            expected,
            text,
        } => validation_message(check_root_with_runtime(&editor_runtime(&prefs)?, &path, &text, Some(&expected), &prefs)?, true),
    })
}
