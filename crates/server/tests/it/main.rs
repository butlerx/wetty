//! End-to-end tests: the real router and server.

#![allow(
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    reason = "test fixtures"
)]

mod auth;
mod pages;
mod terminals;

use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use wetty_server::config::server::MissingOrigin;
use wetty_server::config::{
    AssetMode, BasePath, CommandConfig, Framing, Listen, OriginPolicy, ServerConfig, SshConfig,
    Transport,
};

pub const ORIGIN: &str = "http://localhost:3000";

/// A build directory with a stand-in client, written once: a test may be
/// reading it while another starts its server.
static BUILD_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = std::env::temp_dir().join(format!("wetty-it-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("client")).expect("create build dir");
    std::fs::write(
        dir.join("client/wetty.js"),
        "console.log('wetty');".repeat(100),
    )
    .expect("write client");
    std::fs::write(
        dir.join("sw.js"),
        "self.addEventListener('fetch', () => {});",
    )
    .expect("write sw");
    dir
});

pub fn build_dir() -> PathBuf {
    BUILD_DIR.clone()
}

pub fn server_config(base: &str) -> ServerConfig {
    ServerConfig {
        base: BasePath::parse(base),
        listen: Listen::Tcp {
            host: "127.0.0.1".into(),
            port: 0,
        },
        title: "WeTTY test".into(),
        framing: Framing::SameOrigin,
        ping_interval: ServerConfig::DEFAULT_PING_INTERVAL,
        ping_timeout: ServerConfig::DEFAULT_PING_TIMEOUT,
        transport: Transport::Auto,
        origins: OriginPolicy::new([ORIGIN], MissingOrigin::SameOriginOnly).expect("valid origins"),
        tls: None,
        build_dir: build_dir(),
        assets: AssetMode::Production,
        shutdown_timeout: Duration::from_secs(2),
    }
}

/// SSH to a port nothing listens on, so sessions start and end quickly.
pub fn command_config(user: Option<&str>) -> CommandConfig {
    CommandConfig {
        ssh: SshConfig {
            user: user.map(str::to_owned),
            host: "127.0.0.1".into(),
            auth: "password".into(),
            port: 1,
            known_hosts: build_dir()
                .join("known_hosts")
                .to_string_lossy()
                .into_owned(),
            allow_remote_hosts: false,
            allow_remote_command: false,
            pass: None,
            key: None,
            config: None,
            config_overrides: wetty_server::config::SshConfigOverrides::default(),
        },
        command: "login".into(),
        force_ssh: true,
    }
}
