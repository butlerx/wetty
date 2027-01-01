//! [`Settings`]: what one source (the flags, the config file, the environment
//! or a JavaScript caller) asks for, how sources combine, and turning the
//! result into checked config.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::StartConfig;
use crate::config::auth::AuthConfigError;
use crate::config::server::MissingOrigin;
use crate::config::{
    AssetMode, AuthConfig, AuthMode, Backend, BasePath, ClientFiles, CommandConfig, ConfigError,
    Framing, Listen, OriginPolicy, ProxyPeers, RexConfig, Secret, ServerConfig, SshConfig,
    TlsConfig, Transport, listen_port,
};
use crate::telemetry::LogLevel;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// winston's level names, from when the CLI logged with it.
const LOG_LEVELS: [&str; 7] = ["error", "warn", "info", "http", "verbose", "debug", "silly"];

/// What one source says about a setting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Setting<T> {
    /// Nothing, which leaves it to the next source.
    #[default]
    Unset,
    /// `null`: the built-in default, whatever the next source says.
    Null,
    Set(T),
}

impl<T> Setting<T> {
    /// This setting, or `other` where this one says nothing.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        match self {
            Self::Unset => other,
            said => said,
        }
    }

    /// The value, or `None` for the built-in default.
    #[must_use]
    pub fn value(self) -> Option<T> {
        match self {
            Self::Set(value) => Some(value),
            Self::Unset | Self::Null => None,
        }
    }
}

/// A source that has no `null`, such as a flag or an environment variable.
impl<T> From<Option<T>> for Setting<T> {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Unset, Self::Set)
    }
}

/// Only for a field that is there: a missing one is [`Setting::Unset`].
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Setting<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Option::deserialize(deserializer)?;
        Ok(value.map_or(Self::Null, Self::Set))
    }
}

/// The config file's shape, which the JavaScript API's options share.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    #[serde(deserialize_with = "null_as_default")]
    pub ssh: Ssh,
    #[serde(deserialize_with = "null_as_default")]
    pub server: Server,
    /// `null` leaves it to the next source, as it always has.
    #[serde(deserialize_with = "null_as_default")]
    pub command: Setting<String>,
    #[serde(rename = "forceSSH", deserialize_with = "lenient_bool")]
    pub force_ssh: Setting<bool>,
    #[serde(deserialize_with = "null_as_default")]
    pub ssl: Ssl,
    pub log_level: Setting<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ssh {
    pub user: Setting<String>,
    pub host: Setting<String>,
    pub auth: Setting<String>,
    pub port: Setting<f64>,
    pub pass: Setting<String>,
    pub key: Setting<String>,
    pub config: Setting<String>,
    pub known_hosts: Setting<String>,
    pub allow_remote_hosts: Setting<bool>,
    pub allow_remote_command: Setting<bool>,
}

