//! Fixtures shared by the host key tests.

use std::time::{SystemTime, UNIX_EPOCH};

use russh::keys::Certificate;
use russh::keys::ssh_key::certificate::{Builder, CertType};

use super::{HostKeyCheck, HostKeyPolicy, SystemTrust};
use crate::services::backends::ssh::testing::{TestFile, private_key, public_key};

/// A strict check of `web1.example.com` against a file with these `contents`.
pub(super) fn check(contents: &str, port: u16) -> (HostKeyCheck, TestFile) {
    let file = TestFile::new(contents);
    let check = HostKeyCheck {
        host: "web1.example.com".into(),
        port,
        alias: None,
        known_hosts: vec![file.0.clone()],
        system_known_hosts: Vec::new(),
        system_trust: SystemTrust::Vouch,
        policy: HostKeyPolicy::Strict,
    };
    (check, file)
}

/// A certificate that began ten days ago, and the line that trusts its authority.
pub(super) fn certificate(kind: CertType, principal: &str, days: u64) -> (Certificate, String) {
    let authority = private_key(40);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let after = now - 10 * 86400;
    let mut builder = Builder::new(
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
