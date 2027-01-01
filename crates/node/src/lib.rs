//! The Node.js addon: `Command`, which is the `wetty` command, and the
//! JavaScript API's `start(options)` with the `ServerHandle` it resolves to.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use napi::bindgen_prelude::*;
use napi_derive::napi;
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wetty_server::config::ClientFiles;
use wetty_server::error::{Error as ServerError, describe};
use wetty_server::settings::{Server, Settings, Ssh, Ssl};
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

/// The `wetty` command. Node.js handles the process's signals, and passes them
/// on through [`Command::signal`]: two handlers in one process would each
/// replace or repeat the other's.
#[napi]
pub struct Command {
    signals: mpsc::Sender<()>,
    /// Taken by the first `run()`.
    input: Mutex<Option<CommandInput>>,
}

struct CommandInput {
    args: Vec<String>,
    version: String,
    build_dir: PathBuf,
    signals: wetty_cli::Signals,
}

#[napi]
impl Command {
    /// `args` leave out the program's name.
    #[napi(constructor)]
    #[must_use]
    pub fn new(args: Vec<String>, version: String, build_dir: String) -> Self {
        let (sender, signals) = mpsc::channel(wetty_cli::SIGNALS);
        Self {
            signals: sender,
            input: Mutex::new(Some(CommandInput {
                args,
                version,
                build_dir: build_dir.into(),
                signals,
            })),
        }
    }

    /// Passes on a SIGINT or SIGTERM. One from before `run()` counts too.
    #[napi]
    pub fn signal(&self) {
        // Full when two are waiting, and a third adds nothing.
        let _ = self.signals.try_send(());
    }

    /// Runs the command until it stops, and resolves to its exit code.
    ///
    /// # Errors
    /// When it has run before.
    #[napi]
    pub async fn run(&self) -> Result<u32> {
        let input = self
            .input
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(input) = input else {
            return Err(Error::from_reason("the command has run already"));
        };
        let args = input.args.into_iter().map(Into::into).collect();
        let client = ClientFiles::Directory(input.build_dir);
        Ok(wetty_cli::run(args, input.version, client, input.signals)
            .await
            .into())
    }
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
    let env = Settings::from_process_env();
    let config = Settings {
        ssh: options.ssh.unwrap_or(env.ssh),
        server: options.server.unwrap_or(env.server),
        command: options.command.or(env.command),
        force_ssh: options.force_ssh.or(env.force_ssh),
        ssl: options.ssl.unwrap_or_default(),
        log_level: None,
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
