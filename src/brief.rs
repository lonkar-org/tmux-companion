//! One screen with the state of the server, for the moment you sit down.
//!
//! Everything on it exists as a command already: `inbox` for the agents
//! waiting, `doctor` for the health reasons, `sessions idle` for the sessions
//! nobody has touched, `sessions list` for the last snapshot. This is the
//! version that answers "what needs me" in one look, and the `--hook` form for
//! `client-attached` opens it only when the answer is not "nothing".
//!
//! It is also somewhere to act from. Every agent on the screen has a number,
//! `n` and `p` turn the page, `f` filters and `b` adds the busy ones; single
//! keys acknowledge health, save a snapshot, start or end quiet hours, show the
//! doctor report, or hand over to the inbox, the journal or the idle sessions. Going somewhere ends the brief; anything else says one line
//! about what it did and draws the brief again. The screen-reader half,
//! the same actions as a typed answer to a question, waits for
//! screen-reader-mode: `docs/backlog/brief-keys-screen-reader.md`.

use std::io::IsTerminal;

pub mod agents;

use crate::inbox::Entry;
use crate::sessions::idle::IdleSession;
use agents::{Filter, View};

/// Days a session has to sit untouched before the brief lists it.
pub const IDLE_DAYS: u64 = 3;

/// What the brief has to say.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Brief {
    /// The agents that have stopped, on every machine, in the order
    /// [`agents::sort`] gives them.
    pub waiting: Vec<Entry>,
    /// The agents still working, and the ones whose pane somebody is reading.
    pub working: Vec<Entry>,
    /// The hosts with a link up that don't say which of their agents are
    /// busy, so the total is short by those.
    pub uncounted: Vec<String>,
    /// Why the health mark is up; empty means it is not.
    pub health: Vec<String>,
    /// Sessions with no client and nothing happening for [`IDLE_DAYS`].
    pub idle: Vec<IdleSession>,
    /// How many sessions the server has.
    pub sessions: usize,
    /// The last snapshot's stamp and how long ago it was taken, when any.
    pub last_snapshot: Option<(String, u64)>,
    /// How many `setup` items are open, asked only in the week after this
    /// build first ran; `None` outside that week.
    pub setup_open: Option<usize>,
    /// The chunk clock's sitting in words, `38 min, 12 min for break`;
    /// empty when the clock is off or no sitting runs.
    pub sitting: String,
    /// How long quiet hours have left, `quiet for 40m more`, when they are
    /// on.
    pub quiet: Option<String>,
    /// How many journal events the last day holds, which is whether `j` has
    /// anything to open.
    pub journal_today: usize,
    /// One line per host, from what the daemon already knows: no link is
    /// started for the brief.
    pub hosts: Vec<String>,
}

impl Brief {
    /// Whether the screen has anything that needs a person: an agent that
    /// asked or went quiet, or a health reason. One that said `done`
    /// answered and can wait; idle sessions and an old snapshot are not news.
    ///
    /// Nor is an agent of this machine that the inbox hasn't captured: with
    /// the daemon just started, or `[agents] inbox` off, it is on the list
    /// because it is there, and nobody asked to be told of it on attach.
    pub fn has_news(&self) -> bool {
        self.waiting
            .iter()
            .any(|e| e.state != "done" && (!e.host.is_empty() || e.seen > 0))
            || !self.health.is_empty()
    }
}

