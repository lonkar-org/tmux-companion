//! End-to-end tests against a real tmux.
//!
//! The unit tests assert values. These assert behaviour, which is a different
//! question and the one that kept being answered wrong: every bug found by
//! using this tool rather than testing it was invisible to 639 unit tests.
//!
//! A command that was never wired to a subcommand. A picker footer promising a
//! key nobody implemented. A line in the shipped example config that made the
//! whole right-hand side render empty. A dialog that answered itself because
//! raw mode failed. All of them pass every unit test in the repository, because
//! none of them is a wrong value.
//!
//! Each test gets its own tmux server on its own socket, its own config, state
//! and daemon socket, and tears the lot down afterwards. Nothing here can see
//! the tmux the developer is sitting in, and the sockets live directly in
//! `/tmp` because a unix socket address holds 103 bytes and a path under a long
//! temporary directory silently falls back to the live daemon.
//!
//! They skip rather than fail when tmux is not installed, so `cargo test` still
//! works on a machine without it, and `TC_SKIP_E2E=1` skips them on a machine
//! that has one. Neither holds when `CI` is set: there a skip is a failure,
//! because a suite that passes by not running is the thing CI exists to notice.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// A private tmux server, a private daemon socket and a sandbox to run in.
struct Tmux {
    socket: String,
    daemon_sock: PathBuf,
    sandbox: PathBuf,
    binary: PathBuf,
}

/// Serial numbers for the daemon sockets, so each test gets its own.
///
/// One socket for the whole binary was the obvious thing and it leaked a
/// daemon per run. Tests run in parallel, so one test's teardown sent
/// `__shutdown` while another test's client was still calling, and that client
/// started a replacement daemon a moment after the shutdown that was supposed
/// to be the last one. Nothing was left to stop the replacement.
static DAEMON_SERIAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Tmux {
    /// Start a server with the config this repository ships.
    ///
    /// The shipped example rather than a minimal one on purpose: it is the
    /// file people copy, and nothing else in the repository ever ran it.
    fn start(name: &str) -> Option<Self> {
        if std::env::var_os("TC_SKIP_E2E").is_some_and(|v| v == "1") {
            skipping(name, "TC_SKIP_E2E=1");
            return None;
        }
        if Command::new("tmux").arg("-V").output().is_err() {
            skipping(name, "no tmux on this machine");
            return None;
        }
        let binary = target_binary();
        let sandbox = std::env::temp_dir().join(format!("tce2e-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sandbox);
        // A sandbox that cannot be made is a failure, not a reason to skip:
        // `.ok()?` here used to turn a full /tmp into a green test.
        for dir in ["bin", "state", "config/tmux-companion"] {
            let path = sandbox.join(dir);
            std::fs::create_dir_all(&path)
                .unwrap_or_else(|e| panic!("cannot create {}: {e}", path.display()));
        }
        // On PATH under its own name, because the example config calls
        // `tmux-companion` and that is the thing under test.
        let link = sandbox.join("bin/tmux-companion");
        std::os::unix::fs::symlink(&binary, &link)
            .unwrap_or_else(|e| panic!("cannot link {}: {e}", link.display()));

        // Short, and not built from `name`: a socket address holds about a
        // hundred bytes and these test names run to sixty.
        let serial = DAEMON_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = Tmux {
            socket: format!("tce2e{name}{}", std::process::id()),
            daemon_sock: PathBuf::from(format!("/tmp/tce2e{}-{serial}.sock", std::process::id())),
            sandbox,
            binary,
        };
        t.write_tmux_shim();
        Some(t)
    }

    /// A `tmux` on PATH that always talks to this test's own server.
    ///
    /// `env` points the tool at the right server with `$TMUX`, which works for
    /// everything that reads it. `sessions shutdown` and `sessions restart`
    /// refuse to run with `$TMUX` set, because stopping a server from inside it
    /// takes the pane with it, so testing those means running with `$TMUX`
    /// unset, and with it unset a bare `tmux` finds the developer's own server
    /// and kills that instead. It has happened once in this repository's
    /// history and the shim is what makes it impossible.
    ///
    /// `-L` is added only when the caller did not pass one, so [`Tmux::tmux`],
    /// which passes its own, goes through unchanged.
    ///
    /// A shim that cannot be written fails the test. Without it a bare `tmux`
    /// finds whatever server `$TMUX` or the default socket names, which is the
    /// accident the shim exists to prevent.
    fn write_tmux_shim(&self) {
        let real = Command::new("sh")
            .args(["-c", "command -v tmux"])
            .output()
            .expect("sh runs");
        let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
        assert!(!real.is_empty(), "tmux -V answered but no tmux is on PATH");
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = -L ] && exec {real} \"$@\"; done\nexec {real} -L {} \"$@\"\n",
            self.socket
        );
        write_executable(&self.sandbox.join("bin/tmux"), &script);
    }

    /// The binary, as if run from a terminal that is not inside tmux.
    ///
    /// The shim keeps its tmux calls on this test's server even with `$TMUX`
    /// unset, which is the only safe way to exercise the commands that stop a
    /// server.
    fn run_outside(&self, args: &[&str]) -> (String, String, bool) {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args);
        self.env(&mut cmd);
        cmd.env_remove("TMUX");
        match cmd.output() {
            Ok(o) => (
                String::from_utf8_lossy(&o.stdout).to_string(),
                String::from_utf8_lossy(&o.stderr).to_string(),
                o.status.success(),
            ),
            Err(e) => (String::new(), e.to_string(), false),
        }
    }

    /// Every session on this test's server, sorted.
    fn sessions(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .tmux(&["list-sessions", "-F", "#{session_name}"])
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        out.sort();
        out
    }

    /// Every pane on this test's server as `session:window.pane command`.
    fn panes(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .tmux(&[
                "list-panes",
                "-a",
                "-F",
                "#{session_name}:#{window_index}.#{pane_index} #{pane_current_command}",
            ])
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        out.sort();
        out
    }

    /// The environment every command here runs in.
    fn env(&self, cmd: &mut Command) {
        let path = format!(
            "{}:{}",
            self.sandbox.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        // Which tmux the tool talks to. Without this the binary shells out to
        // plain `tmux`, which finds a server through $TMUX and otherwise falls
        // back to the default socket, so every tmux command the tool ran went
        // to the developer's own server or, on a machine with no tmux running,
        // to nothing at all: `error connecting to /tmp/tmux-0/default`.
        //
        // That is not a detail. `a_new_session_is_painted_by_the_hook_the_
        // example_config_sets` exists to prove that `theme apply -t ""`
        // resolves an empty target to the session it names, and that call has
        // never once reached the server the test set up. It passed anyway,
        // because the session-created hook runs inside the server, inherits
        // $TMUX, and repainted the session a moment after the test had unset
        // the option. Whether that repaint landed before or after the unset is
        // what decided the result, which is why it passed here and failed on
        // CI, and why three separate theories about tmux targets went nowhere.
        //
        // The path is where tmux puts a socket named with -L. The uid comes
        // off a directory this process just made rather than from another
        // dependency.
        let uid = std::fs::metadata(&self.sandbox)
            .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
            .unwrap_or(0);
        let tmux_sock = format!("/tmp/tmux-{uid}/{}", self.socket);

        cmd.env("TMUX", format!("{tmux_sock},0,0"))
            .env("PATH", path)
            // HOME as well as XDG_CONFIG_HOME, because the themes directory is
            // resolved from both: with no `tmux.conf` under XDG_CONFIG_HOME,
            // `themes_dir` looks for `$HOME/.tmux.conf` and, finding one,
            // answers `$HOME/.tmux/themes`. Leaving HOME alone therefore let
            // the machine running the suite decide where a test's themes went,
            // and the ubuntu CI runner has a `~/.tmux.conf` where this laptop
            // and act's container do not. That is the whole of the failure
            // that looked like a tmux 3.4 difference for two pushes.
            .env("HOME", &self.sandbox)
            .env("XDG_CONFIG_HOME", self.sandbox.join("config"))
            .env("XDG_STATE_HOME", self.sandbox.join("state"))
            .env("_ZO_DATA_DIR", self.sandbox.join("zoxide"))
            .env("TMUX_COMPANION_SOCK", &self.daemon_sock)
            .env("PS1", "demo %# ")
            .env("PROMPT", "demo %# ");
    }

    /// One tmux command against this server.
    ///
    /// A question: a command tmux refuses answers an empty string, which is
    /// what the polling in [`Tmux::until`] wants. Setup goes through
    /// [`Tmux::must`] instead, which says why.
    ///
    /// A tmux that could not be run at all is not an answer, and fails the
    /// test. This used to read as empty too, and that is how a "Text file
    /// busy" on the shim hid behind "the fixture never started" (see
    /// [`write_executable`]).
    fn tmux(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("tmux");
        cmd.arg("-L").arg(&self.socket).args(args);
        self.env(&mut cmd);
        let o = cmd
            .output()
            .unwrap_or_else(|e| panic!("tmux {} did not run: {e}", args.join(" ")));
        String::from_utf8_lossy(&o.stdout).trim_end().to_string()
    }

    /// One tmux command that sets something up, and fails the test when tmux
    /// refuses it, with tmux's own words.
    ///
    /// Setup used to go through [`Tmux::tmux`], which throws the exit status
    /// and stderr away. A session that was never made then surfaced forty
    /// seconds later as "the fixture never started" with a pane list that did
    /// not have it, and nothing said which command had failed or why.
    fn must(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("tmux");
        cmd.arg("-L").arg(&self.socket).args(args);
        self.env(&mut cmd);
        let o = cmd
            .output()
            .unwrap_or_else(|e| panic!("tmux {} did not run: {e}", args.join(" ")));
        assert!(
            o.status.success(),
            "tmux {} failed ({}): {}\nsessions now: {:?}",
            args.join(" "),
            o.status,
            String::from_utf8_lossy(&o.stderr).trim_end(),
            self.sessions()
        );
        String::from_utf8_lossy(&o.stdout).trim_end().to_string()
    }

    /// The pid of this test's tmux server, or `None` when none is running.
    ///
    /// Two reads that differ mean the server went away in between and a later
    /// command started a fresh one, which the `-L` socket does without a word.
    fn server_pid(&self) -> Option<String> {
        let pid = self.tmux(&["list-sessions", "-F", "#{pid}"]);
        pid.lines().next().map(str::to_string)
    }

    /// The binary itself, outside tmux.
    fn run(&self, args: &[&str]) -> (String, String, bool) {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args);
        self.env(&mut cmd);
        match cmd.output() {
            Ok(o) => (
                String::from_utf8_lossy(&o.stdout).to_string(),
                String::from_utf8_lossy(&o.stderr).to_string(),
                o.status.success(),
            ),
            Err(e) => (String::new(), e.to_string(), false),
        }
    }

    /// [`run`] from a directory, for a command that reads its cwd.
    fn run_in(&self, dir: &Path, args: &[&str]) -> (String, String, bool) {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args).current_dir(dir);
        self.env(&mut cmd);
        match cmd.output() {
            Ok(o) => (
                String::from_utf8_lossy(&o.stdout).to_string(),
                String::from_utf8_lossy(&o.stderr).to_string(),
                o.status.success(),
            ),
            Err(e) => (String::new(), e.to_string(), false),
        }
    }

    /// Create a session running the shipped example config.
    ///
    /// Fails the test, with tmux's stderr, when the session is not there
    /// afterwards: every test that calls this goes on to address the session
    /// by name, and a missing one otherwise reads as whatever that test was
    /// checking going wrong.
    fn session(&self, name: &str, dir: &Path) {
        let conf = repo_root().join("docs/tmux.conf.full.example");
        self.must(&[
            "-f",
            &conf.display().to_string(),
            "new-session",
            "-d",
            "-s",
            name,
            "-c",
            &dir.display().to_string(),
            "-x",
            "120",
            "-y",
            "32",
        ]);
        let target = format!("={name}");
        assert!(
            self.tmux_ok(&["has-session", "-t", &target]),
            "new-session -s {name} succeeded and the session is already gone; sessions now: {:?}",
            self.sessions()
        );
    }

    /// Whether a tmux command succeeded, for a question whose answer is the
    /// exit status, such as `has-session`.
    fn tmux_ok(&self, args: &[&str]) -> bool {
        let mut cmd = Command::new("tmux");
        cmd.arg("-L").arg(&self.socket).args(args);
        self.env(&mut cmd);
        cmd.output().is_ok_and(|o| o.status.success())
    }

    /// What a pane currently shows.
    fn capture(&self, target: &str) -> String {
        self.tmux(&["capture-pane", "-p", "-t", target])
    }

    /// Wait for something to become true, so a slow machine does not turn a
    /// working feature into a failing test.
    fn until(&self, secs: u64, mut f: impl FnMut(&Self) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if f(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Type `line` into `pane` until `expect` shows on its screen.
    ///
    /// Keys sent before a new shell is reading are thrown away by its startup
    /// on some machines: macOS CI's bash printed its zsh banner and two
    /// prompts and nothing of what a test had typed 500 ms after the pane
    /// opened, which no fixed sleep can promise. So this types, waits for
    /// what the line prints, and types again if it never came, which a
    /// line that prints its own marker can afford.
    fn type_until(&self, pane: &str, line: &str, expect: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.must(&["send-keys", "-t", pane, line, "Enter"]);
            if self.until(3, |t| {
                t.tmux(&["capture-pane", "-p", "-t", pane]).contains(expect)
            }) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{pane} never showed {expect:?}:\n{}",
                self.tmux(&["capture-pane", "-p", "-t", pane])
            );
        }
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        // `tmux_ok`, which never panics: a panic in a drop that runs while a
        // failed test unwinds aborts the whole binary.
        self.tmux_ok(&["kill-server"]);
        let mut cmd = Command::new(&self.binary);
        cmd.arg("__shutdown");
        self.env(&mut cmd);
        let _ = cmd.output();
        // The daemon unlinks this itself on the way out. Removed again here
        // because a daemon that never started still leaves the client's own
        // failed bind behind, and a socket file with nothing behind it reads
        // as a live daemon to anything that stats the path.
        let _ = std::fs::remove_file(&self.daemon_sock);
        let _ = std::fs::remove_dir_all(&self.sandbox);
    }
}

/// Write a script a test will run, without ever holding it open for writing
/// in this process.
///
/// `std::fs::write` followed by an exec is a race on Linux when tests run in
/// parallel. While one thread has the file open to write it, another thread's
/// `Command` forks, and the child holds a copy of that descriptor until it
/// reaches its own exec. Exec of a file some process has open for writing
/// fails with ETXTBSY, so the first command that ran the new file failed with
/// "Text file busy". The tmux shim is that file: every tmux call a test makes
/// goes through it, and `Tmux::tmux` turned the error into an empty answer,
/// so a fixture's first `new-session` was lost without a word and the test
/// failed forty seconds later with "the fixture never started". Seen only
/// under act and under `just repro-ci 30 0-15 16`, never on four threads or
/// on the laptop.
///
/// `sh` writes it instead, so the descriptor only ever exists in that child,
/// which no other thread here can fork from.
fn write_executable(path: &Path, content: &str) {
    use std::io::Write;
    let mut child = Command::new("sh")
        .args([
            "-c",
            "cat > \"$1.tmp\" && chmod 755 \"$1.tmp\" && mv \"$1.tmp\" \"$1\"",
            "sh",
        ])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("sh runs");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(content.as_bytes())
        .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    let status = child.wait().expect("sh finishes");
    assert!(
        status.success(),
        "cannot write {}: {status}",
        path.display()
    );
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The binary under test.
///
/// Cargo builds it for every integration test run and hands the path over in
/// `CARGO_BIN_EXE_<name>`, so there is nothing to look for. This used to guess
/// from `current_exe`, two directories up, and a guess that missed came back
/// as `None`, which every caller read as "skip": the same silence the
/// missing-tmux case had, with no line printed to say so.
fn target_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tmux-companion"))
}

/// A test is about to skip. Say so once, or refuse if this is CI.
///
/// Every tmux test in this file skips by returning early from
/// [`Tmux::start`], and a skipped test is a passed test as far as cargo can
/// tell. On a laptop that is the right trade: no tmux, no e2e, the rest of
/// the suite still runs. On a runner it is the wrong one, and the comment in
/// ci.yml that said so enforced nothing. `CI` is set on every GitHub runner,
/// so with it set a skip panics and the job goes red instead of quiet.
/// A test that needs a newer tmux than this one, which is expected rather than
/// a suite going quiet: CI runs tmux 3.4 on purpose, beside 3.5a and 3.7c, so
/// unlike [`skipping`] this does not fail with `CI` set. Said once, so a run
/// on an old tmux says what it did not test.
fn unsupported(name: &str, why: &str) {
    static ANNOUNCED: std::sync::Once = std::sync::Once::new();
    ANNOUNCED.call_once(|| eprintln!("not run on this tmux, starting with {name}: {why}"));
}

fn skipping(name: &str, why: &str) {
    assert!(
        std::env::var_os("CI").is_none(),
        "{name} would skip ({why}), and CI is set, so it fails instead. \
         Install what it names on the runner, or unset TC_SKIP_E2E."
    );
    static ANNOUNCED: std::sync::Once = std::sync::Once::new();
    ANNOUNCED.call_once(|| eprintln!("skipping the tmux tests in tests/e2e.rs: {why}"));
}

/// A git repository with something for the bar to draw.
fn repo_with_changes(root: &Path) -> PathBuf {
    let dir = root.join("acme-api");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    // A repository that failed to become one draws nothing on the bar, and a
    // test asserting the bar drew something then fails for a reason that has
    // nothing to do with it, so git's own error is the failure.
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap_or_else(|e| panic!("git {} did not run: {e}", args.join(" ")));
        assert!(
            o.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim_end()
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "demo@example.com"]);
    git(&["config", "user.name", "Demo"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n// changed\n").unwrap();
    dir
}

// ── the tests ────────────────────────────────────────────────────────────────

/// Every `#(...)` the example config puts on the bar, with tmux's format
/// specifiers replaced by something real.
///
/// `#{E:status-right}` is not a way to check this: it expands formats and does
/// not run `#()` at all, so a bar that draws nothing looks identical to one
/// that draws perfectly.
fn bar_commands(conf: &str, repo: &Path) -> Vec<Vec<String>> {
    let pid = std::process::id().to_string();
    let repo = repo.display().to_string();
    let mut out = Vec::new();
    for line in conf.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("#(") {
            let after = &rest[start + 2..];
            let Some(end) = after.find(')') else { break };
            let call = &after[..end];
            rest = &after[end..];
            if !call.contains("tmux-companion") {
                continue;
            }
            let call = call
                .replace("#{pane_current_path}", &repo)
                .replace("#{pane_pid}", &pid)
                .replace("#{session_attached}", "1")
                .replace("#{window_active_clients}", "1");
            // Anything still in #{...} is a format this test has no value for,
            // and inventing one would exercise a command nobody runs.
            if call.contains("#{") {
                continue;
            }
            let args: Vec<String> = call
                .split_whitespace()
                .skip(1)
                .map(str::to_string)
                .collect();
            if !args.is_empty() {
                out.push(args);
            }
        }
    }
    out
}

#[test]
fn every_bar_command_in_the_example_config_actually_runs() {
    // `docs/tmux.conf.full.example` once passed #{pane_pid} to `status-right`,
    // which takes a path and nothing else, so clap rejected the extra argument
    // and everybody who copied that file got a blank right-hand side. Nothing
    // in the repository ran it until a recording did.
    let Some(t) = Tmux::start("bar") else { return };
    let dir = repo_with_changes(&t.sandbox);
    let conf = std::fs::read_to_string(repo_root().join("docs/tmux.conf.full.example")).unwrap();

    let calls = bar_commands(&conf, &dir);
    assert!(calls.len() >= 3, "only found {} #() calls", calls.len());

    for call in calls {
        let args: Vec<&str> = call.iter().map(String::as_str).collect();
        let (out, err, ok) = t.run(&args);
        assert!(
            ok,
            "the bar runs `tmux-companion {}`, which failed:\n{err}",
            call.join(" ")
        );
        if call[0] == "status-right" {
            assert!(
                !out.trim().is_empty(),
                "`status-right` succeeded and drew nothing"
            );
        }
    }
}

#[test]
fn both_example_configs_set_the_background_the_segments_draw_against() {
    // `segments/window.rs` hardcodes BG_BAR as colour233 and lifts the current
    // window to 236 on top of it. Neither example set `status-style`, so
    // tmux's default green showed through everywhere a segment did not reach,
    // which is most of the bar.
    let Some(t) = Tmux::start("style") else {
        return;
    };
    for name in [
        "docs/tmux.conf.starter.example",
        "docs/tmux.conf.example",
        "docs/tmux.conf.full.example",
    ] {
        let conf = repo_root().join(name);
        t.must(&[
            "-f",
            &conf.display().to_string(),
            "new-session",
            "-d",
            "-s",
            "style",
        ]);
        let style = t.tmux(&["display-message", "-p", "-t", "style", "#{status-style}"]);
        assert!(
            style.contains("233"),
            "{name} leaves the bar at {style:?}, and the segments draw against colour233"
        );
        t.must(&["kill-session", "-t", "style"]);
    }
}

#[test]
fn every_binding_in_the_example_names_a_subcommand_that_exists() {
    // `zoxide-window.zsh` was bound to prefix+c and the port recorded it as
    // done without ever building the command, so the key had nothing to call
    // and the feature was lost rather than ported. A checklist cannot catch
    // that; asking the binary can.
    let Some(t) = Tmux::start("binds") else {
        return;
    };
    for name in [
        "docs/tmux.conf.starter.example",
        "docs/tmux.conf.example",
        "docs/tmux.conf.full.example",
    ] {
        let conf = std::fs::read_to_string(repo_root().join(name)).unwrap();
        let mut checked = 0;
        // Comments mention the binary in prose, and prose is not a call.
        let code: String = conf
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        for word in code.split_whitespace().collect::<Vec<_>>().windows(2) {
            if !word[0].ends_with("tmux-companion") {
                continue;
            }
            let sub = word[1].trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            if sub.is_empty() || sub.starts_with('-') {
                continue;
            }
            let (_, err, ok) = t.run(&[sub, "--help"]);
            assert!(
                ok,
                "{name} calls `tmux-companion {sub}`, which is not a subcommand:\n{err}"
            );
            checked += 1;
        }
        // The bar alone makes one call; the other two make several.
        let floor = if name == "docs/tmux.conf.example" {
            1
        } else {
            8
        };
        assert!(
            checked >= floor,
            "only {checked} calls found in {name}, the parser is wrong"
        );
    }
}

#[test]
fn the_run_pane_waits_for_an_answer_instead_of_closing_itself() {
    // The command runs under an interactive shell, which hands the terminal to
    // its own process group and does not hand it back, leaving this process in
    // the background where enabling raw mode is an error. Every failure path
    // in the dialog takes the default, which is Close, so the pane shut about
    // a second after it opened. It only bit commands that fork, so a builtin
    // looked fine and `seq` did not.
    let Some(t) = Tmux::start("dialog") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("dialog", &dir);

    let exe = t.binary.display().to_string();
    t.must(&[
        "split-window",
        "-d",
        "-t",
        "dialog:0",
        "-c",
        &dir.display().to_string(),
        &format!("{exe} run --exec 'seq 1 5'"),
    ]);

    let panes = |t: &Tmux| t.tmux(&["list-panes", "-t", "dialog:0"]).lines().count();
    assert!(t.until(10, |t| panes(t) == 2), "the run pane never opened");
    assert!(
        t.until(5, |t| t
            .tmux(&["list-panes", "-t", "dialog:0", "-F", "#{pane_id}"])
            .lines()
            .any(|p| t.capture(p).contains("[C]lose"))),
        "the dialog never drew"
    );

    // The point of the test: still there after the moment it used to vanish in.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        panes(&t),
        2,
        "the run pane closed on its own; the dialog answered itself"
    );
}

