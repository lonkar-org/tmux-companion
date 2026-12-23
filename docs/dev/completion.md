# Shell completion

`tmux-companion completions SHELL` prints clap_complete's dynamic registration
for bash, zsh or fish and on every Tab the shell runs
`COMPLETE=SHELL tmux-companion -- WORDS` and gets the candidates back from
`src/completion.rs` so there's no script on disk that can drift from the
parser.

Live values cost one `__complete` request to the daemon's socket with a 250 ms
timeout, answered from what the daemon already holds: the pane list its loops
read (it reads one itself only when that list is older than 30 s), the host
views, the media streams and the directory source's kept answers. Completion
never starts the daemon, never opens a host link and never prints an error
and with no daemon it offers only what's cheap to read: `[[hosts]]` from
config.toml, each host's cached session list, snapshot stamps, saved layouts,
a `z` or `cdr` file, fixed lists and paths.

`VALUES` and `FREE` in `src/completion.rs` are the source of this table, and
`every_argument_has_a_decision` fails on a value-taking argument that's in
neither. Arguments with no value (plain flags) and subcommand names complete
from clap itself and aren't listed.

Known limits: zsh adds a space after `vm:` from `media open`, a value already
in a comma list (`--exclude api,`) is offered again, and a pocket's name isn't
completed because it lives on a tmux pane.

