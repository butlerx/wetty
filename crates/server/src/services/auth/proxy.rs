//! Which proxies may say who is signing in, and what they say.

use std::net::{IpAddr, SocketAddr};

use http::HeaderMap;

use super::visit::Identity;
use crate::config::auth::{AuthConfig, AuthMode, ProxyPeers};

const MAX_USERNAME_BYTES: usize = 256;
/// Only this header carries proxy identity, and only at login from a trusted
/// peer or over a Unix socket. `X-Forwarded-For` is never consulted.
pub const PROXY_IDENTITY_HEADER: &str = "remote-user";

/// Why a sign-in was refused. For the log only: the browser learns nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum LoginRefusal {
    #[error("sign-in is turned off (server.auth.mode is disabled)")]
    Disabled,
    #[error("{0} is not a trusted proxy: if it is yours, add it to server.auth.trustedProxies")]
    UntrustedPeer(IpAddr),
    #[error(
        "{0} is a loopback address, which is never trusted: connect the proxy over a Unix socket (server.socket)"
    )]
    LoopbackPeer(IpAddr),
    #[error("the connection's address is unknown, so its proxy can't be trusted")]
    UnknownPeer,
    #[error("the proxy sent no Remote-User header")]
    MissingIdentity,
    #[error("the proxy sent more than one Remote-User header: it must replace the browser's own")]
    RepeatedIdentity,
    #[error(
        "the proxy's Remote-User header isn't a usable name: send 1 to {MAX_USERNAME_BYTES} bytes of printable ASCII without spaces around it"
    )]
    InvalidIdentity,
}