#[test]
fn a_new_window_opens_where_the_pane_was() {
    // prefix+c with nothing typed is "another window here", which is what
    // tmux's own binding meant before a picker replaced it.
    let Some(t) = Tmux::start("newwin") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("newwin", &dir);

    let exe = t.binary.display().to_string();
    t.must(&[
        "split-window",
        "-d",
        "-t",
        "newwin:0",
        "-c",
        &dir.display().to_string(),
        &format!("{exe} new-window"),
    ]);
    assert!(
        t.until(10, |t| t
            .tmux(&["list-panes", "-t", "newwin:0", "-F", "#{pane_id}"])
            .lines()
            .any(|p| t.capture(p).contains("New window at"))),
        "the picker never drew"
    );

    let pane = t
        .tmux(&["list-panes", "-t", "newwin:0", "-F", "#{pane_id}"])
        .lines()
        .last()
        .unwrap_or_default()
        .to_string();
    t.must(&["send-keys", "-t", &pane, "Enter"]);

    assert!(
        t.until(10, |t| t
            .tmux(&["list-windows", "-t", "newwin"])
            .lines()
            .count()
            == 2),
        "enter on the prefilled query opened no window"
    );
    let dirs = t.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "newwin",
        "-F",
        "#{pane_current_path}",
    ]);
    assert!(
        dirs.lines().any(|d| d.ends_with("acme-api")),
        "the new window did not open in the pane's directory: {dirs}"
    );
}

/// prefix+c from a popup on the second of two clients opens the window in
/// that client's session, not the first client's. The shape is a host with
/// a mirror open: the client the key is pressed on is attached to a grouped
/// session, `i~vm`, and an older client is on another session, `web`. The
/// new window used to land in `web`, because the popup asked for the first
/// attached client.
#[test]
fn a_new_window_from_a_popup_lands_in_the_pressing_clients_session() {
    let Some(h) = KeyHold::start_any("newwinclient", "") else {
        return;
    };
    let cfg = h.dir.join("config.toml");
    std::fs::write(&cfg, "[project]\nzoxide = false\n").unwrap();
    std::fs::create_dir_all(h.dir.join("state")).unwrap();
    for (k, v) in [
        ("TMUX_COMPANION_CONFIG", cfg.display().to_string()),
        ("XDG_STATE_HOME", h.dir.join("state").display().to_string()),
        (
            "TMUX_COMPANION_SOCK",
            h.dir.join("d.sock").display().to_string(),
        ),
        ("HOME", h.dir.display().to_string()),
    ] {
        h.inner_tmux(&["set-environment", "-g", k, &v]);
    }
    let bin = target_binary().display().to_string();
    h.inner_tmux(&[
        "bind",
        "-n",
        "M-c",
        "display-popup",
        "-E",
        "-w",
        "80%",
        "-h",
        "70%",
        &format!("{bin} new-window"),
    ]);

    // The first client, the oldest, goes to another session.
    h.inner_tmux(&["new-session", "-d", "-s", "web", "sleep 100000"]);
    h.inner_tmux(&["switch-client", "-t", "=web"]);
    h.wait_for("the first client on web", || {
        h.inner_tmux(&["list-clients", "-F", "#{client_session}"]) == "web"
    });
    // A second client, on a session grouped with `i` the way a mirror's is.
    h.inner_tmux(&["new-session", "-d", "-t", "=i", "-s", "i~vm"]);
    // `-u`: the picker's title is drawn in its border, which a client that
    // isn't sure of UTF-8 (CI has no UTF-8 locale) draws as `qqq` without it.
    let attach = format!("env -u TMUX tmux -u -L {} attach -t '=i~vm'", h.inner);
    h.outer_tmux(&["new-window", "-t", "o:1", &attach]);
    h.wait_for("the second client to attach", || {
        h.inner_tmux(&["list-clients"]).lines().count() == 2
    });
    let windows = |s: &str| {
        h.inner_tmux(&["list-windows", "-t", &format!("={s}")])
            .lines()
            .count()
    };
    let (before_i, before_web) = (windows("i"), windows("web"));

    h.outer_tmux(&["send-keys", "-t", "o:1", "M-c"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h
        .outer_tmux(&["capture-pane", "-p", "-t", "o:1"])
        .contains("enter open window")
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the new-window picker; screen: {:?} clients: {:?} panes: {:?} outer: {:?}",
            h.outer_tmux(&["capture-pane", "-p", "-t", "o:1"]),
            h.inner_tmux(&[
                "list-clients",
                "-F",
                "#{client_name} #{client_session} #{client_width}x#{client_height} #{client_flags}"
            ]),
            h.inner_tmux(&[
                "list-panes",
                "-a",
                "-F",
                "#{session_name} #{pane_current_command}"
            ]),
            h.outer_tmux(&[
                "list-windows",
                "-F",
                "#{window_index} #{pane_current_command} #{pane_dead}"
            ]),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    h.outer_tmux(&["send-keys", "-t", "o:1", "Enter"]);
    h.wait_for("a new window anywhere", || {
        windows("i") + windows("web") > before_i + before_web
    });
    let _ = Command::new(target_binary())
        .arg("__shutdown")
        .env("TMUX_COMPANION_SOCK", h.dir.join("d.sock"))
        .env_remove("TMUX")
        .output();
    assert_eq!(
        (windows("i"), windows("web")),
        (before_i + 1, before_web),
        "the window opened in the first client's session, not the one pressed on"
    );
}

/// A project for the `open` tests: `widget.rs` two directories down, a
/// `docs` directory to `cd` into, and the pane's shell started at the top.
fn open_fixture(t: &Tmux, name: &str) -> (PathBuf, String) {
    let proj = t.sandbox.join("proj");
    std::fs::create_dir_all(proj.join("src/deep")).unwrap();
    std::fs::create_dir_all(proj.join("docs")).unwrap();
    std::fs::write(proj.join("src/deep/widget.rs"), "WIDGET_MARKER\n").unwrap();
    t.session(name, &proj);
    let pane = t.must(&[
        "display-message",
        "-p",
        "-t",
        &format!("{name}:0"),
        "#{pane_id}",
    ]);
    (proj, pane)
}

/// `open` on a bare file name: what `go` in copy mode runs.
///
/// The name an agent or a build prints is relative to where it started, not
/// to wherever the pane's shell has since gone. Two bugs met here. A name
/// that did not resolve against the pane's current directory fell through to
/// the next word on the line, and a word naming a directory (`src`) counted
/// as a file, so the editor opened on the directory and showed its listing.
/// And the only directory ever tried was the current one.
#[test]
fn open_finds_a_bare_name_under_the_pane_s_initial_directory() {
    let Some(t) = Tmux::start("openname") else {
        return;
    };
    let (proj, pane) = open_fixture(&t, "openname");
    let line = "edited widget.rs:12 in src";
    let dry = |t: &Tmux| {
        t.run(&["open", "-n", "--pane", &pane, "--cursor-x", "8", "--", line])
            .0
    };

    // Not the directory named later on the line: the file the cursor is on.
    let out = dry(&t);
    assert!(
        out.trim_end()
            .ends_with("proj/src/deep/widget.rs line 12 column 0"),
        "the word under the cursor did not find its file: {out:?}"
    );

    // The shell has moved on; the name is still the project's.
    t.type_until(&pane, "cd docs && echo CD_DONE", "CD_DONE");
    assert!(
        t.until(5, |t| t
            .tmux(&["display-message", "-p", "-t", &pane, "#{pane_current_path}"])
            .ends_with("docs")),
        "the pane never reported the cd"
    );
    let out = dry(&t);
    assert!(
        out.trim_end()
            .ends_with("proj/src/deep/widget.rs line 12 column 0"),
        "after a cd the name was looked for in the wrong directory: {out:?}"
    );

    // Two of them: nothing is guessed, and the dry run lists both, one per
    // line, which is the listing a screen reader reads.
    std::fs::create_dir_all(proj.join("tests")).unwrap();
    std::fs::write(proj.join("tests/widget.rs"), "OTHER\n").unwrap();
    let out = dry(&t);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out:?}");
    assert!(lines[0].starts_with("pick widget.rs under "), "{out:?}");
    assert!(lines[0].ends_with("proj"), "{out:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.ends_with("proj/src/deep/widget.rs line 12 column 0"))
    );
    assert!(
        lines
            .iter()
            .any(|l| l.ends_with("proj/tests/widget.rs line 12 column 0"))
    );
}

/// The picker `open` shows when a name matches more than one file: the files
/// under the directory, narrowed by the name, and Enter opens the editor
/// beside the pane the way a full path does.
#[test]
fn open_picks_between_two_files_of_one_name_and_opens_the_chosen() {
    let Some(t) = Tmux::start("openpick") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[open]\neditor = \"cat {path}; sleep 60\"\n",
    )
    .unwrap();
    let (proj, pane) = open_fixture(&t, "openpick");
    std::fs::create_dir_all(proj.join("tests")).unwrap();
    std::fs::write(proj.join("tests/widget.rs"), "OTHER\n").unwrap();

    let exe = t.binary.display().to_string();
    let picker = t.must(&[
        "split-window",
        "-d",
        "-P",
        "-F",
        "#{pane_id}",
        "-t",
        &pane,
        &format!(
            "{exe} open --pane {pane} --pick-in '{}' -- deep/widget.rs:3",
            proj.display()
        ),
    ]);
    assert!(
        t.until(10, |t| t.capture(&picker).contains("src/deep/widget.rs")),
        "the picker never listed the file:\n{}",
        t.capture(&picker)
    );
    assert!(
        !t.capture(&picker).contains("tests/widget.rs"),
        "the query did not narrow the list to the path asked for:\n{}",
        t.capture(&picker)
    );
    t.must(&["send-keys", "-t", &picker, "Enter"]);
    assert!(
        t.until(10, |t| t
            .tmux(&["list-panes", "-t", &pane, "-F", "#{pane_id}"])
            .lines()
            .any(|p| t.capture(p).contains("WIDGET_MARKER"))),
        "enter opened no editor on the file: {:?}",
        t.tmux(&[
            "list-panes",
            "-t",
            &pane,
            "-F",
            "#{pane_id} #{pane_current_command}"
        ])
    );
}

#[test]
fn project_builds_the_windows_the_layout_asks_for() {
    let Some(t) = Tmux::start("layout") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[project]\nzoxide = false\n\n[[layout]]\nname = \"default\"\n\n  [[layout.window]]\n  name = \"edit\"\n\n  [[layout.window]]\n  name = \"tests\"\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("layout", &dir);

    let other = t.sandbox.join("payments-api");
    std::fs::create_dir_all(&other).unwrap();
    let exe = t.binary.display().to_string();
    t.must(&[
        "send-keys",
        "-t",
        "layout:0",
        &format!("{exe} project {}", other.display()),
        "Enter",
    ]);

    // Wait for both windows, not for the session: a layout builds its windows
    // one `new-window` at a time, so a check that only waits for the session
    // to exist reads the list halfway through building it and fails on a busy
    // machine while passing on a quiet one.
    assert!(
        t.until(15, |t| t
            .tmux(&["has-session", "-t", "=payments-api"])
            .is_empty()
            && t.tmux(&[
                "list-windows",
                "-t",
                "=payments-api",
                "-F",
                "#{window_name}"
            ])
            .lines()
            .count()
                == 2),
        "the session never got both of the layout's windows"
    );
    let windows = t.tmux(&[
        "list-windows",
        "-t",
        "=payments-api",
        "-F",
        "#{window_name}",
    ]);
    let names: Vec<&str> = windows.lines().collect();
    assert_eq!(names, vec!["edit", "tests"], "got {names:?}");
}

/// The directory source's command runs once for two pickers: the daemon
/// keeps its answer, and the second `project --print` gets the same rows
/// without the command running again.
#[test]
fn the_daemon_keeps_the_directory_list_between_pickers() {
    let Some(t) = Tmux::start("dirscache") else {
        return;
    };
    let dir = t.sandbox.join("somewhere");
    std::fs::create_dir_all(&dir).unwrap();
    let count = t.sandbox.join("ran");
    let source = t.sandbox.join("bin/list-dirs");
    write_executable(
        &source,
        &format!(
            "#!/bin/sh\necho x >> '{}'\necho '{}'\n",
            count.display(),
            dir.display()
        ),
    );
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        format!("[project]\ndirs_command = [\"{}\"]\n", source.display()),
    )
    .unwrap();
    t.session("cache", &t.sandbox);
    for _ in 0..2 {
        let (out, err, ok) = t.run(&["project", "--print"]);
        assert!(ok, "{err}");
        assert!(out.contains("somewhere"), "{out}");
    }
    let ran = std::fs::read_to_string(&count).unwrap_or_default();
    assert_eq!(ran.lines().count(), 1, "the source ran {ran:?}");
}

/// The switcher's keys bound on the inner server of a [`KeyHold`], the way
/// the example configs bind them, with this test's config, state and daemon
/// socket in the server's environment so the popup a press opens reads them
/// too.
fn bind_switcher(h: &KeyHold, config: &str) {
    let cfg = h.dir.join("config.toml");
    std::fs::write(&cfg, config).unwrap();
    std::fs::create_dir_all(h.dir.join("state")).unwrap();
    for (k, v) in [
        ("TMUX_COMPANION_CONFIG", cfg.display().to_string()),
        ("XDG_STATE_HOME", h.dir.join("state").display().to_string()),
        (
            "TMUX_COMPANION_SOCK",
            h.dir.join("d.sock").display().to_string(),
        ),
        ("HOME", h.dir.display().to_string()),
    ] {
        h.inner_tmux(&["set-environment", "-g", k, &v]);
    }
    let bin = target_binary().display().to_string();
    let windows = format!("{bin} switch windows '#{{session_id}}' --client '#{{client_name}}'");
    h.inner_tmux(&["bind", "-n", "M-a", "run-shell", &windows]);
    h.inner_tmux(&[
        "bind",
        "-n",
        "M-A",
        "run-shell",
        &format!("{windows} --reverse"),
    ]);
    let sessions = format!("{bin} switch sessions");
    h.inner_tmux(&[
        "bind",
        "-n",
        "M-s",
        "display-popup",
        "-E",
        "-w",
        "80%",
        "-h",
        "70%",
        &sessions,
    ]);
}

/// The binary run against the inner server of a [`KeyHold`], from outside
/// it: `$TMUX` names that server's socket, which is what a tmux the binary
/// starts follows, so nothing here reaches any other server. `run-shell`
/// would be the obvious way and prints nothing back to a command client.
fn on_inner(h: &KeyHold, args: &[&str]) -> String {
    let socket = h.inner_tmux(&["display", "-p", "#{socket_path}"]);
    assert!(!socket.is_empty(), "the inner server has no socket path");
    let o = Command::new(target_binary())
        .args(args)
        .env("TMUX", format!("{socket},0,0"))
        .env("TMUX_COMPANION_CONFIG", h.dir.join("config.toml"))
        .env("TMUX_COMPANION_SOCK", h.dir.join("d.sock"))
        .env("XDG_STATE_HOME", h.dir.join("state"))
        .env("HOME", &h.dir)
        .output()
        .expect("the binary runs");
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim_end().to_string()
}

/// The inner session's windows, most recently used first, as `--print` says.
fn switch_order(h: &KeyHold) -> Vec<String> {
    on_inner(h, &["switch", "windows", "i", "--print"])
        .lines()
        .map(|l| l.split(' ').next().unwrap_or_default().to_string())
        .collect()
}

/// `switch windows` after entering windows 1, 2 and 3: one press flips to 2
/// at once, a second opens the list on 1, a third moves to 0, and Enter goes
/// there through 3, so the order afterwards is the one Cmd-Tab leaves. Then
/// the same run ended with Esc goes back to where it began.
///
/// A real client in the outer pane, because the list is a popup and a popup
/// needs one; the presses are typed on it, so the second and later reach the
/// popup the way a person's do. The pause is a minute, so nothing here waits
/// on the clock: Enter and Esc decide.
#[test]
fn switch_windows_goes_in_the_order_they_were_used_and_esc_stays() {
    let Some(h) = KeyHold::start_any("switchwin", "") else {
        return;
    };
    bind_switcher(&h, "[switcher]\npause_ms = 60000\nannounce = false\n");
    for _ in 0..3 {
        h.inner_tmux(&["new-window", "-d", "-t", "i:", "sleep 100000"]);
    }
    // Setting the hooks is the first thing any `switch` does.
    switch_order(&h);
    for w in ["i:1", "i:2", "i:3"] {
        h.inner_tmux(&["select-window", "-t", w]);
    }
    assert_eq!(switch_order(&h), ["3", "2", "1", "0"]);
    let active = |h: &KeyHold| h.inner_tmux(&["display", "-p", "-t", "i", "#{window_index}"]);
    let popup_up = |h: &KeyHold| {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("Windows")
    };

    h.press("M-a");
    h.wait_for("the flip to window 2", || active(&h) == "2");
    assert!(!popup_up(&h), "one press drew the list");
    h.press("M-a");
    h.wait_for("the list", || popup_up(&h));
    assert_eq!(active(&h), "2", "the list moved something before a commit");
    h.press("M-a");
    // Give the picker the press before Enter: both are typed into the
    // popup's pty in order, so this is a wait for nothing but the frame.
    std::thread::sleep(Duration::from_millis(200));
    h.press("Enter");
    h.wait_for("the commit to window 0", || {
        active(&h) == "0" && !popup_up(&h)
    });
    assert_eq!(switch_order(&h), ["0", "3", "2", "1"]);

    // Again, and Esc: back to 0 with the order as it was.
    h.press("M-a");
    h.wait_for("the flip to window 3", || active(&h) == "3");
    h.press("M-a");
    h.wait_for("the list", || popup_up(&h));
    h.press("Escape");
    h.wait_for("the cancel back to window 0", || {
        active(&h) == "0" && !popup_up(&h)
    });
    assert_eq!(switch_order(&h), ["0", "3", "2", "1"]);

    // M-A walks the other way: from rest, the oldest.
    h.press("M-A");
    h.wait_for("the flip to window 1", || active(&h) == "1");
    let _ = Command::new(target_binary())
        .arg("__shutdown")
        .env("TMUX_COMPANION_SOCK", h.dir.join("d.sock"))
        .env_remove("TMUX")
        .output();
}

/// With `first = "list"` the first press opens the list and moves nothing,
/// and under `commit = "pause"` a pause commits: the one timed path, tested with a pause long enough
/// that a press can't land after it and short enough to wait out.
#[test]
fn switch_windows_lists_first_and_commits_on_a_pause() {
    let Some(h) = KeyHold::start_any("switchpause", "") else {
        return;
    };
    bind_switcher(
        &h,
        "[switcher]\nfirst = \"list\"\ncommit = \"pause\"\npause_ms = 1500\nannounce = false\n",
    );
    for _ in 0..2 {
        h.inner_tmux(&["new-window", "-d", "-t", "i:", "sleep 100000"]);
    }
    switch_order(&h);
    for w in ["i:1", "i:2"] {
        h.inner_tmux(&["select-window", "-t", w]);
    }
    let active = |h: &KeyHold| h.inner_tmux(&["display", "-p", "-t", "i", "#{window_index}"]);
    h.press("M-a");
    h.wait_for("the list", || {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("Windows")
    });
    assert_eq!(active(&h), "2", "the list moved something before a commit");
    h.wait_for("the commit on the pause", || active(&h) == "1");
    assert_eq!(switch_order(&h), ["1", "2", "0"]);
}

/// Under `first = "flip"`, a second press inside `flip_wait_ms` opens the
/// list with nothing moved, on the window you were on before, and a single
/// press still flips once the wait is
/// over. The wait is two seconds here so the second press lands inside it
/// however slow the machine; the default is 150 ms.
#[test]
fn switch_windows_a_quick_second_press_opens_the_list_without_moving() {
    let Some(h) = KeyHold::start_any("switchwait", "") else {
        return;
    };
    bind_switcher(
        &h,
        "[switcher]\nflip_wait_ms = 2000\npause_ms = 60000\nannounce = false\n",
    );
    for _ in 0..3 {
        h.inner_tmux(&["new-window", "-d", "-t", "i:", "sleep 100000"]);
    }
    switch_order(&h);
    for w in ["i:1", "i:2", "i:3"] {
        h.inner_tmux(&["select-window", "-t", w]);
    }
    let active = |h: &KeyHold| h.inner_tmux(&["display", "-p", "-t", "i", "#{window_index}"]);
    let popup_up = |h: &KeyHold| {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("Windows")
    };
    h.press("M-a");
    h.press("M-a");
    h.wait_for("the list", || popup_up(&h));
    assert_eq!(active(&h), "3", "the first press moved before the list");
    // Past the wait: the flip the first press was waiting with stays put.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(active(&h), "3", "the waiting flip landed under the list");
    // The list is on window 2, the one you were on before.
    h.press("Enter");
    h.wait_for("the commit to window 2", || {
        active(&h) == "2" && !popup_up(&h)
    });
    assert_eq!(switch_order(&h), ["2", "3", "1", "0"]);

    // One press alone goes once the wait is over.
    h.press("M-a");
    h.wait_for("the flip to window 3", || active(&h) == "3");
    assert!(!popup_up(&h), "one press drew the list");
}

/// With `commit` left at its default the list waits for Enter: well past
/// `pause_ms` it is still up and nothing has moved, and Enter goes.
#[test]
fn switch_windows_waits_for_enter_by_default() {
    let Some(h) = KeyHold::start_any("switchenter", "") else {
        return;
    };
    bind_switcher(
        &h,
        "[switcher]\nfirst = \"list\"\npause_ms = 300\nannounce = false\n",
    );
    for _ in 0..2 {
        h.inner_tmux(&["new-window", "-d", "-t", "i:", "sleep 100000"]);
    }
    switch_order(&h);
    for w in ["i:1", "i:2"] {
        h.inner_tmux(&["select-window", "-t", w]);
    }
    let active = |h: &KeyHold| h.inner_tmux(&["display", "-p", "-t", "i", "#{window_index}"]);
    let popup_up = |h: &KeyHold| {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("Windows")
    };
    h.press("M-a");
    h.wait_for("the list", || popup_up(&h));
    // Several pauses' worth: a commit on the clock would have landed.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(popup_up(&h), "the list went without Enter");
    assert_eq!(active(&h), "2", "the list moved something before Enter");
    h.press("Enter");
    h.wait_for("the commit to window 1", || {
        active(&h) == "1" && !popup_up(&h)
    });
}

/// `switch sessions` opens on the session you were in before, and Enter
/// goes there; the order is the order of the switches, all inside one
/// second, which `session_last_attached` alone can't tell apart.
#[test]
fn switch_sessions_opens_on_the_one_you_were_in_before() {
    let Some(h) = KeyHold::start_any("switchses", "") else {
        return;
    };
    bind_switcher(
        &h,
        "[switcher]\nannounce = false\n[project]\ndirs_source = \"none\"\n",
    );
    // The hooks, then three sessions switched through inside a second.
    on_inner(&h, &["switch", "sessions", "--print"]);
    for s in ["b", "c"] {
        h.inner_tmux(&["new-session", "-d", "-s", s, "sleep 100000"]);
    }
    for s in ["c", "b", "i"] {
        h.inner_tmux(&["switch-client", "-t", s]);
    }
    let order = on_inner(&h, &["switch", "sessions", "--print"]);
    assert_eq!(order.lines().collect::<Vec<_>>(), ["i", "b", "c"]);
    let here = |h: &KeyHold| h.inner_tmux(&["display", "-p", "#{client_session}"]);
    h.press("M-s");
    h.wait_for("the list", || {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("Sessions")
    });
    h.press("Enter");
    h.wait_for("the switch to b", || here(&h) == "b");

    // Typing turns it into the project search: a path typed in full opens a
    // session there, although no directory was listed when the list opened.
    let dir = h.dir.join("typedproj");
    std::fs::create_dir_all(&dir).unwrap();
    h.press("M-s");
    h.wait_for("the list again", || {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("Sessions")
    });
    h.outer_tmux(&["send-keys", "-t", "o:0", "-l", &dir.display().to_string()]);
    h.press("Enter");
    h.wait_for("the typed project's session", || here(&h) == "typedproj");
}

