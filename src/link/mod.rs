//! The link to another host's daemon: Cap'n Proto RPC over the stdin and
//! stdout of one host command, `ssh vm` running `tmux-companion bridge`.
//!
//! `bridge` is the host's half, `conn` opens one link and asks it things,
//! `manager` keeps one link per host up when something needs it, and `cache`
//! keeps each host's last answer on disk. The schema is `schema/link.capnp`
//! and docs/dev/design-remote-sessions.md is the design.
//!
//! Everything the host sends is untrusted: [`clean`] runs over every string
//! that arrives and [`MAX_SESSIONS`] caps every list, on the local side, before
//! anything stores or prints it.

pub mod bridge;
pub mod cache;
pub mod conn;
pub mod manager;
pub mod mirror;

use serde::{Deserialize, Serialize};

use crate::link_capnp;

/// The schema's number, said in the hello. Bumped only for a change an
/// older end would misread, which adding a field or a method is not.
pub const PROTOCOL: u16 = 1;

/// Every method this build's bridge answers, in the schema's order.
///
/// `dirs`, then `watch` and `ping`, came after the first bridges shipped.
/// None needed a new protocol number: an older bridge's hello doesn't list
/// them, so the local side never asks that host for them (it polls instead
/// of watching), and `hosts` says the host's bridge lacks them.
pub const METHODS: &[&str] = &[
    "hello", "sessions", "segments", "inbox", "dirs", "watch", "ping", "read", "open",
];

/// The remote command the link appends to a host's argv. One argument, a
/// shell line, because ssh joins its arguments into one for the remote shell.
pub const BRIDGE_LINE: &str = "tmux-companion bridge";

/// The most sessions taken from one answer; the rest are dropped.
pub const MAX_SESSIONS: usize = 500;

/// The most directories taken from one `dirs` answer: a source that knows
/// more lists the rest after anybody would scroll to them.
pub const MAX_DIRS: usize = 2000;

/// The most bytes kept of any one string from a host.
pub const MAX_TEXT: usize = 4096;

/// The most bytes of one message the link reads, in words: a full answer of
/// [`MAX_SESSIONS`] sessions with every string at [`MAX_TEXT`] is about 16 MB,
/// so this lets an honest answer through and stops a host that sends more.
const TRAVERSAL_WORDS: usize = 4 * 1024 * 1024;

/// How the link reads a message: a size cap and the default nesting.
pub fn reader_options() -> capnp::message::ReaderOptions {
    let mut o = capnp::message::ReaderOptions::new();
    o.traversal_limit_in_words(Some(TRAVERSAL_WORDS));
    o
}

/// One session on a host, as its daemon's pane poll last read it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    /// `#{session_name}`.
    pub name: String,
    /// `#{session_id}`, the `$N`.
    pub id: String,
    /// `#{session_windows}`.
    pub windows: u32,
    /// Clients attached to it on the host.
    pub attached: u32,
    /// `#{session_last_attached}`, unix seconds, 0 for never.
    pub last_attached: u64,
    /// `#{session_activity}`, unix seconds.
    pub activity: u64,
    /// `@tc_ses_used`, the switcher's stamp, 0 for none.
    pub used: u64,
    /// `#{session_path}`.
    pub path: String,
}

/// One segment of a session's bar, as structured fields rather than markup.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Segment {
    /// `git`, `agents` or `health`.
    pub role: String,
    /// What it says.
    pub text: String,
    /// A colour name, empty for the bar's own.
    pub fg: String,
    /// A colour name, empty for the bar's own.
    pub bg: String,
    /// An `icons.rs` constant's name, empty for none.
    pub glyph: String,
    /// The segment as the host's own bar draws it, separator first, in the
    /// host's order and glyph style. Empty from a daemon from before them,
    /// and for `health`, which the mirror bar says in words; `text` is then
    /// what is drawn.
    #[serde(default)]
    pub runs: Vec<Run>,
}

/// A stretch of a segment in one colour pair: text, never markup.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Run {
    /// What it says.
    pub text: String,
    /// A colour name, empty for the bar's own.
    pub fg: String,
    /// A colour name, empty for the bar's own.
    pub bg: String,
}

/// The most runs taken of one segment off the wire.
pub const MAX_RUNS: usize = 32;