/// Leaves the password out.
impl std::fmt::Debug for Ssh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ssh")
            .field("user", &self.user)
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Server {
    pub base: Setting<String>,
    pub port: Setting<f64>,
    pub host: Setting<String>,
    #[serde(deserialize_with = "path_or_false")]
    pub socket: Setting<String>,
    pub title: Setting<String>,
    pub allow_iframe: Setting<bool>,
    pub frame_ancestors: Setting<Vec<String>>,
    pub ping_interval: Setting<f64>,
    pub ping_timeout: Setting<f64>,
    pub transport: Setting<String>,
    pub allowed_origins: Setting<Vec<String>>,
    pub allow_missing_origin: Setting<bool>,
    pub backend: Setting<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub rex: Rex,
    #[serde(deserialize_with = "null_as_default")]
    pub auth: Auth,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rex {
    pub ownership_file: Setting<String>,
    pub shell: Setting<String>,
    pub user_sockets: Setting<HashMap<String, String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Auth {
    pub mode: Setting<String>,
    pub trusted_proxies: Setting<Vec<String>>,
    pub header: Setting<String>,
    /// `null` lets nobody in. Left out, it lets in everyone the proxy does.
    #[serde(deserialize_with = "null_as_empty")]
    pub users: Setting<HashMap<String, String>>,
    pub session_timeout: Setting<f64>,
    pub allow_shared_command: Setting<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Ssl {
    pub key: Setting<String>,
    pub cert: Setting<String>,
}

impl Settings {
    /// Reads this process's environment.
    #[must_use]
    pub fn from_process_env() -> Self {
        Self::from_env(|name| std::env::var(name).ok())
    }

    /// Reads the environment variables that `env` looks up.
    #[must_use]
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        let list = |name| {
            Setting::from(env(name).map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            }))
        };
        let text = |name| Setting::from(env(name));
        let switch = |name| Setting::from(env(name).map(|value| value == "true"));
        // NaN stands for text that isn't a number, for the server to refuse.
        let number = |text: &str| text.trim().parse::<f64>().unwrap_or(f64::NAN);
        let number_or_nan = |name| Setting::from(env(name).map(|text| number(&text)));
        let number_if_set = |name| {
            let text = env(name).filter(|text| !text.trim().is_empty());
            Setting::from(text.map(|text| number(&text)))
        };
        Self {
            ssh: Ssh {
                user: text("SSHUSER"),
                host: text("SSHHOST"),
                auth: text("SSHAUTH"),
                port: number_or_nan("SSHPORT"),
                pass: text("SSHPASS"),
                key: text("SSHKEY"),
                config: text("SSHCONFIG"),
                known_hosts: text("KNOWNHOSTS"),
                allow_remote_hosts: Setting::Unset,
                allow_remote_command: Setting::Unset,
            },
            server: Server {
                base: text("BASE"),
                // A blank PORT is refused too, rather than read as the default.
                port: number_or_nan("PORT"),
                host: Setting::Unset,
                socket: Setting::Unset,
                title: text("TITLE"),
                allow_iframe: switch("ALLOWIFRAME"),
                frame_ancestors: list("FRAMEANCESTORS"),
                ping_interval: number_if_set("PINGINTERVAL"),
                ping_timeout: number_if_set("PINGTIMEOUT"),
                transport: text("TRANSPORT"),
                allowed_origins: list("ALLOWEDORIGINS"),
                allow_missing_origin: switch("ALLOWMISSINGORIGIN"),
                backend: text("BACKEND"),
                rex: Rex {
                    ownership_file: text("REXOWNERSHIPFILE"),
                    shell: text("REXSHELL"),
                    user_sockets: Setting::Unset,
                },
                auth: Auth {
                    mode: text("AUTHMODE"),
                    trusted_proxies: list("TRUSTEDPROXIES"),
                    header: text("AUTHHEADER"),
                    users: Setting::Unset,
                    session_timeout: number_if_set("AUTHSESSIONTIMEOUT"),
                    allow_shared_command: switch("ALLOWSHAREDCOMMAND"),
                },
            },
            command: text("COMMAND"),
            force_ssh: switch("FORCESSH"),
            ssl: Ssl::default(),
            log_level: Setting::Unset,
        }
    }

    /// These settings, with `other`'s where these say nothing.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        let (ssh, server) = (self.ssh, self.server);
        Self {
            ssh: Ssh {
                user: ssh.user.or(other.ssh.user),
                host: ssh.host.or(other.ssh.host),
                auth: ssh.auth.or(other.ssh.auth),
                port: ssh.port.or(other.ssh.port),
                pass: ssh.pass.or(other.ssh.pass),
                key: ssh.key.or(other.ssh.key),
                config: ssh.config.or(other.ssh.config),
                known_hosts: ssh.known_hosts.or(other.ssh.known_hosts),
                allow_remote_hosts: ssh.allow_remote_hosts.or(other.ssh.allow_remote_hosts),
                allow_remote_command: ssh.allow_remote_command.or(other.ssh.allow_remote_command),
            },
            server: server.or(other.server),
            command: self.command.or(other.command),
            force_ssh: self.force_ssh.or(other.force_ssh),
            ssl: Ssl {
                key: self.ssl.key.or(other.ssl.key),
                cert: self.ssl.cert.or(other.ssl.cert),
            },
            log_level: self.log_level.or(other.log_level),
        }
    }

    /// The level to log at. An unknown name counts as unset.
    #[must_use]
    pub fn log_level(&self, development: bool) -> LogLevel {
        let default = if development { "debug" } else { "http" };
        LogLevel::from_winston(match &self.log_level {
            Setting::Set(level) if LOG_LEVELS.contains(&level.as_str()) => level,
            _ => default,
        })
    }

    /// Fills in the defaults and checks the result, for a server that serves
    /// the browser client from `client`. `development` picks the dev bundle.
    ///
    /// # Errors
    /// [`ConfigError`] when a setting can't work.
    pub fn into_config(
        self,
        client: ClientFiles,
        development: bool,
    ) -> Result<StartConfig, ConfigError> {
        let Self {
            ssh, server, ssl, ..
        } = self;
        let tls = match (ssl.key, ssl.cert) {
            (Setting::Set(key), Setting::Set(cert)) => Some(TlsConfig {
                key: key.into(),
                cert: cert.into(),
            }),
            (Setting::Unset, Setting::Unset) => None,
            // A `null` file too: whoever writes `ssl` means HTTPS.
            _ => return Err(ConfigError::HalfOfSsl),
        };
        let backend = server
            .backend
            .value()
            .map_or(Ok(Backend::default()), |name| {
                name.parse().map_err(|_| ConfigError::InvalidBackend(name))
            })?;
        let rex = server.rex.into();
        let auth = auth_config(server.auth, backend)?;
        let missing = if server.allow_missing_origin.value().unwrap_or(false) {
            MissingOrigin::Allow
        } else {
            MissingOrigin::SameOriginOnly
        };
        let listen = match server.socket.value().filter(|socket| !socket.is_empty()) {
            Some(socket) => Listen::Unix(PathBuf::from(socket)),
            None => Listen::Tcp {
                host: server.host.value().unwrap_or_else(|| "0.0.0.0".to_owned()),
                port: listen_port(server.port.value().unwrap_or(3000.0))?,
            },
        };
        let allowed_origins = server.allowed_origins.value().unwrap_or_default();
        let origins = match (&listen, allowed_origins.is_empty()) {
            // Port 0 picks a free port, which no browser origin can name yet.
            (Listen::Tcp { port, .. }, true) if *port != 0 => {
                let origins = OriginPolicy::loopback_origins(*port, tls.is_some());
                tracing::warn!(
                    ?origins,
                    "no allowed origins configured: only browsers on this machine can open a terminal; set --allowed-origin to reach WeTTY from elsewhere"
                );
                origins
            }
            _ => allowed_origins,
        };
        let server_config = ServerConfig {
            base: BasePath::parse(server.base.value().as_deref().unwrap_or("/")),
            listen,
            title: server
                .title
                .value()
                .unwrap_or_else(|| "WeTTY - The Web Terminal Emulator".to_owned()),
            framing: Framing::new(
                server.allow_iframe.value().unwrap_or(false),
                &server.frame_ancestors.value().unwrap_or_default(),
            )?,
            ping_interval: heartbeat(
                server.ping_interval.value(),
                ServerConfig::DEFAULT_PING_INTERVAL,
                "pingInterval",
            ),
            ping_timeout: heartbeat(
                server.ping_timeout.value(),
                ServerConfig::DEFAULT_PING_TIMEOUT,
                "pingTimeout",
            ),
            transport: match server.transport.value().as_deref() {
                None | Some("") => Transport::Auto,
                Some(value) => value
                    .parse()
                    .map_err(|_| ConfigError::InvalidTransport(value.to_owned()))?,
            },
            origins: OriginPolicy::new(origins.iter().map(String::as_str), missing)?,
            tls,
            client,
            assets: if development {
                AssetMode::Development
            } else {
                AssetMode::Production
            },
            shutdown_timeout: SHUTDOWN_TIMEOUT,
        };
        let commands = CommandConfig {
            ssh: ssh.try_into()?,
            command: self.command.value().unwrap_or_else(|| "login".to_owned()),
            force_ssh: self.force_ssh.value().unwrap_or(false),
        };
        Ok(StartConfig {
            server: server_config,
            commands,
            backend,
            rex,
            auth,
        })
    }
}

