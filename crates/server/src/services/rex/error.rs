//! What can go wrong with Rex, for the browser and for the operator.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

use super::ownership::StorageError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RexError {
    #[error("This workspace is unavailable. Refresh the session list or select another session.")]
    NotFound,
    #[error(
        "The workspace request is invalid. Refresh your session selection, use labels of at most 128 characters, and choose a split ratio between 0 and 1."
    )]
    Invalid,
    #[error(
        "The workspace action could not complete. A native client may control the pane; release it and refresh before retrying."
    )]
    Conflict,
    #[error(
        "This pane is already open in another browser tab or window. Close it there, then reconnect."
    )]
    PaneOpen,
    #[error(
        "Cannot connect to or verify Rex. Ask the administrator to check the per-user socket mapping, Rex server, and server logs."
    )]
    Connection,
    #[error(
        "Workspace ownership storage is unavailable. Ask the administrator to check its permissions and the server logs."
    )]
    Storage,
}

impl From<rex::Error> for RexError {
    fn from(error: rex::Error) -> Self {
        // Never propagate SDK messages: they may name native sessions or contain metadata.
        match error {
            rex::Error::Api { error, .. } => match error.status {
                404 => Self::NotFound,
                400 | 413 | 422 => Self::Invalid,
                403 | 409 => Self::Conflict,
                _ => Self::Connection,
            },
            _ => Self::Connection,
        }
    }
}

/// Detailed startup diagnostics for operators only. Runtime requests use [`RexError`].
#[derive(Debug, thiserror::Error)]
pub enum RexSetupError {
    #[error(
        "Rex requires server.rex.userSockets: map each OS username to its own local Rex server socket."
    )]
    MissingUserSockets,
    #[error(
        "Cannot resolve Rex socket {path:?} for {account}: {source}. Start that account's Rex server and check server.rex.userSockets."
    )]
    SocketResolve {
        account: String,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "Cannot inspect Rex socket {path:?} for {account}: {source}. Start that account's Rex server and verify the socket path."
    )]
    SocketInspect {
        account: String,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "Cannot inspect Rex socket directory {path:?} for {account}: {source}. Check that the directory exists and WeTTY can traverse it."
    )]
    SocketDirectoryInspect {
        account: String,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Rex socket {path:?} for {account} must have an absolute parent directory")]
    InvalidSocketPath { account: String, path: PathBuf },
    #[error(
        "Rex endpoint {path:?} for {account} is not a Unix socket. Configure the socket of that account's running Rex server."
    )]
    NotUnixSocket { account: String, path: PathBuf },
    #[error(
        "Rex socket {path:?} for {account} is assigned more than once. Give each mapped account a distinct Rex server socket."
    )]
    DuplicateSocket { account: String, path: PathBuf },
    #[error(
        "Unsafe Rex socket directory {path:?} for {account} (UID {uid}, mode {mode:o}). Use real directories owned by root, WeTTY, or the mapped account; remove group/world write access (root-owned sticky directories are allowed)."
    )]
    UnsafeDirectory {
        account: String,
        path: PathBuf,
        uid: u32,
        mode: u32,
    },
    #[error(
        "Rex socket {path:?} belongs to UID {actual_uid}, but {account} has UID {expected_uid}. Configure a server running as the mapped account."
    )]
    SocketUidMismatch {
        account: String,
        path: PathBuf,
        actual_uid: u32,
        expected_uid: u32,
    },
    #[error(
        "Rex socket {path:?} for {account} is group/world-writable (mode {mode:o}). Restrict it to the mapped account (normally mode 0600)."
    )]
    SocketPermissions {
        account: String,
        path: PathBuf,
        mode: u32,
    },
    #[error(
        "Invalid Rex account name {account:?}. Use a canonical OS username of at most 64 characters, containing only letters, digits, underscores, or hyphens."
    )]
    InvalidUsername { account: String },
    #[error(
        "Rex account {account} does not exist on this host. Create it or correct server.rex.userSockets."
    )]
    MissingAccount { account: String },
    #[error(
        "Rex account {account} is not canonical. Use the OS account's canonical username {canonical:?}."
    )]
    Alias {
        account: String,
        canonical: OsString,
    },
    #[error(
        "Rex cannot run user workspaces as root ({account}). Map a separate non-root OS account."
    )]
    Root { account: String },
    #[error(
        "Rex account {account} uses WeTTY's service UID {uid}. Run WeTTY and user workspaces under separate accounts so shells cannot access the ownership store."
    )]
    ServiceUid { account: String, uid: u32 },
    #[error(
        "Rex UID {uid} for {account} is mapped more than once. Each user must have a distinct OS execution account."
    )]
    DuplicateUid { account: String, uid: u32 },
    #[error("The local Rex backend requires Unix sockets; this platform is unsupported")]
    UnsupportedPlatform,
    #[error(
        "Rex ownership file {path:?} must be an absolute filename beneath a service-private directory. Set server.rex.ownershipFile."
    )]
    InvalidOwnershipPath {
        path: PathBuf,
        #[source]
        source: StorageError,
    },
    #[error("Cannot use the Rex ownership file for {account}: {source}")]
    OwnershipInitialization {
        account: String,
        #[source]
        source: StorageError,
    },
    #[error("Rex setup stopped unexpectedly: {source}")]
    InitializationJoin {
        #[source]
        source: tokio::task::JoinError,
    },
}
