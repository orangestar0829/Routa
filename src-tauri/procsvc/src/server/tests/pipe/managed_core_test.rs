use super::*;

#[tokio::test]
#[ignore = "requires bundled mihomo.exe via ROUTA_TEST_MIHOMO"]
async fn managed_core_over_real_pipe() {
    use routa_procsvc_proto::{CoreRequest as Op, CoreState};
    use serde_json::{json, Value};
    let sid = current_user_sid();
    let system = sid == "S-1-5-18";
    if std::env::var_os("ROUTA_TEST_REQUIRE_SYSTEM").is_some() {
        assert!(system, "LocalSystem required");
    }
    let dir = tempfile::tempdir().unwrap();
    let bundled = std::env::var_os("ROUTA_TEST_MIHOMO").expect("ROUTA_TEST_MIHOMO");
    // SYSTEM 测试由受保护的暂存目录启动，二进制及源摘要由启动器提前验证。
    std::fs::copy(bundled, dir.path().join("mihomo.exe")).unwrap();
    let (rec, _) = rig(&[]);
    let mut srv = Server::boot(rec, dir.path().join(persist::STATE_FILE), sid, true);
    srv.core = crate::core_host::CoreHost::isolated(dir.path().into(), dir.path(), system);
    let config = if system {
        dir.path().join("Routa/core")
    } else {
        dir.path().into()
    }
    .join("config.yaml");
    let server = Arc::new(Mutex::new(srv));
    let stop_fixture = server.clone();
    let name = unique_pipe_name();
    let client = async {
        let mut c = open(&name).await;
        assert_eq!(
            call(&mut c, Request::Hello { version: 7 }).await,
            Response::Hello {
                version: PROTO_VERSION,
                accepted: false
            }
        );
        hello(&mut c).await;
        let core = Request::Core;
        assert!(matches!(
            call(&mut c, core(Op::State)).await,
            Response::Error(_)
        ));
        assert_eq!(
            call(
                &mut c,
                Request::Attach {
                    routa_pid: std::process::id()
                }
            )
            .await,
            Response::Ok
        );
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let start = || {
            core(Op::Start {
                controller_port: port,
            })
        };
        let running = call(&mut c, start()).await;
        let Response::CoreState(CoreState { pid: Some(pid), .. }) = &running else {
            panic!("start: {running:?}")
        };
        let process = Process::open(*pid).unwrap();
        assert!(
            matches!(call(&mut c,core(Op::Version)).await,Response::CoreData(v) if v.is_string())
        );
        let mut unauth = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        unauth
            .write_all(b"GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        unauth.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 401"));
        let good = json!({"mode":"rule","secret":"client-value","external-controller":"0.0.0.0:9090",
            "proxy-groups":[{"name":"choice","type":"select","proxies":["DIRECT","REJECT"]}],
            "rules":["MATCH,choice"]});
        assert_eq!(
            call(
                &mut c,
                core(Op::ApplyConfig {
                    config: good.clone()
                })
            )
            .await,
            running
        );
        let committed = std::fs::read(&config).unwrap();
        let doc: Value = serde_json::from_slice(&committed).unwrap();
        assert!(doc["secret"]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s != "client-value"));
        assert_eq!(doc["external-controller"], format!("127.0.0.1:{port}"));
        let mut bad = good;
        bad["external-ui"] = json!("unsupported");
        assert!(matches!(
            call(&mut c, core(Op::ApplyConfig { config: bad })).await,
            Response::Error(_)
        ));
        assert!(committed == std::fs::read(&config).unwrap());
        assert_eq!(
            call(
                &mut c,
                core(Op::Select {
                    group: "choice".into(),
                    member: "REJECT".into()
                })
            )
            .await,
            Response::CoreData(Value::Null)
        );
        assert_eq!(
            call(
                &mut c,
                core(Op::Selected {
                    group: "choice".into()
                })
            )
            .await,
            Response::CoreData(json!("REJECT"))
        );
        assert!(
            matches!(call(&mut c,core(Op::Traffic)).await,Response::CoreData(v) if v["up"].is_number())
        );
        assert!(
            matches!(call(&mut c,core(Op::Connections)).await,Response::CoreData(v) if v["uploadTotal"].is_number())
        );
        assert!(
            matches!(call(&mut c,core(Op::Logs{after:0})).await,Response::CoreData(v) if v["cursor"].as_u64().unwrap()>0 && !v.to_string().contains(doc["secret"].as_str().unwrap()))
        );
        // A request to stop is not proof; keep the same running instance
        // and forbid reuse/reconfiguration when Windows cannot confirm exit.
        lock(&stop_fixture).core.test_timeout_next_stop = true;
        assert!(matches!(call(&mut c, core(Op::Stop)).await, Response::CoreStopUnconfirmed { .. }));
        assert!(!process.exited());
        assert_eq!(call(&mut c, core(Op::State)).await, running);
        assert!(matches!(call(&mut c, start()).await, Response::CoreStopUnconfirmed { .. }));
        assert!(matches!(call(&mut c, core(Op::ApplyConfig { config: json!({}) })).await, Response::CoreStopUnconfirmed { .. }));
        assert!(matches!(
            call(&mut c, core(Op::Stop)).await,
            Response::CoreState(CoreState { pid: None, .. })
        ));
        assert!(process.exited());
        let Response::CoreState(CoreState { pid: Some(pid), .. }) = call(&mut c, start()).await
        else {
            panic!("restart failed")
        };
        let next: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        assert!(next["secret"] != doc["secret"]);
        // 单独终止刚由本测试启动的内核，服务仍可报告退出码并再次启动。
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_TERMINATE,
        };
        let exited = Process::open(pid).unwrap();
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        assert!(!handle.is_null());
        let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
        assert_ne!(unsafe { TerminateProcess(owned.as_raw_handle(), 37) }, 0);
        eventually("forced exit", || exited.exited()).await;
        assert_eq!(
            call(&mut c, core(Op::State)).await,
            Response::CoreState(CoreState {
                pid: None,
                last_exit: Some(37)
            })
        );
        let Response::CoreState(CoreState { pid: Some(pid), .. }) = call(&mut c, start()).await
        else {
            panic!("restart after crash failed")
        };
        let restarted = Process::open(pid).unwrap();
        drop(c);
        eventually("disconnect terminates managed child", || restarted.exited()).await;
    };
    tokio::select! {
        r=run_pipe(server,&name)=>panic!("server exited: {r:?}"),
        ()=client=>{}
    }
}

