//! Fixtures shared by the SSH tests.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use russh::keys;

use crate::config::{CommandConfig, SshConfig, SshConfigOverrides};

pub(super) fn config() -> CommandConfig {
    CommandConfig {
        ssh: SshConfig {
            user: Some("alice".into()),
            host: "ssh.example.com".into(),
            auth: "password".into(),
            port: 22,
            known_hosts: "known_hosts".into(),
            allow_remote_hosts: false,
            allow_remote_command: false,
            pass: None,
            key: None,
            config: None,
            config_overrides: SshConfigOverrides::default(),
        },
        command: "login".into(),
        force_ssh: true,
    }
}

pub(super) fn public_key(seed: u8) -> keys::PublicKey {
    let key = keys::ssh_key::private::Ed25519Keypair::from_seed(&[seed; 32]);
    keys::PrivateKey::from(key).public_key().clone()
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
