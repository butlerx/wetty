//! Reading and adding to `known_hosts` files.

use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use data_encoding::BASE64;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::PublicKey;
use russh::keys::ssh_key::public::KeyData;
use sha1::Sha1;

use super::{HostKeyCheck, SshBackendError};
use crate::services::backends::ssh::{paths, patterns};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Marker {
    Key,
    Authority,
}

/// A `known_hosts` line that names this host.
pub(super) struct Record {
    pub path: PathBuf,
    pub line: usize,
    pub marker: Marker,
    pub key: PublicKey,
}

impl HostKeyCheck {
    /// The `known_hosts` files that can be opened, with their contents. As with
    /// OpenSSH, one that can't be is a file without this host in it. One that
    /// fails later may hold this host or a revoked key, so that is an error.
    pub(super) fn present_files(&self) -> Result<Vec<(&Path, String)>, SshBackendError> {
        self.known_hosts
            .iter()
            .chain(&self.system_known_hosts)
            .filter_map(|path| match paths::read_lossy(path, "known_hosts") {
                Ok(contents) => Some(Ok((path.as_path(), contents))),
                Err(
                    SshBackendError::FileInspect { source, .. }
                    | SshBackendError::FileRead { source, .. },
                ) if matches!(
                    source.kind(),
                    ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::PermissionDenied
                ) =>
                {
                    if source.kind() != ErrorKind::NotFound {
                        tracing::warn!(path = %path.display(), error = %source, "couldn't read SSH known hosts");
                    }
                    None
                }
                Err(error) => Some(Err(error)),
            })
            .collect()
    }

