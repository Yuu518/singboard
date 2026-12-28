use crate::{
    clash::{Clash, Command},
    commands::{ip_lookup, network},
    settings::{Endpoint, Settings},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub type Values = BTreeMap<String, String>;

pub async fn dns_records(dir: &Path, domain: String, record: String, server: Option<String>, geo_enabled: bool) -> Result<Value, String> {
    let domain = domain.trim();
    let mut answer = json!(network::lookup_dns(domain.to_owned(), record, server).await?);
    if let Some(records) = answer["records"].as_array_mut() {
        for rec in records {
            if geo_enabled && let Some(ip) = rec["ip"].as_str() && public_ip(ip) {
                rec["geo"] = json!(geo(ip).await.unwrap_or_default());
            }
        }
    }
    answer["history"] = json!(Settings::dns_history(dir, domain, true)?);
    Ok(answer)
}

#[derive(Clone, Deserialize, Serialize)]
pub struct CoreUpdateResult {
    pub version: String,
    pub restarted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Reply {
    pub text: String,
    pub refresh: bool,
    pub ticket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mismatch: bool,
    #[serde(flatten)]
    pub core_update: Option<CoreUpdateResult>,
}
impl Reply {
    pub fn text(value: impl Into<String>) -> Self {
        Self {
            text: value.into(),
            ..Default::default()
        }
    }
    pub fn saved(value: impl Into<String>) -> Self {
        Self {
            refresh: true,
            ..Self::text(value)
        }
    }
}

pub fn value<'a>(values: &'a Values, key: &str) -> &'a str {
    values.get(key).map(String::as_str).unwrap_or("")
}
fn http_url(input: &str) -> Result<(), String> {
    let url = url::Url::parse(input.trim()).map_err(|_| "请输入完整的 HTTP(S) 地址")?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("地址需使用 HTTP 或 HTTPS".into());
    }
    Ok(())
}
fn endpoint_url(values: &Values) -> Result<String, String> {
    if !values.contains_key("host") {
        return Ok(value(values, "url").trim().to_owned());
    }
    let host = value(values, "host").trim();
    if host.is_empty() {
        return Err("请填写主机".into());
    }
    let protocol = value(values, "protocol");
    if !matches!(protocol, "http" | "https") {
        return Err("协议须为 HTTP 或 HTTPS".into());
    }
    let pasted = host.contains("://");
    let address = if pasted {
        host.to_owned()
    } else {
        format!("{protocol}://{host}")
    };
    let mut url = reqwest::Url::parse(&address).map_err(|_| "主机地址无效")?;
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") || url.host_str().is_none() {
        return Err("主机地址无效".into());
    }
    let port = value(values, "port").trim();
    if !pasted && !port.is_empty() {
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("端口须为 1 到 65535")?;
        url.set_port(Some(port)).map_err(|_| "端口无效")?;
    }
    Ok(url.to_string())
}

