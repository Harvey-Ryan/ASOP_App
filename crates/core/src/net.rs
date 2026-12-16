//! Network host allowlist, enforced in one place.
//!
//! Every outgoing request in the app must pass [`Allowlist::check`] first.
//! The rules are deliberately strict:
//! - `https` only;
//! - no user name or password in the URL (`https://good@evil/` tricks);
//! - the host must be a DNS name, never an IP literal (v4, v6, decimal, hex);
//! - the host must equal an allowlisted name exactly, after the WHATWG URL
//!   parser has lower-cased and IDNA-encoded it. No wildcards, no suffix
//!   matching, no trailing dot;
//! - default port only.
//!
//! The ASOP server's public address is written in exactly one place,
//! [`ASOP_HOST`]; [`asop_allowlist`] is the list the app's HTTPS client uses.
//! This module opens no connections.

use std::fmt;
use url::{Host, Url};

/// The ASOP server's public host name (ASOP Terminal's production site). The
/// only place the app names it; everything else derives from it.
pub const ASOP_HOST: &str = "asop.f919.org";

/// `https://` + [`ASOP_HOST`]: the base the API client and the sign-in page
/// address are built from.
pub fn asop_origin() -> String {
    format!("https://{ASOP_HOST}")
}

/// The allowlist of the app's HTTPS client: the ASOP host and nothing else.
pub fn asop_allowlist() -> Allowlist {
    Allowlist::new([ASOP_HOST]).expect("ASOP_HOST is a plain DNS name")
}

/// Why a URL or allowlist entry was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// The string is not a valid absolute URL.
    InvalidUrl,
    /// Scheme other than `https`.
    NotHttps,
    /// URL carries a user name or password.
    UserInfo,
    /// Host is an IP address.
    IpLiteral,
    /// URL has no host.
    NoHost,
    /// Explicit non-default port.
    Port,
    /// Host is not on the allowlist.
    HostNotAllowed(String),
    /// An allowlist entry is not a plain lower-case DNS name.
    BadAllowlistEntry(String),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("invalid URL"),
            Self::NotHttps => f.write_str("only https is allowed"),
            Self::UserInfo => f.write_str("credentials in URL are not allowed"),
            Self::IpLiteral => f.write_str("IP address hosts are not allowed"),
            Self::NoHost => f.write_str("URL has no host"),
            Self::Port => f.write_str("non-default ports are not allowed"),
            Self::HostNotAllowed(h) => write!(f, "host '{h}' is not on the allowlist"),
            Self::BadAllowlistEntry(h) => write!(f, "bad allowlist entry '{h}'"),
        }
    }
}

impl std::error::Error for NetError {}

/// A fixed set of exact host names.
#[derive(Debug, Clone)]
pub struct Allowlist {
    hosts: Vec<String>,
    /// Tests only: plain `http://127.0.0.1:<port>` is also allowed. The field
    /// and its constructor do not exist outside `cargo test`, so production
    /// code cannot reach them.
    #[cfg(test)]
    loopback_port: Option<u16>,
}

impl Allowlist {
    /// Build an allowlist. Each entry must be a lower-case ASCII DNS name
    /// (IDNA already applied), with at least one dot, no trailing dot, and must
    /// not parse as an IP address.
    pub fn new<'a, I: IntoIterator<Item = &'a str>>(hosts: I) -> Result<Self, NetError> {
        let mut out = Vec::new();
        for h in hosts {
            if !is_plain_dns_name(h) {
                return Err(NetError::BadAllowlistEntry(h.to_owned()));
            }
            // Round-trip through the URL parser: it must come back unchanged
            // as a domain (rejects IPv4 forms such as "1.2.3.4" or "0x7f.1").
            let probe = Url::parse(&format!("https://{h}/")).map_err(|_| NetError::BadAllowlistEntry(h.to_owned()))?;
            match probe.host() {
                Some(Host::Domain(d)) if d == h => {}
                _ => return Err(NetError::BadAllowlistEntry(h.to_owned())),
            }
            if !out.iter().any(|x| x == h) {
                out.push(h.to_owned());
            }
        }
        Ok(Self {
            hosts: out,
            #[cfg(test)]
            loopback_port: None,
        })
    }

