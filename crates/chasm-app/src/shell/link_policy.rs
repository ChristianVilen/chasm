//! Shared URL policy helpers used by terminal links, context menus, and
//! rendered chat links.

/// Returns `true` for URLs that refer to a machine-local address (`file://`,
/// `localhost`, `127.0.0.0/8`, `::1`, `::ffff:127.0.0.1`, or `0.0.0.0`) so
/// remote views never open them against the local desktop.
pub(crate) fn is_local_only_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return raw.trim_start().to_ascii_lowercase().starts_with("file:");
    };
    if parsed.scheme().eq_ignore_ascii_case("file") {
        return true;
    }
    match parsed.host() {
        Some(url::Host::Domain(host)) => {
            let h = host.trim_end_matches('.').to_ascii_lowercase();
            h == "localhost" || h.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
        None => false,
    }
}

/// Whether a link from a server opens on this machine: a web or mail
/// address that means the same here as there.
pub(crate) fn opens_from_remote(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto"))
        && !is_local_only_url(raw)
}

#[cfg(test)]
mod tests {
    use super::{is_local_only_url, opens_from_remote};

    #[test]
    fn remote_local_only_url_blocks_loopback_and_file_urls() {
        for local in [
            "file:///tmp/project/index.html",
            "http://localhost:3000/app",
            "http://sub.localhost:8080/",
            "http://127.0.0.1:5173/",
            "http://[::1]:4000/",
            "http://[::ffff:127.0.0.1]:3000/",
            "http://0.0.0.0:8000/",
        ] {
            assert!(is_local_only_url(local), "expected blocked: {local}");
            assert!(!opens_from_remote(local), "expected blocked: {local}");
        }
        for public in [
            "https://example.com/docs",
            "http://localhost.example/page",
            "https://github.com/org/repo",
        ] {
            assert!(!is_local_only_url(public), "expected allowed: {public}");
            assert!(opens_from_remote(public), "expected allowed: {public}");
        }
        assert!(opens_from_remote("mailto:someone@example.com"));
        for other in ["ssh://example.com", "vscode://file/tmp/x", "/tmp/x"] {
            assert!(!opens_from_remote(other), "expected blocked: {other}");
        }
    }
}
