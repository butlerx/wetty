//! The Node.js addon: `start(options)` and the `ServerHandle` it resolves to.
//!
//! The CLI resolves defaults, the config file and flags; this module turns
//! what it passes into checked config, refusing what can't work.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::task::JoinHandle;

use crate::config::auth::AuthConfigError;
use crate::config::server::MissingOrigin;
use crate::config::{
    AssetMode, AuthConfig, AuthMode, Backend, BasePath, CommandConfig, ConfigError, Framing,
    Listen, OriginPolicy, ProxyPeers, RexConfig, Secret, ServerConfig, SshConfig, TlsConfig,
    Transport, listen_port,
};
use crate::error::{Error as ServerError, describe};
use crate::shutdown::Trigger;
use crate::telemetry::{self, LogFormat, LogLevel};
use crate::{StartConfig, start as start_server};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// SSH options, as the CLI resolved them.
#[napi(object)]
pub struct SshOptions {
    pub user: String,
    pub host: String,
    pub auth: Option<String>,
    pub port: Option<u32>,
    pub known_hosts: Option<String>,
    pub allow_remote_hosts: bool,
    pub allow_remote_command: bool,
    pub pass: Option<String>,
    pub key: Option<String>,
    pub config: Option<String>,
}

#[napi(object)]
pub struct RexUserSocket {
    pub username: String,
    pub socket: String,
}

#[derive(Default)]
#[napi(object)]
pub struct AuthOptions {
    pub mode: Option<String>,
    pub trusted_proxies: Option<Vec<String>>,
    pub header: Option<String>,
    pub users: Option<HashMap<String, String>>,
    pub session_timeout: Option<f64>,
    pub allow_shared_command: Option<bool>,
}

#[derive(Default)]
#[napi(object)]
pub struct RexOptions {
    pub ownership_file: Option<String>,
    pub shell: Option<String>,
    pub user_sockets: Option<Vec<RexUserSocket>>,
}

/// Server options, as the CLI resolved them.
#[napi(object)]
pub struct ServerOptions {
    pub base: String,
    /// Any number, so that NaN is refused rather than read as port 0.
    pub port: f64,
    pub host: String,
    /// A Unix socket path to listen on instead of `host:port`.
    pub socket: Option<String>,
    pub title: String,
    pub allow_iframe: bool,
    /// Origins that may embed `WeTTY` in a frame, besides its own.
    pub frame_ancestors: Vec<String>,
    pub ping_interval: Option<f64>,
    pub ping_timeout: Option<f64>,
    /// `auto`, `websocket` or `sse`; `auto` when missing.
    pub transport: Option<String>,
    pub allowed_origins: Vec<String>,
    pub allow_missing_origin: bool,
    /// `auto`, `pty`, `ssh` or `rex`.
    pub backend: String,
    pub rex: Option<RexOptions>,
    pub auth: Option<AuthOptions>,
}

#[napi(object)]
pub struct SslOptions {
    pub key: String,
    pub cert: String,
}

#[napi(object)]
pub struct StartOptions {
    pub ssh: SshOptions,
    pub server: ServerOptions,
    pub command: String,
    pub force_ssh: bool,
    pub ssl: Option<SslOptions>,
    /// A winston level name.
    pub log_level: String,
    /// The compiled client: `<package>/build`.
    pub build_dir: String,
    /// `NODE_ENV=development`: pretty logs and the dev client bundle.
    pub development: bool,
}

/// The serve task, taken by the first `wait()`.
type ServeTask = Arc<tokio::sync::Mutex<Option<JoinHandle<std::result::Result<(), ServerError>>>>>;

/// A running server.
#[napi]
pub struct ServerHandle {
    trigger: Mutex<Option<Trigger>>,
    task: ServeTask,
}

#[napi]
impl ServerHandle {
    /// Starts a graceful shutdown.
    #[napi]
    pub fn close(&self) {
        if let Some(trigger) = self
            .trigger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            trigger.fire();
        }
    }

    /// Resolves when the server has stopped; rejects if it failed.
    ///
    /// # Errors
    /// When the promise can't be created.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn wait<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let task = Arc::clone(&self.task);
        env.spawn_future(async move {
            let Some(task) = task.lock().await.take() else {
                return Ok(());
            };
            let result = task.await;
            // Spans still batched would be lost if Node exits next.
            let _ = tokio::task::spawn_blocking(telemetry::flush).await;
            match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(napi_error(&error)),
                Err(error) => Err(Error::from_reason(error.to_string())),
            }
        })
    }
}

