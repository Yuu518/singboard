use crate::ipc;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer};
use tokio::sync::oneshot;

pub const CONTROL_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreLifecycleState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub protocol_version: u32,
    pub helper_version: String,
    pub daemon_pid: u32,
    pub core_state: CoreLifecycleState,
    pub core_pid: Option<u32>,
    pub uptime_seconds: Option<u64>,
    pub last_error: Option<String>,
    pub last_startup_warning: Option<String>,
    pub autostart_enabled: bool,
    pub autostart_delay_seconds: u32,
    #[serde(default)]
    pub autostart_pending: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlRequest {
    GetStatus,
    StartCore,
    StartSnapshot,
    StopCore,
    RestartCore,
    UseConfig { path: String },
    SetAutostart { enabled: bool, delay_seconds: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum ControlResponse {
    Ok(DaemonStatus),
    Err(String),
}

pub fn pipe_name(service_name: &str) -> String {
    use sha2::{Digest, Sha256};
    let encoded = format!(
        "{:x}",
        Sha256::digest(service_name.to_lowercase().as_bytes())
    );
    format!(r"\\.\pipe\singboard-daemon-{encoded}")
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub type AsyncRequestHandler = Arc<
    dyn Fn(&NamedPipeServer, ControlRequest) -> BoxFuture<'static, ControlResponse>
        + Send
        + Sync
        + 'static,
>;

pub struct Server {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(
        service_name: &str,
        sid: &str,
        handler: AsyncRequestHandler,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let name = pipe_name(service_name);
        let sid_owned = sid.to_string();
        let first_pipe = {
            let _entered = runtime.enter();
            ipc::panel_control_server(&name, &sid_owned, true)?
        };
        let (stop, mut stopped) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("singboard-control-ipc".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let mut listener = first_pipe;
                    loop {
                        tokio::select! {
                            _ = &mut stopped => break,
                            connected = listener.connect() => {
                                if connected.is_err() {
                                    let _ = listener.disconnect();
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                    continue;
                                }
                                let connected_pipe = match ipc::panel_control_server(&name, &sid_owned, false) {
                                    Ok(next) => std::mem::replace(&mut listener, next),
                                    Err(_) => {
                                        handle_connection(&mut listener, &handler).await;
                                        let _ = listener.disconnect();
                                        continue;
                                    }
                                };
                                let handler = handler.clone();
                                tokio::spawn(async move {
                                    let mut pipe = connected_pipe;
                                    handle_connection(&mut pipe, &handler).await;
                                    let _ = pipe.disconnect();
                                });
                            }
                        }
                    }
                });
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

async fn handle_connection(pipe: &mut NamedPipeServer, handler: &AsyncRequestHandler) {
    let request = tokio::time::timeout(
        Duration::from_secs(5),
        ipc::receive::<ControlRequest>(pipe),
    )
    .await;
    let Ok(Ok(req)) = request else {
        return;
    };
    let future = handler(pipe, req);
    let response = future.await;
    let _ = tokio::time::timeout(Duration::from_secs(5), ipc::send(pipe, &response)).await;
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline {
        match pipe.try_write(&[]) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) => {
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    Unavailable(String),
    Rejected(String),
    Protocol(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(msg) | Self::Rejected(msg) | Self::Protocol(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl ClientError {
    pub fn into_message(self) -> String {
        match self {
            Self::Unavailable(msg) | Self::Rejected(msg) | Self::Protocol(msg) => msg,
        }
    }
}

pub async fn send_request(
    service_name: &str,
    expected_pid: u32,
    request: ControlRequest,
    timeout: Duration,
) -> Result<DaemonStatus, ClientError> {
    tokio::time::timeout(timeout, async {
        let name = pipe_name(service_name);
        let needs_impersonation = matches!(
            request,
            ControlRequest::StartCore
                | ControlRequest::RestartCore
                | ControlRequest::UseConfig { .. }
        );
        let mut pipe = loop {
            let mut options = ClientOptions::new();
            options.read(true).write(true);
            if needs_impersonation {
                use windows_sys::Win32::Storage::FileSystem::{
                    SECURITY_EFFECTIVE_ONLY, SECURITY_IMPERSONATION, SECURITY_SQOS_PRESENT,
                };
                options.security_qos_flags(
                    SECURITY_SQOS_PRESENT | SECURITY_IMPERSONATION | SECURITY_EFFECTIVE_ONLY,
                );
            }
            match options.open(&name) {
                Ok(pipe) => break pipe,
                Err(e) if e.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => return Err(ClientError::Unavailable(e.to_string())),
            }
        };
        let actual_pid = ipc::server_pid(&pipe).map_err(|e| ClientError::Protocol(e.to_string()))?;
        if actual_pid != expected_pid {
            return Err(ClientError::Protocol("守护服务进程身份不匹配".into()));
        }
        ipc::send(&mut pipe, &request)
            .await
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let response: ControlResponse = ipc::receive(&mut pipe)
            .await
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        match response {
            ControlResponse::Ok(status) => {
                if status.protocol_version != CONTROL_PROTOCOL_VERSION
                    || status.daemon_pid != expected_pid
                {
                    return Err(ClientError::Protocol("守护服务响应版本或身份不匹配".into()));
                }
                Ok(status)
            }
            ControlResponse::Err(msg) => Err(ClientError::Rejected(msg)),
        }
    })
    .await
    .map_err(|_| ClientError::Protocol("等待守护服务响应超时".into()))?
}

pub async fn get_status(service_name: &str, expected_pid: u32) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::GetStatus,
        Duration::from_millis(800),
    )
    .await
}

pub async fn start_core(service_name: &str, expected_pid: u32) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::StartCore,
        Duration::from_secs(90),
    )
    .await
}

pub async fn start_snapshot(service_name: &str, expected_pid: u32) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::StartSnapshot,
        Duration::from_secs(90),
    )
    .await
}

pub async fn stop_core(service_name: &str, expected_pid: u32) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::StopCore,
        Duration::from_secs(30),
    )
    .await
}

