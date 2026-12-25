//! Routa 与进程分流服务（RoutaProcSvc）之间命名管道协议：消息类型与分帧。

pub mod managed_config;
pub mod dns_endpoints;
pub mod netroute;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

// v15 adds Request::ListeningOwners / Response::ListeningOwners so privileged
// TCP listener ownership can be verified across UID boundaries on macOS/Linux.
// v16 additionally accepts bounded rule providers; older managed services must be updated.
// v17 additionally supports domain-keyword routing.
// v18 adds TCP-only chain listeners and bounded UDP dispatch rules.
// v19 adds protected DNS configuration and confirmed core retirement.
// v20 adds bounded, opt-in protected Fake-IP DNS for active TUN.
pub const PROTO_VERSION: u32 = 20;
pub const MAX_LISTENING_OWNER_PORTS: usize = 256;
pub const PIPE_NAME: &str = r"\\.\pipe\RoutaProcSvc";
pub const SERVICE_NAME: &str = "RoutaProcSvc";
pub const TUN_DEVICE_WINDOWS_LINUX: &str = "RoutaTun";
pub const TUN_DEVICE_MACOS: &str = "utun1989";
#[cfg(target_os = "macos")]
pub const TUN_DEVICE_NAME: &str = TUN_DEVICE_MACOS;
#[cfg(not(target_os = "macos"))]
pub const TUN_DEVICE_NAME: &str = TUN_DEVICE_WINDOWS_LINUX;
#[cfg(target_os = "macos")]
pub const UNIX_SOCKET_PATH: &str = "/var/run/routa-procsvc/routa.sock";
#[cfg(all(unix, not(target_os = "macos")))]
pub const UNIX_SOCKET_PATH: &str = "/run/routa-procsvc/routa.sock";
#[cfg(unix)]
pub const UNIX_SERVICE_ID: &str = "com.routa.procsvc";

/// 判断网卡名是否为 Routa 自身创建的虚拟 TUN 网卡（跨平台同时识别 `RoutaTun` 与 `utun1989`）。
pub fn is_routa_tun_device(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case(TUN_DEVICE_WINDOWS_LINUX)
        || trimmed.eq_ignore_ascii_case(TUN_DEVICE_MACOS)
}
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

/// Concrete UI/service display language resolved from user preference and OS locale.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum ResolvedLanguage {
    #[default]
    ZhCn,
    ZhTw,
    EnUs,
    RuRu,
    FaIr,
    TtRu,
    IdId,
    Ar,
    KoKr,
    TrTr,
    DeDe,
    EsEs,
    JaJp,
    PtBr,
}

impl ResolvedLanguage {
    pub const ALL: [Self; 14] = [
        Self::EnUs,
        Self::RuRu,
        Self::ZhCn,
        Self::FaIr,
        Self::TtRu,
        Self::IdId,
        Self::Ar,
        Self::KoKr,
        Self::TrTr,
        Self::DeDe,
        Self::EsEs,
        Self::JaJp,
        Self::ZhTw,
        Self::PtBr,
    ];

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::ZhCn => 0,
            Self::ZhTw => 1,
            Self::EnUs => 2,
            Self::RuRu => 3,
            Self::FaIr => 4,
            Self::TtRu => 5,
            Self::IdId => 6,
            Self::Ar => 7,
            Self::KoKr => 8,
            Self::TrTr => 9,
            Self::DeDe => 10,
            Self::EsEs => 11,
            Self::JaJp => 12,
            Self::PtBr => 13,
        }
    }

    pub const fn from_u8(code: u8) -> Self {
        match code {
            0 => Self::ZhCn,
            1 => Self::ZhTw,
            2 => Self::EnUs,
            3 => Self::RuRu,
            4 => Self::FaIr,
            5 => Self::TtRu,
            6 => Self::IdId,
            7 => Self::Ar,
            8 => Self::KoKr,
            9 => Self::TrTr,
            10 => Self::DeDe,
            11 => Self::EsEs,
            12 => Self::JaJp,
            13 => Self::PtBr,
            _ => Self::ZhCn,
        }
    }

    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::EnUs => "en-US",
            Self::RuRu => "ru-RU",
            Self::FaIr => "fa-IR",
            Self::TtRu => "tt-RU",
            Self::IdId => "id-ID",
            Self::Ar => "ar",
            Self::KoKr => "ko-KR",
            Self::TrTr => "tr-TR",
            Self::DeDe => "de-DE",
            Self::EsEs => "es-ES",
            Self::JaJp => "ja-JP",
            Self::PtBr => "pt-BR",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        let base = tag.trim().split(['.', '@']).next().unwrap_or("");
        if base.is_empty() {
            return None;
        }
        let mut parts = base
            .split(['-', '_'])
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let primary = parts.next()?;
        let rest: Vec<String> = parts.collect();
        match primary.as_str() {
            "zh" => {
                if rest.iter().any(|s| s == "hans") {
                    Some(Self::ZhCn)
                } else if rest
                    .iter()
                    .any(|s| matches!(s.as_str(), "hant" | "tw" | "hk" | "mo"))
                {
                    Some(Self::ZhTw)
                } else {
                    Some(Self::ZhCn)
                }
            }
            "en" => Some(Self::EnUs),
            "ru" => Some(Self::RuRu),
            "fa" => Some(Self::FaIr),
            "tt" => Some(Self::TtRu),
            "id" | "in" => Some(Self::IdId),
            "ar" => Some(Self::Ar),
            "ko" => Some(Self::KoKr),
            "tr" => Some(Self::TrTr),
            "de" => Some(Self::DeDe),
            "es" => Some(Self::EsEs),
            "ja" => Some(Self::JaJp),
            "pt" => Some(Self::PtBr),
            _ => None,
        }
    }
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
    /// 以服务特权查询指定端口当前的 TCP LISTEN 拥有者 PID 表（上限 [`MAX_LISTENING_OWNER_PORTS`]）。
    ListeningOwners {
        ports: Vec<u16>,
    },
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
    /// 托管内核控制接口返回了非 2xx HTTP 状态码。
    CoreHttpRejected {
        status: u16,
    },
    /// The old process still owns its configuration: retry STOP before any new config.
    CoreStopUnconfirmed { message: String },
    ListeningOwners(std::collections::BTreeMap<u16, u32>),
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

