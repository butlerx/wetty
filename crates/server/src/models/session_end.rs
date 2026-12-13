//! [`SessionEnd`]: every way a terminal session can end.

/// Why a session ended. Reported once, when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// The browser went away.
    SocketDisconnect,
    /// The terminal's process exited.
    PtyExit,
    /// The interactive login prompt was abandoned or refused.
    LoginRejected,
    /// The terminal couldn't be started.
    SpawnFailure,
}

impl SessionEnd {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SocketDisconnect => "socket-disconnect",
            Self::PtyExit => "pty-exit",
            Self::LoginRejected => "login-rejected",
            Self::SpawnFailure => "spawn-failure",
        }
    }
}
