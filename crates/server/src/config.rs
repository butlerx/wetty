//! The server's configuration, as checked types.
//!
//! The Node.js CLI reads the config file, environment and flags; [`crate::node`]
//! turns what it passes into these types, refusing what can't work.

pub mod auth;
pub mod backend;
pub mod server;
pub mod ssh;

pub use auth::{AuthConfig, AuthMode, ProxyPeers};
pub use backend::{Backend, BackendKind, RexConfig};

pub use server::{
    AssetMode, BasePath, Framing, Listen, OriginPolicy, ServerConfig, TlsConfig, Transport,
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
    #[error("{0} is not a port number: use 0 to 65535")]
    InvalidPort(u32),
    #[error("{0:?} is not a transport: use auto, websocket or sse")]
    InvalidTransport(String),
    #[error("{0}")]
    Backend(#[from] BackendError),
    #[error("{0}")]
    Authentication(#[from] AuthConfigError),
    #[error("{0:?} is not a terminal backend: use auto, pty, ssh or rex")]
    InvalidBackend(String),
    #[error("Rex account {0} is mapped more than once; give each account exactly one socket")]
    DuplicateRexUser(String),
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
