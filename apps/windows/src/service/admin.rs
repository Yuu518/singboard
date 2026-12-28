//! Explicit, one-shot management requests. The elevated child never opens a GUI.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singboard_service::ipc;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::net::windows::named_pipe::ClientOptions;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetProcessId, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::*;

use super::{helper, runtime, scm};

pub const ADMIN_FLAG: &str = "--admin-operation";
pub const CANCELLED: &str = "elevation_cancelled";
static ADMIN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Serialize, Deserialize)]
pub enum Operation {
    Start {
        service: String,
    },
    Stop {
        service: String,
    },
    Restart {
        service: String,
    },
    Install {
        service: String,
        core: PathBuf,
        config: PathBuf,
        working_dir: PathBuf,
        delay: u32,
    },
    UseConfig {
        service: String,
        config: PathBuf,
    },
    Uninstall {
        service: String,
    },
    Sync {
        service: String,
    },
    Migrate {
        service: String,
    },
    SetAutostart {
        service: String,
        enabled: bool,
        delay: u32,
    },
    UpdateCore {
        service: String,
        staging: PathBuf,
        target: PathBuf,
        files: Vec<(String, String)>,
        stop_core: bool,
    },
    SyncCore {
        service: String,
        direction: runtime::CoreSync,
        files: Vec<(String, String)>,
    },
    ReplacePanel {
        source: PathBuf,
        target: PathBuf,
        hash: String,
        expected: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Request {
    operation: Operation,
    data_dir: PathBuf,
    user_sid: String,
}

#[derive(Serialize, Deserialize)]
enum Message {
    Progress(String),
    Finished(Result<Value, String>),
}

fn io_error(e: impl std::fmt::Display) -> String {
    format!("管理操作通信失败: {e}")
}

pub use super::quoting::quote_arg;

fn launch_admin(exe: &Path, parameters: &str) -> Result<OwnedHandle, String> {
    let verb = ipc::wide("runas");
    let file = ipc::wide(&exe.to_string_lossy());
    let args = ipc::wide(parameters);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of_val(&info) as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = args.as_ptr();
    info.nShow = 0;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let error = std::io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(1223) {
            CANCELLED.into()
        } else {
            format!("请求管理员权限失败: {error}")
        });
    }
    if info.hProcess.is_null() {
        return Err("未获取到管理进程句柄".into());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
}

pub async fn request(
    operation: Operation,
    data_dir: PathBuf,
    user_sid: String,
    progress: impl Fn(&str),
) -> Result<Value, String> {
    let _guard = ADMIN_LOCK
        .try_lock()
        .map_err(|_| "另一个管理操作正在进行中".to_string())?;
    let request = Request {
        operation,
        data_dir,
        user_sid,
    };
    validate(&request)?;
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io_error)?
        .as_nanos();
    let name = format!(r"\\.\pipe\singboard-admin-{}-{nonce}", std::process::id());
    let mut pipe = ipc::server(&name, &request.user_sid, false).map_err(io_error)?;
    let args = format!("{} {} {}", ADMIN_FLAG, quote_arg(&name), std::process::id());
    let exe = std::env::current_exe().map_err(io_error)?;
    let child = tokio::task::spawn_blocking(move || launch_admin(&exe, &args))
        .await
        .map_err(io_error)??;
    let child_pid = unsafe { GetProcessId(child.as_raw_handle()) };
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            tokio::select! {
                connected = pipe.connect() => {
                    connected.map_err(io_error)?;
                    if ipc::client_pid(&pipe).map_err(io_error)? == child_pid { break; }
                    pipe.disconnect().map_err(io_error)?;
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    if unsafe { WaitForSingleObject(child.as_raw_handle(), 0) } == 0 { return Err("管理进程在连接前退出".to_string()); }
                }
            }
        }
        ipc::send(&mut pipe, &request).await.map_err(io_error)
    }).await.map_err(|_| "等待管理进程连接超时".to_string())??;

    // Do not kill an in-flight transaction on timeout: it may be rolling back.
    loop {
        let message: Message =
            tokio::time::timeout(Duration::from_secs(180), ipc::receive(&mut pipe))
                .await
                .map_err(|_| "管理操作仍未返回结果，请刷新状态后检查，勿重复执行".to_string())?
                .map_err(io_error)?;
        match message {
            Message::Finished(result) => {
                let _ = ipc::send(&mut pipe, &true).await;
                return result;
            }
            Message::Progress(phase) => {
                progress(&phase);
            }
        }
    }
}