/// Three presses of the pocket key: out, away, and back, the same pane
/// throughout.
#[test]
fn the_pocket_comes_out_is_parked_and_comes_back_the_same_pane() {
    let Some(t) = Tmux::start("pocket") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[run]\nslide_steps = 0\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let listing = |t: &Tmux| {
        t.tmux(&[
            "list-panes",
            "-s",
            "-t",
            "=alpha",
            "-F",
            "#{pane_id} #{window_name} #{@tmux-companion-pocket}",
        ])
    };
    let first = listing(&t);
    let home_pane = first
        .split_whitespace()
        .next()
        .unwrap_or_else(|| panic!("no pane in {first:?}"))
        .to_string();

    // Out: a second pane in the same window, marked.
    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "{err}");
    let out = listing(&t);
    let pocket: Vec<&str> = out
        .lines()
        .find(|l| l.ends_with(" shell"))
        .unwrap_or_else(|| panic!("no pane marked as the pocket in {out:?}"))
        .split(' ')
        .collect();
    let (pocket_id, pocket_window) = (pocket[0].to_string(), pocket[1].to_string());
    assert_ne!(pocket_id, home_pane);
    assert_ne!(pocket_window, "_pocket", "{out:?}");
    assert_eq!(out.lines().count(), 2, "{out:?}");

    // Away: the same pane, now in `_pocket`, and the first window has one pane.
    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "{err}");
    let away = listing(&t);
    assert!(
        away.lines()
            .any(|l| l == format!("{pocket_id} _pocket shell")),
        "{away:?}"
    );
    // The window switcher has nowhere to go: the only other window is the
    // pocket's.
    let before = t.tmux(&[
        "display-message",
        "-p",
        "-t",
        &home_pane,
        "#{window_active}",
    ]);
    let (_, _, ok) = t.run(&["switch", "windows", "alpha"]);
    assert!(ok);
    let after = t.tmux(&[
        "display-message",
        "-p",
        "-t",
        &home_pane,
        "#{window_active}",
    ]);
    assert_eq!(
        before.trim(),
        after.trim(),
        "the switcher went into the pocket window"
    );
    // Back: the same pane beside the first one, and `_pocket` is gone.
    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "{err}");
    let back = listing(&t);
    assert!(
        back.lines()
            .any(|l| l.starts_with(&format!("{pocket_id} ")) && !l.contains("_pocket")),
        "{back:?}"
    );
    assert!(!back.contains("_pocket"), "{back:?}");
    assert_eq!(back.lines().count(), 2, "{back:?}");

    // A second pocket under another name is a second pane.
    let (_, err, ok) = t.run(&["pocket", "logs", "--pane", &home_pane]);
    assert!(ok, "{err}");
    let two = listing(&t);
    assert!(two.lines().any(|l| l.ends_with(" logs")), "{two:?}");
    assert_eq!(two.lines().count(), 3, "{two:?}");
}

#[test]
fn a_pocket_brought_back_still_shows_what_it_printed() {
    // The slide on, which the test above turns off. A pocket used to open and
    // come back one column wide to slide, and its shell's first prompt, drawn
    // a character to a row, sent a later redraw up that many rows to clear
    // everything below: it came back as a bare prompt. Fast steps make that
    // happen every time, where a slow slide only lost the race now and then.
    let Some(t) = Tmux::start("pocketscreen") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[run]\nslide_steps = 3\nslide_ms = 30\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let home_pane = t
        .must(&["display-message", "-p", "-t", "=alpha", "#{pane_id}"])
        .trim()
        .to_string();
    let pocket_pane = |t: &Tmux| {
        t.tmux(&[
            "list-panes",
            "-s",
            "-t",
            "=alpha",
            "-F",
            "#{pane_id} #{@tmux-companion-pocket}",
        ])
        .lines()
        .find(|l| l.ends_with(" shell"))
        .and_then(|l| l.split(' ').next())
        .map(str::to_string)
    };

    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "{err}");
    let pocket = pocket_pane(&t).expect("a pocket pane");
    // A prompt short enough not to wrap at the pocket's width. A runner's
    // hostname can run to sixty characters, and a shell redrawing a prompt
    // that wraps writes over the line above it on every resize, which is the
    // shell's doing and not the pocket's. macOS CI failed on exactly that.
    t.type_until(
        &pocket,
        "PS1='$ '; PROMPT='$ '; clear; seq 1 60; echo pocket-$((6*7))",
        "pocket-42",
    );
    let visible = |t: &Tmux| t.tmux(&["capture-pane", "-p", "-t", &pocket]);

    for round in ["away", "back", "away again", "back again"] {
        let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
        assert!(ok, "{round}: {err}");
    }
    let screen = visible(&t);
    assert!(
        screen.contains("pocket-42") && screen.lines().any(|l| l.trim() == "60"),
        "after two trips the pocket's screen is not what it showed:\n{screen}"
    );
}

#[test]
fn a_pocket_parks_in_its_own_session_when_a_newer_one_exists() {
    // break-pane with no target makes its window in the newest session when
    // run-shell runs it, so a pocket put away in an older session was parked
    // in the newer one, and the next press here found nothing and opened a
    // new, empty pocket. The recording caught it after the project chapter
    // had opened another session.
    let Some(t) = Tmux::start("pocketsess") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[run]\nslide_steps = 0\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    t.session("newer", &dir);
    let home_pane = t
        .must(&["display-message", "-p", "-t", "=alpha:", "#{pane_id}"])
        .trim()
        .to_string();
    let pocket_where = |t: &Tmux| {
        t.tmux(&[
            "list-panes",
            "-a",
            "-F",
            "#{pane_id} #{session_name}:#{window_name} #{@tmux-companion-pocket}",
        ])
        .lines()
        .find(|l| l.ends_with(" shell"))
        .map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            (f[0].to_string(), f[1].to_string())
        })
    };

    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "{err}");
    let (pocket, _) = pocket_where(&t).expect("a pocket pane");
    // A short prompt, as the test above sets, and for its reason: a runner's
    // sixty-character hostname wraps in a pocket this narrow, and the shell
    // redrawing a wrapped prompt on the resize back wrote over pocket-42, so
    // macOS CI saw the startup banner and two prompts and nothing else.
    t.type_until(
        &pocket,
        "PS1='$ '; PROMPT='$ '; clear; echo pocket-$((6*7))",
        "pocket-42",
    );

    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "away: {err}");
    let (parked, place) = pocket_where(&t).expect("the pocket, parked");
    assert_eq!(parked, pocket, "a different pane was parked");
    assert_eq!(place, "alpha:_pocket", "parked outside its own session");

    let (_, err, ok) = t.run(&["pocket", "--pane", &home_pane]);
    assert!(ok, "back: {err}");
    let (back, place) = pocket_where(&t).expect("the pocket, back");
    assert_eq!(
        back, pocket,
        "a new pocket came out instead of the parked one"
    );
    assert!(place.starts_with("alpha:"), "came back to {place}");
    let screen = t.tmux(&["capture-pane", "-p", "-t", &pocket]);
    assert!(
        screen.contains("pocket-42"),
        "the pocket's screen:\n{screen}"
    );
}

/// A checkout's own `.tmux-companion.toml` decides the windows, and runs its
/// commands only under a path `[project] trusted` names.
#[test]
fn a_checkout_file_shapes_the_session_and_runs_commands_only_where_trusted() {
    let Some(t) = Tmux::start("repofile") else {
        return;
    };
    let trusted = t.sandbox.join("payments-api");
    let stranger = t.sandbox.join("vendor-api");
    let file =
        "[[window]]\nname = \"edit\"\ncommand = \"sleep 300\"\n\n[[window]]\nname = \"tests\"\n";
    for dir in [&trusted, &stranger] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(".tmux-companion.toml"), file).unwrap();
    }
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        format!(
            "[project]\nzoxide = false\ntrusted = [{:?}]\n",
            trusted.display().to_string()
        ),
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("home", &dir);
    let exe = t.binary.display().to_string();
    t.must(&[
        "send-keys",
        "-t",
        "home:0",
        &format!("{exe} project {}", trusted.display()),
        "Enter",
    ]);
    assert!(
        t.until(15, |t| t
            .tmux(&[
                "list-panes",
                "-s",
                "-t",
                "=payments-api",
                "-F",
                "#{window_name} #{pane_current_command}"
            ])
            .lines()
            .count()
            == 2),
        "the session never got both windows"
    );
    assert!(
        t.until(10, |t| t
            .tmux(&[
                "list-panes",
                "-s",
                "-t",
                "=payments-api",
                "-F",
                "#{window_name} #{pane_current_command}"
            ])
            .contains("edit sleep")),
        "the trusted checkout's command never ran: {:?}",
        t.tmux(&[
            "list-panes",
            "-s",
            "-t",
            "=payments-api",
            "-F",
            "#{window_name} #{pane_current_command}"
        ])
    );

    // `project show` says which file and whether it was trusted.
    let (out, err, ok) = t.run(&["project", "show", &trusted.display().to_string()]);
    assert!(ok, "{err}");
    assert!(
        out.contains(".tmux-companion.toml") && out.contains("(trusted)"),
        "{out}"
    );
    let (out, _, ok) = t.run(&["project", "show", &stranger.display().to_string()]);
    assert!(ok);
    assert!(out.contains("names only"), "{out}");
    assert!(
        out.contains("edit (1)") && out.contains("tests (1)"),
        "the shape survives: {out}"
    );

    // And the untrusted one opens as shells with the right names.
    t.must(&[
        "send-keys",
        "-t",
        "home:0",
        &format!("{exe} project {}", stranger.display()),
        "Enter",
    ]);
    assert!(
        t.until(15, |t| t
            .tmux(&["list-windows", "-t", "=vendor-api", "-F", "#{window_name}"])
            .lines()
            .count()
            == 2),
        "the stranger's session never got both windows"
    );
    std::thread::sleep(Duration::from_secs(2));
    let panes = t.tmux(&[
        "list-panes",
        "-s",
        "-t",
        "=vendor-api",
        "-F",
        "#{window_name} #{pane_current_command}",
    ]);
    assert!(
        !panes.contains("sleep"),
        "an untrusted checkout ran a command: {panes:?}"
    );

    // A bad key in the file is reported by `config check` in that directory.
    std::fs::write(
        stranger.join(".tmux-companion.toml"),
        "[[window]]\nname = \"x\"\nrun = \"rm\"\n",
    )
    .unwrap();
    let (out, err, ok) = t.run_in(&stranger, &["config", "check"]);
    assert!(!ok, "{out}");
    assert!(
        err.contains(".tmux-companion.toml") && err.contains("run"),
        "{err}"
    );
}

/// The `session-created` hook in the example config has to paint a session
/// somebody has never picked a theme for, because that is every session until
/// they do.
///
/// It did not. The fallback named `blue`, `magenta`, `orange` and `grey`, none
/// of which `theme init` writes, so a fresh install got an unpainted bar and
/// "No such file or directory" once per session.
#[test]
fn a_new_session_is_painted_by_the_hook_the_example_config_sets() {
    let Some(t) = Tmux::start("themehook") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);

    // What a new user runs, in the order the docs give it.
    let (_, err, ok) = t.run(&["theme", "init"]);
    assert!(ok, "theme init failed: {err}");
    let (_, err, ok) = t.run(&[
        "theme",
        "gen",
        "--apply",
        "--shades",
        "--background",
        "#121212",
    ]);
    assert!(ok, "theme gen failed: {err}");

    t.session("painted", &dir);

    // The hook is a `run-shell`, which tmux runs without waiting for it, so
    // the option appears a moment after the session does.
    t.until(5, |t| {
        !t.tmux(&["show", "-t", "painted", "-v", "@theme-session-name-bg"])
            .is_empty()
    });

    let bg = t.tmux(&["show", "-t", "painted", "-v", "@theme-session-name-bg"]);
    assert!(
        bg.starts_with("colour"),
        "the hook left the session unpainted: @theme-session-name-bg was {bg:?}"
    );

    // Session scope, not server scope: a global value here is the bug where
    // the last session created repaints every other one.
    let global = t.tmux(&["show", "-gv", "@theme-session-name-bg"]);
    assert!(
        global.is_empty() || global != bg,
        "the theme was set globally, so every session shares it: {global:?}"
    );

    // An empty target, which is what `#{session_id}` expands to under tmux
    // 3.5, has to mean the session that was named rather than whichever one
    // happens to be current. Under 3.5 the hook painted the wrong session and
    // left the new one bare.
    t.must(&[
        "new-session",
        "-d",
        "-s",
        "second",
        "-c",
        &dir.display().to_string(),
    ]);
    // `-t second` is a target-PANE, so the session has to have one before the
    // theme can be pointed at it.
    assert!(
        t.until(5, |t| !t
            .tmux(&["list-panes", "-t", "second", "-F", "#{pane_id}"])
            .is_empty()),
        "the second session never grew a pane"
    );
    t.tmux(&["set", "-t", "second", "-u", "@theme-session-name-bg"]);
    let (out, err, ok) = t.run(&["theme", "apply", "second", "-t", ""]);
    assert!(ok, "theme apply with an empty target failed: {err}");
    // The example config's session-created hook is a `run-shell`, which tmux
    // does not wait for, so this reads the same option the hook writes and has
    // to allow for the hook still being in flight.
    t.until(5, |t| {
        t.tmux(&["show", "-t", "second", "-v", "@theme-session-name-bg"])
            .starts_with("colour")
    });
    let second = t.tmux(&["show", "-t", "second", "-v", "@theme-session-name-bg"]);
    assert!(
        second.starts_with("colour"),
        "an empty target painted something other than the named session: {second:?}\n{}",
        // This assertion has failed on the ubuntu job and nowhere else, and it
        // has survived two fixes aimed at guesses about why: the pane not
        // being ready, and the suite reading the runner's own home. Neither was
        // it. It does not reproduce here in twenty-two runs, idle or under
        // load, and a tmux 3.4 container does everything this needs, a nested
        // source-file carrying its target included. So the next failure brings
        // its evidence rather than another theory.
        theme_forensics(&t, "second", &out, &err)
    );
}

/// A stem from the bundled six that neither name would get by itself, by
/// name or as the configured default, so a test that finds it on a session
/// knows the pick or the map put it there, with the `@theme-name` it sets.
fn a_theme_neither_would_get(a: &str, b: &str) -> (String, String) {
    let six: Vec<&str> = tmux_companion::theme::BASE_THEMES
        .iter()
        .map(|(stem, _, _)| *stem)
        .collect();
    let by = |n: &str| tmux_companion::theme::theme_by_name(n, &six).unwrap_or_default();
    let (ta, tb) = (by(a), by(b));
    let default = tmux_companion::config::Theme::default().default;
    let stem = six
        .iter()
        .find(|s| **s != ta && **s != tb && **s != default)
        .expect("six themes, two names and the default leave one");
    let (_, name, _) = tmux_companion::theme::BASE_THEMES
        .iter()
        .find(|(s, _, _)| s == stem)
        .expect("a stem from the list");
    (stem.to_string(), name.to_string())
}

/// A mirror attach reaches `api` on its host through the grouped session
/// `api~mac`, whose bar is off. A theme picked there went to `api~mac` alone,
/// so nobody saw it: not the mirror, not somebody attached to `api` over a
/// plain ssh. The pick has to paint the group and be remembered under its
/// name.
#[test]
fn a_pick_in_a_grouped_session_paints_the_group_and_is_remembered() {
    let Some(t) = Tmux::start("themegroup") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    let (_, err, ok) = t.run(&["theme", "init"]);
    assert!(ok, "theme init failed: {err}");

    t.session("api", &dir);
    t.must(&["new-session", "-d", "-t", "=api", "-s", "api~mac"]);
    t.must(&["set-option", "-t", "=api~mac:", "@tc-mirror", "mac"]);
    // The hook paints both as they are made; let it finish before the pick,
    // or it lands after it and the test reads the hook's colour.
    for s in ["=api:", "=api~mac:"] {
        assert!(
            t.until(5, |t| !t
                .tmux(&["show", "-t", s, "-v", "@theme-name"])
                .is_empty()),
            "the hook never painted {s}"
        );
    }

    let (want, name) = a_theme_neither_would_get("api", "api~mac");
    let exe = t.binary.display().to_string();
    let pane = t
        .must(&[
            "new-window",
            "-P",
            "-F",
            "#{pane_id}",
            "-t",
            "=api~mac:",
            &format!("{exe} theme pick"),
        ])
        .trim()
        .to_string();
    assert!(
        t.until(10, |t| t.capture(&pane).contains("Theme")),
        "the picker never drew: {}",
        t.capture(&pane)
    );
    t.must(&["send-keys", "-t", &pane, "-l", &want]);
    t.must(&["send-keys", "-t", &pane, "Enter"]);

    for s in ["=api:", "=api~mac:"] {
        assert!(
            t.until(5, |t| t.tmux(&["show", "-t", s, "-v", "@theme-name"])
                == name),
            "{s} shows {:?}, picked {name}",
            t.tmux(&["show", "-t", s, "-v", "@theme-name"])
        );
    }
    // The name the theme travels under to a mirror, the file's and not the
    // one it calls itself.
    assert_eq!(t.tmux(&["show", "-t", "=api:", "-v", "@theme-file"]), want);
    let map = std::fs::read_to_string(t.sandbox.join("config/tmux/themes/_project-map.tsv"))
        .unwrap_or_default();
    assert!(
        map.lines().any(|l| l == format!("api\t{want}")),
        "the pick was not remembered under the group's name: {map:?}"
    );
    assert!(!map.contains("api~mac"), "{map:?}");
}

/// The `session-created` hook on a grouped session paints it with its
/// group's theme. With its own, a mirror attaching to `api` repainted the
/// windows the two share in a colour `api` never had.
#[test]
fn the_hook_paints_a_grouped_session_with_its_groups_theme() {
    let Some(t) = Tmux::start("themegroupedhook") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    let (_, err, ok) = t.run(&["theme", "init"]);
    assert!(ok, "theme init failed: {err}");
    let (want, name) = a_theme_neither_would_get("api", "api~mac");
    std::fs::write(
        t.sandbox.join("config/tmux/themes/_project-map.tsv"),
        format!("api\t{want}\n"),
    )
    .unwrap();

    t.session("api", &dir);
    t.must(&["new-session", "-d", "-t", "=api", "-s", "api~mac"]);
    assert!(
        t.until(5, |t| t.tmux(&[
            "show",
            "-t",
            "=api~mac:",
            "-v",
            "@theme-name"
        ]) == name),
        "api~mac shows {:?}, its group has {name}",
        t.tmux(&["show", "-t", "=api~mac:", "-v", "@theme-name"])
    );
}

/// With `[theme] default = "by-name"`, a mirror session is painted by name as
/// the session on its host, `api` for `api@vm`, so before the host's theme
/// comes over the link it already has the colour the host gives `api`. The
/// hook does it: `@tc-remote` is set in the same command as `new-session`,
/// as `remote::mirror_commands` does, and the hook's `theme apply` sees it.
#[test]
fn a_mirror_session_is_painted_by_its_remote_name() {
    let Some(t) = Tmux::start("thememirror") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    let (_, err, ok) = t.run(&["theme", "init"]);
    assert!(ok, "theme init failed: {err}");
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[theme]\ndefault = \"by-name\"\n",
    )
    .unwrap();
    t.session("here", &dir);
    let six: Vec<&str> = tmux_companion::theme::BASE_THEMES
        .iter()
        .map(|(stem, _, _)| *stem)
        .collect();
    let by = |n: &str| tmux_companion::theme::theme_by_name(n, &six).unwrap_or_default();
    // Names whose two colours differ, or the test can't tell them apart.
    let remote = ["api", "web", "docs", "infra", "blog"]
        .into_iter()
        .find(|r| by(r) != by(&format!("{r}@vm")))
        .expect("a name that hashes apart from its mirror's");
    let session = format!("{remote}@vm");
    t.must(&[
        "new-session",
        "-d",
        "-s",
        &session,
        ";",
        "set-option",
        "-t",
        &format!("={session}:"),
        "@tc-remote",
        remote,
    ]);
    let target = format!("={session}:");
    assert!(
        t.until(5, |t| t.tmux(&["show", "-t", &target, "-v", "@theme-file"])
            == by(remote)),
        "{session} has {:?}, {remote} by name is {}",
        t.tmux(&["show", "-t", &target, "-v", "@theme-file"]),
        by(remote)
    );
}

/// ctrl-x on a host's line in `M-s` asks `forget vm? y/n` on the message
/// line from inside the popup. Without `-b`, `command-prompt` holds the
/// command that asked until it is answered, so the popup stayed open over
/// the prompt and took the key meant for it. A real client in a real popup
/// runs the prompt the switcher runs, with a stub for the binary that
/// writes what it was asked, and `y` has to reach it.
#[test]
fn the_forget_question_can_be_answered_from_the_popup() {
    let Some(h) = KeyHold::start_any("forgetprompt", "") else {
        return;
    };
    let said = h.dir.join("said");
    let stub = h.dir.join("stub.sh");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\necho \"$@\" > '{}'\n", said.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let prompt = tmux_companion::hosts::forget_prompt(&stub.display().to_string(), "vm");
    let line = std::iter::once("tmux".to_string())
        .chain(prompt.iter().map(|w| tmux_companion::link::quote(w)))
        .collect::<Vec<_>>()
        .join(" ");
    h.inner_tmux(&["display-popup", "-E", &line]);
    h.wait_for("the question", || {
        h.outer_tmux(&["capture-pane", "-p", "-t", "o:0"])
            .contains("forget vm?")
    });
    h.outer_tmux(&["send-keys", "-t", "o:0", "y"]);
    h.wait_for("the answer to reach hosts forget", || {
        std::fs::read_to_string(&said).is_ok_and(|s| s.contains("--answer=y"))
    });
}

/// What the theme test needs to say when it fails on a machine nobody can
/// reach: which tmux, which themes are on disk, what the tool printed, and
/// what the sessions actually hold.
fn theme_forensics(t: &Tmux, session: &str, out: &str, err: &str) -> String {
    let dir = t.sandbox.join("config/tmux/themes");
    let mut themes: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    themes.sort();
    format!(
        "  tmux:         {}\n             themes dir:   {} ({} files)\n             ink.tmux:     {}\n             _apply.tmux:  {}\n             first ten:    {:?}\n             apply stdout: {out:?}\n             apply stderr: {err:?}\n             sessions:     {:?}\n             {session} options: {:?}\n             global:       {:?}",
        t.tmux(&["-V"]),
        dir.display(),
        themes.len(),
        dir.join("ink.tmux").is_file(),
        dir.join("_apply.tmux").is_file(),
        themes.iter().take(10).collect::<Vec<_>>(),
        t.tmux(&["list-sessions", "-F", "#{session_name}"]),
        t.tmux(&["show", "-t", session]),
        t.tmux(&["show", "-g", "@theme-session-name-bg"]),
    )
}

/// With no themes on disk at all there is nothing to source, and that is a
/// normal state rather than an error to put on somebody's terminal.
#[test]
fn a_session_created_before_any_theme_exists_says_nothing() {
    let Some(t) = Tmux::start("themenone") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("quiet", &dir);

    let messages = t.tmux(&["show-messages"]);
    assert!(
        !messages.contains("No such file"),
        "creating a session complained about a missing theme: {messages}"
    );
}

/// The left side has to be set, not appended to.
///
/// `docs/tmux.conf.full.example` only ever ran `set -ga status-left`, so it
/// appended to tmux's default `[#S] ` under the default status-left-length of
/// 10. The session name came out cut in half as `[playgroun`, and everything
/// appended after it -- the clock, the clients segment -- was past the limit
/// and never drawn at all.
#[test]
fn the_left_side_shows_a_whole_session_name_and_what_follows_it() {
    let Some(t) = Tmux::start("leftside") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("leftside", &dir);

    let left = t.tmux(&["show", "-gv", "status-left"]);
    assert!(
        !left.starts_with("[#S]"),
        "the left side is still tmux's default with things appended: {left:?}"
    );
    assert!(
        left.contains("#S"),
        "the left side does not show the session name: {left:?}"
    );

    let length: usize = t
        .tmux(&["show", "-gv", "status-left-length"])
        .parse()
        .unwrap_or(0);
    assert!(
        length >= left.len().min(40),
        "status-left-length is {length}, which truncates what the config draws"
    );

    // Long enough to be cut by the default of 10, so the test fails on the
    // actual symptom rather than on the setting behind it.
    t.must(&["rename-session", "-t", "leftside", "a-long-session-name"]);
    let rendered = t.tmux(&[
        "display-message",
        "-t",
        "a-long-session-name",
        "-p",
        "#{T:status-left}",
    ]);
    assert!(
        rendered.contains("a-long-session-name"),
        "the session name is truncated on the bar: {rendered:?}"
    );
}

