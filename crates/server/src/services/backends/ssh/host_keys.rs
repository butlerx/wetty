//! Whether to trust the key an SSH server presents.

use std::borrow::Cow;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use russh::keys::{self, HashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Preferred, client};

use super::notices::Notices;
use super::{BackendError, SshBackendError, config};

/// Held from reading `known_hosts` to adding a key, so two first connections
/// to one host cannot each record a different key.
static REMEMBERING: Mutex<()> = Mutex::new(());

/// What to do about a server whose key isn't in `known_hosts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HostKeyPolicy {
    /// Record a host's first key and refuse a different one later.
    AcceptNew,
    /// Refuse a host that isn't already recorded.
    Strict,
    /// Trust any key: the operator turned checking off.
    Off,
}

/// Why a key was accepted.
#[derive(Debug, PartialEq, Eq)]
enum Trust {
    Recorded,
    /// The host's first key, now in `known_hosts`.
    Remembered,
    /// The host's first key, which couldn't be saved to this file.
    NotSaved(PathBuf),
    Unchecked,
}

struct Record {
    path: PathBuf,
    line: usize,
    key: PublicKey,
}

/// Where a server's key is looked up, and what happens when it isn't there.
#[derive(Clone)]
pub(super) struct HostKeyCheck {
    pub host: String,
    pub port: u16,
    pub known_hosts: Vec<PathBuf>,
    pub policy: HostKeyPolicy,
}

impl HostKeyCheck {
    async fn check(&self, presented: &PublicKeyOrCertificate) -> Result<Trust, BackendError> {
        if self.policy == HostKeyPolicy::Off {
            return Ok(Trust::Unchecked);
        }
        // Checking only the embedded key would silently omit CA, principal,
        // expiry and revocation checks. Certificates are not supported.
        let Some(key) = plain_key(presented) else {
            return Err(SshBackendError::HostCertificateNotSupported {
                host: self.host.clone(),
                port: self.port,
            }
            .into());
        };
        let check = self.clone();
        let key = key.clone();
        Ok(tokio::task::spawn_blocking(move || check.verify(&key))
            .await
            .map_err(SshBackendError::Join)??)
    }

    fn verify(&self, key: &PublicKey) -> Result<Trust, SshBackendError> {
        let _remembering = REMEMBERING.lock().unwrap_or_else(PoisonError::into_inner);
        let present = self.present_files()?;
        // All files are scanned BEFORE accepting any pin. A revoked key in a
        // later file must not be bypassed by an earlier match.
        for (path, contents) in &present {
            self.refuse_revoked(key, path, contents)?;
        }
        let records = self.records(present.iter().map(|(path, _)| *path))?;
        if records
            .iter()
            .any(|record| record.key.key_data() == key.key_data())
        {
            return Ok(Trust::Recorded);
        }
        // The connection asks for recorded key types first, so a server that
        // still had its recorded key would have presented that one. A key of
        // another type is therefore no reason to trust it as a new host.
        if let Some(record) = records.into_iter().find(|record| {
            self.policy == HostKeyPolicy::AcceptNew || record.key.algorithm() == key.algorithm()
        }) {
            return Err(SshBackendError::HostKeyChanged {
                host: self.host.clone(),
                port: self.port,
                path: record.path,
                source: Box::new(keys::Error::KeyChanged { line: record.line }),
            });
        }
        let path = self.known_hosts.first().cloned().unwrap_or_default();
        if self.policy == HostKeyPolicy::Strict {
            return Err(SshBackendError::HostKeyUnknown {
                host: self.host.clone(),
                port: self.port,
                path,
            });
        }
        match self.remember(key, &path) {
            Ok(()) => {
                tracing::info!(host = self.host, port = self.port, path = %path.display(), "recorded a new SSH host key");
                Ok(Trust::Remembered)
            }
            Err(error) => {
                tracing::warn!(host = self.host, port = self.port, path = %path.display(), %error, "couldn't record a new SSH host key: a changed key won't be noticed");
                Ok(Trust::NotSaved(path))
            }
        }
    }

