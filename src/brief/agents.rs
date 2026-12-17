//! The brief's agents: which are listed, in what order, and how they are
//! paged, filtered and laid out.
//!
//! Everything here is arithmetic over entries somebody else read, so the
//! order, the pages, the filter's words and the columns are tested with no
//! daemon and no terminal. The screen around it, and the keys, are in
//! [`crate::brief`]. `docs/dev/design-brief-agents.md` has the reasons.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::inbox::Entry;

/// Agents on one page. Small enough that a number is one key on the first
/// page, and that the rest of the brief stays on the screen under it.
pub const PAGE: usize = 6;

/// The widest a place gets before its session name is cut in the middle.
const PLACE: usize = 24;
/// The widest an agent's name gets.
const AGENT: usize = 12;
/// The widest a title gets.
const TITLE: usize = 32;

/// Where a state stands in the list: what is blocked on a person first, what
/// is still working last.
fn rank(state: &str) -> usize {
    match state {
        "asked" => 0,
        "done" => 2,
        "busy" => 3,
        "reading" => 4,
        _ => 1,
    }
}

/// The states in [`rank`]'s order, for the words that count them.
const STATES: [&str; 5] = ["asked", "waiting", "done", "busy", "reading"];

/// Put agents in the order they are listed: by state, and in each state the
/// one that stopped most recently first, every machine mixed.
pub fn sort(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        rank(&a.state)
            .cmp(&rank(&b.state))
            .then(b.since.cmp(&a.since))
            .then_with(|| a.place().cmp(&b.place()))
    });
}

/// How many of these agents are in each state, in words: `1 asked, 2 done`.
pub fn counted(entries: &[&Entry]) -> String {
    let mut n = [0usize; STATES.len()];
    for e in entries {
        n[rank(&e.state)] += 1;
    }
    STATES
        .iter()
        .zip(n)
        .filter(|(_, n)| *n > 0)
        .map(|(state, n)| format!("{n} {state}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The heading: every agent there is, whatever is filtered or paged.
///
/// Busy and reading are said only when there are any, so the numbers always
/// add up to the total. A host that cannot say what it has busy is named,
/// because without it the total is short and nothing else says so.
pub fn heading(stopped: &[Entry], working: &[Entry], uncounted: &[String]) -> String {
    let of = |list: &[Entry], state: &str| list.iter().filter(|e| e.state == state).count();
    let done = of(stopped, "done");
    let mut out = format!(
        "Total agents ({}), asking/waiting ({}), done ({done})",
        stopped.len() + working.len(),
        stopped.len() - done,
    );
    for state in ["busy", "reading"] {
        let n = of(working, state);
        if n > 0 {
            out.push_str(&format!(", {state} ({n})"));
        }
    }
    if !uncounted.is_empty() {
        out.push_str(&format!(", busy on {} not counted", uncounted.join(", ")));
    }
    out
}

/// One word of a filter: any of its values has to match.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    /// `s:`, the session's name.
    Session(Vec<String>),
    /// `h:`, the host, `local` for this machine.
    Host(Vec<String>),
    /// Anything else: the session, host, agent or title.
    Text(Vec<String>),
}

/// What `f` keeps: every term has to match, and an empty one keeps all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// As typed, which is how the screen says it back.
    text: String,
    terms: Vec<Term>,
}

impl Filter {
    /// Read `s:api h:vm,web login`. Nothing typed is refused: a prefix with
    /// no value says nothing, so it filters nothing.
    pub fn parse(typed: &str) -> Self {
        // `h:vm, web` is one list with a space in it, not two terms.
        let mut joined = typed.trim().to_string();
        while joined.contains(", ") {
            joined = joined.replace(", ", ",");
        }
        let values = |s: &str| -> Vec<String> {
            s.split(',')
                .filter(|v| !v.is_empty())
                .map(str::to_lowercase)
                .collect()
        };
        let terms: Vec<Term> = joined
            .split_whitespace()
            .map(|word| match word.split_once(':') {
                Some(("s" | "S", v)) => Term::Session(values(v)),
                Some(("h" | "H", v)) => Term::Host(values(v)),
                _ => Term::Text(values(word)),
            })
            .filter(|t| match t {
                Term::Session(v) | Term::Host(v) | Term::Text(v) => !v.is_empty(),
            })
            .collect();
        Self {
            text: if terms.is_empty() {
                String::new()
            } else {
                joined
            },
            terms,
        }
    }

    /// Whether it keeps anything back.
    pub fn is_on(&self) -> bool {
        !self.terms.is_empty()
    }

    /// Whether an agent stays.
    fn keeps(&self, e: &Entry) -> bool {
        let session = e.at.rsplit_once(':').map_or(e.at.as_str(), |(s, _)| s);
        let session = session.to_lowercase();
        let host = e.host.to_lowercase();
        self.terms.iter().all(|t| match t {
            Term::Session(v) => v.iter().any(|v| session.contains(v.as_str())),
            Term::Host(v) => v.iter().any(|v| {
                if v == "local" {
                    host.is_empty()
                } else {
                    host.contains(v.as_str())
                }
            }),
            Term::Text(v) => {
                let said = format!("{session}\n{host}\n{}", e.program.to_lowercase());
                v.iter().any(|v| said.contains(v.as_str()))
            }
        })
    }
}

/// What the keys have done to the list: the page, the filter, and whether
/// the agents still working are on it. It lives as long as the screen does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    /// What is kept.
    pub filter: Filter,
    /// Whether the busy and reading agents are listed after the stopped ones.
    pub working: bool,
    /// The page, from 0; `None` is every row and no numbers, for `--print`.
    pub page: Option<usize>,
}

