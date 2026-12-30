//! Service-UID-private, single-writer assignments for one isolated Rex account.
//!
//! The configured base filename receives a `.UID.username` suffix per account.
//! Its parent is owned by `WeTTY`'s effective UID with mode 0700, never a mapped
//! shell UID. Each record is mode 0600. `server_id` is Rex's stable `host_id`,
//! not its process-specific `instance_id`. Unassigned sessions are never adopted.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};

use super::RexError;
use crate::error::describe;

const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignments {
    pub version: u32,
    pub socket: PathBuf,
    pub server_id: Option<String>,
    #[serde(deserialize_with = "unique_assignments")]
    pub sessions: BTreeMap<String, String>,
    #[serde(deserialize_with = "unique_assignments")]
    pub active: BTreeMap<String, String>,
}

fn unique_assignments<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Unique;
    impl<'de> Visitor<'de> for Unique {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an assignment map without duplicate keys")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut assignments = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if assignments.insert(key, value).is_some() {
                    return Err(M::Error::custom("duplicate assignment"));
                }
            }
            Ok(assignments)
        }
    }
    deserializer.deserialize_map(Unique)
}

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

fn failed(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> StorageError {
    move |source| StorageError::Io {
        action,
        path: path.to_owned(),
        source,
    }
}

/// The folder a file is in.
fn folder(path: &Path) -> Result<&Path, StorageError> {
    path.parent().ok_or_else(|| StorageError::InvalidPath {
        path: path.to_owned(),
    })
}

#[derive(Debug)]
pub(super) struct Ownership {
    path: PathBuf,
    // Lock a separate inode: atomic replacement of the JSON must not release it.
    _lock: File,
    pub assignments: Assignments,
    failed: bool,
}

impl Ownership {
    #[cfg(unix)]
    pub fn load(path: &Path, socket: PathBuf) -> Result<Self, StorageError> {
        let name = path
            .file_name()
            .filter(|_| path.is_absolute())
            .ok_or_else(|| StorageError::InvalidPath {
                path: path.to_owned(),
            })?;
        let parent = folder(path)?;
        reject_symlinks(parent)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(failed("create", parent))?;
        private_directory(parent)?;
        let mut lock_name = name.to_os_string();
        lock_name.push(".lock");
        let lock_path = parent.join(lock_name);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&lock_path)
            .map_err(failed("open", &lock_path))?;
        private_file(&lock, &lock_path)?;
        lock.try_lock().map_err(|source| StorageError::Locked {
            path: lock_path,
            source,
        })?;
        let assignments = match read_store(path)? {
            Some(assignments) => assignments,
            None => Assignments {
                version: 1,
                socket: socket.clone(),
                server_id: None,
                sessions: BTreeMap::new(),
                active: BTreeMap::new(),
            },
        };
        if assignments.version != 1 {
            return Err(StorageError::Version {
                path: path.to_owned(),
                version: assignments.version,
            });
        }
        if assignments.socket != socket {
            return Err(StorageError::OtherSocket {
                path: path.to_owned(),
                recorded: assignments.socket,
            });
        }
        if assignments
            .server_id
            .as_ref()
            .is_some_and(|id| !valid_text(id, 256))
            || assignments
                .sessions
                .iter()
                .any(|(id, owner)| !valid_text(id, 256) || !valid_text(owner, 256))
            || assignments
                .active
                .iter()
                .any(|(owner, id)| assignments.sessions.get(id) != Some(owner))
        {
            return Err(StorageError::Inconsistent {
                path: path.to_owned(),
            });
        }
        // Persist the canonical socket supplied by the server after validating the stored binding.
        let assignments = Assignments {
            socket,
            ..assignments
        };
        let mut store = Self {
            path: path.to_path_buf(),
            _lock: lock,
            assignments,
            failed: false,
        };
        // Create an empty durable store as well; a malformed existing file is never replaced.
        if !path.exists() {
            store.commit(store.assignments.clone())?;
        }
        Ok(store)
    }

    #[cfg(not(unix))]
    pub fn load(_path: &Path, _socket: PathBuf) -> Result<Self, StorageError> {
        Err(StorageError::UnsupportedPlatform)
    }

    pub fn healthy(&self) -> Result<(), StorageError> {
        if self.failed {
            Err(StorageError::Failed {
                path: self.path.clone(),
            })
        } else {
            Ok(())
        }
    }

    pub fn require(&self, owner: &str, id: &str) -> Result<(), RexError> {
        self.healthy()?;
        if self
            .assignments
            .sessions
            .get(id)
            .is_some_and(|assigned| assigned == owner)
        {
            Ok(())
        } else {
            Err(RexError::NotFound)
        }
    }

    /// The Rex host the assignments belong to.
    pub fn server_id(&self) -> Result<&str, RexError> {
        self.assignments
            .server_id
            .as_deref()
            .ok_or_else(|| StorageError::MissingHost.into())
    }

    pub fn bind(&mut self, server_id: Option<String>) -> Result<(), StorageError> {
        self.healthy()?;
        if !server_id.as_deref().is_some_and(|id| valid_text(id, 256)) {
            // Without a stable server identity, old ownership must not authorize
            // an unrelated server that later appears at the same socket path.
            return Err(StorageError::MissingHost);
        }
        if self.assignments.server_id.is_some() && self.assignments.server_id != server_id {
            return Err(StorageError::OtherHost {
                path: self.path.clone(),
            });
        }
        if self.assignments.server_id != server_id {
            let mut next = self.assignments.clone();
            next.server_id = server_id;
            self.commit(next)?;
        }
        Ok(())
    }

    pub fn assign(&mut self, owner: &str, id: &str) -> Result<(), StorageError> {
        self.healthy()?;
        if !valid_text(owner, 256)
            || !valid_text(id, 256)
            || self.assignments.sessions.contains_key(id)
        {
            return Err(StorageError::InvalidAssignment);
        }
        let mut next = self.assignments.clone();
        next.sessions.insert(id.to_owned(), owner.to_owned());
        next.active.insert(owner.to_owned(), id.to_owned());
        self.commit(next)
    }

    pub fn select(&mut self, owner: &str, id: &str) -> Result<(), RexError> {
        self.require(owner, id)?;
        if self.assignments.active.get(owner).map(String::as_str) == Some(id) {
            return Ok(());
        }
        let mut next = self.assignments.clone();
        next.active.insert(owner.to_owned(), id.to_owned());
        Ok(self.commit(next)?)
    }

    pub fn remove(&mut self, owner: &str, id: &str) -> Result<(), RexError> {
        self.require(owner, id)?;
        let mut next = self.assignments.clone();
        next.sessions.remove(id);
        if next.active.get(owner).map(String::as_str) == Some(id) {
            next.active.remove(owner);
        }
        Ok(self.commit(next)?)
    }

    fn commit(&mut self, next: Assignments) -> Result<(), StorageError> {
        self.healthy()?;
        match atomic_save(&self.path, &next) {
            Ok(()) => {
                self.assignments = next;
                Ok(())
            }
            Err(error) => {
                // A failed directory fsync may follow a successful rename. Refuse further
                // use rather than allow memory and disk authorization to disagree.
                self.failed = true;
                Err(error)
            }
        }
    }
}

