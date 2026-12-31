//! Service-UID-private, single-writer assignments for one isolated Rex account.
//!
//! The configured base filename receives a `.UID.username` suffix per account.
//! Its parent is owned by `WeTTY`'s effective UID with mode 0700, never a mapped
//! shell UID. Each record is mode 0600. `server_id` is Rex's stable `host_id`,
//! not its process-specific `instance_id`. Unassigned sessions are never adopted.

mod assignments;
mod error;
#[cfg(unix)]
mod permissions;
mod store;

#[cfg(unix)]
use std::collections::BTreeMap;
use std::fs::File;
#[cfg(unix)]
use std::fs::{self, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use self::assignments::Assignments;
#[cfg(unix)]
use self::error::failed;
#[cfg(unix)]
use self::permissions::{folder, private_directory, private_file, reject_symlinks};
use self::store::atomic_save;
#[cfg(unix)]
use self::store::read_store;
use super::error::RexError;

pub(super) use self::assignments::valid_id;
pub use self::error::StorageError;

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
                default_labels: BTreeMap::new(),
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
            .is_some_and(|id| !valid_id(id))
            || assignments
                .sessions
                .iter()
                .any(|(id, owner)| !valid_id(id) || !valid_id(owner))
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
        let mut assignments = Assignments {
            socket,
            ..assignments
        };
        // Deleted sessions keep theirs until now, in case the deletion was undone.
        let Assignments {
            sessions,
            default_labels,
            ..
        } = &mut assignments;
        default_labels.retain(|id, _| sessions.contains_key(id));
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
        if !server_id.as_deref().is_some_and(valid_id) {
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
        if !valid_id(owner) || !valid_id(id) || self.assignments.sessions.contains_key(id) {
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

    /// Records the name Rex chose for a session that nobody has named.
    pub fn set_default_label(&mut self, id: &str, label: &str) -> Result<(), StorageError> {
        let mut next = self.assignments.clone();
        next.default_labels.insert(id.to_owned(), label.to_owned());
        self.commit(next)
    }

    /// Whether `label` is the name Rex chose for the session, not one somebody gave it.
    pub fn is_default_label(&self, id: &str, label: &str) -> bool {
        self.assignments
            .default_labels
            .get(id)
            .is_some_and(|chosen| chosen == label)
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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;
    use crate::error::describe;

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
        // Kept open, so that its inode number can't be given to a new file.
        let old = File::open(dir.file()).expect("first file");
        let old_inode = old.metadata().expect("metadata").ino();
        store.bind(Some("host-one".into())).expect("bind");
        store.assign("alice", "session:one").expect("assign");
        store.assign("bob", "session:two").expect("assign");
        assert_ne!(old_inode, fs::metadata(dir.file()).expect("metadata").ino());
        drop(old);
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
    fn hardlinks_and_symlinked_directories_are_refused() {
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
