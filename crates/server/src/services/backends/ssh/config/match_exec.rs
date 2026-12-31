//! Running the operator's `Match exec` commands, for no longer than somebody waits.

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::services::backends::BackendError;
use crate::services::backends::ssh::SshBackendError;
use crate::services::backends::ssh::exec::local_shell;

/// How long the commands for one connection may take together.
const LIMIT: Duration = Duration::from_secs(30);
/// How often a running command is looked at.
const POLL: Duration = Duration::from_millis(10);

/// Whether resolving may run `Match exec` commands.
#[derive(Clone, Copy)]
pub(in crate::services::backends::ssh) enum MatchExec<'a> {
    Run(&'a Allowance),
    Skip,
}

/// How long commands may still run. Clones share it.
#[derive(Clone)]
pub(in crate::services::backends::ssh) struct Allowance {
    deadline: Instant,
    withdrawn: Arc<AtomicBool>,
}

/// Withdraws the allowance when what waits for the commands is dropped.
struct Waiting(Allowance);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.withdrawn.store(true, Ordering::Release);
    }
}

/// Resolves on a thread that may block. Dropping the future also stops the
/// commands, which the thread would otherwise wait for.
pub(in crate::services::backends::ssh) async fn blocking<T: Send + 'static>(
    work: impl FnOnce(&Allowance) -> Result<T, BackendError> + Send + 'static,
) -> Result<T, BackendError> {
    let allowance = Allowance::new(LIMIT);
    let _waiting = Waiting(allowance.clone());
    tokio::task::spawn_blocking(move || work(&allowance))
        .await
        .map_err(SshBackendError::Join)?
}

impl Allowance {
    pub(super) fn new(limit: Duration) -> Self {
        Self {
            deadline: Instant::now() + limit,
            withdrawn: Arc::default(),
        }
    }

    fn check(&self) -> Result<(), SshBackendError> {
        if self.withdrawn.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            Err(SshBackendError::MatchExecTimeout)
        } else {
            Ok(())
        }
    }

    /// Whether `command` succeeds. One that can't be run doesn't, as with `ssh`.
    ///
    /// # Errors
    /// [`SshBackendError::MatchExecTimeout`] when it had to be stopped: which
    /// settings apply is then unknown.
    pub(super) fn run(&self, command: &str) -> Result<bool, SshBackendError> {
        self.check()?;
        let mut shell = Command::new(local_shell());
        shell
            .args(["-c", command])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // So that what the shell starts can be stopped with it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut shell, 0);
        let mut child = match shell.spawn() {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(%error, "couldn't run a Match exec command");
                return Ok(false);
            }
        };
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status.success()),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "couldn't wait for a Match exec command");
                    stop(&mut child);
                    return Ok(false);
                }
            }
            if let Err(error) = self.check() {
                tracing::warn!("stopped a Match exec command that was still running");
                stop(&mut child);
                return Err(error);
            }
            std::thread::sleep(POLL);
        }
    }
}

/// Kills the command with everything it started, and reaps it.
fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(group) = i32::try_from(child.id()) {
        kill_group(group);
    }
    let ended = child.kill().and_then(|()| child.wait());
    if let Err(error) = ended {
        tracing::warn!(%error, "couldn't stop a Match exec command");
    }
}

#[cfg(unix)]
#[expect(unsafe_code, reason = "kill(2) has no safe wrapper here")]
fn kill_group(group: i32) {
    // SAFETY: sends SIGKILL to the group of a child that isn't reaped yet, so
    // its number can't belong to anything else.
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testing::Fixture;
    use super::*;

    /// A command that records a process it starts, and then waits for it.
    fn hanging(fixture: &Fixture) -> (String, std::path::PathBuf) {
        let file = fixture.0.join("pid");
        let command = format!("sleep 60 & echo $! > {}; wait", file.display());
        (command, file)
    }

    /// One that ended may wait to be reaped by whoever inherited it.
    fn alive(pid: i32) -> bool {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .expect("ps");
        let state = String::from_utf8_lossy(&output.stdout);
        !state.trim().is_empty() && !state.trim().starts_with('Z')
    }

    fn recorded(file: &std::path::Path) -> Option<i32> {
        std::fs::read_to_string(file).ok()?.trim().parse().ok()
    }

    /// Waits for `ready`, up to 10 seconds.
    fn eventually<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = ready() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn a_command_matches_when_it_succeeds() {
        let allowance = Allowance::new(LIMIT);
        assert!(allowance.run("true").expect("runs"));
        assert!(!allowance.run("false").expect("runs"));
    }

    #[test]
    fn a_command_past_the_limit_is_stopped_with_what_it_started() {
        let fixture = Fixture::new();
        let (command, file) = hanging(&fixture);
        let allowance = Allowance::new(Duration::from_secs(1));
        assert!(matches!(
            allowance.run(&command),
            Err(SshBackendError::MatchExecTimeout)
        ));
        let pid = recorded(&file).expect("started");
        eventually(|| (!alive(pid)).then_some(()));
        // Nor does another one start.
        assert!(allowance.run("true").is_err());
    }

    #[tokio::test]
    async fn a_command_stops_when_nobody_waits_for_it() {
        let fixture = Fixture::new();
        let (command, file) = hanging(&fixture);
        let work = tokio::spawn(blocking(move |allowance| Ok(allowance.run(&command)?)));
        let pid = tokio::task::spawn_blocking(move || eventually(|| recorded(&file)))
            .await
            .expect("started");
        work.abort();
        tokio::task::spawn_blocking(move || eventually(|| (!alive(pid)).then_some(())))
            .await
            .expect("stopped");
    }
}