    /// The `known_hosts` files that exist, with their contents.
    fn present_files(&self) -> Result<Vec<(&Path, String)>, SshBackendError> {
        self.known_hosts
            .iter()
            .filter_map(|path| match config::read_file(path, "known_hosts") {
                Ok(contents) => Some(Ok((path.as_path(), contents))),
                Err(error) => {
                    let kind = match &error {
                        SshBackendError::FileInspect { source, .. }
                        | SshBackendError::FileRead { source, .. } => Some(source.kind()),
                        _ => None,
                    };
                    match (kind, self.policy) {
                        (Some(ErrorKind::NotFound), HostKeyPolicy::AcceptNew) => None,
                        (Some(ErrorKind::NotFound), _) if self.known_hosts.len() > 1 => None,
                        // A service account that can't open its own ~/.ssh can
                        // still connect, as it can with OpenSSH.
                        (
 Some(ErrorKind::PermissionDenied | ErrorKind::NotADirectory),
 HostKeyPolicy::AcceptNew,
 ) => {
                            tracing::warn!(path = %path.display(), %error, "couldn't read SSH known hosts");
                            None
                        }
                        _ => Some(Err(error)),
                    }
                }
            })
            .collect()
    }

    fn refuse_revoked(
        &self,
        key: &PublicKey,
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
            if revoked.fingerprint(HashAlg::Sha256) == key.fingerprint(HashAlg::Sha256) {
                return Err(SshBackendError::HostKeyRevoked {
                    host: self.host.clone(),
                    port: self.port,
                    path: path.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Every key recorded for this host. Names are recorded in lowercase.
    fn records<'a>(
        &self,
        paths: impl Iterator<Item = &'a Path>,
    ) -> Result<Vec<Record>, SshBackendError> {
        let host = self.host.to_lowercase();
        paths
            .map(|path| {
                keys::known_hosts::known_host_keys_path(&host, self.port, path)
                    .map(|keys| {
                        keys.into_iter().map(|(line, key)| Record {
                            path: path.to_owned(),
                            line,
                            key,
                        })
                    })
                    .map_err(|source| SshBackendError::KnownHostsCheck {
                        host: self.host.clone(),
                        port: self.port,
                        path: path.to_owned(),
                        source: Box::new(source),
                    })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|records| records.into_iter().flatten().collect())
    }

    /// Adds the host's key to `path`, creating the file and its folder.
    fn remember(&self, key: &PublicKey, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent().filter(|folder| !folder.exists()) {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder.create(folder)?;
        }
        let mut file = std::fs::OpenOptions::new()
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
        let host = match (self.host.to_lowercase(), self.port) {
            (host, 22) => host,
            (host, port) => format!("[{host}]:{port}"),
        };
        let encoded = PublicKey::from(key.key_data().clone())
            .to_openssh()
            .map_err(std::io::Error::other)?;
        let line = format!("{separator}{host} {encoded}\n");
        // Never grow the file past what the next connection is willing to read.
        if length + line.len() as u64 > config::MAX_FILE_BYTES {
            return Err(std::io::Error::other("the file is full"));
        }
        // One write, so other programs never see part of a line.
        file.write_all(line.as_bytes())
    }

    /// The key types to ask the server for: those already recorded first, so
    /// that it proves itself with a key we can compare.
    pub(super) async fn preferred(&self) -> Result<Preferred, BackendError> {
        let defaults = Preferred::default();
        if self.policy == HostKeyPolicy::Off {
            return Ok(defaults);
        }
        let check = self.clone();
        let records = tokio::task::spawn_blocking(move || {
            let present = check.present_files()?;
            check.records(present.iter().map(|(path, _)| *path))
        })
        .await
        .map_err(SshBackendError::Join)??;
        let (recorded, others): (Vec<_>, Vec<_>) =
            defaults.key.iter().cloned().partition(|algorithm| {
                records.iter().any(|record| {
                    let known = record.key.algorithm();
                    known == *algorithm || (known.is_rsa() && algorithm.clone().is_rsa())
                })
            });
        Ok(Preferred {
            key: Cow::Owned(recorded.into_iter().chain(others).collect()),
            ..defaults
        })
    }
}

/// Our side of an SSH connection: checks the server's key and collects what it
/// wants the visitor to read.
pub(super) struct ServerHandler {
    check: HostKeyCheck,
    notices: Notices,
    /// The key accepted when connecting. The server must keep using it.
    accepted: Option<PublicKey>,
}

impl ServerHandler {
    pub(super) fn new(check: HostKeyCheck, notices: Notices) -> Self {
        Self {
            check,
            notices,
            accepted: None,
        }
    }
}

impl client::Handler for ServerHandler {
    type Error = BackendError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let host = &self.check.host;
        match self.check.check(key).await? {
            Trust::Recorded | Trust::Unchecked => {}
            Trust::Remembered => self.notices.add(&format!(
                "Warning: Permanently added '{host}' to the list of known hosts.\n"
            )),
            Trust::NotSaved(path) => self.notices.add(&format!(
                "Warning: Couldn't save the host key of '{host}' to {}.\n",
                path.display()
            )),
        }
        self.accepted = plain_key(key).cloned();
        Ok(true)
    }

    fn check_server_key_rekey(
        &mut self,
        key: client::RekeyServerKey<'_>,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        std::future::ready(Ok(self
            .accepted
            .as_ref()
            .zip(plain_key(key.presented))
            .is_some_and(|(accepted, presented)| {
                accepted.key_data() == presented.key_data()
            })))
    }

    fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.notices.add(banner);
        std::future::ready(Ok(()))
    }
}

