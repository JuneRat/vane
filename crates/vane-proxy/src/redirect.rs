//! Redirect safety (architecture.md §4 #5): a `Location` handed to clients must
//! be an absolute `http(s)` URL whose host is not loopback, unspecified,
//! link-local, multicast or otherwise non- routable — a compromised or buggy
//! upstream must never turn the proxy into an internal-network redirector.

use std::net::IpAddr;

/// Why a `Location` was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedirectError {
    /// Not an absolute URL (or contains characters a header cannot carry:
    /// control chars, whitespace, non-ASCII — the URL must be percent-encoded).
    #[error("location is not a valid absolute URL: {0:?}")]
    NotAbsolute(String),
    /// Scheme other than `http`/`https`.
    #[error("location scheme must be http or https: {0:?}")]
    BadScheme(String),
    /// Missing host.
    #[error("location has no host")]
    NoHost,
    /// Host literal is loopback / unspecified / link-local / multicast / documentation.
    #[error("location host is not publicly routable: {0}")]
    NonRoutable(IpAddr),
    /// `localhost` / `*.localhost`.
    #[error("location host is localhost")]
    Localhost,
}

/// Validate a `Location` header value.
pub fn validate_location(location: &str) -> Result<(), RedirectError> {
    // Reject anything a `HeaderValue` cannot carry byte-for-byte (control
    // characters, whitespace, non-ASCII: a URL must already be percent-encoded),
    // over-long values and empty authorities (`http:///x` is silently "fixed"
    // by the URL parser). Otherwise a later header build would fail.
    if !location.chars().all(|c| c.is_ascii_graphic())
        || location.len() > 8192
        || location.contains(":///")
    {
        return Err(RedirectError::NotAbsolute(location.to_owned()));
    }
    let url =
        url::Url::parse(location).map_err(|_| RedirectError::NotAbsolute(location.to_owned()))?;
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(RedirectError::BadScheme(other.to_owned())),
    }
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or(RedirectError::NoHost)?;
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err(RedirectError::Localhost);
    }
    // Host literals are checked directly; DNS names are left to the resolver
    // (the netdisk CDN hostnames are public by construction).
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>()
        && !is_routable(ip)
    {
        return Err(RedirectError::NonRoutable(ip));
    }
    Ok(())
}

fn is_routable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_private()
                || v4.is_documentation()
                || v4.octets()[0] == 0)
        }
        IpAddr::V6(v6) => {
            // IPv4-mapped (`::ffff:a.b.c.d`) is checked as the IPv4 address it
            // denotes, otherwise `[::ffff:127.0.0.1]` would slip past.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_routable(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (s[0] & 0xffc0) == 0xfe80 /* link-local */ || (s[0] & 0xfe00) == 0xfc00 /* unique local */ || (s[0] == 0x2001 && s[1] == 0xdb8)/* documentation */)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_public_http_and_https() {
        validate_location("https://cdnfhnfile.115cdn.net/x.mkv?t=1&u=2").unwrap();
        validate_location("http://115cdn.net/a.mkv").unwrap();
    }

    #[test]
    fn rejects_internal_and_malformed() {
        for bad in [
            "http://127.0.0.1:8096/x",
            "http://[::1]/x",
            "http://localhost/x",
            "http://0.0.0.0/x",
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]/x",
            "http://[fc00::1]/x",
            "http://192.168.1.1/x",
            "http://10.0.0.1/x",
            "http://[::ffff:127.0.0.1]/x",
            "http://[::ffff:169.254.169.254]/latest/meta-data",
            "http://[::ffff:192.168.1.1]/x",
            "http://[::ffff:7f00:1]/x",
            "ftp://example.com/x",
            "/relative/path",
            "http:///no-host",
            "http://exa mple.com/x",
            "http://example.com/\r\nLocation: http://127.0.0.1/",
            "http://example.com/电影.mkv",
        ] {
            assert!(validate_location(bad).is_err(), "{bad} must be rejected");
        }
        assert!(matches!(
            validate_location("http://127.0.0.1/x"),
            Err(RedirectError::NonRoutable(_))
        ));
        assert!(matches!(
            validate_location("http://[::ffff:10.0.0.1]/x"),
            Err(RedirectError::NonRoutable(_))
        ));
        assert!(matches!(
            validate_location("ftp://x/y"),
            Err(RedirectError::BadScheme(_))
        ));
    }
}
