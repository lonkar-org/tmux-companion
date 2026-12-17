//! The agents waiting on you, with the question each one asked.
//!
//! The bar's `agents` segment says how many have stopped; this says which,
//! and shows the last lines of each one's screen, which is where the question
//! is. The daemon keeps it: every `[agents] interval_secs` it reads the pane
//! list, and the moment an agent flips from busy to waiting it captures that
//! pane's tail, so the question is on record even if the agent is on a window
//! nobody has looked at since. An agent that draws again drops off the list.
//!
//! The capture happens once per flip rather than on every read, and once more
//! each time the stopped agent draws and goes quiet again, so an agent that
//! waits an hour costs a `capture-pane` or two, not eighteen hundred. The
//! second look is for claude's recap, which it writes once it has sat idle.
//!
//! An agent that reports through its hooks (see `agent.rs`) arrives here as
//! `asked` or `done` the moment it says so, with the wait counted from the
//! hook rather than from the window's last draw; one that says nothing
//! arrives as `waiting` when the window has been quiet long enough, or as
//! `asked` when it rang the bell.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::panes::{self, Pane, Reported, Reports, State};

/// One agent that has stopped, as the daemon last saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Entry {
    /// `#{pane_id}`.
    pub id: String,
    /// `session:window.pane`, for the row.
    pub at: String,
    /// The program, with the pane's title when one was set.
    pub program: String,
    /// The directory it is in.
    pub path: String,
    /// When it stopped, in unix seconds: when the hook said so, or the
    /// window's activity time at the flip, which is when it last drew.
    pub since: u64,
    /// The last lines of its screen at the flip.
    pub lines: String,
    /// How it stopped: `asked`, `done` or `waiting`, the state's first word.
    #[serde(default = "waiting_word")]
    pub state: String,
    /// The one line of `lines` that is the question, picked at the capture
    /// with `[agents] question_skip`. Empty when the agent has said nothing.
    #[serde(default)]
    pub question: String,
    /// The recap the agent wrote while it sat idle, as one line, when that is
    /// the newest thing on its screen; empty otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recap: String,
    /// When the pane's state says it stopped, which tells two stops apart.
    /// The same as `since`, unless all it drew in between was furniture or a
    /// recap: then `since` is still the stop that mattered.
    #[serde(default)]
    pub stopped: u64,
    /// The window's activity this screen was captured at: newer activity
    /// means there is something the capture hasn't seen.
    #[serde(default)]
    pub seen: u64,
    /// The host the agent runs on, for one another machine's daemon told
    /// this one about over the link; empty for an agent here.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
}

impl Entry {
    /// Where it is, in words: `api:1.0`, or `api:1.0 on vm` for an agent on
    /// another host, so the host is said wherever the place is.
    pub fn place(&self) -> String {
        if self.host.is_empty() {
            self.at.clone()
        } else {
            format!("{} on {}", self.at, self.host)
        }
    }

    /// What it last said to you: the recap when that is the newest, the last
    /// sentence otherwise, and nothing when there is neither.
    pub fn last_words(&self) -> &str {
        if self.recap.is_empty() {
            &self.question
        } else {
            &self.recap
        }
    }
}

/// How an entry from before the `state` field stopped: quiet was the only
/// way there was.
fn waiting_word() -> String {
    "waiting".to_string()
}

/// What one read of the pane list changes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// Panes that were busy, or new, and are now waiting, with how: capture
    /// these.
    pub arrived: Vec<(Pane, State)>,
    /// Entries that are still waiting, keyed by pane id.
    pub kept: HashMap<String, Entry>,
    /// Panes of kept entries that have drawn since their capture and gone
    /// quiet again: capture these once more.
    pub again: Vec<Pane>,
}

/// What the daemon remembers of a pane's last stop, to tell a recap from a
/// new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    /// When it stopped.
    since: u64,
    /// The state it stopped in.
    state: String,
    /// Its last sentence, any recap left out.
    question: String,
}

/// Date an arrival by the stop it continues, and say whether it is one.
///
/// An agent without hooks is dated by its window's last draw, so a recap, or
/// an update notice, reads as a fresh stop: busy for a moment, then waiting
/// from now. The sentence above it is the one it had, and that is what tells.
/// With no sentence there is nothing to tell by, and it is a new stop.
pub fn continues(stops: &mut HashMap<String, Stop>, e: &mut Entry) -> bool {
    let same = stops
        .get(&e.id)
        .is_some_and(|s| !s.question.is_empty() && s.question == e.question && s.state == e.state);
    if same {
        if let Some(s) = stops.get(&e.id) {
            e.since = s.since;
        }
    } else {
        stops.insert(
            e.id.clone(),
            Stop {
                since: e.since,
                state: e.state.clone(),
                question: e.question.clone(),
            },
        );
    }
    same
}

/// Compare a fresh listing with what the inbox holds.
///
/// An entry survives while its pane is still an agent that is still waiting.
/// A pane that drew again, went into copy mode, changed program or vanished
/// takes its entry with it, and the next time it stops it arrives fresh, with
/// a new capture, because the question will be a new one.
///
/// One that stays and has drawn since its capture is captured again once it
/// has been quiet for `settle_secs`, so an agent whose status line redraws on
/// a clock isn't captured on every one.
pub fn step(
    held: &HashMap<String, Entry>,
    panes: &[Pane],
    programs: &[String],
    reports: &Reports,
    now: u64,
    waiting_secs: u64,
    settle_secs: u64,
) -> Step {
    let mut out = Step::default();
    // A grouped session another machine's mirror attached to lists every
    // pane of its group again: the agents are the group's, once.
    for pane in panes.iter().filter(|p| !p.mirrored) {
        if !panes::is_agent(pane.name(), programs) {
            continue;
        }
        let report = reports.get(&pane.id).copied();
        let state = panes::state(pane, true, report, now, waiting_secs);
        if !state.is_waiting() {
            continue;
        }
        let since = stopped_at(pane, report);
        match held.get(&pane.id) {
            Some(entry) if entry.stopped == since && entry.state == state.word() => {
                if pane.activity > entry.seen && now.saturating_sub(pane.activity) >= settle_secs {
                    out.again.push(pane.clone());
                }
                out.kept.insert(pane.id.clone(), entry.clone());
            }
            // Either new, or it drew something since the capture and stopped
            // again, or a hook has since said something else: the question
            // on screen may not be the one on record.
            _ => out.arrived.push((pane.clone(), state)),
        }
    }
    out
}

