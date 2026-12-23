//! Shell completion: what the shell is offered on Tab, for every subcommand,
//! flag and argument value, asked of this binary each time.
//!
//! The shell's side is clap_complete's dynamic registration: `COMPLETE=zsh
//! tmux-companion` (or `tmux-companion completions zsh`) prints a few lines
//! that call `COMPLETE=zsh tmux-companion -- <words>` on every Tab, and
//! [`complete_from_env`] answers that call before anything else in `main`
//! runs. So the candidates come from the same `clap::Command` that parses, and
//! a script on disk can never drift from the CLI.
//!
//! Argument values come from [`VALUES`], one row per argument that has a set
//! of answers, and [`FREE`] says why each of the rest is left as free text.
//! `every_argument_has_a_decision` fails on an argument in neither, so a new
//! flag gets a decision rather than silence.
//!
//! What completion may cost, because it runs on every Tab:
//!
//! - The live answers (sessions, panes, hosts and their sessions, streams,
//!   project directories) are one `__complete` request to the daemon's socket,
//!   answered from what the daemon already holds. One connect with a short
//!   timeout, never an auto-start, never a host link opened.
//! - With no daemon, only what is cheap: `[[hosts]]` from config.toml, each
//!   host's last session list from the state directory, snapshot stamps,
//!   saved layouts, a `z` or `cdr` file, fixed lists, and paths.
//! - Nothing is printed but candidates. Any failure is no candidates.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use clap::{Command, CommandFactory, ValueHint};
use clap_complete::engine::{
    ArgValueCompleter, CompletionCandidate, PathCompleter, ValueCompleter,
};
use serde::{Deserialize, Serialize};

/// The variable the shell's registration sets when it asks for candidates.
pub const VAR: &str = "COMPLETE";

/// How long one Tab waits on the daemon before answering with the cheap
/// candidates only. A warm daemon answers in about a millisecond; this is
/// for one that is wedged, so a Tab never hangs.
const DAEMON_TIMEOUT: Duration = Duration::from_millis(250);

/// How old a pane list the daemon answers `__complete` from. The inbox reads
/// one every two seconds and push mode every second, so this is a list a
/// loop already paid for; past it, the daemon reads one itself, which is at
/// most one `list-panes` per this long however fast somebody presses Tab.
pub const PANES_TRUST: Duration = Duration::from_secs(30);

/// The most project directories one answer carries.
pub const MAX_DIRS: usize = 500;

/// How the values of one argument complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Values {
    /// Live tmux session names, from the daemon.
    Sessions,
    /// Live session names and the ones in the newest snapshot.
    SnapshotSessions,
    /// Pane ids, `%3`, from the daemon.
    Panes,
    /// `[[hosts]]` names: the daemon's list, else config.toml's.
    Hosts,
    /// The sessions on the host named earlier on the line.
    HostSessions,
    /// `HOST:` for `media open`, from the host list.
    HostPrefix,
    /// Media stream names, from the daemon.
    Streams,
    /// Snapshot generation stamps, from the state directory.
    Stamps,
    /// Directories the project source knows, then any directory.
    ProjectDirs,
    /// Directories with a saved layout, then any directory.
    SavedLayouts,
    /// Any directory.
    Dirs,
    /// Any file.
    Files,
    /// Any path, or `-` for standard output.
    PathOrStdout,
    /// A fixed list.
    Words(&'static [&'static str]),
}

/// The fixed list `click` takes: the `range=user|NAME` marks the bar draws.
const CLICK_RANGES: &[&str] = &["git", "net", "battery", "agents", "health", "chunk"];

/// What `agent hooks` knows how to print.
const HOOK_PROGRAMS: &[&str] = &["claude"];

