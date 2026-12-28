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

fn defer_sync(enabled: bool, state: CoreLifecycleState, age: u64, pending: Option<bool>) -> bool {
    const LEGACY_BOOT_LIMIT: u64 = params::MAX_AUTOSTART_DELAY_SECONDS as u64 + 30 + 10;
    state == CoreLifecycleState::Starting
        || (enabled && state == CoreLifecycleState::Stopped && pending.unwrap_or(age <= LEGACY_BOOT_LIMIT))
}

fn process_age(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut created: FILETIME = std::mem::zeroed();
        let (mut exit, mut kernel, mut user) = (created, created, created);
        let ok = GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
        Some((now.as_secs() + 11644473600).saturating_sub(ticks / 10_000_000))
    }
}

pub(super) fn sync_waiting(service: &str, elapsed: u64) -> bool {
    if let Some(live) = daemon_status(service) {
        let age = process_age(live.daemon_pid).unwrap_or(elapsed);
        return defer_sync(live.autostart_enabled, live.core_state, age, live.autostart_pending);
    }
    let Ok(status) = scm::query_service_status(service) else { return false };
    if !matches!(status.state.as_str(), "running" | "starting") {
        return false;
    }
    if status.state == "running" && helper::service_image_path(service).as_deref().is_some_and(helper::legacy_image) {
        return false;
    }
    let enabled = params::read_autostart_config(service).is_none_or(|boot| boot.enabled);
    let age = status.pid.and_then(process_age).unwrap_or(elapsed);
    defer_sync(enabled, CoreLifecycleState::Stopped, age, None)
}

