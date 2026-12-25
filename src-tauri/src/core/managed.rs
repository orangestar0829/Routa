//! Desktop side of a single service-hosted mihomo instance.
use super::{
    api::{ApiError, ConnectionsSnapshot, MihomoApi, RawSnapshot},
    process::CoreHandleLike,
};
use async_trait::async_trait;
use futures_util::{
    stream::{self, BoxStream},
    StreamExt,
};
use routa_procsvc_proto::{CoreRequest as Op, CoreState, Response};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

#[async_trait]
pub trait CoreChannel: Send + Sync {
    async fn core(&self, instance: u64, op: Op) -> Result<Response, String>;
    async fn listening_owners(&self, ports: &[u16]) -> Result<HashMap<u16, u32>, String>;
}

#[derive(Clone)]
pub struct ManagedCore {
    service: Arc<dyn CoreChannel>,
    instance: u64,
    pid: u32,
    log_cursor: Arc<AtomicU64>,
}
fn unavailable(message: impl ToString) -> ApiError {
    ApiError::Unreachable(message.to_string())
}

fn operation_error(message: String) -> ApiError {
    unavailable(message)
}

fn http_rejected(status: u16) -> ApiError {
    ApiError::Rejected {
        status,
        message: format!("core rejected request (HTTP {status})"),
    }
}

impl ManagedCore {
    pub async fn start(service: Arc<dyn CoreChannel>, port: u16) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let instance = NEXT.fetch_add(1, Ordering::Relaxed);
        match service
            .core(
                instance,
                Op::Start {
                    controller_port: port,
                },
            )
            .await?
        {
            Response::CoreState(CoreState { pid: Some(pid), .. }) => Ok(Self {
                service,
                instance,
                pid,
                log_cursor: Default::default(),
            }),
            Response::Error(message) => Err(message),
            _ => Err("invalid managed core start response".into()),
        }
    }

    async fn request(&self, op: Op) -> Result<Response, ApiError> {
        self.service
            .core(self.instance, op)
            .await
            .map_err(unavailable)
    }
    async fn state(&self, op: Op) -> Result<CoreState, ApiError> {
        match self.request(op).await? {
            Response::CoreState(s) => Ok(s),
            Response::CoreHttpRejected { status } => Err(http_rejected(status)),
            Response::CoreStopUnconfirmed { message } => Err(unavailable(message)),
            Response::Error(e) => Err(operation_error(e)),
            _ => Err(unavailable("service returned invalid core state")),
        }
    }
    async fn data<T: serde::de::DeserializeOwned>(&self, op: Op) -> Result<T, ApiError> {
        match self.request(op).await? {
            Response::CoreData(v) => serde_json::from_value(v).map_err(unavailable),
            Response::CoreHttpRejected { status } => Err(http_rejected(status)),
            Response::CoreStopUnconfirmed { message } => Err(unavailable(message)),
            Response::Error(e) => Err(operation_error(e)),
            _ => Err(unavailable("service returned invalid core operation result")),
        }
    }
    pub async fn logs(&self, after: u64) -> Result<(u64, Vec<String>), ApiError> {
        #[derive(Deserialize)]
        struct Batch {
            cursor: u64,
            lines: Vec<String>,
        }
        let batch: Batch = self.data(Op::Logs { after }).await?;
        Ok((batch.cursor, batch.lines))
    }
}
#[cfg(windows)]
fn managed_process_exited(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid == 0 { return false; }
    // SAFETY: no remote memory access; close the query-only handle on every path.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            // Access denied and any other unknown result must retain the old handle.
            return GetLastError() == ERROR_INVALID_PARAMETER;
        }
        let mut code = 0;
        let exited = GetExitCodeProcess(h, &mut code) != 0 && code != 259; // STILL_ACTIVE
        CloseHandle(h);
        exited
    }
}
#[cfg(unix)]
fn managed_process_exited(pid: u32) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 { return false; }
    unsafe { libc::kill(pid as libc::pid_t, 0) != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) }
}
#[cfg(not(any(unix, windows)))]
fn managed_process_exited(_:u32) -> bool { false }