/// Unix seconds from a snapshot stamp, `20260926T133256`.
///
/// The inverse of `store::stamp_from`, days-from-civil in the other
/// direction; both are UTC, so no zone gets a say.
pub fn stamp_secs(stamp: &str) -> Option<u64> {
    let s = stamp.trim();
    if s.len() != 15 || s.as_bytes()[8] != b'T' {
        return None;
    }
    let n = |a: usize, b: usize| s[a..b].parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(4, 6)?, n(6, 8)?);
    let (hh, mm, ss) = (n(9, 11)?, n(11, 13)?, n(13, 15)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

/// The screen, as text: every stopped agent, no numbers, nothing cut.
///
/// Sections in the order they need answering: the agents, what is wrong,
/// the hosts, what can go, then the one line of numbers.
pub fn render(b: &Brief, now: u64) -> String {
    render_in(
        b,
        &View::default(),
        now,
        &crate::picker::Paint::plain(),
        None,
    )
}

/// The screen, painted: a heading with its icon for each section, and each
/// value in the tone that says what it is. With [`Paint::plain`] and the
/// default [`View`] this is exactly [`render`], which is what the tests and
/// `--print` read.
///
/// A view with a page draws that page with a number in front of every agent,
/// which is what the brief draws when it waits for keys. `width` is the cells
/// a line has, for the parts that choose what to leave out rather than being
/// cut at the edge.
///
/// Padding is done before the ink goes on, because a width counted over an
/// escape is a column that lands somewhere different on every line.
///
/// [`Paint::plain`]: crate::picker::Paint::plain
pub fn render_in(
    b: &Brief,
    view: &View,
    now: u64,
    paint: &crate::picker::Paint,
    width: Option<usize>,
) -> String {
    use crate::picker::Tone;
    use crate::tmux::icons;
    let ink = |text: String, tone: Tone| paint.ink(&text, tone);
    let mut out = agent_section(b, view, now, paint, width);
    out.push('\n');
    if b.health.is_empty() {
        // The check, not the health mark: the mark is an alert, and an alert
        // drawn green beside `ok` says two things at once.
        out.push_str(&paint.icon(icons::CHECK, Tone::Ok));
        out.push_str(&format!("Health: {}\n", ink("ok".into(), Tone::Ok)));
    } else {
        out.push_str(&paint.heading(icons::HEALTH, "Health"));
        out.push('\n');
        for r in &b.health {
            // The bar draws the health mark in the waiting colour, so a
            // reason here is the same colour as the mark that sent you.
            out.push_str(&format!("  {}\n", ink(r.clone(), Tone::Waiting)));
        }
    }
    out.push('\n');
    // One line per host, in words: how many sessions, what is waiting there,
    // when it was last heard from, and why it can't be reached.
    if !b.hosts.is_empty() {
        out.push_str(&paint.heading(icons::SSH, "Hosts"));
        out.push('\n');
        for line in &b.hosts {
            out.push_str(&format!("  {}\n", ink(line.clone(), Tone::Plain)));
        }
        out.push('\n');
    }
    // One line: which they are is enough to decide whether to press `c`, and
    // the picker it opens has the rest.
    if !b.idle.is_empty() {
        let n = b.idle.len();
        let said = format!(
            "Idle for {IDLE_DAYS}+ days: {n} session{} ",
            if n == 1 { "" } else { "s" }
        );
        let names: Vec<String> = b.idle.iter().map(|s| s.name.clone()).collect();
        // Two cells for the icon a painted line starts with.
        let room = width.map(|w| w.saturating_sub(said.chars().count() + 2));
        out.push_str(&paint.icon(icons::IDLE, Tone::Dim));
        out.push_str(&said);
        out.push_str(&ink(agents::named_up_to(&names, room), Tone::Plain));
        out.push_str("\n\n");
    }
    let snapshot = match &b.last_snapshot {
        Some((_, age)) => format!("last snapshot {} ago", crate::panes::age(*age)),
        None => "no snapshot yet".to_string(),
    };
    // The number is the line; the words around it are grey. The agents are
    // counted in their own heading, for every machine and not only this one.
    out.push_str(&format!(
        "{}{}\n",
        ink(b.sessions.to_string(), Tone::Strong),
        ink(
            format!(
                " session{}, {snapshot}",
                if b.sessions == 1 { "" } else { "s" }
            ),
            Tone::Dim
        ),
    ));
    // Words rather than the bar's `50m+12`, so the same line is read aloud
    // and looked at; amber once it is past the break.
    if !b.sitting.is_empty() {
        let tone = if b.sitting.ends_with("passed break time") {
            Tone::Waiting
        } else {
            Tone::Dim
        };
        out.push_str(&format!("Sitting: {}\n", ink(b.sitting.clone(), tone)));
    }
    if let Some(quiet) = &b.quiet {
        out.push_str(&paint.icon(icons::QUIET, Tone::Dim));
        out.push_str(&format!(
            "Quiet hours: {}\n",
            ink(quiet.clone(), Tone::Plain)
        ));
    }
    if let Some(open) = b.setup_open.filter(|n| *n > 0) {
        out.push_str(&paint.icon(icons::SETUP, Tone::Dim));
        out.push_str(&format!(
            "{open} setup items open: {}\n",
            ink("tmux-companion setup".into(), Tone::Strong)
        ));
    }
    out
}

/// The agents: the totals, what is filtered, the rows of this page, and a
/// line for what is above it and below it.
fn agent_section(
    b: &Brief,
    view: &View,
    now: u64,
    paint: &crate::picker::Paint,
    width: Option<usize>,
) -> String {
    use crate::picker::Tone;
    use crate::tmux::icons;
    let mut out = String::new();
    let none = |out: &mut String| {
        out.push_str(&paint.icon(icons::CHECK, Tone::Ok));
        out.push_str("Nothing is waiting on you.\n");
    };
    if b.waiting.is_empty() && b.working.is_empty() && b.uncounted.is_empty() {
        none(&mut out);
        return out;
    }
    out.push_str(&paint.heading(
        icons::WAITING,
        &agents::heading(&b.waiting, &b.working, &b.uncounted),
    ));
    out.push('\n');
    if let Some(line) = view.filter_line(&b.waiting, &b.working) {
        out.push_str(&paint.ink(&line, Tone::Strong));
        out.push('\n');
    }
    out.push('\n');
    let list = view.list(&b.waiting, &b.working);
    if list.is_empty() {
        if view.filter.is_on() {
            out.push_str("No agent matches the filter.\n");
        } else {
            none(&mut out);
        }
        return out;
    }
    let shown = view.visible(list.len());
    let digits = shown.end.to_string().len();
    // The margin, then the number and the two spaces after it.
    let room = width.map(|w| w.saturating_sub(digits + 4));
    // What is off the page, in the place it would be: the numbers it has and
    // what it holds, so nothing is left out without a word.
    let hidden = |rows: std::ops::Range<usize>| {
        if rows.is_empty() {
            return String::new();
        }
        paint.ink(
            &format!(
                "  {}  {}",
                range(rows.start + 1, rows.end),
                agents::counted(&list[rows])
            ),
            Tone::Dim,
        ) + "\n"
    };
    out.push_str(&hidden(0..shown.start));
    let rows = agents::cells(&list[shown.clone()], now, room);
    for (i, (cells, e)) in rows.into_iter().zip(&list[shown.clone()]).enumerate() {
        let mut line = String::from("  ");
        if view.page.is_some() {
            let n = format!("{:>digits$}", shown.start + i + 1);
            line.push_str(&paint.ink(&n, Tone::Strong));
            line.push_str("  ");
        }
        // Each state its one look, as everywhere: a `done` agent is here to
        // be read, not answered, so it is passive blue, not amber.
        let state = crate::panes::word_look(&e.state).1;
        let tones = [
            Tone::Strong,
            Tone::Plain,
            Tone::Plain,
            state,
            Tone::Dim,
            Tone::Quote,
        ];
        // A column nobody on the page fills takes no room, and nothing is
        // padded out to a column that has nothing in it.
        let said: Vec<String> = cells
            .iter()
            .zip(tones)
            .filter(|(c, _)| !c.is_empty())
            .map(|(c, t)| {
                let words = c.trim_end();
                format!("{}{}", paint.ink(words, t), &c[words.len()..])
            })
            .collect();
        line.push_str(&said.join("  "));
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.push_str(&hidden(shown.end..list.len()));
    out
}

/// Where a number on the brief goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An agent's pane, by `#{pane_id}`.
    Pane(String),
    /// An agent on another host: the host, where its inbox says it is, and
    /// its `#{pane_id}` there.
    HostPane {
        /// The host.
        host: String,
        /// `session:window.pane` on the host.
        at: String,
        /// `%N` on the host.
        pane: String,
    },
}

/// The numbers on this page, the first row's and the one past the last.
pub fn numbers(b: &Brief, view: &View) -> std::ops::Range<usize> {
    let shown = view.visible(view.list(&b.waiting, &b.working).len());
    shown.start + 1..shown.end + 1
}

/// The agent a number names, with the words that say which it is. Only the
/// ones on the screen answer to theirs.
fn target(b: &Brief, view: &View, n: usize) -> Option<(Target, String)> {
    if !numbers(b, view).contains(&n) {
        return None;
    }
    let e = *view.list(&b.waiting, &b.working).get(n - 1)?;
    let target = if e.host.is_empty() {
        Target::Pane(e.id.clone())
    } else {
        Target::HostPane {
            host: e.host.clone(),
            at: e.at.clone(),
            pane: e.id.clone(),
        }
    };
    Some((target, format!("{}, {}", e.place(), e.program)))
}

/// What a key, or a typed answer, asks the brief to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Go to a numbered agent; the brief ends.
    Go(Target, String),
    /// Show the list another way: a page, a filter, the busy ones.
    Look(View),
    /// Ask for the filter's words.
    AskFilter,
    /// Forget the failures the health mark is up for.
    Ack,
    /// Show the doctor report, then come back.
    Doctor,
    /// Hand over to the idle sessions' picker; the brief ends.
    Idle,
    /// Hand over to the inbox picker; the brief ends.
    Inbox,
    /// Hand over to today's journal picker; the brief ends.
    Journal,
    /// Take a snapshot now.
    Save,
    /// An hour of quiet, or the end of it.
    Quiet,
    /// Close the brief.
    Leave,
    /// Nothing happens; this is said instead.
    Say(String),
}

/// A key the footer offers, because pressing it does something right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// A number from the first to the last on the page goes to its agent.
    Go(usize, usize),
    /// `n` shows the next page.
    Next,
    /// `p` shows the page before.
    Back,
    /// `b` lists the busy agents, or leaves them out when the flag says they
    /// are listed.
    Busy(bool),
    /// `f` asks for a filter.
    Filter,
    /// Escape takes the filter off.
    Unfilter,
    /// `c` opens the idle sessions' picker, which closes the one picked.
    Idle,
    /// `h` acknowledges the health reasons.
    Ack,
    /// `d` shows the doctor report.
    Doctor,
    /// `i` opens the inbox.
    Inbox,
    /// `j` opens today's journal.
    Journal,
    /// `s` saves a snapshot.
    Save,
    /// `z` starts quiet hours, or ends them when the flag says they are on.
    Quiet(bool),
    /// `q` closes the brief.
    Leave,
}

/// The keys that do something on this brief, in the order the footer names
/// them. A key with nothing to act on is left out: `h` with health ok, `c`
/// with no idle session, `n` on the last page.
pub fn offers(b: &Brief, view: &View) -> Vec<Offer> {
    let len = view.list(&b.waiting, &b.working).len();
    let on_page = numbers(b, view);
    let mut out = Vec::new();
    if !on_page.is_empty() {
        out.push(Offer::Go(on_page.start, on_page.end - 1));
    }
    if on_page.end <= len {
        out.push(Offer::Next);
    }
    if on_page.start > 1 {
        out.push(Offer::Back);
    }
    if !b.working.is_empty() {
        out.push(Offer::Busy(view.working));
    }
    if !b.waiting.is_empty() || !b.working.is_empty() {
        out.push(Offer::Filter);
    }
    if view.filter.is_on() {
        out.push(Offer::Unfilter);
    }
    if !b.idle.is_empty() {
        out.push(Offer::Idle);
    }
    if !b.health.is_empty() {
        out.push(Offer::Ack);
    }
    out.push(Offer::Doctor);
    if !b.waiting.is_empty() {
        out.push(Offer::Inbox);
    }
    if b.journal_today > 0 {
        out.push(Offer::Journal);
    }
    out.push(Offer::Save);
    out.push(Offer::Quiet(b.quiet.is_some()));
    out.push(Offer::Leave);
    out
}

