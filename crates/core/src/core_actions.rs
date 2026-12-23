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
        if target.is_file() {
            update::platform::probe_core_version(target).await.ok()
        } else {
            None
        }
    };
    #[cfg(target_os = "android")]
    let probed = if !target.as_os_str().is_empty()
        && Settings::load(dir)
            .ok()
            .is_some_and(|prefs| prefs.native_root_enabled)
    {
        crate::root::set_enabled(true);
        update::platform::probe_core_version(target).await.ok()
    } else {
        None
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

fn display_updated_version(probed: &str, fallback: &str) -> String {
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
    _action: &str,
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
    let info = tokio::select! {
        biased;
        _ = update::wait_cancel(cancel.as_ref()) => return Err(update::CANCELLED_MESSAGE.into()),
        res = update::check_core_update(repo.into(), get("channel").into(), token) => res?,
    };
    Settings::edit(dir, |p| {
        p.core_update_source = get("source").into();
        p.core_update_custom_repo = get("repo").into();
        p.core_update_channel = get("channel").into();
        p.core_update_mirror = get("mirror").into();
        Ok(())
    })?;
    handle_release(dir, repo, v, info, ticket, cancel).await
}

async fn handle_release(
    dir: &Path,
    repo: &str,
    v: &Values,
    info: update::CoreUpdateInfo,
    ticket: Option<&str>,
    cancel: Option<update::UpdateCancel>,
) -> Result<Reply, String> {
    let get = |key: &str| value(v, key);
    let target = PathBuf::from(get("core").trim());
    let installed = tokio::select! {
        biased;
        _ = update::wait_cancel(cancel.as_ref()) => return Err(update::CANCELLED_MESSAGE.into()),
        res = detect_installed_version(dir, &target, get("installed")) => res,
    };
    let order = installed
        .as_deref()
        .and_then(|cur| update::compare_installed_core(cur, &info.version));
    if order == Some(Ordering::Greater) {
        return Ok(Reply::text(format!(
            "本地核心版本高于上游版本（{}）",
            info.version
        )));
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
            if update::core_matches_release(&context, &target, &info, &mirror).await? {
                return Ok(Reply::text(format!("已是最新版本（{}）", info.version)));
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
            refresh: false,
            ..Default::default()
        });
    }
    if let Ok(mut value) = PROGRESS.lock() {
        *value = None;
    }
    let mut result =
        update::platform::perform_core_update(context, &info, &mirror, get("core").trim().into())
            .await?;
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
        for (bytes, reinstall) in [(b"MZold!", true), (b"MZnew!", false)] {
            std::fs::write(&core, bytes).unwrap();
            let reply = handle_release(dir.path(), "example/core", &values, info.clone(), None, None)
                .await
                .unwrap();
            assert_eq!(reply.ticket.is_some(), reinstall, "{}", reply.text);
            if let Some(ticket) = reply.ticket {
                assert!(reply.text.contains("可重新安装"));
                let mut replaced = info.clone();
                replaced.asset_digest = format!("sha256:{:x}", Sha256::digest(b"MZnext"));
                let error =
                    handle_release(dir.path(), "example/core", &values, replaced, Some(&ticket), None)
                        .await
                        .err()
                        .unwrap();
                assert!(error.contains("重新检查"));
            }
        }
        std::fs::write(&core, b"MZold!").unwrap();
        values.insert("installed".into(), "1.14.5".into());
        let reply = handle_release(dir.path(), "example/core", &values, info.clone(), None, None)
            .await
            .unwrap();
        assert!(reply.ticket.is_none() && reply.core_update.is_none());
        values.insert("installed".into(), "1.14.3".into());
        let reply = handle_release(dir.path(), "example/core", &values, info.clone(), None, None)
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
        )
        .await
        .unwrap();
        assert!(skipped.text.contains("本地核心版本高于上游版本"));
        assert!(skipped.core_update.is_none());
        let json = serde_json::to_value(skipped).unwrap();
        assert!(json.get("version").is_none() && json.get("restarted").is_none());
    }

    #[test]
    fn installed_core_reply_includes_version_and_restart_status() {
        let reply = Reply {
            core_update: Some(update::CoreUpdateResult {
                version: "v1.14.4".into(),
                restarted: false,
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
