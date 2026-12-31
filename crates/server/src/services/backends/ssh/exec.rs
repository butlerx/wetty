//! What to run: on the SSH server, a command or the account's own shell; here,
//! the shell for the commands the configuration files name.

use crate::config::CommandConfig;
use crate::services::commands::{self, quote};

/// The command to run instead of a shell, from the page or `WeTTY`'s settings.
pub(super) fn requested(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Option<String> {
    let overrides = commands::url_overrides(
        connection.referer.as_deref(),
        config.ssh.allow_remote_hosts,
        config.ssh.allow_remote_command,
    );
    let command = overrides.get("command").unwrap_or(&config.command);
    exec_command(command, overrides.get("path").map(String::as_str))
}

/// The shell that runs `ProxyCommand` and `Match exec`, as OpenSSH picks it.
pub(super) fn local_shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned())
}

/// The command line for an SSH `exec` request, or `None` to ask for a shell. A
/// working directory is quoted twice: the remote login shell parses the line
/// once, then `$SHELL -c` parses the script.
fn exec_command(command: &str, path: Option<&str>) -> Option<String> {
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

    use super::super::testing::{config, referer};
    use super::*;

    #[test]
    fn remote_commands_follow_the_host() {
        assert_eq!(exec_command("login", None), None);
        assert_eq!(exec_command("htop", None).as_deref(), Some("htop"));
        assert_eq!(
            exec_command("login", Some("/srv")).as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv'\'';$SHELL'")
        );
    }

    #[test]
    fn a_hostile_path_stays_one_argument_to_cd() {
        // Run the script as the remote login shell would, with $SHELL=/bin/sh.
        let script = exec_command("echo SAFE", Some("/nonexistent'; echo PWNED; echo '"))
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
        let script = exec_command("pwd", Some("/")).expect("a command");
        let output = Command::new("/bin/sh")
            .args(["-c", &script])
            .env("SHELL", "/bin/sh")
            .output()
            .expect("sh runs");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "/");
    }

    #[test]
    fn destination_requests_a_shell_for_login_and_exec_for_other_commands() {
        let mut config = config();
        let connection = commands::Connection::default();
        assert_eq!(requested(&config, &connection), None);
        config.command = "printf '%s' 'hello; world'".into();
        assert_eq!(
            requested(&config, &connection).as_deref(),
            Some("printf '%s' 'hello; world'")
        );
    }

    #[test]
    fn a_login_working_directory_uses_the_existing_quoted_shell_wrapper() {
        let mut config = config();
        config.ssh.allow_remote_command = true;
        assert_eq!(
            requested(&config, &referer(&[("path", "/srv")])).as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv'\'';$SHELL'")
        );
    }

    #[test]
    fn the_page_chooses_the_command_and_path_only_with_permission() {
        let mut config = config();
        let connection = referer(&[("command", "printf SAFE"), ("path", "/srv/it's here")]);
        assert_eq!(requested(&config, &connection), None);
        config.ssh.allow_remote_command = true;
        assert_eq!(
            requested(&config, &connection).as_deref(),
            Some(r"$SHELL -c 'cd '\''/srv/it'\''\'\'''\''s here'\'';printf SAFE'")
        );
    }
}