/// Every argument with a set of answers, as `(command path, argument id,
/// how)`. The path is the subcommand words; the id is clap's, the field name.
/// Enumerated values clap already knows (`--style`, `earcon`, `--kind`,
/// `--layer`) need no row: the engine offers them itself.
pub const VALUES: &[(&str, &str, Values)] = &[
    ("gst", "path", Values::Dirs),
    ("status-right", "path", Values::Dirs),
    ("keys claim", "pane", Values::Panes),
    ("keys release", "pane", Values::Panes),
    ("open", "base_dir", Values::Dirs),
    ("open", "pane", Values::Panes),
    ("open", "pick_in", Values::Dirs),
    ("play", "file", Values::Files),
    ("play", "pane", Values::Panes),
    ("media open", "target", Values::HostPrefix),
    ("media stop", "name", Values::Streams),
    ("close-project", "session", Values::Sessions),
    ("shell-init", "shell", Values::Words(&crate::shell::SHELLS)),
    ("zen", "pane", Values::Panes),
    ("run", "pane", Values::Panes),
    ("switch windows", "session", Values::Sessions),
    ("toggle", "session", Values::Sessions),
    ("start", "dir", Values::ProjectDirs),
    ("project", "dir", Values::ProjectDirs),
    ("project forget", "dir", Values::SavedLayouts),
    ("project show", "dir", Values::SavedLayouts),
    ("project close", "session", Values::Sessions),
    ("sessions export", "file", Values::PathOrStdout),
    ("sessions export", "stamp", Values::Stamps),
    ("sessions import", "file", Values::Files),
    ("sessions rename", "session", Values::Sessions),
    ("sessions save", "exclude", Values::Sessions),
    ("sessions resurrect", "stamp", Values::Stamps),
    ("sessions resurrect", "only", Values::SnapshotSessions),
    ("sessions resurrect", "exclude", Values::SnapshotSessions),
    ("sessions shutdown", "exclude", Values::Sessions),
    ("sessions restart", "exclude", Values::Sessions),
    ("sessions show", "stamp", Values::Stamps),
    ("sessions start", "name", Values::SnapshotSessions),
    ("sessions start", "dir", Values::ProjectDirs),
    ("panes", "target", Values::Sessions),
    ("jump", "pane", Values::Panes),
    ("search", "target", Values::Sessions),
    ("search", "pane", Values::Panes),
    ("ports", "target", Values::Sessions),
    ("promote", "pane", Values::Panes),
    ("kill", "pane", Values::Panes),
    ("click", "range", Values::Words(CLICK_RANGES)),
    ("pocket", "pane", Values::Panes),
    ("agent busy", "pane", Values::Panes),
    ("agent asked", "pane", Values::Panes),
    ("agent done", "pane", Values::Panes),
    ("agent clear", "pane", Values::Panes),
    ("agent hooks", "program", Values::Words(HOOK_PROGRAMS)),
    ("journal", "target", Values::Sessions),
    ("note", "pane", Values::Panes),
    ("theme pick", "target", Values::Sessions),
    ("theme pick", "themes", Values::Dirs),
    ("theme apply", "session", Values::Sessions),
    ("theme apply", "target", Values::Sessions),
    ("theme apply", "themes", Values::Dirs),
    ("theme init", "themes", Values::Dirs),
    ("theme add", "bg", Values::Words(COLOUR_NAMES)),
    ("theme add", "fg", Values::Words(COLOUR_NAMES)),
    ("theme add", "themes", Values::Dirs),
    (
        "theme gen",
        "shades",
        Values::Words(&crate::theme::SHADE_LEVELS),
    ),
    ("theme gen", "themes", Values::Dirs),
    ("hosts edit", "name", Values::Hosts),
    ("hosts connect", "name", Values::Hosts),
    ("hosts forget", "name", Values::Hosts),
    ("host attach", "host", Values::Hosts),
    ("host attach", "session", Values::HostSessions),
    ("host kill", "host", Values::Hosts),
    ("host kill", "session", Values::HostSessions),
    ("host rename", "host", Values::Hosts),
    ("host rename", "session", Values::HostSessions),
    ("host close", "host", Values::Hosts),
    ("host close", "session", Values::HostSessions),
    ("config check", "path", Values::Files),
];

/// The colour names `theme add` takes besides `colourN` and `#rrggbb`. A
/// copy of the theme module's table, checked against it by a test, because a
/// `const` list cannot be built from an iterator.
const COLOUR_NAMES: &[&str] = &[
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brblack",
    "brred",
    "brgreen",
    "bryellow",
    "brblue",
    "brmagenta",
    "brcyan",
    "brwhite",
];

