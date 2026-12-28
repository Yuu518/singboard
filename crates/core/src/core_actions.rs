use crate::{
    commands::update,
    settings::Settings,
    tools::{Reply, Values, value},
};
use serde::Serialize;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize)]
pub struct CoreProgressState {
    pub text: String,
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub cancellable: bool,
}

static PROGRESS: std::sync::Mutex<Option<(String, u64, u64)>> = std::sync::Mutex::new(None);
static ACTIVE_CANCEL: std::sync::Mutex<Option<(String, update::UpdateCancel)>> =
    std::sync::Mutex::new(None);
static BLOCKED_RELEASE: std::sync::Mutex<Option<(String, update::CoreUpdateInfo)>> =
    std::sync::Mutex::new(None);

pub const STOP_UPDATE_ACTION: &str = "core_stop_update";

#[derive(Default)]
struct UpdateOptions {
    stop_core: bool,
    service: Option<ServiceCore>,
}

#[cfg_attr(not(windows), allow(dead_code))]
struct ServiceCore {
    core: PathBuf,
    source: PathBuf,
    version: Option<String>,
    mismatch: bool,
}

fn blocked_release(ticket: Option<&str>) -> Option<update::CoreUpdateInfo> {
    let slot = BLOCKED_RELEASE.lock().ok()?;
    let (known, info) = slot.as_ref()?;
    (Some(known.as_str()) == ticket).then(|| info.clone())
}

#[cfg(windows)]
async fn service_core() -> Result<Option<ServiceCore>, String> {
    Ok(crate::service::core_copies().await?.map(|copies| ServiceCore {
        mismatch: !copies.source_matches_service_files(),
        version: copies.service.and_then(|copy| copy.version.ok()),
        core: copies.service_path,
        source: copies.source_path,
    }))
}

#[cfg(not(windows))]
async fn service_core() -> Result<Option<ServiceCore>, String> {
    Ok(None)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let normalize = |path: &Path| {
        path.parent()
            .and_then(|parent| parent.canonicalize().ok())
            .zip(path.file_name())
            .map(|(parent, name)| parent.join(name))
            .unwrap_or_else(|| path.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    normalize(a) == normalize(b)
}

struct ActiveCancelGuard(update::UpdateCancel);

impl Drop for ActiveCancelGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = ACTIVE_CANCEL.lock()
            && slot
                .as_ref()
                .is_some_and(|(_, active)| active.ptr_eq(&self.0))
        {
            *slot = None;
        }
        if let Ok(mut value) = PROGRESS.lock() {
            *value = None;
        }
    }
}

const MISMATCH_SUFFIX: &str = "，但工作目录中的核心与服务使用的核心不一致";

pub fn cancel_update(ticket: Option<&str>) -> bool {
    ACTIVE_CANCEL
        .lock()
        .ok()
        .and_then(|slot| {
            let (active_ticket, cancel) = slot.as_ref()?;
            if let Some(expected) = ticket
                && !expected.is_empty()
                && active_ticket != expected
            {
                return None;
            }
            Some(cancel.cancel())
        })
        .unwrap_or(false)
}

pub fn progress_state() -> CoreProgressState {
    let current = PROGRESS.lock().ok().and_then(|p| p.clone());
    let cancellable = ACTIVE_CANCEL
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|(_, c)| c.can_cancel()))
        .unwrap_or(false);
    match current {
        Some((phase, downloaded, total)) => {
            let label = match phase.as_str() {
                "download" => "正在下载",
                "extract" => "正在校验并解压",
                "verify" => "正在验证核心版本",
                "authorize" => "等待管理员授权",
                "check" => "正在校验当前配置",
                "rollback" => "正在恢复旧版本",
                "restart" => "正在重启",
                "replace" => "正在替换",
                s => s,
            };
            let text = if total > 0 {
                format!(
                    "{label}   {:.1} / {:.1} MiB",
                    downloaded as f64 / 1048576.,
                    total as f64 / 1048576.
                )
            } else {
                label.into()
            };
            CoreProgressState {
                text,
                phase,
                downloaded,
                total,
                cancellable,
            }
        }
        None => CoreProgressState {
            text: "正在准备核心更新…".into(),
            phase: String::new(),
            downloaded: 0,
            total: 0,
            cancellable,
        },
    }
}