type Extra = fn(Operation, PathBuf, String, &dyn Fn(&str)) -> Result<Value, String>;

pub fn run_child(name: &str, parent_pid: u32, extra: Extra) -> Result<(), String> {
    if !ipc::is_elevated().map_err(io_error)? {
        return Err("管理入口需要管理员权限".into());
    }
    if parent_pid == 0 || !name.starts_with(&format!(r"\\.\pipe\singboard-admin-{parent_pid}-")) {
        return Err("无效的管理端点".into());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io_error)?
        .block_on(async {
            let mut pipe = {
                let mut attempts = 0u32;
                loop {
                    match ClientOptions::new().open(name) {
                        Ok(pipe) => break pipe,
                        Err(e) if e.raw_os_error() == Some(231) && attempts < 10 => {
                            attempts += 1;
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        Err(e) => return Err(io_error(e)),
                    }
                }
            };
            if ipc::server_pid(&pipe).map_err(io_error)? != parent_pid {
                return Err("管理端点进程不匹配".into());
            }
            let request: Request =
                tokio::time::timeout(Duration::from_secs(30), ipc::receive(&mut pipe))
                    .await
                    .map_err(io_error)?
                    .map_err(io_error)?;
            validate(&request)?;
            let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
            let worker = tokio::task::spawn_blocking(move || {
                let result = execute(request, extra, &|phase| {
                    let _ = sender.send(Message::Progress(phase.to_string()));
                });
                let _ = sender.send(Message::Finished(result));
            });
            while let Some(message) = receiver.recv().await {
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), ipc::send(&mut pipe, &message))
                        .await;
                if matches!(message, Message::Finished(_)) {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(5),
                        ipc::receive::<bool>(&mut pipe),
                    )
                    .await;
                    break;
                }
            }
            worker.await.map_err(io_error)?;
            Ok(())
        })
}

fn absolute(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.as_os_str().to_string_lossy().contains('\0') {
        return Err("管理操作必须使用绝对路径".into());
    }
    Ok(())
}

fn valid_service(name: &str) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= 256
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | '"' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}'
                )
        })
}

fn validate(request: &Request) -> Result<(), String> {
    absolute(&request.data_dir)?;
    if !ipc::valid_sid(&request.user_sid) {
        return Err("无效的原用户身份".into());
    }
    let service = match &request.operation {
        Operation::Start { service }
        | Operation::Stop { service }
        | Operation::Restart { service }
        | Operation::Uninstall { service }
        | Operation::Sync { service }
        | Operation::Migrate { service }
        | Operation::SetAutostart { service, .. } => Some(service),
        Operation::UseConfig { service, config } => {
            absolute(config)?;
            Some(service)
        }
        Operation::Install {
            service,
            core,
            config,
            working_dir,
            ..
        } => {
            absolute(core)?;
            absolute(config)?;
            absolute(working_dir)?;
            Some(service)
        }
        Operation::UpdateCore {
            service,
            staging,
            target,
            files,
            ..
        } => {
            absolute(staging)?;
            absolute(target)?;
            validate_files(files)?;
            Some(service)
        }
        Operation::SyncCore { service, files, .. } => {
            validate_files(files)?;
            Some(service)
        }
        Operation::ReplacePanel {
            source,
            target,
            hash,
            expected,
        } => {
            absolute(source)?;
            absolute(target)?;
            if [hash, expected].iter().any(|h| h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit())) {
                return Err("无效的面板校验值".into());
            }
            None
        }
    };
    if service.is_some_and(|name| !valid_service(name)) {
        return Err("无效的服务名称".into());
    }
    Ok(())
}

