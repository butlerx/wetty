//! Why an SSH terminal couldn't be opened.

use std::fmt;
use std::io;
use std::path::PathBuf;

use russh::keys;

use crate::services::backends::BackendError;

/// The setup stage whose bounded wait expired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshTimeoutStage {
    Auth,
    PtyRequest,
}

impl fmt::Display for SshTimeoutStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Auth => "authentication",
            Self::PtyRequest => "terminal request",
        })
    }
}

/// A server that sent another key than the one recorded.
#[derive(Debug, thiserror::Error)]
#[error(
    "The SSH host key of {host} has changed, so WeTTY refused to connect.\n\
     The server sent the {kind} key {fingerprint}, but line {line} of {} has a different {recorded} key.\n\
     Someone may be intercepting the connection, or the server may have been given a new key. \
     If you expected the change, update or remove that line.",
    path.display()
)]
pub struct ChangedHostKey {
    pub host: String,
    /// The type and fingerprint of the key the server sent.
    pub kind: &'static str,
    pub fingerprint: String,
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
        source: io::Error,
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
    #[error(
        "The SSH configuration sets {directive} to {value:?} for this host, which WeTTY doesn't support"
    )]
    UnsupportedConfigPolicy { directive: String, value: String },
    #[error("SSH setting {value:?} uses a % token that WeTTY doesn't support{}", token.map(|token| format!(": %{token}")).unwrap_or_default())]
    UnsupportedConfigPathToken { value: String, token: Option<char> },
    #[error(
        "The SSH configuration puts {value:?} in a command, but it has characters that a shell could act on. Use a plain host name and username"
    )]
    UnsafeCommandValue { value: String },
    #[error("A Match exec command in the SSH configuration took too long, so WeTTY stopped it")]
    MatchExecTimeout,
    #[error("SSH path {value:?} uses an environment variable that isn't set")]
    MissingVariable { value: String },
    #[error("SSH path {value:?} is in another account's home directory, which isn't supported")]
    OtherHome { value: String },
    #[error("ProxyJump passes through too many hosts")]
    TooManyJumps,
    #[error("SSH configuration {path:?} includes too many files, too deeply, or too much text")]
    ConfigLimit { path: PathBuf },
    #[error("SSH {kind} file {path:?} is larger than {limit} bytes")]
    FileTooLarge {
        kind: &'static str,
        path: PathBuf,
        limit: u64,
    },
    #[error("An SSH file name is empty: check ssh.key, ssh.config and ssh.knownHosts")]
    EmptyPath,
    #[error("Cannot find SSH file {path:?}: WeTTY's account has no home directory")]
    MissingHome { path: PathBuf },
    #[error("{host:?} is not an SSH host: only an IPv6 address goes in brackets")]
    InvalidBracketedHost { host: String },
    #[error("{host:?} with the username {user:?} is not a valid SSH destination")]
    InvalidDestination { host: String, user: String },
    #[error(
        "The URL may not choose the SSH user {user:?}: this server signs in to SSH with its own credentials. Open the terminal without a username."
    )]
    UserNotAllowed { user: String },
    #[error(
        "The proxy in front of WeTTY sent a username that can't be used. It must send one name, made of ASCII letters, digits and _ - . @ \\, that doesn't start with a dash."
    )]
    UnusableRemoteUser,
    #[error("{value:?} has no valid SSH port: use a number from 1 to 65535")]
    InvalidPort { value: String },
    #[error("The SSH port can't be 0")]
    ZeroPort,
    #[error("The SSH host certificate of {host} was refused: {reason}")]
    HostCertificateInvalid { host: String, reason: &'static str },
    #[error("Cannot inspect SSH file {path:?}: {source}")]
    FileInspect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Cannot read SSH file {path:?}: {source}")]
    FileRead {
        path: PathBuf,
        #[source]
        source: io::Error,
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
        source: io::Error,
    },
    #[error("ssh: connect to host {host} port {port}: {}", reason(source))]
    ConnectSocket {
        host: String,
        port: u16,
        #[source]
        source: io::Error,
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
        source: io::Error,
    },
    #[error("Cannot open the remote terminal: {0}")]
    Russh(#[from] russh::Error),
    #[error("The SSH connection stopped unexpectedly: {0}")]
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
    Timeout { stage: SshTimeoutStage },
    #[error("The SSH server rejected the {request} request")]
    RejectedRequest { request: &'static str },
    #[error("The SSH server closed before accepting the {request} request")]
    ClosedBeforeReply { request: &'static str },
    #[error("The SSH server sent too much data before accepting the {request} request")]
    ExcessivePendingData { request: &'static str },
}

impl From<russh::Error> for BackendError {
    fn from(error: russh::Error) -> Self {
        Self::Ssh(SshBackendError::Russh(error))
    }
}

/// An OS error in the words `ssh` uses, without Rust's additions.
pub(crate) fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    let text = text
        .strip_prefix("failed to lookup address information: ")
        .unwrap_or(&text);
    text.split(" (os error ").next().unwrap_or(text).to_owned()
}

/// An error in the words `ssh` uses, when all it says is that the server left.
pub(crate) fn closed(error: BackendError) -> BackendError {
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

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    #[test]
    fn concrete_errors_keep_transport_sources_and_actionable_messages() {
        let error: BackendError =
            russh::Error::IO(io::Error::from(io::ErrorKind::ConnectionReset)).into();
        assert!(matches!(
            &error,
            BackendError::Ssh(SshBackendError::Russh(_))
        ));
        let cause = error.source().expect("russh source");
        assert!(
            matches!(cause.downcast_ref::<russh::Error>(), Some(russh::Error::IO(source)) if source.kind() == io::ErrorKind::ConnectionReset)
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
    async fn timeouts_name_their_stage_and_worker_errors_keep_their_source() {
        for stage in [SshTimeoutStage::Auth, SshTimeoutStage::PtyRequest] {
            let error = BackendError::from(SshBackendError::Timeout { stage });
            assert_eq!(
                crate::error::describe(&error),
                format!("SSH {stage} timed out")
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
                .expect("join source")
                .is::<tokio::task::JoinError>()
        );
    }

    #[test]
    fn failures_to_connect_read_as_ssh_words_them() {
        let refused = SshBackendError::ConnectSocket {
            host: "db".into(),
            port: 22,
            source: io::Error::from_raw_os_error(libc::ECONNREFUSED),
        };
        assert_eq!(
            refused.to_string(),
            "ssh: connect to host db port 22: Connection refused"
        );
        let unknown = SshBackendError::Resolve {
            host: "db".into(),
            source: io::Error::other(
                "failed to lookup address information: Name or service not known",
            ),
        };
        assert_eq!(
            unknown.to_string(),
            "ssh: Could not resolve hostname db: Name or service not known"
        );
    }

    #[test]
    fn a_changed_host_key_names_both_keys_and_where_the_old_one_is() {
        let changed = ChangedHostKey {
            host: "db".into(),
            kind: "ED25519",
            fingerprint: "SHA256:abc".into(),
            recorded: "RSA",
            path: "/home/wetty/.ssh/known_hosts".into(),
            line: 7,
        };
        let text = SshBackendError::HostKeyChanged(Box::new(changed)).to_string();
        for part in [
            "host key of db has changed",
            "ED25519 key SHA256:abc",
            "line 7 of /home/wetty/.ssh/known_hosts",
            "different RSA key",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }
}