async fn detect_installed_version(dir: &Path, target: &Path, fallback: &str) -> Option<String> {
    #[cfg(windows)]
    let probed = {
        let _ = dir;
        if !target.is_file() {
            return None;
        }
        update::platform::probe_core_version(target).await.ok()
    };
    #[cfg(target_os = "android")]
    let probed = if !target.as_os_str().is_empty()
        && Settings::load(dir)
            .ok()
            .is_some_and(|prefs| prefs.native_root_enabled)
    {
        crate::root::set_enabled(true);
        let path = target.to_owned();
        if !tokio::task::spawn_blocking(move || crate::root::fs::is_file(&path)).await.ok()? {
            return None;
        }
        update::platform::probe_core_version(target).await.ok()
    } else {
        return None;
    };
    #[cfg(not(any(windows, target_os = "android")))]
    let probed: Option<String> = {
        let _ = (dir, target);
        None
    };
    probed
        .filter(|v| !update::normalize_core_version(v).is_empty())
        .or_else(|| {
            let fallback = fallback.trim();
            (!fallback.is_empty()).then(|| fallback.to_owned())
        })
}

pub(crate) fn display_updated_version(probed: &str, fallback: &str) -> String {
    let clean = update::normalize_core_version(probed);
    if !clean.is_empty() && !clean.eq_ignore_ascii_case("unknown") {
        if clean.as_bytes()[0].is_ascii_digit() {
            return format!("v{clean}");
        }
        return clean.to_owned();
    }
    let fallback = fallback.trim();
    if !fallback.is_empty() {
        return fallback.to_owned();
    }
    probed.trim().to_owned()
}

pub async fn run(
    dir: &Path,
    action: &str,
    v: &Values,
    ticket: Option<&str>,
) -> Result<Reply, String> {
    let get = |key: &str| value(v, key);
    let repo = match get("source") {
        "custom" => get("repo"),
        "ref1nd" => "reF1nd/sing-box-releases",
        _ => "SagerNet/sing-box",
    };
    let token = (!get("token").is_empty()).then(|| get("token").to_owned());
    let (cancel, _guard) = match ticket {
        Some(t) => {
            let cancel = update::UpdateCancel::new();
            if let Ok(mut value) = PROGRESS.lock() {
                *value = None;
            }
            if let Ok(mut slot) = ACTIVE_CANCEL.lock() {
                *slot = Some((t.to_owned(), cancel.clone()));
            }
            (Some(cancel.clone()), Some(ActiveCancelGuard(cancel)))
        }
        None => (None, None),
    };
    let options = UpdateOptions {
        stop_core: action == STOP_UPDATE_ACTION,
        service: service_core().await?,
    };
    let info = match blocked_release(ticket).filter(|_| options.stop_core) {
        Some(info) => info,
        None => tokio::select! {
            biased;
            _ = update::wait_cancel(cancel.as_ref()) => return Err(update::CANCELLED_MESSAGE.into()),
            res = update::check_core_update(repo.into(), get("channel").into(), token) => res?,
        },
    };
    Settings::edit(dir, |p| {
        p.core_update_source = get("source").into();
        p.core_update_custom_repo = get("repo").into();
        p.core_update_channel = get("channel").into();
        p.core_update_mirror = get("mirror").into();
        Ok(())
    })?;
    handle_release(dir, repo, v, info, ticket, cancel, options).await
}