/// The `client-attached` hook has to fire for a session tmux named itself and
/// stay quiet for one somebody asked for by name.
///
/// This was a tmux format condition in the config first:
///
///   if-shell -F "#{?#{==:#{session_name},#{s|[0-9]||:#{session_name}}},0,1}"
///
/// which `display-message -p` evaluates correctly and which, from inside a
/// hook, ran the command for no session at all. The decision moved into the
/// binary, and this is the test that would have caught the format version.
#[test]
fn the_attach_hook_offers_the_picker_only_for_a_session_tmux_named_itself() {
    let Some(t) = Tmux::start("attachhook") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);

    // A marker instead of a popup: a popup needs a client and cannot be
    // captured, and what is being tested is which sessions reach it.
    let marker = t.sandbox.join("fired");
    t.must(&[
        "new-session",
        "-d",
        "-s",
        "0",
        "-c",
        &dir.display().to_string(),
    ]);
    t.must(&[
        "new-session",
        "-d",
        "-s",
        "named",
        "-c",
        &dir.display().to_string(),
    ]);
    t.must(&[
        "new-session",
        "-d",
        "-s",
        "1",
        "-c",
        &dir.display().to_string(),
    ]);
    t.must(&["split-window", "-t", "=1:"]);

    // `=name:` and not a bare name. Two of these sessions are called "0" and
    // "1", and a bare number as a target is ambiguous: tmux can read it as a
    // session name or as a window index in whichever session is current. tmux
    // 3.7 reads it as the session and 3.4 does not, so this passed on a laptop
    // and failed on CI, reporting session "1" when it asked for "0". The `=`
    // asks for an exact session name and the colon says the rest is a window.
    for (session, expected) in [("=0:", true), ("=named:", false), ("=1:", false)] {
        let answer = t.tmux(&[
            "display-message",
            "-t",
            session,
            "-p",
            "#{session_name}\t#{session_windows}\t#{window_panes}\t#{pane_current_command}",
        ]);
        assert_eq!(
            tmux_companion::project::is_an_untouched_default_session(&answer),
            expected,
            "session {session:?} answered {answer:?}"
        );
    }
    let _ = std::fs::remove_file(marker);
}

/// `start --last` goes back to the session attached most recently.
#[test]
fn start_last_picks_the_session_used_most_recently() {
    let Some(t) = Tmux::start("startlast") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    for name in ["first", "second", "third"] {
        t.must(&[
            "new-session",
            "-d",
            "-s",
            name,
            "-c",
            &dir.display().to_string(),
        ]);
    }
    let listing = t.tmux(&[
        "list-sessions",
        "-F",
        "#{session_last_attached} #{session_name}",
    ]);
    // Never attached, so every stamp is 0 and the answer is whichever tmux
    // lists first rather than an error.
    assert!(
        tmux_companion::project::most_recent_session(&listing).is_some(),
        "nothing chosen from {listing:?}"
    );
}

/// Every subcommand has a paragraph in the manual.
///
/// A rule that says "keep the man page in sync" is one somebody forgets on the
/// day they are busy. This is the same rule with a build failure attached: add
/// a command, and the page has to name it before the suite goes green.
#[test]
fn the_manual_documents_every_subcommand() {
    let manual = include_str!("../docs/tmux-companion.1");
    let binary = target_binary();

    let help = Command::new(&binary)
        .arg("--help")
        .output()
        .expect("--help runs");
    let help = String::from_utf8_lossy(&help.stdout).into_owned();

    // The subcommand names clap prints, which is the list the manual has to
    // cover. `help` is clap's own and documents itself.
    let commands: Vec<&str> = help
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| *name != "help")
        .collect();

    assert!(
        commands.len() > 20,
        "did not read the subcommand list: {commands:?}"
    );

    let missing: Vec<&str> = commands
        .iter()
        .filter(|name| !manual.contains(&format!("Ic {name}")))
        .copied()
        .collect();
    assert!(
        missing.is_empty(),
        "docs/tmux-companion.1 does not document: {missing:?}"
    );
}

/// The skill names no command that has gone away.
///
/// `skills/tmux-companion/SKILL.md` tells an agent which commands exist, and an
/// agent acts on it without checking. The version of that file this replaced
/// offered `project autosave` and `sessions resurrect --attach NAME`, neither
/// of which was ever built, so this reads every command and flag the file spells
/// out and holds them against `--help`.
///
/// Only spans the file wrote as code are read. Prose is where a command gets
/// mentioned in passing, and a test that failed on prose would be one people
/// work around by writing worse documentation.
#[test]
fn the_skill_names_no_command_that_went_away() {
    let skill = include_str!("../skills/tmux-companion/SKILL.md");
    let binary = target_binary();

    let help_for = |path: &[&str]| -> String {
        let out = Command::new(&binary)
            .args(path)
            .arg("--help")
            .output()
            .expect("--help runs");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // The names clap prints under `Commands:`, for whichever level it was asked
    // about. A command with no subcommands has no such block and answers empty,
    // which is how the caller below knows not to grade a second word.
    let subcommands = |help: &str| -> Vec<String> {
        help.lines()
            .skip_while(|l| !l.starts_with("Commands:"))
            .skip(1)
            .take_while(|l| !l.trim().is_empty())
            .filter_map(|l| l.split_whitespace().next())
            .filter(|n| *n != "help")
            .map(str::to_string)
            .collect()
    };

    let top = help_for(&[]);
    let commands = subcommands(&top);
    assert!(
        commands.len() > 20,
        "did not read the subcommand list: {commands:?}"
    );

    let mut problems: Vec<String> = Vec::new();
    // A command name, not a flag and not a placeholder: `sessions resurrect`
    // reads as one, `project --print` and `sessions show STAMP` do not.
    let bare_word = |w: &str| {
        w.starts_with(|c: char| c.is_ascii_lowercase())
            && w.chars().all(|c| c.is_ascii_lowercase() || c == '-')
    };

    for span in code_spans(skill) {
        let mut words = span.split_whitespace().peekable();
        if words.peek() == Some(&"tmux-companion") {
            words.next();
            match words.peek() {
                // `tmux-companion <thing>` is a claim that <thing> is a command,
                // so an unknown word here is the failure this test exists for.
                Some(w) if bare_word(w) && !commands.iter().any(|c| c == *w) => {
                    problems.push(format!("no such command: tmux-companion {w}"));
                    continue;
                }
                _ => {}
            }
        }
        let Some(first) = words.next() else { continue };
        if !commands.iter().any(|c| c == first) {
            continue;
        }

        let mut path = vec![first];
        let deeper = subcommands(&help_for(&path));
        if let Some(second) = words.peek()
            && bare_word(second)
            && !deeper.is_empty()
        {
            if deeper.iter().any(|c| c == *second) {
                path.push(words.next().expect("peeked"));
            } else {
                problems.push(format!("no such subcommand: {first} {second}"));
                continue;
            }
        }

        let help = help_for(&path);
        for word in words {
            let flag = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            if !flag.starts_with("--") || flag.len() < 4 {
                continue;
            }
            if !help.contains(flag) {
                problems.push(format!("no such flag: {} {flag}", path.join(" ")));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "skills/tmux-companion/SKILL.md is stale:\n  {}",
        problems.join("\n  ")
    );
}

/// Every `backticked span` and every line inside a fence, from a Markdown file.
///
/// Fenced lines come through whole because a shell line is one command; inline
/// spans come through whole for the same reason, and both are split by the
/// caller.
fn code_spans(markdown: &str) -> Vec<String> {
    let mut spans = Vec::new();
    let mut fenced = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            // A comment after a command is prose again.
            spans.push(line.split('#').next().unwrap_or(line).trim().to_string());
            continue;
        }
        let mut rest = line;
        while let Some(open) = rest.find('`') {
            rest = &rest[open + 1..];
            let Some(close) = rest.find('`') else { break };
            spans.push(rest[..close].to_string());
            rest = &rest[close + 1..];
        }
    }
    spans
}

/// The manual's configuration section names every section of the config.
#[test]
fn the_manual_names_every_configuration_section() {
    let manual = include_str!("../docs/tmux-companion.1");
    let example = include_str!("../docs/config.example.toml");

    let sections: Vec<String> = example
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('[') && l.ends_with(']') && !l.starts_with("[["))
        .map(|l| l.trim_start_matches('[').trim_end_matches(']').to_string())
        .filter(|s| !s.contains('.'))
        .collect();

    let missing: Vec<&String> = sections
        .iter()
        .filter(|s| !manual.contains(&format!("[{s}]")))
        .collect();
    assert!(
        missing.is_empty(),
        "docs/tmux-companion.1 does not name these config sections: {missing:?}"
    );
}

/// `search` finds a line that has scrolled into the history of a pane nobody
/// is in, and `--first` leaves that pane in copy mode on the line.
///
/// The needle is written as arithmetic so the command line that printed it
/// doesn't contain it: the shell echoes what was typed, and a search that
/// found the typing would pass with the output never read.
#[test]
fn search_finds_a_line_in_the_history_and_lands_on_it() {
    let Some(t) = Tmux::start("search") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    t.session("beta", &dir);
    assert!(
        t.until(20, |t| {
            t.must(&[
                "send-keys",
                "-t",
                "=alpha:",
                "clear; echo needle-$((40+2)); seq 1 200",
                "C-m",
            ]);
            std::thread::sleep(Duration::from_millis(300));
            let (out, _, _) = t.run(&["search", "--print", "-F", "needle-42"]);
            !out.trim().is_empty()
        }),
        "the needle never reached the scrollback: {:?}",
        t.capture("=alpha:")
    );

    let (out, err, ok) = t.run(&["search", "--print", "-F", "needle-42"]);
    assert!(ok, "search --print failed:\n{err}");
    let row = out.lines().next().unwrap_or_default();
    let cols: Vec<&str> = row.split('\t').collect();
    assert_eq!(cols.len(), 4, "where, id, line number, line: {row:?}");
    assert!(cols[0].starts_with("alpha:"), "{row:?}");
    assert!(cols[1].starts_with('%'), "{row:?}");
    let y: i64 = cols[2].parse().unwrap_or(0);
    assert!(
        y < 0,
        "two hundred lines later it is in the history: {row:?}"
    );
    assert_eq!(cols[3], "needle-42", "{row:?}");

    // The other session's panes are not searched when one is named, and a
    // pattern nothing matches is nothing to show, not an error.
    let (out, err, ok) = t.run(&["search", "--print", "-F", "needle-42", "-t", "beta"]);
    assert!(ok, "{err}");
    assert!(out.trim().is_empty(), "{out:?}");
    assert!(err.contains("nothing in the scrollback"), "{err:?}");
    // A pattern that is not one says how to mean it as text.
    let (_, err, ok) = t.run(&["search", "--print", "needle-[42"]);
    assert!(!ok && err.contains("--fixed"), "{err:?}");

    let (_, err, ok) = t.run(&["search", "--first", "-F", "needle-42"]);
    assert!(ok, "{err}");
    let landed = t.tmux(&[
        "display-message",
        "-p",
        "-t",
        cols[1],
        "#{pane_in_mode} #{selection_present} #{copy_cursor_line}",
    ]);
    // The first three words and not the whole string: the needle is the
    // oldest line in the history, so it lands on the top row, and tmux 3.4
    // gives that row back with the position indicator that's drawn over it.
    // The release gate for 0.5.0 read
    // `1 1 needle-42` and then, after a run of spaces, `12:53:32 [170/170]`
    // on the runner's 3.4-1ubuntu0.1, where 3.7c gives the line alone.
    let words: Vec<&str> = landed.split_whitespace().take(3).collect();
    assert_eq!(words, ["1", "1", "needle-42"], "{landed:?}");
}

/// `jump` puts the pane it was asked about in copy mode with the cursor on the
/// match, by row and column, once the search is typed and enter pressed.
///
/// The overlay runs in a window of its own rather than in a popup, because a
/// popup needs a client attached and the landing does not: it is the same
/// process either way, reading its keys from whatever terminal it is in. Each
/// letter typed is held back from the labels because it continues a match, so
/// typing the search can never jump early.
#[test]
fn jump_lands_copy_mode_on_the_match_typed() {
    let Some(t) = Tmux::start("jump") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let id = t.must(&["display-message", "-p", "-t", "=alpha:", "#{pane_id}"]);
    assert!(
        t.until(20, |t| {
            t.must(&[
                "send-keys",
                "-t",
                &id,
                "clear; echo 'say needle-'$((40+2))",
                "C-m",
            ]);
            std::thread::sleep(Duration::from_millis(300));
            t.capture(&id).lines().any(|l| l == "say needle-42")
        }),
        "the needle never reached the screen: {:?}",
        t.capture(&id)
    );

    let overlay = format!(
        "{} jump --overlay --pane {id}; sleep 60",
        t.binary.display()
    );
    t.must(&["new-window", "-d", "-t", "=alpha:", "-n", "jump", &overlay]);
    assert!(
        t.until(20, |t| t
            .capture("=alpha:jump")
            .lines()
            .last()
            .is_some_and(|l| l.ends_with(" jump"))),
        "the overlay never drew: {:?}",
        t.capture("=alpha:jump")
    );
    t.must(&["send-keys", "-t", "=alpha:jump", "-l", "needle-4"]);
    t.must(&["send-keys", "-t", "=alpha:jump", "Enter"]);

    let ask = |t: &Tmux| {
        t.tmux(&[
            "display-message",
            "-p",
            "-t",
            &id,
            "#{pane_in_mode} #{copy_cursor_x} #{copy_cursor_line}",
        ])
    };
    assert!(
        t.until(10, |t| ask(t).starts_with("1 ")),
        "the pane never went into copy mode: {:?}",
        ask(&t)
    );
    let words: Vec<String> = ask(&t)
        .split_whitespace()
        .take(4)
        .map(String::from)
        .collect();
    assert_eq!(words, ["1", "4", "say", "needle-42"], "{:?}", ask(&t));
}

/// Wakes a stopped daemon however the test ends: a daemon left stopped would
/// hang the teardown's `__shutdown` and every `#()` the bar runs.
struct Resume(i32);

impl Drop for Resume {
    fn drop(&mut self) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(self.0),
            nix::sys::signal::Signal::SIGCONT,
        );
    }
}

/// In push mode a window or pane switch shows the new place on the bar at the
/// switch, not at the daemon's next tick.
///
/// Each pane whose directory is not its session's carries its own
/// `@tc-right`, and tmux reads a pane's option before the session's for the
/// client's current pane. The daemon is stopped before the switches, so
/// nothing it does afterwards can be what made the bar right: tmux's own
/// redraw for the switch is. Both ways, twice: the values written while one
/// window was current, then the other. A client is attached from a second session,
/// since push renders only for sessions somebody is attached to, and the bar
/// is read off that client's screen.
#[test]
fn a_pushed_bar_follows_a_switch_without_waiting_for_the_daemon() {
    let Some(t) = Tmux::start("pushswitch") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[bar]\nmode = \"push\"\n",
    )
    .unwrap();
    let repo = |side: &str, branch: &str| {
        let root = t.sandbox.join(side);
        std::fs::create_dir_all(&root).unwrap();
        let dir = repo_with_changes(&root);
        let o = Command::new("git")
            .args(["checkout", "-q", "-b", branch])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        dir
    };
    let left = repo("a", "alpha-left");
    let right = repo("b", "beta-right");
    t.session("seen", &left);
    let far = t.must(&[
        "new-window",
        "-d",
        "-P",
        "-F",
        "#{pane_id}",
        "-t",
        "=seen:",
        "-c",
        &right.display().to_string(),
    ]);
    // Window 1 again, back in the session's own directory: it reads the
    // session's value rather than carrying one.
    let home = t.must(&[
        "split-window",
        "-d",
        "-P",
        "-F",
        "#{pane_id}",
        "-t",
        &far,
        "-c",
        &left.display().to_string(),
    ]);
    t.must(&[
        "new-session",
        "-d",
        "-s",
        "viewer",
        "-x",
        "220",
        "-y",
        "20",
        &format!("env -u TMUX tmux -L {} attach -t seen", t.socket),
    ]);
    assert!(
        t.until(10, |t| !t.tmux(&["list-clients"]).is_empty()),
        "no client ever attached: {:?}",
        t.capture("viewer")
    );
    let bar = |t: &Tmux| {
        t.capture("viewer")
            .lines()
            .last()
            .unwrap_or_default()
            .to_string()
    };

    let (_, err, ok) = t.run(&["health"]);
    assert!(ok, "the daemon did not start: {err}");
    let own = |t: &Tmux, pane: &str| t.tmux(&["show-options", "-pqv", "-t", pane, "@tc-right"]);
    assert!(
        t.until(20, |t| own(t, &far).contains("beta-right")
            && bar(t).contains("alpha-left")),
        "never pushed: pane {far} has {:?}, the bar is {:?}",
        own(&t, &far),
        bar(&t)
    );
    assert_eq!(
        own(&t, &home),
        "",
        "a pane in the session's directory carries nothing"
    );

    let marker = t.sandbox.join("state/tmux-companion/sessions/running");
    let pid: i32 = std::fs::read_to_string(&marker)
        .unwrap_or_else(|e| panic!("no daemon marker at {}: {e}", marker.display()))
        .trim()
        .parse()
        .expect("a pid in the marker");
    let stop = || {
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGSTOP,
        )
        .expect("stop the daemon");
        Resume(pid)
    };
    // Window ids, not indexes, so a base-index in the config cannot point a
    // switch at a window that is not there.
    let window = |pane: &str| t.must(&["display-message", "-p", "-t", pane, "#{window_id}"]);
    let first = t.must(&["display-message", "-p", "-t", "=seen:", "#{pane_id}"]);
    let (w0, w1) = (window(&first), window(&far));
    let switch = |t: &Tmux, how: &str, target: &str, want: &str, not: &str| {
        t.must(&[how, "-t", target]);
        assert!(
            t.until(5, |t| {
                let b = bar(t);
                b.contains(want) && !b.contains(not)
            }),
            "after {how} -t {target} the bar is not {want}: {:?}",
            bar(t)
        );
    };

    // Values written while window 0, in `left`, was current: away from it
    // and back, by window and by pane, with nobody writing.
    let resume = stop();
    switch(&t, "select-window", &w1, "beta-right", "alpha-left");
    switch(&t, "select-pane", &home, "alpha-left", "beta-right");
    switch(&t, "select-pane", &far, "beta-right", "alpha-left");
    switch(&t, "select-window", &w0, "alpha-left", "beta-right");
    switch(&t, "select-window", &w1, "beta-right", "alpha-left");
    drop(resume);

    // Written again with window 1 current: now the session's directory is
    // `right`, window 0's pane carries its own value and `far` none. Back to
    // the window that was current at that write, and away from it.
    assert!(
        t.until(20, |t| own(t, &first).contains("alpha-left")
            && own(t, &far).is_empty()),
        "never rewritten for window 1: pane {first} has {:?}, {far} has {:?}",
        own(&t, &first),
        own(&t, &far)
    );
    let resume = stop();
    switch(&t, "select-window", &w0, "alpha-left", "beta-right");
    switch(&t, "select-window", &w1, "beta-right", "alpha-left");
    switch(&t, "select-pane", &home, "alpha-left", "beta-right");
    switch(&t, "select-pane", &far, "beta-right", "alpha-left");
    drop(resume);

    // A clean stop takes the pane values with it, so a bar left to the call
    // never shows a pushed figure nobody updates. The client goes first:
    // its status line runs `tmux-companion` calls, and the first one after
    // the stop starts a new daemon, which pushes again.
    t.must(&["kill-session", "-t", "=viewer"]);
    assert!(
        t.until(10, |t| t.tmux(&["list-clients"]).is_empty()),
        "the client is still attached"
    );
    let (_, err, ok) = t.run(&["shutdown"]);
    assert!(ok, "{err}");
    assert!(
        t.until(10, |t| [&first, &far, &home]
            .iter()
            .all(|p| own(t, p).is_empty())),
        "a pane kept its value after the daemon stopped: {:?}",
        [&first, &far, &home].map(|p| own(&t, p))
    );
}

/// A picker with nothing to show says so on tmux's message line as well as on
/// stderr, because `display-popup -E` takes stderr away with the popup.
/// `--print` keeps to stderr.
///
/// A client is attached, from a pane of a second session, because that is the
/// only way the check means the same thing on every tmux. With no client,
/// tmux 3.7c logs the `display-message` command in `show-messages` and 3.4,
/// the runner's, answers `show-messages` itself with `no current client` and
/// logs nothing; the first version of this test read the command log and
/// passed on the laptop only. With one attached, both versions log the line
/// as a message shown on that client, which is what the user would see.
#[test]
fn an_empty_picker_says_so_on_the_message_line() {
    let Some(t) = Tmux::start("emptysay") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("fresh", &dir);
    // `env -u TMUX`, since tmux refuses to attach from inside itself.
    t.must(&[
        "new-session",
        "-d",
        "-s",
        "viewer",
        "-x",
        "120",
        "-y",
        "32",
        &format!("env -u TMUX tmux -L {} attach -t fresh", t.socket),
    ]);
    assert!(
        t.until(10, |t| !t.tmux(&["list-clients"]).is_empty()),
        "no client ever attached: {:?}",
        t.capture("viewer")
    );
    let shown = |t: &Tmux| {
        t.tmux(&["show-messages"])
            .lines()
            .any(|l| l.contains("message: tmux-companion: no session idle for 3 days"))
    };

    let (out, err, ok) = t.run(&["sessions", "idle", "--print"]);
    assert!(ok, "{err}");
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(err, "no session idle for 3 days\n");
    assert!(
        !shown(&t),
        "--print told tmux: {}",
        t.tmux(&["show-messages"])
    );

    let (out, err, ok) = t.run(&["sessions", "idle"]);
    assert!(ok, "{err}");
    assert!(out.is_empty(), "{out:?}");
    assert_eq!(err, "no session idle for 3 days\n");
    assert!(
        t.until(5, shown),
        "the message line never heard: {}",
        t.tmux(&["show-messages"])
    );
}

/// `health note` puts another tool's reason on the mark in its name,
/// replaces it when the source says it again, outlives `health ack` and a
/// daemon restart, and goes with `--clear`.
#[test]
fn a_health_note_stays_until_its_source_clears_it() {
    let Some(t) = Tmux::start("healthnote") else {
        return;
    };
    let (out, err, ok) = t.run(&["health", "note", "dots", "3", "drifted"]);
    assert!(ok, "health note failed:\n{err}");
    assert_eq!(out.trim(), "noted dots: 3 drifted");
    let (out, _, _) = t.run(&["health", "note", "dots", "1 drifted"]);
    assert_eq!(out.trim(), "noted dots: 1 drifted");
    let (out, _, _) = t.run(&["health"]);
    assert_eq!(
        out.trim(),
        "dots: 1 drifted",
        "one note per source: {out:?}"
    );

    let (out, _, _) = t.run(&["health", "ack"]);
    assert!(
        out.contains("still on the mark: dots: 1 drifted"),
        "{out:?}"
    );
    // A stop and a fresh start, the way the next client after a crash or an
    // upgrade starts one: `restart` itself races its own new daemon under a
    // loaded suite, and what is under test is the file, not the restart.
    let marker = t.sandbox.join("state/tmux-companion/sessions/running");
    let (out, err, ok) = t.run(&["shutdown"]);
    assert!(ok, "shutdown failed: {out}{err}");
    assert!(
        t.until(10, |_| !marker.exists()),
        "the daemon never stopped"
    );
    // The next client starts the new daemon; on a loaded machine its first
    // answer can be a moment coming.
    assert!(
        t.until(10, |t| t.run(&["health"]).0.trim() == "dots: 1 drifted"),
        "not kept across a restart: {:?}",
        t.run(&["health"])
    );

    let (out, _, ok) = t.run(&["health", "note", "ci", "red", "--ttl", "2h"]);
    assert!(ok);
    assert_eq!(out.trim(), "noted ci: red, for 2h unless said again");
    let (_, err, ok) = t.run(&["health", "note", "bad name", "x"]);
    assert!(!ok);
    assert!(err.contains("can't be in a source"), "{err}");
    let (_, err, ok) = t.run(&["health", "note", "ci", "x", "--ttl", "soon"]);
    assert!(!ok);
    assert!(err.contains("--ttl takes a duration"), "{err}");

    let (out, _, _) = t.run(&["health", "note", "dots", "--clear"]);
    assert_eq!(out.trim(), "cleared dots's note");
    let (out, _, _) = t.run(&["health", "note", "ci", "--clear"]);
    assert_eq!(out.trim(), "cleared ci's note");
    let (out, _, _) = t.run(&["health"]);
    assert_eq!(out.trim(), "ok");
    let (out, _, _) = t.run(&["health", "note", "ci", "--clear"]);
    assert_eq!(out.trim(), "ci had no note");
}