/// A segment the host's bar drew, as runs: the text between `#[...]`s, each
/// with the colours in force there and `##` back to `#`. Every other
/// attribute, `range=` and `bold` among them, is dropped, so nothing of the
/// markup crosses the link; `reverse` is the one kept, by swapping the pair.
/// Neighbours in one pair are joined.
pub fn runs_of(markup: &str) -> Vec<Run> {
    let (mut fg, mut bg, mut reverse) = (String::new(), String::new(), false);
    let mut out: Vec<Run> = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, out: &mut Vec<Run>, fg: &str, bg: &str, reverse: bool| {
        if buf.is_empty() {
            return;
        }
        let (fg, bg) = if reverse { (bg, fg) } else { (fg, bg) };
        match out.last_mut() {
            Some(last) if last.fg == fg && last.bg == bg => last.text.push_str(buf),
            _ => out.push(Run {
                text: buf.clone(),
                fg: fg.to_string(),
                bg: bg.to_string(),
            }),
        }
        buf.clear();
    };
    let mut rest = markup;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("##") {
            buf.push('#');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("#[") {
            let end = after.find(']').unwrap_or(after.len());
            flush(&mut buf, &mut out, &fg, &bg, reverse);
            for attr in after[..end].split(',').map(str::trim) {
                let colour = |v: &str| {
                    if v == "default" {
                        String::new()
                    } else {
                        v.to_string()
                    }
                };
                if let Some(v) = attr.strip_prefix("fg=") {
                    fg = colour(v);
                } else if let Some(v) = attr.strip_prefix("bg=") {
                    bg = colour(v);
                } else if attr == "reverse" {
                    reverse = true;
                } else if attr == "noreverse" || attr == "none" {
                    reverse = false;
                } else if attr == "default" {
                    (fg, bg, reverse) = (String::new(), String::new(), false);
                }
            }
            rest = after.get(end + 1..).unwrap_or("");
        } else {
            buf.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    flush(&mut buf, &mut out, &fg, &bg, reverse);
    out
}

/// One window of a grouped session, for the mirror session's bar.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Window {
    /// `#{window_index}`.
    pub index: u32,
    /// `#{window_name}`.
    pub name: String,
    /// The grouped session's current window.
    pub active: bool,
    /// `#{window_bell_flag}`.
    pub bell: bool,
}

/// The theme a grouped session shows: its file's stem and the `@theme-*`
/// settings that file makes, for the mirror session to show the same. Every
/// key and value has passed [`theme_setting_ok`], on whichever side made it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Theme {
    /// `@theme-file`, `amber-light`; empty for a theme with no file.
    pub file: String,
    /// `@theme-color-main-1` and the rest, sorted by key.
    pub settings: Vec<(String, String)>,
}

impl Theme {
    /// Whether it says anything to paint with.
    pub fn is_empty(&self) -> bool {
        self.settings.is_empty()
    }

    /// `@theme-name`, or the file when the theme doesn't name itself.
    pub fn name(&self) -> &str {
        self.settings
            .iter()
            .find(|(k, _)| k == "@theme-name")
            .map(|(_, v)| v.as_str())
            .unwrap_or(&self.file)
    }
}

/// The sessions answer: when the host's daemon read them, and the list.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionsAnswer {
    /// Unix seconds.
    pub polled_at: u64,
    /// Every session but the mirror ones.
    pub sessions: Vec<Session>,
}

/// The segments answer for one session.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct SegmentsAnswer {
    /// Unix seconds.
    pub polled_at: u64,
    /// Git, agents and health, each only when it has something to say.
    pub segments: Vec<Segment>,
    /// The session's windows, in index order. Empty from a daemon from
    /// before them.
    #[serde(default)]
    pub windows: Vec<Window>,
    /// The session's theme. Empty from a daemon from before it.
    #[serde(default)]
    pub theme: Theme,
}

/// What a bridge's `watch` is told each time its daemon wakes it: the
/// generation to wait past next, and everything it pushes, for it to send on
/// what changed.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct WatchAnswer {
    /// The daemon's `watch_gen` when this was read.
    pub generation: u64,
    /// The sessions, as `sessions` answers them.
    pub sessions: SessionsAnswer,
    /// This machine's own waiting agents, longest wait first.
    pub inbox: Vec<crate::inbox::Entry>,
    /// This machine's own agents that are busy or being read; `None` from a
    /// daemon from before they were kept.
    #[serde(default)]
    pub working: Option<Vec<crate::inbox::Entry>>,
    /// Each grouped session with a client whose `@tc-mirror` is the machine
    /// asked about, with its segments.
    pub segments: Vec<(String, Vec<Segment>)>,
    /// The same grouped sessions' windows, in index order: a field of its
    /// own rather than a third member of each `segments` pair, so a bridge
    /// and a daemon from either side of the change still read each other.
    #[serde(default)]
    pub windows: Vec<(String, Vec<Window>)>,
    /// The same grouped sessions' themes, a field of its own for the same
    /// reason.
    #[serde(default)]
    pub themes: Vec<(String, Theme)>,
    /// Files offered to the machine asked about and not yet too old to
    /// push; none from a daemon from before media.
    #[serde(default)]
    pub offers: Vec<crate::media::Offer>,
}

/// Untrusted text made safe to keep and print: control characters gone
/// (a newline included, since every string here is one line), and cut to
/// [`MAX_TEXT`] bytes on a character boundary.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_TEXT));
    for c in s.chars() {
        if c.is_control() {
            continue;
        }
        if out.len() + c.len_utf8() > MAX_TEXT {
            break;
        }
        out.push(c);
    }
    out
}

/// Text off the wire, as lossy UTF-8 and then [`clean`].
fn text(t: capnp::Result<capnp::text::Reader<'_>>) -> capnp::Result<String> {
    Ok(clean(&String::from_utf8_lossy(t?.as_bytes())))
}

/// One session off the wire, cleaned.
pub fn read_session(r: link_capnp::session::Reader<'_>) -> capnp::Result<Session> {
    Ok(Session {
        name: text(r.get_name())?,
        id: text(r.get_id())?,
        windows: r.get_windows(),
        attached: r.get_attached(),
        last_attached: r.get_last_attached(),
        activity: r.get_activity(),
        used: r.get_used(),
        path: text(r.get_path())?,
    })
}

/// A session list off the wire: at most [`MAX_SESSIONS`], each cleaned.
pub fn read_sessions(
    list: capnp::struct_list::Reader<'_, link_capnp::session::Owned>,
) -> capnp::Result<Vec<Session>> {
    list.iter()
        .take(MAX_SESSIONS)
        .map(read_session)
        .collect::<capnp::Result<Vec<_>>>()
}

