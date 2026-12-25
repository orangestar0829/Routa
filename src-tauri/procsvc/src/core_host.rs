mod config;
mod controller;
mod directory;
mod job;
mod logs;
mod retire;
use routa_procsvc_proto::netroute;

#[cfg(windows)]
use crate::localfile;
use controller::{ControllerError, Endpoint};
use routa_procsvc_proto::{CoreRequest, CoreState, Response};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::ffi::OsStr;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

#[cfg(windows)]
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
pub(crate) fn verify_binary(p: &Path) -> Result<(), String> {
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(p).map_err(|e| e.to_string())?, &mut hasher)
        .map_err(|e| e.to_string())?;
    if format!("{:x}", hasher.finalize()) != env!("ROUTA_MIHOMO_SHA256").trim() {
        return Err("managed core SHA-256 does not match bundled version".into());
    }
    Ok(())
}
fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    // pending.json 只属于当前串行请求。崩溃残留先解除目录项，再以目录的 ACL 创建新文件。
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut file = File::create_new(path).map_err(|e| e.to_string())?;
    file.write_all(data)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}
struct DelayJob {
    started: std::time::Instant,
    task: tokio::task::JoinHandle<()>,
    result: tokio::sync::oneshot::Receiver<Result<Value, ControllerError>>,
}
impl Drop for DelayJob {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct Running {
    tun_active: bool,
    delays: std::collections::HashMap<u64, DelayJob>,
    child: job::Child,
    endpoint: Endpoint,
    dir: PathBuf,
    log: thread::JoinHandle<()>,
}
pub(crate) struct CoreHost {
    install: PathBuf,
    live: Option<Running>,
    retirement: retire::Retirement,
    #[cfg(test)]
    pub(crate) test_timeout_next_stop: bool,
    next_ticket: u64,
    last_exit: Option<u32>,
    tail: Arc<Mutex<logs::Tail>>,
    #[cfg(test)]
    test_data: Option<PathBuf>,
}
pub(crate) enum Work {
    Ready(Endpoint),
    Reload(Endpoint, String, bool),
    Query(Endpoint, CoreRequest),
}
impl Work {
    pub(crate) async fn execute(&self) -> Result<Value, ControllerError> {
        let time = match self {
            Self::Query(_, CoreRequest::Delay { timeout_ms, .. }) => {
                Duration::from_millis(u64::from((*timeout_ms).min(30_000)) + 1500)
            }
            _ => Duration::from_secs(4),
        };
        tokio::time::timeout(time, async {
            match self {
                Self::Ready(e) => e.ready().await.map(|_| Value::Null),
                Self::Reload(e, config, _) => e.reload(config).await.map(|_| Value::Null),
                Self::Query(e, op) => e.call(op.clone()).await,
            }
        })
        .await
        .map_err(|_| ControllerError::Other("managed core response timed out".to_string()))?
    }
    fn endpoint(&self) -> &Endpoint {
        match self {
            Self::Ready(e) | Self::Reload(e, _, _) | Self::Query(e, _) => e,
        }
    }
}

pub(crate) enum Prepared {
    Immediate(Response),
    Network(Work),
}
impl CoreHost {
    pub(crate) fn new(install: PathBuf) -> Self {
        Self {
            install,
            live: None,
            retirement: Default::default(),
            #[cfg(test)]
            test_timeout_next_stop: false,
            next_ticket: 0,
            last_exit: None,
            tail: Default::default(),
            #[cfg(test)]
            test_data: None,
        }
    }
    #[cfg(test)]
    pub(crate) fn isolated(install: PathBuf, root: &Path, system: bool) -> Self {
        let mut host = Self::new(install);
        host.test_data = Some(if system {
            directory::data_dir_at(root).unwrap()
        } else {
            root.to_owned()
        });
        host
    }
    fn dir(&self) -> Result<PathBuf, String> {
        #[cfg(test)]
        if let Some(dir) = &self.test_data {
            return Ok(dir.clone());
        }
        directory::data_dir()
    }
    fn start(&mut self, port: u16) -> Result<Work, String> {
        if port == 0 {
            return Err("invalid controller port".into());
        }
        if let Some(r) = &self.live {
            if r.endpoint.port != port {
                return Err("stop the core running on the previous controller port first".into());
            }
            return Ok(Work::Ready(r.endpoint.clone()));
        }
        let exe = self.install.join(if cfg!(windows) {
            "mihomo.exe"
        } else {
            "routa-mihomo"
        });
        #[cfg(windows)]
        let _exe = localfile::hold(&exe, localfile::Expect::File)?;
        #[cfg(unix)]
        {
            let meta = fs::symlink_metadata(&exe).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err("managed core binary must be a regular file".into());
            }
        }
        verify_binary(&exe)?;
        let dir = self.dir()?;
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).map_err(|_| "failed to generate controller secret")?;
        let secret = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let empty = config::render(
            json!({"mode":"rule","log-level":"info","rules":["MATCH,REJECT"]}),
            port,
            &secret,
        )?;
        let pending = dir.join("pending.json");
        write_file(&pending, &empty)?;
        fs::rename(&pending, dir.join("config.yaml")).map_err(|e| e.to_string())?;
        let (child, pipe) =
            job::Child::spawn(&exe, &dir).map_err(|e| format!("failed to spawn managed core: {e}"))?;
        let endpoint = Endpoint {
            pid: child.pid,
            port,
            secret: secret.clone(),
            _process: child.process.clone(),
        };
        self.tail = Default::default();
        let log = logs::capture(pipe, dir.clone(), secret, self.tail.clone())
            .map_err(|e| e.to_string())?;
        self.live = Some(Running {
            tun_active: false,
            delays: Default::default(),
            child,
            endpoint: endpoint.clone(),
            dir,
            log,
        });
        self.last_exit = None;
        Ok(Work::Ready(endpoint))
    }
    pub(crate) fn stop(&mut self) -> Result<(), String> {
        #[cfg(test)]
        let timeout = std::mem::take(&mut self.test_timeout_next_stop);
        let stopped = self.retirement.take(&mut self.live, |r| {
            #[cfg(test)]
            if timeout { return Err(io::Error::new(io::ErrorKind::TimedOut, "simulated core stop timeout")); }
            r.child.stop_confirmed()
        }).map_err(|e| format!("managed core stop is unconfirmed: {e}"))?;
        if let Some(r) = stopped {
            drop(r.child);
            let _ = r.log.join();
            let _ = fs::remove_file(r.dir.join("pending.json"));
        }
        Ok(())
    }
    pub(crate) fn refresh(&mut self) {
        if let Some(rc) = self.live.as_ref().and_then(|r| r.child.exit_code()) {
            self.last_exit = Some(rc);
            let _ = self.stop();
        }
    }
    pub(crate) fn tun_active(&self) -> bool {
        self.live.as_ref().is_some_and(|run| run.tun_active && run.child.exit_code().is_none())
    }
    pub(crate) fn state(&self) -> CoreState {
        CoreState {
            pid: self.live.as_ref().map(|r| r.child.pid),
            last_exit: self.last_exit,
        }
    }
    pub(crate) fn prepare(&mut self, op: CoreRequest) -> Result<Prepared, String> {
        self.refresh();
        // Until the OS confirms the old process, neither reusing it for START
        // nor accepting a different configuration is safe. STATE keeps its PID.
        if self.retirement.pending && !matches!(op, CoreRequest::Stop | CoreRequest::State) {
            return Ok(Prepared::Immediate(Response::CoreStopUnconfirmed { message: "managed core stop is unconfirmed".into() }));
        }
        let work = match op {
            CoreRequest::BeginDelay {
                proxy,
                url,
                timeout_ms,
            } => {
                let run = self.live.as_mut().ok_or("managed core is not running")?;
                run.delays
                    .retain(|_, job| job.started.elapsed() < Duration::from_secs(60));
                if run.delays.len() >= 64 {
                    return Err("too many concurrent delay probes; retry shortly".into());
                }
                self.next_ticket += 1;
                let ticket = self.next_ticket;
                let work = Work::Query(
                    run.endpoint.clone(),
                    CoreRequest::Delay {
                        proxy,
                        url,
                        timeout_ms,
                    },
                );
                let (reply, result) = tokio::sync::oneshot::channel();
                let task = tokio::spawn(async move {
                    let _ = reply.send(work.execute().await);
                });
                run.delays.insert(
                    ticket,
                    DelayJob {
                        started: std::time::Instant::now(),
                        task,
                        result,
                    },
                );
                return Ok(Prepared::Immediate(Response::CoreData(json!(ticket))));
            }
            CoreRequest::PollDelay { ticket } => {
                use tokio::sync::oneshot::error::TryRecvError;
                let run = self.live.as_mut().ok_or("managed core is not running")?;
                let job = run.delays.get_mut(&ticket).ok_or("delay probe ticket expired")?;
                let result = match job.result.try_recv() {
                    Ok(result) => result,
                    Err(TryRecvError::Empty) => {
                        return Ok(Prepared::Immediate(Response::CoreData(Value::Null)))
                    }
                    Err(TryRecvError::Closed) => Err(ControllerError::Other("delay probe task aborted".into())),
                };
                run.delays.remove(&ticket);
                return Ok(Prepared::Immediate(match result {
                    Ok(v) => Response::CoreData(v),
                    Err(e) => e.into_response(),
                }));
            }
            CoreRequest::State => {
                return Ok(Prepared::Immediate(Response::CoreState(self.state())))
            }
            CoreRequest::Stop => {
                return Ok(Prepared::Immediate(match self.stop() {
                    Ok(()) => Response::CoreState(self.state()),
                    Err(message) => Response::CoreStopUnconfirmed { message },
                }));
            }
            CoreRequest::Start { controller_port } => self.start(controller_port)?,
            CoreRequest::Logs { after } => {
                return Ok(Prepared::Immediate(Response::CoreData(
                    self.tail
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .after(after),
                )))
            }
            op => {
                let r = self.live.as_ref().ok_or("managed core is not running")?;
                match op {
                    CoreRequest::ApplyConfig { config: value } => {
                        let enable_tun = value["tun"]["enable"].as_bool() == Some(true);
                        let bytes = config::render(value, r.endpoint.port, &r.endpoint.secret)?;
                        if enable_tun && !r.tun_active {
                            netroute::check_default_routes(false)?;
                        }
                        write_file(&r.dir.join("pending.json"), &bytes)?;
                        Work::Reload(
                            r.endpoint.clone(),
                            String::from_utf8(bytes).expect("JSON is UTF-8"),
                            enable_tun,
                        )
                    }
                    op => Work::Query(r.endpoint.clone(), op),
                }
            }
        };
        Ok(Prepared::Network(work))
    }
    pub(crate) fn finish(
        &mut self,
        work: Work,
        result: Result<Value, ControllerError>,
    ) -> Response {
        self.refresh();
        if self.retirement.pending {
            return Response::CoreStopUnconfirmed { message: "managed core stop is unconfirmed".into() };
        }
        let Some(live) = self
            .live
            .as_mut()
            .filter(|r| Arc::ptr_eq(&r.endpoint._process, &work.endpoint()._process))
        else {
            return Response::Error("managed core stopped".into());
        };
        if matches!(work, Work::Query(..)) {
            return match result {
                Ok(v) => Response::CoreData(v),
                Err(e) => e.into_response(),
            };
        }
        let applied: Result<(), ControllerError> = result.and_then(|_| {
            if let Work::Reload(_, _, enable_tun) = work {
                fs::rename(live.dir.join("pending.json"), live.dir.join("config.yaml"))
                    .map_err(|e| ControllerError::Other(e.to_string()))?;
                live.tun_active = enable_tun;
            }
            Ok(())
        });
        // 重载失败或回复丢失时无法确认内核的实际配置。保留上次提交文件并停止该内核。
        if let Err(error) = applied {
            return match self.stop() {
                Ok(()) => error.into_response(),
                Err(stop) => Response::CoreStopUnconfirmed { message: stop },
            };
        }
        Response::CoreState(self.state())
    }
}
impl Drop for CoreHost {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