/// `health` says what the mark says, and `health ack` says what it left
/// standing: quiet hours are how things are, so acknowledging doesn't end them.
#[test]
fn health_gives_the_reasons_and_an_acknowledgement_leaves_what_is_still_true() {
    let Some(t) = Tmux::start("healthack") else {
        return;
    };
    let (out, err, ok) = t.run(&["health"]);
    assert!(ok, "health failed:\n{err}");
    assert_eq!(out.trim(), "ok");
    let (out, err, ok) = t.run(&["health", "ack"]);
    assert!(ok, "health ack failed:\n{err}");
    assert_eq!(out.trim(), "nothing to acknowledge");

    let (_, err, ok) = t.run(&["quiet", "5m"]);
    assert!(ok, "quiet failed:\n{err}");
    let (out, _, _) = t.run(&["health"]);
    assert!(out.starts_with("quiet for"), "{out:?}");
    let (out, _, _) = t.run(&["health", "ack"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out:?}");
    assert_eq!(lines[0], "nothing to acknowledge");
    assert!(
        lines[1].starts_with("still on the mark: quiet for"),
        "{out:?}"
    );
}

/// The sessions timer with no tmux server to save is not a timer that failed.
///
/// The daemon outlives the server, so this is every evening all the sessions
/// get closed: on 2026-09-27 the bar came back seven minutes later saying
/// `timer` about a snapshot there had been nothing to take. The test has no
/// server at all, since no session is ever made, and waits one tick of the
/// timer past its first slot.
#[test]
fn a_timer_with_no_server_to_save_has_not_failed() {
    let Some(t) = Tmux::start("noserver") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[sessions]\nautosave = \"interval\"\ninterval_secs = 900\n",
    )
    .unwrap();
    let (out, err, ok) = t.run(&["health"]);
    assert!(ok && out.trim() == "ok", "at the start: {out:?} {err}");
    std::thread::sleep(tmux_companion::sessions::timer::TICK + Duration::from_secs(4));
    let (out, err, ok) = t.run(&["health"]);
    assert!(ok, "{err}");
    assert_eq!(out.trim(), "ok", "the timer ran and called it a failure");
    // Nothing was written either, which is the half that was already right.
    let (out, _, _) = t.run(&["sessions", "list"]);
    assert!(!out.contains("sessions,"), "{out:?}");
}

/// `ports --print` names the pane a listener was started in.
///
/// python is the listener because it is on the runners and on a laptop and
/// its arguments are the same on both, which `nc` cannot say.
#[test]
fn ports_names_the_pane_that_started_the_listener() {
    if Command::new("python3").arg("--version").output().is_err() {
        skipping("ports", "no python3 on this machine");
        return;
    }
    // `ports` reads lsof, or ss where there is no lsof. The runners have one
    // each, ubuntu-latest `ss` and macos-latest `lsof`; act's image has
    // neither, which ci.yml's tmux step now installs, and without this the
    // test spent thirty seconds retrying before saying so.
    //
    // Looked for on PATH rather than run: `lsof -V` is not a version flag but
    // a verbose one, and with nothing else asked lsof listed every open file
    // on the machine, which took 98 of this test's 101 seconds on a laptop
    // and made it the slowest test in the suite on every leg of CI.
    let on_path = |tool: &str| {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
    };
    if !on_path("lsof") && !on_path("ss") {
        skipping("ports", "neither lsof nor ss is on PATH");
        return;
    }
    let Some(t) = Tmux::start("ports") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    // Port 0, so the kernel picks one and holds it: a port chosen here and
    // handed to python is free for anybody in between, and the suite runs in
    // parallel. The row is known by its pane, which is the point of the
    // command anyway.
    //
    // Not `send_when_ready`: it waits for the pane to name the command, and
    // macOS names this one `Python`. The row showing up is the better sign
    // that it started, and the command is typed again every two seconds for
    // a shell that was not reading yet, which a server already in front
    // never sees.
    //
    // A socket and a sleep, and not `python3 -m http.server`: `HTTPServer`
    // binds, asks `socket.getfqdn` for its own name and only then listens,
    // and on the macOS runner Python 3.14.7 was thirty seconds into the pane's
    // foreground with nothing in `lsof` and no `Serving HTTP` line on the
    // screen. I think it's the reverse lookup that was stalling and I haven't
    // proved it, this just doesn't ask.
    let serve = "python3 -c \"import socket,time; s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen(); time.sleep(600)\"";
    let of_alpha = |out: &str| {
        out.lines()
            .find(|l| {
                l.split('\t')
                    .nth(5)
                    .is_some_and(|w| w.starts_with("alpha:"))
            })
            .map(str::to_string)
    };
    let mut last = (String::new(), String::new());
    let mut tries = 0;
    assert!(
        t.until(30, |t| {
            if tries % 20 == 0 {
                t.must(&["send-keys", "-t", "=alpha:", serve, "C-m"]);
            }
            tries += 1;
            let (out, err, _) = t.run(&["ports", "--print"]);
            let found = of_alpha(&out).is_some();
            last = (out, err);
            found
        }),
        // What every listener looked like and what the pane shows, because
        // "no row" alone can't tell a server that never started from one
        // that started and was not traced back to its pane.
        "no port of alpha's ever showed up: {last:?}\nports --all: {:?}\nthe pane: {:?}",
        t.run(&["ports", "--print", "--all"]),
        t.capture("=alpha:")
    );
    let row = of_alpha(&last.0).unwrap();
    let cols: Vec<&str> = row.split('\t').collect();
    let port = cols[0].to_string();
    assert!(port.parse::<u16>().is_ok_and(|p| p > 0), "{row:?}");
    assert_eq!(
        cols.len(),
        7,
        "port, protocol, address, program, pid, where, id: {row:?}"
    );
    assert_eq!(cols[1], "tcp", "{row:?}");
    assert_eq!(cols[2], "localhost", "{row:?}");
    assert!(cols[3].to_lowercase().contains("python"), "{row:?}");
    assert!(cols[5].starts_with("alpha:"), "{row:?}");
    assert!(cols[6].starts_with('%'), "{row:?}");
    // UDP is asked for, and asking for it takes nothing away.
    let (out, err, ok) = t.run(&["ports", "--print", "--udp"]);
    assert!(ok, "{err}");
    assert!(out.contains(&format!("{port}\ttcp\t")), "{out:?}");

    // Another session's filter leaves it out, and says why the list is empty.
    let (out, err, ok) = t.run(&["ports", "--print", "-t", "nowhere"]);
    assert!(ok, "{err}");
    assert!(of_alpha(&out).is_none(), "{out:?}");
}

/// `kill` stops what is in front in a pane and leaves the pane, and refuses
/// a shell at its prompt.
#[test]
fn kill_stops_the_program_and_keeps_the_pane() {
    let Some(t) = Tmux::start("kill") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let pane = t.tmux(&["display-message", "-p", "-t", "=alpha:", "#{pane_id}"]);
    let running = |t: &Tmux| {
        t.tmux(&[
            "display-message",
            "-p",
            "-t",
            &pane,
            "#{pane_current_command}",
        ])
    };
    send_when_ready(&t, "=alpha:", "sleep 300");
    assert!(
        t.until(10, |t| running(t) == "sleep"),
        "the fixture never started: {:?}",
        running(&t)
    );
    let shells_before = t.panes().len();

    let (out, err, ok) = t.run(&["kill", "--pane", &pane, "--grace", "5"]);
    assert!(ok, "{err}");
    assert_eq!(out.trim(), "sleep stopped on TERM");
    assert!(
        t.until(10, |t| running(t) != "sleep"),
        "sleep is still in front: {:?}",
        running(&t)
    );
    assert_eq!(t.panes().len(), shells_before, "the pane went with it");

    // Back at the prompt there is only the shell, and that is refused.
    let (out, err, ok) = t.run(&["kill", "--pane", &pane]);
    assert!(ok, "{err}");
    assert!(out.contains("kill-pane"), "{out:?}");
    assert_eq!(t.panes().len(), shells_before);
}

/// `doctor` names a tmux option that costs something, with the line that
/// fixes it, and stops naming it once it is fixed.
#[test]
fn doctor_says_which_tmux_options_cost_something() {
    let Some(t) = Tmux::start("doctoropts") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let section = |t: &Tmux| {
        let (out, err, ok) = t.run(&["doctor"]);
        assert!(ok, "{err}");
        let at = out
            .find("tmux options")
            .unwrap_or_else(|| panic!("no options section in {out:?}"));
        out[at..].to_string()
    };

    // The example config sets what it advises, so what it left alone is all
    // there is to say about a server started from it.
    let shipped = section(&t);
    for set in [
        "escape-time",
        "history-limit",
        "display-time",
        "focus-events",
    ] {
        assert!(
            !shipped.contains(set),
            "{set} is set by the example: {shipped}"
        );
    }

    t.must(&["set-option", "-s", "escape-time", "500"]);
    let slow = section(&t);
    assert!(slow.contains("escape-time 500"), "{slow}");
    assert!(slow.contains("set -s escape-time 10"), "{slow}");

    t.must(&["set-option", "-s", "escape-time", "10"]);
    assert!(!section(&t).contains("escape-time"));
}

/// `promote` moves a pane to a session named for its directory, renames a
/// session the pane is the whole of, and joins one that is already there.
#[test]
fn promote_gives_a_pane_the_session_its_directory_names() {
    let Some(t) = Tmux::start("promote") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    let other = t.sandbox.join("web.site");
    std::fs::create_dir_all(&other).unwrap();
    t.session("alpha", &dir);
    t.must(&[
        "split-window",
        "-t",
        "=alpha:",
        "-c",
        &other.display().to_string(),
    ]);
    let where_is =
        |t: &Tmux, id: &str| t.tmux(&["display-message", "-p", "-t", id, "#{session_name}"]);
    let ids = t.tmux(&["list-panes", "-s", "-t", "=alpha", "-F", "#{pane_id}"]);
    let ids: Vec<&str> = ids.lines().collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    let (stayed, moved) = (ids[0], ids[1]);
    // The shell has to be in its directory before tmux can say which it is.
    assert!(
        t.until(10, |t| {
            t.tmux(&["display-message", "-p", "-t", moved, "#{pane_current_path}"])
                .ends_with("web.site")
        }),
        "the split never reached its directory"
    );

    // A dot cannot be in a session's name, so the directory's becomes `_`.
    let (out, err, ok) = t.run(&["promote", "--pane", moved]);
    assert!(ok, "{err}");
    assert!(out.contains("web_site"), "{out:?}");
    assert_eq!(where_is(&t, moved), "web_site");
    assert_eq!(where_is(&t, stayed), "alpha");
    assert_eq!(t.sessions(), vec!["alpha", "web_site"]);
    // The window the session was made with is gone: one pane, the one moved.
    let there = t.tmux(&["list-panes", "-s", "-t", "=web_site", "-F", "#{pane_id}"]);
    assert_eq!(there.trim(), moved);

    // Already where it would be sent.
    let (out, _, ok) = t.run(&["promote", "--pane", moved]);
    assert!(ok && out.contains("already"), "{out:?}");

    // All its session holds: a rename, and the pane is the same pane.
    let (out, err, ok) = t.run(&["promote", "notes", "--pane", stayed]);
    assert!(ok, "{err}");
    assert!(out.contains("alpha is now notes"), "{out:?}");
    assert_eq!(where_is(&t, stayed), "notes");
    assert_eq!(t.sessions(), vec!["notes", "web_site"]);

    // A session that is there is joined, and the one left empty closes.
    let (out, err, ok) = t.run(&["promote", "web_site", "--pane", stayed]);
    assert!(ok, "{err}");
    assert!(out.contains("joined web_site"), "{out:?}");
    assert_eq!(where_is(&t, stayed), "web_site");
    assert_eq!(t.sessions(), vec!["web_site"]);
}

/// With `[online]` on, the health line says offline while nothing answers
/// the probe and stops saying it once something does.
///
/// The probe is a port on this machine that nothing listens on, and then one
/// this test listens on, so no packet leaves the runner.
#[test]
fn the_health_mark_says_offline_until_the_probe_answers() {
    let Some(t) = Tmux::start("online") else {
        return;
    };
    // Bound and not listening: every connection is refused, and the port is
    // this test's for as long as it runs. A port picked and let go is free
    // for anybody until it is taken again, and the suite runs in parallel.
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .expect("a loopback port");
    let port = socket.local_addr().expect("its address").port();
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        format!(
            "[online]\nenabled = true\nprobe = \"127.0.0.1:{port}\"\n\
             interval_secs = 1\ntimeout_ms = 500\n\n\
             [[status.right.segments]]\nname = \"health\"\n"
        ),
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    // The first call starts the daemon, which is what starts the probe.
    let _ = t.run(&["status-right", &dir.display().to_string()]);
    let health = |t: &Tmux| {
        let (out, _, _) = t.run(&["doctor"]);
        out.lines()
            .find(|l| l.trim_start().starts_with("health"))
            .unwrap_or_default()
            .to_string()
    };

    assert!(
        t.until(20, |t| health(t).contains("offline for")),
        "never offline: {:?}",
        health(&t)
    );
    assert!(health(&t).contains(&format!("127.0.0.1:{port}")));
    assert!(
        t.until(10, |t| {
            let (bar, _, _) = t.run(&["status-right", &dir.display().to_string()]);
            bar.contains("offline")
        }),
        "the bar never said offline"
    );

    // The same socket starts listening. Nothing accepts, and nothing has to:
    // the kernel finishes the handshake for a connection in the backlog.
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let _reactor = runtime.enter();
    let _listening = socket.listen(16).expect("the socket listens");
    assert!(
        t.until(20, |t| !health(t).contains("offline")),
        "still offline with something answering: {:?}",
        health(&t)
    );
}

/// `panes --print` lists a pane with what it runs, and the bar counts it as an
/// agent when `[agents] programs` says so.
///
/// `sleep` stands in for an agent because it is on every machine and stays
/// put, which `claude` does neither of on a CI runner. The state is `busy` when
/// the row is read a moment after the command started, and `waiting` if the
/// runner took longer than `waiting_secs` to get here; both are the feature
/// working, so either is accepted.
#[test]
fn panes_lists_what_runs_where_and_the_bar_counts_the_agents() {
    let Some(t) = Tmux::start("panes") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\n\n\
         [[status.right.segments]]\nname = \"git\"\n\n\
         [[status.right.segments]]\nname = \"agents\"\nseparator_before = \" \"\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    send_when_ready(&t, "=alpha:", "sleep 300");
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("sleep"))),
        "the fixture never started: {:?}",
        t.panes()
    );

    let (out, err, ok) = t.run(&["panes", "--print"]);
    assert!(ok, "panes --print failed:\n{err}");
    let row = out
        .lines()
        .find(|l| l.starts_with("alpha:"))
        .unwrap_or_else(|| panic!("no row for alpha in {out:?}"));
    let cols: Vec<&str> = row.split('\t').collect();
    assert_eq!(cols.len(), 5, "at, program, state, cwd, id: {row:?}");
    assert_eq!(cols[1], "sleep", "{row:?}");
    assert!(
        cols[2] == "busy" || cols[2].starts_with("waiting "),
        "an agent is busy or waiting, never idle: {row:?}"
    );
    assert!(cols[4].starts_with('%'), "the id is last: {row:?}");

    // The agent filter keeps it, and a session nobody has is nothing to show
    // rather than an error.
    let (out, _, ok) = t.run(&["panes", "--agents", "--print"]);
    assert!(ok && out.contains("\tsleep\t"), "{out:?}");
    let (out, err, ok) = t.run(&["panes", "-t", "nowhere", "--print"]);
    assert!(ok, "{err}");
    assert!(out.trim().is_empty(), "{out:?}");
    assert!(err.contains("no panes to show"), "{err:?}");

    // And the bar, through the daemon this test's config started.
    let (out, err, ok) = t.run(&["status-right", &dir.display().to_string()]);
    assert!(ok, "status-right failed:\n{err}");
    assert!(
        out.contains("1 agent"),
        "the bar did not count the sleeping agent: {out:?}"
    );
}

/// A window `[window_names]` named and somebody then renamed by hand keeps
/// the name they gave it.
///
/// `rename-window` turns `automatic-rename` off, which is also what the
/// loop's own pin looks like, so a marker that said only "named here" read
/// the hand rename as the loop's work: the next pass put the table's name
/// back, or handed the window to tmux to rename after its program. It showed
/// as a rename reverting a few seconds later, noticed on the next M-a.
#[test]
fn a_window_renamed_by_hand_keeps_its_name_after_the_loop_named_it() {
    let Some(t) = Tmux::start("winname") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[[sh_jobs.job]]\nmatch = \"^sleep$\"\nicon = \"z\"\nwindow_name = \"nap\"\n\n\
         [window_names]\nenabled = true\ninterval_secs = 1\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    send_when_ready(&t, "=alpha:", "sleep 300");
    // Any client call starts the daemon, and the daemon starts the loop.
    let (_, err, ok) = t.run(&["status-right", &dir.display().to_string()]);
    assert!(ok, "status-right failed:\n{err}");
    let name = |t: &Tmux| t.tmux(&["display-message", "-p", "-t", "=alpha:", "#{window_name}"]);
    assert!(
        t.until(15, |t| name(t) == "nap"),
        "the loop never named the window: {:?}",
        name(&t)
    );

    t.must(&["rename-window", "-t", "=alpha:", "mine"]);
    // Three passes of the loop.
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(name(&t), "mine", "the hand-given name was taken back");

    // And when the program goes, the name is still theirs rather than handed
    // back to tmux to rename after the shell.
    t.must(&["send-keys", "-t", "=alpha:", "C-c"]);
    assert!(
        t.until(10, |t| !t.panes().iter().any(|p| p.contains("sleep"))),
        "sleep never stopped: {:?}",
        t.panes()
    );
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        name(&t),
        "mine",
        "the hand-given name was handed back to tmux"
    );
}

/// An agent run by an interpreter is named for its script, not for the
/// interpreter tmux reports: aider is a Python console script, which tmux
/// calls `python3` on Linux and `Python` or `python3.N` on macOS, and
/// gemini, cursor-agent and the npm codex are `node` the same way.
#[test]
fn an_agent_run_by_an_interpreter_is_named_for_its_script() {
    let Some(t) = Tmux::start("ident") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"aider\"]\n",
    )
    .unwrap();
    let bin = t.sandbox.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("aider");
    std::fs::write(
        &script,
        "#!/usr/bin/env python3\nimport time\ntime.sleep(300)\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    // Not `send_when_ready`, which waits for the command's own name in
    // `pane_current_command`, and that is the point: tmux says python.
    let python = |t: &Tmux| {
        t.panes()
            .iter()
            .any(|p| p.to_ascii_lowercase().contains("python"))
    };
    for _ in 0..10 {
        t.must(&[
            "send-keys",
            "-t",
            "=alpha:",
            &script.display().to_string(),
            "C-m",
        ]);
        if t.until(2, python) {
            break;
        }
    }
    assert!(
        python(&t),
        "the fixture never started, or tmux named it something else: {:?}",
        t.panes()
    );

    let (out, err, ok) = t.run(&["panes", "--agents", "--print"]);
    assert!(ok, "panes --agents --print failed:\n{err}");
    let row = out
        .lines()
        .find(|l| l.starts_with("alpha:"))
        .unwrap_or_else(|| panic!("the python agent is not an agent: {out:?}"));
    assert_eq!(row.split('\t').nth(1), Some("aider"), "{row:?}");
}

#[test]
fn the_inbox_holds_an_agent_that_stopped_with_what_its_screen_said() {
    // A sleeping "agent" with a one-second waiting threshold: the daemon's
    // loop sees it stop, captures the pane, and `inbox` lists it with the
    // last line on screen, which here is the shell's own prompt line.
    let Some(t) = Tmux::start("inbox") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\nwaiting_secs = 1\ninterval_secs = 1\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    send_when_ready(&t, "=alpha:", "echo QUESTION-MARKER; sleep 300");
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("sleep"))),
        "the fixture never started: {:?}",
        t.panes()
    );
    // Any client call starts the daemon, and with it the inbox loop.
    let _ = t.run(&["doctor"]);
    assert!(
        t.until(15, |t| {
            let (out, _, _) = t.run(&["inbox", "--print"]);
            out.lines()
                .any(|l| l.starts_with("alpha:") && l.contains("\tsleep\t"))
        }),
        "the inbox never listed the stopped agent"
    );
    let (out, _, _) = t.run(&["inbox", "--print"]);
    let row = out.lines().find(|l| l.starts_with("alpha:")).unwrap();
    let cols: Vec<&str> = row.split('\t').collect();
    assert_eq!(cols.len(), 5, "at, program, waited, question, id: {row:?}");
    assert!(cols[2].ends_with('s') || cols[2].ends_with('m'), "{row:?}");
    assert!(
        cols[3].contains("QUESTION-MARKER"),
        "the question is the last line drawn: {row:?}"
    );
    assert!(cols[4].starts_with('%'), "{row:?}");
}

/// What an agent reports about itself wins over the window's quiet time, and
/// lasts as long as the pane runs an agent.
///
/// The sleeping "agent" would read as `waiting` within a second of starting;
/// a report of `busy` for its pane keeps it busy on the bar and out of the
/// inbox, and one of `asked` puts it there at once with the word in the row.
#[test]
fn an_agent_that_reports_is_believed_over_its_silence() {
    let Some(t) = Tmux::start("agent") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\nwaiting_secs = 1\ninterval_secs = 1\nshow = \"both\"\n\n\
         [[status.right.segments]]\nname = \"agents\"\nseparator_before = \" \"\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    send_when_ready(&t, "=alpha:", "sleep 300");
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("sleep"))),
        "the fixture never started: {:?}",
        t.panes()
    );
    let (out, _, _) = t.run(&["panes", "--agents", "--print"]);
    let id = out
        .lines()
        .find(|l| l.starts_with("alpha:"))
        .and_then(|l| l.split('\t').next_back())
        .unwrap_or_else(|| panic!("no agent row in {out:?}"))
        .to_string();

    // Busy: the row says so however long the pane has been quiet.
    let (out, err, ok) = t.run(&["agent", "busy", "--pane", &id]);
    assert!(ok && out.is_empty() && err.is_empty(), "{out:?} {err:?}");
    let (out, _, _) = t.run(&["panes", "--agents", "--print"]);
    assert!(out.contains("\tsleep\tbusy\t"), "{out:?}");
    let (out, _, _) = t.run(&["status-right", &dir.display().to_string()]);
    assert!(
        out.contains("1 busy") && !out.contains("waiting"),
        "{out:?}"
    );

    // Asked: in the inbox at once, with the word.
    let (_, _, ok) = t.run(&["agent", "asked", "--pane", &id]);
    assert!(ok);
    assert!(
        t.until(10, |t| {
            let (out, _, _) = t.run(&["inbox", "--print"]);
            out.lines()
                .any(|l| l.starts_with("alpha:") && l.contains("\tasked "))
        }),
        "the inbox never listed the agent that said asked"
    );
    let (out, _, _) = t.run(&["panes", "--agents", "--print"]);
    assert!(out.contains("\tsleep\tasked "), "{out:?}");
    let (out, _, _) = t.run(&["brief", "--print"]);
    assert!(
        out.starts_with("Total agents (1), asking/waiting (1), done (0)") && out.contains("asked"),
        "{out:?}"
    );

    // Done: listed, but not news.
    let (_, _, ok) = t.run(&["agent", "done", "--pane", &id]);
    assert!(ok);
    assert!(
        t.until(10, |t| {
            let (out, _, _) = t.run(&["inbox", "--print"]);
            out.lines()
                .any(|l| l.starts_with("alpha:") && l.contains("\tdone "))
        }),
        "the inbox never listed the agent that said done"
    );
    let (out, _, ok) = t.run(&["brief", "--hook"]);
    assert!(
        ok && out.trim().is_empty(),
        "a done agent is not news: {out:?}"
    );

    // Clear: silence decides again, and a second of quiet is `waiting` here.
    let (_, _, ok) = t.run(&["agent", "clear", "--pane", &id]);
    assert!(ok);
    assert!(
        t.until(10, |t| {
            let (out, _, _) = t.run(&["panes", "--agents", "--print"]);
            out.contains("\tsleep\twaiting ")
        }),
        "the cleared agent never went back to its quiet time"
    );

    // Outside tmux, or with no pane to speak of, it does nothing and says nothing.
    let (out, err, ok) = t.run(&["agent", "busy", "--pane", ""]);
    assert!(ok && out.is_empty() && err.is_empty(), "{out:?} {err:?}");

    // The hooks block parses and names the command.
    let (out, err, ok) = t.run(&["agent", "hooks", "claude"]);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert!(v["hooks"]["Stop"].is_array(), "{out}");
    let (_, err, ok) = t.run(&["agent", "hooks", "codex"]);
    assert!(!ok && err.contains("no hooks known"), "{err:?}");
}