/// When a stopped agent stopped: the hook's time when it reported, the
/// window's last draw otherwise.
fn stopped_at(pane: &Pane, report: Option<Reported>) -> u64 {
    match report {
        Some(r) if r.state != panes::Report::Busy => r.at,
        _ => pane.activity,
    }
}

/// The activity a capture taken now can vouch for. tmux counts activity in
/// whole seconds, so a window that drew in this one may draw again in it
/// after the capture and look no newer.
fn seen_at(pane: &Pane, now: u64) -> u64 {
    if pane.activity >= now {
        now.saturating_sub(1)
    } else {
        pane.activity
    }
}

/// An entry for a pane that just stopped, with what its screen held.
pub fn entry(
    pane: &Pane,
    state: State,
    report: Option<Reported>,
    home: &str,
    lines: String,
    skip: &[regex::Regex],
) -> Entry {
    Entry {
        id: pane.id.clone(),
        at: format!("{}:{}.{}", pane.session, pane.window_index, pane.pane_index),
        program: panes::program(pane),
        path: crate::project::short_path(&pane.path, home),
        since: stopped_at(pane, report),
        question: question_in(&lines, skip),
        recap: recap_in(&lines, skip),
        lines,
        state: state.word().to_string(),
        host: String::new(),
        stopped: stopped_at(pane, report),
        seen: seen_at(pane, panes::now_secs()),
    }
}

/// The same stop with what its screen holds now.
fn recaptured(mut e: Entry, pane: &Pane, lines: String, skip: &[regex::Regex]) -> Entry {
    e.question = question_in(&lines, skip);
    e.recap = recap_in(&lines, skip);
    e.lines = lines;
    e.seen = seen_at(pane, panes::now_secs());
    e
}

/// `[agents] question_skip` compiled. A pattern that does not parse is left
/// out, the bargain every other pattern in the config makes: one bad row
/// costs its own line and not the inbox.
pub fn compile(patterns: &[String]) -> Vec<regex::Regex> {
    patterns
        .iter()
        .filter_map(|p| regex::Regex::new(p).ok())
        .collect()
}

/// Whether a line is a horizontal rule: ten or more rule characters, which is
/// what an agent draws above and below its input box. claude writes a
/// session's name into the end of the one above, `──────── api ─`, so what
/// comes after them is allowed when it ends in one too.
fn is_rule(line: &str) -> bool {
    let rule = |c: char| matches!(c, '─' | '━' | '═' | '-');
    let t = line.trim();
    t.chars().take_while(|c| rule(*c)).count() >= 10 && t.ends_with(rule)
}

/// Whether a line is the prompt an input box starts with.
fn is_prompt(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('❯') || t.starts_with('>')
}

/// A line without the sides of the box it may be in.
fn unboxed(line: &str) -> &str {
    line.trim()
        .trim_matches(|c| matches!(c, '│' | '┃' | '|'))
        .trim()
}

/// The screen above the input box.
///
/// claude, and the agents drawn like it, end the screen with a rule, a
/// prompt, a rule, and then a status line and a mode line of their own. grok
/// draws a box with corners round the prompt. None of that is anything the
/// agent said, and the status line is whatever its owner configured, so no
/// list of patterns could name it. The last rule, or box top, with a prompt
/// straight under it is where the input begins, and everything from there
/// down is cut. A dialog's options are not that: its question sits between
/// the box top and them.
fn above_the_input_box<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let begins = |i: usize| {
        let Some(next) = lines.get(i + 1) else {
            return false;
        };
        (is_rule(lines[i]) && is_prompt(next))
            || (lines[i].trim().starts_with('╭') && is_prompt(unboxed(next)))
    };
    match (0..lines.len()).rev().find(|&i| begins(i)) {
        Some(i) => lines[..i].to_vec(),
        None => lines.to_vec(),
    }
}

/// How a recap starts, in claude's words.
const RECAP: &str = "※ recap:";
/// The hint it may end with.
const RECAP_HINT: &str = "(turn off recaps in /config)";

/// Where the last recap on the screen is, as a range of lines, and its words.
///
/// It goes on over lines indented by exactly two spaces. The hint at the
/// right edge is indented by more, tool output starts with its own glyph, and
/// what a person typed is not indented at all.
fn last_recap(said: &[&str]) -> Option<(std::ops::Range<usize>, String)> {
    let first = said.iter().rposition(|l| l.trim().starts_with(RECAP))?;
    let mut words = said[first].trim()[RECAP.len()..].trim().to_string();
    let mut end = first + 1;
    while !words.ends_with(RECAP_HINT)
        && let Some(line) = said.get(end)
        && let Some(rest) = line.strip_prefix("  ")
        && !rest.starts_with([' ', '\u{a0}', '⎿', '✘', '✔'])
    {
        words.push(' ');
        words.push_str(rest.trim());
        end += 1;
    }
    let words = words.trim_end_matches(RECAP_HINT).trim().to_string();
    Some((first..end, words))
}

/// The lines of a capture that could be something the agent said.
fn said_in(lines: &str) -> Vec<&str> {
    let all: Vec<&str> = lines.lines().filter(|l| !l.trim().is_empty()).collect();
    above_the_input_box(&all)
}

/// Whether a line is something the agent drew rather than said.
fn is_furniture(line: &str, skip: &[regex::Regex]) -> bool {
    let l = unboxed(line);
    l.is_empty() || skip.iter().any(|re| re.is_match(l))
}

