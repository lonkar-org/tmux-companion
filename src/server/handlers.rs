use std::{sync::Arc, time::Duration};

use tokio::sync::Mutex;

use crate::{
    proto::{ClientsArgs, GstArgs, Request, Response, ShJobsArgs, StatusRightArgs},
    segments::{self, git::GstOptions},
    server::state::{DEFAULT_GST_TTL, ServerState},
};

/// Requests served since start, reported by the `__rusage` probe so a benchmark
/// can turn a CPU delta into a per-call figure.  `__rusage` itself is excluded.
static REQ_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The tmux literal that sat between the `net` and `battery` `#()` calls in
/// `status-right`.  Emitted by the server now that the two segments arrive in
/// one response; reproduced byte for byte so the bar does not shift.
///
/// The `ARROW_RIGHT` in the middle is load-bearing and was missed on the first
/// pass: the conf's literal is `#[reverse,fg=color237]<glyph>#[bg=…]`, and
/// dropping the glyph silently removes the powerline wedge in front of the
/// battery.  It cost 1 character out of 252, every test agreed with itself,
/// and only a diff against the real `tmux.conf` caught it.  Built from the
/// icons constant rather than a pasted codepoint so it tracks a change to the
/// glyph (see CLAUDE.md's ARROW_RIGHT invariant).
/// Only the tests call this now: the live separator comes from
/// `[status.right]`, whose default carries the same literal as a template.
/// Kept as the independent definition those tests check the config default
/// against, so the two cannot drift apart unnoticed.
#[cfg(test)]
pub fn right_separator() -> String {
    format!(
        "#[reverse,fg=color237]{}#[bg=color237,none]",
        crate::tmux::icons::ARROW_RIGHT
    )
}

/// Assemble the right-hand status side from its three rendered segments.
///
/// Pure, so the exact bytes — including the literals that used to live in
/// `tmux.conf` between the `#()` calls, and the trailing space that closed the
/// line — are pinned by unit tests rather than by eyeballing the status bar.
/// Assemble the right-hand side the way the hardcoded version did.
///
/// Test-only for the same reason as `right_separator`: production assembles
/// from the configured list, and this is what the pinned byte-for-byte tests
/// compare that against.
#[cfg(test)]
pub fn assemble_right(gst: &str, net: &str, battery: &str) -> String {
    assemble_right_with(
        &crate::config::StatusRight::default(),
        gst,
        net,
        battery,
        "",
        "",
        "",
    )
}

/// Assemble the right-hand side from a configured segment list.
///
/// A separator belongs to the segment after it and is drawn only when that
/// segment rendered something. The tmux.conf literals this replaced sat in the
/// format string unconditionally, so a machine with no battery -- a desktop, a
/// container -- ended every redraw with a powerline wedge pointing at nothing
/// and a grey block behind it, which reads as a rendering fault rather than as
/// an absent segment.
///
/// The pinned tests below still assert the exact bytes for the case that
/// matters, which is every segment present.
pub fn assemble_right_with(
    right: &crate::config::StatusRight,
    gst: &str,
    net: &str,
    battery: &str,
    agents: &str,
    health: &str,
    chunk: &str,
) -> String {
    use crate::config::SegmentName;

    let mut out = String::new();
    for segment in &right.segments {
        let rendered = match segment.name {
            SegmentName::Git => gst,
            SegmentName::Net => net,
            SegmentName::Battery => battery,
            SegmentName::Agents => agents,
            SegmentName::Health => health,
            SegmentName::Chunk => chunk,
        };
        if rendered.is_empty() {
            continue;
        }
        out.push_str(&crate::config::expand_glyphs(&segment.separator_before));
        // A range mark is what makes a click on the segment reach the
        // `MouseDown1StatusRight` binding with the segment's name; tmux
        // draws its window list the same way. Only the segments that go
        // somewhere carry one, so the pinned output of the default side
        // is byte for byte what it was.
        if segment.name.clickable() || !segment.on_click.trim().is_empty() {
            out.push_str(&format!("#[range=user|{}]", segment.name.range_name()));
            out.push_str(rendered);
            out.push_str("#[norange]");
        } else {
            out.push_str(rendered);
        }
    }
    if right.trailing_space {
        out.push(' ');
    }
    out
}

/// A directory source's paths, from the cache while the source's database
/// is unchanged, and run otherwise. The stat is outside the lock and the run
/// is too; the lock is taken for one statement each side, which is the rule
/// for `ServerState`.
async fn dirs(args: &crate::proto::DirsArgs, state: &Arc<Mutex<ServerState>>) -> String {
    let key = serde_json::to_string(args).unwrap_or_default();
    let watch = args.watch.as_deref().map(std::path::Path::new);
    let now = watch.and_then(crate::dirsource::modified);
    if let Some(paths) = state.lock().await.dirs_fresh(&key, now, watch.is_some()) {
        return paths;
    }
    let paths = crate::dirsource::run_with(&args.command, &args.env).await;
    // The stamp from before the run: a `cd` that lands while the command
    // reads makes the next request read again rather than miss it.
    state.lock().await.dirs_store(key, paths.clone(), now);
    paths
}

/// How old a pane list a link's question is answered from. The inbox reads
/// one every two seconds, so this is usually a list already paid for.
const LINK_TRUST: Duration = Duration::from_secs(2);

/// A session's segments as structured fields, for a bridge: the git state of
/// its active pane's directory, the host's agents and the host's health,
/// each only when it has something to say. Text, never tmux markup: the
/// other side builds its own bar from these.
async fn link_segments(session: &str, state: &Arc<Mutex<ServerState>>) -> anyhow::Result<String> {
    let panes = crate::panes::shared(state, LINK_TRUST).await;
    let Some(segments) = segments_of(session, &panes, state).await else {
        anyhow::bail!("no session {session}");
    };
    serde_json::to_string(&crate::link::SegmentsAnswer {
        polled_at: crate::panes::now_secs(),
        segments,
        windows: crate::link::windows_of(session, &panes),
        theme: crate::link::theme_of(session, &panes, &crate::theme::default_themes_dir()),
    })
    .map_err(|e| anyhow::anyhow!("{e}"))
}

/// The segments of one session's active pane, from a pane list already
/// read; `None` for a session the list doesn't have.
///
/// In `[status.right]`'s order, each with the runs this machine's own bar
/// draws for it, separator included, so a mirror of it looks like it: the
/// chunk clock, the agents in `[agents] style`, git as `gst` draws it, and
/// this machine's `net` and `battery`, which say nothing about the session
/// but are what a mirror can't see from its own side. `text` stays in words,
/// for a mirror from before runs.
async fn segments_of(
    session: &str,
    panes: &[crate::panes::Pane],
    state: &Arc<Mutex<ServerState>>,
) -> Option<Vec<crate::link::Segment>> {
    use crate::config::SegmentName;
    use crate::link::{Segment, runs_of};
    let (words, right) = words_of(session, panes, state).await?;
    let mut segments = Vec::new();
    for configured in &right.segments {
        let role = match configured.name {
            SegmentName::Git => "git",
            SegmentName::Agents => "agents",
            SegmentName::Health => "health",
            SegmentName::Chunk => "chunk",
            // This host's rate and battery, not the session's: what a mirror
            // wants to see is what the host's agents pull and push (asked
            // for 2026-10-29). Empty where the host has no battery.
            SegmentName::Net => "net",
            SegmentName::Battery => "battery",
        };
        let drawn_only = matches!(role, "chunk" | "net" | "battery");
        let Some(mut seg) = words.iter().find(|s| s.role == role).cloned().or_else(|| {
            drawn_only.then(|| Segment {
                role: role.into(),
                ..Segment::default()
            })
        }) else {
            continue;
        };
        if role != "health" {
            let drawn = match configured.name {
                SegmentName::Git => {
                    let path = panes
                        .iter()
                        .filter(|p| p.session == session)
                        .find(|p| p.visible)
                        .map(|p| std::path::PathBuf::from(&p.path));
                    let args = StatusRightArgs {
                        path,
                        style: Default::default(),
                        branch_max_len: None,
                        branch_icon: false,
                        force: false,
                        ttl_secs: crate::proto::default_ttl_secs(),
                    };
                    git_part(&args, state).await
                }
                SegmentName::Agents => agents(state).await,
                // A failure is the host's own bar's to report; the mirror
                // just goes without.
                SegmentName::Net => net(state).await.unwrap_or_default(),
                SegmentName::Battery => battery(state).await.unwrap_or_default(),
                _ => chunk_segment(state).await,
            };
            // What the host's bar leaves out, the mirror leaves out: the
            // agents in quiet hours, git where the pane has none. Its words
            // would otherwise stand in, a look the host never draws.
            if drawn.is_empty() {
                continue;
            }
            let sep = crate::config::expand_glyphs(&configured.separator_before);
            seg.runs = runs_of(&format!("{sep}{drawn}"));
            if drawn_only {
                seg.text = runs_of(&drawn).iter().map(|r| r.text.as_str()).collect();
            }
        }
        if !seg.text.is_empty() || !seg.runs.is_empty() {
            segments.push(seg);
        }
    }
    Some(segments)
}

