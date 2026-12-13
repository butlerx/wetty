//! [`LogSafeArgs`]: a command line as it may appear in a log.

use std::fmt;

/// Displays a command line with the `sshpass` password redacted and control
/// characters removed. Query parameters reach the command decoded, so a `%0A`
/// would otherwise forge a log line.
pub struct LogSafeArgs<'a>(pub &'a [String]);

impl fmt::Display for LogSafeArgs<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let password = password_index(self.0);
        self.0.iter().enumerate().try_for_each(|(index, arg)| {
            if index > 0 {
                f.write_str(" ")?;
            }
            if Some(index) == password {
                return f.write_str("[redacted]");
            }
            arg.chars()
                .filter(|c| !c.is_control())
                .try_for_each(|c| fmt::Write::write_char(f, c))
        })
    }
}

/// The index of the value of `sshpass -p`, when the command has one. `ssh`
/// uses `-p` for the port, so only flags before the `ssh` it wraps count.
fn password_index(args: &[String]) -> Option<usize> {
    let sshpass = args.iter().position(|arg| arg == "sshpass")?;
    let ssh = args
        .iter()
        .skip(sshpass)
        .position(|arg| arg == "ssh")
        .map(|i| i + sshpass);
    let flag = args
        .iter()
        .skip(sshpass)
        .position(|arg| arg == "-p")
        .map(|i| i + sshpass)?;
    (ssh.is_none_or(|ssh| flag < ssh) && flag + 1 < args.len()).then_some(flag + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|&arg| arg.to_owned()).collect()
    }

    #[test]
    fn the_sshpass_password_is_redacted() {
        let command = args(&[
            "sshpass", "-p", "hunter2", "ssh", "-t", "-p", "22", "--", "a@b",
        ]);
        assert_eq!(
            LogSafeArgs(&command).to_string(),
            "sshpass -p [redacted] ssh -t -p 22 -- a@b"
        );
    }

    #[test]
    fn the_ssh_port_is_left_alone() {
        let command = args(&["ssh", "-t", "-p", "22", "--", "a@b"]);
        assert_eq!(LogSafeArgs(&command).to_string(), "ssh -t -p 22 -- a@b");
    }

    #[test]
    fn control_characters_are_removed() {
        let command = args(&["ssh", "--", "host\nFAKE LOG LINE\r\u{7f}"]);
        assert_eq!(
            LogSafeArgs(&command).to_string(),
            "ssh -- hostFAKE LOG LINE"
        );
    }

    #[test]
    fn a_trailing_flag_with_no_value_is_left_alone() {
        let command = args(&["sshpass", "-p"]);
        assert_eq!(LogSafeArgs(&command).to_string(), "sshpass -p");
    }
}
