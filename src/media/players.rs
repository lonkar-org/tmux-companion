//! Which app opens a file, and starting it.
//!
//! The host names a kind and nothing else, never an app, a URL scheme or a
//! command: the app comes from this machine's `[media]` config. On macOS
//! every app is started with `open -a`, on Linux a command is run with the
//! file or the playlist as its one argument. Nothing goes through a shell.
//!
//! VLC is handed a playlist file of this user's, 0600, holding the URL, not
//! the URL itself: another user can read a process's arguments on Linux, and
//! the URL carries the stream's secret.

use std::path::{Path, PathBuf};

use super::Kind;
use crate::config::Media as Config;

/// How a file gets opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opener {
    /// What to run.
    pub program: String,
    /// What goes before the file.
    pub args: Vec<String>,
    /// The app, in words: `QuickTime Player`, `VLC`, `loupe`.
    pub app: String,
    /// Whether it gets a playlist naming the URL rather than the URL.
    pub playlist: bool,
}

/// Image viewers on Linux, first installed wins: GNOME's since 45, the one
/// before it, KDE's, and whatever the desktop opens.
pub const LINUX_IMAGE: [&str; 4] = ["loupe", "eog", "gwenview", "xdg-open"];

/// PDF viewers on Linux, the same way: GNOME's since 49, the one before it,
/// KDE's, and whatever the desktop opens. Loupe doesn't open PDFs.
pub const LINUX_PDF: [&str; 4] = ["papers", "evince", "okular", "xdg-open"];

/// The app that opens a file of `kind` with extension `ext`.
///
/// `has` says whether a macOS app or a Linux command is installed; it's a
/// parameter so the choice is tested without either.
pub fn choose(
    kind: Kind,
    ext: &str,
    config: &Config,
    macos: bool,
    has: &dyn Fn(&str) -> bool,
) -> Result<Opener, String> {
    let set = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    let app = |name: String| -> Result<Opener, String> {
        if !has(&name) {
            let key = match kind {
                Kind::Video | Kind::Audio => "player",
                Kind::Image => "image",
                Kind::Pdf => "pdf",
            };
            let place = if macos { "this Mac" } else { "this machine" };
            return Err(format!(
                "no {name} on {place} for {ext}: install it or set [media] {key}"
            ));
        }
        let playlist = kind.streams() && name.to_ascii_lowercase().contains("vlc");
        // A path is a command on either system, `/opt/homebrew/bin/mpv`,
        // named in words by its file name.
        if name.contains('/') {
            let word = Path::new(&name)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone());
            return Ok(Opener {
                program: name,
                args: Vec::new(),
                app: word,
                playlist,
            });
        }
        Ok(if macos {
            Opener {
                program: "open".to_string(),
                args: vec!["-a".to_string(), name.clone()],
                app: name,
                playlist,
            }
        } else {
            Opener {
                program: name.clone(),
                args: Vec::new(),
                app: name,
                playlist,
            }
        })
    };
    match kind {
        Kind::Video | Kind::Audio => {
            if macos && config.quicktime.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
                return app("QuickTime Player".to_string());
            }
            let default = if macos { "VLC" } else { "vlc" };
            app(set(&config.player).unwrap_or_else(|| default.to_string()))
        }
        Kind::Image | Kind::Pdf => {
            let configured = if kind == Kind::Image {
                &config.image
            } else {
                &config.pdf
            };
            if let Some(name) = set(configured) {
                return app(name);
            }
            if macos {
                return app("Preview".to_string());
            }
            let list = if kind == Kind::Image {
                LINUX_IMAGE
            } else {
                LINUX_PDF
            };
            let found = list.iter().find(|c| has(c)).copied().unwrap_or(list[0]);
            app(found.to_string())
        }
    }
}

/// Whether a macOS app is installed where `open -a` finds it, or a command
/// is on `PATH` or at the path given.
pub fn installed(name: &str) -> bool {
    if cfg!(target_os = "macos") && !name.contains('/') {
        let home = std::env::var("HOME").unwrap_or_default();
        let bundle = format!("{name}.app");
        [
            PathBuf::from("/Applications").join(&bundle),
            PathBuf::from("/System/Applications").join(&bundle),
            PathBuf::from("/System/Applications/Utilities").join(&bundle),
            PathBuf::from(home).join("Applications").join(&bundle),
        ]
        .iter()
        .any(|p| p.exists())
    } else {
        on_path(name)
    }
}