    /// Tests only: an allowlist that also accepts `http://127.0.0.1:<port>`
    /// (a mock server). Compiled only under `cargo test`.
    #[cfg(test)]
    pub(crate) fn loopback_for_tests(port: u16) -> Self {
        Self { hosts: Vec::new(), loopback_port: Some(port) }
    }

    /// Check a URL. Returns the parsed URL if it may be fetched.
    pub fn check(&self, raw: &str) -> Result<Url, NetError> {
        let url = Url::parse(raw).map_err(|_| NetError::InvalidUrl)?;
        #[cfg(test)]
        if let Some(port) = self.loopback_port {
            if url.scheme() == "http"
                && url.host() == Some(Host::Ipv4(std::net::Ipv4Addr::LOCALHOST))
                && url.port() == Some(port)
                && url.username().is_empty()
                && url.password().is_none()
            {
                return Ok(url);
            }
        }
        if url.scheme() != "https" {
            return Err(NetError::NotHttps);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(NetError::UserInfo);
        }
        let host = match url.host() {
            None => return Err(NetError::NoHost),
            Some(Host::Ipv4(_)) | Some(Host::Ipv6(_)) => return Err(NetError::IpLiteral),
            Some(Host::Domain(d)) => d.to_owned(),
        };
        // `Url` drops the port when it equals the scheme default (443).
        if url.port().is_some() {
            return Err(NetError::Port);
        }
        if self.hosts.contains(&host) {
            Ok(url)
        } else {
            Err(NetError::HostNotAllowed(host))
        }
    }

    /// The allowed host names.
    pub fn hosts(&self) -> &[String] {
        &self.hosts
    }
}

