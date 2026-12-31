//! The wildcards in an `Include`, expanded within limits.

use std::fs::DirEntry;
use std::path::{Component, Path, PathBuf};

use glob::Pattern;

use super::include::MAX_INCLUDE_DEPTH;
use super::{BackendError, SshBackendError};

const MAX_GLOB_ENTRIES: usize = 4096;

// Walks the pattern as the parser's glob does, for a bounded preflight. The parser still
// owns Include ordering/scoping. The trusted operator must not change the
// include tree between preflight and the parser's reads.
pub(super) fn expand_glob(pattern: &Path) -> Result<Vec<PathBuf>, BackendError> {
    let mut candidates = vec![PathBuf::new()];
    let mut entries = 0;
    for component in pattern.components() {
        let Component::Normal(name) = component else {
            for candidate in &mut candidates {
                candidate.push(component.as_os_str());
            }
            continue;
        };
        let name = name.to_string_lossy();
        let mut next = Vec::new();
        if name == "**" {
            for directory in candidates {
                recursive_directories(&directory, &mut next, &mut entries, 0)?;
            }
            next.sort();
        } else if name.contains(['*', '?', '[']) {
            let matcher = Pattern::new(&name).map_err(|error| SshBackendError::ConfigParse {
                path: pattern.to_owned(),
                source: Box::new(error.into()),
            })?;
            for directory in candidates.iter().filter(|path| path.is_dir()) {
                next.extend(
                    directory_entries(directory, pattern, &mut entries)?
                        .iter()
                        .filter(|entry| matcher.matches(&entry.file_name().to_string_lossy()))
                        .map(DirEntry::path),
                );
            }
            next.sort();
        } else {
            for candidate in candidates {
                let path = candidate.join(component.as_os_str());
                match path.try_exists() {
                    Ok(true) => next.push(path),
                    Ok(false) => {} // Unmatched Include patterns are optional.
                    Err(source) => return Err(SshBackendError::ConfigRead { path, source }.into()),
                }
            }
        }
        candidates = next;
    }
    Ok(candidates)
}

/// What `directory` holds, counted towards the limit for one `Include` pattern.
fn directory_entries(
    directory: &Path,
    pattern: &Path,
    entries: &mut usize,
) -> Result<Vec<DirEntry>, SshBackendError> {
    let failed = |source| SshBackendError::ConfigRead {
        path: directory.to_owned(),
        source,
    };
    std::fs::read_dir(directory)
        .map_err(failed)?
        .map(|entry| {
            *entries += 1;
            if *entries > MAX_GLOB_ENTRIES {
                return Err(SshBackendError::ConfigLimit {
                    path: pattern.to_owned(),
                });
            }
            entry.map_err(failed)
        })
        .collect()
}

fn recursive_directories(
    directory: &Path,
    result: &mut Vec<PathBuf>,
    entries: &mut usize,
    depth: usize,
) -> Result<(), BackendError> {
    if depth >= MAX_INCLUDE_DEPTH {
        return Err(SshBackendError::ConfigLimit {
            path: directory.to_owned(),
        }
        .into());
    }
    if !directory.is_dir() {
        return Ok(());
    }
    result.push(directory.to_owned());
    for entry in directory_entries(directory, directory, entries)? {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|source| SshBackendError::ConfigRead {
                path: path.clone(),
                source,
            })?;
        if kind.is_symlink() {
            return Err(SshBackendError::UnsupportedConfigPolicy {
                directive: "Include".into(),
                value: "recursive directory symlink".into(),
            }
            .into());
        }
        recursive_directories(&path, result, entries, depth + 1)?;
    }
    Ok(())
}