async fn handle_release(
    dir: &Path,
    repo: &str,
    v: &Values,
    info: update::CoreUpdateInfo,
    ticket: Option<&str>,
    cancel: Option<update::UpdateCancel>,
    options: UpdateOptions,
) -> Result<Reply, String> {
    let get = |key: &str| value(v, key);
    let target = PathBuf::from(get("core").trim());
    let service = options.service.as_ref();
    if service.is_some_and(|service| !same_path(&service.source, &target)) {
        return Err("核心路径与已安装服务登记的路径不一致，请重新安装服务后再更新".into());
    }
    let mismatch = service.is_some_and(|service| service.mismatch);
    let active = service.map_or(&target, |service| &service.core);
    let installed = match service {
        Some(service) => service.version.clone(),
        None => tokio::select! {
            biased;
            _ = update::wait_cancel(cancel.as_ref()) => return Err(update::CANCELLED_MESSAGE.into()),
            res = detect_installed_version(dir, active, get("installed")) => res,
        },
    };
    let order = installed
        .as_deref()
        .and_then(|cur| update::compare_installed_core(cur, &info.version));
    if order == Some(Ordering::Greater) {
        return Ok(Reply {
            mismatch,
            ..Reply::text(format!(
                "本地核心版本高于上游版本（{}）{}",
                info.version,
                if mismatch { MISMATCH_SUFFIX } else { "" }
            ))
        });
    }
    update::core_asset_hash(&info.asset_digest)?;
    if !target.is_absolute()
        || target.file_name().is_none()
        || get("core").chars().any(char::is_control)
    {
        return Err("请选择核心的绝对文件路径".into());
    }
    let selection = serde_json::to_string(&(
        repo,
        &info.version,
        &info.asset_digest,
        &target,
        get("mirror"),
    ))
    .map_err(|e| e.to_string())?;
    if ticket.is_some_and(|t| t != selection) {
        return Err("版本或目标已变化，请重新检查并确认".into());
    }
    #[cfg(target_os = "android")]
    if ticket.is_some() || order == Some(Ordering::Equal) {
        if !Settings::load(dir)?.native_root_enabled {
            return Err("请先在本地核心设置中启用 Root 模式".into());
        }
        crate::root::set_enabled(true);
    }
    let context = update::UpdateContext {
        directory: dir.into(),
        progress: Box::new(|phase, n, total| {
            if let Ok(mut value) = PROGRESS.lock() {
                *value = Some((phase.into(), n, total));
            }
        }),
        cancel,
    };
    let mirror = (!get("mirror").is_empty()).then(|| get("mirror").trim().into());
    if ticket.is_none() {
        let detail = if order == Some(Ordering::Equal) {
            if update::core_matches_release(&context, active, &info, &mirror).await? {
                return Ok(Reply {
                    mismatch,
                    ..Reply::text(if mismatch {
                        format!("服务核心已是最新版本（{}）{MISMATCH_SUFFIX}", info.version)
                    } else {
                        format!("已是最新版本（{}）", info.version)
                    })
                });
            }
            " · 同版本核心文件与上游不同，可重新安装"
        } else {
            ""
        };
        return Ok(Reply {
            text: format!(
                "{} · {:.1} MiB{detail}\n更新目标：{}\n核心正在运行时会重启服务。",
                info.version,
                info.asset_size as f64 / 1048576.,
                target.display()
            ),
            ticket: Some(selection),
            notice: mismatch.then(|| {
                "工作目录中的核心与服务正在使用的核心不同，更新后两者都会被替换为上游版本。".into()
            }),
            refresh: false,
            ..Default::default()
        });
    }
    if let Ok(mut value) = PROGRESS.lock() {
        *value = None;
    }
    let outcome = update::perform_core_update(
        context,
        &info,
        &mirror,
        get("core"),
        options.stop_core,
    )
    .await?;
    let mut result = match outcome {
        update::CoreUpdateOutcome::Installed(result) => result,
        update::CoreUpdateOutcome::Blocked(reason) => {
            if let Ok(mut slot) = BLOCKED_RELEASE.lock() {
                *slot = Some((selection, info));
            }
            return Ok(Reply {
                blocked: Some(reason),
                ..Reply::text("当前配置未通过新核心校验，核心未更新")
            });
        }
    };
    if let Ok(mut slot) = BLOCKED_RELEASE.lock() {
        *slot = None;
    }
    result.version = display_updated_version(&result.version, &info.version);
    Ok(Reply {
        text: format!(
            "已更新到 {}{}",
            result.version,
            if result.restarted {
                "，核心已重启"
            } else {
                ""
            }
        ),
        core_update: Some(result),
        ..Default::default()
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[tokio::test]
    async fn same_version_core_check_offers_rebuilt_binary() {
        let dir = tempfile::tempdir().unwrap();
        let core = dir.path().join("sing-box.exe");
        let mut values = Values::from([
            ("core".into(), core.to_str().unwrap().into()),
            ("installed".into(), "sing-box version 1.14.4".into()),
        ]);
        let info = update::CoreUpdateInfo {
            version: "v1.14.4".into(),
            prerelease: false,
            published_at: String::new(),
            asset_name: "sing-box-win-x64.exe".into(),
            asset_url: "https://example.invalid/sing-box-win-x64.exe".into(),
            asset_size: 6,
            asset_digest: format!("sha256:{:x}", Sha256::digest(b"MZnew!")),
        };
        for version in ["1.14.4", "1.14.5"] {
            let mut remote = values.clone();
            remote.insert("installed".into(), version.into());
            let reply = handle_release(dir.path(), "example/core", &remote, info.clone(), None, None, UpdateOptions::default())
                .await
                .unwrap();
            assert!(reply.ticket.is_some() && !reply.text.contains("重新安装"));
        }
        for (bytes, reinstall) in [(b"MZold!", true), (b"MZnew!", false)] {
            std::fs::write(&core, bytes).unwrap();
            let reply = handle_release(dir.path(), "example/core", &values, info.clone(), None, None, UpdateOptions::default())
                .await
                .unwrap();
            assert_eq!(reply.ticket.is_some(), reinstall, "{}", reply.text);
            if let Some(ticket) = reply.ticket {
                assert!(reply.text.contains("可重新安装"));
                let mut replaced = info.clone();
                replaced.asset_digest = format!("sha256:{:x}", Sha256::digest(b"MZnext"));
                let error =
                    handle_release(dir.path(), "example/core", &values, replaced, Some(&ticket), None, UpdateOptions::default())
                        .await
                        .err()
                        .unwrap();
                assert!(error.contains("重新检查"));
            }
        }
        std::fs::write(&core, b"MZold!").unwrap();
        values.insert("installed".into(), "1.14.5".into());
        let reply = handle_release(dir.path(), "example/core", &values, info.clone(), None, None, UpdateOptions::default())
            .await
            .unwrap();
        assert!(reply.ticket.is_none() && reply.core_update.is_none());
        values.insert("installed".into(), "1.14.3".into());
        let reply = handle_release(dir.path(), "example/core", &values, info.clone(), None, None, UpdateOptions::default())
            .await
            .unwrap();
        assert!(reply.ticket.is_some() && !reply.text.contains("重新安装"));
        values.insert("installed".into(), "1.14.5".into());
        let skipped = handle_release(
            dir.path(),
            "example/core",
            &values,
            info,
            reply.ticket.as_deref(),
            None,
            UpdateOptions::default(),
        )
        .await
        .unwrap();
        assert!(skipped.text.contains("本地核心版本高于上游版本"));
        assert!(skipped.core_update.is_none());
        let json = serde_json::to_value(skipped).unwrap();
        assert!(json.get("version").is_none() && json.get("restarted").is_none());
    }

    #[tokio::test]
    async fn service_core_decides_whether_an_update_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sing-box.exe");
        let runtime = dir.path().join("runtime.exe");
        let values = Values::from([
            ("core".into(), source.to_str().unwrap().into()),
            ("installed".into(), "1.15.0".into()),
        ]);
        let info = update::CoreUpdateInfo {
            version: "v1.14.4".into(),
            prerelease: false,
            published_at: String::new(),
            asset_name: "sing-box-win-x64.exe".into(),
            asset_url: "https://example.invalid/sing-box-win-x64.exe".into(),
            asset_size: 6,
            asset_digest: format!("sha256:{:x}", Sha256::digest(b"MZnew!")),
        };
        let check = async |service: &[u8], local: &[u8], registered: &Path| {
            std::fs::write(&runtime, service).unwrap();
            std::fs::write(&source, local).unwrap();
            let options = UpdateOptions {
                stop_core: false,
                service: Some(ServiceCore {
                    core: runtime.clone(),
                    source: registered.to_owned(),
                    version: Some("v1.14.4".into()),
                    mismatch: service != local,
                }),
            };
            handle_release(dir.path(), "example/core", &values, info.clone(), None, None, options)
                .await
        };

        let rolled_back = check(b"MZold!", b"MZnew!", &source).await.unwrap();
        assert!(rolled_back.ticket.is_some() && rolled_back.notice.is_some());

        let stale_source = check(b"MZnew!", b"MZold!", &source).await.unwrap();
        assert!(stale_source.ticket.is_none() && stale_source.mismatch);
        assert!(stale_source.text.contains("不一致"));

        let latest = check(b"MZnew!", b"MZnew!", &source).await.unwrap();
        assert!(latest.ticket.is_none() && !latest.mismatch);

        let elsewhere = check(b"MZnew!", b"MZnew!", &dir.path().join("other.exe")).await;
        assert!(elsewhere.err().unwrap().contains("重新安装服务"));

        std::fs::write(&source, b"MZnew!").unwrap();
        let options = UpdateOptions {
            stop_core: false,
            service: Some(ServiceCore {
                core: dir.path().join("missing.exe"),
                source: source.clone(),
                version: None,
                mismatch: true,
            }),
        };
        let missing =
            handle_release(dir.path(), "example/core", &values, info.clone(), None, None, options)
                .await
                .unwrap();
        assert!(missing.ticket.is_some());
    }

    #[test]
    fn incompatible_config_blocks_only_a_running_core() {
        let rejected = || Err("unknown field".to_string());
        assert_eq!(
            update::accept_config_check(rejected(), true, false),
            Err("unknown field".into())
        );
        for (was_running, stop_core) in [(false, false), (false, true), (true, true)] {
            let warning = update::accept_config_check(rejected(), was_running, stop_core);
            assert!(warning.unwrap().unwrap().contains("unknown field"));
        }
        assert_eq!(update::accept_config_check(Ok(()), true, false), Ok(None));
        assert_eq!(update::accept_config_check(Ok(()), false, false), Ok(None));
        assert!(
            update::accept_config_check(Ok(()), true, true)
                .unwrap()
                .unwrap()
                .contains("手动启动")
        );
    }

    #[test]
    fn blocked_release_is_reused_only_for_the_same_ticket() {
        let info = update::CoreUpdateInfo {
            version: "v1.15.0".into(),
            prerelease: false,
            published_at: String::new(),
            asset_name: String::new(),
            asset_url: String::new(),
            asset_size: 0,
            asset_digest: String::new(),
        };
        *BLOCKED_RELEASE.lock().unwrap() = Some(("ticket".into(), info));
        assert_eq!(blocked_release(Some("ticket")).unwrap().version, "v1.15.0");
        assert!(blocked_release(Some("other")).is_none());
        assert!(blocked_release(None).is_none());
        *BLOCKED_RELEASE.lock().unwrap() = None;
    }

    #[test]
    fn installed_core_reply_includes_version_and_restart_status() {
        let reply = Reply {
            core_update: Some(update::CoreUpdateResult {
                version: "v1.14.4".into(),
                restarted: false,
                warning: None,
            }),
            ..Default::default()
        };
        let json = serde_json::to_value(reply).unwrap();
        assert_eq!(json["version"], "v1.14.4");
        assert_eq!(json["restarted"], false);
    }

    #[test]
    fn display_updated_version_normalizes_probed_output() {
        assert_eq!(
            display_updated_version("sing-box version 1.11.4", "v1.11.4"),
            "v1.11.4"
        );
        assert_eq!(
            display_updated_version("sing-box version 1.12.0-beta.1-reF1nd", "v1.12.0-beta.1"),
            "v1.12.0-beta.1-reF1nd"
        );
        assert_eq!(display_updated_version("unknown", "v1.11.4"), "v1.11.4");
        assert_eq!(display_updated_version("", "v1.11.4"), "v1.11.4");
    }
}
