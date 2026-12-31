//! The `wetty` command: flags, config file and environment, then serving
//! until a signal.
//!
//! The standalone program and the npm package's `wetty` both run this.

mod file;
mod flags;

use std::ffi::OsString;
use std::path::PathBuf;

use tokio::signal::unix::{SignalKind, signal};

use wetty_server::config::{ClientFiles, ConfigError, Listen};
use wetty_server::error::describe;
use wetty_server::settings::Settings;
use wetty_server::telemetry::{self, LogFormat};
use wetty_server::{Running, remove_socket, start};

use file::FileError;
use flags::Flags;

/// Why the command stopped.
#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Server(#[from] wetty_server::error::Error),
    #[error("couldn't listen for signals")]
    Signals(#[source] std::io::Error),
    #[error("the server crashed")]
    Crashed(#[from] tokio::task::JoinError),
}

/// Runs `wetty` with `args`, which leave out the program's name. Returns the
/// exit code, having printed any error.
pub async fn run(args: Vec<OsString>, version: String, client: ClientFiles) -> u8 {
    let flags = match Flags::from_args(args, version) {
        Ok(flags) => flags,
        // --help and --version come this way too, with code 0.
        Err(message) => {
            let _ = message.print();
            return u8::try_from(message.exit_code()).unwrap_or(1);
        }
    };
    let result = serve(flags, client).await;
    // Spans still batched would be lost. The exporter blocks.
    let _ = tokio::task::spawn_blocking(telemetry::flush).await;
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("wetty: {}", describe(&error));
            1
        }
    }
}

/// Whether `NODE_ENV` asks for pretty logs and the dev client bundle.
fn development() -> bool {
    std::env::var("NODE_ENV").is_ok_and(|env| env == "development")
}

async fn serve(mut flags: Flags, client: ClientFiles) -> Result<(), Error> {
    let unknown = std::mem::take(&mut flags.unknown);
    let file = flags
        .conf
        .as_deref()
        .map(file::read)
        .transpose()?
        .unwrap_or_default();
    let settings = Settings::from(flags)
        .or(file)
        .or(Settings::from_process_env());
    let development = development();
    let format = if development {
        LogFormat::Pretty
    } else {
        LogFormat::Json
    };
    telemetry::init(settings.log_level(development), format);
    for argument in unknown {
        tracing::warn!(
            argument = argument.text,
            did_you_mean = argument.suggestion,
            "ignoring an argument wetty doesn't have"
        );
    }

    let config = settings.into_config(client, development)?;
    let socket = match &config.server.listen {
        Listen::Unix(path) => Some(path.clone()),
        Listen::Tcp { .. } => None,
    };
    let running = start(config).await?;
    let result = wait(running, socket.clone()).await;
    if let Some(path) = socket {
        remove_socket(&path);
    }
    result
}

/// Waits for the server. The first SIGINT or SIGTERM lets open connections
/// finish; a second stops at once.
async fn wait(running: Running, socket: Option<PathBuf>) -> Result<(), Error> {
    let Running { trigger, task, .. } = running;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(Error::Signals)?;
    let mut terminate = signal(SignalKind::terminate()).map_err(Error::Signals)?;
    let signals = tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        trigger.fire();
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        if let Some(path) = socket {
            remove_socket(&path);
        }
        std::process::exit(1);
    });
    let result = task.await;
    signals.abort();
    Ok(result??)
}