/// Every value-taking argument left as free text on purpose, as `(command
/// path, argument id, why)`. The why is the documentation: it is what
/// `docs/dev/completion.md` repeats.
pub const FREE: &[(&str, &str, &str)] = &[
    ("gst", "pane_pid", "a pid tmux passes from #{pane_pid}"),
    ("gst", "branch_max_len", "a number"),
    ("gst", "ttl", "a number of seconds"),
    ("status-right", "branch_max_len", "a number"),
    ("status-right", "ttl", "a number of seconds"),
    ("clients", "session_attached", "a count tmux passes"),
    ("clients", "window_active_clients", "a count tmux passes"),
    ("sh-jobs", "pane_pid", "a pid tmux passes from #{pane_pid}"),
    ("vim-bg", "pane_pid", "a pid tmux passes from #{pane_pid}"),
    ("window", "index", "tmux fills it from a format"),
    ("window", "window_id", "tmux fills it from a format"),
    ("window", "name", "tmux fills it from a format"),
    (
        "window",
        "path",
        "tmux fills it from a format; completes as a path anyway",
    ),
    ("window", "process", "tmux fills it from a format"),
    (
        "window",
        "start_path",
        "tmux fills it from a format; completes as a path anyway",
    ),
    ("window", "flags", "tmux fills it from a format"),
    ("window", "last", "tmux fills it from a format"),
    ("window", "pane_count", "tmux fills it from a format"),
    ("window", "pane_index", "tmux fills it from a format"),
    ("keys", "query", "any text to search the notes for"),
    (
        "keys claim",
        "app",
        "any app name; the point is naming one tmux can't see",
    ),
    (
        "keys claim",
        "keys",
        "tmux key spellings, which are too many to list usefully",
    ),
    ("open", "text", "any text to scan"),
    ("open", "cursor_x", "a column tmux passes"),
    (
        "switch windows",
        "client",
        "a client name tmux passes from #{client_name}",
    ),
    ("switch windows", "land", "internal, written by the binding"),
    ("switch sessions", "at", "internal, written by the binding"),
    ("toggle", "window", "ignored"),
    ("run", "exec", "internal: a command from history"),
    ("run", "dialog", "internal: an exit status"),
    ("run", "out", "internal: a temporary file the binding names"),
    ("probe keys", "count", "a number"),
    (
        "probe cells",
        "strings",
        "any strings; none means the built-in set",
    ),
    ("sessions rename", "new", "a new name"),
    ("sessions idle", "days", "a number"),
    (
        "brief",
        "filter",
        "words to filter by, `s:api`, `h:vm` or any word",
    ),
    ("search", "pattern", "a regular expression"),
    ("search", "lines", "a number"),
    ("ports", "grace", "a number of seconds"),
    ("promote", "name", "a new session name"),
    ("kill", "grace", "a number of seconds"),
    (
        "jump",
        "client",
        "a client name tmux passes from #{client_name}",
    ),
    (
        "pocket",
        "name",
        "a pocket's name lives on a tmux pane, and reading it takes a tmux process",
    ),
    ("journal", "days", "a number"),
    ("quiet", "duration", "any duration"),
    ("quiet", "focus", "any Focus name"),
    ("chunk budget", "duration", "any duration"),
    ("health note", "source", "the calling tool's own name"),
    ("health note", "text", "any text"),
    ("health note", "ttl", "any duration"),
    ("note", "text", "any text"),
    (
        "theme pick",
        "register",
        "a session that does not exist yet",
    ),
    ("theme add", "name", "a new theme name"),
    ("theme gen", "background", "a #rrggbb colour"),
    ("hosts add", "name", "a new host name"),
    (
        "hosts add",
        "command",
        "a command line after --, completed by nothing",
    ),
    ("hosts edit", "rename", "a new host name"),
    (
        "hosts edit",
        "command",
        "a command line after --, completed by nothing",
    ),
    (
        "hosts forget",
        "answer",
        "internal: the key pressed at the question",
    ),
    ("hosts forget", "client", "internal: a client name"),
    (
        "host attach",
        "dir",
        "a path on the host, and listing it would open the link",
    ),
    (
        "host attach",
        "start_in",
        "a path on the host, and listing it would open the link",
    ),
    (
        "host attach",
        "window",
        "a window on the host, and listing it would open the link",
    ),
    (
        "host attach",
        "pane",
        "a pane on the host, and listing it would open the link",
    ),
    ("host rename", "new", "a new name"),
    ("bridge", "methods", "internal, for tests"),
];

// ── What the daemon answers ─────────────────────────────────────────────────

/// One candidate and the words that describe it.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Named {
    /// What is completed.
    pub name: String,
    /// Said beside it, in plain words: no glyph, no padding.
    #[serde(default)]
    pub about: String,
}

/// A host, its link in a word or two, and its sessions as last heard.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFacts {
    /// The host's name.
    pub name: String,
    /// Where its link is.
    #[serde(default)]
    pub about: String,
    /// Its sessions, by name.
    #[serde(default)]
    pub sessions: Vec<String>,
}

/// What `__complete` answers: everything live a Tab can ask for, in one go.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// Sessions on this machine's tmux, in the order tmux listed them.
    #[serde(default)]
    pub sessions: Vec<Named>,
    /// Panes, by `%N`.
    #[serde(default)]
    pub panes: Vec<Named>,
    /// Hosts, configured and added.
    #[serde(default)]
    pub hosts: Vec<HostFacts>,
    /// Streams playing here from other hosts.
    #[serde(default)]
    pub streams: Vec<Named>,
    /// Project directories the source answered with, last time it was asked.
    #[serde(default)]
    pub dirs: Vec<String>,
}

/// Sessions from a pane list: each once, in the order first seen, with how
/// many windows it has.
pub fn sessions_from(panes: &[crate::panes::Pane]) -> Vec<Named> {
    let mut out: Vec<(String, Vec<u32>)> = Vec::new();
    for p in panes {
        match out.iter_mut().find(|(name, _)| *name == p.session) {
            Some((_, windows)) => {
                if !windows.contains(&p.window_index) {
                    windows.push(p.window_index);
                }
            }
            None => out.push((p.session.clone(), vec![p.window_index])),
        }
    }
    out.into_iter()
        .map(|(name, windows)| Named {
            about: match windows.len() {
                1 => "1 window".to_string(),
                n => format!("{n} windows"),
            },
            name,
        })
        .collect()
}

/// Panes from a pane list, each said as `session:window.pane command`.
pub fn panes_from(panes: &[crate::panes::Pane]) -> Vec<Named> {
    panes
        .iter()
        .map(|p| Named {
            name: p.id.clone(),
            about: format!(
                "{}:{}.{} {}",
                p.session, p.window_index, p.pane_index, p.command
            ),
        })
        .collect()
}

/// A host's link in words.
fn link_words(state: &crate::link::manager::State) -> &'static str {
    use crate::link::manager::State;
    match state {
        State::Off => "link off",
        State::Idle => "link idle",
        State::Connecting => "connecting",
        State::Up => "link up",
        State::Down { .. } => "link down",
    }
}

/// Hosts from the link manager's views.
pub fn hosts_from(views: &[crate::link::manager::HostView]) -> Vec<HostFacts> {
    views
        .iter()
        .map(|v| HostFacts {
            name: v.name.clone(),
            about: link_words(&v.state).to_string(),
            sessions: v.sessions.iter().map(|s| s.name.clone()).collect(),
        })
        .collect()
}