/// The segments in words, git, agents and health, each only when it has
/// something to say, and the side they are ordered by.
async fn words_of(
    session: &str,
    panes: &[crate::panes::Pane],
    state: &Arc<Mutex<ServerState>>,
) -> Option<(Vec<crate::link::Segment>, crate::config::StatusRight)> {
    use crate::link::Segment;
    let mine: Vec<&crate::panes::Pane> = panes.iter().filter(|p| p.session == session).collect();
    let pane = mine.iter().find(|p| p.visible).or(mine.first())?;
    let mut segments = Vec::new();
    let right = state.lock().await.config.status.right.clone();

    let path = std::path::PathBuf::from(&pane.path);
    let ttl = state.lock().await.git_ttl();
    let cached = state.lock().await.git_cached(&path, ttl);
    let status = match cached {
        Some(s) => Some(s),
        None => match segments::git::fetch_git_status(&path).await {
            Ok(s) => {
                state.lock().await.git_store(path.clone(), s.clone(), ttl);
                Some(s)
            }
            Err(_) => None,
        },
    };
    if let Some(text) = status.as_ref().and_then(crate::link::git_words) {
        segments.push(Segment {
            role: "git".into(),
            text,
            glyph: "BRANCH".into(),
            ..Segment::default()
        });
    }

    let (programs, reports, waiting_secs) = {
        let st = state.lock().await;
        (
            st.config.agents.programs.clone(),
            st.reports.clone(),
            st.config.agents.waiting_secs,
        )
    };
    let sample = segments::agents::sample(panes, &programs, &reports, waiting_secs);
    if sample.total > 0 {
        segments.push(Segment {
            role: "agents".into(),
            text: crate::link::agents_words(sample.total, sample.waiting, sample.busy),
            glyph: "AGENT".into(),
            ..Segment::default()
        });
    }

    let reasons = health_check(state).await.reasons;
    if !reasons.is_empty() {
        segments.push(Segment {
            role: "health".into(),
            text: reasons.join("; "),
            ..Segment::default()
        });
    }
    Some((segments, right))
}

/// How long a `watch` waits with nothing changing before it looks at the
/// session list itself: the inbox's own interval, so when the inbox loop
/// runs, its listing is the one looked at and nothing more is read.
const WATCH_LOOK: Duration = Duration::from_secs(2);

/// How old a listing a `watch` takes when it looks: a beat past
/// [`WATCH_LOOK`], so the inbox's listing, read on the same interval, is
/// never just too old to count.
const WATCH_TRUST: Duration = Duration::from_secs(3);

/// The longest a `watch` is held with nothing to say. The bridge asks again
/// at once, so this only bounds how long a request from a bridge that went
/// away waits for a change to find that out.
const WATCH_HOLD: Duration = Duration::from_secs(60);

/// `__link_watch`: wait until something a bridge pushes may have changed
/// since `since`, then everything it pushes. No timer of its own beyond a
/// look every [`WATCH_LOOK`] at a listing up to [`WATCH_TRUST`] old, which a
/// running inbox loop has always read already: rule 3, one poll per
/// listing.
async fn link_watch(
    args: &crate::proto::LinkWatchArgs,
    state: &Arc<Mutex<ServerState>>,
) -> anyhow::Result<String> {
    let mut rx = state.lock().await.watch_gen.subscribe();
    if let Some(since) = args.since {
        let held = std::time::Instant::now();
        while *rx.borrow_and_update() == since && held.elapsed() < WATCH_HOLD {
            tokio::select! {
                _ = rx.changed() => {}
                _ = tokio::time::sleep(WATCH_LOOK) => {
                    crate::panes::shared(state, WATCH_TRUST).await;
                }
            }
        }
    }
    let panes = crate::panes::shared(state, WATCH_TRUST).await;
    let (generation, sessions, polled_at, inbox, working, shown, offers) = {
        let st = state.lock().await;
        let (sessions, polled_at) = st.sessions_fresh(Duration::MAX).unwrap_or_default();
        (
            *st.watch_gen.borrow(),
            sessions,
            polled_at,
            crate::inbox::ordered(&st.inbox),
            st.working.clone(),
            st.grouped_shown.clone(),
            st.media.offers_for(&args.machine, crate::panes::now_secs()),
        )
    };
    let mut segments = Vec::new();
    let mut windows = Vec::new();
    let mut themes = Vec::new();
    let dir = crate::theme::default_themes_dir();
    for (grouped, machine) in shown {
        if machine != args.machine {
            continue;
        }
        if let Some(segs) = segments_of(&grouped, &panes, state).await {
            windows.push((grouped.clone(), crate::link::windows_of(&grouped, &panes)));
            themes.push((
                grouped.clone(),
                crate::link::theme_of(&grouped, &panes, &dir),
            ));
            segments.push((grouped, segs));
        }
    }
    serde_json::to_string(&crate::link::WatchAnswer {
        generation,
        sessions: crate::link::SessionsAnswer {
            polled_at,
            sessions,
        },
        inbox,
        working,
        segments,
        windows,
        themes,
        offers,
    })
    .map_err(|e| anyhow::anyhow!("{e}"))
}