| Command              | Argument                | Completes with                                                                           |
| -------------------- | ----------------------- | ---------------------------------------------------------------------------------------- |
| `gst`                | `PATH`                  | directory path                                                                           |
| `gst`                | `PANE_PID`              | free: a pid tmux passes from #{pane_pid}                                                 |
| `gst`                | `--branch-max-len`      | free: a number                                                                           |
| `gst`                | `--ttl`                 | free: a number of seconds                                                                |
| `gst`                | `--style`               | fixed (clap value enum): fill, outline, outline-bright                                   |
| `status-right`       | `PATH`                  | directory path                                                                           |
| `status-right`       | `--branch-max-len`      | free: a number                                                                           |
| `status-right`       | `--ttl`                 | free: a number of seconds                                                                |
| `status-right`       | `--style`               | fixed (clap value enum): fill, outline, outline-bright                                   |
| `clients`            | `SESSION_ATTACHED`      | free: a count tmux passes                                                                |
| `clients`            | `WINDOW_ACTIVE_CLIENTS` | free: a count tmux passes                                                                |
| `sh-jobs`            | `PANE_PID`              | free: a pid tmux passes from #{pane_pid}                                                 |
| `vim-bg`             | `PANE_PID`              | free: a pid tmux passes from #{pane_pid}                                                 |
| `window`             | `-i`                    | free: tmux fills it from a format                                                        |
| `window`             | `-I`                    | free: tmux fills it from a format                                                        |
| `window`             | `-n`                    | free: tmux fills it from a format                                                        |
| `window`             | `-w`                    | free: tmux fills it from a format; completes as a path anyway                            |
| `window`             | `-p`                    | free: tmux fills it from a format                                                        |
| `window`             | `-s`                    | free: tmux fills it from a format; completes as a path anyway                            |
| `window`             | `-f`                    | free: tmux fills it from a format                                                        |
| `window`             | `-l`                    | free: tmux fills it from a format                                                        |
| `window`             | `-P`                    | free: tmux fills it from a format                                                        |
| `window`             | `-A`                    | free: tmux fills it from a format                                                        |
| `keys`               | `--query`               | free: any text to search the notes for                                                   |
| `keys discover`      | `--layer`               | fixed (clap value enum): tmux, nvim, vim, claude, fzf, nano, zsh                         |
| `keys claim`         | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `keys claim`         | `--app`                 | free: any app name; the point is naming one tmux can't see                               |
| `keys claim`         | `KEYS`                  | free: tmux key spellings, which are too many to list usefully                            |
| `keys release`       | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `open`               | `-d`                    | directory path                                                                           |
| `open`               | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `open`               | `--pick-in`             | directory path                                                                           |
| `open`               | `TEXT`                  | free: any text to scan                                                                   |
| `open`               | `--cursor-x`            | free: a column tmux passes                                                               |
| `play`               | `FILE`                  | file path                                                                                |
| `play`               | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `media open`         | `TARGET`                | `HOST:` from the host list; nothing after the colon                                      |
| `media stop`         | `NAME`                  | playing streams, daemon                                                                  |
| `close-project`      | `SESSION`               | live sessions, daemon                                                                    |
| `shell-init`         | `SHELL`                 | fixed: zsh, bash, fish                                                                   |
| `zen`                | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `probe keys`         | `-n`                    | free: a number                                                                           |
| `probe cells`        | `STRINGS`               | free: any strings; none means the built-in set                                           |
| `run`                | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `run`                | `--exec`                | free: internal: a command from history                                                   |
| `run`                | `--dialog`              | free: internal: an exit status                                                           |
| `run`                | `--out`                 | free: internal: a temporary file the binding names                                       |
| `switch windows`     | `SESSION`               | live sessions, daemon                                                                    |
| `switch windows`     | `--client`              | free: a client name tmux passes from #{client_name}                                      |
| `switch windows`     | `--land`                | free: internal, written by the binding                                                   |
| `switch sessions`    | `--at`                  | free: internal, written by the binding                                                   |
| `toggle`             | `SESSION`               | live sessions, daemon                                                                    |
| `toggle`             | `WINDOW`                | free: ignored                                                                            |
| `start`              | `DIR`                   | project source's directories (daemon's kept answer, or a z/cdr file), then any directory |
| `project`            | `DIR`                   | project source's directories (daemon's kept answer, or a z/cdr file), then any directory |
| `project forget`     | `DIR`                   | directories with a saved layout, then any directory                                      |
| `project show`       | `DIR`                   | directories with a saved layout, then any directory                                      |
| `project close`      | `SESSION`               | live sessions, daemon                                                                    |
| `sessions export`    | `FILE`                  | any path, or `-`                                                                         |
| `sessions export`    | `--stamp`               | snapshot stamps, newest first, from disk                                                 |
| `sessions import`    | `FILE`                  | file path                                                                                |
| `sessions rename`    | `--session`             | live sessions, daemon                                                                    |
| `sessions rename`    | `NEW`                   | free: a new name                                                                         |
| `sessions save`      | `--exclude`             | live sessions, daemon                                                                    |
| `sessions resurrect` | `STAMP`                 | snapshot stamps, newest first, from disk                                                 |
| `sessions resurrect` | `--only`                | live sessions (daemon) and the newest snapshot's                                         |
| `sessions resurrect` | `--exclude`             | live sessions (daemon) and the newest snapshot's                                         |
| `sessions shutdown`  | `--exclude`             | live sessions, daemon                                                                    |
| `sessions restart`   | `--exclude`             | live sessions, daemon                                                                    |
| `sessions show`      | `STAMP`                 | snapshot stamps, newest first, from disk                                                 |
| `sessions start`     | `NAME`                  | live sessions (daemon) and the newest snapshot's                                         |
| `sessions start`     | `DIR`                   | project source's directories (daemon's kept answer, or a z/cdr file), then any directory |
| `sessions idle`      | `--days`                | free: a number                                                                           |
| `panes`              | `--target`              | live sessions, daemon                                                                    |
| `earcon`             | `EVENT`                 | fixed (clap value enum): asked, done, health, chunk                                      |
| `jump`               | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `jump`               | `--client`              | free: a client name tmux passes from #{client_name}                                      |
| `brief`              | `--filter`              | free: words to filter by, `s:api`, `h:vm` or any word                                    |
| `search`             | `--target`              | live sessions, daemon                                                                    |
| `search`             | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `search`             | `PATTERN`               | free: a regular expression                                                               |
| `search`             | `--lines`               | free: a number                                                                           |
| `search`             | `--kind`                | fixed (clap value enum): url, path, sha, ip                                              |
| `ports`              | `--target`              | live sessions, daemon                                                                    |
| `ports`              | `--grace`               | free: a number of seconds                                                                |
| `promote`            | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `promote`            | `NAME`                  | free: a new session name                                                                 |
| `kill`               | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `kill`               | `--grace`               | free: a number of seconds                                                                |
| `click`              | `RANGE`                 | fixed: git, net, battery, agents, health, chunk                                          |
| `pocket`             | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `pocket`             | `NAME`                  | free: a pocket's name lives on a tmux pane, and reading it takes a tmux process          |
| `agent busy`         | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `agent asked`        | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `agent done`         | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `agent clear`        | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `agent hooks`        | `PROGRAM`               | fixed: claude                                                                            |
| `journal`            | `--target`              | live sessions, daemon                                                                    |
| `journal`            | `--days`                | free: a number                                                                           |
| `quiet`              | `DURATION`              | free: any duration                                                                       |
| `quiet`              | `--focus`               | free: any Focus name                                                                     |
| `chunk budget`       | `DURATION`              | free: any duration                                                                       |
| `health note`        | `SOURCE`                | free: the calling tool's own name                                                        |
| `health note`        | `TEXT`                  | free: any text                                                                           |
| `health note`        | `--ttl`                 | free: any duration                                                                       |
| `note`               | `--pane`                | pane ids with `session:window.pane command`, daemon                                      |
| `note`               | `TEXT`                  | free: any text                                                                           |
| `theme pick`         | `-t`                    | live sessions, daemon                                                                    |
| `theme pick`         | `--themes`              | directory path                                                                           |
| `theme pick`         | `-r`                    | free: a session that does not exist yet                                                  |
| `theme apply`        | `SESSION`               | live sessions, daemon                                                                    |
| `theme apply`        | `-t`                    | live sessions, daemon                                                                    |
| `theme apply`        | `--themes`              | directory path                                                                           |
| `theme init`         | `--themes`              | directory path                                                                           |
| `theme add`          | `--bg`                  | fixed: the 16 tmux colour names, black to brwhite                                        |
| `theme add`          | `--fg`                  | fixed: the 16 tmux colour names, black to brwhite                                        |
| `theme add`          | `--themes`              | directory path                                                                           |
| `theme add`          | `--name`                | free: a new theme name                                                                   |
| `theme gen`          | `--shades`              | fixed: aa, aaa, a4, a5, a6                                                               |
| `theme gen`          | `--themes`              | directory path                                                                           |
| `theme gen`          | `--background`          | free: a #rrggbb colour                                                                   |
| `hosts add`          | `NAME`                  | free: a new host name                                                                    |
| `hosts add`          | `COMMAND`               | free: a command line after --, completed by nothing                                      |
| `hosts edit`         | `NAME`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `hosts edit`         | `--rename`              | free: a new host name                                                                    |
| `hosts edit`         | `COMMAND`               | free: a command line after --, completed by nothing                                      |
| `hosts connect`      | `NAME`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `hosts forget`       | `NAME`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `hosts forget`       | `--answer`              | free: internal: the key pressed at the question                                          |
| `hosts forget`       | `--client`              | free: internal: a client name                                                            |
| `host attach`        | `HOST`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `host attach`        | `SESSION`               | that host's sessions: daemon, else its cached list on disk                               |
| `host attach`        | `--dir`                 | free: a path on the host, and listing it would open the link                             |
| `host attach`        | `--in`                  | free: a path on the host, and listing it would open the link                             |
| `host attach`        | `--window`              | free: a window on the host, and listing it would open the link                           |
| `host attach`        | `--pane`                | free: a pane on the host, and listing it would open the link                             |
| `host kill`          | `HOST`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `host kill`          | `SESSION`               | that host's sessions: daemon, else its cached list on disk                               |
| `host rename`        | `HOST`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `host rename`        | `SESSION`               | that host's sessions: daemon, else its cached list on disk                               |
| `host rename`        | `NEW`                   | free: a new name                                                                         |
| `host close`         | `HOST`                  | hosts: daemon's list, else `[[hosts]]`                                                   |
| `host close`         | `SESSION`               | that host's sessions: daemon, else its cached list on disk                               |
| `bridge`             | `--methods`             | free: internal, for tests                                                                |
| `config check`       | `PATH`                  | file path                                                                                |
| `completions`        | `SHELL`                 | fixed (clap value enum): bash, zsh, fish                                                 |