fn on_path(name: &str) -> bool {
    if name.contains('/') {
        return Path::new(name).is_file();
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
}

/// The app for a file here, with this machine's checks.
pub fn choose_here(kind: Kind, ext: &str, config: &Config) -> Result<Opener, String> {
    choose(kind, ext, config, cfg!(target_os = "macos"), &installed)
}

/// An M3U playlist naming one URL with its title.
pub fn playlist(url: &str, title: &str) -> String {
    format!(
        "#EXTM3U\n#EXTINF:-1,{}\n{url}\n",
        title.replace(['\n', '\r'], " ")
    )
}

/// Start `opener` on `target`, a URL or a file, in a process group of its
/// own with nothing attached, and reap it when it exits. Returns once it
/// started.
pub fn launch(opener: &Opener, target: &str) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(&opener.program);
    cmd.args(&opener.args)
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", opener.app))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(_: &str) -> bool {
        true
    }

    #[test]
    fn on_a_mac_quicktime_takes_what_it_plays_and_vlc_the_rest() {
        let c = Config::default();
        let o = choose(Kind::Video, "mp4", &c, true, &all).unwrap();
        assert_eq!(
            (
                o.program.as_str(),
                o.args.clone(),
                o.app.as_str(),
                o.playlist
            ),
            (
                "open",
                vec!["-a".to_string(), "QuickTime Player".to_string()],
                "QuickTime Player",
                false
            )
        );
        let o = choose(Kind::Video, "mkv", &c, true, &all).unwrap();
        assert_eq!((o.app.as_str(), o.playlist), ("VLC", true));
        let o = choose(Kind::Audio, "flac", &c, true, &all).unwrap();
        assert_eq!(o.app, "VLC");
        assert_eq!(
            choose(Kind::Image, "png", &c, true, &all).unwrap().app,
            "Preview"
        );
        assert_eq!(
            choose(Kind::Pdf, "pdf", &c, true, &all).unwrap().app,
            "Preview"
        );
    }

    #[test]
    fn on_linux_vlc_plays_and_the_first_viewer_installed_shows() {
        let c = Config::default();
        let o = choose(Kind::Video, "mp4", &c, false, &all).unwrap();
        assert_eq!(
            (o.program.as_str(), o.args.len(), o.playlist),
            ("vlc", 0, true)
        );
        let only = |n: &str| n == "eog" || n == "okular";
        assert_eq!(
            choose(Kind::Image, "png", &c, false, &only).unwrap().app,
            "eog"
        );
        assert_eq!(
            choose(Kind::Pdf, "pdf", &c, false, &only).unwrap().app,
            "okular"
        );
        let fallback = |n: &str| n == "xdg-open";
        assert_eq!(
            choose(Kind::Pdf, "pdf", &c, false, &fallback).unwrap().app,
            "xdg-open"
        );
    }

    #[test]
    fn a_missing_app_says_what_to_install_or_set() {
        let c = Config::default();
        let none = |_: &str| false;
        assert_eq!(
            choose(Kind::Video, "mkv", &c, true, &none).unwrap_err(),
            "no VLC on this Mac for mkv: install it or set [media] player"
        );
        assert!(
            choose(Kind::Image, "png", &c, false, &none)
                .unwrap_err()
                .contains("[media] image")
        );
    }

    #[test]
    fn config_names_the_app() {
        let c = Config {
            player: "IINA".into(),
            quicktime: Vec::new(),
            pdf: "Skim".into(),
            ..Config::default()
        };
        assert_eq!(
            choose(Kind::Video, "mp4", &c, true, &all).unwrap().app,
            "IINA"
        );
        assert_eq!(
            choose(Kind::Pdf, "pdf", &c, true, &all).unwrap().app,
            "Skim"
        );
        let c = Config {
            player: "/opt/bin/mpv".into(),
            ..c
        };
        let o = choose(Kind::Video, "mkv", &c, true, &all).unwrap();
        assert_eq!(
            (o.program.as_str(), o.args.len(), o.app.as_str()),
            ("/opt/bin/mpv", 0, "mpv"),
            "a path runs as a command, named by its file"
        );
    }

    #[test]
    fn a_playlist_is_one_url_with_a_one_line_title() {
        assert_eq!(
            playlist("http://127.0.0.1:1/m/t/a", "a\nb"),
            "#EXTM3U\n#EXTINF:-1,a b\nhttp://127.0.0.1:1/m/t/a\n"
        );
    }
}