impl Server {
    fn or(self, other: Self) -> Self {
        Self {
            base: self.base.or(other.base),
            port: self.port.or(other.port),
            host: self.host.or(other.host),
            socket: self.socket.or(other.socket),
            title: self.title.or(other.title),
            allow_iframe: self.allow_iframe.or(other.allow_iframe),
            frame_ancestors: self.frame_ancestors.or(other.frame_ancestors),
            ping_interval: self.ping_interval.or(other.ping_interval),
            ping_timeout: self.ping_timeout.or(other.ping_timeout),
            transport: self.transport.or(other.transport),
            allowed_origins: self.allowed_origins.or(other.allowed_origins),
            allow_missing_origin: self.allow_missing_origin.or(other.allow_missing_origin),
            backend: self.backend.or(other.backend),
            rex: Rex {
                ownership_file: self.rex.ownership_file.or(other.rex.ownership_file),
                shell: self.rex.shell.or(other.rex.shell),
                user_sockets: self.rex.user_sockets.or(other.rex.user_sockets),
            },
            auth: Auth {
                mode: self.auth.mode.or(other.auth.mode),
                trusted_proxies: self.auth.trusted_proxies.or(other.auth.trusted_proxies),
                header: self.auth.header.or(other.auth.header),
                users: self.auth.users.or(other.auth.users),
                session_timeout: self.auth.session_timeout.or(other.auth.session_timeout),
                allow_shared_command: self
                    .auth
                    .allow_shared_command
                    .or(other.auth.allow_shared_command),
            },
        }
    }
}

