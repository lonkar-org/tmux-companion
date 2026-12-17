# The brief as a list of agents

Status: built 2026-12-14 on `design/brief-agents`, not released
Owner: tmux-companion
Author: claude
Problem: the brief says ten agents are waiting, draws five and doesn't say there are more. The five it draws don't line up and for most agents the last column is a status line or an update notice instead of anything the agent said. With agents on two machines it no longer answers "what needs me".

This is the design for the agent half of `brief`: which agents are listed, in what order, how they're paged, filtered and numbered, what the last column holds. It uses the terms of `design-remote-sessions.md`: host, link, bridge and mirror session.

## What happens today

Read on 2026-12-14 from a live server with one host, `vm`, five stopped agents on each machine.

| What | Today | Where |
| --- | --- | --- |
| Rows | 5 of 10, the rest left out silently | `SHOWN` in `src/brief.rs` |
| Order | this machine's agents, then each host's. An agent on `vm` at 21h was hidden while one here at 11m was shown | `__inbox` appends `links.inbox()` after `ordered` |
| Columns | the program cell is padded to 12 and holds `claude — <title>` so any title pushes the rest of its row out of line | `drawn` |
| Counts | the heading's 10 is every machine, `6 agents (1 busy, 5 waiting)` at the bottom is this one | `gather` |
| Last column | 2 of 10 rows held a question. 2 held the last line of a recap and 6 held furniture | `question_in` in `src/inbox.rs` |

## The screen

```text
Total agents (12), asking/waiting (7), done (4), busy (1)

  1  api:2.1        claude  Fix the login test      asked    2m   Run the migration on staging?
  2  web:1.1 on vm  claude  Upgrade the packages    waiting  11m  Next, tell me whether to push the branch.
  3  docs:1.1       grok                            waiting  10h
  4  ...
  5  ...
  6  ...
     7-11  1 waiting, 4 done

Health: ok

Hosts
  vm: 2 sessions, 5 agents asked, last heard 1s

Idle for 3+ days: 2 sessions (old-api, scratch)

9 sessions, last snapshot 1m ago
```

### Heading

`Total agents (n), asking/waiting (m), done (o)`, every machine whose link is up and always the real totals whatever is filtered or paged.

The total has to add up so what's left over is named when it isn't zero: `busy (1)` and `reading (1)`, the second being an agent whose pane is in copy mode which `count` already keeps apart from busy and waiting. A host too old to say how many are busy gets `busy on vm not counted` after the numbers.

The agent counts leave the bottom line because they only ever counted this machine.

### Rows and order

Stopped agents only. `b` adds the busy and reading ones at the end and takes them away again.

1. `asked`: it said it has a question or needs a permission so it's blocked on a person.
2. `waiting`: it went quiet without saying why.
3. `done`: it finished and is there to be read.
4. `busy`, then `reading`: only with `b`.

In each group the most recent stop is first, all machines mixed. It was longest first until now. An agent somebody left alone on purpose for 21 hours then sits on top of its group every time, while one that asked two minutes ago lands on the second page. The cost is that a forgotten question sinks and the line for hidden rows is what still says it's there.

The sort is the brief's own, done where the rows are drawn. The inbox picker sorts the same way because two lists of the same agents in opposite orders look like a bug. Times from a host are that host's clock so two machines that disagree about the time order wrongly by as much as they disagree.

### Columns

Number, place, agent, title, state, age, last words. Widths come from the rows on the page, counted in terminal cells with `unicode-width`, since a title can hold wide characters or an emoji.

