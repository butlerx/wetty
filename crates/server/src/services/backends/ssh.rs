//! In-process SSH terminals. Host keys must already be pinned in `known_hosts`.

use std::collections::VecDeque;
use std::net::{Shutdown, TcpStream as StdTcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, Handle, Msg};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::{BackendError, RemoteInput, RemoteIo, Spawned};
use crate::config::CommandConfig;
use crate::services::commands;

mod config;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const WINDOW_SIZE: u32 = 256 * 1024;
const FAILED_EXIT: u32 = 255;

/// The setup stage whose bounded wait expired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshTimeoutStage {
    Connect,
    Auth,
    PtyRequest,
}

impl std::fmt::Display for SshTimeoutStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Connect => "connection",
            Self::Auth => "authentication",
            Self::PtyRequest => "terminal request",
        })
    }
}

/// SSH validation and transport failures retain their concrete causes.
#[derive(Debug, thiserror::Error)]
pub enum SshBackendError {
    #[error(
        "SSH authentication method {method:?} is unsupported: use password, publickey, or legacy none; keyboard-interactive is not supported"
    )]
    UnsupportedAuthenticationMethod { method: String },
    #[error("duplicate SSH authentication method {method:?}")]
    DuplicateAuthenticationMethod { method: String },
    #[error("Cannot read SSH config {path:?}: {source}")]
    ConfigRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("Cannot parse SSH config {path:?}: {source}")]
    ConfigParse {
        path: PathBuf,
        #[source]
        source: Box<ssh2_config::SshParserError>,
    },
    #[error(
        "SSH config directive {directive:?} in {path:?} is not supported by the in-process backend"
    )]
    UnsupportedConfigDirective { path: PathBuf, directive: String },
    #[error("SSH config policy {directive}={value:?} is not supported")]
    UnsupportedConfigPolicy { directive: String, value: String },
    #[error("Unsupported SSH config path token {token:?} in {value:?}")]
    UnsupportedConfigPathToken { value: String, token: Option<char> },
    #[error("Environment-variable expansion in SSH config value {value:?} is not supported")]
    UnsupportedConfigEnvVar { value: String },
    #[error("SSH config/include tree {path:?} exceeds the bounded file, depth, or byte limit")]
    ConfigLimit { path: PathBuf },
    #[error("SSH {kind} {path:?} exceeds the {limit}-byte limit")]
    FileTooLarge {
        kind: &'static str,
        path: PathBuf,
        limit: u64,
    },
    #[error("SSH known_hosts must pin the remote host key; /dev/null ({path:?}) is not supported")]
    UnsafeKnownHosts { path: PathBuf },
    #[error("SSH file paths must not be empty")]
    EmptyPath,
    #[error("cannot expand SSH path {path:?} without a home directory")]
    MissingHome { path: PathBuf },
    #[error("invalid bracketed SSH host {host:?}")]
    InvalidBracketedHost { host: String },
    #[error("SSH destination {host:?} and username {user:?} must be valid and nonempty")]
    InvalidDestination { host: String, user: String },
    #[error(
        "The URL may not choose the SSH user {user:?}: this server signs in to SSH with its own credentials. Open the terminal without a username."
    )]
    UserNotAllowed { user: String },
    #[error("invalid SSH destination port {value:?}: {source}")]
    InvalidPort {
        value: String,
        #[source]
        source: std::num::ParseIntError,
    },
    #[error("SSH destination port must be nonzero")]
    ZeroPort,
    #[error("SSH host certificates are not supported for {host}:{port}; pin a plain host key")]
    HostCertificateNotSupported { host: String, port: u16 },
    #[error("Cannot inspect SSH file {path:?}: {source}")]
    FileInspect {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("Cannot read SSH file {path:?}: {source}")]
    FileRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("SSH {kind} {path:?} must be a regular file")]
    NotRegularFile { kind: &'static str, path: PathBuf },
    #[error("Malformed revoked host key record in {path:?} at line {line}")]
    MalformedRevokedRecord { path: PathBuf, line: usize },
    #[error("Cannot parse revoked host key record in {path:?} at line {line}: {source}")]
    RevokedKeyParse {
        path: PathBuf,
        line: usize,
        #[source]
        source: keys::ssh_key::Error,
    },
    #[error("SSH destination host key for {host}:{port} has been revoked in {path:?}")]
    HostKeyRevoked {
        host: String,
        port: u16,
        path: PathBuf,
    },
    #[error("SSH destination {host}:{port} has no matching key in known_hosts {path:?}")]
    HostKeyUnknown {
        host: String,
        port: u16,
        path: PathBuf,
    },
    #[error(
        "SSH destination host key for {host}:{port} does not match known_hosts {path:?}: {source}"
    )]
    HostKeyChanged {
        host: String,
        port: u16,
        path: PathBuf,
        #[source]
        source: Box<keys::Error>,
    },
    #[error("Cannot check SSH known_hosts {path:?} for {host}:{port}: {source}")]
    KnownHostsCheck {
        host: String,
        port: u16,
        path: PathBuf,
        #[source]
        source: Box<keys::Error>,
    },
    #[error("cannot load SSH private key {path:?} (encrypted keys are not supported): {source}")]
    PrivateKeyLoad {
        path: PathBuf,
        #[source]
        source: keys::Error,
    },
    #[error(
        "Cannot unlock SSH private key {path:?}; encrypted keys require a matching available SSH agent identity: {source}"
    )]
    PrivateKeyUnlock {
        path: PathBuf,
        #[source]
        source: Box<keys::Error>,
    },
    #[error("Cannot load SSH public key {path:?}: {source}")]
    PublicKeyLoad {
        path: PathBuf,
        #[source]
        source: Box<keys::ssh_key::Error>,
    },
    #[error("Cannot {operation} using the configured SSH agent: {source}")]
    AgentOperation {
        operation: &'static str,
        #[source]
        source: Box<keys::Error>,
    },
    #[error("SSH agent authentication is only supported on Unix")]
    AgentUnsupported,
    #[error("Cannot connect to SSH destination {host}:{port}: {source}")]
    ConnectSocket {
        host: String,
        port: u16,
        #[source]
        source: std::io::Error,
    },
    #[error("Cannot {operation} for the SSH transport: {source}")]
    TransportIo {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("Cannot open the remote terminal: {0}")]
    Russh(#[from] russh::Error),
    #[error("SSH setup worker failed: {0}")]
    Join(#[from] tokio::task::JoinError),
    #[error("SSH {stage} timed out")]
    Timeout {
        stage: SshTimeoutStage,
        #[source]
        source: tokio::time::error::Elapsed,
    },
    #[error("SSH server rejected {request} request")]
    RejectedRequest { request: &'static str },
    #[error("SSH channel closed before accepting {request} request")]
    ClosedBeforeReply { request: &'static str },
    #[error("SSH server sent excessive data before accepting {request} request")]
    ExcessivePendingData { request: &'static str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    PublicKey,
    Password,
}

fn methods(auth: &str) -> Result<Vec<Method>, BackendError> {
    // This legacy value means no PreferredAuthentications restriction, not
    // the SSH "none" authentication request (which would skip credentials).
    if auth == "none" {
        return Ok(vec![Method::PublicKey, Method::Password]);
    }
    let mut methods = Vec::new();
    for method in auth.split(',') {
        let name = method.trim();
        let method = match name {
            "publickey" => Method::PublicKey,
            "password" => Method::Password,
            _ => {
                return Err(SshBackendError::UnsupportedAuthenticationMethod {
                    method: name.to_owned(),
                }
                .into());
            }
        };
        if methods.contains(&method) {
            return Err(SshBackendError::DuplicateAuthenticationMethod {
                method: name.to_owned(),
            }
            .into());
        }
        methods.push(method);
    }
    Ok(methods)
}

/// Refuse options that cannot be honored by the in-process backend.
///
/// # Errors
/// Returns [`BackendError::Ssh`] for unsupported options or unsafe host-key configuration.
pub fn validate(config: &CommandConfig) -> Result<(), BackendError> {
    config::resolve(config, &commands::Connection::default())?;
    Ok(())
}

/// Resolve an explicitly selected account or the matched SSH config's `User`
/// before prompting. The file is re-read for each connection, without globals.
///
/// # Errors
/// Returns typed SSH config, policy, or destination errors.
pub fn configured_user(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Result<Option<String>, BackendError> {
    Ok(config::resolve(config, connection)?.user)
}

fn configured_path(value: &str) -> Result<PathBuf, BackendError> {
    if value.is_empty() {
        return Err(SshBackendError::EmptyPath.into());
    }
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| (value == "~").then_some(""))
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .ok_or_else(|| SshBackendError::MissingHome {
                path: PathBuf::from(value),
            })?;
        return Ok(PathBuf::from(home).join(relative));
    }
    Ok(PathBuf::from(value))
}

struct Destination {
    host: String,
    port: u16,
    user: String,
    command: Option<String>,
}

impl Destination {
    #[cfg(test)]
    fn new(
        config: &CommandConfig,
        connection: &commands::Connection,
        user: &str,
    ) -> Result<Self, BackendError> {
        let resolved = config::resolve(config, connection)?;
        Self::resolved(config, connection, user, &resolved)
    }

    fn resolved(
        config: &CommandConfig,
        connection: &commands::Connection,
        user: &str,
        resolved: &config::Resolved,
    ) -> Result<Self, BackendError> {
        // The caller has already selected/authorized this account. Never
        // replace it with a different file or URL user during authentication.
        config::check_user(&resolved.host, user)?;
        let overrides = commands::url_overrides(
            connection.referer.as_deref(),
            config.ssh.allow_remote_hosts,
            config.ssh.allow_remote_command,
        );
        let command = overrides.get("command").unwrap_or(&config.command);
        let command = commands::remote_command(command, overrides.get("path").map(String::as_str));
        Ok(Self {
            host: resolved.host.clone(),
            port: resolved.port,
            user: user.to_owned(),
            command,
        })
    }
}

struct HostKeyCheck {
    host: String,
    port: u16,
    known_hosts: Vec<PathBuf>,
}

impl HostKeyCheck {
    async fn check(&self, presented: &PublicKeyOrCertificate) -> Result<bool, BackendError> {
        // Checking only the embedded key would silently omit CA, principal,
        // expiry and revocation checks. Certificates are not supported.
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Err(SshBackendError::HostCertificateNotSupported {
                host: self.host.clone(),
                port: self.port,
            }
            .into());
        };
        let host = self.host.clone();
        let port = self.port;
        let paths = self.known_hosts.clone();
        let key = key.clone();
        tokio::task::spawn_blocking(move || {
            let mut present = Vec::new();
            for path in &paths {
                let contents = match config::read_file(path, "known_hosts") {
                    Ok(contents) => contents,
                    Err(SshBackendError::FileInspect { source, .. })
                        if paths.len() > 1 && source.kind() == std::io::ErrorKind::NotFound =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                // All files are scanned BEFORE accepting any pin. A revoked
                // key in a later file must not be bypassed by an earlier match.
                for (index, line) in contents.lines().enumerate() {
                    let mut fields = line.split_whitespace();
                    if fields.next() != Some("@revoked") {
                        continue;
                    }
                    let malformed = || SshBackendError::MalformedRevokedRecord {
                        path: path.clone(),
                        line: index + 1,
                    };
                    let _hosts = fields.next().ok_or_else(malformed)?;
                    let kind = fields.next().ok_or_else(malformed)?;
                    let encoded = fields.next().ok_or_else(malformed)?;
                    let revoked = keys::PublicKey::from_openssh(&format!("{kind} {encoded}"))
                        .map_err(|source| SshBackendError::RevokedKeyParse {
                            path: path.clone(),
                            line: index + 1,
                            source,
                        })?;
                    if revoked.fingerprint(HashAlg::Sha256) == key.fingerprint(HashAlg::Sha256) {
                        return Err(SshBackendError::HostKeyRevoked {
                            host,
                            port,
                            path: path.clone(),
                        }
                        .into());
                    }
                }
                present.push(path);
            }
            let mut matched = false;
            for path in present {
                match keys::check_known_hosts_path(&host, port, &key, path) {
                    Ok(true) => matched = true,
                    Ok(false) => {}
                    Err(source @ keys::Error::KeyChanged { .. }) => {
                        return Err(SshBackendError::HostKeyChanged {
                            host,
                            port,
                            path: path.clone(),
                            source: Box::new(source),
                        }
                        .into());
                    }
                    Err(source) => {
                        return Err(SshBackendError::KnownHostsCheck {
                            host,
                            port,
                            path: path.clone(),
                            source: Box::new(source),
                        }
                        .into());
                    }
                }
            }
            if matched {
                Ok(true)
            } else {
                Err(SshBackendError::HostKeyUnknown {
                    host,
                    port,
                    path: paths.first().cloned().unwrap_or_default(),
                }
                .into())
            }
        })
        .await
        .map_err(SshBackendError::Join)?
    }
}

impl From<russh::Error> for BackendError {
    fn from(error: russh::Error) -> Self {
        Self::Ssh(SshBackendError::Russh(error))
    }
}

impl client::Handler for HostKeyCheck {
    type Error = BackendError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        self.check(key).await
    }

    async fn check_server_key_rekey(
        &mut self,
        key: client::RekeyServerKey<'_>,
    ) -> Result<bool, Self::Error> {
        self.check(key.presented).await
    }
}

// Dropping russh's Handle alone does not abort its background task. A cloned
// socket gives us an unconditional shutdown even if its message queue or a
// remote write is blocked. This guard also covers cancelled/timed-out setup.
struct Transport(StdTcpStream);

impl Drop for Transport {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

struct Connected {
    handle: Handle<HostKeyCheck>,
    _transport: Transport,
}

async fn connect(
    destination: &Destination,
    known_hosts: Vec<PathBuf>,
) -> Result<Connected, BackendError> {
    let stream = TcpStream::connect((destination.host.as_str(), destination.port))
        .await
        .map_err(|source| SshBackendError::ConnectSocket {
            host: destination.host.clone(),
            port: destination.port,
            source,
        })?;
    stream
        .set_nodelay(true)
        .map_err(|source| SshBackendError::TransportIo {
            operation: "disable Nagle's algorithm",
            source,
        })?;
    let stream = stream
        .into_std()
        .map_err(|source| SshBackendError::TransportIo {
            operation: "convert the socket",
            source,
        })?;
    let transport =
        Transport(
            stream
                .try_clone()
                .map_err(|source| SshBackendError::TransportIo {
                    operation: "clone the socket",
                    source,
                })?,
        );
    let stream = TcpStream::from_std(stream).map_err(|source| SshBackendError::TransportIo {
        operation: "register the socket",
        source,
    })?;
    let mut config = client::Config::default();
    config.window_size = WINDOW_SIZE;
    config.max_channels = 1;
    config.keepalive_interval = Some(Duration::from_secs(30));
    config.keepalive_max = 3;
    config.nodelay = true;
    let config = Arc::new(config);
    let handler = HostKeyCheck {
        host: destination.host.clone(),
        port: destination.port,
        known_hosts,
    };
    let handle = client::connect_stream(config, stream, handler).await?;
    Ok(Connected {
        handle,
        _transport: transport,
    })
}

async fn authenticate(
    ssh: &mut Handle<HostKeyCheck>,
    config: &CommandConfig,
    resolved: &config::Resolved,
    user: &str,
    password: Option<String>,
) -> Result<(), BackendError> {
    let password = password.or_else(|| {
        config
            .ssh
            .pass
            .as_ref()
            .map(|pass| pass.expose().to_owned())
    });
    for method in methods(&resolved.auth)? {
        let success = match method {
            Method::Password => {
                if let Some(password) = password.as_ref() {
                    ssh.authenticate_password(user, password.clone())
                        .await?
                        .success()
                } else {
                    false
                }
            }
            Method::PublicKey => authenticate_key(ssh, resolved, user).await?,
        };
        if success {
            return Ok(());
        }
    }
    Err(BackendError::Authentication)
}

struct LoadedIdentity {
    private: Option<keys::PrivateKey>,
    public: Option<keys::PublicKey>,
    unlock: Option<keys::Error>,
}

fn load_identity(path: &Path, required: bool) -> Result<LoadedIdentity, SshBackendError> {
    let mut identity = LoadedIdentity {
        private: None,
        public: None,
        unlock: None,
    };
    match config::read_file(path, "private key") {
        Ok(contents) => match keys::decode_secret_key(&contents, None) {
            Ok(private) => {
                identity.public = Some(private.public_key().clone());
                identity.private = Some(private);
            }
            Err(source @ keys::Error::KeyIsEncrypted) => identity.unlock = Some(source),
            Err(source) => {
                // OpenSSH also permits public-only IdentityFile entries for
                // selecting an agent identity with IdentitiesOnly.
                match keys::PublicKey::from_openssh(&contents) {
                    Ok(public) => identity.public = Some(public),
                    Err(_) => {
                        return Err(SshBackendError::PrivateKeyLoad {
                            path: path.to_owned(),
                            source,
                        });
                    }
                }
            }
        },
        Err(SshBackendError::FileInspect { source, .. })
            if !required && source.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if identity.public.is_none() {
        let mut public_path = path.as_os_str().to_owned();
        public_path.push(".pub");
        let public_path = PathBuf::from(public_path);
        match config::read_file(&public_path, "public key") {
            Ok(contents) => {
                identity.public =
                    Some(keys::PublicKey::from_openssh(&contents).map_err(|source| {
                        SshBackendError::PublicKeyLoad {
                            path: public_path,
                            source: Box::new(source),
                        }
                    })?);
            }
            Err(SshBackendError::FileInspect { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(identity)
}

async fn authenticate_key(
    ssh: &mut Handle<HostKeyCheck>,
    resolved: &config::Resolved,
    user: &str,
) -> Result<bool, BackendError> {
    let hash = ssh
        .best_supported_rsa_hash()
        .await?
        .unwrap_or(Some(HashAlg::Sha512));
    let mut unlock = None;
    for (index, path) in resolved.identities.iter().enumerate() {
        let path_owned = path.clone();
        let required = index == 0 && resolved.explicit_key;
        let identity = tokio::task::spawn_blocking(move || load_identity(&path_owned, required))
            .await
            .map_err(SshBackendError::Join)??;
        if let Some(private) = identity.private
            && ssh
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(private), hash))
                .await?
                .success()
        {
            return Ok(true);
        }
        let mut agent_matched = false;
        if let Some(public) = identity.public {
            let outcome =
                authenticate_agent(ssh, user, hash, &resolved.agent, Some(&public)).await?;
            if outcome.authenticated {
                return Ok(true);
            }
            agent_matched = outcome.matched;
        }
        if let Some(source) = identity.unlock
            && !agent_matched
            && unlock.is_none()
        {
            unlock = Some(SshBackendError::PrivateKeyUnlock {
                path: path.clone(),
                source: Box::new(source),
            });
        }
    }
    if !resolved.identities_only
        && authenticate_agent(ssh, user, hash, &resolved.agent, None)
            .await?
            .authenticated
    {
        return Ok(true);
    }
    if let Some(error) = unlock {
        return Err(error.into());
    }
    Ok(false)
}

#[derive(Default)]
struct AgentOutcome {
    authenticated: bool,
    matched: bool,
}

fn agent_identity_matches(key: &keys::PublicKey, selected: Option<&keys::PublicKey>) -> bool {
    selected.is_none_or(|selected| {
        selected.fingerprint(HashAlg::Sha256) == key.fingerprint(HashAlg::Sha256)
    })
}

#[cfg(unix)]
async fn authenticate_agent(
    ssh: &mut Handle<HostKeyCheck>,
    user: &str,
    hash: Option<HashAlg>,
    configured: &config::Agent,
    selected: Option<&keys::PublicKey>,
) -> Result<AgentOutcome, BackendError> {
    use keys::agent::{AgentIdentity, client::AgentClient};

    let connection = match configured {
        config::Agent::Disabled => return Ok(AgentOutcome::default()),
        config::Agent::Environment if std::env::var_os("SSH_AUTH_SOCK").is_none() => {
            return Ok(AgentOutcome::default());
        }
        config::Agent::Environment => AgentClient::connect_env().await,
        config::Agent::Socket(path) => AgentClient::connect_uds(path).await,
    };
    let mut agent = match connection {
        Ok(agent) => agent,
        Err(source) if matches!(configured, config::Agent::Socket(_)) => {
            return Err(SshBackendError::AgentOperation {
                operation: "connect",
                source: Box::new(source),
            }
            .into());
        }
        Err(error) => {
            tracing::debug!(%error, "SSH agent unavailable; continuing allowed authentication methods");
            return Ok(AgentOutcome::default());
        }
    };
    let identities = match agent.request_identities().await {
        Ok(identities) => identities,
        Err(source) if matches!(configured, config::Agent::Socket(_)) => {
            return Err(SshBackendError::AgentOperation {
                operation: "request identities",
                source: Box::new(source),
            }
            .into());
        }
        Err(error) => {
            tracing::debug!(%error, "SSH agent identities unavailable");
            return Ok(AgentOutcome::default());
        }
    };
    let mut outcome = AgentOutcome::default();
    for identity in identities {
        // Do not strip a certificate and pretend to authenticate with it.
        if let AgentIdentity::PublicKey { key, .. } = identity {
            if !agent_identity_matches(&key, selected) {
                continue;
            }
            let hash = key.algorithm().is_rsa().then_some(hash).flatten();
            match ssh
                .authenticate_publickey_with(user, key, hash, &mut agent)
                .await
            {
                Ok(result) => {
                    outcome.matched = true;
                    if result.success() {
                        outcome.authenticated = true;
                        return Ok(outcome);
                    }
                }
                Err(error) => {
                    tracing::debug!(%error, "SSH agent signing failed; continuing allowed authentication methods");
                }
            }
        }
    }
    Ok(outcome)
}

#[cfg(not(unix))]
async fn authenticate_agent(
    _ssh: &mut Handle<HostKeyCheck>,
    _user: &str,
    _hash: Option<HashAlg>,
    configured: &config::Agent,
    _selected: Option<&keys::PublicKey>,
) -> Result<AgentOutcome, BackendError> {
    if matches!(configured, config::Agent::Socket(_))
        || (matches!(configured, config::Agent::Environment)
            && std::env::var_os("SSH_AUTH_SOCK").is_some())
    {
        return Err(SshBackendError::AgentUnsupported.into());
    }
    Ok(AgentOutcome::default())
}

/// Connect, authenticate and wait for both PTY and shell/exec acceptance before
/// returning a terminal. Passwords are retained only during authentication.
/// Starts an authenticated remote PTY without a local subprocess.
///
/// # Errors
/// Returns [`BackendError`] if configuration, host trust, authentication, or remote PTY setup fails.
pub async fn spawn(
    config: &CommandConfig,
    connection: &commands::Connection,
    user: &str,
    password: Option<String>,
) -> Result<Spawned, BackendError> {
    let resolved = config::resolve_for_user(config, connection, Some(user))?;
    let destination = Destination::resolved(config, connection, user, &resolved)?;
    let mut ssh = timeout(
        CONNECT_TIMEOUT,
        connect(&destination, resolved.known_hosts.clone()),
    )
    .await
    .map_err(|source| SshBackendError::Timeout {
        stage: SshTimeoutStage::Connect,
        source,
    })??;
    let authentication = timeout(
        AUTH_TIMEOUT,
        authenticate(
            &mut ssh.handle,
            config,
            &resolved,
            &destination.user,
            password,
        ),
    )
    .await
    .map_err(|source| {
        BackendError::from(SshBackendError::Timeout {
            stage: SshTimeoutStage::Auth,
            source,
        })
    })
    .and_then(std::convert::identity);
    if let Err(error) = authentication {
        disconnect(&ssh.handle).await;
        return Err(error);
    }
    let setup = async {
        let mut channel = ssh.handle.channel_open_session().await?;
        let mut pending = VecDeque::new();
        channel
            .request_pty(true, "xterm-256color", 80, 30, 0, 0, &[])
            .await?;
        wait_reply(&mut channel, &mut pending, "PTY").await?;
        if let Some(command) = destination.command {
            channel.exec(true, command).await?;
        } else {
            channel.request_shell(true).await?;
        }
        wait_reply(&mut channel, &mut pending, "shell/exec").await?;
        Ok::<_, BackendError>((channel, pending))
    };
    let setup = timeout(REQUEST_TIMEOUT, setup)
        .await
        .map_err(|source| {
            BackendError::from(SshBackendError::Timeout {
                stage: SshTimeoutStage::PtyRequest,
                source,
            })
        })
        .and_then(std::convert::identity);
    let (channel, pending) = match setup {
        Ok(value) => value,
        Err(error) => {
            disconnect(&ssh.handle).await;
            return Err(error);
        }
    };
    let (spawned, io) = RemoteIo::new();
    tokio::spawn(run(ssh, channel, pending, io));
    Ok(spawned)
}

async fn wait_reply(
    channel: &mut Channel<Msg>,
    pending: &mut VecDeque<ChannelMsg>,
    request: &'static str,
) -> Result<(), BackendError> {
    let mut bytes = 0;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => {
                return Err(SshBackendError::RejectedRequest { request }.into());
            }
            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                return Err(SshBackendError::ClosedBeforeReply { request }.into());
            }
            Some(message) => {
                bytes += match &message {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => data.len(),
                    _ => 1,
                };
                if bytes > WINDOW_SIZE as usize || pending.len() >= 1024 {
                    return Err(SshBackendError::ExcessivePendingData { request }.into());
                }
                pending.push_back(message);
            }
        }
    }
}

async fn disconnect(ssh: &Handle<HostKeyCheck>) {
    let _ = timeout(
        DISCONNECT_TIMEOUT,
        ssh.disconnect(Disconnect::ByApplication, "terminal detached", ""),
    )
    .await;
}

async fn run(
    ssh: Connected,
    channel: Channel<Msg>,
    pending: VecDeque<ChannelMsg>,
    mut io: RemoteIo,
) {
    let (mut read, write) = channel.split();
    let code = pump(&mut read, &write, pending, &mut io).await;
    let _ = timeout(DISCONNECT_TIMEOUT, write.close()).await;
    disconnect(&ssh.handle).await;
    // Also shutdown the socket immediately rather than trusting the peer to
    // process a disconnect. Dropped output handles cannot hold a session open.
    drop(ssh);
    if let Some(code) = code {
        io.finish(code);
    }
}

async fn forward_input(
    input: &mut mpsc::Receiver<RemoteInput>,
    channel: &ChannelWriteHalf<Msg>,
) -> Result<(), russh::Error> {
    while let Some(input) = input.recv().await {
        match input {
            RemoteInput::Bytes(bytes) => channel.data_bytes(bytes).await?,
            RemoteInput::Resize(dimensions) => {
                channel
                    .window_change(u32::from(dimensions.cols), u32::from(dimensions.rows), 0, 0)
                    .await?;
            }
        }
    }
    Ok(())
}

async fn pump(
    read: &mut ChannelReadHalf,
    write: &ChannelWriteHalf<Msg>,
    mut pending: VecDeque<ChannelMsg>,
    io: &mut RemoteIo,
) -> Option<u32> {
    let input = forward_input(&mut io.input, write);
    tokio::pin!(input);
    let mut output = OutputState::default();
    loop {
        let paused = *io.paused.borrow();
        let message = tokio::select! {
            biased;
            _ = &mut io.stop => return None,
            changed = io.paused.changed() => {
                if changed.is_err() { return None; }
                continue;
            },
            result = &mut input => {
                return result.err().map(|_| FAILED_EXIT);
            },
            message = async {
                if let Some(message) = pending.pop_front() { Some(message) } else { read.wait().await }
            }, if !paused => message,
        };
        match output.accept(message) {
            OutputEvent::Pending => {}
            OutputEvent::Text(text) => {
                if !send_output(&io.output, &mut io.paused, &mut io.stop, text).await {
                    return None;
                }
            }
            OutputEvent::End { text, code } => {
                if !send_output(&io.output, &mut io.paused, &mut io.stop, text).await {
                    return None;
                }
                return Some(code);
            }
        }
    }
}

#[derive(Default)]
struct OutputState {
    stdout: Utf8Decoder,
    stderr: Utf8Decoder,
    status: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
enum OutputEvent {
    Pending,
    Text(String),
    End { text: String, code: u32 },
}

impl OutputState {
    fn accept(&mut self, message: Option<ChannelMsg>) -> OutputEvent {
        match message {
            Some(ChannelMsg::Data { data }) => OutputEvent::Text(self.stdout.decode(&data)),
            Some(ChannelMsg::ExtendedData { data, .. }) => {
                OutputEvent::Text(self.stderr.decode(&data))
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                self.status = Some(exit_status);
                OutputEvent::Pending
            }
            Some(ChannelMsg::ExitSignal { .. }) => {
                self.status = Some(FAILED_EXIT);
                OutputEvent::Pending
            }
            Some(ChannelMsg::Close) | None => OutputEvent::End {
                text: self.stdout.finish() + &self.stderr.finish(),
                code: self.status.unwrap_or(FAILED_EXIT),
            },
            // EOF ends the byte stream, not the channel: status and final
            // output may still arrive before Close. Never report success here.
            _ => OutputEvent::Pending,
        }
    }
}

async fn send_output(
    output: &mpsc::Sender<String>,
    paused: &mut watch::Receiver<bool>,
    stop: &mut oneshot::Receiver<()>,
    text: String,
) -> bool {
    if text.is_empty() {
        return true;
    }
    loop {
        let is_paused = *paused.borrow();
        tokio::select! {
            biased;
            _ = &mut *stop => return false,
            changed = paused.changed() => if changed.is_err() { return false; },
            permit = output.reserve(), if !is_paused => match permit {
                Ok(permit) => { permit.send(text); return true; },
                Err(_) => return false,
            },
        }
    }
}

// Keep incomplete codepoints across SSH packets, separately for stdout and
// extended data so an interleaved stderr packet cannot corrupt stdout UTF-8.
#[derive(Default)]
struct Utf8Decoder(Vec<u8>);

impl Utf8Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        let mut text = String::new();
        let mut consumed = 0;
        while consumed < self.0.len() {
            match std::str::from_utf8(&self.0[consumed..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    consumed = self.0.len();
                }
                Err(error) => {
                    let end = consumed + error.valid_up_to();
                    text.push_str(std::str::from_utf8(&self.0[consumed..end]).unwrap_or_default());
                    consumed = end;
                    let Some(length) = error.error_len() else {
                        break;
                    };
                    text.push(char::REPLACEMENT_CHARACTER);
                    consumed += length;
                }
            }
        }
        self.0.drain(..consumed);
        text
    }

    fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.0).into_owned();
        self.0.clear();
        text
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::config::SshConfig;

    use super::*;

    fn config() -> CommandConfig {
        CommandConfig {
            ssh: SshConfig {
                user: Some("alice".into()),
                host: "ssh.example.com".into(),
                auth: "password".into(),
                port: 22,
                known_hosts: "known_hosts".into(),
                allow_remote_hosts: false,
                allow_remote_command: false,
                pass: None,
                key: None,
                config: None,
                config_overrides: crate::config::SshConfigOverrides::default(),
            },
            command: "login".into(),
            force_ssh: true,
        }
    }

    fn referer(pairs: &[(&str, &str)]) -> commands::Connection {
        let mut url = url::Url::parse("https://wetty.example.com/ssh/alice").expect("valid URL");
        url.query_pairs_mut().extend_pairs(pairs.iter().copied());
        commands::Connection {
            referer: Some(url.to_string()),
            ..commands::Connection::default()
        }
    }

    #[test]
    fn concrete_errors_keep_transport_sources_and_actionable_messages() {
        use std::error::Error;
        let error: BackendError =
            russh::Error::IO(std::io::Error::from(std::io::ErrorKind::ConnectionReset)).into();
        let ssh = error.source().expect("SSH source");
        assert!(ssh.is::<SshBackendError>());
        let cause = ssh.source().expect("russh source");
        assert!(
            matches!(cause.downcast_ref::<russh::Error>(), Some(russh::Error::IO(source)) if source.kind() == std::io::ErrorKind::ConnectionReset)
        );

        for request in ["PTY", "shell/exec"] {
            let rejected = SshBackendError::RejectedRequest { request };
            assert!(rejected.to_string().contains(request));
            assert!(rejected.to_string().contains("rejected"));
            let closed = SshBackendError::ClosedBeforeReply { request };
            assert!(closed.to_string().contains("closed before accepting"));
        }
    }

    #[tokio::test]
    async fn timeout_and_worker_errors_preserve_their_typed_sources() {
        use std::error::Error;
        for stage in [
            SshTimeoutStage::Connect,
            SshTimeoutStage::Auth,
            SshTimeoutStage::PtyRequest,
        ] {
            let source = timeout(Duration::ZERO, std::future::pending::<()>())
                .await
                .expect_err("timeout");
            let error: BackendError = SshBackendError::Timeout { stage, source }.into();
            assert!(
                matches!(&error, BackendError::Ssh(SshBackendError::Timeout { stage: actual, .. }) if *actual == stage)
            );
            assert!(
                error
                    .to_string()
                    .contains(&format!("SSH {stage} timed out"))
            );
            assert!(
                error
                    .source()
                    .expect("SSH source")
                    .source()
                    .expect("timeout source")
                    .is::<tokio::time::error::Elapsed>()
            );
        }
        let worker = tokio::spawn(std::future::pending::<()>());
        worker.abort();
        let error: BackendError =
            SshBackendError::Join(worker.await.expect_err("cancelled worker")).into();
        assert!(
            matches!(&error, BackendError::Ssh(SshBackendError::Join(source)) if source.is_cancelled())
        );
        assert!(
            error
                .source()
                .expect("SSH source")
                .source()
                .expect("join source")
                .is::<tokio::task::JoinError>()
        );
    }

    #[test]
    fn authentication_method_errors_retain_the_invalid_method() {
        assert!(
            matches!(methods("keyboard-interactive"), Err(BackendError::Ssh(SshBackendError::UnsupportedAuthenticationMethod { method })) if method == "keyboard-interactive")
        );
        assert!(
            matches!(methods("password,password"), Err(BackendError::Ssh(SshBackendError::DuplicateAuthenticationMethod { method })) if method == "password")
        );
    }

    #[test]
    fn validation_accepts_only_supported_authentication_methods() {
        for auth in [
            "password",
            "publickey",
            "password,publickey",
            "publickey,password",
            "none",
        ] {
            let mut config = config();
            config.ssh.auth = auth.into();
            assert!(validate(&config).is_ok(), "supported method {auth}");
        }
        assert_eq!(
            methods("none").expect("legacy restriction"),
            [Method::PublicKey, Method::Password]
        );
        assert_eq!(
            methods("password, publickey").expect("ordered methods"),
            [Method::Password, Method::PublicKey]
        );
    }

    #[test]
    fn validation_rejects_unsupported_empty_and_duplicate_methods() {
        for auth in [
            "",
            " ",
            "keyboard-interactive",
            "gssapi-with-mic",
            "hostbased",
            "password,keyboard-interactive",
            "none,password",
            "password,",
            "password,password",
            "publickey,publickey",
            "password,publickey,password",
        ] {
            let mut config = config();
            config.ssh.auth = auth.into();
            assert!(
                matches!(
                    validate(&config),
                    Err(BackendError::Ssh(
                        SshBackendError::UnsupportedAuthenticationMethod { .. }
                            | SshBackendError::DuplicateAuthenticationMethod { .. }
                    ))
                ),
                "invalid method {auth}"
            );
        }
    }

    #[test]
    fn validation_reports_missing_config_files_instead_of_ignoring_them() {
        let file = TestFile::new("");
        let path = file.0.clone();
        drop(file);
        let mut config = config();
        config.ssh.config = Some(path.to_string_lossy().into_owned());
        assert!(
            matches!(validate(&config), Err(BackendError::Ssh(SshBackendError::ConfigRead { path: actual, source }))
            if actual == path && source.kind() == std::io::ErrorKind::NotFound)
        );
        config.ssh.config = Some(String::new());
        assert!(matches!(
            validate(&config),
            Err(BackendError::Ssh(SshBackendError::EmptyPath))
        ));
    }

    #[test]
    fn validation_rejects_host_key_bypass_and_empty_paths() {
        for path in ["/dev/null", ""] {
            let mut config = config();
            config.ssh.known_hosts = path.into();
            assert!(matches!(
                validate(&config),
                Err(BackendError::Ssh(
                    SshBackendError::UnsafeKnownHosts { .. } | SshBackendError::EmptyPath
                ))
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn validation_rejects_a_symlink_to_dev_null() {
        let file = TestFile::new("");
        std::fs::remove_file(&file.0).expect("remove fixture");
        std::os::unix::fs::symlink("/dev/null", &file.0).expect("create alias");
        let mut config = config();
        config.ssh.known_hosts = file.0.to_string_lossy().into_owned();
        assert!(matches!(
            validate(&config),
            Err(BackendError::Ssh(SshBackendError::UnsafeKnownHosts { .. }))
        ));
    }

    #[test]
    fn destination_requests_a_shell_for_login_and_exec_for_other_commands() {
        let mut config = config();
        let connection = commands::Connection::default();
        let shell = Destination::new(&config, &connection, "alice").expect("shell target");
        assert!(shell.command.is_none());
        config.command = "printf '%s' 'hello; world'".into();
        let exec = Destination::new(&config, &connection, "alice").expect("exec target");
        assert_eq!(exec.command.as_deref(), Some("printf '%s' 'hello; world'"));
    }

    #[tokio::test]
    async fn a_signed_in_visitor_cannot_name_another_user_in_the_host_override() {
        let mut config = config();
        config.ssh.allow_remote_hosts = true;
        config.ssh.key = Some("/keys/wetty".into());
        let signed_in = |host| {
            let connection = referer(&[("host", host)]);
            async move {
                commands::Connection {
                    authorization: Some(crate::services::auth::testing::signed_in("alice").await),
                    ..connection
                }
            }
        };
        let connection = signed_in("root@other.example.com").await;
        assert!(matches!(
            Destination::new(&config, &connection, "alice"),
            Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
        ));
        for host in ["alice@other.example.com", "other.example.com"] {
            let connection = signed_in(host).await;
            let destination = Destination::new(&config, &connection, "alice").expect("own account");
            assert_eq!(destination.user, "alice");
            assert_eq!(destination.host, "other.example.com");
        }
    }

    #[test]
    fn destination_ignores_url_overrides_without_permission() {
        let config = config();
        let connection = referer(&[
            ("host", "mallory@other.example.com"),
            ("port", "2022"),
            ("command", "id"),
            ("path", "/srv"),
        ]);
        let destination =
            Destination::new(&config, &connection, "alice").expect("configured target");
        assert_eq!(destination.host, "ssh.example.com");
        assert_eq!(destination.user, "alice");
        assert_eq!(destination.port, 22);
        assert!(destination.command.is_none());
    }

    #[test]
    fn destination_preserves_allowed_host_port_command_and_path_overrides() {
        let mut config = config();
        config.ssh.allow_remote_hosts = true;
        config.ssh.allow_remote_command = true;
        let connection = referer(&[
            ("host", "bob@[::1]"),
            ("port", "2022"),
            ("command", "printf SAFE"),
            ("path", "/srv/it's here"),
        ]);
        let destination = Destination::new(&config, &connection, "alice").expect("URL target");
        assert_eq!(destination.host, "::1");
        assert_eq!(
            configured_user(&config, &connection)
                .expect("URL account")
                .as_deref(),
            Some("bob")
        );
        assert_eq!(destination.user, "alice");
        assert_eq!(destination.port, 2022);
        assert_eq!(
            destination.command.as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv/it'\''\'\'''\''s here'\'';printf SAFE'")
        );
    }

    #[test]
    fn a_login_working_directory_uses_the_existing_quoted_shell_wrapper() {
        let mut config = config();
        config.ssh.allow_remote_command = true;
        let destination = Destination::new(&config, &referer(&[("path", "/srv")]), "alice")
            .expect("working directory");
        assert_eq!(
            destination.command.as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv'\'';$SHELL'")
        );
    }

    #[test]
    fn destination_rejects_invalid_hosts_usernames_and_ports() {
        for host in [
            "",
            "alice@",
            "@host",
            "white space",
            "host\0name",
            "[::1",
            "::1]",
            "[not-ipv6]",
            "example.com:2222",
            "host/path",
            "host?query",
        ] {
            let mut config = config();
            config.ssh.host = host.into();
            assert!(
                matches!(
                    Destination::new(&config, &commands::Connection::default(), "alice"),
                    Err(BackendError::Ssh(
                        SshBackendError::InvalidDestination { .. }
                            | SshBackendError::InvalidBracketedHost { .. }
                    ))
                ),
                "invalid host {host:?}"
            );
        }
        for user in ["", "alice\0suffix", "alice\nsuffix"] {
            assert!(Destination::new(&config(), &commands::Connection::default(), user).is_err());
        }
        let mut config = config();
        config.ssh.port = 0;
        assert!(Destination::new(&config, &commands::Connection::default(), "alice").is_err());
        config.ssh.port = 22;
        config.ssh.allow_remote_hosts = true;
        for port in ["", "0", "-1", "65536", "port"] {
            let error = Destination::new(&config, &referer(&[("port", port)]), "alice")
                .err()
                .expect("invalid port");
            if port == "0" {
                assert!(matches!(
                    error,
                    BackendError::Ssh(SshBackendError::ZeroPort)
                ));
            } else {
                assert!(
                    matches!(error, BackendError::Ssh(SshBackendError::InvalidPort { value, .. }) if value == port)
                );
            }
        }
    }

    fn public_key(seed: u8) -> keys::PublicKey {
        let key = keys::ssh_key::private::Ed25519Keypair::from_seed(&[seed; 32]);
        keys::PrivateKey::from(key).public_key().clone()
    }

    struct TestFile(PathBuf);

    impl TestFile {
        fn new(contents: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "wetty-ssh-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .expect("unique fixture file");
            file.write_all(contents.as_bytes()).expect("write fixture");
            Self(path)
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[tokio::test]
    async fn host_key_check_accepts_only_the_actual_pinned_host_and_port() {
        let key = public_key(1);
        let file = TestFile::new(&format!(
            "[target.example.com]:2022 {}\n",
            key.to_openssh().expect("public key")
        ));
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 2022,
            known_hosts: vec![file.0.clone()],
        };
        let presented = PublicKeyOrCertificate::from(key);
        assert!(check.check(&presented).await.expect("pinned key"));
        check.port = 22;
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
        check.port = 2022;
        check.host = "configured.example.com".into();
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
    }

    #[tokio::test]
    async fn host_key_check_rejects_unknown_and_changed_keys() {
        let key = public_key(2);
        let unknown = TestFile::new("");
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            known_hosts: vec![unknown.0.clone()],
        };
        assert!(matches!(
            check
                .check(&PublicKeyOrCertificate::from(key.clone()))
                .await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
        let pinned = TestFile::new(&format!(
            "target.example.com {}\n",
            public_key(3).to_openssh().expect("public key")
        ));
        check.known_hosts = vec![pinned.0.clone()];
        assert!(matches!(
            check.check(&PublicKeyOrCertificate::from(key)).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged { source, .. }))
                if matches!(*source, keys::Error::KeyChanged { .. })
        ));
    }

    #[tokio::test]
    async fn a_revoked_key_is_denied_even_when_an_ordinary_pin_matches() {
        let key = public_key(5);
        let encoded = key.to_openssh().expect("public key");
        let file = TestFile::new(&format!(
            "target.example.com {encoded}\n@revoked target.example.com {encoded}\n"
        ));
        let check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            known_hosts: vec![file.0.clone()],
        };
        assert!(matches!(
            check.check(&PublicKeyOrCertificate::from(key)).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
    }

    #[tokio::test]
    async fn missing_known_hosts_is_not_trusted() {
        let file = TestFile::new("");
        let check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            known_hosts: vec![file.0.clone()],
        };
        drop(file);
        assert!(matches!(
            check
                .check(&PublicKeyOrCertificate::from(public_key(4)))
                .await,
            Err(BackendError::Ssh(SshBackendError::FileInspect { source, .. })) if source.kind() == std::io::ErrorKind::NotFound
        ));
    }

    #[tokio::test]
    async fn malformed_and_unparseable_revocations_have_concrete_categories() {
        use std::error::Error;
        let malformed = TestFile::new("@revoked target.example.com\n");
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            known_hosts: vec![malformed.0.clone()],
        };
        let key = PublicKeyOrCertificate::from(public_key(8));
        assert!(matches!(
            check.check(&key).await,
            Err(BackendError::Ssh(SshBackendError::MalformedRevokedRecord {
                line: 1,
                ..
            }))
        ));
        let invalid = TestFile::new("@revoked target.example.com ssh-ed25519 not-a-key\n");
        check.known_hosts = vec![invalid.0.clone()];
        let error = check.check(&key).await.expect_err("invalid revoked key");
        assert!(matches!(
            &error,
            BackendError::Ssh(SshBackendError::RevokedKeyParse { line: 1, .. })
        ));
        assert!(
            error
                .source()
                .expect("SSH source")
                .source()
                .expect("key parse source")
                .is::<keys::ssh_key::Error>()
        );
    }

    #[tokio::test]
    async fn multiple_known_hosts_never_bypass_revocation_or_changed_keys() {
        let key = public_key(11);
        let encoded = key.to_openssh().expect("public key");
        let good = TestFile::new(&format!("target.example.com {encoded}\n"));
        let revoked = TestFile::new(&format!("@revoked target.example.com {encoded}\n"));
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            known_hosts: vec![good.0.clone(), revoked.0.clone()],
        };
        let presented = PublicKeyOrCertificate::from(key);
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
        let changed = TestFile::new(&format!(
            "target.example.com {}\n",
            public_key(12).to_openssh().expect("other public key")
        ));
        check.known_hosts = vec![good.0.clone(), changed.0.clone()];
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged { .. }))
        ));
        let empty = TestFile::new("");
        check.known_hosts = vec![empty.0.clone(), good.0.clone()];
        assert!(check.check(&presented).await.expect("second-file pin"));
        let missing = empty.0.clone();
        drop(empty);
        check.known_hosts = vec![missing, good.0.clone()];
        assert!(
            check
                .check(&presented)
                .await
                .expect("missing optional pin file")
        );
    }

    #[tokio::test]
    async fn config_alias_checks_the_effective_hostname_and_port() {
        let key = public_key(13);
        let pin = TestFile::new(&format!(
            "[real.example.com]:2022 {}\n",
            key.to_openssh().expect("public key")
        ));
        let file = TestFile::new(&format!(
            "Host alias\n HostName real.example.com\n Port 2022\n User deploy\n UserKnownHostsFile {}\n",
            pin.0.display()
        ));
        let mut config = config();
        config.ssh.host = "alias".into();
        config.ssh.config = Some(file.0.to_string_lossy().into_owned());
        let resolved = super::config::resolve(&config, &commands::Connection::default())
            .expect("alias config");
        let check = HostKeyCheck {
            host: resolved.host,
            port: resolved.port,
            known_hosts: resolved.known_hosts,
        };
        assert!(
            check
                .check(&PublicKeyOrCertificate::from(key))
                .await
                .expect("effective identity pin")
        );
    }

    #[test]
    fn configured_public_only_identity_selects_matching_agent_keys() {
        let selected = public_key(14);
        let file = TestFile::new(&selected.to_openssh().expect("public key"));
        let loaded = load_identity(&file.0, true).expect("public-only identity");
        assert!(loaded.private.is_none());
        assert!(loaded.unlock.is_none());
        let public = loaded.public.expect("selected public key");
        assert!(agent_identity_matches(&selected, Some(&public)));
        assert!(!agent_identity_matches(&public_key(15), Some(&public)));
        assert!(agent_identity_matches(&public_key(15), None));
    }

    #[test]
    fn decoder_joins_split_utf8_and_replaces_invalid_or_final_truncated_bytes() {
        let mut decoder = Utf8Decoder::default();
        let text: String = "é€😀"
            .as_bytes()
            .iter()
            .map(|byte| decoder.decode(&[*byte]))
            .collect();
        assert_eq!(text, "é€😀");
        assert_eq!(decoder.finish(), "");
        assert_eq!(decoder.decode(b"a\xffb\xe2\x82"), "a�b");
        assert_eq!(decoder.finish(), "�");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn eof_does_not_finish_or_report_success_without_exit_status() {
        let mut output = OutputState::default();
        assert_eq!(output.accept(Some(ChannelMsg::Eof)), OutputEvent::Pending);
        assert_eq!(
            output.accept(Some(ChannelMsg::Close)),
            OutputEvent::End {
                text: String::new(),
                code: FAILED_EXIT
            }
        );
        assert_eq!(
            OutputState::default().accept(None),
            OutputEvent::End {
                text: String::new(),
                code: FAILED_EXIT
            }
        );
    }

    #[test]
    fn exit_status_and_final_output_are_preserved_until_channel_close() {
        let mut output = OutputState::default();
        assert_eq!(
            output.accept(Some(ChannelMsg::Data {
                data: bytes::Bytes::from_static(b"\xe2")
            })),
            OutputEvent::Text(String::new())
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::ExtendedData {
                data: bytes::Bytes::from_static(b"stderr"),
                ext: 1
            })),
            OutputEvent::Text("stderr".into())
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::Data {
                data: bytes::Bytes::from_static(b"\x82\xac")
            })),
            OutputEvent::Text("€".into())
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::ExitStatus { exit_status: 7 })),
            OutputEvent::Pending
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::Data {
                data: bytes::Bytes::from_static(b"tail\xe2")
            })),
            OutputEvent::Text("tail".into())
        );
        assert_eq!(output.accept(Some(ChannelMsg::Eof)), OutputEvent::Pending);
        assert_eq!(
            output.accept(Some(ChannelMsg::Close)),
            OutputEvent::End {
                text: "�".into(),
                code: 7
            }
        );
    }

    #[test]
    fn a_status_received_after_eof_is_not_lost() {
        let mut output = OutputState::default();
        assert_eq!(output.accept(Some(ChannelMsg::Eof)), OutputEvent::Pending);
        assert_eq!(
            output.accept(Some(ChannelMsg::ExitStatus { exit_status: 0 })),
            OutputEvent::Pending
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::Close)),
            OutputEvent::End {
                text: String::new(),
                code: 0
            }
        );
    }

    #[tokio::test]
    async fn dropping_terminal_interrupts_a_backpressured_output_send() {
        let (spawned, mut io) = RemoteIo::new();
        while io.output.try_send("queued".into()).is_ok() {}
        let send = send_output(&io.output, &mut io.paused, &mut io.stop, "blocked".into());
        tokio::pin!(send);
        assert!(timeout(Duration::from_millis(20), &mut send).await.is_err());
        drop(spawned.terminal);
        assert!(
            !timeout(Duration::from_secs(1), send)
                .await
                .expect("stop interrupts queue wait")
        );
    }

    #[tokio::test]
    async fn paused_output_waits_for_resume_and_is_still_cancellable() {
        let (mut spawned, mut io) = RemoteIo::new();
        spawned.terminal.pause();
        let send = send_output(
            &io.output,
            &mut io.paused,
            &mut io.stop,
            "after resume".into(),
        );
        tokio::pin!(send);
        assert!(timeout(Duration::from_millis(20), &mut send).await.is_err());
        assert!(spawned.output.try_recv().is_err());
        spawned.terminal.resume();
        assert!(
            timeout(Duration::from_secs(1), send)
                .await
                .expect("resume delivers output")
        );
        assert_eq!(spawned.output.recv().await.as_deref(), Some("after resume"));

        let (spawned, mut io) = RemoteIo::new();
        spawned.terminal.pause();
        let send = send_output(
            &io.output,
            &mut io.paused,
            &mut io.stop,
            "never delivered".into(),
        );
        tokio::pin!(send);
        assert!(timeout(Duration::from_millis(20), &mut send).await.is_err());
        drop(spawned.terminal);
        assert!(
            !timeout(Duration::from_secs(1), send)
                .await
                .expect("stop interrupts paused output")
        );
    }

    #[tokio::test]
    async fn transport_drop_closes_the_socket_without_a_peer_disconnect_reply() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("listener");
        let stream = TcpStream::connect(listener.local_addr().expect("address"))
            .await
            .expect("connection");
        let (mut peer, _) = listener.accept().await.expect("accepted connection");
        let transport = Transport(stream.into_std().expect("standard socket"));
        drop(transport);
        let mut byte = [0];
        assert_eq!(
            timeout(Duration::from_secs(1), peer.read(&mut byte))
                .await
                .expect("socket closes promptly")
                .expect("EOF"),
            0
        );
    }
}
