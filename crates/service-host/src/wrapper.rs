use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;

use crate::control::{
    self, CONTROL_PROTOCOL_VERSION, ControlRequest, ControlResponse, CoreLifecycleState,
    DaemonStatus,
};
use crate::ipc;
use crate::params::{
    AutostartConfig, DEFAULT_AUTOSTART_DELAY_SECONDS, MAX_AUTOSTART_DELAY_SECONDS,
    is_reparse_point, read_autostart_config, read_panel_sid, read_service_params,
    read_service_sources, resolve_service_error_log_path, resolve_service_retry_log_path,
    take_skip_initial_autostart, write_autostart_config, write_service_config_paths,
};

static SERVICE_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static NEXT_CONFIG_SEQ: AtomicU64 = AtomicU64::new(0);
const SERVICE_TYPE: ServiceType = ServiceType::OWN_PROCESS;
const STDERR_TAIL_BYTES: usize = 64 * 1024;
const RETRY_LOG_MAX_BYTES: usize = 64 * 1024;
const MAX_CONFIG_BYTES: usize = 16 * 1024 * 1024;
const GRACEFUL_STOP_SECONDS: u64 = 5;
const CONFIG_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const STARTUP_ATTEMPT_TIMEOUTS: [u64; 3] = [12, 18, 25];
const STARTUP_RETRY_DELAY_SECONDS: u64 = 2;
const STARTUP_SETTLE_MS: u64 = 250;
const STARTUP_FALLBACK_ALIVE_MS: u64 = 1500;
const STARTUP_PROBE_CONNECT_MS: u64 = 250;
const STARTUP_PROBE_IO_MS: u64 = 1000;
const POST_START_CHECK_OFFSETS_SECS: [u64; 3] = [2, 5, 10];
const POST_START_MAX_SELF_HEALS: usize = 2;
const POST_START_PROBE_CONNECT_MS: u64 = 500;
const POST_START_PROBE_IO_MS: u64 = 2500;
const CACHE_LOCK_WAIT_SECONDS: u64 = 2;
const NETWORK_READY_MAX_WAIT_SECONDS: u64 = 30;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CONFIG_SECURITY: &str = "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x00120080;;;BU)";
const CONFIG_FILE_NAME: &str = "config.json";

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

fn make_stopped_status(exit_code: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: SERVICE_TYPE,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(exit_code),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    }
}

fn read_stderr_output(child: &CoreProcess) -> Option<String> {
    child.stderr.wait_and_snapshot(Duration::from_secs(2))
}

