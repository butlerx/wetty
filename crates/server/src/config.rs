//! The server's configuration, as checked types.
//!
//! The `wetty` command reads the config file, environment and flags; [`crate::settings`] turns what it passes into
//! these types, refusing what can't work.

pub mod auth;
pub mod backend;
pub mod server;
pub mod ssh;
#[cfg(test)]
pub(crate) mod testing;

pub use auth::{AuthConfig, AuthMode, ProxyPeers};
pub use backend::{Backend, BackendKind, RexConfig};

pub use server::{
    AssetMode, BasePath, ClientFiles, EmbeddedFile, Framing, Listen, OriginPolicy, ServerConfig,
    TlsConfig, Transport,
};
pub use ssh::{Secret, SshConfig};

use crate::models::OriginError;
use crate::services::backends::BackendError;
use auth::AuthConfigError;

/// A configuration the server can't start with.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "Configure at least one allowed origin with --allowed-origin, ALLOWEDORIGINS, or server.allowedOrigins"
    )]
    NoAllowedOrigins,
    #[error("Invalid allowed origin")]
    InvalidOrigin(#[from] OriginError),
    #[error("Invalid frame ancestor {0}")]
    InvalidFrameAncestor(OriginError),
    #[error(
        "SSL is not supported when listening on a Unix socket: use a TCP port, or terminate TLS in a proxy"
    )]
    TlsOnUnixSocket,
    #[error("HTTPS needs both a key and a certificate: set --ssl-key and --ssl-cert")]
    HalfOfSsl,
    #[error("{0} is not a port number: use 0 to 65535")]
    InvalidPort(f64),
    #[error("{0:?} is not a transport: use auto, websocket or sse")]
    InvalidTransport(String),
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error(transparent)]
    Authentication(#[from] AuthConfigError),
    #[error("{0:?} is not a terminal backend: use auto, pty, ssh or rex")]
    InvalidBackend(String),
}

/// Everything a session needs to decide what command to run.
#[derive(Debug, Clone)]
pub struct CommandConfig {
    pub ssh: SshConfig,
    /// The command to run: `login`, or a program for local sessions and over SSH.
    pub command: String,
    /// Use SSH even when running as root against localhost.
    pub force_ssh: bool,
}

/// The port to listen on, from a JavaScript number; 0 picks a free one.
///
/// # Errors
/// [`ConfigError::InvalidPort`] for anything but a whole number from 0 to
/// 65535, such as the NaN that Node.js makes of `--port abc`.
pub fn listen_port(port: f64) -> Result<u16, ConfigError> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be a whole number that fits"
    )]
    (port.fract() == 0.0 && (0.0..=f64::from(u16::MAX)).contains(&port))
        .then_some(port as u16)
        .ok_or(ConfigError::InvalidPort(port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_numbers_that_fit_are_ports() {
        for (number, port) in [(0.0, 0), (3000.0, 3000), (65535.0, 65535)] {
            assert_eq!(listen_port(number).expect("a port"), port);
        }
        for number in [f64::NAN, f64::INFINITY, -1.0, 3000.5, 65536.0] {
            let error = listen_port(number).expect_err("not a port").to_string();
            assert_eq!(
                error,
                format!("{number} is not a port number: use 0 to 65535")
            );
        }
    }
}
