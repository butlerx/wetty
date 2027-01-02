//! The `WeTTY` server: HTTP pages, and a terminal per browser over a
//! WebSocket or an event stream.
//!
//! `crates/cli` is the `wetty` command around it, which `crates/wetty` makes
//! a standalone program and `crates/node` a Node.js addon.

pub mod config;
pub mod error;
pub mod metrics;
pub mod middleware;
pub mod models;
mod random;
pub mod routes;
pub mod services;
pub mod settings;
pub mod shutdown;
pub mod state;
pub mod telemetry;

#[cfg(unix)]
use std::fs::Permissions;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::path::{Path, PathBuf};

use axum_server::tls_rustls::RustlsConfig;
use config::auth::AuthConfigError;
use config::{
    AuthConfig, AuthMode, Backend, BackendKind, CommandConfig, ConfigError, Listen, ProxyPeers,
    RexConfig, ServerConfig,
};
use error::{Error, describe};
use routes::Listener;
use shutdown::{Shutdown, Trigger};
use tokio::task::JoinHandle;

/// Connections that may wait to be accepted on a Unix socket, as std has it.
#[cfg(unix)]
const SOCKET_BACKLOG: i32 = 128;

/// Everything [`start`] needs.
#[derive(Debug, Clone)]
pub struct StartConfig {
    pub server: ServerConfig,
    pub commands: CommandConfig,
    pub backend: Backend,
    pub rex: RexConfig,
    pub auth: AuthConfig,
}

impl StartConfig {
    #[must_use]
    pub fn new(server: ServerConfig, commands: CommandConfig) -> Self {
        Self {
            server,
            commands,
            backend: Backend::default(),
            rex: RexConfig::default(),
            auth: AuthConfig::default(),
        }
    }
}

/// A started server.
#[derive(Debug)]
pub struct Running {
    /// The TCP address it listens on; `None` on a Unix socket.
    pub local_addr: Option<SocketAddr>,
    /// The Unix socket it listens on, for the caller to remove.
    #[cfg(unix)]
    pub socket: Option<SocketFile>,
    /// Stops it.
    pub trigger: Trigger,
    /// Finishes once it has stopped.
    pub task: JoinHandle<Result<(), Error>>,
}

/// Binds the listener and starts serving in the background. Returns once
/// the server is listening, so a bad address fails here.
///
/// # Errors
/// [`Error`] when the listener can't be bound, TLS can't be loaded, or the
/// metrics recorder can't be installed.
pub async fn start(config: StartConfig) -> Result<Running, Error> {
    let StartConfig {
        server,
        commands,
        backend,
        rex,
        mut auth,
    } = config;
    let is_root = running_as_root();
    let backend = backend.resolve(&commands, is_root);
    if backend == BackendKind::Ssh {
        // Not fatal: the files may be fixed, or an unreachable default host
        // overridden by the page, before anyone connects.
        if let Err(error) = services::backends::ssh::validate(&commands) {
            tracing::warn!(
                error = describe(&error),
                "SSH connections will fail with these settings"
            );
        }
    }
    auth.proxy_peers = match server.listen {
        Listen::Tcp { .. } => ProxyPeers::Addresses,
        Listen::Unix(_) => ProxyPeers::UnixSocket,
    };
    check_auth(backend, &auth, &commands).map_err(config::ConfigError::from)?;
    if backend == BackendKind::Rex {
        auth.check_rex_users(&rex.user_sockets)
            .map_err(config::ConfigError::from)?;
    }
    let page = routes::pages::Page::new(
        &server.base,
        &server.title,
        server.transport,
        server.assets,
        auth.mode,
    );
    let signs_in = auth.mode != AuthMode::Disabled;
    let authentication = services::auth::AuthService::new(auth);
    let rex = if backend == BackendKind::Rex {
        Some(
            services::rex::RexService::new(rex)
                .await
                .map_err(config::ConfigError::Backend)?,
        )
    } else {
        None
    };
    let metrics = metrics::install()?;
    let listener = bind(&server, signs_in).await?;
    let local_addr = listener.local_addr();
    #[cfg(unix)]
    let socket = match &server.listen {
        Listen::Unix(path) => SocketFile::at(path),
        Listen::Tcp { .. } => None,
    };

    let (trigger, shutdown) = Shutdown::new();
    let state = state::AppState::builder()
        .sessions(services::sessions::SessionService::with_backend(
            commands, backend, rex,
        ))
        .page(page)
        .origin_guard(middleware::OriginGuard::new(
            server.origins.clone(),
            &server.base,
            server.tls.is_some(),
        ))
        .security_headers(middleware::SecurityHeaders::new(
            &server.framing,
            server.tls.is_some(),
        ))
        .metrics(metrics)
        .terminals(routes::terminals::Terminals::new(
            server.ping_interval,
            server.ping_timeout,
            shutdown.clone(),
        ))
        .auth(authentication.clone())
        .build();
    let app = routes::router(state, &server);
    tracing::info!(
        address = ?local_addr,
        listen = ?server.listen,
        connection = if server.tls.is_some() { "https" } else { "http" },
        base = server.base.index(),
        "server started"
    );
    let task = tokio::spawn(async move {
        let result = routes::serve(listener, app, shutdown, server.shutdown_timeout).await;
        let _ = authentication.shutdown();
        result
    });
    Ok(Running {
        local_addr,
        #[cfg(unix)]
        socket,
        trigger,
        task,
    })
}