fn is_plain_dns_name(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reserved example names only (RFC 2606 / 6761); no real server addresses.
    fn list() -> Allowlist {
        Allowlist::new(["api.asop.example", "releases.example.org"]).unwrap()
    }

    fn refused(url: &str) -> NetError {
        list().check(url).expect_err(url)
    }

    #[test]
    fn allowed_hosts_pass() {
        let l = list();
        assert!(l.check("https://api.asop.example/api/desktop/v1/events?x=1").is_ok());
        assert!(l.check("https://releases.example.org/").is_ok());
        // Normalisation by the parser is fine: case and the explicit default port.
        assert!(l.check("HTTPS://API.ASOP.EXAMPLE/x").is_ok());
        assert!(l.check("https://api.asop.example:443/x").is_ok());
    }

    #[test]
    fn unknown_hosts_are_refused() {
        assert_eq!(refused("https://evil.example/"), NetError::HostNotAllowed("evil.example".into()));
        assert!(matches!(refused("https://asop.example/"), NetError::HostNotAllowed(_)));
        assert!(matches!(refused("https://example.org/"), NetError::HostNotAllowed(_)));
        assert!(matches!(refused("https://localhost/"), NetError::HostNotAllowed(_)));
    }

    #[test]
    fn ip_literals_are_refused() {
        for u in [
            "https://127.0.0.1/",
            "https://10.0.0.1/",
            "https://[::1]/",
            "https://[::ffff:127.0.0.1]/",
            "https://2130706433/",  // decimal 127.0.0.1
            "https://0x7f000001/",  // hex
            "https://0177.0.0.1/",  // octal
            "https://127.1/",       // short form
        ] {
            assert_eq!(refused(u), NetError::IpLiteral, "{u}");
        }
    }

    #[test]
    fn userinfo_tricks_are_refused() {
        for u in [
            "https://api.asop.example@evil.example/",
            "https://user:pass@api.asop.example/",
            "https://user@api.asop.example/",
            "https://:pass@api.asop.example/",
            "https://api.asop.example%40evil.example/",
        ] {
            let e = refused(u);
            assert!(matches!(e, NetError::UserInfo | NetError::InvalidUrl | NetError::HostNotAllowed(_)), "{u}: {e:?}");
        }
        assert_eq!(refused("https://api.asop.example@evil.example/"), NetError::UserInfo);
        // Backslash is a path separator for special schemes: host is evil.example.
        assert_eq!(
            refused("https://evil.example\\@api.asop.example/"),
            NetError::HostNotAllowed("evil.example".into())
        );
    }

    #[test]
    fn non_https_is_refused() {
        for u in [
            "http://api.asop.example/",
            "ws://api.asop.example/",
            "wss://api.asop.example/",
            "ftp://api.asop.example/",
            "file:///C:/Windows/win.ini",
            "data:text/plain,hi",
            "javascript:alert(1)",
            "//api.asop.example/",
            "api.asop.example/path",
        ] {
            let e = refused(u);
            assert!(matches!(e, NetError::NotHttps | NetError::InvalidUrl), "{u}: {e:?}");
        }
    }

    #[test]
    fn lookalike_hosts_are_refused() {
        for u in [
            "https://api.asop.example.evil.example/", // allowed name as prefix
            "https://evilapi.asop.example/",          // suffix glued on
            "https://x.api.asop.example/",            // subdomain: no wildcards
            "https://api-asop.example/",
            "https://api.asop.examp1e/",
            "https://api.asop.example./",             // trailing dot
            "https://api.asоp.example/",              // Cyrillic 'о' (U+043E)
            "https://аpi.asop.example/",              // Cyrillic 'а' (U+0430)
            "https://api.asop.example%2eevil.example/",
        ] {
            let e = refused(u);
            assert!(matches!(e, NetError::HostNotAllowed(_) | NetError::InvalidUrl), "{u}: {e:?}");
        }
        // The homoglyph is punycoded, so it can never equal the ASCII entry.
        match refused("https://api.asоp.example/") {
            NetError::HostNotAllowed(h) => assert!(h.contains("xn--"), "{h}"),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn non_default_ports_are_refused() {
        assert_eq!(refused("https://api.asop.example:8443/"), NetError::Port);
        assert_eq!(refused("https://api.asop.example:80/"), NetError::Port);
    }

    #[test]
    fn bad_allowlist_entries_are_rejected() {
        for h in ["", "localhost", "127.0.0.1", "0x7f.1", "Api.Asop.Example", "api.asop.example.", "*.asop.example", "a..b", "-a.example", "api.asоp.example", "user@a.example", "a.example:443"] {
            assert!(Allowlist::new([h]).is_err(), "{h:?} accepted");
        }
        let l = Allowlist::new(["a.example", "a.example"]).unwrap();
        assert_eq!(l.hosts(), ["a.example".to_string()]);
        assert!(Allowlist::new([]).unwrap().check("https://a.example/").is_err());
    }

    #[test]
    fn asop_allowlist_is_exactly_the_asop_host() {
        let l = asop_allowlist();
        assert_eq!(l.hosts(), [ASOP_HOST.to_string()]);
        assert!(l.check(&format!("{}/api/desktop/me", asop_origin())).is_ok());
        assert!(l.check(&format!("http://{ASOP_HOST}/")).is_err());
        assert!(l.check(&format!("https://www.{ASOP_HOST}/")).is_err());
        // The production list never lets loopback through, test port or not.
        for u in ["http://127.0.0.1:8080/", "https://127.0.0.1/", "http://localhost/"] {
            assert!(l.check(u).is_err(), "{u}");
        }
    }

    #[test]
    fn loopback_test_list_allows_only_its_port() {
        let l = Allowlist::loopback_for_tests(4567);
        assert!(l.check("http://127.0.0.1:4567/api").is_ok());
        assert!(l.check("http://127.0.0.1:4568/api").is_err());
        assert!(l.check("http://u@127.0.0.1:4567/api").is_err());
        assert!(l.check(&format!("{}/", asop_origin())).is_err());
    }
}
