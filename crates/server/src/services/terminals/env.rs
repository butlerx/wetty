//! [`EnvSplit`]: whether `/usr/bin/env` can split a command string (`env -S`).

use std::time::Duration;

/// `env -S` lets a configured command like `bash -l` run as one string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvSplit {
    Supported,
    Unsupported,
}

const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// uutils coreutils (Ubuntu 25.10+'s `env`) has `-S` with GNU 9's semantics.
const UUTILS_EQUIVALENT_VERSION: u32 = 9;

impl EnvSplit {
    /// Asks `/usr/bin/env --version`. Anything it doesn't recognise, or a
    /// failure to run it, means no `-S`.
    pub async fn detect() -> Self {
        let output = tokio::time::timeout(
            VERSION_TIMEOUT,
            tokio::process::Command::new("/usr/bin/env")
                .arg("--version")
                .kill_on_drop(true)
                .output(),
        )
        .await;
        match output {
            Ok(Ok(output)) if output.status.success() => {
                Self::from_version_output(&String::from_utf8_lossy(&output.stdout))
            }
            Ok(Ok(_) | Err(_)) | Err(_) => Self::Unsupported,
        }
    }

    /// Reads the first line of `env --version`.
    #[must_use]
    pub fn from_version_output(output: &str) -> Self {
        match gnu_equivalent_version(output.lines().next().unwrap_or_default()) {
            Some(version) if version >= 9 => Self::Supported,
            _ => Self::Unsupported,
        }
    }
}

fn gnu_equivalent_version(first_line: &str) -> Option<u32> {
    if let Some((_, after)) = first_line.split_once("(GNU coreutils) ") {
        return after
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok();
    }
    first_line
        .contains("(uutils coreutils)")
        .then_some(UUTILS_EQUIVALENT_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnu_coreutils_9_and_later_support_split() {
        assert_eq!(
            EnvSplit::from_version_output("env (GNU coreutils) 9.4\nCopyright"),
            EnvSplit::Supported
        );
        assert_eq!(
            EnvSplit::from_version_output("env (GNU coreutils) 10.0"),
            EnvSplit::Supported
        );
        assert_eq!(
            EnvSplit::from_version_output("env (GNU coreutils) 8.32"),
            EnvSplit::Unsupported
        );
    }

    #[test]
    fn uutils_supports_split() {
        assert_eq!(
            EnvSplit::from_version_output("env (uutils coreutils) 0.2.2"),
            EnvSplit::Supported
        );
    }

    #[test]
    fn unrecognised_output_does_not() {
        for output in [
            "",
            "env: illegal option -- -",
            "BusyBox v1.36.1",
            "env (GNU coreutils) x",
        ] {
            assert_eq!(
                EnvSplit::from_version_output(output),
                EnvSplit::Unsupported,
                "{output:?}"
            );
        }
    }
}
