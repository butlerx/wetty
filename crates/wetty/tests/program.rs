//! Runs the built program.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

/// `wetty` with none of the caller's `WeTTY` settings.
fn wetty(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wetty"));
    command
        .env_clear()
        .env("HOME", std::env::temp_dir())
        .args(args);
    command
}

fn run(args: &[&str]) -> Output {
    wetty(args).output().expect("wetty runs")
}

#[test]
fn it_reports_the_npm_packages_version() {
    let output = run(&["--version"]);
    let package = include_str!("../../../package.json");
    let version = String::from_utf8(output.stdout).expect("utf-8");
    let version = version.trim().strip_prefix("wetty ").expect("named");
    assert!(package.contains(&format!("\"version\": \"{version}\"")));
}

#[test]
fn unusable_settings_stop_it_with_the_reason() {
    for (args, reason) in [
        (
            &["--host", "127.0.0.1", "--port", "0"][..],
            "Configure at least one allowed origin",
        ),
        (
            &["--allowed-origin", "https://terminal.example/path"],
            "Invalid allowed origin",
        ),
        (&["--auth-header="], "is not a header name"),
        (&["--ssl-key", "key.pem"], "both a key and a certificate"),
        (
            &["--conf", "/nonexistent.json5"],
            "couldn't read the config file",
        ),
    ] {
        let output = run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(stderr.contains(reason), "{args:?}: {stderr}");
    }
}

/// Kills the server when a test fails.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn signal(server: &Server, signal: libc::c_int) {
    let pid = server.0.id().try_into().expect("a pid");
    #[expect(unsafe_code, reason = "kill(2) has no safe wrapper in std")]
    // SAFETY: kill takes no pointers, and the child hasn't been waited for.
    let sent = unsafe { libc::kill(pid, signal) };
    assert_eq!(sent, 0);
}

#[test]
fn it_serves_the_page_until_sigterm_and_removes_its_socket() {
    let socket: PathBuf =
        std::env::temp_dir().join(format!("wetty-cli-{}.sock", std::process::id()));
    let mut server = Server(
        wetty(&[
            "--socket",
            socket.to_str().expect("utf-8"),
            "--allowed-origin",
            "http://localhost:3000",
            "--title",
            "One program",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("wetty starts"),
    );
    let mut log = BufReader::new(server.0.stdout.take().expect("piped")).lines();
    assert!(
        log.any(|line| line.expect("utf-8 log").contains("server started")),
        "it stopped before starting"
    );

    let mut connection = UnixStream::connect(&socket).expect("listening");
    connection
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost:3000\r\nConnection: close\r\n\r\n")
        .expect("sent");
    let mut page = String::new();
    connection.read_to_string(&mut page).expect("answered");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("<title>One program</title>"), "{page}");

    signal(&server, libc::SIGTERM);
    assert!(server.0.wait().expect("exits").success());
    assert!(!socket.exists(), "the socket file is left behind");
}

#[test]
fn a_signal_during_startup_stops_it() {
    let conf = std::env::temp_dir().join(format!("wetty-cli-{}.conf", std::process::id()));
    let made = Command::new("mkfifo").arg(&conf).status().expect("mkfifo");
    assert!(made.success());
    let mut server = Server(
        wetty(&["--host", "127.0.0.1", "--port", "0"])
            .args(["--allowed-origin", "http://localhost:3000", "--conf"])
            .arg(&conf)
            .stdout(Stdio::null())
            .spawn()
            .expect("wetty starts"),
    );
    // Opens once wetty is reading its config file, which never ends.
    let _writer = std::fs::File::create(&conf).expect("opened");
    signal(&server, libc::SIGTERM);
    let status = server.0.wait().expect("exits");
    std::fs::remove_file(&conf).expect("removed");
    assert!(status.success(), "{status}");
}

#[test]
fn a_second_signal_cuts_a_slow_trace_export_short() {
    // Accepts the export, and never answers it.
    let collector = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let endpoint = format!("http://{}", collector.local_addr().expect("address"));
    let socket: PathBuf =
        std::env::temp_dir().join(format!("wetty-cli-{}.otel", std::process::id()));
    let mut server = Server(
        wetty(&["--allowed-origin", "http://localhost:3000", "--socket"])
            .arg(&socket)
            .env("OTEL_EXPORTER_OTLP_ENDPOINT", endpoint)
            // Only the flush at the end exports.
            .env("OTEL_BSP_SCHEDULE_DELAY", "600000")
            .env("OTEL_EXPORTER_OTLP_TIMEOUT", "60000")
            .stdout(Stdio::piped())
            .spawn()
            .expect("wetty starts"),
    );
    let mut log = BufReader::new(server.0.stdout.take().expect("piped")).lines();
    assert!(log.any(|line| line.expect("utf-8 log").contains("server started")));
    let mut connection = UnixStream::connect(&socket).expect("listening");
    connection
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost:3000\r\nConnection: close\r\n\r\n")
        .expect("sent");
    connection
        .read_to_string(&mut String::new())
        .expect("answered");

    signal(&server, libc::SIGTERM);
    let _export = collector.accept().expect("the flush has started");
    signal(&server, libc::SIGTERM);
    let status = server.0.wait().expect("exits");
    assert_eq!(status.code(), Some(1), "{status}");
    assert!(!socket.exists(), "the socket file is left behind");
}