fn service_connection(
    values: &Values,
) -> Result<Option<Option<crate::service_api::Connection>>, String> {
    let has_keys = [
        "service_present",
        "service_url",
        "service_host",
        "service_port",
        "service_protocol",
        "service_secret",
        "service_ca_pem",
        "service_server_name",
    ]
    .iter()
    .any(|key| values.contains_key(*key));
    if !has_keys {
        return Ok(None);
    }
    let raw_url = if values.contains_key("service_host") {
        let host = value(values, "service_host").trim();
        if host.is_empty() {
            return Ok(Some(None));
        }
        let protocol = value(values, "service_protocol");
        let protocol = if protocol.is_empty() { "http" } else { protocol };
        if !matches!(protocol, "http" | "https") {
            return Err("sing-box API 协议须为 HTTP 或 HTTPS".into());
        }
        let pasted = host.contains("://");
        let address = if pasted {
            host.to_owned()
        } else {
            format!("{protocol}://{host}")
        };
        let mut parsed =
            url::Url::parse(&address).map_err(|_| "sing-box API 地址应为 http(s)://主机:端口")?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
            return Err("sing-box API 地址应为 http(s)://主机:端口".into());
        }
        let port = value(values, "service_port").trim();
        if !pasted && !port.is_empty() {
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("sing-box API 端口须为 1 到 65535")?;
            parsed
                .set_port(Some(port))
                .map_err(|_| "sing-box API 端口无效")?;
        }
        parsed.to_string().trim_end_matches('/').to_owned()
    } else {
        let raw = value(values, "service_url").trim();
        if raw.is_empty() {
            return Ok(Some(None));
        }
        raw.trim_end_matches('/').to_owned()
    };
    let parsed =
        url::Url::parse(&raw_url).map_err(|_| "sing-box API 地址应为 http(s)://主机:端口")?;
    let is_https = parsed.scheme() == "https";
    let conn = crate::service_api::Connection {
        url: raw_url,
        secret: value(values, "service_secret").to_owned(),
        ca_pem: if is_https {
            value(values, "service_ca_pem").trim().to_owned()
        } else {
            String::new()
        },
        server_name: if is_https {
            value(values, "service_server_name").trim().to_owned()
        } else {
            String::new()
        },
    };
    conn.validate()?;
    Ok(Some(Some(conn)))
}

