//! Operator-selected Unix accounts and sockets. No shared-account fallback.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::RexError;
use crate::services::backends::BackendError;

#[derive(Debug, Clone)]
pub(super) struct Account {
    pub name: String,
    pub uid: u32,
    pub socket: PathBuf,
}

impl Account {
    /// A safe suffix also binds a store to the configured numeric account identity.
    pub fn ownership_path(&self, base: &Path) -> Result<PathBuf, RexError> {
        let mut name = base.file_name().ok_or(RexError::Storage)?.to_os_string();
        name.push(format!(".{}.{}", self.uid, self.name));
        Ok(base.with_file_name(name))
    }

    /// Runtime errors stay generic; startup diagnostics below are operator-facing.
    pub fn check_socket(&self) -> Result<(), RexError> {
        self.check_configuration().map_err(|_| RexError::Storage)
    }

    #[cfg(unix)]
    fn check_configuration(&self) -> Result<(), BackendError> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let service_uid = users::get_effective_uid();
        let parent = self.socket.parent().ok_or_else(|| {
            BackendError::Configuration("Rex socket must have an absolute parent directory".into())
        })?;
        for ancestor in parent.ancestors() {
            let metadata = std::fs::symlink_metadata(ancestor).map_err(|error| BackendError::Configuration(format!("Cannot inspect Rex socket directory {} for {}: {error}. Check that the directory exists and WeTTY can traverse it.", ancestor.display(), self.name)))?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || ![0, service_uid, self.uid].contains(&metadata.uid())
                || (metadata.mode() & 0o022 != 0
                    && !(metadata.uid() == 0 && metadata.mode() & 0o1000 != 0))
            {
                return Err(BackendError::Configuration(format!(
                    "Unsafe Rex socket directory {} for {}. Use real directories owned by root, WeTTY, or the mapped account; remove group/world write access (root-owned sticky directories are allowed).",
                    ancestor.display(),
                    self.name
                )));
            }
        }
        let meta = std::fs::symlink_metadata(&self.socket).map_err(|error| BackendError::Configuration(format!("Cannot inspect Rex socket {} for {}: {error}. Start that account's Rex server and verify the socket path.", self.socket.display(), self.name)))?;
        if !meta.file_type().is_socket() {
            return Err(BackendError::Configuration(format!(
                "Rex endpoint {} for {} is not a Unix socket. Configure the socket of that account's running Rex server.",
                self.socket.display(),
                self.name
            )));
        }
        if meta.uid() != self.uid {
            return Err(BackendError::Configuration(format!(
                "Rex socket {} belongs to UID {}, but {} has UID {}. Configure a server running as the mapped account.",
                self.socket.display(),
                meta.uid(),
                self.name,
                self.uid
            )));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(BackendError::Configuration(format!(
                "Rex socket {} for {} is group/world-writable. Restrict it to the mapped account (normally mode 0600).",
                self.socket.display(),
                self.name
            )));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn check_configuration(&self) -> Result<(), BackendError> {
        Err(BackendError::Configuration(
            "The local Rex backend requires Unix sockets; this platform is unsupported".into(),
        ))
    }
}

fn safe_username(name: &str) -> bool {
    let mut bytes = name.bytes();
    !name.is_empty()
        && name.len() <= 64
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[cfg(unix)]
fn canonical_sockets(
    sockets: &BTreeMap<String, PathBuf>,
) -> Result<BTreeMap<String, PathBuf>, BackendError> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let mut endpoints = BTreeSet::new();
    let mut canonical = BTreeMap::new();
    for (name, path) in sockets {
        let socket = std::fs::canonicalize(path).map_err(|error| BackendError::Configuration(format!("Cannot resolve Rex socket {} for {name}: {error}. Start that account's Rex server and check server.rexUserSockets.", path.display())))?;
        let meta = std::fs::metadata(&socket).map_err(|error| {
            BackendError::Configuration(format!(
                "Cannot inspect Rex socket {} for {name}: {error}.",
                socket.display()
            ))
        })?;
        if !meta.file_type().is_socket() {
            return Err(BackendError::Configuration(format!(
                "Rex endpoint {} for {name} is not a Unix socket. Use the socket of a running Rex server.",
                socket.display()
            )));
        }
        // Detect canonical aliases and hard links before resolving any accounts.
        if !endpoints.insert((meta.dev(), meta.ino())) {
            return Err(BackendError::Configuration(format!(
                "Rex socket {} is assigned more than once. Give each mapped account a distinct Rex server socket.",
                socket.display()
            )));
        }
        canonical.insert(name.clone(), socket);
    }
    Ok(canonical)
}

/// No RPCs or store writes occur until every OS account and endpoint passes.
#[cfg(unix)]
pub(super) fn configured(
    sockets: &BTreeMap<String, PathBuf>,
) -> Result<Vec<Account>, BackendError> {
    if sockets.is_empty() {
        return Err(BackendError::Configuration("Rex requires server.rexUserSockets: map each OS username to its own local Rex socket. A single rexSocket cannot isolate untrusted users.".into()));
    }
    let service_uid = users::get_effective_uid();
    let mut uids = BTreeSet::new();
    let mut accounts = Vec::new();
    for (name, socket) in canonical_sockets(sockets)? {
        if !safe_username(&name) {
            return Err(BackendError::Configuration("Invalid Rex account name. Use a canonical OS username of at most 64 characters, containing only letters, digits, underscores, or hyphens.".into()));
        }
        let user = users::get_user_by_name(&name).ok_or_else(|| BackendError::Configuration(format!("Rex account {name} does not exist on this host. Create it or correct server.rexUserSockets.")))?;
        if user.name() != std::ffi::OsStr::new(&name) {
            return Err(BackendError::Configuration(format!(
                "Rex account {name} is not canonical. Use the OS account's canonical username."
            )));
        }
        if user.uid() == 0 {
            return Err(BackendError::Configuration(
                "Rex cannot run user workspaces as root. Map a separate non-root OS account."
                    .into(),
            ));
        }
        if user.uid() == service_uid {
            return Err(BackendError::Configuration(format!(
                "Rex account {name} uses WeTTY's service UID {service_uid}. Run WeTTY and user workspaces under separate accounts so shells cannot access the ownership store."
            )));
        }
        if !uids.insert(user.uid()) {
            return Err(BackendError::Configuration(format!(
                "Rex UID {} is mapped more than once. Each user must have a distinct OS execution account.",
                user.uid()
            )));
        }
        let account = Account {
            name,
            uid: user.uid(),
            socket,
        };
        account.check_configuration()?;
        accounts.push(account);
    }
    Ok(accounts)
}

#[cfg(not(unix))]
pub(super) fn configured(
    _sockets: &BTreeMap<String, PathBuf>,
) -> Result<Vec<Account>, BackendError> {
    Err(BackendError::Configuration(
        "The local Rex backend requires Unix sockets; this platform is unsupported".into(),
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    #[test]
    fn missing_account_mapping_has_actionable_startup_diagnostics() {
        let error = configured(&BTreeMap::new()).expect_err("missing mapping");
        assert!(matches!(error, BackendError::Configuration(_)));
        assert!(error.to_string().contains("server.rexUserSockets"));
        assert!(error.to_string().contains("single rexSocket"));
    }

    #[test]
    fn production_accounts_reject_empty_root_service_unknown_and_unsafe_names() {
        let absent = PathBuf::from("/no-such-rex-socket");
        assert!(configured(&BTreeMap::new()).is_err());
        let current = users::get_user_by_uid(users::get_effective_uid()).expect("service account");
        for name in [
            current.name().to_string_lossy().into_owned(),
            "root".into(),
            "wetty_no_such_account_73921".into(),
            "../alice".into(),
        ] {
            assert!(configured(&BTreeMap::from([(name, absent.clone())])).is_err());
        }
    }

    #[test]
    fn sockets_require_existing_unix_socket_matching_uid_and_private_write_access() {
        let mut random = [0; 16];
        getrandom::fill(&mut random).expect("random");
        let dir = std::env::temp_dir().join(format!(
            "wetty-rex-account-{:032x}",
            u128::from_le_bytes(random)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .expect("dir");
        let path = dir.join("server.sock");
        let mut account = Account {
            name: "alice".into(),
            uid: users::get_effective_uid(),
            socket: path.clone(),
        };
        assert!(
            account
                .check_configuration()
                .expect_err("missing socket")
                .to_string()
                .contains("Start that account's Rex server")
        );
        std::fs::write(&path, []).expect("regular file");
        assert!(
            account
                .check_configuration()
                .expect_err("not a socket")
                .to_string()
                .contains("not a Unix socket")
        );
        std::fs::remove_file(&path).expect("remove");
        let _socket = UnixListener::bind(&path).expect("socket");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
        account.check_socket().expect("matching uid");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777))
            .expect("unsafe ancestor");
        assert!(
            account.check_socket().is_err(),
            "another user could replace a socket ancestor"
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .expect("safe ancestor");
        let current = users::get_user_by_uid(users::get_effective_uid()).expect("service");
        for name in [
            current.name().to_string_lossy().into_owned(),
            "root".into(),
            "wetty_no_such_account_73921".into(),
            "../alice".into(),
        ] {
            assert!(configured(&BTreeMap::from([(name, path.clone())])).is_err());
        }
        account.uid = account.uid.wrapping_add(1);
        assert!(
            account
                .check_configuration()
                .expect_err("incorrect owner")
                .to_string()
                .contains("belongs to UID")
        );
        account.uid = users::get_effective_uid();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o622)).expect("mode");
        assert!(
            account
                .check_configuration()
                .expect_err("unsafe socket")
                .to_string()
                .contains("normally mode 0600")
        );
        assert_eq!(
            account.check_socket().expect_err("runtime denial"),
            RexError::Storage
        );
        symlink(&path, dir.join("alias.sock")).expect("alias");
        assert!(
            canonical_sockets(&BTreeMap::from([
                ("alice".into(), path.clone()),
                ("bob".into(), dir.join("alias.sock"))
            ]))
            .is_err()
        );
        std::fs::hard_link(&path, dir.join("linked.sock")).expect("hard link");
        assert!(
            canonical_sockets(&BTreeMap::from([
                ("alice".into(), path.clone()),
                ("bob".into(), dir.join("linked.sock"))
            ]))
            .is_err()
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