pub async fn restart_core(
    service_name: &str,
    expected_pid: u32,
) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::RestartCore,
        Duration::from_secs(90),
    )
    .await
}

pub async fn use_config(
    service_name: &str,
    expected_pid: u32,
    path: &str,
) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::UseConfig {
            path: path.to_string(),
        },
        Duration::from_secs(90),
    )
    .await
}

pub async fn set_autostart(
    service_name: &str,
    expected_pid: u32,
    enabled: bool,
    delay_seconds: u32,
) -> Result<DaemonStatus, ClientError> {
    send_request(
        service_name,
        expected_pid,
        ControlRequest::SetAutostart {
            enabled,
            delay_seconds,
        },
        Duration::from_secs(5),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn daemon_pipe_names_are_case_insensitive_and_bounded() {
        assert_eq!(pipe_name("SingBoard.Service"), pipe_name("singboard.service"));
        assert!(pipe_name(&"服".repeat(256)).len() < 256);
    }

    #[test]
    fn control_pipe_serves_concurrent_status_while_start_is_pending() {
        let name = format!("singboard-control-concurrent-{}", std::process::id());
        let sid = ipc::current_user_sid().unwrap();
        let state = Arc::new(Mutex::new(DaemonStatus {
            protocol_version: CONTROL_PROTOCOL_VERSION,
            helper_version: crate::HELPER_VERSION.to_string(),
            daemon_pid: std::process::id(),
            core_state: CoreLifecycleState::Stopped,
            core_pid: None,
            uptime_seconds: None,
            last_error: None,
            last_startup_warning: None,
            autostart_enabled: true,
            autostart_delay_seconds: 5,
            autostart_pending: Some(false),
        }));
        let state_ref = state.clone();
        let server = Server::start(
            &name,
            &sid,
            Arc::new(move |pipe, req| {
                let state = state_ref.clone();
                match req {
                    ControlRequest::GetStatus => {
                        let snapshot = state.lock().unwrap().clone();
                        Box::pin(async move { ControlResponse::Ok(snapshot) })
                    }
                    ControlRequest::StartCore => Box::pin(async move {
                        state.lock().unwrap().core_state = CoreLifecycleState::Starting;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let mut guard = state.lock().unwrap();
                        guard.core_state = CoreLifecycleState::Running;
                        ControlResponse::Ok(guard.clone())
                    }),
                    ControlRequest::SetAutostart {
                        enabled,
                        delay_seconds,
                    } => {
                        let mut guard = state.lock().unwrap();
                        guard.autostart_enabled = enabled;
                        guard.autostart_delay_seconds = delay_seconds;
                        let snapshot = guard.clone();
                        Box::pin(async move { ControlResponse::Ok(snapshot) })
                    }
                    ControlRequest::UseConfig { path } => {
                        let read = ipc::impersonate_pipe_client(pipe, || {
                            std::fs::read_to_string(&path).map_err(|e| e.to_string())
                        });
                        let snapshot = state.lock().unwrap().clone();
                        Box::pin(async move {
                            match read {
                                Ok(_) => ControlResponse::Ok(snapshot),
                                Err(e) => ControlResponse::Err(e),
                            }
                        })
                    }
                    _ => Box::pin(async { ControlResponse::Err("unsupported".into()) }),
                }
            }),
        )
        .unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let name_a = name.clone();
            let pid = std::process::id();
            let start_task = tokio::spawn(async move { start_core(&name_a, pid).await });
            tokio::time::sleep(Duration::from_millis(60)).await;
            let live = get_status(&name, pid).await.unwrap();
            assert_eq!(live.core_state, CoreLifecycleState::Starting);
            let done = start_task.await.unwrap().unwrap();
            assert_eq!(done.core_state, CoreLifecycleState::Running);

            let updated = set_autostart(&name, pid, false, 12).await.unwrap();
            assert!(!updated.autostart_enabled);
            assert_eq!(updated.autostart_delay_seconds, 12);

            let wrong_pid = get_status(&name, pid + 1).await;
            assert!(matches!(wrong_pid, Err(ClientError::Protocol(_))));

            let temp = std::env::temp_dir().join(format!(
                "singboard-control-impersonate-{}.json",
                std::process::id()
            ));
            std::fs::write(&temp, b"{}").unwrap();
            let cfg_res = use_config(&name, pid, &temp.to_string_lossy()).await;
            let _ = std::fs::remove_file(&temp);
            cfg_res.unwrap();
        });

        drop(server);
        assert!(matches!(
            runtime.block_on(get_status(&name, std::process::id())),
            Err(ClientError::Unavailable(_))
        ));
    }
}
