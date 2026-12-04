use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;

use crate::params::{is_reparse_point, read_service_params, resolve_service_error_log_path};

static SERVICE_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
const SERVICE_TYPE: ServiceType = ServiceType::OWN_PROCESS;
const STDERR_TAIL_BYTES: usize = 64 * 1024;
const GRACEFUL_STOP_SECONDS: u64 = 5;
const STARTUP_ATTEMPT_TIMEOUTS: [u64; 3] = [15, 20, 25];
const STARTUP_RETRY_DELAY_SECONDS: u64 = 2;
const STARTUP_SETTLE_MS: u64 = 250;
const STARTUP_FALLBACK_ALIVE_MS: u64 = 1500;
const CACHE_LOCK_WAIT_SECONDS: u64 = 2;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn attach_kill_on_close_job(child: &Child) -> Result<JobHandle, String> {
    use windows_sys::Win32::System::JobObjects::*;

    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(format!(
                "CreateJobObjectW failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let handle = JobHandle(job);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            handle.0,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            return Err(format!(
                "SetInformationJobObject failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        if AssignProcessToJobObject(handle.0, child.as_raw_handle()) == 0 {
            return Err(format!(
                "AssignProcessToJobObject failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(handle)
    }
}

struct StderrState {
    tail: VecDeque<u8>,
    eof: bool,
}

#[derive(Clone)]
struct StderrBuffer {
    inner: Arc<(Mutex<StderrState>, Condvar)>,
}

impl StderrBuffer {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(StderrState {
                    tail: VecDeque::with_capacity(STDERR_TAIL_BYTES),
                    eof: false,
                }),
                Condvar::new(),
            )),
        }
    }

    fn append(&self, chunk: &[u8]) {
        let (lock, _) = &*self.inner;
        if let Ok(mut state) = lock.lock() {
            let excess = (state.tail.len() + chunk.len()).saturating_sub(STDERR_TAIL_BYTES);
            state.tail.drain(..excess);
            state.tail.extend(chunk);
        }
    }

    fn finish(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut state) = lock.lock() {
            state.eof = true;
            cvar.notify_all();
        }
    }

    fn snapshot(&self) -> String {
        let (lock, _) = &*self.inner;
        let Ok(mut state) = lock.lock() else {
            return String::new();
        };
        String::from_utf8_lossy(state.tail.make_contiguous())
            .trim()
            .to_string()
    }

    fn wait_and_snapshot(&self, timeout: Duration) -> Option<String> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut state) = lock.lock() else {
            return None;
        };
        if !state.eof {
            let deadline = Instant::now() + timeout;
            while !state.eof {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let Ok((guard, result)) = cvar.wait_timeout(state, remaining) else {
                    return None;
                };
                state = guard;
                if result.timed_out() {
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(state.tail.make_contiguous())
            .trim()
            .to_string();
        (!text.is_empty()).then_some(text)
    }
}

struct CoreProcess {
    child: Child,
    stderr: StderrBuffer,
    job: JobHandle,
}

impl CoreProcess {
    fn spawn(command: &mut Command) -> Result<Self, String> {
        let mut child = command
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn sing-box: {e}"))?;
        let job = match attach_kill_on_close_job(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or("Failed to capture sing-box stderr")?;
        let stderr = StderrBuffer::new();
        let writer = stderr.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("singbox-stderr".into())
            .spawn(move || {
                drain_stderr(stderr_pipe, &writer);
            })
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Failed to capture sing-box stderr: {error}"));
        }
        Ok(Self {
            child,
            stderr,
            job,
        })
    }
}

fn drain_stderr(mut reader: impl std::io::Read, buffer_out: &StderrBuffer) {
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => buffer_out.append(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buffer_out.finish();
}

#[cfg(test)]
fn read_stderr_tail(reader: impl std::io::Read) -> String {
    let buf = StderrBuffer::new();
    drain_stderr(reader, &buf);
    buf.wait_and_snapshot(Duration::ZERO).unwrap_or_default()
}

fn get_service_name() -> &'static str {
    SERVICE_NAME.get().map(|s| s.as_str()).unwrap_or("sing-box")
}

pub fn run_service(service_name: &str) -> Result<(), String> {
    SERVICE_NAME.set(service_name.to_string()).ok();
    service_dispatcher::start(get_service_name(), ffi_service_main)
        .map_err(|e| format!("Failed to start service dispatcher: {:?}", e))
}

windows_service::define_windows_service!(ffi_service_main, service_main);

fn service_main(arguments: Vec<OsString>) {
    if let Err(e) = run_service_inner(arguments) {
        eprintln!("Service error: {}", e);
    }
}

fn make_pending_status(checkpoint: u32, wait_hint_secs: u64) -> ServiceStatus {
    ServiceStatus {
        service_type: SERVICE_TYPE,
        current_state: ServiceState::StartPending,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint,
        wait_hint: Duration::from_secs(wait_hint_secs),
        process_id: None,
    }
}

fn make_stopped_status() -> ServiceStatus {
    ServiceStatus {
        service_type: SERVICE_TYPE,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(1),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    }
}

fn read_stderr_output(child: &CoreProcess) -> Option<String> {
    child.stderr.wait_and_snapshot(Duration::from_secs(2))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeTarget {
    label: String,
    addrs: Vec<SocketAddr>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct StartupProbes {
    endpoints: Vec<ProbeTarget>,
    cache_db: Option<PathBuf>,
}

fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut cleaned = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            cleaned.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            cleaned.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        cleaned.push(b);
        i += 1;
    }

    let mut out = Vec::with_capacity(cleaned.len());
    let mut j = 0;
    in_string = false;
    escaped = false;
    while j < cleaned.len() {
        let b = cleaned[j];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < cleaned.len() && cleaned[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < cleaned.len() && matches!(cleaned[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn loopback_addrs_for_host_port(host: &str, port: u16) -> Option<Vec<SocketAddr>> {
    if port == 0 {
        return None;
    }
    let host = host.trim();
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return Some(vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        ]);
    }
    let ip = host.parse::<IpAddr>().ok()?;
    match ip {
        IpAddr::V4(v4) if v4.is_unspecified() => {
            Some(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)])
        }
        IpAddr::V6(v6) if v6.is_unspecified() => Some(vec![
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        ]),
        ip if ip.is_loopback() => Some(vec![SocketAddr::new(ip, port)]),
        _ => None,
    }
}

fn parse_loopback_controller(raw: &str) -> Option<Vec<SocketAddr>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(port_str) = trimmed.strip_prefix(':') {
        let port = port_str.parse::<u16>().ok()?;
        return loopback_addrs_for_host_port("", port);
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if host.eq_ignore_ascii_case("localhost") {
            let port = port_str.parse::<u16>().ok()?;
            return loopback_addrs_for_host_port("localhost", port);
        }
    }
    let addr = trimmed.parse::<SocketAddr>().ok()?;
    loopback_addrs_for_host_port(&addr.ip().to_string(), addr.port())
}

fn parse_startup_probes(config_text: &str, work_dir: &Path) -> StartupProbes {
    let stripped = strip_jsonc(config_text);
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&stripped) else {
        return StartupProbes::default();
    };
    let mut endpoints = Vec::new();
    let experimental = &root["experimental"];
    if let Some(addrs) = experimental["clash_api"]["external_controller"]
        .as_str()
        .and_then(parse_loopback_controller)
    {
        endpoints.push(ProbeTarget {
            label: "clash-api".into(),
            addrs,
        });
    }
    for item in root["services"].as_array().into_iter().flatten() {
        if item["type"].as_str() != Some("api") {
            continue;
        }
        let Some(port) = item["listen_port"]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n != 0)
        else {
            continue;
        };
        let host = item["listen"].as_str().unwrap_or("");
        if let Some(addrs) = loopback_addrs_for_host_port(host, port) {
            if !endpoints.iter().any(|existing| existing.addrs == addrs) {
                endpoints.push(ProbeTarget {
                    label: "sing-box-api".into(),
                    addrs,
                });
            }
        }
    }
    let cache_db = if experimental["cache_file"]["enabled"].as_bool() == Some(true) {
        let raw = experimental["cache_file"]["path"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("cache.db");
        let path = PathBuf::from(raw);
        Some(if path.is_absolute() {
            path
        } else {
            work_dir.join(path)
        })
    } else {
        None
    };
    StartupProbes {
        endpoints,
        cache_db,
    }
}