pub async fn run(
    dir: &Path,
    action: &str,
    v: &Values,
) -> Result<Reply, String> {
    let get = |key: &str| value(v, key);
    let flag = |key| get(key) == "on";
    match action {
        "probe" => {
            let version = Clash::new(&endpoint_url(v)?, get("secret"))?
                .execute(Command::Version)
                .await?;
            Ok(Reply::text(format!(
                "连接成功 · {}",
                version["version"].as_str().unwrap_or("Clash API")
            )))
        }
        "update_preferences" => {
            let source = get("source");
            let channel = get("channel");
            if !matches!(source, "official" | "ref1nd" | "custom")
                || !matches!(channel, "stable" | "testing")
            {
                return Err("更新源或版本通道无效".into());
            }
            let repo = get("repo").trim();
            if !repo.is_empty()
                && !repo.split_once('/').is_some_and(|(owner, name)| {
                    !owner.is_empty()
                        && !name.is_empty()
                        && !name.contains('/')
                        && repo.chars().all(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '/')
                        })
                })
            {
                return Err("GitHub 仓库请使用 owner/repo 格式".into());
            }
            let mirror = get("mirror").trim();
            if !mirror.is_empty() {
                http_url(mirror)?;
            }
            Settings::edit(dir, |p| {
                p.core_update_source = source.into();
                p.core_update_channel = channel.into();
                p.core_update_custom_repo = repo.into();
                p.core_update_mirror = mirror.into();
                Ok(())
            })?;
            Ok(Reply::saved("更新设置已保存"))
        }
        "save_token" => {
            Settings::edit(dir, |p| {
                p.github_token = get("token").trim().into();
                Ok(())
            })?;
            Ok(Reply::saved("更新凭据已保存"))
        }
        "skip_setup" => {
            Settings::edit(dir, |p| {
                p.setup_completed = true;
                Ok(())
            })?;
            Ok(Reply::saved("可在设置中继续配置"))
        }
        "connection_sort" => {
            let key = get("key");
            if !crate::dashboard::SORTS.iter().any(|s| s.0 == key) {
                return Err("未知排序方式".into());
            }
            Settings::edit(dir, |p| {
                p.connection_sort = key.into();
                Ok(())
            })?;
            Ok(Reply::saved("已保存排序"))
        }
        "setup" | "save_api" | "add_api" => {
            let url = endpoint_url(v)?;
            Clash::new(&url, get("secret"))?;
            let service_api = service_connection(v)?;
            if get("name").trim().is_empty() {
                return Err("请输入后端名称".into());
            }
            #[cfg(windows)]
            let runtime = if action == "setup" && !get("workdir").trim().is_empty() {
                let runtime = crate::commands::runtime_files::detect_runtime_files(Some(
                    get("workdir").into(),
                ))
                .await?;
                if runtime.singbox_path.is_none() {
                    return Err(
                        "未在该目录及子目录中检测到 sing-box 核心，请检查目录后重试。".into(),
                    );
                }
                if let (Some(core), Some(config)) = (&runtime.singbox_path, &runtime.config_path) {
                    crate::config_files::run_singbox_check(core, config, Some(&runtime.base_dir))
                        .await?;
                }
                Some(runtime)
            } else {
                None
            };
            #[cfg(target_os = "android")]
            let session = if action == "setup" && !get("workdir").trim().is_empty() {
                if !crate::root::probe() {
                    return Err("无法取得 Root 权限".into());
                }
                Some(crate::root::SetupSession::begin())
            } else {
                None
            };
            #[cfg(target_os = "android")]
            let runtime = if session.is_some() {
                Some(crate::android_config::detect_runtime(get("workdir").trim()).await?)
            } else {
                None
            };
            #[cfg(target_os = "android")]
            let pending = runtime.as_ref().is_some_and(|(files, _)| !files.found);
            let save = || Settings::edit(dir, |p| {
                #[cfg(target_os = "android")]
                if action == "setup" {
                    p.native_root_enabled = runtime.is_some();
                    if let Some((files, _)) = &runtime {
                        files.save_selection(p)?;
                    }
                }
                #[cfg(windows)]
                if action == "setup" && !get("workdir").trim().is_empty() {
                    p.working_dir = get("workdir").trim().into();
                }
                #[cfg(windows)]
                if let Some(r) = runtime {
                    p.working_dir = r.base_dir;
                    if let Some(core) = r.singbox_path {
                        p.singbox_path = core;
                    }
                    if let Some(config) = r.config_path {
                        let entry = p
                            .config_profiles
                            .iter()
                            .find(|v| v.kind == "local" && v.source == config)
                            .map(|v| v.id.clone())
                            .unwrap_or_else(|| {
                                let id = uuid::Uuid::new_v4().to_string();
                                p.config_profiles.push(crate::settings::ConfigProfile {
                                    id: id.clone(),
                                    source: config.clone(),
                                    kind: "local".into(),
                                    name: "默认配置".into(),
                                    ..Default::default()
                                });
                                id
                            });
                        p.config_path = config;
                        p.active_config_profile_id = entry;
                    }
                }
                let id = if action == "add_api" || get("id").is_empty() {
                    uuid::Uuid::new_v4().to_string()
                } else {
                    get("id").to_owned()
                };
                let endpoint = if action != "add_api" && !get("id").is_empty() {
                    p.clash_apis
                        .iter_mut()
                        .find(|a| a.id == id)
                        .ok_or("后端已被删除")?
                } else {
                    p.clash_apis.push(Endpoint {
                        id: id.clone(),
                        ..Default::default()
                    });
                    p.clash_apis.last_mut().unwrap()
                };
                endpoint.name = get("name").trim().into();
                endpoint.url = url.clone();
                endpoint.secret = get("secret").into();
                if let Some(service_api) = service_api.clone() {
                    endpoint.service_api = service_api;
                }
                p.active_clash_api_id = id;
                p.setup_completed = true;
                Ok(())
            });
            #[cfg(target_os = "android")]
            crate::commands::service::save_detected(
                pending, runtime.as_ref().and_then(|(_, registration)| registration.as_ref()), save,
            ).await?;
            #[cfg(not(target_os = "android"))]
            save()?;
            #[cfg(target_os = "android")]
            if let Some(session) = session {
                session.commit();
            } else if action == "setup" {
                crate::root::set_enabled(false);
            }
            Ok(Reply::saved("后端已保存"))
        }
        #[cfg(windows)]
        "local_add" | "local_rename" | "local_remove" => {
            let id = get("profile");
            let name = get("name").trim();
            if action != "local_remove" && name.is_empty() {
                return Err("请输入配置名称".into());
            }
            let path = get("path").trim();
            if action == "local_add" {
                if !Path::new(path).is_absolute() {
                    return Err("请输入配置文件的绝对路径".into());
                }
                crate::profiles::validate_jsonc(
                    &std::fs::read_to_string(path).map_err(|e| e.to_string())?,
                )?;
            }
            Settings::edit(dir, |p| {
                if action == "local_add" {
                    if p.config_profiles
                        .iter()
                        .any(|v| v.kind == "local" && v.source == path)
                    {
                        return Err("此配置已经登记".into());
                    }
                    p.config_profiles.push(crate::settings::ConfigProfile {
                        id: uuid::Uuid::new_v4().to_string(),
                        source: path.into(),
                        kind: "local".into(),
                        name: name.into(),
                        ..Default::default()
                    });
                    return Ok(());
                }
                let i = p
                    .config_profiles
                    .iter()
                    .position(|v| v.kind == "local" && v.id == id)
                    .ok_or("请选择本地配置")?;
                if action == "local_remove" {
                    if p.active_config_profile_id == id {
                        return Err("请先切换活动配置".into());
                    }
                    p.config_profiles.remove(i);
                } else {
                    p.config_profiles[i].name = name.into();
                }
                Ok(())
            })?;
            Ok(Reply::saved("本地配置列表已更新"))
        }
        "switch_api" => {
            Settings::select_endpoint(dir, get("id"))?;
            Ok(Reply::saved("已切换后端"))
        }
        "delete_api" => {
            Settings::edit(dir, |p| {
                let i = p
                    .clash_apis
                    .iter()
                    .position(|a| a.id == get("id"))
                    .ok_or("没有选择后端")?;
                if p.clash_apis.len() == 1 {
                    return Err("需要保留一个 API 后端".into());
                }
                p.clash_apis.remove(i);
                if p.active_clash_api_id == get("id") {
                    p.active_clash_api_id = p.clash_apis[0].id.clone();
                }
                Ok(())
            })?;
            Ok(Reply::saved("已移除后端"))
        }
        "preferences" => {
            if cfg!(windows) && v.contains_key("autolaunch") {
                crate::settings::set_auto_launch(flag("autolaunch"))?;
            }
            Settings::edit(dir, |p| {
                p.start_page = get("start").into();
                p.theme = Some(get("theme").into());
                p.panel_auto_check_update = Some(flag("autocheck"));
                if cfg!(windows) {
                    p.close_to_tray = Some(flag("tray"));
                } else {
                    p.page_swipe = flag("swipe");
                }
                Ok(())
            })?;
            Ok(Reply::saved("启动偏好已保存"))
        }
        "test_settings" => {
            for key in ["test_url", "group_url"] {
                if !get(key).is_empty() {
                    http_url(get(key))?;
                }
            }
            if get("group").trim().is_empty() && !get("group_url").is_empty() {
                return Err("请填写代理组名称".into());
            }
            Settings::edit(dir, |p| {
                p.latency_test_url = get("test_url").trim().into();
                p.ipv6_test_enabled = flag("ipv6");
                let group = get("group").trim();
                if !group.is_empty() {
                    if get("group_url").is_empty() {
                        p.group_test_urls.remove(group);
                    } else {
                        p.group_test_urls
                            .insert(group.into(), get("group_url").trim().into());
                    }
                }
                Ok(())
            })?;
            Ok(Reply::saved("测速设置已保存"))
        }
        "geo" => Ok(Reply::text(geo(get("ip")).await?)),
        _ => Err("未知面板操作".into()),
    }
}
pub async fn readiness(prefs: &Settings) -> String {
    let api = prefs.active();
    let Ok(api) = Clash::new(
        api.map_or("http://127.0.0.1:9090", |e| e.url.as_str()),
        api.map_or("", |e| e.secret.as_str()),
    ) else {
        return "核心已启动，API 地址无效".into();
    };
    for attempt in 0..3 {
        if let Ok(Ok(info)) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            api.execute(Command::Version),
        )
        .await
        {
            return format!(
                "核心已启动，API 已连接 · {}",
                info["version"].as_str().unwrap_or("")
            );
        }
        if attempt < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
    }
    "核心启动操作已完成，当前 API 暂未就绪。请检查端点和密钥。".into()
}
pub const OVERVIEW_SITES: [(&str, &str, &str); 5] = [
    ("wechat", "微信", "https://res.wx.qq.com/favicon.ico"),
    ("bilibili", "Bilibili", "https://i0.hdslb.com/favicon.ico"),
    ("github", "GitHub", "https://github.com/favicon.ico"),
    ("cloudflare", "Cloudflare", "https://www.cloudflare.com/favicon.ico"),
    ("youtube", "YouTube", "https://yt3.ggpht.com/favicon.ico"),
];