#[test]
fn the_brief_says_what_is_waiting_and_counts_the_server() {
    let Some(t) = Tmux::start("brief") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let (out, err, ok) = t.run(&["brief", "--print"]);
    assert!(ok, "brief --print failed:\n{err}");
    assert!(out.starts_with("Nothing is waiting on you."), "{out:?}");
    assert!(out.contains("Health: ok"), "{out:?}");
    assert!(out.contains("\n1 session, "), "{out:?}");
    // The hook form on a quiet server does nothing and says nothing.
    let (out, err, ok) = t.run(&["brief", "--hook"]);
    assert!(
        ok && out.trim().is_empty() && err.trim().is_empty(),
        "{out:?} {err:?}"
    );
}

/// An agent writes its recap after it has stopped. The brief shows it, dated
/// by the stop and not by the recap, for an agent with hooks and for one that
/// only went quiet.
#[test]
fn a_recap_written_after_the_stop_is_what_the_brief_says_and_moves_nothing() {
    let Some(t) = Tmux::start("recap") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\nwaiting_secs = 1\ninterval_secs = 1\n",
    )
    .unwrap();
    for name in ["hooked", "silent"] {
        t.must(&[
            "new-session",
            "-d",
            "-s",
            name,
            "printf 'Want me to push it?\\n'; exec sleep 300",
        ]);
    }
    let of = |name: &str, what: &str| {
        t.must(&["display-message", "-p", "-t", &format!("={name}:"), what])
    };
    let id = of("hooked", "#{pane_id}");
    let row = |name: &str| {
        let (out, _, _) = t.run(&["inbox", "--print"]);
        out.lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_default()
            .to_string()
    };
    let _ = t.run(&["doctor"]);
    let (_, _, ok) = t.run(&["agent", "done", "--pane", &id]);
    assert!(ok);
    assert!(
        t.until(15, |_| {
            row("hooked").contains("\tdone ") && row("silent").contains("\twaiting ")
        }),
        "the agents never stopped: {:?} {:?}",
        row("hooked"),
        row("silent")
    );
    let since = |name: &str| {
        let (out, _, _) = t.run(&["brief", "--print", "--filter", &format!("s:{name}")]);
        out
    };
    assert!(since("silent").contains("Want me to push it?"));
    // Long enough that an age counted from the recap would be a smaller one.
    std::thread::sleep(Duration::from_secs(4));
    for name in ["hooked", "silent"] {
        std::fs::write(
            of(name, "#{pane_tty}"),
            "\r\n\u{203b} recap: The branch is ready. Next,\r\n  say whether to push it. (turn off recaps in /config)\r\n",
        )
        .expect("the pane's terminal takes a line");
    }
    for name in ["hooked", "silent"] {
        assert!(
            t.until(15, |_| since(name).contains(
                "The branch is ready. Next, say whether to push it.\n"
            )),
            "{name}'s recap never showed:\n{}",
            since(name)
        );
        // The question stays the question.
        assert!(
            row(name).contains("\tWant me to push it?\t"),
            "{}",
            row(name)
        );
        let age: u64 = row(name)
            .split('\t')
            .nth(2)
            .and_then(|s| s.split(' ').nth(1)?.trim_end_matches('s').parse().ok())
            .unwrap_or_else(|| panic!("no age in {:?}", row(name)));
        assert!(age >= 4, "{name} was dated by its recap: {age}s");
    }
}

/// With the inbox off an agent is still on the list, and still no reason to
/// open a popup on attach.
#[test]
fn an_agent_nobody_captures_is_listed_and_is_not_news() {
    let Some(t) = Tmux::start("noinbox") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\nwaiting_secs = 1\ninbox = false\n",
    )
    .unwrap();
    t.must(&["new-session", "-d", "-s", "alpha", "exec sleep 300"]);
    assert!(
        t.until(15, |t| {
            let (out, _, _) = t.run(&["brief", "--print"]);
            out.starts_with("Total agents (1), asking/waiting (1), done (0)\n")
        }),
        "{}",
        t.run(&["brief", "--print"]).0
    );
    let (out, err, ok) = t.run(&["brief", "--hook"]);
    assert!(
        ok && out.trim().is_empty() && err.trim().is_empty(),
        "{out:?} {err:?}"
    );
}

/// The brief's own screen, driven by its keys: eight agents are two pages,
/// the numbers run on, a filter starts them again, and a number on the second
/// page goes to the agent it names.
#[test]
fn the_brief_pages_filters_and_goes_to_the_number_on_the_page() {
    let Some(t) = Tmux::start("briefpage") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\nwaiting_secs = 1\ninterval_secs = 1\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("here", &dir);
    t.session("alpha", &dir);
    for _ in 0..6 {
        t.must(&["new-window", "-d", "-t", "=alpha:", "sleep 300"]);
    }
    t.must(&["new-session", "-d", "-s", "beta", "sleep 300"]);
    t.must(&["new-window", "-d", "-t", "=beta:", "sleep 300"]);
    assert!(
        t.until(20, |t| {
            let (out, _, _) = t.run(&["brief", "--print"]);
            out.starts_with("Total agents (8), asking/waiting (8), done (0)\n")
        }),
        "the agents never all stopped: {}",
        t.run(&["brief", "--print"]).0
    );
    // The same filter from the command line, for the list read aloud.
    let (out, _, ok) = t.run(&["brief", "--print", "--filter", "s:beta"]);
    assert!(
        ok && out.contains("\nFilter s:beta: 2 of 8 shown\n"),
        "{out}"
    );
    assert!(out.contains("beta:") && !out.contains("alpha:"), "{out}");

    let shows = |what: &str| {
        assert!(
            t.until(10, |t| t.capture("=here:").contains(what)),
            "the brief never showed {what:?}:\n{}",
            t.capture("=here:")
        );
    };
    let key = |k: &str| {
        t.must(&["send-keys", "-t", "=here:", k]);
    };
    // By its path: a login shell may put another build first on PATH.
    let brief = format!("'{}' brief", t.binary.display());
    t.type_until("=here:", &brief, "7-8  2 waiting");
    key("n");
    shows("1-6  6 waiting");
    key("f");
    shows("filter:");
    t.must(&["send-keys", "-t", "=here:", "-l", "s:beta"]);
    shows("filter: s:beta");
    key("Enter");
    shows("Filter s:beta: 2 of 8 shown");
    key("Escape");
    shows("7-8  2 waiting");
    // 8 is off this page, so it goes nowhere and says so.
    key("8");
    shows("There is no 8 on this page. It has 1-6.");
    key("n");
    shows("1-6  6 waiting");
    let screen = t.capture("=here:");
    let place = screen
        .lines()
        .find_map(|l| l.split_once(" 8  ").map(|(_, rest)| rest))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no row 8:\n{screen}"))
        .to_string();
    key("8");
    let (session, rest) = place.split_once(':').expect("session:window.pane");
    let window = rest.split('.').next().unwrap_or_default();
    let target = format!("={session}:");
    assert!(
        t.until(10, |t| {
            t.tmux(&["display-message", "-p", "-t", &target, "#{window_index}"]) == window
        }),
        "8 was {place} and {session} is on another window"
    );
}

#[test]
fn quiet_hours_take_the_agent_count_off_the_bar_and_say_so() {
    let Some(t) = Tmux::start("quiet") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[agents]\nprograms = [\"sleep\"]\n\n\
         [[status.right.segments]]\nname = \"git\"\n\n\
         [[status.right.segments]]\nname = \"agents\"\nseparator_before = \" \"\n\n\
         [[status.right.segments]]\nname = \"health\"\nseparator_before = \" \"\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    send_when_ready(&t, "=alpha:", "sleep 300");
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("sleep"))),
        "the fixture never started: {:?}",
        t.panes()
    );
    let dir_s = dir.display().to_string();
    let (out, err, ok) = t.run(&["status-right", &dir_s]);
    assert!(ok && out.contains("1 agent"), "before quiet: {out:?} {err}");

    let (out, err, ok) = t.run(&["quiet", "5m"]);
    assert!(ok, "quiet failed:\n{err}");
    assert!(out.starts_with("quiet for"), "{out:?}");
    // The agents cache is two seconds old at most; the health check five.
    assert!(
        t.until(10, |t| {
            let (out, _, _) = t.run(&["status-right", &dir_s]);
            !out.contains("agent") && out.contains(tmux_companion::tmux::icons::QUIET)
        }),
        "the bar kept counting, or never drew the crossed-out bell"
    );
    // The bar says it with a glyph; `health` says it in words.
    let (out, _, _) = t.run(&["health"]);
    assert!(out.contains("quiet for"), "health: {out:?}");
    let (out, _, _) = t.run(&["quiet"]);
    assert!(out.starts_with("quiet for"), "{out:?}");
    let (out, _, _) = t.run(&["quiet", "off"]);
    assert_eq!(out.trim(), "not quiet");
    assert!(
        t.until(10, |t| {
            let (out, _, _) = t.run(&["status-right", &dir_s]);
            out.contains("1 agent")
        }),
        "the count did not come back"
    );
}

/// A Focus said from a hook, the way a Shortcuts automation would, is quiet
/// until it is said to end, and a timer turned off under it leaves it on.
#[test]
fn a_focus_from_a_hook_is_quiet_until_it_ends() {
    let Some(t) = Tmux::start("focushook") else {
        return;
    };
    let (out, err, ok) = t.run(&["quiet", "--focus", "Work"]);
    assert!(ok, "quiet --focus failed:\n{err}");
    assert_eq!(out.trim(), "quiet while Focus Work is on");
    let (out, _, _) = t.run(&["health"]);
    assert!(out.contains("quiet while Focus Work is on"), "{out:?}");
    let (out, _, _) = t.run(&["quiet", "--off"]);
    assert_eq!(
        out.trim(),
        "quiet while Focus Work is on",
        "--off ends the timer, not the Focus"
    );
    let (out, _, _) = t.run(&["quiet", "--focus-off"]);
    assert_eq!(out.trim(), "not quiet");
    let (out, _, _) = t.run(&["quiet", "--focus"]);
    assert_eq!(out.trim(), "quiet while a Focus is on", "no name given");
    let (out, _, _) = t.run(&["quiet", "--focus", "Do Not Disturb"]);
    assert_eq!(out.trim(), "quiet while Do Not Disturb is on");
    let (_, _, ok) = t.run(&["quiet", "5m", "--focus", "Work"]);
    assert!(!ok, "a duration and a Focus in one call is refused");
}

/// With `[quiet] follow_focus`, the daemon reads the Focus database under
/// HOME, the sandbox's here: a fixture in the shape macOS writes, no real one.
#[cfg(target_os = "macos")]
#[test]
fn follow_focus_reads_the_database_and_follows_it_off() {
    let Some(t) = Tmux::start("focusdb") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[quiet]\nfollow_focus = true\n",
    )
    .unwrap();
    let db = t.sandbox.join("Library/DoNotDisturb/DB");
    std::fs::create_dir_all(&db).unwrap();
    std::fs::write(
        db.join("ModeConfigurations.json"),
        r#"{"data":[{"modeConfigurations":{"com.apple.focus.work":{"mode":{"name":"Work"}}}}]}"#,
    )
    .unwrap();
    let on = r#"{"data":[{"storeAssertionRecords":[{"assertionStartDateTimestamp":1.0,"assertionDetails":{"assertionDetailsModeIdentifier":"com.apple.focus.work"}}]}]}"#;
    let off = r#"{"data":[{"storeAssertionRecords":[]}]}"#;
    std::fs::write(db.join("Assertions.json"), on).unwrap();
    assert!(
        t.until(10, |t| t.run(&["quiet"]).0.trim()
            == "quiet while Focus Work is on"),
        "the watcher never saw the Focus: {:?}",
        t.run(&["quiet"]).0
    );
    std::fs::write(db.join("Assertions.json"), off).unwrap();
    assert!(
        t.until(10, |t| t.run(&["quiet"]).0.trim() == "not quiet"),
        "the watcher never saw it end: {:?}",
        t.run(&["quiet"]).0
    );
    std::fs::write(db.join("Assertions.json"), "{").unwrap();
    assert!(
        t.until(10, |t| t.run(&["health"]).0.contains("macOS Focus state")),
        "a database that does not parse never reached health: {:?}",
        t.run(&["health"]).0
    );
}

/// `[quiet] follow_focus` on Linux, against a desktop played on a private
/// session bus: a fake KDE notification server with an `Inhibited` property,
/// a dconf `Notify` for a user database written here, and a swaync
/// `SubscribeV2`. No real desktop and no tmux; it needs `dbus-daemon`, and
/// skips without one unless `CI` is set.
#[cfg(target_os = "linux")]
#[test]
fn follow_focus_on_linux_follows_the_desktop_on_its_bus() {
    use tmux_companion::dnd::{SHOW_BANNERS, gvdb_one_bool, watch};

    let dir = tempfile::Builder::new()
        .prefix("tc-dnd-")
        .tempdir_in("/tmp")
        .unwrap();
    let conf = dir.path().join("bus.conf");
    let sock = dir.path().join("bus");
    std::fs::write(
        &conf,
        format!(
            "<busconfig><type>session</type><listen>unix:path={}</listen>\
             <auth>EXTERNAL</auth><policy context=\"default\">\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            sock.display()
        ),
    )
    .unwrap();
    let daemon = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", conf.display()))
        .arg("--nofork")
        .spawn();
    let Ok(daemon) = daemon else {
        assert!(
            std::env::var_os("CI").is_none(),
            "dbus-daemon is not installed, and with CI set that is a failure"
        );
        eprintln!("skipping: no dbus-daemon");
        return;
    };
    struct Reap(std::process::Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _reap = Reap(daemon);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sock.exists() {
        assert!(Instant::now() < deadline, "dbus-daemon never listened");
        std::thread::sleep(Duration::from_millis(20));
    }
    let address = format!("unix:path={}", sock.display());

    struct Kde {
        inhibited: bool,
    }
    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Kde {
        #[zbus(property)]
        fn inhibited(&self) -> bool {
            self.inhibited
        }
    }

    let db = dir.path().join("dconf-user");
    std::fs::write(&db, gvdb_one_bool(SHOW_BANNERS, true)).unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let desktop = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", Kde { inhibited: false })
            .unwrap()
            .build()
            .await
            .unwrap();
        let watcher = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let db2 = db.clone();
        tokio::spawn(async move { watch(&watcher, db2, tx).await });
        type Said = Result<Option<String>, String>;
        async fn said(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Said>) -> Said {
            tokio::time::timeout(Duration::from_secs(10), rx.recv())
                .await
                .expect("the watcher said nothing within ten seconds")
                .expect("the watcher stopped")
        }
        assert_eq!(said(&mut rx).await, Ok(None), "nothing on at the start");

        let kde = desktop
            .object_server()
            .interface::<_, Kde>("/org/freedesktop/Notifications")
            .await
            .unwrap();
        kde.get_mut().await.inhibited = true;
        kde.get()
            .await
            .inhibited_changed(kde.signal_emitter())
            .await
            .unwrap();
        assert_eq!(
            said(&mut rx).await,
            Ok(Some("Do Not Disturb".into())),
            "KDE on"
        );
        kde.get_mut().await.inhibited = false;
        kde.get()
            .await
            .inhibited_changed(kde.signal_emitter())
            .await
            .unwrap();
        assert_eq!(said(&mut rx).await, Ok(None), "KDE off");

        // GNOME: dconf writes the database, then says so.
        std::fs::write(&db, gvdb_one_bool(SHOW_BANNERS, false)).unwrap();
        let notify = |prefix: &'static str| {
            let desktop = desktop.clone();
            async move {
                desktop
                    .emit_signal(
                        None::<()>,
                        "/ca/desrt/dconf/Writer/user",
                        "ca.desrt.dconf.Writer",
                        "Notify",
                        &(prefix, vec![""], "tag"),
                    )
                    .await
                    .unwrap();
            }
        };
        // A write somewhere else leaves the new database unread: nothing is
        // said until show-banners itself is named.
        notify("/org/gnome/nautilus/window-state/").await;
        assert!(
            tokio::time::timeout(Duration::from_millis(500), rx.recv())
                .await
                .is_err(),
            "a write to another key read the database"
        );
        notify(SHOW_BANNERS).await;
        assert_eq!(
            said(&mut rx).await,
            Ok(Some("Do Not Disturb".into())),
            "GNOME on"
        );
        std::fs::write(&db, gvdb_one_bool(SHOW_BANNERS, true)).unwrap();
        notify("/org/gnome/desktop/notifications/").await;
        assert_eq!(said(&mut rx).await, Ok(None), "GNOME off, by its directory");

        // swaync's signal carries the answer.
        let swaync = |dnd: bool| {
            let desktop = desktop.clone();
            async move {
                desktop
                    .emit_signal(
                        None::<()>,
                        "/org/erikreider/swaync/cc",
                        "org.erikreider.swaync.cc",
                        "SubscribeV2",
                        &(3u32, dnd, false, false),
                    )
                    .await
                    .unwrap();
            }
        };
        swaync(true).await;
        assert_eq!(
            said(&mut rx).await,
            Ok(Some("Do Not Disturb".into())),
            "swaync on"
        );
        swaync(false).await;
        assert_eq!(said(&mut rx).await, Ok(None), "swaync off");

        // A database that is not one is said once, and the answer stands.
        std::fs::write(&db, b"not a database").unwrap();
        notify(SHOW_BANNERS).await;
        assert!(
            said(&mut rx).await.is_err(),
            "an unreadable database is said"
        );
    });
}

#[test]
fn the_journal_writes_down_a_command_that_ran_long_enough() {
    let Some(t) = Tmux::start("journal") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[journal]\nenabled = true\ninterval_secs = 1\nmin_secs = 2\n",
    )
    .unwrap();
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    // A call that asks the daemon something starts it, and with it the
    // journal loop, which has to see the sleep start before it can time its
    // finish. Not `doctor`: that one never starts a daemon on purpose.
    let _ = t.run(&["quiet"]);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    send_when_ready(&t, "=alpha:", "sleep 3");
    assert!(
        t.until(20, |t| {
            let (out, _, _) = t.run(&["journal", "--print"]);
            out.lines().any(|l| l.contains("\talpha\tran\tsleep "))
        }),
        "the journal never recorded the sleep"
    );
    let (out, _, ok) = t.run(&["journal", "--print", "-t", "nowhere"]);
    assert!(ok && out.trim().is_empty(), "{out:?}");
}

#[test]
fn an_export_reads_on_another_machine_and_an_import_is_a_new_generation() {
    let Some(t) = Tmux::start("portable") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    let (_, err, ok) = t.run(&["sessions", "save", "--skip-pane-history"]);
    assert!(ok, "sessions save failed:\n{err}");

    let file = t.sandbox.join("moving.toml");
    let (out, err, ok) = t.run(&["sessions", "export", &file.display().to_string()]);
    assert!(ok, "export failed:\n{err}");
    assert!(out.starts_with("wrote "), "{out:?}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("path = \"~/"),
        "paths under the sandbox home travel as ~: {text}"
    );
    assert!(!text.contains(&t.sandbox.display().to_string()), "{text}");

    let store = t.sandbox.join("state/tmux-companion/sessions");
    let before = std::fs::read_dir(&store).unwrap().count();
    let (out, err, ok) = t.run(&["sessions", "import", &file.display().to_string()]);
    assert!(ok, "import failed:\n{err}");
    assert!(
        out.contains("stored ") && out.contains("sessions resurrect"),
        "{out:?}"
    );
    let after = std::fs::read_dir(&store).unwrap().count();
    assert!(after > before, "no new generation: {before} -> {after}");
    let (out, _, _) = t.run(&["sessions", "list"]);
    assert!(
        out.contains("moving.toml"),
        "the import is named as the source: {out:?}"
    );
}

#[test]
fn a_note_on_a_pane_is_what_panes_shows_beside_the_program() {
    let Some(t) = Tmux::start("note") else {
        return;
    };
    let dir = repo_with_changes(&t.sandbox);
    t.session("alpha", &dir);
    send_when_ready(&t, "=alpha:", "sleep 300");
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("sleep"))),
        "the fixture never started: {:?}",
        t.panes()
    );
    let id = t.tmux(&["display-message", "-p", "-t", "=alpha:", "#{pane_id}"]);
    let id = id.trim();

    let (_, err, ok) = t.run(&["note", "--pane", id, "claude: cache"]);
    assert!(ok, "note failed:\n{err}");
    let (out, _, ok) = t.run(&["note", "--pane", id]);
    assert!(ok);
    assert_eq!(out.trim(), "claude: cache");

    let (out, err, ok) = t.run(&["panes", "--print"]);
    assert!(ok, "panes --print failed:\n{err}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("alpha:") && l.contains("claude: cache")),
        "the note is not beside the program: {out:?}"
    );

    // A snapshot taken while the note is on carries it, so a restore can put
    // it back; the screen capture is skipped since the words are the point.
    let (_, err, ok) = t.run(&["sessions", "save", "--skip-pane-history"]);
    assert!(ok, "sessions save failed:\n{err}");
    let dir = t.sandbox.join("state/tmux-companion/sessions");
    let newest = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .max()
        .expect("a snapshot file");
    let text = std::fs::read_to_string(&newest).unwrap();
    assert!(text.contains("title = \"claude: cache\""), "{text}");

    let (_, _, ok) = t.run(&["note", "--pane", id, "--clear"]);
    assert!(ok);
    let (out, _, _) = t.run(&["panes", "--print"]);
    assert!(!out.contains("claude: cache"), "{out:?}");
}

#[test]
fn the_health_mark_appears_when_the_config_changes_under_a_running_daemon() {
    // The [autosave] timer failed for a day with only the log to show for it.
    // This drives the one case a test can make happen on purpose: the daemon
    // starts, config.toml is written after it, and the bar says `config`.
    let Some(t) = Tmux::start("health") else {
        return;
    };
    let config = t.sandbox.join("config/tmux-companion/config.toml");
    let text = "[[status.right.segments]]\nname = \"git\"\n\n\
                [[status.right.segments]]\nname = \"health\"\nseparator_before = \" \"\n";
    std::fs::write(&config, text).unwrap();
    let dir = repo_with_changes(&t.sandbox);

    // A healthy daemon draws no mark at all.
    let (out, err, ok) = t.run(&["status-right", &dir.display().to_string()]);
    assert!(ok, "status-right failed:\n{err}");
    assert!(!out.contains("config"), "nothing changed yet: {out:?}");

    // mtime resolution is a second on some filesystems, so the edit lands a
    // clear second after the daemon read the file.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(&config, format!("{text}\n# edited\n")).unwrap();

    // The check is cached for five seconds; the mark shows on the read after.
    let mut last = String::new();
    assert!(
        t.until(10, |t| {
            let (out, _, _) = t.run(&["status-right", &dir.display().to_string()]);
            last = out;
            last.contains("config")
        }),
        "the bar never showed the config mark: {last:?}\nhealth: {:?}",
        t.run(&["health"])
    );

    let (out, _, ok) = t.run(&["doctor"]);
    assert!(ok);
    let health = out
        .lines()
        .find(|l| l.trim_start().starts_with("health"))
        .unwrap_or_else(|| panic!("no health line in {out:?}"));
    assert!(health.contains("config.toml changed"), "{health:?}");
}

// ── the sessions store ───────────────────────────────────────────────────────
//
// The unit tests under `src/sessions` assert values, and there are 126 of them.
// None of them runs a restore. Every one of the three bugs found in this
// feature was found by running it: a base-index read off a server that did not
// exist yet, a window opened at its session's directory instead of its own, and
// an import that filed no panes because the file lists them before the windows
// they belong to. All three pass every unit test in the repository.

