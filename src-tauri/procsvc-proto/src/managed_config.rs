//! SYSTEM 只接收有界 JSON 对象，再输出 mihomo 可读的 JSON/YAML。
//! 重新生成 controller 字段。任何未知结构在接触磁盘前拒绝。
use serde_json::{json, Map, Value};
use std::net::IpAddr;
use url::Url;

type Object = Map<String, Value>;
type Result<T> = std::result::Result<T, String>;

fn object(v: &Value) -> Result<&Object> {
    v.as_object().ok_or_else(|| "config item must be an object".into())
}
fn keys(o: &Object, allowed: &str) -> Result<()> {
    for k in o.keys() {
        if !allowed.split_ascii_whitespace().any(|a| a == k) {
            return Err(format!("unsupported managed config field: {k}"));
        }
    }
    Ok(())
}
fn rows(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or_else(|| "config item must be an array".into())
}
fn string(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.contains(char::is_control))
        .ok_or_else(|| "invalid config string".into())
}
fn scalars(o: &Object, nested: &[&str]) -> Result<()> {
    for (k, v) in o {
        if !nested.contains(&k.as_str())
            && !(v.is_boolean()
                || v.is_number()
                || v.as_str().is_some_and(|s| !s.contains(char::is_control)))
        {
            return Err(format!("config field {k} must be a scalar"));
        }
    }
    Ok(())
}
fn strings(v: &Value) -> Result<()> {
    for item in rows(v)? {
        string(item)?;
    }
    Ok(())
}
fn web_url(value: &str) -> bool {
    Url::parse(value).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
    })
}
pub fn test_url(value: &str) -> Result<()> {
    if !web_url(value) {
        return Err("probe URL must be HTTP or HTTPS".into());
    }
    Ok(())
}
fn transport(v: &Value, allowed: &str) -> Result<()> {
    let o = object(v)?;
    keys(o, allowed)?;
    scalars(o, &["headers", "path"])?;
    if let Some(headers) = o.get("headers") {
        for (key, value) in object(headers)? {
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err("invalid HTTP header name".into());
            }
            if value.is_array() {
                strings(value)?;
            } else {
                string(value)?;
            }
        }
    }
    if let Some(path) = o.get("path") {
        if path.is_array() {
            strings(path)?;
        } else {
            string(path)?;
        }
    }
    Ok(())
}
fn proxy(v: &Value) -> Result<()> {
    let o = object(v)?;
    keys(o,"name type server port username password uuid alterId cipher network udp tls servername sni skip-cert-verify client-fingerprint fingerprint flow encryption packet-encoding xudp packet-addr ip-version interface-name dialer-proxy tfo mptcp alpn padding-scheme ws-opts grpc-opts http-opts h2-opts reality-opts xhttp-opts ss-opts ech-opts brutal-opts smux plugin plugin-opts obfs obfs-password obfs-param protocol protocol-param auth-str auth up down ports hop-interval congestion-controller udp-relay-mode reduce-rtt disable-sni version psk hostname state-dir ephemeral exit-node auth-key idle-session-check-interval idle-session-timeout min-idle-session fast-open cwnd heartbeat-interval request-timeout max-udp-relay-packet-size max-open-streams bbr-profile token ip ca-str recv-window-conn recv-window disable-mtu-discovery global-padding authenticated-length udp-over-tcp udp-over-tcp-version aead")?;
    scalars(
        o,
        &[
            "alpn",
            "padding-scheme",
            "ws-opts",
            "grpc-opts",
            "http-opts",
            "h2-opts",
            "reality-opts",
            "xhttp-opts",
            "ss-opts",
            "ech-opts",
            "brutal-opts",
            "smux",
            "plugin-opts",
        ],
    )?;
    let ty = string(&v["type"])?;
    if let Some(server) = o.get("server") {
        let host = string(server)?;
        if host.parse::<IpAddr>().is_err()
            && (host.len() > 253
                || !host.trim_end_matches('.').split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }))
        {
            return Err("proxy server must be an IP address or DNS hostname".into());
        }
    }
    if !matches!(
        ty,
        "direct"
            | "http"
            | "socks5"
            | "ss"
            | "ssr"
            | "vmess"
            | "vless"
            | "trojan"
            | "hysteria"
            | "hysteria2"
            | "tuic"
            | "snell"
            | "anytls"
            | "tailscale"
    ) {
        return Err(format!("proxy type {ty} is not supported by managed core"));
    }
    if let Some(plugin) = o.get("plugin") {
        if ty != "ss" || !matches!(string(plugin)?, "obfs" | "v2ray-plugin" | "shadow-tls") {
            return Err("unsupported proxy plugin".into());
        }
    }
    if let Some(dir) = o.get("state-dir") {
        let id = string(dir)?.strip_prefix("tailscale/").unwrap_or("");
        let reserved = id.to_ascii_uppercase();
        if ty != "tailscale"
            || id.is_empty()
            || id.len() > 96
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || matches!(reserved.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || reserved.starts_with("COM")
            || reserved.starts_with("LPT")
        {
            return Err("invalid Tailscale state-dir".into());
        }
    } else if ty == "tailscale" {
        return Err("Tailscale node missing dedicated state-dir".into());
    }
    if let Some(v) = o.get("alpn") {
        strings(v)?;
    }
    if let Some(v) = o.get("padding-scheme") {
        strings(v)?;
    }
    for (k,fields) in [
        ("ws-opts","path headers max-early-data early-data-header-name v2ray-http-upgrade v2ray-http-upgrade-fast-open"),
        ("grpc-opts","grpc-service-name"),
        ("http-opts","method path headers"),
        ("reality-opts","public-key short-id support-x25519mlkem768"),
        ("xhttp-opts","path host mode headers no-grpc-header x-padding-bytes sc-max-each-post-bytes"),
        ("ss-opts","enabled method password"),
        ("ech-opts","enable config query-server-name"),
        ("brutal-opts","enabled up down"),
        ("plugin-opts","mode host path headers tls skip-cert-verify mux version password"),
    ] {
        if let Some(value) = o.get(k) {
            transport(value, fields)?;
        }
    }
    if let Some(smux) = o.get("smux") {
        let s = object(smux)?;
        keys(
            s,
            "enabled protocol max-connections min-streams max-streams padding statistic only-tcp brutal-opts",
        )?;
        scalars(s, &["brutal-opts"])?;
        if let Some(brutal) = s.get("brutal-opts") {
            transport(brutal, "enabled up down")?;
        }
    }
    if let Some(h2) = o.get("h2-opts") {
        let h = object(h2)?;
        keys(h, "host path")?;
        if let Some(host) = h.get("host") {
            strings(host)?;
        }
        if let Some(path) = h.get("path") {
            string(path)?;
        }
    }
    Ok(())
}
pub fn valid_provider_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

