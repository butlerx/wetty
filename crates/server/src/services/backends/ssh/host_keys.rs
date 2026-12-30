//! Whether to trust the key an SSH server presents.

use std::borrow::Cow;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use russh::keys::ssh_key::{certificate::CertType, public::KeyData};
use russh::keys::{self, Algorithm, Certificate, HashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{Preferred, client};

use super::notices::Notices;
use super::{BackendError, ChangedHostKey, SshBackendError, config, patterns};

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
    /// Signed by an authority `known_hosts` trusts for this host.
    Certified,
    /// The host's first key, now in `known_hosts`.
    Remembered,
    /// The host's first key, which couldn't be saved to this file.
    NotSaved(PathBuf),
    Unchecked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker {
    Key,
    Authority,
}

/// A `known_hosts` line that names this host.
struct Record {
    path: PathBuf,
    line: usize,
    marker: Marker,
    key: PublicKey,
}

/// Where a server's key is looked up, and what happens when it isn't there.
#[derive(Clone)]
pub(super) struct HostKeyCheck {
    pub host: String,
    pub port: u16,
    /// Replaces the host and port when looking up its key (`HostKeyAlias`).
    pub alias: Option<String>,
    pub known_hosts: Vec<PathBuf>,
    /// Read as well, but never written.
    pub system_known_hosts: Vec<PathBuf>,
    pub policy: HostKeyPolicy,
}

impl HostKeyCheck {
    async fn check(&self, presented: &PublicKeyOrCertificate) -> Result<Trust, BackendError> {
        if self.policy == HostKeyPolicy::Off {
            return Ok(Trust::Unchecked);
        }
        let check = self.clone();
        let (key, certificate) = match presented {
            PublicKeyOrCertificate::PublicKey { key, .. } => (key.clone(), None),
            PublicKeyOrCertificate::Certificate(certificate) => (
                PublicKey::from(certificate.public_key().clone()),
                Some(certificate.clone()),
            ),
        };
        Ok(
            tokio::task::spawn_blocking(move || check.verify(&key, certificate.as_ref()))
                .await
                .map_err(SshBackendError::Join)??,
        )
    }

    fn verify(
        &self,
        key: &PublicKey,
        certificate: Option<&Certificate>,
    ) -> Result<Trust, SshBackendError> {
        let _remembering = REMEMBERING.lock().unwrap_or_else(PoisonError::into_inner);
        let present = self.present_files()?;
        // All files are scanned BEFORE accepting any pin. A revoked key in a
        // later file must not be bypassed by an earlier match.
        let authority = certificate.map(Certificate::signature_key);
        for (path, contents) in &present {
            self.refuse_revoked(key.key_data(), path, contents)?;
            if let Some(authority) = authority {
                self.refuse_revoked(authority, path, contents)?;
            }
        }
        let name = self.recorded_name();
        let records = Self::records(&name, &present);
        // An entry without the port also vouches for the host, as in OpenSSH.
        // It can't show that a key changed: another server may be behind it.
        let portless = if self.alias.is_none() && self.port != 22 {
            Self::records(&self.host.to_lowercase(), &present)
        } else {
            Vec::new()
        };
        if let Some(certificate) = certificate
            && records.iter().chain(&portless).any(|record| {
                record.marker == Marker::Authority
                    && record.key.key_data() == certificate.signature_key()
            })
        {
            return self.verify_certificate(certificate);
        }
        // Without a trusted authority the certificate says nothing, and its
        // key is checked like any other.
        if records
            .iter()
            .chain(&portless)
            .any(|record| record.marker == Marker::Key && record.key.key_data() == key.key_data())
        {
            return Ok(Trust::Recorded);
        }
        // The connection asks for recorded key types first, so a server that
        // still had its recorded key would have presented that one. A key of
        // another type is therefore no reason to trust it as a new host.
        if let Some(record) = records.into_iter().find(|record| {
            record.marker == Marker::Key
                && (self.policy == HostKeyPolicy::AcceptNew
                    || record.key.algorithm() == key.algorithm())
        }) {
            return Err(SshBackendError::HostKeyChanged(Box::new(ChangedHostKey {
                host: self.recorded_name(),
                kind: type_name(&key.algorithm()),
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                add_to: self.known_hosts.first().cloned().unwrap_or_default(),
                recorded: type_name(&record.key.algorithm()),
                line: record.line,
                path: record.path,
            })));
        }
        let path = self.known_hosts.first().cloned().unwrap_or_default();
        if self.policy == HostKeyPolicy::Strict {
            tracing::warn!(host = self.host, port = self.port, path = %path.display(), "refused an SSH host whose key isn't recorded: add it with ssh-keyscan, or unset ssh.knownHosts to remember first keys");
            return Err(SshBackendError::HostKeyUnknown {
                host: self.recorded_name(),
                kind: type_name(&key.algorithm()),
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

    /// Checks a certificate from a trusted authority: that it is genuine, in
    /// date, for a host, and for this one.
    fn verify_certificate(&self, certificate: &Certificate) -> Result<Trust, SshBackendError> {
        let refuse = |reason| SshBackendError::HostCertificateInvalid {
            host: self.host.clone(),
            reason,
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| refuse("the clock is wrong"))?
            .as_secs();
        // Finding the authority in known_hosts is what makes it trusted.
        let authority = certificate.signature_key().fingerprint(HashAlg::Sha256);
        certificate
            .validate_at(now, [&authority])
            .map_err(|_| refuse("its signature is wrong or it isn't valid now"))?;
        if certificate.cert_type() != CertType::Host {
            return Err(refuse("it isn't a host certificate"));
        }
        if certificate.critical_options().iter().next().is_some() {
            return Err(refuse("it has options that aren't supported"));
        }
        let name = self.alias.as_deref().unwrap_or(&self.host).to_lowercase();
        if !certificate
            .valid_principals()
            .iter()
            .any(|principal| patterns::matches(&principal.to_lowercase(), &name))
        {
            return Err(refuse("it is for another host"));
        }
        Ok(Trust::Certified)
    }

    /// The name this host's key is recorded under, always in lowercase.
    fn recorded_name(&self) -> String {
        match (&self.alias, self.port) {
            (Some(alias), _) => alias.to_lowercase(),
            (None, 22) => self.host.to_lowercase(),
            (None, port) => format!("[{}]:{port}", self.host.to_lowercase()),
        }
    }

    /// The `known_hosts` files that can be read, with their contents. As with
    /// OpenSSH, one that can't be is a file without this host in it.
    fn present_files(&self) -> Result<Vec<(&Path, String)>, SshBackendError> {
        self.known_hosts
            .iter()
            .chain(&self.system_known_hosts)
            .filter_map(|path| match config::read_file(path, "known_hosts") {
                Ok(contents) => Some(Ok((path.as_path(), contents))),
                Err(
                    SshBackendError::FileInspect { source, .. }
                    | SshBackendError::FileRead { source, .. },
                ) => {
                    if source.kind() != ErrorKind::NotFound {
                        tracing::warn!(path = %path.display(), error = %source, "couldn't read SSH known hosts");
                    }
                    None
                }
                Err(error) => Some(Err(error)),
            })
            .collect()
    }

    fn refuse_revoked(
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
    fn records(name: &str, files: &[(&Path, String)]) -> Vec<Record> {
        files
            .iter()
            .flat_map(|(path, contents)| {
                let hashed = hashed_keys(name, path, contents);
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
                        let is_hashed = hosts.starts_with('|');
                        if !is_hashed && !patterns::list_matches(&hosts.to_lowercase(), name) {
                            return None;
                        }
                        let key = format!("{} {}", fields.next()?, fields.next()?);
                        let key = PublicKey::from_openssh(&key).ok()?;
                        if is_hashed && !hashed.iter().any(|hashed| hashed == key.key_data()) {
                            return None;
                        }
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
    fn remember(&self, key: &PublicKey, path: &Path) -> io::Result<()> {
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
        if length + line.len() as u64 > config::MAX_FILE_BYTES {
            return Err(io::Error::other("the file is full"));
        }
        // One write, so other programs never see part of a line.
        file.write_all(line.as_bytes())
    }

    /// What to ask the server for: key types already recorded first, so that
    /// it proves itself with a key we can compare, and a certificate only when
    /// an authority is trusted for this host.
    pub(super) async fn preferred(&self, configured: Preferred) -> Result<Preferred, BackendError> {
        if self.policy == HostKeyPolicy::Off {
            return Ok(configured);
        }
        let check = self.clone();
        let records = tokio::task::spawn_blocking(move || {
            let present = check.present_files()?;
            let portless = (check.alias.is_none() && check.port != 22)
                .then(|| Self::records(&check.host.to_lowercase(), &present));
            let records: Vec<_> = Self::records(&check.recorded_name(), &present)
                .into_iter()
                .chain(portless.into_iter().flatten())
                .collect();
            Ok::<_, SshBackendError>(records)
        })
        .await
        .map_err(SshBackendError::Join)??;
        let (recorded, others): (Vec<_>, Vec<_>) =
            configured.key.iter().cloned().partition(|algorithm| {
                records.iter().any(|record| {
                    let known = record.key.algorithm();
                    record.marker == Marker::Key
                        && (known == *algorithm || (known.is_rsa() && algorithm.clone().is_rsa()))
                })
            });
        let certified = records
            .iter()
            .any(|record| record.marker == Marker::Authority);
        Ok(Preferred {
            host_key_certificates: if certified {
                configured.key.clone()
            } else {
                Cow::Borrowed(&[])
            },
            key: Cow::Owned(recorded.into_iter().chain(others).collect()),
            ..configured
        })
    }
}

/// The keys recorded for `name` in lines that hide the name behind a hash.
fn hashed_keys(name: &str, path: &Path, contents: &str) -> Vec<KeyData> {
    if !contents.contains("|1|") {
        return Vec::new();
    }
    // Port 22 makes it look the name up exactly as given.
    keys::known_hosts::known_host_keys_path(name, 22, path)
        .inspect_err(|error| tracing::warn!(path = %path.display(), %error, "couldn't read hashed SSH known hosts"))
        .unwrap_or_default()
        .into_iter()
        .map(|(_, key)| key.key_data().clone())
        .collect()
}

/// A key type as OpenSSH names it to people.
fn type_name(algorithm: &Algorithm) -> &'static str {
    match algorithm {
        Algorithm::Ed25519 => "ED25519",
        Algorithm::Ecdsa { .. } => "ECDSA",
        Algorithm::Rsa { .. } => "RSA",
        _ => "UNKNOWN",
    }
}

/// Our side of an SSH connection: checks the server's key and collects what it
/// wants the visitor to read. The key may not change while connected.
pub(super) struct ServerHandler {
    check: HostKeyCheck,
    notices: Notices,
}

impl ServerHandler {
    pub(super) fn new(check: HostKeyCheck, notices: Notices) -> Self {
        Self { check, notices }
    }
}

impl client::Handler for ServerHandler {
    type Error = BackendError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let trust = self.check.check(key).await?;
        let algorithm = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.algorithm(),
            PublicKeyOrCertificate::Certificate(certificate) => certificate.algorithm(),
        };
        let host = self.check.recorded_name();
        match trust {
            Trust::Recorded | Trust::Certified | Trust::Unchecked => {}
            Trust::Remembered => self.notices.add(&format!(
                "Warning: Permanently added '{host}' ({}) to the list of known hosts.\n",
                type_name(&algorithm)
            )),
            Trust::NotSaved(path) => self.notices.add(&format!(
                "Warning: Couldn't save the host key of '{host}' to {}.\n",
                path.display()
            )),
        }
        Ok(true)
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

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::super::testing::{TestFile, config, private_key, public_key};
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
            alias: None,
            system_known_hosts: Vec::new(),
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
            alias: None,
            system_known_hosts: Vec::new(),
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
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged(changed))) if changed.line == 1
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
            alias: None,
            system_known_hosts: Vec::new(),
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
            alias: None,
            system_known_hosts: Vec::new(),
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
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
    }

    #[tokio::test]
    async fn malformed_and_unparseable_revocations_have_concrete_categories() {
        let malformed = TestFile::new("@revoked target.example.com\n");
        let mut check = HostKeyCheck {
            alias: None,
            system_known_hosts: Vec::new(),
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
            alias: None,
            system_known_hosts: Vec::new(),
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
            "Host alias\n HostName real.example.com\n User deploy\n UserKnownHostsFile {}\n",
            pin.0.display()
        ));
        let mut config = config();
        config.ssh.port = 2022;
        config.ssh.host = "alias".into();
        config.ssh.config = Some(file.0.to_string_lossy().into_owned());
        let resolved = config::resolve(
            &config,
            &commands::Connection::default(),
            "deploy",
            None,
            config::MatchExec::Skip,
        )
        .expect("alias config")
        .1;
        let check = HostKeyCheck {
            alias: None,
            system_known_hosts: Vec::new(),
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
            alias: None,
            system_known_hosts: Vec::new(),
            host: "Target.example.com".into(),
            port: 22,
            known_hosts: vec![file.0.clone()],
            policy: HostKeyPolicy::AcceptNew,
        };
        let key = PublicKeyOrCertificate::from(public_key(20));
        assert!(matches!(
            check.check(&key).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyChanged(_)))
        ));
        let preferred = check
            .preferred(Preferred::default())
            .await
            .expect("reads the records");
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
            alias: None,
            system_known_hosts: Vec::new(),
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

    fn check(contents: &str, port: u16) -> (HostKeyCheck, TestFile) {
        let file = TestFile::new(contents);
        let check = HostKeyCheck {
            host: "web1.example.com".into(),
            port,
            alias: None,
            known_hosts: vec![file.0.clone()],
            system_known_hosts: Vec::new(),
            policy: HostKeyPolicy::Strict,
        };
        (check, file)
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
    async fn an_alias_replaces_the_host_and_port_and_system_files_count() {
        let key = public_key(31);
        let encoded = key.to_openssh().expect("public key");
        let (mut check, file) = check(&format!("cluster {encoded}\n"), 2022);
        let presented = PublicKeyOrCertificate::from(key);
        assert!(check.check(&presented).await.is_err());
        check.alias = Some("Cluster".into());
        assert_eq!(
            check.check(&presented).await.expect("alias"),
            Trust::Recorded
        );
        check.known_hosts.clear();
        check.system_known_hosts = vec![file.0.clone()];
        assert_eq!(
            check.check(&presented).await.expect("system file"),
            Trust::Recorded
        );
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

    fn certificate(kind: CertType, principal: &str, days: u64) -> (Certificate, String) {
        let authority = private_key(40);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs();
        let after = now - 10 * 86400;
        let mut builder = keys::ssh_key::certificate::Builder::new(
            [7; 16],
            public_key(41).key_data().clone(),
            after,
            after + days * 86400,
        )
        .expect("builder");
        builder.cert_type(kind).expect("type");
        builder.valid_principal(principal).expect("principal");
        let certificate = builder.sign(&authority).expect("signed");
        let line = format!(
            "@cert-authority *.example.com {}\n",
            authority.public_key().to_openssh().expect("public key")
        );
        (certificate, line)
    }

    #[tokio::test]
    async fn a_certificate_is_trusted_only_from_an_authority_for_this_host_in_date() {
        for (kind, principal, days, trusted) in [
            (CertType::Host, "web1.example.com", 20, true),
            (CertType::Host, "web*.example.com", 20, true),
            (CertType::Host, "web2.example.com", 20, false),
            (CertType::Host, "web1.example.com", 5, false),
            (CertType::User, "web1.example.com", 20, false),
        ] {
            let (certificate, line) = certificate(kind, principal, days);
            let (check, _file) = check(&line, 22);
            let presented = PublicKeyOrCertificate::Certificate(certificate);
            let result = check.check(&presented).await;
            if trusted {
                assert_eq!(result.expect("trusted"), Trust::Certified);
            } else {
                assert!(matches!(
                    result,
                    Err(BackendError::Ssh(
                        SshBackendError::HostCertificateInvalid { .. }
                    ))
                ));
            }
        }
    }

    #[tokio::test]
    async fn certificates_are_requested_and_used_only_with_a_matching_authority() {
        let (certificate, line) = certificate(CertType::Host, "web1.example.com", 20);
        let (check, _file) = check(&line, 22);
        let preferred = check.preferred(Preferred::default()).await.expect("reads");
        assert!(!preferred.host_key_certificates.is_empty());
        let other = HostKeyCheck {
            host: "web1.example.org".into(),
            ..check.clone()
        };
        let preferred = other.preferred(Preferred::default()).await.expect("reads");
        assert!(preferred.host_key_certificates.is_empty());
        let presented = PublicKeyOrCertificate::Certificate(certificate);
        assert!(matches!(
            other.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
        let revoked = TestFile::new(&format!(
            "@revoked * {}\n",
            public_key(40).to_openssh().expect("public key")
        ));
        let check = HostKeyCheck {
            system_known_hosts: vec![revoked.0.clone()],
            ..check
        };
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
    }
}
