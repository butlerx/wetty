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

/// Checked at startup alongside the listener/TLS configuration. In particular,
/// `allow_insecure` is an explicit operator opt-in, not inferred from a forwarded
/// header. Proxy identity is trusted only from an actual configured peer IP.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub pam_service: String,
    pub trusted_proxies: Vec<IpAddr>,
    pub session_timeout: Duration,
    /// Set by the server from TLS or a Unix listener, never forwarding headers.
    pub secure_transport: bool,
    pub allow_insecure: bool,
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
        }
    }
}