/// 服务端原生内核门卫后端的真实运行状态。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum GuardBackendState {
    Active,
    Unavailable { reason: String },
    #[default]
    Unsupported,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SvcStatus {
    /// A newly active hosted TUN needs the current desktop rules before WFP can permit it.
    #[serde(default)]
    pub needs_guard_sync: bool,
    #[serde(default)]
    pub guard_backend: GuardBackendState,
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum RuleStatusReason {
    GuardStateUnconfirmed,
    WaitingForPath,
    PartialPathMismatch,
    NoBlockablePath,
    TunNotReadyBlocked,
}

/// 服务确认的规则动作；不回传代理密码等配置。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RuleStatus {
    pub id: String,
    /// Proxy / Direct / Block / Tun；无法确认执行结果时为 None。
    pub action: Option<String>,
    pub reason: Option<RuleStatusReason>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum InterruptionReason {
    RoutaCrashed,
    ServiceRestarted,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Interruption {
    pub at_unix: i64,
    pub reason: InterruptionReason,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum ExePathProblem {
    Empty,
    InvalidChars,
    NetworkOrDevicePath,
    NotAbsoluteLocalPath,
    NotExe,
    ProcessNameEmpty,
    ProcessNameContainsPath,
    ProcessNameInvalidChars,
    ControlChars,
    ForbiddenSelfOrCore,
    ScriptNotSupported,
    GuardFileNameMismatch { expected: String },
}

impl std::fmt::Display for ExePathProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("path cannot be empty"),
            Self::InvalidChars => f.write_str("path cannot contain ',' or ';'"),
            Self::NetworkOrDevicePath => {
                f.write_str("network (UNC) or device paths are not supported")
            }
            Self::NotAbsoluteLocalPath => f.write_str("must be an absolute local path"),
            Self::NotExe => f.write_str("must be an .exe file"),
            Self::ProcessNameEmpty => f.write_str("process name cannot be empty"),
            Self::ProcessNameContainsPath => f.write_str("process name cannot contain a path"),
            Self::ProcessNameInvalidChars => {
                f.write_str("process name cannot contain , ; * ? \"")
            }
            Self::ControlChars => {
                f.write_str("process name or path cannot contain control characters")
            }
            Self::ForbiddenSelfOrCore => {
                f.write_str("cannot target Routa itself or the mihomo core")
            }
            Self::ScriptNotSupported => f.write_str(
                "script files (#!) cannot be matched by process; configure a local proxy port in that tool instead",
            ),
            Self::GuardFileNameMismatch { expected } => {
                write!(f, "file name does not match process name {expected}")
            }
        }
    }
}

