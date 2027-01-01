//! The Node.js addon: `cli(args)`, which is the `wetty` command, and the
//! JavaScript API's `start(options)` with the `ServerHandle` it resolves to.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use napi::bindgen_prelude::*;
use napi_derive::napi;
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wetty_server::config::{ClientFiles, ConfigError};
use wetty_server::error::{Error as ServerError, describe};
use wetty_server::settings::{Server, Setting, Settings, Ssh, Ssl};
use wetty_server::shutdown::Trigger;
use wetty_server::telemetry::{self, LogFormat, LogLevel};

/// What `src/server.ts` passes to [`start`].
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartOptions {
    /// The JavaScript caller's arguments. A missing one comes from the
    /// environment; one that is there is used as it is, so an `SSHPASS` never
    /// joins settings that don't mention a password.
    ssh: Option<Ssh>,
    server: Option<Server>,
    command: Option<String>,
    force_ssh: Option<bool>,
    ssl: Option<Ssl>,
    /// The caller's `process.env`: a worker thread's may differ from the process's.
    env: HashMap<String, String>,
    /// A winston level name.
    log_level: String,
    /// The compiled client: `<package>/build`.
    build_dir: PathBuf,
    /// `NODE_ENV=development`: pretty logs and the dev client bundle.
    development: bool,
}

/// The serve task, taken by the first `wait()`.
type ServeTask = Arc<tokio::sync::Mutex<Option<JoinHandle<std::result::Result<(), ServerError>>>>>;

/// A running server.
#[napi]
pub struct ServerHandle {
    trigger: Mutex<Option<Trigger>>,
    task: ServeTask,
}

#[napi]
impl ServerHandle {
    /// Starts a graceful shutdown.
    #[napi]
    pub fn close(&self) {
        if let Some(trigger) = self
            .trigger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            trigger.fire();
        }
    }

    /// Resolves when the server has stopped; rejects if it failed.
    ///
    /// # Errors
    /// When the promise can't be created.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn wait<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let task = Arc::clone(&self.task);
        env.spawn_future(async move {
            let Some(task) = task.lock().await.take() else {
                return Ok(());
            };
            let result = task.await;
            // Spans still batched would be lost if Node exits next.
            let _ = tokio::task::spawn_blocking(telemetry::flush).await;
            match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(napi_error(&error)),
                Err(error) => Err(Error::from_reason(error.to_string())),
            }
        })
    }
}

/// The signals [`signal`] has passed on, and where [`cli`] takes them from.
/// There is one process, so there is one of these.
static SIGNALS: LazyLock<(mpsc::Sender<()>, Mutex<Option<wetty_cli::Signals>>)> =
    LazyLock::new(|| {
        let (sender, signals) = mpsc::channel(wetty_cli::SIGNALS);
        (sender, Mutex::new(Some(signals)))
    });

/// Passes on a SIGINT or SIGTERM, which Node.js handles: two handlers in one
/// process would each replace or repeat the other's. One from before `cli()`
/// counts too.
#[napi]
pub fn signal() {
    // Full when two are waiting, and a third adds nothing.
    let _ = SIGNALS.0.try_send(());
}

/// Runs the `wetty` command until it stops, and resolves to its exit code.
/// `args` leave out the program's name.
///
/// # Errors
/// When it has run before.
#[napi]
pub async fn cli(args: Vec<String>, version: String, build_dir: String) -> Result<u32> {
    let signals = SIGNALS
        .1
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| Error::from_reason("the command has run already"))?;
    let args = args.into_iter().map(Into::into).collect();
    let client = ClientFiles::Directory(PathBuf::from(build_dir));
    Ok(wetty_cli::run(args, version, client, signals).await.into())
}

/// Starts the server. Resolves once it is listening.
///
/// # Errors
/// When `options` has a value of the wrong type. The promise rejects when the
/// configuration is unusable or the server can't listen.
#[napi(ts_return_type = "Promise<ServerHandle>")]
pub fn start<'env>(
    env: &'env Env,
    options: Object<'env>,
) -> Result<PromiseRaw<'env, ServerHandle>> {
    let options: StartOptions = env.from_js_value(options)?;
    env.spawn_future(serve(options))
}

async fn serve(options: StartOptions) -> Result<ServerHandle> {
    let format = if options.development {
        LogFormat::Pretty
    } else {
        LogFormat::Json
    };
    telemetry::init(LogLevel::from_winston(&options.log_level), format);
    // With neither file, settings mean HTTP. A caller who passes `ssl` means HTTPS.
    let half = |ssl: &Ssl| {
        !matches!(
            ssl,
            Ssl {
                key: Setting::Set(_),
                cert: Setting::Set(_),
            }
        )
    };
    if options.ssl.as_ref().is_some_and(half) {
        return Err(napi_error(&ConfigError::HalfOfSsl));
    }
    let env = Settings::from_env(|name| options.env.get(name).cloned());
    let config = Settings {
        ssh: options.ssh.unwrap_or(env.ssh),
        server: options.server.unwrap_or(env.server),
        command: Setting::from(options.command).or(env.command),
        force_ssh: Setting::from(options.force_ssh).or(env.force_ssh),
        ssl: options.ssl.unwrap_or_default(),
        log_level: Setting::Unset,
    }
    .into_config(
        ClientFiles::Directory(options.build_dir),
        options.development,
    )
    .map_err(|error| napi_error(&error))?;
    let running = wetty_server::start(config)
        .await
        .map_err(|error| napi_error(&error))?;
    Ok(ServerHandle {
        trigger: Mutex::new(Some(running.trigger)),
        task: Arc::new(tokio::sync::Mutex::new(Some(running.task))),
    })
}

/// The error and its causes, as one message for JavaScript.
fn napi_error(error: &(dyn std::error::Error + 'static)) -> Error {
    Error::from_reason(describe(error))
}