/// Starts the server. Resolves once it is listening.
///
/// # Errors
/// Rejects when the configuration is unusable or the server can't listen.
#[napi]
pub async fn start(options: StartOptions) -> Result<ServerHandle> {
    let format = if options.development {
        LogFormat::Pretty
    } else {
        LogFormat::Json
    };
    telemetry::init(LogLevel::from_winston(&options.log_level), format);
    let config = StartConfig::try_from(options).map_err(|error| napi_error(&error))?;
    let running = start_server(config)
        .await
        .map_err(|error| napi_error(&error))?;
    Ok(ServerHandle {
        trigger: Mutex::new(Some(running.trigger)),
        task: Arc::new(tokio::sync::Mutex::new(Some(running.task))),
    })
}

impl TryFrom<StartOptions> for StartConfig {
    type Error = ConfigError;

    fn try_from(options: StartOptions) -> std::result::Result<Self, Self::Error> {
        let StartOptions {
            ssh,
            server,
            command,
            force_ssh,
            ssl,
            build_dir,
            development,
            ..
        } = options;
        let backend = server
            .backend
            .parse()
            .map_err(|_| ConfigError::InvalidBackend(server.backend))?;
        let rex = server.rex.unwrap_or_default().try_into()?;
        let auth = auth_config(server.auth.unwrap_or_default(), backend)?;
        let missing = if server.allow_missing_origin {
            MissingOrigin::Allow
        } else {
            MissingOrigin::SameOriginOnly
        };
        let listen = match server.socket.filter(|socket| !socket.is_empty()) {
            Some(socket) => Listen::Unix(PathBuf::from(socket)),
            None => Listen::Tcp {
                host: server.host,
                port: listen_port(server.port)?,
            },
        };
        let origins = match (&listen, server.allowed_origins.is_empty()) {
            // Port 0 picks a free port, which no browser origin can name yet.
            (Listen::Tcp { port, .. }, true) if *port != 0 => {
                let origins = OriginPolicy::loopback_origins(*port, ssl.is_some());
                tracing::warn!(
                    ?origins,
                    "no allowed origins configured: only browsers on this machine can open a terminal; set --allowed-origin to reach WeTTY from elsewhere"
                );
                origins
            }
            _ => server.allowed_origins,
        };
        let server_config = ServerConfig {
            base: BasePath::parse(&server.base),
            listen,
            title: server.title,
            framing: Framing::new(server.allow_iframe, &server.frame_ancestors)?,
            ping_interval: heartbeat(
                server.ping_interval,
                ServerConfig::DEFAULT_PING_INTERVAL,
                "pingInterval",
            ),
            ping_timeout: heartbeat(
                server.ping_timeout,
                ServerConfig::DEFAULT_PING_TIMEOUT,
                "pingTimeout",
            ),
            transport: match server.transport.as_deref() {
                None | Some("") => Transport::Auto,
                Some(value) => value
                    .parse()
                    .map_err(|_| ConfigError::InvalidTransport(value.to_owned()))?,
            },
            origins: OriginPolicy::new(origins.iter().map(String::as_str), missing)?,
            tls: ssl.map(TlsConfig::from),
            build_dir: build_dir.into(),
            assets: if development {
                AssetMode::Development
            } else {
                AssetMode::Production
            },
            shutdown_timeout: SHUTDOWN_TIMEOUT,
        };
        let commands = CommandConfig {
            ssh: ssh.try_into()?,
            command,
            force_ssh,
        };
        Ok(Self {
            server: server_config,
            commands,
            backend,
            rex,
            auth,
        })
    }
}

impl From<SslOptions> for TlsConfig {
    fn from(ssl: SslOptions) -> Self {
        Self {
            key: ssl.key.into(),
            cert: ssl.cert.into(),
        }
    }
}

