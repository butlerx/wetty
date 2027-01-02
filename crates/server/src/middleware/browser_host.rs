//! The host the browser asked for, whatever the proxy put in `Host`.

use http::header::HOST;
use http::uri::Authority;
use http::{HeaderMap, Uri};

use crate::config::{AuthConfig, AuthMode, ProxyPeers};

const X_FORWARDED_HOST: &str = "x-forwarded-host";

/// `Host`, or `X-Forwarded-Host` from a trusted proxy that sends `localhost`
/// for every Unix socket, as Tailscale Serve does.
///
/// HTTP/2 has no `Host`: browsers send `:authority`, which ends up in `uri`.
///
/// Only the sign-in proxy can open the socket, and a proxy that keeps the
/// browser's `Host` is never overridden.
pub(super) fn browser_host<'a>(
    auth: &AuthConfig,
    uri: &'a Uri,
    headers: &'a HeaderMap,
) -> Option<&'a str> {
    let host = match headers.get(HOST) {
        Some(host) => host.to_str().ok()?,
        None => uri.authority()?.as_str(),
    };
    let rewritten = auth.mode == AuthMode::Proxy
        && auth.proxy_peers == ProxyPeers::UnixSocket
        && host == "localhost";
    if !rewritten {
        return Some(host);
    }
    let mut forwarded = headers.get_all(X_FORWARDED_HOST).iter();
    match (forwarded.next(), forwarded.next()) {
        (Some(only), None) => only
            .to_str()
            .ok()
            .filter(|host| host.parse::<Authority>().is_ok()),
        (None, _) => Some(host),
        // Whoever added the second didn't replace the browser's own.
        (Some(_), Some(_)) => None,
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderName, HeaderValue};

    use super::*;

    fn host(
        mode: AuthMode,
        proxy_peers: ProxyPeers,
        host: &'static str,
        forwarded: &[&'static str],
    ) -> Option<String> {
        let auth = AuthConfig {
            mode,
            proxy_peers,
            ..AuthConfig::default()
        };
        let mut headers = HeaderMap::from_iter([(HOST, HeaderValue::from_static(host))]);
        headers.extend(forwarded.iter().map(|value| {
            (
                HeaderName::from_static(X_FORWARDED_HOST),
                HeaderValue::from_static(value),
            )
        }));
        browser_host(&auth, &Uri::from_static("/"), &headers).map(str::to_owned)
    }

    #[test]
    fn the_forwarded_host_counts_only_where_a_trusted_proxy_hid_the_real_one() {
        let (proxy, unix) = (AuthMode::Proxy, ProxyPeers::UnixSocket);
        let forwarded = ["wetty.example.ts.net"];
        let seen = |mode, peers, sent| host(mode, peers, sent, &forwarded);
        assert_eq!(
            seen(proxy, unix, "localhost").as_deref(),
            Some("wetty.example.ts.net")
        );
        for (mode, peers, sent) in [
            (proxy, unix, "evil.example"),
            (proxy, ProxyPeers::Addresses, "localhost"),
            (AuthMode::Disabled, unix, "localhost"),
        ] {
            assert_eq!(seen(mode, peers, sent).as_deref(), Some(sent));
        }
    }

    #[test]
    fn http2_names_the_host_in_the_uri() {
        let auth = AuthConfig::default();
        let uri = Uri::from_static("https://wetty.example.com:8443/events");
        let mut headers = HeaderMap::new();
        assert_eq!(
            browser_host(&auth, &uri, &headers),
            Some("wetty.example.com:8443")
        );
        assert_eq!(browser_host(&auth, &Uri::from_static("/"), &headers), None);
        headers.insert(HOST, HeaderValue::from_static("other.example.com"));
        assert_eq!(
            browser_host(&auth, &uri, &headers),
            Some("other.example.com")
        );
    }

    #[test]
    fn an_absent_forwarded_host_changes_nothing_and_an_ambiguous_one_is_refused() {
        let seen = |forwarded: &[&'static str]| {
            host(
                AuthMode::Proxy,
                ProxyPeers::UnixSocket,
                "localhost",
                forwarded,
            )
        };
        assert_eq!(seen(&[]).as_deref(), Some("localhost"));
        for forwarded in [&["a.example", "b.example"][..], &["a.example, b.example"]] {
            assert_eq!(seen(forwarded), None, "{forwarded:?}");
        }
    }
}