/// A range of numbers as the footer writes it: `3`, or `1-3`.
fn range(first: usize, last: usize) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

/// The drawn footer: each key and what it does, three spaces apart.
pub fn footer(b: &Brief, view: &View) -> String {
    offers(b, view)
        .into_iter()
        .map(|o| match o {
            Offer::Go(first, last) => format!("{} go there", range(first, last)),
            Offer::Next => "n next".into(),
            Offer::Back => "p back".into(),
            Offer::Busy(false) => "b show busy".into(),
            Offer::Busy(true) => "b hide busy".into(),
            Offer::Filter => "f filter".into(),
            Offer::Unfilter => "esc clear filter".into(),
            Offer::Idle => "c close idle".into(),
            Offer::Ack => "h ack health".into(),
            Offer::Doctor => "d doctor".into(),
            Offer::Inbox => "i inbox".into(),
            Offer::Journal => "j journal".into(),
            Offer::Save => "s save".into(),
            Offer::Quiet(false) => "z quiet 1h".into(),
            Offer::Quiet(true) => "z end quiet".into(),
            Offer::Leave => "q close".into(),
        })
        .collect::<Vec<_>>()
        .join("   ")
}

/// The question screen-reader mode asks: the same keys as [`footer`], said
/// as a sentence.
pub fn question(b: &Brief, view: &View) -> String {
    let said: Vec<String> = offers(b, view)
        .into_iter()
        .map(|o| match o {
            Offer::Go(n, last) if n == last => format!("{n} to go there"),
            Offer::Go(first, last) => format!("a number from {first} to {last} to go there"),
            Offer::Next => "n for the next agents".into(),
            Offer::Back => "p for the agents before".into(),
            Offer::Busy(false) => "b to add the busy agents".into(),
            Offer::Busy(true) => "b to leave out the busy agents".into(),
            Offer::Filter => {
                "f and words to filter, such as f s:api for a session or f h:vm for a host".into()
            }
            Offer::Unfilter => "esc to clear the filter".into(),
            Offer::Idle => "c to pick an idle session to close".into(),
            Offer::Ack => "h to acknowledge the health reasons".into(),
            Offer::Doctor => "d for the doctor report".into(),
            Offer::Inbox => "i for the inbox".into(),
            Offer::Journal => "j for today's journal".into(),
            Offer::Save => "s to save a snapshot".into(),
            Offer::Quiet(false) => "z for an hour of quiet".into(),
            Offer::Quiet(true) => "z to end quiet hours".into(),
            Offer::Leave => "q to close".into(),
        })
        .collect();
    match said.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            format!("Type {}, or {last}:", rest.join(", "))
        }
        _ => format!("Type {}:", said.join("")),
    }
}

/// The answer a key press gives for Escape, which clears a filter before it
/// closes the brief.
const ESCAPE: &str = "esc";

/// The view with another filter on it, back on its first page: the rows are
/// different rows, so they are numbered from 1 again.
pub fn filtered(view: &View, typed: &str) -> View {
    View {
        filter: Filter::parse(typed),
        page: view.page.map(|_| 0),
        ..view.clone()
    }
}

/// What an answer asks for, from the keys the drawn screen collected or the
/// line screen-reader mode read. Enter on its own closes, the way the brief
/// closed before it had keys.
pub fn choose(b: &Brief, view: &View, answer: &str) -> Action {
    let answer = answer.trim().to_lowercase();
    let say = |s: &str| Action::Say(s.to_string());
    let len = view.list(&b.waiting, &b.working).len();
    let page = view.page.unwrap_or(0).min(agents::last_page(len));
    let to_page = |page| {
        Action::Look(View {
            page: Some(page),
            ..view.clone()
        })
    };
    match answer.as_str() {
        "" | "q" | "quit" | "exit" => return Action::Leave,
        ESCAPE if view.filter.is_on() => return Action::Look(filtered(view, "")),
        ESCAPE => return Action::Leave,
        "n" => {
            return if page < agents::last_page(len) {
                to_page(page + 1)
            } else if page > 0 {
                say("This is the last page.")
            } else {
                say("Every agent listed is on this page.")
            };
        }
        "p" => {
            return if page > 0 {
                to_page(page - 1)
            } else {
                say("This is the first page.")
            };
        }
        "b" => {
            return if b.working.is_empty() && !view.working {
                say("No agent is busy.")
            } else {
                Action::Look(View {
                    working: !view.working,
                    page: view.page.map(|_| 0),
                    ..view.clone()
                })
            };
        }
        "f" => {
            return if b.waiting.is_empty() && b.working.is_empty() {
                say("There is no agent to filter.")
            } else {
                Action::AskFilter
            };
        }
        "c" => {
            return if b.idle.is_empty() {
                say("There is no idle session to close.")
            } else {
                Action::Idle
            };
        }
        "h" => {
            return if b.health.is_empty() {
                say("Health is ok; there is nothing to acknowledge.")
            } else {
                Action::Ack
            };
        }
        "d" => return Action::Doctor,
        "s" => return Action::Save,
        "z" => return Action::Quiet,
        "i" => {
            return if b.waiting.is_empty() {
                say("No agent is waiting on you.")
            } else {
                Action::Inbox
            };
        }
        "j" => {
            return if b.journal_today == 0 {
                say("Nothing in the journal today.")
            } else {
                Action::Journal
            };
        }
        "?" | "help" => return Action::Say(question(b, view)),
        _ => {}
    }
    if answer.chars().all(|c| c.is_ascii_digit()) {
        if let Some((target, label)) = answer.parse().ok().and_then(|n| target(b, view, n)) {
            return Action::Go(target, label);
        }
        let on_page = numbers(b, view);
        return Action::Say(if on_page.is_empty() {
            format!("There is no {answer}: nothing here has a number.")
        } else {
            format!(
                "There is no {answer} on this page. It has {}.",
                range(on_page.start, on_page.end - 1)
            )
        });
    }
    if let Some(words) = answer.strip_prefix("f ") {
        return Action::Look(filtered(view, words));
    }
    // Only what went wrong: the question, or the footer, is said next.
    Action::Say(format!("{answer} is not one of the keys; ? lists them."))
}

/// A key pressed on the drawn brief, as [`press`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A letter, a digit or anything else printable.
    Char(char),
    /// Enter.
    Enter,
    /// Escape.
    Esc,
    /// Backspace.
    Backspace,
    /// Ctrl-c.
    Interrupt,
}

/// What a key leaves: more to type, or an answer for [`choose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pressed {
    /// Keys typed so far, waiting for the rest; empty is nothing pending.
    Pending(String),
    /// A whole answer.
    Answer(String),
}

/// One key on the drawn brief, given what is pending and the numbers on the
/// page.
///
/// A letter answers at once. A digit answers at once unless another digit
/// could still make a longer number that is on the page, so with 7 to 12
/// showing a `7` is one key and a `1` waits for its second, with no Enter and
/// no timer. Escape drops what is pending.
pub fn press(pending: &str, key: Key, on_page: &std::ops::Range<usize>) -> Pressed {
    match key {
        Key::Interrupt => Pressed::Answer("q".into()),
        Key::Esc if pending.is_empty() => Pressed::Answer(ESCAPE.into()),
        Key::Esc => Pressed::Pending(String::new()),
        Key::Enter => Pressed::Answer(pending.to_string()),
        Key::Backspace => {
            let mut p = pending.to_string();
            p.pop();
            Pressed::Pending(p)
        }
        Key::Char(d) if d.is_ascii_digit() => {
            let typed = format!("{pending}{d}");
            let longer = on_page.clone().any(|n| {
                let n = n.to_string();
                n.len() > typed.len() && n.starts_with(&typed)
            });
            if longer {
                Pressed::Pending(typed)
            } else {
                Pressed::Answer(typed)
            }
        }
        // A letter halfway through a number drops the number rather than
        // doing something nobody finished asking for.
        Key::Char(_) if !pending.is_empty() => Pressed::Pending(String::new()),
        Key::Char(c) => Pressed::Answer(c.to_string()),
    }
}