impl View {
    /// The first page of everything stopped: what the brief opens on.
    pub fn paged() -> Self {
        Self {
            page: Some(0),
            ..Self::default()
        }
    }

    /// Every listed agent, filter or not.
    fn all<'a>(&self, stopped: &'a [Entry], working: &'a [Entry]) -> Vec<&'a Entry> {
        let more = if self.working { working } else { &[] };
        stopped.iter().chain(more).collect()
    }

    /// The agents the list holds, over all its pages.
    pub fn list<'a>(&self, stopped: &'a [Entry], working: &'a [Entry]) -> Vec<&'a Entry> {
        self.all(stopped, working)
            .into_iter()
            .filter(|e| self.filter.keeps(e))
            .collect()
    }

    /// Which rows of a list this long are on the screen, as a range of
    /// indexes. A page past the end is the last one, since an agent can
    /// leave the list while the screen is on its page.
    pub fn visible(&self, len: usize) -> std::ops::Range<usize> {
        match self.page {
            None => 0..len,
            Some(page) => {
                let first = page.min(last_page(len)) * PAGE;
                first..(first + PAGE).min(len)
            }
        }
    }

    /// The line under the heading that says what is filtered.
    pub fn filter_line(&self, stopped: &[Entry], working: &[Entry]) -> Option<String> {
        self.filter.is_on().then(|| {
            format!(
                "Filter {}: {} of {} shown",
                self.filter.text,
                self.list(stopped, working).len(),
                self.all(stopped, working).len()
            )
        })
    }
}

/// The last page of a list this long, from 0.
pub fn last_page(len: usize) -> usize {
    len.saturating_sub(1) / PAGE
}

/// Text cut at the end to `width` cells, with `…` in the last one.
pub fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = head(text, width.saturating_sub(1));
    if width > 0 {
        out.push('\u{2026}');
    }
    out
}

/// As much of the front of `text` as fits in `width` cells.
fn head(text: &str, width: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .collect()
}

/// Text cut in the middle to `width` cells, so both ends still read.
fn cut_middle(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let room = width.saturating_sub(1);
    let front = head(text, room - room / 2);
    let mut used = 0;
    let back: Vec<char> = text
        .chars()
        .rev()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= room / 2
        })
        .collect();
    format!("{front}\u{2026}{}", back.iter().rev().collect::<String>())
}