fn valid_text(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
}

#[cfg(unix)]
fn reject_symlinks(path: &Path) -> Result<(), StorageError> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta)
                if meta.is_dir()
                && !meta.file_type().is_symlink()
                && (meta.uid() == 0 || meta.uid() == users::get_effective_uid())
                // Sticky /tmp is safe: shell users cannot rename service-owned entries.
                && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => {
                return Err(StorageError::UnsafeFolder {
                    path: ancestor.to_owned(),
                });
            }
        }
    }
    // Also reject '..' and noncanonical aliases of existing directories.
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(StorageError::UnsafeFolder {
            path: path.to_owned(),
        });
    }
    Ok(())
}

#[cfg(unix)]
fn private_directory(path: &Path) -> Result<(), StorageError> {
    reject_symlinks(path)?;
    let meta = fs::symlink_metadata(path).map_err(failed("inspect", path))?;
    if !meta.is_dir() || meta.mode() & 0o777 != 0o700 || meta.uid() != users::get_effective_uid() {
        return Err(StorageError::FolderPermissions {
            path: path.to_owned(),
        });
    }
    Ok(())
}

#[cfg(unix)]
fn private_file(file: &File, path: &Path) -> Result<(), StorageError> {
    let meta = file.metadata().map_err(failed("inspect", path))?;
    let parent = folder(path)?;
    let dir = fs::metadata(parent).map_err(failed("inspect", parent))?;
    if !meta.is_file()
        || meta.mode() & 0o777 != 0o600
        || meta.nlink() != 1
        || meta.uid() != dir.uid()
    {
        return Err(StorageError::FilePermissions {
            path: path.to_owned(),
        });
    }
    Ok(())
}

fn malformed(path: &Path) -> impl FnOnce(serde_json::Error) -> StorageError {
    move |source| StorageError::Malformed {
        path: path.to_owned(),
        source,
    }
}

#[cfg(unix)]
fn read_store(path: &Path) -> Result<Option<Assignments>, StorageError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed("open", path)(error)),
    };
    private_file(&file, path)?;
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(failed("read", path))?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(StorageError::TooLarge {
            path: path.to_owned(),
        });
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(malformed(path))
}

#[cfg(unix)]
fn atomic_save(path: &Path, next: &Assignments) -> Result<(), StorageError> {
    let parent = folder(path)?;
    private_directory(parent)?;
    // Do not replace a symlink, hard link, or a file that changed permissions.
    if fs::symlink_metadata(path).is_ok() {
        read_store(path)?;
    }
    let bytes = serde_json::to_vec(next).map_err(malformed(path))?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(StorageError::TooLarge {
            path: path.to_owned(),
        });
    }
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(StorageError::Random)?;
    let temp = parent.join(format!(
        ".rex-owners-{:032x}.tmp",
        u128::from_le_bytes(random)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temp)
            .map_err(failed("create", &temp))?;
        file.write_all(&bytes).map_err(failed("write", &temp))?;
        file.sync_all().map_err(failed("save", &temp))?;
        fs::rename(&temp, path).map_err(failed("replace", path))?;
        File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(failed("save", parent))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(not(unix))]
