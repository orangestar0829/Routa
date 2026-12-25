//! Canonical literal DNS endpoints and domain suffixes accepted by both the desktop and service.
use std::net::{IpAddr, SocketAddr};

fn usable_ip(ip: IpAddr) -> bool {
    !ip.is_unspecified() && !ip.is_multicast()
}

pub fn ip_port(s: &str) -> bool {
    s.parse::<IpAddr>().is_ok_and(usable_ip)
        || s.parse::<SocketAddr>().is_ok_and(|a| a.port() > 0 && usable_ip(a.ip()) && !s.contains('%'))
}

/// Strict, literal authority rather than URL-normalized host (reject ambiguous
/// integer/hex IPv4 spellings). No URL credentials, query, percent encodings,
/// fragments, whitespace, or controls. Port omission means standard HTTPS.
pub fn doh(s: &str) -> bool {
    let Some((authority, path)) = s.strip_prefix("https://").and_then(|v| v.split_once('/')) else {
        return false;
    };
    if s.len() > 1024 || path.is_empty() || !path.bytes().all(|b|
        b.is_ascii_alphanumeric() || b"/-._~".contains(&b))
    {
        return false;
    }
    let literal = authority.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    if literal.is_some_and(|h| h.parse::<std::net::Ipv6Addr>().is_ok_and(|ip| usable_ip(ip.into()))) {
        return true;
    }
    authority.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| usable_ip(ip.into()))
        || authority.parse::<SocketAddr>().is_ok_and(|a| a.port() > 0 && usable_ip(a.ip()) && !authority.contains('%'))
}

pub fn valid_suffix(s: &str) -> bool {
    !s.is_empty() && s.len() <= 253 && s.parse::<IpAddr>().is_err() &&
        s.split('.').all(|label| !label.is_empty() && label.len() <= 63 &&
            !label.starts_with('-') && !label.ends_with('-') &&
            label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}