/// Write sessions into a list builder sized for them.
pub fn write_sessions(
    mut list: capnp::struct_list::Builder<'_, link_capnp::session::Owned>,
    sessions: &[Session],
) {
    for (i, s) in sessions.iter().enumerate() {
        let mut b = list.reborrow().get(i as u32);
        b.set_name(&s.name);
        b.set_id(&s.id);
        b.set_windows(s.windows);
        b.set_attached(s.attached);
        b.set_last_attached(s.last_attached);
        b.set_activity(s.activity);
        b.set_used(s.used);
        b.set_path(&s.path);
    }
}

/// A segment list off the wire, each string cleaned, at most eight.
pub fn read_segments(
    list: capnp::struct_list::Reader<'_, link_capnp::segment::Owned>,
) -> capnp::Result<Vec<Segment>> {
    list.iter()
        .take(8)
        .map(|r| {
            Ok(Segment {
                role: text(r.get_role())?,
                text: text(r.get_text())?,
                fg: text(r.get_fg())?,
                bg: text(r.get_bg())?,
                glyph: text(r.get_glyph())?,
                runs: if r.has_runs() {
                    r.get_runs()?
                        .iter()
                        .take(MAX_RUNS)
                        .map(|r| {
                            Ok(Run {
                                text: text(r.get_text())?,
                                fg: text(r.get_fg())?,
                                bg: text(r.get_bg())?,
                            })
                        })
                        .collect::<capnp::Result<_>>()?
                } else {
                    Vec::new()
                },
            })
        })
        .collect()
}

/// One session's windows from a pane list already read, in index order:
/// one per window, current when one of its panes is the one a client sees,
/// ringing when any of its panes rang. No listing of its own: the pane poll
/// has every window of every session, grouped ones included.
pub fn windows_of(session: &str, panes: &[crate::panes::Pane]) -> Vec<Window> {
    let mut out: Vec<Window> = Vec::new();
    for p in panes.iter().filter(|p| p.session == session) {
        match out.iter_mut().find(|w| w.index == p.window_index) {
            Some(w) => {
                w.active |= p.visible;
                w.bell |= p.bell;
            }
            None => out.push(Window {
                index: p.window_index,
                name: p.window_name.clone(),
                active: p.visible,
                bell: p.bell,
            }),
        }
    }
    out.sort_by_key(|w| w.index);
    out
}

/// The most settings a theme takes from a host: a theme file makes four or
/// five, and `_apply.tmux` derives the rest.
pub const MAX_THEME_SETTINGS: usize = 24;

/// A theme file's stem a host may name: what `theme add` and `theme init`
/// write, letters, digits, `-` and `_`, never one of the `_` files that
/// apply a theme rather than being one. The stem becomes a file name here.
pub fn theme_file_ok(stem: &str) -> bool {
    !stem.is_empty()
        && stem.len() <= 64
        && !stem.starts_with('_')
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether a host's theme setting may be set here. The key is `@theme-`
/// and lowercase letters, digits and `-`; `@theme-name` is words, and every
/// other value is a colour [`mirror::colour`] takes. Nothing else passes,
/// because these go into `set-option` here, and into a theme file written
/// for the picker, where a quote or a `;` would be a command.
pub fn theme_setting_ok(key: &str, value: &str) -> bool {
    let key_ok = key.len() <= 48
        && key.strip_prefix("@theme-").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        });
    let value_ok = if key == "@theme-name" {
        !value.trim().is_empty()
            && value.len() <= 40
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_')
    } else {
        mirror::colour(value).as_deref() == Some(value)
    };
    key_ok && value_ok
}

/// A theme with every setting and the file checked: what fails is dropped,
/// and the file goes when it isn't a stem [`theme_file_ok`] takes.
pub fn checked_theme(file: &str, settings: impl IntoIterator<Item = (String, String)>) -> Theme {
    Theme {
        file: if theme_file_ok(file) {
            file.to_string()
        } else {
            String::new()
        },
        settings: settings
            .into_iter()
            .filter(|(k, v)| theme_setting_ok(k, v))
            .take(MAX_THEME_SETTINGS)
            .collect(),
    }
}

/// A grouped session's theme on this machine, for a link: the file its
/// `@theme-file` names in `dir`, read for its `@theme-*` settings. A theme
/// with no file, set before `@theme-file` was or sourced by hand, is its
/// `@theme-color-main-1` alone, which `_apply.tmux` builds the rest from.
pub fn theme_of(session: &str, panes: &[crate::panes::Pane], dir: &std::path::Path) -> Theme {
    let Some(p) = panes.iter().find(|p| p.session == session) else {
        return Theme::default();
    };
    let text = theme_file_ok(&p.theme_file)
        .then(|| std::fs::read_to_string(dir.join(format!("{}.tmux", p.theme_file))).ok())
        .flatten();
    match text {
        Some(text) => {
            // Sorted, so the same file makes the same theme every time and a
            // push compares it equal rather than sending it again.
            let mut settings: Vec<(String, String)> = crate::theme::parse_settings(&text)
                .into_iter()
                .filter(|(k, _)| k != "@theme-file")
                .collect();
            settings.sort();
            checked_theme(&p.theme_file, settings)
        }
        None if !p.accent.is_empty() => checked_theme(
            &p.theme_file,
            [("@theme-color-main-1".to_string(), p.accent.clone())],
        ),
        None => Theme::default(),
    }
}

