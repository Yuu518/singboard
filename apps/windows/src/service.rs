#![allow(dead_code)]
mod quoting;
mod elevation {
    pub use super::quoting::quote_arg;
}
pub mod admin;
mod managed;
use singboard_service::SERVICE_NAME;
use singboard_service::control::{self, ClientError, CoreLifecycleState};
use singboard_service::params::{self, AutostartConfig, DEFAULT_AUTOSTART_DELAY_SECONDS};
pub(crate) mod helper;
mod install;
mod protected;
mod runtime;
pub(crate) mod scm;
mod snapshot;
mod source_files;

use std::path::Path;

pub use runtime::{CoreSync, Snapshot, UpdateReport};

pub fn snapshot() -> Result<Option<Snapshot>, String> {
    let name = service_name()?;
    if scm::query_service_status(&name)?.state == "not_installed" {
        return Ok(None);
    }
    Snapshot::read(&name).map(Some)
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoreCopy {
    pub files: Vec<(String, String)>,
    pub version: Result<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoreCopies {
    pub service_path: std::path::PathBuf,
    pub source_path: std::path::PathBuf,
    pub service: Option<CoreCopy>,
    pub source: Option<CoreCopy>,
}

impl CoreCopies {
    pub fn source_matches_service_files(&self) -> bool {
        let (Some(service), Some(source)) = (&self.service, &self.source) else {
            return false;
        };
        service.files.iter().all(|(name, hash)| {
            source
                .files
                .iter()
                .any(|(other, known)| other.eq_ignore_ascii_case(name) && known == hash)
        })
    }
}

fn core_file_hashes(core: &Path) -> Result<Option<Vec<(String, String)>>, String> {
    if !core.is_file() {
        return Ok(None);
    }
    snapshot::core_file_paths(core)?
        .into_iter()
        .map(|(name, path)| Ok((name, singboard_core::update::hash(&path)?)))
        .collect::<Result<Vec<_>, String>>()
        .map(Some)
}

pub async fn core_copies() -> Result<Option<CoreCopies>, String> {
    let read = tokio::task::spawn_blocking(|| {
        let Some(snapshot) = snapshot()? else {
            return Ok::<_, String>(None);
        };
        let service = core_file_hashes(&snapshot.core)
            .map_err(|e| format!("读取服务核心失败：{e}"))?;
        let source = core_file_hashes(&snapshot.source_core)
            .map_err(|e| format!("读取工作目录核心失败：{e}"))?;
        Ok(Some((snapshot, service, source)))
    })
    .await
    .map_err(|e| e.to_string())??;
    let Some((snapshot, service, source)) = read else {
        return Ok(None);
    };
    let describe = async |path: &Path, files: Option<Vec<(String, String)>>| {
        let files = files?;
        let version = crate::commands::update::platform::probe_core_version(path)
            .await
            .map(|text| crate::core_actions::display_updated_version(&text, ""));
        Some(CoreCopy { files, version })
    };
    let (service, source) = tokio::join!(
        describe(&snapshot.core, service),
        describe(&snapshot.source_core, source)
    );
    Ok(Some(CoreCopies {
        service_path: snapshot.core,
        source_path: snapshot.source_core,
        service,
        source,
    }))
}

pub async fn sync_core(
    direction: CoreSync,
    origin: CoreCopy,
) -> Result<UpdateReport, String> {
    origin.version?;
    let service = tokio::task::spawn_blocking(service_name)
        .await
        .map_err(|e| e.to_string())??;
    let value = request_value(admin::Operation::SyncCore {
        service,
        direction,
        files: origin.files,
    })
    .await?;
    serde_json::from_value(value).map_err(|_| "同步进程返回了无效结果".into())
}

pub fn install(core: &Path, config: &Path) -> Result<(), String> {
    let name = singboard_service::SERVICE_NAME;
    if scm::query_service_status(name)?.state != "not_installed" {
        return Err("服务已经存在，请在干净的测试系统上验证安装".into());
    }
    let core = core.canonicalize().map_err(|e| e.to_string())?;
    let config = config.canonicalize().map_err(|e| e.to_string())?;
    let working_dir = config.parent().ok_or("配置目录无效")?;
    let sid = singboard_service::ipc::current_user_sid().map_err(|e| e.to_string())?;
    let plan = runtime::SnapshotPlan::capture(&core, &config, &working_dir.to_string_lossy())?;
    install::configure(
        name,
        &plan,
        &sid,
        false,
        Some(AutostartConfig {
            enabled: true,
            delay_seconds: DEFAULT_AUTOSTART_DELAY_SECONDS,
        }),
    )
}

pub fn data_dir() -> Result<std::path::PathBuf, String> {
    std::env::var_os("APPDATA")
        .map(|dir| std::path::PathBuf::from(dir).join("singboard"))
        .ok_or_else(|| "找不到应用数据目录".into())
}

pub fn service_name() -> Result<String, String> {
    managed::current_service_name(&data_dir()?)
}

pub fn autostart_enabled(service_name: &str) -> bool {
    params::read_autostart_config(service_name)
        .map(|cfg| cfg.enabled)
        .unwrap_or_else(|| scm::startup_task_exists(service_name))
}

pub struct Status {
    pub name: String,
    pub state: String,
    pub pid: Option<u32>,
    pub autostart: bool,
}

pub fn status() -> Result<Status, String> {
    let name = service_name()?;
    let status = scm::query_service_status(&name)?;
    let autostart = status.state != "not_installed" && autostart_enabled(&name);
    Ok(Status {
        name,
        state: status.state,
        pid: status.pid,
        autostart,
    })
}

static STARTUP_SYNC: tokio::sync::Mutex<Option<String>> = tokio::sync::Mutex::const_new(None);

fn sync_operation(elapsed: u64) -> Result<(Option<admin::Operation>, bool), String> {
    let operation = if scm::query_service_status(SERVICE_NAME)?.state == "not_installed" {
        managed::legacy_service_name(&data_dir()?)?.map(|service| admin::Operation::Migrate { service })
    } else {
        match helper::sync_needed(SERVICE_NAME)? {
            helper::SyncNeed::UpToDate => None,
            _ => Some(admin::Operation::Sync { service: SERVICE_NAME.into() }),
        }
    };
    let waiting = match &operation {
        Some(admin::Operation::Sync { service } | admin::Operation::Migrate { service }) => {
            install::sync_waiting(service, elapsed)
        }
        _ => false,
    };
    Ok((operation, waiting))
}

pub async fn sync(ready: tokio::sync::oneshot::Sender<()>) -> Result<String, String> {
    let mut guard = STARTUP_SYNC.lock().await;
    if let Some(cached) = guard.as_ref() {
        return Ok(cached.clone());
    }
    let started = std::time::Instant::now();
    let operation = loop {
        let (operation, waiting) = tokio::task::spawn_blocking(move || sync_operation(started.elapsed().as_secs()))
            .await.map_err(|e| e.to_string())??;
        if !waiting {
            break operation;
        }
        if ready.is_closed() {
            return Ok("cancelled".into());
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    };
    let outcome = if let Some(operation) = operation {
        if ready.send(()).is_err() {
            return Ok("cancelled".into());
        }
        let result = admin::request(
            operation,
            data_dir()?,
            singboard_service::ipc::current_user_sid().map_err(|e| e.to_string())?,
            |_| {},
        )
        .await?;
        result.as_str().unwrap_or("updated").to_string()
    } else {
        "ok".into()
    };
    *guard = Some(outcome.clone());
    Ok(outcome)
}

pub fn error_log() -> Result<String, String> {
    scm::read_service_error_log(&service_name()?)
}

pub async fn request(operation: admin::Operation) -> Result<(), String> {
    request_value(operation).await.map(|_| ())
}

async fn query_running_daemon() -> Result<(String, Option<u32>, String), String> {
    tokio::task::spawn_blocking(|| {
        let name = service_name()?;
        let status = scm::query_service_status(&name)?;
        let pid = if status.state == "running" {
            status.pid
        } else {
            None
        };
        Ok::<_, String>((name, pid, status.state))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn control(action: &'static str) -> Result<(), String> {
    let (service, daemon_pid, _) = query_running_daemon().await?;
    if let Some(pid) = daemon_pid
        && (action == "stop"
            || !params::read_service_sources(&service).is_ok_and(|(_, _, pending)| pending)
            || control::get_status(&service, pid).await
                .is_ok_and(|live| live.helper_version == singboard_service::HELPER_VERSION))
    {
        let res = match action {
            "start" => control::start_core(&service, pid).await,
            "stop" => control::stop_core(&service, pid).await,
            _ => control::restart_core(&service, pid).await,
        };
        match res {
            Ok(_) => return Ok(()),
            Err(ClientError::Unavailable(_)) => {}
            Err(ClientError::Rejected(msg) | ClientError::Protocol(msg)) => return Err(msg),
        }
    }
    let operation = match action {
        "start" => admin::Operation::Start { service },
        "stop" => admin::Operation::Stop { service },
        _ => admin::Operation::Restart { service },
    };
    request(operation).await
}

pub async fn use_config(config: &Path) -> Result<(), String> {
    let guard = admin::service_guard()?;
    let (service, daemon_pid, scm_state) = query_running_daemon().await?;
    if scm_state == "not_installed" {
        return Ok(());
    }
    if let Some(pid) = daemon_pid
        && control::get_status(&service, pid).await
            .is_ok_and(|live| live.helper_version == singboard_service::HELPER_VERSION)
    {
        let path_str = config.to_string_lossy().to_string();
        match control::use_config(&service, pid, &path_str).await {
            Ok(_) => return Ok(()),
            Err(ClientError::Unavailable(_)) => {}
            Err(ClientError::Rejected(msg) | ClientError::Protocol(msg)) => return Err(msg),
        }
    }
    drop(guard);
    request(admin::Operation::UseConfig {
        service,
        config: config.to_path_buf(),
    })
    .await
}

pub async fn set_autostart(enabled: bool, delay: u32) -> Result<(), String> {
    let (service, daemon_pid, _) = query_running_daemon().await?;
    if let Some(pid) = daemon_pid {
        match control::set_autostart(&service, pid, enabled, delay).await {
            Ok(_) => return Ok(()),
            Err(ClientError::Unavailable(_)) => {}
            Err(ClientError::Rejected(msg) | ClientError::Protocol(msg)) => return Err(msg),
        }
    }
    request(admin::Operation::SetAutostart {
        service,
        enabled,
        delay,
    })
    .await
}

pub async fn request_value(operation: admin::Operation) -> Result<serde_json::Value, String> {
    request_with_progress(operation, |_| {}).await
}

pub async fn request_with_progress(
    operation: admin::Operation,
    progress: impl Fn(&str),
) -> Result<serde_json::Value, String> {
    admin::request(
        operation,
        data_dir()?,
        singboard_service::ipc::current_user_sid().map_err(|e| e.to_string())?,
        progress,
    )
    .await
    .map_err(|e| {
        if e == admin::CANCELLED {
            "已取消管理员授权".into()
        } else {
            e
        }
    })
}

pub fn run_child(pipe: &str, pid: u32) -> Result<(), String> {
    admin::run_child(pipe, pid, |_, _, _, _| Err("该操作不属于服务管理".into()))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum CoreState {
    #[default]
    Unknown,
    NotInstalled,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed(u32),
}

impl CoreState {
    pub fn is_stopped(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed(_))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "核心状态未知",
            Self::NotInstalled => "未安装服务",
            Self::Starting => "正在启动",
            Self::Running => "核心已启动",
            Self::Stopping => "正在停止",
            Self::Stopped | Self::Failed(_) => "核心已停止",
        }
    }
}

#[derive(Default)]
pub struct CoreActivity {
    running: bool,
    pid: Option<u32>,
}

impl CoreActivity {
    pub fn observe(&mut self, status: &RuntimeStatus) -> bool {
        if status.state.is_stopped() || status.state == CoreState::NotInstalled {
            *self = Self::default();
        }
        if status.state != CoreState::Running {
            return false;
        }
        let activated = !self.running || (status.core_pid.is_some() && self.pid != status.core_pid);
        self.running = true;
        self.pid = status.core_pid.or(self.pid);
        activated
    }
}

#[derive(Default)]
pub struct RuntimeStatus {
    pub core_pid: Option<u32>,
    pub state: CoreState,
    pub uptime: Option<u64>,
    pub error: Option<String>,
    pub startup_progress: Option<String>,
}

pub async fn runtime_status() -> Result<RuntimeStatus, String> {
    let (name, mut status) = tokio::task::spawn_blocking(|| {
        let name = service_name()?;
        let status = scm::query_service_status(&name)?;
        Ok::<_, String>((name, status))
    })
    .await
    .map_err(|err| err.to_string())??;
    if status.state == "running" {
        if let Some(pid) = status.pid {
            match control::get_status(&name, pid).await {
                Ok(live) => {
                    let mut result = RuntimeStatus::default();
                    result.state = match live.core_state {
                        CoreLifecycleState::Stopped => CoreState::Stopped,
                        CoreLifecycleState::Starting => {
                            result.startup_progress = live.last_startup_warning;
                            CoreState::Starting
                        }
                        CoreLifecycleState::Running => {
                            result.core_pid = live.core_pid;
                            result.uptime = live.uptime_seconds;
                            CoreState::Running
                        }
                        CoreLifecycleState::Stopping => CoreState::Stopping,
                        CoreLifecycleState::Failed => {
                            let err = live
                                .last_error
                                .as_deref()
                                .and_then(|text| text.lines().rfind(|line| !line.trim().is_empty()))
                                .map(str::to_owned)
                                .unwrap_or_else(|| "核心运行异常退出".into());
                            result.error = Some(err);
                            CoreState::Failed(1)
                        }
                    };
                    return Ok(result);
                }
                Err(ClientError::Unavailable(_)) => {
                    let uptime = singboard_service::telemetry::query(&name, pid).await;
                    let service = name.clone();
                    status = tokio::task::spawn_blocking(move || scm::query_service_status(&service))
                        .await
                        .map_err(|err| err.to_string())??;
                    if status.pid == Some(pid) && status.state == "running" {
                        status.uptime_seconds = uptime;
                    }
                }
                Err(_) => {}
            }
        }
    }
    let state = match status.state.as_str() {
        "running" => CoreState::Running,
        "stopped" if status.exit_code != 0 => CoreState::Failed(status.exit_code),
        "stopped" => CoreState::Stopped,
        "not_installed" => CoreState::NotInstalled,
        "starting" => CoreState::Starting,
        "stopping" => CoreState::Stopping,
        _ => CoreState::Unknown,
    };
    let error = if let CoreState::Failed(code) = state {
        let log = tokio::task::spawn_blocking(move || scm::read_service_error_log(&name))
            .await
            .ok()
            .and_then(Result::ok);
        Some(
            log.as_deref()
                .and_then(|text| text.lines().rfind(|line| !line.trim().is_empty()))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("服务退出码 {code}")),
        )
    } else {
        None
    };
    Ok(RuntimeStatus {
        core_pid: None,
        state,
        uptime: status.uptime_seconds,
        error,
        startup_progress: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn broken_executable_cannot_be_synced_even_when_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sing-box.exe");
        std::fs::write(&path, b"invalid executable").unwrap();
        let version = crate::commands::update::platform::probe_core_version(&path).await;
        assert!(version.is_err());
        let origin = CoreCopy {
            files: core_file_hashes(&path).unwrap().unwrap(),
            version,
        };
        for direction in [
            CoreSync::ToService { stop_core: false },
            CoreSync::ToService { stop_core: true },
            CoreSync::ToSource,
        ] {
            let error = sync_core(direction, origin.clone()).await.unwrap_err();
            assert_eq!(&error, origin.version.as_ref().unwrap_err());
        }
        let result = singboard_service::wrapper::check_config(&path, dir.path(), b"{}", &|| false);
        assert!(result.is_err());
    }

    #[test]
    fn extra_source_libraries_do_not_count_as_a_mismatch() {
        let copy = |files: &[(&str, &str)]| {
            Some(CoreCopy {
                files: files
                    .iter()
                    .map(|(name, hash)| (name.to_string(), hash.to_string()))
                    .collect(),
                version: Ok("v1.14.4".into()),
            })
        };
        let copies = |service, source| CoreCopies {
            service_path: Default::default(),
            source_path: Default::default(),
            service,
            source,
        };
        let service = copy(&[("sing-box.exe", "a"), ("libcronet.dll", "b")]);
        let same = copy(&[("sing-box.exe", "a"), ("LIBCRONET.dll", "b"), ("other.dll", "c")]);
        assert!(copies(service.clone(), same).source_matches_service_files());
        for source in [
            copy(&[("sing-box.exe", "x"), ("libcronet.dll", "b")]),
            copy(&[("sing-box.exe", "a"), ("libcronet.dll", "x")]),
            copy(&[("sing-box.exe", "a")]),
            None,
        ] {
            assert!(!copies(service.clone(), source).source_matches_service_files());
        }
        assert!(!copies(None, service).source_matches_service_files());
    }

    #[test]
    fn losing_a_status_sample_cannot_activate_an_edited_config() {
        let mut core = super::CoreActivity::default();
        let mut sample = super::RuntimeStatus { state: super::CoreState::Running, core_pid: Some(11), ..Default::default() };
        assert!(core.observe(&sample));
        assert!(!core.observe(&super::RuntimeStatus::default()));
        assert!(!core.observe(&sample));
        sample.core_pid = None;
        assert!(!core.observe(&sample));
        sample.core_pid = Some(11);
        assert!(!core.observe(&sample));
        sample.core_pid = Some(12);
        assert!(core.observe(&sample));
        sample.state = super::CoreState::Stopped;
        assert!(!core.observe(&sample));
        sample.state = super::CoreState::Running;
        assert!(core.observe(&sample));
    }
}
