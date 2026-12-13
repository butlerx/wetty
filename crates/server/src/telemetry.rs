//! Logging: `tracing` to stdout, JSON in production.

use tracing_subscriber::EnvFilter;

/// The CLI's log level, from winston's names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// Maps a winston level: `http` is `info`, `verbose` is `debug`, `silly` is `trace`.
    #[must_use]
    pub fn from_winston(level: &str) -> Self {
        match level {
            "error" => Self::Error,
            "warn" => Self::Warn,
            "verbose" | "debug" => Self::Debug,
            "silly" => Self::Trace,
            _ => Self::Info,
        }
    }

    const fn directive(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// How log lines look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

/// Starts logging, once per process; later calls change nothing. `RUST_LOG`
/// overrides `level`.
pub fn init(level: LogLevel, format: LogFormat) {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level.directive()));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let _ = match format {
        LogFormat::Json => builder.json().flatten_event(true).try_init(),
        LogFormat::Pretty => builder.try_init(),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winston_levels_map_to_tracing_levels() {
        assert_eq!(LogLevel::from_winston("http"), LogLevel::Info);
        assert_eq!(LogLevel::from_winston("verbose"), LogLevel::Debug);
        assert_eq!(LogLevel::from_winston("silly"), LogLevel::Trace);
        assert_eq!(LogLevel::from_winston("nonsense"), LogLevel::Info);
    }
}
