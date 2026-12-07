//! Routa 与进程分流服务（RoutaProcSvc）之间命名管道协议：消息类型与分帧。

pub mod managed_config;
pub mod dns_endpoints;
#[cfg(windows)]
pub mod netroute;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

// v14 recognizes the TCP-only listener and bounded UDP rules used for proxy chains.
pub const PROTO_VERSION: u32 = 16;
pub const PIPE_NAME: &str = r"\\.\pipe\RoutaProcSvc";
pub const SERVICE_NAME: &str = "RoutaProcSvc";
/// 应用分流中允许绕过 TUN 的局域网、链路本地、组播和有限广播目的地址。
pub const APP_ROUTING_LAN_CIDRS: &[&str] = &[
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "224.0.0.0/4",
    "255.255.255.255/32",
    "fc00::/7",
    "fe80::/10",
    "ff00::/8",
];
/// Keep the existing v8 error representation for clients and helpers upgraded separately.
pub fn controller_http_error(status: u16) -> String {
    format!("内核拒绝请求（HTTP {status}）")
}

pub fn controller_http_status(error: &str) -> Option<u16> {
    let code = error.strip_prefix("内核拒绝请求（HTTP ")?.strip_suffix('）')?.parse().ok()?;
    (100..=599).contains(&code).then_some(code)
}

