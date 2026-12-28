use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

pub const DEFAULT_TEST_URL: &str = "https://www.gstatic.com/generate_204";

pub fn resolve_test_url(url: &str) -> &str {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        DEFAULT_TEST_URL
    } else {
        trimmed
    }
}

pub struct DelayResult {
    pub name: String,
    pub delay: u64,
    pub ipv6: Option<bool>,
}

#[derive(Clone)]
pub struct Clash {
    base: Url,
    secret: String,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Proxies,
    Select {
        group: String,
        name: String,
    },
    Delay {
        name: String,
        url: String,
        #[serde(default)]
        ipv6: bool,
    },
    GroupDelay {
        name: String,
        url: String,
        #[serde(default)]
        ipv6: bool,
    },
    Rules,
    ToggleRule {
        uuid: String,
    },
    Disconnect {
        id: String,
    },
    DisconnectAll,
    DisconnectMany {
        ids: Vec<String>,
    },
    UpdateProviders {
        proxies: bool,
        names: Vec<String>,
    },
    Summary,
    RawProxies,
    RawRules,
    ProxyProviders,
    RuleProviders,
    UpdateProxyProvider {
        name: String,
    },
    UpdateRuleProvider {
        name: String,
    },
    HealthCheck {
        name: String,
    },
    Version,
    Config,
    SetMode {
        mode: String,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub kind: String,
    pub delay: Option<u64>,
    #[serde(default)]
    pub udp: bool,
    #[serde(default)]
    pub xudp: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub kind: String,
    pub now: String,
    pub nodes: Vec<Node>,
    pub test_url: String,
}

fn groups(response: Value) -> Result<Value, String> {
    let proxies = response["proxies"]
        .as_object()
        .ok_or("核心返回的代理列表无效")?;
    let mut groups = Vec::new();
    for (name, proxy) in proxies {
        if name == "GLOBAL" {
            continue;
        }
        let Some(members) = proxy["all"].as_array() else {
            continue;
        };
        let nodes = members
            .iter()
            .filter_map(Value::as_str)
            .map(|name| {
                let entry = proxies.get(name);
                let delay = entry
                    .and_then(|v| v["history"].as_array())
                    .and_then(|items| items.last())
                    .and_then(|item| item["delay"].as_u64());
                Node {
                    name: name.into(),
                    kind: entry
                        .and_then(|p| p["type"].as_str())
                        .unwrap_or_default()
                        .into(),
                    delay,
                    udp: entry.and_then(|p| p["udp"].as_bool()).unwrap_or(false),
                    xudp: entry.and_then(|p| p["xudp"].as_bool()).unwrap_or(false),
                }
            })
            .collect();
        groups.push(Group {
            name: name.clone(),
            kind: proxy["type"].as_str().unwrap_or_default().into(),
            now: proxy["now"].as_str().unwrap_or_default().into(),
            test_url: proxy["testUrl"]
                .as_str()
                .filter(|url| !url.is_empty())
                .unwrap_or(DEFAULT_TEST_URL)
                .into(),
            nodes,
        });
    }
    if let Some(order) = proxies.get("GLOBAL").and_then(|p| p["all"].as_array()) {
        let positions: std::collections::HashMap<_, _> = order
            .iter()
            .enumerate()
            .filter_map(|(i, name)| name.as_str().map(|s| (s, i)))
            .collect();
        groups.sort_by_key(|group| {
            positions
                .get(group.name.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    Ok(json!(groups))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_group_reuses_results_and_only_probes_missing_nodes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::runtime().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                for (path, body) in [
                    ("/group/auto/delay", r#"{"a":11,"b":22}"#),
                    ("/proxies/c/delay", r#"{"delay":33}"#),
                ] {
                    let (mut conn, _) = listener.accept().await.unwrap();
                    let mut bytes = [0; 4096];
                    let n = conn.read(&mut bytes).await.unwrap();
                    assert!(String::from_utf8_lossy(&bytes[..n]).starts_with(&format!("GET {path}?")));
                    let response = format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    conn.write_all(response.as_bytes()).await.unwrap();
                }
            });
            let api = Clash::new(&base, "").unwrap();
            let mut results = api.test_group_nodes(
                "auto".into(), vec!["a".into(), "b".into(), "c".into()], String::new(), false, 2,
            );
            let mut delays = Vec::new();
            while let Some(result) = results.recv().await {
                delays.push((result.name, result.delay));
            }
            assert_eq!(delays, [("a".into(), 11), ("b".into(), 22), ("c".into(), 33)]);
            server.await.unwrap();
        });
    }

    #[test]
    fn selector_order_and_history_follow_the_core() {
        let result = groups(json!({"proxies":{
            "A":{"all":["direct"],"type":"Selector","now":"direct"},
            "B":{"all":["direct"],"type":"URLTest","now":"direct"},
            "direct":{"type":"Direct","history":[{"delay":100},{"delay":27}]},
            "GLOBAL":{"all":["B","A"],"type":"Selector"}
        }}))
        .unwrap();
        let rows: Vec<Group> = serde_json::from_value(result).unwrap();
        assert_eq!(
            rows.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["B", "A"]
        );
        assert_eq!(
            (rows[1].nodes[0].kind.as_str(), rows[1].nodes[0].delay),
            ("Direct", Some(27))
        );
    }

    #[tokio::test]
    async fn same_tag_provider_update_refreshes_rule_matches() {
        use crate::commands::srs::srs_match_provider;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let save = |value: &str| {
            let config_data = json!({"route":{"rule_set":[{"tag":"example","type":"inline","rules":[{"domain":[value]}]}]}});
            std::fs::write(&config, config_data.to_string()).unwrap();
        };
        let matches = || srs_match_provider(
            dir.path().to_string_lossy().into_owned(),
            config.to_string_lossy().into_owned(),
            String::new(), "example".into(), "new.test".into(),
        ).unwrap();
        save("old.test");
        assert!(!matches());
        save("new.test");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Clash::new(&format!("http://{}", listener.local_addr().unwrap()), "").unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = BufReader::new(&stream).lines();
            assert!(request.next().unwrap().unwrap().starts_with("PUT /providers/rules/example "));
            while !request.next().unwrap().unwrap().is_empty() {}
            stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").unwrap();
        });
        api.execute(Command::UpdateRuleProvider { name: "example".into() }).await.unwrap();
        server.join().unwrap();
        assert!(matches());
    }

