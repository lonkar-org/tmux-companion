# Port checklist

> Planning record from the port, kept for history; the current behaviour is in the reference docs.

Status for every row in `comrades-port.md`. One line per item, updated in the
commit that does the work. `blocked` carries the reason on the same line.

## Phase 0

| #   | Item                                                                  | Status                                                                                                                                                                                                                     |
| --- | --------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0   | transfer the repository to `lonkar-org`                               | done — 2026-09-22, badge added, `origin` and the crates.io `repository` field point at the new path                                                                                                                        |
| 1   | `cargo fmt`, the two clippy lints, `rust-toolchain.toml`              | done                                                                                                                                                                                                                       |
| 2   | GitHub Actions: `fmt --check`, `clippy -D warnings`, `test`           | done — badge in the README; unverified until somebody pushes                                                                                                                                                               |
| 3   | `src/lib.rs`, `main.rs` down to argument parsing, `tests/`            | done — main.rs 287 lines to 32                                                                                                                                                                                             |
| 4   | one typed args struct per command                                     | done — output byte-identical, checked with compare-output.sh                                                                                                                                                               |
| 5   | integration test over the real socket, plus the singleton             | done — 9 tests in tests/socket_round_trip.rs                                                                                                                                                                               |
| 6   | `//!` and `///` everywhere, `#![warn(missing_docs)]`                  | done — 197 items documented, rustdoc job in CI                                                                                                                                                                             |
| 7   | `LICENSE`, `CONTRIBUTING.md`, "Adding a command", test-count sentence | done — plus crates.io metadata, docs/ skeleton, requirements.md                                                                                                                                                            |
| 8   | the config loader and its tables                                      | done (loader, errors, `config` subcommand, `[general]`, `[dirs]`, `[git]`, `[network]`, `[battery]`, `[glyphs]` with nerd-font-v3 and ascii, `[git] parts`, `[status.right]`); `[[layout]]` waits for `project` in phase 3 |
| 9   | `vim-bg` becomes `sh-jobs` with a job table                           | done — `vim-bg` hidden alias for one release                                                                                                                                                                               |
| 10  | wire version, socket 0600, `doctor`                                   | done — build stamp from build.rs, owner check, `__shutdown`                                                                                                                                                                |

## The port, in order

| #   | Item                                                     | Status                                                                                                                                             |
| --- | -------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1   | `theme gen`                                              | done — report matches the python on all 76 themes                                                                                                  |
| 2   | `keys`, `cheatsheet`                                     | done — both render what the zsh did, bar the two bindings tmux stopped reporting                                                                   |
| 3   | `project`                                                | done — 156 rows live, sessions and zoxide merged, `[[layout]]` drives the windows                                                                  |
| 4   | `autosave`, `toggle`                                     | done — autosave is a daemon task; toggle later gave way to `switch windows`                                                                        |
| 5   | `theme`, `run`                                           | done — run's history is byte-identical to `fc -ln` over 1127 commands                                                                              |
| 6   | `open`, `close-project`, the probes, the tmux.conf logic | done — plus `clipboard` and `zoom`, and docs/tmux.conf.full.example                                                                                |
| 7   | `panes`, and the `agents` segment                        | done — one `list-panes -a` shared by the picker and the bar, `[agents]` is the one list of what an agent is, and the restore headline reads it too |

Each row also carries its documentation row from the table in
`comrades-port.md`, its config row, and its before and after numbers in
`BENCHMARKS.md` where it replaces a script.

## Taking on the session store

The design is `docs/dev/tmux-resurrect-port.md`. One row per step.

| #   | Item                                                        | Status                                                                                                             |
| --- | ----------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| 0   | `command_for` and the `default-command` wrapper             | done — every pane on a macOS server was graded `Exact` while holding a command that opens a shell inside a shell   |
| 1   | the snapshot file and its generations                       | done — atomic write, a pointer that moves last, `prune` pure over stamps and times                                 |
| 2   | `[sessions]` config, with a floor of 10 under the interval  | done — three modes, and the cost of a short one written down in the example config                                 |
| 3   | whole-server capture                                        | done — three listings in, one snapshot out, tested against this laptop's own output                                |
| 4   | `sessions save`, `list`, `show`                             | done — pane history is a directory per generation, no new dependency                                               |
| 5   | the restore table                                           | done — matches the whole command, default deny, ten shipped rows                                                   |
| 6   | restore, non-interactive                                    | done — refuses a live server, `--merge` adds what is missing, `--dry-run` prints the real command list             |
| 7   | waiting for the prompt mark before sending keys             | done — `capture-pane -F` marks a prompt line, 2s ceiling for a shell that never will                               |
| 8   | the summary screen                                          | done — opens on what the restore does not know, never on a pane count                                              |
| 9   | `shutdown` and `restart`, for the daemon and for the server | done — both refuse from inside tmux, and `sessions restart` bounces the daemon by default so config.toml is reread |
| 10  | the autosave timer and the crash marker                     | done — the shared poll was dropped: measuring it after `aggressive` was cut left it saving a rounding error        |
| 11  | importing the old format                                    | done — two passes, because the file writes every pane before every window                                          |
| 12  | `project close`, and the cutover                            | done — `close-project` hidden for one release, `[autosave]` deprecated and off by default                          |
| 13  | `sessions start` and `sessions continue`                    | done — by name: live, snapshot, project, DIR or a picker; back to the session left, by the switcher's stamp        |