/// 单帧 JSON 正文的最大字节数。
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum FaultPolicy {
    Direct,
    Block,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ProxyKind {
    Socks5,
    Http,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ProxyTarget {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Proxy(ProxyTarget),
    Direct,
    Block,
    /// 转发由托管 TUN 接管，WFP 只在 TUN 接口上放行受保护应用。
    Tun,
}

/// 规则里 `exe_path` 的含义。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum ProcessKind {
    Name,
    Path,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RuleSpec {
    pub id: String,
    /// `kind=Name` 时是进程名（`a.exe`），WFP 守护 guard_paths 中的完整路径；
    /// `kind=Path` 时是完整路径（`X:\…\a.exe`）。
    pub exe_path: String,
    pub kind: ProcessKind,
    /// `kind=Name` 时是已知位置（仅用于 WFP 守护）；`kind=Path` 时必须为空。
    #[serde(default)]
    pub guard_paths: Vec<String>,
    pub action: Action,
    /// 管所有 Routa / 组件不可用的场景。
    pub on_fault: FaultPolicy,
    pub reset_on_change: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DesiredState {
    pub rules: Vec<RuleSpec>,
    pub routa_pid: u32,
}

/// 服务自己学到的某条规则的程序位置。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LearnedPath {
    /// 对应 `RuleSpec.id`。
    pub rule_id: String,
    pub path: String,
}

/// 仅暴露桌面端使用的内核操作。路径、controller URL 和凭据均由服务决定。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum CoreRequest {
    Start {
        controller_port: u16,
    },
    ApplyConfig {
        config: serde_json::Value,
    },
    Stop,
    State,
    Version,
    Connections,
    CloseConnection {
        id: String,
    },
    CloseAllConnections,
    Delay {
        proxy: String,
        url: String,
        timeout_ms: u32,
    },
    /// Return a ticket so connection tests never hold the management pipe.
    BeginDelay {
        proxy: String,
        url: String,
        timeout_ms: u32,
    },
    PollDelay {
        ticket: u64,
    },
    Select {
        group: String,
        member: String,
    },
    Selected {
        group: String,
    },
    Traffic,
    Logs {
        after: u64,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CoreState {
    pub pid: Option<u32>,
    pub last_exit: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Request {
    Hello {
        version: u32,
    },
    /// 登记管理进程，不应用配置或重试失败操作。
    Attach {
        routa_pid: u32,
    },
    Apply(DesiredState),
    /// 用户主动重试，包括上次未成功断开的连接。
    RetryApply(DesiredState),
    Goodbye,
    GetStatus,
    Core(CoreRequest),
    CleanupFilters,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Response {
    Hello {
        version: u32,
        accepted: bool,
    },
    /// 请求已完整执行。
    Ok,
    /// 请求已执行（例如状态已落地），但部分规则或操作出现非致命错误（中文，可直接展示）。
    Applied {
        errors: Vec<String>,
    },
    Status(SvcStatus),
    CoreState(CoreState),
    CoreData(serde_json::Value),
    /// 请求失败。托管内核在重载结果无法确认时会停止。
    Error(String),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Flow {
    pub pid: u32,
    pub rule_id: Option<String>,
    pub exe_path: Option<String>,
    pub host: String,
    pub port: u16,
    pub udp: bool,
    pub age_ms: Option<u32>,
    pub sent: u64,
    pub received: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SvcStatus {
    /// A newly active hosted TUN needs the current desktop rules before WFP can permit it.
    #[serde(default)]
    pub needs_guard_sync: bool,
    #[serde(default)]
    pub core: CoreState,
    /// 当前处于运行状态的 RoutaTun 接口。
    pub tun_luid: Option<u64>,
    pub version: u32,
    pub owner_sid: String,
    pub last_interruption: Option<Interruption>,
    pub truncated_flows: bool,
    pub conflicts: Vec<String>,
    pub rules: Vec<RuleStatus>,
    /// 服务自己学到、且还不在对应 `RuleSpec.guard_paths` 里的位置。
    #[serde(default)]
    pub learned: Vec<LearnedPath>,
}

/// 服务确认的规则动作；不回传代理密码等配置。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RuleStatus {
    pub id: String,
    /// Proxy / Direct / Block；无法确认执行结果时为 None。
    pub action: Option<String>,
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Interruption {
    pub at_unix: i64,
    pub reason: String,
}

/// exe 路径的共享校验（Routa 与服务端同用）。入参应已规范化（去首尾空白、`/` → `\`）。
/// 合法返回 None，否则返回中文原因。
///
/// 只接受本地盘符路径 `X:\…`：服务以 LocalSystem 身份打开规则里的程序文件，
/// UNC（`\\srv\share`）以及 `\\?\`、`\\.\` 前缀会让它以机器账户访问网络。
pub fn exe_path_problem(p: &str) -> Option<String> {
    let b = p.as_bytes();
    let reason = if p.is_empty() {
        "路径不能为空"
    } else if p.contains([',', ';']) {
        "路径不能包含 \",\" 或 \";\""
    } else if p.starts_with(r"\\") {
        "不支持网络路径（UNC）或设备路径，只能选择本地磁盘上的程序"
    } else if b.len() < 4
        || !b[0].is_ascii_alphabetic()
        || b[1] != b':'
        || b[2] != b'\\'
        // 盘符之后必须还有文件部分。
        || !std::path::Path::new(p)
            .components()
            .any(|c| matches!(c, std::path::Component::Normal(_)))
    {
        "必须是本地磁盘上的绝对路径（如 C:\\…）"
    } else if !p.to_lowercase().ends_with(".exe") {
        "必须是 .exe 文件"
    } else {
        return None;
    };
    Some(reason.to_string())
}

/// 只写了进程名（不含路径分隔符或盘符）：按文件名匹配，装在哪里都算。
pub fn is_process_name(p: &str) -> bool {
    !p.contains(['\\', '/', ':'])
}

/// 进程名的共享校验。入参应已去首尾空白。合法返回 None，否则返回中文原因。
pub fn process_name_problem(p: &str) -> Option<String> {
    let reason = if p.is_empty() {
        "进程名不能为空"
    } else if !is_process_name(p) {
        "进程名不能包含路径"
    } else if p.contains([',', ';', '*', '?', '"']) {
        "进程名不能包含 , ; * ? \""
    } else if !p.to_lowercase().ends_with(".exe") || p.len() <= 4 {
        "必须是 .exe 文件"
    } else {
        return None;
    };
    Some(reason.to_string())
}

/// 守护路径（按进程名 `name` 阻断的规则交给 WFP 按完整路径阻断的位置）的共享校验，
/// Routa 记录 / 下发前与服务端收下前同用：`path` 须是 [`exe_path_problem`] 认可的本地完整路径，
/// 且文件名就是 `name`。两者都先规范化（去首尾空白、`/` → `\`），文件名不区分大小写。
/// 合法返回 None，否则返回中文原因。
pub fn guard_path_problem(name: &str, path: &str) -> Option<String> {
    let path = path.trim().replace('/', "\\");
    if let Some(reason) = exe_path_problem(&path) {
        return Some(reason);
    }
    let file = path.rsplit('\\').next().unwrap_or(&path).to_lowercase();
    let name = name.trim();
    (file != name.to_lowercase()).then(|| format!("文件名与进程名 {name} 不符"))
}

/// 规则里一个进程的校验：进程名按 [`process_name_problem`]，完整路径按 [`exe_path_problem`]。
pub fn process_problem(p: &str) -> Option<String> {
    if is_process_name(p) {
        process_name_problem(p)
    } else {
        exe_path_problem(p)
    }
}

/// 编码为一帧：u32 小端长度 + JSON 正文。
pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if body.len() > MAX_FRAME {
        return Err(format!("frame too large: {} > {}", body.len(), MAX_FRAME));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// 解析帧头得到正文长度；超过 MAX_FRAME 报错。
pub fn decode_len(header: [u8; 4]) -> Result<usize, String> {
    let len = u32::from_le_bytes(header) as usize;
    if len > MAX_FRAME {
        return Err(format!("frame too large: {} > {}", len, MAX_FRAME));
    }
    Ok(len)
}

pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    serde_json::from_slice(body).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_apply() {
        let req = Request::Apply(DesiredState {
            rules: vec![RuleSpec {
                id: "r1".into(),
                exe_path: r"C:\app\a.exe".into(),
                kind: ProcessKind::Path,
                guard_paths: vec![],
                action: Action::Proxy(ProxyTarget {
                    kind: ProxyKind::Socks5,
                    host: "127.0.0.1".into(),
                    port: 7890,
                    username: None,
                    password: Some("p".into()),
                }),
                on_fault: FaultPolicy::Block,
                reset_on_change: true,
            }],
            routa_pid: 42,
        });
        let buf = encode(&req).unwrap();
        let len = decode_len(buf[..4].try_into().unwrap()).unwrap();
        assert_eq!(len, buf.len() - 4);
        let back: Request = decode(&buf[4..]).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn rule_spec_round_trips_kind_and_guard_paths() {
        let spec = RuleSpec {
            id: "r1".into(),
            exe_path: "x.exe".into(),
            kind: ProcessKind::Name,
            guard_paths: vec![r"C:\a\x.exe".into()],
            action: Action::Block,
            on_fault: FaultPolicy::Block,
            reset_on_change: false,
        };
        let buf = encode(&spec).unwrap();
        assert_eq!(decode::<RuleSpec>(&buf[4..]).unwrap(), spec);

        let json = r#"{"id":"r","exe_path":"x.exe","kind":"Name","action":"Block","on_fault":"Block","reset_on_change":false}"#;
        assert!(decode::<RuleSpec>(json.as_bytes()).unwrap().guard_paths.is_empty());

        let json = r#"{"version":5,"owner_sid":"s","last_interruption":null,"truncated_flows":false,"conflicts":[],"rules":[]}"#;
        assert!(decode::<SvcStatus>(json.as_bytes()).unwrap().learned.is_empty());

        let ds = serde_json::to_string(&DesiredState { rules: vec![], routa_pid: 1 }).unwrap();
        assert!(!ds.contains("on_routa_exit"));
        assert_eq!(PROTO_VERSION, 16);
        let tun_json = serde_json::to_string(&Action::Tun).unwrap();
        assert_eq!(serde_json::from_str::<Action>(&tun_json).unwrap(), Action::Tun);
        let lp = LearnedPath { rule_id: "r1".into(), path: r"C:\a\x.exe".into() };
        let buf = encode(&lp).unwrap();
        assert_eq!(decode::<LearnedPath>(&buf[4..]).unwrap(), lp);
    }

    #[test]
    fn roundtrip_attach() {
        let request = Request::Attach { routa_pid: 1234 };
        let buf = encode(&request).unwrap();
        assert_eq!(decode::<Request>(&buf[4..]).unwrap(), request);
    }

    #[test]
    fn roundtrip_applied() {
        let resp = Response::Applied {
            errors: vec!["规则 r1 失败".into()],
        };
        let buf = encode(&resp).unwrap();
        let back: Response = decode(&buf[4..]).unwrap();
        assert_eq!(back, resp);
    }

    #[test]
    fn exe_path_problem_table() {
        let bad = [
            r"\\server.exe",
            r"\\srv\share.exe",
            r"\\srv\share\a.exe",
            r"\\?\C:\a.exe",
            r"\\.\C:\a.exe",
            r"\\?\UNC\srv\share\a.exe",
            r"C:a.exe",
            r"C:\",
            r"1:\a.exe",
            r"\x.exe",
            "",
            r"a.exe",
            r"C:\a.txt",
            r"C:\a,b.exe",
            r"C:\a;b.exe",
        ];
        for p in bad {
            assert!(exe_path_problem(p).is_some(), "{p:?} should be rejected");
        }
        for p in [r"C:\a.exe", r"c:\A\B.EXE", r"D:\Program Files\x\y.exe"] {
            assert_eq!(exe_path_problem(p), None, "{p:?}");
        }
    }

    #[test]
    fn guard_path_problem_table() {
        assert_eq!(guard_path_problem("ChatGPT.exe", r"C:\N\chatgpt.EXE"), None);
        assert_eq!(guard_path_problem(" chatgpt.exe ", " c:/n/ChatGPT.exe "), None);
        for bad in [
            r"\\srv\share\chatgpt.exe",
            r"C:\a,b\chatgpt.exe",
            r"C:\a;b\chatgpt.exe",
            r"\\?\C:\N\chatgpt.exe",
            "chatgpt.exe",
            r"C:\N\other.exe",
        ] {
            assert!(guard_path_problem("chatgpt.exe", bad).is_some(), "{bad:?}");
        }
        assert_eq!(guard_path_problem("b.exe", r"C:\x\c.exe").as_deref(), Some("文件名与进程名 b.exe 不符"));
    }

    #[test]
    fn process_problem_table() {
        for p in ["a.exe", "ChatGPT.exe", "测试.EXE", r"C:\a.exe"] {
            assert_eq!(process_problem(p), None, "{p:?}");
        }
        for p in ["", ".exe", "a.txt", "a", "a;b.exe", "a,b.exe", "*.exe", "a?.exe", "C:a.exe", r"\\srv\a.exe", "x/a.exe"] {
            assert!(process_problem(p).is_some(), "{p:?} should be rejected");
        }
        assert!(is_process_name("a.exe") && !is_process_name(r"C:\a.exe") && !is_process_name("C:/a.exe"));
        assert!(!is_process_name("C:a.exe") && process_name_problem("C:a.exe").is_some());
    }

    #[test]
    fn oversized_frame_rejected() {
        let header = ((MAX_FRAME + 1) as u32).to_le_bytes();
        assert!(decode_len(header).is_err());
        assert!(decode_len((MAX_FRAME as u32).to_le_bytes()).is_ok());
    }
}