/// The recap, as one line, when it is the newest thing on the screen: with
/// anything but furniture under it, somebody has spoken since.
pub fn recap_in(lines: &str, skip: &[regex::Regex]) -> String {
    let said = said_in(lines);
    match last_recap(&said) {
        Some((at, words)) if said[at.end..].iter().all(|l| is_furniture(l, skip)) => words,
        _ => String::new(),
    }
}

/// The question, as one line: the last line of the capture that is something
/// the agent said, which is where a prompt waiting for an answer sits.
///
/// The input box and what is under it go first, then a recap, which says the
/// work over again, then every line a `skip` pattern matches, and the edges
/// of a box are taken off what is left, so a question inside a dialog reads as
/// the question.
///
/// Empty when that leaves nothing, and when the newest line is what a person
/// typed, at the left edge where a sent prompt is drawn: the agent has said
/// nothing since. A line of furniture in its place said less than that.
pub fn question_in(lines: &str, skip: &[regex::Regex]) -> String {
    let mut said = said_in(lines);
    if let Some((at, _)) = last_recap(&said) {
        said.drain(at);
    }
    said.iter()
        .rev()
        .find(|l| !is_furniture(l, skip))
        .filter(|l| !l.starts_with('❯'))
        .map(|l| unboxed(l).to_string())
        .unwrap_or_default()
}

/// Whether this pane's question is the one last written to the journal for
/// it, and if it is not, remember it as the last.
///
/// An agent with no hooks that redraws its status line and goes quiet again
/// is a new stop every time as far as the window can tell, and wrote the same
/// line every thirty seconds. Nothing new was said, so nothing new is
/// written.
pub fn is_repeat(last: &mut HashMap<String, String>, id: &str, question: &str) -> bool {
    if last.get(id).is_some_and(|q| q == question) {
        return true;
    }
    last.insert(id.to_string(), question.to_string());
    false
}

/// Which entries have waited past `after` seconds and have not been nudged.
///
/// `after` of zero means never, which is the default: a nudge is a
/// notification, and the bar already says how many are waiting. An agent
/// that said `done` is never due: it answered, and "has waited five
/// minutes" about every finished reply is the notification people turn off.
pub fn due(
    entries: &HashMap<String, Entry>,
    nudged: &HashSet<String>,
    now: u64,
    after: u64,
) -> Vec<Entry> {
    if after == 0 {
        return Vec::new();
    }
    let mut out: Vec<Entry> = entries
        .values()
        .filter(|e| e.state != "done")
        .filter(|e| !nudged.contains(&e.id) && now.saturating_sub(e.since) >= after)
        .cloned()
        .collect();
    out.sort_by(|a, b| a.at.cmp(&b.at));
    out
}

/// The command that nudges about one entry.
///
/// Empty means tmux's own `display-message`. A configured one gets
/// `{program}`, `{at}`, `{waited}` and `{question}` substituted anywhere they
/// appear, so a desktop notifier can be given a title and a body.
///
/// `message_ms` is how long tmux shows it, zero until a key is pressed:
/// `[notify] message_ms`, one setting for every message this daemon puts up.
pub fn nudge_command(e: &Entry, now: u64, configured: &[String], message_ms: u64) -> Vec<String> {
    let waited = panes::age(now.saturating_sub(e.since));
    let question = &e.question;
    if configured.is_empty() {
        return vec![
            "tmux".to_string(),
            "display-message".to_string(),
            "-d".to_string(),
            message_ms.to_string(),
            format!(
                "tmux-companion: {} in {} has waited {waited}",
                e.program, e.at
            ),
        ];
    }
    configured
        .iter()
        .map(|a| {
            a.replace("{program}", &e.program)
                .replace("{at}", &e.at)
                .replace("{waited}", &waited)
                .replace("{question}", question)
        })
        .collect()
}

/// This machine's agents that haven't stopped, in order: the busy ones and
/// the ones whose pane somebody is reading.
///
/// `since` is when that began, which is what is worth knowing about a busy
/// agent, and it stays put: the last draw would be a different time on every
/// pass, and a list that differs on every pass is pushed to every machine
/// watching on every pass. `turns` knows when a turn began.
pub fn working(
    held: &[Entry],
    panes: &[Pane],
    seen: &[(String, State)],
    turns: &HashMap<String, u64>,
    now: u64,
) -> Vec<Entry> {
    let mut out: Vec<Entry> = seen
        .iter()
        .filter(|(_, state)| !state.is_waiting())
        .filter_map(|(id, state)| {
            let pane = panes.iter().find(|p| p.id == *id)?;
            let mut e = entry(pane, *state, None, "", String::new(), &[]);
            // The mark an agent animates in front of its title is another
            // thing that would differ every time.
            e.program = crate::brief::agents::unmarked(&e.program);
            e.since = held
                .iter()
                .find(|h| h.id == e.id && h.state == e.state)
                .map(|h| h.since)
                .or_else(|| turns.get(id).copied())
                .unwrap_or(now);
            (e.stopped, e.seen) = (0, 0);
            Some(e)
        })
        .collect();
    crate::brief::agents::sort(&mut out);
    out
}

/// Entries in a steady order, the longest wait first. The picker and the
/// brief put them in their own; this is what the link and the nudges read.
pub fn ordered(entries: &HashMap<String, Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = entries.values().cloned().collect();
    out.sort_by(|a, b| a.since.cmp(&b.since).then(a.at.cmp(&b.at)));
    out
}

/// When each agent's current turn began, keyed by pane id: the first tick it
/// read as busy. A `done` closes the turn, and one that ran past
/// `[journal] agent_min_secs` is worth a journal line.
///
/// A question in the middle does not close it: the wait for the answer is
/// part of how long the task took. A pane that vanishes, or goes quiet with
/// nothing reported, is forgotten, so an agent without hooks never gets a
/// line here.
pub fn turns_step(turns: &mut HashMap<String, u64>, seen: &[(String, State)], now: u64) {
    let mut live = HashSet::new();
    for (id, state) in seen {
        live.insert(id.as_str());
        match state {
            State::Busy => {
                turns.entry(id.clone()).or_insert(now);
            }
            State::Asked(_) | State::Done(_) | State::Reading => {}
            _ => {
                turns.remove(id);
            }
        }
    }
    turns.retain(|id, _| live.contains(id.as_str()));
}

