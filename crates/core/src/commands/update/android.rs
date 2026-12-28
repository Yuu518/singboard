use std::io::Read;
use std::path::Path;
use std::time::Duration;

use crate::root::{self, SERVICE_HOME, quote};

use crate::commands::android_files::{backup_script, replacement_script, restore_script};

use super::{
    AssetTarget, CORE_PROGRESS_EVENT, CoreUpdateInfo, CoreUpdateOutcome, CoreUpdateResult, TargetArch,
    TargetOs, emit_progress, prepare_core, verify_archive,
};

pub(super) use crate::root::fs::sha256 as core_file_hash;
pub(super) type CoreFiles = ();
pub(super) const CORE_NAME: &str = "sing-box";
const MAX_CORE_EXTRACT_BYTES: u64 = 256 * 1024 * 1024;

pub(super) fn asset_target() -> Result<AssetTarget, String> {
    match std::env::consts::ARCH {
        "aarch64" => Ok(AssetTarget {
            os: TargetOs::Android,
            arch: TargetArch::Arm64,
        }),
        "arm" => Ok(AssetTarget {
            os: TargetOs::Android,
            arch: TargetArch::Arm,
        }),
        "x86_64" => Ok(AssetTarget {
            os: TargetOs::Android,
            arch: TargetArch::Amd64,
        }),
        "x86" => Ok(AssetTarget {
            os: TargetOs::Android,
            arch: TargetArch::X86,
        }),
        other => Err(format!("不支持的 CPU 架构: {}", other)),
    }
}

pub(super) fn is_raw_asset(asset_name: &str) -> bool {
    let lower = asset_name.trim().to_ascii_lowercase();
    !(lower.ends_with(".tar.gz") || lower.ends_with(".tgz"))
}

fn is_candidate_core_bin(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if !(lower.starts_with("sing-box") || lower.starts_with("singbox")) {
        return false;
    }
    !matches!(
        lower.rsplit_once('.').map(|(_, ext)| ext),
        Some(
            "md" | "txt"
                | "json"
                | "yaml"
                | "yml"
                | "service"
                | "sh"
                | "conf"
                | "cfg"
                | "ini"
                | "toml"
                | "sig"
                | "asc"
                | "sha256"
                | "sha512"
                | "exe"
                | "dll"
                | "so"
                | "dylib"
                | "plist"
        )
    )
}

pub(crate) async fn probe_core_version(target: &Path) -> Result<String, String> {
    let target = target.to_string_lossy();
    let target = target.trim();
    if target.is_empty() {
        return Err("核心路径为空".into());
    }
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        root::run_async(format!("{} version", quote(target))),
    )
    .await
    .map_err(|_| "核心版本检测超时".to_string())??;
    Ok(output.lines().next().unwrap_or("").trim().to_string())
}

fn write_staged_binary(files_dir: &Path, data: &[u8]) -> Result<(), String> {
    if files_dir.exists() {
        std::fs::remove_dir_all(files_dir).map_err(|e| format!("清理临时目录失败: {}", e))?;
    }
    std::fs::create_dir_all(files_dir).map_err(|e| format!("创建临时目录失败: {}", e))?;
    std::fs::write(files_dir.join(CORE_NAME), data)
        .map_err(|e| format!("写入临时文件失败: {}", e))
}

pub(super) fn extract_core_files(
    asset_path: &Path,
    asset_name: &str,
    files_dir: &Path,
    asset_digest: &str,
) -> Result<(), String> {
    let bytes = verify_archive(asset_path, asset_digest)?;
    if is_raw_asset(asset_name) {
        if bytes.len() as u64 > MAX_CORE_EXTRACT_BYTES {
            return Err("核心文件超过大小上限".into());
        }
        if !bytes.starts_with(b"\x7fELF") {
            return Err("下载的文件不是有效的 Android 可执行文件".into());
        }
        return write_staged_binary(files_dir, &bytes);
    }

    let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| format!("读取压缩包失败: {}", e))?;
    let mut fallback: Option<Vec<u8>> = None;
    let mut ambiguous = false;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取压缩包失败: {}", e))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = entry
            .path()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if name == CORE_NAME {
            let mut data = Vec::new();
            entry
                .take(MAX_CORE_EXTRACT_BYTES + 1)
                .read_to_end(&mut data)
                .map_err(|e| format!("解压失败: {}", e))?;
            if data.len() as u64 > MAX_CORE_EXTRACT_BYTES {
                return Err("解压后的核心文件超过大小上限".into());
            }
            return write_staged_binary(files_dir, &data);
        }
        if is_candidate_core_bin(&name) {
            if fallback.is_some() || ambiguous {
                ambiguous = true;
                fallback = None;
                continue;
            }
            let mut data = Vec::new();
            entry
                .take(MAX_CORE_EXTRACT_BYTES + 1)
                .read_to_end(&mut data)
                .map_err(|e| format!("解压失败: {}", e))?;
            if data.len() as u64 > MAX_CORE_EXTRACT_BYTES {
                return Err("解压后的核心文件超过大小上限".into());
            }
            fallback = Some(data);
        }
    }
    if !ambiguous
        && let Some(data) = fallback
    {
        return write_staged_binary(files_dir, &data);
    }
    Err(format!("压缩包内未找到 {}", CORE_NAME))
}

