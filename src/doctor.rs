//! `tmux-companion doctor`: the first thing to ask for on an issue from a
//! stranger.
//!
//! Everything here is a question somebody would otherwise be asked one at a
//! time over three days: which binary, which daemon, which socket, which
//! config, which tmux, which glyphs.
//!
//! The last section reads tmux's own options and says which ones cost
//! something as they are set. `tmux-plugins/tmux-sensible` is where most
//! people got those settings from, by having a plugin set them, and it has
//! not been pushed since April 2024. Nothing is set from here: each line
//! names the option, what it costs, and the line for tmux.conf, and whether
//! to add it is for whoever owns the file.

use std::fmt::Write as _;

/// Gather the report and print it.
pub async fn run() -> anyhow::Result<()> {
    print!(
        "{}",
        report_in(&crate::picker::Paint::for_stdout(false)).await
    );
    Ok(())
}

/// The report, as a string, so a test can read it without capturing stdout.
pub async fn report() -> String {
    report_in(&crate::picker::Paint::plain()).await
}

/// The report, painted: the section names in the accent, the names of the
/// lines in grey so the values are what the eye reads, and health in the
/// colour it would be on the bar. Plain, it is [`report`] exactly, which is
/// what gets pasted into an issue.
pub async fn report_in(paint: &crate::picker::Paint) -> String {
    use crate::picker::Tone;
    let mut out = String::new();
    let line = |out: &mut String, name: &str, value: String, tone: Tone| {
        let _ = writeln!(
            out,
            "  {}{}",
            paint.ink(&format!("{name:<14}"), Tone::Dim),
            paint.ink(&value, tone)
        );
    };

    let _ = writeln!(
        out,
        "{}",
        paint.heading(
            crate::tmux::icons::SETUP,
            &format!("tmux-companion {}", crate::proto::build_id())
        )
    );
    line(&mut out, "binary", current_exe(), Tone::Plain);
    line(&mut out, "daemon", daemon_state().await, Tone::Plain);
    line(&mut out, "socket", socket_state(), Tone::Plain);
    line(&mut out, "config", config_state(), Tone::Plain);
    line(&mut out, "glyphs", glyph_state(), Tone::Plain);
    for (i, value) in branch_icons_state().into_iter().enumerate() {
        line(
            &mut out,
            if i == 0 { "branch icons" } else { "" },
            value,
            Tone::Plain,
        );
    }
    line(&mut out, "state dir", state_dir_state(), Tone::Plain);
    line(&mut out, "daemon log", log_state(), Tone::Plain);
    line(&mut out, "sessions", sessions_state(), Tone::Plain);
    line(&mut out, "autosave", autosave_state(), Tone::Plain);
    line(&mut out, "key routing", key_routing_state(), Tone::Plain);
    let health = health_state().await;
    let tone = if health == "ok" {
        Tone::Ok
    } else {
        Tone::Waiting
    };
    line(&mut out, "health", health, tone);
    line(&mut out, "bar", bar_state(), Tone::Plain);
    line(&mut out, "setup", setup_state().await, Tone::Plain);
    line(&mut out, "hosts", crate::hosts::doctor_state(), Tone::Plain);
    line(&mut out, "tmux", tmux_version(), Tone::Plain);
    line(&mut out, "platform", platform(), Tone::Plain);
    out.push_str(&options_section_in(
        tmux_options().as_ref(),
        hosts_listed_in().as_deref(),
        paint,
    ));
    out
}

/// One thing about tmux's own options that is worth changing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    /// The option and the value it has.
    pub found: String,
    /// What that costs.
    pub why: String,
    /// The line for tmux.conf.
    pub fix: &'static str,
}

/// tmux's options by name, quotes taken off the values.
pub fn parse_options(text: &str) -> std::collections::HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (name, value) = l.trim().split_once(' ')?;
            Some((
                name.to_string(),
                value
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string(),
            ))
        })
        .collect()
}

