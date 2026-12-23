pub use super::snapshot::{Snapshot, SnapshotPlan, remove_all_runtimes, unique_name};
use super::snapshot::{normalized_source_path, require_regular_source};
use super::{helper, install, protected, scm};
use singboard_service::control::CoreLifecycleState;
use std::path::Path;

pub fn apply_update(
    user_sid: &str,
    service: &str,
    target: &Path,
    files: &[(String, Vec<u8>)],
    progress: &impl Fn(&str),
) -> Result<bool, String> {
    let status = scm::query_service_status(service)?;
    if status.state == "not_installed" {
        progress("replace");
        super::source_files::SourceFiles::replace(target, files)?.commit();
        return Ok(false);
    }
    let current = Snapshot::read(service)?;
    let _source_directory =
        protected::Directory::pin(current.source_core.parent().ok_or("源核心目录无效")?)?;
    let _target_directory = protected::Directory::pin(target.parent().ok_or("核心目标目录无效")?)?;
    require_regular_source(&current.source_core)?;
    require_regular_source(target)?;
    let source = normalized_source_path(&current.source_core)?;
    let resolved_target = normalized_source_path(target)?;
    if !source
        .to_string_lossy()
        .eq_ignore_ascii_case(&resolved_target.to_string_lossy())
    {
        return Err("所选核心路径与已安装服务的源路径不一致，请先重新安装服务".into());
    }
    let target = target.to_path_buf();
    let update_plan = SnapshotPlan::for_update(&current, files)?;
    let daemon_live = install::daemon_status(service);
    let was_running = match &daemon_live {
        Some(live) => matches!(
            live.core_state,
            CoreLifecycleState::Running | CoreLifecycleState::Starting
        ),
        None => matches!(status.state.as_str(), "running" | "starting"),
    };
    if was_running {
        progress("check");
        update_plan.check_before_stop()?;
    }
    progress("replace");
    let daemon_ready =
        daemon_live.is_some() && helper::sync_needed(service)? == helper::SyncNeed::UpToDate;
    let previous = if daemon_ready {
        if was_running {
            let _ = install::stop_core_via_daemon(service)?;
        }
        current
    } else {
        let baseline_plan = current.plan_refresh_config()?;
        if matches!(status.state.as_str(), "running" | "starting" | "stopping") {
            scm::stop_service(service)?;
        }
        if let Err(error) =
            super::managed::configure(service, &baseline_plan, user_sid, false, None)
        {
            if was_running {
                let _ = install::start_core_via_daemon(service);
            }
            return Err(error);
        }
        Snapshot::read(service)?
    };
    let mut source_files = None;
    let mut applied_runtime = None;
    let result = (|| {
        source_files = Some(super::source_files::SourceFiles::replace(&target, files)?);
        let applied = update_plan.apply(Some(&previous))?;
        applied.snapshot().publish(service)?;
        applied_runtime = Some(applied);
        if was_running {
            progress("restart");
            install::start_core_via_daemon(service)?;
            std::thread::sleep(std::time::Duration::from_secs(2));
            let live = install::daemon_status(service)
                .ok_or_else(|| "更新后的守护服务未保持运行".to_string())?;
            if live.core_state != CoreLifecycleState::Running {
                return Err("更新后的核心未保持运行".into());
            }
        }
        Ok::<_, String>(())
    })();
    if let Err(error) = result {
        progress("rollback");
        let mut errors = vec![error];
        if let Err(error) = install::stop_core_via_daemon(service).map(|_| ()) {
            if let Some(source_files) = source_files.take() {
                source_files.commit();
            }
            if let Some(applied_runtime) = applied_runtime.take() {
                applied_runtime.abandon_cleanup();
            }
            errors.push(format!("停止更新后的核心失败: {error}"));
            return Err(errors.join("; "));
        }
        if let Some(source_files) = source_files.take() {
            if let Err(error) = source_files.rollback() {
                errors.push(format!("恢复源核心文件失败: {error}"));
            }
        }
        if let Some(applied_runtime) = applied_runtime.take() {
            if let Err(error) = applied_runtime.rollback() {
                errors.push(format!("恢复服务运行文件失败: {error}"));
            }
        }
        let rollback = previous.publish(service).and_then(|_| {
            if was_running {
                install::start_core_via_daemon(service)
            } else {
                Ok(())
            }
        });
        if let Err(error) = rollback {
            errors.push(format!("恢复服务运行副本失败: {error}"));
        }
        return Err(errors.join("; "));
    }
    if let Some(source_files) = source_files {
        source_files.commit();
    }
    if let Some(applied_runtime) = applied_runtime {
        applied_runtime.commit();
    }
    Ok(was_running)
}