pub fn check_config(
    executable: &Path,
    work_dir: &Path,
    bytes: &[u8],
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Result<(), String>, String> {
    let mut command = Command::new(executable);
    command
        .args(["check", "--disable-color", "-c", "stdin", "-D"])
        .arg(work_dir)
        .current_dir(executable.parent().ok_or("核心路径无效")?)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    let mut process = CoreProcess::spawn(&mut command)?;
    let mut stdin = process.child.stdin.take().ok_or("无法打开配置校验输入")?;
    std::thread::scope(move |scope| {
        let writer = std::thread::Builder::new()
            .spawn_scoped(scope, move || stdin.write_all(bytes))
            .map_err(|err| format!("启动配置校验输入线程失败: {err}"))?;
        let deadline = Instant::now() + CONFIG_CHECK_TIMEOUT;
        loop {
            if is_cancelled() || Instant::now() >= deadline {
                terminate_core_immediately(process)?;
                return Err(if is_cancelled() {
                    "配置校验已取消".into()
                } else {
                    format!(
                        "sing-box 配置校验超时（{} 秒）",
                        CONFIG_CHECK_TIMEOUT.as_secs()
                    )
                });
            }
            match process.child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        let detail = read_stderr_output(&process);
                        return match (status.code(), detail) {
                            (Some(1), Some(detail)) => Ok(Err(format!("配置校验失败: {detail}"))),
                            (_, Some(detail)) => {
                                Err(format!("sing-box 校验进程异常退出 ({status}): {detail}"))
                            }
                            _ => Err(format!("sing-box 校验进程退出 ({status})")),
                        };
                    }
                    writer
                        .join()
                        .map_err(|_| "配置校验输入线程异常")?
                        .map_err(|err| format!("写入配置校验数据失败: {err}"))?;
                    return Ok(Ok(()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(err) => {
                    let _ = terminate_core_immediately(process);
                    return Err(format!("等待配置校验结果失败: {err}"));
                }
            }
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    ClashHttp,
    ServiceApiH2c,
    ServiceApiTls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeStatus {
    Ready,
    TcpRefused,
    AppUnresponsive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeTarget {
    label: String,
    kind: ProbeKind,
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
            kind: ProbeKind::ClashHttp,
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
        let kind = if item["tls"]["enabled"].as_bool() == Some(true) {
            ProbeKind::ServiceApiTls
        } else {
            ProbeKind::ServiceApiH2c
        };
        if let Some(addrs) = loopback_addrs_for_host_port(host, port) {
            if !endpoints.iter().any(|existing| existing.addrs == addrs) {
                endpoints.push(ProbeTarget {
                    label: "sing-box-api".into(),
                    kind,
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

const H2C_PREFACE_AND_SETTINGS: &[u8] =
    b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00";

const TLS_MINIMAL_CLIENT_HELLO: [u8; 52] = [
    0x16, 0x03, 0x01, 0x00, 0x2f, 0x01, 0x00, 0x00, 0x2b, 0x03, 0x03, 0x53, 0x53, 0x53, 0x53, 0x53,
    0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53,
    0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0x00, 0x00, 0x04, 0xc0, 0x2f,
    0x13, 0x01, 0x01, 0x00,
];

fn read_at_least(stream: &mut TcpStream, buf: &mut [u8], min_bytes: usize) -> Option<usize> {
    let mut total = 0;
    while total < min_bytes {
        match stream.read(&mut buf[total..]) {
            Ok(0) => return None,
            Ok(n) => total += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(total)
}

fn probe_addr_app(
    addr: SocketAddr,
    kind: ProbeKind,
    connect_timeout: Duration,
    io_timeout: Duration,
) -> ProbeStatus {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, connect_timeout) else {
        return ProbeStatus::TcpRefused;
    };
    let _ = stream.set_nodelay(true);
    if stream.set_read_timeout(Some(io_timeout)).is_err()
        || stream.set_write_timeout(Some(io_timeout)).is_err()
    {
        return ProbeStatus::AppUnresponsive;
    }
    match kind {
        ProbeKind::ClashHttp => {
            if stream
                .write_all(b"GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .is_err()
            {
                return ProbeStatus::AppUnresponsive;
            }
            let mut buf = [0u8; 64];
            if read_at_least(&mut stream, &mut buf, 5)
                .is_some_and(|n| buf[..n].starts_with(b"HTTP/"))
            {
                ProbeStatus::Ready
            } else {
                ProbeStatus::AppUnresponsive
            }
        }
        ProbeKind::ServiceApiH2c => {
            if stream.write_all(H2C_PREFACE_AND_SETTINGS).is_err() {
                return ProbeStatus::AppUnresponsive;
            }
            let mut buf = [0u8; 9];
            if read_at_least(&mut stream, &mut buf, 9)
                .is_some_and(|n| n >= 9 && matches!(buf[3], 0x04 | 0x07))
            {
                ProbeStatus::Ready
            } else {
                ProbeStatus::AppUnresponsive
            }
        }
        ProbeKind::ServiceApiTls => {
            if stream.write_all(&TLS_MINIMAL_CLIENT_HELLO).is_err() {
                return ProbeStatus::AppUnresponsive;
            }
            let mut buf = [0u8; 5];
            if read_at_least(&mut stream, &mut buf, 5)
                .is_some_and(|n| n >= 5 && matches!(buf[0], 0x15 | 0x16) && buf[1] == 0x03)
            {
                ProbeStatus::Ready
            } else {
                ProbeStatus::AppUnresponsive
            }
        }
    }
}

fn probe_target_status(
    target: &ProbeTarget,
    connect_timeout: Duration,
    io_timeout: Duration,
) -> ProbeStatus {
    let mut saw_unresponsive = false;
    for &addr in &target.addrs {
        match probe_addr_app(addr, target.kind, connect_timeout, io_timeout) {
            ProbeStatus::Ready => return ProbeStatus::Ready,
            ProbeStatus::AppUnresponsive => saw_unresponsive = true,
            ProbeStatus::TcpRefused => {}
        }
    }
    if saw_unresponsive {
        ProbeStatus::AppUnresponsive
    } else {
        ProbeStatus::TcpRefused
    }
}

fn tcp_port_occupied(target: &ProbeTarget) -> bool {
    target
        .addrs
        .iter()
        .any(|addr| TcpStream::connect_timeout(addr, Duration::from_millis(150)).is_ok())
}

fn probe_all<T: Send>(targets: &[ProbeTarget], probe: impl Fn(&ProbeTarget) -> T + Sync) -> Vec<T> {
    let mut results = Vec::with_capacity(targets.len());
    for group in targets.chunks(4) {
        std::thread::scope(|scope| {
            let probe = &probe;
            let workers = group[1..]
                .iter()
                .map(|target| {
                    std::thread::Builder::new().spawn_scoped(scope, move || probe(target))
                })
                .collect::<Vec<_>>();
            results.push(probe(&group[0]));
            for (worker, target) in workers.into_iter().zip(&group[1..]) {
                results.push(match worker {
                    Ok(worker) => worker.join().unwrap(),
                    Err(_) => probe(target),
                });
            }
        });
    }
    results
}

struct UnreadyProbe<'a> {
    target: &'a ProbeTarget,
    status: ProbeStatus,
    elapsed: Duration,
}

fn check_probes_unready(
    targets: &[ProbeTarget],
    connect_timeout: Duration,
    io_timeout: Duration,
) -> Vec<UnreadyProbe<'_>> {
    let statuses = probe_all(targets, |target| {
        let start = Instant::now();
        let status = probe_target_status(target, connect_timeout, io_timeout);
        (status, start.elapsed())
    });
    targets
        .iter()
        .zip(statuses)
        .filter_map(|(target, (status, elapsed))| {
            (status != ProbeStatus::Ready).then_some(UnreadyProbe {
                target,
                status,
                elapsed,
            })
        })
        .collect()
}

fn format_unready_targets(targets: &[UnreadyProbe<'_>]) -> String {
    targets
        .iter()
        .map(
            |UnreadyProbe {
                 target,
                 status,
                 elapsed,
             }| {
                let addr = target
                    .addrs
                    .first()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let state = match status {
                    ProbeStatus::AppUnresponsive => "TCP已连通但应用层无响应",
                    ProbeStatus::TcpRefused => "端口未监听",
                    ProbeStatus::Ready => "已就绪",
                };
                format!(
                    "{} ({addr}) [{state}, {}ms]",
                    target.label,
                    elapsed.as_millis()
                )
            },
        )
        .collect::<Vec<_>>()
        .join(", ")
}

fn filetime_to_u64(ft: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn process_cpu_time_ms(child: &CoreProcess) -> Option<u64> {
    use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
    use windows_sys::Win32::System::Threading::GetProcessTimes;

    let mut creation: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetProcessTimes(
            child.child.as_raw_handle() as HANDLE,
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    Some((filetime_to_u64(kernel).saturating_add(filetime_to_u64(user))) / 10_000)
}

fn retryable_startup_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let lower = lower
        .rsplit_once("fatal")
        .map_or(lower.as_str(), |(_, fatal)| fatal);
    if [
        "decode config",
        "parse config",
        "invalid json",
        "unknown field",
        "not found:",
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
    {
        return false;
    }
    [
        "i/o timeout",
        "context deadline exceeded",
        "connection timed out",
        "connection refused",
        "actively refused",
        "connection reset",
        "temporarily unavailable",
        "network is unreachable",
        "unreachable network",
        "temporary failure",
        "being used by another process",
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
    is_cancelled: &impl Fn() -> bool,
) -> Result<bool, ()> {
    if file_is_unlocked(path) {
        return Ok(true);
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if is_cancelled() {
            return Err(());
        }
        if file_is_unlocked(path) {
            return Ok(true);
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
    is_cancelled: &impl Fn() -> bool,
) -> ReadyOutcome {
    let started_at = Instant::now();
    let deadline = started_at + timeout;
    let mut ready_seen_at: Option<Instant> = None;
    let connect_timeout = Duration::from_millis(STARTUP_PROBE_CONNECT_MS);
    let io_timeout = Duration::from_millis(STARTUP_PROBE_IO_MS);
    let cpu_start = process_cpu_time_ms(child);
    let mut rounds = 0;

    loop {
        if is_cancelled() {
            return ReadyOutcome::Stopped;
        }
        match child.child.try_wait() {
            Ok(Some(status)) => return ReadyOutcome::Exited(status.code()),
            Ok(None) => {}
            Err(e) => return ReadyOutcome::Error(format!("检查 sing-box 进程状态失败: {e}")),
        }

        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let unready = check_probes_unready(
            active_probes,
            connect_timeout.min(remaining),
            io_timeout.min(remaining),
        );
        rounds += 1;
        if is_cancelled() {
            return ReadyOutcome::Stopped;
        }
        if let Ok(Some(status)) = child.child.try_wait() {
            return ReadyOutcome::Exited(status.code());
        }
        let ready_now = if active_probes.is_empty() {
            started_at.elapsed() >= fallback_alive
        } else {
            unready.is_empty()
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
            let cpu_note = match (cpu_start, process_cpu_time_ms(child)) {
                (Some(before), Some(after)) => {
                    format!("，cpu_delta={}ms", after.saturating_sub(before))
                }
                _ => String::new(),
            };
            let live_tail = child.stderr.snapshot();
            let missing = if unready.is_empty() {
                String::new()
            } else {
                format!("，未就绪端点: {}", format_unready_targets(&unready))
            };
            let mut detail = format!(
                "startup 超时 ({}s)，pid={}，elapsed={}ms，探测 {rounds} 轮{missing}{cpu_note}",
                timeout.as_secs(),
                child.child.id(),
                started_at.elapsed().as_millis()
            );
            if !live_tail.is_empty() {
                detail.push('\n');
                detail.push_str(&live_tail);
            }
            return ReadyOutcome::TimedOut(detail);
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(Duration::from_millis(100).min(remaining));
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
    Ready {
        child: CoreProcess,
        active_probes: Vec<ProbeTarget>,
        retry_warning: Option<String>,
    },
    Stopped,
}

fn start_core_with_retries(
    probes: &StartupProbes,
    timeouts: &[Duration],
    retry_delay: Duration,
    fallback_alive: Duration,
    is_cancelled: &impl Fn() -> bool,
    mut spawn_attempt: impl FnMut() -> Result<CoreProcess, String>,
    mut on_retry: impl FnMut(usize, usize, &str),
) -> Result<StartResult, String> {
    let mut last_error: Option<String> = None;
    let mut retry_warning: Option<String> = None;
    let total = timeouts.len();

    for (index, &timeout) in timeouts.iter().enumerate() {
        if is_cancelled() {
            return Ok(StartResult::Stopped);
        }
        if let Some(cache_path) = probes.cache_db.as_deref() {
            if wait_for_file_unlocked(
                cache_path,
                Duration::from_secs(CACHE_LOCK_WAIT_SECONDS),
                is_cancelled,
            )
            .is_err()
            {
                return Ok(StartResult::Stopped);
            }
        }

        let occupied = probe_all(&probes.endpoints, tcp_port_occupied);
        let active_probes: Vec<ProbeTarget> = probes
            .endpoints
            .iter()
            .zip(occupied)
            .filter(|(_, occupied)| !occupied)
            .map(|(target, _)| target.clone())
            .collect();

        let mut child = spawn_attempt()?;
        match wait_for_core_ready(
            &mut child,
            &active_probes,
            fallback_alive,
            timeout,
            is_cancelled,
        ) {
            ReadyOutcome::Ready => {
                return Ok(StartResult::Ready {
                    child,
                    active_probes,
                    retry_warning,
                });
            }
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
                    if !retryable_startup_error(&stderr) {
                        return Err(stderr);
                    }
                    last_error = Some(stderr);
                } else {
                    return Err(match code {
                        Some(code) => {
                            format!("sing-box 启动后立即退出 (退出码 {code})，未捕获到错误输出")
                        }
                        None => "sing-box 启动后立即退出，未捕获到错误输出".into(),
                    });
                }
            }
            ReadyOutcome::TimedOut(detail) => {
                let _ = terminate_core_immediately(child);
                last_error = Some(detail);
            }
        }

        if let Some(detail) = last_error.as_deref() {
            let attempt = index + 1;
            on_retry(attempt, total, detail);
            if index + 1 < total {
                retry_warning = Some(format!(
                    "第 {attempt}/{total} 次启动异常，已自动重试: {}",
                    detail.lines().next().unwrap_or(detail)
                ));
            }
        }

        if index + 1 < total {
            let retry_deadline = Instant::now() + retry_delay;
            while Instant::now() < retry_deadline {
                if is_cancelled() {
                    return Ok(StartResult::Stopped);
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

fn read_regular_config_file(path: &Path) -> Result<Vec<u8>, String> {
    if !path.is_absolute() || path.as_os_str().to_string_lossy().contains('\0') {
        return Err("配置文件必须使用绝对路径".into());
    }
    if path_has_reparse_ancestor(path) || is_reparse_point(path) {
        return Err("配置文件路径不能包含重解析点".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| format!("无法访问配置文件: {e}"))?;
    if !meta.is_file() || meta.file_attributes() & 0x0400 != 0 {
        return Err("配置文件必须是常规文件".into());
    }
    if meta.len() > MAX_CONFIG_BYTES as u64 {
        return Err("配置文件过大".into());
    }
    let bytes = fs::read(path).map_err(|e| format!("读取配置文件失败: {e}"))?;
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err("配置文件过大".into());
    }
    let text = String::from_utf8(bytes.clone()).map_err(|_| "配置文件不是有效的 UTF-8 文本")?;
    let stripped = strip_jsonc(&text);
    serde_json::from_str::<serde_json::Value>(&stripped)
        .map_err(|e| format!("配置文件 JSON 格式无效: {e}"))?;
    Ok(bytes)
}

fn create_protected_config_file(dir: &Path, name: &str, bytes: &[u8], sddl: Option<&str>) -> Result<PathBuf, String> {
    use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::*;

    let path = dir.join(name);
    let wide = wide_path(&path);
    let mut descriptor = std::ptr::null_mut();
    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 0,
    };
    let attrs_ptr = if let Some(sddl) = sddl {
        let wide_sddl = ipc::wide(sddl);
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(format!(
                "构建受保护配置权限失败: {}",
                std::io::Error::last_os_error()
            ));
        }
        attrs.lpSecurityDescriptor = descriptor;
        &attrs as *const SECURITY_ATTRIBUTES
    } else {
        std::ptr::null()
    };

    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_WRITE,
            FILE_SHARE_READ,
            attrs_ptr,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if !descriptor.is_null() {
        unsafe { LocalFree(descriptor) };
    }
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!(
            "写入受保护配置副本失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut file = unsafe { fs::File::from_raw_handle(handle) };
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("写入受保护配置副本失败: {e}"))?;
    Ok(path)
}

fn unique_staged_config_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        ".singboard-config-{}-{nanos}-{}.tmp",
        std::process::id(),
        NEXT_CONFIG_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn replace_config_file_in_dir(
    runtime_dir: &Path,
    bytes: &[u8],
    sddl: Option<&str>,
) -> Result<PathBuf, String> {
    if !runtime_dir.is_dir()
        || path_has_reparse_ancestor(runtime_dir)
        || is_reparse_point(runtime_dir)
    {
        return Err("服务运行配置目录不安全或不存在".into());
    }
    let target = runtime_dir.join(CONFIG_FILE_NAME);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if !meta.is_file() || meta.file_attributes() & 0x0400 != 0 {
                return Err("受保护配置文件不能是目录或重解析点".into());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("读取受保护配置文件状态失败: {err}")),
    }
    let staged = create_protected_config_file(runtime_dir, &unique_staged_config_name(), bytes, sddl)?;
    let mut last_error = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        match fs::rename(&staged, &target) {
            Ok(()) => return Ok(target),
            Err(err) => last_error = Some(err),
        }
    }
    let _ = fs::remove_file(&staged);
    Err(format!(
        "替换受保护配置副本失败: {}",
        last_error.unwrap()
    ))
}

fn refresh_protected_config_in_place(
    svc_name: &str,
    bytes: &[u8],
    new_source: Option<&Path>,
) -> Result<PathBuf, String> {
    let (_, current_config_str, _) = read_service_params(svc_name)?;
    let current_config = PathBuf::from(&current_config_str);
    let runtime_dir = current_config
        .parent()
        .ok_or("服务运行配置目录无效")?;
    let next_config = replace_config_file_in_dir(runtime_dir, bytes, Some(CONFIG_SECURITY))?;
    let source_str = new_source.map(|p| p.to_string_lossy().to_string());
    write_service_config_paths(
        svc_name,
        &next_config.to_string_lossy(),
        source_str.as_deref(),
        false,
    )?;
    if current_config != next_config && current_config.parent() == Some(runtime_dir) {
        let _ = fs::remove_file(&current_config);
    }
    Ok(next_config)
}

fn has_physical_default_route() -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfEntry2, GetIpForwardTable2, IF_TYPE_PROP_VIRTUAL,
        IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2, MIB_IPFORWARD_TABLE2,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    unsafe {
        let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
        if GetIpForwardTable2(AF_UNSPEC, &mut table) != 0 || table.is_null() {
            return false;
        }
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        let mut ready = false;
        for row in rows {
            if row.DestinationPrefix.PrefixLength != 0 {
                continue;
            }
            let mut if_row: MIB_IF_ROW2 = std::mem::zeroed();
            if_row.InterfaceLuid = row.InterfaceLuid;
            if GetIfEntry2(&mut if_row) != 0 {
                continue;
            }
            if if_row.OperStatus != IfOperStatusUp {
                continue;
            }
            if if_row.Type == IF_TYPE_PROP_VIRTUAL || if_row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            ready = true;
            break;
        }
        FreeMibTable(table as *const _);
        ready
    }
}

fn wait_for_network_ready(max_wait: Duration, is_cancelled: &impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + max_wait;
    loop {
        if is_cancelled() {
            return false;
        }
        if has_physical_default_route() {
            return true;
        }
        if Instant::now() >= deadline {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn remove_error_log(svc_name: &str) {
    let log_path = resolve_service_error_log_path(svc_name);
    if path_has_reparse_ancestor(&log_path) || is_reparse_point(&log_path) {
        return;
    }
    let _ = fs::remove_file(&log_path);
}

fn write_log_file_bounded(log_path: &Path, message: &str, append: bool) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::*;

    let Some(parent) = log_path.parent() else {
        return;
    };
    if path_has_reparse_ancestor(parent) || is_reparse_point(log_path) {
        return;
    }
    let wide = wide_path(log_path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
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
    if ok == 0
        || info.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
    {
        return;
    }
    let mut file = fs::File::from(handle);
    if append {
        use std::io::{Read, Seek, SeekFrom};
        let mut existing = Vec::new();
        let _ = file.read_to_end(&mut existing);
        existing.extend_from_slice(message.as_bytes());
        if existing.len() > RETRY_LOG_MAX_BYTES {
            let cut = existing.len() - RETRY_LOG_MAX_BYTES;
            existing.drain(..cut);
        }
        let _ = file.seek(SeekFrom::Start(0));
        let _ = file.set_len(0);
        let _ = file.write_all(&existing);
    } else {
        let _ = file.set_len(0);
        let _ = file.write_all(message.as_bytes());
    }
}

fn save_error_log(svc_name: &str, message: &str) {
    let log_path = resolve_service_error_log_path(svc_name);
    write_log_file_bounded(&log_path, message, false);
}

fn append_retry_log(svc_name: &str, attempt: usize, total: usize, detail: &str) {
    let log_path = resolve_service_retry_log_path(svc_name);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let entry = format!("[{ts}] attempt {attempt}/{total}: {detail}\n");
    write_log_file_bounded(&log_path, &entry, true);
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
    child
        .child
        .wait()
        .map(|_| ())
        .map_err(|e| format!("等待 sing-box 核心退出失败: {e}"))
}

struct SharedDaemonState {
    selection: u64,
    autostart_pending: bool,
    core_state: CoreLifecycleState,
    core_pid: Option<u32>,
    started_at: Option<Instant>,
    last_error: Option<String>,
    last_startup_warning: Option<String>,
    autostart_enabled: bool,
    autostart_delay_seconds: u32,
}

impl SharedDaemonState {
    fn snapshot(&self) -> DaemonStatus {
        DaemonStatus {
            protocol_version: CONTROL_PROTOCOL_VERSION,
            helper_version: crate::HELPER_VERSION.to_string(),
            daemon_pid: std::process::id(),
            core_state: self.core_state,
            core_pid: self.core_pid,
            uptime_seconds: self.started_at.map(|t| t.elapsed().as_secs()),
            last_error: self.last_error.clone(),
            last_startup_warning: self.last_startup_warning.clone(),
            autostart_enabled: self.autostart_enabled,
            autostart_delay_seconds: self.autostart_delay_seconds,
            autostart_pending: Some(self.autostart_pending),
        }
    }
}

enum SupervisorCommand {
    BootAutostart,
    StartCore {
        selection: u64,
        refreshed_config: Option<Vec<u8>>,
        reply: oneshot::Sender<Result<DaemonStatus, String>>,
    },
    StopCore {
        reply: oneshot::Sender<Result<DaemonStatus, String>>,
    },
    RestartCore {
        selection: u64,
        refreshed_config: Option<Vec<u8>>,
        reply: oneshot::Sender<Result<DaemonStatus, String>>,
    },
    UseConfig {
        source_path: PathBuf,
        config_bytes: Vec<u8>,
        reply: oneshot::Sender<Result<DaemonStatus, String>>,
    },
    SetAutostart {
        enabled: bool,
        delay_seconds: u32,
        reply: oneshot::Sender<Result<DaemonStatus, String>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

#[derive(Clone)]
struct SupervisorHandle {
    tx: mpsc::Sender<SupervisorCommand>,
    state: Arc<Mutex<SharedDaemonState>>,
    cancel_op: Arc<AtomicBool>,
    cancel_autostart: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
}

impl SupervisorHandle {
    fn status(&self) -> DaemonStatus {
        self.state.lock().unwrap().snapshot()
    }

    fn request_stop_interrupt(&self) {
        self.cancel_autostart.store(true, Ordering::SeqCst);
        self.cancel_op.store(true, Ordering::SeqCst);
    }

    fn request_autostart_cancel(&self) {
        self.cancel_autostart.store(true, Ordering::SeqCst);
    }

    fn request_shutdown(&self) -> Option<oneshot::Receiver<()>> {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.cancel_autostart.store(true, Ordering::SeqCst);
        self.cancel_op.store(true, Ordering::SeqCst);
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(SupervisorCommand::Shutdown { reply: reply_tx })
            .ok()
            .map(|_| reply_rx)
    }
}

trait SupervisorBackend: Send + 'static {
    fn validate_config(
        &self,
        bytes: Option<&[u8]>,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String>;
    fn load_launch_spec(&mut self) -> Result<(String, String, PathBuf, StartupProbes), String>;
    fn select_source(&mut self, path: &Path) -> Result<(), String>;
    fn refresh_config(&mut self, bytes: &[u8], new_source: Option<&Path>) -> Result<(), String>;
    fn read_boot_source_config(&mut self) -> Result<Option<Vec<u8>>, String>;
    fn persist_autostart(&mut self, enabled: bool, delay_seconds: u32) -> Result<(), String>;
    fn clear_error_log(&mut self);
    fn write_error_log(&mut self, message: &str);
    fn write_retry_log(&self, attempt: usize, total: usize, detail: &str);
    fn spawn_core(
        &self,
        singbox_path: &str,
        config_path: &str,
        work_dir: &Path,
    ) -> Result<CoreProcess, String>;
    fn wait_network_ready(&mut self, is_cancelled: &dyn Fn() -> bool) -> bool;
    fn startup_timeouts(&self) -> Vec<Duration>;
    fn retry_delay(&self) -> Duration;
    fn fallback_alive(&self) -> Duration;
    fn post_start_check_offsets(&self) -> Vec<Duration> {
        POST_START_CHECK_OFFSETS_SECS
            .iter()
            .map(|&secs| Duration::from_secs(secs))
            .collect()
    }
    fn post_start_probe_timeout(&self) -> Duration {
        Duration::from_millis(POST_START_PROBE_IO_MS)
    }
}

struct WindowsServiceBackend {
    svc_name: String,
}

impl SupervisorBackend for WindowsServiceBackend {
    fn validate_config(
        &self,
        bytes: Option<&[u8]>,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let (singbox_path, config_path, working_dir) = read_service_params(&self.svc_name)?;
        let work_dir = resolve_work_dir(&singbox_path, &config_path, &working_dir)?;
        let saved;
        let config = match bytes {
            Some(bytes) => bytes,
            None => {
                saved = read_regular_config_file(Path::new(&config_path))?;
                &saved
            }
        };
        check_config(Path::new(&singbox_path), &work_dir, config, is_cancelled)?
    }

    fn load_launch_spec(&mut self) -> Result<(String, String, PathBuf, StartupProbes), String> {
        let (singbox_path, config_path, working_dir) = read_service_params(&self.svc_name)?;
        let work_dir = resolve_work_dir(&singbox_path, &config_path, &working_dir)?;
        let probes = load_startup_probes(&config_path, &work_dir);
        Ok((singbox_path, config_path, work_dir, probes))
    }

    fn select_source(&mut self, path: &Path) -> Result<(), String> {
        let (_, config, _) = read_service_params(&self.svc_name)?;
        write_service_config_paths(&self.svc_name, &config, Some(&path.to_string_lossy()), true)
    }

    fn refresh_config(&mut self, bytes: &[u8], new_source: Option<&Path>) -> Result<(), String> {
        refresh_protected_config_in_place(&self.svc_name, bytes, new_source).map(|_| ())
    }

    fn read_boot_source_config(&mut self) -> Result<Option<Vec<u8>>, String> {
        let (_, source, pending) = read_service_sources(&self.svc_name)?;
        read_selected_config(Path::new(&source), pending, read_regular_config_file)
    }

    fn persist_autostart(&mut self, enabled: bool, delay_seconds: u32) -> Result<(), String> {
        write_autostart_config(&self.svc_name, enabled, delay_seconds)
    }

    fn clear_error_log(&mut self) {
        remove_error_log(&self.svc_name);
    }

    fn write_error_log(&mut self, message: &str) {
        save_error_log(&self.svc_name, message);
    }

    fn write_retry_log(&self, attempt: usize, total: usize, detail: &str) {
        append_retry_log(&self.svc_name, attempt, total, detail);
    }

    fn spawn_core(
        &self,
        singbox_path: &str,
        config_path: &str,
        work_dir: &Path,
    ) -> Result<CoreProcess, String> {
        spawn_singbox(singbox_path, config_path, work_dir)
    }

    fn wait_network_ready(&mut self, is_cancelled: &dyn Fn() -> bool) -> bool {
        wait_for_network_ready(
            Duration::from_secs(NETWORK_READY_MAX_WAIT_SECONDS),
            &is_cancelled,
        )
    }

    fn startup_timeouts(&self) -> Vec<Duration> {
        STARTUP_ATTEMPT_TIMEOUTS
            .iter()
            .map(|&secs| Duration::from_secs(secs))
            .collect()
    }

    fn retry_delay(&self) -> Duration {
        Duration::from_secs(STARTUP_RETRY_DELAY_SECONDS)
    }

    fn fallback_alive(&self) -> Duration {
        Duration::from_millis(STARTUP_FALLBACK_ALIVE_MS)
    }
}

fn spawn_supervisor(
    initial_autostart: AutostartConfig,
    backend: Box<dyn SupervisorBackend>,
) -> (SupervisorHandle, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(SharedDaemonState {
        selection: 0,
        autostart_pending: false,
        core_state: CoreLifecycleState::Stopped,
        core_pid: None,
        started_at: None,
        last_error: None,
        last_startup_warning: None,
        autostart_enabled: initial_autostart.enabled,
        autostart_delay_seconds: initial_autostart.delay_seconds,
    }));
    let cancel_op = Arc::new(AtomicBool::new(false));
    let cancel_autostart = Arc::new(AtomicBool::new(false));
    let shutting_down = Arc::new(AtomicBool::new(false));
    let handle = SupervisorHandle {
        tx,
        state: state.clone(),
        cancel_op: cancel_op.clone(),
        cancel_autostart: cancel_autostart.clone(),
        shutting_down: shutting_down.clone(),
    };

    let thread = std::thread::Builder::new()
        .name("singboard-supervisor".into())
        .spawn(move || {
            run_supervisor_loop(rx, state, cancel_op, cancel_autostart, shutting_down, backend);
        })
        .expect("spawn singboard-supervisor thread");

    (handle, thread)
}

struct PostStartMonitor {
    started_at: Instant,
    probes: Vec<ProbeTarget>,
    next_check_index: usize,
    self_heals_used: usize,
}

fn run_supervisor_loop(
    rx: mpsc::Receiver<SupervisorCommand>,
    state: Arc<Mutex<SharedDaemonState>>,
    cancel_op: Arc<AtomicBool>,
    cancel_autostart: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    mut backend: Box<dyn SupervisorBackend>,
) {
    let mut child: Option<CoreProcess> = None;
    let mut monitor: Option<PostStartMonitor> = None;

    let set_stopped = |state: &Arc<Mutex<SharedDaemonState>>, error: Option<String>| {
        let mut guard = state.lock().unwrap();
        guard.core_state = if error.is_some() {
            CoreLifecycleState::Failed
        } else {
            CoreLifecycleState::Stopped
        };
        guard.core_pid = None;
        guard.started_at = None;
        guard.last_error = error;
        guard.last_startup_warning = None;
    };

    let stop_running = |child: &mut Option<CoreProcess>,
                        monitor: &mut Option<PostStartMonitor>,
                        state: &Arc<Mutex<SharedDaemonState>>|
     -> Result<(), String> {
        *monitor = None;
        let Some(process) = child.take() else {
            return Ok(());
        };
        {
            let mut guard = state.lock().unwrap();
            guard.core_state = CoreLifecycleState::Stopping;
        }
        let result = stop_core_gracefully(process, |_| {});
        {
            let mut guard = state.lock().unwrap();
            guard.core_pid = None;
            guard.started_at = None;
            if let Err(err) = &result {
                guard.core_state = CoreLifecycleState::Failed;
                guard.last_error = Some(err.clone());
            } else {
                guard.core_state = CoreLifecycleState::Stopped;
                guard.last_error = None;
            }
        }
        result
    };

    let start_now = |child: &mut Option<CoreProcess>,
                     monitor: &mut Option<PostStartMonitor>,
                     state: &Arc<Mutex<SharedDaemonState>>,
                     backend: &mut Box<dyn SupervisorBackend>,
                     refreshed_config: Option<Vec<u8>>,
                     new_source: Option<&Path>,
                     self_heals_used: usize,
                     cancel_op: &Arc<AtomicBool>,
                     shutting_down: &Arc<AtomicBool>|
     -> Result<DaemonStatus, String> {
        cancel_op.store(false, Ordering::SeqCst);
        let is_cancelled =
            || cancel_op.load(Ordering::SeqCst) || shutting_down.load(Ordering::SeqCst);
        let prepare = || {
            backend.validate_config(refreshed_config.as_deref(), &is_cancelled)?;
            if is_cancelled() {
                return Err("配置校验已取消".to_string());
            }
            if let Some(path) = new_source && child.is_some() {
                return backend.select_source(path);
            }
            if let Some(bytes) = refreshed_config {
                backend.refresh_config(&bytes, new_source)?;
            }
            Ok(())
        };
        if let Err(err) = prepare() {
            if child.is_none() && !is_cancelled() {
                backend.write_error_log(&err);
                set_stopped(state, Some(err.clone()));
            }
            return Err(err);
        }
        if new_source.is_some() {
            if child.is_none() {
                backend.clear_error_log();
                set_stopped(state, None);
            }
            return Ok(state.lock().unwrap().snapshot());
        }
        stop_running(child, monitor, state)?;
        backend.clear_error_log();
        {
            let mut guard = state.lock().unwrap();
            guard.core_state = CoreLifecycleState::Starting;
            guard.core_pid = None;
            guard.started_at = None;
            guard.last_error = None;
            guard.last_startup_warning = (self_heals_used > 0).then(|| {
                format!("核心无响应，正在自动恢复（{self_heals_used}/{POST_START_MAX_SELF_HEALS}）")
            });
        }
        let (singbox_path, config_path, work_dir, probes) = match backend.load_launch_spec() {
            Ok(spec) => spec,
            Err(err) => {
                backend.write_error_log(&err);
                set_stopped(state, Some(err.clone()));
                return Err(err);
            }
        };
        let timeouts = backend.startup_timeouts();
        let retry_delay = backend.retry_delay();
        let fallback_alive = backend.fallback_alive();
        let outcome = start_core_with_retries(
            &probes,
            &timeouts,
            retry_delay,
            fallback_alive,
            &is_cancelled,
            || backend.spawn_core(&singbox_path, &config_path, &work_dir),
            |attempt, total, detail| {
                if attempt < total {
                    let next = attempt + 1;
                    let reason = if detail.starts_with("startup 超时") {
                        "接口未就绪"
                    } else {
                        "核心启动暂时失败"
                    };
                    state.lock().unwrap().last_startup_warning =
                        Some(format!("{reason}，正在重试（第 {next}/{total} 次启动）"));
                }
                backend.write_retry_log(attempt, total, detail);
            },
        );
        match outcome {
            Ok(StartResult::Ready {
                child: running,
                active_probes,
                retry_warning,
            }) => {
                let pid = running.child.id();
                *child = Some(running);
                let check_offsets = backend.post_start_check_offsets();
                if !active_probes.is_empty() && !check_offsets.is_empty() {
                    *monitor = Some(PostStartMonitor {
                        started_at: Instant::now(),
                        probes: active_probes,
                        next_check_index: 0,
                        self_heals_used,
                    });
                }
                let mut guard = state.lock().unwrap();
                guard.core_state = CoreLifecycleState::Running;
                guard.core_pid = Some(pid);
                guard.started_at = Some(Instant::now());
                guard.last_error = None;
                guard.last_startup_warning = retry_warning;
                Ok(guard.snapshot())
            }
            Ok(StartResult::Stopped) => {
                set_stopped(state, None);
                Ok(state.lock().unwrap().snapshot())
            }
            Err(err) => {
                backend.write_error_log(&err);
                set_stopped(state, Some(err.clone()));
                Err(err)
            }
        }
    };

    let mut boot_deadline: Option<Instant> = None;
    loop {
        if child.is_some() || cancel_autostart.load(Ordering::SeqCst) {
            boot_deadline = None;
            state.lock().unwrap().autostart_pending = false;
        }
        let cmd = if child.is_some() {
            let offsets = backend.post_start_check_offsets();
            let poll_wait = monitor
                .as_ref()
                .and_then(|m| offsets.get(m.next_check_index).map(|&due| (m.started_at, due)))
                .map(|(started_at, due)| {
                    due.saturating_sub(started_at.elapsed())
                        .min(Duration::from_millis(500))
                })
                .unwrap_or_else(|| Duration::from_millis(500));
            match rx.recv_timeout(poll_wait) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let mut exited = false;
                    if let Some(running) = child.as_mut() {
                        match running.child.try_wait() {
                            Ok(Some(status)) => {
                                exited = true;
                                monitor = None;
                                let finished = child.take().unwrap();
                                let detail = read_stderr_output(&finished).unwrap_or_else(|| {
                                    format!("sing-box 异常退出 ({status})，未捕获到错误输出")
                                });
                                backend.write_error_log(&detail);
                                set_stopped(&state, Some(detail));
                            }
                            Ok(None) => {}
                            Err(error) => {
                                exited = true;
                                monitor = None;
                                let _ = child.take().map(terminate_core_immediately);
                                let detail = format!("检查 sing-box 进程状态失败: {error}");
                                backend.write_error_log(&detail);
                                set_stopped(&state, Some(detail));
                            }
                        }
                    }
                    if !exited
                        && !cancel_op.load(Ordering::SeqCst)
                        && !shutting_down.load(Ordering::SeqCst)
                    {
                        let due_offset = monitor.as_ref().and_then(|m| {
                            offsets
                                .get(m.next_check_index)
                                .copied()
                                .filter(|&due| m.started_at.elapsed() >= due)
                        });
                        if let Some(due) = due_offset {
                            let connect_timeout = Duration::from_millis(POST_START_PROBE_CONNECT_MS);
                            let io_timeout = backend.post_start_probe_timeout();
                            let probes = monitor.as_ref().unwrap().probes.clone();
                            let first_unready =
                                check_probes_unready(&probes, connect_timeout, io_timeout);
                            if first_unready.is_empty() {
                                if let Some(m) = monitor.as_mut() {
                                    m.next_check_index += 1;
                                    if m.next_check_index >= offsets.len() {
                                        monitor = None;
                                    }
                                }
                            } else if !cancel_op.load(Ordering::SeqCst)
                                && !shutting_down.load(Ordering::SeqCst)
                            {
                                let cpu_before = child.as_ref().and_then(process_cpu_time_ms);
                                let second_unready =
                                    check_probes_unready(&probes, connect_timeout, io_timeout);
                                let cpu_after = child.as_ref().and_then(process_cpu_time_ms);
                                if second_unready.is_empty() {
                                    if let Some(m) = monitor.as_mut() {
                                        m.next_check_index += 1;
                                        if m.next_check_index >= offsets.len() {
                                            monitor = None;
                                        }
                                    }
                                } else if !cancel_op.load(Ordering::SeqCst)
                                    && !shutting_down.load(Ordering::SeqCst)
                                {
                                    let heals_used = monitor.as_ref().unwrap().self_heals_used;
                                    let cpu_note = match (cpu_before, cpu_after) {
                                        (Some(before), Some(after)) => {
                                            format!("，cpu_delta={}ms", after.saturating_sub(before))
                                        }
                                        _ => String::new(),
                                    };
                                    let stderr_tail = child
                                        .as_ref()
                                        .map(|p| p.stderr.snapshot())
                                        .unwrap_or_default();
                                    let summary = format!(
                                        "post-start {}s 复检连续2次失败，pid={}，未就绪端点: {}{cpu_note}",
                                        due.as_secs(),
                                        child.as_ref().unwrap().child.id(),
                                        format_unready_targets(&second_unready)
                                    );
                                    let diag = if stderr_tail.is_empty() {
                                        summary.clone()
                                    } else {
                                        format!("{summary}\n{stderr_tail}")
                                    };
                                    let heal_attempt = heals_used + 1;
                                    backend.write_retry_log(
                                        heal_attempt,
                                        POST_START_MAX_SELF_HEALS,
                                        &diag,
                                    );
                                    monitor = None;
                                    if let Some(frozen) = child.take() {
                                        let _ = terminate_core_immediately(frozen);
                                    }
                                    if heals_used < POST_START_MAX_SELF_HEALS {
                                        if start_now(
                                            &mut child,
                                            &mut monitor,
                                            &state,
                                            &mut backend,
                                            None,
                                            None,
                                            heal_attempt,
                                            &cancel_op,
                                            &shutting_down,
                                        )
                                        .is_ok()
                                            && child.is_some()
                                        {
                                            let mut guard = state.lock().unwrap();
                                            guard.last_startup_warning = Some(format!(
                                                "启动后复检发现核心无响应，已自动自愈重启 ({heal_attempt}/{POST_START_MAX_SELF_HEALS}): {summary}"
                                            ));
                                        }
                                    } else {
                                        let final_err = format!(
                                            "核心启动后连续自愈 {} 次仍无响应，已强杀释放网络: {diag}",
                                            POST_START_MAX_SELF_HEALS
                                        );
                                        backend.write_error_log(&final_err);
                                        set_stopped(&state, Some(final_err));
                                    }
                                }
                            }
                        }
                    }
                    None
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else if let Some(deadline) = boot_deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => Some(SupervisorCommand::BootAutostart),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            }
        };

        let Some(cmd) = cmd else {
            continue;
        };

        match cmd {
            SupervisorCommand::BootAutostart => {
                let waited = boot_deadline.take().is_some();
                state.lock().unwrap().autostart_pending = true;
                if child.is_some()
                    || cancel_autostart.load(Ordering::SeqCst)
                    || shutting_down.load(Ordering::SeqCst)
                {
                    state.lock().unwrap().autostart_pending = false;
                    continue;
                }
                let (enabled, delay_secs) = {
                    let guard = state.lock().unwrap();
                    (guard.autostart_enabled, guard.autostart_delay_seconds)
                };
                if !enabled {
                    state.lock().unwrap().autostart_pending = false;
                    continue;
                }
                let wait_cancelled = || {
                    cancel_autostart.load(Ordering::SeqCst)
                        || cancel_op.load(Ordering::SeqCst)
                        || shutting_down.load(Ordering::SeqCst)
                };
                if !waited {
                    if !backend.wait_network_ready(&wait_cancelled) {
                        state.lock().unwrap().autostart_pending = false;
                        continue;
                    }
                    if delay_secs > 0 {
                        boot_deadline = Some(Instant::now() + Duration::from_secs(u64::from(delay_secs)));
                        continue;
                    }
                }
                if wait_cancelled() || child.is_some() {
                    state.lock().unwrap().autostart_pending = false;
                    continue;
                }
                let boot_config = match backend.read_boot_source_config() {
                    Ok(config) => config,
                    Err(err) => {
                        backend.write_error_log(&err);
                        set_stopped(&state, Some(err));
                        state.lock().unwrap().autostart_pending = false;
                        continue;
                    }
                };
                let _ = start_now(
                    &mut child,
                    &mut monitor,
                    &state,
                    &mut backend,
                    boot_config,
                    None,
                    0,
                    &cancel_op,
                    &shutting_down,
                );
                state.lock().unwrap().autostart_pending = false;
            }
            SupervisorCommand::StartCore {
                selection,
                refreshed_config,
                reply,
            } => {
                if selection != state.lock().unwrap().selection {
                    let _ = reply.send(Err("配置已切换，请重新启动核心".into()));
                    continue;
                }
                if child.is_some() {
                    let _ = reply.send(Ok(state.lock().unwrap().snapshot()));
                    continue;
                }
                let res = start_now(
                    &mut child,
                    &mut monitor,
                    &state,
                    &mut backend,
                    refreshed_config,
                    None,
                    0,
                    &cancel_op,
                    &shutting_down,
                );
                let _ = reply.send(res);
            }
            SupervisorCommand::StopCore { reply } => {
                cancel_op.store(false, Ordering::SeqCst);
                state.lock().unwrap().autostart_pending = false;
                let res = stop_running(&mut child, &mut monitor, &state).map(|_| {
                    let mut guard = state.lock().unwrap();
                    if guard.core_state == CoreLifecycleState::Failed {
                        guard.core_state = CoreLifecycleState::Stopped;
                        guard.last_error = None;
                    }
                    guard.snapshot()
                });
                let _ = reply.send(res);
            }
            SupervisorCommand::RestartCore {
                selection,
                refreshed_config,
                reply,
            } => {
                if selection != state.lock().unwrap().selection {
                    let _ = reply.send(Err("配置已切换，请重新启动核心".into()));
                    continue;
                }
                let res = start_now(
                    &mut child,
                    &mut monitor,
                    &state,
                    &mut backend,
                    refreshed_config,
                    None,
                    0,
                    &cancel_op,
                    &shutting_down,
                );
                let _ = reply.send(res);
            }
            SupervisorCommand::UseConfig {
                source_path,
                config_bytes,
                reply,
            } => {
                let res = start_now(
                    &mut child,
                    &mut monitor,
                    &state,
                    &mut backend,
                    Some(config_bytes),
                    Some(&source_path),
                    0,
                    &cancel_op,
                    &shutting_down,
                );
                if res.is_ok() {
                    let mut guard = state.lock().unwrap();
                    guard.selection = guard.selection.wrapping_add(1);
                }
                let _ = reply.send(res);
            }
            SupervisorCommand::SetAutostart {
                enabled,
                delay_seconds,
                reply,
            } => {
                let delay = delay_seconds.min(MAX_AUTOSTART_DELAY_SECONDS);
                let res = backend.persist_autostart(enabled, delay).map(|_| {
                    let mut guard = state.lock().unwrap();
                    guard.autostart_enabled = enabled;
                    guard.autostart_delay_seconds = delay;
                    guard.snapshot()
                });
                let _ = reply.send(res);
            }
            SupervisorCommand::Shutdown { reply } => {
                let _ = stop_running(&mut child, &mut monitor, &state);
                let _ = reply.send(());
                break;
            }
        }
    }
}

fn read_selected_config(
    path: &Path,
    pending: bool,
    read: impl FnOnce(&Path) -> Result<Vec<u8>, String>,
) -> Result<Option<Vec<u8>>, String> {
    if !path.try_exists().map_err(|e| format!("无法访问源配置: {e}"))? {
        if pending {
            return Err(format!("待切换的配置文件不存在，请重新选择配置: {}", path.display()));
        }
        return Ok(None);
    }
    read(path).map(Some)
}

fn read_source_config_as_client(
    pipe: &tokio::net::windows::named_pipe::NamedPipeServer,
    svc_name: &str,
) -> Result<Option<Vec<u8>>, String> {
    let (_, source, pending) = read_service_sources(svc_name)?;
    read_selected_config(Path::new(&source), pending, |path| {
        ipc::impersonate_pipe_client(pipe, || read_regular_config_file(path))
    })
}

fn make_control_handler(
    svc_name: String,
    supervisor: SupervisorHandle,
) -> control::AsyncRequestHandler {
    Arc::new(move |pipe, req| {
        let supervisor = supervisor.clone();
        match req {
            ControlRequest::GetStatus => {
                let status = supervisor.status();
                Box::pin(async move { ControlResponse::Ok(status) })
            }
            ControlRequest::StartCore | ControlRequest::StartSnapshot => {
                let selection = supervisor.state.lock().unwrap().selection;
                supervisor.request_autostart_cancel();
                let refreshed = if req == ControlRequest::StartSnapshot {
                    None
                } else {
                    match read_source_config_as_client(pipe, &svc_name) {
                        Ok(bytes) => bytes,
                        Err(err) => return Box::pin(async move { ControlResponse::Err(err) }),
                    }
                };
                let (reply_tx, reply_rx) = oneshot::channel();
                if supervisor
                    .tx
                    .send(SupervisorCommand::StartCore {
                        selection,
                        refreshed_config: refreshed,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    return Box::pin(async { ControlResponse::Err("守护服务正在关闭".into()) });
                }
                Box::pin(async move {
                    match reply_rx.await {
                        Ok(Ok(status)) => ControlResponse::Ok(status),
                        Ok(Err(err)) => ControlResponse::Err(err),
                        Err(_) => ControlResponse::Err("守护服务通道已关闭".into()),
                    }
                })
            }
            ControlRequest::StopCore => {
                supervisor.request_stop_interrupt();
                let (reply_tx, reply_rx) = oneshot::channel();
                if supervisor
                    .tx
                    .send(SupervisorCommand::StopCore { reply: reply_tx })
                    .is_err()
                {
                    return Box::pin(async { ControlResponse::Err("守护服务正在关闭".into()) });
                }
                Box::pin(async move {
                    match reply_rx.await {
                        Ok(Ok(status)) => ControlResponse::Ok(status),
                        Ok(Err(err)) => ControlResponse::Err(err),
                        Err(_) => ControlResponse::Err("守护服务通道已关闭".into()),
                    }
                })
            }
            ControlRequest::RestartCore => {
                let selection = supervisor.state.lock().unwrap().selection;
                let refreshed = match read_source_config_as_client(pipe, &svc_name) {
                    Ok(bytes) => bytes,
                    Err(err) => return Box::pin(async move { ControlResponse::Err(err) }),
                };
                supervisor.request_stop_interrupt();
                let (reply_tx, reply_rx) = oneshot::channel();
                if supervisor
                    .tx
                    .send(SupervisorCommand::RestartCore {
                        selection,
                        refreshed_config: refreshed,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    return Box::pin(async { ControlResponse::Err("守护服务正在关闭".into()) });
                }
                Box::pin(async move {
                    match reply_rx.await {
                        Ok(Ok(status)) => ControlResponse::Ok(status),
                        Ok(Err(err)) => ControlResponse::Err(err),
                        Err(_) => ControlResponse::Err("守护服务通道已关闭".into()),
                    }
                })
            }
            ControlRequest::UseConfig { path } => {
                let source_path = PathBuf::from(&path);
                let config_bytes = match ipc::impersonate_pipe_client(pipe, || {
                    read_regular_config_file(&source_path)
                }) {
                    Ok(bytes) => bytes,
                    Err(err) => return Box::pin(async move { ControlResponse::Err(err) }),
                };
                let (reply_tx, reply_rx) = oneshot::channel();
                if supervisor
                    .tx
                    .send(SupervisorCommand::UseConfig {
                        source_path,
                        config_bytes,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    return Box::pin(async { ControlResponse::Err("守护服务正在关闭".into()) });
                }
                Box::pin(async move {
                    match reply_rx.await {
                        Ok(Ok(status)) => ControlResponse::Ok(status),
                        Ok(Err(err)) => ControlResponse::Err(err),
                        Err(_) => ControlResponse::Err("守护服务通道已关闭".into()),
                    }
                })
            }
            ControlRequest::SetAutostart {
                enabled,
                delay_seconds,
            } => {
                if !enabled {
                    supervisor.request_autostart_cancel();
                }
                let (reply_tx, reply_rx) = oneshot::channel();
                if supervisor
                    .tx
                    .send(SupervisorCommand::SetAutostart {
                        enabled,
                        delay_seconds,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    return Box::pin(async { ControlResponse::Err("守护服务正在关闭".into()) });
                }
                Box::pin(async move {
                    match reply_rx.await {
                        Ok(Ok(status)) => ControlResponse::Ok(status),
                        Ok(Err(err)) => ControlResponse::Err(err),
                        Err(_) => ControlResponse::Err("守护服务通道已关闭".into()),
                    }
                })
            }
        }
    })
}

fn run_service_inner(_arguments: Vec<OsString>) -> Result<(), String> {
    let (stop_tx, stop_rx) = mpsc::channel();
    let svc_name = get_service_name();

    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = stop_tx.send(());
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    let status_handle = service_control_handler::register(svc_name, event_handler)
        .map_err(|e| format!("Failed to register service control handler: {:?}", e))?;

    status_handle
        .set_service_status(make_pending_status(1, 15))
        .map_err(|e| format!("Failed to set status: {:?}", e))?;

    let panel_sid = match read_panel_sid(svc_name) {
        Ok(sid) => sid,
        Err(e) => {
            save_error_log(svc_name, &format!("读取面板用户 SID 失败: {e}"));
            status_handle.set_service_status(make_stopped_status(1)).ok();
            return Err(e);
        }
    };

    let autostart = read_autostart_config(svc_name).unwrap_or(AutostartConfig {
        enabled: true,
        delay_seconds: DEFAULT_AUTOSTART_DELAY_SECONDS,
    });
    let skip_initial = take_skip_initial_autostart(svc_name);

    let backend = Box::new(WindowsServiceBackend {
        svc_name: svc_name.to_string(),
    });
    let (supervisor, supervisor_thread) = spawn_supervisor(autostart, backend);
    supervisor.state.lock().unwrap().autostart_pending = !skip_initial && autostart.enabled;
    let control_handler = make_control_handler(svc_name.to_string(), supervisor.clone());
    let control_server = match control::Server::start(svc_name, &panel_sid, control_handler) {
        Ok(server) => server,
        Err(err) => {
            let msg = format!("启动守护控制管道失败: {err}");
            save_error_log(svc_name, &msg);
            if let Some(rx) = supervisor.request_shutdown() {
                let _ = rx.blocking_recv();
            }
            let _ = supervisor_thread.join();
            status_handle.set_service_status(make_stopped_status(1)).ok();
            return Err(msg);
        }
    };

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

    if !skip_initial && autostart.enabled {
        let _ = supervisor.tx.send(SupervisorCommand::BootAutostart);
    }

    let _ = stop_rx.recv();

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
    drop(control_server);
    if let Some(mut shutdown_rx) = supervisor.request_shutdown() {
        let mut checkpoint = 1u32;
        let deadline = Instant::now() + Duration::from_secs(GRACEFUL_STOP_SECONDS + 5);
        while Instant::now() < deadline {
            if shutdown_rx.try_recv().is_ok() {
                break;
            }
            checkpoint += 1;
            report_stop(checkpoint);
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let _ = supervisor_thread.join();

    status_handle
        .set_service_status(make_stopped_status(0))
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
    use std::sync::atomic::AtomicUsize;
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
            .args([
                "--exact",
                "wrapper::tests::stop_waits_for_the_old_process_to_exit",
            ])
            .env("SINGBOARD_TEST_WAIT_FOR_STOP", "1")
            .stdout(Stdio::null())
            .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        let core = CoreProcess::spawn(&mut command).unwrap();
        let handle = core.child.as_handle().try_clone_to_owned().unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) },
            WAIT_TIMEOUT
        );
        stop_core_gracefully(core, |_| {}).unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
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
                { "type": "api", "listen": "127.0.0.1", "listen_port": 9443, "tls": { "enabled": true } },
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
                    kind: ProbeKind::ClashHttp,
                    addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9090)],
                },
                ProbeTarget {
                    label: "sing-box-api".into(),
                    kind: ProbeKind::ServiceApiH2c,
                    addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9999)],
                },
                ProbeTarget {
                    label: "sing-box-api".into(),
                    kind: ProbeKind::ServiceApiTls,
                    addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9443)],
                },
            ]
        );
        assert_eq!(
            probes.cache_db,
            Some(PathBuf::from(r"D:\Tools\sing-box").join("./src/cache.db"))
        );

        let clash_only = parse_startup_probes(
            r#"{ "experimental": { "clash_api": { "external_controller": "127.0.0.1:9090" } } }"#,
            Path::new(r"D:\Tools\sing-box"),
        );
        assert_eq!(clash_only.endpoints.len(), 1);
        assert_eq!(clash_only.endpoints[0].kind, ProbeKind::ClashHttp);
    }

    fn spawn_mock_probe_server(
        listener: std::net::TcpListener,
        kind: ProbeKind,
        frozen: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        http_status: &'static str,
    ) -> std::thread::JoinHandle<()> {
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let mut held_frozen = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if frozen.load(Ordering::SeqCst) {
                            held_frozen.push(stream);
                            continue;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                        let mut buf = [0u8; 128];
                        let _ = stream.read(&mut buf);
                        match kind {
                            ProbeKind::ClashHttp => {
                                let resp = format!(
                                    "HTTP/1.1 {http_status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                                );
                                let _ = stream.write_all(resp.as_bytes());
                            }
                            ProbeKind::ServiceApiH2c => {
                                let _ = stream.write_all(&[0, 0, 0, 0x04, 0, 0, 0, 0, 0]);
                            }
                            ProbeKind::ServiceApiTls => {
                                let _ = stream.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]);
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            drop(held_frozen);
        })
    }

    #[test]
    fn app_layer_probes_distinguish_live_servers_from_frozen_tcp_listeners() {
        let stop = Arc::new(AtomicBool::new(false));
        let frozen_http = Arc::new(AtomicBool::new(false));
        let l_http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_http = l_http.local_addr().unwrap();
        let t_http = spawn_mock_probe_server(
            l_http,
            ProbeKind::ClashHttp,
            frozen_http.clone(),
            stop.clone(),
            "401 Unauthorized",
        );

        let frozen_h2c = Arc::new(AtomicBool::new(false));
        let l_h2c = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_h2c = l_h2c.local_addr().unwrap();
        let t_h2c = spawn_mock_probe_server(
            l_h2c,
            ProbeKind::ServiceApiH2c,
            frozen_h2c.clone(),
            stop.clone(),
            "200 OK",
        );

        let frozen_tls = Arc::new(AtomicBool::new(false));
        let l_tls = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_tls = l_tls.local_addr().unwrap();
        let t_tls = spawn_mock_probe_server(
            l_tls,
            ProbeKind::ServiceApiTls,
            frozen_tls.clone(),
            stop.clone(),
            "200 OK",
        );

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);

        let ct = Duration::from_millis(200);
        let io = Duration::from_millis(250);
        assert_eq!(
            probe_addr_app(addr_http, ProbeKind::ClashHttp, ct, io),
            ProbeStatus::Ready
        );
        assert_eq!(
            probe_addr_app(addr_h2c, ProbeKind::ServiceApiH2c, ct, io),
            ProbeStatus::Ready
        );
        assert_eq!(
            probe_addr_app(addr_tls, ProbeKind::ServiceApiTls, ct, io),
            ProbeStatus::Ready
        );
        assert_eq!(
            probe_addr_app(closed_addr, ProbeKind::ClashHttp, ct, io),
            ProbeStatus::TcpRefused
        );

        frozen_http.store(true, Ordering::SeqCst);
        frozen_h2c.store(true, Ordering::SeqCst);
        frozen_tls.store(true, Ordering::SeqCst);

        let targets = [
            (addr_http, ProbeKind::ClashHttp),
            (addr_h2c, ProbeKind::ServiceApiH2c),
            (addr_tls, ProbeKind::ServiceApiTls),
        ]
        .map(|(addr, kind)| ProbeTarget {
            label: format!("{kind:?}"),
            kind,
            addrs: vec![addr],
        });
        let start = Instant::now();
        let unready = check_probes_unready(&targets, ct, io);
        let elapsed = start.elapsed();
        assert_eq!(unready.len(), targets.len());
        assert!(
            unready
                .iter()
                .all(|p| p.status == ProbeStatus::AppUnresponsive)
        );
        assert!(elapsed < unready.iter().map(|p| p.elapsed).sum::<Duration>());

        stop.store(true, Ordering::SeqCst);
        t_http.join().unwrap();
        t_h2c.join().unwrap();
        t_tls.join().unwrap();
    }

    #[test]
    fn hung_startup_fixture() {
        if std::env::var("SINGBOARD_HUNG_STARTUP_FIXTURE").as_deref() != Ok("1") {
            return;
        }
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "DEBUG[0000] startup stalled after tun init");
        let _ = stderr.flush();
        if let Ok(addr_str) = std::env::var("SINGBOARD_SUPERVISOR_MOCK_HTTP_ADDR") {
            let freeze_after_ms = std::env::var("SINGBOARD_SUPERVISOR_MOCK_FREEZE_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok());
            let freeze_flag = std::env::var("SINGBOARD_SUPERVISOR_MOCK_FREEZE_FILE").ok();
            let listener = std::net::TcpListener::bind(&addr_str).unwrap();
            listener.set_nonblocking(true).unwrap();
            let started = Instant::now();
            let mut first_req_at: Option<Instant> = None;
            let mut held_frozen = Vec::new();
            while started.elapsed() < Duration::from_secs(30) {
                let is_frozen = freeze_after_ms.is_some_and(|ms| {
                    first_req_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(ms))
                }) || freeze_flag
                    .as_deref()
                    .is_some_and(|p| Path::new(p).exists());
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        first_req_at.get_or_insert_with(Instant::now);
                        if is_frozen {
                            held_frozen.push(stream);
                            continue;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                        let mut buf = [0u8; 128];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        );
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            drop(held_frozen);
            return;
        }
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn hung_startup_kills_wedged_process_and_recovers_on_retry() {
        use std::os::windows::io::AsHandle;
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
                    kind: ProbeKind::ClashHttp,
                    addrs: vec![clash_addr],
                },
                ProbeTarget {
                    label: "sing-box-api".into(),
                    kind: ProbeKind::ServiceApiH2c,
                    addrs: vec![api_addr],
                },
            ],
            cache_db: None,
        };

        let attempts = AtomicUsize::new(0);
        let retries = AtomicUsize::new(0);
        let mut first_handle: Option<OwnedHandle> = None;
        let stop_servers = Arc::new(AtomicBool::new(false));
        let frozen_servers = Arc::new(AtomicBool::new(true));
        let mut server_threads: Vec<std::thread::JoinHandle<()>> = Vec::new();
        let mut retry_details: Vec<String> = Vec::new();

        let result = start_core_with_retries(
            &probes,
            &[Duration::from_millis(600), Duration::from_secs(3)],
            Duration::from_millis(100),
            Duration::from_millis(200),
            &|| false,
            || {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args([
                        "--exact",
                        "wrapper::tests::hung_startup_fixture",
                        "--nocapture",
                    ])
                    .env("SINGBOARD_HUNG_STARTUP_FIXTURE", "1")
                    .stdout(Stdio::null())
                    .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
                let core = CoreProcess::spawn(&mut command)?;
                if n == 0 {
                    first_handle = Some(core.child.as_handle().try_clone_to_owned().unwrap());
                    let l1 = std::net::TcpListener::bind(clash_addr).unwrap();
                    let l2 = std::net::TcpListener::bind(api_addr).unwrap();
                    server_threads.push(spawn_mock_probe_server(
                        l1,
                        ProbeKind::ClashHttp,
                        frozen_servers.clone(),
                        stop_servers.clone(),
                        "200 OK",
                    ));
                    server_threads.push(spawn_mock_probe_server(
                        l2,
                        ProbeKind::ServiceApiH2c,
                        frozen_servers.clone(),
                        stop_servers.clone(),
                        "200 OK",
                    ));
                } else {
                    frozen_servers.store(false, Ordering::SeqCst);
                }
                Ok(core)
            },
            |attempt, total, detail| {
                assert_eq!(attempt, 1);
                assert_eq!(total, 2);
                retry_details.push(detail.to_string());
                retries.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(retries.load(Ordering::SeqCst), 1);
        assert!(
            retry_details[0].contains("TCP已连通但应用层无响应"),
            "detail={}",
            retry_details[0]
        );
        let first = first_handle.expect("first attempt handle captured");
        assert_eq!(
            unsafe { WaitForSingleObject(first.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
        match result {
            StartResult::Ready {
                child,
                active_probes,
                retry_warning,
            } => {
                assert!(retry_warning.is_some());
                assert!(active_probes.is_empty() || active_probes.len() == 2);
                terminate_core_immediately(child).unwrap();
            }
            StartResult::Stopped => panic!("expected Ready after retry"),
        }
        stop_servers.store(true, Ordering::SeqCst);
        for t in server_threads {
            t.join().unwrap();
        }
    }

    #[test]
    fn fatal_config_error_fails_without_retrying() {
        if std::env::var("SINGBOARD_FATAL_STARTUP_FIXTURE").as_deref() == Ok("1") {
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "FATAL[0000] decode config: invalid json");
            let _ = stderr.flush();
            std::process::exit(1);
        }

        let attempts = AtomicUsize::new(0);
        let err = match start_core_with_retries(
            &StartupProbes::default(),
            &[Duration::from_secs(2), Duration::from_secs(2)],
            Duration::from_millis(100),
            Duration::from_millis(500),
            &|| false,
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
            |_, _, _| {},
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
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            drop(locked);
        });
        let unlocked =
            wait_for_file_unlocked(&path, Duration::from_secs(2), &|| false).unwrap();
        releaser.join().unwrap();
        let _ = fs::remove_file(&path);
        assert!(unlocked);
    }

    #[test]
    fn only_applied_sources_can_fall_back_to_the_running_snapshot() {
        let path = std::env::temp_dir().join(format!("singboard-pending-{}.json", std::process::id()));
        assert!(read_selected_config(&path, true, read_regular_config_file).is_err());
        assert_eq!(read_selected_config(&path, false, read_regular_config_file).unwrap(), None);
        fs::write(&path, b"{}").unwrap();
        let applied = read_selected_config(&path, true, read_regular_config_file);
        fs::remove_file(&path).unwrap();
        assert_eq!(applied.unwrap(), Some(b"{}".to_vec()));
    }

    #[test]
    fn read_regular_config_file_validates_paths_and_jsonc() {
        assert!(read_regular_config_file(Path::new("relative.json")).is_err());

        let valid = std::env::temp_dir().join(format!(
            "singboard-valid-cfg-{}.json",
            std::process::id()
        ));
        fs::write(&valid, b"{ /* ok */ \"log\": { \"level\": \"info\", } }").unwrap();
        assert!(read_regular_config_file(&valid).is_ok());
        let _ = fs::remove_file(&valid);

        let invalid = std::env::temp_dir().join(format!(
            "singboard-invalid-cfg-{}.json",
            std::process::id()
        ));
        fs::write(&invalid, b"{ broken").unwrap();
        assert!(read_regular_config_file(&invalid).is_err());
        let _ = fs::remove_file(&invalid);
    }

    struct MockBackend {
        spawns: Arc<AtomicUsize>,
        refreshes: Arc<AtomicUsize>,
        retries: Arc<Mutex<Vec<String>>>,
        errors: Arc<Mutex<Vec<String>>>,
        autostart_saved: Arc<Mutex<Vec<(bool, u32)>>>,
        crash_after_ms: Option<u64>,
        probes: StartupProbes,
        post_start_offsets: Vec<Duration>,
        post_start_timeout: Duration,
        extra_env: Option<Arc<dyn Fn(usize) -> Vec<(String, String)> + Send + Sync>>,
    }

    impl Default for MockBackend {
        fn default() -> Self {
            Self {
                spawns: Arc::new(AtomicUsize::new(0)),
                refreshes: Arc::new(AtomicUsize::new(0)),
                retries: Arc::new(Mutex::new(Vec::new())),
                errors: Arc::new(Mutex::new(Vec::new())),
                autostart_saved: Arc::new(Mutex::new(Vec::new())),
                crash_after_ms: None,
                probes: StartupProbes::default(),
                post_start_offsets: Vec::new(),
                post_start_timeout: Duration::from_millis(250),
                extra_env: None,
            }
        }
    }

    impl SupervisorBackend for MockBackend {
        fn validate_config(
            &self,
            bytes: Option<&[u8]>,
            _is_cancelled: &dyn Fn() -> bool,
        ) -> Result<(), String> {
            if bytes == Some(br#"{"dns":{"final":"absent"}}"#) {
                return Err("default DNS server not found: absent".into());
            }
            Ok(())
        }

        fn load_launch_spec(&mut self) -> Result<(String, String, PathBuf, StartupProbes), String> {
            Ok((
                std::env::current_exe()
                    .unwrap()
                    .to_string_lossy()
                    .to_string(),
                "mock.json".into(),
                std::env::temp_dir(),
                StartupProbes {
                    endpoints: self.probes.endpoints.clone(),
                    cache_db: self.probes.cache_db.clone(),
                },
            ))
        }

        fn select_source(&mut self, _path: &Path) -> Result<(), String> {
            Ok(())
        }

        fn refresh_config(&mut self, _bytes: &[u8], _new_source: Option<&Path>) -> Result<(), String> {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn read_boot_source_config(&mut self) -> Result<Option<Vec<u8>>, String> {
            Ok(Some(b"{}".to_vec()))
        }

        fn persist_autostart(&mut self, enabled: bool, delay_seconds: u32) -> Result<(), String> {
            self.autostart_saved
                .lock()
                .unwrap()
                .push((enabled, delay_seconds));
            Ok(())
        }

        fn clear_error_log(&mut self) {}

        fn write_error_log(&mut self, message: &str) {
            self.errors.lock().unwrap().push(message.to_string());
        }

        fn write_retry_log(&self, attempt: usize, total: usize, detail: &str) {
            self.retries
                .lock()
                .unwrap()
                .push(format!("{attempt}/{total}:{detail}"));
        }

        fn spawn_core(
            &self,
            _singbox_path: &str,
            _config_path: &str,
            _work_dir: &Path,
        ) -> Result<CoreProcess, String> {
            let n = self.spawns.fetch_add(1, Ordering::SeqCst);
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "wrapper::tests::supervisor_mock_core_fixture",
                    "--nocapture",
                ])
                .env("SINGBOARD_SUPERVISOR_MOCK_CORE", "1")
                .stdout(Stdio::null())
                .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
            if let Some(ms) = self.crash_after_ms {
                command.env("SINGBOARD_SUPERVISOR_MOCK_CRASH_MS", ms.to_string());
            }
            if let Some(hook) = &self.extra_env {
                for (k, v) in hook(n) {
                    command.env(k, v);
                }
            }
            CoreProcess::spawn(&mut command)
        }

        fn wait_network_ready(&mut self, is_cancelled: &dyn Fn() -> bool) -> bool {
            !is_cancelled()
        }

        fn startup_timeouts(&self) -> Vec<Duration> {
            vec![Duration::from_secs(2); 2]
        }

        fn retry_delay(&self) -> Duration {
            Duration::from_millis(50)
        }

        fn fallback_alive(&self) -> Duration {
            Duration::from_millis(120)
        }

        fn post_start_check_offsets(&self) -> Vec<Duration> {
            self.post_start_offsets.clone()
        }

        fn post_start_probe_timeout(&self) -> Duration {
            self.post_start_timeout
        }
    }

    #[test]
    fn supervisor_mock_core_fixture() {
        if std::env::var("SINGBOARD_SUPERVISOR_MOCK_CORE").as_deref() != Ok("1") {
            return;
        }
        if std::env::var_os("SINGBOARD_MOCK_TEMPORARY_FAILURE").is_some() {
            eprintln!("FATAL[0000] start service: download rule-set: i/o timeout");
            std::process::exit(1);
        }
        if let Ok(ms) = std::env::var("SINGBOARD_SUPERVISOR_MOCK_CRASH_MS") {
            if let Ok(ms) = ms.parse::<u64>() {
                std::thread::sleep(Duration::from_millis(ms));
                let mut stderr = std::io::stderr().lock();
                let _ = writeln!(stderr, "mock core crashed");
                let _ = stderr.flush();
                std::process::exit(2);
            }
        }
        if let Ok(addr_str) = std::env::var("SINGBOARD_SUPERVISOR_MOCK_HTTP_ADDR") {
            let freeze_after_ms = std::env::var("SINGBOARD_SUPERVISOR_MOCK_FREEZE_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok());
            let freeze_flag = std::env::var("SINGBOARD_SUPERVISOR_MOCK_FREEZE_FILE").ok();
            let listener = std::net::TcpListener::bind(&addr_str).unwrap();
            listener.set_nonblocking(true).unwrap();
            let started = Instant::now();
            let mut first_req_at: Option<Instant> = None;
            let mut held_frozen = Vec::new();
            while started.elapsed() < Duration::from_secs(30) {
                let is_frozen = freeze_after_ms.is_some_and(|ms| {
                    first_req_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(ms))
                }) || freeze_flag
                    .as_deref()
                    .is_some_and(|p| Path::new(p).exists());
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        first_req_at.get_or_insert_with(Instant::now);
                        if is_frozen {
                            held_frozen.push(stream);
                            continue;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                        let mut buf = [0u8; 128];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        );
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            drop(held_frozen);
            return;
        }
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn config_reference_errors_are_not_retried() {
        for detail in [
            "FATAL[0000] create service: default DNS server not found: absent",
            "FATAL[0000] create service: initialize router: rule[0]: outbound not found: absent",
        ] {
            assert!(!retryable_startup_error(detail));
        }
        assert!(!retryable_startup_error(
            "FATAL[0000] create service: invalid route"
        ));
        assert!(!retryable_startup_error(
            "WARN i/o timeout\nFATAL[0000] create service: invalid route"
        ));
        assert!(retryable_startup_error(
            "start service: download rule-set: i/o timeout"
        ));
    }

    #[test]
    fn transient_failure_reports_progress_before_recovery() {
        let backend = MockBackend {
            extra_env: Some(Arc::new(|attempt| {
                if attempt == 0 {
                    vec![("SINGBOARD_MOCK_TEMPORARY_FAILURE".into(), "1".into())]
                } else {
                    Vec::new()
                }
            })),
            ..Default::default()
        };
        let (handle, thread) = spawn_supervisor(
            AutostartConfig {
                enabled: false,
                delay_seconds: 0,
            },
            Box::new(backend),
        );
        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: None,
                reply: tx,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let status = handle.status();
            if let Some(warning) = status.last_startup_warning {
                assert_eq!(status.core_state, CoreLifecycleState::Starting);
                assert!(warning.contains("2/2"));
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let status = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(status.core_state, CoreLifecycleState::Running);
        assert!(status.last_error.is_none());
        handle.request_shutdown().unwrap().blocking_recv().unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn invalid_config_preserves_running_core_and_snapshot() {
        let backend = MockBackend::default();
        let refreshes = backend.refreshes.clone();
        let spawns = backend.spawns.clone();
        let (handle, thread) = spawn_supervisor(
            AutostartConfig {
                enabled: false,
                delay_seconds: 0,
            },
            Box::new(backend),
        );
        let invalid = br#"{"dns":{"final":"absent"}}"#.to_vec();
        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: Some(invalid.clone()),
                reply: tx,
            })
            .unwrap();
        assert!(rx.blocking_recv().unwrap().is_err());
        assert_eq!(handle.status().core_state, CoreLifecycleState::Failed);
        assert_eq!(spawns.load(Ordering::SeqCst), 0);
        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: Some(b"{}".to_vec()),
                reply: tx,
            })
            .unwrap();
        let started = rx.blocking_recv().unwrap().unwrap();
        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::RestartCore {
                selection: 0,
                refreshed_config: Some(invalid.clone()),
                reply: tx,
            })
            .unwrap();
        assert!(rx.blocking_recv().unwrap().is_err());
        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::UseConfig {
                source_path: PathBuf::from(r"C:\test\invalid.json"),
                config_bytes: invalid,
                reply: tx,
            })
            .unwrap();
        assert!(rx.blocking_recv().unwrap().is_err());
        assert_eq!(handle.status().core_state, CoreLifecycleState::Running);
        assert_eq!(handle.status().core_pid, started.core_pid);
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        handle.request_shutdown().unwrap().blocking_recv().unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn selecting_config_during_boot_delay_keeps_autostart_pending() {
        let (handle, thread) = spawn_supervisor(
            AutostartConfig { enabled: true, delay_seconds: 1 },
            Box::new(MockBackend::default()),
        );
        handle.tx.send(SupervisorCommand::BootAutostart).unwrap();
        let (tx, rx) = oneshot::channel();
        handle.tx.send(SupervisorCommand::UseConfig {
            source_path: PathBuf::from(r"C:\test\alt.json"),
            config_bytes: b"{}".to_vec(),
            reply: tx,
        }).unwrap();
        let selected = rx.blocking_recv().unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while handle.status().core_state != CoreLifecycleState::Running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let started = handle.status();
        handle.request_shutdown().unwrap().blocking_recv().unwrap();
        thread.join().unwrap();
        assert_eq!(selected.core_state, CoreLifecycleState::Stopped);
        assert_eq!(selected.autostart_pending, Some(true));
        assert_eq!(started.autostart_pending, Some(false));
        assert_eq!(started.core_state, CoreLifecycleState::Running);
    }

    #[test]
    fn supervisor_manages_start_stop_use_config_and_crash_while_staying_resident() {
        let spawns = Arc::new(AtomicUsize::new(0));
        let refreshes = Arc::new(AtomicUsize::new(0));
        let retries = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let autostart_saved = Arc::new(Mutex::new(Vec::new()));
        let backend = Box::new(MockBackend {
            spawns: spawns.clone(),
            refreshes: refreshes.clone(),
            retries,
            errors: errors.clone(),
            autostart_saved: autostart_saved.clone(),
            ..Default::default()
        });
        let (handle, thread) = spawn_supervisor(
            AutostartConfig {
                enabled: true,
                delay_seconds: 5,
            },
            backend,
        );

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: Some(b"{}".to_vec()),
                reply: tx,
            })
            .unwrap();
        let started = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(started.core_state, CoreLifecycleState::Running);
        assert!(started.core_pid.is_some());
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::UseConfig {
                source_path: PathBuf::from(r"C:\test\alt.json"),
                config_bytes: b"{}".to_vec(),
                reply: tx,
            })
            .unwrap();
        let switched = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(switched.core_state, CoreLifecycleState::Running);
        assert_eq!(switched.core_pid, started.core_pid);
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::RestartCore {
                selection: 1,
                refreshed_config: Some(b"{}".to_vec()),
                reply: tx,
            })
            .unwrap();
        let restarted = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(restarted.core_state, CoreLifecycleState::Running);
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
        assert_eq!(refreshes.load(Ordering::SeqCst), 2);

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StopCore { reply: tx })
            .unwrap();
        let stopped = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(stopped.core_state, CoreLifecycleState::Stopped);
        assert!(stopped.core_pid.is_none());

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::UseConfig {
                source_path: PathBuf::from(r"C:\test\idle.json"),
                config_bytes: b"{}".to_vec(),
                reply: tx,
            })
            .unwrap();
        let idle_switch = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(idle_switch.core_state, CoreLifecycleState::Stopped);
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
        assert_eq!(refreshes.load(Ordering::SeqCst), 3);

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::SetAutostart {
                enabled: false,
                delay_seconds: 10,
                reply: tx,
            })
            .unwrap();
        let autostart = rx.blocking_recv().unwrap().unwrap();
        assert!(!autostart.autostart_enabled);
        assert_eq!(autostart.autostart_delay_seconds, 10);
        assert_eq!(*autostart_saved.lock().unwrap(), vec![(false, 10)]);

        let shutdown_rx = handle.request_shutdown().unwrap();
        shutdown_rx.blocking_recv().unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn supervisor_records_runtime_crash_without_auto_restarting() {
        let spawns = Arc::new(AtomicUsize::new(0));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let backend = Box::new(MockBackend {
            spawns: spawns.clone(),
            errors: errors.clone(),
            crash_after_ms: Some(350),
            ..Default::default()
        });
        let (handle, thread) = spawn_supervisor(
            AutostartConfig {
                enabled: false,
                delay_seconds: 0,
            },
            backend,
        );

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: None,
                reply: tx,
            })
            .unwrap();
        let started = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(started.core_state, CoreLifecycleState::Running);

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let live = handle.status();
            if live.core_state == CoreLifecycleState::Failed {
                assert!(
                    live.last_error
                        .as_deref()
                        .is_some_and(|e| e.contains("mock core crashed"))
                );
                break;
            }
            assert!(Instant::now() < deadline, "crash was not detected in time");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        assert!(!errors.lock().unwrap().is_empty());

        let shutdown_rx = handle.request_shutdown().unwrap();
        shutdown_rx.blocking_recv().unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn supervisor_post_start_recheck_self_heals_frozen_core() {
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = reserved.local_addr().unwrap();
        drop(reserved);

        let freeze_file = std::env::temp_dir().join(format!(
            "singboard-self-heal-freeze-{}.flag",
            std::process::id()
        ));
        let _ = fs::remove_file(&freeze_file);

        let spawns = Arc::new(AtomicUsize::new(0));
        let retries = Arc::new(Mutex::new(Vec::new()));
        let addr_str = addr.to_string();
        let freeze_path_str = freeze_file.to_string_lossy().to_string();
        let backend = Box::new(MockBackend {
            spawns: spawns.clone(),
            retries: retries.clone(),
            probes: StartupProbes {
                endpoints: vec![ProbeTarget {
                    label: "clash-api".into(),
                    kind: ProbeKind::ClashHttp,
                    addrs: vec![addr],
                }],
                cache_db: None,
            },
            post_start_offsets: vec![Duration::from_millis(180), Duration::from_millis(360)],
            post_start_timeout: Duration::from_millis(200),
            extra_env: Some(Arc::new(move |n| {
                let mut vars = vec![(
                    "SINGBOARD_SUPERVISOR_MOCK_HTTP_ADDR".into(),
                    addr_str.clone(),
                )];
                if n == 0 {
                    vars.push((
                        "SINGBOARD_SUPERVISOR_MOCK_FREEZE_FILE".into(),
                        freeze_path_str.clone(),
                    ));
                }
                vars
            })),
            ..Default::default()
        });

        let (handle, thread) = spawn_supervisor(
            AutostartConfig {
                enabled: false,
                delay_seconds: 0,
            },
            backend,
        );

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: None,
                reply: tx,
            })
            .unwrap();
        let started = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(started.core_state, CoreLifecycleState::Running);
        let first_pid = started.core_pid.unwrap();

        fs::write(&freeze_file, b"freeze").unwrap();

        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let live = handle.status();
            if live.core_state == CoreLifecycleState::Running
                && live.core_pid.is_some_and(|pid| pid != first_pid)
            {
                assert!(live.last_startup_warning.is_some());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "post-start self-heal did not recover in time"
            );
            std::thread::sleep(Duration::from_millis(40));
        }
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
        let retry_entries = retries.lock().unwrap();
        assert!(
            retry_entries
                .iter()
                .any(|entry| entry.contains("TCP已连通但应用层无响应") && entry.contains("cpu_delta=")),
            "retries={retry_entries:?}"
        );
        drop(retry_entries);

        let shutdown_rx = handle.request_shutdown().unwrap();
        shutdown_rx.blocking_recv().unwrap();
        thread.join().unwrap();
        let _ = fs::remove_file(&freeze_file);
    }

    #[test]
    fn supervisor_post_start_recheck_fails_cleanly_after_max_self_heals() {
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = reserved.local_addr().unwrap();
        drop(reserved);

        let spawns = Arc::new(AtomicUsize::new(0));
        let retries = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let addr_str = addr.to_string();
        let backend = Box::new(MockBackend {
            spawns: spawns.clone(),
            retries: retries.clone(),
            errors: errors.clone(),
            probes: StartupProbes {
                endpoints: vec![ProbeTarget {
                    label: "clash-api".into(),
                    kind: ProbeKind::ClashHttp,
                    addrs: vec![addr],
                }],
                cache_db: None,
            },
            post_start_offsets: vec![Duration::from_millis(550)],
            post_start_timeout: Duration::from_millis(180),
            extra_env: Some(Arc::new(move |_| {
                vec![
                    (
                        "SINGBOARD_SUPERVISOR_MOCK_HTTP_ADDR".into(),
                        addr_str.clone(),
                    ),
                    ("SINGBOARD_SUPERVISOR_MOCK_FREEZE_MS".into(), "450".into()),
                ]
            })),
            ..Default::default()
        });

        let (handle, thread) = spawn_supervisor(
            AutostartConfig {
                enabled: false,
                delay_seconds: 0,
            },
            backend,
        );

        let (tx, rx) = oneshot::channel();
        handle
            .tx
            .send(SupervisorCommand::StartCore {
                selection: 0,
                refreshed_config: None,
                reply: tx,
            })
            .unwrap();
        let started = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(started.core_state, CoreLifecycleState::Running);

        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let live = handle.status();
            if live.core_state == CoreLifecycleState::Failed {
                assert!(live.core_pid.is_none());
                assert!(
                    live.last_error
                        .as_deref()
                        .is_some_and(|e| e.contains("连续自愈 2 次仍无响应"))
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "did not reach Failed after max self-heals"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(spawns.load(Ordering::SeqCst), POST_START_MAX_SELF_HEALS + 1);
        assert!(!errors.lock().unwrap().is_empty());

        let shutdown_rx = handle.request_shutdown().unwrap();
        shutdown_rx.blocking_recv().unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn replace_config_file_writes_fixed_config_json_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!(
            "singboard-config-replace-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();

        let first = replace_config_file_in_dir(&dir, b"{\"v\":1}", None).unwrap();
        assert_eq!(first, dir.join(CONFIG_FILE_NAME));
        assert_eq!(fs::read(&first).unwrap(), b"{\"v\":1}");

        let second = replace_config_file_in_dir(&dir, b"{\"v\":2}", None).unwrap();
        assert_eq!(second, dir.join(CONFIG_FILE_NAME));
        assert_eq!(fs::read(&second).unwrap(), b"{\"v\":2}");

        let entries: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec![CONFIG_FILE_NAME.to_string()]);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn queued_start_cannot_overwrite_a_new_selection() {
        let refreshes = Arc::new(AtomicUsize::new(0));
        let (handle, thread) = spawn_supervisor(
            AutostartConfig { enabled: false, delay_seconds: 0 },
            Box::new(MockBackend { refreshes: refreshes.clone(), ..Default::default() }),
        );
        let (tx, rx) = oneshot::channel();
        let (start, result) = oneshot::channel();
        handle.tx.send(SupervisorCommand::UseConfig {
            source_path: PathBuf::from(r"C:\test\B.json"),
            config_bytes: br#"{"v":"B"}"#.to_vec(),
            reply: tx,
        }).unwrap();
        handle.tx.send(SupervisorCommand::StartCore {
            selection: 0,
            refreshed_config: Some(br#"{"v":"A"}"#.to_vec()),
            reply: start,
        }).unwrap();
        rx.blocking_recv().unwrap().unwrap();
        let outcome = result.blocking_recv().unwrap();
        handle.request_shutdown().unwrap().blocking_recv().unwrap();
        thread.join().unwrap();
        assert!(outcome.is_err());
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stopping_during_the_delay_clears_the_pending_boot_intent() {
        let (handle, thread) = spawn_supervisor(
            AutostartConfig { enabled: true, delay_seconds: 60 },
            Box::new(MockBackend::default()),
        );
        handle.tx.send(SupervisorCommand::BootAutostart).unwrap();
        let (tx, rx) = oneshot::channel();
        handle.tx.send(SupervisorCommand::UseConfig {
            source_path: PathBuf::from(r"C:\test\alt.json"),
            config_bytes: b"{}".to_vec(),
            reply: tx,
        }).unwrap();
        assert_eq!(rx.blocking_recv().unwrap().unwrap().autostart_pending, Some(true));
        handle.request_stop_interrupt();
        let (tx, rx) = oneshot::channel();
        handle.tx.send(SupervisorCommand::StopCore { reply: tx }).unwrap();
        let stopped = rx.blocking_recv().unwrap().unwrap();
        handle.request_shutdown().unwrap().blocking_recv().unwrap();
        thread.join().unwrap();
        assert_eq!(stopped.autostart_pending, Some(false));
        assert_eq!(stopped.core_state, CoreLifecycleState::Stopped);
    }
}