| Column | Widest | When longer |
| --- | --- | --- |
| place | 24 | cut in the middle of the session name so the window, the pane and `on vm` survive |
| agent | 12 | cut at the end |
| title | 32 | cut at the end |
| state | 7 | never |
| age | 4 | one unit, as `panes::age` writes it everywhere else |
| last words | the rest of the line | see [The last column](#the-last-column) |

`Entry.program` stays the one string it is, `claude — <title>`, and the brief splits it at the first ` — `. The agent's own spinner glyph at the start of a title (`✳`) is dropped because the state column says the same thing in a word.

### Pages and numbers

Six rows a page. `n` and `p` move and the numbers run on so the second page is 7 to 12. The rows above and below the page are one line each with what they hold: `1-6  3 asked, 3 waiting`.

Only the rows on screen answer to their numbers. That keeps every jump short without a timer:

| Page | Rows | Keys |
| --- | --- | --- |
| 1 | 1 to 6 | one |
| 2 | 7 to 12 | one for 7 to 9, two for 10 to 12 |
| 3 | 13 to 18 | two |

`press` takes the numbers on the page in place of a total. A digit answers at once when one visible number matches and no other starts with it. It waits when another digit could still finish a visible number and says so when none could.

When an action redraws the brief the page stays where it was. If there are fewer pages by then it's the last one. `n` on the last page says it's the last one.

### Filter

`f` opens a line under the rows, typed and ended with Enter. Nothing moves while it's typed. Enter on an empty line clears the filter and so does Esc once it's applied. Esc while typing leaves the filter as it was. With no filter Esc closes the brief, as it does now.

| Typed | Keeps |
| --- | --- |
| `s:api` | sessions with `api` in the name |
| `h:vm,web` | agents on either host |
| `s:api h:vm` | both have to match |
| `h:local` | this machine |
| `login` | session, host, agent or title holds `login` |

Case doesn't matter. Commas mean either and spaces mean both. `local` is taken so a host with that name is only found by plain text.

The filter says itself under the heading, `Filter h:vm: 5 of 11 shown`, and rows are numbered from 1 again. It lives as long as the brief on screen: every `prefix b` opens without one so a filter from the morning can't hide a question asked at noon.

### Idle sessions

One line with the names, only when there are any, cut with `and 3 more` when they don't fit. They give up their numbers so a number always means an agent.

`c` hands over to the `sessions idle` picker the way `i` hands over to the inbox and picking there closes the session with its layout saved. What's lost is going to an idle session from the brief. The project picker still does that.

## The last column

What the agent last said to you so you can decide from the brief whether to go there:

1. The recap, when it's the newest thing on its screen.
2. Otherwise its last real sentence which is where a question sits.
3. Otherwise nothing.

A question drawn after a recap wins because it's newer.

### Recaps

claude writes a recap once it has sat idle for a while:

```text
※ recap: We're moving the login tests to the new runner and the branch is ready. Next,
  tell me whether to push it. (turn off recaps in /config)
```

That's the sentence the column wants and the brief misses it. It runs over lines and `question_in` takes one. It also arrives after the stop: an agent that reports through hooks is captured once, at the hook, and `step` keeps that entry for as long as the hook's time and state are the same.

**Reading one.** It starts at `※ recap:` and goes on while lines are indented by exactly two spaces. It ends at a deeper indent, another glyph or the `(turn off recaps in /config)` tail which is dropped. `preview_tail` has already thrown the blank lines away so a blank can't be the end marker. Anything the agent or a person said below it makes the recap old and then it isn't used.

**Where it's kept.** A new `recap` field on `Entry`, beside `question` and not in place of it. Nudges and the journal go on reading `question`.

**When it's too long.** The whole recap when it fits. When it doesn't, from the last `Next,` onwards because that's what it needs from you and the title already says what the work is. With no `Next,`, or when that's too long as well, it's cut at the end with `…`.

### Capturing again

A held entry is captured again when its window has drawn since the last capture and has then been quiet for one `[agents] interval_secs`. That's one more `capture-pane` per redraw of a stopped agent where today there are none. An agent whose status line redraws on a clock would cost one every interval if the quiet condition weren't there.

### A recap isn't a new stop

An agent without hooks is dated by its window's last draw. When it draws a recap it reads as busy, then as waiting again from that moment. With the most recent first, every recap would lift its agent to the top with an age of 0 and play the sound again.

So the daemon remembers each pane's last stop: its time, plus the last real sentence with any recap left out. A new stop with the same sentence keeps the old time, plays nothing and isn't nudged about twice. An agent that asks the same thing twice on purpose, with no hooks, is the case this gets wrong. One with hooks isn't affected because its own report dates each stop. With no sentence at all there's nothing to compare, so that counts as a new stop.

### Furniture

Today, when every line is furniture, the last line stands in. That fallback goes and the cell is empty. `4% 7d` in a question's place says less than a blank and the fallback is also how a status line its owner configured gets through, since no pattern can name that.

Most of those status lines got through for another reason, found while building this. claude writes a session's name into the rule above its input box, `──────── api ─`, and the rule was only known by having nothing else in it. So the box was never found and nothing under it was cut. A rule may carry a name now, and a box with corners, which is how grok draws it, is found as well.

A prompt somebody sent isn't the agent's words either. When that's the newest line the cell is empty.

`QUESTION_SKIP` gains the ones seen on 2026-12-14: the `new task? /clear to save` hint, `Auto-update failed`, `Update installed`, `Compacted while idle`, grok's version line and its `Update:` line. On 2026-12-17 it gained claude's `Heads up` tip, the `[-]` that folds it and the `1: … 0: Dismiss` menu under it, which had pushed a recap off the row. A config with its own `question_skip` replaces the shipped list and doesn't get these. The release note has to say so.

The inbox reads the same field and gets the same blanks, with the screen still in its preview. The journal and a nudge with no question say the agent and the state.

## Other hosts

The bridge only ever sends stopped agents so `b` and the total can't be right for a host until it sends more. The additions to `schema/link.capnp` go at the end of what they extend:

```capnp
struct Entry {
  # ... pane @0 through question @6
  recap @7 :Text;
}

interface SessionSink {
  inbox @1 (entries :List(Entry), working :List(Entry)) -> ();
}

interface Bridge {
  inbox @3 () -> (entries :List(Entry), working :List(Entry));
}
```

`working` holds the busy and reading agents with that word as their state. They can't go in `entries` because an older local side would count every one as waiting. A field added to a call is ignored by a side that doesn't know it so `PROTOCOL` stays 1, the way `segments` gained its windows and theme.

An older bridge leaves `working` unset and a new one always sets it, empty or not. That's how the heading knows to say `busy on vm not counted` rather than show a number that's short.

`inbox_differs` has to compare the recap and the working list or a change to either is never pushed. A busy agent's time is when its turn began and not its last draw. The last draw moves on every pass and would push to every machine watching on every pass. So would the mark claude animates in front of its title, which is taken off before the list is kept.

## Screen reader

- The job: see what needs me, then go there.
- `brief --print` lists every stopped agent in the same order without pages and doesn't cut anything. `--busy` adds the rest and `--filter 'h:vm'` takes the same words as `f`.
- State is a word in its own column. Nothing is said by colour, position or an icon alone and nothing is timed.
- The typed answer in screen-reader mode waits for `screen-reader-mode`, see `docs/backlog/brief-keys-screen-reader.md`. `question` learns `n`, `p`, `b`, `f` and the new `c` in the same change so it's ready when that lands.

## Options

| Option | For | Against |
| --- | --- | --- |
| Leave it and raise `SHOWN` | one line | columns, order and noise stay and a long list is the wall of rows the brief exists to replace |
| Send people to the inbox for the rest | it lists them all and searches | two screens for one question and its last column has the same noise |
| Turn the brief into a picker | typing filters for free | every letter key the brief has would need a modifier and health and hosts have no place in a list |
| Keep the brief and page it | keeps its keys and its other sections | new code for paging and the filter line |

The last one.

## What would change it

- If people mostly press `f` before anything else, the list wants to be a picker after all.
- If questions get forgotten now that the longest wait sinks, `asked` goes back to longest first and the other groups stay.
- If recaps change their shape, rule 1 stops matching and the column falls back to the last sentence. Nothing breaks, it only gets less useful so the test for it is a captured screen in the fixtures.

## Performance

Nothing new before the first frame: rows come from the `__inbox` answer and the busy ones from `__working`, which the same pass of the loop keeps. The loop's extra captures are the only new processes. The brief is in `scripts/bench-capped.py` now. On an i9-9980HK on 2026-12-14, to the first frame:

| Build | Idle | 32 busy loops | tmux calls/s, idle daemon |
| --- | --- | --- | --- |
| 0.12.0 | 112 ms | 201 ms | 0.57 |
| Phase 1 | 114 ms | 188 ms | 0.47 to 0.50 |
| Phase 2 | 116 ms | 186 ms | 0.50 |

The 0.12.0 row is 3 presses a load and the others are 15. The fixture's stopped agents never draw so it doesn't show what a capture per recap costs.

## Phases

Each one ships by itself, with its tests, its manual paragraph, its row in `docs/reference/cli.md` and its CHANGELOG line.

1. **The list.** Heading, order, columns, pages, numbers, `b` for this machine, `f`, the idle line, `--busy` and `--filter`. Hosts' busy agents are named as not counted.
2. **The last column.** Recaps, capturing again, the remembered stop, the new patterns and no fallback.
3. **Hosts.** `working` and `recap` over the link. Both ends need the new build.

### Tests

- Pure: sort, column widths with wide characters, page arithmetic, `press` with 6, 9, 10, 12 and 100 rows, the filter's words, the recap parser over captured screens, `Next,` and the cut.
- The loop's `step`: a recap keeps the time and makes no arrival and a new sentence does both.
- The link: a new local side with an older bridge and the other way round.
- End to end in an isolated tmux: page, filter, jump to row 8, `b`, `c`.

## Out of scope

- The health, hosts, sitting and quiet lines and when `--hook` opens the popup.
- Going to a session from the idle picker without closing it.
- Keeping a filter between two briefs.
- Refreshing the list while it's open.

## Open questions

- Should `--hook` open the popup for an agent that's only `waiting` with nothing to say? It does now and this design leaves it.
