//! Whether `WeTTY` itself identifies visitors, before the terminal's own login.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use http::HeaderName;
use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr};

/// The header that names the visitor, unless the proxy uses another.
const DEFAULT_IDENTITY_HEADER: HeaderName = HeaderName::from_static("remote-user");
pub(crate) const MAX_USERNAME_BYTES: usize = 256;

/// Whether `username` can name a visitor.
pub(crate) fn valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= MAX_USERNAME_BYTES
        && username.trim() == username
        && !username.chars().any(char::is_control)
}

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
    /// An authenticating reverse proxy names the user in
    /// [`AuthConfig::identity_header`].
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
    #[error("server.auth.header: {0:?} is not a header name, such as Remote-User")]
    InvalidIdentityHeader(String),
    #[error(
        "server.auth.users gives {login:?} the username {username:?}, which isn't usable: use 1 to {MAX_USERNAME_BYTES} bytes without spaces around it"
    )]
    InvalidUsername { login: String, username: String },
    #[error(
        "server.auth.users lists who may sign in, but sign-in is turned off: set server.auth.mode to proxy"
    )]
    UsersWithoutSignIn,
    #[error(
        "server.auth.users gives {login:?} the username {username:?}, which has no Rex socket: add it to server.rex.userSockets, or use a username listed there"
    )]
    UserWithoutRexSocket { login: String, username: String },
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
    /// The one header read for the visitor's name, and only at sign-in.
    pub identity_header: HeaderName,
    /// The username for each name the proxy sends. Only those listed may sign
    /// in; `None` lets everyone in under the name the proxy sends.
    pub users: Option<BTreeMap<String, String>>,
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

    /// # Errors
    /// When `users` would be ignored, or gives someone an unusable username.
    pub(crate) fn check_users(&self) -> Result<(), AuthConfigError> {
        let Some(users) = &self.users else {
            return Ok(());
        };
        if self.mode == AuthMode::Disabled {
            return Err(AuthConfigError::UsersWithoutSignIn);
        }
        users
            .iter()
            .find(|(_, username)| !valid_username(username))
            .map_or(Ok(()), |(login, username)| {
                Err(AuthConfigError::InvalidUsername {
                    login: login.clone(),
                    username: username.clone(),
                })
            })
    }

    /// # Errors
    /// When someone in `users` could sign in but has no account in `sockets`.
    pub(crate) fn check_rex_users(
        &self,
        sockets: &BTreeMap<String, PathBuf>,
    ) -> Result<(), AuthConfigError> {
        self.users
            .iter()
            .flatten()
            .find(|(_, username)| !sockets.contains_key(*username))
            .map_or(Ok(()), |(login, username)| {
                Err(AuthConfigError::UserWithoutRexSocket {
                    login: login.clone(),
                    username: username.clone(),
                })
            })
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            mode: AuthMode::default(),
            trusted_proxies: Vec::new(),
            identity_header: DEFAULT_IDENTITY_HEADER,
            users: None,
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
    fn listed_users_need_sign_in_and_usable_usernames() {
        let config = |mode, username: &str| AuthConfig {
            mode,
            users: Some(BTreeMap::from([(
                "alice@example.com".to_owned(),
                username.to_owned(),
            )])),
            ..AuthConfig::default()
        };
        assert!(AuthConfig::default().check_users().is_ok());
        assert!(config(AuthMode::Proxy, "alice").check_users().is_ok());
        assert!(matches!(
            config(AuthMode::Disabled, "alice").check_users(),
            Err(AuthConfigError::UsersWithoutSignIn)
        ));
        let long = "a".repeat(257);
        for (case, username) in [
            ("empty", ""),
            ("starts with a space", " alice"),
            ("has a line break", "al\nice"),
            ("too long", &long),
        ] {
            assert!(
                matches!(
                    config(AuthMode::Proxy, username).check_users(),
                    Err(AuthConfigError::InvalidUsername { .. })
                ),
                "{case}"
            );
        }
    }

    #[test]
    fn every_listed_user_needs_a_rex_socket() {
        let sockets = BTreeMap::from([("alice".to_owned(), PathBuf::from("/run/alice.sock"))]);
        let config = |username: &str| AuthConfig {
            users: Some(BTreeMap::from([(
                "alice@example.com".to_owned(),
                username.to_owned(),
            )])),
            ..AuthConfig::default()
        };
        assert!(AuthConfig::default().check_rex_users(&sockets).is_ok());
        assert!(config("alice").check_rex_users(&sockets).is_ok());
        for (case, username) in [("another account", "bob"), ("a login", "alice@example.com")] {
            assert!(
                matches!(
                    config(username).check_rex_users(&sockets),
                    Err(AuthConfigError::UserWithoutRexSocket { .. })
                ),
                "{case}"
            );
        }
    }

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