pub fn valid_provider_url(value: &str) -> bool {
    value.len() <= 2048
        && !value.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        && value.split_once("://").is_some_and(|(scheme, rest)| {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                && !authority.is_empty() && !authority.contains('@')
        })
        && url::Url::parse(value).is_ok_and(|url| {
            url.has_host() && url.username().is_empty() && url.password().is_none()
                && url.fragment().is_none()
        })
}

fn rule_providers(v: &Value) -> Result<()> {
    for (name, provider) in object(v)? {
        let o = object(provider)?;
        keys(o, "type url proxy behavior format interval size-limit")?;
        if !valid_provider_name(name)
            || provider["type"] != "http" || provider["proxy"] != "DIRECT"
            || !valid_provider_url(string(&provider["url"])?)
            || !matches!(string(&provider["behavior"])?, "classical" | "domain" | "ipcidr")
            || !matches!(string(&provider["format"])?, "yaml" | "text" | "mrs")
            || (provider["format"] == "mrs" && provider["behavior"] == "classical")
            || !provider["interval"].as_u64().is_some_and(|i| (60..=31_536_000).contains(&i))
            || provider["size-limit"].as_u64() != Some(16 * 1024 * 1024)
        {
            return Err("无效的托管 HTTP 规则集".into());
        }
    }
    Ok(())
}

const DNS_ALIAS: &str = "__routa_dns__";

