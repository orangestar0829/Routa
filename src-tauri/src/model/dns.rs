//! The only allowed inputs for ordinary-mode DNS. Never pass arbitrary
//! nameserver URIs (fragments are *routing directives* in mihomo) to the core.
use std::collections::HashSet;
use routa_procsvc_proto::dns_endpoints::{doh, ip_port, valid_suffix};

use super::{resolve, resolve_chain_hop, DnsProtection, Exit, ExitKind, Model, ProxyProblem, Resolved};

/// A stable internal name because unknown DNS fragments may dial directly.
pub(crate) const DNS_EGRESS_ALIAS: &str = "__routa_dns__";

impl DnsProtection {
    pub fn problem(&self) -> Option<ProxyProblem> {
        if !self.enabled { return None; }
        if self.proxy_exit.as_ref().is_none_or(|id| id.0.trim().is_empty()) {
            return Some(ProxyProblem::DnsExitMissing);
        }
        if !doh(&self.proxy_doh) {
            return Some(ProxyProblem::DnsInvalidProxyDoh);
        }
        if !ip_port(&self.direct_dns) && !doh(&self.direct_dns) {
            return Some(ProxyProblem::DnsInvalidDirect);
        }
        if !ip_port(&self.bootstrap_dns) && !doh(&self.bootstrap_dns) {
            return Some(ProxyProblem::DnsInvalidBootstrap);
        }
        if self.direct_suffixes.len() > 256 {
            return Some(ProxyProblem::DnsTooManySuffixes);
        }
        let mut seen = HashSet::new();
        for s in &self.direct_suffixes {
            if !valid_suffix(s) { return Some(ProxyProblem::DnsInvalidSuffix); }
            if !seen.insert(s.to_ascii_lowercase()) { return Some(ProxyProblem::DnsDuplicateSuffix); }
        }
        None
    }
}

pub fn eligible_exit(model: &Model, exit: &Exit) -> bool {
    let ExitKind::Node { node } = &exit.kind else { return false };
    !exit.name.starts_with("__") &&
        (resolve_chain_hop(model, node).is_some() || matches!(resolve(model, node), Some(Resolved::Chain { .. })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_have_no_implicit_bootstrap_or_mihomo_options() {
        for ok in ["https://1.1.1.1/dns-query", "https://[2001:db8::1]:443/dns-query", "https://[::1]/dns-query"] {
            assert!(doh(ok), "{ok}");
        }
        for bad in ["http://1.1.1.1/dns-query", "https://dns.example/dns-query", "https://1.1.1.1/dns-query#DIRECT",
            "https://1.1.1.1/dns-query#skip-cert-verify=true", "https://1.1.1.1/dns-query?", "https://u@1.1.1.1/dns-query",
            "https://1.1.1.1/d%23", "https://127.1/dns-query", "https://::1/dns-query", "https://0.0.0.0/dns-query",
            "https://1.1.1.1:0/dns-query", "https://[fe80::1%1]/dns-query", "https://1.1.1.1/dns-query\n"] {
            assert!(!doh(bad), "{bad}");
        }
        for ok in ["::1", "127.0.0.1", "127.0.0.1:53", "[::1]:5353"] { assert!(ip_port(ok), "{ok}"); }
        for bad in ["dhcp://system", "system", "8.8.8.8#RULES", "dns.local:53", "0.0.0.0", "224.0.0.1", "1.2.3.4:0"] {
            assert!(!ip_port(bad), "{bad}");
        }
        for bad in ["", "*", "*.cn", "+.cn", "1.1.1.1", "cn#DIRECT", "geosite:cn", ".cn", "cn.", "-bad", "a..b"] {
            assert!(!valid_suffix(bad), "{bad}");
        }
        let mut p = DnsProtection { enabled: true, proxy_exit: Some(super::super::ExitId("n".into())), ..Default::default() };
        assert_eq!(p.problem(), None);
        p.direct_suffixes = vec!["cn".into(), "CN".into()];
        assert!(p.problem().is_some());
    }
}
