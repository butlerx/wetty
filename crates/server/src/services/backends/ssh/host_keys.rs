//! Whether to trust the key an SSH server presents.

mod certificate;
mod handler;
mod known_hosts;
#[cfg(test)]
mod testing;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use russh::Preferred;
use russh::keys::{Algorithm, Certificate, HashAlg, PublicKey, PublicKeyOrCertificate};

use super::config::Resolved;
use super::{BackendError, ChangedHostKey, SshBackendError};
pub(super) use handler::ServerHandler;
use known_hosts::{Marker, Record};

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

/// What the system's `known_hosts` files count for. A key they revoke is
/// refused either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SystemTrust {
    /// They vouch for hosts, as the user's own files do.
    Vouch,
    /// Only the operator's file vouches for hosts.
    RevokeOnly,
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
    pub system_trust: SystemTrust,
    pub policy: HostKeyPolicy,
}

impl From<&Resolved> for HostKeyCheck {
    fn from(server: &Resolved) -> Self {
        Self {
            host: server.host.clone(),
            port: server.port,
            alias: server.host_key_alias.clone(),
            known_hosts: server.known_hosts.clone(),
            system_known_hosts: server.system_known_hosts.clone(),
            system_trust: server.system_trust,
            policy: server.policy,
        }
    }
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
        let vouching = self.vouching(present);
        let records = Self::records(&self.recorded_name(), &vouching);
        let portless = self.portless_records(&vouching);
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

    /// The files whose records can make a host trusted.
    fn vouching<'a>(&self, present: Vec<(&'a Path, String)>) -> Vec<(&'a Path, String)> {
        present
            .into_iter()
            .filter(|(path, _)| {
                self.system_trust == SystemTrust::Vouch
                    || self.known_hosts.iter().any(|own| own == path)
            })
            .collect()
    }

    /// The records for this host without its port, when it isn't the usual one.
    ///
    /// Such an entry also vouches for the host, as in OpenSSH. It can't show
    /// that a key changed: another server may be behind it.
    fn portless_records(&self, present: &[(&Path, String)]) -> Vec<Record> {
        if self.alias.is_none() && self.port != 22 {
            Self::records(&self.host.to_lowercase(), present)
        } else {
            Vec::new()
        }
    }

    /// The name this host's key is recorded under, always in lowercase.
    fn recorded_name(&self) -> String {
        match (&self.alias, self.port) {
            (Some(alias), _) => alias.to_lowercase(),
            (None, 22) => self.host.to_lowercase(),
            (None, port) => format!("[{}]:{port}", self.host.to_lowercase()),
        }
    }

    /// What to ask the server for: key types already recorded first, so that
    /// it proves itself with a key we can compare, and an allowed certificate
    /// only when an authority is trusted for this host.
    pub(super) async fn preferred(&self, configured: Preferred) -> Result<Preferred, BackendError> {
        if self.policy == HostKeyPolicy::Off {
            return Ok(Preferred {
                host_key_certificates: certificates(&configured, false),
                ..configured
            });
        }
        let check = self.clone();
        let records = tokio::task::spawn_blocking(move || {
            let vouching = check.vouching(check.present_files()?);
            let mut records = Self::records(&check.recorded_name(), &vouching);
            records.extend(check.portless_records(&vouching));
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
            host_key_certificates: certificates(&configured, certified),
            key: Cow::Owned(recorded.into_iter().chain(others).collect()),
            ..configured
        })
    }
}

/// The certificate algorithms to ask for. Without a trusted authority a
/// certificate is no better than its key, so they are left out unless the
/// operator allows nothing else.
fn certificates(configured: &Preferred, certified: bool) -> Cow<'static, [Algorithm]> {
    if certified || configured.key.is_empty() {
        configured.host_key_certificates.clone()
    } else {
        Cow::Borrowed(&[])
    }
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

#[cfg(test)]
mod tests {
    use russh::keys::ssh_key::certificate::CertType;

    use super::super::config::{MatchExec, resolve};
    use super::super::testing::{TestFile, config, public_key};
    use super::testing::{certificate, check};
    use super::*;
    use crate::services::commands;

