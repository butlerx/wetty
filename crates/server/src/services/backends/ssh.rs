//! In-process SSH terminals, signed in to the way the OpenSSH client would.

use std::collections::VecDeque;
use std::net::{Shutdown, TcpStream as StdTcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, Handle, Msg};
use russh::keys;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::{BackendError, Prompter, RemoteInput, RemoteIo, Spawned};
use crate::config::{CommandConfig, Secret};
use crate::services::commands;

mod auth;
mod config;
mod host_keys;
mod notices;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod testing;

use auth::{SignIn, methods};
use host_keys::{HostKeyCheck, HostKeyPolicy, ServerHandler};
use notices::Notices;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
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
        "SSH authentication method {method:?} is unsupported: use password, publickey, keyboard-interactive, or none for all of them"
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
    #[error(
        "StrictHostKeyChecking needs an SSH known_hosts file with the server's key in it, not {path:?}"
    )]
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
    #[error(
        "The SSH host key of {host}:{port} isn't in {path:?}, so the connection was refused. Check the key and add it with ssh-keyscan, or leave ssh.knownHosts unset to remember a host's first key."
    )]
    HostKeyUnknown {
        host: String,
        port: u16,
        path: PathBuf,
    },
    #[error(
        "The SSH host key of {host}:{port} is not the one recorded in {path:?}. Someone may be intercepting the connection. If the server was reinstalled, remove its old entry from that file and connect again."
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
    #[error("Cannot load SSH private key {path:?}: {source}")]
    PrivateKeyLoad {
        path: PathBuf,
        #[source]
        source: keys::Error,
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
    #[error("{user}@{host}: Permission denied ({methods}).")]
    PermissionDenied {
        user: String,
        host: String,
        /// What the server would still accept.
        methods: String,
    },
    #[error("The SSH server closed the connection")]
    ConnectionClosed,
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

/// Refuse options that cannot be honored by the in-process backend.
///
/// # Errors
/// Returns [`BackendError::Ssh`] for unsupported options or unsafe host-key configuration.
pub fn validate(config: &CommandConfig) -> Result<(), BackendError> {
    let resolved = config::resolve(config, &commands::Connection::default())?;
    if resolved.policy == HostKeyPolicy::Off {
        tracing::warn!(
            "SSH host keys are not checked: anyone able to intercept a connection can read its passwords. Unset ssh.knownHosts to remember each host's first key"
        );
    }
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
        // Falls back to the account database: a service may start without HOME.
        let home = std::env::home_dir().ok_or_else(|| SshBackendError::MissingHome {
            path: PathBuf::from(value),
        })?;
        return Ok(home.join(relative));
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

impl From<russh::Error> for BackendError {
    fn from(error: russh::Error) -> Self {
        Self::Ssh(SshBackendError::Russh(error))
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
    handle: Handle<ServerHandler>,
    _transport: Transport,
}

async fn connect(
    destination: &Destination,
    resolved: &config::Resolved,
    notices: &Notices,
) -> Result<Connected, BackendError> {
    let check = HostKeyCheck {
        host: destination.host.clone(),
        port: destination.port,
        known_hosts: resolved.known_hosts.clone(),
        policy: resolved.policy,
    };
    let preferred = check.preferred().await?;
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
    config.preferred = preferred;
    let config = Arc::new(config);
    let handler = ServerHandler::new(check, notices.clone());
    let handle = client::connect_stream(config, stream, handler).await?;
    Ok(Connected {
        handle,
        _transport: transport,
    })
}

/// Connect, authenticate and wait for both PTY and shell/exec acceptance before
/// returning a terminal. `prompter` asks the visitor for passwords, codes and
/// passphrases; answers are kept only until they are sent.
///
/// # Errors
/// Returns [`BackendError`] if configuration, host trust, authentication, or remote PTY setup fails.
pub async fn spawn(
    config: &CommandConfig,
    connection: &commands::Connection,
    user: &str,
    prompter: &mut impl Prompter,
) -> Result<Spawned, BackendError> {
    let resolved = config::resolve_for_user(config, connection, Some(user))?;
    let destination = Destination::resolved(config, connection, user, &resolved)?;
    let notices = Notices::default();
    let connected = prompter
        .attend(timeout(
            CONNECT_TIMEOUT,
            connect(&destination, &resolved, &notices),
        ))
        .await?;
    notices.show(prompter)?;
    let mut ssh = connected.map_err(|source| SshBackendError::Timeout {
        stage: SshTimeoutStage::Connect,
        source,
    })??;
    let password = config.ssh.pass.as_ref().map(Secret::expose);
    let authentication = SignIn::new(
        &mut ssh.handle,
        prompter,
        &notices,
        &resolved,
        &destination.user,
        password,
    )
    .run()
    .await;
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

async fn disconnect(ssh: &Handle<ServerHandler>) {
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
    use super::testing::{TestFile, config};
    use super::*;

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
    fn validation_accepts_only_supported_authentication_methods() {
        for auth in [
            "password",
            "publickey",
            "password,publickey",
            "publickey,password",
            "keyboard-interactive",
            "publickey,keyboard-interactive,password",
            "none",
        ] {
            let mut config = config();
            config.ssh.auth = auth.into();
            assert!(validate(&config).is_ok(), "supported method {auth}");
        }
    }

    #[test]
    fn validation_rejects_unsupported_empty_and_duplicate_methods() {
        for auth in [
            "",
            " ",
            "gssapi-with-mic",
            "hostbased",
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
    fn dev_null_turns_host_key_checking_off_and_an_empty_path_is_refused() {
        let mut config = config();
        config.ssh.config_overrides.known_hosts = true;
        config.ssh.known_hosts = "/dev/null".into();
        assert_eq!(policy(&config).expect("allowed"), HostKeyPolicy::Off);
        config.ssh.known_hosts = String::new();
        assert!(matches!(
            validate(&config),
            Err(BackendError::Ssh(SshBackendError::EmptyPath))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_dev_null_counts_as_dev_null() {
        let file = TestFile::new("");
        std::fs::remove_file(&file.0).expect("remove fixture");
        std::os::unix::fs::symlink("/dev/null", &file.0).expect("create alias");
        let mut config = config();
        config.ssh.known_hosts = file.0.to_string_lossy().into_owned();
        assert_eq!(policy(&config).expect("allowed"), HostKeyPolicy::Off);
    }

    fn policy(config: &CommandConfig) -> Result<HostKeyPolicy, BackendError> {
        Ok(config::resolve(config, &commands::Connection::default())?.policy)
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
        let signed_in = |host| commands::Connection {
            authorization: Some(crate::services::auth::testing::signed_in("alice")),
            ..referer(&[("host", host)])
        };
        let connection = signed_in("root@other.example.com");
        assert!(matches!(
            Destination::new(&config, &connection, "alice"),
            Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
        ));
        for host in ["alice@other.example.com", "other.example.com"] {
            let connection = signed_in(host);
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
