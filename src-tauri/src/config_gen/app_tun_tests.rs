use super::*;
use crate::model::health::evaluate;

#[cfg(windows)]
const CLIENT_PATH: &str = r"C:\Apps\client.exe";
#[cfg(not(windows))]
const CLIENT_PATH: &str = "/opt/apps/client";
#[cfg(windows)]
const CLIENT_NAME: &str = "client.exe";
#[cfg(not(windows))]
const CLIENT_NAME: &str = "client";

fn fixture(path: &str, name: &str, ports: [u16; 2]) -> Model {
    let mut m = Model::default();
    for (id, process, port) in [
        ("name", ProcessEntry::name(name), ports[0]),
        ("path", ProcessEntry::path(path), ports[1]),
    ] {
        let manual_id = ManualNodeId(id.into());
        m.manual_nodes.push(ManualNode {
            id: manual_id.clone(),
            name: id.into(),
            groups: vec![],
            kind: ManualNodeKind::Proxy {
                raw: serde_json::json!({
                    "name":id, "type":"http","server":"127.0.0.1","port":port,
                    "interface-name":"untrusted-nic", "dialer-proxy":"untrusted-hop"
                }),
            },
        });
        m.process_routing.rules.push(ProcessRule {
            id: ProcessRuleId(id.into()),
            name: id.into(),
            processes: vec![process],
            target: Some(RuleTarget::Node(NodeRef::Manual { manual_id })),
            user_enabled: true,
            ..Default::default()
        });
    }
    m
}

fn managed(m: &Model, nics: &[NetInterface]) -> Generated {
    let health = evaluate(m, nics);
    generate_for_capture(
        &GenInput {
            model: m,
            nics,
            health: &health,
            secret: "test",
            fetch_listeners: &[],
        },
        TunMode::effective(m, None, true),
    )
}

#[test]
fn automatic_tun_tracks_enabled_rules_and_resolved_interfaces() {
    let mut m = fixture(CLIENT_PATH, CLIENT_NAME, [10001, 10002]);
    let nic = NetInterface {
        guid: InterfaceGuid("selected".into()),
        friendly_name: "Wi-Fi".into(),
        description: String::new(),
        is_up: true,
        ipv4: vec!["192.168.1.51".parse().unwrap()],
        ipv6: vec![],
        mihomo_name: "Wi-Fi".into(),
    };
    m.process_routing.rules[0].interface = Some(nic.guid.clone());
    assert!(m.listeners.is_empty());
    let gen = managed(&m, std::slice::from_ref(&nic));
    assert_eq!(gen.plan.tun_mode, TunMode::Auto);
    let (routes, leaves) = gen.route_names.logs();
    assert_eq!(leaves.get("__app_name").map(String::as_str), Some("name"));
    assert!(!routes.contains_key("__routa_tun__"), "auto mode emits no manual TUN wrapper");
    let exit = ExitId("user-exit".into());
    assert_eq!(TunMode::effective(&m, Some(&exit), false), TunMode::Off);
    assert_eq!(TunMode::effective(&m, Some(&exit), true), TunMode::User(exit));
    let config: Value = serde_yaml_ng::from_str(&gen.yaml).unwrap();
    let json_cfg: serde_json::Value = serde_yaml_ng::from_str(&gen.yaml).unwrap();
    assert!(
        routa_procsvc_proto::managed_config::render(json_cfg, 9090, "test").is_ok(),
        "generated TUN config must pass managed_config::render"
    );
    assert!(config["listeners"].as_sequence().unwrap().is_empty());
    let rules = config["rules"].as_sequence().unwrap();
    let lan = routa_procsvc_proto::APP_ROUTING_LAN_CIDRS.len();
    assert!(rules[..lan]
        .iter()
        .all(|r| r.as_str().unwrap().ends_with(",DIRECT,no-resolve")));
    assert_eq!(
        rules[lan..],
        [
            s(&format!("PROCESS-PATH,{CLIENT_PATH},__app_path")),
            s(&format!("PROCESS-NAME,{CLIENT_NAME},__app_name")),
            s("MATCH,DIRECT")
        ]
    );
    let proxy = config["proxies"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "__app_name")
        .unwrap();
    assert_eq!(proxy["interface-name"], "Wi-Fi");
    assert!(proxy.get("dialer-proxy").is_none());

    m.manual_nodes.pop();
    let unavailable = managed(&m, &[]);
    assert!(unavailable
        .plan
        .tun_rules
        .values()
        .all(|r| r.target == "REJECT"));
    let config: Value = serde_yaml_ng::from_str(&unavailable.yaml).unwrap();
    for alias in ["__app_path", "__app_name"] {
        assert_eq!(unavailable.route_names.get(alias), Some(&RouteName::Terminal("REJECT".into())));
        let g = config["proxy-groups"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|g| g["name"] == alias)
            .unwrap();
        assert_eq!(g["proxies"], Value::Sequence(vec![s("REJECT")]));
    }
    for r in &mut m.process_routing.rules {
        r.user_enabled = false;
    }
    let disabled = managed(&m, &[]);
    let config: Value = serde_yaml_ng::from_str(&disabled.yaml).unwrap();
    assert!(config.get("tun").is_none());
    assert!(disabled.plan.tun_rules.is_empty());
    assert!(disabled.route_names.get("__app_name").is_none());
}

