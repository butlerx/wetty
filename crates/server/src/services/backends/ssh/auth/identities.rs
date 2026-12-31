//! Loading the key files and certificates the settings name.

use std::path::{Path, PathBuf};

use russh::keys::{self, Certificate};

use super::{SshBackendError, config};
use crate::services::backends::ssh::error::reason;
use crate::services::backends::ssh::paths::read_file;

pub(super) struct LoadedIdentity {
    pub path: PathBuf,
    pub private: Option<keys::PrivateKey>,
    pub public: Option<keys::PublicKey>,
    /// The key file's contents, when it needs a passphrase.
    pub encrypted: Option<String>,
}

/// Every key file that can be used, or what to tell the visitor about one that
/// can't, in the words of `ssh`. A usual key that isn't there says nothing.
pub(super) fn load_identities(resolved: &config::Resolved) -> Vec<Result<LoadedIdentity, String>> {
    resolved
        .identities
        .iter()
        .filter_map(|identity| {
            let path = identity.path.display();
            match load_identity(&identity.path) {
                Ok(loaded) => Some(Ok(loaded)),
                Err(error) => {
                    tracing::debug!(%path, %error, "couldn't load an SSH key");
                    match (&error, identity.source) {
                        (_, config::Source::Usual) => None,
                        (
                            SshBackendError::FileInspect { source, .. }
                            | SshBackendError::FileRead { source, .. },
                            _,
                        ) => Some(Err(format!("no such identity: {path}: {}", reason(source)))),
                        (SshBackendError::PrivateKeyLoad { .. }, _) => {
                            Some(Err(format!("Load key \"{path}\": invalid format")))
                        }
                        (error, _) => Some(Err(format!("Load key \"{path}\": {error}"))),
                    }
                }
            }
        })
        .collect()
}

fn load_identity(path: &Path) -> Result<LoadedIdentity, SshBackendError> {
    let mut identity = LoadedIdentity {
        path: path.to_owned(),
        private: None,
        public: None,
        encrypted: None,
    };
    let mut missing = None;
    match read_file(path, "private key") {
        Ok(contents) => match keys::decode_secret_key(&contents, None) {
            Ok(private) => {
                identity.public = Some(private.public_key().clone());
                identity.private = Some(private);
            }
            Err(keys::Error::KeyIsEncrypted) => {
                // OpenSSH's own format leaves the public half readable.
                identity.public = keys::PrivateKey::from_openssh(&contents)
                    .ok()
                    .map(|key| key.public_key().clone());
                identity.encrypted = Some(contents);
            }
            Err(source) => {
                // OpenSSH also permits public-only IdentityFile entries for
                // selecting an agent identity with IdentitiesOnly.
                let public = keys::PublicKey::from_openssh(&contents).map_err(|_| {
                    SshBackendError::PrivateKeyLoad {
                        path: path.to_owned(),
                        source,
                    }
                })?;
                identity.public = Some(public);
            }
        },
        // The agent may hold it, and its public half says which it is.
        Err(error) => missing = Some(error),
    }
    if identity.public.is_none() {
        identity.public = read_beside(path, ".pub")
            .and_then(|contents| keys::PublicKey::from_openssh(&contents).ok());
    }
    match missing {
        Some(error) if identity.public.is_none() => Err(error),
        _ => Ok(identity),
    }
}

/// The certificates the settings name, and those beside each key file.
pub(super) fn load_certificates(resolved: &config::Resolved) -> Vec<Certificate> {
    let named = resolved.certificates.iter().filter_map(|path| {
        read_file(path, "certificate")
            .inspect_err(|error| tracing::warn!(%error, "couldn't read an SSH certificate"))
            .ok()
    });
    let beside = resolved
        .identities
        .iter()
        .filter_map(|identity| read_beside(&identity.path, "-cert.pub"));
    named
        .chain(beside)
        .filter_map(|contents| {
            Certificate::from_openssh(contents.trim())
                .inspect_err(|error| tracing::warn!(%error, "couldn't load an SSH certificate"))
                .ok()
        })
        .collect()
}

/// The contents of the file named like `path` with `suffix` added, if any.
fn read_beside(path: &Path, suffix: &str) -> Option<String> {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    read_file(Path::new(&name), "public key").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::backends::ssh::testing::{TestFile, public_key};

    #[test]
    fn a_public_key_alone_names_one_of_the_agents_keys() {
        let selected = public_key(14);
        let file = TestFile::new(&selected.to_openssh().expect("public key"));
        let loaded = load_identity(&file.0).expect("public-only identity");
        assert!(loaded.private.is_none());
        assert!(loaded.encrypted.is_none());
        let public = loaded.public.expect("selected public key");
        assert_eq!(public.key_data(), selected.key_data());
    }
}