async fn start_verified() -> Result<(), String> {
    use crate::commands::service;

    service::start().await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    if service::query_status().await?.state != "running" {
        return Err("未确认核心持续运行，请检查服务日志".into());
    }
    Ok(())
}

async fn swap_core(
    app: &super::UpdateContext,
    staged: &Path,
    target: &str,
    pending: &str,
    stop_core: bool,
) -> Result<CoreUpdateOutcome, String> {
    use crate::commands::service;

    emit_progress(app, CORE_PROGRESS_EVENT, "verify", 0, 0);
    let version_line = root::run_async(format!(
        "set -e\nmkdir -p {stage_dir}\ncp -f {src} {pending}\nchmod 755 {pending}\n{pending} version",
        stage_dir = quote(&format!("{SERVICE_HOME}/.staging")),
        src = quote(&staged.to_string_lossy()),
        pending = quote(pending)
    ))
    .await
    .map_err(|e| format!("下载的核心无法运行：{e}"))?;
    let version = super::version_line(&version_line)?;
    let status = service::query_status().await?;
    let was_running = match status.state.as_str() {
        "running" => true,
        "stopped" | "not_installed" => false,
        _ => return Err("无法确认原核心状态，已取消替换".into()),
    };
    let start = was_running && !stop_core;
    let prefs = crate::settings::Settings::load(&app.directory)?;
    let selected = (!was_running && prefs.root_install_pending)
        .then(|| crate::commands::config::Runtime::from_settings(&prefs))
        .transpose()?;
    let mut warning = None;
    if selected.is_some() || status.state != "not_installed" {
        emit_progress(app, CORE_PROGRESS_EVENT, "check", 0, 0);
        let check =
            crate::android_config::check_staged_core(pending.into(), target.into(), selected.as_ref()).await?;
        match super::accept_config_check(check, was_running, stop_core) {
            Ok(notice) => warning = notice,
            Err(reason) => return Ok(CoreUpdateOutcome::Blocked(reason)),
        }
    }
    if let Some(cancel) = &app.cancel {
        cancel.lock_for_replace()?;
    }
    if service::query_status().await?.state != status.state {
        return Err("服务状态已改变，请重新更新".into());
    }
    emit_progress(app, CORE_PROGRESS_EVENT, "replace", 0, 0);
    let backup = format!("{target}.bak");
    let b = quote(&backup);
    let saved = root::run_async(backup_script(target, &backup, was_running))
        .await
        .map_err(|e| format!("备份原核心失败：{e}"))?;
    if was_running {
        service::stop().await?;
    }
    let replace = root::run_async(replacement_script(target, pending)).await;
    if let Err(e) = replace {
        if was_running || saved == "backed_up" {
            emit_progress(app, CORE_PROGRESS_EVENT, "rollback", 0, 0);
            root::run_async(restore_script(target, &backup)).await.map_err(|error| {
                format!("替换失败：{e}。恢复旧版文件失败：{error}")
            })?;
        }
        if was_running {
            start_verified().await.map_err(|error| format!("替换失败：{e}。重新启动原核心失败：{error}"))?;
        }
        return Err(format!("替换核心失败：{e}"));
    }
    if !start {
        if let Some(selected) = selected
            && warning.is_none()
            && let Err(error) = crate::android_config::register_installed_core(&app.directory, &selected).await
        {
            warning = Some(format!("核心已安装，服务登记失败，请在启动前重新识别工作目录：{error}"));
        }
        return Ok(CoreUpdateOutcome::Installed(CoreUpdateResult {
            version,
            restarted: false,
            warning,
        }));
    }
    emit_progress(app, CORE_PROGRESS_EVENT, "restart", 0, 0);
    if let Err(reason) = start_verified().await {
        emit_progress(app, CORE_PROGRESS_EVENT, "rollback", 0, 0);
        service::stop().await.map_err(|e| {
            format!("新核心启动失败：{reason}。无法停止新核心，旧版备份保留在 {backup}：{e}")
        })?;
        root::run_async(restore_script(target, &backup)).await.map_err(|e| {
            format!("新核心启动失败：{reason}。恢复旧版文件失败：{e}")
        })?;
        start_verified().await.map_err(|e| {
            format!("新核心启动失败：{reason}。已还原文件，但旧核心启动失败：{e}")
        })?;
        return Err(format!("新核心启动失败，已恢复旧版本并确认运行：{reason}"));
    }
    let _ = root::run_async(format!("rm -f {b}")).await;
    Ok(CoreUpdateOutcome::Installed(CoreUpdateResult {
        version,
        restarted: true,
        warning: None,
    }))
}