#[test]
fn shared_tailscale_instance_never_ignores_the_rules_selected_interface() {
    let mut model = fixture(CLIENT_PATH, CLIENT_NAME, [10001, 10002]);
    let nic = NetInterface {
        guid: InterfaceGuid("selected".into()), friendly_name: "Wi-Fi".into(),
        description: String::new(), is_up: true, ipv4: vec!["192.168.1.51".parse().unwrap()],
        ipv6: vec![], mihomo_name: "Wi-Fi".into(),
    };
    model.manual_nodes[0].kind = ManualNodeKind::Tailscale(TailscaleOpts {
        interface: Some(nic.guid.clone()), ..TailscaleOpts::defaults_for("shared")
    });
    let target = |model: &Model, nics: &[NetInterface]| {
        managed(model, nics).plan.tun_rules[&ProcessRuleId("name".into())].target.clone()
    };
    model.process_routing.rules[0].interface = Some(InterfaceGuid("other".into()));
    assert_eq!(target(&model, std::slice::from_ref(&nic)), "REJECT");
    model.process_routing.rules[0].interface = Some(nic.guid.clone());
    assert_eq!(target(&model, std::slice::from_ref(&nic)), "__app_name");
    assert_eq!(target(&model, &[]), "REJECT");
    model.process_routing.rules[0].interface = None;
    assert_eq!(target(&model, &[nic]), "__app_name");
}

#[test]
fn both_tun_dns_modes_generate_distinct_resolvers() {
    let mut model = fixture(CLIENT_PATH, CLIENT_NAME, [10001, 10002]);
    for mode in [DnsMode::FakeIp, DnsMode::System] {
        model.settings.dns_mode = mode;
        let yaml = managed(&model, &[]).yaml;
        let root: Value = serde_yaml_ng::from_str(&yaml).unwrap();
        let dns = &root["dns"];
        if mode == DnsMode::System {
            assert_eq!(dns["enhanced-mode"], "redir-host");
            assert_eq!(dns["nameserver"].as_sequence().unwrap(), &[s("system")]);
            assert!(dns.get("fake-ip-filter").is_none());
        } else {
            assert_eq!(dns["enhanced-mode"], "fake-ip");
            let filter = dns["fake-ip-filter"].as_sequence().unwrap();
            assert!(filter.contains(&s("DOMAIN-SUFFIX,msftncsi.com,real-ip")));
            assert!(filter.contains(&s("DOMAIN,time.windows.com,real-ip")));
            assert_eq!(filter.last(), Some(&s("MATCH,fake-ip")));
            // Must not rely only on resolvers that are unreachable in some regions.
            let ns = dns["nameserver"].as_sequence().unwrap();
            assert!(ns.contains(&s("https://223.5.5.5/dns-query")), "{ns:?}");
            assert!(ns.contains(&s("https://1.1.1.1/dns-query")), "{ns:?}");
        }
        #[cfg(windows)]
        {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("test.yaml");
            std::fs::write(&config, yaml).unwrap();
            let core = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("binaries/mihomo-x86_64-pc-windows-msvc.exe");
            let result = std::process::Command::new(core).arg("-t").arg("-d").arg(dir.path())
                .arg("-f").arg(config).output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
        }
    }
}