pub fn mask_ip(ip: &str) -> String {
    ip.chars()
        .map(|c| if c.is_ascii_hexdigit() { '•' } else { c })
        .collect()
}

pub use crate::commands::ip_lookup::{
    CachedSlot, NetworkCache, clear_network_cache, load_network_cache, now_unix_secs,
    parse_ipipnet, save_network_slot,
};

pub fn parse_rfc3339_unix_secs(iso: &str) -> Option<i64> {
    let dt = chrono::DateTime::parse_from_rfc3339(iso.trim()).ok()?;
    let ts = dt.timestamp();
    (ts > 0).then_some(ts)
}

pub async fn direct_exit_info() -> Value {
    match ip_lookup::fetch_direct_ip().await {
        Ok(info) => json!({"status":"done","ip":info.ip,"location":info.location,"error":""}),
        Err(e) => json!({"status":"error","ip":"","location":[],"error":e}),
    }
}

pub async fn proxy_exit_info(reset_cooldown: bool) -> Value {
    if reset_cooldown {
        ip_lookup::clear_ipsb_cooldown();
    }
    match ip_lookup::fetch_exit_geo_with_fallback().await {
        Ok(geo) => {
            let location = geo.overview_location();
            json!({"status":"done","ip":geo.ip,"location":location,"error":""})
        }
        Err(e) => json!({"status":"error","ip":"","location":[],"error":e}),
    }
}