/// Who the proxy at `peer` says is signing in, if that proxy is trusted.
pub(super) fn proxy_identity(
    config: &AuthConfig,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Result<Identity, LoginRefusal> {
    if config.mode == AuthMode::Disabled {
        return Err(LoginRefusal::Disabled);
    }
    // A dual-stack listener reports an IPv4 peer as `::ffff:10.0.0.5`.
    match peer.map(|peer| peer.ip().to_canonical()) {
        None if config.proxy_peers == ProxyPeers::UnixSocket => {}
        None => return Err(LoginRefusal::UnknownPeer),
        // Any local user can connect from loopback, so it identifies no proxy.
        Some(ip) if ip.is_loopback() => {
            return Err(LoginRefusal::LoopbackPeer(ip));
        }
        Some(ip)
            if config
                .trusted_proxies
                .iter()
                .any(|proxy| proxy.to_canonical() == ip) => {}
        Some(ip) => return Err(LoginRefusal::UntrustedPeer(ip)),
    }
    let mut identities = headers.get_all(PROXY_IDENTITY_HEADER).iter();
    let identity = identities.next().ok_or(LoginRefusal::MissingIdentity)?;
    if identities.next().is_some() {
        return Err(LoginRefusal::RepeatedIdentity);
    }
    identity
        .to_str()
        .ok()
        .filter(|username| valid_username(username))
        .map(|username| Identity {
            username: username.to_owned(),
        })
        .ok_or(LoginRefusal::InvalidIdentity)
}

fn valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= MAX_USERNAME_BYTES
        && username.trim() == username
        && !username.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use http::HeaderValue;

    use super::*;
    use crate::services::auth::testing::{bearer, named, service, with_config};
    use crate::services::auth::{AuthError, AuthService};

    fn peer(ip: Ipv4Addr, port: u16) -> SocketAddr {
        SocketAddr::from((ip, port))
    }

    #[tokio::test]
    async fn proxy_trust_uses_only_the_actual_configured_peer() {
        let trusted = Ipv4Addr::new(10, 1, 2, 3);
        let untrusted = Ipv4Addr::new(10, 9, 8, 7);
        let service = AuthService::new(AuthConfig {
            mode: AuthMode::Proxy,
            trusted_proxies: vec![trusted.into()],
            ..AuthConfig::default()
        });
        let mut headers = HeaderMap::new();
        headers.insert(
            PROXY_IDENTITY_HEADER,
            HeaderValue::from_static("proxy-alice"),
        );
        headers.insert("x-forwarded-for", HeaderValue::from_static("10.1.2.3"));
        for socket in [None, Some(peer(untrusted, 42))] {
            assert_eq!(
                service.login(&headers, socket).expect_err("forged proxy"),
                AuthError::Unauthorized
            );
        }
        assert_eq!(
            service
                .authorize(&headers)
                .expect_err("identity headers cannot authorize"),
            AuthError::Unauthorized
        );
        let result = service
            .login(&headers, Some(peer(trusted, 42)))
            .expect("trusted proxy");
        assert_eq!(result.username, "proxy-alice");
        assert_eq!(
            service
                .authorize(&bearer(&result.token))
                .expect("own issued token")
                .identity()
                .username,
            "proxy-alice"
        );
    }

    #[test]
    fn a_trusted_proxy_is_known_by_its_ipv4_and_its_ipv4_mapped_address() {
        let plain = Ipv4Addr::new(10, 1, 2, 3);
        let mapped = plain.to_ipv6_mapped();
        for (trusted, from) in [
            (IpAddr::from(plain), IpAddr::from(mapped)),
            (mapped.into(), plain.into()),
            (mapped.into(), mapped.into()),
        ] {
            let service = AuthService::new(AuthConfig {
                mode: AuthMode::Proxy,
                trusted_proxies: vec![trusted],
                ..AuthConfig::default()
            });
            let login = service.login(&named("alice"), Some(SocketAddr::new(from, 42)));
            assert_eq!(login.expect("the trusted proxy").username, "alice");
            let stranger = Ipv4Addr::new(10, 1, 2, 4).to_ipv6_mapped();
            assert!(
                service
                    .login(&named("alice"), Some(SocketAddr::new(stranger.into(), 42)))
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn loopback_peers_never_assert_an_identity_but_a_unix_listener_may() {
        let mapped = Ipv4Addr::LOCALHOST.to_ipv6_mapped();
        let loopback = [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(mapped),
        ];
        let headers = HeaderMap::from_iter([(
            http::HeaderName::from_static(PROXY_IDENTITY_HEADER),
            HeaderValue::from_static("root"),
        )]);
        let tcp = AuthService::new(AuthConfig {
            mode: AuthMode::Proxy,
            trusted_proxies: loopback.to_vec(),
            ..AuthConfig::default()
        });
        for ip in loopback {
            assert_eq!(
                tcp.login(&headers, Some(SocketAddr::new(ip, 42)))
                    .expect_err("any local user could send this"),
                AuthError::Unauthorized
            );
        }
        let unix = with_config(AuthConfig {
            mode: AuthMode::Proxy,
            proxy_peers: ProxyPeers::UnixSocket,
            ..AuthConfig::default()
        });
        let login = unix
            .login(&headers, None)
            .expect("only the proxy can open the socket");
        assert_eq!(login.username, "root");
    }

    #[test]
    fn a_missing_or_ambiguous_proxy_identity_is_refused() {
        let service = service();
        let mut headers = HeaderMap::new();
        assert_eq!(
            service.login(&headers, None).expect_err("no identity"),
            AuthError::Unauthorized
        );
        headers.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("alice"));
        headers.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
        assert_eq!(
            service.login(&headers, None).expect_err("two identities"),
            AuthError::Unauthorized
        );
    }

    #[test]
    fn refused_sign_ins_tell_the_operator_why() {
        let trusted: IpAddr = Ipv4Addr::new(192, 0, 2, 1).into();
        let service = AuthService::new(AuthConfig {
            mode: AuthMode::Proxy,
            trusted_proxies: vec![trusted],
            ..AuthConfig::default()
        });
        let stranger: IpAddr = Ipv4Addr::new(192, 0, 2, 9).into();
        let local: IpAddr = Ipv4Addr::LOCALHOST.into();
        let mut twice = named("alice");
        twice.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
        for (headers, from, refusal) in [
            (
                named("alice"),
                Some(stranger),
                LoginRefusal::UntrustedPeer(stranger),
            ),
            (
                named("alice"),
                Some(local),
                LoginRefusal::LoopbackPeer(local),
            ),
            (named("alice"), None, LoginRefusal::UnknownPeer),
            (
                HeaderMap::new(),
                Some(trusted),
                LoginRefusal::MissingIdentity,
            ),
            (twice, Some(trusted), LoginRefusal::RepeatedIdentity),
            (named(""), Some(trusted), LoginRefusal::InvalidIdentity),
        ] {
            let peer = from.map(|ip| SocketAddr::new(ip, 4000));
            assert_eq!(
                proxy_identity(service.config(), &headers, peer).expect_err("refused"),
                refusal
            );
            assert_eq!(
                service.login(&headers, peer).expect_err("refused"),
                AuthError::Unauthorized
            );
        }
    }
}
