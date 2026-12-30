//! The command to run on an SSH server.

use super::shell::quote;

/// The remote command, if any. A working directory is quoted twice: the
/// remote login shell parses the line once, then `$SHELL -c` parses the script.
pub(crate) fn remote_command(command: &str, path: Option<&str>) -> Option<String> {
    match (command, path) {
        ("login", None) => None,
        (command, None) => Some(command.to_owned()),
        (command, Some(path)) => {
            let program = if command == "login" {
                "$SHELL"
            } else {
                command
            };
            Some(format!(
                "$SHELL -c {}",
                quote(&format!("cd {};{program}", quote(path)))
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn remote_commands_follow_the_host() {
        assert_eq!(remote_command("login", None), None);
        assert_eq!(remote_command("htop", None).as_deref(), Some("htop"));
        assert_eq!(
            remote_command("login", Some("/srv")).as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv'\'';$SHELL'")
        );
    }

    #[test]
    fn a_hostile_path_stays_one_argument_to_cd() {
        // Run the script as the remote login shell would, with $SHELL=/bin/sh.
        let script = remote_command("echo SAFE", Some("/nonexistent'; echo PWNED; echo '"))
            .expect("a command");
        let output = Command::new("/bin/sh")
            .args(["-c", &script])
            .env("SHELL", "/bin/sh")
            .output()
            .expect("sh runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("PWNED"),
            "path escaped its quotes: {stdout}"
        );
    }

    #[test]
    fn a_quoted_path_is_the_working_directory() {
        let script = remote_command("pwd", Some("/")).expect("a command");
        let output = Command::new("/bin/sh")
            .args(["-c", &script])
            .env("SHELL", "/bin/sh")
            .output()
            .expect("sh runs");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "/");
    }
}