## What is left

The cutover, and it is not code.

The transfer happened on 2026-09-22, so the README badge is in, `origin` and
the crates.io `repository` field point at `lonkar-org/tmux-companion`, and
GitHub redirects the old path. That redirect dies the moment somebody takes
the name back, so `yogeshlonkar/tmux-companion` must never be recreated.

Every command here has been run against the live machine and none of them is
bound to a key yet. `docs/tmux.conf.full.example`
is what a full set of bindings looks like; the port plan's advice is to move
one binding at a time, leave the zsh one under a different key for a week, and
keep `comrades` in the config until its last script is gone.

## What the port did not bring across

Said plainly rather than left to be discovered.

- The elaborate mock status bar `preview-tmux-theme.zsh` drew. The theme picker
  previews a theme by listing its settings with a swatch against each, which is
  enough to choose by and is not the same thing.
- `probe keys` reports what crossterm decided a keypress was rather than the
  raw bytes, because by the time this code runs the parse has happened. What it
  prints is what any program acting on the key will see.
- `zoxide-window.zsh` was recorded here as folded into `project`, "the same
  list with a different verb on the end". That was wrong: `project` makes and
  switches sessions and never grew the window verb, so prefix+c had nothing to
  bind to and the feature was dropped rather than ported. It came back as
  `new-window`, which is the same list, the same resolution order for a typed
  path, and the pane's own directory prefilled so the key and enter mean what
  tmux's own prefix+c meant.
- `agent busy|asked|done` and `agent hooks` are new rather than ported: the
  zsh had one proxy for an agent's state, the window's quiet time, and this
  lets the agent say for itself through its hooks. The bell flag is the middle
  ground for an agent with no hooks.
- `.tmux-companion.toml` in a checkout is the held item 4 from
  `after-port-checklist.md`, built as option 1 of
  `design-project-local-config.md`: the full layout behind `[project]
trusted`, with names-only as the untrusted fallback.
- `pocket` is `nickdiego/tmux-pocket-pane` as option 1 of
  `design-pocket-pane.md`: the pane is parked with `join-pane` into a window
  called `_pocket` and brought back the same way, marked by a pane option.
- `jump` replaces `schasse/tmux-jump`, the last tpm plugin, with the motion
  `folke/flash.nvim` has: a multi-character search over every pane in the
  window, labels that can't be the next character of a match, and a landing
  by row and column rather than tmux-jump's one `cursor-right` per character,
  which overshot on tmux 3.5 and later.
- `search` is new: the zsh had nothing that read a pane it wasn't in. The
  stored searches are `tmux-plugins/tmux-copycat`'s and the list is
  `roosta/tmux-fuzzback`'s over every pane, and the jump is `goto-line`
  rather than a second search, so it lands on the line that was picked.
- `ports` is new. `jrmoulton/tmux-port` did it as a plugin and its
  repository is gone, so there's nobody to credit with a link that works.
- `kill` is `tmux-plugins/tmux-cowboy` with TERM sent first and the group
taken from the terminal rather than from the shell's children, so a
background job survives it. `ports --kill` is the same escalation on one
pid.
- `kill --ask` looks before it asks: a shell at its prompt is refused with no
  question, anything else gets tmux's confirmation naming the program and pid.
- `update` installs the newest release the way `scripts/install.sh` does,
  checksum first, or hands over to `brew upgrade` or `cargo install`, and
  prints the changelog between the two versions.
- `doctor` reads tmux's options and says which cost something, where
  `tmux-plugins/tmux-sensible` set them for you. It sets nothing, so a
  tmux.conf stays the only place an option comes from.
- `promote` is the one piece of `tmux-plugins/tmux-sessionist` that
  `project` and `project close` didn't already cover. It names the session
  from the pane's directory where sessionist asked.
- `[online]` is `tmux-plugins/tmux-online-status` as a reason on the health
  mark rather than a segment of its own: a TCP connect on a timer in the
  daemon where the plugin ran `ping` from a `#()`. Off by default.
- Hint-based copy stays out, as `after-the-port.md` decided, and the
  hand-off it promised is to `Morantron/tmux-fingers` rather than to
  `fcsonline/tmux-thumbs`: thumbs was last pushed in April 2024 and fingers
  released 2.7.1 in June 2026. The two lines are in
  `docs/tmux.conf.full.example`, commented, and have not been run against an
  installed fingers.
