//! Checks that only `WeTTY`'s account can reach the ownership files.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use super::error::{StorageError, failed};

/// The folder a file is in.
pub(super) fn folder(path: &Path) -> Result<&Path, StorageError> {
    path.parent().ok_or_else(|| StorageError::InvalidPath {
        path: path.to_owned(),
    })
}

pub(super) fn reject_symlinks(path: &Path) -> Result<(), StorageError> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta)
                if meta.is_dir()
                && !meta.file_type().is_symlink()
                && (meta.uid() == 0 || meta.uid() == users::get_effective_uid())
                // Sticky /tmp is safe: shell users cannot rename service-owned entries.
                && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => {
                return Err(StorageError::UnsafeFolder {
                    path: ancestor.to_owned(),
                });
            }
        }
    }
    // Also reject '..' and noncanonical aliases of existing directories.
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(StorageError::UnsafeFolder {
            path: path.to_owned(),
        });
    }
    Ok(())
}

pub(super) fn private_directory(path: &Path) -> Result<(), StorageError> {
    reject_symlinks(path)?;
    let meta = fs::symlink_metadata(path).map_err(failed("inspect", path))?;
    if !meta.is_dir() || meta.mode() & 0o777 != 0o700 || meta.uid() != users::get_effective_uid() {
        return Err(StorageError::FolderPermissions {
            path: path.to_owned(),
        });
    }
    Ok(())
}

pub(super) fn private_file(file: &File, path: &Path) -> Result<(), StorageError> {
    let meta = file.metadata().map_err(failed("inspect", path))?;
    let parent = folder(path)?;
    let dir = fs::metadata(parent).map_err(failed("inspect", parent))?;
    if !meta.is_file()
        || meta.mode() & 0o777 != 0o600
        || meta.nlink() != 1
        || meta.uid() != dir.uid()
    {
        return Err(StorageError::FilePermissions {
            path: path.to_owned(),
        });
    }
    Ok(())
}