impl TryFrom<Ssh> for SshConfig {
    type Error = ConfigError;

    fn try_from(ssh: Ssh) -> Result<Self, Self::Error> {
        // An empty string counts as unset.
        let set = |value: Setting<String>| value.value().filter(|value| !value.is_empty());
        Ok(Self {
            user: set(ssh.user),
            host: ssh.host.value().unwrap_or_else(|| "localhost".to_owned()),
            auth: ssh.auth.value().unwrap_or_else(|| "password".to_owned()),
            port: ssh.port.value().map_or(Ok(22), listen_port)?,
            known_hosts: ssh.known_hosts.value(),
            allow_remote_hosts: ssh.allow_remote_hosts.value().unwrap_or(false),
            allow_remote_command: ssh.allow_remote_command.value().unwrap_or(false),
            pass: set(ssh.pass).map(Secret::new),
            key: set(ssh.key),
            config: set(ssh.config),
        })
    }
}

impl From<Rex> for RexConfig {
    fn from(rex: Rex) -> Self {
        Self {
            ownership_file: rex
                .ownership_file
                .value()
                .map_or_else(|| Self::default().ownership_file, PathBuf::from),
            user_sockets: rex
                .user_sockets
                .value()
                .into_iter()
                .flatten()
                .map(|(username, socket)| (username, socket.into()))
                .collect(),
            shell: rex.shell.value().filter(|shell| !shell.trim().is_empty()),
        }
    }
}

/// The sign-in settings. Not a `TryFrom`: the default mode depends on `backend`.
fn auth_config(options: Auth, backend: Backend) -> Result<AuthConfig, AuthConfigError> {
    let mode = match options.mode.value() {
        // Rex has no login of its own; PTY and SSH do.
        None if backend == Backend::Rex => AuthMode::Proxy,
        None => AuthMode::default(),
        Some(value) => value
            .parse()
            .map_err(|_| AuthConfigError::InvalidMode(value))?,
    };
    let session_timeout = options
        .session_timeout
        .value()
        .map_or(Ok(AuthConfig::DEFAULT_SESSION_TIMEOUT), |seconds| {
            // NaN and infinity have no whole part either.
            Some(seconds)
                .filter(|seconds| seconds.fract() == 0.0)
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
                .ok_or(AuthConfigError::InvalidSessionTimeout)
        })
        .and_then(AuthConfig::check_session_timeout)?;
    let trusted_proxies = options
        .trusted_proxies
        .value()
        .into_iter()
        .flatten()
        .map(|peer| {
            peer.parse::<IpAddr>()
                .map_err(|_| AuthConfigError::InvalidProxyAddress(peer))
        })
        .collect::<Result<_, _>>()?;
    // An empty name is refused, not defaulted: the proxy may let a browser's own
    // Remote-User through when it was set up to send another header.
    let identity_header =
        options
            .header
            .value()
            .map_or(Ok(AuthConfig::default().identity_header), |header| {
                header
                    .parse()
                    .map_err(|_| AuthConfigError::InvalidIdentityHeader(header))
            })?;
    Ok(AuthConfig {
        mode,
        trusted_proxies,
        identity_header,
        users: options.users.value().map(BTreeMap::from_iter),
        session_timeout,
        allow_shared_command: options.allow_shared_command.value().unwrap_or(false),
        proxy_peers: ProxyPeers::Addresses,
    })
}

/// The longest heartbeat, in milliseconds: some 30,000 years, which a clock can
/// still add to the time.
const MAX_HEARTBEAT: f64 = 1e15;

