//! Fixtures shared by the SSH tests.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use russh::keys;

use crate::config::CommandConfig;
use crate::config::testing::commands;
use crate::services::commands::Connection;

pub(super) fn config() -> CommandConfig {
    let mut config = commands();
    config.ssh.user = Some("alice".into());
    config
}

/// A visitor on a page with these query parameters.
pub(super) fn referer(pairs: &[(&str, &str)]) -> Connection {
    let mut url = url::Url::parse("https://wetty.example.com/ssh/alice").expect("valid URL");
    url.query_pairs_mut().extend_pairs(pairs.iter().copied());
    Connection {
        referer: Some(url.to_string()),
        ..Connection::default()
    }
}

pub(super) fn private_key(seed: u8) -> keys::PrivateKey {
    keys::PrivateKey::from(keys::ssh_key::private::Ed25519Keypair::from_seed(
        &[seed; 32],
    ))
}

pub(super) fn public_key(seed: u8) -> keys::PublicKey {
    private_key(seed).public_key().clone()
}

pub(super) struct TestFile(pub PathBuf);

impl TestFile {
    pub fn new(contents: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "wetty-ssh-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("unique fixture file");
        file.write_all(contents.as_bytes()).expect("write fixture");
        Self(path)
    }
}

impl Drop for TestFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