pub async fn site_latencies_overview() -> Value {
    let sites = futures_util::future::join_all(OVERVIEW_SITES.into_iter().map(
        |(key, label, url)| async move {
            match network::http_ping(url.into(), 3).await {
                Ok(ms) => json!({"key":key,"label":label,"status":"done","ms":ms.round().max(1.) as u64,"error":""}),
                Err(e) => json!({"key":key,"label":label,"status":"error","ms":0,"error":e}),
            }
        },
    ))
    .await;
    json!(sites)
}

pub async fn network_overview() -> Value {
    let (domestic, abroad, sites) = tokio::join!(
        direct_exit_info(),
        proxy_exit_info(false),
        site_latencies_overview(),
    );
    json!({"domestic": domestic, "abroad": abroad, "sites": sites})
}

pub fn public_ip(ip: &str) -> bool {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(addr)) => {
            let [a, b, _, _] = addr.octets();
            !matches!((a, b), (0 | 10 | 127 | 224..=255, _) | (100, 64..=127) | (169, 254)
                | (172, 16..=31) | (192, 168) | (198, 18..=19))
        }
        Ok(std::net::IpAddr::V6(addr)) => addr.to_ipv4_mapped().map_or_else(
            || !addr.is_unspecified() && !addr.is_loopback() && addr.octets()[0] < 0xfc,
            |v| public_ip(&v.to_string()),
        ),
        Err(_) => false,
    }
}

pub async fn geo_details(ip: &str) -> Result<Value, String> {
    let geo = ip_lookup::lookup_geo(ip).await?;
    serde_json::to_value(geo).map_err(|e| e.to_string())
}

