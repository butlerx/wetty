//! `wetty`: the server and its browser client as one program.

mod client;

use std::process::ExitCode;

use wetty_server::cli;
use wetty_server::config::ClientFiles;

#[tokio::main]
async fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect();
    let version = env!("WETTY_VERSION").to_owned();
    cli::run(args, version, ClientFiles::Embedded(client::find))
        .await
        .into()
}