/// A heartbeat in milliseconds. A non-positive or fractional value would
/// make a tight ping loop, so those fall back to the default, as does one past
/// [`MAX_HEARTBEAT`].
fn heartbeat(value: Option<f64>, default: Duration, option: &'static str) -> Duration {
    match value {
        None => default,
        Some(ms) if (1.0..=MAX_HEARTBEAT).contains(&ms) && ms.fract() == 0.0 => {
            Duration::from_secs_f64(ms / 1000.0)
        }
        Some(ms) => {
            tracing::warn!(
                option,
                value = ms,
                default_ms = default.as_millis(),
                "ignoring invalid heartbeat value, using default"
            );
            default
        }
    }
}

/// A section given as `null`, or as `undefined` from JavaScript, counts as
/// left out.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// A `null` map is an empty one, where the built-in default is to have none.
fn null_as_empty<'de, D, T>(deserializer: D) -> Result<Setting<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    null_as_default(deserializer).map(Setting::Set)
}

/// `forceSSH` also takes `1`, `"1"`, `"true"`, `"on"` and `"yes"`; anything
/// else is off.
fn lenient_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Setting<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Value {
        Bool(bool),
        Number(f64),
        Text(String),
    }
    Ok(match Setting::deserialize(deserializer)? {
        Setting::Set(value) => Setting::Set(match value {
            Value::Bool(value) => value,
            Value::Number(value) => (value - 1.0).abs() < f64::EPSILON,
            Value::Text(value) => matches!(value.as_str(), "true" | "1" | "on" | "yes"),
        }),
        Setting::Null => Setting::Null,
        Setting::Unset => Setting::Unset,
    })
}

