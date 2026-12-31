//! The `wetty` command: flags, config file and environment, then serving
//! until a signal.
//!
//! The standalone program and the npm package's `wetty` both run this.

mod file;
mod flags;

use std::ffi::OsString;

use tokio::signal::unix::{Signal, SignalKind, signal};

use wetty_server::config::{ClientFiles, ConfigError};
use wetty_server::error::describe;
use wetty_server::settings::Settings;
use wetty_server::telemetry::{self, LogFormat};
use wetty_server::{Running, start};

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
    // First, so that a signal during startup isn't lost: the npm command
    // has turned off Node's own handling of them.
    let mut signals = Signals::listen().map_err(Error::Signals)?;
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
    let running = tokio::select! {
        biased;
        running = start(config) => running?,
        // It isn't listening yet, so there is nothing to finish.
        () = signals.next() => return Ok(()),
    };
    wait(running, signals).await
}

/// SIGINT and SIGTERM. One that arrives before anything asks is kept.
struct Signals {
    interrupt: Signal,
    terminate: Signal,
}

impl Signals {
    fn listen() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}

/// Waits for the server, then removes its socket file. The first signal lets
/// open connections finish; a second stops at once.
async fn wait(running: Running, mut signals: Signals) -> Result<(), Error> {
    let Running {
        trigger,
        task,
        socket,
        ..
    } = running;
    let on_signal = tokio::spawn({
        let socket = socket.clone();
        async move {
            signals.next().await;
            trigger.fire();
            signals.next().await;
            if let Some(socket) = socket {
                socket.remove();
            }
            std::process::exit(1);
        }
    });
    let result = task.await;
    on_signal.abort();
    if let Some(socket) = socket {
        socket.remove();
    }
    Ok(result??)
}