/// A theme off the wire, checked as [`checked_theme`] does: a host is
/// trusted with nothing it sends.
pub fn read_theme(r: link_capnp::theme::Reader<'_>) -> capnp::Result<Theme> {
    let mut settings = Vec::new();
    for s in r.get_settings()?.iter().take(MAX_THEME_SETTINGS) {
        settings.push((text(s.get_key())?, text(s.get_value())?));
    }
    Ok(checked_theme(&text(r.get_file())?, settings))
}

/// Write a theme into its builder.
pub fn write_theme(mut b: link_capnp::theme::Builder<'_>, theme: &Theme) {
    b.set_file(&theme.file);
    let n = theme.settings.len().min(MAX_THEME_SETTINGS);
    let mut list = b.init_settings(n as u32);
    for (i, (k, v)) in theme.settings.iter().take(n).enumerate() {
        let mut s = list.reborrow().get(i as u32);
        s.set_key(k);
        s.set_value(v);
    }
}

/// The most windows a grouped session's bar takes from a host.
pub const MAX_WINDOWS: usize = 64;

/// A window list off the wire, each name cleaned, at most [`MAX_WINDOWS`].
pub fn read_windows(
    list: capnp::struct_list::Reader<'_, link_capnp::window::Owned>,
) -> capnp::Result<Vec<Window>> {
    list.iter()
        .take(MAX_WINDOWS)
        .map(|r| {
            Ok(Window {
                index: r.get_index(),
                name: text(r.get_name())?,
                active: r.get_active(),
                bell: r.get_bell(),
            })
        })
        .collect()
}

/// A host's agents off the wire: the ones that stopped, and the ones that
/// haven't when its bridge is new enough to say.
pub type Agents = (Vec<crate::inbox::Entry>, Option<Vec<crate::inbox::Entry>>);

/// An inbox off the wire, each string cleaned, at most [`MAX_SESSIONS`].
pub fn read_entries(
    list: capnp::struct_list::Reader<'_, link_capnp::entry::Owned>,
) -> capnp::Result<Vec<crate::inbox::Entry>> {
    list.iter()
        .take(MAX_SESSIONS)
        .map(|r| {
            Ok(crate::inbox::Entry {
                id: text(r.get_pane())?,
                at: text(r.get_at())?,
                program: text(r.get_program())?,
                path: text(r.get_path())?,
                since: r.get_since(),
                state: text(r.get_state())?,
                question: text(r.get_question())?,
                recap: text(r.get_recap())?,
                ..Default::default()
            })
        })
        .collect()
}

/// A directory list off the wire: at most [`MAX_DIRS`], each cleaned, the
/// empty ones dropped.
pub fn read_dirs(list: capnp::text_list::Reader<'_>) -> capnp::Result<Vec<String>> {
    let mut out = Vec::new();
    for t in list.iter().take(MAX_DIRS) {
        let d = clean(&String::from_utf8_lossy(t?.as_bytes()));
        if !d.trim().is_empty() {
            out.push(d);
        }
    }
    Ok(out)
}

/// The first field of every line [`SESSION_FORMAT`] produces, so the session
/// lines can ride in the same tmux call as the pane list and be told apart.
const SESSION_MARK: &str = "tc-session";

/// The `list-sessions -F` the daemon's pane poll chains after `list-panes`.
/// Then the mirror options: `@tc-mirror` on a grouped session another
/// machine attached to, `@tc-host` and `@tc-remote` on a mirror session this
/// machine opened; last the session's group, for following a rename through
/// it.
pub const SESSION_FORMAT: &str = "tc-session\t#{session_name}\t#{session_id}\t#{session_windows}\t#{session_attached}\t#{session_last_attached}\t#{session_activity}\t#{@tc_ses_used}\t#{session_path}\t#{@tc-mirror}\t#{@tc-host}\t#{@tc-remote}\t#{session_group}";

/// How many fields a [`SESSION_FORMAT`] line has.
const SESSION_FIELDS: usize = 13;

/// One session in a group, as a rename sees it: its name, its group, and
/// the machine its `@tc-mirror` names, empty for one that isn't a mirror's.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Member {
    /// `#{session_name}`.
    pub name: String,
    /// `#{session_group}`.
    pub group: String,
    /// `@tc-mirror`, empty for a session of the host's own.
    pub mirror: String,
}

/// A `list-sessions -f` filter that leaves out every grouped session another
/// machine's mirror attached to: what each of this machine's own session
/// lists passes, so the switcher, the project picker, `brief`, `sessions
/// idle`, snapshots and `continue` never offer the other machine's view
/// back. `-f` is in tmux 3.4, the floor.
pub const NOT_MIRRORED: &str = "#{==:#{@tc-mirror},}";

/// The session option a grouped session carries: the name of the machine
/// whose mirror session attached to it.
pub const MIRROR_OPTION: &str = "@tc-mirror";

/// The session option a mirror session carries: its host's name.
pub const HOST_OPTION: &str = "@tc-host";

/// The session option a mirror session carries: the session on the host.
pub const REMOTE_OPTION: &str = "@tc-remote";

