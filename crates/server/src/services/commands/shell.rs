//! Making client-supplied text safe to put on a command line.

/// Keeps only characters valid in a username (`[A-Za-z0-9_\-.@\\]`) and drops
/// leading dashes, so a name can't be read as an `ssh` option.
#[must_use]
pub fn escape_username(username: &str) -> String {
    username
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\\' | '-' | '.' | '@'))
        .skip_while(|c| *c == '-')
        .collect()
}

/// Quotes `argument` for a POSIX shell: `'…'`, with each `'` written `'\''`.
#[must_use]
pub fn quote(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subcommands_are_removed_from_usernames() {
        assert_eq!(escape_username("test`echo hello`"), "testechohello");
        assert_eq!(escape_username("a$(id)b;c|d"), "aidbcd");
    }

    #[test]
    fn username_punctuation_is_kept() {
        assert_eq!(
            escape_username("bob.jones\\COM@ultra-machine_dir"),
            "bob.jones\\COM@ultra-machine_dir"
        );
    }

    #[test]
    fn leading_dashes_are_dropped() {
        assert_eq!(escape_username("--oProxyCommand"), "oProxyCommand");
        assert_eq!(escape_username("-- -x"), "x");
    }

    #[test]
    fn quoting_survives_single_quotes() {
        assert_eq!(quote("/tmp/it's here"), r"'/tmp/it'\''s here'");
        assert_eq!(quote(""), "''");
    }
}