#[test]
fn direct_target_and_offline_interface_keep_their_routing() {
    let mut model = fixture(CLIENT_PATH, CLIENT_NAME, [10001, 10002]);
    model.process_routing.rules[0].target = Some(RuleTarget::Direct);
    let config = |m: &Model| serde_yaml_ng::from_str::<Value>(&managed(m, &[]).yaml).unwrap();
    let v = config(&model);
    assert!(v["proxy-groups"].as_sequence().unwrap().iter()
        .any(|p| p["name"] == "__app_name" && p["proxies"][0] == "DIRECT"));
    let rule = &mut model.process_routing.rules[0];
    rule.interface = Some(InterfaceGuid("chosen".into()));
    rule.interface_name = Some("offline-nic".into());
    let v = config(&model);
    let direct = v["proxies"].as_sequence().unwrap().iter().find(|p| p["name"] == "__app_name").unwrap();
    assert_eq!(direct["type"], "direct");
    assert_eq!(direct["interface-name"], "offline-nic");
    model.process_routing.rules[0].on_fault = FaultPolicy::Block;
    assert!(crate::model::validate(&model).is_err());
}

/// Exercise the generated direct outbound with a loopback-only listener and origin.
#[cfg(windows)]
#[tokio::test]
async fn bundled_core_forwards_through_the_generated_direct_target() {
    use std::{net::TcpListener, process::{Child, Command, Stdio}, time::Duration};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = origin.local_addr().unwrap();
    let inbound = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = inbound.local_addr().unwrap().port();
    let mut model = fixture(r"C:\Apps\client.exe", "client.exe", [10001, 10002]);
    model.process_routing.rules[0].target = Some(RuleTarget::Direct);
    let mut config: Value = serde_yaml_ng::from_str(&managed(&model, &[]).yaml).unwrap();
    for key in ["tun", "dns", "external-controller", "secret"] {
        config.as_mapping_mut().unwrap().remove(key);
    }
    config["listeners"] = serde_yaml_ng::to_value([serde_json::json!({
        "name":"test", "type":"http", "listen":"127.0.0.1", "port":port, "proxy":"__app_name"
    })]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    std::fs::write(&path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("binaries/mihomo-x86_64-pc-windows-msvc.exe");
    struct Core(Child);
    impl Drop for Core {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    drop(inbound);
    let _core = Core(Command::new(bin).arg("-d").arg(dir.path()).arg("-f").arg(path)
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let serve = async {
        let (mut socket, _) = origin.accept().await.unwrap();
        let mut buf = [0; 4096];
        assert!(socket.read(&mut buf).await.unwrap() > 0);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\ndirect-ok").await.unwrap();
    };
    let request = async {
        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).unwrap())
            .build().unwrap();
        while tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let result = client.get(format!("http://{address}/")).send().await.unwrap();
        assert_eq!(result.text().await.unwrap(), "direct-ok");
    };
    tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(serve, request); })
        .await.expect("loopback request through the direct target timed out");
}

#[cfg(windows)]
mod live {
    use super::*;
    use crate::core::api::{HttpMihomoApi, MihomoApi};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(2);
    struct TestCore(Child);
    impl Drop for TestCore {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    const IPV4: &str = "192.0.2.93:18080";
    const IPV6: &str = "[2001:db8::93]:18080";
    fn probe(address: &str) -> std::io::Result<u8> {
        let mut stream = TcpStream::connect_timeout(&address.parse().unwrap(), WAIT)?;
        stream.set_read_timeout(Some(WAIT))?;
        stream.write_all(b"?")?;
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        Ok(byte[0])
    }

