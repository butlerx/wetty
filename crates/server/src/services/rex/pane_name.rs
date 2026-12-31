//! What a pane is called when nobody has named it: what runs in it, and where.

use std::path::Path;
use std::time::Duration;

use futures_util::future::join;
use rex::api::terminal::{self, process, title};
use rex::api::types::ProcessInfo;
use rex::{BlockRef, Client};
use serde::Serialize;

/// A name is worth only a short wait: the pane is listed without it.
const NAME_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub(super) struct PaneName {
    /// The title the running program gave the terminal.
    pub title: Option<String>,
    /// The program in the foreground, such as `vim`, or the shell at its prompt.
    pub program: Option<String>,
    /// The program's folder, with the home folder as `~`.
    pub folder: Option<String>,
}

impl PaneName {
    /// Asks Rex about a pane of an attached session. What it can't say is left out.
    pub async fn read(client: &Client, block: &BlockRef) -> Self {
        let asked = join(
            client.call_block(block, terminal::Title {}),
            client.call_block(block, terminal::Process {}),
        );
        tokio::time::timeout(NAME_TIMEOUT, asked)
            .await
            .map(|(title, process)| {
                Self::new(&title.unwrap_or_default(), process.unwrap_or_default())
            })
            .unwrap_or_default()
    }

    fn new(title: &title::Output, process: process::Output) -> Self {
        let home = process.home;
        let foreground = process.foreground.or(process.child);
        // A program that has ended may leave its title behind.
        let current = match (&title.owner, &foreground) {
            (Some(owner), Some(running)) => owner.pid == running.pid,
            _ => true,
        };
        Self {
            title: Some(title.title.trim().to_owned()).filter(|title| current && !title.is_empty()),
            program: foreground.as_ref().and_then(program),
            folder: foreground
                .and_then(|process| process.cwd)
                .map(|cwd| short_folder(&cwd, home.as_deref())),
        }
    }
}

/// A process's name without its folder, or the dash of a login shell.
fn program(process: &ProcessInfo) -> Option<String> {
    [
        process.script.as_deref(),
        process.argv0.as_deref(),
        Some(process.name.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(|name| {
        let name = name.trim().trim_start_matches('-');
        // A program may put a status there instead, such as `nginx: worker process`.
        if name.contains(' ') {
            name
        } else {
            name.rsplit('/').next().unwrap_or(name)
        }
    })
    .find(|name| !name.is_empty())
    .map(ToOwned::to_owned)
}

fn short_folder(cwd: &str, home: Option<&str>) -> String {
    let below = home
        .filter(|home| Path::new(home).parent().is_some())
        .and_then(|home| Path::new(cwd).strip_prefix(home).ok());
    match below {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => cwd.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use rex::api::types::ReportingProcess;

    use super::*;

    fn process(pid: i64, name: &str, cwd: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.into(),
            cwd: Some(cwd.into()),
            ..Default::default()
        }
    }

    fn titled(title: &str, pid: i64) -> title::Output {
        title::Output {
            title: title.into(),
            owner: Some(ReportingProcess {
                pid,
                name: String::new(),
            }),
        }
    }

    fn running(foreground: ProcessInfo) -> process::Output {
        process::Output {
            foreground: Some(foreground),
            home: Some("/home/alice".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_pane_is_named_for_the_program_in_the_foreground_and_its_folder() {
        let name = PaneName::new(
            &titled("notes.md", 7),
            running(process(7, "vim", "/home/alice/code")),
        );
        assert_eq!(
            name,
            PaneName {
                title: Some("notes.md".into()),
                program: Some("vim".into()),
                folder: Some("~/code".into()),
            }
        );
        assert_eq!(
            PaneName::new(&title::Output::default(), process::Output::default()),
            PaneName::default()
        );
    }

    #[test]
    fn a_title_left_by_another_program_is_ignored() {
        let shell = running(process(1, "bash", "/tmp"));
        assert_eq!(PaneName::new(&titled("notes.md", 7), shell).title, None);
    }

    #[test]
    fn programs_go_by_their_script_then_what_they_were_started_as() {
        let named = |script: Option<&str>, argv0: Option<&str>| {
            program(&ProcessInfo {
                script: script.map(Into::into),
                argv0: argv0.map(Into::into),
                ..process(1, "node", "/")
            })
        };
        assert_eq!(
            named(Some("/usr/bin/npm"), Some("node")).as_deref(),
            Some("npm")
        );
        assert_eq!(named(None, Some("-zsh")).as_deref(), Some("zsh"));
        assert_eq!(
            named(None, Some("nginx: master process /usr/sbin/nginx")).as_deref(),
            Some("nginx: master process /usr/sbin/nginx")
        );
        assert_eq!(named(None, Some("")).as_deref(), Some("node"));
    }

    #[test]
    fn only_the_home_folder_itself_is_shortened() {
        let home = Some("/home/al");
        assert_eq!(short_folder("/home/al", home), "~");
        assert_eq!(short_folder("/home/al/a/b", home), "~/a/b");
        assert_eq!(short_folder("/home/alice", home), "/home/alice");
        assert_eq!(short_folder("/srv", Some("/")), "/srv");
        assert_eq!(short_folder("/srv", None), "/srv");
    }
}
