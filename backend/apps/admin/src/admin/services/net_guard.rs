//! The SSRF defense line for outbound URLs (fail-closed) — same source as
//! the reference RenderPdf sanitization chain (isBlockedPrintHost /
//! isBlockedPrintIP). The HTTP node (agent-orchestrated outbound) and
//! RenderPdf (the ⑦ security batch) share one adjudication face: a scheme
//! whitelist + host literal/suffix checks + per-IP post-resolution review
//! for private/loopback/link-local/metadata ranges.
//! The same TOCTOU window between resolution and request (DNS rebinding)

/// Host literal/suffix checks: localhost and its subdomains, .local
pub fn is_blocked_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
    {
        return true;
    }
    match h.parse::<std::net::IpAddr>() {
        Ok(ip) => is_blocked_ip(&ip),
        Err(_) => false,
    }
}

/// IP-layer checks: loopback / private / link-local (unicast + multicast) /
/// unspecified / multicast + CGNAT (100.64.0.0/10 — some cloud metadata and
pub fn is_blocked_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // fe80::/10 link-local (is_unicast_link_local only stabilized in
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// The http-node outbound URL check: parse → scheme whitelist (http/https)
/// → host literal/suffix → per-IP review after resolution. Resolution
/// failure is fail-closed too ("could not look up" is not a pass).
pub fn validate_outbound_url(raw: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(raw).map_err(|_| format!("invalid outbound url {raw:?}"))?;
    if u.host_str().unwrap_or_default().is_empty() {
        return Err(format!("invalid outbound url {raw:?}"));
    }
    let scheme = u.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("blocked outbound url scheme {scheme:?}"));
    }
    let host = u.host_str().unwrap_or_default().to_string();
    if is_blocked_host(&host) {
        return Err(format!(
            "blocked outbound host {host:?} (private/loopback/metadata)"
        ));
    }
    if host.parse::<std::net::IpAddr>().is_err() {
        // Domains: per-IP review after resolution (the reference net.LookupIP
        use std::net::ToSocketAddrs as _;
        let addrs: Vec<std::net::SocketAddr> = (host.as_str(), 80)
            .to_socket_addrs()
            .map_err(|_| format!("cannot resolve outbound host {host:?}"))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("cannot resolve outbound host {host:?}"));
        }
        for a in &addrs {
            if is_blocked_ip(&a.ip()) {
                return Err(format!(
                    "blocked outbound host {host:?} (resolves to private address)"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_literal_and_suffix_rules() {
        assert!(is_blocked_host("localhost"));
        assert!(is_blocked_host("api.localhost"));
        assert!(is_blocked_host("printer.local"));
        assert!(is_blocked_host("svc.internal"));
        assert!(is_blocked_host("127.0.0.1"));
        assert!(is_blocked_host("169.254.169.254"));
        assert!(is_blocked_host("10.0.0.5"));
        assert!(is_blocked_host("192.168.1.1"));
        assert!(is_blocked_host("172.16.0.9"));
        assert!(is_blocked_host("100.77.12.3")); // CGNAT
        assert!(is_blocked_host("::1"));
        assert!(is_blocked_host("LOCALHOST")); // case-normalized
        assert!(is_blocked_host("localhost.")); // trailing dot normalized
        assert!(!is_blocked_host("example.com"));
        assert!(!is_blocked_host("8.8.8.8"));
        assert!(!is_blocked_host("notlocalhost")); // dot-adjacent text is not a suffix match
    }

    #[test]
    fn ip_boundary_edges() {
        // CGNAT bounds: 100.63 passes, 100.64 blocks, 100.127 is the last blocked, 100.128 is out
        assert!(!is_blocked_ip(&"100.63.255.255".parse().unwrap()));
        assert!(is_blocked_ip(&"100.64.0.0".parse().unwrap()));
        assert!(is_blocked_ip(&"100.127.255.255".parse().unwrap()));
        assert!(!is_blocked_ip(&"100.128.0.0".parse().unwrap()));
        // v6 link-local fe80::/10: fe80 and febf both blocked, fec0 is out
        assert!(is_blocked_ip(&"fe80::1".parse().unwrap()));
        assert!(is_blocked_ip(&"febf::1".parse().unwrap()));
        assert!(!is_blocked_ip(&"fec0::1".parse().unwrap()));
        // v6 loopback / unspecified / multicast
        assert!(is_blocked_ip(&"::1".parse().unwrap()));
        assert!(is_blocked_ip(&"::".parse().unwrap()));
        assert!(is_blocked_ip(&"ff02::1".parse().unwrap()));
        // Public internet passes
        assert!(!is_blocked_ip(&"8.8.8.8".parse().unwrap()));
        assert!(!is_blocked_ip(&"2606:4700::1".parse().unwrap()));
    }

    #[test]
    fn outbound_url_rules_fail_closed() {
        // Loopback / metadata / private / scheme / intranet suffix
        for raw in [
            "http://127.0.0.1/x",
            "http://localhost/x",
            "http://[::1]/x",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.5/x",
            "http://192.168.1.1/x",
            "http://172.16.0.9/x",
            "ftp://example.com/file",
            "http://api.internal/x",
            "not-a-url",
        ] {
            assert!(validate_outbound_url(raw).is_err(), "{raw} must be blocked");
        }
        let err = validate_outbound_url("ftp://example.com/file").unwrap_err();
        assert!(err.contains("scheme"));
        let err = validate_outbound_url("http://api.internal/x").unwrap_err();
        assert!(err.contains("blocked outbound host"));
        // An unresolvable domain: fail-closed (resolution failure counts as a denial)
        assert!(validate_outbound_url("http://this-host-does-not-exist.invalid/x").is_err());
    }
}
