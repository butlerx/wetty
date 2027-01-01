//! [`ServerConfig`]: where the server listens and what it serves.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use strum::{EnumString, IntoStaticStr};

use crate::models::Origin;

/// HTTP and terminal transport options.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub base: BasePath,
    pub listen: Listen,
    pub title: String,
    pub framing: Framing,
    pub ping_interval: Duration,
    pub ping_timeout: Duration,
    pub transport: Transport,
    pub origins: OriginPolicy,
    pub tls: Option<TlsConfig>,
    pub client: ClientFiles,
    pub assets: AssetMode,
    /// How long shutdown waits for open connections before dropping them.
    pub shutdown_timeout: Duration,
}

impl ServerConfig {
    /// The default heartbeat interval.
    pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_millis(3000);
    pub const DEFAULT_PING_TIMEOUT: Duration = Duration::from_millis(7000);
}

/// The URL path `WeTTY` is served under, without a trailing slash: `""` for the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasePath(String);

impl BasePath {
    /// Trims trailing slashes and makes sure the path starts with one.
    #[must_use]
    pub fn parse(base: &str) -> Self {
        let trimmed = base.trim_end_matches('/');
        match trimmed {
            "" => Self(String::new()),
            path if path.starts_with('/') => Self(path.to_owned()),
            path => Self(format!("/{path}")),
        }
    }

    /// `""` for the root, otherwise `/wetty`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path the index page is served at: `/` for the root.
    #[must_use]
    pub fn index(&self) -> &str {
        if self.0.is_empty() { "/" } else { &self.0 }
    }

    /// A path under the base: `join("/client")` is `/wetty/client`.
    #[must_use]
    pub fn join(&self, path: &str) -> String {
        format!("{}{path}", self.0)
    }

    /// `url` without this base in its path: under `/wetty`,
    /// `http://host/wetty/ssh/bob` is `http://host/ssh/bob`. A URL that isn't
    /// under the base is unchanged, since a proxy may have removed it.
    #[must_use]
    pub fn strip_from(&self, url: &str) -> String {
        let path = url
            .find("://")
            .and_then(|scheme| Some(scheme + 3 + url[scheme + 3..].find('/')?))
            .unwrap_or_default();
        let (origin, path) = url.split_at(path);
        path.strip_prefix(self.as_str())
            .filter(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
            .map_or_else(|| url.to_owned(), |rest| format!("{origin}{rest}"))
    }
}

/// Where the server listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    Tcp { host: String, port: u16 },
    Unix(PathBuf),
}

/// How the browser reaches its terminal: the `--transport` value, which the
/// page also passes to the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, EnumString, IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub enum Transport {
    /// A WebSocket, falling back to the event stream when one won't open.
    #[default]
    Auto,
    /// Only a WebSocket.
    WebSocket,
    /// Only the event stream and POSTs, for proxies that block `WebSockets`.
    #[strum(serialize = "sse")]
    EventStream,
}

/// Which sites may embed `WeTTY` in a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Framing {
    /// Only `WeTTY`'s own origin.
    SameOrigin,
    /// `WeTTY`'s own origin and these.
    Origins(Vec<Origin>),
    /// Any site.
    Any,
}

impl Framing {
    /// `allow_any` lets any site frame `WeTTY`; otherwise `ancestors` lists
    /// the sites that may, besides its own.
    ///
    /// # Errors
    /// [`super::ConfigError::InvalidFrameAncestor`] when an ancestor isn't an origin.
    pub fn new(allow_any: bool, ancestors: &[impl AsRef<str>]) -> Result<Self, super::ConfigError> {
        if allow_any {
            return Ok(Self::Any);
        }
        if ancestors.is_empty() {
            return Ok(Self::SameOrigin);
        }
        ancestors
            .iter()
            .map(|origin| {
                Origin::parse(origin.as_ref()).map_err(super::ConfigError::InvalidFrameAncestor)
            })
            .collect::<Result<_, _>>()
            .map(Self::Origins)
    }
}

/// Where the compiled client (`client/*` and `sw.js`) is.
#[derive(Debug, Clone)]
pub enum ClientFiles {
    /// The npm package's `build` directory.
    Directory(PathBuf),
    /// Inside the program: looks a file up by its path in `build`.
    Embedded(fn(&str) -> Option<EmbeddedFile>),
}