fn protected_dns(dns: &Value, root: &Object) -> Result<()> {
    use crate::dns_endpoints::{doh, ip_port, valid_suffix};
    let obj = object(dns)?;
    keys(obj, "enable enhanced-mode ipv6 use-hosts use-system-hosts prefer-h3 respect-rules nameserver default-nameserver proxy-server-nameserver fallback nameserver-policy fake-ip-range fake-ip-ttl fake-ip-filter-mode fake-ip-filter")?;
    let endpoint = |v: &Value, accepts: &dyn Fn(&str) -> bool| -> Result<()> {
        let list = rows(v)?;
        if list.len() != 1 || !accepts(string(&list[0])?) { return Err("invalid protected DNS endpoint".into()); }
        Ok(())
    };
    let direct = |s: &str| ip_port(s) || doh(s);
    let via_proxy = |s: &str| s.strip_suffix("#__routa_dns__").is_some_and(doh);
    let fake = dns["enhanced-mode"] == "fake-ip";
    if (!fake && dns["enhanced-mode"] != "redir-host") || dns["enable"] != true || dns["ipv6"] != true
        || dns["use-hosts"] != fake || ["use-system-hosts", "respect-rules", "prefer-h3"].iter().any(|k| dns[*k] != false)
        || !rows(&dns["fallback"])?.is_empty() { return Err("invalid protected DNS configuration".into()); }
    if fake {
        if !root.get("tun").is_some_and(|tun| tun["enable"] == true) || dns["fake-ip-ttl"] != 1 || dns["fake-ip-range"] != "198.18.0.1/16" ||
            root.get("hosts") != Some(&json!({"+.localhost":["127.0.0.1","::1"]})) {
            return Err("invalid protected Fake-IP configuration".into());
        }
        if dns["nameserver-policy"]["*"] != json!(["rcode://refused"]) {
            return Err("protected Fake-IP requires its private-name rejection rule".into());
        }
        let filters = rows(&dns["fake-ip-filter"])?;
        if filters.len() > 8192 || !(dns["fake-ip-filter-mode"] == "blacklist" ||
            (dns["fake-ip-filter-mode"] == "whitelist" && filters.is_empty())) { return Err("invalid protected Fake-IP filters".into()); }
        for entry in filters {
            let name = string(entry)?;
            if name != "*" && name != "geosite:cn" && !valid_suffix(name.strip_prefix("+.").unwrap_or(name)) {
                return Err("invalid protected Fake-IP filter suffix".into());
            }
        }
    } else if obj.keys().any(|k| k.starts_with("fake-ip-")) {
        return Err("ordinary protected DNS cannot configure Fake-IP fields".into());
    }
    let groups = root.get("proxy-groups").and_then(Value::as_array).ok_or("protected DNS requires its dedicated exit")?;
    let mut aliases = groups.iter().filter(|g| g["name"] == DNS_ALIAS);
    let alias = aliases.next().ok_or("protected DNS requires its dedicated exit")?;
    let target = string(&alias["proxies"][0])?;
    let proxies = root.get("proxies").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    // The fixed relay is either REJECT or one concrete transport proxy.
    // Never accept DIRECT, a fallback/group, or a name shadowing the relay.
    if aliases.next().is_some() || proxies.iter().any(|p| p["name"] == DNS_ALIAS) ||
        (target != "REJECT" && (matches!(target,"DIRECT" | "GLOBAL" | "PASS" | "COMPATIBLE" | "REJECT-DROP")
            || groups.iter().any(|g| g["name"] == target)
            || proxies.iter().filter(|p| p["name"] == target).count() != 1
            || !proxies.iter().any(|p| p["name"] == target &&
                !matches!(p["type"].as_str(), None | Some("direct" | "tailscale"))))) {
        return Err("invalid protected DNS exit target".into());
    }
    endpoint(&dns["nameserver"], &|s| via_proxy(s) || s == "rcode://refused")?;
    endpoint(&dns["default-nameserver"], &|s| direct(s) || s == "https://127.0.0.1/dns-query#__routa_dns__")?;
    endpoint(&dns["proxy-server-nameserver"], &|s| direct(s) || s == "rcode://refused")?;
    if let Some(policy) = obj.get("nameserver-policy") {
        let policy = object(policy)?;
        if policy.len() > (if fake { 264 } else { 257 }) { return Err("too many DNS policies".into()); }
        for (k, v) in policy {
            if !(fake && k == "*") && k != "geosite:cn" && !k.strip_prefix("+.").is_some_and(valid_suffix) { return Err("invalid DNS policy suffix".into()); }
            endpoint(v, &|s| if fake && k == "*" { s == "rcode://refused" } else { direct(s) || (fake && s == "rcode://refused") })?;
        }
    }
    Ok(())
}