/// The daemon's task: read, compare, capture the arrivals, nudge the overdue.
///
/// The pane list is read outside the lock and the captures run outside it
/// too; the lock is taken once to swap the inbox and once more to note what
/// was nudged. The agents segment's sample is stored on the way past, so the
/// bar reads a warm cache while this runs.
pub async fn inbox_loop(
    config: crate::config::Agents,
    journal: crate::config::Journal,
    message_ms: u64,
    earcons: crate::config::Earcons,
    state: std::sync::Arc<tokio::sync::Mutex<crate::server::state::ServerState>>,
) {
    let interval = std::time::Duration::from_secs(config.interval_secs.max(1));
    let home = std::env::var("HOME").unwrap_or_default();
    let mut turns: HashMap<String, u64> = HashMap::new();
    let mut last_asked: HashMap<String, String> = HashMap::new();
    let mut stops: HashMap<String, Stop> = HashMap::new();
    let skip = compile(&config.question_skip);
    loop {
        tokio::time::sleep(interval).await;
        let panes = panes::shared(&state, interval).await;
        let now = panes::now_secs();
        let (held, reports) = {
            let mut st = state.lock().await;
            st.retain_reports(&panes);
            (st.inbox.clone(), st.reports.clone())
        };
        let Step {
            arrived,
            mut kept,
            again,
        } = step(
            &held,
            &panes,
            &config.programs,
            &reports,
            now,
            config.waiting_secs,
            interval.as_secs(),
        );
        let seen: Vec<(String, State)> = panes
            .iter()
            .filter(|p| !p.mirrored && panes::is_agent(p.name(), &config.programs))
            .map(|p| {
                let s = panes::state(
                    p,
                    true,
                    reports.get(&p.id).copied(),
                    now,
                    config.waiting_secs,
                );
                (p.id.clone(), s)
            })
            .collect();
        turns_step(&mut turns, &seen, now);
        // A pane that has gone, or an agent that said it is working again,
        // may ask the same thing twice and mean it.
        let still = |id: &String| {
            seen.iter().any(|(s, _)| s == id)
                && reports
                    .get(id)
                    .is_none_or(|r| r.state != panes::Report::Busy)
        };
        last_asked.retain(|id, _| still(id));
        stops.retain(|id, _| still(id));
        // The captures come before anything is said about them: a recap reads
        // as an arrival until its screen says it is the stop it was.
        let mut fresh: Vec<(&Pane, State, Entry)> = Vec::new();
        for (pane, how) in &arrived {
            let lines = panes::tail_of(&pane.id).await;
            let mut e = entry(
                pane,
                *how,
                reports.get(&pane.id).copied(),
                &home,
                lines,
                &skip,
            );
            // A hook dates its own stops, so only silence needs telling apart.
            if reports.contains_key(&pane.id) {
                stops.remove(&pane.id);
                fresh.push((pane, *how, e));
            } else if continues(&mut stops, &mut e) {
                kept.insert(pane.id.clone(), e);
            } else {
                fresh.push((pane, *how, e));
            }
        }
        for pane in &again {
            let lines = panes::tail_of(&pane.id).await;
            if let Some(e) = kept.remove(&pane.id) {
                let e = recaptured(e, pane, lines, &skip);
                // What it says now is what the next stop is told apart from.
                if let Some(stop) = stops.get_mut(&pane.id) {
                    stop.question.clone_from(&e.question);
                }
                kept.insert(pane.id.clone(), e);
            }
        }
        // One sound per pass, not one per agent: three arriving at once are
        // one thing to go and look at, and three tones on top of each other
        // are noise.
        // An agent that stopped, for whatever reason, ended a turn: a
        // boundary the chunk clock's cue may wait for.
        if !fresh.is_empty() {
            state.lock().await.chunk_boundary_at = crate::panes::now_secs();
        }
        if !fresh.is_empty() && earcons.enabled {
            let quiet = state.lock().await.is_quiet();
            if fresh
                .iter()
                .any(|(_, how, _)| !matches!(how, State::Done(_)))
            {
                crate::earcons::sound(&earcons, crate::config::EarconEvent::Asked, quiet);
            } else {
                crate::earcons::sound(&earcons, crate::config::EarconEvent::Done, quiet);
            }
        }
        let new_stops: Vec<String> = fresh.iter().map(|(p, _, _)| p.id.clone()).collect();
        for (pane, how, e) in fresh {
            if journal.enabled {
                let event = |kind, detail| crate::journal::Event {
                    at: now,
                    session: pane.session.clone(),
                    path: e.path.clone(),
                    kind,
                    detail,
                };
                match how {
                    // An agent that said `done` answered rather than asked:
                    // a line when the turn ran long enough to be work.
                    State::Done(_) => {
                        if let Some(began) = turns.remove(&pane.id)
                            && now.saturating_sub(began) >= journal.agent_min_secs
                        {
                            crate::journal::append(&event(
                                crate::journal::Kind::Answered,
                                format!(
                                    "{} {} {}",
                                    e.program,
                                    panes::age(now.saturating_sub(began)),
                                    e.question
                                )
                                .trim_end()
                                .to_string(),
                            ));
                        }
                    }
                    _ => {
                        if !is_repeat(&mut last_asked, &pane.id, &e.question) {
                            crate::journal::append(&event(
                                crate::journal::Kind::Asked,
                                format!("{} {}", e.program, e.question)
                                    .trim_end()
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
            kept.insert(pane.id.clone(), e);
        }
        let sample = crate::segments::agents::count(
            &panes,
            &config.programs,
            &reports,
            now,
            config.waiting_secs,
        );
        let to_nudge = {
            let mut st = state.lock().await;
            st.agents_store(sample);
            // A stop that a recap interrupted is out of `kept` while it draws
            // and back after it, and has been nudged about once already.
            st.nudged.retain(|id| {
                (kept.contains_key(id) || stops.contains_key(id)) && !new_stops.contains(id)
            });
            let working = working(
                st.working.as_deref().unwrap_or_default(),
                &panes,
                &seen,
                &turns,
                now,
            );
            st.inbox_set(kept, working);
            // Quiet hours hold the nudge; the entry stays, so it fires when
            // quiet ends if the agent is still waiting.
            if st.is_quiet() {
                Vec::new()
            } else {
                due(&st.inbox, &st.nudged, now, config.nudge_after_secs)
            }
        };
        for e in to_nudge {
            let cmd = nudge_command(&e, now, &config.nudge_command, message_ms);
            if let Some((program, args)) = cmd.split_first() {
                let _ = tokio::process::Command::new(program)
                    .args(args)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .await;
            }
            state.lock().await.nudged.insert(e.id);
        }
    }
}

/// `inbox`: the waiting agents and their questions, and a jump to the pick.
pub async fn run(print: bool) -> anyhow::Result<()> {
    let config = crate::cli::config_or_default();
    let resp = crate::client::send(crate::proto::Request::raw(
        "__inbox",
        serde_json::Value::Null,
    ))
    .await?;
    if let Some(why) = resp.error {
        anyhow::bail!("{why}");
    }
    let mut entries: Vec<Entry> = serde_json::from_str(&resp.output).unwrap_or_default();
    // The brief's order: one list of the same agents in two orders reads as
    // a bug in one of them.
    crate::brief::agents::sort(&mut entries);
    if entries.is_empty() {
        crate::picker::say_nothing_to_show("no agent is waiting on you", print).await;
        return Ok(());
    }
    let now = panes::now_secs();
    if print {
        for e in &entries {
            println!(
                "{}\t{}\t{} {}\t{}\t{}",
                e.place(),
                e.program,
                e.state,
                panes::age(now.saturating_sub(e.since)),
                e.question,
                e.id
            );
        }
        return Ok(());
    }
    let items: Vec<crate::picker::Item> = entries
        .iter()
        .map(|e| {
            use crate::picker::Cell;
            let age = panes::age(now.saturating_sub(e.since));
            let q = e.question.clone();
            // Each state its one look, as everywhere: a `done` agent is here
            // to be read, not answered, so it is passive blue, not amber.
            let (icon, tone) = panes::word_look(&e.state);
            // A host's agent arrives with its question and not its screen:
            // the question is the preview.
            let preview = if e.lines.is_empty() {
                q.clone()
            } else {
                e.lines.clone()
            };
            crate::picker::Item::with_preview(
                format!("{} {} {} {} {}", e.place(), e.program, e.state, age, q),
                preview,
            )
            .in_cells(vec![
                Cell::strong(e.place()),
                Cell::plain(&e.program),
                Cell::new(&e.state, tone),
                Cell::dim(age),
                // The agent's words, not ours.
                Cell::quote(q),
            ])
            .with_icon(icon, tone)
        })
        .collect();
    let chrome = crate::picker::Chrome {
        title: "[ Inbox ]".into(),
        icon: crate::tmux::icons::WAITING.into(),
        footer: "enter jump   esc leave waiting".into(),
        preview_title: "[ Where it stopped ]".into(),
        ..Default::default()
    }
    .configured(&config.picker, crate::config::Picker::Panes);
    if let Some(index) = crate::picker::run(items, "", &chrome)?
        && let Some(e) = entries.get(index)
    {
        jump_to(e).await?;
    }
    Ok(())
}

/// Go to an entry's pane: here, the jump every picker makes; on a host,
/// through its mirror session, with the pane chained after the attach.
pub async fn jump_to(e: &Entry) -> anyhow::Result<()> {
    if e.host.is_empty() {
        panes::jump(&e.id).await;
        Ok(())
    } else {
        crate::remote::open_at_pane(&e.host, &e.at, &e.id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_agent_says_its_host_where_its_place_is() {
        let mut e = Entry {
            id: "%3".into(),
            at: "api:1.0".into(),
            program: "claude".into(),
            path: String::new(),
            since: 0,
            lines: String::new(),
            state: "asked".into(),
            question: String::new(),
            recap: String::new(),
            stopped: 0,
            seen: 0,
            host: String::new(),
        };
        assert_eq!(e.place(), "api:1.0");
        let local = serde_json::to_string(&e).expect("json");
        assert!(!local.contains("host"), "a local entry's JSON is as it was");
        e.host = "vm".into();
        assert_eq!(e.place(), "api:1.0 on vm");
    }

    fn pane(id: &str, command: &str, activity: u64, in_mode: bool) -> Pane {
        Pane {
            session: "api".into(),
            window_index: 2,
            window_name: "ai".into(),
            pane_index: 1,
            id: id.into(),
            command: command.into(),
            path: "/home/me/w/api".into(),
            title: "laptop".into(),
            visible: true,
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
        }
    }

    fn programs() -> Vec<String> {
        vec!["claude".to_string()]
    }

    fn quiet(pane: &Pane, lines: &str) -> Entry {
        entry(
            pane,
            State::Waiting(0),
            None,
            "/home/me",
            lines.into(),
            &shipped(),
        )
    }

    fn shipped() -> Vec<regex::Regex> {
        compile(&crate::config::Agents::default().question_skip)
    }

    fn said(id: &str, state: panes::Report, at: u64) -> Reports {
        Reports::from([(id.to_string(), Reported { state, at })])
    }

    #[test]
    fn a_busy_agent_is_not_in_the_inbox_and_a_quiet_one_arrives() {
        let p = programs();
        let held = HashMap::new();
        let none = Reports::new();
        let busy = step(
            &held,
            &[pane("%1", "claude", 1000, false)],
            &p,
            &none,
            1005,
            10,
            2,
        );
        assert!(busy.arrived.is_empty() && busy.kept.is_empty());
        let quiet = step(
            &held,
            &[pane("%1", "claude", 1000, false)],
            &p,
            &none,
            1020,
            10,
            2,
        );
        assert_eq!(quiet.arrived.len(), 1);
        assert_eq!(quiet.arrived[0].1, State::Waiting(20));
    }

    #[test]
    fn a_report_arrives_at_once_and_is_dated_by_the_hook() {
        let p = programs();
        let held = HashMap::new();
        // Drew a second ago, but said asked: in the inbox now, not in ten.
        let asked = said("%1", panes::Report::Asked, 1004);
        let now = step(
            &held,
            &[pane("%1", "claude", 1004, false)],
            &p,
            &asked,
            1005,
            10,
            2,
        );
        assert_eq!(now.arrived.len(), 1);
        assert_eq!(now.arrived[0].1, State::Asked(1));
        let e = entry(
            &now.arrived[0].0,
            now.arrived[0].1,
            asked.get("%1").copied(),
            "/h",
            "q".into(),
            &shipped(),
        );
        assert_eq!(e.since, 1004, "the hook's time, not the window's");
        assert_eq!(e.state, "asked");
        // Quiet for a minute, but said busy: a long tool, not a stop.
        let busy = said("%1", panes::Report::Busy, 940);
        let none = step(
            &held,
            &[pane("%1", "claude", 940, false)],
            &p,
            &busy,
            1005,
            10,
            2,
        );
        assert!(none.arrived.is_empty());
        // Said done: on the list as done, so the answer can be read.
        let done = said("%1", panes::Report::Done, 1000);
        let out = step(
            &held,
            &[pane("%1", "claude", 1000, false)],
            &p,
            &done,
            1005,
            10,
            2,
        );
        assert_eq!(out.arrived[0].1, State::Done(5));
    }

    #[test]
    fn an_entry_is_kept_while_it_waits_and_recaptured_after_it_draws_again() {
        let p = programs();
        let none = Reports::new();
        let e = quiet(&pane("%1", "claude", 1000, false), "Continue? (y/n)");
        let held = HashMap::from([("%1".to_string(), e.clone())]);
        // Same activity: still the same stop, kept as is.
        let same = step(
            &held,
            &[pane("%1", "claude", 1000, false)],
            &p,
            &none,
            1100,
            10,
            2,
        );
        assert_eq!(same.kept.get("%1"), Some(&e));
        assert!(same.arrived.is_empty());
        // It drew at 1050 and stopped again: a new question, so it arrives.
        let again = step(
            &held,
            &[pane("%1", "claude", 1050, false)],
            &p,
            &none,
            1100,
            10,
            2,
        );
        assert!(again.kept.is_empty());
        assert_eq!(again.arrived.len(), 1);
        // A hook saying `done` about the same quiet pane is a new stop too.
        let done = said("%1", panes::Report::Done, 1000);
        let spoke = step(
            &held,
            &[pane("%1", "claude", 1000, false)],
            &p,
            &done,
            1100,
            10,
            2,
        );
        assert!(spoke.kept.is_empty() && spoke.arrived.len() == 1);
        // Reading it, or a shell in its place, drops it.
        assert!(
            step(
                &held,
                &[pane("%1", "claude", 1000, true)],
                &p,
                &none,
                1100,
                10,
                2
            )
            .kept
            .is_empty()
        );
        assert!(
            step(
                &held,
                &[pane("%1", "zsh", 1000, false)],
                &p,
                &none,
                1100,
                10,
                2
            )
            .kept
            .is_empty()
        );
        assert!(step(&held, &[], &p, &none, 1100, 10, 2).kept.is_empty());
    }

    #[test]
    fn a_tip_under_the_recap_leaves_the_recap_the_newest_thing() {
        let screen = "  Want me to commit?\n\
\u{273b} Crunched for 1m 50s\n\
\u{203b} recap: The PoC passed. Next, decide whether I should commit.\n\
                                                    [-]\n\
  Heads up \u{b7} The results doc lists you as the author.\n\
  1: Learn more   2: Knew this already   0: Dismiss\n";
        let skip = compile(&crate::config::Agents::default().question_skip);
        assert_eq!(
            recap_in(screen, &skip),
            "The PoC passed. Next, decide whether I should commit."
        );
    }

    #[test]
    fn a_busy_agent_is_the_same_entry_on_every_pass() {
        let turns = HashMap::from([("%1".to_string(), 900)]);
        let pass = |held: &[Entry], title: &str, activity, now| {
            let mut p = pane("%1", "claude", activity, false);
            p.title = title.into();
            let stopped = pane("%2", "claude", 100, false);
            let seen = [
                ("%1".to_string(), State::Busy),
                ("%2".to_string(), State::Waiting(900)),
            ];
            working(held, &[p, stopped], &seen, &turns, now)
        };
        // It draws, and its title's mark turns, and nothing is different.
        let first = pass(&[], "\u{2802} Move the tests", 1000, 1000);
        let second = pass(&first, "\u{2810} Move the tests", 1002, 1002);
        assert_eq!(first, second);
        assert_eq!(first.len(), 1, "a stopped agent is the inbox's");
        assert_eq!(first[0].since, 900, "when its turn began");
        assert_eq!(first[0].program, "claude \u{2014} Move the tests");
        let other = pass(&second, "\u{2810} Push them", 1004, 1004);
        assert_ne!(second, other);
    }

    #[test]
    fn a_turn_runs_from_the_first_busy_tick_and_survives_a_question() {
        let mut turns = HashMap::new();
        let busy = |id: &str| (id.to_string(), State::Busy);
        turns_step(&mut turns, &[busy("%1")], 1000);
        turns_step(&mut turns, &[busy("%1")], 1010);
        assert_eq!(turns.get("%1"), Some(&1000), "the first tick, not the last");
        // A question in the middle keeps the clock running.
        turns_step(&mut turns, &[("%1".into(), State::Asked(3))], 1020);
        assert_eq!(turns.get("%1"), Some(&1000));
        // Somebody reading it does too.
        turns_step(&mut turns, &[("%1".into(), State::Reading)], 1030);
        assert_eq!(turns.get("%1"), Some(&1000));
        // Silence with nothing reported forgets it, and so does the pane going.
        turns_step(&mut turns, &[("%1".into(), State::Waiting(20))], 1040);
        assert!(turns.is_empty());
        turns_step(&mut turns, &[busy("%1")], 1050);
        turns_step(&mut turns, &[], 1060);
        assert!(turns.is_empty());
    }

    #[test]
    fn an_entry_written_before_the_state_field_reads_back_as_waiting() {
        let json =
            r#"{"id":"%1","at":"api:2.1","program":"claude","path":"~/w","since":1,"lines":"q"}"#;
        let e: Entry = serde_json::from_str(json).unwrap();
        assert_eq!(e.state, "waiting");
    }

    #[test]
    fn every_shipped_pattern_parses() {
        let patterns = crate::config::Agents::default().question_skip;
        assert_eq!(shipped().len(), patterns.len());
        // And one that does not is left out rather than taking the rest down.
        assert_eq!(compile(&["(".to_string(), "^x".to_string()]).len(), 1);
    }

    #[test]
    fn the_question_is_what_was_said_above_the_input_box() {
        // A finished claude turn, as the pane draws it.
        let done = "\
\u{23fa} The build passes. Want me to push it?
\u{273b} Baked for 37s
\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}
\u{276f}\u{a0}
\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}
  Fable 5.1 | [\u{2588}\u{2591}] 36% ctx | 17% 5h
  \u{23f5}\u{23f5} auto mode on (shift+tab to cycle) \u{b7} \u{2190} 1 agent
";
        assert_eq!(
            question_in(done, &shipped()),
            "\u{23fa} The build passes. Want me to push it?"
        );
        // Working: the spinner and the tool output are not the question.
        let working = "\
\u{23fa} Running the tests
  \u{23bf}  $ cargo test
\u{2722} Meandering\u{2026} (51s \u{b7} \u{2193} 3.2k tokens)
\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}
\u{276f} 
\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}
";
        assert_eq!(
            question_in(working, &shipped()),
            "\u{23fa} Running the tests"
        );
        // A permission dialog: the question, not its options or its hint.
        let dialog = "\
\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}
\u{2502} Bash command
\u{2502}   rm -rf target
\u{2502} Do you want to proceed?
\u{2502} \u{276f} 1. Yes
\u{2502}   2. No, and tell Claude what to do differently
\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256f}
  Esc to cancel
";
        assert_eq!(question_in(dialog, &shipped()), "Do you want to proceed?");
        // Nothing but furniture says nothing, and neither does its last line.
        assert_eq!(
            question_in("\u{23f5}\u{23f5} auto mode on\n", &shipped()),
            ""
        );
        // With no patterns only the input box is cut.
        assert_eq!(question_in(done, &[]), "\u{273b} Baked for 37s");
    }

    #[test]
    fn a_done_agent_is_never_nudged_about() {
        let mut e = quiet(&pane("%1", "claude", 1000, false), "here is the diff");
        e.state = "done".into();
        let entries = HashMap::from([("%1".to_string(), e.clone())]);
        assert!(due(&entries, &HashSet::new(), 9_000, 300).is_empty());
        e.state = "asked".into();
        let entries = HashMap::from([("%1".to_string(), e)]);
        assert_eq!(due(&entries, &HashSet::new(), 9_000, 300).len(), 1);
    }

    #[test]
    fn the_same_question_from_the_same_pane_is_written_once() {
        let mut last = HashMap::new();
        assert!(!is_repeat(&mut last, "%1", "Continue?"));
        assert!(is_repeat(&mut last, "%1", "Continue?"));
        assert!(!is_repeat(&mut last, "%2", "Continue?"), "another pane");
        assert!(!is_repeat(&mut last, "%1", "Push it?"), "a new question");
        assert!(
            !is_repeat(&mut last, "%1", "Continue?"),
            "and the old one after it"
        );
    }

    #[test]
    fn the_question_is_the_last_line_with_anything_on_it() {
        assert_eq!(
            question_in("some output\n\n> Continue? (y/n)\n\n  \n", &shipped()),
            "> Continue? (y/n)"
        );
        assert_eq!(question_in("\n\n", &shipped()), "");
    }

    /// A finished claude turn that has sat idle: the answer, the recap, the
    /// notices under it, and the box with the session's name in its rule.
    fn idle_claude(recap: &str, after: &str) -> String {
        let rule = "\u{2500}".repeat(40);
        format!(
            "  The branch is ready.\n\
             \x20 Want me to push it?\n\
             \u{273b} Crunched for 28s \u{b7} done 11:37 AM\n\
             {recap}{after}\
             {rule} api \u{2500}\n\
             \u{276f}\u{a0}\n\
             {rule}\n\
             \x20 Opus 5.5 | [\u{2588}\u{2591}] 40% ctx\n\
             \x20 \u{23f5}\u{23f5} auto mode on (shift+tab to cycle)\n"
        )
    }

    const A_RECAP: &str = "\u{203b} recap: We're moving the login tests and the branch is ready. Next,\n  tell me whether to push it. (turn off recaps in /config)\n";
    const NOTICES: &str = "  \u{23bf}  Skills restored (voice)\n\u{2237} Compacted while idle, before the prompt cache expired\n                         new task? /clear to save 161k tokens\n                    \u{2718} Auto-update failed \u{b7} Run claude doctor\n";

    #[test]
    fn a_recap_is_read_over_its_lines_and_not_past_them() {
        let want = "We're moving the login tests and the branch is ready. Next, tell me whether to push it.";
        let screen = idle_claude(A_RECAP, NOTICES);
        assert_eq!(recap_in(&screen, &shipped()), want);
        // The sentence above it is still the question.
        assert_eq!(question_in(&screen, &shipped()), "Want me to push it?");
        // Without its hint, what ends it is the next line's shape.
        let bare = A_RECAP.replace(" (turn off recaps in /config)", "");
        let screen = idle_claude(&bare, NOTICES);
        assert_eq!(recap_in(&screen, &shipped()), want);
        assert_eq!(recap_in(&idle_claude("", NOTICES), &shipped()), "");
    }

    #[test]
    fn a_recap_somebody_spoke_after_is_old() {
        let asked = format!("{A_RECAP}\u{276f} push it\n  Pushed. Open a pull request?\n");
        let screen = idle_claude(&asked, "");
        assert_eq!(recap_in(&screen, &shipped()), "");
        assert_eq!(
            question_in(&screen, &shipped()),
            "Pushed. Open a pull request?"
        );
    }

    #[test]
    fn a_sent_prompt_with_no_answer_is_nothing_said() {
        let screen = idle_claude("\u{276f} /clear\n", "");
        assert_eq!(question_in(&screen, &shipped()), "");
    }

    #[test]
    fn an_input_box_with_corners_is_cut_too() {
        let edge = "\u{2500}".repeat(20);
        let screen = format!(
            "  Which branch?\n  \u{256d}{edge}\u{256e}\n  \u{2502} \u{276f}            \u{2502}\n  \u{2570}{edge} Grok 4.7 \u{2500}\u{256f}\n      Grok Build  1.0.106 [stable]\n"
        );
        assert_eq!(question_in(&screen, &shipped()), "Which branch?");
    }

    #[test]
    fn a_kept_entry_is_captured_again_once_its_redraw_has_settled() {
        let p = programs();
        let done = said("%1", panes::Report::Done, 1000);
        let first = entry(
            &pane("%1", "claude", 1000, false),
            State::Done(0),
            done.get("%1").copied(),
            "/h",
            "Here it is.".into(),
            &shipped(),
        );
        let held = HashMap::from([("%1".to_string(), first.clone())]);
        let at = |activity, now| {
            step(
                &held,
                &[pane("%1", "claude", activity, false)],
                &p,
                &done,
                now,
                10,
                2,
            )
        };
        assert!(at(1000, 1100).again.is_empty(), "nothing new to see");
        assert!(at(1100, 1101).again.is_empty(), "still drawing");
        let settled = at(1100, 1102);
        assert_eq!(settled.again.len(), 1);
        assert!(settled.arrived.is_empty(), "it is the same stop");
        let e = recaptured(
            first,
            &settled.again[0],
            idle_claude(A_RECAP, ""),
            &shipped(),
        );
        assert_eq!((e.since, e.seen), (1000, 1100));
        assert!(e.last_words().starts_with("We're moving"));
    }

    #[test]
    fn a_window_that_drew_this_second_may_draw_again_in_it() {
        assert_eq!(seen_at(&pane("%1", "claude", 1000, false), 1000), 999);
        assert_eq!(seen_at(&pane("%1", "claude", 1000, false), 1001), 1000);
    }

    #[test]
    fn a_recap_is_the_stop_it_interrupted_and_a_new_sentence_is_not() {
        let mut stops = HashMap::new();
        let stop = |activity, screen: &str| quiet(&pane("%1", "claude", activity, false), screen);
        let mut first = stop(1000, &idle_claude("", ""));
        assert!(!continues(&mut stops, &mut first));
        let mut recap = stop(1300, &idle_claude(A_RECAP, NOTICES));
        assert!(continues(&mut stops, &mut recap));
        assert_eq!((recap.since, recap.stopped), (1000, 1300));
        // And the next pass holds it, though its `since` is not the window's.
        let held = HashMap::from([("%1".to_string(), recap)]);
        let next = step(
            &held,
            &[pane("%1", "claude", 1300, false)],
            &programs(),
            &Reports::new(),
            1400,
            10,
            2,
        );
        assert!(next.arrived.is_empty() && next.kept.len() == 1);
        let mut other = stop(1500, "  Which branch?\n");
        assert!(!continues(&mut stops, &mut other));
        assert_eq!(other.since, 1500);
        // Nothing said twice is nothing to tell by.
        let mut blank = stop(1600, "");
        assert!(!continues(&mut stops, &mut blank));
        let mut blank = stop(1700, "");
        assert!(!continues(&mut stops, &mut blank));
    }

    #[test]
    fn nudges_are_due_once_past_the_threshold_and_never_when_it_is_zero() {
        let e = quiet(&pane("%1", "claude", 1000, false), "q");
        let entries = HashMap::from([("%1".to_string(), e)]);
        let none = HashSet::new();
        assert!(due(&entries, &none, 1200, 0).is_empty());
        assert!(due(&entries, &none, 1200, 300).is_empty());
        assert_eq!(due(&entries, &none, 1300, 300).len(), 1);
        let done = HashSet::from(["%1".to_string()]);
        assert!(due(&entries, &done, 1300, 300).is_empty());
    }

    #[test]
    fn the_nudge_says_who_where_and_how_long_and_takes_a_configured_shape() {
        let e = quiet(&pane("%1", "claude", 1000, false), "> Continue?");
        let plain = nudge_command(&e, 1300, &[], 4000);
        assert_eq!(plain[0], "tmux");
        assert!(
            plain[4].contains("claude in api:2.1 has waited 5m"),
            "{plain:?}"
        );
        let custom = nudge_command(
            &e,
            1300,
            &[
                "notify".to_string(),
                "{program} at {at}".to_string(),
                "{question} ({waited})".to_string(),
            ],
            4000,
        );
        assert_eq!(custom, ["notify", "claude at api:2.1", "> Continue? (5m)"]);
    }

    #[test]
    fn a_nudge_can_stay_until_a_key_is_pressed() {
        let e = quiet(&pane("%1", "claude", 1000, false), "> Continue?");
        let cmd = nudge_command(&e, 1300, &[], 0);
        assert_eq!(cmd[2..4], ["-d", "0"]);
    }

    #[test]
    fn rows_come_longest_wait_first() {
        let a = quiet(&pane("%1", "claude", 1000, false), "");
        let b = quiet(&pane("%2", "claude", 900, false), "");
        let entries = HashMap::from([("%1".to_string(), a), ("%2".to_string(), b)]);
        let rows = ordered(&entries);
        assert_eq!(rows[0].id, "%2");
    }
}