    pub(super) fn refuse_revoked(
        &self,
        key: &KeyData,
        path: &Path,
        contents: &str,
    ) -> Result<(), SshBackendError> {
        for (index, line) in contents.lines().enumerate() {
            let mut fields = line.split_whitespace();
            if fields.next() != Some("@revoked") {
                continue;
            }
            let malformed = || SshBackendError::MalformedRevokedRecord {
                path: path.to_owned(),
                line: index + 1,
            };
            let _hosts = fields.next().ok_or_else(malformed)?;
            let kind = fields.next().ok_or_else(malformed)?;
            let encoded = fields.next().ok_or_else(malformed)?;
            let revoked =
                PublicKey::from_openssh(&format!("{kind} {encoded}")).map_err(|source| {
                    SshBackendError::RevokedKeyParse {
                        path: path.to_owned(),
                        line: index + 1,
                        source,
                    }
                })?;
            if revoked.key_data() == key {
                return Err(SshBackendError::HostKeyRevoked {
                    host: self.host.clone(),
                    port: self.port,
                    path: path.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Every key and authority recorded under `name`. Lines that can't be read
    /// are skipped, as OpenSSH does.
    pub(super) fn records(name: &str, files: &[(&Path, String)]) -> Vec<Record> {
        files
            .iter()
            .flat_map(|(path, contents)| {
                contents
                    .lines()
                    .enumerate()
                    .filter_map(move |(index, line)| {
                        let mut fields = line.split_whitespace().peekable();
                        let marker = match *fields.peek()? {
                            "@cert-authority" => {
                                fields.next();
                                Marker::Authority
                            }
                            field if field.starts_with(['@', '#']) => return None,
                            _ => Marker::Key,
                        };
                        let hosts = fields.next()?;
                        let named = if hosts.starts_with('|') {
                            hash_matches(hosts, name)
                        } else {
                            patterns::list_matches(&hosts.to_lowercase(), name)
                        };
                        if !named {
                            return None;
                        }
                        let key = format!("{} {}", fields.next()?, fields.next()?);
                        let key = PublicKey::from_openssh(&key).ok()?;
                        Some(Record {
                            path: path.to_path_buf(),
                            line: index + 1,
                            marker,
                            key,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Adds the host's key to `path`, creating the file and its folder.
    pub(super) fn remember(&self, key: &PublicKey, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent().filter(|folder| !folder.exists()) {
            let mut builder = DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(folder)?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)?;
        let length = file.metadata()?.len();
        let mut last = *b"\n";
        if length > 0 {
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
        }
        let separator = if last == *b"\n" { "" } else { "\n" };
        let host = self.recorded_name();
        let encoded = PublicKey::from(key.key_data().clone())
            .to_openssh()
            .map_err(io::Error::other)?;
        let line = format!("{separator}{host} {encoded}\n");
        // Never grow the file past what the next connection is willing to read.
        if length + line.len() as u64 > paths::MAX_FILE_BYTES {
            return Err(io::Error::other("the file is full"));
        }
        // One write, so other programs never see part of a line.
        file.write_all(line.as_bytes())
    }
}

/// Whether a `|1|salt|hash` entry, as `ssh-keygen -H` writes, stands for `name`.
fn hash_matches(entry: &str, name: &str) -> bool {
    entry
        .strip_prefix("|1|")
        .and_then(|entry| entry.split_once('|'))
        .and_then(|(salt, hash)| {
            let decode = |text: &str| BASE64.decode(text.as_bytes()).ok();
            Some((decode(salt)?, decode(hash)?))
        })
        .is_some_and(|(salt, hash)| {
            Hmac::<Sha1>::new_from_slice(&salt)
                .is_ok_and(|mac| mac.chain_update(name).verify_slice(&hash).is_ok())
        })
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use russh::keys::PublicKeyOrCertificate;

    use super::super::testing::check;
    use super::super::{HostKeyPolicy, Trust};
    use super::*;
    use crate::services::backends::BackendError;
    use crate::services::backends::ssh::testing::{TestFile, public_key};

    #[tokio::test]
    async fn missing_known_hosts_is_not_trusted() {
        let (check, file) = check("", 22);
        drop(file);
        assert!(matches!(
            check
                .check(&PublicKeyOrCertificate::from(public_key(4)))
                .await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
    }

    #[tokio::test]
    async fn malformed_and_unparseable_revocations_have_concrete_categories() {
        let (mut check, _malformed) = check("@revoked web1.example.com\n", 22);
        let key = PublicKeyOrCertificate::from(public_key(8));
        assert!(matches!(
            check.check(&key).await,
            Err(BackendError::Ssh(SshBackendError::MalformedRevokedRecord {
                line: 1,
                ..
            }))
        ));
        let invalid = TestFile::new("@revoked web1.example.com ssh-ed25519 not-a-key\n");
        check.known_hosts = vec![invalid.0.clone()];
        let error = check.check(&key).await.expect_err("invalid revoked key");
        assert!(matches!(
            &error,
            BackendError::Ssh(SshBackendError::RevokedKeyParse { line: 1, .. })
        ));
        assert!(
            error
                .source()
                .expect("key parse source")
                .is::<russh::keys::ssh_key::Error>()
        );
    }

    #[tokio::test]
    async fn any_known_hosts_file_can_vouch_for_a_key_but_none_can_unrevoke_it() {
        let key = public_key(11);
        let encoded = key.to_openssh().expect("public key");
        let revoked = TestFile::new(&format!("@revoked web1.example.com {encoded}\n"));
        let (mut check, good) = check(&format!("web1.example.com {encoded}\n"), 22);
        check.known_hosts.push(revoked.0.clone());
        let presented = PublicKeyOrCertificate::from(key);
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
        let changed = TestFile::new(&format!(
            "web1.example.com {}\n",
            public_key(12).to_openssh().expect("other public key")
        ));
        // As with OpenSSH, one matching record is enough: a host may have
        // several while its key is being replaced.
        check.known_hosts = vec![changed.0.clone(), good.0.clone()];
        assert_eq!(
            check.check(&presented).await.expect("a match"),
            Trust::Recorded
        );
        let empty = TestFile::new("");
        check.known_hosts = vec![empty.0.clone(), good.0.clone()];
        assert_eq!(
            check.check(&presented).await.expect("second-file pin"),
            Trust::Recorded
        );
        let missing = empty.0.clone();
        drop(empty);
        check.known_hosts = vec![missing, good.0.clone()];
        assert_eq!(
            check
                .check(&presented)
                .await
                .expect("missing optional pin file"),
            Trust::Recorded
        );
    }

    #[tokio::test]
    async fn bytes_that_are_not_utf8_hide_no_pin_and_no_revocation() {
        let encoded = |seed| public_key(seed).to_openssh().expect("public key");
        let (mut check, file) = check("", 22);
        check.policy = HostKeyPolicy::AcceptNew;
        let mut contents = b"# caf\xe9\n".to_vec();
        contents.extend(format!("web1.example.com {} caf", encoded(50)).bytes());
        contents.extend(b"\xe9\n@revoked \xe9 ");
        contents.extend(encoded(51).bytes());
        std::fs::write(&file.0, contents).expect("known hosts");
        let verdict = async |seed| {
            check
                .check(&PublicKeyOrCertificate::from(public_key(seed)))
                .await
        };
        assert_eq!(verdict(50).await.expect("pinned"), Trust::Recorded);
        assert!(matches!(
            verdict(51).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
        assert!(matches!(
            verdict(52).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged(changed))) if changed.line == 2
        ));
    }

    #[tokio::test]
    async fn a_remembered_key_starts_on_its_own_line_and_never_overfills_the_file() {
        let (mut check, file) = check("# no newline at the end", 2022);
        check.policy = HostKeyPolicy::AcceptNew;
        let key = PublicKeyOrCertificate::from(public_key(21));
        assert_eq!(
            check.check(&key).await.expect("new host"),
            Trust::Remembered
        );
        let contents = std::fs::read_to_string(&file.0).expect("known hosts");
        assert!(
            contents.starts_with("# no newline at the end\n[web1.example.com]:2022 ssh-ed25519 "),
            "{contents}"
        );
        let full = usize::try_from(paths::MAX_FILE_BYTES).expect("fits") - 10;
        let file = TestFile::new(&"#".repeat(full));
        let check = HostKeyCheck {
            known_hosts: vec![file.0.clone()],
            ..check
        };
        assert_eq!(
            check.check(&key).await.expect("connects"),
            Trust::NotSaved(file.0.clone())
        );
    }

    #[tokio::test]
    async fn entries_match_as_openssh_writes_them() {
        let key = public_key(30);
        let encoded = key.to_openssh().expect("public key");
        let presented = PublicKeyOrCertificate::from(key);
        for (line, port, known) in [
            (format!("*.example.com\t{encoded}"), 22, true),
            (format!("*.example.com,!web1.* {encoded}"), 22, false),
            (format!("[*.example.com]:20* {encoded}"), 2022, true),
            (format!("web1.example.com {encoded}"), 2022, true),
            (
                format!("# comment\nbroken line\nWEB1.example.com {encoded}"),
                22,
                true,
            ),
        ] {
            let (check, _file) = check(&line, port);
            assert_eq!(check.check(&presented).await.is_ok(), known, "{line}");
        }
    }

    #[tokio::test]
    async fn a_hashed_entry_matches_only_its_host() {
        // `ssh-keygen -H` of "web1.example.com", with a fixed salt.
        let key = public_key(32);
        let encoded = key.to_openssh().expect("public key");
        let line =
            format!("|1|AAECAwQFBgcICQoLDA0ODxAREhM=|hrtfZrKxbKOpN4lnqwTFNWZAgaI= {encoded}\n");
        let (check, _file) = check(&line, 22);
        let presented = PublicKeyOrCertificate::from(key);
        assert_eq!(
            check.check(&presented).await.expect("hashed"),
            Trust::Recorded
        );
        let other = HostKeyCheck {
            host: "web2.example.com".into(),
            ..check
        };
        assert!(other.check(&presented).await.is_err());
    }

    #[test]
    fn a_hashed_entry_keeps_its_own_marker_when_another_host_has_the_same_key() {
        const WEB1: &str = "|1|AAECAwQFBgcICQoLDA0ODxAREhM=|hrtfZrKxbKOpN4lnqwTFNWZAgaI=";
        const WEB2: &str = "|1|AAECAwQFBgcICQoLDA0ODxAREhM=|zTp+8OUunjgj4x2aqKCM9mvY9q8=";
        let key = public_key(33).to_openssh().expect("public key");
        let contents =
            format!("# a comment\n{WEB1} {key}\n@cert-authority {WEB2} {key}\n|1|broken {key}\n");
        let files = [(Path::new("known_hosts"), contents)];
        for (name, line, marker) in [
            ("web1.example.com", 2, Marker::Key),
            ("web2.example.com", 3, Marker::Authority),
        ] {
            let found: Vec<_> = HostKeyCheck::records(name, &files)
                .iter()
                .map(|record| (record.line, record.marker))
                .collect();
            assert_eq!(found, [(line, marker)], "{name}");
        }
    }
}
