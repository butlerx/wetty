//! Which algorithms to offer a server, from the files' `Ciphers`, `MACs`,
//! `KexAlgorithms` and `HostKeyAlgorithms`.

use std::borrow::Cow;

use russh::Preferred;
use russh::keys::Algorithm;
use ssh2_config::{Algorithms, HostParams};

pub(super) fn preferred(params: &HostParams) -> Preferred {
    let defaults = Preferred::default();
    Preferred {
        kex: select(
            &params.kex_algorithms,
            "KexAlgorithms",
            &defaults.kex,
            |kex| {
                // Not algorithms: they announce protocol extensions, which always apply.
                kex.as_ref().starts_with("ext-info-") || kex.as_ref().starts_with("kex-strict-")
            },
        ),
        key: select_keys(&params.host_key_algorithms, &defaults.key),
        cipher: select(&params.ciphers, "Ciphers", &defaults.cipher, |_| false),
        mac: select(&params.mac, "MACs", &defaults.mac, |_| false),
        ..defaults
    }
}

/// The configured algorithms that exist here, in their configured order.
fn select<T>(
    configured: &Algorithms,
    directive: &str,
    defaults: &[T],
    always: impl Fn(&T) -> bool,
) -> Cow<'static, [T]>
where
    T: Clone + for<'a> TryFrom<&'a str>,
{
    if configured.is_default() {
        return defaults.to_vec().into();
    }
    let chosen: Vec<T> = configured
        .algorithms()
        .iter()
        .filter_map(|name| T::try_from(name.as_str()).ok())
        .collect();
    if chosen.is_empty() {
        tracing::warn!(
            directive,
            "none of the configured SSH algorithms are supported; using the defaults"
        );
        return defaults.to_vec().into();
    }
    let extensions = defaults.iter().filter(|name| always(name)).cloned();
    chosen.into_iter().chain(extensions).collect()
}

fn select_keys(configured: &Algorithms, defaults: &[Algorithm]) -> Cow<'static, [Algorithm]> {
    if configured.is_default() {
        return defaults.to_vec().into();
    }
    let chosen: Vec<Algorithm> = configured
        .algorithms()
        .iter()
        .filter_map(|name| Algorithm::new(name).ok())
        .filter(|name| defaults.contains(name) || name.clone().is_rsa())
        .collect();
    if chosen.is_empty() {
        defaults.to_vec().into()
    } else {
        chosen.into()
    }
}

#[cfg(test)]
mod tests {
    use super::super::config::{CommandLine, Files, MatchExec};
    use super::super::testing::TestFile;
    use super::*;

    fn settled(contents: &str) -> Preferred {
        let file = TestFile::new(contents);
        let line = CommandLine {
            alias: "host",
            user: Some("alice"),
            ..CommandLine::default()
        };
        Files::load(file.0.to_str())
            .and_then(|files| files.settle(&line, MatchExec::Skip))
            .expect("settled")
            .preferred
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
        let unusable = settled("Ciphers future-cipher\n");
        assert_eq!(names(&unusable), names(&Preferred::default()));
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
}