    fn serve(listener: TcpListener, marker: u8, stop: &AtomicBool) {
        listener.set_nonblocking(true).unwrap();
        while !stop.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(WAIT)).unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            if stream.read_line(&mut line).unwrap_or(0) == 0
                || ![IPV4, IPV6]
                    .iter()
                    .any(|address| line.starts_with(&format!("CONNECT {address} ")))
            {
                continue;
            }
            loop {
                line.clear();
                if stream.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if line == "\r\n" {
                    let _ = stream
                        .get_mut()
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
                    stream.get_ref().set_read_timeout(Some(Duration::from_secs(30))).unwrap();
                    let mut byte = [0];
                    while stream.read_exact(&mut byte).is_ok() {
                        if stream.get_mut().write_all(&[marker]).is_err() {
                            break;
                        }
                    }
                    break;
                }
            }
        }
    }

    // Limit the generated TUN to a documentation address and keep machine DNS untouched.
    fn write_fixture(m: &Model, path: &std::path::Path, user_exit: Option<&ExitId>) {
        let health = evaluate(m, &[]);
        let generated = generate_for_capture(
            &GenInput { model: m, nics: &[], health: &health, secret: "test", fetch_listeners: &[] },
            TunMode::effective(m, user_exit, true),
        );
        let mut config: Value = serde_yaml_ng::from_str(&generated.yaml).unwrap();
        config["tun"]["route-address"] =
            Value::Sequence(vec![s("192.0.2.93/32"), s("2001:db8::93/128")]);
        config["tun"]["dns-mode"] = s("disabled");
        config["tun"].as_mapping_mut().unwrap().remove("dns-hijack");
        std::fs::write(path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    }

    #[test]
    #[ignore = "requires admin, ROUTA_TEST_MIHOMO, unused RoutaTun, 192.0.2.93/32 and 2001:db8::93/128 routes"]
    fn generated_app_rules_route_real_connections_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let exe = std::env::current_exe().unwrap();
        let name = TcpListener::bind("127.0.0.1:0").unwrap();
        let exact = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut m = fixture(
            exe.to_str().unwrap(),
            exe.file_name().unwrap().to_str().unwrap(),
            [
                name.local_addr().unwrap().port(),
                exact.local_addr().unwrap().port(),
            ],
        );
        let sub = Subscription {
            nodes: vec![Node {
                name: "stage4-node".into(), proxy_type: "http".into(), server: "127.0.0.1".into(),
                raw: serde_json::json!({"name":"stage4-node", "type":"http", "server":"127.0.0.1",
                    "port":name.local_addr().unwrap().port()}),
            }],
            ..Default::default()
        };
        m.process_routing.rules[0].target = Some(RuleTarget::Node(NodeRef::Subscription {
            subscription_id: sub.id.clone(), name: "stage4-node".into(),
        }));
        m.subscriptions.push(sub);
        m.settings.controller_port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        m.process_routing.rules[0].on_fault = FaultPolicy::Block;
        let user_exit = Exit {
            name: "user-default".into(),
            kind: ExitKind::Node { node: NodeRef::Manual { manual_id: ManualNodeId("path".into()) } },
            ..Default::default()
        };
        let exit_id = user_exit.id.clone();
        m.exits.push(user_exit);
        write_fixture(&m, &path, None);
        let api = HttpMihomoApi::new(m.settings.controller_port, "test".into());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| serve(name, b'N', &stop));
            scope.spawn(|| serve(exact, b'P', &stop));
            struct Stop<'a>(&'a AtomicBool);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let _stop = Stop(&stop);
            let mut core = TestCore(
                Command::new(std::env::var_os("ROUTA_TEST_MIHOMO").unwrap())
                    .arg("-d")
                    .arg(dir.path())
                    .spawn()
                    .unwrap(),
            );
            let until = Instant::now() + Duration::from_secs(15);
            while probe(IPV4).ok() != Some(b'P') {
                assert!(
                    core.0.try_wait().unwrap().is_none() && Instant::now() < until,
                    "未命中路径出口"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            assert_eq!(probe(IPV6).unwrap(), b'P');
            m.process_routing.rules[1].user_enabled = false;
            write_fixture(&m, &path, None);
            rt.block_on(api.reload(&path)).unwrap();
            for target in [IPV4, IPV6] {
                assert_eq!(
                    probe(target).unwrap(),
                    b'N',
                    "禁用路径规则后应命中进程名出口"
                );
            }
            let rules = m.process_routing.rules.clone();
            let nodes = std::mem::take(&mut m.subscriptions[0].nodes);
            write_fixture(&m, &path, None);
            rt.block_on(api.reload(&path)).unwrap();
            for target in [IPV4, IPV6] {
                assert!(probe(target).is_err(), "缺失节点仍然转发流量");
            }
            m.subscriptions[0].nodes = nodes;
            write_fixture(&m, &path, None);
            rt.block_on(api.reload(&path)).unwrap();
            for target in [IPV4, IPV6] {
                assert_eq!(probe(target).unwrap(), b'N', "节点恢复后规则应自动生效");
            }
            assert_eq!(m.process_routing.rules, rules);
            // Hold a real app connection while switching the default route. A second
            // connection, now unmatched, must go to the user-selected P exit.
            let mut held = TcpStream::connect_timeout(&IPV4.parse().unwrap(), WAIT).unwrap();
            held.set_read_timeout(Some(WAIT)).unwrap();
            let exchange = |s: &mut TcpStream| {
                s.write_all(b"?").unwrap();
                let mut marker = [0];
                s.read_exact(&mut marker).unwrap();
                assert_eq!(marker, [b'N']);
            };
            exchange(&mut held);
            let connections = rt.block_on(api.connections()).unwrap();
            let learned = crate::procroute::tun::learn_from_connections(&m, &connections.connections);
            assert!(learned.iter().any(|p| p.path.eq_ignore_ascii_case(exe.to_str().unwrap())),
                "expected this test executable in the live name-rule connection: {learned:?}");
            m.process_routing.rules[0].processes = vec![ProcessEntry::name("unused-stage4.exe")];
            write_fixture(&m, &path, Some(&exit_id));
            rt.block_on(api.reload(&path)).unwrap();
            exchange(&mut held);
            assert_eq!(probe(IPV4).unwrap(), b'P');
            m.process_routing.rules = rules;
            write_fixture(&m, &path, None);
            rt.block_on(api.reload(&path)).unwrap();
            exchange(&mut held);
            drop(held);
            assert_eq!(probe(IPV4).unwrap(), b'N');
        });
    }
}