fn atomic_save(_path: &Path, _next: &Assignments) -> Result<(), StorageError> {
    Err(StorageError::UnsupportedPlatform)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let mut random = [0; 16];
            getrandom::fill(&mut random).expect("random");
            let path = std::env::temp_dir()
                .join(format!("wetty-rex-{:032x}", u128::from_le_bytes(random)));
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .expect("private directory");
            Self(path)
        }
        fn file(&self) -> PathBuf {
            self.0.join("owners.json")
        }
        fn load(&self) -> Result<Ownership, StorageError> {
            Ownership::load(&self.file(), PathBuf::from("/rex.sock"))
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn persistence_is_private_atomic_and_bound() {
        let dir = TestDir::new();
        let mut store = dir.load().expect("store");
        let old_inode = fs::metadata(dir.file()).expect("metadata").ino();
        store.bind(Some("host-one".into())).expect("bind");
        store.assign("alice", "session:one").expect("assign");
        store.assign("bob", "session:two").expect("assign");
        assert_ne!(old_inode, fs::metadata(dir.file()).expect("metadata").ino());
        assert_eq!(
            fs::metadata(dir.file()).expect("metadata").mode() & 0o777,
            0o600
        );
        assert!(store.require("bob", "session:one").is_err());
        assert!(store.require("alice", "unassigned").is_err());
        drop(store);
        let mut restored = dir.load().expect("restore");
        restored
            .require("alice", "session:one")
            .expect("durable ownership");
        assert_eq!(restored.assignments.active["bob"], "session:two");
        assert!(restored.bind(Some("different-host".into())).is_err());
        assert!(Ownership::load(&dir.file(), PathBuf::from("/other.sock")).is_err());
    }

    #[test]
    fn concurrent_writers_and_unsafe_storage_are_refused() {
        let dir = TestDir::new();
        let store = dir.load().expect("store");
        assert!(dir.load().is_err());
        drop(store);
        fs::set_permissions(dir.file(), fs::Permissions::from_mode(0o644)).expect("permissions");
        assert!(dir.load().is_err());
        fs::remove_file(dir.file()).expect("remove");
        symlink("missing", dir.file()).expect("symlink");
        assert!(dir.load().is_err());
        fs::remove_file(dir.file()).expect("remove");
        fs::write(dir.file(), b"not json").expect("write");
        fs::set_permissions(dir.file(), fs::Permissions::from_mode(0o600)).expect("permissions");
        assert!(dir.load().is_err());
    }

    #[test]
    fn duplicate_assignments_hardlinks_and_symlinked_directories_are_refused() {
        let json = r#"{"version":1,"socket":"/rex.sock","server_id":null,"sessions":{"session:one":"alice","session:one":"bob"},"active":{}}"#;
        assert!(serde_json::from_str::<Assignments>(json).is_err());
        let dir = TestDir::new();
        drop(dir.load().expect("initial store"));
        fs::hard_link(dir.file(), dir.0.join("alias.json")).expect("hard link");
        assert!(dir.load().is_err());
        fs::remove_file(dir.0.join("alias.json")).expect("remove link");
        let link = dir.0.join("link");
        symlink(&dir.0, &link).expect("directory symlink");
        assert!(Ownership::load(&link.join("owners.json"), PathBuf::from("/rex.sock")).is_err());
    }

    #[test]
    fn failed_save_poisoning_never_grants_ownership() {
        let dir = TestDir::new();
        let mut store = dir.load().expect("store");
        fs::remove_file(dir.file()).expect("remove");
        symlink("missing", dir.file()).expect("symlink");
        assert!(store.assign("alice", "session:new").is_err());
        assert!(store.require("alice", "session:new").is_err());
        assert!(store.healthy().is_err());
    }

    #[test]
    fn storage_problems_name_the_file_and_the_cause_in_the_log_only() {
        let dir = TestDir::new();
        let store = dir.load().expect("store");
        assert!(matches!(dir.load(), Err(StorageError::Locked { .. })));
        drop(store);
        assert!(matches!(
            Ownership::load(&dir.file(), PathBuf::from("/other.sock")),
            Err(StorageError::OtherSocket { .. })
        ));
        fs::write(dir.file(), b"not json").expect("write");
        let error = dir.load().expect_err("malformed");
        let text = describe(&error);
        assert!(text.contains("owners.json"), "{text}");
        assert!(text.contains("line 1"), "{text}");
        let shown = RexError::from(error).to_string();
        assert!(!shown.contains("owners.json"), "{shown}");
        fs::set_permissions(dir.file(), fs::Permissions::from_mode(0o644)).expect("permissions");
        assert!(matches!(
            dir.load(),
            Err(StorageError::FilePermissions { .. })
        ));
    }
}
