//! In-process SSH terminals, signed in to the way the OpenSSH client would.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use russh::client::{Handle, Msg};
use russh::keys;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::{BackendError, Prompter, RemoteInput, RemoteIo, Spawned};
use crate::config::{CommandConfig, Secret};
use crate::services::commands;

mod algorithms;
mod auth;
mod config;
mod host_keys;
mod notices;
mod patterns;
mod route;
#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod testing;

use auth::{ServerPassword, SignIn, methods};
use config::MatchExec;
use host_keys::{HostKeyPolicy, ServerHandler};
use notices::Notices;
use route::Connected;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const WINDOW_SIZE: u32 = 256 * 1024;
const FAILED_EXIT: u32 = 255;

/// The setup stage whose bounded wait expired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshTimeoutStage {
    Auth,
    PtyRequest,
}

impl std::fmt::Display for SshTimeoutStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auth => "authentication",
            Self::PtyRequest => "terminal request",
        })
    }
}

/// A server that sent another key than the one recorded, as `ssh` reports it.
#[derive(Debug, thiserror::Error)]
#[error(
    "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
     @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
     @@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
     IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\n\
     Someone could be eavesdropping on you right now (man-in-the-middle attack)!\n\
     It is also possible that a host key has just been changed.\n\
     The fingerprint for the {kind} key sent by the remote host is\n\
     {fingerprint}.\n\
     Please contact your system administrator.\n\
     Add correct host key in {} to get rid of this message.\n\
     Offending {recorded} key in {}:{line}\n\
     Host key for {host} has changed and you have requested strict checking.\n\
     Host key verification failed.",
    add_to.display(), path.display()
)]
pub struct ChangedHostKey {
    pub host: String,
    /// The type and fingerprint of the key the server sent.
    pub kind: &'static str,
    pub fingerprint: String,
    /// The file the operator can add keys to.
    pub add_to: PathBuf,
    /// The type of the key recorded instead, and where.
    pub recorded: &'static str,
    pub path: PathBuf,
    pub line: usize,
}

