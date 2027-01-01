//! `wetty`: the server and its browser client as one program.

mod client;

use std::process::ExitCode;

use wetty_server::config::ClientFiles;

#[tokio::main]
async fn main() -> ExitCode {
    // First, so that no signal is missed.
    let signals = match wetty_cli::signals() {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("wetty: couldn't listen for signals: {error}");
            return ExitCode::FAILURE;
        }
    };
    let args = std::env::args_os().skip(1).collect();
    let version = env!("WETTY_VERSION").to_owned();
    wetty_cli::run(args, version, ClientFiles::Embedded(client::find), signals)
        .await
        .into()
}
