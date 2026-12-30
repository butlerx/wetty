//! The Node.js addon: `start(options)` and the `ServerHandle` it resolves to.
//!
//! The CLI resolves defaults, the config file and flags; this module turns
//! what it passes into checked config, refusing what can't work.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::task::JoinHandle;

use crate::config::server::MissingOrigin;
use crate::config::{
    AssetMode, AuthConfig, AuthMode, BackendKind, BasePath, CommandConfig, ConfigError, Framing,
    Listen, OriginPolicy, ProxyPeers, RexConfig, Secret, ServerConfig, SshConfig, TlsConfig,
    Transport,
};
use crate::error::Error as ServerError;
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
    pub pam_service: Option<String>,
    pub trusted_proxies: Option<Vec<String>>,
    pub session_timeout: Option<f64>,
    pub allow_insecure: Option<bool>,
    pub allow_shared_command: Option<bool>,
}

#[derive(Default)]
#[napi(object)]
pub struct RexOptions {
    pub ownership_file: Option<String>,
    pub user_sockets: Option<Vec<RexUserSocket>>,
}

/// Server options, as the CLI resolved them.
#[napi(object)]
pub struct ServerOptions {
    pub base: String,
    pub port: u32,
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
    pub backend: Option<String>,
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    let config = start_config(options).map_err(|error| napi_error(&error))?;
    let running = start_server(config)
        .await
        .map_err(|error| napi_error(&error))?;
    Ok(ServerHandle {
        trigger: Mutex::new(Some(running.trigger)),
        task: Arc::new(tokio::sync::Mutex::new(Some(running.task))),
    })
}

fn start_config(options: StartOptions) -> std::result::Result<StartConfig, ConfigError> {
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
    let port =
        |port: u32| u16::try_from(port).map_err(|_| ConfigError::InvalidPort(f64::from(port)));
    let (backend, rex, auth) = backend_options(&server)?;
    let missing = if server.allow_missing_origin {
        MissingOrigin::Allow
    } else {
        MissingOrigin::SameOriginOnly
    };
    let listen = match server.socket.filter(|socket| !socket.is_empty()) {
        Some(socket) => Listen::Unix(PathBuf::from(socket)),
        None => Listen::Tcp {
            host: server.host,
            port: port(server.port)?,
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
            Some(value) => Transport::parse(value)
                .ok_or_else(|| ConfigError::InvalidTransport(value.to_owned()))?,
        },
        origins: OriginPolicy::new(origins.iter().map(String::as_str), missing)?,
        tls: ssl.map(|ssl| TlsConfig {
            key: ssl.key.into(),
            cert: ssl.cert.into(),
        }),
        build_dir: build_dir.into(),
        assets: if development {
            AssetMode::Development
        } else {
            AssetMode::Production
        },
        shutdown_timeout: SHUTDOWN_TIMEOUT,
    };
    let commands = CommandConfig {
        ssh: ssh_config(ssh)?,
        command,
        force_ssh,
    };
    Ok(StartConfig {
        server: server_config,
        commands,
        backend,
        rex,
        auth,
    })
}

fn ssh_config(ssh: SshOptions) -> std::result::Result<SshConfig, ConfigError> {
    let config_overrides = crate::config::SshConfigOverrides {
        port: ssh.port.is_some(),
        auth: ssh.auth.is_some(),
        known_hosts: ssh.known_hosts.is_some(),
    };
    let config = ssh.config.filter(|config| !config.is_empty());
    let default_auth = if config.is_some() {
        "publickey,password"
    } else {
        "password"
    };
    let raw_port = ssh.port.unwrap_or(22);
    Ok(SshConfig {
        user: Some(ssh.user).filter(|user| !user.is_empty()),
        host: ssh.host,
        auth: ssh.auth.unwrap_or_else(|| default_auth.to_owned()),
        port: u16::try_from(raw_port).map_err(|_| ConfigError::InvalidPort(f64::from(raw_port)))?,
        known_hosts: ssh
            .known_hosts
            .unwrap_or_else(|| "~/.ssh/known_hosts".into()),
        allow_remote_hosts: ssh.allow_remote_hosts,
        allow_remote_command: ssh.allow_remote_command,
        pass: ssh.pass.filter(|pass| !pass.is_empty()).map(Secret::new),
        key: ssh.key.filter(|key| !key.is_empty()),
        config,
        config_overrides,
    })
}

/// Check backend/provider options separately from the listener and asset configuration.
fn backend_options(
    server: &ServerOptions,
) -> std::result::Result<(Option<BackendKind>, RexConfig, AuthConfig), ConfigError> {
    let backend = server
        .backend
        .as_deref()
        .map(|value| {
            BackendKind::parse(value).ok_or_else(|| ConfigError::InvalidBackend(value.to_owned()))
        })
        .transpose()?;
    let default_rex = RexOptions::default();
    let rex_options = server.rex.as_ref().unwrap_or(&default_rex);
    let mut rex = RexConfig::default();
    if let Some(path) = &rex_options.ownership_file {
        rex.ownership_file = PathBuf::from(path);
    }
    for entry in rex_options.user_sockets.as_deref().unwrap_or_default() {
        if rex
            .user_sockets
            .insert(entry.username.clone(), PathBuf::from(&entry.socket))
            .is_some()
        {
            return Err(ConfigError::DuplicateRexUser(entry.username.clone()));
        }
    }
    let default_auth = AuthOptions::default();
    let auth_options = server.auth.as_ref().unwrap_or(&default_auth);
    let mode = match auth_options.mode.as_deref().unwrap_or("pam") {
        "pam" => AuthMode::Pam,
        "proxy" => AuthMode::Proxy,
        "disabled" => AuthMode::Disabled,
        value => {
            return Err(crate::config::auth::AuthConfigError::InvalidMode(value.to_owned()).into());
        }
    };
    let pam_service = auth_options
        .pam_service
        .clone()
        .unwrap_or_else(|| "wetty".into());
    if pam_service.is_empty()
        || pam_service.len() > 64
        || !pam_service
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(crate::config::auth::AuthConfigError::InvalidPamService.into());
    }
    let timeout = auth_options.session_timeout.unwrap_or(3600.0);
    if !timeout.is_finite() || !(1.0..=86400.0).contains(&timeout) || timeout.fract() != 0.0 {
        return Err(crate::config::auth::AuthConfigError::InvalidSessionTimeout.into());
    }
    let trusted_proxies = auth_options
        .trusted_proxies
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|peer| {
            peer.parse::<std::net::IpAddr>().map_err(|source| {
                ConfigError::Authentication(
                    crate::config::auth::AuthConfigError::InvalidProxyAddress {
                        value: peer.clone(),
                        source,
                    },
                )
            })
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let auth = AuthConfig {
        mode,
        pam_service,
        trusted_proxies,
        session_timeout: Duration::from_secs_f64(timeout),
        allow_insecure: auth_options.allow_insecure.unwrap_or(false),
        allow_shared_command: auth_options.allow_shared_command.unwrap_or(false),
        secure_transport: false,
        proxy_peers: ProxyPeers::Addresses,
    };
    Ok((backend, rex, auth))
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
    let message = std::iter::successors(Some(error), |error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ");
    Error::from_reason(message)
}
