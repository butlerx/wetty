//! Reaching an SSH server: directly, through other servers, or through a program.

use std::io::ErrorKind;
use std::net::{Shutdown, TcpStream as StdTcpStream};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use russh::Disconnect;
use russh::client::{self, Handle};
use ssh2_config::AddressFamily;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::timeout;

use super::config::{self, CommandLine, Files, MatchExec, Proxy, Resolved};
use super::error::closed;
use super::exec::local_shell;
use super::host_keys::{HostKeyCheck, ServerHandler};
use super::notices::Notices;
use super::{BackendError, SshBackendError, WINDOW_SIZE};

pub(super) const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// How many servers a connection may pass through, its destination included.
const MAX_HOPS: usize = 8;
/// The longest line taken from a proxy command's error output, in bytes.
const MAX_PROXY_LINE: u64 = 1024;

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// The servers to sign in to on the way to `target`, which comes last. Each is
/// looked up in the files on its own, as `ssh -J` does by running itself.
pub(super) fn plan(
    files: &Files,
    target: Resolved,
    exec: MatchExec<'_>,
) -> Result<Vec<Resolved>, BackendError> {
    let mut hops = vec![target];
    while let Some(Proxy::Jump(jumps)) = hops.last().map(|hop| hop.proxy.clone()) {
        let Some((nearest, before)) = jumps.split_last() else {
            break;
        };
        if hops.len() >= MAX_HOPS {
            return Err(SshBackendError::TooManyJumps.into());
        }
        let mut hop = jump(files, nearest, exec)?;
        if !before.is_empty() {
            hop.proxy = Proxy::Jump(before.to_vec());
        }
        hops.push(hop);
    }
    hops.reverse();
    Ok(hops)
}

/// Settles one `[user@]host[:port]` or `ssh://` entry of `ProxyJump`.
fn jump(files: &Files, entry: &str, exec: MatchExec<'_>) -> Result<Resolved, BackendError> {
    let address = entry
        .strip_prefix("ssh://")
        .map_or(entry, |uri| uri.trim_end_matches('/'));
    let (user, address) = address
        .rsplit_once('@')
        .map_or((None, address), |(user, address)| (Some(user), address));
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => (host, Some(port)),
        _ => (address, None),
    };
    let port = port
        .map(str::parse)
        .transpose()
        .map_err(|_| SshBackendError::InvalidPort {
            value: entry.to_owned(),
        })?;
    let line = CommandLine {
        alias: &config::host(host)?,
        port,
        user,
        ..CommandLine::default()
    };
    files.settle(&line, exec)
}

// Dropping russh's Handle alone does not abort its background task. A cloned
// socket gives us an unconditional shutdown even if its message queue or a
// remote write is blocked. This guard also covers cancelled/timed-out setup.
pub(super) struct Transport(StdTcpStream);