/// One mirror session on this machine: the local session that stands for a
/// session on a host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mirror {
    /// The local session's name, `api@vm`.
    pub session: String,
    /// The host's name.
    pub host: String,
    /// The session on the host.
    pub remote: String,
    /// Clients attached to the mirror session here.
    pub attached: u32,
}

/// What one listing in [`SESSION_FORMAT`] says: the sessions a bridge
/// answers with, the mirror sessions this machine opened, and the grouped
/// sessions another machine's mirrors attached to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    /// Every session but the grouped ones.
    pub sessions: Vec<Session>,
    /// Mirror sessions, by `@tc-host`.
    pub mirrors: Vec<Mirror>,
    /// The names of the grouped sessions.
    pub grouped: Vec<String>,
    /// The grouped sessions with a client attached, each with the machine
    /// its `@tc-mirror` names.
    pub shown: Vec<(String, String)>,
    /// Every session in a group, mirror ones included.
    pub members: Vec<Member>,
}

/// Read a listing that holds [`SESSION_FORMAT`] lines among others.
pub fn parse_listing(text: &str) -> Listing {
    let num = |s: &str| s.trim().parse::<u64>().unwrap_or(0);
    let mut out = Listing::default();
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() != SESSION_FIELDS || f[0] != SESSION_MARK {
            continue;
        }
        if !f[12].trim().is_empty() {
            out.members.push(Member {
                name: f[1].to_string(),
                group: f[12].trim().to_string(),
                mirror: f[9].trim().to_string(),
            });
        }
        if !f[9].trim().is_empty() {
            out.grouped.push(f[1].to_string());
            if num(f[4]) > 0 {
                out.shown.push((f[1].to_string(), f[9].trim().to_string()));
            }
            continue;
        }
        let session = Session {
            name: f[1].to_string(),
            id: f[2].trim().to_string(),
            windows: num(f[3]) as u32,
            attached: num(f[4]) as u32,
            last_attached: num(f[5]),
            activity: num(f[6]),
            used: num(f[7]),
            path: f[8].to_string(),
        };
        if !f[10].trim().is_empty() {
            out.mirrors.push(Mirror {
                session: session.name.clone(),
                host: f[10].trim().to_string(),
                remote: f[11].to_string(),
                attached: session.attached,
            });
        }
        out.sessions.push(session);
    }
    out
}

/// The session lines in a listing, leaving out every other line and every
/// session carrying `@tc-mirror`: that is another machine's view, a grouped
/// session nobody here made, and listing it would offer the view back.
pub fn parse_sessions(text: &str) -> Vec<Session> {
    parse_listing(text).sessions
}

/// Whether two session lists differ in anything a person reads off them.
/// `activity` moves whenever a pane prints, so it counts only when it moved
/// into another minute: ages are shown in minutes at their finest, and a
/// busy pane would otherwise make every listing news.
pub fn sessions_differ(a: &[Session], b: &[Session]) -> bool {
    a.len() != b.len()
        || a.iter().zip(b).any(|(x, y)| {
            Session {
                activity: x.activity / 60,
                ..x.clone()
            } != Session {
                activity: y.activity / 60,
                ..y.clone()
            }
        })
}

/// Sessions in the host's own recency: the switcher's stamp first, then when
/// each was last attached, then by name so two never-used ones keep a stable
/// order. The same rule the local session list follows.
pub fn order(sessions: &mut [Session]) {
    sessions.sort_by(|a, b| {
        b.used
            .cmp(&a.used)
            .then(b.last_attached.cmp(&a.last_attached))
            .then(a.name.cmp(&b.name))
    });
}

/// A word quoted for a POSIX shell: as it is when it is plain, in single
/// quotes otherwise, with each `'` closed, escaped and reopened.
///
/// Plain is narrow on purpose. The remote shell may be zsh, which expands a
/// leading `=` and treats `%` and `~` specially, so none of those count.
///
/// ssh hands its arguments to the remote shell joined into one line, so a
/// session called `x'; touch pwned; '` is a command unless every name that
/// goes into that line passes through here.
pub fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@+,".contains(c));
    if plain {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// This machine's sessions, mirror ones left out, from the daemon's shared
/// pane poll when it is younger than `max_age` and read now otherwise. The
/// session list rides in the poll's own tmux call, so the link costs this
/// machine no process the poll wasn't already starting.
pub async fn local_sessions(
    state: &std::sync::Arc<tokio::sync::Mutex<crate::server::state::ServerState>>,
    max_age: std::time::Duration,
) -> Vec<Session> {
    if let Some((sessions, _)) = state.lock().await.sessions_fresh(max_age) {
        return sessions;
    }
    let (panes, listing) = crate::panes::list_with_sessions().await;
    let sessions = listing.sessions.clone();
    let mut st = state.lock().await;
    st.panes_store(panes);
    st.sessions_store(listing);
    sessions
}

/// A git status in words, for the `git` segment a bridge sends: the branch
/// and each count that isn't zero, `main, 2 ahead, 3 changed`. None outside a
/// repository, where the status has neither a branch nor a commit and a
/// segment would say `detached at` and nothing after it.
pub fn git_words(s: &crate::segments::git::GitStatus) -> Option<String> {
    if s.branch.is_empty() && s.commit.is_empty() {
        return None;
    }
    let mut parts = vec![if s.branch.is_empty() {
        format!("detached at {}", s.commit)
    } else {
        s.branch.clone()
    }];
    let staged =
        s.staged.added + s.staged.deleted + s.staged.modified + s.staged.renamed + s.staged.copied;
    let changed = s.unstaged.added
        + s.unstaged.deleted
        + s.unstaged.modified
        + s.unstaged.renamed
        + s.unstaged.copied;
    for (n, word) in [
        (s.ahead, "ahead"),
        (s.behind, "behind"),
        (staged, "staged"),
        (changed, "changed"),
        (s.unmerged, "conflicted"),
        (s.untracked, "untracked"),
        (s.stashed, "stashed"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {word}"));
        }
    }
    Some(parts.join(", "))
}

/// The agent count in words, for the `agents` segment a bridge sends.
pub fn agents_words(total: usize, waiting: usize, busy: usize) -> String {
    let mut s = if total == 1 {
        "1 agent".to_string()
    } else {
        format!("{total} agents")
    };
    if waiting > 0 {
        s.push_str(&format!(", {waiting} waiting"));
    }
    if busy > 0 {
        s.push_str(&format!(", {busy} busy"));
    }
    s
}

/// The hello as the local side reads it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Hello {
    /// The host's build id.
    pub build: String,
    /// The schema number it speaks.
    pub protocol: u16,
    /// Every method it answers.
    pub methods: Vec<String>,
    /// Whether the bridge had to start the host's daemon.
    pub started_daemon: bool,
    /// The host's `tmux -V`.
    pub tmux: String,
}

