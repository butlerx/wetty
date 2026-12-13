//! Ending a terminal's process: `SIGHUP`, then `SIGKILL` after a grace period.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use portable_pty::ChildKiller;

/// How long a process has to exit after `SIGHUP`.
const GRACE: Duration = Duration::from_millis(250);

/// Sends `SIGHUP` now, and `SIGKILL` after [`GRACE`] if the process hasn't exited.
pub fn terminate(
    pid: Option<u32>,
    killer: &mut (dyn ChildKiller + Send + Sync),
    exited: Arc<AtomicBool>,
) {
    if let Err(error) = killer.kill() {
        tracing::debug!(pid, %error, "SIGHUP failed");
    }
    #[cfg(unix)]
    if let Some(pid) = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .filter(|pid| *pid > 0)
    {
        let escalate = move || {
            std::thread::sleep(GRACE);
            // `exited` is set once the process is reaped, before its PID can be reused.
            if !exited.load(Ordering::Acquire) && alive(pid) {
                force_kill(pid);
            }
        };
        if let Err(error) = std::thread::Builder::new()
            .name("wetty-pty-kill".into())
            .spawn(escalate)
        {
            tracing::warn!(pid, %error, "couldn't schedule SIGKILL");
        }
    }
    #[cfg(not(unix))]
    let _ = (pid, exited);
}

/// Whether a process with `pid` exists.
#[cfg(unix)]
#[expect(unsafe_code, reason = "kill(2) has no safe wrapper here")]
pub fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 checks for the process without sending anything.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(unix)]
#[expect(unsafe_code, reason = "kill(2) has no safe wrapper here")]
fn force_kill(pid: i32) {
    // SAFETY: sends SIGKILL to a process this server started.
    if unsafe { libc::kill(pid, libc::SIGKILL) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            tracing::warn!(pid, %error, "couldn't SIGKILL the terminal's process");
        }
    }
}