fn plain_key(presented: &PublicKeyOrCertificate) -> Option<&PublicKey> {
    match presented {
        PublicKeyOrCertificate::PublicKey { key, .. } => Some(key),
        PublicKeyOrCertificate::Certificate { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{TestFile, config, public_key};
    use super::*;
    use crate::services::commands;

    #[tokio::test]
    async fn host_key_check_accepts_only_the_actual_pinned_host_and_port() {
        let key = public_key(1);
        let file = TestFile::new(&format!(
            "[target.example.com]:2022 {}\n",
            key.to_openssh().expect("public key")
        ));
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 2022,
            policy: HostKeyPolicy::Strict,
            known_hosts: vec![file.0.clone()],
        };
        let presented = PublicKeyOrCertificate::from(key);
        assert_eq!(
            check.check(&presented).await.expect("pinned key"),
            Trust::Recorded
        );
        check.port = 22;
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
        check.port = 2022;
        check.host = "configured.example.com".into();
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
    }

    #[tokio::test]
    async fn host_key_check_rejects_unknown_and_changed_keys() {
        let key = public_key(2);
        let unknown = TestFile::new("");
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            policy: HostKeyPolicy::Strict,
            known_hosts: vec![unknown.0.clone()],
        };
        assert!(matches!(
            check
                .check(&PublicKeyOrCertificate::from(key.clone()))
                .await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
        let pinned = TestFile::new(&format!(
            "target.example.com {}\n",
            public_key(3).to_openssh().expect("public key")
        ));
        check.known_hosts = vec![pinned.0.clone()];
        assert!(matches!(
            check.check(&PublicKeyOrCertificate::from(key)).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged { source, .. }))
                if matches!(*source, keys::Error::KeyChanged { .. })
        ));
    }

    #[tokio::test]
    async fn a_revoked_key_is_denied_even_when_an_ordinary_pin_matches() {
        let key = public_key(5);
        let encoded = key.to_openssh().expect("public key");
        let file = TestFile::new(&format!(
            "target.example.com {encoded}\n@revoked target.example.com {encoded}\n"
        ));
        let check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            policy: HostKeyPolicy::Strict,
            known_hosts: vec![file.0.clone()],
        };
        assert!(matches!(
            check.check(&PublicKeyOrCertificate::from(key)).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
    }

    #[tokio::test]
    async fn missing_known_hosts_is_not_trusted() {
        let file = TestFile::new("");
        let check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            policy: HostKeyPolicy::Strict,
            known_hosts: vec![file.0.clone()],
        };
        drop(file);
        assert!(matches!(
            check
                .check(&PublicKeyOrCertificate::from(public_key(4)))
                .await,
            Err(BackendError::Ssh(SshBackendError::FileInspect { source, .. })) if source.kind() == std::io::ErrorKind::NotFound
        ));
    }

    #[tokio::test]
    async fn malformed_and_unparseable_revocations_have_concrete_categories() {
        use std::error::Error;
        let malformed = TestFile::new("@revoked target.example.com\n");
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            policy: HostKeyPolicy::Strict,
            known_hosts: vec![malformed.0.clone()],
        };
        let key = PublicKeyOrCertificate::from(public_key(8));
        assert!(matches!(
            check.check(&key).await,
            Err(BackendError::Ssh(SshBackendError::MalformedRevokedRecord {
                line: 1,
                ..
            }))
        ));
        let invalid = TestFile::new("@revoked target.example.com ssh-ed25519 not-a-key\n");
        check.known_hosts = vec![invalid.0.clone()];
        let error = check.check(&key).await.expect_err("invalid revoked key");
        assert!(matches!(
            &error,
            BackendError::Ssh(SshBackendError::RevokedKeyParse { line: 1, .. })
        ));
        assert!(
            error
                .source()
                .expect("SSH source")
                .source()
                .expect("key parse source")
                .is::<keys::ssh_key::Error>()
        );
    }

    #[tokio::test]
    async fn any_known_hosts_file_can_vouch_for_a_key_but_none_can_unrevoke_it() {
        let key = public_key(11);
        let encoded = key.to_openssh().expect("public key");
        let good = TestFile::new(&format!("target.example.com {encoded}\n"));
        let revoked = TestFile::new(&format!("@revoked target.example.com {encoded}\n"));
        let mut check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 22,
            policy: HostKeyPolicy::Strict,
            known_hosts: vec![good.0.clone(), revoked.0.clone()],
        };
        let presented = PublicKeyOrCertificate::from(key);
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
        let changed = TestFile::new(&format!(
            "target.example.com {}\n",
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
    async fn config_alias_checks_the_effective_hostname_and_port() {
        let key = public_key(13);
        let pin = TestFile::new(&format!(
            "[real.example.com]:2022 {}\n",
            key.to_openssh().expect("public key")
        ));
        let file = TestFile::new(&format!(
            "Host alias\n HostName real.example.com\n Port 2022\n User deploy\n UserKnownHostsFile {}\n",
            pin.0.display()
        ));
        let mut config = config();
        config.ssh.host = "alias".into();
        config.ssh.config = Some(file.0.to_string_lossy().into_owned());
        let resolved =
            config::resolve(&config, &commands::Connection::default()).expect("alias config");
        let check = HostKeyCheck {
            host: resolved.host,
            port: resolved.port,
            known_hosts: resolved.known_hosts,
            policy: resolved.policy,
        };
        assert_eq!(
            check
                .check(&PublicKeyOrCertificate::from(key))
                .await
                .expect("effective identity pin"),
            Trust::Recorded
        );
    }

    #[tokio::test]
    async fn accept_new_refuses_a_known_host_presenting_another_type_of_key() {
        let rsa = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCh5fqFWt/Myk88r4CKeBc4yoXKLsyaPQdSTvH0TTpV6UgdGfn4Q9xeppPM3634m+g/aAZDobhPSUYsDEHfDOo0rfbBGuGtR+2gP5NprwqDoVwCuCQQTUlDkBWDTUJjR2vbp02nqas6JvN0ZOq94ewC+MfPkSrNhIUDD93iyVGgIGbxgcXSLBDWeD2uaxKk5shV6dlH6oBeY6CliYGnkieJsGdRwdTNA0pBC7b+CJX8i3uUk+2kVkbt9gA9ZFd9jNLpJlcR05DrrceHBKQcoQ4zXs0vM7kPauoTLvtAFPN83gTq1FJTeTCtLvoUdrXPfQbFX1KM/6faYC/fY3z7jMBz";
        let file = TestFile::new(&format!("target.example.com {rsa}\n"));
        let mut check = HostKeyCheck {
            host: "Target.example.com".into(),
            port: 22,
            known_hosts: vec![file.0.clone()],
            policy: HostKeyPolicy::AcceptNew,
        };
        let key = PublicKeyOrCertificate::from(public_key(20));
        assert!(matches!(
            check.check(&key).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged { .. }))
        ));
        let preferred = check.preferred().await.expect("reads the records");
        assert!(preferred.key[0].clone().is_rsa());
        assert_eq!(preferred.key.len(), Preferred::default().key.len());
        check.host = "other.example.com".into();
        assert_eq!(
            check.check(&key).await.expect("new host"),
            Trust::Remembered
        );
        assert_eq!(check.check(&key).await.expect("recorded"), Trust::Recorded);
    }

    #[tokio::test]
    async fn a_remembered_key_starts_on_its_own_line_and_never_overfills_the_file() {
        let file = TestFile::new("# no newline at the end");
        let check = HostKeyCheck {
            host: "target.example.com".into(),
            port: 2022,
            known_hosts: vec![file.0.clone()],
            policy: HostKeyPolicy::AcceptNew,
        };
        let key = PublicKeyOrCertificate::from(public_key(21));
        assert_eq!(
            check.check(&key).await.expect("new host"),
            Trust::Remembered
        );
        let contents = std::fs::read_to_string(&file.0).expect("known hosts");
        assert!(
            contents.starts_with("# no newline at the end\n[target.example.com]:2022 ssh-ed25519 "),
            "{contents}"
        );
        let full = usize::try_from(config::MAX_FILE_BYTES).expect("fits") - 10;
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
}
