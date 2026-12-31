//! Which algorithms to offer a server, from the files' `Ciphers`, `MACs`,
//! `KexAlgorithms` and `HostKeyAlgorithms`.

use std::borrow::Cow;

use russh::Preferred;
use russh::keys::Algorithm;
use ssh2_config::{Algorithms, HostParams};

use super::SshBackendError;

type HostKeyAlgorithms = Cow<'static, [Algorithm]>;

/// # Errors
/// [`SshBackendError::UnsupportedConfigPolicy`] when a list names nothing that
/// exists here: falling back would allow what the operator left out.
pub(super) fn preferred(params: &HostParams) -> Result<Preferred, SshBackendError> {
    let defaults = Preferred::default();
    let (key, host_key_certificates) = select_keys(&params.host_key_algorithms, &defaults.key)?;
    Ok(Preferred {
        kex: select(
            &params.kex_algorithms,
            "KexAlgorithms",
            &defaults.kex,
            |kex| {
                // Not algorithms: they announce protocol extensions, which always apply.
                kex.as_ref().starts_with("ext-info-") || kex.as_ref().starts_with("kex-strict-")
            },
        )?,
        key,
        host_key_certificates,
        cipher: select(&params.ciphers, "Ciphers", &defaults.cipher, |_| false)?,
        mac: select(&params.mac, "MACs", &defaults.mac, |_| false)?,
        ..defaults
    })
}

/// The configured algorithms that exist here, in their configured order.
fn select<T>(
    configured: &Algorithms,
    directive: &'static str,
    defaults: &[T],
    always: impl Fn(&T) -> bool,
) -> Result<Cow<'static, [T]>, SshBackendError>
where
    T: Clone + for<'a> TryFrom<&'a str>,
{
    if configured.is_default() {
        return Ok(defaults.to_vec().into());
    }
    let chosen: Vec<T> = configured
        .algorithms()
        .iter()
        .filter_map(|name| T::try_from(name.as_str()).ok())
        .collect();
    if chosen.is_empty() {
        return Err(unsupported(configured, directive));
    }
    let extensions = defaults.iter().filter(|name| always(name)).cloned();
    Ok(chosen.into_iter().chain(extensions).collect())
}

/// The algorithms allowed for plain host keys, and those for host certificates.
/// `HostKeyAlgorithms` names them separately, so one doesn't allow the other.
fn select_keys(
    configured: &Algorithms,
    defaults: &[Algorithm],
) -> Result<(HostKeyAlgorithms, HostKeyAlgorithms), SshBackendError> {
    if configured.is_default() {
        return Ok((defaults.to_vec().into(), defaults.to_vec().into()));
    }
    let chosen = |parse: fn(&str) -> Option<Algorithm>| -> Vec<Algorithm> {
        configured
            .algorithms()
            .iter()
            .filter_map(|name| parse(name))
            .filter(|name| defaults.contains(name) || name.clone().is_rsa())
            .collect()
    };
    let keys = chosen(|name| Algorithm::new(name).ok());
    let certificates = chosen(|name| Algorithm::new_certificate(name).ok());
    if keys.is_empty() && certificates.is_empty() {
        return Err(unsupported(configured, "HostKeyAlgorithms"));
    }
    Ok((keys.into(), certificates.into()))
}

fn unsupported(configured: &Algorithms, directive: &str) -> SshBackendError {
    SshBackendError::UnsupportedConfigPolicy {
        directive: directive.to_owned(),
        value: configured.algorithms().join(","),
    }
}

#[cfg(test)]
mod tests {
    use super::super::BackendError;
    use super::super::config::{CommandLine, Files, MatchExec};
    use super::super::testing::TestFile;
    use super::*;

    fn attempt(contents: &str) -> Result<Preferred, BackendError> {
        let file = TestFile::new(contents);
        let line = CommandLine {
            alias: "host",
            user: Some("alice"),
            ..CommandLine::default()
        };
        Files::load(file.0.to_str())
            .and_then(|files| files.settle(&line, MatchExec::Skip))
            .map(|resolved| resolved.preferred)
    }

    fn settled(contents: &str) -> Preferred {
        attempt(contents).expect("settled")
    }

    #[test]
    fn configured_algorithms_replace_the_defaults_and_unknown_ones_are_skipped() {
        let names = |preferred: &Preferred| -> Vec<String> {
            preferred
                .cipher
                .iter()
                .map(|cipher| cipher.as_ref().to_owned())
                .collect()
        };
        let preferred = settled("Ciphers future-cipher,aes128-ctr,aes256-ctr\n");
        assert_eq!(names(&preferred), ["aes128-ctr", "aes256-ctr"]);
        assert_eq!(preferred.kex, Preferred::default().kex);
    }

    #[test]
    fn a_list_with_nothing_supported_is_refused_rather_than_replaced() {
        for setting in ["Ciphers", "MACs", "KexAlgorithms", "HostKeyAlgorithms"] {
            assert!(
                matches!(
                    attempt(&format!("{setting} future-algorithm\n")),
                    Err(BackendError::Ssh(SshBackendError::UnsupportedConfigPolicy { directive, value }))
                        if directive == setting && value == "future-algorithm"
                ),
                "{setting}"
            );
        }
    }

    #[test]
    fn choosing_key_exchanges_keeps_the_strict_extension() {
        let preferred = settled("KexAlgorithms curve25519-sha256\n");
        assert_eq!(preferred.kex[0].as_ref(), "curve25519-sha256");
        assert!(
            preferred
                .kex
                .iter()
                .any(|kex| kex.as_ref().starts_with("kex-strict-c"))
        );
    }

    #[test]
    fn configured_host_key_algorithms_are_kept_in_order() {
        let preferred = settled("HostKeyAlgorithms rsa-sha2-512,ssh-ed25519\n");
        assert!(preferred.key[0].clone().is_rsa());
        assert_eq!(preferred.key[1..], [Algorithm::Ed25519]);
    }

    #[test]
    fn host_key_and_certificate_algorithms_are_allowed_separately() {
        const CERTIFICATE: &str = "ssh-ed25519-cert-v01@openssh.com";
        let ed25519 = [Algorithm::Ed25519];
        for (setting, keys, certificates) in [
            ("ssh-ed25519", &ed25519[..], &[][..]),
            (CERTIFICATE, &[], &ed25519),
            (&format!("{CERTIFICATE},ssh-ed25519"), &ed25519, &ed25519),
        ] {
            let preferred = settled(&format!("HostKeyAlgorithms {setting}\n"));
            assert_eq!(*preferred.key, *keys, "{setting}");
            assert_eq!(*preferred.host_key_certificates, *certificates, "{setting}");
        }
        let preferred = settled(&format!("HostKeyAlgorithms -{CERTIFICATE}\n"));
        assert!(preferred.key.contains(&Algorithm::Ed25519));
        assert!(!preferred.host_key_certificates.is_empty());
        assert!(
            !preferred
                .host_key_certificates
                .contains(&Algorithm::Ed25519)
        );
        let preferred = settled("");
        assert_eq!(preferred.host_key_certificates, preferred.key);
    }
}
