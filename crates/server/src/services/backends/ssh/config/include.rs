//! Reading the configuration files and what they `Include`, within limits.

use std::io::BufReader;
use std::path::{Path, PathBuf};

use ssh2_config::{ParseRule, SshConfig, SshParserError};

use super::glob::expand_glob;
use super::{BackendError, SshBackendError};
use crate::services::backends::ssh::paths::{configured_path, read_file};

const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_INCLUDE_FILES: usize = 128;

pub(super) fn parse(contents: &str, path: &Path) -> Result<SshConfig, BackendError> {
    let mut parser = SshConfig::default();
    if let Some(home) = std::env::home_dir() {
        parser = parser.home_dir(home);
    }
    parser
        .parse(
            &mut BufReader::new(contents.as_bytes()),
            ParseRule::ALLOW_UNKNOWN_FIELDS,
        )
        .map_err(|source| {
            SshBackendError::ConfigParse {
                path: path.to_owned(),
                source: Box::new(source),
            }
            .into()
        })
}

#[derive(Default)]
pub(super) struct Limits {
    files: usize,
    bytes: usize,
}

/// Reads a file and everything it includes, so that the parser, which has no
/// limits of its own, is only given a tree of bounded regular files.
pub(super) fn preflight(
    path: &Path,
    stack: &mut Vec<PathBuf>,
    limits: &mut Limits,
) -> Result<String, BackendError> {
    limits.files += 1;
    if stack.len() >= MAX_INCLUDE_DEPTH || limits.files > MAX_INCLUDE_FILES {
        return Err(SshBackendError::ConfigLimit {
            path: path.to_owned(),
        }
        .into());
    }
    let contents = read_file(path, "config").map_err(|error| match error {
        SshBackendError::FileRead { path, source }
        | SshBackendError::FileInspect { path, source } => {
            SshBackendError::ConfigRead { path, source }
        }
        error => error,
    })?;
    limits.bytes += contents.len();
    if limits.bytes > MAX_CONFIG_BYTES {
        return Err(SshBackendError::ConfigLimit {
            path: path.to_owned(),
        }
        .into());
    }
    let canonical = path
        .canonicalize()
        .map_err(|source| SshBackendError::ConfigRead {
            path: path.to_owned(),
            source,
        })?;
    if stack.contains(&canonical) {
        return Err(SshBackendError::ConfigParse {
            path: path.to_owned(),
            source: Box::new(SshParserError::IncludeCycle(canonical)),
        }
        .into());
    }
    stack.push(canonical);
    for line in contents.lines() {
        let Some((keyword, args)) = line
            .trim()
            .split_once(|c: char| c == '=' || c.is_whitespace())
        else {
            continue; // The parser supplies its concrete syntax error.
        };
        if !keyword.eq_ignore_ascii_case("include") {
            continue;
        }
        // Reuse the vendor's path tokenizer (including quotes and comments),
        // without permitting it to open any files during this preflight.
        let paths = parse(&format!("IdentityFile {args}\n"), path)?
            .query("*")
            .identity_file
            .unwrap_or_default();
        for pattern in paths {
            let mut pattern = configured_path(&pattern.to_string_lossy())?;
            if !pattern.is_absolute() {
                pattern = configured_path("~/.ssh")?.join(pattern);
            }
            for included in expand_glob(&pattern)? {
                preflight(&included, stack, limits)?;
            }
        }
    }
    stack.pop();
    Ok(contents)
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::process::Command;

    use super::super::testing::{Fixture, attempt, base};
    use super::*;

    #[test]
    fn config_parse_keeps_concrete_source_and_include_cycles_fail() {
        let fixture = Fixture::new();
        let config = fixture.config("Port invalid\n");
        let error = attempt(&config, "alice").err().expect("parse failure");
        assert!(matches!(
            &error,
            BackendError::Ssh(SshBackendError::ConfigParse { .. })
        ));
        assert!(
            error
                .source()
                .expect("SSH error")
                .source()
                .expect("parser source")
                .is::<Box<ssh2_config::SshParserError>>()
        );
        let config = fixture.config(&format!("Include {}\n", fixture.0.join("config").display()));
        assert!(
            matches!(attempt(&config, "alice"), Err(BackendError::Ssh(SshBackendError::ConfigParse { source, .. })) if matches!(*source, SshParserError::IncludeCycle(_)))
        );
    }

    #[cfg(unix)]
    #[test]
    fn regular_file_checks_prevent_fifo_config_and_includes_from_hanging() {
        let fixture = Fixture::new();
        let fifo = fixture.0.join("fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("create FIFO fixture")
                .success()
        );
        let config = fixture.config(&format!("Include {}\n", fifo.display()));
        assert!(matches!(
            attempt(&config, "alice"),
            Err(BackendError::Ssh(SshBackendError::NotRegularFile { .. }))
        ));
        let mut config = base();
        config.ssh.config = Some(fifo.to_string_lossy().into_owned());
        assert!(matches!(
            attempt(&config, "alice"),
            Err(BackendError::Ssh(SshBackendError::NotRegularFile { .. }))
        ));
    }
}
