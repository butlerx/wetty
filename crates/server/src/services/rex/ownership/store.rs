//! Reading the ownership file, and replacing it in one step.

#[cfg(unix)]
use std::fs::{self, File, OpenOptions};
#[cfg(unix)]
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::assignments::Assignments;
use super::error::StorageError;
#[cfg(unix)]
use super::error::failed;
#[cfg(unix)]
use super::permissions::{folder, private_directory, private_file};
#[cfg(unix)]
use crate::random::random_hex;

pub(super) const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;

#[cfg(unix)]
fn malformed(path: &Path) -> impl FnOnce(serde_json::Error) -> StorageError {
    move |source| StorageError::Malformed {
        path: path.to_owned(),
        source,
    }
}

#[cfg(unix)]
pub(super) fn read_store(path: &Path) -> Result<Option<Assignments>, StorageError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed("open", path)(error)),
    };
    private_file(&file, path)?;
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(failed("read", path))?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(StorageError::TooLarge {
            path: path.to_owned(),
        });
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(malformed(path))
}

#[cfg(unix)]
pub(super) fn atomic_save(path: &Path, next: &Assignments) -> Result<(), StorageError> {
    let parent = folder(path)?;
    private_directory(parent)?;
    // Do not replace a symlink, hard link, or a file that changed permissions.
    if fs::symlink_metadata(path).is_ok() {
        read_store(path)?;
    }
    let bytes = serde_json::to_vec(next).map_err(malformed(path))?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(StorageError::TooLarge {
            path: path.to_owned(),
        });
    }
    let random = random_hex::<16>().map_err(StorageError::Random)?;
    let temp = parent.join(format!(".rex-owners-{random}.tmp"));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temp)
            .map_err(failed("create", &temp))?;
        file.write_all(&bytes).map_err(failed("write", &temp))?;
        file.sync_all().map_err(failed("save", &temp))?;
        fs::rename(&temp, path).map_err(failed("replace", path))?;
        File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(failed("save", parent))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(not(unix))]
pub(super) fn atomic_save(_path: &Path, _next: &Assignments) -> Result<(), StorageError> {
    Err(StorageError::UnsupportedPlatform)
}