    #[test]
    fn rest_and_stream_preserve_the_endpoint_prefix() {
        let api = Clash::new("wss://example.org/clash/panel/", "a&b").unwrap();
        assert_eq!(
            api.url(&["proxies", "a/b?#"]).unwrap().as_str(),
            "https://example.org/clash/panel/proxies/a%2Fb%3F%23"
        );
        assert_eq!(
            api.socket("logs").unwrap().as_str(),
            "wss://example.org/clash/panel/logs?token=a%26b"
        );
        assert!(api.url(&["proxies", ".."]).is_err());
    }

    #[test]
    fn resolves_empty_test_url_to_default() {
        assert_eq!(resolve_test_url(""), DEFAULT_TEST_URL);
        assert_eq!(resolve_test_url("   "), DEFAULT_TEST_URL);
        assert_eq!(
            resolve_test_url(" https://cp.cloudflare.com/generate_204 "),
            "https://cp.cloudflare.com/generate_204"
        );
    }

    #[test]
    fn toggle_rule_command_deserializes_and_builds_url() {
        let cmd: Command = serde_json::from_value(json!({
            "op": "toggle_rule",
            "uuid": "550e8400-e29b-41d4-a716-446655440000"
        }))
        .unwrap();
        let Command::ToggleRule { uuid } = cmd else {
            panic!("expected ToggleRule");
        };
        assert_eq!(uuid, "550e8400-e29b-41d4-a716-446655440000");
        let api = Clash::new("http://127.0.0.1:9090", "").unwrap();
        assert_eq!(
            api.url(&["rules", &uuid]).unwrap().as_str(),
            "http://127.0.0.1:9090/rules/550e8400-e29b-41d4-a716-446655440000"
        );
    }
}

impl Clash {
    pub fn new(base: &str, secret: &str) -> Result<Self, String> {
        let mut base = Url::parse(base.trim()).map_err(|_| "端点地址无效")?;
        let scheme = match base.scheme() {
            "https" | "wss" => "https",
            "http" | "ws" => "http",
            _ => return Err("端点需要 HTTP 或 HTTPS 地址".into()),
        };
        if base.host_str().is_none() || !base.username().is_empty() || base.password().is_some() {
            return Err("端点地址无效".into());
        }
        base.set_scheme(scheme).map_err(|_| "端点协议无效")?;
        base.set_query(None);
        base.set_fragment(None);
        Ok(Self {
            base,
            secret: secret.into(),
        })
    }

    fn url(&self, parts: &[&str]) -> Result<Url, String> {
        let mut url = self.base.clone();
        if parts.iter().any(|p| matches!(*p, "" | "." | "..")) {
            return Err("资源名称无效".into());
        }
        url.path_segments_mut()
            .map_err(|_| "端点路径无效")?
            .pop_if_empty()
            .extend(parts);
        Ok(url)
    }