impl Hello {
    /// Whether the host answers `method`. The local side asks nothing the
    /// hello didn't list, whichever build is newer.
    pub fn serves(&self, method: &str) -> bool {
        self.methods.iter().any(|m| m == method)
    }

    /// The methods this build would use that the host's bridge lacks, in
    /// the schema's order.
    pub fn lacks(&self) -> Vec<&'static str> {
        METHODS
            .iter()
            .copied()
            .filter(|m| !self.serves(m))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_setting_from_a_host_is_a_colour_or_words_and_nothing_else() {
        assert!(theme_setting_ok("@theme-color-main-1", "colour172"));
        assert!(theme_setting_ok("@theme-color-border", "#d78700"));
        assert!(theme_setting_ok("@theme-name", "Amber Light"));
        // Each of these would be a second command in a file or a format.
        for (k, v) in [
            ("@theme-color-main-1", "colour172\"; run-shell 'touch x'"),
            ("@theme-color-main-1", "colour172;run-shell x"),
            ("@theme-color-main-1", "#(touch x)"),
            ("@theme-color-main-1", "red,bold"),
            ("@theme-name", "Amber\" ; run-shell \"x"),
            ("@theme-name", "#(id)"),
            ("@theme-name", "Amber\nrun-shell x"),
            ("@theme-name", ""),
            ("status-right", "red"),
            ("@tc-right", "red"),
            ("@theme-Color", "red"),
            ("@theme-", "red"),
        ] {
            assert!(!theme_setting_ok(k, v), "{k} {v}");
        }
    }

    #[test]
    fn a_theme_file_from_a_host_is_a_plain_stem() {
        assert!(theme_file_ok("amber-light"));
        assert!(theme_file_ok("my_theme2"));
        for bad in [
            "",
            "_apply",
            "_reset",
            "../amber",
            "a/b",
            "amber.tmux",
            "a b",
        ] {
            assert!(!theme_file_ok(bad), "{bad}");
        }
        let t = checked_theme(
            "../x",
            [
                ("@theme-name".to_string(), "X".to_string()),
                ("@theme-color-main-1".to_string(), "#(x)".to_string()),
            ],
        );
        assert_eq!(t.file, "");
        assert_eq!(t.settings, [("@theme-name".to_string(), "X".to_string())]);
    }

    fn pane_in(session: &str, theme_file: &str, accent: &str) -> crate::panes::Pane {
        let line = format!(
            "{session}\t1\tzsh\t0\t%1\tzsh\t/\t\t1\t1\t1\t0\t0\th\t0\t$1\t{accent}\t1\t\t{theme_file}"
        );
        crate::panes::parse(&line).remove(0)
    }