fn load_startup_probes(config_path: &str, work_dir: &Path) -> StartupProbes {
    let Ok(text) = fs::read_to_string(config_path) else {
        return StartupProbes::default();
    };
    parse_startup_probes(&text, work_dir)
}

fn probe_target_ready(target: &ProbeTarget) -> bool {
    target
        .addrs
        .iter()
        .any(|addr| TcpStream::connect_timeout(addr, Duration::from_millis(250)).is_ok())
}

fn format_probe_targets(targets: &[&ProbeTarget]) -> String {
    targets
        .iter()
        .map(|target| {
            let addr = target
                .addrs
                .first()
                .map(ToString::to_string)
                .unwrap_or_default();
            format!("{} ({addr})", target.label)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_fatal_startup_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    [
        "decode config",
        "parse config",
        "invalid json",
        "unknown field",
        "syntax error",
        "duplicate ",
        "no such file",
        "cannot find the file",
        "cannot find the path",
        "address already in use",
        "only one usage of each socket address",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn file_is_unlocked(path: &Path) -> bool {
    match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
    {
        Ok(_) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => !matches!(err.raw_os_error(), Some(32) | Some(33)),
    }
}

fn wait_for_file_unlocked(
    path: &Path,
    timeout: Duration,
    rx: &mpsc::Receiver<()>,
    mut on_tick: impl FnMut(),
) -> Result<bool, ()> {
    if file_is_unlocked(path) {
        return Ok(true);
    }
    let deadline = Instant::now() + timeout;
    let mut last_tick = Instant::now();
    while Instant::now() < deadline {
        if rx.try_recv().is_ok() {
            return Err(());
        }
        if file_is_unlocked(path) {
            return Ok(true);
        }
        if last_tick.elapsed() >= Duration::from_secs(1) {
            on_tick();
            last_tick = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(file_is_unlocked(path))
}

#[derive(Debug, PartialEq, Eq)]
enum ReadyOutcome {
    Ready,
    Exited(Option<i32>),
    TimedOut(String),
    Stopped,
    Error(String),
}

fn wait_for_core_ready(
    child: &mut CoreProcess,
    active_probes: &[ProbeTarget],
    fallback_alive: Duration,
    timeout: Duration,
    rx: &mpsc::Receiver<()>,
    mut on_tick: impl FnMut(),
) -> ReadyOutcome {
    let started_at = Instant::now();
    let deadline = started_at + timeout;
    let mut last_tick = Instant::now();
    let mut ready_seen_at: Option<Instant> = None;

    loop {
        if rx.try_recv().is_ok() {
            return ReadyOutcome::Stopped;
        }
        match child.child.try_wait() {
            Ok(Some(status)) => return ReadyOutcome::Exited(status.code()),
            Ok(None) => {}
            Err(e) => return ReadyOutcome::Error(format!("检查 sing-box 进程状态失败: {e}")),
        }

        let ready_now = if active_probes.is_empty() {
            started_at.elapsed() >= fallback_alive
        } else {
            active_probes.iter().all(probe_target_ready)
        };

        if ready_now {
            let settle = if active_probes.is_empty() {
                Duration::ZERO
            } else {
                Duration::from_millis(STARTUP_SETTLE_MS)
            };
            let first = *ready_seen_at.get_or_insert_with(Instant::now);
            if first.elapsed() >= settle {
                return ReadyOutcome::Ready;
            }
        } else {
            ready_seen_at = None;
        }

        if Instant::now() >= deadline {
            let unready: Vec<&ProbeTarget> = active_probes
                .iter()
                .filter(|target| !probe_target_ready(target))
                .collect();
            let live_tail = child.stderr.snapshot();
            let missing = if unready.is_empty() {
                String::new()
            } else {
                format!("，未就绪端点: {}", format_probe_targets(&unready))
            };
            let detail = if live_tail.is_empty() {
                format!(
                    "sing-box 启动超过 {} 秒仍未就绪{missing}",
                    timeout.as_secs()
                )
            } else {
                format!(
                    "sing-box 启动超过 {} 秒仍未就绪{missing}\n{live_tail}",
                    timeout.as_secs()
                )
            };
            return ReadyOutcome::TimedOut(detail);
        }

        if last_tick.elapsed() >= Duration::from_secs(1) {
            on_tick();
            last_tick = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn terminate_core_immediately(mut child: CoreProcess) -> Result<(), String> {
    if matches!(child.child.try_wait(), Ok(Some(_))) {
        return Ok(());
    }
    drop(child.job);
    child
        .child
        .wait()
        .map(|_| ())
        .map_err(|e| format!("等待 sing-box 核心退出失败: {e}"))
}

enum StartResult {
    Ready(CoreProcess),
    Stopped,
}

fn start_core_with_retries(
    probes: &StartupProbes,
    timeouts: &[Duration],
    retry_delay: Duration,
    fallback_alive: Duration,
    rx: &mpsc::Receiver<()>,
    mut spawn_attempt: impl FnMut() -> Result<CoreProcess, String>,
    mut on_tick: impl FnMut(u64),
) -> Result<StartResult, String> {
    let mut last_error: Option<String> = None;

    for (index, &timeout) in timeouts.iter().enumerate() {
        on_tick(timeout.as_secs().max(15));
        if let Some(cache_path) = probes.cache_db.as_deref() {
            if wait_for_file_unlocked(
                cache_path,
                Duration::from_secs(CACHE_LOCK_WAIT_SECONDS),
                rx,
                || on_tick(15),
            )
            .is_err()
            {
                return Ok(StartResult::Stopped);
            }
        }

        let active_probes: Vec<ProbeTarget> = probes
            .endpoints
            .iter()
            .filter(|target| !probe_target_ready(target))
            .cloned()
            .collect();

        let mut child = spawn_attempt()?;
        match wait_for_core_ready(
            &mut child,
            &active_probes,
            fallback_alive,
            timeout,
            rx,
            || on_tick(15),
        ) {
            ReadyOutcome::Ready => return Ok(StartResult::Ready(child)),
            ReadyOutcome::Stopped => {
                let _ = terminate_core_immediately(child);
                return Ok(StartResult::Stopped);
            }
            ReadyOutcome::Error(error) => {
                let _ = terminate_core_immediately(child);
                return Err(error);
            }
            ReadyOutcome::Exited(code) => {
                let stderr = read_stderr_output(&child);
                let _ = terminate_core_immediately(child);
                if let Some(stderr) = stderr {
                    if is_fatal_startup_error(&stderr) {
                        return Err(stderr);
                    }
                    last_error = Some(stderr);
                } else {
                    last_error = Some(match code {
                        Some(code) => format!("sing-box 启动后立即退出 (退出码 {code})，未捕获到错误输出"),
                        None => "sing-box 启动后立即退出，未捕获到错误输出".into(),
                    });
                }
            }
            ReadyOutcome::TimedOut(detail) => {
                let _ = terminate_core_immediately(child);
                last_error = Some(detail);
            }
        }

        if index + 1 < timeouts.len() {
            let retry_deadline = Instant::now() + retry_delay;
            let mut last_tick = Instant::now();
            on_tick(retry_delay.as_secs() + 15);
            while Instant::now() < retry_deadline {
                if rx.try_recv().is_ok() {
                    return Ok(StartResult::Stopped);
                }
                if last_tick.elapsed() >= Duration::from_secs(1) {
                    on_tick(15);
                    last_tick = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    Err(last_error.unwrap_or_else(|| "sing-box 启动失败，已达到最大重试次数".into()))
}

fn path_has_reparse_ancestor(path: &Path) -> bool {
    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        current.push(component);
        if matches!(component, std::path::Component::Normal(_)) && is_reparse_point(&current) {
            return true;
        }
    }
    false
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn remove_error_log(svc_name: &str) {
    let log_path = resolve_service_error_log_path(svc_name);
    if path_has_reparse_ancestor(&log_path) || is_reparse_point(&log_path) {
        return;
    }
    let _ = fs::remove_file(&log_path);
}

fn save_error_log(svc_name: &str, message: &str) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::*;

    let log_path = resolve_service_error_log_path(svc_name);
    let Some(parent) = log_path.parent() else {
        return;
    };
    if path_has_reparse_ancestor(parent) || is_reparse_point(&log_path) {
        return;
    }
    let wide = wide_path(&log_path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_WRITE,
            FILE_SHARE_READ,
            std::ptr::null(),
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return;
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileAttributeTagInfo,
            &mut info as *mut _ as _,
            std::mem::size_of_val(&info) as u32,
        )
    };
    if ok == 0 || info.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return;
    }
    let mut file = fs::File::from(handle);
    let _ = file.set_len(0);
    let _ = file.write_all(message.as_bytes());
}

fn send_ctrl_break(pid: u32) -> bool {
    use windows_sys::Win32::System::Console::{
        AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent,
        SetConsoleCtrlHandler,
    };

    unsafe {
        let _ = FreeConsole();
        if AttachConsole(pid) == 0 {
            return false;
        }
        let _ = SetConsoleCtrlHandler(None, 1);
        let sent = GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) != 0;
        std::thread::sleep(Duration::from_millis(50));
        let _ = FreeConsole();
        let _ = SetConsoleCtrlHandler(None, 0);
        sent
    }
}

fn stop_core_gracefully(
    mut child: CoreProcess,
    mut report_checkpoint: impl FnMut(u32),
) -> Result<(), String> {
    if matches!(child.child.try_wait(), Ok(Some(_))) {
        return Ok(());
    }
    if send_ctrl_break(child.child.id()) {
        let deadline = Instant::now() + Duration::from_secs(GRACEFUL_STOP_SECONDS);
        let mut last_tick = Instant::now();
        let mut checkpoint = 1u32;
        while Instant::now() < deadline {
            if matches!(child.child.try_wait(), Ok(Some(_))) {
                return Ok(());
            }
            if last_tick.elapsed() >= Duration::from_secs(1) {
                checkpoint += 1;
                report_checkpoint(checkpoint);
                last_tick = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    drop(child.job);
    child.child.wait().map(|_| ()).map_err(|e| format!("等待 sing-box 核心退出失败: {e}"))
}

fn run_service_inner(_arguments: Vec<OsString>) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();

    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = tx.send(());
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    let svc_name = get_service_name();
    let status_handle = service_control_handler::register(svc_name, event_handler)
        .map_err(|e| format!("Failed to register service control handler: {:?}", e))?;

    status_handle
        .set_service_status(make_pending_status(1, 15))
        .map_err(|e| format!("Failed to set status: {:?}", e))?;

    let (singbox_path, config_path, working_dir) = match read_service_params(svc_name) {
        Ok(v) => v,
        Err(e) => {
            save_error_log(svc_name, &e);
            status_handle.set_service_status(make_stopped_status()).ok();
            return Err(e);
        }
    };
    // 启动前清除旧的错误日志
    remove_error_log(svc_name);

    let work_dir = match resolve_work_dir(&singbox_path, &config_path, &working_dir) {
        Ok(dir) => dir,
        Err(e) => {
            save_error_log(svc_name, &e);
            status_handle.set_service_status(make_stopped_status()).ok();
            return Err(e);
        }
    };
    let probes = load_startup_probes(&config_path, &work_dir);
    let timeouts: Vec<Duration> = STARTUP_ATTEMPT_TIMEOUTS
        .iter()
        .map(|&secs| Duration::from_secs(secs))
        .collect();
    let mut checkpoint = 1u32;
    let mut child = match start_core_with_retries(
        &probes,
        &timeouts,
        Duration::from_secs(STARTUP_RETRY_DELAY_SECONDS),
        Duration::from_millis(STARTUP_FALLBACK_ALIVE_MS),
        &rx,
        || spawn_singbox(&singbox_path, &config_path, &work_dir),
        |wait_hint_secs| {
            checkpoint = checkpoint.saturating_add(1);
            let _ = status_handle.set_service_status(make_pending_status(checkpoint, wait_hint_secs));
        },
    ) {
        Ok(StartResult::Ready(child)) => child,
        Ok(StartResult::Stopped) => {
            status_handle
                .set_service_status(ServiceStatus {
                    service_type: SERVICE_TYPE,
                    current_state: ServiceState::Stopped,
                    controls_accepted: ServiceControlAccept::empty(),
                    exit_code: ServiceExitCode::Win32(0),
                    checkpoint: 0,
                    wait_hint: Duration::default(),
                    process_id: None,
                })
                .ok();
            return Ok(());
        }
        Err(error) => {
            save_error_log(svc_name, &error);
            status_handle.set_service_status(make_stopped_status()).ok();
            return Err(error);
        }
    };

    // A telemetry failure must not prevent an otherwise healthy proxy from running.
    let telemetry = crate::params::read_panel_sid(svc_name)
        .and_then(|sid| crate::telemetry::Server::start(svc_name, &sid).map_err(|e| e.to_string()));

    // 进程存活，设置为 Running
    status_handle
        .set_service_status(ServiceStatus {
            service_type: SERVICE_TYPE,
            current_state: ServiceState::Running,
            controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })
        .map_err(|e| format!("Failed to set status: {:?}", e))?;

    let mut crashed = false;
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(()) => {
                // 收到停止信号
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                match child.child.try_wait() {
                    Ok(Some(status)) => {
                        // 核心进程退出，收集错误信息，不再重试
                        crashed = true;
                        if let Some(stderr_output) = read_stderr_output(&child) {
                            save_error_log(svc_name, &stderr_output);
                        } else {
                            save_error_log(svc_name, &format!("sing-box 异常退出 ({status})，未捕获到错误输出"));
                        }
                        break;
                    }
                    Ok(None) => {
                        // 核心正常运行
                    }
                    Err(error) => {
                        save_error_log(svc_name, &format!("检查 sing-box 进程状态失败: {error}"));
                        crashed = true;
                        break;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let report_stop = |checkpoint| {
        let _ = status_handle.set_service_status(ServiceStatus {
            service_type: SERVICE_TYPE,
            current_state: ServiceState::StopPending,
            controls_accepted: ServiceControlAccept::empty(),
            exit_code: ServiceExitCode::Win32(0),
            checkpoint,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        });
    };
    report_stop(1);
    let stopped = stop_core_gracefully(child, report_stop);
    drop(telemetry);
    if let Err(error) = stopped {
        save_error_log(svc_name, &error);
        status_handle.set_service_status(make_stopped_status()).ok();
        return Err(error);
    }

    status_handle
        .set_service_status(ServiceStatus {
            service_type: SERVICE_TYPE,
            current_state: ServiceState::Stopped,
            controls_accepted: ServiceControlAccept::empty(),
            exit_code: ServiceExitCode::Win32(if crashed { 1 } else { 0 }),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })
        .ok();

    Ok(())
}

fn resolve_work_dir(
    singbox_path: &str,
    config_path: &str,
    working_dir: &str,
) -> Result<PathBuf, String> {
    let work_dir = if working_dir.trim().is_empty() {
        let config = std::path::Path::new(config_path);
        config
            .parent()
            .map(|p| p.to_path_buf())
            .or_else(|| {
                let singbox = std::path::Path::new(singbox_path);
                singbox.parent().map(|p| p.to_path_buf())
            })
            .ok_or_else(|| {
                "WorkingDir is empty and cannot be inferred from configPath or singboxPath"
                    .to_string()
            })?
    } else {
        std::path::PathBuf::from(working_dir.trim())
    };

    if !work_dir.is_dir() {
        return Err(format!(
            "Working directory does not exist: {}",
            work_dir.display()
        ));
    }
    Ok(work_dir)
}

fn spawn_singbox(
    singbox_path: &str,
    config_path: &str,
    work_dir: &Path,
) -> Result<CoreProcess, String> {
    let mut cmd = Command::new(singbox_path);
    cmd.args(["run", "-c", config_path, "-D", &work_dir.to_string_lossy()])
        .current_dir(
            std::path::Path::new(singbox_path)
                .parent()
                .ok_or("Invalid sing-box path")?,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);

    CoreProcess::spawn(&mut cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::time::Instant;

    #[test]
    fn stderr_writer_fixture() {
        if std::env::var("SINGBOARD_STDERR_TEST_WRITER").as_deref() != Ok("1") {
            return;
        }
        let mut stderr = std::io::stderr().lock();
        stderr
            .write_all(&vec![b'x'; STDERR_TAIL_BYTES * 16])
            .unwrap();
        stderr.write_all(b"\xfffinal diagnostic").unwrap();
    }

    #[test]
    fn drains_stderr_while_the_core_runs_and_keeps_a_bounded_tail() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "wrapper::tests::stderr_writer_fixture",
                "--nocapture",
            ])
            .env("SINGBOARD_STDERR_TEST_WRITER", "1")
            .stdout(Stdio::null())
            .creation_flags(0x08000000);
        let mut process = CoreProcess::spawn(&mut command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = process.child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = process.child.kill();
                let _ = process.child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            status.is_some_and(|status| status.success()),
            "stderr output blocked the core"
        );
        let output = read_stderr_output(&process).unwrap();
        assert!(output.ends_with("\u{fffd}final diagnostic"));
        assert!(output.len() <= STDERR_TAIL_BYTES + 2);
    }

    #[test]
    fn stop_waits_for_the_old_process_to_exit() {
        use std::os::windows::io::AsHandle;
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        if std::env::var_os("SINGBOARD_TEST_WAIT_FOR_STOP").is_some() {
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "wrapper::tests::stop_waits_for_the_old_process_to_exit"])
            .env("SINGBOARD_TEST_WAIT_FOR_STOP", "1")
            .stdout(Stdio::null())
            .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        let core = CoreProcess::spawn(&mut command).unwrap();
        let handle = core.child.as_handle().try_clone_to_owned().unwrap();
        assert_eq!(unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }, WAIT_TIMEOUT);
        stop_core_gracefully(core, |_| {}).unwrap();
        assert_eq!(unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }, WAIT_OBJECT_0);
    }

    #[test]
    fn stderr_tail_preserves_diagnostics_after_invalid_utf8() {
        let output = read_stderr_tail(std::io::Cursor::new(b"before\xffafter"));
        assert_eq!(output, "before\u{fffd}after");
    }

    #[test]
    fn parses_clash_and_service_api_probes_from_jsonc_config() {
        let config = r#"{
            // comment
            "experimental": {
                "clash_api": { "external_controller": "0.0.0.0:9090" },
                "cache_file": { "enabled": true, "path": "./src/cache.db", },
            },
            "services": [
                { "type": "api", "listen": "0.0.0.0", "listen_port": 9999 },
                { "type": "api", "listen": "192.168.1.5", "listen_port": 8888 },
                { "type": "resolved", "listen": "127.0.0.1", "listen_port": 53 },
            ],
        }"#;
        let probes = parse_startup_probes(config, Path::new(r"D:\Tools\sing-box"));
        assert_eq!(
            probes.endpoints,
            vec![
                ProbeTarget {
                    label: "clash-api".into(),
                    addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9090)],
                },
                ProbeTarget {
                    label: "sing-box-api".into(),
                    addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9999)],
                },
            ]
        );
        assert_eq!(
            probes.cache_db,
            Some(PathBuf::from(r"D:\Tools\sing-box").join("./src/cache.db"))
        );
    }

    #[test]
    fn hung_startup_fixture() {
        if std::env::var("SINGBOARD_HUNG_STARTUP_FIXTURE").as_deref() != Ok("1") {
            return;
        }
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "DEBUG[0000] startup stalled after tun init");
        let _ = stderr.flush();
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn hung_startup_kills_wedged_process_and_recovers_on_retry() {
        use std::os::windows::io::AsHandle;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        let reserved_clash = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let clash_addr = reserved_clash.local_addr().unwrap();
        drop(reserved_clash);

        let reserved_api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_addr = reserved_api.local_addr().unwrap();
        drop(reserved_api);

        let probes = StartupProbes {
            endpoints: vec![
                ProbeTarget {
                    label: "clash-api".into(),
                    addrs: vec![clash_addr],
                },
                ProbeTarget {
                    label: "sing-box-api".into(),
                    addrs: vec![api_addr],
                },
            ],
            cache_db: None,
        };

        let (_tx, rx) = mpsc::channel();
        let attempts = AtomicUsize::new(0);
        let mut first_handle: Option<OwnedHandle> = None;
        let mut live_listeners: Vec<std::net::TcpListener> = Vec::new();

        let result = start_core_with_retries(
            &probes,
            &[Duration::from_millis(600), Duration::from_secs(3)],
            Duration::from_millis(100),
            Duration::from_millis(200),
            &rx,
            || {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args(["--exact", "wrapper::tests::hung_startup_fixture", "--nocapture"])
                    .env("SINGBOARD_HUNG_STARTUP_FIXTURE", "1")
                    .stdout(Stdio::null())
                    .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
                let core = CoreProcess::spawn(&mut command)?;
                if n == 0 {
                    first_handle = Some(core.child.as_handle().try_clone_to_owned().unwrap());
                } else {
                    live_listeners.push(std::net::TcpListener::bind(clash_addr).unwrap());
                    live_listeners.push(std::net::TcpListener::bind(api_addr).unwrap());
                }
                Ok(core)
            },
            |_| {},
        )
        .unwrap();

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let first = first_handle.expect("first attempt handle captured");
        assert_eq!(
            unsafe { WaitForSingleObject(first.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
        match result {
            StartResult::Ready(core) => {
                terminate_core_immediately(core).unwrap();
            }
            StartResult::Stopped => panic!("expected Ready after retry"),
        }
    }

    #[test]
    fn fatal_config_error_fails_without_retrying() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        if std::env::var("SINGBOARD_FATAL_STARTUP_FIXTURE").as_deref() == Ok("1") {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "FATAL[0000] decode config: invalid json");
            let _ = stderr.flush();
            std::process::exit(1);
        }

        let (_tx, rx) = mpsc::channel();
        let attempts = AtomicUsize::new(0);
        let err = match start_core_with_retries(
            &StartupProbes::default(),
            &[Duration::from_secs(2), Duration::from_secs(2)],
            Duration::from_millis(100),
            Duration::from_millis(500),
            &rx,
            || {
                attempts.fetch_add(1, Ordering::SeqCst);
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args([
                        "--exact",
                        "wrapper::tests::fatal_config_error_fails_without_retrying",
                        "--nocapture",
                    ])
                    .env("SINGBOARD_FATAL_STARTUP_FIXTURE", "1")
                    .stdout(Stdio::null())
                    .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
                CoreProcess::spawn(&mut command)
            },
            |_| {},
        ) {
            Ok(_) => panic!("expected fatal config error"),
            Err(error) => error,
        };

        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert!(err.contains("decode config"), "err={err}");
    }

    #[test]
    fn wait_for_file_unlocked_waits_until_lock_releases() {
        let path = std::env::temp_dir().join(format!(
            "singboard-cache-lock-test-{}.db",
            std::process::id()
        ));
        fs::write(&path, b"lock").unwrap();
        let locked = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            drop(locked);
        });
        let unlocked =
            wait_for_file_unlocked(&path, Duration::from_secs(2), &rx, || {}).unwrap();
        releaser.join().unwrap();
        let _ = fs::remove_file(&path);
        assert!(unlocked);
    }
}