    pub(crate) fn socket(&self, name: &str) -> Result<Url, String> {
        let mut url = self.url(&[name])?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| "端点协议无效")?;
        if !self.secret.is_empty() {
            url.query_pairs_mut().append_pair("token", &self.secret);
        }
        Ok(url)
    }

    pub async fn execute(&self, command: Command) -> Result<Value, String> {
        use Command::*;
        const V6: &str = "https://ipv6.google.com/generate_204";
        match &command {
            Delay {
                name,
                url,
                ipv6: true,
            } => {
                let (data, v6) = tokio::join!(
                    Box::pin(self.execute(Delay {
                        name: name.clone(),
                        url: url.clone(),
                        ipv6: false
                    })),
                    Box::pin(self.execute(Delay {
                        name: name.clone(),
                        url: V6.into(),
                        ipv6: false
                    }))
                );
                let mut data = data?;
                data["ipv6"] = v6
                    .ok()
                    .and_then(|d| d["delay"].as_u64())
                    .is_some_and(|d| d > 0)
                    .into();
                return Ok(data);
            }
            GroupDelay {
                name,
                url,
                ipv6: true,
            } => {
                let (data, v6) = tokio::join!(
                    Box::pin(self.execute(GroupDelay {
                        name: name.clone(),
                        url: url.clone(),
                        ipv6: false
                    })),
                    Box::pin(self.execute(GroupDelay {
                        name: name.clone(),
                        url: V6.into(),
                        ipv6: false
                    }))
                );
                return Ok(json!({"latencies":data?,"ipv6":v6.unwrap_or_default()}));
            }
            _ => {}
        }
        let (method, path) = match &command {
            Summary => {
                let (version, config, proxies) = tokio::join!(
                    Box::pin(self.execute(Version)),
                    Box::pin(self.execute(Config)),
                    Box::pin(self.execute(RawProxies))
                );
                let config = config?;
                let proxies_val = proxies.unwrap_or_default();
                let mode = config["mode"].as_str().unwrap_or("");
                return Ok(json!({
                    "version": version.unwrap_or_default()["version"],
                    "config": config,
                    "route": crate::dashboard::route_summary(&proxies_val),
                    "exit": crate::dashboard::resolve_exit(&proxies_val, mode),
                }));
            }
            UpdateProviders { proxies, names } => {
                let mut failures = Vec::new();
                for name in names {
                    let op = if *proxies {
                        UpdateProxyProvider { name: name.clone() }
                    } else {
                        UpdateRuleProvider { name: name.clone() }
                    };
                    if let Err(e) = Box::pin(self.execute(op)).await {
                        failures.push(format!("{name} · {e}"))
                    }
                }
                return if failures.is_empty() {
                    Ok(Value::Null)
                } else {
                    Err(failures.join("\n"))
                };
            }
            DisconnectMany { ids } => {
                let mut errors = Vec::new();
                for id in ids {
                    if let Err(e) = Box::pin(self.execute(Disconnect { id: id.clone() })).await {
                        errors.push(e)
                    }
                }
                return if errors.is_empty() {
                    Ok(Value::Null)
                } else {
                    Err(errors.join("\n"))
                };
            }
            RawProxies | Proxies => (Method::GET, vec!["proxies"]),
            Select { group, .. } => (Method::PUT, vec!["proxies", group.as_str()]),
            Delay { name, .. } => (Method::GET, vec!["proxies", name, "delay"]),
            GroupDelay { name, .. } => (Method::GET, vec!["group", name, "delay"]),
            Rules => {
                let (rules, proxies) = tokio::join!(
                    Box::pin(self.execute(RawRules)),
                    Box::pin(self.execute(RawProxies))
                );
                let mut data = rules?;
                let proxies = proxies.unwrap_or_default();
                if let Some(rows) = data["rules"].as_array_mut() {
                    for row in rows {
                        let raw_proxy = row["proxy"].as_str().unwrap_or("");
                        let target = raw_proxy
                            .strip_prefix("route(")
                            .and_then(|s| s.strip_suffix(')'))
                            .and_then(|s| s.split(',').next())
                            .map(str::trim)
                            .unwrap_or(raw_proxy);
                        let chain_vec =
                            crate::dashboard::chain_list(&proxies["proxies"], target);
                        let route = chain_vec.join(" → ");
                        row["chain"] = json!(chain_vec);
                        row["route"] = route.into();
                        if row["type"].as_str().is_some_and(|s| {
                            matches!(s.to_ascii_lowercase().as_str(), "match" | "final")
                        }) {
                            row["condition"] = "最终回退".into();
                        }
                    }
                }
                return Ok(data);
            }
            RawRules => (Method::GET, vec!["rules"]),
            ToggleRule { uuid } => (Method::PUT, vec!["rules", uuid]),
            Disconnect { id } => (Method::DELETE, vec!["connections", id]),
            DisconnectAll => (Method::DELETE, vec!["connections"]),
            ProxyProviders => (Method::GET, vec!["providers", "proxies"]),
            RuleProviders => (Method::GET, vec!["providers", "rules"]),
            UpdateProxyProvider { name } => (Method::PUT, vec!["providers", "proxies", name]),
            UpdateRuleProvider { name } => (Method::PUT, vec!["providers", "rules", name]),
            HealthCheck { name } => (
                Method::GET,
                vec!["providers", "proxies", name, "healthcheck"],
            ),
            Version => (Method::GET, vec!["version"]),
            Config => (Method::GET, vec!["configs"]),
            SetMode { .. } => (Method::PATCH, vec!["configs"]),
        };
        static CLIENT: OnceLock<Client> = OnceLock::new();
        let client = CLIENT.get_or_init(|| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("初始化 HTTP 客户端")
        });
        let mut request = client.request(method, self.url(&path)?);
        if !self.secret.is_empty() {
            request = request.bearer_auth(&self.secret);
        }
        let seconds = match &command {
            UpdateRuleProvider { .. } | UpdateProxyProvider { .. } => 120,
            HealthCheck { .. } => 30,
            _ => 15,
        };
        request = match &command {
            Select { name, .. } => request.json(&json!({"name":name})),
            SetMode { mode } => request.json(&json!({"mode":mode})),
            Delay { url, .. } | GroupDelay { url, .. } => {
                request.query(&[("url", resolve_test_url(url)), ("timeout", "5000")])
            }
            _ => request,
        };
        let response = request
            .timeout(Duration::from_secs(seconds))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "核心响应超时"
                } else {
                    "无法连接 Clash API"
                }
            })?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403) {
            return Err("认证失败，请检查密钥".into());
        }
        let bytes = response.bytes().await.map_err(|_| "读取核心响应失败")?;
        if !status.is_success() {
            let data = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
            return Err(format!(
                "HTTP {} · {}",
                status.as_u16(),
                data["message"].as_str().unwrap_or("核心拒绝了请求")
            ));
        }
        if matches!(command, UpdateRuleProvider { .. }) {
            crate::commands::srs::provider_updated();
        }
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|_| "核心返回的数据无效")?
        };
        if matches!(command, Proxies) {
            groups(value)
        } else {
            Ok(value)
        }
    }

    pub fn test_group_nodes(
        &self,
        group: String,
        nodes: Vec<String>,
        url: String,
        ipv6: bool,
        concurrency: usize,
    ) -> tokio::sync::mpsc::UnboundedReceiver<DelayResult> {
        let api = self.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        crate::runtime().spawn(async move {
            let data = tokio::select! {
                _ = tx.closed() => return,
                result = api.execute(Command::GroupDelay { name: group, url: url.clone(), ipv6 }) =>
                    result.unwrap_or_default(),
            };
            let latencies = data.get("latencies").unwrap_or(&data);
            let mut missing = Vec::new();
            for name in nodes {
                let v6 = data["ipv6"][&name].as_u64().map(|n| n > 0);
                match latencies[&name].as_u64() {
                    Some(delay) if !ipv6 || v6.is_some() => {
                        if tx.send(DelayResult { name, delay, ipv6: v6 }).is_err() {
                            return;
                        }
                    }
                    _ => missing.push(name),
                }
            }
            let mut rest = api.test_nodes(missing, url, ipv6, concurrency);
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    next = rest.recv() => match next {
                        Some(result) => { if tx.send(result).is_err() { break; } }
                        None => break,
                    }
                }
            }
        });
        rx
    }

    pub fn test_nodes(
        &self,
        nodes: Vec<String>,
        url: String,
        ipv6: bool,
        concurrency: usize,
    ) -> tokio::sync::mpsc::UnboundedReceiver<DelayResult> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        if nodes.is_empty() {
            return rx;
        }
        let workers = concurrency.max(1).min(nodes.len());
        let queue = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::VecDeque::from(nodes),
        ));
        let url = resolve_test_url(&url).to_owned();
        for _ in 0..workers {
            let api = self.clone();
            let queue = queue.clone();
            let tx = tx.clone();
            let url = url.clone();
            crate::runtime().spawn(async move {
                loop {
                    if tx.is_closed() {
                        break;
                    }
                    let next = queue.lock().ok().and_then(|mut q| q.pop_front());
                    let Some(name) = next else {
                        break;
                    };
                    let result = tokio::select! {
                        _ = tx.closed() => break,
                        result = api.execute(Command::Delay {
                            name: name.clone(),
                            url: url.clone(),
                            ipv6,
                        }) => result,
                    };
                    let (delay, v6) = match result {
                        Ok(data) => (data["delay"].as_u64().unwrap_or(0), data["ipv6"].as_bool()),
                        Err(_) => (0, if ipv6 { Some(false) } else { None }),
                    };
                    if tx
                        .send(DelayResult {
                            name,
                            delay,
                            ipv6: v6,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        rx
    }
}