impl Drop for Transport {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// What a connection runs over, kept for as long as it is open.
enum Carrier {
    Socket(#[allow(dead_code, reason = "held for its Drop")] Transport),
    /// Killed when dropped.
    Program(#[allow(dead_code, reason = "held for its Drop")] Box<Child>),
    Server(#[allow(dead_code, reason = "held for its Drop")] Box<Connected>),
}

/// An open connection to a server that has proved who it is.
pub(super) struct Connected {
    pub handle: Handle<ServerHandler>,
    _carrier: Carrier,
}

impl Connected {
    /// Tells the server goodbye, without waiting long for it to hear.
    pub(super) async fn disconnect(&self) {
        let _ = timeout(
            DISCONNECT_TIMEOUT,
            self.handle
                .disconnect(Disconnect::ByApplication, "terminal detached", ""),
        )
        .await;
    }
}

/// Connects to `hop`, through `via` when it is the server before it.
pub(super) async fn connect(
    hop: &Resolved,
    via: Option<Connected>,
    notices: &Notices,
) -> Result<Connected, BackendError> {
    let check = HostKeyCheck::from(hop);
    let preferred = check.preferred(hop.preferred.clone()).await?;
    let (stream, carrier): (Box<dyn Stream>, _) = match (via, &hop.proxy) {
        (Some(via), _) => {
            let channel = via
                .handle
                .channel_open_direct_tcpip(hop.host.as_str(), hop.port.into(), "127.0.0.1", 0)
                .await
                .map_err(|source| SshBackendError::Forward {
                    host: hop.host.clone(),
                    port: hop.port,
                    source,
                })?;
            (
                Box::new(channel.into_stream()),
                Carrier::Server(Box::new(via)),
            )
        }
        (None, Proxy::Command(command)) => {
            let (stream, child) = run_proxy(command, notices)?;
            (stream, Carrier::Program(Box::new(child)))
        }
        (None, _) => {
            let (stream, transport) = dial(hop).await?;
            (Box::new(stream), Carrier::Socket(transport))
        }
    };
    let mut config = client::Config::default();
    config.window_size = WINDOW_SIZE;
    config.keepalive_interval = Some(Duration::from_secs(30));
    config.keepalive_max = 3;
    config.nodelay = true;
    config.preferred = preferred;
    let handler = ServerHandler::new(check, notices.clone());
    let handle = client::connect_stream(Arc::new(config), stream, handler)
        .await
        .map_err(closed)?;
    Ok(Connected {
        handle,
        _carrier: carrier,
    })
}

async fn dial(hop: &Resolved) -> Result<(TcpStream, Transport), BackendError> {
    let failed = |source| SshBackendError::ConnectSocket {
        host: hop.host.clone(),
        port: hop.port,
        source,
    };
    let addresses: Vec<_> = tokio::net::lookup_host((hop.host.as_str(), hop.port))
        .await
        .map_err(|source| SshBackendError::Resolve {
            host: hop.host.clone(),
            source,
        })?
        .filter(|address| match hop.address_family {
            Some(AddressFamily::Inet) => address.is_ipv4(),
            Some(AddressFamily::Inet6) => address.is_ipv6(),
            _ => true,
        })
        .collect();
    let stream = TcpStream::connect(addresses.as_slice())
        .await
        .map_err(failed)?;
    stream.set_nodelay(true).map_err(failed)?;
    let stream = stream.into_std().map_err(failed)?;
    let transport = Transport(stream.try_clone().map_err(failed)?);
    Ok((TcpStream::from_std(stream).map_err(failed)?, transport))
}

/// Starts a `ProxyCommand`. What it writes to its error output is shown to the
/// visitor, as `ssh` does by sharing its terminal.
fn run_proxy(command: &str, notices: &Notices) -> Result<(Box<dyn Stream>, Child), BackendError> {
    let failed = |source| SshBackendError::ProxyCommand { source };
    let mut child = Command::new(local_shell())
        .arg("-c")
        .arg(format!("exec {command}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(failed)?;
    let closed = || failed(ErrorKind::BrokenPipe.into());
    let input = child.stdin.take().ok_or_else(closed)?;
    let output = child.stdout.take().ok_or_else(closed)?;
    let errors = child.stderr.take().ok_or_else(closed)?;
    let notices = notices.clone();
    tokio::spawn(async move {
        let mut errors = BufReader::new(errors);
        let mut line = Vec::new();
        while let Ok(1..) = (&mut errors)
            .take(MAX_PROXY_LINE)
            .read_until(b'\n', &mut line)
            .await
        {
            notices.add(&String::from_utf8_lossy(&line));
            line.clear();
        }
    });
    Ok((Box::new(tokio::io::join(output, input)), child))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{TestFile, config};
    use super::*;
    use crate::services::commands;

    fn hops(contents: &str) -> Result<Vec<String>, BackendError> {
        let file = TestFile::new(contents);
        let files = Files::load(file.0.to_str())?;
        let line = CommandLine {
            alias: "target",
            user: Some("alice"),
            ..CommandLine::default()
        };
        let target = files.settle(&line, MatchExec::Skip)?;
        Ok(plan(&files, target, MatchExec::Skip)?
            .into_iter()
            .map(|hop| format!("{}@{}:{}", hop.user, hop.host, hop.port))
            .collect())
    }

    #[test]
    fn jumps_are_taken_in_order_and_looked_up_in_the_files() {
        assert_eq!(
            hops(
                "Host target\n ProxyJump one,two@second:2200\n\
                 Host one\n HostName first.example.com\n User root\n Port 2222\n"
            )
            .expect("a route"),
            [
                "root@first.example.com:2222",
                "two@second:2200",
                "alice@target:22"
            ]
        );
        assert_eq!(
            hops(
                "Host target\n ProxyJump ssh://b@[::1]:2022\n\
                 Host ::1\n ProxyJump a@outer\n"
            )
            .expect("a nested route"),
            ["a@outer:22", "b@::1:2022", "alice@target:22"]
        );
    }

    #[test]
    fn only_the_destination_takes_the_servers_password() {
        let file = TestFile::new("Host ssh.example.com\n ProxyJump one,two\n");
        let mut config = config();
        config.ssh.config = Some(file.0.to_string_lossy().into_owned());
        let connection = commands::Connection::default();
        let (files, target) =
            config::resolve(&config, &connection, "alice", None, MatchExec::Skip).expect("target");
        let takes: Vec<_> = plan(&files, target, MatchExec::Skip)
            .expect("a route")
            .iter()
            .map(|hop| hop.takes_server_password)
            .collect();
        assert_eq!(takes, [false, false, true]);
    }

    #[test]
    fn a_disabled_jump_is_direct_and_a_circular_one_is_refused() {
        let direct = hops("Host target\n ProxyJump none\nHost *\n ProxyJump a@b\n");
        assert_eq!(direct.expect("direct"), ["alice@target:22"]);
        assert!(matches!(
            hops("Host *\n ProxyJump a@again\n"),
            Err(BackendError::Ssh(SshBackendError::TooManyJumps))
        ));
    }

    #[tokio::test]
    async fn dropping_the_transport_closes_the_socket_at_once() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("listener");
        let stream = TcpStream::connect(listener.local_addr().expect("address"))
            .await
            .expect("connection");
        let (mut peer, _) = listener.accept().await.expect("accepted connection");
        drop(Transport(stream.into_std().expect("standard socket")));
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), peer.read(&mut byte))
                .await
                .expect("socket closes promptly")
                .expect("EOF"),
            0
        );
    }
}