#[async_trait]
impl CoreHandleLike for ManagedCore {
    async fn stop(&mut self) -> io::Result<()> {
        let state = self.state(Op::Stop).await.map_err(io::Error::other)?;
        if state.pid == Some(self.pid) {
            Err(io::Error::other("service has not confirmed the old core exited"))
        } else {
            Ok(())
        }
    }
    async fn try_wait(&mut self) -> Option<Option<i32>> {
        match self.state(Op::State).await {
            Ok(s) if s.pid == Some(self.pid) => None,
            Ok(s) => Some(s.last_exit.map(|v| v as i32)),
            // The service may have lost its pipe before the job reclaims
            // mihomo. Do not start a second core just because IPC failed.
            Err(_) => self.known_exited().then_some(None),
        }
    }
    fn known_exited(&mut self) -> bool {
        managed_process_exited(self.pid)
    }
    fn pid(&self) -> u32 {
        self.pid
    }
}
#[async_trait]
impl MihomoApi for ManagedCore {
    async fn version(&self) -> Result<String, ApiError> {
        self.data(Op::Version).await
    }
    async fn reload(&self, path: &Path) -> Result<(), ApiError> {
        let yaml = std::fs::read_to_string(path).map_err(unavailable)?;
        self.reload_yaml(path, &yaml).await
    }
    async fn reload_yaml(&self, _: &Path, yaml: &str) -> Result<(), ApiError> {
        let config: Value = serde_yaml_ng::from_str(yaml).map_err(|e| ApiError::Rejected {
            status: 400,
            message: e.to_string(),
        })?;
        match self.request(Op::ApplyConfig { config }).await? {
            Response::CoreState(s) if s.pid == Some(self.pid) => Ok(()),
            Response::CoreHttpRejected { status } => {
                let message = format!("core rejected request (HTTP {status})");
                if self.state(Op::State).await?.pid == Some(self.pid) {
                    Err(ApiError::Rejected { status, message })
                } else {
                    Err(unavailable(message))
                }
            }
            Response::CoreStopUnconfirmed { message } => Err(unavailable(message)),
            Response::Error(message) => {
                // The service stops the instance on an ambiguous reload. A live,
                // unchanged PID confirms rejection before committing the config.
                if self.state(Op::State).await?.pid == Some(self.pid) {
                    Err(ApiError::Rejected {
                        status: 400,
                        message,
                    })
                } else {
                    Err(unavailable(message))
                }
            }
            _ => Err(unavailable("core did not acknowledge config reload")),
        }
    }
    fn restore_yaml(&self, _: &Path, _: &str) -> io::Result<()> {
        Ok(())
    }
    async fn connections(&self) -> Result<ConnectionsSnapshot, ApiError> {
        self.data::<RawSnapshot>(Op::Connections)
            .await
            .map(Into::into)
    }
    async fn close_connection(&self, id: &str) -> Result<(), ApiError> {
        self.data(Op::CloseConnection { id: id.into() }).await
    }
    async fn close_all_connections(&self) -> Result<(), ApiError> {
        self.data(Op::CloseAllConnections).await
    }
    async fn delay(&self, proxy: &str, url: &str, timeout_ms: u32) -> Result<u32, ApiError> {
        let begin = Op::BeginDelay {
            proxy: proxy.into(),
            url: url.into(),
            timeout_ms,
        };
        let ticket = match self.request(begin).await? {
            Response::CoreData(value) => serde_json::from_value(value).map_err(unavailable)?,
            Response::CoreStopUnconfirmed { message } => return Err(unavailable(message)),
            Response::CoreHttpRejected { status } => return Err(http_rejected(status)),
            Response::Error(message) => return Err(operation_error(message)),
            _ => return Err(unavailable("invalid delay test response")),
        };
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(delay) = self.data::<Option<u32>>(Op::PollDelay { ticket }).await? {
                return Ok(delay);
            }
        }
    }
    async fn select(&self, group: &str, member: &str) -> Result<(), ApiError> {
        self.data(Op::Select {
            group: group.into(),
            member: member.into(),
        })
        .await
    }
    async fn proxy_now(&self, name: &str) -> Result<Option<String>, ApiError> {
        self.data(Op::Selected { group: name.into() }).await
    }
    fn traffic_stream(&self) -> BoxStream<'static, Result<(u64, u64), ApiError>> {
        #[derive(Deserialize)]
        struct Rate {
            up: u64,
            down: u64,
        }
        stream::unfold(self.clone(), |core| async move {
            let sample = core.data::<Rate>(Op::Traffic).await.map(|v| (v.up, v.down));
            tokio::time::sleep(Duration::from_secs(1)).await;
            Some((sample, core))
        })
        .boxed()
    }
    fn log_stream(&self) -> BoxStream<'static, Result<String, ApiError>> {
        stream::unfold(self.clone(), |core| async move {
            let after = core.log_cursor.load(Ordering::Relaxed);
            let items = match core.logs(after).await {
                Ok((cursor, lines)) => {
                    core.log_cursor.store(cursor, Ordering::Relaxed);
                    lines.into_iter().map(Ok).collect()
                }
                Err(e) => vec![Err(e)],
            };
            tokio::time::sleep(Duration::from_millis(500)).await;
            Some((stream::iter(items), core))
        })
        .flatten()
        .boxed()
    }
}
