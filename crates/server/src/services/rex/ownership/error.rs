//! What is wrong with an ownership file.

use std::fs::TryLockError;
use std::io;
use std::path::{Path, PathBuf};

use super::store::MAX_STORE_BYTES;
use crate::error::describe;
use crate::services::rex::error::RexError;

/// What is wrong with an ownership file. For the operator: browsers only ever
/// see [`RexError::Storage`].
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("{path:?} is not an absolute file name")]
    InvalidPath { path: PathBuf },
    #[error("cannot {action} {path:?}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "{path:?} is not a safe folder: it and those above it must be real folders, owned by root or WeTTY's account, that no other account can write to"
    )]
    UnsafeFolder { path: PathBuf },
    #[error("{path:?} must belong to WeTTY's account and have mode 0700")]
    FolderPermissions { path: PathBuf },
    #[error(
        "{path:?} must be a regular file with mode 0600 and no hard links, owned like its folder"
    )]
    FilePermissions { path: PathBuf },
    #[error("cannot lock {path:?}: another WeTTY may be using it")]
    Locked {
        path: PathBuf,
        #[source]
        source: TryLockError,
    },
    #[error("{path:?} is larger than {MAX_STORE_BYTES} bytes")]
    TooLarge { path: PathBuf },
    #[error("{path:?} is not a valid ownership file")]
    Malformed {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("{path:?} has version {version}, which this WeTTY can't read")]
    Version { path: PathBuf, version: u32 },
    #[error("{path:?} was made for the Rex socket {recorded:?}, not the one configured")]
    OtherSocket { path: PathBuf, recorded: PathBuf },
    #[error("{path:?} has invalid or contradictory session records")]
    Inconsistent { path: PathBuf },
    #[error("{path:?} gives a session to an account other than {account:?}")]
    OtherAccount { path: PathBuf, account: String },
    #[error("the Rex server did not say which host it is")]
    MissingHost,
    #[error("{path:?} was made for another Rex host than the one now at its socket")]
    OtherHost { path: PathBuf },
    #[error("the Rex server returned a session that is invalid or already assigned")]
    InvalidAssignment,
    #[error("{path:?} is no longer used because writing it failed earlier: restart WeTTY")]
    Failed { path: PathBuf },
    #[error("cannot get random bytes for a temporary file name")]
    Random(#[source] getrandom::Error),
    #[error("ownership files need a Unix system")]
    UnsupportedPlatform,
}

impl From<StorageError> for RexError {
    /// Logs the details, which the browser must not see.
    fn from(error: StorageError) -> Self {
        tracing::error!(error = describe(&error), "Rex ownership storage failed");
        Self::Storage
    }
}

pub(super) fn failed(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> StorageError {
    move |source| StorageError::Io {
        action,
        path: path.to_owned(),
        source,
    }
}
