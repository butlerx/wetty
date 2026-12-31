//! The local files the settings name: finding them, and reading them safely.

use std::fs::{Metadata, OpenOptions};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{BackendError, SshBackendError};

pub(super) const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The path a setting names, with a leading `~` as `WeTTY`'s home directory.
pub(super) fn configured_path(value: &str) -> Result<PathBuf, BackendError> {
    if value.is_empty() {
        return Err(SshBackendError::EmptyPath.into());
    }
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| (value == "~").then_some(""))
    {
        // Falls back to the account database: a service may start without HOME.
        let home = std::env::home_dir().ok_or_else(|| SshBackendError::MissingHome {
            path: PathBuf::from(value),
        })?;
        return Ok(home.join(relative));
    }
    Ok(PathBuf::from(value))
}

/// Whether a file setting names nothing: `none` or `/dev/null`.
pub(super) fn discards(value: &str) -> Result<bool, BackendError> {
    let null = Path::new("/dev/null");
    let path = configured_path(value)?;
    Ok(value.eq_ignore_ascii_case("none")
        || path == null
        || path.canonicalize().is_ok_and(|path| path == null))
}

/// Read only regular, bounded files. The opened descriptor is checked too, so a
/// replaced path cannot make our own reads block on a FIFO.
pub(super) fn read_file(path: &Path, kind: &'static str) -> Result<String, SshBackendError> {
    read_with_metadata(path, kind).map(|(contents, _)| contents)
}

/// As [`read_file`], with the metadata of the very file that was read.
pub(super) fn read_with_metadata(
    path: &Path,
    kind: &'static str,
) -> Result<(String, Metadata), SshBackendError> {
    let metadata = path
        .metadata()
        .map_err(|source| SshBackendError::FileInspect {
            path: path.to_owned(),
            source,
        })?;
    if !metadata.is_file() {
        return Err(SshBackendError::NotRegularFile {
            kind,
            path: path.to_owned(),
        });
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(SshBackendError::FileTooLarge {
            kind,
            path: path.to_owned(),
            limit: MAX_FILE_BYTES,
        });
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    let file = options
        .open(path)
        .map_err(|source| SshBackendError::FileRead {
            path: path.to_owned(),
            source,
        })?;
    let metadata = file
        .metadata()
        .map_err(|source| SshBackendError::FileInspect {
            path: path.to_owned(),
            source,
        })?;
    if !metadata.is_file() {
        return Err(SshBackendError::NotRegularFile {
            kind,
            path: path.to_owned(),
        });
    }
    let mut contents = String::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut contents)
        .map_err(|source| SshBackendError::FileRead {
            path: path.to_owned(),
            source,
        })?;
    if contents.len() as u64 > MAX_FILE_BYTES {
        return Err(SshBackendError::FileTooLarge {
            kind,
            path: path.to_owned(),
            limit: MAX_FILE_BYTES,
        });
    }
    Ok((contents, metadata))
}

#[cfg(test)]
mod tests {
    use super::super::testing::TestFile;
    use super::*;

    #[test]
    fn none_and_dev_null_name_nothing() {
        for (value, nothing) in [("none", true), ("/dev/null", true), ("/etc/hosts", false)] {
            assert_eq!(discards(value).expect("a path"), nothing, "{value}");
        }
        assert!(matches!(
            discards(""),
            Err(BackendError::Ssh(SshBackendError::EmptyPath))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_dev_null_counts_as_dev_null() {
        let file = TestFile::new("");
        std::fs::remove_file(&file.0).expect("remove fixture");
        std::os::unix::fs::symlink("/dev/null", &file.0).expect("create alias");
        assert!(discards(&file.0.to_string_lossy()).expect("a path"));
    }
}