impl TryFrom<SshOptions> for SshConfig {
    type Error = ConfigError;

    fn try_from(ssh: SshOptions) -> std::result::Result<Self, Self::Error> {
        let port = ssh.port.unwrap_or(22);
        Ok(Self {
            user: Some(ssh.user).filter(|user| !user.is_empty()),
            host: ssh.host,
            auth: ssh.auth.unwrap_or_else(|| "password".to_owned()),
            port: u16::try_from(port).map_err(|_| ConfigError::InvalidPort(f64::from(port)))?,
            known_hosts: ssh.known_hosts,
            allow_remote_hosts: ssh.allow_remote_hosts,
            allow_remote_command: ssh.allow_remote_command,
            pass: ssh.pass.filter(|pass| !pass.is_empty()).map(Secret::new),
            key: ssh.key.filter(|key| !key.is_empty()),
            config: ssh.config.filter(|config| !config.is_empty()),
        })
    }
}

impl TryFrom<RexOptions> for RexConfig {
    type Error = ConfigError;

    fn try_from(rex: RexOptions) -> std::result::Result<Self, Self::Error> {
        let user_sockets = rex.user_sockets.into_iter().flatten().try_fold(
            BTreeMap::new(),
            |mut sockets, RexUserSocket { username, socket }| {
                if sockets.contains_key(&username) {
                    return Err(ConfigError::DuplicateRexUser(username));
                }
                sockets.insert(username, PathBuf::from(socket));
                Ok(sockets)
            },
        )?;
        Ok(Self {
            ownership_file: rex
                .ownership_file
                .map_or_else(|| Self::default().ownership_file, PathBuf::from),
            user_sockets,
            shell: rex.shell.filter(|shell| !shell.trim().is_empty()),
        })
    }
}

/// The sign-in settings. Not a `TryFrom`: the default mode depends on `backend`.
fn auth_config(
    options: AuthOptions,
    backend: Backend,
) -> std::result::Result<AuthConfig, AuthConfigError> {
    let mode = match options.mode {
        // Rex has no login of its own; PTY and SSH do.
        None if backend == Backend::Rex => AuthMode::Proxy,
        None => AuthMode::default(),
        Some(value) => value
            .parse()
            .map_err(|_| AuthConfigError::InvalidMode(value))?,
    };
    let session_timeout = options
        .session_timeout
        .map_or(Ok(AuthConfig::DEFAULT_SESSION_TIMEOUT), |seconds| {
            // NaN and infinity have no whole part either.
            Some(seconds)
                .filter(|seconds| seconds.fract() == 0.0)
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
                .ok_or(AuthConfigError::InvalidSessionTimeout)
        })
        .and_then(AuthConfig::check_session_timeout)?;
    let trusted_proxies = options
        .trusted_proxies
        .into_iter()
        .flatten()
        .map(|peer| {
            peer.parse::<IpAddr>()
                .map_err(|_| AuthConfigError::InvalidProxyAddress(peer))
        })
        .collect::<std::result::Result<_, _>>()?;
    // An empty name is refused, not defaulted: the proxy may let a browser's own
    // Remote-User through when it was set up to send another header.
    let identity_header =
        options
            .header
            .map_or(Ok(AuthConfig::default().identity_header), |header| {
                header
                    .parse()
                    .map_err(|_| AuthConfigError::InvalidIdentityHeader(header))
            })?;
    Ok(AuthConfig {
        mode,
        trusted_proxies,
        identity_header,
        users: options.users.map(BTreeMap::from_iter),
        session_timeout,
        allow_shared_command: options.allow_shared_command.unwrap_or(false),
        proxy_peers: ProxyPeers::Addresses,
    })
}

/// A heartbeat in milliseconds. A non-positive or fractional value would
/// make a tight ping loop, so those fall back to the default.
fn heartbeat(value: Option<f64>, default: Duration, option: &'static str) -> Duration {
    match value {
        None => default,
        Some(ms) if ms.is_finite() && ms >= 1.0 && ms.fract() == 0.0 => {
            Duration::from_secs_f64(ms / 1000.0)
        }
        Some(ms) => {
            tracing::warn!(
                option,
                value = ms,
                default_ms = default.as_millis(),
                "ignoring invalid heartbeat value, using default"
            );
            default
        }
    }
}

