//! `play` and `media`, the client halves.
//!
//! `play FILE` asks the daemon whether the pane it runs in is shown on
//! another machine through a mirror session; if it is, the file is offered
//! there, and if not it opens here. `media` prints what's playing from other
//! hosts, one plain line each; `media open vm:PATH` asks a host for a file
//! and `media stop` ends a stream.

use std::path::Path;

use crate::proto::{MediaArgs, MediaOpenHostArgs, MediaPlayArgs, Request};

/// What `media` can do besides list.
#[derive(clap::Subcommand, Debug)]
#[command(rename_all = "kebab-case")]
pub enum MediaAction {
    /// Ask a host for one of its files and open it here: `media open
    /// vm:~/videos/rec.mkv`. Only while a mirror session to it is open
    Open {
        /// The host and the path on it, `host:path`; `~` is the host's home
        target: String,
    },
    /// Stop a stream by its file name, or every one with --all
    Stop {
        /// The file name, as `media` prints it
        name: Option<String>,
        /// Every stream
        #[arg(long)]
        all: bool,
    },
}

/// Split `vm:~/a.mkv` into the host and the path.
pub fn split_target(target: &str) -> Option<(&str, &str)> {
    let (host, path) = target.split_once(':')?;
    (!host.is_empty() && !path.is_empty()).then_some((host, path))
}

async fn ask(req: Request) -> anyhow::Result<String> {
    let resp = crate::client::send(req).await?;
    match resp.error {
        Some(e) => anyhow::bail!(e),
        None => Ok(resp.output),
    }
}

/// `media`.
pub async fn run(action: Option<MediaAction>) -> anyhow::Result<()> {
    let out = match action {
        None => ask(Request::build("media", &MediaArgs::default())).await?,
        Some(MediaAction::Stop { name, all }) => {
            if name.is_none() && !all {
                anyhow::bail!("say which: `media stop NAME`, or `media stop --all`");
            }
            ask(Request::build("media", &MediaArgs { stop: name, all })).await?
        }
        Some(MediaAction::Open { target }) => {
            let Some((host, path)) = split_target(&target) else {
                anyhow::bail!("give it as host:path, `media open vm:~/videos/rec.mkv`");
            };
            let args = MediaOpenHostArgs {
                host: host.to_string(),
                path: path.to_string(),
            };
            ask(Request::build("media-open", &args)).await?
        }
    };
    println!("{out}");
    Ok(())
}

/// `play FILE`, and `open` on a media file.
///
/// Prints one line, what was done or why not, because a `run-shell` binding
/// shows stdout on the message line and drops stderr.
pub async fn play(file: &Path, pane: Option<String>) -> anyhow::Result<()> {
    let path = if file.is_absolute() {
        file.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(file)
    };
    let (_, kind) = match super::checked(&path) {
        Ok(v) => v,
        Err(why) => {
            println!("{why}");
            return Ok(());
        }
    };
    let name = super::clean_name(&path.file_name().unwrap_or_default().to_string_lossy());
    let pane = pane
        .filter(|p| !p.trim().is_empty())
        .or_else(|| std::env::var("TMUX_PANE").ok().filter(|p| !p.is_empty()));
    if pane.is_some() {
        let args = MediaPlayArgs {
            path: path.display().to_string(),
            pane,
        };
        match ask(Request::build("media-play", &args)).await {
            Ok(out) => {
                let answer: super::PlayAnswer = serde_json::from_str(&out)?;
                if let Some(machine) = answer.machine {
                    println!("offered {name} to {machine}");
                    return Ok(());
                }
            }
            Err(e) => {
                println!("{e}");
                return Ok(());
            }
        }
    }
    play_here(&path, kind, &name)
}

fn play_here(path: &Path, kind: super::Kind, name: &str) -> anyhow::Result<()> {
    let config = crate::cli::config_or_default();
    let opener = match super::players::choose_here(kind, &super::ext(name), &config.media) {
        Ok(o) => o,
        Err(why) => {
            println!("{why}");
            return Ok(());
        }
    };
    let mut cmd = std::process::Command::new(&opener.program);
    cmd.args(&opener.args)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    match cmd.spawn() {
        Ok(_) => println!("{} {name} in {}", kind.verb(), opener.app),
        Err(e) => println!("cannot start {}: {e}", opener.app),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_is_a_host_and_a_path() {
        assert_eq!(split_target("vm:~/a.mkv"), Some(("vm", "~/a.mkv")));
        assert_eq!(
            split_target("vm:/srv/a:b.mkv"),
            Some(("vm", "/srv/a:b.mkv"))
        );
        assert_eq!(split_target("vm:"), None);
        assert_eq!(split_target(":a"), None);
        assert_eq!(split_target("a.mkv"), None);
    }
}
