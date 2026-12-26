use std::time::{Duration, Instant};

use singboard_service::control::{self, ClientError, CoreLifecycleState, DaemonStatus};
use singboard_service::params::{self, AutostartConfig, DEFAULT_AUTOSTART_DELAY_SECONDS};

use super::{elevation, helper, runtime, scm};

fn block_on_control<F, T>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, ClientError>>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化控制通道失败: {e}"))?;
    runtime.block_on(future).map_err(|e| e.to_string())
}

pub(super) fn daemon_status(service: &str) -> Option<DaemonStatus> {
    let status = scm::query_service_status(service).ok()?;
    if status.state != "running" {
        return None;
    }
    let pid = status.pid?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(control::get_status(service, pid)).ok()
}

pub(super) fn wait_daemon_ready(service: &str) -> Result<u32, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化控制通道失败: {e}"))?;
    loop {
        let status = scm::query_service_status(service)?;
        if status.state == "running" {
            if let Some(pid) = status.pid {
                if runtime.block_on(control::get_status(service, pid)).is_ok() {
                    return Ok(pid);
                }
            }
        } else if status.state == "stopped" {
            let detail = scm::read_service_error_log(service).unwrap_or_default();
            return Err(if detail.is_empty() {
                "守护服务启动后立即退出".into()
            } else {
                format!("守护服务启动失败:\n{detail}")
            });
        }
        if Instant::now() >= deadline {
            return Err("等待守护服务控制通道就绪超时".into());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

pub(super) fn start_core_via_daemon(service: &str) -> Result<(), String> {
    let status = scm::query_service_status(service)?;
    if status.state != "running" {
        params::write_skip_initial_autostart(service, true)?;
        scm::start_service(service)?;
    }
    let pid = wait_daemon_ready(service)?;
    block_on_control(control::start_core(service, pid)).map(|_| ())
}

pub(super) fn stop_core(service: &str) -> Result<(), String> {
    let status = scm::query_service_status(service)?;
    if matches!(status.state.as_str(), "stopped" | "not_installed") {
        return Ok(());
    }
    let reply = if let Some(pid) = status.pid.filter(|_| status.state == "running") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("初始化控制通道失败: {e}"))?;
        Some(runtime.block_on(control::stop_core(service, pid)).map(|live| {
            live.core_state == CoreLifecycleState::Stopped && live.core_pid.is_none()
        }))
    } else {
        None
    };
    confirm_stop(reply, || scm::stop_service(service))
}

fn confirm_stop(
    reply: Option<Result<bool, ClientError>>,
    stop_service: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    match reply {
        Some(Ok(true)) => Ok(()),
        None | Some(Ok(false) | Err(ClientError::Unavailable(_))) => stop_service(),
        Some(Err(e)) => Err(e.to_string()),
    }
}

pub(super) fn restart_core_via_daemon(service: &str) -> Result<(), String> {
    let status = scm::query_service_status(service)?;
    if status.state != "running" {
        params::write_skip_initial_autostart(service, true)?;
        scm::start_service(service)?;
    }
    let pid = wait_daemon_ready(service)?;
    block_on_control(control::restart_core(service, pid)).map(|_| ())
}

pub(super) fn set_autostart_via_daemon(
    service: &str,
    enabled: bool,
    delay: u32,
) -> Result<bool, String> {
    let status = scm::query_service_status(service)?;
    if status.state != "running" {
        return Ok(false);
    }
    let Some(pid) = status.pid else {
        return Ok(false);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("初始化控制通道失败: {e}"))?;
    match runtime.block_on(control::set_autostart(service, pid, enabled, delay)) {
        Ok(_) => Ok(true),
        Err(ClientError::Unavailable(_)) => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

pub fn configure(
    service: &str,
    plan: &runtime::SnapshotPlan,
    user_sid: &str,
    start_core: bool,
    autostart_override: Option<AutostartConfig>,
) -> Result<(), String> {
    let status = scm::query_service_status(service)?;
    let installed = status.state != "not_installed";
    let previous = installed
        .then(|| runtime::Snapshot::read(service).ok())
        .flatten();
    let previous_image = helper::service_image_path(service);
    let was_daemon_running = matches!(status.state.as_str(), "running" | "starting");
    let was_core_running = if status.state == "running" {
        match daemon_status(service) {
            Some(live) => matches!(
                live.core_state,
                CoreLifecycleState::Running | CoreLifecycleState::Starting
            ),
            None => true,
        }
    } else {
        status.state == "starting"
    };
    let autostart = autostart_override.unwrap_or_else(|| {
        params::read_autostart_config(service).unwrap_or_else(|| AutostartConfig {
            enabled: if installed {
                scm::startup_task_exists(service)
            } else {
                true
            },
            delay_seconds: DEFAULT_AUTOSTART_DELAY_SECONDS,
        })
    });
    if was_core_running {
        plan.check_before_stop()?;
    }
    if was_daemon_running || status.state == "stopping" {
        scm::stop_service(service)?;
    }
    let mut created = false;
    let mut applied = None;
    let result = (|| {
        let tx = plan.apply(previous.as_ref())?;
        let snapshot = tx.snapshot().clone();
        applied = Some(tx);
        let deployed = helper::deploy_helper()?;
        let image = elevation::quote_arg(&deployed.to_string_lossy());
        if installed {
            scm::update_service_bin_path(service, &image)?;
        } else {
            scm::install_service(service, &image, service)?;
            created = true;
        }
        snapshot.publish(service)?;
        params::write_panel_sid(service, user_sid)?;
        params::write_autostart_config(service, autostart.enabled, autostart.delay_seconds)?;
        params::write_skip_initial_autostart(service, true)?;
        scm::delete_startup_task(service)?;
        scm::start_service(service)?;
        let daemon_pid = wait_daemon_ready(service)?;
        if start_core || was_core_running {
            block_on_control(control::start_core(service, daemon_pid))?;
        }
        Ok::<_, String>(())
    })();
    if let Err(error) = result {
        let mut errors = vec![error];
        if let Some(previous) = &previous {
            let rollback = (|| {
                scm::stop_service(service)?;
                if let Some(tx) = applied.take() {
                    tx.rollback()?;
                }
                previous.publish(service)?;
                if let Some(image) = &previous_image {
                    scm::update_service_bin_path(service, image)?;
                }
                if was_daemon_running {
                    scm::start_service(service)?;
                }
                Ok::<_, String>(())
            })();
            if let Err(error) = rollback {
                errors.push(format!("恢复旧服务失败: {error}"));
            }
        } else {
            if created {
                if let Err(error) = scm::uninstall_service(service) {
                    errors.push(format!("撤销服务安装失败: {error}"));
                }
            }
            if let Some(tx) = applied.take() {
                if let Err(error) = tx.rollback() {
                    errors.push(format!("恢复服务运行文件失败: {error}"));
                }
            }
        }
        return Err(errors.join("; "));
    }
    if let Some(tx) = applied {
        tx.commit();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconfirmed_stops_require_a_successful_service_stop() {
        for reply in [
            None,
            Some(Ok(false)),
            Some(Err(ClientError::Unavailable("offline".into()))),
        ] {
            let error = confirm_stop(reply, || Err("service still running".into()));
            assert_eq!(error.unwrap_err(), "service still running");
        }
        assert!(confirm_stop(None, || Ok(())).is_ok());
        assert!(confirm_stop(Some(Ok(true)), || panic!()).is_ok());
        let rejected = Some(Err(ClientError::Rejected("denied".into())));
        assert_eq!(confirm_stop(rejected, || panic!()).unwrap_err(), "denied");
    }
}