fn validate_files(files: &[(String, String)]) -> Result<(), String> {
    if files.is_empty()
        || files.iter().any(|(name, hash)| {
            !valid_asset_name(name)
                || hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err("无效的更新文件清单".into());
    }
    Ok(())
}

fn valid_asset_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '"'))
        && (name.eq_ignore_ascii_case("sing-box.exe")
            || name.to_ascii_lowercase().ends_with(".dll"))
}

fn select_config(
    state: &str,
    pid: Option<u32>,
    live: impl FnOnce(u32) -> Result<(), String>,
    stopped: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    match (state, pid) {
        ("running", Some(pid)) => live(pid),
        ("stopped", _) => stopped(),
        _ => Err("服务状态正在变化，请稍后重试切换配置".into()),
    }
}

pub(super) fn service_guard() -> Result<OwnedHandle, String> {
    management_guard(r"Global\Singboard.Service.Management")
}

fn management_guard(name: &str) -> Result<OwnedHandle, String> {
    let name = ipc::wide(name);
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io_error(std::io::Error::last_os_error()));
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let guard = unsafe { OwnedHandle::from_raw_handle(handle) };
    if exists {
        return Err("另一个管理操作正在进行中".into());
    }
    Ok(guard)
}

fn execute(request: Request, _extra: Extra, progress: &dyn Fn(&str)) -> Result<Value, String> {
    let _guard = service_guard()?;
    let Request {
        operation,
        data_dir,
        user_sid,
    } = request;
    match operation {
        Operation::Start { service } => {
            super::managed::start_with_snapshot(&data_dir, &service, &user_sid, false)?
        }
        Operation::Stop { service } => super::install::stop_core(&service)?,
        Operation::Restart { service } => {
            super::managed::start_with_snapshot(&data_dir, &service, &user_sid, true)?
        }
        Operation::Install {
            service,
            core,
            config,
            working_dir,
            delay,
        } => {
            if scm::query_service_status(super::SERVICE_NAME)?.state == "not_installed" {
                if let Some(old_name) = super::managed::legacy_service_name(&data_dir)? {
                    super::managed::migrate(&data_dir, &old_name, &user_sid)?;
                }
            }
            let plan = runtime::SnapshotPlan::capture(&core, &config, &working_dir.to_string_lossy())?;
            super::managed::configure(
                &service,
                &plan,
                &user_sid,
                false,
                Some(singboard_service::params::AutostartConfig {
                    enabled: true,
                    delay_seconds: delay,
                }),
            )?;
        }
        Operation::UseConfig { service, config } => {
            if service != super::SERVICE_NAME {
                return Err("请先同步旧版服务组件".into());
            }
            let status = scm::query_service_status(&service)?;
            select_config(&status.state, status.pid,
                |pid| super::install::select_via_daemon(&service, pid, &config),
                || {
                    let current = runtime::Snapshot::read(&service)?;
                    let plan = current.plan_refresh_with_config(&config)?;
                    super::managed::configure(&service, &plan, &user_sid, false, None)
                },
            )?;
        }
        Operation::Uninstall { service } => {
            scm::delete_startup_task(&service)?;
            scm::uninstall_service(&service)?;
            let protected = super::protected::Directory::open(false).ok();
            let helper_dir = protected
                .as_ref()
                .map(|directory| directory.path())
                .unwrap_or(&data_dir);
            for path in [
                helper::deployed_helper_path(helper_dir),
                helper::deployed_version_path(helper_dir),
            ] {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            runtime::remove_all_runtimes();
            super::managed::cleanup_legacy_files(&data_dir)?;
        }
        Operation::Sync { service } => {
            super::install::refresh_service(&service, &user_sid, false)?;
            super::managed::cleanup_legacy_files(&data_dir)?;
            return Ok(Value::String("updated".into()));
        }
        Operation::Migrate { service } => {
            super::managed::migrate(&data_dir, &service, &user_sid)?;
            return Ok(Value::String("migrated".into()));
        }
        Operation::SetAutostart {
            service,
            enabled,
            delay,
        } => {
            singboard_service::params::write_autostart_config(&service, enabled, delay)?;
            let _ = scm::delete_startup_task(&service);
            let _ = super::install::set_autostart_via_daemon(&service, enabled, delay);
        }
        Operation::UpdateCore {
            service,
            staging,
            target,
            files,
            stop_core,
        } => {
            use sha2::{Digest, Sha256};
            let mut verified = Vec::new();
            for (name, expected) in &files {
                let bytes = std::fs::read(staging.join(name)).map_err(|e| e.to_string())?;
                if format!("{:x}", Sha256::digest(&bytes)) != *expected {
                    return Err(format!("更新文件已发生变化: {name}"));
                }
                verified.push((name.clone(), bytes));
            }
            // Apply precisely the bytes authenticated above, not mutable staging files.
            let service = if service != super::SERVICE_NAME
                && scm::query_service_status(&service)?.state != "not_installed"
            {
                super::managed::migrate(&data_dir, &service, &user_sid)?;
                super::SERVICE_NAME.to_string()
            } else {
                service
            };
            let report = runtime::apply_update(
                &user_sid, &service, &target, &verified, stop_core, &progress,
            )?;
            return serde_json::to_value(report).map_err(|e| e.to_string());
        }
        Operation::SyncCore {
            service,
            direction,
            files,
        } => {
            if service != super::SERVICE_NAME {
                return Err("请先同步旧版服务组件".into());
            }
            let report = runtime::sync_core(&user_sid, &service, direction, &files, &progress)?;
            return serde_json::to_value(report).map_err(|e| e.to_string());
        }
        Operation::ReplacePanel {
            source,
            target,
            hash,
            expected,
        } => {
            let _source_dir =
                super::protected::Directory::pin(source.parent().ok_or("更新源目录无效")?)?;
            let _target_dir =
                super::protected::Directory::pin(target.parent().ok_or("面板目录无效")?)?;
            super::snapshot::require_regular_source(&source)?;
            super::snapshot::require_regular_source(&target)?;
            let content = std::fs::read(&source).map_err(|e| format!("读取更新文件失败: {e}"))?;
            crate::maintenance::replace_checked(&target, &content, &hash, &expected)?;
        }
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_asset_names_and_service_names() {
        assert!(valid_asset_name("libcronet.dll"));
        assert!(!valid_asset_name("../evil.dll"));
        assert!(!valid_asset_name("C:evil.dll"));
        assert!(!valid_service("x\" stop other"));
        assert!(valid_service("sing-box 测试"));
    }
    #[test]
    fn quotes_paths_without_losing_trailing_slashes() {
        assert_eq!(quote_arg(r"C:\App Data\"), "\"C:\\App Data\\\\\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn elevated_selection_never_bypasses_a_live_daemon() {
        let result = select_config("running", Some(7), |pid| {
            assert_eq!(pid, 7);
            Err("unavailable".into())
        }, || panic!());
        assert_eq!(result.unwrap_err(), "unavailable");
        for (state, pid) in [("running", None), ("starting", Some(7)), ("stopping", None)] {
            assert!(select_config(state, pid, |_| panic!(), || panic!()).is_err());
        }
        assert!(select_config("stopped", None, |_| panic!(), || Ok(())).is_ok());
    }

    #[test]
    fn elevated_operations_hold_the_guard_across_processes_until_publication() {
        let key = "SINGBOARD_TEST_ADMIN_GUARD";
        if let Ok(name) = std::env::var(key) {
            assert_eq!(management_guard(&name).unwrap_err(), "另一个管理操作正在进行中");
            return;
        }
        let name = format!(r"Global\Singboard.Test.Management.{}", std::process::id());
        let guard = management_guard(&name).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("elevated_operations_hold_the_guard_across_processes_until_publication")
            .env(key, &name)
            .output().unwrap();
        assert!(result.status.success());
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        drop(guard);
        assert!(management_guard(&name).is_ok());
    }
}
