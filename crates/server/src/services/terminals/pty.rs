//! Launch a program with a controlling terminal. On Unix the child must receive
//! the exact environment and argv[0], including when PATH or SHELL is absent.

use std::io::{Read, Write};

use portable_pty::{Child, PtySize};

use super::SpawnError;
use super::command::LocalCommand;

pub(super) struct Process {
    pub master: Master,
    pub child: Box<dyn Child + Send + Sync>,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

#[cfg(unix)]
pub(super) use unix::{Master, spawn};

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    use nix::pty::{Winsize, openpty};

    use super::{LocalCommand, Process, PtySize, SpawnError};

    pub(crate) struct Master(File);

    fn winsize(size: PtySize) -> Winsize {
        Winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        }
    }

    impl Master {
        #[expect(unsafe_code, reason = "TIOCSWINSZ takes a pointer to a winsize")]
        pub(crate) fn resize(&self, size: PtySize) -> io::Result<()> {
            // SAFETY: the master descriptor and winsize are valid throughout the call.
            if unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ as _, &winsize(size)) }
                == -1
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    fn open(size: PtySize) -> anyhow::Result<(Master, File, File, File)> {
        let pair = openpty(Some(&winsize(size)), None)?;
        for fd in [&pair.master, &pair.slave] {
            fcntl(fd.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        }
        let master = File::from(pair.master);
        let reader = master.try_clone()?;
        let writer = master.try_clone()?;
        Ok((Master(master), File::from(pair.slave), reader, writer))
    }

    #[expect(
        unsafe_code,
        reason = "the child must acquire its controlling terminal before exec"
    )]
    #[allow(clippy::cast_lossless, reason = "ioctl request types vary by target")]
    fn launch(local: LocalCommand, slave: File) -> io::Result<std::process::Child> {
        // Leave lookup to execvp in the child, after chdir and env_clear. It
        // handles slash-containing names, permissions and libc's default PATH
        // without changing argv[0] or adding variables back to the environment.
        let mut command = Command::new(local.program);
        command.args(local.args).env_clear().envs(local.env);
        if let Some(dir) = local.cwd {
            command.current_dir(dir);
        }
        command
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        // SAFETY: after fork only call async-signal-safe operations. Stdin is
        // the slave by this point. Do not allocate, lock or log in this hook.
        unsafe {
            command.pre_exec(|| {
                // A server or Node host may have blocked or ignored signals
                // that an interactive program expects to receive.
                for signal in [
                    libc::SIGCHLD,
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGALRM,
                ] {
                    if libc::signal(signal, libc::SIG_DFL) == libc::SIG_ERR {
                        return Err(io::Error::last_os_error());
                    }
                }
                let mut mask = std::mem::MaybeUninit::uninit();
                if libc::sigemptyset(mask.as_mut_ptr()) == -1
                    || libc::sigprocmask(libc::SIG_SETMASK, mask.as_ptr(), std::ptr::null_mut())
                        == -1
                {
                    return Err(io::Error::last_os_error());
                }
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                // Keep Rust's exec-error pipe usable until exec succeeds.
                close_fds::set_fds_cloexec(3, &[]);
                Ok(())
            });
        }
        command.spawn()
    }

    pub(crate) fn spawn(local: LocalCommand, size: PtySize) -> Result<Process, SpawnError> {
        let (master, slave, reader, writer) = open(size).map_err(SpawnError::OpenPty)?;
        let child = launch(local, slave).map_err(|error| SpawnError::Command(error.into()))?;
        Ok(Process {
            master,
            child: Box::new(child),
            reader: Box::new(reader),
            writer: Box::new(writer),
        })
    }
}

#[cfg(not(unix))]
pub(super) type Master = Box<dyn portable_pty::MasterPty + Send>;

#[cfg(not(unix))]
pub(super) fn spawn(local: LocalCommand, size: PtySize) -> Result<Process, SpawnError> {
    let mut command = portable_pty::CommandBuilder::new(local.program);
    command.args(local.args);
    command.env_clear();
    for (name, value) in local.env {
        command.env(name, value);
    }
    if let Some(dir) = local.cwd.or_else(|| std::env::current_dir().ok()) {
        command.cwd(dir);
    }
    let pair = portable_pty::native_pty_system()
        .openpty(size)
        .map_err(SpawnError::OpenPty)?;
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(SpawnError::OpenPty)?;
    let writer = pair.master.take_writer().map_err(SpawnError::OpenPty)?;
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(SpawnError::Command)?;
    Ok(Process {
        master: pair.master,
        child,
        reader,
        writer,
    })
}