/// Spaces after `text` up to `width` cells.
fn padded(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

/// Where an agent is, the session's name cut in the middle when the whole is
/// too wide: the window, the pane and the host are what tell two rows of one
/// session apart.
fn place(e: &Entry, limit: usize) -> String {
    let whole = e.place();
    if whole.width() <= limit {
        return whole;
    }
    let Some((session, _)) = e.at.rsplit_once(':') else {
        return cut(&whole, limit);
    };
    let rest = &whole[session.len()..];
    let room = limit.saturating_sub(rest.width()).max(3);
    format!("{}{rest}", cut_middle(session, room))
}

/// The one string an entry carries for an agent, without the glyph it puts in
/// front of its title. That glyph says whether it is working, which the state
/// says in a word, and it is animated while it is.
pub fn unmarked(program: &str) -> String {
    let marked = |c: char| "✳✢✶✻✽✺·*".contains(c) || ('\u{2800}'..='\u{28ff}').contains(&c);
    let Some((agent, title)) = program.split_once(SEPARATOR) else {
        return program.to_string();
    };
    let title = title.trim();
    let mut chars = title.chars();
    let bare = match (chars.next(), chars.next()) {
        (Some(mark), Some(' ')) if marked(mark) => chars.as_str().trim(),
        _ => title,
    };
    format!("{agent}{SEPARATOR}{bare}")
}

/// What [`crate::panes::program`] puts between an agent and its title.
const SEPARATOR: &str = " \u{2014} ";

/// The agent's name and its title, from the one string an entry carries.
fn named(program: &str) -> (String, String) {
    let bare = unmarked(program);
    let (agent, title) = bare.split_once(SEPARATOR).unwrap_or((&bare, ""));
    (agent.to_string(), title.to_string())
}

/// What an agent last said, in `width` cells.
///
/// All of it when it fits. A recap that doesn't is cut to what comes after its
/// last `Next,`: that is what it needs from you, and the title already says
/// what the work is. Anything still too long is cut at the end.
fn last_words(e: &Entry, width: usize) -> String {
    let words = e.last_words();
    if words.width() <= width {
        return words.to_string();
    }
    let part = if e.recap.is_empty() {
        None
    } else {
        words.rfind("Next, ").map(|at| &words[at..])
    };
    cut(part.unwrap_or(words), width)
}

/// One agent's cells: place, agent, title, state, age, last words.
pub type Cells = [String; 6];

/// The rows' cells, padded so the columns line up in terminal cells and not
/// in characters. The last one is never padded, nothing is when the cells
/// after it are empty, and a column no row fills is left out by being empty.
///
/// `room` is how many cells a row has; `None` is for `--print`, which loses
/// nothing.
pub fn cells(rows: &[&Entry], now: u64, room: Option<usize>) -> Vec<Cells> {
    let limit = |n: usize| if room.is_some() { n } else { usize::MAX };
    let mut out: Vec<Cells> = rows
        .iter()
        .map(|e| {
            let (agent, title) = named(&e.program);
            [
                place(e, limit(PLACE)),
                cut(&agent, limit(AGENT)),
                cut(&title, limit(TITLE)),
                e.state.clone(),
                crate::panes::age(now.saturating_sub(e.since)),
                String::new(),
            ]
        })
        .collect();
    for column in 0..5 {
        let width = out.iter().map(|c| c[column].width()).max().unwrap_or(0);
        for row in &mut out {
            row[column] = padded(&row[column], width);
        }
    }
    for (row, e) in out.iter_mut().zip(rows) {
        // Two spaces before each column that is there, and so before this one.
        let before: usize = row[..5]
            .iter()
            .filter(|c| !c.is_empty())
            .map(|c| c.width() + 2)
            .sum();
        row[5] = last_words(e, room.map_or(usize::MAX, |r| r.saturating_sub(before)));
    }
    out
}

/// Names in brackets after a count, as many as fit in `width` cells and the
/// rest counted: `(old-api, scratch and 3 more)`. At least one is named.
pub fn named_up_to(names: &[String], width: Option<usize>) -> String {
    let said = |n: usize| {
        let more = names.len() - n;
        let list = names[..n].join(", ");
        if more == 0 {
            format!("({list})")
        } else {
            format!("({list} and {more} more)")
        }
    };
    let fits = |n: &usize| width.is_none_or(|w| said(*n).width() <= w);
    let n = (1..=names.len()).rev().find(fits).unwrap_or(1);
    said(n.min(names.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(at: &str, host: &str, state: &str, since: u64) -> Entry {
        Entry {
            id: format!("%{since}"),
            at: at.into(),
            program: "claude \u{2014} \u{2733} Fix the login test".into(),
            path: String::new(),
            since,
            lines: String::new(),
            state: state.into(),
            question: String::new(),
            recap: String::new(),
            stopped: since,
            seen: since,
            host: host.into(),
        }
    }

    fn places(list: &[&Entry]) -> Vec<String> {
        list.iter().map(|e| e.place()).collect()
    }

    #[test]
    fn asked_comes_first_and_the_latest_stop_first_in_each_state_whatever_the_machine() {
        let mut list = vec![
            agent("a:1.1", "", "reading", 900),
            agent("b:1.1", "", "done", 100),
            agent("c:1.1", "", "waiting", 100),
            agent("d:1.1", "vm", "waiting", 800),
            agent("e:1.1", "vm", "asked", 50),
            agent("f:1.1", "", "asked", 70),
            agent("g:1.1", "", "busy", 999),
        ];
        sort(&mut list);
        assert_eq!(
            places(&list.iter().collect::<Vec<_>>()),
            [
                "f:1.1",
                "e:1.1 on vm",
                "d:1.1 on vm",
                "c:1.1",
                "b:1.1",
                "g:1.1",
                "a:1.1"
            ]
        );
        assert_eq!(
            counted(&list.iter().collect::<Vec<_>>()),
            "2 asked, 2 waiting, 1 done, 1 busy, 1 reading"
        );
    }

    #[test]
    fn the_heading_adds_up_and_names_a_host_that_cannot_say() {
        let stopped = [
            agent("a:1.1", "", "asked", 1),
            agent("b:1.1", "", "waiting", 1),
            agent("c:1.1", "", "done", 1),
        ];
        assert_eq!(
            heading(&stopped, &[], &[]),
            "Total agents (3), asking/waiting (2), done (1)"
        );
        let working = [
            agent("d:1.1", "", "busy", 1),
            agent("e:1.1", "", "reading", 1),
        ];
        assert_eq!(
            heading(&stopped, &working, &["vm".into()]),
            "Total agents (5), asking/waiting (2), done (1), busy (1), reading (1), busy on vm not counted"
        );
    }

    #[test]
    fn a_filter_is_every_term_and_any_of_its_values() {
        let list = [
            agent("api:1.1", "", "asked", 4),
            agent("api-docs:1.1", "vm", "asked", 3),
            agent("web:1.1", "vm", "asked", 2),
            agent("web:2.1", "box", "asked", 1),
        ];
        let kept = |typed: &str| {
            let view = View {
                filter: Filter::parse(typed),
                ..View::default()
            };
            places(&view.list(&list, &[]))
        };
        assert_eq!(kept("s:api"), ["api:1.1", "api-docs:1.1 on vm"]);
        assert_eq!(kept("S:API"), ["api:1.1", "api-docs:1.1 on vm"]);
        assert_eq!(kept("h:vm,box").len(), 3);
        assert_eq!(kept("h:vm, box").len(), 3);
        assert_eq!(kept("s:api h:vm"), ["api-docs:1.1 on vm"]);
        assert_eq!(kept("h:local"), ["api:1.1"]);
        assert_eq!(kept("login").len(), 4);
        assert_eq!(kept("box"), ["web:2.1 on box"]);
        assert!(kept("h:nowhere").is_empty());
        // Half a filter filters nothing rather than everything.
        for nothing in ["", "  ", "s:", "h:,"] {
            assert_eq!(kept(nothing).len(), 4, "{nothing:?}");
            assert!(!Filter::parse(nothing).is_on());
        }
    }

    #[test]
    fn the_filter_says_itself_and_counts_what_the_list_would_hold() {
        let stopped = [
            agent("api:1.1", "", "asked", 4),
            agent("web:1.1", "", "done", 3),
        ];
        let working = [agent("api:2.1", "", "busy", 9)];
        let mut view = View::paged();
        assert_eq!(view.filter_line(&stopped, &working), None);
        view.filter = Filter::parse("s:api");
        assert_eq!(
            view.filter_line(&stopped, &working).as_deref(),
            Some("Filter s:api: 1 of 2 shown")
        );
        view.working = true;
        assert_eq!(
            view.filter_line(&stopped, &working).as_deref(),
            Some("Filter s:api: 2 of 3 shown")
        );
    }

    #[test]
    fn pages_are_six_rows_and_one_past_the_end_is_the_last() {
        let page = |page, len| {
            View {
                page: Some(page),
                ..View::default()
            }
            .visible(len)
        };
        assert_eq!(page(0, 0), 0..0);
        assert_eq!(page(0, 6), 0..6);
        assert_eq!(page(1, 6), 0..6);
        assert_eq!(page(1, 11), 6..11);
        assert_eq!(page(9, 13), 12..13);
        assert_eq!(View::default().visible(40), 0..40);
        assert_eq!((last_page(0), last_page(6), last_page(7)), (0, 0, 1));
    }

    #[test]
    fn columns_line_up_in_cells_and_a_mark_before_the_title_goes() {
        let mut wide = agent("docs:1.1", "", "done", 940);
        // Two cells a character, and a title with none of claude's marks.
        wide.program = "grok \u{2014} 日本語".into();
        let mut bare = agent("x:1.1", "", "waiting", 940);
        bare.program = "grok".into();
        let first = agent("api:2.1", "", "asked", 880);
        let rows = [&first, &wide, &bare];
        let cells = cells(&rows, 1000, Some(100));
        assert_eq!(cells[0][1].trim_end(), "claude");
        assert_eq!(cells[0][2], "Fix the login test");
        assert_eq!(cells[0][4], "2m");
        for column in 0..5 {
            let widths: Vec<usize> = cells.iter().map(|c| c[column].width()).collect();
            assert!(
                widths.iter().all(|w| *w == widths[0]),
                "column {column}: {widths:?}"
            );
        }
        assert_eq!(cells[2][2].trim(), "");
    }

    #[test]
    fn a_long_place_keeps_its_window_its_pane_and_its_host() {
        let e = agent("a-very-long-session-name:12.3", "vm", "asked", 1);
        let short = place(&e, PLACE);
        assert!(short.ends_with(":12.3 on vm"), "{short}");
        assert!(short.starts_with("a-ver"), "{short}");
        assert!(short.width() <= PLACE, "{short}");
        assert_eq!(place(&e, usize::MAX), e.place());
    }

    #[test]
    fn a_cut_counts_cells_and_says_it_cut() {
        assert_eq!(cut("abc", 3), "abc");
        assert_eq!(cut("abcd", 3), "ab\u{2026}");
        assert_eq!(cut("日本語", 4), "日\u{2026}");
        assert_eq!(cut("abc", 0), "");
        assert_eq!(cut_middle("abcdefgh", 5), "ab\u{2026}gh");
    }

    #[test]
    fn a_recap_too_long_for_its_column_is_what_it_needs_next() {
        let mut e = agent("api:1.1", "", "done", 1);
        e.question = "Want me to push it?".into();
        assert_eq!(last_words(&e, 80), "Want me to push it?");
        e.recap = "We're moving the login tests. Next, tell me whether to push it.".into();
        assert_eq!(last_words(&e, 80), e.recap);
        assert_eq!(last_words(&e, 40), "Next, tell me whether to push it.");
        assert_eq!(last_words(&e, 20), "Next, tell me wheth\u{2026}");
        e.recap = "All the login tests are moved and pass.".into();
        assert_eq!(last_words(&e, 20), "All the login tests\u{2026}");
        // The printed list has room for all of it, and a drawn row says how
        // much it has.
        e.recap = "We're moving the login tests. Next, tell me whether to push it.".into();
        assert_eq!(cells(&[&e], 1, None)[0][5], e.recap);
        let row = &cells(&[&e], 1, Some(90))[0];
        assert_eq!(row[5], "Next, tell me whether to push it.");
    }

    #[test]
    fn names_that_do_not_fit_are_counted() {
        let names: Vec<String> = ["old-api", "scratch", "spike"].map(String::from).into();
        assert_eq!(named_up_to(&names, None), "(old-api, scratch, spike)");
        assert_eq!(named_up_to(&names, Some(22)), "(old-api and 2 more)");
        assert_eq!(named_up_to(&names, Some(1)), "(old-api and 2 more)");
    }
}