/// One key while the filter is typed: the words so far, the words to filter
/// by, or `None` for leaving the filter as it was.
pub fn type_filter(typed: &str, key: Key) -> (String, Option<bool>) {
    let mut typed = typed.to_string();
    match key {
        Key::Char(c) => typed.push(c),
        Key::Backspace => {
            typed.pop();
        }
        Key::Enter => return (typed, Some(true)),
        Key::Esc | Key::Interrupt => return (typed, Some(false)),
    }
    (typed, None)
}

/// The line under the brief while a number is half typed.
pub fn pending_line(pending: &str) -> Option<String> {
    (!pending.is_empty()).then(|| format!("{pending}: another digit   esc cancels"))
}

/// The line the filter is typed on.
fn filter_prompt(typed: &str) -> String {
    format!("filter: {typed}")
}

/// The line above that: what can be typed, and what ends it.
const FILTER_HELP: &str =
    "s:api a session   h:vm,web hosts   h:local here   enter applies, empty clears   esc cancels";

/// Ask the daemon and tmux for everything the screen shows.
pub async fn gather() -> Brief {
    let now = crate::panes::now_secs();
    let ask = |cmd: &'static str| async move {
        crate::client::send(crate::proto::Request::raw(cmd, serde_json::Value::Null))
            .await
            .ok()
            .filter(|r| r.error.is_none())
            .map(|r| r.output)
            .unwrap_or_default()
    };
    let chunk_status = async {
        let args = crate::proto::ChunkArgs {
            action: "status".to_string(),
            ..Default::default()
        };
        crate::client::send(crate::proto::Request::build("chunk", &args))
            .await
            .ok()
            .filter(|r| r.error.is_none())
            .map(|r| r.output)
            .unwrap_or_default()
    };
    let quiet = async {
        let args = crate::proto::QuietArgs::default();
        crate::client::send(crate::proto::Request::build("__quiet", &args))
            .await
            .ok()
            .filter(|r| r.error.is_none())
            .map(|r| r.output.trim().to_string())
            .filter(|o| crate::quiet::is_status_line(o))
    };
    // The hosts as the daemon holds them, from memory and its cache on disk:
    // the brief runs from the `client-attached` hook, and starting links there
    // would make every host `while-attached` in effect, so it asks nothing.
    let hosts = async {
        crate::client::send(crate::proto::Request::build(
            "__hosts",
            &crate::proto::HostsArgs::default(),
        ))
        .await
        .ok()
        .filter(|r| r.error.is_none())
        .and_then(|r| serde_json::from_str::<Vec<crate::link::manager::HostView>>(&r.output).ok())
        .unwrap_or_default()
    };
    let (
        inbox_json,
        working_json,
        health_text,
        reports,
        idle,
        sessions_text,
        sitting,
        quiet,
        hosts,
    ) = tokio::join!(
        ask("__inbox"),
        ask("__working"),
        ask("__health"),
        crate::panes::reports(),
        crate::sessions::idle::list(IDLE_DAYS),
        crate::cli::tmux_capture(&[
            "list-sessions",
            "-f",
            crate::link::NOT_MIRRORED,
            "-F",
            "#{session_name}"
        ]),
        chunk_status,
        quiet,
        hosts,
    );
    // The clock being off is said by `chunk status`, not on every brief.
    let sitting = if sitting.starts_with("The chunk clock is off") {
        String::new()
    } else {
        sitting
    };
    let mut waiting: Vec<Entry> = serde_json::from_str(&inbox_json).unwrap_or_default();
    let health = health_reasons(&health_text);
    let config = crate::cli::config_or_default();
    let panes = crate::panes::list().await;
    let known: Option<Vec<Entry>> = serde_json::from_str(&working_json).unwrap_or_default();
    let mut working = beside_the_inbox(
        &panes,
        &mut waiting,
        &known.unwrap_or_default(),
        &config.agents,
        &reports,
        now,
    );
    // A host whose link is down is in the hosts' section with its reason, and
    // none of its agents are in the total.
    let mut uncounted = Vec::new();
    for v in hosts
        .iter()
        .filter(|v| v.state == crate::link::manager::State::Up)
    {
        match &v.working {
            Some(theirs) => working.extend(theirs.iter().cloned()),
            None => uncounted.push(v.name.clone()),
        }
    }
    // The inbox and the hosts are two answers, a moment apart: an agent in
    // both is listed where the inbox has it.
    working
        .retain(|w| w.host.is_empty() || !waiting.iter().any(|e| e.host == w.host && e.id == w.id));
    agents::sort(&mut waiting);
    agents::sort(&mut working);
    let last_snapshot = crate::server::state_dir()
        .and_then(|d| crate::sessions::store::last_stamp_in(&d))
        .map(|stamp| {
            let age = stamp_secs(&stamp).map_or(0, |t| now.saturating_sub(t));
            (stamp, age)
        });
    // Only in the week after this build first ran, because after that the
    // list is something somebody has seen and decided about, and a line on
    // every attach would be the nag this screen exists not to be. The check
    // is one small file read; the count behind it is a handful of tmux calls
    // and is skipped outside the week.
    let setup_open = if crate::setup::build_is_fresh() {
        Some(crate::setup::count().await.0)
    } else {
        None
    };
    // The same day `journal` opens on, so `j` is offered only when it has
    // something to show.
    let journal_today = crate::journal::select(
        &crate::journal::read_all(),
        now.saturating_sub(crate::sessions::idle::DAY),
        None,
    )
    .len();
    Brief {
        waiting,
        working,
        uncounted,
        health,
        idle,
        setup_open,
        sessions: sessions_text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count(),
        last_snapshot,
        sitting,
        quiet,
        journal_today,
        hosts: hosts
            .iter()
            .map(|v| crate::hosts::brief_line(v, now))
            .collect(),
    }
}

/// This machine's agents that the inbox doesn't hold: the busy ones and the
/// ones being read, in order.
///
/// The inbox is a tick old and the panes are now, so the inbox has the last
/// word on an agent in both, and one that stopped since the last tick joins
/// `waiting` with nothing said yet. Left out, the total would be short by it.
/// `known` is the daemon's own list of them, which has been watching and can
/// say how long each has been at it.
fn beside_the_inbox(
    panes: &[crate::panes::Pane],
    waiting: &mut Vec<Entry>,
    known: &[Entry],
    config: &crate::config::Agents,
    reports: &crate::panes::Reports,
    now: u64,
) -> Vec<Entry> {
    let mut working = Vec::new();
    for pane in panes.iter().filter(|p| !p.mirrored) {
        if !crate::panes::is_agent(pane.name(), &config.programs)
            || waiting.iter().any(|e| e.host.is_empty() && e.id == pane.id)
        {
            continue;
        }
        let report = reports.get(&pane.id).copied();
        let state = crate::panes::state(pane, true, report, now, config.waiting_secs);
        let mut e = crate::inbox::entry(pane, state, report, "", String::new(), &[]);
        if let Some(k) = known.iter().find(|k| k.id == e.id && k.state == e.state) {
            e.since = k.since;
        }
        if state.is_waiting() {
            // Nothing was captured, which is what `has_news` goes by.
            e.seen = 0;
            waiting.push(e);
        } else {
            working.push(e);
        }
    }
    working
}