- The prefix and copy-mode indicator is two `status-left` lines in the full
  example and a section in `docs/how-to/things-tmux-already-does.md`, where
  `tmux-prefix-highlight` and `tmux-mode-indicator` are plugins.
- `search` finds its line again by text at the moment of landing, so a pane
  at its `history-limit` lands on the line too; counting how much the
  history grew can't see a history that has stopped growing. `ports --udp`
  adds the UDP sockets bound and not connected.
- `health` and `health ack` are new rather than ported. The mark kept a
  failure for an hour whatever happened after it, and the sessions timer
  called an absent tmux server a failure, so closing every session and
  starting tmux again seven minutes later put `timer` on a bar with nothing
  wrong behind it. A timer that works takes its own failure back now, no
  server is nothing to save, and `ack` is for the failure that was read and
  dealt with by hand.
- `setup` is new rather than ported: a checklist of what the tool offers,
  read from `src/setup/items.toml`, with each item's state detected from
  `list-keys`, `show-hooks`, the config and PATH, and a fenced block in the
  tmux.conf tmux loaded for what gets added.
- `keys discover` and `keys collide` are new rather than ported: step 1 of
  `docs/dev/design-key-routing.md`. Discovery asks a running nvim over its
  own socket, so no app has to write anything for it.
- `keys route`, `keys claim` and `keys release` are new: step 3 of
  `docs/dev/design-key-routing.md`, tested against real tmux servers in
  `tests/e2e.rs` with the same nested-client harness as the hold itself.
- `earcon` is new, with `[earcons]`: a sound per event, the research's
  differentiator 8, for agents and health. Commands wait on tmux 3.8
  (`docs/backlog/command-output-automatic.md`).
- `switch windows` and `switch sessions` are new, with `[switcher]`: the
  windows and sessions in the order they were used, Cmd-Tab's shape.
  `docs/dev/design-switcher.md` is the spec. The order comes from hooks that
  only set options; nothing to port. `toggle` went with it.
- `chunk` is new, with `[chunk]` and a `chunk` segment: focus time per
  sitting, one sound at the next boundary past budget, one snooze.
  `docs/dev/design-chunk-clock.md` is the spec. The daemon polls
  `list-clients` every five seconds; nothing to port.
- `hosts`, `hosts add`, `hosts connect` and `bridge` are new, with
  `[[hosts]]`: phase 1 of `docs/dev/design-remote-sessions.md`, the link
  between two daemons in Cap'n Proto over a host command's stdio. The session
  list rides in the daemon's existing pane poll; nothing to port.
- `host attach`, `hosts forget` and the host groups in `switch sessions` are
  new: phase 2 of `docs/dev/design-remote-sessions.md`, mirror sessions and
  their bar. The mirror sessions ride in the daemon's existing pane poll;
  nothing to port.
- `project --detached` and `host attach --dir/--window/--pane/--wait` are new:
  phase 3 of `docs/dev/design-remote-sessions.md`, the hosts in `brief`,
  `project` and `inbox`, and mirror sessions in snapshots. The host's inbox
  rides the link's existing poll; nothing to port.
- `host kill` is new: ctrl-x on a host's session row in `switch sessions`
  asks keep, kill or forget. It runs plain tmux over the host command, so
  the host's build doesn't matter; nothing to port.
- `hosts` in a terminal is a picker of the hosts and their sessions, with
  `hosts --print` the lines it was; `hosts edit`, `host rename` and `host
  close` are new, each a key in it. Nothing to port.
- `brief --busy` and `brief --filter` are new, with the pages, the filter and
  the one list for every machine: `docs/dev/design-brief-agents.md`. Nothing
  to port.
- `health note` is new: a reason on the health mark from a tool outside the
  daemon, kept in the state directory. Nothing to port.
- `quiet --focus [NAME]` and `--focus-off` are new, with
  `[quiet] follow_focus`: quiet while a macOS Focus is on, pushed by a
  Shortcuts automation or read from the Focus database with one stat every
  two seconds. `docs/dev/design-quiet-focus.md` is the spec; nothing to port.
  On Linux it follows the desktop's Do Not Disturb over the session bus
  (`src/dnd.rs`); nothing to port.
- [x] `play FILE`, `media`, `media open HOST:PATH`, `media stop`: a file on a
  host plays or shows on the machine looking at it through a mirror session,
  from a loopback HTTP/1.1 gateway that reads it over the link.
  `docs/dev/design-remote-media.md` is the spec; nothing to port.
- `completions SHELL` is new: Tab completion for every command, flag and
  value, through clap_complete's dynamic registration and one `__complete`
  request to the daemon per Tab. `docs/dev/completion.md` has the table;
  nothing to port.
