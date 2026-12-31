//! Whether `WeTTY` itself identifies visitors, before the terminal's own login.

use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr};

/// Where a visitor's identity comes from. Errors never select another mode.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum AuthMode {
    /// `WeTTY` asks for nothing: the local `login` or the SSH server does.
    #[default]
    Disabled,
    /// An authenticating reverse proxy names the user in `Remote-User`.
    Proxy,
}

/// What tells a trusted proxy from anyone else who connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyPeers {
    /// Its address is in `trusted_proxies`.
    #[default]
    Addresses,
    /// It could open the Unix socket `WeTTY` listens on: the file's permissions decide.
    UnixSocket,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthConfigError {
    #[error("{0:?} is not a sign-in mode: set server.auth.mode to proxy or disabled")]
    InvalidMode(String),
    #[error("server.auth.sessionTimeout must be a whole number of seconds from 1 to 86400")]
    InvalidSessionTimeout,
    #[error(
        "server.auth.trustedProxies: {0:?} is not an IP address. List each proxy's own address; ranges and host names aren't supported"
    )]
    InvalidProxyAddress(String),
    #[error(
        "Proxy sign-in needs to know which proxy to trust: list its IP address in server.auth.trustedProxies, or listen on a Unix socket (server.socket) that only the proxy can open"
    )]
    MissingTrustedProxies,
    #[error(
        "server.auth.trustedProxies cannot trust loopback address {0}: every local user can connect from it and claim any identity. Listen on a Unix socket (server.socket) that only the proxy can open instead"
    )]
    LoopbackProxy(IpAddr),
    #[error(
        "The PTY backend would run {0:?} as WeTTY's own account for everyone who signs in. Use the login command, or set server.auth.allowSharedCommand if every signed-in user may act as that account"
    )]
    SharedCommand(String),
    #[error(
        "The Rex backend needs server.auth.mode proxy and a Unix socket (server.socket) that only the proxy can open: Rex users have accounts on this machine and could forge an identity over TCP"
    )]
    RexRequiresSocketProxy,
}

/// Checked at startup alongside the listener. Proxy identity is trusted only from
/// a configured peer address, or over a Unix socket.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub trusted_proxies: Vec<IpAddr>,
    pub session_timeout: Duration,
    /// Lets every signed-in user run a custom PTY command as `WeTTY`'s own account.
    pub allow_shared_command: bool,
    /// Set only from `WeTTY`'s listener.
    pub proxy_peers: ProxyPeers,
}

impl AuthConfig {
    pub const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(3600);
    const MAX_SESSION_TIMEOUT: Duration = Duration::from_secs(86400);

    /// # Errors
    /// [`AuthConfigError::InvalidSessionTimeout`] outside one second to one day.
    pub fn check_session_timeout(timeout: Duration) -> Result<Duration, AuthConfigError> {
        (Duration::from_secs(1)..=Self::MAX_SESSION_TIMEOUT)
            .contains(&timeout)
            .then_some(timeout)
            .ok_or(AuthConfigError::InvalidSessionTimeout)
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            mode: AuthMode::default(),
            trusted_proxies: Vec::new(),
            session_timeout: Self::DEFAULT_SESSION_TIMEOUT,
            allow_shared_command: false,
            proxy_peers: ProxyPeers::Addresses,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_read_and_written_by_their_exact_names() {
        for (mode, name) in [(AuthMode::Disabled, "disabled"), (AuthMode::Proxy, "proxy")] {
            assert_eq!(name.parse(), Ok(mode));
            assert_eq!(<&str>::from(mode), name);
        }
        for name in ["", "Proxy", "PROXY", " proxy", "pam"] {
            assert!(name.parse::<AuthMode>().is_err(), "{name:?}");
        }
    }
}