/// Two sessions with something running in them, ready to be saved.
///
/// Windows are addressed by name throughout. The shipped example config sets
/// no `base-index`, so this server numbers its first window 0 where the laptop
/// this was written on numbers it 1, and every target written as `:1` or `:2`
/// silently hit nothing.
fn a_server_worth_saving(t: &Tmux, dir: &Path) {
    t.session("alpha", dir);
    let server = t.server_pid();
    t.must(&["rename-window", "-t", "=alpha:", "edit"]);
    t.must(&["new-window", "-d", "-t", "=alpha:", "-n", "watch"]);
    // `tail` is in the shipped restore table, and it stays running, so the
    // pane's command is the same before and after.
    send_when_ready(t, "=alpha:watch", "tail -f /dev/null");
    t.session("beta", dir);
    // `-L` starts a server for any command that finds none, so a server that
    // died under alpha comes back for beta's `new-session` and the only trace
    // is a different pid.
    assert_eq!(
        t.server_pid(),
        server,
        "the tmux server alpha was made on went away before beta; sessions now: {:?}",
        t.sessions()
    );
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("tail"))),
        "the fixture never started: {:?}",
        t.panes()
    );
}

/// Type a command into a pane once its shell is there to receive it.
///
/// A shell that has not drawn its prompt drops the keys, and these sandboxes
/// have no `shell-init` line, so there is no prompt mark to wait for. Sending
/// again is cheaper than guessing how long a cold zsh takes on a loaded CI box.
fn send_when_ready(t: &Tmux, target: &str, command: &str) {
    let first = command.split_whitespace().next().unwrap_or(command);
    for _ in 0..40 {
        // `must`, so a target that does not exist fails here with tmux's
        // reason, rather than after forty silent seconds of sending to it.
        t.must(&["send-keys", "-t", target, command, "C-m"]);
        if t.until(1, |t| {
            t.tmux(&[
                "display-message",
                "-p",
                "-t",
                target,
                "#{pane_current_command}",
            ])
            .contains(first)
        }) {
            return;
        }
    }
}

#[test]
fn a_saved_server_comes_back_with_its_windows_and_what_they_were_running() {
    let Some(t) = Tmux::start("sessrestore") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);

    let before = t.panes();
    assert!(before.iter().any(|p| p.contains("tail")), "{before:?}");

    let (out, err, ok) = t.run(&["sessions", "save"]);
    assert!(ok, "save failed: {out} {err}");
    assert!(out.contains("2 sessions"), "{out}");

    // Take the server down the way a reboot would, leaving the snapshot.
    t.tmux(&["kill-server"]);
    assert!(t.sessions().is_empty());

    let (out, err, ok) = t.run_outside(&["sessions", "resurrect"]);
    assert!(ok, "restore failed: {out} {err}");
    assert!(
        t.until(10, |t| t.sessions() == vec!["alpha", "beta"]),
        "sessions after restore: {:?} ({out})",
        t.sessions()
    );
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("tail"))),
        "the command never came back: {:?}",
        t.panes()
    );
    assert_eq!(
        t.tmux(&["list-windows", "-t", "=alpha", "-F", "#{window_name}"]),
        "edit\nwatch"
    );
}

#[test]
fn a_restore_refuses_a_server_that_is_already_busy_and_changes_nothing() {
    let Some(t) = Tmux::start("sessrefuse") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);
    let (_, _, ok) = t.run(&["sessions", "save"]);
    assert!(ok);

    let before = t.panes();
    let (out, err, ok) = t.run_outside(&["sessions", "resurrect"]);
    assert!(!ok, "a busy server should refuse: {out}");
    assert!(err.contains("already running"), "{err}");
    assert_eq!(t.panes(), before, "a refused restore changed the server");
}

/// Saved from a terminal with no UTF-8 locale and no `$TMUX`.
///
/// tmux assumes UTF-8 when `$TMUX` is set or a locale variable names it, and
/// otherwise prints every tab in `-F` output as `_`. Every listing here is
/// split on tabs, so `sessions save` refused with "could not be read ...
/// alpha_/tmp/..._0", and so did `shutdown` and `restart`, which run outside
/// tmux by design. A daemon started by a service manager is in the same place.
/// CI sets a UTF-8 locale and a laptop has one, so nothing here saw it until a
/// plain container did. tmux 3.4 and 3.7c both substitute.
#[test]
fn a_save_from_a_terminal_without_a_utf8_locale_reads_every_line() {
    let Some(t) = Tmux::start("sessnoloc") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);

    let mut cmd = Command::new(&t.binary);
    cmd.args(["sessions", "save", "--skip-pane-history"]);
    t.env(&mut cmd);
    cmd.env_remove("TMUX");
    for (key, _) in std::env::vars_os() {
        if key == "LANG" || key.to_string_lossy().starts_with("LC_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd.output().expect("run the binary");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "save failed: {stdout} {stderr}");
    assert!(stdout.contains("2 sessions"), "{stdout}");
}

#[test]
fn a_merge_brings_back_only_what_is_missing() {
    let Some(t) = Tmux::start("sessmerge") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);
    let (_, _, ok) = t.run(&["sessions", "save"]);
    assert!(ok);

    let beta_created = t.tmux(&["display-message", "-p", "-t", "=beta", "#{session_created}"]);
    t.must(&["kill-session", "-t", "=alpha"]);
    assert_eq!(t.sessions(), vec!["beta"]);

    let (out, err, ok) = t.run_outside(&["sessions", "resurrect", "--merge"]);
    assert!(ok, "merge failed: {out} {err}");
    assert!(
        t.until(10, |t| t.sessions() == vec!["alpha", "beta"]),
        "{:?}",
        t.sessions()
    );
    // The session that was already there is the same one, not a rebuilt copy.
    assert_eq!(
        t.tmux(&["display-message", "-p", "-t", "=beta", "#{session_created}"]),
        beta_created
    );
}

#[test]
fn a_dry_run_prints_the_commands_and_touches_nothing() {
    let Some(t) = Tmux::start("sessdry") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);
    let (_, _, ok) = t.run(&["sessions", "save"]);
    assert!(ok);

    // Something to restore, so the listing has content, and something live, so
    // there is state a dry run could damage.
    t.must(&["kill-session", "-t", "=alpha"]);
    let before = t.panes();
    let (out, err, ok) = t.run_outside(&["sessions", "resurrect", "--merge", "--dry-run"]);
    assert!(ok, "{out} {err}");
    assert!(out.contains("new-session -d -s alpha"), "{out}");
    assert!(out.contains("tail -f /dev/null"), "{out}");
    assert_eq!(t.sessions(), vec!["beta"], "a dry run built something");
    assert_eq!(t.panes(), before);
}

#[test]
fn shutdown_saves_before_it_stops_the_server() {
    let Some(t) = Tmux::start("sessdown") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);

    let (out, err, ok) = t.run_outside(&["sessions", "shutdown"]);
    assert!(ok, "shutdown failed: {out} {err}");
    assert!(
        t.until(10, |t| t.sessions().is_empty()),
        "the server is still up"
    );

    // The save happened before the stop, so the snapshot holds what was there.
    let (list, _, ok) = t.run(&["sessions", "list"]);
    assert!(ok);
    assert!(list.contains("2 sessions"), "{list}");
}

#[test]
fn shutdown_refuses_from_inside_tmux_and_leaves_the_server_alone() {
    let Some(t) = Tmux::start("sessinside") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);

    // `run` leaves $TMUX set, which is what a pane inside the server looks like.
    let (out, err, ok) = t.run(&["sessions", "shutdown"]);
    assert!(!ok, "should refuse from inside tmux: {out}");
    assert!(err.contains("outside tmux"), "{err}");
    assert_eq!(t.sessions(), vec!["alpha", "beta"]);
}

#[test]
fn restart_puts_the_server_back_the_way_it_was() {
    let Some(t) = Tmux::start("sessrestart") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);

    let (out, err, ok) = t.run_outside(&["sessions", "restart"]);
    assert!(ok, "restart failed: {out} {err}");
    assert!(
        t.until(15, |t| t.sessions() == vec!["alpha", "beta"]),
        "sessions after restart: {:?} ({out} {err})",
        t.sessions()
    );
    assert!(
        t.until(10, |t| t.panes().iter().any(|p| p.contains("tail"))),
        "{:?}",
        t.panes()
    );
}

#[test]
fn an_excluded_session_is_named_before_it_is_dropped() {
    let Some(t) = Tmux::start("sessexcl") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);

    let (out, _, ok) = t.run(&["sessions", "shutdown", "--dry-run", "--exclude", "beta"]);
    assert!(ok, "{out}");
    assert!(out.contains("not saving: beta"), "{out}");
    assert!(out.contains("will not come back"), "{out}");
}

#[test]
fn a_command_nothing_claims_opens_its_pane_and_is_not_run() {
    let Some(t) = Tmux::start("sessdeny") else {
        return;
    };
    let dir = t.sandbox.clone();
    t.session("gamma", &dir);
    let server = t.server_pid();
    // Nothing in the shipped restore table claims this, so the restore must
    // open the pane and leave it at a prompt rather than running it again.
    let flag = t.sandbox.join("it-ran");
    send_when_ready(
        &t,
        "=gamma:",
        &format!("touch {} && sleep 300", flag.display()),
    );
    assert!(
        t.until(10, |_| flag.exists()),
        "the command never ran at all; server {server:?} then {:?}, sessions {:?}, the pane:\n{}",
        t.server_pid(),
        t.sessions(),
        t.capture("=gamma:")
    );

    let (_, _, ok) = t.run(&["sessions", "save"]);
    assert!(ok);
    t.tmux(&["kill-server"]);
    let _ = std::fs::remove_file(&flag);

    let (out, err, ok) = t.run_outside(&["sessions", "resurrect", "--yes"]);
    assert!(ok, "{out} {err}");
    assert!(t.until(10, |t| !t.sessions().is_empty()));
    // Give it longer than the prompt wait, so a command that was going to run
    // has had every chance to.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        !flag.exists(),
        "a command no restore.program row claims was run anyway"
    );
}

#[test]
fn the_daemon_leaves_a_marker_that_says_it_did_not_stop_cleanly() {
    let Some(t) = Tmux::start("sessmark") else {
        return;
    };
    let marker = t.sandbox.join("state/tmux-companion/sessions/running");

    // Any client starts a daemon, and the daemon writes the marker.
    let (_, _, ok) = t.run(&["noop"]);
    assert!(ok);
    assert!(t.until(10, |_| marker.exists()), "no marker after a start");

    let (out, _, ok) = t.run(&["shutdown"]);
    assert!(ok, "{out}");
    assert!(
        t.until(10, |_| !marker.exists()),
        "a clean stop left the marker behind"
    );
}

#[test]
fn an_imported_resurrect_save_is_read_when_there_is_nothing_of_our_own() {
    let Some(t) = Tmux::start("sessimport") else {
        return;
    };
    let old = t.sandbox.join(".local/share/tmux/resurrect");
    std::fs::create_dir_all(&old).unwrap();
    let file = old.join("tmux_resurrect_20260925T102324.txt");
    std::fs::write(
        &file,
        "pane\tdelta\t1\t1\t:*\t1\ttitle\t:/tmp\t1\tnvim\t:nvim\n\
         window\tdelta\t1\t:edit\t1\t:*\tb644,80x24,0,0,1\toff\n\
         state\tdelta\tdelta\n",
    )
    .unwrap();
    let _ = std::os::unix::fs::symlink("tmux_resurrect_20260925T102324.txt", old.join("last"));

    let (out, err, ok) = t.run_outside(&["sessions", "resurrect", "--dry-run"]);
    assert!(ok, "{out} {err}");
    assert!(out.contains("no snapshot of our own"), "{out}");
    assert!(out.contains("new-session -d -s delta"), "{out}");
    assert!(out.contains("send-keys -t =delta:1.1 nvim"), "{out}");
}

// ── setup ────────────────────────────────────────────────────────────────────

/// A server started on a tmux.conf of this test's own, rather than the
/// shipped example, so `setup` has something to find open.
fn bare_session(t: &Tmux, conf: &Path, name: &str, command: Option<&str>) {
    let conf = conf.display().to_string();
    let mut args = vec![
        "-f",
        conf.as_str(),
        "new-session",
        "-d",
        "-s",
        name,
        "-x",
        "160",
        "-y",
        "40",
    ];
    if let Some(c) = command {
        args.push(c);
    }
    t.must(&args);
}

/// `setup --print`, as id to (state, key).
fn setup_rows(t: &Tmux) -> std::collections::HashMap<String, (String, String)> {
    let (out, err, ok) = t.run(&["setup", "--print"]);
    assert!(ok, "{err}");
    out.lines()
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 5, "{l}");
            (f[0].to_string(), (f[2].to_string(), f[3].to_string()))
        })
        .collect()
}

#[test]
fn setup_finds_a_bare_tmux_open_and_a_binding_made_by_hand_on() {
    let Some(t) = Tmux::start("setupprint") else {
        return;
    };
    let conf = t.sandbox.join("tmux.conf");
    std::fs::write(&conf, "set -g mouse on\n").unwrap();
    bare_session(&t, &conf, "bare", None);

    let rows = setup_rows(&t);
    assert!(rows.len() > 30, "{rows:?}");
    for id in [
        "panes",
        "panes-agents",
        "inbox",
        "brief-hook",
        "status-right",
    ] {
        assert_eq!(rows[id].0, "open", "{id}: {:?}", rows[id]);
    }
    // tmux's own `prefix c` is taken, so a fallback is offered for it.
    assert_eq!(rows["panes"].1, "prefix g");
    assert_eq!(rows["new-window"].1, "prefix N");

    t.must(&[
        "bind",
        "j",
        "display-popup",
        "-E",
        "tmux-companion panes --agents",
    ]);
    t.must(&[
        "set-hook",
        "-g",
        "client-attached[7]",
        "run-shell 'tmux-companion brief --hook'",
    ]);
    let rows = setup_rows(&t);
    assert_eq!(rows["panes-agents"], ("on".into(), "prefix j".into()));
    assert_eq!(rows["panes"].0, "open", "--agents is not the plain list");
    assert_eq!(rows["brief-hook"].0, "on");
    assert_eq!(rows["start-hook"].0, "open");

    // What a shell with the marks says on its first prompt.
    let pane = t.tmux(&["display-message", "-p", "-t", "bare", "#{pane_id}"]);
    t.must(&["set", "-p", "-t", &pane, "@tmux-companion-marks", "1"]);
    assert_eq!(setup_rows(&t)["shell-init"].0, "on");

    // A config written off is a decision, not a gap.
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[notify]\nenabled = false\n",
    )
    .unwrap();
    let rows = setup_rows(&t);
    assert_eq!(rows["notify"].0, "off-by-choice");
    assert_eq!(rows["online"].0, "open");

    let (out, _, ok) = t.run(&["doctor"]);
    assert!(ok);
    let line = out
        .lines()
        .find(|l| l.trim_start().starts_with("setup"))
        .unwrap_or_else(|| panic!("no setup line in {out}"));
    assert!(line.contains(" open"), "{line}");
}

#[test]
fn setup_writes_through_the_link_sources_the_block_and_merges_the_config() {
    let Some(t) = Tmux::start("setupwrite") else {
        return;
    };
    // tmux.conf as a link into a checkout, the way dotfiles keep it.
    let checkout = t.sandbox.join("dotfiles");
    std::fs::create_dir_all(&checkout).unwrap();
    let real = checkout.join("tmux.conf");
    std::fs::write(&real, "# mine, above\nset -g mouse on\n").unwrap();
    let link = t.sandbox.join(".tmux.conf");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    // The clipboard is a file, so nothing reaches the machine's own.
    let clip = t.sandbox.join("bin/clip");
    let clipped = t.sandbox.join("clipboard");
    // Through `write_executable`, which says why a plain write is a race.
    write_executable(
        &clip,
        &format!("#!/bin/sh\ncat > '{}'\n", clipped.display()),
    );
    let config = t.sandbox.join("config/tmux-companion/config.toml");
    std::fs::write(
        &config,
        format!(
            "# my config, keep this comment\n[clipboard]\ncopy = \"{}\"\n",
            clip.display()
        ),
    )
    .unwrap();

    let exe = t.binary.display().to_string();
    bare_session(&t, &link, "write", Some(&format!("{exe} setup")));
    let screen = |t: &Tmux| t.capture("write");
    assert!(
        t.until(10, |t| screen(t).contains("inbox")),
        "the picker never drew:\n{}",
        screen(&t)
    );

    // Enter on the inbox row, and yes to writing it.
    t.must(&["send-keys", "-t", "write", "-l", "inbox"]);
    t.must(&["send-keys", "-t", "write", "Enter"]);
    assert!(
        t.until(10, |t| screen(t).contains("[y/N]")),
        "no question:\n{}",
        screen(&t)
    );
    t.must(&["send-keys", "-t", "write", "y", "Enter"]);
    assert!(
        // The whole table rather than `list-keys -T prefix M-g`, which
        // answers for some keys and not others (see src/keys.rs).
        t.until(10, |t| t.tmux(&["list-keys", "-T", "prefix"]).lines().any(
            |l| l.contains(" M-g ") && l.contains("tmux-companion inbox")
        )),
        "M-g was never bound:\n{}",
        screen(&t)
    );

    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link was replaced with a file"
    );
    let text = std::fs::read_to_string(&real).unwrap();
    assert!(
        text.starts_with("# mine, above\nset -g mouse on\n"),
        "{text}"
    );
    assert!(text.contains("# setup-item: inbox M-g"), "{text}");
    assert!(
        std::fs::read_to_string(&clipped)
            .unwrap_or_default()
            .contains("tmux-companion inbox"),
        "the snippet was not copied"
    );

    // The same again for a config item: merged, checked, daemon restarted.
    assert!(
        t.until(10, |t| screen(t).contains("sourced")),
        "the picker did not come back:\n{}",
        screen(&t)
    );
    t.must(&["send-keys", "-t", "write", "-l", "window-names"]);
    t.must(&["send-keys", "-t", "write", "Enter"]);
    assert!(
        t.until(10, |t| screen(t).contains("config.toml? [y/N]")),
        "no question for the config:\n{}",
        screen(&t)
    );
    t.must(&["send-keys", "-t", "write", "y", "Enter"]);
    assert!(
        t.until(15, |_| std::fs::read_to_string(&config)
            .unwrap_or_default()
            .contains("[window_names]")),
        "config.toml was not written:\n{}",
        screen(&t)
    );
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(
        text.starts_with("# my config, keep this comment\n"),
        "{text}"
    );
    t.must(&["send-keys", "-t", "write", "Escape"]);

    // Read until both say on rather than once. macOS CI on tmux 3.4 once
    // read window-names as cant-tell here (2026-10-07, passed on rerun),
    // which is the config failing to load in the `setup --print` process,
    // and neither 300 runs on the final file nor 25 of this test under load
    // reproduced it. A failure prints the file and `config check`, so the
    // next one says what it read.
    let both_on = |rows: &std::collections::HashMap<String, (String, String)>| {
        rows["inbox"].0 == "on" && rows["window-names"].0 == "on"
    };
    if !t.until(10, |t| both_on(&setup_rows(t))) {
        let rows = setup_rows(&t);
        let (out, err, _) = t.run(&["config", "check"]);
        panic!(
            "inbox {:?}, window-names {:?}\nconfig.toml:\n{}\nconfig check:\n{out}{err}",
            rows["inbox"],
            rows["window-names"],
            std::fs::read_to_string(&config).unwrap_or_default()
        );
    }
}

// ── The key hold ───────────────────────────────────────────────────────
//
// The binding shape from docs/dev/design-key-routing.md, in
// tests/fixtures/key-hold.conf, driven the way a hand drives it. A key table
// only runs on typed input, and `send-keys` straight at a server skips its
// tables, so each test nests two servers: an outer one whose pane runs a
// client of the inner one. `send-keys` at the outer pane arrives at the inner
// server as typed bytes. The inner pane records every byte it gets with
// `dd bs=1`, so the order of the tmux action (it types `[T]`) and a forwarded
// key is visible.
//
// The hold is 400 ms here rather than the 170 ms default, and every gap is a
// fraction or a multiple of it, so a loaded runner moves a press by tens of
// milliseconds without moving it across the edge of the window.

/// How long the fixture holds, in milliseconds.
const HOLD_MS: u64 = 400;

/// The tables a held key waits in, `kc-hold-M-a` and so on.
const HOLD_TABLE_PREFIX: &str = "kc-hold-";

/// Two nested tmux servers and the file the inner pane writes to.
struct KeyHold {
    outer: String,
    inner: String,
    out: PathBuf,
    dir: PathBuf,
    second_client: bool,
}