pub(super) async fn install_core(
    app: &super::UpdateContext,
    info: &CoreUpdateInfo,
    mirror: &Option<String>,
    target: &str,
    stop_core: bool,
) -> Result<CoreUpdateOutcome, String> {
    if !root::enabled() {
        return Err("核心更新需要启用 root 模式".into());
    }
    crate::commands::config::validate_target(target)?;
    prepare_core(app, info, mirror).await?;
    let _operation = crate::commands::service::runtime_operation().await;
    let prefs = crate::settings::Settings::load(&app.directory)?;
    if !root::enabled() || !prefs.native_root_enabled || prefs.singbox_path.trim() != target {
        return Err("核心路径或 Root 模式已变更，请重新检查更新".into());
    }
    let stage = quote(&format!("{SERVICE_HOME}/.staging"));
    let target_path = quote(target);
    let pending = root::run_async(format!(
        "set -e\nmkdir -p {stage}\n[ ! -L {stage} ]\ncase \"$(readlink -f {target_path})\" in \"$(readlink -f {stage})\"/*) exit 1;; esac\nmktemp {stage}/.singboard-update.XXXXXX"
    )).await?;
    let pending = pending.trim();
    if !pending.starts_with(&format!("{SERVICE_HOME}/.staging/.singboard-update.")) || pending.contains('\n') {
        return Err("无法创建核心更新暂存文件".into());
    }
    let staged = app.directory.join("core-update").join("files").join(CORE_NAME);
    let result = swap_core(app, &staged, target, pending, stop_core).await;
    let _ = root::run_async(format!("rm -f {}", quote(pending))).await;
    result
}

#[cfg(test)]
mod tests {
    use super::super::STAGED_ASSET_FILE;
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn extracts_only_the_core_binary_from_a_verified_archive() {
        let dir = std::env::temp_dir().join(format!("singboard-core-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (name, body) in [
            ("sing-box-1.0.0-android-arm64/LICENSE", b"license".as_slice()),
            ("sing-box-1.0.0-android-arm64/sing-box", b"core-binary".as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, body).unwrap();
        }
        let archive = builder.into_inner().unwrap().finish().unwrap();
        let archive_path = dir.join(STAGED_ASSET_FILE);
        std::fs::write(&archive_path, &archive).unwrap();
        let digest = format!("sha256:{:x}", Sha256::digest(&archive));

        let files = dir.join("files");
        extract_core_files(
            &archive_path,
            "sing-box-1.0.0-android-arm64.tar.gz",
            &files,
            &digest,
        )
        .unwrap();
        assert_eq!(std::fs::read(files.join("sing-box")).unwrap(), b"core-binary");
        assert!(!files.join("LICENSE").exists());

        let wrong = format!("sha256:{}", "0".repeat(64));
        assert!(
            extract_core_files(
                &archive_path,
                "sing-box-1.0.0-android-arm64.tar.gz",
                &files,
                &wrong,
            )
            .is_err()
        );

        let raw = b"\x7fELF-raw-android-core";
        std::fs::write(&archive_path, raw).unwrap();
        let raw_digest = format!("sha256:{:x}", Sha256::digest(raw));
        extract_core_files(
            &archive_path,
            "sing-box_v1.15.0_android_arm64",
            &files,
            &raw_digest,
        )
        .unwrap();
        assert_eq!(std::fs::read(files.join("sing-box")).unwrap(), raw);

        let bad_raw = b"not-elf";
        std::fs::write(&archive_path, bad_raw).unwrap();
        let bad_digest = format!("sha256:{:x}", Sha256::digest(bad_raw));
        assert!(
            extract_core_files(
                &archive_path,
                "sing-box_v1.15.0_android_arm64",
                &files,
                &bad_digest,
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