pub async fn dispatch(req: Request, state: Arc<Mutex<ServerState>>) -> Response {
    if req.cmd != "__rusage" {
        REQ_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    let result = match req.cmd.as_str() {
        "gst" => match req.parse_args::<GstArgs>() {
            Ok(args) => {
                let mut opts = gst_options(&args);
                {
                    let s = state.lock().await;
                    opts.parts = s.config.git.parts.clone();
                    opts.bar_bg = s.config.bar.background.clone();
                    // The flag wins when it was given; otherwise `[git]
                    // branch_max_len` decides, which until this line was a
                    // setting the file documented and nothing read.
                    opts.branch_max_len = args.branch_max_len.or(Some(s.config.git.branch_max_len));
                }
                segments::git::render(&opts, &state).await
            }
            Err(e) => Err(e),
        },
        "status-right" => match req.parse_args::<StatusRightArgs>() {
            Ok(args) => render_right(&args, &state).await,
            Err(e) => Err(e),
        },
        "battery" => battery(&state).await,
        "net" => net(&state).await,
        "clients" => match req.parse_args::<ClientsArgs>() {
            Ok(a) => segments::clients::render(a.session_attached, a.window_active_clients).await,
            Err(e) => Err(e),
        },
        // `vim-bg` is the old name for the same request. A daemon from an
        // older build answers it too, which is what keeps an upgrade from
        // needing the two halves restarted together.
        "sh-jobs" | "vim-bg" => match req.parse_args::<ShJobsArgs>() {
            Ok(a) => {
                let config = state.lock().await.config.sh_jobs.clone();
                segments::sh_jobs::render(a.pane_pid, &config).await
            }
            Err(e) => Err(e),
        },
        "window" => {
            let (dir_aliases, bar) = {
                let s = state.lock().await;
                (s.dir_aliases.clone(), s.config.bar.clone())
            };
            match req.parse_args::<segments::window::WindowArgs>() {
                Ok(args) => Ok(segments::window::render(&args, &dir_aliases, &bar)),
                Err(e) => Err(e),
            }
        }
        // Diagnostics.  Not clap subcommands users are expected to reach for;
        // `noop` prices a bare client round trip and `__rusage` is how
        // docs/BENCHMARKS.md measures per-call server CPU.
        "keys" => match req.parse_args::<crate::proto::KeysArgs>() {
            Ok(a) => keys(&a, &state).await,
            Err(e) => Err(e),
        },
        "dirs" => match req.parse_args::<crate::proto::DirsArgs>() {
            Ok(a) => Ok(dirs(&a, &state).await),
            Err(e) => Err(e),
        },
        "noop" => Ok(String::new()),
        // How a client replaces a daemon from an older build: ask it to go,
        // then start one. Anybody who can send this could already send any
        // other command, and the socket is 0600.
        "__shutdown" => {
            // Going politely, so the marker comes off. A daemon that is killed
            // outright leaves it, and that is what tells the next restore the
            // machine went down badly.
            if let Some(dir) = crate::server::state_dir() {
                crate::sessions::timer::clear_marker_in(&dir);
            }
            tokio::spawn(async {
                // Answer first, exit after: a client that gets no response
                // cannot tell "it stopped" from "it was never there".
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                // The heartbeat and the pushed bar too, or the next daemon
                // reads a restart as a crash and the bar shows stale figures
                // until it does. Before the socket goes: the watchdog exits
                // the process the moment it sees the file gone, and exiting
                // in the middle of this leaves pane values behind.
                crate::push::clear();
                // Take the socket file with it.  A daemon that exits and
                // leaves the file behind reads as a live daemon to anything
                // that stats the path instead of connecting to it, and the
                // next start has to unlink it anyway.  Leaving it also meant
                // an interrupted test run left a socket file per test with
                // nothing behind it.
                let _ = std::fs::remove_file(crate::client::sock_path());
                std::process::exit(0);
            });
            Ok(String::new())
        }
        "__rusage" => rusage_line(),
        // Every reason the health mark would show, one per line, empty when
        // there is none; what `doctor` prints on its health line.
        "__health" => Ok(health_check(&state).await.reasons.join("\n")),
        // The same reasons for a person, and with `ack` the failures
        // forgotten first. The lock is let go before the check, which stats
        // two files and takes the lock itself.
        "health" => match req.parse_args::<crate::proto::HealthArgs>() {
            Ok(args) if args.ack => {
                let forgotten = state.lock().await.acknowledge_failures();
                let left = health_check(&state).await.reasons;
                Ok(segments::health::ack_report(&forgotten, &left))
            }
            Ok(_) => Ok(segments::health::report(
                &health_check(&state).await.reasons,
            )),
            Err(e) => Err(e),
        },
        // A note from outside on the mark: set, replaced or cleared, written
        // to the state directory, and the cached check dropped so the bar
        // says it on its next draw.
        "health_note" => match req.parse_args::<crate::proto::HealthNoteArgs>() {
            Ok(args) => {
                let now = crate::panes::now_secs();
                let mut st = state.lock().await;
                match crate::healthnote::answer(&args, &mut st.health_notes, now) {
                    Ok((line, changed)) => {
                        if changed {
                            st.health_cache = None;
                        }
                        let kept = match (&st.health_notes_file, changed) {
                            (Some(file), true) => crate::healthnote::write(file, &st.health_notes),
                            _ => Ok(()),
                        };
                        match kept {
                            Ok(()) => Ok(line),
                            Err(e) => Err(anyhow::anyhow!(
                                "{line}, but it wasn't kept for a restart: {e}"
                            )),
                        }
                    }
                    Err(e) => Err(anyhow::anyhow!(e)),
                }
            }
            Err(e) => Err(e),
        },
        // Quiet hours: set, clear or ask. The daemon keeps the clock so every
        // timer and every client agree on it.
        "chunk" => match req.parse_args::<crate::proto::ChunkArgs>() {
            Ok(args) => {
                let now = crate::panes::now_secs();
                let mut st = state.lock().await;
                crate::chunk::answer(&args, &mut st, now)
            }
            Err(e) => Err(e),
        },
        "__quiet" => match req.parse_args::<crate::proto::QuietArgs>() {
            Ok(args) => {
                let now = crate::panes::now_secs();
                let mut st = state.lock().await;
                match args.secs {
                    Some(0) => st.quiet_until = None,
                    Some(secs) => st.quiet_until = Some(now.saturating_add(secs)),
                    None => {}
                }
                if args.focus_off {
                    st.focus = None;
                }
                if let Some(name) = args.focus {
                    st.focus = Some(name);
                }
                // The bar's check is kept a few seconds, and a Focus that
                // just started should not wait that long to show.
                st.health_cache = None;
                Ok(st.quiet_status(now))
            }
            Err(e) => Err(e),
        },
        // The inbox as JSON rows, longest wait first, for the `inbox` picker.
        // The hosts' agents come after this machine's, each saying its
        // host, and only while that host's link is up.
        "__inbox" => {
            let rows = {
                let st = state.lock().await;
                let mut rows = crate::inbox::ordered(&st.inbox);
                rows.extend(st.links.inbox());
                rows
            };
            serde_json::to_string(&rows).map_err(|e| anyhow::anyhow!("{e}"))
        }
        // This machine's agents that haven't stopped, for the brief and for
        // the bridge; null while nothing keeps the list.
        "__working" => {
            serde_json::to_string(&state.lock().await.working).map_err(|e| anyhow::anyhow!("{e}"))
        }
        // An agent saying what it is doing, from one of its hooks. Stored
        // with the time, and the count's cache dropped so the bar shows it
        // on the next draw rather than up to `interval_secs` later.
        "__agent" => match req.parse_args::<crate::proto::AgentArgs>() {
            Ok(args) => {
                let at = crate::panes::now_secs();
                let mut st = state.lock().await;
                match args.state {
                    Some(said) => {
                        st.reports
                            .insert(args.pane, crate::panes::Reported { state: said, at });
                        st.agent_reported = true;
                    }
                    None => {
                        st.reports.remove(&args.pane);
                    }
                }
                st.agents_cache = None;
                Ok(String::new())
            }
            Err(e) => Err(e),
        },
        // A session's theme colour from the pane list a loop already read,
        // so a picker's first frame does not wait on a tmux process for it.
        // An unknown session is an error, which sends the picker to tmux.
        "__accent" => match req.parse_args::<crate::proto::AccentArgs>() {
            Ok(a) => {
                let id = format!("${}", a.session.trim_start_matches('$'));
                crate::panes::accent_of(&state, &id)
                    .await
                    .ok_or_else(|| anyhow::anyhow!("no session {id}"))
            }
            Err(e) => Err(e),
        },
        // What every agent last said, as a JSON map of pane id to report,
        // for the `panes` picker and the brief, which run in a client.
        "__reports" => {
            let reports = state.lock().await.reports.clone();
            serde_json::to_string(&reports).map_err(|e| anyhow::anyhow!("{e}"))
        }
        // What `setup` and `doctor` ask the daemon, as JSON: whether an agent
        // has reported since it started, which is the one sign the hooks work.
        "__setup" => {
            let facts = crate::proto::SetupFacts {
                agent_reported: state.lock().await.agent_reported,
            };
            serde_json::to_string(&facts).map_err(|e| anyhow::anyhow!("{e}"))
        }
        // Every host and its link, after an ask to bring one up or a
        // reload of the host list, as JSON for `hosts` and `doctor`.
        "__hosts" => match req.parse_args::<crate::proto::HostsArgs>() {
            Ok(args) => {
                let reloaded = if args.reload {
                    crate::link::manager::reload(&state).await
                } else {
                    Ok(())
                };
                match reloaded {
                    Ok(()) => {
                        let mut st = state.lock().await;
                        if let (Some(host), Some(session)) =
                            (args.forget_host.as_deref(), args.forget_session.as_deref())
                            && let Some(c) = st.links.forget_row(host, session)
                            && let Some(dir) = crate::link::cache::dir()
                            && let Err(e) = crate::link::cache::write(
                                &crate::link::cache::path_in(&dir, host),
                                &c,
                            )
                        {
                            eprintln!("tmux-companion: could not keep {host}'s sessions: {e}");
                        }
                        match args.connect.as_deref() {
                            Some("") => {
                                st.links.want(None);
                                Ok(())
                            }
                            Some(name) if !st.links.want(Some(name)) => {
                                Err(anyhow::anyhow!("no host called {name}; `hosts` lists them"))
                            }
                            _ => Ok(()),
                        }
                        .and_then(|()| {
                            serde_json::to_string(&st.links.views())
                                .map_err(|e| anyhow::anyhow!("{e}"))
                        })
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        },
        // What a bridge answers `sessions` with: this machine's sessions
        // from the shared pane poll, mirror sessions left out.
        "__link_sessions" => {
            let sessions = crate::link::local_sessions(&state, LINK_TRUST).await;
            let polled_at = state
                .lock()
                .await
                .sessions_fresh(Duration::MAX)
                .map_or(0, |(_, at)| at);
            serde_json::to_string(&crate::link::SessionsAnswer {
                polled_at,
                sessions,
            })
            .map_err(|e| anyhow::anyhow!("{e}"))
        }
        // What a bridge answers `dirs` with: the directory source this
        // machine's own config names. The request carries nothing, so the
        // other side never picks what runs.
        "__link_dirs" => {
            let config = state.lock().await.config.clone();
            let home = std::env::var("HOME").unwrap_or_default();
            // In this process: the daemon asking its own socket would be a
            // second connection for an answer it can work out here.
            let mut dirs = crate::dirsource::DirsSource::from_config(&config.project)
                .list_here(&home)
                .await;
            dirs.truncate(crate::link::MAX_DIRS);
            serde_json::to_string(&dirs).map_err(|e| anyhow::anyhow!("{e}"))
        }
        // A host's directories for a picker opened inside one of its mirror
        // sessions: the ones heard in the last half minute at once, or asked
        // over the link and waited for, up to the host's connect time.
        "__host_dirs" => match req.parse_args::<crate::proto::HostDirsArgs>() {
            Ok(args) => host_dirs(&args.host, &state).await,
            Err(e) => Err(e),
        },
        // What a bridge's `watch` waits on: the next change to anything it
        // pushes, and all of it.
        "media-play" => match req.parse_args::<crate::proto::MediaPlayArgs>() {
            Ok(args) => crate::media::handlers::play(&args, &state).await,
            Err(e) => Err(e),
        },
        "__media_handle" => match req.parse_args::<crate::proto::MediaHandleArgs>() {
            Ok(args) => crate::media::handlers::handle(&args, &state).await,
            Err(e) => Err(e),
        },
        "__media_open" => match req.parse_args::<crate::proto::MediaOpenArgs>() {
            Ok(args) => crate::media::handlers::open_for(&args, &state).await,
            Err(e) => Err(e),
        },
        "media" => match req.parse_args::<crate::proto::MediaArgs>() {
            Ok(args) => crate::media::handlers::media(&args, &state).await,
            Err(e) => Err(e),
        },
        "media-open" => match req.parse_args::<crate::proto::MediaOpenHostArgs>() {
            Ok(args) => crate::media::handlers::open_host(&args, &state).await,
            Err(e) => Err(e),
        },
        "__link_watch" => match req.parse_args::<crate::proto::LinkWatchArgs>() {
            Ok(args) => link_watch(&args, &state).await,
            Err(e) => Err(e),
        },
        // The host's windows for one mirror session, for `switch windows
        // --print`: what the mirror bar draws, in words.
        "__mirror_windows" => match req.parse_args::<crate::proto::MirrorWindowsArgs>() {
            Ok(args) => {
                let grouped = crate::link::mirror::grouped_name(
                    &args.remote,
                    &crate::link::mirror::machine(),
                );
                let wins = state.lock().await.links.windows_for(&args.host, &grouped);
                match wins {
                    Some(w) => serde_json::to_string(&w).map_err(|e| anyhow::anyhow!("{e}")),
                    None => Err(anyhow::anyhow!(
                        "{}'s windows haven't been heard here",
                        args.host
                    )),
                }
            }
            Err(e) => Err(e),
        },
        // What a bridge answers `segments` with, for one session.
        "__link_segments" => match req.parse_args::<crate::proto::LinkSegmentsArgs>() {
            Ok(args) => link_segments(&args.session, &state).await,
            Err(e) => Err(e),
        },
        // What a Tab in a shell completes from: sessions, panes, hosts,
        // streams and project directories, all from what is held here.
        "__complete" => serde_json::to_string(&crate::completion::facts(&state).await)
            .map_err(|e| anyhow::anyhow!("{e}")),
        other => Err(anyhow::anyhow!("unknown command: {}", other)),
    };

    match result {
        // The glyph preset is applied here, once, to whatever a segment drew.
        // Rendering keeps using the constants in `tmux::icons` throughout; see
        // `GlyphMap` for why the substitution lives at the edge rather than
        // being threaded through every call site.
        Ok(output) => {
            let (glyphs, colour) = {
                let st = state.lock().await;
                (st.glyphs.clone(), st.config.bar.colour_on())
            };
            let output = glyphs.apply(&output);
            // Colour comes off last, after the glyphs, and only when asked:
            // `[bar] colour = false`, or NO_COLOR in the daemon's environment.
            if colour {
                Response::ok(output.into_owned())
            } else {
                Response::ok(crate::tmux::format::without_colour(&output).into_owned())
            }
        }
        Err(e) => Response::err(e),
    }
}

/// How long a host's directories are answered from memory before a picker's
/// ask fetches them again.
const DIRS_FRESH: Duration = Duration::from_secs(30);

/// `__host_dirs`: a host's directories as a JSON list, or why there are none.
async fn host_dirs(host: &str, state: &Arc<Mutex<ServerState>>) -> anyhow::Result<String> {
    let since = std::time::Instant::now();
    let (asked, attempts, wait) = {
        let mut st = state.lock().await;
        let asked = st
            .links
            .ask_dirs(host, DIRS_FRESH)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let wait = st
            .links
            .hosts
            .iter()
            .find(|h| h.host.name == host)
            .map_or(10, |h| h.host.connect_secs.max(1));
        (asked, st.links.attempts(host), wait)
    };
    if let Some(dirs) = asked {
        return serde_json::to_string(&dirs).map_err(|e| anyhow::anyhow!("{e}"));
    }
    // A connect and one answer: twice the connect time is the most either
    // can take before the link calls itself down.
    let deadline = since + Duration::from_secs(wait * 2);
    loop {
        if let Some(answer) = state.lock().await.links.dirs_answer(host, since, attempts) {
            return answer
                .map_err(|e| anyhow::anyhow!("{e}"))
                .and_then(|d| serde_json::to_string(&d).map_err(|e| anyhow::anyhow!("{e}")));
        }
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("{host} gave no directories in {}s", wait * 2);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Turn the wire's `gst` arguments into the options the segment renders from.
///
/// The only work left here is the TTL, which travels as seconds and is used as
/// a `Duration`. Everything else is carried by the struct itself, so a field
/// added to one end is a compile error at the other rather than a key that
/// quietly reads back as `None`.
fn gst_options(args: &GstArgs) -> GstOptions {
    GstOptions {
        path: args.path.clone(),
        pane_pid: args.pane_pid,
        force: args.force,
        style: args.style,
        no_cap: args.no_cap,
        branch_max_len: args.branch_max_len,
        branch_icon: args.branch_icon,
        ttl: duration_from_secs(args.ttl_secs),
        // Filled by the caller from the daemon's config, which this function
        // has no access to and does not want: it stays a pure mapping from the
        // wire to the options.
        parts: crate::config::GitPart::all(),
        bar_bg: crate::tmux::format::BG_BAR.to_string(),
    }
}

/// Seconds to a `Duration`, refusing to turn a negative or non-finite number
/// into a panic. `Duration::from_secs_f64` panics on both.
fn duration_from_secs(secs: f64) -> Duration {
    if secs.is_finite() && secs >= 0.0 {
        Duration::from_secs_f64(secs)
    } else {
        DEFAULT_GST_TTL
    }
}

/// Which segments a `status-right` render computes.
///
/// Exactly the ones `[status.right]` lists, which with no list in the config
/// is the default side of git, net and battery, as `config dump` prints it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Computed {
    pub git: bool,
    pub net: bool,
    pub battery: bool,
    pub agents: bool,
    pub health: bool,
    pub chunk: bool,
}

/// [`Computed`] for a configured side.
pub(crate) fn computed(right: &crate::config::StatusRight) -> Computed {
    use crate::config::SegmentName;
    Computed {
        git: right.draws(SegmentName::Git),
        net: right.draws(SegmentName::Net),
        battery: right.draws(SegmentName::Battery),
        agents: right.draws(SegmentName::Agents),
        health: right.draws(SegmentName::Health),
        chunk: right.draws(SegmentName::Chunk),
    }
}

/// `fut`'s output when `wanted`, and `None` without ever polling it.
async fn when<T>(wanted: bool, fut: impl std::future::Future<Output = T>) -> Option<T> {
    if wanted { Some(fut.await) } else { None }
}

/// The whole right-hand status side in one response: the configured
/// segments, computed concurrently, and only those.
///
/// The TTL is applied per segment, inside the individual renders — never to
/// this assembled string.  Caching the assembly would freeze `net`, which is a
/// rate: the bar would repeat one window's average until the entry expired.
pub(crate) async fn render_right(
    args: &StatusRightArgs,
    state: &Arc<Mutex<ServerState>>,
) -> anyhow::Result<String> {
    let (parts, gst) = tokio::join!(right_parts(state), git_part(args, state));
    Ok(parts.with_git(&gst))
}

/// Everything on the right side but the git segment: what does not depend on
/// the directory, so push renders it once a tick however many directories it
/// renders git for. One `net` sample per call, which is what keeps the rate's
/// window a whole tick.
pub(crate) struct RightParts {
    right: crate::config::StatusRight,
    net: String,
    battery: String,
    agents: String,
    health: String,
    chunk: String,
}

impl RightParts {
    /// The side, with `gst` in the git segment's place.
    pub(crate) fn with_git(&self, gst: &str) -> String {
        assemble_right_with(
            &self.right,
            gst,
            &self.net,
            &self.battery,
            &self.agents,
            &self.health,
            &self.chunk,
        )
    }
}

/// The git segment for `args.path`, or empty when the side does not draw it
/// or it failed, which the health mark then says.
pub(crate) async fn git_part(args: &StatusRightArgs, state: &Arc<Mutex<ServerState>>) -> String {
    // One lock, read into locals, released before the struct is built. Two
    // `state.lock().await` calls inside one expression deadlock: the first
    // guard is a temporary that lives until the end of the statement, so the
    // second waits on a mutex this same task is still holding.
    let (parts, bar_bg, branch_max_len, wanted) = {
        let s = state.lock().await;
        (
            s.config.git.parts.clone(),
            s.config.bar.background.clone(),
            s.config.git.branch_max_len,
            computed(&s.config.status.right).git,
        )
    };
    let opts = GstOptions {
        path: args.path.clone(),
        force: args.force,
        style: args.style,
        // The flag, or `[git] branch_max_len` without it, as in `gst`.
        branch_max_len: args.branch_max_len.or(Some(branch_max_len)),
        branch_icon: args.branch_icon,
        ttl: duration_from_secs(args.ttl_secs),
        // The git segment opens the right-hand side, so it never draws an end
        // cap — this is what `--no-cap` did in the old three-call conf.
        no_cap: true,
        // Deliberately not plumbed from the request: see `GstOptions::pane_pid`.
        pane_pid: None,
        parts,
        bar_bg,
    };
    let gst = when(wanted, segments::git::render(&opts, state)).await;
    let mut failed = Vec::new();
    let gst = segment_or_empty("gst", gst, &mut failed);
    note_failures(state, failed).await;
    gst
}

/// What failed on a pass, on the health mark.
async fn note_failures(state: &Arc<Mutex<ServerState>>, failed: Vec<(String, String)>) {
    if !failed.is_empty() {
        let mut st = state.lock().await;
        for (source, what) in failed {
            st.note_failure(&source, what);
        }
    }
}

/// The segments beside git, computed concurrently, and only the configured
/// ones.
pub(crate) async fn right_parts(state: &Arc<Mutex<ServerState>>) -> RightParts {
    let right = state.lock().await.config.status.right.clone();
    let wanted = computed(&right);
    // Every segment on the side runs concurrently, and one that is not on it
    // does not run at all: `when` never polls the future it is handed, so no
    // counter read or battery query happens for a segment nobody drew, and
    // none of them can fail onto the health mark. `net`'s expensive half is
    // the counter read, which touches no shared state; its arithmetic needs
    // `&mut ServerState` and is applied afterwards, so nothing here holds a
    // lock across an await.
    let (battery, net_sample, agents, health) = tokio::join!(
        when(wanted.battery, battery(state)),
        when(wanted.net, segments::network::sample()),
        when(wanted.agents, agents(state)),
        when(wanted.health, health(state)),
    );
    let agents = agents.unwrap_or_default();
    let health = health.unwrap_or_default();
    // What failed on this pass, remembered once the locks below are done
    // with, so the health mark can say so.
    let mut failed: Vec<(String, String)> = Vec::new();

    let net = match net_sample {
        None => String::new(),
        Some(Ok((rx, tx))) => {
            let mut st = state.lock().await;
            let network = st.config.network.clone();
            let bar = st.config.bar.clone();
            let ServerState {
                net_previous,
                net_last_render,
                ..
            } = &mut *st;
            segments::network::advance(
                net_previous,
                net_last_render,
                rx,
                tx,
                std::time::Instant::now(),
                &network,
                &bar,
            )
        }
        Some(Err(e)) => {
            eprintln!("tmux-companion: net segment failed: {e}");
            failed.push(("net segment".to_string(), format!("net segment: {e}")));
            String::new()
        }
    };

    // A failing segment must not blank the whole side, but it must not vanish
    // silently either — a permanently empty git segment is otherwise
    // indistinguishable from a directory that is not a repository.
    let battery = segment_or_empty("battery", battery, &mut failed);
    note_failures(state, failed).await;
    let chunk = if wanted.chunk {
        chunk_segment(state).await
    } else {
        String::new()
    };
    RightParts {
        right,
        net,
        battery,
        agents,
        health,
        chunk,
    }
}

/// The health mark, behind its five-second cache.
///
/// Same shape as `agents`: read under one lock, the two stats outside it,
/// stored under another. Nothing is checked when no configured segment is
/// `health`; `__health` asks the same question for `doctor` regardless.
/// The chunk clock's segment, from the sitting the daemon keeps. No I/O: the
/// loop did the looking, so this is one lock and a format.
async fn chunk_segment(state: &Arc<Mutex<ServerState>>) -> String {
    let st = state.lock().await;
    let settings = crate::chunk::Settings::from_config(&st.config.chunk);
    if !settings.enabled {
        return String::new();
    }
    crate::chunk::segment(
        &st.chunk,
        &settings,
        st.chunk_process_age,
        &st.config.bar.background,
    )
}

async fn health(state: &Arc<Mutex<ServerState>>) -> String {
    let (wanted, cached) = {
        let s = state.lock().await;
        (s.health_wanted(), s.health_cached())
    };
    if !wanted {
        return String::new();
    }
    let sample = match cached {
        Some(sample) => sample,
        None => {
            let fresh = health_check(state).await;
            state.lock().await.health_store(fresh.clone());
            fresh
        }
    };
    segments::health::format_health(&sample)
}

/// The health reasons, from the health segment's cache when it is fresh and
/// asked now otherwise: what the mirror bar says as `here: <reason>`.
pub(crate) async fn health_reasons(state: &Arc<Mutex<ServerState>>) -> Vec<String> {
    let cached = state.lock().await.health_cached();
    match cached {
        Some(sample) => sample.reasons,
        None => {
            let fresh = health_check(state).await;
            state.lock().await.health_store(fresh.clone());
            fresh.reasons
        }
    }
}

/// The three questions, answered now.
pub(crate) async fn health_check(
    state: &Arc<Mutex<ServerState>>,
) -> segments::health::HealthSample {
    let (started, read_at, failures, quiet, offline, bar_note, unclean, notes) = {
        let s = state.lock().await;
        let now = crate::panes::now_secs();
        let quiet = s.is_quiet().then(|| s.quiet_status(now));
        let offline = s
            .offline_since
            .map(|since| crate::online::reason(since, now, &s.config.online.probe));
        (
            s.started_at,
            s.config_read_at,
            s.recent_failures(),
            quiet,
            offline,
            s.bar_note.clone(),
            s.recent_unclean(),
            crate::healthnote::reasons(&s.health_notes, now),
        )
    };
    let config_changed = match crate::config::load() {
        Ok((_, crate::config::Source::File(path))) => segments::health::newer_than(&path, read_at),
        _ => false,
    };
    let binary_newer = std::env::current_exe()
        .map(|exe| segments::health::newer_than(&exe, started))
        .unwrap_or(false);
    let mut reasons = segments::health::reasons(&failures, config_changed, binary_newer);
    // Ahead of a failed timer, which with the network gone is usually the
    // fetch, and so the effect of this rather than a second thing wrong.
    if let Some(o) = offline {
        reasons.insert(0, o);
    }
    if let Some(q) = quiet {
        reasons.insert(0, q);
    }
    if let Some(b) = bar_note {
        reasons.push(b);
    }
    reasons.extend(unclean);
    // Last: a note is somebody else's word, after everything the daemon
    // found itself.
    reasons.extend(notes);
    segments::health::HealthSample { reasons }
}

/// The agent count, behind its `[agents] interval_secs` cache.
///
/// Read under one lock, refreshed outside it, stored under another: the read
/// is a `tmux list-panes`, and holding the mutex across it would stall every
/// other segment behind a process spawn. Nothing is read at all when no
/// configured segment is `agents`.
async fn agents(state: &Arc<Mutex<ServerState>>) -> String {
    let (wanted, cached, programs, reports, waiting_secs, bar_bg, style, show) = {
        let s = state.lock().await;
        (
            // Quiet hours take the count off the bar; the health mark says
            // `quiet` in its place, so the silence reads as chosen.
            s.agents_wanted() && !s.is_quiet(),
            s.agents_cached(),
            s.config.agents.programs.clone(),
            s.reports.clone(),
            s.config.agents.waiting_secs,
            s.config.bar.background.clone(),
            s.config.agents.style,
            s.config.agents.show,
        )
    };
    if !wanted {
        return String::new();
    }
    let sample = match cached {
        Some(sample) => sample,
        None => {
            // The shared list, when a loop read it within the interval this
            // count is cached for; the bar no longer races the inbox loop
            // into a listing of its own.
            let trust = state.lock().await.agents_trust();
            let panes = crate::panes::shared(state, trust).await;
            let fresh = segments::agents::sample(&panes, &programs, &reports, waiting_secs);
            state.lock().await.agents_store(fresh);
            fresh
        }
    };
    segments::agents::format_agents(sample, &bar_bg, style, show)
}

/// A segment's text, or nothing, with a failure noted for the health mark.
///
/// `None` is a segment that is not on the side and so was never computed:
/// nothing to draw and nothing to report.
fn segment_or_empty(
    name: &str,
    result: Option<anyhow::Result<String>>,
    failed: &mut Vec<(String, String)>,
) -> String {
    match result {
        None => String::new(),
        Some(Ok(s)) => s,
        Some(Err(e)) => {
            eprintln!("tmux-companion: {name} segment failed: {e}");
            failed.push((format!("{name} segment"), format!("{name} segment: {e}")));
            String::new()
        }
    }
}

/// Battery, behind its 30-second cache.  Shared by the `battery` command and
/// the combined side so the two cannot drift apart.
async fn battery(state: &Arc<Mutex<ServerState>>) -> anyhow::Result<String> {
    if let Some(cached) = state.lock().await.battery_cached() {
        return Ok(cached);
    }
    let rendered = segments::battery::render().await?;
    // Charging is cached too, for less time; see BATTERY_CHARGING_TTL.
    state.lock().await.battery_store(rendered.clone());
    Ok(rendered)
}

/// Bandwidth.  Never cached: it is a rate, and the user wants it live.  At
/// 1.05 ms per call there is nothing worth caching anyway.
async fn net(state: &Arc<Mutex<ServerState>>) -> anyhow::Result<String> {
    let (rx, tx) = segments::network::sample().await?;
    let mut st = state.lock().await;
    let network = st.config.network.clone();
    let bar = st.config.bar.clone();
    let ServerState {
        net_previous,
        net_last_render,
        ..
    } = &mut *st;
    Ok(segments::network::advance(
        net_previous,
        net_last_render,
        rx,
        tx,
        std::time::Instant::now(),
        &network,
        &bar,
    ))
}

/// `utime_us stime_us cutime_us cstime_us request_count` — the server's own
/// `getrusage(2)` counters in microseconds, self and reaped children.
///
/// This exists because nothing outside the process can measure per-call server
/// CPU at the resolution the question needs: `top` quantises to 10 ms and `ps`
/// to a whole second, while a status bar segment costs single-digit
/// milliseconds.  See docs/BENCHMARKS.md.
fn rusage_line() -> anyhow::Result<String> {
    use nix::sys::resource::{UsageWho, getrusage};

    // `tv_usec` is `i32` on macOS and `i64` on Linux, so the conversion is
    // required on one and redundant on the other. Written either way it builds
    // on both and fails clippy on one, which is how this passed here and broke
    // CI: `-D warnings` turns the redundant half into an error on Linux.
    #[allow(clippy::useless_conversion)]
    fn micros(t: nix::sys::time::TimeVal) -> i64 {
        t.tv_sec() * 1_000_000 + i64::from(t.tv_usec())
    }

    let me = getrusage(UsageWho::RUSAGE_SELF)?;
    let kids = getrusage(UsageWho::RUSAGE_CHILDREN)?;
    Ok(format!(
        "{} {} {} {} {}",
        micros(me.user_time()),
        micros(me.system_time()),
        micros(kids.user_time()),
        micros(kids.system_time()),
        REQ_COUNT.load(std::sync::atomic::Ordering::Relaxed),
    ))
}

/// Key bindings as tab-separated rows, rebuilt when the tmux config changed.
async fn keys(
    args: &crate::proto::KeysArgs,
    state: &Arc<Mutex<ServerState>>,
) -> anyhow::Result<String> {
    let conf = crate::keys::tmux_conf_path();
    let mtime = crate::keys::config_mtime(&conf);

    let cached = if args.refresh {
        None
    } else {
        state.lock().await.keys_cached(mtime)
    };

    let rows = match cached {
        Some(rows) => rows,
        None => {
            // Collected outside the lock: five `tmux list-keys` calls is the
            // slow path, and holding the mutex across it would stall every
            // status-bar refresh behind it.
            let fresh = crate::keys::collect().await?;
            state.lock().await.keys_store(fresh.clone(), mtime);
            fresh
        }
    };

    let filtered = crate::keys::filter(&rows, &args.query);
    let mut out = String::new();
    for row in filtered {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            row.table, row.key, row.shown, row.note, row.command
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::icons::ARROW_RIGHT;

    // ── assemble_right: exact bytes ──────────────────────────────────────────
    //
    // These pin the replacement for three tmux.conf lines:
    //   set -g  status-right "#(tmux-companion gst --no-cap … )"
    //   set -ga status-right "#(tmux-companion net)"
    //   set -ga status-right "#[reverse,fg=color237]<ARROW_RIGHT>#[bg=color237,none]#(… battery) "

    /// The conf literal, written from the icons constant so a glyph change
    /// propagates here rather than being pinned to a stale codepoint.
    fn sep() -> String {
        format!("#[reverse,fg=color237]{ARROW_RIGHT}#[bg=color237,none]")
    }

    #[test]
    fn assembles_the_three_segments_and_literals_exactly() {
        assert_eq!(
            assemble_right("GST", "NET", "BAT"),
            format!("GSTNET{}BAT ", sep())
        );
    }

    #[test]
    fn separator_literal_is_byte_for_byte_the_conf_literal() {
        // The wedge between the two format directives is the whole point of
        // this separator, and its absence is invisible in every other test:
        // one character out of 252, no colour change, no layout shift that
        // reads as broken. The first implementation dropped it and shipped a
        // green suite. Assert the glyph explicitly.
        let sep = right_separator();
        assert!(
            sep.contains(ARROW_RIGHT),
            "powerline wedge missing: {sep:?}"
        );
        assert_eq!(
            sep,
            format!("#[reverse,fg=color237]{ARROW_RIGHT}#[bg=color237,none]")
        );
    }

    #[test]
    fn assembly_ends_with_exactly_one_trailing_space() {
        let out = assemble_right("a", "b", "c");
        assert!(out.ends_with("c "), "battery then one space: {out:?}");
        assert!(!out.ends_with("  "), "not two spaces: {out:?}");
    }

    #[test]
    fn segment_order_is_gst_then_net_then_battery() {
        let out = assemble_right("<G>", "<N>", "<B>");
        let g = out.find("<G>").expect("gst present");
        let n = out.find("<N>").expect("net present");
        let b = out.find("<B>").expect("battery present");
        assert!(g < n && n < b, "wrong order: {out:?}");
    }

    #[test]
    fn a_segment_that_rendered_nothing_takes_its_separator_with_it() {
        // A container and a desktop both have no battery, and the wedge in
        // front of it was drawn anyway: a powerline separator pointing at
        // nothing, with a grey block behind it, at the right-hand edge of
        // every redraw.
        let out = assemble_right("<G>", "<N>", "");
        assert!(
            !out.contains(ARROW_RIGHT),
            "wedge drawn in front of an absent battery: {out:?}"
        );
        assert_eq!(out, "<G><N> ");

        // Present, and it is drawn exactly as before.
        let out = assemble_right("<G>", "<N>", "<B>");
        assert_eq!(out, format!("<G><N>{}<B> ", sep()));
    }

    #[test]
    fn an_empty_bar_is_a_space_rather_than_a_row_of_separators() {
        assert_eq!(assemble_right("", "", ""), " ");
    }

    #[test]
    fn separator_sits_between_net_and_battery_only() {
        let out = assemble_right("<G>", "<N>", "<B>");
        let separator = sep();
        let sep = out.find(&separator).expect("separator present");
        assert!(out.find("<N>").unwrap() < sep, "separator follows net");
        assert!(sep < out.find("<B>").unwrap(), "separator precedes battery");
        assert_eq!(out.matches(&separator).count(), 1, "separator appears once");
    }

    #[test]
    fn a_segment_that_rendered_keeps_its_separator_whatever_is_missing() {
        // A non-repo pane on a quiet network: gst and net are both empty, and
        // the battery is there and still separated and spaced correctly. The
        // separator belongs to the segment after it, not to the one before.
        assert_eq!(assemble_right("", "", "BAT"), format!("{}BAT ", sep()));
    }

    #[test]
    fn the_configured_default_separator_is_the_conf_literal() {
        // `right_separator` is the independent definition and the config
        // default is a template; this is what stops them drifting.
        let right = crate::config::StatusRight::default();
        let battery = right
            .segments
            .iter()
            .find(|s| s.name == crate::config::SegmentName::Battery)
            .expect("battery is on the default side");
        assert_eq!(
            crate::config::expand_glyphs(&battery.separator_before),
            right_separator()
        );
    }

    // ── configured sides ─────────────────────────────────────────────────────

    #[test]
    fn the_default_side_is_the_hardcoded_one() {
        // `assemble_right` is now `assemble_right_with` against the defaults,
        // so this is the test that keeps those two from drifting apart.
        let right = crate::config::StatusRight::default();
        assert_eq!(
            assemble_right_with(&right, "G", "N", "B", "", "", ""),
            assemble_right("G", "N", "B")
        );
    }

    #[test]
    fn a_segment_can_be_left_off_the_side_entirely() {
        use crate::config::{RightSegment, SegmentName, StatusRight};
        let right = StatusRight {
            segments: vec![RightSegment {
                name: SegmentName::Git,
                separator_before: String::new(),
                on_click: String::new(),
            }],
            trailing_space: true,
        };
        assert_eq!(assemble_right_with(&right, "G", "N", "B", "", "", ""), "G ");
    }

    #[test]
    fn segments_can_be_reordered() {
        use crate::config::{RightSegment, SegmentName, StatusRight};
        let right = StatusRight {
            segments: vec![
                RightSegment {
                    name: SegmentName::Battery,
                    separator_before: String::new(),
                    on_click: String::new(),
                },
                RightSegment {
                    name: SegmentName::Git,
                    separator_before: String::new(),
                    on_click: String::new(),
                },
            ],
            trailing_space: false,
        };
        assert_eq!(assemble_right_with(&right, "G", "N", "B", "", "", ""), "BG");
    }

    #[test]
    fn an_empty_separator_means_nothing_between_two_segments() {
        use crate::config::{RightSegment, SegmentName, StatusRight};
        let right = StatusRight {
            segments: vec![
                RightSegment {
                    name: SegmentName::Net,
                    separator_before: String::new(),
                    on_click: String::new(),
                },
                RightSegment {
                    name: SegmentName::Battery,
                    separator_before: String::new(),
                    on_click: String::new(),
                },
            ],
            trailing_space: false,
        };
        assert_eq!(assemble_right_with(&right, "G", "N", "B", "", "", ""), "NB");
    }

    #[test]
    fn a_separator_expands_glyph_placeholders() {
        use crate::config::{RightSegment, SegmentName, StatusRight};
        let right = StatusRight {
            segments: vec![RightSegment {
                name: SegmentName::Battery,
                separator_before: "<{ARROW_RIGHT}>".to_string(),
                on_click: String::new(),
            }],
            trailing_space: false,
        };
        assert_eq!(
            assemble_right_with(&right, "G", "N", "B", "", "", ""),
            format!("<{}>B", crate::tmux::icons::ARROW_RIGHT)
        );
    }

    #[test]
    fn the_trailing_space_can_be_turned_off() {
        let right = crate::config::StatusRight {
            trailing_space: false,
            ..Default::default()
        };
        let with = assemble_right("G", "N", "B");
        let without = assemble_right_with(&right, "G", "N", "B", "", "", "");
        assert_eq!(with, format!("{without} "));
    }

    #[test]
    fn assembly_equals_the_old_three_call_concatenation() {
        // The exact string tmux used to build from three #() substitutions plus
        // the conf literals, written out independently of the implementation.
        let gst = "#[fg=color251,bg=color233] main";
        let net = "#[fg=#5cae36]<40KiB/s";
        let bat = "#[fg=color250,bg=color237] 87%";
        let old = format!("{gst}{net}#[reverse,fg=color237]{ARROW_RIGHT}#[bg=color237,none]{bat} ");
        assert_eq!(assemble_right(gst, net, bat), old);
    }

    #[test]
    fn assembly_preserves_high_codepoint_glyphs() {
        let icon = "\u{f0f0f}";
        let out = assemble_right(icon, "", "");
        assert!(out.starts_with(icon));
        assert_eq!(out.as_bytes()[..icon.len()], *icon.as_bytes());
    }

    // ── gst_options ──────────────────────────────────────────────────────────

    /// The tests drive `gst_options` through the deserializer rather than
    /// building the struct by hand, so they cover the wire shape too.
    fn args(json: serde_json::Value) -> GstArgs {
        Request::raw("gst", json)
            .parse_args()
            .expect("valid gst args")
    }

    #[test]
    fn gst_options_default_ttl_is_five_seconds() {
        let o = gst_options(&args(serde_json::json!({})));
        assert_eq!(o.ttl, DEFAULT_GST_TTL);
        assert_eq!(o.ttl, Duration::from_secs(5));
    }

    #[test]
    fn gst_options_ttl_flag_overrides_the_default() {
        let o = gst_options(&args(serde_json::json!({"ttl_secs": 0.5})));
        assert_eq!(o.ttl, Duration::from_millis(500));
    }

    #[test]
    fn gst_options_zero_ttl_is_preserved_not_defaulted() {
        let o = gst_options(&args(serde_json::json!({"ttl_secs": 0})));
        assert_eq!(o.ttl, Duration::ZERO);
    }

    #[test]
    fn gst_options_reads_every_flag() {
        let o = gst_options(&args(serde_json::json!({
            "path": "/tmp/x",
            "pane_pid": 4242,
            "force": true,
            "no_cap": true,
            "branch_max_len": 40,
            "branch_icon": true,
        })));
        assert_eq!(o.path, Some(std::path::PathBuf::from("/tmp/x")));
        assert_eq!(o.pane_pid, Some(4242));
        assert!(o.force);
        assert!(o.no_cap);
        assert_eq!(o.branch_max_len, Some(40));
        assert!(o.branch_icon);
    }

    #[test]
    fn a_misspelled_gst_key_is_an_error_rather_than_a_default() {
        // The reason the typed structs exist. `branch_maxlen` used to read
        // back as `None` and quietly render an untruncated branch.
        let r = Request::raw("gst", serde_json::json!({"branch_maxlen": 40}));
        let e = r.parse_args::<GstArgs>().unwrap_err().to_string();
        assert!(e.contains("invalid gst args"), "{e}");
        assert!(e.contains("branch_maxlen"), "{e}");
    }

    #[test]
    fn a_negative_ttl_falls_back_instead_of_panicking() {
        // `Duration::from_secs_f64` panics on a negative or non-finite value,
        // and the TTL arrives from a client this server does not control.
        assert_eq!(duration_from_secs(-1.0), DEFAULT_GST_TTL);
        assert_eq!(duration_from_secs(f64::NAN), DEFAULT_GST_TTL);
        assert_eq!(duration_from_secs(f64::INFINITY), DEFAULT_GST_TTL);
    }

    #[test]
    fn status_right_cannot_carry_a_pane_pid_at_all() {
        // The whole point of item 2: the combined side must never resolve a
        // pane pid, because that means scanning every process on the machine.
        // It used to be dropped in `render_right`; now the argument struct has
        // no such field, so a client sending one gets an error.
        let r = Request::raw(
            "status-right",
            serde_json::json!({"path": "/tmp/x", "pane_pid": 4242}),
        );
        let e = r.parse_args::<StatusRightArgs>().unwrap_err().to_string();
        assert!(e.contains("pane_pid"), "{e}");
    }

    #[test]
    fn standalone_gst_still_honours_a_pane_pid() {
        // The manual `gst <path> <pid>` form keeps working.
        let o = gst_options(&args(serde_json::json!({"path": "/x", "pane_pid": 7})));
        assert_eq!(o.pane_pid, Some(7));
    }

    // ── dispatch ─────────────────────────────────────────────────────────────

    fn state() -> Arc<Mutex<ServerState>> {
        Arc::new(Mutex::new(ServerState::new()))
    }

    #[tokio::test]
    async fn unknown_command_is_an_error() {
        let r = dispatch(Request::raw("nope", serde_json::Value::Null), state()).await;
        assert!(r.error.is_some());
    }

    #[tokio::test]
    async fn noop_succeeds_with_empty_output() {
        let r = dispatch(Request::raw("noop", serde_json::Value::Null), state()).await;
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.output, "");
    }

    #[tokio::test]
    async fn setup_hears_that_an_agent_reported_and_a_clear_does_not_count() {
        let st = state();
        let facts = |r: crate::proto::Response| -> crate::proto::SetupFacts {
            assert!(r.error.is_none(), "{:?}", r.error);
            serde_json::from_str(&r.output).expect("json")
        };
        let ask = || Request::raw("__setup", serde_json::Value::Null);
        assert!(!facts(dispatch(ask(), st.clone()).await).agent_reported);

        let clear = crate::proto::AgentArgs {
            pane: "%1".into(),
            state: None,
        };
        dispatch(Request::build("__agent", &clear), st.clone()).await;
        assert!(!facts(dispatch(ask(), st.clone()).await).agent_reported);

        let busy = crate::proto::AgentArgs {
            pane: "%1".into(),
            state: Some(crate::panes::Report::Busy),
        };
        dispatch(Request::build("__agent", &busy), st.clone()).await;
        // And it stays said after the pane's report is forgotten.
        dispatch(Request::build("__agent", &clear), st.clone()).await;
        assert!(facts(dispatch(ask(), st.clone()).await).agent_reported);
    }

    #[tokio::test]
    async fn rusage_probe_reports_five_counters() {
        let r = dispatch(Request::raw("__rusage", serde_json::Value::Null), state()).await;
        assert!(r.error.is_none(), "{:?}", r.error);
        let fields: Vec<&str> = r.output.split_whitespace().collect();
        assert_eq!(fields.len(), 5, "got {:?}", r.output);
        for f in &fields {
            assert!(f.parse::<i64>().is_ok(), "non-numeric field {f:?}");
        }
    }

    #[tokio::test]
    async fn gst_on_a_non_repo_path_renders_empty() {
        let dir = tempfile::tempdir().unwrap();
        let r = dispatch(
            Request::raw(
                "gst",
                serde_json::json!({"path": dir.path().to_string_lossy()}),
            ),
            state(),
        )
        .await;
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.output, "");
    }

    #[tokio::test]
    async fn gst_on_a_deleted_path_renders_empty() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let r = dispatch(
            Request::raw("gst", serde_json::json!({"path": gone.to_string_lossy()})),
            state(),
        )
        .await;
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.output, "");
    }

    /// Every segment that rendered is introduced by its separator, and a side
    /// that rendered nothing carries no separator at all.
    ///
    /// Not "the separator is always there", which is what this used to say and
    /// what broke CI. On a path that is not a repository git renders nothing,
    /// and on a machine with no battery -- a CI runner, a desktop, a container
    /// -- so does battery, so the honest answer can be the trailing space and
    /// nothing else. `assemble_right_with` drops the separator with its
    /// segment on purpose; the old assertion contradicted the behaviour it was
    /// supposed to be guarding and only passed on a laptop.
    fn assert_separates_what_it_rendered(output: &str) {
        if output.trim().is_empty() {
            assert!(
                !output.contains(&right_separator()),
                "a separator with nothing after it: {output:?}"
            );
        } else {
            assert!(
                output.contains(&right_separator()),
                "something rendered without its separator: {output:?}"
            );
        }
    }

    #[tokio::test]
    async fn status_right_on_a_non_repo_path_still_emits_the_literals() {
        // gst is empty, so the response is the separator, whatever battery
        // produced, and the trailing space — never a bare empty string.
        let dir = tempfile::tempdir().unwrap();
        let r = dispatch(
            Request::raw(
                "status-right",
                serde_json::json!({"path": dir.path().to_string_lossy()}),
            ),
            state(),
        )
        .await;
        assert!(r.error.is_none(), "{:?}", r.error);
        assert!(
            r.output.ends_with(' '),
            "missing trailing space: {:?}",
            r.output
        );
        assert_separates_what_it_rendered(&r.output);
    }

    #[tokio::test]
    async fn repeated_status_right_calls_are_consistent() {
        // Second call is served from the git and battery caches; the shape of
        // the output must not change between a cold and a warm call.
        let dir = tempfile::tempdir().unwrap();
        let st = state();
        let make = || {
            Request::raw(
                "status-right",
                serde_json::json!({"path": dir.path().to_string_lossy()}),
            )
        };
        let a = dispatch(make(), Arc::clone(&st)).await;
        let b = dispatch(make(), Arc::clone(&st)).await;
        assert!(a.error.is_none() && b.error.is_none());
        assert_separates_what_it_rendered(&a.output);
        assert_separates_what_it_rendered(&b.output);
        assert_eq!(
            a.output.is_empty(),
            b.output.is_empty(),
            "a cold call and a warm one disagreed about whether anything rendered"
        );
    }

    fn side(names: &[crate::config::SegmentName]) -> crate::config::StatusRight {
        crate::config::StatusRight {
            segments: names
                .iter()
                .map(|&name| crate::config::RightSegment {
                    name,
                    separator_before: String::new(),
                    on_click: String::new(),
                })
                .collect(),
            trailing_space: true,
        }
    }

    #[test]
    fn the_default_side_computes_git_net_and_battery_and_nothing_else() {
        let c = computed(&crate::config::StatusRight::default());
        assert_eq!(
            c,
            Computed {
                git: true,
                net: true,
                battery: true,
                agents: false,
                health: false,
                chunk: false,
            }
        );
    }

    #[test]
    fn a_side_computes_only_what_it_lists() {
        use crate::config::SegmentName;
        let c = computed(&side(&[SegmentName::Git, SegmentName::Health]));
        assert_eq!(
            c,
            Computed {
                git: true,
                net: false,
                battery: false,
                agents: false,
                health: true,
                chunk: false,
            }
        );
        let none = computed(&side(&[]));
        assert!(
            !(none.git || none.net || none.battery || none.agents || none.health || none.chunk)
        );
    }

    #[tokio::test]
    async fn a_segment_left_off_the_side_is_never_polled() {
        let out = when(false, async {
            panic!("an unlisted segment ran");
            #[allow(unreachable_code)]
            1
        })
        .await;
        assert_eq!(out, None);
        assert_eq!(when(true, async { 1 }).await, Some(1));
    }

    #[test]
    fn a_segment_that_was_not_computed_reports_no_failure() {
        let mut failed = Vec::new();
        assert_eq!(segment_or_empty("battery", None, &mut failed), "");
        assert!(failed.is_empty(), "{failed:?}");
        segment_or_empty("battery", Some(Err(anyhow::anyhow!("no"))), &mut failed);
        assert_eq!(failed.len(), 1, "a listed segment's failure still counts");
    }

    /// A side without battery or net: neither is read, so neither is cached
    /// or sampled, and nothing reaches the health mark. Before, a battery
    /// that could not be read raised `battery segment` on a bar that never
    /// drew one.
    #[tokio::test]
    async fn status_right_leaves_unlisted_segments_alone_and_health_clean() {
        let mut config = crate::config::Config::default();
        config.status.right = side(&[crate::config::SegmentName::Git]);
        let state = Arc::new(Mutex::new(ServerState::with_config(config)));
        let dir = tempfile::tempdir().unwrap();
        let r = dispatch(
            Request::raw(
                "status-right",
                serde_json::json!({"path": dir.path().to_string_lossy()}),
            ),
            Arc::clone(&state),
        )
        .await;
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.output, " ", "only git is listed and it is not a repo");
        let st = state.lock().await;
        assert!(st.battery_cached().is_none(), "battery was computed");
        assert!(st.net_previous.is_none(), "net was sampled");
        assert!(
            st.recent_failures().is_empty(),
            "{:?}",
            st.recent_failures()
        );
    }
}