/// Every directory in the daemon's kept answers, each once, in the order
/// the answers held them, up to [`MAX_DIRS`].
pub fn dirs_from<'a>(answers: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for answer in answers {
        for dir in crate::dirsource::parse_lines(answer) {
            if out.len() >= MAX_DIRS {
                return out;
            }
            if !out.contains(&dir) {
                out.push(dir);
            }
        }
    }
    out
}

/// `__complete`, in the daemon: what it holds, and at most one pane read when
/// the list it holds is older than [`PANES_TRUST`]. Never a host link, never
/// a directory source's command.
pub async fn facts(
    state: &std::sync::Arc<tokio::sync::Mutex<crate::server::state::ServerState>>,
) -> Facts {
    let panes = crate::panes::shared(state, PANES_TRUST).await;
    let st = state.lock().await;
    Facts {
        sessions: sessions_from(&panes),
        panes: panes_from(&panes),
        hosts: hosts_from(&st.links.views()),
        streams: st
            .media
            .streams
            .iter()
            .map(|s| Named {
                name: s.name.clone(),
                about: format!("from {}", s.host),
            })
            .collect(),
        dirs: dirs_from(st.dirs_cache.values().map(|a| a.paths.as_str())),
    }
}

// ── The client: one Tab ─────────────────────────────────────────────────────

/// Ask the daemon once per process, without starting one.
fn daemon_facts() -> Option<&'static Facts> {
    static FACTS: OnceLock<Option<Facts>> = OnceLock::new();
    FACTS
        .get_or_init(|| {
            let daemon = crate::daemon::Daemon::new()
                .ok()?
                .timeout(Some(DAEMON_TIMEOUT));
            let resp = daemon
                .send(&crate::proto::Request::raw(
                    "__complete",
                    serde_json::json!({}),
                ))
                .ok()?;
            if resp.error.is_some() {
                return None;
            }
            serde_json::from_str(&resp.output).ok()
        })
        .as_ref()
}

/// `[[hosts]]` from config.toml, by name. A config that does not parse has
/// none: an error has no business in the middle of a prompt.
fn config_hosts() -> Vec<String> {
    crate::config::load()
        .map(|(c, _)| c.hosts.into_iter().map(|h| h.name).collect())
        .unwrap_or_default()
}

/// Candidates whose name starts with what was typed, in the order given.
pub fn matching(rows: &[Named], typed: &str) -> Vec<CompletionCandidate> {
    let mut seen: Vec<&str> = Vec::new();
    rows.iter()
        .filter(|r| r.name.starts_with(typed) && !r.name.is_empty())
        .filter(|r| {
            let new = !seen.contains(&r.name.as_str());
            seen.push(&r.name);
            new
        })
        .map(|r| {
            let c = CompletionCandidate::new(&r.name);
            if r.about.is_empty() {
                c
            } else {
                c.help(Some(r.about.clone().into()))
            }
        })
        .collect()
}

