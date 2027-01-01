//! The `wetty` command: flags, config file and environment, then serving
//! until a signal.
//!
//! The standalone program and the npm package's `wetty` both run this.

mod file;
mod flags;

use std::ffi::OsString;
use std::sync::{Arc, OnceLock};

use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use wetty_server::config::{ClientFiles, ConfigError};
use wetty_server::error::describe;
use wetty_server::settings::Settings;
use wetty_server::shutdown::{Shutdown, Trigger};
use wetty_server::telemetry::{self, LogFormat};
use wetty_server::{Running, SocketFile, start};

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
    #[error("the server crashed")]
    Crashed(#[from] tokio::task::JoinError),
}

/// A message for each request to stop. The first lets open connections finish;
/// a second stops at once.
pub type Signals = mpsc::Receiver<()>;

/// How many [`Signals`] are worth keeping: the ones that do something.
pub const SIGNALS: usize = 2;

/// This process's SIGINT and SIGTERM, for a program that leaves them to us.
///
/// # Errors
/// When the handlers can't be installed.
pub fn signals() -> std::io::Result<Signals> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let (sender, signals) = mpsc::channel(SIGNALS);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
            if sender.send(()).await.is_err() {
                break;
            }
        }
    });
    Ok(signals)
}

/// The socket file to remove, once there is one.
type Socket = Arc<OnceLock<SocketFile>>;

/// Runs `wetty` with `args`, which leave out the program's name. Returns the
/// exit code, having printed any error.
pub async fn run(
    args: Vec<OsString>,
    version: String,
    client: ClientFiles,
    signals: Signals,
) -> u8 {
    let flags = match Flags::from_args(args, version) {
        Ok(flags) => flags,
        // --help and --version come this way too, with code 0.
        Err(message) => {
            let _ = message.print();
            return u8::try_from(message.exit_code()).unwrap_or(1);
        }
    };
    let (trigger, stop) = Shutdown::new();
    let socket = Socket::default();
    let obeying = tokio::spawn(obey(signals, trigger, Arc::clone(&socket)));
    let result = serve(flags, client, stop, &socket).await;
    if let Some(socket) = socket.get() {
        socket.remove();
    }
    // Spans still batched would be lost. The exporter blocks.
    let _ = tokio::task::spawn_blocking(telemetry::flush).await;
    // Only now, so that a second signal also cuts a slow export short.
    obeying.abort();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("wetty: {}", describe(&error));
            1
        }
    }
}

/// Fires `trigger` on the first signal, and ends the process on the second.
async fn obey(mut signals: Signals, trigger: Trigger, socket: Socket) {
    next(&mut signals).await;
    trigger.fire();
    next(&mut signals).await;
    if let Some(socket) = socket.get() {
        socket.remove();
    }
    std::process::exit(1);
}

/// Waits for a signal; for good, if none can come any more.
async fn next(signals: &mut Signals) {
    if signals.recv().await.is_none() {
        std::future::pending::<()>().await;
    }
}

/// Whether `NODE_ENV` asks for pretty logs and the dev client bundle.
fn development() -> bool {
    std::env::var("NODE_ENV").is_ok_and(|env| env == "development")
}

/// Serves until `stop`, which also ends a startup that hasn't finished.
async fn serve(
    mut flags: Flags,
    client: ClientFiles,
    stop: Shutdown,
    socket: &Socket,
) -> Result<(), Error> {
    let unknown = std::mem::take(&mut flags.unknown);
    let file = match flags.conf.take() {
        Some(path) => tokio::select! {
            biased;
            () = stop.clone().wait() => return Ok(()),
            file = file::load(path) => file?,
        },
        None => Settings::default(),
    };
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
    let Running {
        trigger,
        mut task,
        socket: bound,
        ..
    } = tokio::select! {
        biased;
        running = start(config) => running?,
        () = stop.clone().wait() => return Ok(()),
    };
    if let Some(bound) = bound {
        let _ = socket.set(bound);
    }
    let result = tokio::select! {
        result = &mut task => result,
        () = stop.wait() => {
            trigger.fire();
            task.await
        }
    };
    Ok(result??)
}
