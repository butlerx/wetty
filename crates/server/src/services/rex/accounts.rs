//! Operator-selected Unix accounts and sockets. No shared-account fallback.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use super::{RexError, RexSetupError, StorageError};
use crate::error::describe;

#[derive(Debug, Clone)]
pub(super) struct Account {
    pub name: String,
    pub uid: u32,
    pub socket: PathBuf,
}

impl Account {
    /// A safe suffix also binds a store to the configured numeric account identity.
    pub fn ownership_path(&self, base: &Path) -> Result<PathBuf, StorageError> {
        let mut name = base
            .file_name()
            .ok_or_else(|| StorageError::InvalidPath {
                path: base.to_owned(),
            })?
            .to_os_string();
        name.push(format!(".{}.{}", self.uid, self.name));
        Ok(base.with_file_name(name))
    }

    /// Runtime errors stay generic; the log has the details.
    pub fn check_socket(&self) -> Result<(), RexError> {
        self.check_configuration().map_err(|error| {
            tracing::error!(error = describe(&error), "refused to use a Rex socket");
            RexError::Storage
        })
    }

    #[cfg(unix)]
    fn check_configuration(&self) -> Result<(), RexSetupError> {
        let service_uid = users::get_effective_uid();
        let parent = self
            .socket
            .parent()
            .ok_or_else(|| RexSetupError::InvalidSocketPath {
                account: self.name.clone(),
                path: self.socket.clone(),
            })?;
        for ancestor in parent.ancestors() {
            let metadata = std::fs::symlink_metadata(ancestor).map_err(|source| {
                RexSetupError::SocketDirectoryInspect {
                    account: self.name.clone(),
                    path: ancestor.to_path_buf(),
                    source,
                }
            })?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || ![0, service_uid, self.uid].contains(&metadata.uid())
                || (metadata.mode() & 0o022 != 0
                    && !(metadata.uid() == 0 && metadata.mode() & 0o1000 != 0))
            {
                return Err(RexSetupError::UnsafeDirectory {
                    account: self.name.clone(),
                    path: ancestor.to_path_buf(),
                    uid: metadata.uid(),
                    mode: metadata.mode(),
                });
            }
        }
        let meta = std::fs::symlink_metadata(&self.socket).map_err(|source| {
            RexSetupError::SocketInspect {
                account: self.name.clone(),
                path: self.socket.clone(),
                source,
            }
        })?;
        if !meta.file_type().is_socket() {
            return Err(RexSetupError::NotUnixSocket {
                account: self.name.clone(),
                path: self.socket.clone(),
            });
        }
        if meta.uid() != self.uid {
            return Err(RexSetupError::SocketUidMismatch {
                account: self.name.clone(),
                path: self.socket.clone(),
                actual_uid: meta.uid(),
                expected_uid: self.uid,
            });
        }
        if meta.mode() & 0o022 != 0 {
            return Err(RexSetupError::SocketPermissions {
                account: self.name.clone(),
                path: self.socket.clone(),
                mode: meta.mode(),
            });
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn check_configuration(&self) -> Result<(), RexSetupError> {
        Err(RexSetupError::UnsupportedPlatform)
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
) -> Result<BTreeMap<String, PathBuf>, RexSetupError> {
    let mut endpoints = BTreeSet::new();
    sockets
        .iter()
        .map(|(name, path)| {
            let socket =
                std::fs::canonicalize(path).map_err(|source| RexSetupError::SocketResolve {
                    account: name.clone(),
                    path: path.clone(),
                    source,
                })?;
            let meta =
                std::fs::metadata(&socket).map_err(|source| RexSetupError::SocketInspect {
                    account: name.clone(),
                    path: socket.clone(),
                    source,
                })?;
            if !meta.file_type().is_socket() {
                return Err(RexSetupError::NotUnixSocket {
                    account: name.clone(),
                    path: socket,
                });
            }
            // Detect canonical aliases and hard links before resolving any accounts.
            if !endpoints.insert((meta.dev(), meta.ino())) {
                return Err(RexSetupError::DuplicateSocket {
                    account: name.clone(),
                    path: socket,
                });
            }
            Ok((name.clone(), socket))
        })
        .collect()
}

/// No RPCs or store writes occur until every OS account and endpoint passes.
#[cfg(unix)]
pub(super) fn configured(
    sockets: &BTreeMap<String, PathBuf>,
) -> Result<Vec<Account>, RexSetupError> {
    if sockets.is_empty() {
        return Err(RexSetupError::MissingUserSockets);
    }
    let service_uid = users::get_effective_uid();
    let mut uids = BTreeSet::new();
    canonical_sockets(sockets)?
        .into_iter()
        .map(|(name, socket)| {
            if !safe_username(&name) {
                return Err(RexSetupError::InvalidUsername { account: name });
            }
            let user =
                users::get_user_by_name(&name).ok_or_else(|| RexSetupError::MissingAccount {
                    account: name.clone(),
                })?;
            if user.name() != OsStr::new(&name) {
                return Err(RexSetupError::Alias {
                    account: name,
                    canonical: user.name().to_os_string(),
                });
            }
            if user.uid() == 0 {
                return Err(RexSetupError::Root { account: name });
            }
            if user.uid() == service_uid {
                return Err(RexSetupError::ServiceUid {
                    account: name,
                    uid: service_uid,
                });
            }
            if !uids.insert(user.uid()) {
                return Err(RexSetupError::DuplicateUid {
                    account: name,
                    uid: user.uid(),
                });
            }
            let account = Account {
                name,
                uid: user.uid(),
                socket,
            };
            account.check_configuration()?;
            Ok(account)
        })
        .collect()
}

#[cfg(not(unix))]
pub(super) fn configured(
    _sockets: &BTreeMap<String, PathBuf>,
) -> Result<Vec<Account>, RexSetupError> {
    Err(RexSetupError::UnsupportedPlatform)
}

#[cfg(all(test, unix))]
mod tests {
    use std::error::Error;
    use std::fs::{DirBuilder, Permissions};
    use std::io::{self, ErrorKind};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn missing_account_mapping_has_actionable_startup_diagnostics() {
        let error = configured(&BTreeMap::new()).expect_err("missing mapping");
        assert!(matches!(error, RexSetupError::MissingUserSockets));
        assert!(error.to_string().contains("server.rex.userSockets"));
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
            assert!(
                matches!(configured(&BTreeMap::from([(name, absent.clone())])), Err(RexSetupError::SocketResolve { source, .. }) if source.kind() == ErrorKind::NotFound)
            );
        }
    }

    fn assert_runtime_redaction(account: &Account) {
        let error = account.check_socket().expect_err("runtime denial");
        assert_eq!(error, RexError::Storage);
        assert!(
            error.source().is_none(),
            "startup details must not become runtime sources"
        );
        assert!(!error.to_string().contains(&account.name));
        assert!(
            !error
                .to_string()
                .contains(account.socket.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn sockets_require_existing_unix_socket_matching_uid_and_private_write_access() {
        let mut random = [0; 16];
        getrandom::fill(&mut random).expect("random");
        let dir = std::env::temp_dir().join(format!(
            "wetty-rex-account-{:032x}",
            u128::from_le_bytes(random)
        ));
        DirBuilder::new().mode(0o700).create(&dir).expect("dir");
        let path = dir.join("server.sock");
        let mut account = Account {
            name: "alice".into(),
            uid: users::get_effective_uid(),
            socket: path.clone(),
        };
        let error = account.check_configuration().expect_err("missing socket");
        assert!(
            matches!(&error, RexSetupError::SocketInspect { account, path: actual, source } if account == "alice" && actual == &path && source.kind() == ErrorKind::NotFound)
        );
        assert!(
            error
                .to_string()
                .contains("Start that account's Rex server")
        );
        assert!(error.source().expect("io cause").is::<io::Error>());
        std::fs::write(&path, []).expect("regular file");
        assert!(matches!(
            account.check_configuration(),
            Err(RexSetupError::NotUnixSocket { .. })
        ));
        std::fs::remove_file(&path).expect("remove");
        let _socket = UnixListener::bind(&path).expect("socket");
        std::fs::set_permissions(&path, Permissions::from_mode(0o600)).expect("mode");
        account.check_socket().expect("matching uid");
        std::fs::set_permissions(&dir, Permissions::from_mode(0o777)).expect("unsafe ancestor");
        assert!(matches!(
            account.check_configuration(),
            Err(RexSetupError::UnsafeDirectory { .. })
        ));
        assert_eq!(
            account.check_socket(),
            Err(RexError::Storage),
            "another user could replace a socket ancestor"
        );
        std::fs::set_permissions(&dir, Permissions::from_mode(0o700)).expect("safe ancestor");
        let current = users::get_user_by_uid(users::get_effective_uid()).expect("service");
        for name in [
            current.name().to_string_lossy().into_owned(),
            "root".into(),
            "wetty_no_such_account_73921".into(),
            "../alice".into(),
        ] {
            assert!(matches!(
                configured(&BTreeMap::from([(name, path.clone())])),
                Err(RexSetupError::Root { .. }
                    | RexSetupError::ServiceUid { .. }
                    | RexSetupError::MissingAccount { .. }
                    | RexSetupError::InvalidUsername { .. })
            ));
        }
        account.uid = account.uid.wrapping_add(1);
        assert!(
            matches!(account.check_configuration(), Err(RexSetupError::SocketUidMismatch { actual_uid, expected_uid, .. }) if actual_uid == users::get_effective_uid() && expected_uid == account.uid)
        );
        account.uid = users::get_effective_uid();
        std::fs::set_permissions(&path, Permissions::from_mode(0o622)).expect("mode");
        let error = account.check_configuration().expect_err("unsafe socket");
        assert!(matches!(error, RexSetupError::SocketPermissions { .. }));
        assert!(error.to_string().contains("normally mode 0600"));
        assert_runtime_redaction(&account);
        symlink(&path, dir.join("alias.sock")).expect("alias");
        assert!(matches!(
            canonical_sockets(&BTreeMap::from([
                ("alice".into(), path.clone()),
                ("bob".into(), dir.join("alias.sock"))
            ])),
            Err(RexSetupError::DuplicateSocket { .. })
        ));
        std::fs::hard_link(&path, dir.join("linked.sock")).expect("hard link");
        assert!(matches!(
            canonical_sockets(&BTreeMap::from([
                ("alice".into(), path.clone()),
                ("bob".into(), dir.join("linked.sock"))
            ])),
            Err(RexSetupError::DuplicateSocket { .. })
        ));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
