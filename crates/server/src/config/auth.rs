//! Authentication is mandatory unless the operator explicitly disables it.

use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The sole source of identity for a new browser visit. Errors never select
/// another mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    #[default]
    Pam,
    Proxy,
    Disabled,
}

impl AuthMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pam => "pam",
            Self::Proxy => "proxy",
            Self::Disabled => "disabled",
        }
    }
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
    #[error("server.auth.mode must be pam, proxy, or disabled; unsupported mode: {0:?}")]
    InvalidMode(String),
    #[error(
        "server.auth.pamService must be a simple policy name of 1 to 64 letters, digits, underscores, or hyphens"
    )]
    InvalidPamService,
    #[error("server.auth.sessionTimeout must be an integer between 1 and 86400 seconds")]
    InvalidSessionTimeout,
    #[error("server.auth.trustedProxies contains an invalid peer IP address: {value:?}")]
    InvalidProxyAddress {
        value: String,
        #[source]
        source: std::net::AddrParseError,
    },
    #[error(
        "Proxy authentication requires explicitly configured peer IPs in server.auth.trustedProxies"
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
        "Untrusted-user local Rex requires PAM; IP-only proxy identity can be forged by local shell users"
    )]
    RexRequiresPam,
}

/// Checked at startup alongside the listener/TLS configuration. In particular,
/// `allow_insecure` is an explicit operator opt-in, not inferred from a forwarded
/// header. Proxy identity is trusted only from an actual configured peer IP.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub pam_service: String,
    pub trusted_proxies: Vec<IpAddr>,
    pub session_timeout: Duration,
    /// Set only from `WeTTY`'s TLS listener, never proxy peer addresses or forwarding headers.
    pub secure_transport: bool,
    pub allow_insecure: bool,
    /// Lets every signed-in user run a custom PTY command as `WeTTY`'s own account.
    pub allow_shared_command: bool,
    /// Set only from `WeTTY`'s listener.
    pub proxy_peers: ProxyPeers,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            mode: AuthMode::Pam,
            pam_service: "wetty".to_owned(),
            trusted_proxies: Vec::new(),
            session_timeout: Duration::from_secs(3600),
            secure_transport: false,
            allow_insecure: false,
            allow_shared_command: false,
            proxy_peers: ProxyPeers::Addresses,
        }
    }
}