/// Refuses combinations of backend and sign-in that would let visitors act as
/// someone else, and warns about the documented one that asks for nothing.
fn check_auth(
    backend: BackendKind,
    auth: &AuthConfig,
    commands: &CommandConfig,
) -> Result<(), AuthConfigError> {
    if backend == BackendKind::Rex
        && (auth.mode != AuthMode::Proxy || auth.proxy_peers != ProxyPeers::UnixSocket)
    {
        return Err(AuthConfigError::RexRequiresSocketProxy);
    }
    if auth.mode == AuthMode::Proxy && auth.proxy_peers == ProxyPeers::Addresses {
        check_trusted_proxies(&auth.trusted_proxies)?;
    }
    if backend == BackendKind::Pty
        && auth.mode != AuthMode::Disabled
        && !auth.allow_shared_command
        && commands.command != "login"
    {
        return Err(AuthConfigError::SharedCommand(commands.command.clone()));
    }
    auth.check_users()?;
    AuthConfig::check_session_timeout(auth.session_timeout)?;
    if backend == BackendKind::Ssh && auth.mode == AuthMode::Disabled {
        if let Some(key) = &commands.ssh.key {
            tracing::warn!(
                key,
                "password-less auth enabled using a private key: anything that reaches the wetty server can run remote operations without authentication"
            );
        } else if commands.ssh.pass.is_some() {
            tracing::warn!(
                "password-less auth enabled using a configured password: anything that reaches the wetty server can run remote operations without authentication"
            );
        }
    }
    Ok(())
}

/// Over TCP a proxy is known only by its address, so there must be one, and it
/// can't be one that every local user shares.
fn check_trusted_proxies(proxies: &[IpAddr]) -> Result<(), AuthConfigError> {
    if proxies.is_empty() {
        return Err(AuthConfigError::MissingTrustedProxies);
    }
    proxies
        .iter()
        .find(|proxy| proxy.to_canonical().is_loopback())
        .map_or(Ok(()), |proxy| Err(AuthConfigError::LoopbackProxy(*proxy)))
}

/// `signs_in` says whether whoever connects may name the visitor.
async fn bind(server: &ServerConfig, signs_in: bool) -> Result<Listener, Error> {
    match (&server.listen, &server.tls) {
        (Listen::Tcp { host, port }, None) => {
            let bind_error = |source| Error::Bind {
                address: format!("{host}:{port}"),
                source,
            };
            let listener = tokio::net::TcpListener::bind((host.as_str(), *port))
                .await
                .map_err(bind_error)?;
            listener
                .local_addr()
                .and_then(refuse_shadowed_loopback)
                .map_err(bind_error)?;
            Ok(Listener::Tcp(listener))
        }
        (Listen::Tcp { host, port }, Some(tls)) => {
            // Installed once per process; a second call finds it already there.
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
            let config = RustlsConfig::from_pem_file(&tls.cert, &tls.key)
                .await
                .map_err(|source| Error::Tls {
                    cert: tls.cert.clone(),
                    key: tls.key.clone(),
                    source,
                })?;
            let listener = TcpListener::bind((host.as_str(), *port))
                .and_then(|listener| {
                    refuse_shadowed_loopback(listener.local_addr()?)?;
                    listener.set_nonblocking(true).map(|()| listener)
                })
                .map_err(|source| Error::Bind {
                    address: format!("{host}:{port}"),
                    source,
                })?;
            Ok(Listener::Tls(listener, config))
        }
        #[cfg(unix)]
        (Listen::Unix(path), None) => {
            if let Some(stale) = SocketFile::at(path) {
                stale.remove();
            }
            bind_socket(path, signs_in)
                .map(Listener::Unix)
                .map_err(|source| Error::Bind {
                    address: path.display().to_string(),
                    source,
                })
        }
        #[cfg(not(unix))]
        (Listen::Unix(path), None) => Err(Error::Bind {
            address: path.display().to_string(),
            source: io::Error::new(
                io::ErrorKind::Unsupported,
                "Unix sockets need a Unix system",
            ),
        }),
        (Listen::Unix(_), Some(_)) => Err(ConfigError::TlsOnUnixSocket.into()),
    }
}