    #[test]
    fn a_grouped_sessions_theme_is_its_files_settings() {
        let dir = std::env::temp_dir().join(format!("tc-link-theme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            dir.join("amber-light.tmux"),
            "source-file \"x/_reset.tmux\"\nset @theme-name \"Amber Light\"\n\
             set @theme-color-main-1 colour215\nset @theme-color-on-main colour16\n\
             set @theme-color-sneaky \"#(id)\"\nsource-file \"x/_apply.tmux\"\n",
        )
        .expect("write");
        let panes = [pane_in("api~mac", "amber-light", "colour215")];
        let t = theme_of("api~mac", &panes, &dir);
        assert_eq!(t.file, "amber-light");
        assert_eq!(t.name(), "Amber Light");
        assert_eq!(
            t.settings,
            [
                ("@theme-color-main-1".to_string(), "colour215".to_string()),
                ("@theme-color-on-main".to_string(), "colour16".to_string()),
                ("@theme-name".to_string(), "Amber Light".to_string()),
            ]
        );
        // A theme with no file on this host, sourced by hand or from before
        // `@theme-file`, is its colour.
        let panes = [pane_in("api~mac", "gone", "colour33")];
        let t = theme_of("api~mac", &panes, &dir);
        assert_eq!(
            t.settings,
            [("@theme-color-main-1".to_string(), "colour33".to_string())]
        );
        assert!(theme_of("api~mac", &[pane_in("api~mac", "", "")], &dir).is_empty());
        assert!(theme_of("other", &panes, &dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_theme_crosses_the_wire_checked() {
        let mut msg = capnp::message::Builder::new_default();
        {
            let mut b = msg.init_root::<link_capnp::theme::Builder>();
            b.set_file("amber");
            let mut list = b.init_settings(2);
            list.reborrow().get(0).set_key("@theme-color-main-1");
            list.reborrow().get(0).set_value("colour172");
            list.reborrow().get(1).set_key("@theme-name");
            list.reborrow().get(1).set_value("x\"; run-shell y");
        }
        let r = msg
            .get_root_as_reader::<link_capnp::theme::Reader>()
            .expect("reader");
        let t = read_theme(r).expect("read");
        assert_eq!(t.file, "amber");
        assert_eq!(
            t.settings,
            [("@theme-color-main-1".to_string(), "colour172".to_string())]
        );
        let mut back = capnp::message::Builder::new_default();
        write_theme(back.init_root(), &t);
        let again = read_theme(
            back.get_root_as_reader::<link_capnp::theme::Reader>()
                .expect("reader"),
        )
        .expect("read");
        assert_eq!(again, t);
    }

    #[test]
    fn a_sessions_windows_come_one_each_in_index_order() {
        let line = |s: &str, w: u32, name: &str, p: u32, active: bool, bell: bool| {
            format!(
                "{s}\t{w}\t{name}\t{p}\t%{w}{p}\tzsh\t/\t\t{}\t{}\t1\t0\t0\th\t{}\t$1\t\t1\t",
                u8::from(active),
                u8::from(active),
                u8::from(bell)
            )
        };
        let text = [
            line("api~mac", 2, "dynamic", 0, false, false),
            line("api~mac", 2, "dynamic", 1, true, false),
            line("api~mac", 1, "ai", 0, false, true),
            line("other", 1, "x", 0, true, false),
        ]
        .join("\n");
        let panes = crate::panes::parse(&text);
        assert_eq!(
            windows_of("api~mac", &panes),
            [
                Window {
                    index: 1,
                    name: "ai".into(),
                    active: false,
                    bell: true
                },
                Window {
                    index: 2,
                    name: "dynamic".into(),
                    active: true,
                    bell: false
                },
            ]
        );
    }

    #[test]
    fn runs_keep_the_text_and_colours_and_nothing_else_of_the_markup() {
        let r = |text: &str, fg: &str, bg: &str| Run {
            text: text.into(),
            fg: fg.into(),
            bg: bg.into(),
        };
        assert_eq!(
            runs_of(
                "#[fg=colour114,bg=color233]󱫐 37m#[range=user|agents]\
                 #[fg=color254,bg=color233] 󰚩 2#[norange,bold]#[fg=color254] ##1"
            ),
            [
                r("󱫐 37m", "colour114", "color233"),
                r(" 󰚩 2 #1", "color254", "color233")
            ]
        );
        // `reverse` swaps the pair; `none` and `default` undo it.
        assert_eq!(
            runs_of("#[reverse,fg=color237]>#[bg=color237,none]x#[default]y"),
            [
                r(">", "", "color237"),
                r("x", "color237", "color237"),
                r("y", "", "")
            ]
        );
        assert!(runs_of("#[fg=red]").is_empty());
        assert_eq!(runs_of("#[fg=red"), Vec::<Run>::new());
    }

    #[test]
    fn git_words_says_nothing_outside_a_repository() {
        use crate::segments::git::GitStatus;
        assert_eq!(git_words(&GitStatus::default()), None);
        let detached = GitStatus {
            commit: "abc1234".into(),
            ..GitStatus::default()
        };
        assert_eq!(git_words(&detached).as_deref(), Some("detached at abc1234"));
        let branch = GitStatus {
            branch: "main".into(),
            ahead: 2,
            ..GitStatus::default()
        };
        assert_eq!(git_words(&branch).as_deref(), Some("main, 2 ahead"));
    }

    #[test]
    fn clean_strips_control_characters_and_caps_the_length() {
        assert_eq!(clean("a\x1b[31mb\nc\td\x07"), "a[31mbcd");
        let long = "é".repeat(MAX_TEXT);
        let cut = clean(&long);
        assert!(cut.len() <= MAX_TEXT);
        assert!(cut.chars().all(|c| c == 'é'), "cut on a char boundary");
        assert_eq!(clean("#(touch pwned)"), "#(touch pwned)", "text, kept");
    }

    #[test]
    fn quoting_survives_every_quote_and_shell_character() {
        assert_eq!(quote("api"), "api");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("x'; touch pwned; '"), r"'x'\''; touch pwned; '\'''");
        for nasty in [
            "a b", "$HOME", "`id`", "a\nb", "\"q\"", "'", "a;b|c&d", "$(id)", "*", "~", "=api",
            "%3",
        ] {
            let q = quote(nasty);
            let out = std::process::Command::new("sh")
                .args(["-c", &format!("printf %s {q}")])
                .output()
                .expect("sh runs");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                nasty,
                "{nasty:?} quoted as {q}"
            );
        }
    }

    #[test]
    fn session_lines_ride_with_the_pane_list_and_mirrors_are_left_out() {
        let listing = "work\t1\tzsh\t0\t%1\tzsh\t/tmp\th\t1\t1\t1\t5\t0\th\t0\t$1\t\t42\n\
                       tc-session\tapi\t$1\t3\t1\t100\t200\t300\t/src/api\t\t\t\tapi\n\
                       tc-session\tapi~mac\t$2\t3\t1\t100\t200\t0\t/src/api\tmac\t\t\tapi\n\
                       tc-session\tx'; touch pwned; '\t$3\t1\t0\t\t5\t\t/\t\t\t\t\n\
                       tc-session\tweb@vm\t$4\t1\t2\t0\t5\t\t/\t\tvm\tweb\t\n";
        let s = parse_sessions(listing);
        let names: Vec<&str> = s.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["api", "x'; touch pwned; '", "web@vm"]);
        let all = parse_listing(listing);
        assert_eq!(all.grouped, ["api~mac"]);
        assert_eq!(
            all.members,
            [
                Member {
                    name: "api".into(),
                    group: "api".into(),
                    mirror: String::new()
                },
                Member {
                    name: "api~mac".into(),
                    group: "api".into(),
                    mirror: "mac".into()
                },
            ]
        );
        assert_eq!(
            all.shown,
            [("api~mac".to_string(), "mac".to_string())],
            "a grouped session with a client is one a watch pushes"
        );
        assert_eq!(
            all.mirrors,
            [Mirror {
                session: "web@vm".into(),
                host: "vm".into(),
                remote: "web".into(),
                attached: 2,
            }]
        );
        assert_eq!(s[0].windows, 3);
        assert_eq!(s[0].used, 300);
        assert_eq!(s[1].last_attached, 0, "never attached reads as 0");
        assert_eq!(
            crate::panes::parse(listing).len(),
            1,
            "the pane parser skips the session lines"
        );
    }

    #[test]
    fn a_listing_is_news_only_when_a_person_would_read_it_differently() {
        let s = |name: &str, activity: u64| Session {
            name: name.into(),
            activity,
            ..Session::default()
        };
        let a = vec![s("api", 600), s("web", 0)];
        assert!(!sessions_differ(&a, &a.clone()));
        assert!(
            !sessions_differ(&a, &[s("api", 659), s("web", 0)]),
            "a pane printing within the minute"
        );
        assert!(sessions_differ(&a, &[s("api", 660), s("web", 0)]));
        assert!(sessions_differ(&a, &[s("api", 600)]), "one went");
        assert!(sessions_differ(&a, &[s("api", 600), s("www", 0)]));
    }

    #[test]
    fn rows_follow_the_hosts_own_recency() {
        let s = |name: &str, used: u64, last: u64| Session {
            name: name.into(),
            used,
            last_attached: last,
            ..Session::default()
        };
        let mut v = vec![
            s("old", 0, 10),
            s("b", 0, 0),
            s("stamped", 50, 1),
            s("recent", 0, 90),
            s("a", 0, 0),
        ];
        order(&mut v);
        let names: Vec<&str> = v.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["stamped", "recent", "old", "a", "b"]);
    }