/// The advice only a machine with hosts needs: a copy made inside a mirror
/// session is the host's tmux writing OSC 52 into the mirror's pane, and
/// with `set-clipboard external`, tmux's default, this machine's tmux drops
/// what a program in a pane writes. `None` without hosts, or with it on.
pub fn mirror_advice(
    options: &std::collections::HashMap<String, String>,
    has_hosts: bool,
) -> Option<Advice> {
    let value = options.get("set-clipboard")?;
    (has_hosts && value != "on").then(|| Advice {
        found: format!("set-clipboard {value}"),
        why: "a copy made in a mirror session stays on the host: the host's tmux sends it \
              to this one, which drops what a program in a pane sends"
            .to_string(),
        fix: "set -s set-clipboard on",
    })
}

/// What is worth changing in a set of options.
///
/// An option that is not there is an older tmux that doesn't have it, and
/// gets no line. A number that doesn't parse gets none either: the point is
/// advice somebody can trust, and a guess about a value this couldn't read
/// isn't that.
pub fn advice(options: &std::collections::HashMap<String, String>) -> Vec<Advice> {
    let get = |name: &str| options.get(name).map(String::as_str);
    let number = |name: &str| get(name).and_then(|v| v.parse::<u64>().ok());
    let mut out = Vec::new();
    let mut say = |found: String, why: String, fix: &'static str| {
        out.push(Advice { found, why, fix });
    };

    if let Some(ms) = number("escape-time").filter(|ms| *ms > 50) {
        say(
            format!("escape-time {ms}"),
            format!("Esc waits {ms} ms before the program in the pane sees it"),
            "set -s escape-time 10",
        );
    }
    if let Some(lines) = number("history-limit").filter(|l| *l <= 2000) {
        say(
            format!("history-limit {lines}"),
            format!(
                "a pane keeps {lines} lines, one long build, and `search` reads only what is kept"
            ),
            "set -g history-limit 50000",
        );
    }
    if let Some(ms) = number("display-time").filter(|ms| *ms < 2000) {
        say(
            format!("display-time {ms}"),
            format!("a message stays {ms} ms, and that is where notify and the nudges speak"),
            "set -g display-time 4000",
        );
    }
    match number("status-interval") {
        Some(0) => say(
            "status-interval 0".to_string(),
            "the bar is redrawn only when something else redraws it".to_string(),
            "set -g status-interval 1",
        ),
        Some(secs) if secs > 5 => say(
            format!("status-interval {secs}"),
            format!("the bar is {secs} s old by the time it is redrawn, the net rate with it"),
            "set -g status-interval 1",
        ),
        _ => {}
    }
    if get("focus-events") == Some("off") {
        say(
            "focus-events off".to_string(),
            "an editor in a pane isn't told when you come back to it, so it can't reread a file, \
             and the chunk clock can't tell you've gone to another app"
                .to_string(),
            "set -s focus-events on",
        );
    }
    if let Some(term) = get("default-terminal").filter(|t| !t.contains("256color")) {
        say(
            format!("default-terminal {term}"),
            "programs in a pane are told the terminal has 8 colours".to_string(),
            "set -s default-terminal \"screen-256color\"",
        );
    }
    if get("set-clipboard") == Some("off") {
        say(
            "set-clipboard off".to_string(),
            "a copy never reaches the terminal's clipboard, which over ssh is the only one"
                .to_string(),
            "set -s set-clipboard external",
        );
    }
    if get("monitor-bell") == Some("off") {
        say(
            "monitor-bell off".to_string(),
            "an agent that rings the bell when it asks isn't seen asking".to_string(),
            "set -gw monitor-bell on",
        );
    }
    if get("mouse") == Some("off") {
        say(
            "mouse off".to_string(),
            "a click on a segment of the bar does nothing, if you wanted it to".to_string(),
            "set -g mouse on",
        );
    }
    out
}

/// The config file that lists hosts, or `None` when no config lists any.
///
/// Read here, by the report, rather than inside the options section, so the
/// section depends only on what it is given and its tests don't see whatever
/// config the machine running them has.
fn hosts_listed_in() -> Option<String> {
    match crate::config::load() {
        Ok((config, source)) if !config.hosts.is_empty() => Some(source.to_string()),
        _ => None,
    }
}