/// Fails when `bound`, a wildcard address, shares its port with another
/// process's loopback listener.
///
/// tokio and std set `SO_REUSEADDR`, and on macOS and the BSDs that lets
/// `0.0.0.0:3000` bind beside another process on `127.0.0.1:3000`, which then
/// gets every `localhost` connection while `WeTTY` reports that it started.
/// Linux refuses that bind itself. A loopback socket that binds beside our
/// own wildcard one shows the port is ours; one that can't, that it isn't.
fn refuse_shadowed_loopback(bound: SocketAddr) -> io::Result<()> {
    if !cfg!(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )) || !bound.ip().is_unspecified()
    {
        return Ok(());
    }
    let loopback = SocketAddr::new(
        match bound.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        },
        bound.port(),
    );
    let probe = socket2::Socket::new(
        socket2::Domain::for_address(loopback),
        socket2::Type::STREAM,
        None,
    )?;
    probe.set_reuse_address(true)?;
    probe.bind(&loopback.into()).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "another process is listening on {loopback} and would get every localhost connection"
            ),
        )
    })
}

/// Listens on a Unix socket. If `private`, accounts outside its owner and group
/// are kept out whatever the umask, before anyone can connect.
#[cfg(unix)]
fn bind_socket(path: &Path, private: bool) -> io::Result<tokio::net::UnixListener> {
    let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
    socket.bind(&socket2::SockAddr::unix(path)?)?;
    if private {
        let mode = std::fs::symlink_metadata(path)?.permissions().mode();
        std::fs::set_permissions(path, Permissions::from_mode(mode & 0o770))?;
    }
    socket.listen(SOCKET_BACKLOG)?;
    socket.set_nonblocking(true)?;
    tokio::net::UnixListener::from_std(socket.into())
}

/// A socket file. It can tell itself from another at the same path, such as
/// the one a server that replaces this one has put there.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
    /// Inode numbers are reused. Seconds and nanoseconds.
    modified: (i64, i64),
}

#[cfg(unix)]
impl SocketFile {
    /// The socket at `path`; `None` when there is nothing, or something else.
    fn at(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        meta.file_type().is_socket().then(|| Self {
            path: path.to_owned(),
            device: meta.dev(),
            inode: meta.ino(),
            modified: (meta.mtime(), meta.mtime_nsec()),
        })
    }

    /// Removes the file, unless something else is at its path by now.
    pub fn remove(&self) {
        if Self::at(&self.path).as_ref() == Some(self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Root on a local host runs `login` instead of SSH.
#[cfg(unix)]
#[expect(unsafe_code, reason = "getuid(2) has no safe wrapper in std")]
fn running_as_root() -> bool {
    // SAFETY: getuid takes no arguments and cannot fail.
    unsafe { libc::getuid() == 0 }
}

#[cfg(not(unix))]
fn running_as_root() -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_socket_file_leaves_its_replacement_alone() {
        let path = std::env::temp_dir().join(format!("wetty-{}-replaced", std::process::id()));
        let bind = || std::os::unix::net::UnixListener::bind(&path).expect("binds");
        let _old = bind();
        let old = SocketFile::at(&path).expect("a socket");
        std::fs::remove_file(&path).expect("removed");
        let _new = bind();
        let new = SocketFile::at(&path).expect("a socket");
        old.remove();
        assert!(path.exists(), "the replacement is gone");
        new.remove();
        assert!(!path.exists(), "its own file is left behind");
    }

    #[tokio::test]
    async fn only_a_private_socket_loses_access_for_other_accounts() {
        for private in [true, false] {
            let path = std::env::temp_dir().join(format!("wetty-{}-{private}", std::process::id()));
            let ordinary = path.with_extension("std");
            let _std = std::os::unix::net::UnixListener::bind(&ordinary).expect("binds");
            let _listener = bind_socket(&path, private).expect("binds");
            let mode = |path: &Path| {
                let meta = std::fs::symlink_metadata(path).expect("socket");
                meta.permissions().mode() & 0o777
            };
            let kept = if private { 0o770 } else { 0o777 };
            assert_eq!(mode(&path), mode(&ordinary) & kept);
            tokio::net::UnixStream::connect(&path)
                .await
                .expect("its owner can connect");
            for path in [path, ordinary] {
                std::fs::remove_file(path).expect("cleanup");
            }
        }
    }
}