/// One file of an embedded client.
#[derive(Debug, Clone)]
pub struct EmbeddedFile {
    pub body: Cow<'static, [u8]>,
    pub content_type: String,
    pub sha256: [u8; 32],
}

/// Which client bundle the page loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetMode {
    Production,
    /// Also loads `dev.js`, which unregisters the service worker.
    Development,
}

/// PEM files for HTTPS.
#[derive(Debug, Clone)]
pub struct TlsConfig {
    pub key: PathBuf,
    pub cert: PathBuf,
}

/// The browser origins allowed to open a terminal.
#[derive(Debug, Clone)]
pub struct OriginPolicy {
    origins: HashSet<Origin>,
    missing: MissingOrigin,
}

/// What to do with a request that has no `Origin` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingOrigin {
    /// Allow it only as a same-origin request to an allowed host.
    SameOriginOnly,
    /// Allow it: for non-browser clients.
    Allow,
}

/// Why a request's origin was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OriginRefusal {
    #[error("This origin is not allowed to access the terminal")]
    NotAllowed,
    #[error("An allowed Origin header or same-origin fetch metadata is required")]
    Missing,
}

impl OriginPolicy {
    /// # Errors
    /// [`super::ConfigError`] when `origins` is empty or one isn't an origin.
    pub fn new<'a>(
        origins: impl IntoIterator<Item = &'a str>,
        missing: MissingOrigin,
    ) -> Result<Self, super::ConfigError> {
        let origins = origins
            .into_iter()
            .map(Origin::parse)
            .collect::<Result<HashSet<_>, _>>()?;
        if origins.is_empty() {
            return Err(super::ConfigError::NoAllowedOrigins);
        }
        Ok(Self { origins, missing })
    }

    /// The origins a browser on this machine uses to reach `WeTTY` on `port`,
    /// trusted when none are configured. A DNS-rebinding page still arrives
    /// with its own origin, so it is refused.
    #[must_use]
    pub fn loopback_origins(port: u16, tls: bool) -> Vec<String> {
        let scheme = if tls { "https" } else { "http" };
        ["localhost", "127.0.0.1", "[::1]"]
            .iter()
            .map(|host| format!("{scheme}://{host}:{port}"))
            .collect()
    }

    /// Decides a terminal request from its `Origin`, `Sec-Fetch-Site`, `Host`
    /// and `Referer`.
    ///
    /// # Errors
    /// [`OriginRefusal`] when the request may not open a terminal.
    pub fn check(
        &self,
        origin: Option<&str>,
        fetch_site: Option<&str>,
        host: Option<&str>,
        referer: Option<&str>,
    ) -> Result<(), OriginRefusal> {
        match origin {
            Some(origin) => Origin::parse(origin)
                .ok()
                .filter(|origin| self.origins.contains(origin))
                .map(|_| ())
                .ok_or(OriginRefusal::NotAllowed),
            None if self.missing == MissingOrigin::Allow => Ok(()),
            // Browsers can omit Origin on same-origin polling. DNS rebinding is also
            // same-origin, so Fetch Metadata alone isn't enough: pin the Host to the
            // configured origins rather than trust any Host.
            None => host
                .is_some_and(|host| match fetch_site {
                    Some(site) => site == "same-origin" && self.allows_host(host),
                    // Browsers send Fetch Metadata only to HTTPS and localhost.
                    // Elsewhere the Referer names the page. No page can set it to
                    // another site's, and WeTTY's `Referrer-Policy` keeps it from
                    // surviving a redirect through one.
                    None => referer.is_some_and(|referer| self.allows_page(referer, host)),
                })
                .then_some(())
                .ok_or(OriginRefusal::Missing),
        }
    }

    fn allows_host(&self, host: &str) -> bool {
        Self::origins_of(host).any(|origin| self.origins.contains(&origin))
    }

    /// Whether the page at `referer` has a configured origin, and is on `host`.
    fn allows_page(&self, referer: &str, host: &str) -> bool {
        Origin::from_url(referer).is_ok_and(|page| {
            self.origins.contains(&page) && Self::origins_of(host).any(|origin| origin == page)
        })
    }

    /// The origins a request to `host` may be for. A proxy's backend scheme
    /// needn't be the browser's, so there is one for each scheme.
    fn origins_of(host: &str) -> impl Iterator<Item = Origin> {
        // Host is an authority, not a URL: reject paths even though Origin accepts
        // a trailing slash.
        let host = host.parse::<http::uri::Authority>().ok();
        // Each scheme normalizes only its own default port; non-default ports
        // still have to match an explicitly configured origin.
        ["http", "https"]
            .into_iter()
            .filter_map(move |scheme| Origin::parse(&format!("{scheme}://{}", host.as_ref()?)).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigError;

    #[test]
    fn transports_are_read_and_written_by_their_exact_names() {
        for (transport, name) in [
            (Transport::Auto, "auto"),
            (Transport::WebSocket, "websocket"),
            (Transport::EventStream, "sse"),
        ] {
            assert_eq!(name.parse(), Ok(transport));
            assert_eq!(<&str>::from(transport), name);
        }
        for name in ["", "SSE", "WebSocket", "eventstream"] {
            assert!(name.parse::<Transport>().is_err(), "{name:?}");
        }
    }

    #[test]
    fn framing_follows_the_options() {
        let none: [&str; 0] = [];
        assert_eq!(Framing::new(false, &none).unwrap(), Framing::SameOrigin);
        assert_eq!(
            Framing::new(true, &["https://a.example"]).unwrap(),
            Framing::Any
        );
        assert_eq!(
            Framing::new(false, &["https://a.example"]).unwrap(),
            Framing::Origins(vec![Origin::parse("https://a.example").unwrap()])
        );
        assert!(matches!(
            Framing::new(false, &["*"]),
            Err(ConfigError::InvalidFrameAncestor(_))
        ));
        assert!(matches!(
            Framing::new(false, &["https://a.example/path"]),
            Err(ConfigError::InvalidFrameAncestor(_))
        ));
    }

    fn policy(missing: MissingOrigin) -> OriginPolicy {
        OriginPolicy::new(
            ["https://wetty.example.com", "http://localhost:3000"],
            missing,
        )
        .expect("valid policy")
    }

    #[test]
    fn base_paths_lose_trailing_slashes_and_gain_a_leading_one() {
        assert_eq!(BasePath::parse("/").as_str(), "");
        assert_eq!(BasePath::parse("").as_str(), "");
        assert_eq!(BasePath::parse("/wetty/").as_str(), "/wetty");
        assert_eq!(BasePath::parse("wetty").as_str(), "/wetty");
        assert_eq!(BasePath::parse("/").index(), "/");
        assert_eq!(BasePath::parse("/wetty").join("/client"), "/wetty/client");
    }

    #[test]
    fn the_base_is_stripped_from_urls_under_it() {
        for (base, url, stripped) in [
            ("/ssh/prod", "http://h/ssh/prod", "http://h"),
            ("/ssh/prod", "http://h/ssh/prod/", "http://h/"),
            ("/ssh/prod", "http://h/ssh/prod?host=a", "http://h?host=a"),
            ("/ssh/prod", "http://h/ssh/prod/ssh/bob", "http://h/ssh/bob"),
            (
                "/ssh/prod",
                "http://h/ssh/production",
                "http://h/ssh/production",
            ),
            ("/ssh/prod", "http://h/ssh/bob", "http://h/ssh/bob"),
            ("/", "http://h/ssh/bob", "http://h/ssh/bob"),
            ("/", "http://h", "http://h"),
        ] {
            assert_eq!(BasePath::parse(base).strip_from(url), stripped, "{url}");
        }
    }

    #[test]
    fn origin_refusals_implement_std_error_with_concrete_messages() {
        fn message(error: &impl std::error::Error) -> String {
            error.to_string()
        }
        assert_eq!(
            message(&OriginRefusal::NotAllowed),
            "This origin is not allowed to access the terminal"
        );
        assert_eq!(
            message(&OriginRefusal::Missing),
            "An allowed Origin header or same-origin fetch metadata is required"
        );
    }

    #[test]
    fn a_policy_needs_at_least_one_valid_origin() {
        assert!(matches!(
            OriginPolicy::new([], MissingOrigin::SameOriginOnly),
            Err(ConfigError::NoAllowedOrigins)
        ));
        assert!(matches!(
            OriginPolicy::new(["https://example.com/path"], MissingOrigin::SameOriginOnly),
            Err(ConfigError::InvalidOrigin(_))
        ));
    }

    #[test]
    fn loopback_origins_name_this_machine_on_the_port() {
        let policy = OriginPolicy::new(
            OriginPolicy::loopback_origins(3000, false)
                .iter()
                .map(String::as_str),
            MissingOrigin::SameOriginOnly,
        )
        .expect("valid policy");
        for origin in [
            "http://localhost:3000",
            "http://127.0.0.1:3000",
            "http://[::1]:3000",
        ] {
            assert_eq!(
                policy.check(Some(origin), None, None, None),
                Ok(()),
                "{origin}"
            );
        }
        for origin in [
            "http://evil.example:3000",
            "http://localhost:3001",
            "https://localhost:3000",
        ] {
            assert_eq!(
                policy.check(Some(origin), None, None, None),
                Err(OriginRefusal::NotAllowed),
                "{origin}"
            );
        }
        assert_eq!(
            OriginPolicy::loopback_origins(443, true)[0],
            "https://localhost:443"
        );
    }

    #[test]
    fn without_fetch_metadata_the_referer_must_be_an_allowed_page_on_the_host() {
        let policy = OriginPolicy::new(
            ["http://192.168.1.78:3030", "https://wetty.example.com"],
            MissingOrigin::SameOriginOnly,
        )
        .expect("valid policy");
        let check = |site, host, referer| policy.check(None, site, Some(host), referer);
        for (host, referer) in [
            ("192.168.1.78:3030", "http://192.168.1.78:3030/"),
            (
                "192.168.1.78:3030",
                "http://192.168.1.78:3030/ssh/bob?path=/srv",
            ),
            ("wetty.example.com:443", "https://wetty.example.com/wetty"),
        ] {
            assert_eq!(check(None, host, Some(referer)), Ok(()), "{referer}");
        }
        for (site, host, referer) in [
            (None, "192.168.1.78:3030", None),
            (None, "192.168.1.78:3030", Some("")),
            (None, "192.168.1.78:3030", Some("http://evil.example/")),
            (
                None,
                "192.168.1.78:3030",
                Some("http://192.168.1.78:3030.evil.example/"),
            ),
            (
                None,
                "192.168.1.78:3030",
                Some("http://192.168.1.78:3030@evil.example/"),
            ),
            (None, "192.168.1.78:3030", Some("http://192.168.1.78/")),
            (
                None,
                "192.168.1.78:3030",
                Some("https://wetty.example.com/"),
            ),
            // DNS rebinding: the page and the host agree, but aren't allowed.
            (
                None,
                "rebound.evil.example:3030",
                Some("http://rebound.evil.example:3030/"),
            ),
            // What the browser says outranks the Referer.
            (
                Some("cross-site"),
                "192.168.1.78:3030",
                Some("http://192.168.1.78:3030/"),
            ),
        ] {
            assert_eq!(
                check(site, host, referer),
                Err(OriginRefusal::Missing),
                "{host} {referer:?}"
            );
        }
    }

    #[test]
    fn listed_origins_are_allowed_in_any_case() {
        let policy = policy(MissingOrigin::SameOriginOnly);
        assert_eq!(
            policy.check(Some("https://wetty.example.com"), None, None, None),
            Ok(())
        );
        assert_eq!(
            policy.check(Some("HTTPS://WETTY.example.com"), None, None, None),
            Ok(())
        );
        assert_eq!(
            policy.check(Some("http://localhost:3000"), None, None, None),
            Ok(())
        );
    }

    #[test]
    fn unlisted_or_malformed_origins_are_refused() {
        let policy = policy(MissingOrigin::Allow);
        for origin in [
            "https://evil.example.com",
            "http://wetty.example.com",
            "http://localhost:3001",
            "null",
            "https://wetty.example.com/path",
            "https://user@wetty.example.com",
        ] {
            assert_eq!(
                policy.check(Some(origin), None, None, None),
                Err(OriginRefusal::NotAllowed),
                "{origin}"
            );
        }
    }

    #[test]
    fn a_missing_origin_needs_same_origin_fetch_metadata_and_an_allowed_host() {
        let policy = policy(MissingOrigin::SameOriginOnly);
        assert_eq!(
            policy.check(None, Some("same-origin"), Some("localhost:3000"), None),
            Ok(())
        );
        assert_eq!(
            policy.check(None, Some("same-origin"), Some("Wetty.Example.com"), None),
            Ok(())
        );
        assert_eq!(
            policy.check(
                None,
                Some("same-origin"),
                Some("rebound.attacker.com"),
                None
            ),
            Err(OriginRefusal::Missing)
        );
        assert_eq!(
            policy.check(None, Some("cross-site"), Some("localhost:3000"), None),
            Err(OriginRefusal::Missing)
        );
        assert_eq!(
            policy.check(None, None, Some("localhost:3000"), None),
            Err(OriginRefusal::Missing)
        );
        assert_eq!(
            policy.check(None, Some("same-origin"), None, None),
            Err(OriginRefusal::Missing)
        );
    }

    #[test]
    fn a_missing_origin_matches_default_ports_for_each_allowed_scheme() {
        for (origin, host) in [
            ("https://wetty.example.com", "wetty.example.com:443"),
            ("http://wetty.example.com", "wetty.example.com:80"),
            ("https://wetty.example.com:443", "WETTY.example.com:443"),
            ("http://wetty.example.com:80", "WETTY.example.com:80"),
            ("https://wetty.example.com", "wetty.example.com:0443"),
            ("https://[::1]", "[::1]:443"),
            ("http://[::1]", "[::1]:80"),
            ("https://wetty.example.com:8443", "wetty.example.com:8443"),
        ] {
            let policy =
                OriginPolicy::new([origin], MissingOrigin::SameOriginOnly).expect("valid policy");
            assert_eq!(
                policy.check(None, Some("same-origin"), Some(host), None),
                Ok(()),
                "{origin} with Host {host}"
            );
            for fetch_site in [None, Some("same-site"), Some("cross-site"), Some("none")] {
                assert_eq!(
                    policy.check(None, fetch_site, Some(host), None),
                    Err(OriginRefusal::Missing),
                    "{origin} with Host {host} and Fetch Metadata {fetch_site:?}"
                );
            }
            for origin in ["null", "https://evil.example.com"] {
                assert_eq!(
                    policy.check(Some(origin), Some("same-origin"), Some(host), None),
                    Err(OriginRefusal::NotAllowed),
                    "{origin} with Host {host}"
                );
            }
        }
    }

    #[test]
    fn a_missing_origin_preserves_scheme_specific_and_non_default_ports() {
        for (origin, host) in [
            ("https://wetty.example.com", "wetty.example.com:80"),
            ("http://wetty.example.com", "wetty.example.com:443"),
            ("https://wetty.example.com", "wetty.example.com:8443"),
            ("http://wetty.example.com", "wetty.example.com:8080"),
            ("https://wetty.example.com:8443", "wetty.example.com"),
            ("https://wetty.example.com:8443", "wetty.example.com:443"),
            ("https://wetty.example.com:80", "wetty.example.com"),
            ("http://wetty.example.com:443", "wetty.example.com"),
            ("https://[::1]", "[::1]:80"),
        ] {
            let policy =
                OriginPolicy::new([origin], MissingOrigin::SameOriginOnly).expect("valid policy");
            assert_eq!(
                policy.check(None, Some("same-origin"), Some(host), None),
                Err(OriginRefusal::Missing),
                "{origin} with Host {host}"
            );
        }
    }

    #[test]
    fn a_missing_origin_refuses_malformed_host_authorities() {
        let policy = policy(MissingOrigin::SameOriginOnly);
        for host in [
            "",
            "wetty.example.com/",
            "wetty.example.com/path",
            "wetty.example.com?query",
            "wetty.example.com#fragment",
            "user@wetty.example.com",
            "wetty.example.com\\evil",
            " wetty.example.com",
            "wetty.example.com,evil.example.com",
            "wetty.example.com:invalid",
            "wetty.example.com:65536",
        ] {
            assert_eq!(
                policy.check(None, Some("same-origin"), Some(host), None),
                Err(OriginRefusal::Missing),
                "Host {host:?}"
            );
        }
    }

    #[test]
    fn a_missing_origin_is_allowed_when_configured() {
        assert_eq!(
            policy(MissingOrigin::Allow).check(None, None, None, None),
            Ok(())
        );
    }
}
