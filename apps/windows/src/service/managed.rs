pub use super::install::configure;
use super::{SERVICE_NAME, elevation, helper, install, runtime, scm};
use singboard_service::control::CoreLifecycleState;
use singboard_service::params::{self, AutostartConfig, DEFAULT_AUTOSTART_DELAY_SECONDS};
use std::path::Path;

pub fn legacy_service_name(data_dir: &Path) -> Result<Option<String>, String> {
    use winreg::{RegKey, enums::HKEY_LOCAL_MACHINE};
    let services = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Services")
        .map_err(|e| e.to_string())?;
    let panel = std::env::current_exe().map_err(|e| e.to_string())?;
    let candidates = [
        data_dir.join("singboard-service.exe"),
        helper::deployed_helper_path(data_dir),
        panel,
    ];
    let mut found = None;
    for name in services.enum_keys() {
        let name = name.map_err(|e| e.to_string())?;
        if name.eq_ignore_ascii_case(SERVICE_NAME) {
            continue;
        }
        let Some(image) = helper::service_image_path(&name) else {
            continue;
        };
        if candidates
            .iter()
            .any(|path| helper::image_points_to(&image, path))
            && scm::read_service_params(&name).is_ok()
        {
            if found.is_some() {
                return Err("发现多个旧版 singboard 服务，无法唯一确定迁移对象".into());
            }
            found = Some(name);
        }
    }
    Ok(found)
}

// Keep a cancelled migration's existing service readable and controllable.
// Callers cannot supply a custom service name through the panel API.
pub fn current_service_name(data_dir: &Path) -> Result<String, String> {
    if scm::query_service_status(SERVICE_NAME)?.state != "not_installed" {
        Ok(SERVICE_NAME.into())
    } else {
        Ok(legacy_service_name(data_dir)?.unwrap_or_else(|| SERVICE_NAME.into()))
    }
}

pub fn migrate(data_dir: &Path, old_name: &str, user_sid: &str) -> Result<(), String> {
    if legacy_service_name(data_dir)?.as_deref() != Some(old_name)
        || scm::query_service_status(SERVICE_NAME)?.state != "not_installed"
    {
        return Err("服务安装状态已变化，请重新打开面板后重试迁移".into());
    }
    let previous = runtime::Snapshot::read(old_name)?;
    let plan = previous.plan_refresh_config()?;
    let old_status = scm::query_service_status(old_name)?;
    let was_daemon_running = matches!(old_status.state.as_str(), "running" | "starting");
    let daemon = install::daemon_status(old_name);
    let image = helper::service_image_path(old_name);
    let prior = install::previous_core(old_name, &old_status, daemon.map(|s| s.core_state), image.as_deref())?;
    let was_core_running = prior.was_running();
    let autostart = params::read_autostart_config(old_name).unwrap_or_else(|| AutostartConfig {
        enabled: scm::startup_task_exists(old_name),
        delay_seconds: DEFAULT_AUTOSTART_DELAY_SECONDS,
    });
    if was_core_running {
        plan.check_before_stop()?;
    }
    scm::stop_service(old_name)?;
    let mut created = false;
    let mut applied = None;
    let mut deployment = None;
    let install = (|| {
        let snapshot = plan.apply(None, &mut applied)?;
        let deployed = helper::deploy_helper(&mut deployment)?;
        let bin = elevation::quote_arg(&deployed.to_string_lossy());
        scm::install_service(SERVICE_NAME, &bin, SERVICE_NAME)?;
        created = true;
        snapshot.publish(SERVICE_NAME)?;
        params::write_panel_sid(SERVICE_NAME, user_sid)?;
        params::write_autostart_config(SERVICE_NAME, autostart.enabled, autostart.delay_seconds)?;
        params::write_skip_initial_autostart(SERVICE_NAME, true)?;
        scm::start_service(SERVICE_NAME)?;
        let _ = install::wait_daemon_ready(SERVICE_NAME)?;
        if was_core_running {
            install::start_core_via_daemon(SERVICE_NAME)?;
        }
        Ok::<_, String>(())
    })();
    if let Err(error) = install {
        let mut errors = vec![error];
        let mut safe_to_restore = true;
        if created {
            if let Err(e) = scm::uninstall_service(SERVICE_NAME) {
                safe_to_restore = false;
                install::preserve_deployment(deployment.take(), applied.take());
                errors.push(format!("撤销新服务失败，已保留运行文件与备份: {e}"));
            }
        }
        if let Some(mut helper) = deployment.take() {
            if let Err(e) = helper.rollback() {
                errors.push(e);
                safe_to_restore = false;
            }
        }
        if let Some(tx) = applied.take() {
            if let Err(e) = tx.rollback() {
                safe_to_restore = false;
                errors.push(format!("恢复服务运行文件失败: {e}"));
            }
        }
        if was_daemon_running && safe_to_restore
            && let Err(e) = prior.restore(old_name)
        {
            errors.push(format!("恢复旧服务失败: {e}"));
        }
        return Err(errors.join("; "));
    }
    if let Some(helper) = deployment {
        helper.commit();
    }
    if let Some(tx) = applied {
        tx.commit();
    }
    // The old host and task stay available until the replacement has started.
    // A cleanup failure must not stop the successfully migrated service.
    scm::uninstall_service(old_name).map_err(|e| format!("新服务已就绪，清理旧服务失败: {e}"))?;
    scm::delete_startup_task(old_name)
        .map_err(|e| format!("服务已迁移，清理旧自启任务失败: {e}"))?;
    cleanup_legacy_files(data_dir)?;
    Ok(())
}

pub fn start_with_snapshot(
    data_dir: &Path,
    service: &str,
    user_sid: &str,
    restart: bool,
) -> Result<(), String> {
    let service = if service != SERVICE_NAME {
        migrate(data_dir, service, user_sid)?;
        SERVICE_NAME
    } else {
        service
    };
    if helper::sync_needed(service)? == helper::SyncNeed::UpToDate {
        if !restart && install::daemon_status(service).is_some_and(|live| live.core_state == CoreLifecycleState::Running) {
            return Ok(());
        }
        return if restart {
            install::restart_core_via_daemon(service)
        } else {
            install::start_core_via_daemon(service)
        };
    }
    install::refresh_service(service, user_sid, true)
}

pub fn cleanup_legacy_files(data_dir: &Path) -> Result<(), String> {
    if legacy_service_name(data_dir)?.is_some() {
        return Ok(());
    }
    for name in [
        "singboard-service.exe",
        "singboard-service.version",
        "singboard.service",
        "singboard.service.version",
    ] {
        match std::fs::remove_file(data_dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("清理旧服务组件失败: {e}")),
        }
    }
    Ok(())
}