/// `socket: false` is how a config file can write "no socket".
fn path_or_false<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Setting<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Value {
        Path(String),
        Switch(bool),
    }
    match Option::<Value>::deserialize(deserializer)? {
        Some(Value::Path(path)) => Ok(Setting::Set(path)),
        Some(Value::Switch(false)) | None => Ok(Setting::Null),
        Some(Value::Switch(true)) => Err(serde::de::Error::custom("socket is a path, or false")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn file(settings: Value) -> Settings {
        serde_json::from_value(settings).expect("valid settings")
    }

    fn env(vars: &[(&str, &str)]) -> Settings {
        Settings::from_env(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn flags_win_over_the_file_and_the_file_over_the_environment() {
        let flags =
            file(json!({ "ssh": { "host": "flag" }, "server": { "auth": { "mode": "proxy" } } }));
        let config = file(json!({
            "ssh": { "host": "file", "user": "file" },
            "server": { "auth": { "mode": "disabled", "sessionTimeout": 60 } },
        }));
        let env = env(&[
            ("SSHHOST", "env"),
            ("SSHUSER", "env"),
            ("SSHKEY", "env"),
            ("AUTHSESSIONTIMEOUT", "120"),
            ("AUTHHEADER", "X-User"),
        ]);
        let merged = flags.or(config).or(env);
        assert_eq!(merged.ssh.host.value().as_deref(), Some("flag"));
        assert_eq!(merged.ssh.user.value().as_deref(), Some("file"));
        assert_eq!(merged.ssh.key.value().as_deref(), Some("env"));
        assert_eq!(merged.server.auth.mode.value().as_deref(), Some("proxy"));
        assert_eq!(merged.server.auth.session_timeout, Setting::Set(60.0));
        assert_eq!(merged.server.auth.header.value().as_deref(), Some("X-User"));
    }

    fn config(settings: Settings) -> Result<StartConfig, ConfigError> {
        settings.into_config(ClientFiles::Directory(PathBuf::new()), false)
    }

    #[test]
    fn unset_settings_get_defaults() {
        let config = config(Settings::default()).expect("defaults");
        assert_eq!(config.commands.ssh.host, "localhost");
        assert_eq!(config.commands.command, "login");
        assert!(!config.commands.force_ssh && config.server.tls.is_none());
        assert_eq!(config.backend, Backend::default());
        assert_eq!(
            config.server.listen,
            Listen::Tcp {
                host: "0.0.0.0".into(),
                port: 3000
            }
        );
    }

    #[test]
    fn a_null_section_counts_as_left_out() {
        let settings = file(json!({ "ssh": null, "server": null, "ssl": null }));
        assert!(settings.ssh.host == Setting::Unset && settings.server.base == Setting::Unset);
        let settings = file(json!({ "server": { "title": "kept", "rex": null, "auth": null } }));
        assert_eq!(settings.server.title.value().as_deref(), Some("kept"));
        assert!(
            settings.server.auth.mode == Setting::Unset
                && settings.server.rex.shell == Setting::Unset
        );
    }

    #[test]
    fn a_heartbeat_that_no_clock_can_keep_falls_back_to_the_default() {
        let default = Duration::from_secs(3);
        for ms in [0.0, -1.0, 1.5, 1e16, 1e30, f64::INFINITY, f64::NAN] {
            assert_eq!(
                heartbeat(Some(ms), default, "pingInterval"),
                default,
                "{ms}"
            );
        }
        for ms in [1.0, 7000.0, MAX_HEARTBEAT] {
            let kept = heartbeat(Some(ms), default, "pingInterval");
            assert_eq!(kept, Duration::from_secs_f64(ms / 1000.0));
            assert!(std::time::Instant::now().checked_add(kept * 2).is_some());
        }
    }

    #[test]
    fn environment_lists_and_switches_are_read() {
        let settings = env(&[
            ("ALLOWEDORIGINS", "https://a.example, https://b.example,"),
            ("FORCESSH", "true"),
            ("ALLOWIFRAME", "yes"),
        ]);
        assert_eq!(
            settings.server.allowed_origins.value().expect("origins"),
            ["https://a.example", "https://b.example"]
        );
        assert_eq!(settings.force_ssh, Setting::Set(true));
        assert_eq!(settings.server.allow_iframe, Setting::Set(false));
    }

    #[test]
    fn a_port_that_is_not_a_number_is_kept_for_the_server_to_refuse() {
        for text in ["", "3000abc"] {
            let settings = env(&[("PORT", text)]);
            assert!(
                settings.server.port.value().is_some_and(f64::is_nan),
                "{text:?}"
            );
        }
        for text in ["", "22abc", "65536"] {
            assert!(
                matches!(
                    config(env(&[("SSHPORT", text)])),
                    Err(ConfigError::InvalidPort(_))
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn force_ssh_and_socket_take_several_spellings() {
        for (written, value) in [
            (json!(true), Some(true)),
            (json!("yes"), Some(true)),
            (json!(1), Some(true)),
            (json!(0), Some(false)),
            (json!("no"), Some(false)),
            (json!(null), None),
        ] {
            let settings = file(json!({ "forceSSH": written }));
            assert_eq!(settings.force_ssh.value(), value, "{written}");
        }
        for (written, path) in [
            (json!(false), None),
            (json!("/run/w.sock"), Some("/run/w.sock")),
        ] {
            let settings = file(json!({ "server": { "socket": written } }));
            assert_eq!(settings.server.socket.value().as_deref(), path, "{written}");
        }
    }

    #[test]
    fn half_an_ssl_pair_is_refused_rather_than_served_over_http() {
        for ssl in [
            json!({ "key": "key.pem" }),
            json!({ "key": "key.pem", "cert": null }),
            json!({ "key": null, "cert": null }),
            json!({ "cert": null }),
        ] {
            assert!(
                matches!(
                    config(file(json!({ "ssl": ssl }))),
                    Err(ConfigError::HalfOfSsl)
                ),
                "{ssl}"
            );
        }
        for ssl in [json!(null), json!({})] {
            let config = config(file(json!({ "ssl": ssl }))).expect("HTTP");
            assert!(config.server.tls.is_none(), "{ssl}");
        }
    }

    #[test]
    fn a_null_hides_what_the_environment_says() {
        let env = || {
            env(&[
                ("SSHPASS", "env"),
                ("SSHKEY", "env"),
                ("SSHPORT", "2222"),
                ("FORCESSH", "true"),
                ("COMMAND", "env"),
                ("ALLOWEDORIGINS", "https://env.example"),
                ("ALLOWMISSINGORIGIN", "true"),
                ("TRUSTEDPROXIES", "10.0.0.1"),
                ("ALLOWSHAREDCOMMAND", "true"),
            ])
        };
        let nulls = file(json!({
            "ssh": { "pass": null, "key": null, "port": null },
            "forceSSH": null,
            "command": null,
            "server": {
                "allowedOrigins": null,
                "allowMissingOrigin": null,
                "auth": { "trustedProxies": null, "allowSharedCommand": null },
            },
        }));
        let merged = nulls.or(env());
        assert_eq!(merged.server.allowed_origins, Setting::Null);
        assert_eq!(merged.server.allow_missing_origin, Setting::Null);
        let config = config(merged).expect("defaults");
        let ssh = config.commands.ssh;
        assert!(ssh.pass.is_none() && ssh.key.is_none() && ssh.port == 22);
        assert!(!config.commands.force_ssh && !config.auth.allow_shared_command);
        assert!(config.auth.trusted_proxies.is_empty());
        assert_eq!(config.commands.command, "env", "left to the next source");

        let flags = Settings {
            force_ssh: Setting::Set(true),
            ..Settings::default()
        };
        let merged = flags.or(file(json!({ "forceSSH": null })));
        assert_eq!(merged.force_ssh, Setting::Set(true));
    }

    #[test]
    fn null_users_let_nobody_in() {
        let users = |auth: Value| {
            let settings = file(json!({ "server": { "auth": auth } }));
            config(settings).expect("valid").auth.users
        };
        assert_eq!(users(json!({ "users": null })), Some(BTreeMap::new()));
        assert_eq!(users(json!({})), None);
    }

    #[test]
    fn passwords_stay_out_of_debug_output() {
        let settings = file(json!({ "ssh": { "pass": "hunter2" } }));
        assert!(!format!("{settings:?}").contains("hunter2"));
    }

    #[test]
    fn a_session_timeout_is_whole_seconds_up_to_a_day() {
        let timeout = |session_timeout| {
            let options = Auth {
                session_timeout: Setting::from(session_timeout),
                ..Auth::default()
            };
            auth_config(options, Backend::Pty).map(|auth| auth.session_timeout.as_secs())
        };
        for (value, seconds) in [(None, 3600), (Some(1.0), 1), (Some(86400.0), 86400)] {
            assert_eq!(timeout(value).expect("valid"), seconds);
        }
        for value in [0.0, -1.0, 1.5, 86401.0, 1e300, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(
                    timeout(Some(value)),
                    Err(AuthConfigError::InvalidSessionTimeout)
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn the_identity_header_is_remote_user_unless_named() {
        let header = |header: Option<&str>| {
            let options = Auth {
                header: header.map(str::to_owned).into(),
                ..Auth::default()
            };
            auth_config(options, Backend::Pty).map(|auth| auth.identity_header)
        };
        assert_eq!(header(None).expect("valid"), "remote-user");
        assert_eq!(
            header(Some("Tailscale-User-Login")).expect("valid"),
            "tailscale-user-login"
        );
        for invalid in ["", " ", "Remote User"] {
            assert!(
                matches!(
                    header(Some(invalid)),
                    Err(AuthConfigError::InvalidIdentityHeader(_))
                ),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn empty_ssh_settings_count_as_unset() {
        let settings = file(json!({ "ssh": { "user": "", "pass": "", "key": "", "config": "" } }));
        let config = SshConfig::try_from(settings.ssh).expect("valid settings");
        assert_eq!((config.port, config.auth.as_str()), (22, "password"));
        assert!(config.user.is_none() && config.pass.is_none());
        assert!(config.key.is_none() && config.config.is_none());
    }

    #[test]
    fn rex_accounts_and_the_shell_are_read() {
        let rex = |shell: &str| -> RexConfig {
            file(json!({ "server": { "rex": {
                "ownershipFile": "/srv/owners.json",
                "shell": shell,
                "userSockets": { "alice": "/run/a.sock", "bob": "/run/b.sock" },
            } } }))
            .server
            .rex
            .into()
        };
        let config = rex("/bin/zsh");
        assert_eq!(config.ownership_file, PathBuf::from("/srv/owners.json"));
        assert_eq!(config.user_sockets["bob"], PathBuf::from("/run/b.sock"));
        assert_eq!(config.shell.as_deref(), Some("/bin/zsh"));
        assert_eq!(rex(" ").shell, None, "the account's own shell");
    }

    #[test]
    fn only_rex_signs_in_through_a_proxy_by_default() {
        for (backend, mode) in [
            (Backend::Rex, AuthMode::Proxy),
            (Backend::Ssh, AuthMode::Disabled),
        ] {
            let config = auth_config(Auth::default(), backend).expect("valid options");
            assert_eq!(config.mode, mode);
        }
    }
}