/// exe 路径的共享校验（Routa 与服务端同用）。
/// Windows：只接受本地盘符路径 `X:\…`（拒绝 UNC / 设备前缀）且须以 `.exe` 结尾。
/// Unix（macOS / Linux）：须为 `/` 开头的绝对路径，不含 `,` `;`，不能以 `/` 结尾。
pub fn exe_path_problem(p: &str) -> Option<ExePathProblem> {
    if p.is_empty() {
        return Some(ExePathProblem::Empty);
    }
    if p.contains([',', ';']) {
        return Some(ExePathProblem::InvalidChars);
    }
    #[cfg(windows)]
    {
        let b = p.as_bytes();
        if p.starts_with(r"\\") {
            Some(ExePathProblem::NetworkOrDevicePath)
        } else if b.len() < 4
            || !b[0].is_ascii_alphabetic()
            || b[1] != b':'
            || b[2] != b'\\'
            // 盘符之后必须还有文件部分。
            || !std::path::Path::new(p)
                .components()
                .any(|c| matches!(c, std::path::Component::Normal(_)))
        {
            Some(ExePathProblem::NotAbsoluteLocalPath)
        } else if !p.to_lowercase().ends_with(".exe") {
            Some(ExePathProblem::NotExe)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        if p.starts_with("//") {
            Some(ExePathProblem::NetworkOrDevicePath)
        } else if !p.starts_with('/')
            || p.ends_with('/')
            || !std::path::Path::new(p)
                .components()
                .any(|c| matches!(c, std::path::Component::Normal(_)))
        {
            Some(ExePathProblem::NotAbsoluteLocalPath)
        } else {
            None
        }
    }
}

/// 只写了进程名（不含路径分隔符或盘符）：按文件名匹配，装在哪里都算。
pub fn is_process_name(p: &str) -> bool {
    !p.contains(['\\', '/', ':'])
}

/// 进程名的共享校验。入参应已去首尾空白。合法返回 None，否则返回结构化错误原因。
pub fn process_name_problem(p: &str) -> Option<ExePathProblem> {
    if p.is_empty() {
        Some(ExePathProblem::ProcessNameEmpty)
    } else if !is_process_name(p) {
        Some(ExePathProblem::ProcessNameContainsPath)
    } else if p.contains([',', ';', '*', '?', '"']) {
        Some(ExePathProblem::ProcessNameInvalidChars)
    } else {
        #[cfg(windows)]
        if !p.to_lowercase().ends_with(".exe") || p.len() <= 4 {
            return Some(ExePathProblem::NotExe);
        }
        None
    }
}

/// 守护路径的共享校验：
/// `path` 须是 [`exe_path_problem`] 认可的本地完整路径，且文件名就是 `name`。
/// 合法返回 None，否则返回结构化错误原因。
pub fn guard_path_problem(name: &str, path: &str) -> Option<ExePathProblem> {
    #[cfg(windows)]
    {
        let path = path.trim().replace('/', "\\");
        if let Some(reason) = exe_path_problem(&path) {
            return Some(reason);
        }
        let file = path.rsplit('\\').next().unwrap_or(&path).to_lowercase();
        let name = name.trim();
        (file != name.to_lowercase()).then(|| ExePathProblem::GuardFileNameMismatch {
            expected: name.to_string(),
        })
    }
    #[cfg(not(windows))]
    {
        let path = path.trim();
        if let Some(reason) = exe_path_problem(path) {
            return Some(reason);
        }
        let file = path.rsplit('/').next().unwrap_or(path);
        let name = name.trim();
        let matches = if cfg!(target_os = "macos") {
            file.eq_ignore_ascii_case(name)
        } else {
            file == name
        };
        (!matches).then(|| ExePathProblem::GuardFileNameMismatch {
            expected: name.to_string(),
        })
    }
}

/// 规则里一个进程的校验：进程名按 [`process_name_problem`]，完整路径按 [`exe_path_problem`]。
pub fn process_problem(p: &str) -> Option<ExePathProblem> {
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
        let parsed_status = decode::<SvcStatus>(json.as_bytes()).unwrap();
        assert!(parsed_status.learned.is_empty());
        assert_eq!(parsed_status.guard_backend, GuardBackendState::Unsupported);

        let ds = serde_json::to_string(&DesiredState { rules: vec![], routa_pid: 1 }).unwrap();
        assert!(!ds.contains("on_routa_exit"));
        assert_eq!(PROTO_VERSION, 20);
        let pending = Response::CoreStopUnconfirmed { message: "timeout".into() };
        let encoded = encode(&pending).unwrap();
        assert_eq!(decode::<Response>(&encoded[4..]).unwrap(), pending);
        for gb in [
            GuardBackendState::Active,
            GuardBackendState::Unavailable { reason: "btf missing".into() },
            GuardBackendState::Unsupported,
        ] {
            let buf = encode(&gb).unwrap();
            assert_eq!(decode::<GuardBackendState>(&buf[4..]).unwrap(), gb);
        }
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
    fn roundtrip_listening_owners() {
        let req = Request::ListeningOwners {
            ports: vec![7890, 9090],
        };
        let buf = encode(&req).unwrap();
        assert_eq!(decode::<Request>(&buf[4..]).unwrap(), req);

        let resp = Response::ListeningOwners(std::collections::BTreeMap::from([
            (7890, 4242),
            (9090, 4242),
        ]));
        let buf = encode(&resp).unwrap();
        assert_eq!(decode::<Response>(&buf[4..]).unwrap(), resp);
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

    #[cfg(windows)]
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

    #[cfg(not(windows))]
    #[test]
    fn exe_path_problem_table_unix() {
        for bad in ["", "/", "/usr/bin/", "usr/bin/curl", "/usr/bin/a,b", "/usr/bin/a;b"] {
            assert!(exe_path_problem(bad).is_some(), "{bad:?} should be rejected");
        }
        for ok in ["/usr/bin/curl", "/Applications/Cursor.app/Contents/MacOS/Cursor", "/opt/app/bin"] {
            assert_eq!(exe_path_problem(ok), None, "{ok:?}");
        }
    }

    #[cfg(windows)]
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
        assert_eq!(
            guard_path_problem("b.exe", r"C:\x\c.exe"),
            Some(ExePathProblem::GuardFileNameMismatch { expected: "b.exe".into() })
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn guard_path_problem_table_unix() {
        assert_eq!(guard_path_problem("cursor", "/usr/bin/cursor"), None);
        assert_eq!(guard_path_problem(" cursor ", " /opt/cursor "), None);
        for bad in ["/usr/bin/a,b/cursor", "/usr/bin/a;b/cursor", "cursor", "/usr/bin/other"] {
            assert!(guard_path_problem("cursor", bad).is_some(), "{bad:?}");
        }
        assert_eq!(
            guard_path_problem("b", "/usr/bin/c"),
            Some(ExePathProblem::GuardFileNameMismatch { expected: "b".into() })
        );
    }

    #[cfg(windows)]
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

    #[cfg(not(windows))]
    #[test]
    fn process_problem_table_unix() {
        for p in ["cursor", "Cursor", "language_server", "/usr/bin/curl"] {
            assert_eq!(process_problem(p), None, "{p:?}");
        }
        for p in ["", "a;b", "a,b", "*a", "a?", "a\"b", "x/a", "/usr/bin/"] {
            assert!(process_problem(p).is_some(), "{p:?} should be rejected");
        }
        assert!(is_process_name("cursor") && !is_process_name("/usr/bin/cursor"));
    }

    #[test]
    fn oversized_frame_rejected() {
        let header = ((MAX_FRAME + 1) as u32).to_le_bytes();
        assert!(decode_len(header).is_err());
        assert!(decode_len((MAX_FRAME as u32).to_le_bytes()).is_ok());
    }

    #[test]
    fn resolved_language_roundtrips_all_14_tags_and_messages() {
        assert_eq!(ResolvedLanguage::ALL.len(), 14);
        let mut tags = std::collections::HashSet::new();
        for lang in ResolvedLanguage::ALL {
            let tag = lang.as_tag();
            assert!(tags.insert(tag), "duplicate tag {tag}");
            assert_eq!(ResolvedLanguage::from_tag(tag), Some(lang), "{tag}");
            assert_eq!(ResolvedLanguage::from_u8(lang.to_u8()), lang);
        }
        for p in [
            ExePathProblem::Empty,
            ExePathProblem::InvalidChars,
            ExePathProblem::NetworkOrDevicePath,
            ExePathProblem::NotAbsoluteLocalPath,
            ExePathProblem::NotExe,
            ExePathProblem::ProcessNameEmpty,
            ExePathProblem::ProcessNameContainsPath,
            ExePathProblem::ProcessNameInvalidChars,
            ExePathProblem::ControlChars,
            ExePathProblem::ForbiddenSelfOrCore,
            ExePathProblem::ScriptNotSupported,
            ExePathProblem::GuardFileNameMismatch { expected: "app.exe".into() },
        ] {
            assert!(!p.to_string().trim().is_empty(), "{p:?}");
        }
        assert_eq!(ResolvedLanguage::from_tag("zh-Hans-CN"), Some(ResolvedLanguage::ZhCn));
        assert_eq!(ResolvedLanguage::from_tag("zh-Hant-TW"), Some(ResolvedLanguage::ZhTw));
        assert_eq!(ResolvedLanguage::from_tag("zh-HK"), Some(ResolvedLanguage::ZhTw));
        assert_eq!(ResolvedLanguage::from_tag("zh-MO"), Some(ResolvedLanguage::ZhTw));
        assert_eq!(ResolvedLanguage::from_tag("fa"), Some(ResolvedLanguage::FaIr));
        assert_eq!(ResolvedLanguage::from_tag("tt_RU.UTF-8"), Some(ResolvedLanguage::TtRu));
        assert_eq!(ResolvedLanguage::from_tag("ar-SA"), Some(ResolvedLanguage::Ar));
        assert_eq!(ResolvedLanguage::from_tag("C.UTF-8"), None);
    }
}
