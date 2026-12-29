//! The `ssh` command line.

use super::shell::quote;

/// What the `ssh` command is built from.
pub struct Options<'a> {
    pub host: &'a str,
    pub port: &'a str,
    pub pass: Option<&'a str>,
    pub command: &'a str,
    pub path: Option<&'a str>,
    pub auth: &'a str,
    pub known_hosts: &'a str,
    pub config: Option<&'a str>,
    pub key: Option<&'a str>,
}

/// `[sshpass -p <pass>] ssh -t [options] -- <host> [command]`.
pub fn command(options: &Options<'_>) -> Vec<String> {
    let flag = |name: &str, value: Option<&str>| {
        value
            .filter(|value| !value.is_empty())
            .map(|value| [name.to_owned(), value.to_owned()])
    };
    let host_checking = if options.known_hosts == "/dev/null" {
        "no"
    } else {
        "yes"
    };
    tracing::info!(auth = options.auth, "authentication type");

    flag("-p", options.pass)
        .map(|pass| ["sshpass".to_owned()].into_iter().chain(pass))
        .into_iter()
        .flatten()
        .chain(["ssh".to_owned(), "-t".to_owned()])
        .chain(flag("-F", options.config).into_iter().flatten())
        .chain(flag("-p", Some(options.port)).into_iter().flatten())
        .chain(flag("-i", options.key).into_iter().flatten())
        .chain(
            (options.auth != "none")
                .then(|| {
                    [
                        "-o".to_owned(),
                        format!("PreferredAuthentications={}", options.auth),
                    ]
                })
                .into_iter()
                .flatten(),
        )
        .chain([
            "-o".to_owned(),
            format!("UserKnownHostsFile={}", options.known_hosts),
            "-o".to_owned(),
            format!("StrictHostKeyChecking={host_checking}"),
            "-o".to_owned(),
            "EscapeChar=none".to_owned(),
            "--".to_owned(),
            options.host.to_owned(),
        ])
        .chain(remote_command(options.command, options.path))
        .collect()
}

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
    use super::*;

    fn options() -> Options<'static> {
        Options {
            host: "alice@example.com",
            port: "22",
            pass: None,
            command: "login",
            path: None,
            auth: "password",
            known_hosts: "/dev/null",
            config: None,
            key: None,
        }
    }

    #[test]
    fn the_basic_command_disables_host_checking_without_known_hosts() {
        assert_eq!(
            command(&options()),
            [
                "ssh",
                "-t",
                "-p",
                "22",
                "-o",
                "PreferredAuthentications=password",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "EscapeChar=none",
                "--",
                "alice@example.com",
            ]
        );
    }

    #[test]
    fn a_known_hosts_file_turns_on_strict_checking() {
        let args = command(&Options {
            known_hosts: "/etc/ssh/known_hosts",
            ..options()
        });
        assert!(args.contains(&"StrictHostKeyChecking=yes".to_owned()));
    }

    #[test]
    fn password_key_and_config_add_their_flags() {
        let args = command(&Options {
            pass: Some("secret"),
            key: Some("/keys/id"),
            config: Some("/etc/wetty_ssh"),
            ..options()
        });
        assert_eq!(&args[..5], ["sshpass", "-p", "secret", "ssh", "-t"]);
        assert!(args.windows(2).any(|pair| pair == ["-F", "/etc/wetty_ssh"]));
        assert!(args.windows(2).any(|pair| pair == ["-i", "/keys/id"]));
    }

    #[test]
    fn auth_none_sets_no_preferred_authentications() {
        let args = command(&Options {
            auth: "none",
            ..options()
        });
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("PreferredAuthentications"))
        );
    }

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
        let output = std::process::Command::new("/bin/sh")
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
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .env("SHELL", "/bin/sh")
            .output()
            .expect("sh runs");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "/");
    }
}