struct ServiceParameters(Vec<(&'static str, Option<winreg::RegValue>)>);

impl ServiceParameters {
    fn capture(mut read: impl FnMut(&str) -> std::io::Result<winreg::RegValue>) -> Result<Self, String> {
        let mut values = Vec::new();
        for name in ["PanelUserSid", "AutostartEnabled", "AutostartDelaySeconds", "SkipInitialAutostart"] {
            let value = match read(name) {
                Ok(value) => Some(value),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("读取原服务参数 {name} 失败: {e}")),
            };
            values.push((name, value));
        }
        Ok(Self(values))
    }

    fn restore(
        &self,
        mut write: impl FnMut(&'static str, Option<&winreg::RegValue>) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        for (name, value) in &self.0 {
            if let Err(error) = write(name, value.as_ref()) {
                errors.push(format!("恢复服务参数 {name} 失败: {error}"));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    fn restore_key(&self, key: &winreg::RegKey) -> Result<(), String> {
        self.restore(|name, value| match value {
            Some(value) => key.set_raw_value(name, value),
            None => match key.delete_value(name) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            },
        })
    }

    fn read(service: &str) -> Result<(winreg::RegKey, Self), String> {
        use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE};
        let key = winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(
                format!(r"SYSTEM\CurrentControlSet\Services\{service}\Parameters"),
                KEY_QUERY_VALUE | KEY_SET_VALUE,
            )
            .map_err(|e| e.to_string())?;
        let saved = Self::capture(|name| key.get_raw_value(name))?;
        Ok((key, saved))
    }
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

fn ensure_daemon(service: &str) -> Result<u32, String> {
    let status = scm::query_service_status(service)?;
    if status.state != "running" {
        params::write_skip_initial_autostart(service, true)?;
        scm::start_service(service)?;
    }
    wait_daemon_ready(service)
}

fn confirm_start(status: DaemonStatus) -> Result<(), String> {
    if status.core_state == CoreLifecycleState::Running {
        Ok(())
    } else {
        Err(status.last_error.unwrap_or_else(|| "核心未进入运行状态".into()))
    }
}

pub(super) fn start_core_via_daemon(service: &str) -> Result<(), String> {
    confirm_start(block_on_control(control::start_core(service, ensure_daemon(service)?))?)
}

pub(super) fn start_snapshot(service: &str) -> Result<(), String> {
    confirm_start(block_on_control(control::start_snapshot(service, ensure_daemon(service)?))?)
}

fn resume_snapshot(
    version: &str,
    mut select_source: impl FnMut(bool) -> Result<(), String>,
    start: impl FnOnce(bool) -> Result<(), String>,
) -> Result<(), String> {
    if version == singboard_service::HELPER_VERSION || matches!(version, "2.0.4" | "2.0.5") {
        return start(true);
    }
    select_source(false)?;
    let result = start(false);
    match (result, select_source(true)) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(format!("恢复源配置路径失败: {error}")),
        (Err(start), Err(error)) => Err(format!("{start}；恢复源配置路径失败: {error}")),
    }
}

fn restore_daemon(service: &str, was_running: bool) -> Result<(), String> {
    let pid = ensure_daemon(service)?;
    if !was_running {
        return Ok(());
    }
    let status = block_on_control(control::get_status(service, pid))?;
    if status.core_state == CoreLifecycleState::Running {
        return Ok(());
    }
    let (_, source, _) = params::read_service_sources(service)?;
    resume_snapshot(
        &status.helper_version,
        |restore| params::write_source_config(service, if restore { &source } else { "" }),
        |snapshot| {
            let live = if snapshot {
                block_on_control(control::start_snapshot(service, pid))?
            } else {
                block_on_control(control::start_core(service, pid))?
            };
            confirm_start(live)
        },
    )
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

pub(super) fn select_via_daemon(service: &str, pid: u32, config: &std::path::Path) -> Result<(), String> {
    let live = block_on_control(control::get_status(service, pid))?;
    if live.helper_version != singboard_service::HELPER_VERSION {
        return Err("请先同步服务组件后再切换配置".into());
    }
    block_on_control(control::use_config(service, pid, &config.to_string_lossy())).map(|_| ())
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

pub(super) fn preserve_deployment(
    deployment: Option<helper::Deployment>,
    applied: Option<super::snapshot::AppliedSnapshot>,
) {
    if let Some(helper) = deployment {
        helper.abandon_cleanup();
    }
    if let Some(tx) = applied {
        tx.abandon_cleanup();
    }
}

pub fn configure(
    service: &str,
    plan: &runtime::SnapshotPlan,
    user_sid: &str,
    start_core: bool,
    autostart_override: Option<AutostartConfig>,
) -> Result<(), String> {
    let startup = if start_core { Startup::Start } else { Startup::Resume };
    configure_service(service, plan, user_sid, startup, autostart_override, None)
}

pub(super) fn configure_for_update(
    service: &str,
    plan: &runtime::SnapshotPlan,
    user_sid: &str,
) -> Result<(), String> {
    configure_service(service, plan, user_sid, Startup::Update, None, None)
}

enum Startup {
    Start,
    Resume,
    Update,
}

pub(super) fn refresh_service(service: &str, user_sid: &str, start: bool) -> Result<(), String> {
    let current = runtime::Snapshot::read(service)?;
    let plan = current.plan_refresh_config()?;
    let startup = if start { Startup::Start } else { Startup::Resume };
    configure_service(service, &plan, user_sid, startup, None, Some(&current))
}

fn check_selection(expected: &runtime::Snapshot, current: &runtime::Snapshot) -> Result<(), String> {
    if expected.source_config != current.source_config || expected.config_pending != current.config_pending {
        return Err("配置已变更，请重新执行操作".into());
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub(super) enum PreviousCore {
    Stopped,
    Running,
    LegacyRunning,
}

impl PreviousCore {
    pub(super) fn was_running(&self) -> bool {
        !matches!(self, Self::Stopped)
    }

    pub(super) fn restore(&self, service: &str) -> Result<(), String> {
        match self {
            Self::LegacyRunning => scm::start_service(service),
            _ => restore_daemon(service, self.was_running()),
        }
    }
}

pub(super) fn previous_core(
    service: &str,
    status: &scm::ServiceStatus,
    state: Option<CoreLifecycleState>,
    image: Option<&str>,
) -> Result<PreviousCore, String> {
    let active = matches!(status.state.as_str(), "running" | "starting");
    if state.is_none() && status.state == "running" && image.is_some_and(helper::legacy_image) {
        if let Some(pid) = status.pid
            && block_on_control(async {
                Ok(singboard_service::telemetry::query(service, pid).await)
            })?.is_some()
        {
            return Ok(PreviousCore::LegacyRunning);
        }
        return Err("无法核实旧版服务的运行状态，请先停止旧版服务再升级".into());
    }
    Ok(if core_was_running(active, state)? { PreviousCore::Running } else { PreviousCore::Stopped })
}

fn core_was_running(daemon_running: bool, state: Option<CoreLifecycleState>) -> Result<bool, String> {
    if !daemon_running {
        return Ok(false);
    }
    match state {
        Some(CoreLifecycleState::Running | CoreLifecycleState::Starting) => Ok(true),
        Some(CoreLifecycleState::Stopped | CoreLifecycleState::Failed) => Ok(false),
        _ => Err("无法确认核心状态，已取消服务变更，请稍后重试".into()),
    }
}

pub(super) fn recover_install(
    mut deployment: Option<helper::Deployment>,
    applied: Option<super::snapshot::AppliedSnapshot>,
    restore_parameters: impl FnOnce(&mut Vec<String>),
    resume: impl FnOnce(&mut Vec<String>),
) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(helper) = &mut deployment
        && let Err(e) = helper.rollback()
    {
        errors.push(e);
    }
    if let Some(tx) = applied
        && let Err(e) = tx.rollback()
    {
        errors.push(format!("恢复服务运行文件失败: {e}"));
    }
    restore_parameters(&mut errors);
    if errors.is_empty() {
        resume(&mut errors);
    }
    errors
}

fn configure_service(
    service: &str,
    plan: &runtime::SnapshotPlan,
    user_sid: &str,
    startup: Startup,
    autostart_override: Option<AutostartConfig>,
    expected: Option<&runtime::Snapshot>,
) -> Result<(), String> {
    let status = scm::query_service_status(service)?;
    let installed = status.state != "not_installed";
    let previous = installed.then(|| runtime::Snapshot::read(service)).transpose()?;
    if let Some(expected) = expected {
        check_selection(expected, previous.as_ref().ok_or("服务已卸载")?)?;
    }
    let parameters = installed.then(|| ServiceParameters::read(service)).transpose()?;
    let previous_image = installed.then(|| {
        helper::service_image_path(service).ok_or("无法读取原服务程序路径，已取消安装")
    }).transpose()?;
    let was_daemon_running = matches!(status.state.as_str(), "running" | "starting");
    let live = was_daemon_running.then(|| daemon_status(service)).flatten();
    let prior = previous_core(service, &status, live.map(|s| s.core_state), previous_image.as_deref())?;
    let was_core_running = prior.was_running();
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
    if let Some(expected) = expected
        && let Err(error) = runtime::Snapshot::read(service).and_then(|now| check_selection(expected, &now))
    {
        if was_daemon_running && let Err(e) = prior.restore(service) {
            return Err(format!("{error}，恢复服务失败: {e}"));
        }
        return Err(error);
    }
    let mut created = false;
    let mut applied = None;
    let mut deployment = None;
    let result = (|| {
        let snapshot = plan.apply(previous.as_ref(), &mut applied)?;
        let deployed = helper::deploy_helper(&mut deployment)?;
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
        scm::start_service(service)?;
        let daemon_pid = wait_daemon_ready(service)?;
        if matches!(startup, Startup::Start) || (matches!(startup, Startup::Resume) && was_core_running) {
            confirm_start(block_on_control(control::start_core(service, daemon_pid))?)?;
        }
        scm::delete_startup_task(service)
    })();
    if let Err(error) = result {
        let mut errors = vec![error];
        if let Some(previous) = &previous {
            if let Err(e) = scm::stop_service(service) {
                preserve_deployment(deployment.take(), applied.take());
                errors.push(format!("停止新服务失败，已保留运行文件与备份: {e}"));
            } else {
                errors.extend(recover_install(deployment.take(), applied.take(), |errors| {
                    if let Err(e) = previous.publish(service) {
                        errors.push(format!("恢复原服务配置失败: {e}"));
                    }
                    if let Some((key, saved)) = &parameters
                        && let Err(e) = saved.restore_key(key)
                    {
                        errors.push(e);
                    }
                    if let Some(image) = &previous_image
                        && let Err(e) = scm::update_service_bin_path(service, image)
                    {
                        errors.push(format!("恢复原服务路径失败: {e}"));
                    }
                }, |errors| {
                    if !was_daemon_running {
                        return;
                    }
                    if let Err(e) = prior.restore(service) {
                        errors.push(format!("恢复旧服务失败: {e}"));
                    }
                    if let Some((key, saved)) = &parameters
                        && let Err(e) = saved.restore_key(key)
                    {
                        errors.push(e);
                    }
                }));
            }
        } else {
            if created {
                if let Err(error) = scm::uninstall_service(service) {
                    preserve_deployment(deployment.take(), applied.take());
                    errors.push(format!("撤销服务安装失败，已保留运行文件与备份: {error}"));
                }
            }
            if let Some(mut helper) = deployment.take() {
                if let Err(error) = helper.rollback() {
                    errors.push(error);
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
    if let Some(helper) = deployment {
        helper.commit();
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
    fn old_daemons_restore_the_source_even_when_starting_fails() {
        for failure in [false, true] {
            let selected = std::cell::Cell::new(true);
            let result = resume_snapshot(
                "2.0.3",
                |value| { selected.set(value); Ok(()) },
                |snapshot| {
                    assert!(!snapshot);
                    assert!(!selected.get());
                    if failure { Err("failed".into()) } else { Ok(()) }
                },
            );
            assert_eq!(result.is_err(), failure);
            assert!(selected.get());
        }
        for version in ["2.0.4", "2.0.5", singboard_service::HELPER_VERSION] {
            resume_snapshot(version, |_| panic!(), |snapshot| {
                assert!(snapshot);
                Ok(())
            }).unwrap();
        }
    }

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

    #[test]
    fn interrupted_start_cannot_confirm_install_or_recovery() {
        let status = DaemonStatus {
            protocol_version: control::CONTROL_PROTOCOL_VERSION,
            helper_version: singboard_service::HELPER_VERSION.into(),
            daemon_pid: 1,
            core_state: CoreLifecycleState::Stopped,
            core_pid: None,
            uptime_seconds: None,
            last_error: Some("cancelled".into()),
            last_startup_warning: None,
            autostart_enabled: true,
            autostart_delay_seconds: 0,
            autostart_pending: None,
        };
        assert_eq!(confirm_start(status.clone()).unwrap_err(), "cancelled");
        assert!(confirm_start(DaemonStatus { core_state: CoreLifecycleState::Running, ..status }).is_ok());
    }

    #[test]
    fn automatic_sync_keeps_the_boot_window_and_respects_manual_stop() {
        assert!(defer_sync(true, CoreLifecycleState::Stopped, 8, None));
        assert!(!defer_sync(true, CoreLifecycleState::Stopped, 3700, None));
        assert!(!defer_sync(false, CoreLifecycleState::Stopped, 4, None));
        assert!(!defer_sync(true, CoreLifecycleState::Running, 4, None));
        assert!(!defer_sync(true, CoreLifecycleState::Stopped, 1, Some(false)));
        assert!(defer_sync(true, CoreLifecycleState::Stopped, 200, Some(true)));
        assert!(defer_sync(true, CoreLifecycleState::Starting, 100, None));
    }

    #[test]
    fn failed_service_install_restores_missing_and_present_parameters() {
        use winreg::types::ToRegValue;
        let saved = ServiceParameters::capture(|key| match key {
            "PanelUserSid" => Ok("old".to_reg_value()),
            "AutostartEnabled" => Ok(1u32.to_reg_value()),
            "AutostartDelaySeconds" => Ok(20u32.to_reg_value()),
            _ => Err(std::io::ErrorKind::NotFound.into()),
        }).unwrap();
        let mut restored = Vec::new();
        saved.restore(|key, value| {
            restored.push((key, value.map(|v| v.bytes.clone())));
            Ok(())
        }).unwrap();
        assert!(restored.contains(&("PanelUserSid", Some("old".to_reg_value().bytes))));
        assert!(restored.contains(&("AutostartEnabled", Some(1u32.to_reg_value().bytes))));
        assert!(restored.contains(&("AutostartDelaySeconds", Some(20u32.to_reg_value().bytes))));
        assert!(restored.contains(&("SkipInitialAutostart", None)));
        assert!(ServiceParameters::capture(|_| Err(std::io::ErrorKind::PermissionDenied.into())).is_err());
    }

    #[test]
    fn legacy_daemon_keeps_the_original_delay_during_upgrade() {
        for age in [40, 100, 3599, 3639] {
            assert!(defer_sync(true, CoreLifecycleState::Stopped, age, None));
            assert!(!defer_sync(true, CoreLifecycleState::Stopped, age, Some(false)));
        }
    }

    #[test]
    fn unavailable_status_cannot_turn_a_stopped_core_into_a_running_one() {
        assert!(core_was_running(true, None).is_err());
        assert!(!core_was_running(false, None).unwrap());
        assert!(!core_was_running(true, Some(CoreLifecycleState::Stopped)).unwrap());
        assert!(core_was_running(true, Some(CoreLifecycleState::Running)).unwrap());
    }

    #[test]
    fn elevated_refresh_rejects_a_selection_changed_during_preflight() {
        let mut current = runtime::Snapshot {
            core: "core".into(), config: "runtime.json".into(), working_dir: "work".into(),
            source_core: "source".into(), source_config: "A.json".into(), config_pending: false,
        };
        let captured = current.clone();
        assert!(check_selection(&captured, &current).is_ok());
        current.source_config = "B.json".into();
        current.config_pending = true;
        assert!(check_selection(&captured, &current).is_err());
    }

    #[test]
    fn running_legacy_host_requires_matching_version_and_live_telemetry() {
        let dir = tempfile::tempdir().unwrap();
        let version = helper::deployed_version_path(dir.path());
        let image = format!("\"{}\"", helper::deployed_helper_path(dir.path()).display());
        let pid = std::process::id();
        let name = format!("singboard-upgrade-test-{pid}");
        let sid = singboard_service::ipc::current_user_sid().unwrap();
        let host = singboard_service::telemetry::Server::start(&name, &sid).unwrap();
        let probe = |state: &str, pid| {
            let status = scm::ServiceStatus {
                state: state.into(), pid, uptime_seconds: None, exit_code: 0,
            };
            previous_core(&name, &status, None, Some(&image))
        };
        std::fs::write(&version, "1.2.7").unwrap();
        assert_eq!(probe("running", Some(pid)).unwrap(), PreviousCore::LegacyRunning);
        assert_eq!(probe("stopped", None).unwrap(), PreviousCore::Stopped);
        assert!(probe("starting", Some(pid)).is_err());
        assert!(probe("running", Some(pid + 1)).is_err());
        assert!(probe("running", None).is_err());
        std::fs::write(&version, "2.0.5").unwrap();
        assert!(probe("running", Some(pid)).is_err());
        std::fs::remove_file(&version).unwrap();
        assert!(probe("running", Some(pid)).is_err());
        drop(host);
        std::fs::write(&version, "1.2.7").unwrap();
        assert!(probe("running", Some(pid)).unwrap_err().contains("停止"));
    }
}