/// The options section of the report.
///
/// `None` is a tmux that would not answer, which outside a server is the
/// ordinary case and gets one line saying so. `hosts_in` is the config file
/// that lists hosts: it adds the mirror clipboard advice, and the advice
/// names the file, so the line can be traced to the setting behind it.
pub fn options_section(
    options: Option<&std::collections::HashMap<String, String>>,
    hosts_in: Option<&str>,
) -> String {
    options_section_in(options, hosts_in, &crate::picker::Paint::plain())
}

/// The options section, painted: what is set now in amber, because it is the
/// thing costing you, and the line that fixes it in bold, because it is the
/// thing you would copy.
pub fn options_section_in(
    options: Option<&std::collections::HashMap<String, String>>,
    hosts_in: Option<&str>,
    paint: &crate::picker::Paint,
) -> String {
    use crate::picker::Tone;
    let mut out = paint.heading(crate::tmux::icons::PANE, "tmux options");
    out.push('\n');
    let Some(options) = options else {
        out.push_str(&format!(
            "  {}\n",
            paint.ink("no tmux server to ask", Tone::Dim)
        ));
        return out;
    };
    let mut advice = advice(options);
    // `off` already has its own line; this one is about `external`.
    if options.get("set-clipboard").map(String::as_str) != Some("off") {
        advice.extend(mirror_advice(options, hosts_in.is_some()).map(|mut a| {
            if let Some(path) = hosts_in {
                a.why.push_str(&format!("; hosts are listed in {path}"));
            }
            a
        }));
    }
    if advice.is_empty() {
        out.push_str(&format!(
            "  {}\n",
            paint.ink("nothing to suggest", Tone::Ok)
        ));
        return out;
    }
    let width = advice.iter().map(|a| a.found.len()).max().unwrap_or(0);
    for a in &advice {
        let _ = writeln!(
            out,
            "  {}  {}",
            paint.ink(&format!("{:<width$}", a.found), Tone::Waiting),
            a.why
        );
        let _ = writeln!(out, "  {:<width$}  {}", "", paint.ink(a.fix, Tone::Strong));
    }
    out
}

/// The server, session and window options of the running tmux.
fn tmux_options() -> Option<std::collections::HashMap<String, String>> {
    let mut all = String::new();
    for scope in ["-s", "-g", "-gw"] {
        let out = crate::tmux::command_sync()
            .args(["show-options", scope])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        all.push_str(&String::from_utf8_lossy(&out.stdout));
        all.push('\n');
    }
    Some(parse_options(&all))
}

fn current_exe() -> String {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|e| format!("unknown ({e})"))
}

/// Ask the running daemon what build it is, without starting one or replacing
/// one.
///
/// Deliberately not `client::send`: that starts a daemon when none answers and
/// replaces one from an older build. Both are wrong here, because "what is
/// running" is the question and a diagnostic that changes the answer while
/// reading it is not a diagnostic.
async fn daemon_state() -> String {
    let sock = crate::client::sock_path();
    let Ok(_) = tokio::net::UnixStream::connect(&sock).await else {
        return "not running".to_string();
    };
    match crate::client::send_once(&crate::proto::Request::raw("noop", serde_json::Value::Null))
        .await
    {
        Ok(r) if r.version.is_empty() => "running, from a build too old to say which".to_string(),
        Ok(r) if r.version == crate::proto::build_id() => {
            format!("running, {} (this one)", r.version)
        }
        Ok(r) => format!(
            "running, {} (this binary is {}); run tmux-companion restart",
            r.version,
            crate::proto::build_id()
        ),
        Err(e) => format!("running but not answering: {e}; run tmux-companion restart"),
    }
}

fn socket_state() -> String {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let sock = crate::client::sock_path();
    let path = sock.display().to_string();
    match std::fs::metadata(&sock) {
        Ok(m) => {
            let mode = m.permissions().mode() & 0o777;
            let us = nix::unistd::getuid().as_raw();
            // Said as who rather than as the number: root is the case worth
            // naming, a daemon somebody started under sudo, and a uid written
            // out is what code scanning flags as logged identity data.
            let owner = if m.uid() == us {
                "yours"
            } else if m.uid() == 0 {
                "owned by root, NOT yours"
            } else {
                "owned by another user, NOT yours"
            };
            format!("{path} (mode {mode:04o}, {owner})")
        }
        Err(_) => format!("{path} (absent)"),
    }
}