fn chain_udp_table(name: &str) -> bool {
    name == "__app_chain_udp" || ["__udp_port_", "__udp_aux_"].iter().any(|p| {
        name.strip_prefix(p).is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    })
}

fn rules(v: &Value, config: Option<&Value>, table: Option<&str>) -> Result<()> {
    let extended = config.is_some();
    let providers = config.and_then(|c| c["rule-providers"].as_object());
    for r in rows(v)? {
        let line = string(r)?;
        let mut tokens = line.split(',');
        let kind = tokens.next().unwrap_or("");
        let args: Vec<_> = tokens.collect();
        let ok = match kind {
            "DOMAIN-KEYWORD" if extended => args.len() == 2 && args[0].len() <= 253
                && args[0].bytes().any(|b| b.is_ascii_alphanumeric()) && args[0].bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)),
            "RULE-SET" if extended => args.len() == 2 && providers.is_some_and(|p| p.contains_key(args[0])),
            "GEOIP" if extended => args.len() == 2 && valid_provider_name(args[0]),
            "GEOSITE" if extended => args.len() == 2 && args[0].len() <= 128 && args[0].split('@').all(|s| {
                let tag = s.strip_prefix('!').unwrap_or(s);
                !tag.is_empty() && tag.as_bytes()[0].is_ascii_alphanumeric()
                    && tag.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-!".contains(&c))
            }),
            "MATCH" => args.len() == 1,
            "NETWORK" => config.is_some() && args.as_slice() == ["udp", "REJECT"],
            // Only generated UDP dispatch tables; forbid nesting and cycles.
            "SUB-RULE" => args.len() == 3 && args[0] == "(NETWORK" && args[1] == "udp)"
                && !table.is_some_and(chain_udp_table) && chain_udp_table(args[2])
                && config.and_then(|c| c["sub-rules"].get(args[2])).is_some_and(Value::is_array),
            "IP-CIDR" | "IP-CIDR6" => {
                args.len() == 2 || (args.len() == 3 && args[2] == "no-resolve")
            }
            "DOMAIN" | "DOMAIN-SUFFIX" | "PROCESS-PATH" | "PROCESS-NAME" => args.len() == 2,
            _ => false,
        };
        if !ok || args.iter().any(|s| s.is_empty()) {
            return Err("unsupported routing rule".into());
        }
    }
    Ok(())
}
fn listener(v: &Value, controller_port: u16) -> Result<()> {
    let o = object(v)?;
    keys(o, "name type listen port proxy rule users udp")?;
    if o.get("udp").is_some_and(|udp| *udp != false || !matches!(v["type"].as_str(), Some("mixed" | "socks"))) {
        return Err("链式监听器仅允许显式关闭 UDP".into());
    }
    scalars(o, &["users"])?;
    if !matches!(string(&v["type"])?, "http" | "socks" | "mixed")
        || (v["listen"] != "localhost" && string(&v["listen"])?.parse::<IpAddr>().is_err())
        || !v["port"].as_u64().is_some_and(|p| (1..=65535).contains(&p))
    {
        return Err("invalid listener".into());
    }
    if v["port"].as_u64() == Some(u64::from(controller_port)) {
        return Err("listener port conflicts with controller port".into());
    }
    if let Some(users) = o.get("users") {
        for u in rows(users)? {
            let u = object(u)?;
            keys(u, "username password")?;
            scalars(u, &[])?;
        }
    }
    Ok(())
}
pub fn render(mut config: Value, port: u16, secret: &str) -> Result<Vec<u8>> {
    let o = object(&config)?;
    keys(o,"mode ipv6 log-level find-process-mode unified-delay allow-lan external-controller secret profile proxies proxy-groups listeners rules sub-rules rule-providers auto-detect-interface tun dns hosts")?;
    scalars(
        o,
        &[
            "profile",
            "proxies",
            "proxy-groups",
            "listeners",
            "rules",
            "sub-rules",
            "rule-providers",
            "tun",
            "dns",
            "hosts",
        ],
    )?;
    if o.get("ipv6").is_some_and(|v| !v.is_boolean()) {
        return Err("ipv6 must be a boolean".into());
    }
    if let Some(v) = o.get("find-process-mode") {
        if !matches!(string(v)?, "always" | "strict" | "off") {
            return Err("invalid find-process-mode".into());
        }
    }
    if config["mode"] != "rule" {
        return Err("managed config must use rule mode".into());
    }
    if let Some(v) = o.get("profile") {
        let m = object(v)?;
        keys(m, "store-selected store-fake-ip")?;
        scalars(m, &[])?;
    }
    if let Some(v) = o.get("proxies") {
        for p in rows(v)? {
            proxy(p)?;
        }
    }
    if let Some(v) = o.get("listeners") {
        for l in rows(v)? {
            listener(l, port)?;
        }
    }
    if let Some(v) = o.get("proxy-groups") {
        for g in rows(v)? {
            let m = object(g)?;
            if g["name"] == DNS_ALIAS {
                keys(m, "name type proxies empty-fallback hidden")?;
                if g["type"] != "select" || g["empty-fallback"] != "REJECT" || g["hidden"] != true
                    || rows(&g["proxies"])?.len() != 1 || string(&g["proxies"][0])?.is_empty() {
                    return Err("invalid protected DNS exit".into());
                }
            } else {
                keys(m, "name type proxies url interval")?;
            }
            scalars(m, &["proxies"])?;
            if !matches!(
                string(&g["type"])?,
                "select" | "fallback" | "url-test" | "load-balance"
            ) {
                return Err("unsupported proxy group type".into());
            }
            strings(&g["proxies"])?;
            if let Some(u) = m.get("url") {
                test_url(string(u)?)?;
            }
        }
    }
    if let Some(p) = o.get("rule-providers") {
        rule_providers(p)?;
    }
    rules(&config["rules"], Some(&config), None)?;
    if let Some(v) = o.get("sub-rules") {
        for (name, r) in object(v)? {
            rules(r, Some(&config), Some(name))?;
        }
    }
    if let Some(tun) = o.get("tun") {
        let m = object(tun)?;
        keys(
            m,
            "enable device stack auto-route strict-route auto-detect-interface dns-hijack inet4-address inet6-address",
        )?;
        scalars(m, &["dns-hijack", "inet4-address", "inet6-address"])?;
        if m.get("inet4-address").is_some_and(|v| *v != json!(["198.18.0.1/30"])) {
            return Err("invalid RoutaTun IPv4 address".into());
        }
        if m.get("inet6-address").is_some_and(|v| *v != json!(["fdfe:dcba:9876::1/126"])) {
            return Err("invalid RoutaTun IPv6 address".into());
        }
        if !tun["enable"].is_boolean()
            || tun["device"] != crate::TUN_DEVICE_NAME
            || tun["stack"] != "gvisor"
            || tun["strict-route"] != true
            || tun["auto-route"] != true
        {
            return Err("invalid RoutaTun config".into());
        }
        if let Some(v) = m.get("dns-hijack") {
            for x in rows(v)? {
                if !matches!(string(x)?, "any:53" | "tcp://any:53") {
                    return Err("invalid dns-hijack address".into());
                }
            }
        }
    }
    if o.contains_key("hosts") && !(config["dns"]["enhanced-mode"] == "fake-ip" &&
        config["dns"].get("default-nameserver").is_some() && config["hosts"] == json!({"+.localhost":["127.0.0.1","::1"]})) {
        return Err("only protected Fake-IP may use the fixed localhost mapping".into());
    }
    if let Some(dns) = o.get("dns") {
        let m = object(dns)?;
        if m.contains_key("default-nameserver") {
            protected_dns(dns, o)?;
        } else {
            keys(
                m,
                "enable enhanced-mode fake-ip-range fake-ip-filter-mode fake-ip-filter nameserver ipv6",
            )?;
            scalars(m, &["nameserver", "fake-ip-filter"])?;
            if let Some(v) = m.get("nameserver") {
                for x in rows(v)? {
                    let x = string(x)?;
                    if x != "system"
                        && x.parse::<IpAddr>().is_err()
                        && !(x.starts_with("https://") && web_url(x))
                    {
                        return Err("unsupported DNS nameserver".into());
                    }
                }
            }
            if let Some(v) = m.get("fake-ip-filter") {
                rules(v, None, None)?;
            }
        }
    }
    config["external-controller"] = json!(format!("127.0.0.1:{port}"));
    // Tailscale 的登录事件由托管日志传给桌面，需保留 info 级别。
    if config["proxies"].as_array().is_some_and(|nodes| nodes.iter().any(|p| p["type"] == "tailscale"))
        && config["log-level"] != "debug" {
        config["log-level"] = json!("info");
    }
    config["secret"] = json!(secret);
    serde_json::to_vec(&config).map_err(|_| "failed to encode config".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn protected_example() -> Value {
        json!({"mode":"rule","rules":["MATCH,REJECT"],
            "proxy-groups":[{"name":DNS_ALIAS,"type":"select","proxies":["REJECT"],"hidden":true,"empty-fallback":"REJECT"}],
            "dns":{"enable":true,"enhanced-mode":"redir-host","ipv6":true,"use-hosts":false,"use-system-hosts":false,
                "respect-rules":false,"prefer-h3":false,"fallback":[],
                "nameserver":["https://1.1.1.1/dns-query#__routa_dns__"],"default-nameserver":["223.5.5.5"],
                "proxy-server-nameserver":["223.5.5.5"],"nameserver-policy":{"+.company.test":["223.5.5.5"]}}})
    }
    #[test]
    fn protected_ordinary_dns_fields_are_typed_and_limited() {
        let base = protected_example();
        assert!(render(base.clone(),9090,"s").is_ok());
        for (field,v) in [
            ("fallback", json!(["system"])), ("use-system-hosts",json!(true)), ("listen",json!(":53")),
            ("nameserver",json!(["https://1.1.1.1/dns-query#DIRECT"])), ("default-nameserver",json!(["system"])),
            ("nameserver-policy",json!({"invalid rule":["system"]})),
        ] {
            let mut cfg=base.clone(); cfg["dns"][field]=v;
            assert!(render(cfg,9090,"s").is_err(), "{field}");
        }
        for target in ["DIRECT", "not-found", DNS_ALIAS] {
            let mut cfg=base.clone(); cfg["proxy-groups"][0]["proxies"]=json!([target]);
            assert!(render(cfg,9090,"s").is_err());
        }
        let mut missing=base.clone(); missing["proxy-groups"]=json!([]);
        assert!(render(missing,9090,"s").is_err());
    }
    #[test]
    fn protected_fake_ip_requires_active_tun_and_private_wildcard_guard() {
        let mut base = protected_example();
        base["tun"] = json!({"enable":true,"device":crate::TUN_DEVICE_NAME,"stack":"gvisor",
            "auto-route":true,"strict-route":true,"inet6-address":["fdfe:dcba:9876::1/126"]});
        base["hosts"] = json!({"+.localhost":["127.0.0.1","::1"]});
        base["dns"]["enhanced-mode"] = json!("fake-ip");
        base["dns"]["use-hosts"] = json!(true);
        base["dns"]["fake-ip-ttl"] = json!(1);
        base["dns"]["fake-ip-range"] = json!("198.18.0.1/16");
        base["dns"]["fake-ip-filter-mode"] = json!("blacklist");
        base["dns"]["fake-ip-filter"] = json!(["*","+.local","geosite:cn"]);
        base["dns"]["nameserver-policy"]["*"] = json!(["rcode://refused"]);
        assert!(render(base.clone(), 9090, "s").is_ok());
        let mut invalid = base.clone();
        invalid["tun"]["enable"] = json!(false);
        assert!(render(invalid, 9090, "s").is_err());
        let mut invalid = base.clone();
        invalid["dns"]["nameserver-policy"]["*"] = json!(["8.8.8.8"]);
        assert!(render(invalid, 9090, "s").is_err());
        let mut invalid = base.clone();
        invalid["hosts"]["+.localhost"] = json!(["192.0.2.1"]);
        assert!(render(invalid, 9090, "s").is_err());
        let mut invalid = base;
        invalid["dns"]["fake-ip-filter"] = json!(["bad,DIRECT"]);
        assert!(render(invalid, 9090, "s").is_err());
    }
    #[test]
    fn accepts_managed_dual_stack_app_routing() {
        let config = json!({
            "mode":"rule","ipv6":true,"find-process-mode":"always",
            "tun":{"enable":true,"device":crate::TUN_DEVICE_NAME,"stack":"gvisor","strict-route":true,
                   "auto-route":true,"inet4-address":["198.18.0.1/30"],"inet6-address":["fdfe:dcba:9876::1/126"]},
            "rules":["IP-CIDR6,fc00::/7,DIRECT,no-resolve","PROCESS-NAME,client.exe,__app_r","MATCH,DIRECT"],
            "proxy-groups":[{"type":"select","name":"__app_r","proxies":["REJECT"]}],
            "dns":{"enhanced-mode":"fake-ip","fake-ip-filter-mode":"rule","fake-ip-filter":["DOMAIN-SUFFIX,local,real-ip","MATCH,fake-ip"]}
        });
        assert!(render(config, 9090, "test").is_ok());
    }

    #[test]
    fn managed_domain_keyword_matches_only_expected_shape() {
        assert!(rules(&json!(["DOMAIN-KEYWORD,example,REJECT"]), Some(&json!({})), None).is_ok());
        assert!(rules(&json!(["DOMAIN-KEYWORD,example,REJECT"]), None, None).is_err());
        for invalid in ["DOMAIN-KEYWORD,,REJECT", "DOMAIN-KEYWORD,.,REJECT", "DOMAIN-KEYWORD,x,REJECT,extra", "DOMAIN-KEYWORD,x y,REJECT"] {
            assert!(rules(&json!([invalid]), Some(&json!({})), None).is_err());
        }
    }

    #[test]
    fn accepts_only_declared_bounded_http_providers() {
        let config = json!({"mode":"rule", "rules":["MATCH,REJECT"],
            "sub-rules":{"port":["RULE-SET,sites,DIRECT","GEOSITE,cn,DIRECT","GEOIP,CN,DIRECT","MATCH,REJECT"]},
            "rule-providers":{"sites":{"type":"http","url":"https://example.com/sites","proxy":"DIRECT",
                "behavior":"domain","format":"mrs","interval":600,"size-limit":16777216}}});
        assert!(render(config.clone(), 9090, "test").is_ok());
        for (key, val) in [("path",json!("a")), ("type",json!("file")), ("url",json!("file:///a")),
            ("size-limit",json!(0)), ("proxy",json!("GLOBAL")), ("format",json!("unknown"))] {
            let mut bad = config.clone();
            bad["rule-providers"]["sites"][key] = val;
            assert!(render(bad, 9090, "test").is_err(), "{key}");
        }
    }

    #[test]
    fn validates_find_process_mode() {
        for mode in ["always", "strict", "off"] {
            let cfg = json!({
                "mode": "rule",
                "find-process-mode": mode,
                "rules": ["MATCH,REJECT"]
            });
            assert!(render(cfg, 9090, "test").is_ok(), "{mode}");
        }
        for bad in [json!("invalid"), json!(true), json!(1)] {
            let cfg = json!({
                "mode": "rule",
                "find-process-mode": bad,
                "rules": ["MATCH,REJECT"]
            });
            assert!(render(cfg, 9090, "test").is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_unsupported_nested_inputs_before_rendering() {
        for (key, value) in [
            (
                "listeners",
                json!([{"type":"http","name":"listener","listen":"127.0.0.1","port":9090}]),
            ),
            ("proxy-providers", json!({"local":{"path":"example"}})),
            ("proxies", json!([{"type":"http","certificate":"example"}])),
            ("proxies", json!([{"type":"ss","plugin":"external"}])),
            (
                "proxies",
                json!([{"type":"tailscale","state-dir":"tailscale/../other"}]),
            ),
            (
                "proxies",
                json!([{"type":"tailscale","state-dir":"tailscale/CON"}]),
            ),
            (
                "proxies",
                json!([{"type":"vless","ws-opts":{"headers":{"X-Test":{"nested":true}}}}]),
            ),
            ("rules", json!(["RULE-SET,items,DIRECT"])),
            ("tun", json!({"enable":true,"device":"foreign"})),
            ("tun", json!({"enable":true,"device":crate::TUN_DEVICE_NAME,"stack":"gvisor","strict-route":true,"auto-route":true,"inet4-address":["10.0.0.1/30"]})),
            ("tun", json!({"enable":"true","device":crate::TUN_DEVICE_NAME,"stack":"gvisor","strict-route":true,"auto-route":true})),
        ] {
            let mut root = json!({"mode":"rule","rules":["MATCH,DIRECT"]});
            root[key] = value;
            assert!(render(root, 9090, "service-secret").is_err(), "{key}");
        }
    }

    #[test]
    fn accepts_common_modern_proxy_options_and_reports_unknown_field_name() {
        let ok_cfg = json!({
            "mode": "rule",
            "proxies": [
                {
                    "name": "anytls-1",
                    "type": "anytls",
                    "server": "1.1.1.1",
                    "port": 443,
                    "password": "pw",
                    "idle-session-check-interval": 30,
                    "idle-session-timeout": 30,
                    "min-idle-session": 0,
                    "padding-scheme": ["stop=8", "0=30-30"]
                },
                {
                    "name": "hy2-1",
                    "type": "hysteria2",
                    "server": "2.2.2.2",
                    "port": 443,
                    "password": "pw",
                    "fast-open": true,
                    "cwnd": 32
                },
                {
                    "name": "vmess-smux",
                    "type": "vmess",
                    "server": "3.3.3.3",
                    "port": 443,
                    "uuid": "00000000-0000-0000-0000-000000000000",
                    "alterId": 0,
                    "cipher": "auto",
                    "global-padding": true,
                    "smux": {
                        "enabled": true,
                        "protocol": "h2mux",
                        "brutal-opts": { "enabled": true, "up": 50, "down": 100 }
                    }
                }
            ],
            "rules": ["MATCH,DIRECT"]
        });
        assert!(render(ok_cfg, 9090, "service-secret").is_ok());

        let bad_cfg = json!({
            "mode": "rule",
            "proxies": [{ "name": "bad", "type": "vmess", "server": "1.1.1.1", "port": 443, "ws-path": "/old" }],
            "rules": ["MATCH,DIRECT"]
        });
        let err = render(bad_cfg, 9090, "service-secret").unwrap_err();
        assert!(err.contains("ws-path"), "unexpected error: {err}");
    }
}

#[cfg(test)]
mod chain_policy_tests {
    use super::*;
    #[test]
    fn permits_only_bounded_nonrecursive_udp_dispatch_and_tcp_only_listener() {
        let cfg = json!({"mode":"rule","rules":["SUB-RULE,(NETWORK,udp),__udp_port_p1","MATCH,DIRECT"],
            "sub-rules":{"__udp_port_p1":["DOMAIN,example.com,REJECT","MATCH,DIRECT"]},
            "listeners":[{"name":"tcp","listen":"127.0.0.1","port":9999,"type":"mixed","udp":false,"proxy":"p"}]});
        assert!(render(cfg.clone(),9090,"local").is_ok());
        for invalid in ["SUB-RULE,(NETWORK,tcp),__udp_port_p1","SUB-RULE,(NETWORK,udp),absent",
            "SUB-RULE,(NETWORK,udp),__udp_port_other","NETWORK,udp,DIRECT"] {
            let mut v=cfg.clone();v["rules"][0]=json!(invalid);
            assert!(render(v,9090,"local").is_err());
        }
        let mut v=cfg.clone();v["sub-rules"]["__udp_port_p1"][0]=cfg["rules"][0].clone();
        assert!(render(v,9090,"local").is_err());
        let mut v=cfg;v["listeners"][0]["udp"]=json!(true);
        assert!(render(v,9090,"local").is_err());
    }
}