/// SSH validation and transport failures retain their concrete causes.
#[derive(Debug, thiserror::Error)]
pub enum SshBackendError {
    #[error(
        "SSH authentication method {method:?} is unsupported: use password, publickey, keyboard-interactive, or none for all of them"
    )]
    UnsupportedAuthenticationMethod { method: String },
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
    #[error("The SSH configuration sets {directive} for this host, which WeTTY doesn't support")]
    UnsupportedConfigDirective { directive: &'static str },
    #[error("The SSH configuration refuses this host: {reason}")]
    RefusedByConfig { reason: String },
    #[error("SSH config policy {directive}={value:?} is not supported")]
    UnsupportedConfigPolicy { directive: String, value: String },
    #[error("Unsupported SSH config path token {token:?} in {value:?}")]
    UnsupportedConfigPathToken { value: String, token: Option<char> },
    #[error("SSH path {value:?} uses an environment variable that isn't set")]
    MissingVariable { value: String },
    #[error("SSH path {value:?} is in another account's home directory, which isn't supported")]
    OtherHome { value: String },
    #[error("ProxyJump passes through too many hosts")]
    TooManyJumps,
    #[error("SSH config/include tree {path:?} exceeds the bounded file, depth, or byte limit")]
    ConfigLimit { path: PathBuf },
    #[error("SSH {kind} {path:?} exceeds the {limit}-byte limit")]
    FileTooLarge {
        kind: &'static str,
        path: PathBuf,
        limit: u64,
    },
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
    #[error("The SSH host certificate of {host} was refused: {reason}")]
    HostCertificateInvalid { host: String, reason: &'static str },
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
        "No {kind} host key is known for {host} and you have requested strict checking.\nHost key verification failed."
    )]
    HostKeyUnknown { host: String, kind: &'static str },
    #[error(transparent)]
    HostKeyChanged(Box<ChangedHostKey>),
    #[error("Cannot load SSH private key {path:?}: {source}")]
    PrivateKeyLoad {
        path: PathBuf,
        #[source]
        source: keys::Error,
    },
    #[error("ssh: Could not resolve hostname {host}: {}", reason(source))]
    Resolve {
        host: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ssh: connect to host {host} port {port}: {}", reason(source))]
    ConnectSocket {
        host: String,
        port: u16,
        #[source]
        source: std::io::Error,
    },
    #[error("Cannot reach {host} port {port} through the jump host: {source}")]
    Forward {
        host: String,
        port: u16,
        #[source]
        source: russh::Error,
    },
    #[error("Cannot run the SSH ProxyCommand: {source}")]
    ProxyCommand {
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
    #[error("Connection closed by remote host")]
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

/// An OS error in the words `ssh` uses, without Rust's additions.
fn reason(error: &std::io::Error) -> String {
    let text = error.to_string();
    let text = text
        .strip_prefix("failed to lookup address information: ")
        .unwrap_or(&text);
    text.split(" (os error ").next().unwrap_or(text).to_owned()
}

/// An error in the words `ssh` uses, when all it says is that the server left.
fn closed(error: BackendError) -> BackendError {
    match error {
        BackendError::Ssh(SshBackendError::Russh(
            russh::Error::RecvError
            | russh::Error::SendError
            | russh::Error::Disconnect
            | russh::Error::HUP,
        )) => SshBackendError::ConnectionClosed.into(),
        error => error,
    }
}

/// Checks the SSH settings, and warns the operator about risky or unused ones.
///
/// # Errors
/// Returns why connections to the configured host will fail.
pub fn validate(config: &CommandConfig) -> Result<(), BackendError> {
    let connection = commands::Connection::default();
    let user = config.ssh.user.as_deref().filter(|user| !user.is_empty());
    let (files, resolved) = config::resolve(
        config,
        &connection,
        user.unwrap_or("wetty"),
        None,
        MatchExec::Skip,
    )?;
    let ignored = files.ignored(&config.ssh.host);
    route::plan(&files, resolved.clone(), MatchExec::Skip)?;
    if !ignored.is_empty() {
        tracing::warn!(
            settings = ignored.join(", "),
            "some settings in the SSH configuration have no effect in WeTTY"
        );
    }
    if resolved.policy == HostKeyPolicy::Off {
        tracing::warn!(
            "SSH host keys are not checked: anyone able to intercept a connection can read its passwords. Unset ssh.knownHosts to remember each host's first key"
        );
    }
    Ok(())
}

/// The account to sign in as, or `None` to ask the browser for one.
///
/// # Errors
/// Returns typed SSH config, policy, or destination errors.
pub async fn configured_user(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Result<Option<String>, BackendError> {
    let (config, connection) = (config.clone(), connection.clone());
    // Reads files, and may run the operator's `Match exec` commands.
    tokio::task::spawn_blocking(move || config::user(&config, &connection))
        .await
        .map_err(SshBackendError::Join)?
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

/// The command to run instead of a shell, from the page or `WeTTY`'s settings.
fn command(config: &CommandConfig, connection: &commands::Connection) -> Option<String> {
    let overrides = commands::url_overrides(
        connection.referer.as_deref(),
        config.ssh.allow_remote_hosts,
        config.ssh.allow_remote_command,
    );
    let command = overrides.get("command").unwrap_or(&config.command);
    commands::remote_command(command, overrides.get("path").map(String::as_str))
}

impl From<russh::Error> for BackendError {
    fn from(error: russh::Error) -> Self {
        Self::Ssh(SshBackendError::Russh(error))
    }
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
    let command = command(config, connection);
    let route = {
        let (config, connection) = (config.clone(), connection.clone());
        let (user, command) = (user.to_owned(), command.clone());
        prompter
            .attend(tokio::task::spawn_blocking(move || {
                let (files, target) = config::resolve(
                    &config,
                    &connection,
                    &user,
                    command.as_deref(),
                    MatchExec::Run,
                )?;
                route::plan(&files, target, MatchExec::Run)
            }))
            .await?
            .map_err(SshBackendError::Join)??
    };
    let notices = Notices::default();
    let mut route = route;
    if let Some(target) = route.last_mut() {
        drop_missing_key(target, &notices);
        notices.show(prompter)?;
    }
    let mut password = ServerPassword::new(config.ssh.pass.as_ref().map(Secret::expose));
    let mut reached = None;
    for hop in &route {
        let connected = prompter
            .attend(timeout(
                hop.connect_timeout,
                Box::pin(route::connect(hop, reached.take(), &notices)),
            ))
            .await?;
        notices.show(prompter)?;
        let mut connected = connected.map_err(|_| SshBackendError::ConnectSocket {
            host: hop.host.clone(),
            port: hop.port,
            source: std::io::Error::new(std::io::ErrorKind::TimedOut, "Connection timed out"),
        })??;
        let sign_in = SignIn::new(
            &mut connected.handle,
            prompter,
            &notices,
            hop,
            &mut password,
        );
        if let Err(error) = Box::pin(sign_in.run()).await {
            disconnect(&connected.handle).await;
            return Err(error);
        }
        reached = Some(connected);
    }
    // A route always ends at its destination.
    let (Some(ssh), Some(target)) = (reached, route.last()) else {
        return Err(SshBackendError::ConnectionClosed.into());
    };
    let command = command.or_else(|| target.command.clone());
    let setup = async {
        let mut channel = ssh.handle.channel_open_session().await?;
        let mut pending = VecDeque::new();
        channel
            .request_pty(true, "xterm-256color", 80, 30, 0, 0, &[])
            .await?;
        wait_reply(&mut channel, &mut pending, "PTY").await?;
        for (name, value) in &target.environment {
            channel
                .set_env(false, name.as_str(), value.as_str())
                .await?;
        }
        if let Some(command) = command {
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
    tokio::spawn(run(ssh, target.host.clone(), channel, pending, io));
    Ok(spawned)
}

/// Says so at once when `ssh.key` isn't there, whether or not it is needed,
/// and goes on without it.
fn drop_missing_key(target: &mut config::Resolved, notices: &Notices) {
    target.identities.retain(|identity| {
        if identity.source != config::Source::Operator {
            return true;
        }
        std::fs::metadata(&identity.path)
            .inspect_err(|error| {
                notices.add(&format!(
                    "Warning: Identity file {} not accessible: {}.",
                    identity.path.display(),
                    reason(error)
                ));
            })
            .is_ok()
    });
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
    host: String,
    channel: Channel<Msg>,
    pending: VecDeque<ChannelMsg>,
    mut io: RemoteIo,
) {
    let (mut read, write) = channel.split();
    let code = pump(&mut read, &write, pending, &mut io).await;
    if let Some(code) = code {
        // Without a status of its own, the session ended because the server went.
        let lost = if code == FAILED_EXIT && ssh.handle.is_closed() {
            format!("Connection to {host} closed by remote host.\r\n")
        } else {
            String::new()
        };
        let text = format!("{lost}Connection to {host} closed.\r\n");
        send_output(&io.output, &mut io.paused, &mut io.stop, text).await;
    }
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
        for stage in [SshTimeoutStage::Auth, SshTimeoutStage::PtyRequest] {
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
    fn methods_ssh_would_skip_are_skipped_and_nothing_usable_is_an_error() {
        for (auth, usable) in [
            ("password", true),
            ("publickey,keyboard-interactive,password", true),
            ("none", true),
            ("gssapi-with-mic,password", true),
            ("password,password", true),
            ("", false),
            ("hostbased", false),
        ] {
            let mut config = config();
            config.ssh.auth = auth.into();
            assert_eq!(validate(&config).is_ok(), usable, "{auth}");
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
        config.ssh.known_hosts = Some("/dev/null".into());
        assert_eq!(policy(&config).expect("allowed"), HostKeyPolicy::Off);
        config.ssh.known_hosts = Some(String::new());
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
        config.ssh.known_hosts = Some(file.0.to_string_lossy().into_owned());
        assert_eq!(policy(&config).expect("allowed"), HostKeyPolicy::Off);
    }

    fn policy(config: &CommandConfig) -> Result<HostKeyPolicy, BackendError> {
        Ok(target(config, &commands::Connection::default(), "alice")?.policy)
    }

    fn target(
        config: &CommandConfig,
        connection: &commands::Connection,
        user: &str,
    ) -> Result<config::Resolved, BackendError> {
        config::resolve(config, connection, user, None, MatchExec::Skip).map(|(_, target)| target)
    }

    #[test]
    fn destination_requests_a_shell_for_login_and_exec_for_other_commands() {
        let mut config = config();
        let connection = commands::Connection::default();
        assert_eq!(command(&config, &connection), None);
        config.command = "printf '%s' 'hello; world'".into();
        assert_eq!(
            command(&config, &connection).as_deref(),
            Some("printf '%s' 'hello; world'")
        );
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
            configured_user(&config, &connection).await,
            Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
        ));
        for host in ["alice@other.example.com", "other.example.com"] {
            let connection = signed_in(host);
            let destination = target(&config, &connection, "alice").expect("own account");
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
        let destination = target(&config, &connection, "alice").expect("configured target");
        assert_eq!(destination.host, "ssh.example.com");
        assert_eq!(destination.user, "alice");
        assert_eq!(destination.port, 22);
        assert_eq!(command(&config, &connection), None);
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
        let destination = target(&config, &connection, "alice").expect("URL target");
        assert_eq!(destination.host, "::1");
        assert_eq!(destination.user, "bob");
        assert_eq!(destination.port, 2022);
        assert_eq!(
            command(&config, &connection).as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv/it'\''\'\'''\''s here'\'';printf SAFE'")
        );
    }

    #[test]
    fn a_login_working_directory_uses_the_existing_quoted_shell_wrapper() {
        let mut config = config();
        config.ssh.allow_remote_command = true;
        assert_eq!(
            command(&config, &referer(&[("path", "/srv")])).as_deref(),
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
                    target(&config, &commands::Connection::default(), "alice"),
                    Err(BackendError::Ssh(
                        SshBackendError::InvalidDestination { .. }
                            | SshBackendError::InvalidBracketedHost { .. }
                    ))
                ),
                "invalid host {host:?}"
            );
        }
        for user in ["", "alice\0suffix", "alice\nsuffix"] {
            assert!(target(&config(), &commands::Connection::default(), user).is_err());
        }
        let mut config = config();
        config.ssh.port = 0;
        assert!(target(&config, &commands::Connection::default(), "alice").is_err());
        config.ssh.port = 22;
        config.ssh.allow_remote_hosts = true;
        for port in ["", "0", "-1", "65536", "port"] {
            let error = target(&config, &referer(&[("port", port)]), "alice")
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

    #[test]
    fn failures_to_connect_read_as_ssh_words_them() {
        let refused = SshBackendError::ConnectSocket {
            host: "db".into(),
            port: 22,
            source: std::io::Error::from_raw_os_error(libc::ECONNREFUSED),
        };
        assert_eq!(
            refused.to_string(),
            "ssh: connect to host db port 22: Connection refused"
        );
        let unknown = SshBackendError::Resolve {
            host: "db".into(),
            source: std::io::Error::other(
                "failed to lookup address information: Name or service not known",
            ),
        };
        assert_eq!(
            unknown.to_string(),
            "ssh: Could not resolve hostname db: Name or service not known"
        );
    }
}
