//! Operator-selected Unix accounts and sockets. No shared-account fallback.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::RexError;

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

    /// Recheck the actual endpoint before every new SDK connection/reconnection.
    #[cfg(unix)]
    pub fn check_socket(&self) -> Result<(), RexError> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let service_uid = users::get_effective_uid();
        for ancestor in self.socket.parent().ok_or(RexError::Storage)?.ancestors() {
            let metadata = std::fs::symlink_metadata(ancestor).map_err(|_| RexError::Storage)?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || ![0, service_uid, self.uid].contains(&metadata.uid())
                || (metadata.mode() & 0o022 != 0
                    && !(metadata.uid() == 0 && metadata.mode() & 0o1000 != 0))
            {
                return Err(RexError::Storage);
            }
        }
        let meta = std::fs::symlink_metadata(&self.socket).map_err(|_| RexError::Storage)?;
        if !meta.file_type().is_socket() || meta.uid() != self.uid || meta.mode() & 0o022 != 0 {
            return Err(RexError::Storage);
        }
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn check_socket(&self) -> Result<(), RexError> {
        Err(RexError::Storage)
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
) -> Result<BTreeMap<String, PathBuf>, RexError> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let mut endpoints = BTreeSet::new();
    let mut canonical = BTreeMap::new();
    for (name, path) in sockets {
        let socket = std::fs::canonicalize(path).map_err(|_| RexError::Storage)?;
        let meta = std::fs::metadata(&socket).map_err(|_| RexError::Storage)?;
        // Detect canonical aliases and hard links before resolving any accounts.
        if !meta.file_type().is_socket() || !endpoints.insert((meta.dev(), meta.ino())) {
            return Err(RexError::Storage);
        }
        canonical.insert(name.clone(), socket);
    }
    Ok(canonical)
}

/// No RPCs or store writes occur until every OS account and endpoint passes.
#[cfg(unix)]
pub(super) fn configured(sockets: &BTreeMap<String, PathBuf>) -> Result<Vec<Account>, RexError> {
    if sockets.is_empty() {
        return Err(RexError::Storage);
    }
    let service_uid = users::get_effective_uid();
    let mut uids = BTreeSet::new();
    let mut accounts = Vec::new();
    for (name, socket) in canonical_sockets(sockets)? {
        if !safe_username(&name) {
            return Err(RexError::Storage);
        }
        let user = users::get_user_by_name(&name).ok_or(RexError::Storage)?;
        // Reject aliases as well as two names for the same numeric account.
        if user.name() != std::ffi::OsStr::new(&name)
            || user.uid() == 0
            || user.uid() == service_uid
            || !uids.insert(user.uid())
        {
            return Err(RexError::Storage);
        }
        let account = Account {
            name,
            uid: user.uid(),
            socket,
        };
        account.check_socket()?;
        accounts.push(account);
    }
    Ok(accounts)
}

#[cfg(not(unix))]
pub(super) fn configured(_sockets: &BTreeMap<String, PathBuf>) -> Result<Vec<Account>, RexError> {
    Err(RexError::Storage)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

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
        assert!(account.check_socket().is_err());
        std::fs::write(&path, []).expect("regular file");
        assert!(account.check_socket().is_err());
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
        assert!(account.check_socket().is_err());
        account.uid = users::get_effective_uid();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o622)).expect("mode");
        assert!(account.check_socket().is_err());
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
