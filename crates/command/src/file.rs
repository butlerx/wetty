//! The JSON5 config file.

use std::path::{Path, PathBuf};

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

/// Reads the settings in the file at `path`.
pub fn read(path: &Path) -> Result<Settings, FileError> {
    let text = std::fs::read_to_string(path).map_err(|source| FileError::Read {
        path: path.to_owned(),
        source,
    })?;
    json5::from_str(&text).map_err(|source| FileError::Parse {
        path: path.to_owned(),
        source,
    })
}