#[tokio::test]
#[ignore = "paired with runtime::tests::desktop_service_lifecycle"]
async fn desktop_service_fixture() {
    let system = current_user_sid() == "S-1-5-18";
    let (dir, bundled, owner, name, control) = if system {
        // SYSTEM only opens the trusted staging directory containing this test exe.
        let exe = std::env::current_exe().unwrap();
        let stage = exe.parent().unwrap();
        let sid = std::env::var("ROUTA_TEST_DESKTOP_SID").unwrap();
        assert!(crate::install::valid_owner_sid(&sid));
        let suffix = std::env::var("ROUTA_TEST_PIPE_SUFFIX").unwrap();
        assert!(suffix.len() == 32 && suffix.bytes().all(|c| c.is_ascii_hexdigit()));
        (
            tempfile::tempdir_in(stage).unwrap(),
            stage.join("mihomo.exe"),
            sid,
            format!(r"\\.\pipe\RoutaProcSvc-test-{suffix}"),
            None,
        )
    } else {
        assert!(
            !crate::install::is_elevated(),
            "use an ordinary account or isolated LocalSystem staging"
        );
        let control = std::path::PathBuf::from(std::env::var_os("ROUTA_TEST_DESKTOP_DIR").unwrap());
        let bundled = std::path::PathBuf::from(std::env::var_os("ROUTA_TEST_MIHOMO").unwrap());
        (
            tempfile::tempdir().unwrap(),
            bundled,
            current_user_sid(),
            unique_pipe_name(),
            Some(control),
        )
    };
    std::fs::copy(bundled, dir.path().join("mihomo.exe")).unwrap();
    let (rec, _) = rig(&[]);
    let mut srv = Server::boot(rec, dir.path().join(persist::STATE_FILE), owner, true);
    srv.core = crate::core_host::CoreHost::isolated(dir.path().into(), dir.path(), system);
    let server = Arc::new(Mutex::new(srv));
    let ready = async {
        if let Some(control) = &control {
            std::fs::write(control.join("pipe.tmp"), &name).unwrap();
            std::fs::rename(control.join("pipe.tmp"), control.join("pipe")).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(85), async {
            loop {
                // The desktop sends its final rule set on its second session.
                {
                    let srv = lock(&server);
                    if srv.last.is_some() && srv.routa.is_none() {
                        break;
                    }
                }
                if control
                    .as_ref()
                    .is_some_and(|dir| dir.join("done").is_file())
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert!(lock(&server).core.state().pid.is_none());
    };
    tokio::select! {biased;
        r=run_pipe(server.clone(),&name)=>panic!("server exited: {r:?}"),
        ()=ready=>{}
    }
}