/// The health mark's reasons, less quiet hours.
///
/// The daemon puts quiet on the mark so a silent bar reads as chosen, but on
/// the brief it has a line of its own and a key, `z`, that ends it. Left in,
/// it would be said twice, offer `h` for something an acknowledgement cannot
/// clear, and open the popup on attach in the hours somebody asked not to be
/// nagged.
pub fn health_reasons(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !crate::quiet::is_status_line(l))
        .map(str::to_string)
        .collect()
}

/// `brief`: print the screen; in a terminal, wait for keys and act on them.
///
/// `--hook` is the `client-attached` half: it opens the popup only when there
/// is news, and otherwise says nothing, so attaching to a quiet server stays
/// quiet. The binary is named by its own path for the reason `start --hook`
/// gives: a popup's shell has the tmux server's PATH.
///
/// `busy` and `filter` are `b` and `f` from the command line, for the printed
/// list and for the screen the keys start on.
pub async fn run(print: bool, hook: bool, busy: bool, filter: &str) -> anyhow::Result<()> {
    let b = gather().await;
    if hook {
        if !b.has_news() {
            return Ok(());
        }
        let me = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "tmux-companion".to_string());
        // The brief draws its own frame, so tmux's border goes where tmux
        // can leave it off, as it does for the pickers.
        let command = format!("{me} brief");
        let mut args = vec!["display-popup"];
        if crate::setup::catalog::popups_take_b() {
            args.push("-B");
        }
        args.extend(["-E", "-w", "90%", "-h", "75%", &command]);
        crate::cli::tmux(&args).await;
        return Ok(());
    }
    let view = View {
        filter: Filter::parse(filter),
        working: busy,
        page: None,
    };
    if print || !std::io::stdin().is_terminal() {
        let paint = crate::picker::Paint::for_stdout(print);
        print!(
            "{}",
            render_in(&b, &view, crate::panes::now_secs(), &paint, None)
        );
        return Ok(());
    }
    keyed(
        b,
        View {
            page: Some(0),
            ..view
        },
    )
    .await
}

/// How an action left the brief.
enum Done {
    /// It went somewhere, or handed over; the brief is over.
    Left,
    /// It did its thing here, and this is the line that says what happened.
    Stay(Option<String>),
}

/// What the line under the brief is for.
enum Under {
    /// What the last key did, or nothing.
    Said(Option<String>),
    /// A number half typed.
    Number(String),
    /// The filter, as far as it is typed.
    Filter(String),
}

/// The drawn brief: the screen, the footer, and one key at a time.
async fn keyed(mut b: Brief, mut view: View) -> anyhow::Result<()> {
    let paint = crate::picker::Paint::for_stdout(false);
    let mut under = Under::Said(None);
    loop {
        draw(&b, &view, &paint, &under)?;
        let key = read_key()?;
        let pending = match under {
            Under::Filter(typed) => {
                under = match type_filter(&typed, key) {
                    (typed, None) => Under::Filter(typed),
                    (typed, Some(apply)) => {
                        if apply {
                            view = filtered(&view, &typed);
                        }
                        Under::Said(None)
                    }
                };
                continue;
            }
            Under::Number(n) => n,
            Under::Said(_) => String::new(),
        };
        under = match press(&pending, key, &numbers(&b, &view)) {
            // A line about the key before is not about this one.
            Pressed::Pending(p) if p.is_empty() => Under::Said(None),
            Pressed::Pending(p) => Under::Number(p),
            Pressed::Answer(answer) => match choose(&b, &view, &answer) {
                Action::Leave => return Ok(()),
                Action::Say(text) => Under::Said(Some(text)),
                Action::Look(next) => {
                    view = next;
                    Under::Said(None)
                }
                Action::AskFilter => Under::Filter(String::new()),
                action => match act(action, &b, Some(&paint)).await? {
                    Done::Left => return Ok(()),
                    Done::Stay(line) => {
                        b = gather().await;
                        Under::Said(line)
                    }
                },
            },
        };
    }
}

/// Clear the terminal and print the brief from the top, the footer, and the
/// line that says what the last key did or what it is waiting for.
fn draw(b: &Brief, view: &View, paint: &crate::picker::Paint, under: &Under) -> anyhow::Result<()> {
    use crate::picker::Tone;
    // Two cells of frame and the cell of space inside it on each side.
    let width = ratatui::crossterm::terminal::size()
        .ok()
        .map(|(w, _)| (w as usize).saturating_sub(4));
    let mut text = render_in(b, view, crate::panes::now_secs(), paint, width);
    // The keys go on the frame's own hint row, where every picker has them;
    // what the last key did stays under the brief, nearest where you read.
    text.push('\n');
    match under {
        Under::Number(n) => {
            if let Some(line) = pending_line(n) {
                text.push_str(&format!("{}\n", paint.ink(&line, Tone::Strong)));
            }
        }
        Under::Filter(typed) => {
            text.push_str(&format!("{FILTER_HELP}\n"));
            text.push_str(&paint.ink(&filter_prompt(typed), Tone::Strong));
            text.push('\n');
        }
        Under::Said(Some(said)) => {
            text.push_str(&format!("{}\n", paint.ink(said, Tone::Strong)));
        }
        Under::Said(None) => {}
    }
    // Framed the way the inbox is, since the brief opens from the same bar
    // and lists the same agents.
    let look = crate::cli::config_or_default()
        .picker
        .resolved(crate::config::Picker::Panes)
        .look;
    crate::picker::show_framed(
        &text,
        &footer(b, view),
        "[ Brief ]",
        crate::tmux::icons::HEALTH,
        &look,
        paint,
    )
}

/// One key, read in raw mode, with the terminal put back before returning so
/// everything printed between keys is ordinary lines.
fn read_key() -> anyhow::Result<Key> {
    use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    use ratatui::crossterm::terminal;
    terminal::enable_raw_mode()?;
    let read = (|| -> anyhow::Result<Key> {
        loop {
            let Event::Key(k) = event::read()? else {
                continue;
            };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            return Ok(match k.code {
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => Key::Interrupt,
                KeyCode::Char(c) => Key::Char(c),
                KeyCode::Enter => Key::Enter,
                KeyCode::Esc => Key::Esc,
                KeyCode::Backspace => Key::Backspace,
                _ => continue,
            });
        }
    })();
    terminal::disable_raw_mode()?;
    read
}