    #[test]
    fn the_hello_gates_every_method() {
        let h = Hello {
            methods: vec!["hello".into(), "sessions".into()],
            ..Hello::default()
        };
        assert!(h.serves("sessions"));
        assert!(!h.serves("segments"));
        assert!(!h.serves("dirs"), "nothing the hello didn't list");
        assert_eq!(
            h.lacks(),
            ["segments", "inbox", "dirs", "watch", "ping", "read", "open"]
        );
        let all = Hello {
            methods: METHODS.iter().map(|m| m.to_string()).collect(),
            ..Hello::default()
        };
        assert!(all.lacks().is_empty());
    }

    #[test]
    fn a_bridge_that_names_no_working_agents_is_not_one_with_none() {
        use link_capnp::session_sink::inbox_params as inbox;
        let mut msg = capnp::message::Builder::new_default();
        let mut older = msg.init_root::<inbox::Builder<'_>>();
        older
            .reborrow()
            .init_entries(1)
            .get(0)
            .set_question("go on?");
        let read = older.into_reader();
        assert!(!read.has_working());
        let entries = read_entries(read.get_entries().unwrap()).unwrap();
        assert_eq!(entries[0].last_words(), "go on?");
        let mut msg = capnp::message::Builder::new_default();
        let mut none = msg.init_root::<inbox::Builder<'_>>();
        none.reborrow().init_working(0);
        assert!(none.into_reader().has_working());
    }

    #[test]
    fn sessions_round_trip_through_the_schema_and_arrive_capped() {
        let many: Vec<Session> = (0..MAX_SESSIONS + 20)
            .map(|i| Session {
                name: format!("s{i}\x1b"),
                windows: 2,
                ..Session::default()
            })
            .collect();
        let mut msg = capnp::message::Builder::new_default();
        {
            let root = msg.init_root::<link_capnp::host_cache::Builder>();
            write_sessions(root.init_sessions(many.len() as u32), &many);
        }
        let bytes = capnp::serialize::write_message_to_words(&msg);
        let reader =
            capnp::serialize::read_message(&mut bytes.as_slice(), reader_options()).expect("reads");
        let root = reader
            .get_root::<link_capnp::host_cache::Reader>()
            .expect("root");
        let back = read_sessions(root.get_sessions().expect("list")).expect("sessions");
        assert_eq!(back.len(), MAX_SESSIONS);
        assert_eq!(back[0].name, "s0", "the escape is gone");
        assert_eq!(back[0].windows, 2);
    }
}
