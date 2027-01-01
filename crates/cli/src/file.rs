//! The JSON5 config file.

use std::path::{Path, PathBuf};

use tokio::sync::oneshot;
use wetty_server::settings::Settings;

/// A config file that can't be used.
#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("couldn't read the config file {path:?}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the config file {path:?} isn't valid")]
    Parse {
        path: PathBuf,
        #[source]
        source: json5::Error,
    },
}

/// Reads the settings in the file at `path`. It may be a pipe that nobody
/// writes to, so this can be dropped at any time: the thread it leaves behind
/// doesn't keep the process from ending, as one of tokio's would.
pub async fn load(path: PathBuf) -> Result<Settings, FileError> {
    let (sender, settings) = oneshot::channel();
    std::thread::spawn(move || {
        // Fails when nobody is waiting any more.
        let _ = sender.send(read(&path));
    });
    settings.await.expect("the thread sends what it read")
}

fn read(path: &Path) -> Result<Settings, FileError> {
    let text = std::fs::read_to_string(path).map_err(|source| FileError::Read {
        path: path.to_owned(),
        source,
    })?;
    json5::from_str(&text).map_err(|source| FileError::Parse {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use wetty_server::settings::Setting;

    use super::*;

    #[test]
    fn the_sample_config_is_read() {
        let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../../conf/config.json5");
        let settings = read(Path::new(sample)).expect("valid config");
        assert_eq!(settings.ssh.port, Setting::Set(22.0));
        assert_eq!(settings.server.port, Setting::Set(3000.0));
        assert_eq!(settings.server.ping_timeout, Setting::Set(7000.0));
        assert_eq!(settings.force_ssh, Setting::Set(false));
        assert_eq!(
            settings.server.allowed_origins.value().expect("origins"),
            ["http://localhost:3000"]
        );
    }

    #[test]
    fn an_unusable_file_is_named_in_the_error() {
        let missing = Path::new("/nonexistent/wetty.json5");
        let not_json5 = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let error = read(missing).expect_err("no such file");
        assert!(matches!(&error, FileError::Read { path, .. } if path == missing));
        let error = read(not_json5).expect_err("not JSON5");
        assert!(matches!(&error, FileError::Parse { path, .. } if path == not_json5));
    }
}