#[test]
fn app_chain_keeps_nic_and_order_without_rerouting_other_udp() {
    let mut m = fixture(CLIENT_PATH, CLIENT_NAME, [10001, 10002]);
    let chain_id = ManualNodeId("chain".into());
    m.manual_nodes.push(ManualNode {
        id: chain_id.clone(), name: "ordered".into(), groups: vec![],
        kind: ManualNodeKind::Chain(ProxyChain { hops: ["name", "path"].map(|id|
            NodeRef::Manual { manual_id: ManualNodeId(id.into()) }
        ).to_vec() }),
    });
    // Path match outranks the name match; only the name match takes the chain.
    m.process_routing.rules[0].target = Some(RuleTarget::Node(NodeRef::Manual { manual_id: chain_id }));
    m.process_routing.rules[0].interface = Some(InterfaceGuid("nic".into()));
    let nic = NetInterface {
        guid: InterfaceGuid("nic".into()), friendly_name: "Ethernet".into(),
        description: String::new(), is_up: true, ipv4: vec!["192.168.1.51".parse().unwrap()],
        ipv6: vec![], mihomo_name: "Ethernet".into(),
    };
    let yaml = |m: &Model| -> Value { serde_yaml_ng::from_str(&managed(m, std::slice::from_ref(&nic)).yaml).unwrap() };
    let labelled = managed(&m, std::slice::from_ref(&nic));
    assert_eq!(labelled.route_names.get("__app_name"), Some(&RouteName::Node {
        name: "path".into(), path: Some("ordered · name → path".into()),
    }));
    let y = yaml(&m);
    let proxy = |name: &str| y["proxies"].as_sequence().unwrap().iter().find(|p| p["name"] == name).unwrap();
    let target = proxy("__app_name");
    let first = proxy(target["dialer-proxy"].as_str().unwrap());
    assert_eq!(first["port"], 10001);
    assert_eq!(first["interface-name"], "Ethernet");
    assert_eq!(target["port"], 10002);
    assert!(target.get("interface-name").is_none());
    assert_eq!(y["sub-rules"]["__app_chain_udp"], Value::Sequence(vec![
        s(&format!("PROCESS-PATH,{CLIENT_PATH},__app_path")),s(&format!("PROCESS-NAME,{CLIENT_NAME},REJECT"))
    ]));
    assert!(routa_procsvc_proto::managed_config::render(serde_json::to_value(&y).unwrap(),9090,"test").is_ok());
    m.manual_nodes.remove(1);
    let labelled = managed(&m, std::slice::from_ref(&nic));
    assert_eq!(labelled.route_names.get("__app_name"), Some(&RouteName::Terminal("REJECT".into())));
    let y = yaml(&m);
    let group = y["proxy-groups"].as_sequence().unwrap().iter().find(|g| g["name"] == "__app_name").unwrap();
    assert_eq!(group["proxies"][0], "REJECT");
    assert!(y["proxies"].as_sequence().unwrap().iter().all(|p| p["name"] != "__app_name"));
}
