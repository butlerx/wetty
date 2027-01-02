//! The subset of GNU `env -S` used to launch a local program.
//! Expand against the original PTY environment before changing the child's
//! environment. Never interpret expanded values as more command text.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::net::IpAddr;
use std::path::PathBuf;

use super::SpawnError::{self, Parse};
use crate::services::commands::login_command;

type Environment = BTreeMap<OsString, OsString>;

pub(super) struct LocalCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: Environment,
    pub cwd: Option<PathBuf>,
}

pub(super) fn build(text: &str, peer: Option<IpAddr>) -> Result<LocalCommand, SpawnError> {
    let mut env: Environment = std::env::vars_os().collect();
    env.insert("TERM".into(), "xterm-256color".into());
    let words = if text == "login" {
        login_command(peer).into()
    } else {
        split(text, &env)?
    };
    let mut cwd = None;
    let mut args = options(&words, &mut env, &mut cwd)?;
    while let Some((name, value)) = args.first().and_then(|word| word.split_once('=')) {
        if name.is_empty() {
            return Err(Parse("empty environment variable name"));
        }
        env.insert(name.into(), value.into());
        args = &args[1..];
    }
    let Some((program, rest)) = args.split_first().filter(|(name, _)| !name.is_empty()) else {
        return Err(SpawnError::EmptyCommand);
    };

    Ok(LocalCommand {
        program: program.clone(),
        args: rest.to_vec(),
        env,
        cwd,
    })
}

/// Options end at `--`, an assignment or the executable. Attached option
/// arguments and short combinations such as `-iuHOME` are valid too.
fn options<'a>(
    mut args: &'a [String],
    env: &mut Environment,
    cwd: &mut Option<PathBuf>,
) -> Result<&'a [String], SpawnError> {
    let mut directory = None;
    while let Some((word, rest)) = args.split_first() {
        if !word.starts_with('-') {
            break;
        }
        args = rest;
        let (option, attached) = match word.as_str() {
            "--" => break,
            "-" => {
                env.clear();
                break;
            }
            "--ignore-environment" => {
                env.clear();
                continue;
            }
            long if long.starts_with("--") => {
                let (name, value) = long
                    .split_once('=')
                    .map_or((long, None), |(k, v)| (k, Some(v)));
                match name {
                    "--unset" => ('u', value),
                    "--chdir" => ('C', value),
                    _ => return Err(Parse("unsupported env option")),
                }
            }
            short => {
                let flags = short[1..].trim_start_matches('i');
                if flags.len() < short.len() - 1 {
                    env.clear();
                }
                let mut chars = flags.chars();
                match chars.next() {
                    None => continue,
                    Some(c @ ('u' | 'C')) => {
                        (c, (!chars.as_str().is_empty()).then_some(chars.as_str()))
                    }
                    _ => return Err(Parse("unsupported env option")),
                }
            }
        };
        let value = if let Some(value) = attached {
            value
        } else {
            let (value, rest) = args
                .split_first()
                .ok_or(Parse("missing env option argument"))?;
            args = rest;
            value
        };
        if option == 'u' {
            if value.is_empty() || value.contains('=') {
                return Err(Parse("invalid name for --unset"));
            }
            env.remove(OsStr::new(value));
        } else {
            directory = Some(value);
        }
    }
    if let Some(dir) = directory {
        let path = std::fs::canonicalize(dir)
            .map_err(|_| Parse("invalid working directory for --chdir"))?;
        if !path.is_dir() {
            return Err(Parse("invalid working directory for --chdir"));
        }
        *cwd = Some(path);
    }
    Ok(args)
}

fn finish(words: &mut Vec<String>, word: &mut Option<String>) {
    if let Some(value) = word.take() {
        words.push(value);
    }
}