pub async fn geo(ip: &str) -> Result<String, String> {
    Ok(ip_lookup::lookup_geo(ip).await?.summary())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skipped_setup_stays_completed_after_reopening_preferences() {
        crate::runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            run(dir.path(), "skip_setup", &Values::new()).await.unwrap();
            assert!(Settings::load(dir.path()).unwrap().setup_completed);
        });
    }
    fn values(input: &[(&str, &str)]) -> Values {
        input
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    #[test]
    fn endpoint_fields_accept_ipv6_and_pasted_urls() {
        let mut v = values(&[
            ("protocol", "https"),
            ("host", "[::1]/api"),
            ("port", "9443"),
        ]);
        assert_eq!(endpoint_url(&v).unwrap(), "https://[::1]:9443/api");
        v.insert("port".into(), "65536".into());
        assert!(endpoint_url(&v).is_err());
        v.insert("host".into(), "http://localhost:9090".into());
        assert_eq!(endpoint_url(&v).unwrap(), "http://localhost:9090/");
    }

    #[test]
    fn update_preferences_preserve_the_existing_configuration_on_error() {
        crate::runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut v = values(&[
                ("source", "custom"),
                ("repo", "example/core"),
                ("channel", "stable"),
                ("mirror", "https://example.org"),
            ]);
            run(dir.path(), "update_preferences", &v)
                .await
                .unwrap();
            v.insert("channel".into(), "testing".into());
            v.insert("mirror".into(), "invalid".into());
            assert!(
                run(dir.path(), "update_preferences", &v)
                    .await
                    .is_err()
            );
            let p = Settings::load(dir.path()).unwrap();
            assert_eq!(p.core_update_source, "custom");
            assert_eq!(p.core_update_custom_repo, "example/core");
            assert_eq!(p.core_update_channel, "stable");
            assert_eq!(p.core_update_mirror, "https://example.org");
        });
    }

    #[test]
    fn endpoint_edits_follow_the_selected_backend_and_keep_the_last_one() {
        crate::runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let api = values(&[
                ("name", "路由器"),
                ("url", "http://127.0.0.1:9090"),
                ("secret", "old"),
            ]);
            run(dir.path(), "save_api", &api).await.unwrap();
            let old = Settings::load(dir.path()).unwrap().active_clash_api_id;
            let mut second = api.clone();
            second.insert("secret".into(), "new".into());
            run(dir.path(), "add_api", &second).await.unwrap();
            assert_eq!(
                Settings::load(dir.path()).unwrap().active().unwrap().secret,
                "new"
            );
            let values = values(&[("id", &old)]);
            run(dir.path(), "switch_api", &values).await.unwrap();
            assert_eq!(
                Settings::load(dir.path()).unwrap().active().unwrap().secret,
                "old"
            );
            run(dir.path(), "delete_api", &values).await.unwrap();
            let id = Settings::load(dir.path()).unwrap().active_clash_api_id;
            assert!(
                run(
                    dir.path(),
                    "delete_api",
                    &BTreeMap::from([("id".into(), id)]),
                )
                .await
                .is_err()
            );
        })
    }
    #[test]
    fn dns_records_reject_system_and_custom_resolvers() {
        crate::runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            for resolver in ["system", "custom", "8.8.8.8"] {
                let result = dns_records(
                    dir.path(),
                    "sample.test".into(),
                    "A".into(),
                    Some(resolver.into()),
                    false,
                )
                .await;
                assert!(result.is_err());
            }
        })
    }
    #[test]
    fn parses_ipipnet_and_masks_ips() {
        let (ip, loc) = parse_ipipnet("当前 IP：1.2.3.4  来自于：中国 广东 深圳  电信");
        assert_eq!(ip, "1.2.3.4");
        assert_eq!(loc, vec!["中国", "广东", "深圳", "电信"]);
        assert_eq!(mask_ip("1.2.3.4"), "•.•.•.•");
        assert_eq!(mask_ip("2001:db8::1"), "••••:•••::•");
    }
    #[test]
    fn parses_rfc3339_unix_secs_and_rejects_zero() {
        assert_eq!(
            parse_rfc3339_unix_secs("2026-11-23T02:55:12Z"),
            Some(1795402512)
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2026-11-23T10:55:12.123456789+08:00"),
            Some(1795402512)
        );
        assert_eq!(parse_rfc3339_unix_secs("0001-01-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_unix_secs("1970-01-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_unix_secs(""), None);
    }
}