    #[tokio::test]
    async fn host_key_check_accepts_only_the_actual_pinned_host_and_port() {
        let key = public_key(1);
        let line = format!(
            "[web1.example.com]:2022 {}\n",
            key.to_openssh().expect("public key")
        );
        let (mut check, _file) = check(&line, 2022);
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
        let (mut check, _unknown) = check("", 22);
        assert!(matches!(
            check
                .check(&PublicKeyOrCertificate::from(key.clone()))
                .await,
            Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
        ));
        let pinned = TestFile::new(&format!(
            "web1.example.com {}\n",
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
        let lines = format!("web1.example.com {encoded}\n@revoked web1.example.com {encoded}\n");
        let (check, _file) = check(&lines, 22);
        assert!(matches!(
            check.check(&PublicKeyOrCertificate::from(key)).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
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
        let resolved = resolve(
            &config,
            &commands::Connection::default(),
            "deploy",
            None,
            MatchExec::Skip,
        )
        .expect("alias config")
        .1;
        let check = HostKeyCheck {
            // Not the files of whoever runs the tests.
            system_known_hosts: Vec::new(),
            ..HostKeyCheck::from(&resolved)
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
        let (mut check, _file) = check(&format!("web1.example.com {rsa}\n"), 22);
        check.host = "Web1.example.com".into();
        check.policy = HostKeyPolicy::AcceptNew;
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
    async fn an_operators_own_file_is_the_only_one_that_vouches_for_hosts() {
        let key = public_key(32);
        let encoded = key.to_openssh().expect("public key");
        let presented = PublicKeyOrCertificate::from(key);
        let (certificate, authority) = certificate(CertType::Host, "web1.example.com", 20);
        let system = TestFile::new(&format!("web1.example.com {encoded}\n{authority}"));
        let (check, _own) = check("", 22);
        let check = HostKeyCheck {
            system_known_hosts: vec![system.0.clone()],
            system_trust: SystemTrust::RevokeOnly,
            ..check
        };
        for presented in [
            &presented,
            &PublicKeyOrCertificate::Certificate(certificate),
        ] {
            assert!(matches!(
                check.check(presented).await,
                Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
            ));
        }
        let preferred = check.preferred(Preferred::default()).await;
        assert!(preferred.expect("reads").host_key_certificates.is_empty());
        // The operator can name the system's file themselves.
        let named = HostKeyCheck {
            known_hosts: vec![system.0.clone()],
            ..check.clone()
        };
        assert_eq!(
            named.check(&presented).await.expect("named file"),
            Trust::Recorded
        );
        // What the system revokes stays refused.
        let own = TestFile::new(&format!("web1.example.com {encoded}\n"));
        let revoked = TestFile::new(&format!("@revoked * {encoded}\n"));
        let check = HostKeyCheck {
            known_hosts: vec![own.0.clone()],
            system_known_hosts: vec![revoked.0.clone()],
            ..check
        };
        assert!(matches!(
            check.check(&presented).await,
            Err(BackendError::Ssh(SshBackendError::HostKeyRevoked { .. }))
        ));
    }

    #[tokio::test]
    async fn certificates_are_requested_and_used_only_with_a_matching_authority() {
        let (certificate, line) = certificate(CertType::Host, "web1.example.com", 20);
        let (check, _file) = check(&line, 22);
        let allowed = |keys: &[Algorithm], certificates: &[Algorithm]| Preferred {
            key: keys.to_vec().into(),
            host_key_certificates: certificates.to_vec().into(),
            ..Preferred::default()
        };
        let ed25519 = [Algorithm::Ed25519];
        let preferred = check.preferred(allowed(&ed25519, &ed25519)).await;
        assert_eq!(*preferred.expect("reads").host_key_certificates, ed25519);
        // An authority doesn't allow what the operator left out.
        let preferred = check.preferred(allowed(&ed25519, &[])).await;
        assert!(preferred.expect("reads").host_key_certificates.is_empty());
        let other = HostKeyCheck {
            host: "web1.example.org".into(),
            ..check.clone()
        };
        let unchecked = HostKeyCheck {
            policy: HostKeyPolicy::Off,
            ..other.clone()
        };
        for check in [&other, &unchecked] {
            let preferred = check.preferred(allowed(&ed25519, &ed25519)).await;
            assert!(preferred.expect("reads").host_key_certificates.is_empty());
            // With only certificates allowed, there is nothing else to ask for.
            let preferred = check.preferred(allowed(&[], &ed25519)).await;
            assert_eq!(*preferred.expect("reads").host_key_certificates, ed25519);
        }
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