/// Do what was asked. `paint` is the drawn brief's; `None` is screen-reader
/// mode, which prints plain and asks in lines.
async fn act(
    action: Action,
    b: &Brief,
    paint: Option<&crate::picker::Paint>,
) -> anyhow::Result<Done> {
    use std::io::{BufRead, Write};
    Ok(match action {
        Action::Go(target, label) => {
            if paint.is_none() {
                println!("Going to {label}.");
            }
            match target {
                Target::Pane(id) => crate::panes::jump(&id).await,
                Target::HostPane { host, at, pane } => {
                    if let Err(e) = crate::remote::open_at_pane(&host, &at, &pane).await {
                        return Ok(Done::Stay(Some(format!("Could not go to {label}: {e}"))));
                    }
                }
            }
            Done::Left
        }
        Action::Idle => {
            // What `sessions idle` does, the pick and the close after it.
            if let Some(name) = crate::sessions::idle::run(IDLE_DAYS, false).await? {
                crate::cli::run_close_project(Some(name), false, true).await?;
            }
            Done::Left
        }
        Action::Ack => {
            let args = crate::proto::HealthArgs { ack: true };
            let line =
                match crate::client::send(crate::proto::Request::build("health", &args)).await {
                    Ok(r) => match r.error {
                        Some(e) => format!("Not acknowledged: {e}"),
                        None => sentence(&r.output.lines().collect::<Vec<_>>().join("; ")),
                    },
                    Err(e) => format!("Not acknowledged: {e}"),
                };
            Done::Stay(Some(line))
        }
        Action::Doctor => {
            let report = match paint {
                Some(p) => {
                    use ratatui::crossterm::{cursor::MoveTo, execute, terminal};
                    execute!(
                        std::io::stdout(),
                        terminal::Clear(terminal::ClearType::All),
                        MoveTo(0, 0)
                    )?;
                    crate::doctor::report_in(p).await
                }
                None => crate::doctor::report().await,
            };
            print!("{report}");
            print!(
                "\n{}",
                if paint.is_some() {
                    "press enter to go back to the brief "
                } else {
                    "Enter goes back to the brief. "
                }
            );
            std::io::stdout().flush()?;
            let mut line = String::new();
            let _ = std::io::stdin().lock().read_line(&mut line);
            Done::Stay(None)
        }
        Action::Save => {
            let config = crate::cli::config_or_default();
            let line =
                match crate::sessions::timer::take_snapshot(&config.sessions, &[], false, false)
                    .await
                {
                    Ok(taken) => {
                        let snap = &taken.captured.snapshot;
                        let n =
                            |n: usize, what: &str| format!("{n} {what}{}", crate::cli::plural(n));
                        format!(
                            "Saved a snapshot: {}, {}, {}.",
                            n(snap.session.len(), "session"),
                            n(snap.window_count(), "window"),
                            n(snap.pane_count(), "pane")
                        )
                    }
                    Err(e) => format!("No snapshot taken: {e}"),
                };
            Done::Stay(Some(line))
        }
        Action::Quiet => {
            let on = b.quiet.is_none();
            let args = crate::proto::QuietArgs {
                secs: Some(if on { 3600 } else { 0 }),
                ..Default::default()
            };
            let line =
                match crate::client::send(crate::proto::Request::build("__quiet", &args)).await {
                    Ok(r) if r.error.is_none() => {
                        let status = r.output.trim().to_string();
                        match (on, crate::quiet::is_status_line(&status)) {
                            (true, _) => format!("Quiet hours on: {status}."),
                            (false, false) => "Quiet hours off.".to_string(),
                            // A Focus is the system's to end, not this key's.
                            (false, true) if status.starts_with("quiet while") => {
                                format!("Still {status}; ending the Focus ends it.")
                            }
                            // Off from the timer, but a daily window from the
                            // config is still running, and only the config ends
                            // that.
                            (false, true) => {
                                format!("Still quiet from [quiet] daily: {status}.")
                            }
                        }
                    }
                    Ok(r) => format!("Quiet hours unchanged: {}", r.error.unwrap_or_default()),
                    Err(e) => format!("Quiet hours unchanged: {e}"),
                };
            Done::Stay(Some(line))
        }
        Action::Inbox => {
            crate::inbox::run(false).await?;
            Done::Left
        }
        Action::Journal => {
            crate::journal::run(false, None, 1).await?;
            Done::Left
        }
        Action::Leave | Action::Look(_) | Action::AskFilter => Done::Left,
        Action::Say(text) => Done::Stay(Some(text)),
    })
}

