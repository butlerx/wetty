//! Fixtures shared by the SSH configuration's tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{CommandLine, Files, MatchExec, Resolved, resolve};
use crate::config::{CommandConfig, SshConfig};
use crate::services::backends::BackendError;
use crate::services::commands::Connection;

pub(super) struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "wetty-config-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("unique fixture directory");
        Self(path)
    }
    pub fn file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, contents).expect("fixture file");
        path
    }
    pub fn config(&self, contents: &str) -> CommandConfig {
        let path = self.file("config", contents);
        let mut config = base();
        config.ssh.config = Some(path.to_string_lossy().into_owned());
        config
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn base() -> CommandConfig {
    CommandConfig {
        ssh: SshConfig {
            user: None,
            host: "alias".into(),
            auth: "password".into(),
            port: 22,
            known_hosts: None,
            allow_remote_hosts: false,
            allow_remote_command: false,
            pass: None,
            key: None,
            config: None,
        },
        command: "login".into(),
        force_ssh: true,
    }
}

pub(super) fn attempt(config: &CommandConfig, user: &str) -> Result<Resolved, BackendError> {
    let connection = Connection::default();
    resolve(config, &connection, user, None, MatchExec::Skip).map(|(_, resolved)| resolved)
}

pub(super) fn resolved(config: &CommandConfig) -> Resolved {
    attempt(config, "alice").expect("resolved config")
}

/// What the files alone say, as for a jump host.
pub(super) fn from_files(config: &CommandConfig, alias: &str) -> Resolved {
    let line = CommandLine {
        alias,
        ..CommandLine::default()
    };
    Files::load(config.ssh.config.as_deref())
        .and_then(|files| files.settle(&line, MatchExec::Skip))
        .expect("settled")
}

pub(super) fn paths(resolved: &Resolved) -> Vec<&Path> {
    resolved
        .identities
        .iter()
        .map(|identity| identity.path.as_path())
        .collect()
}