fn split(text: &str, env: &Environment) -> Result<Vec<String>, SpawnError> {
    let mut chars = text.chars().peekable();
    let mut words = Vec::new();
    // An empty quoted argument is different from no argument.
    let mut word: Option<String> = None;
    let mut quote = None;
    while let Some(ch) = chars.next() {
        match ch {
            '\'' | '"' if quote == Some(ch) => quote = None,
            '\'' | '"' if quote.is_none() => {
                quote = Some(ch);
                word.get_or_insert_default();
            }
            '\\' if quote == Some('\'') => {
                let literal = chars.next_if(|c| matches!(c, '\'' | '\\')).unwrap_or('\\');
                word.get_or_insert_default().push(literal);
            }
            _ if quote == Some('\'') => word.get_or_insert_default().push(ch),
            '#' if word.is_none() => break,
            c if quote.is_none() && (c.is_ascii_whitespace() || c == '\x0b') => {
                finish(&mut words, &mut word);
            }
            '$' => {
                if chars.next() != Some('{') {
                    return Err(Parse("use ${NAME} to expand a variable"));
                }
                let mut name = String::new();
                while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    name.push(c);
                }
                if chars.next() != Some('}')
                    || name.is_empty()
                    || name.as_bytes()[0].is_ascii_digit()
                {
                    return Err(Parse("invalid variable name"));
                }
                // GNU env starts an argument for a defined variable even when
                // its value is empty. Only a missing variable contributes nothing.
                if let Some(value) = env.get(OsStr::new(&name)) {
                    let value = value.to_str().ok_or(Parse("variable is not UTF-8"))?;
                    word.get_or_insert_default().push_str(value);
                }
            }
            '\\' => {
                let escaped = match chars.next() {
                    Some('_') if quote.is_none() => {
                        finish(&mut words, &mut word);
                        continue;
                    }
                    Some('c') if quote.is_none() => break,
                    Some('_' | ' ') => ' ',
                    Some('f') => '\x0c',
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some('v') => '\x0b',
                    Some(c @ ('#' | '$' | '\'' | '"' | '\\')) => c,
                    _ => return Err(Parse("invalid backslash escape")),
                };
                word.get_or_insert_default().push(escaped);
            }
            _ => word.get_or_insert_default().push(ch),
        }
    }
    if quote.is_some() {
        return Err(Parse("unmatched quote"));
    }
    finish(&mut words, &mut word);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn expansion_keeps_values_in_one_argument_and_never_reparses_them() {
        let mut env = Environment::new();
        env.insert("HOME".into(), "/a b/${OTHER}#c".into());
        let args = split(
            r#"run ${HOME}/x "${HOME}" '${HOME}' \${HOME} ${MISS} "${MISS}" a${MISS}b * | cat"#,
            &env,
        )
        .expect("valid command");
        assert_eq!(
            args,
            [
                "run",
                "/a b/${OTHER}#c/x",
                "/a b/${OTHER}#c",
                "${HOME}",
                "${HOME}",
                "",
                "ab",
                "*",
                "|",
                "cat"
            ]
        );
    }

    #[test]
    fn quotes_escapes_comments_and_early_termination() {
        let env = Environment::new();
        let args = split(
            r#""/my shell" -l 'one two' three\ four "" a\_b "c\_d" \# x#y # ignored"#,
            &env,
        )
        .expect("valid command");
        assert_eq!(
            args,
            [
                "/my shell",
                "-l",
                "one two",
                "three four",
                "",
                "a",
                "b",
                "c d",
                "#",
                "x#y"
            ]
        );
        assert_eq!(
            split(r#"a\t\n\r\v\f '\\\'\n' \" \'\c ignored"#, &env).expect("escapes"),
            ["a\t\n\r\x0b\x0c", "\\'\\n", "\"", "'"]
        );
    }

    #[test]
    fn unquoted_empty_values_keep_an_argument_but_missing_variables_do_not() {
        let env = Environment::from([("EMPTY".into(), OsString::new())]);
        let args = split(
            r#"a ${EMPTY} ${MISSING} b "${EMPTY}" "${MISSING}" x${EMPTY}y"#,
            &env,
        )
        .expect("valid command");
        assert_eq!(args, ["a", "", "b", "", "", "xy"]);
    }

    #[test]
    fn options_and_assignments_affect_only_the_child_after_expansion() {
        for flags in [
            "-i -u TERM -C /",
            "-iuTERM -C/",
            "--ignore-environment --unset=TERM --chdir=/",
        ] {
            let text =
                format!("{flags} -- TERM=other COPY=${{TERM}} A=1 A='two = 2' /bin/sh -i A=3");
            let cmd = build(&text, None).expect("valid options");
            assert_eq!(cmd.cwd.as_deref(), Some(Path::new("/")));
            assert_eq!(cmd.env.len(), 3);
            assert_eq!(cmd.env[OsStr::new("COPY")], "xterm-256color");
            assert_eq!(cmd.env[OsStr::new("TERM")], "other");
            assert_eq!(cmd.env[OsStr::new("A")], "two = 2");
            assert_eq!(cmd.program, "/bin/sh");
            assert_eq!(cmd.args, ["-i", "A=3"]);
        }
        let cmd = build("--unset TERM /bin/sh", None).expect("unset");
        assert!(!cmd.env.contains_key(OsStr::new("TERM")));
        let login = build("login", None).expect("login");
        assert_eq!(login.env[OsStr::new("TERM")], "xterm-256color");
        assert_eq!(login.program, "login");
        assert_eq!(login.args, ["-h", "localhost"]);
    }

    #[test]
    fn invalid_commands_are_rejected_without_falling_back_to_a_shell() {
        for text in [
            "sh ${HOME",
            "sh ${}",
            "sh ${1}",
            "sh $HOME",
            "sh $(id)",
            "sh \\q",
            "sh \\",
            r#"sh "\c""#,
            "sh '",
            "sh \"",
            "-u",
            "-u A=B sh",
            "-C",
            "--chdir= sh",
            "-C /nonexistent/wetty-test sh",
            "--unknown sh",
            "-i",
            "A=1",
            "=x sh",
            "# ignored",
        ] {
            assert!(build(text, None).is_err(), "{text}");
        }
    }
}