/// A report line as a sentence: capital first, full stop last.
fn sentence(text: &str) -> String {
    let t = text.trim();
    let mut chars = t.chars();
    let mut out: String = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_goes_back_to_the_seconds_it_came_from() {
        for secs in [
            0i64,
            951_868_800,
            1_709_210_096,
            1_790_067_600,
            1_790_427_176,
        ] {
            let stamp = crate::sessions::store::stamp_from(secs);
            assert_eq!(stamp_secs(&stamp), Some(secs as u64), "{stamp}");
        }
        assert_eq!(stamp_secs("2026-09-26"), None);
        assert_eq!(stamp_secs("20261326T000000"), None);
    }

    #[test]
    fn a_quiet_server_is_two_lines_and_no_news() {
        let b = Brief {
            sessions: 3,
            ..Default::default()
        };
        assert!(!b.has_news());
        let text = render(&b, 1000);
        assert!(text.starts_with("Nothing is waiting on you.\n"), "{text}");
        assert!(text.contains("Health: ok\n"), "{text}");
        assert!(text.contains("\n3 sessions, no snapshot yet\n"), "{text}");
        assert!(!text.contains("Idle for"), "{text}");
        assert!(!text.contains("setup"), "{text}");
    }

    #[test]
    fn the_sitting_is_one_line_in_words_and_never_news() {
        let b = Brief {
            sitting: "1 hr 7 min, 17 min passed break time".to_string(),
            ..Default::default()
        };
        assert!(!b.has_news());
        let text = render(&b, 1000);
        assert!(
            text.contains("Sitting: 1 hr 7 min, 17 min passed break time\n"),
            "{text}"
        );
        assert!(!render(&Brief::default(), 1000).contains("Sitting"));
    }

    #[test]
    fn the_setup_line_shows_only_with_something_open_and_is_never_news() {
        let b = Brief {
            setup_open: Some(4),
            ..Default::default()
        };
        assert!(
            !b.has_news(),
            "an open setup item must not open the popup on attach"
        );
        let text = render(&b, 1000);
        assert!(text.contains("4 setup items open"), "{text}");
        assert!(text.contains("tmux-companion setup"), "{text}");
        for quiet in [Some(0), None] {
            let b = Brief {
                setup_open: quiet,
                ..Default::default()
            };
            assert!(!render(&b, 1000).contains("setup"));
        }
    }

    #[test]
    fn a_waiting_agent_and_a_health_reason_are_news_and_come_first() {
        let pane = crate::panes::Pane {
            session: "api".into(),
            window_index: 2,
            window_name: "ai".into(),
            pane_index: 1,
            id: "%7".into(),
            command: "claude".into(),
            path: "/home/me/w/api".into(),
            title: "laptop".into(),
            visible: false,
            activity: 700,
            in_mode: false,
            host: "laptop".into(),
            bell: false,
            session_id: String::new(),
            accent: String::new(),
            pid: 0,
            identity: None,
            mirrored: false,
            theme_file: String::new(),
        };
        let asked = |lines: &str| {
            crate::inbox::entry(
                &pane,
                crate::panes::State::Waiting(300),
                None,
                "/home/me",
                lines.into(),
                &[],
            )
        };
        let b = Brief {
            waiting: vec![asked("> Continue? (y/n)")],
            health: vec![
                "config.toml changed after the daemon started; run tmux-companion restart".into(),
            ],
            sessions: 1,
            last_snapshot: Some(("20260926T133256".into(), 720)),
            ..Default::default()
        };
        assert!(b.has_news());
        let text = render(&b, 1000);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Total agents (1), asking/waiting (1), done (0)");
        assert_eq!(
            lines[2],
            "  api:2.1  claude  waiting  5m  > Continue? (y/n)"
        );
        assert!(text.contains("Health\n  config.toml changed"), "{text}");
        assert!(
            text.ends_with("1 session, last snapshot 12m ago\n"),
            "{text}"
        );
        // Painted, the state is amber and the question is italic, and the
        // pane it is in is neither: the tone sits on the cell, not the row.
        let painted = render_in(
            &b,
            &View::default(),
            1000,
            &crate::picker::Paint {
                escapes: true,
                ..crate::picker::Paint::default()
            },
            None,
        );
        let row = painted.lines().nth(2).unwrap_or_default();
        assert!(row.contains("\x1b[38;5;214mwaiting"), "{row:?}");
        assert!(row.contains("\x1b[3m> Continue? (y/n)"), "{row:?}");
        assert!(row.contains("\x1b[1mapi:2.1"), "{row:?}");
        assert!(!row.contains("214mapi"), "{row:?}");
        // An agent that said `done` is listed, but it is not news.
        let mut done = asked("Here is the diff.");
        done.state = "done".into();
        let quiet = Brief {
            waiting: vec![done],
            sessions: 1,
            ..Default::default()
        };
        assert!(!quiet.has_news());
        assert!(render(&quiet, 1000).contains("done"));
    }

    fn agent(at: &str, question: &str) -> Entry {
        let (session, rest) = at.split_once(':').unwrap_or((at, "1.0"));
        let pane = crate::panes::Pane {
            session: session.into(),
            window_index: rest[..1].parse().unwrap_or(1),
            window_name: "ai".into(),
            pane_index: rest[2..].parse().unwrap_or(0),
            id: format!("%{session}"),
            command: "claude".into(),
            path: "/home/me/w/api".into(),
            title: "laptop".into(),
            visible: false,
            activity: 700,
            in_mode: false,
            host: "laptop".into(),
            bell: false,
            session_id: String::new(),
            accent: String::new(),
            pid: 0,
            identity: None,
            mirrored: false,
            theme_file: String::new(),
        };
        crate::inbox::entry(
            &pane,
            crate::panes::State::Waiting(300),
            None,
            "/home/me",
            question.into(),
            &[],
        )
    }

    fn idle(name: &str) -> IdleSession {
        IdleSession {
            name: name.into(),
            path: format!("/home/me/w/{name}"),
            windows: 1,
            idle: 5 * crate::sessions::idle::DAY,
        }
    }

    /// Two agents, a health reason, one idle session.
    fn few() -> Brief {
        Brief {
            waiting: vec![
                agent("api:2.1", "> Continue? (y/n)"),
                agent("web:1.0", "> Which branch?"),
            ],
            health: vec!["a timer failed: sessions".into()],
            idle: vec![idle("old-spike")],
            sessions: 3,
            last_snapshot: Some(("20260926T133256".into(), 720)),
            journal_today: 4,
            ..Default::default()
        }
    }

    /// `n` stopped agents in sessions `s1` up, the first on `vm`, and one
    /// busy.
    fn many(n: usize) -> Brief {
        let mut waiting: Vec<Entry> = (1..=n)
            .map(|i| agent(&format!("s{i}:1.0"), "> Continue? (y/n)"))
            .collect();
        if let Some(first) = waiting.first_mut() {
            first.host = "vm".into();
        }
        let mut busy = agent("hard:1.0", "");
        busy.state = "busy".into();
        Brief {
            waiting,
            working: vec![busy],
            ..Default::default()
        }
    }

    fn on_page(page: usize) -> View {
        View {
            page: Some(page),
            ..View::default()
        }
    }

    fn drawn(b: &Brief, view: &View) -> String {
        render_in(b, view, 1000, &crate::picker::Paint::plain(), Some(100))
    }

    /// The answer a run of keys ends in, pressed on this page.
    fn keys(b: &Brief, view: &View, typed: &str) -> Pressed {
        let mut pending = String::new();
        for c in typed.chars() {
            match press(&pending, Key::Char(c), &numbers(b, view)) {
                Pressed::Pending(p) => pending = p,
                done => return done,
            }
        }
        Pressed::Pending(pending)
    }

    #[test]
    fn only_agents_have_numbers_and_the_printed_list_has_none() {
        let text = drawn(&few(), &View::paged());
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[2].starts_with("  1  api:2.1  claude"), "{text}");
        assert!(lines[3].starts_with("  2  web:1.0  claude"), "{text}");
        assert!(
            text.contains("\nIdle for 3+ days: 1 session (old-spike)\n"),
            "{text}"
        );
        assert_eq!(numbers(&few(), &View::paged()), 1..3);
        assert!(render(&few(), 1000).contains("\n  api:2.1"));
    }

    #[test]
    fn a_page_keeps_its_numbers_and_says_what_is_above_and_below() {
        let b = many(14);
        let text = drawn(&b, &on_page(1));
        assert!(
            text.starts_with("Total agents (15), asking/waiting (14), done (0), busy (1)\n\n"),
            "{text}"
        );
        assert!(text.contains("\n  1-6  6 waiting\n   7  s7:1.0"), "{text}");
        assert!(text.contains("\n  12  s12:1.0"), "{text}");
        assert!(text.contains("\n  13-14  2 waiting\n"), "{text}");
        assert!(
            !text.contains("s6:1.0") && !text.contains("s13:1.0"),
            "{text}"
        );
        // The printed list has every stopped agent and no page.
        let all = render(&b, 1000);
        assert!(
            all.contains("s1:1.0 on vm") && all.contains("s14:1.0"),
            "{all}"
        );
        assert!(!all.contains("hard:1.0"), "{all}");
    }

    #[test]
    fn a_number_is_as_few_keys_as_its_page_allows_and_never_waits_for_enter() {
        let b = many(107);
        let answer = |page, typed: &str| keys(&b, &on_page(page), typed);
        assert_eq!(answer(0, "1"), Pressed::Answer("1".into()));
        assert_eq!(answer(1, "7"), Pressed::Answer("7".into()));
        assert_eq!(answer(1, "1"), Pressed::Pending("1".into()));
        assert_eq!(answer(1, "12"), Pressed::Answer("12".into()));
        // Nothing on this page starts with a 3, so it answers, to be refused.
        assert_eq!(answer(1, "3"), Pressed::Answer("3".into()));
        assert_eq!(answer(2, "18"), Pressed::Answer("18".into()));
        // 97 to 102.
        assert_eq!(answer(16, "98"), Pressed::Answer("98".into()));
        assert_eq!(answer(16, "10"), Pressed::Pending("10".into()));
        assert_eq!(answer(16, "101"), Pressed::Answer("101".into()));
    }

    #[test]
    fn a_number_goes_to_an_agent_on_the_page_and_to_no_other() {
        let b = many(8);
        assert_eq!(
            choose(&b, &on_page(0), " 2\n"),
            Action::Go(Target::Pane("%s2".into()), "s2:1.0, claude".into())
        );
        assert_eq!(
            choose(&b, &on_page(0), "1"),
            Action::Go(
                Target::HostPane {
                    host: "vm".into(),
                    at: "s1:1.0".into(),
                    pane: "%s1".into(),
                },
                "s1:1.0 on vm, claude".into()
            )
        );
        assert_eq!(
            choose(&b, &on_page(0), "8"),
            Action::Say("There is no 8 on this page. It has 1-6.".into())
        );
        assert_eq!(
            choose(&b, &on_page(1), "8"),
            Action::Go(Target::Pane("%s8".into()), "s8:1.0, claude".into())
        );
        assert_eq!(
            choose(&Brief::default(), &on_page(0), "1"),
            Action::Say("There is no 1: nothing here has a number.".into())
        );
    }

    #[test]
    fn n_and_p_turn_the_page_and_say_when_there_is_none() {
        let b = many(8);
        assert_eq!(choose(&b, &on_page(0), "n"), Action::Look(on_page(1)));
        assert_eq!(choose(&b, &on_page(1), "p"), Action::Look(on_page(0)));
        let says = |b: &Brief, page, key: &str| match choose(b, &on_page(page), key) {
            Action::Say(text) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(says(&b, 1, "n"), "This is the last page.");
        assert_eq!(says(&b, 0, "p"), "This is the first page.");
        assert_eq!(
            says(&many(3), 0, "n"),
            "Every agent listed is on this page."
        );
        // Agents left while the second page was up: it is the first now.
        assert_eq!(numbers(&many(3), &on_page(1)), 1..4);
        assert_eq!(says(&many(3), 1, "p"), "This is the first page.");
    }

    #[test]
    fn b_adds_the_busy_agents_at_the_end_and_takes_them_away() {
        let b = many(2);
        let Action::Look(with) = choose(&b, &View::paged(), "b") else {
            panic!("b did nothing");
        };
        assert!(drawn(&b, &with).contains("\n  3  hard:1.0"));
        assert_eq!(choose(&b, &with, "b"), Action::Look(View::paged()));
        assert_eq!(
            choose(&few(), &View::paged(), "b"),
            Action::Say("No agent is busy.".into())
        );
    }

    #[test]
    fn a_filter_numbers_from_one_and_escape_clears_it_before_it_closes() {
        let b = many(8);
        assert_eq!(choose(&b, &on_page(1), "f"), Action::AskFilter);
        let view = filtered(&on_page(1), "s:s8");
        let text = drawn(&b, &view);
        assert!(
            text.starts_with("Total agents (9), asking/waiting (8), done (0), busy (1)\nFilter s:s8: 1 of 8 shown\n"),
            "{text}"
        );
        assert!(text.contains("\n  1  s8:1.0"), "{text}");
        assert_eq!(
            press("", Key::Esc, &numbers(&b, &view)),
            Pressed::Answer("esc".into())
        );
        assert_eq!(choose(&b, &view, "esc"), Action::Look(on_page(0)));
        assert_eq!(choose(&b, &on_page(0), "esc"), Action::Leave);
        // As a typed answer it comes with its words.
        assert_eq!(choose(&b, &on_page(1), "f s:s8"), Action::Look(view));
        let none = filtered(&on_page(0), "h:nowhere");
        assert!(drawn(&b, &none).contains("No agent matches the filter."));
        assert!(numbers(&b, &none).is_empty());
    }

    #[test]
    fn typing_a_filter_takes_every_letter_and_escape_drops_it() {
        assert_eq!(type_filter("s:", Key::Char('q')), ("s:q".into(), None));
        assert_eq!(type_filter("s:q", Key::Backspace), ("s:".into(), None));
        assert_eq!(type_filter("s:q", Key::Enter), ("s:q".into(), Some(true)));
        assert_eq!(type_filter("s:q", Key::Esc), ("s:q".into(), Some(false)));
    }

    #[test]
    fn the_footer_names_only_the_keys_that_do_something_now() {
        assert_eq!(
            footer(&few(), &View::paged()),
            "1-2 go there   f filter   c close idle   h ack health   d doctor   i inbox   j journal   s save   z quiet 1h   q close"
        );
        assert_eq!(
            footer(&many(14), &filtered(&on_page(0), "s:s")),
            "1-6 go there   n next   b show busy   f filter   esc clear filter   d doctor   i inbox   s save   z quiet 1h   q close"
        );
        assert!(footer(&many(14), &on_page(1)).starts_with("7-12 go there   n next   p back"));
        let quiet = Brief {
            quiet: Some("quiet for 40m more".into()),
            ..Default::default()
        };
        assert_eq!(
            footer(&quiet, &View::paged()),
            "d doctor   s save   z end quiet   q close"
        );
    }

    #[test]
    fn every_key_the_question_names_is_one_choose_knows() {
        let b = Brief {
            idle: vec![idle("old")],
            health: vec!["a timer failed".into()],
            journal_today: 1,
            ..many(14)
        };
        let view = filtered(&on_page(1), "s:s");
        let view = View {
            page: Some(1),
            ..view
        };
        let asked = question(&b, &view);
        for (said, key) in [
            ("a number from 7 to 12", "7"),
            ("n for the next", "n"),
            ("p for the agents before", "p"),
            ("b to add", "b"),
            ("f and words", "f s:api"),
            ("esc to clear", "esc"),
            ("c to pick", "c"),
            ("h to", "h"),
            ("j for", "j"),
        ] {
            assert!(asked.contains(said), "{said}: {asked}");
            assert!(
                !matches!(choose(&b, &view, key), Action::Say(_)),
                "{key} does nothing"
            );
        }
    }

    #[test]
    fn a_letter_answers_at_once() {
        let b = few();
        for (key, action) in [
            ("h", Action::Ack),
            ("d", Action::Doctor),
            ("i", Action::Inbox),
            ("j", Action::Journal),
            ("c", Action::Idle),
            ("s", Action::Save),
            ("z", Action::Quiet),
            ("q", Action::Leave),
            ("", Action::Leave),
            ("Q", Action::Leave),
        ] {
            assert_eq!(choose(&b, &View::paged(), key), action, "{key:?}");
        }
        assert!(
            matches!(choose(&b, &View::paged(), "x"), Action::Say(s) if s == "x is not one of the keys; ? lists them.")
        );
    }

    #[test]
    fn a_key_with_nothing_to_act_on_says_so_and_does_nothing() {
        let b = Brief::default();
        for key in ["h", "i", "j", "c", "b", "f", "n", "p"] {
            assert!(
                matches!(choose(&b, &View::paged(), key), Action::Say(_)),
                "{key}"
            );
        }
    }

    #[test]
    fn escape_or_a_letter_drops_half_a_number() {
        let page = 7..13;
        let gone = Pressed::Pending(String::new());
        assert_eq!(press("1", Key::Esc, &page), gone);
        assert_eq!(press("1", Key::Char('q'), &page), gone);
        assert_eq!(press("1", Key::Backspace, &page), gone);
        assert_eq!(
            press("1", Key::Interrupt, &page),
            Pressed::Answer("q".into())
        );
        assert_eq!(press("", Key::Enter, &page), Pressed::Answer(String::new()));
        assert_eq!(pending_line(""), None);
        assert_eq!(
            pending_line("1").as_deref(),
            Some("1: another digit   esc cancels")
        );
    }

    #[test]
    fn an_agent_that_stopped_since_the_last_tick_is_counted_once() {
        let config = crate::config::Agents {
            programs: vec!["claude".into()],
            waiting_secs: 60,
            ..Default::default()
        };
        let pane = |id: &str, activity, in_mode| crate::panes::Pane {
            session: "api".into(),
            window_index: 1,
            window_name: "ai".into(),
            pane_index: 0,
            id: id.into(),
            command: "claude".into(),
            path: "/w".into(),
            title: String::new(),
            visible: false,
            activity,
            in_mode,
            host: "laptop".into(),
            bell: false,
            session_id: String::new(),
            accent: String::new(),
            pid: 0,
            identity: None,
            mirrored: false,
            theme_file: String::new(),
        };
        let mut waiting = vec![agent("held:1.0", "?")];
        waiting[0].id = "%1".into();
        let panes = [
            pane("%1", 990, false),
            pane("%2", 100, false),
            pane("%3", 990, false),
            pane("%4", 100, true),
        ];
        let working = beside_the_inbox(
            &panes,
            &mut waiting,
            &[Entry {
                id: "%3".into(),
                state: "busy".into(),
                since: 400,
                ..Default::default()
            }],
            &config,
            &crate::panes::Reports::default(),
            1000,
        );
        let said = |list: &[Entry]| -> Vec<(String, String)> {
            list.iter()
                .map(|e| (e.id.clone(), e.state.clone()))
                .collect()
        };
        assert_eq!(
            said(&waiting),
            [
                ("%1".into(), "waiting".into()),
                ("%2".into(), "waiting".into())
            ]
        );
        assert_eq!(
            said(&working),
            [
                ("%3".into(), "busy".into()),
                ("%4".into(), "reading".into())
            ]
        );
        assert_eq!(working[0].since, 400, "how long it has been busy");
        // The one the inbox hasn't got is listed, and opens no popup.
        let news = |waiting: Vec<Entry>| {
            Brief {
                waiting,
                ..Default::default()
            }
            .has_news()
        };
        assert!(news(vec![waiting[0].clone()]));
        assert!(!news(vec![waiting[1].clone()]));
    }

    #[test]
    fn quiet_hours_are_not_a_health_reason_on_the_brief() {
        let text = "quiet for 40m more\nconfig.toml changed after the daemon started\n\n";
        assert_eq!(
            health_reasons(text),
            ["config.toml changed after the daemon started"]
        );
        let b = Brief {
            health: health_reasons("quiet for 40m more\n"),
            quiet: Some("quiet for 40m more".into()),
            ..Default::default()
        };
        assert!(!b.has_news(), "quiet must not open the popup on attach");
        assert!(!offers(&b, &View::paged()).contains(&Offer::Ack));
    }
}