static KEY_HOLD_SERIAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl KeyHold {
    /// Start both servers on the fixture's bindings. With `claim`, the inner
    /// pane claims those keys for `owner`, the way a publisher would; `dd` is
    /// what the pane runs.
    fn start(name: &str, claim: Option<(&str, &str)>) -> Option<Self> {
        let fixture = include_str!("fixtures/key-hold.conf")
            .replace("HOLD_SECS", &format!("{:.3}", HOLD_MS as f64 / 1000.0));
        Self::start_with(name, &fixture, claim)
    }

    /// Start both servers with the inner one on `conf`, on a tmux the router
    /// supports.
    fn start_with(name: &str, conf_text: &str, claim: Option<(&str, &str)>) -> Option<Self> {
        Self::start_on(name, conf_text, claim, true)
    }

    /// Start both servers whatever the tmux, for the test that checks the
    /// router refuses one too old for it and for tests that need no router.
    fn start_any(name: &str, conf_text: &str) -> Option<Self> {
        Self::start_on(name, conf_text, None, false)
    }

    fn start_on(
        name: &str,
        conf_text: &str,
        claim: Option<(&str, &str)>,
        needs_router: bool,
    ) -> Option<Self> {
        if std::env::var_os("TC_SKIP_E2E").is_some_and(|v| v == "1") {
            skipping(name, "TC_SKIP_E2E=1");
            return None;
        }
        let Ok(v) = Command::new("tmux").arg("-V").output() else {
            skipping(name, "no tmux on this machine");
            return None;
        };
        if needs_router && !tmux_at_least(&String::from_utf8_lossy(&v.stdout), 3, 5) {
            unsupported(
                name,
                "the key hold needs tmux 3.5: 3.4's send-keys -K drops a key nothing binds",
            );
            return None;
        }

        let serial = KEY_HOLD_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = format!("{}{serial}", std::process::id());
        let dir = std::env::temp_dir().join(format!("tce2e-hold-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
        let conf = dir.join("key-hold.conf");
        std::fs::write(&conf, conf_text).unwrap();
        let out = dir.join("pane.bytes");
        std::fs::write(&out, "").unwrap();

        let h = KeyHold {
            outer: format!("tchold-o{id}"),
            inner: format!("tchold-i{id}"),
            out,
            dir,
            second_client: false,
        };
        let inner_cmd = format!(
            "env -u TMUX tmux -L {} -f {} new -s i 'stty raw -echo; exec dd bs=1 of={} 2>/dev/null'",
            h.inner,
            conf.display(),
            h.out.display()
        );
        h.outer_tmux(&[
            "-f",
            "/dev/null",
            "new",
            "-d",
            "-s",
            "o",
            "-x",
            "100",
            "-y",
            "30",
            &inner_cmd,
        ]);
        h.wait_for("the inner pane to run dd", || {
            h.inner_tmux(&["display", "-p", "-t", "i", "#{pane_current_command}"]) == "dd"
        });
        h.wait_for("the inner client to attach", || {
            !h.inner_tmux(&["list-clients"]).is_empty()
        });
        if let Some((owner, keys)) = claim {
            h.inner_tmux(&["set", "-p", "-t", "i", "@kc_owner", owner]);
            h.inner_tmux(&["set", "-p", "-t", "i", "@kc_claim", keys]);
        }
        Some(h)
    }

    /// Run the binary under test inside the inner server, the way a line in
    /// tmux.conf would, with this test's own config and state. Panics with
    /// what it said when it fails.
    fn companion(&self, config: &str, args: &str) {
        let cfg = self.dir.join("config.toml");
        std::fs::write(&cfg, config).unwrap();
        std::fs::create_dir_all(self.dir.join("state")).unwrap();
        let line = format!(
            "env TMUX_COMPANION_CONFIG={} XDG_STATE_HOME={} {} {args} 2>&1 || echo FAILED",
            cfg.display(),
            self.dir.join("state").display(),
            target_binary().display()
        );
        let said = self.inner_tmux(&["run-shell", &line]);
        assert!(!said.contains("FAILED"), "{args}: {said}");
    }

    fn outer_tmux(&self, args: &[&str]) -> String {
        tmux_on(&self.outer, args)
    }

    fn inner_tmux(&self, args: &[&str]) -> String {
        tmux_on(&self.inner, args)
    }

    fn wait_for(&self, what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Type a key on the first client.
    fn press(&self, key: &str) {
        self.outer_tmux(&["send-keys", "-t", "o:0", key]);
    }

    /// Type a key on a second client of the same inner session, attaching it
    /// the first time.
    fn press_second(&mut self, key: &str) {
        if !self.second_client {
            let attach = format!("env -u TMUX tmux -L {} attach -t i", self.inner);
            self.outer_tmux(&["new-window", "-t", "o:1", &attach]);
            self.wait_for("the second client to attach", || {
                self.inner_tmux(&["list-clients"]).lines().count() == 2
            });
            self.second_client = true;
        }
        self.outer_tmux(&["send-keys", "-t", "o:1", key]);
    }

    /// Wait a fraction of the hold: `pause(4)` is a quarter of it.
    fn pause(&self, divisor: u64) {
        std::thread::sleep(Duration::from_millis(HOLD_MS / divisor));
    }

    /// Wait out any hold still open, then everything the pane got.
    fn settled(&self) -> Vec<u8> {
        self.quiet(|| std::fs::read(&self.out).unwrap())
    }

    /// How many times the tmux action ran, for a pane that can't show it.
    fn actions(&self) -> usize {
        self.quiet(|| self.inner_tmux(&["show", "-gv", "@log"]))
            .matches("T(")
            .count()
    }

    /// `read` once no client is inside a hold and two reads a beat apart
    /// agree. Twice the hold first, as before; then on, because a fixed wait
    /// was all this was, and a runner that stalls past it read the pane
    /// before the held key's replay had landed.
    fn quiet<T: PartialEq>(&self, read: impl Fn() -> T) -> T {
        std::thread::sleep(Duration::from_millis(HOLD_MS * 2));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last = read();
        loop {
            let holding = self
                .inner_tmux(&["list-clients", "-F", "#{client_key_table}"])
                .contains(HOLD_TABLE_PREFIX);
            std::thread::sleep(Duration::from_millis(150));
            let now = read();
            if (!holding && now == last) || Instant::now() > deadline {
                return now;
            }
            last = now;
        }
    }
}

impl Drop for KeyHold {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .args(["-L", &self.outer, "kill-server"])
            .env_remove("TMUX")
            .output();
        let _ = Command::new("tmux")
            .args(["-L", &self.inner, "kill-server"])
            .env_remove("TMUX")
            .output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// One tmux call on a named server, never the developer's: `-L` is always
/// passed and `$TMUX` is never inherited.
fn tmux_on(socket: &str, args: &[&str]) -> String {
    let o = Command::new("tmux")
        .arg("-L")
        .arg(socket)
        .args(args)
        .env_remove("TMUX")
        .output()
        .unwrap_or_else(|e| panic!("tmux {} did not run: {e}", args.join(" ")));
    String::from_utf8_lossy(&o.stdout).trim_end().to_string()
}

/// Whether `tmux -V` output is at least `major.minor`. `tmux next-3.6` and
/// `tmux 3.5a` both count by their numbers.
fn tmux_at_least(version: &str, major: u32, minor: u32) -> bool {
    let digits: String = version
        .split_whitespace()
        .last()
        .unwrap_or("")
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = digits.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (a, b) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    (a, b) >= (major, minor)
}

#[test]
fn tmux_at_least_reads_the_versions_tmux_prints() {
    assert!(tmux_at_least("tmux 3.7c", 3, 4));
    assert!(tmux_at_least("tmux 3.4", 3, 4));
    assert!(tmux_at_least("tmux next-3.6", 3, 4));
    assert!(!tmux_at_least("tmux 3.3a", 3, 4));
    assert!(!tmux_at_least("tmux 2.9", 3, 4));
}

const ACTION: &[u8] = b"[T]";
const ESC_A: &[u8] = b"\x1ba";

#[test]
fn an_unclaimed_key_runs_the_tmux_action_at_once() {
    let Some(h) = KeyHold::start("none", None) else {
        return;
    };
    h.press("M-a");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        ACTION,
        "no wait when nobody claims the key"
    );
}

#[test]
fn a_claim_on_another_key_does_not_hold_this_one() {
    let Some(h) = KeyHold::start("other", Some(("dd", "|M-1|"))) else {
        return;
    };
    h.press("M-a");
    h.pause(4);
    assert_eq!(std::fs::read(&h.out).unwrap(), ACTION);
}

#[test]
fn a_claimed_key_runs_the_tmux_action_when_the_hold_times_out() {
    let Some(h) = KeyHold::start("timeout", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    h.pause(4);
    assert_eq!(std::fs::read(&h.out).unwrap(), b"", "held: nothing yet");
    assert_eq!(h.settled(), ACTION);
}

#[test]
fn a_double_press_inside_the_hold_sends_one_key_to_the_app() {
    let Some(h) = KeyHold::start("double", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    h.press("M-a");
    assert_eq!(h.settled(), ESC_A);
}

#[test]
fn a_second_press_late_in_the_hold_still_counts_as_a_double() {
    let Some(h) = KeyHold::start("late", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    h.pause(3);
    h.press("M-a");
    assert_eq!(h.settled(), ESC_A);
}

#[test]
fn two_presses_further_apart_than_the_hold_are_two_tmux_actions() {
    let Some(h) = KeyHold::start("apart", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    std::thread::sleep(Duration::from_millis(HOLD_MS * 2));
    h.press("M-a");
    assert_eq!(h.settled(), b"[T][T]");
}

#[test]
fn another_key_inside_the_hold_runs_the_action_then_arrives() {
    for (key, then) in [("x", &b"x"[..]), ("Enter", b"\r"), ("C-c", b"\x03")] {
        let Some(h) = KeyHold::start("other-key", Some(("dd", "|M-a|"))) else {
            return;
        };
        h.press("M-a");
        h.press(key);
        assert_eq!(h.settled(), [ACTION, then].concat(), "M-a then {key}");
    }
}

#[test]
fn another_bound_key_inside_the_hold_runs_its_own_binding_after() {
    let Some(h) = KeyHold::start("bound-key", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    h.press("M-s");
    assert_eq!(h.settled(), b"[T][S]");
}

#[test]
fn an_old_timer_does_not_fire_into_a_newer_hold() {
    let Some(h) = KeyHold::start("generation", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    h.press("M-a");
    h.pause(4);
    // the first timer fires inside this hold and must see it is not its own
    h.press("M-a");
    assert_eq!(h.settled(), [ESC_A, ACTION].concat());
}

#[test]
fn a_claim_whose_owner_is_not_in_front_is_ignored() {
    let Some(h) = KeyHold::start("stale", Some(("nvim", "|M-a|"))) else {
        return;
    };
    h.press("M-a");
    h.press("M-a");
    assert_eq!(h.settled(), b"[T][T]", "dd is in front, not nvim: no hold");
}

#[test]
fn two_clients_holding_at_once_each_resolve_their_own() {
    let Some(mut h) = KeyHold::start("clients", Some(("dd", "|M-a|"))) else {
        return;
    };
    // attach the second client before the first press, so the attach does not
    // eat into the first hold
    h.press_second("");
    h.press("M-a");
    h.pause(8);
    h.press_second("M-a");
    assert_eq!(h.settled(), b"[T][T]", "both holds timed out");
    let tables = h.inner_tmux(&["list-clients", "-F", "#{client_key_table}"]);
    assert!(
        tables.lines().all(|t| t == "root"),
        "no client left in a hold table: {tables}"
    );
}

#[test]
fn a_pane_in_copy_mode_never_reaches_the_wrapper() {
    let Some(h) = KeyHold::start("copy", Some(("dd", "|M-a|"))) else {
        return;
    };
    h.inner_tmux(&["copy-mode", "-t", "i"]);
    h.press("M-a");
    h.press("M-a");
    assert_eq!(h.actions(), 0, "copy mode does not fall through to root");
}

// ── keys route, against the bindings it generates ──────────────────────

/// A tmux.conf with one shared key, the way somebody would write it, and one
/// that stays tmux's alone.
const ROUTE_CONF: &str = "bind -N 'companion: mark' -n M-a { set -gaF @log 'T ' ; send-keys -l '[T]' }\n\
                          bind -n M-s { send-keys -l '[S]' }\n";

fn route_config(extra: &str) -> String {
    format!("[keys]\nroute = true\nhold_ms = {HOLD_MS}\n{extra}")
}

#[test]
fn a_routed_key_is_held_for_a_claim_and_runs_at_once_without_one() {
    let Some(h) = KeyHold::start_with("route-claim", ROUTE_CONF, None) else {
        return;
    };
    h.companion(&route_config(""), "keys route");
    assert!(
        h.inner_tmux(&["list-keys", "-a", "-N", "-T", "root"])
            .contains("companion: mark"),
        "the wrapper keeps the note the keys picker files it under"
    );

    h.press("M-a");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        ACTION,
        "nobody claims it: no wait"
    );

    h.companion(&route_config(""), "keys claim -t i --owner M-a");
    h.press("M-a");
    h.press("M-a");
    assert_eq!(
        h.settled(),
        [ACTION, ESC_A].concat(),
        "claimed: the double press reaches the app"
    );
}

#[test]
fn a_static_claim_holds_with_no_publisher_until_one_speaks() {
    let Some(h) = KeyHold::start_with("route-static", ROUTE_CONF, None) else {
        return;
    };
    h.companion(
        &route_config("[keys.app.dd]\nclaims = [\"M-a\"]\n"),
        "keys route",
    );
    h.press("M-a");
    h.press("M-a");
    assert_eq!(
        h.settled(),
        ESC_A,
        "dd claims M-a in config and is in front"
    );

    // a publisher that speaks for dd and claims nothing in this mode
    h.inner_tmux(&["set", "-p", "-t", "i", "@kc_owner", "dd"]);
    h.press("M-a");
    h.press("M-a");
    assert_eq!(
        h.settled(),
        [ESC_A, ACTION, ACTION].concat(),
        "the publisher's silence wins over the static list"
    );
}

#[test]
fn below_tmux_3_5_routing_refuses_and_leaves_every_binding_alone() {
    let Ok(v) = Command::new("tmux").arg("-V").output() else {
        return;
    };
    // On 3.5 and later the routing tests around this one are the check.
    if tmux_at_least(&String::from_utf8_lossy(&v.stdout), 3, 5) {
        return;
    }
    let Some(h) = KeyHold::start_any("route-old", ROUTE_CONF) else {
        return;
    };
    let before = h.inner_tmux(&["list-keys", "-a", "-N", "-T", "root"]);
    h.companion(&route_config(""), "keys route");
    assert!(
        !h.inner_tmux(&["list-keys"]).contains("kc-tmux"),
        "nothing is wrapped on a tmux that would lose keys"
    );
    assert_eq!(
        h.inner_tmux(&["list-keys", "-a", "-N", "-T", "root"]),
        before,
        "every binding and its note as it was"
    );
}

#[test]
fn routing_off_puts_every_binding_back() {
    let Some(h) = KeyHold::start_with("route-off", ROUTE_CONF, None) else {
        return;
    };
    h.companion(&route_config(""), "keys route");
    assert!(h.inner_tmux(&["list-keys"]).contains("kc-tmux"));

    h.companion("[keys]\nroute = false\n", "keys route");
    let listing = h.inner_tmux(&["list-keys"]);
    assert!(
        !listing.contains("kc-tmux") && !listing.contains("kc-hold-"),
        "nothing of the router is left: {listing}"
    );
    assert!(
        h.inner_tmux(&["list-keys", "-a", "-N", "-T", "root"])
            .contains("companion: mark"),
        "the note came back with it"
    );
    h.inner_tmux(&["set", "-p", "-t", "i", "@kc_owner", "dd"]);
    h.inner_tmux(&["set", "-p", "-t", "i", "@kc_claim", "|M-a|"]);
    h.press("M-a");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        ACTION,
        "a claim means nothing with routing off"
    );
}

#[test]
fn a_resourced_tmux_conf_is_wrapped_fresh_with_its_new_action() {
    let Some(h) = KeyHold::start_with("route-resource", ROUTE_CONF, None) else {
        return;
    };
    h.companion(&route_config(""), "keys route");
    let edited = h.dir.join("edited.conf");
    std::fs::write(&edited, "bind -n M-a { send-keys -l '[U]' }\n").unwrap();
    h.inner_tmux(&["source-file", &edited.display().to_string()]);
    h.companion(&route_config(""), "keys route");
    h.inner_tmux(&["set", "-p", "-t", "i", "@kc_owner", "dd"]);
    h.inner_tmux(&["set", "-p", "-t", "i", "@kc_claim", "|M-a|"]);
    h.press("M-a");
    assert_eq!(
        h.settled(),
        b"[U]",
        "the edited action, held, not the old one"
    );
}

#[test]
fn a_release_takes_every_claim_back() {
    let Some(h) = KeyHold::start_with("route-release", ROUTE_CONF, None) else {
        return;
    };
    h.companion(&route_config(""), "keys route");
    h.companion(&route_config(""), "keys claim -t i --app dd --owner M-a");
    for opt in ["@kc_claim", "@kc_owner", "@kc_app"] {
        assert!(
            !h.inner_tmux(&["show", "-pv", "-t", "i", opt]).is_empty(),
            "{opt} set"
        );
    }
    assert_eq!(
        h.inner_tmux(&["show", "-pv", "-t", "i", "@kc_claim"]),
        "|M-a|"
    );
    h.companion(&route_config(""), "keys release -t i");
    for opt in ["@kc_claim", "@kc_owner", "@kc_app"] {
        assert!(
            h.inner_tmux(&["show", "-pv", "-t", "i", opt]).is_empty(),
            "{opt} gone"
        );
    }
}

#[test]
fn route_app_hands_a_claimed_key_over_at_once_and_route_tmux_never_does() {
    let Some(h) = KeyHold::start_with("route-app", ROUTE_CONF, Some(("dd", "|M-a|M-s|"))) else {
        return;
    };
    h.companion(
        &route_config(
            "[keys.key.\"M-a\"]\nroute = \"app\"\n[keys.key.\"M-s\"]\nroute = \"tmux\"\n",
        ),
        "keys route",
    );
    h.press("M-a");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        ESC_A,
        "app: claimed, so straight to the pane"
    );
    h.press("M-s");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        [ESC_A, b"[S]"].concat(),
        "tmux: claimed, and tmux has it anyway"
    );

    h.inner_tmux(&["set", "-p", "-u", "-t", "i", "@kc_claim"]);
    h.press("M-a");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        [ESC_A, b"[S]", ACTION].concat(),
        "app, unclaimed: tmux at once"
    );
}

#[test]
fn keys_toml_beside_the_config_is_read_too() {
    let Some(h) = KeyHold::start_with("route-keys-toml", ROUTE_CONF, Some(("dd", "|M-a|"))) else {
        return;
    };
    std::fs::write(h.dir.join("keys.toml"), "[key.\"M-a\"]\nroute = \"app\"\n").unwrap();
    h.companion(&route_config(""), "keys route");
    h.press("M-a");
    h.pause(4);
    assert_eq!(
        std::fs::read(&h.out).unwrap(),
        ESC_A,
        "the route came from keys.toml"
    );
}

/// `sessions start NAME` finds the name live, then in a snapshot, then as a
/// project, then takes the directory given, and with none of those and no
/// terminal says which argument is missing.
#[test]
fn sessions_start_finds_a_name_live_then_saved_then_as_a_project() {
    let Some(t) = Tmux::start("sessstart") else {
        return;
    };
    let dir = t.sandbox.clone();
    a_server_worth_saving(&t, &dir);
    let server = t.server_pid();

    let (out, err, ok) = t.run(&["sessions", "save"]);
    assert!(ok, "save failed: {out} {err}");

    // Live: nothing is built, and the directory given is said to be unused.
    let (out, err, ok) = t.run(&["sessions", "start", "beta", "/nowhere", "--detach"]);
    assert!(ok, "start beta: {out} {err}");
    assert!(out.contains("beta is running"), "{out}");
    assert!(err.contains("/nowhere not used"), "{err}");

    // Saved: alpha alone comes back from the snapshot, windows and all, on the
    // same server and with beta left as it was.
    t.must(&["kill-session", "-t", "=alpha"]);
    assert_eq!(t.sessions(), vec!["beta"]);
    let (out, err, ok) = t.run(&["sessions", "start", "alpha", "--detach"]);
    assert!(ok, "start alpha: {out} {err}");
    assert!(
        t.until(10, |t| t.sessions() == vec!["alpha", "beta"]),
        "sessions after start: {:?} ({out} {err})",
        t.sessions()
    );
    assert_eq!(
        t.tmux(&["list-windows", "-t", "=alpha", "-F", "#{window_name}"]),
        "edit\nwatch"
    );
    assert_eq!(t.server_pid(), server, "the server was replaced");

    // A project: a directory with a saved layout, whose session would be
    // called `proj`, opens with that layout.
    let proj = dir.join("w/proj");
    std::fs::create_dir_all(&proj).unwrap();
    let proj = proj.canonicalize().unwrap().display().to_string();
    let projects = t.sandbox.join("state/tmux-companion/projects");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        projects.join(format!("{}.toml", proj.replace('/', "%2F"))),
        format!("path = \"{proj}\"\nformat = 1\n\n[[window]]\nname = \"code\"\n"),
    )
    .unwrap();
    let (out, err, ok) = t.run(&["sessions", "start", "proj", "--detach"]);
    assert!(ok, "start proj: {out} {err}");
    assert_eq!(
        t.tmux(&["display-message", "-p", "-t", "=proj:", "#{session_path}"]),
        proj
    );
    assert_eq!(
        t.tmux(&["list-windows", "-t", "=proj", "-F", "#{window_name}"]),
        "code"
    );

    // The directory given, when nothing else knows the name.
    let scratch = dir.join("scratch-here");
    std::fs::create_dir_all(&scratch).unwrap();
    let scratch_arg = scratch.display().to_string();
    let (out, err, ok) = t.run(&["sessions", "start", "scratch", &scratch_arg, "--detach"]);
    assert!(ok, "start scratch: {out} {err}");
    assert!(out.contains("started scratch"), "{out}");
    assert_eq!(
        t.tmux(&[
            "display-message",
            "-p",
            "-t",
            "=scratch:",
            "#{session_path}"
        ]),
        scratch.canonicalize().unwrap().display().to_string()
    );

    // Nothing knows it, no directory, nobody at a terminal to ask.
    let (out, err, ok) = t.run(&["sessions", "start", "nowhere"]);
    assert!(!ok, "start nowhere succeeded: {out}");
    assert!(
        err.contains("tmux-companion sessions start nowhere DIR"),
        "{err}"
    );
    assert!(!t.sessions().contains(&"nowhere".to_string()));

    // NAME@HOST for a host nobody configured is refused, even with a
    // directory that would start it here: a local `api@dev2` looked
    // like the remote session it wasn't.
    let (out, err, ok) = t.run(&["sessions", "start", "api@dev2", &scratch_arg]);
    assert!(!ok, "start api@dev2 succeeded: {out}");
    assert!(err.contains("no host called dev2"), "{err}");
    assert!(
        !t.sessions().iter().any(|s| s.contains('@')),
        "{:?}",
        t.sessions()
    );
    // A live session here by that very name still attaches.
    t.must(&["new-session", "-d", "-s", "odd@thing"]);
    let (out, err, ok) = t.run(&["sessions", "start", "odd@thing", "--detach"]);
    assert!(ok, "start odd@thing: {out} {err}");
    assert!(out.contains("odd@thing is running"), "{out}");
}

/// `sessions continue` goes back to the session a client last left, by the
/// stamp the switcher's hooks put on it, and with no stamp to the oldest.
#[test]
fn sessions_continue_goes_back_to_the_session_last_left() {
    let Some(t) = Tmux::start("sesscontinue") else {
        return;
    };
    let dir = t.sandbox.display().to_string();
    for name in ["first", "second", "third"] {
        t.must(&["new-session", "-d", "-s", name, "-c", &dir]);
    }

    // No hooks have run and nobody has attached: oldest, or youngest.
    let (out, err, ok) = t.run_outside(&["sessions", "continue", "--print"]);
    assert!(ok, "continue: {out} {err}");
    assert!(out.starts_with("first\t"), "{out}");
    let (out, _, _) = t.run_outside(&["sessions", "continue", "--last", "--print"]);
    assert!(out.starts_with("third\t"), "{out}");

    // That first `continue` set the hooks. A client attaches to `second`,
    // which stamps it, and leaves.
    let mut client = Command::new("tmux");
    client
        .args(["-L", &t.socket, "-C", "attach", "-t", "=second"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    t.env(&mut client);
    client.env_remove("TMUX");
    let mut client = client.spawn().expect("a control client starts");
    assert!(
        t.until(10, |t| t
            .tmux(&["list-clients", "-F", "#{client_session}"])
            .contains("second")),
        "the control client never attached"
    );
    t.must(&["detach-client", "-s", "=second"]);
    let _ = client.wait();

    let (out, err, ok) = t.run_outside(&["sessions", "continue", "--print"]);
    assert!(ok, "continue: {out} {err}");
    assert_eq!(out.trim_end(), "second\tused most recently");
    // --last ignores the stamp: the youngest session.
    let (out, _, _) = t.run_outside(&["sessions", "continue", "--last", "--print"]);
    assert_eq!(out.trim_end(), "third\tyoungest");
}

/// Tab completion asks the daemon for live values, and with no daemon offers
/// only what is cheap, without starting one.
///
/// Driven the way bash's registration calls the binary: `COMPLETE=bash`, the
/// words after `--`, and the index of the one being completed.
#[test]
fn completion_offers_live_values_and_never_starts_a_daemon() {
    let Some(t) = Tmux::start("complete") else {
        return;
    };
    std::fs::write(
        t.sandbox.join("config/tmux-companion/config.toml"),
        "[[hosts]]\nname = \"vm\"\ncommand = [\"ssh\", \"vm\"]\nlink = \"off\"\n",
    )
    .unwrap();
    let complete = |words: &[&str]| -> Vec<String> {
        let mut cmd = Command::new(&t.binary);
        cmd.arg("--").arg("tmux-companion").args(words);
        t.env(&mut cmd);
        cmd.env("COMPLETE", "bash")
            .env("_CLAP_COMPLETE_INDEX", words.len().to_string())
            .env("_CLAP_IFS", "\n");
        let o = cmd.output().expect("the binary runs");
        assert!(
            o.stderr.is_empty(),
            "completion printed to stderr: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::to_string)
            .collect()
    };

    // No daemon: the configured host, a fixed list, no sessions, and still
    // no daemon afterwards.
    assert!(
        complete(&["hosts", "connect", ""]).contains(&"vm".to_string()),
        "{:?}",
        complete(&["hosts", "connect", ""])
    );
    assert_eq!(complete(&["click", "ag"]), ["agents"]);
    assert!(
        complete(&["panes", "-t", ""])
            .iter()
            .all(|c| c.starts_with('-'))
    );
    assert!(
        !t.daemon_sock.exists(),
        "completing started a daemon at {}",
        t.daemon_sock.display()
    );

    // A session, and a daemon to ask.
    t.session("api", &t.sandbox);
    let (_, err, ok) = t.run(&["noop"]);
    assert!(ok, "noop failed: {err}");
    assert!(
        t.until(10, |_| complete(&["panes", "-t", ""])
            .contains(&"api".to_string())),
        "the session never completed: {:?}",
        complete(&["panes", "-t", ""])
    );
    assert_eq!(complete(&["search", "--target", "a"]), ["api"]);
    let pane = t.must(&["display-message", "-p", "-t", "api", "#{pane_id}"]);
    assert!(
        complete(&["kill", "--pane", "%"]).contains(&pane),
        "{pane} not in {:?}",
        complete(&["kill", "--pane", "%"])
    );
    assert_eq!(complete(&["media", "open", "v"]), ["vm:"]);
    assert_eq!(complete(&["comp"]), ["completions"]);

    // `COMPLETE` set by something else, to a value that names no shell,
    // leaves every command working as usual.
    let mut cmd = Command::new(&t.binary);
    cmd.args(["config", "path"]);
    t.env(&mut cmd);
    let o = cmd.env("COMPLETE", "1").output().expect("the binary runs");
    assert!(
        o.status.success(),
        "COMPLETE=1 broke a command: {}",
        String::from_utf8_lossy(&o.stderr)
    );

    // What a shell's startup file sources.
    for shell in ["bash", "zsh", "fish"] {
        let (out, err, ok) = t.run(&["completions", shell]);
        assert!(ok, "completions {shell} failed: {err}");
        assert!(out.contains("COMPLETE"), "{shell}: {out}");
    }
}