/// Hosts, the daemon's view first, then config.toml's for any it did not
/// name: a daemon that is down still leaves the configured ones.
pub fn host_rows(daemon: Option<&Facts>, configured: &[String]) -> Vec<Named> {
    let mut rows: Vec<Named> = daemon
        .map(|f| {
            f.hosts
                .iter()
                .map(|h| Named {
                    name: h.name.clone(),
                    about: h.about.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    for name in configured {
        if !rows.iter().any(|r| r.name == *name) {
            rows.push(Named {
                name: name.clone(),
                about: "in config.toml".to_string(),
            });
        }
    }
    rows
}

/// `media open`'s `HOST:path`: before the colon, each host with the colon;
/// after it, nothing, since a path on the host is the host's to list and
/// asking would open the link.
pub fn host_prefixes(hosts: &[Named], typed: &str) -> Vec<CompletionCandidate> {
    if typed.contains(':') {
        return Vec::new();
    }
    let with_colon: Vec<Named> = hosts
        .iter()
        .map(|h| Named {
            name: format!("{}:", h.name),
            about: h.about.clone(),
        })
        .collect();
    matching(&with_colon, typed)
}

/// The flags of `host <action>` that take a value, so the word after one is
/// not read as the host.
const HOST_FLAGS_WITH_VALUES: &[&str] = &["--dir", "--in", "--window", "--pane"];

/// The host a `host <action> HOST SESSION` line names, from the words before
/// the one being completed, binary name first.
pub fn host_on_line(words: &[String]) -> Option<String> {
    let at = words.iter().position(|w| w == "host")?;
    let mut rest = words[at + 1..].iter();
    // The action: attach, kill, rename or close.
    rest.next()?;
    let mut skip_next = false;
    for w in rest {
        if skip_next {
            skip_next = false;
            continue;
        }
        if w.starts_with('-') {
            skip_next = HOST_FLAGS_WITH_VALUES.contains(&w.as_str());
            continue;
        }
        return Some(w.clone());
    }
    None
}

/// The words on the line before the one being completed, as the shell's
/// registration passed them: after `--`, up to `_CLAP_COMPLETE_INDEX` for
/// bash and zsh, all but the last for fish, which passes no index.
fn words_before_cursor() -> Vec<String> {
    let words: Vec<String> = std::env::args().skip_while(|a| a != "--").skip(1).collect();
    let index = std::env::var("_CLAP_COMPLETE_INDEX")
        .ok()
        .and_then(|i| i.parse::<usize>().ok())
        .unwrap_or(words.len().saturating_sub(1));
    words.into_iter().take(index).collect()
}

/// The sessions on `host`: the daemon's last answer, or the one kept on
/// disk when the daemon is down.
fn host_sessions(host: &str) -> Vec<Named> {
    let from_daemon = daemon_facts().and_then(|f| f.hosts.iter().find(|h| h.name == host));
    let names: Vec<String> = match from_daemon {
        Some(h) => h.sessions.clone(),
        None => crate::link::cache::dir()
            .and_then(|dir| crate::link::cache::read(&crate::link::cache::path_in(&dir, host)))
            .map(|c| c.sessions.into_iter().map(|s| s.name).collect())
            .unwrap_or_default(),
    };
    names
        .into_iter()
        .map(|name| Named {
            name,
            about: format!("on {host}"),
        })
        .collect()
}

/// Snapshot stamps, newest first, the newest said as such.
pub fn stamp_rows(stamps: &[String]) -> Vec<Named> {
    stamps
        .iter()
        .enumerate()
        .map(|(i, s)| Named {
            name: s.clone(),
            about: if i == 0 {
                "newest".to_string()
            } else {
                String::new()
            },
        })
        .collect()
}

/// The session names in the newest snapshot.
fn snapshot_sessions(state_dir: &Path) -> Vec<Named> {
    crate::sessions::store::load_last_in(state_dir)
        .map(|snap| {
            snap.session
                .into_iter()
                .map(|s| Named {
                    name: s.name,
                    about: "in the newest snapshot".to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Known directories that match what was typed, a leading `~` read as home
/// and given back as typed.
pub fn matching_dirs(dirs: &[String], typed: &str, home: &str, about: &str) -> Vec<Named> {
    let tilde = typed == "~" || typed.starts_with("~/");
    dirs.iter()
        .filter_map(|d| {
            if tilde && !home.is_empty() {
                let rest = d.strip_prefix(home)?;
                let shown = format!("~{rest}");
                shown.starts_with(typed).then_some(shown)
            } else {
                d.starts_with(typed).then(|| d.clone())
            }
        })
        .map(|name| Named {
            name,
            about: about.to_string(),
        })
        .collect()
}

/// The project source's directories: the daemon's kept answers, or the
/// source's own file for one that keeps a plain file.
fn project_dirs(home: &str) -> Vec<String> {
    let mut dirs: Vec<String> = daemon_facts().map(|f| f.dirs.clone()).unwrap_or_default();
    if let Ok((config, _)) = crate::config::load()
        && let Some(listed) =
            crate::dirsource::DirsSource::from_config(&config.project).list_from_file(home)
    {
        for d in listed {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    dirs.truncate(MAX_DIRS);
    dirs
}

/// Known directories first, then whatever the filesystem has under what was
/// typed.
fn dirs_then_paths(known: Vec<Named>, current: &OsStr) -> Vec<CompletionCandidate> {
    let mut out = matching(&known, &current.to_string_lossy());
    for c in PathCompleter::dir().complete(current) {
        if !out.iter().any(|o| o.get_value() == c.get_value()) {
            out.push(c);
        }
    }
    out
}

/// The candidates for one argument, given what has been typed of it.
pub fn candidates(values: Values, current: &OsStr) -> Vec<CompletionCandidate> {
    let typed = current.to_string_lossy();
    let home = std::env::var("HOME").unwrap_or_default();
    let state_dir = crate::server::state_dir();
    match values {
        Values::Sessions => daemon_facts()
            .map(|f| matching(&f.sessions, &typed))
            .unwrap_or_default(),
        Values::SnapshotSessions => {
            let mut rows = daemon_facts()
                .map(|f| f.sessions.clone())
                .unwrap_or_default();
            if let Some(dir) = &state_dir {
                rows.extend(snapshot_sessions(dir));
            }
            matching(&rows, &typed)
        }
        Values::Panes => daemon_facts()
            .map(|f| matching(&f.panes, &typed))
            .unwrap_or_default(),
        Values::Hosts => matching(&host_rows(daemon_facts(), &config_hosts()), &typed),
        Values::HostSessions => match host_on_line(&words_before_cursor()) {
            Some(host) => matching(&host_sessions(&host), &typed),
            None => Vec::new(),
        },
        Values::HostPrefix => host_prefixes(&host_rows(daemon_facts(), &config_hosts()), &typed),
        Values::Streams => daemon_facts()
            .map(|f| matching(&f.streams, &typed))
            .unwrap_or_default(),
        Values::Stamps => {
            let stamps: Vec<String> = state_dir
                .map(|d| {
                    crate::sessions::store::generations_in(&d)
                        .into_iter()
                        .map(|g| g.stamp)
                        .collect()
                })
                .unwrap_or_default();
            matching(&stamp_rows(&stamps), &typed)
        }
        Values::ProjectDirs => dirs_then_paths(
            matching_dirs(&project_dirs(&home), &typed, &home, "project"),
            current,
        ),
        Values::SavedLayouts => {
            let saved = state_dir
                .map(|d| crate::saved::projects_in(&d))
                .unwrap_or_default();
            dirs_then_paths(
                matching_dirs(&saved, &typed, &home, "saved layout"),
                current,
            )
        }
        // The engine completes these from the value hint; a completer here
        // would only be asked by the tests.
        Values::Dirs => PathCompleter::dir().complete(current),
        Values::Files => PathCompleter::file().complete(current),
        Values::PathOrStdout => PathCompleter::any().stdio().complete(current),
        Values::Words(words) => {
            let rows: Vec<Named> = words
                .iter()
                .map(|w| Named {
                    name: w.to_string(),
                    about: String::new(),
                })
                .collect();
            matching(&rows, &typed)
        }
    }
}

// ── Wiring it to clap ───────────────────────────────────────────────────────

/// Give one argument its completion.
fn decorate(arg: clap::Arg, values: Values) -> clap::Arg {
    match values {
        Values::Dirs => arg.value_hint(ValueHint::DirPath),
        Values::Files => arg.value_hint(ValueHint::FilePath),
        other => arg.add(ArgValueCompleter::new(move |current: &OsStr| {
            candidates(other, current)
        })),
    }
}

/// Find the argument at `path`/`id` and change it, or leave `cmd` alone
/// when there is none. `true` in the second place when it was found.
fn at(
    cmd: Command,
    path: &[&str],
    id: &str,
    f: &dyn Fn(clap::Arg) -> clap::Arg,
) -> (Command, bool) {
    match path.split_first() {
        Some((first, rest)) => {
            if cmd.find_subcommand(first).is_none() {
                return (cmd, false);
            }
            // `mut_subcommands` for the same reason as `mut_args` below:
            // `mut_subcommand` moves the one it changes to the end of the
            // list, which is the order help and Tab show them in.
            let mut found = false;
            let cmd = cmd.mut_subcommands(|sub| {
                if sub.get_name() != *first {
                    return sub;
                }
                let (sub, f2) = at(sub, rest, id, f);
                found = f2;
                sub
            });
            (cmd, found)
        }
        None => {
            if !cmd.get_arguments().any(|a| a.get_id() == id) {
                return (cmd, false);
            }
            // `mut_args`, not `mut_arg`: the second takes the argument out
            // and pushes it back at the end, which renumbers positionals,
            // so `host attach HOST SESSION` would have read SESSION first.
            (
                cmd.mut_args(|a| if a.get_id() == id { f(a) } else { a }),
                true,
            )
        }
    }
}

/// The command line clap parses, with every completion in [`VALUES`] on it.
/// What `CompleteEnv` builds for each Tab.
pub fn command() -> Command {
    let mut cmd = crate::cli::Cli::command();
    for (path, id, values) in VALUES {
        let words: Vec<&str> = path.split_whitespace().collect();
        let v = *values;
        cmd = at(cmd, &words, id, &move |a| decorate(a, v)).0;
    }
    cmd
}

/// Whether `COMPLETE` names a shell clap_complete knows, by name or by path
/// (`/bin/zsh`). Anything else is somebody else's variable.
pub fn names_a_shell(value: &OsStr) -> bool {
    let stem = Path::new(value)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    clap_complete::env::Shells::builtins()
        .completer(&stem)
        .is_some()
}

/// Answer a completion request and exit, when this run is one; return
/// otherwise. Called first thing in `main`, before anything can print.
///
/// `COMPLETE` is a common word for a variable, so a value that names no shell
/// is left alone and the command runs as usual: a `COMPLETE=1` exported by
/// something else must not turn every `#()` on the bar into an error. And a
/// Tab's errors go nowhere: anything going wrong while candidates are worked
/// out is exit 1 with nothing printed, which every registration reads as no
/// candidates.
pub fn complete_from_env() {
    let Some(shell) = std::env::var_os(VAR) else {
        return;
    };
    if !names_a_shell(&shell) {
        return;
    }
    let current_dir = std::env::current_dir().ok();
    match clap_complete::CompleteEnv::with_factory(command)
        .var(VAR)
        .try_complete(std::env::args_os(), current_dir.as_deref())
    {
        Ok(true) => std::process::exit(0),
        Ok(false) => {}
        Err(_) => std::process::exit(1),
    }
}

/// The shells `completions` prints a registration for.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    /// bash 4.4 or newer
    Bash,
    /// zsh, after compinit
    Zsh,
    /// fish
    Fish,
}

/// The binary the registration calls on each Tab: this one as it was run,
/// made absolute when it was run by a relative path with a directory in it,
/// so a `./target/release/tmux-companion completions zsh` keeps working
/// from another directory. A bare name stays a bare name, found on PATH.
fn completer_path() -> String {
    let arg0 = std::env::args_os()
        .next()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "tmux-companion".into());
    let path = if arg0.components().count() > 1 && arg0.is_relative() {
        std::env::current_dir()
            .map(|d| d.join(&arg0))
            .unwrap_or(arg0)
    } else {
        arg0
    };
    path.to_string_lossy().into_owned()
}

/// `completions SHELL`: the lines that register completion for the shell,
/// the same that `COMPLETE=SHELL tmux-companion` prints.
pub fn registration(shell: Shell) -> String {
    use clap_complete::env::EnvCompleter;
    let completer: &dyn EnvCompleter = match shell {
        Shell::Bash => &clap_complete::env::Bash,
        Shell::Zsh => &clap_complete::env::Zsh,
        Shell::Fish => &clap_complete::env::Fish,
    };
    let mut buf = Vec::new();
    let _ = completer.write_registration(
        VAR,
        "tmux-companion",
        "tmux-companion",
        &completer_path(),
        &mut buf,
    );
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str, about: &str) -> Named {
        Named {
            name: name.into(),
            about: about.into(),
        }
    }

    fn values(c: &[CompletionCandidate]) -> Vec<String> {
        c.iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect()
    }

    fn pane(session: &str, window: u32, index: u32, id: &str, command: &str) -> crate::panes::Pane {
        // The row shape the media tests build panes from.
        let line =
            format!("{session}\t1\tzsh\t0\t{id}\tzsh\t/\t\t1\t1\t1\t0\t0\th\t0\t$1\t\t1\t\t");
        let mut p = crate::panes::parse(&line).remove(0);
        p.session = session.into();
        p.window_index = window;
        p.pane_index = index;
        p.id = id.into();
        p.command = command.into();
        p
    }

    /// Every argument with a set of answers is wired, every free one says
    /// why, and nothing is in neither. An argument added later fails here
    /// until somebody decides how its values complete.
    #[test]
    fn every_argument_has_a_decision() {
        let mut cmd = command();
        cmd.build();
        let mut undecided = Vec::new();
        fn walk(c: &Command, path: &str, undecided: &mut Vec<String>) {
            for a in c.get_arguments() {
                if !a.get_action().takes_values() {
                    continue;
                }
                let id = a.get_id().as_str();
                let enumerated = !a.get_possible_values().is_empty();
                let wired = a.get::<ArgValueCompleter>().is_some()
                    || matches!(
                        a.get_value_hint(),
                        ValueHint::DirPath | ValueHint::FilePath | ValueHint::AnyPath
                    );
                let free = FREE.iter().any(|(p, i, _)| *p == path && *i == id);
                if !(enumerated || wired || free) {
                    undecided.push(format!("{path} {id}"));
                }
            }
            for s in c.get_subcommands() {
                let sub = if path.is_empty() {
                    s.get_name().to_string()
                } else {
                    format!("{path} {}", s.get_name())
                };
                walk(s, &sub, undecided);
            }
        }
        walk(&cmd, "", &mut undecided);
        assert!(
            undecided.is_empty(),
            "no completion and no line in FREE for: {undecided:?}"
        );
    }

    /// A row naming a command or an argument that is not there is a rename
    /// nobody followed, and the completion it meant to give is gone.
    #[test]
    fn every_row_names_an_argument_that_exists() {
        let noop: &dyn Fn(clap::Arg) -> clap::Arg = &|a| a;
        let rows = VALUES
            .iter()
            .map(|(p, i, _)| (*p, *i))
            .chain(FREE.iter().map(|(p, i, _)| (*p, *i)));
        for (path, id) in rows {
            let words: Vec<&str> = path.split_whitespace().collect();
            let (_, found) = at(crate::cli::Cli::command(), &words, id, noop);
            assert!(found, "no argument {id} on `{path}`");
        }
    }

    /// Wiring the completions changes no argument's place: every command
    /// lists the same ids in the same order as the bare parser does.
    #[test]
    fn wiring_keeps_every_argument_in_its_place() {
        fn ids(c: &Command, path: &str, out: &mut Vec<String>) {
            let mine: Vec<&str> = c.get_arguments().map(|a| a.get_id().as_str()).collect();
            out.push(format!("{path}: {}", mine.join(" ")));
            for s in c.get_subcommands() {
                ids(s, &format!("{path} {}", s.get_name()), out);
            }
        }
        let (mut bare, mut wired) = (Vec::new(), Vec::new());
        ids(&crate::cli::Cli::command(), "", &mut bare);
        ids(&command(), "", &mut wired);
        assert_eq!(bare, wired);
    }

    /// No argument is in both tables, which would leave its reader unsure
    /// which one is true.
    #[test]
    fn no_argument_is_both_completed_and_free() {
        for (p, i, _) in VALUES {
            assert!(
                !FREE.iter().any(|(fp, fi, _)| fp == p && fi == i),
                "{p} {i} is in VALUES and FREE"
            );
        }
    }

    #[test]
    fn the_colour_names_are_the_theme_module_s() {
        assert_eq!(
            COLOUR_NAMES.to_vec(),
            crate::theme::colour_names().collect::<Vec<_>>()
        );
    }

    #[test]
    fn sessions_come_once_each_with_their_window_count() {
        let panes = [
            pane("api", 1, 0, "%1", "nvim"),
            pane("api", 1, 1, "%2", "zsh"),
            pane("api", 2, 0, "%3", "zsh"),
            pane("web", 1, 0, "%4", "zsh"),
        ];
        assert_eq!(
            sessions_from(&panes),
            vec![named("api", "2 windows"), named("web", "1 window")]
        );
    }

    #[test]
    fn a_pane_is_said_by_where_it_is_and_what_it_runs() {
        let panes = [pane("api", 1, 0, "%7", "nvim")];
        assert_eq!(panes_from(&panes), vec![named("%7", "api:1.0 nvim")]);
    }

    #[test]
    fn matching_keeps_order_drops_repeats_and_filters_by_prefix() {
        let rows = [
            named("web", ""),
            named("api", "2 windows"),
            named("api", "in the newest snapshot"),
            named("apps", ""),
        ];
        let got = matching(&rows, "ap");
        assert_eq!(values(&got), ["api", "apps"]);
        assert_eq!(
            got[0].get_help().map(|h| h.to_string()),
            Some("2 windows".into())
        );
        assert!(got[1].get_help().is_none());
    }

    #[test]
    fn configured_hosts_stand_in_for_a_daemon_that_is_down() {
        let rows = host_rows(None, &["vm".into()]);
        assert_eq!(rows, vec![named("vm", "in config.toml")]);
    }

    #[test]
    fn the_daemon_s_hosts_come_first_and_config_fills_the_rest() {
        let facts = Facts {
            hosts: vec![HostFacts {
                name: "vm".into(),
                about: "link up".into(),
                sessions: vec![],
            }],
            ..Facts::default()
        };
        let rows = host_rows(Some(&facts), &["vm".into(), "dots".into()]);
        assert_eq!(
            rows,
            vec![named("vm", "link up"), named("dots", "in config.toml")]
        );
    }

    #[test]
    fn media_open_offers_hosts_with_a_colon_and_nothing_after_one() {
        let hosts = [named("vm", "link up"), named("dots", "")];
        assert_eq!(values(&host_prefixes(&hosts, "")), ["vm:", "dots:"]);
        assert_eq!(values(&host_prefixes(&hosts, "v")), ["vm:"]);
        assert!(host_prefixes(&hosts, "vm:~/").is_empty());
    }

    #[test]
    fn the_host_is_the_first_word_after_the_action() {
        let line = |s: &str| -> Vec<String> { s.split_whitespace().map(String::from).collect() };
        assert_eq!(
            host_on_line(&line("tmux-companion host attach vm")),
            Some("vm".into())
        );
        assert_eq!(
            host_on_line(&line("tmux-companion host attach --dir /srv vm")),
            Some("vm".into())
        );
        assert_eq!(
            host_on_line(&line("tmux-companion host attach --create vm")),
            Some("vm".into())
        );
        assert_eq!(host_on_line(&line("tmux-companion host kill")), None);
        assert_eq!(host_on_line(&line("tmux-companion hosts")), None);
    }

    #[test]
    fn the_newest_stamp_says_so() {
        let rows = stamp_rows(&["20261217T133606".into(), "20261217T120000".into()]);
        assert_eq!(
            rows,
            vec![
                named("20261217T133606", "newest"),
                named("20261217T120000", "")
            ]
        );
    }

    #[test]
    fn a_known_directory_matches_as_typed_with_or_without_a_tilde() {
        let dirs = ["/Users/me/src/api".to_string(), "/srv/web".to_string()];
        let names = |typed: &str| -> Vec<String> {
            matching_dirs(&dirs, typed, "/Users/me", "project")
                .into_iter()
                .map(|n| n.name)
                .collect()
        };
        assert_eq!(names(""), ["/Users/me/src/api", "/srv/web"]);
        assert_eq!(names("/s"), ["/srv/web"]);
        assert_eq!(names("~/s"), ["~/src/api"]);
        assert_eq!(names("~"), ["~/src/api"]);
    }

    #[test]
    fn dirs_from_the_daemon_s_answers_come_once_and_capped() {
        let a = "/a\n/b\n";
        let b = "/b\n/c\n\n";
        assert_eq!(dirs_from([a, b].into_iter()), ["/a", "/b", "/c"]);
        let many: String = (0..MAX_DIRS + 10).map(|i| format!("/d{i}\n")).collect();
        assert_eq!(dirs_from([many.as_str()].into_iter()).len(), MAX_DIRS);
    }

    #[test]
    fn fixed_lists_filter_by_what_was_typed() {
        let got = candidates(Values::Words(CLICK_RANGES), OsStr::new("ag"));
        assert_eq!(values(&got), ["agents"]);
    }

    #[test]
    fn no_description_carries_a_glyph() {
        let panes = [pane("api", 1, 0, "%1", "nvim")];
        let facts = Facts {
            sessions: sessions_from(&panes),
            panes: panes_from(&panes),
            ..Facts::default()
        };
        for n in facts.sessions.iter().chain(&facts.panes) {
            assert!(n.about.is_ascii(), "{n:?}");
        }
    }

    #[test]
    fn only_a_shell_s_name_turns_completion_on() {
        for yes in ["bash", "zsh", "fish", "/bin/zsh", "/usr/local/bin/bash"] {
            assert!(names_a_shell(OsStr::new(yes)), "{yes}");
        }
        for no in ["", "0", "1", "true", "yes", "done"] {
            assert!(!names_a_shell(OsStr::new(no)), "{no}");
        }
    }

    #[test]
    fn each_registration_names_the_variable_and_the_binary() {
        for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
            let script = registration(shell);
            assert!(script.contains(VAR), "{shell:?}: {script}");
            assert!(script.contains("tmux-companion"), "{shell:?}: {script}");
        }
    }
}