fn config_state() -> String {
    match crate::config::load() {
        Ok((config, source)) => {
            let note = match &source {
                crate::config::Source::File(path) if edited_after_daemon_started(path) => {
                    " (changed after the daemon started; run tmux-companion restart)"
                }
                _ => "",
            };
            // What `config check` would call out, here too, since doctor
            // is what gets pasted into an issue.
            let mut said = format!("{source}{note}");
            for d in crate::config::deprecations(&config) {
                said.push_str("; ");
                said.push_str(&d);
            }
            said
        }
        Err(e) => format!("{} — BROKEN: {}", e.path.display(), e.message),
    }
}

/// Whether the config file was written after the running daemon read it.
///
/// The daemon reads config.toml once at startup and holds it, so a file that
/// parses and has been edited since is the one state where `config check`
/// says ok and the bar still draws yesterday's settings. The daemon's start
/// is the mtime of the marker the sessions timer writes when it comes up;
/// no marker means no daemon to be behind.
fn edited_after_daemon_started(config: &std::path::Path) -> bool {
    let Some(dir) = crate::server::state_dir() else {
        return false;
    };
    let marker = crate::sessions::timer::marker_path_in(&dir);
    newer_than(mtime(config), mtime(&marker))
}

/// A file's modification time, or nothing when it cannot be read.
fn mtime(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// `file` was written after `daemon_start`, when both are known.
///
/// Missing on either side is "no", because the answer is a nudge to restart
/// and a nudge on a machine with no daemon running is noise.
fn newer_than(
    file: Option<std::time::SystemTime>,
    daemon_start: Option<std::time::SystemTime>,
) -> bool {
    match (file, daemon_start) {
        (Some(f), Some(d)) => f > d,
        _ => false,
    }
}

fn glyph_state() -> String {
    let Ok((config, _)) = crate::config::load() else {
        return "unknown, the config does not parse".to_string();
    };
    let map = crate::config::GlyphMap::new(&config.glyphs);
    let preset = match config.glyphs.preset {
        crate::config::Preset::NerdFontV3 => "nerd-font-v3 (needs a patched font)",
        crate::config::Preset::Ascii => "ascii",
    };
    if map.is_identity() {
        format!("{preset}, no overrides")
    } else {
        format!("{preset}, {} substitutions", config.glyphs.icons.len())
    }
}

/// Whether the branch-prefix lookup is on, and what it has picked, one line
/// each, so a pick can be copied into the config from here.
fn branch_icons_state() -> Vec<String> {
    let Ok((config, _)) = crate::config::load() else {
        return vec!["unknown, the config does not parse".to_string()];
    };
    if !config.git.branch_icon_matching {
        return vec!["glyph-name lookup off, [git] branch_icon_matching = false".to_string()];
    }
    if config.glyphs.preset == crate::config::Preset::Ascii {
        return vec!["glyph-name lookup off under the ascii preset".to_string()];
    }
    match crate::branch_icons::picks_path() {
        Some(file) => crate::branch_icons::doctor_lines(&file),
        None => vec!["no state directory, picks are not kept".to_string()],
    }
}

/// The daemon log and its last line, which is the failure somebody is here
/// about more often than not.
fn log_state() -> String {
    let Some(path) = crate::server::daemon_log_path() else {
        return "nowhere, no state directory".to_string();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.lines().rev().find(|l| !l.trim().is_empty()) {
            Some(last) => format!("{} (last: {})", path.display(), last.trim()),
            None => format!("{} (empty)", path.display()),
        },
        Err(_) => format!("{} (not written yet)", path.display()),
    }
}

/// Whether `[sessions]` snapshots on a timer, and when the last one was.
fn sessions_state() -> String {
    let Ok((config, _)) = crate::config::load() else {
        return "unknown, the config does not parse".to_string();
    };
    use crate::config::SessionsAutosave as A;
    let timer = match config.sessions.autosave {
        A::Off => "autosave off".to_string(),
        A::Interval => format!("autosave every {}s", config.sessions.interval_secs),
        A::Cron => format!("autosave on cron {}", config.sessions.cron),
    };
    let last = crate::server::state_dir()
        .and_then(|d| crate::sessions::store::last_stamp_in(&d))
        .map(|s| format!("last snapshot {s}"))
        .unwrap_or_else(|| "no snapshot yet".to_string());
    format!("{timer}, {last}")
}

/// The deprecated `[autosave]` timer, named here because it is the one whose
/// failures went unseen for a day.
fn autosave_state() -> String {
    let Ok((config, _)) = crate::config::load() else {
        return "unknown, the config does not parse".to_string();
    };
    if !config.autosave.enabled {
        return "[autosave] off".to_string();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let script = config.autosave.script_path(&home);
    let script_state = if script.exists() {
        "present"
    } else {
        "MISSING"
    };
    format!(
        "[autosave] on (deprecated) every {}s, {}; script {} ({script_state})",
        config.autosave.interval_secs,
        crate::tasks::last_save(),
        script.display()
    )
}

/// Whether `keys route` is on, whether this tmux can do it, and how many root
/// keys carry a wrapper right now.
fn key_routing_state() -> String {
    use crate::keyroute::route;
    let Ok((config, _)) = crate::config::load() else {
        return "unknown, the config does not parse".to_string();
    };
    let wrapped = crate::tmux::command_sync()
        .arg("list-keys")
        .output()
        .map(|o| {
            route::parse_listing(&String::from_utf8_lossy(&o.stdout))
                .iter()
                .filter(|b| b.table == "root" && route::is_wrapper(&b.command))
                .count()
        })
        .unwrap_or(0);
    let version = crate::tmux::command_sync()
        .arg("-V")
        .output()
        .ok()
        .and_then(|o| route::tmux_version(&String::from_utf8_lossy(&o.stdout)));
    key_routing_line(config.keys.route, config.keys.hold_ms, version, wrapped)
}

/// The words for `key_routing_state`.
pub fn key_routing_line(
    on: bool,
    hold_ms: u64,
    version: Option<(u32, u32)>,
    wrapped: usize,
) -> String {
    let (major, minor) = crate::keyroute::route::MIN_TMUX;
    match (on, wrapped) {
        (false, 0) => "[keys] route off".to_string(),
        (false, n) => format!("[keys] route off, but {n} keys are still wrapped; run `keys route` to put them back"),
        (true, _) if version.is_none_or(|v| v < (major, minor)) => {
            format!("[keys] route on, but it needs tmux {major}.{minor}; nothing is wrapped")
        }
        (true, 0) => "[keys] route on, nothing wrapped yet; is `run-shell \"tmux-companion keys route\"` the last line of tmux.conf?".to_string(),
        (true, n) => format!("[keys] route on, {n} keys wrapped, hold {hold_ms} ms"),
    }
}

/// What the health mark would say, asked of the running daemon.
///
/// The daemon holds the two things a client cannot see: when it started and
/// which timer last failed. A daemon that is not there has no health to
/// report, and a daemon too old to answer `__health` says so.
async fn health_state() -> String {
    let sock = crate::client::sock_path();
    let Ok(_) = tokio::net::UnixStream::connect(&sock).await else {
        return "no daemon to ask".to_string();
    };
    match crate::client::send_once(&crate::proto::Request::raw(
        "__health",
        serde_json::Value::Null,
    ))
    .await
    {
        Ok(r) if r.error.is_some() => "the daemon predates the health check".to_string(),
        Ok(r) if r.output.trim().is_empty() => "ok".to_string(),
        Ok(r) => health_line(&r.output),
        Err(e) => format!("not answering: {e}"),
    }
}

/// The reasons on one line, ending on the command that forgets a failure
/// when one of them is a failure.
///
/// The other reasons already end on what to run, and a failure had nothing:
/// the mark stayed for its hour whether or not anybody had read it.
fn health_line(reasons: &str) -> String {
    let mut line = reasons.lines().collect::<Vec<_>>().join("; ");
    if reasons.lines().any(|r| r.starts_with("a timer failed")) {
        line.push_str("; tmux-companion health ack forgets a failure");
    }
    line
}

/// How many of the things `setup` lists are open, by the same rules it uses.
async fn setup_state() -> String {
    let (open, total) = crate::setup::count().await;
    crate::setup::doctor_line(open, total)
}

fn state_dir_state() -> String {
    let Some(dir) = crate::server::state_dir() else {
        return "unknown, neither XDG_STATE_HOME nor HOME is set".to_string();
    };
    let last_error = dir.join("last-error");
    match std::fs::read_to_string(&last_error) {
        Ok(text) if !text.trim().is_empty() => format!(
            "{} (last config error: {})",
            dir.display(),
            text.lines().next().unwrap_or("").trim()
        ),
        _ => dir.display().to_string(),
    }
}

/// Push or call, and why, worked out the way the daemon works it out.
fn bar_state() -> String {
    let mode = crate::cli::config_or_default().bar.mode;
    let status_right = tmux_options()
        .and_then(|o| o.get("status-right").cloned())
        .unwrap_or_default();
    let tmux_v = crate::tmux::command_sync()
        .arg("-V")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    crate::push::describe(mode, &crate::push::decide(mode, &status_right, &tmux_v))
}

fn tmux_version() -> String {
    match crate::tmux::command_sync().arg("-V").output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Ok(_) => "installed, but `tmux -V` failed".to_string(),
        Err(_) => "not found on PATH".to_string(),
    }
}

fn platform() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_routing_says_what_is_on_and_what_is_wrapped() {
        assert_eq!(
            key_routing_line(false, 170, Some((3, 7)), 0),
            "[keys] route off"
        );
        assert!(key_routing_line(false, 170, Some((3, 7)), 2).contains("still wrapped"));
        assert!(key_routing_line(true, 170, Some((3, 4)), 0).contains("needs tmux 3.5"));
        assert!(key_routing_line(true, 170, Some((3, 7)), 0).contains("last line of tmux.conf"));
        assert_eq!(
            key_routing_line(true, 200, Some((3, 7)), 5),
            "[keys] route on, 5 keys wrapped, hold 200 ms"
        );
    }

    #[test]
    fn the_health_line_names_ack_only_when_something_failed() {
        let failed = "a timer failed: sessions autosave: disk full\nconfig.toml changed";
        let line = health_line(failed);
        assert!(line.starts_with("a timer failed: sessions"), "{line}");
        assert!(line.ends_with("health ack forgets a failure"), "{line}");
        let state = health_line("quiet for 40m");
        assert_eq!(state, "quiet for 40m");
    }

    #[tokio::test]
    async fn the_report_answers_every_question_it_promises() {
        let r = report().await;
        for line in [
            "binary",
            "daemon",
            "socket",
            "config",
            "glyphs",
            "branch icons",
            "state dir",
            "setup",
            "tmux",
            "platform",
        ] {
            assert!(r.contains(line), "`{line}` missing from:\n{r}");
        }
    }

    /// What a tmux 3.7 started with no config answers.
    const DEFAULTS: &str = "default-terminal tmux-256color\nescape-time 10\n\
                            focus-events off\nset-clipboard external\n\
                            display-time 750\nhistory-limit 2000\nmouse off\n\
                            status-interval 15\nmonitor-bell on\n";

    /// What tmux-sensible would have left behind, and the examples here.
    const TUNED: &str = "default-terminal \"screen-256color\"\nescape-time 0\n\
                         focus-events on\nset-clipboard external\n\
                         display-time 4000\nhistory-limit 50000\nmouse on\n\
                         status-interval 1\nmonitor-bell on\n";

    #[test]
    fn a_bare_tmux_gets_a_line_for_each_default_that_costs_something() {
        let got = advice(&parse_options(DEFAULTS));
        let found: Vec<&str> = got.iter().map(|a| a.found.as_str()).collect();
        assert_eq!(
            found,
            vec![
                "history-limit 2000",
                "display-time 750",
                "status-interval 15",
                "focus-events off",
                "mouse off",
            ]
        );
        let history = &got[0];
        assert!(history.why.contains("2000 lines"), "{history:?}");
        assert_eq!(history.fix, "set -g history-limit 50000");
    }

    #[test]
    fn a_tuned_tmux_gets_nothing_and_the_section_says_so() {
        let options = parse_options(TUNED);
        assert!(advice(&options).is_empty());
        assert_eq!(
            options_section(Some(&options), None),
            "tmux options\n  nothing to suggest\n"
        );
        assert_eq!(
            options_section(None, None),
            "tmux options\n  no tmux server to ask\n"
        );
    }

    #[test]
    fn a_tuned_tmux_with_hosts_gets_the_clipboard_line_naming_the_config() {
        let got = options_section(
            Some(&parse_options(TUNED)),
            Some("/Users/me/.config/tmux-companion/config.toml"),
        );
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines.len(), 3, "{got}");
        assert!(
            lines[1].starts_with("  set-clipboard external  a copy made in a mirror session"),
            "{got}"
        );
        assert!(
            lines[1]
                .ends_with("; hosts are listed in /Users/me/.config/tmux-companion/config.toml"),
            "{got}"
        );
        assert_eq!(lines[2].trim(), "set -s set-clipboard on");
    }

    #[test]
    fn the_thresholds_sit_where_the_advice_says() {
        let one = |line: &str| advice(&parse_options(line));
        assert!(one("escape-time 50").is_empty());
        assert_eq!(one("escape-time 500")[0].fix, "set -s escape-time 10");
        assert!(one("history-limit 2001").is_empty());
        assert!(one("display-time 2000").is_empty());
        assert!(one("status-interval 5").is_empty());
        assert!(one("status-interval 0")[0].why.contains("only when"));
        assert_eq!(one("default-terminal screen").len(), 1);
        assert!(one("default-terminal xterm-256color").is_empty());
        assert_eq!(one("set-clipboard off").len(), 1);
        assert_eq!(one("monitor-bell off").len(), 1);
    }

    #[test]
    fn an_option_this_tmux_lacks_or_a_value_nobody_can_read_gets_no_line() {
        assert!(advice(&parse_options("")).is_empty());
        let ext = parse_options("set-clipboard external");
        assert_eq!(
            mirror_advice(&ext, true).map(|a| a.fix),
            Some("set -s set-clipboard on")
        );
        assert_eq!(mirror_advice(&ext, false), None, "no hosts, no mirrors");
        assert_eq!(
            mirror_advice(&parse_options("set-clipboard on"), true),
            None
        );
        assert!(advice(&parse_options("escape-time soon\nhistory-limit\n")).is_empty());
    }

    #[test]
    fn the_section_lines_the_fix_up_under_the_reason() {
        let got = options_section(Some(&parse_options("escape-time 500\nmouse off\n")), None);
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines[0], "tmux options");
        assert_eq!(
            lines[1],
            "  escape-time 500  Esc waits 500 ms before the program in the pane sees it"
        );
        assert_eq!(lines[2], "                   set -s escape-time 10");
        assert!(lines[3].starts_with("  mouse off        "), "{got}");
    }

    #[test]
    fn a_config_edited_after_the_daemon_started_is_newer_and_nothing_else_is() {
        use std::time::{Duration, SystemTime};
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let later = start + Duration::from_secs(60);
        assert!(newer_than(Some(later), Some(start)));
        assert!(!newer_than(Some(start), Some(later)));
        assert!(!newer_than(Some(start), Some(start)));
        // No daemon, or no file: nothing to nudge about.
        assert!(!newer_than(Some(later), None));
        assert!(!newer_than(None, Some(start)));
    }

    #[test]
    fn the_platform_line_is_this_platform() {
        let p = platform();
        assert!(p.contains(std::env::consts::OS), "{p}");
        assert!(p.contains(std::env::consts::ARCH), "{p}");
    }

    #[test]
    fn the_socket_line_says_absent_rather_than_erroring() {
        // SAFETY: single-threaded test, and the variable is restored below.
        let previous = std::env::var_os("TMUX_COMPANION_SOCK");
        unsafe { std::env::set_var("TMUX_COMPANION_SOCK", "/tmp/tc-doctor-absent.sock") };
        let _ = std::fs::remove_file("/tmp/tc-doctor-absent.sock");
        assert!(socket_state().contains("absent"), "{}", socket_state());
        match previous {
            Some(v) => unsafe { std::env::set_var("TMUX_COMPANION_SOCK", v) },
            None => unsafe { std::env::remove_var("TMUX_COMPANION_SOCK") },
        }
    }
}