/// The error and its causes, as one message for JavaScript.
fn napi_error(error: &(dyn std::error::Error + 'static)) -> Error {
    Error::from_reason(describe(error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh() -> SshOptions {
        SshOptions {
            user: String::new(),
            host: "localhost".into(),
            auth: None,
            port: None,
            known_hosts: None,
            allow_remote_hosts: false,
            allow_remote_command: false,
            pass: Some(String::new()),
            key: Some(String::new()),
            config: Some(String::new()),
        }
    }

    #[test]
    fn a_session_timeout_is_whole_seconds_up_to_a_day() {
        let timeout = |session_timeout| {
            let options = AuthOptions {
                session_timeout,
                ..AuthOptions::default()
            };
            auth_config(options, Backend::Pty).map(|auth| auth.session_timeout.as_secs())
        };
        for (value, seconds) in [(None, 3600), (Some(1.0), 1), (Some(86400.0), 86400)] {
            assert_eq!(timeout(value).expect("valid"), seconds);
        }
        for value in [0.0, -1.0, 1.5, 86401.0, 1e300, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(
                    timeout(Some(value)),
                    Err(AuthConfigError::InvalidSessionTimeout)
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn the_identity_header_is_remote_user_unless_named() {
        let header = |header: Option<&str>| {
            let options = AuthOptions {
                header: header.map(str::to_owned),
                ..AuthOptions::default()
            };
            auth_config(options, Backend::Pty).map(|auth| auth.identity_header)
        };
        assert_eq!(header(None).expect("valid"), "remote-user");
        assert_eq!(
            header(Some("Tailscale-User-Login")).expect("valid"),
            "tailscale-user-login"
        );
        for invalid in ["", " ", "Remote User"] {
            assert!(
                matches!(
                    header(Some(invalid)),
                    Err(AuthConfigError::InvalidIdentityHeader(_))
                ),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn empty_ssh_options_count_as_unset() {
        let config = SshConfig::try_from(ssh()).expect("valid options");
        assert_eq!((config.port, config.auth.as_str()), (22, "password"));
        assert!(config.user.is_none() && config.pass.is_none());
        assert!(config.key.is_none() && config.config.is_none());
    }

    #[test]
    fn an_ssh_port_that_does_not_fit_is_refused() {
        let options = SshOptions {
            port: Some(65536),
            ..ssh()
        };
        assert!(matches!(
            SshConfig::try_from(options),
            Err(ConfigError::InvalidPort(_))
        ));
    }

    #[test]
    fn a_rex_account_has_one_socket() {
        let options = |names: [&str; 2], shell: &str| RexOptions {
            ownership_file: Some("/srv/owners.json".into()),
            shell: Some(shell.into()),
            user_sockets: Some(
                names
                    .map(|name| RexUserSocket {
                        username: name.into(),
                        socket: format!("/run/{name}.sock"),
                    })
                    .into(),
            ),
        };
        let config =
            RexConfig::try_from(options(["alice", "bob"], "/bin/zsh")).expect("valid options");
        assert_eq!(config.ownership_file, PathBuf::from("/srv/owners.json"));
        assert_eq!(config.user_sockets["bob"], PathBuf::from("/run/bob.sock"));
        assert_eq!(config.shell.as_deref(), Some("/bin/zsh"));
        let blank = RexConfig::try_from(options(["alice", "bob"], " ")).expect("valid options");
        assert_eq!(blank.shell, None, "the account's own shell");
        assert!(matches!(
            RexConfig::try_from(options(["alice", "alice"], "")),
            Err(ConfigError::DuplicateRexUser(name)) if name == "alice"
        ));
    }

    #[test]
    fn only_rex_signs_in_through_a_proxy_by_default() {
        for (backend, mode) in [
            (Backend::Rex, AuthMode::Proxy),
            (Backend::Ssh, AuthMode::Disabled),
        ] {
            let config = auth_config(AuthOptions::default(), backend).expect("valid options");
            assert_eq!(config.mode, mode);
        }
    }
}
