//! The daemon's protocol: one JSON [`Request`] line in, one JSON [`Response`]
//! line out, and one arguments struct per command.
//!
//! [`crate::daemon::Daemon`] speaks it for you. The types are here for a
//! client in another language, which needs only the shape of the two lines:
//!
//! ```text
//! {"cmd":"gst","args":{"path":"/src/app"},"version":""}
//! {"output":"#[fg=colour235,bg=colour209] main ...","error":null,"version":"0.7.0+..."}
//! ```
//!
//! `args` is the command's struct from this module, serialised. Every field
//! has a default, so `{}` is a whole request, and none takes a field it does
//! not know: a misspelt or newer field is an error naming it, not a silently
//! different answer. `version` is the sender's build and may be empty.

use serde::{Deserialize, Serialize};

/// This build, as `<version>+<seconds>.<commit>`, with `-dirty` on the end
/// when the tree had uncommitted changes, or `<version>+<seconds>` when git
/// was not there to ask.
///
/// The stamp comes from `build.rs` and changes with every compile, because
/// during development every build carries the same version number and the
/// question a client actually needs answered is "is the daemon running the
/// binary I just installed". The seconds sit right after the `+` as a plain
/// run of digits, which is the part that gets compared; the commit is for a
/// person reading it.
pub fn build_id() -> String {
    BUILD_ID.to_string()
}

#[doc(hidden)]
/// `__accent`: a session's theme colour, for a picker's paint.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AccentArgs {
    /// `#{session_id}`, the `$N` at the end of a popup's `$TMUX`, with or
    /// without the `$`.
    pub session: String,
}

#[doc(hidden)]
/// `agent`: what an agent says about itself, and which pane it is in.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentArgs {
    /// `#{pane_id}`, from `$TMUX_PANE` in the hook's environment.
    pub pane: String,
    /// Busy, asked or done; nothing forgets what the pane last said, so the
    /// window's quiet time decides again.
    #[serde(default)]
    pub state: Option<crate::panes::Report>,
}

#[doc(hidden)]
/// What the daemon knows that `setup` asks about: the answer to `__setup`.
///
/// A response rather than an args struct, since the request carries nothing.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct SetupFacts {
    /// Whether any agent has reported through its hooks since the daemon
    /// started.
    #[serde(default)]
    pub agent_reported: bool,
}

#[doc(hidden)]
/// `quiet`: how long to be quiet for, zero for off, nothing to only ask; and
/// a Focus that started or ended.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct QuietArgs {
    /// Seconds of quiet from now; `Some(0)` turns it off; `None` asks.
    #[serde(default)]
    pub secs: Option<u64>,
    /// A Focus started, under this name: quiet until it ends.
    #[serde(default)]
    pub focus: Option<String>,
    /// The Focus ended.
    #[serde(default)]
    pub focus_off: bool,
}

#[doc(hidden)]
/// `__hosts`: every host and its link, after an optional ask or reload.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostsArgs {
    /// Start or retry a host's link now: its name, or empty for every host.
    #[serde(default)]
    pub connect: Option<String>,
    /// Read `[[hosts]]` and `@tc-hosts` again first.
    #[serde(default)]
    pub reload: bool,
    /// With `forget_session`, the host whose cached row to forget.
    #[serde(default)]
    pub forget_host: Option<String>,
    /// The session whose cached row to forget; the next poll brings it back
    /// if it is still there.
    #[serde(default)]
    pub forget_session: Option<String>,
}

#[doc(hidden)]
/// `__host_dirs`: a host's directories, through its link.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostDirsArgs {
    /// The host, by its name in `hosts`.
    pub host: String,
}

#[doc(hidden)]
/// `__mirror_windows`: the host's windows for one mirror session, as the
/// daemon last heard them over the link.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MirrorWindowsArgs {
    /// The host, `@tc-host`.
    pub host: String,
    /// The session on the host, `@tc-remote`.
    pub remote: String,
}

#[doc(hidden)]
/// `__link_segments`: one session's bar segments, for a bridge.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LinkSegmentsArgs {
    /// `#{session_name}`.
    pub session: String,
}

#[doc(hidden)]
/// `__link_watch`: what a bridge's `watch` waits on. Answered at once
/// without `since`, otherwise once something may have changed after the
/// generation it names, or after a while with nothing.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LinkWatchArgs {
    /// The generation the last answer carried.
    #[serde(default)]
    pub since: Option<u64>,
    /// The machine whose grouped sessions' segments are wanted: their
    /// `@tc-mirror`.
    #[serde(default)]
    pub machine: String,
}

/// `__media_handle`: a bridge asking its daemon which file a handle names,
/// for the machine its `watch` named.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MediaHandleArgs {
    /// The handle, as hex.
    pub handle: String,
    /// The machine reading.
    pub machine: String,
}

/// `__media_open`: a bridge passing on another machine's `media open`.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MediaOpenArgs {
    /// The path as the other machine gave it; `~` is this machine's home.
    pub path: String,
    /// The machine asking.
    pub machine: String,
}

/// `media-play`: offer a file to the machine whose mirror shows this pane.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MediaPlayArgs {
    /// The file, absolute.
    pub path: String,
    /// The pane it was asked from, `%N`.
    #[serde(default)]
    pub pane: Option<String>,
}

/// `media`: what's playing from other hosts, or stop some of it.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MediaArgs {
    /// Stop the stream with this file name.
    #[serde(default)]
    pub stop: Option<String>,
    /// Stop every stream.
    #[serde(default)]
    pub all: bool,
}

/// `media-open`: ask a host to offer one of its files here.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MediaOpenHostArgs {
    /// The host's name.
    pub host: String,
    /// The path on it.
    pub path: String,
}

/// `chunk`: one action on the chunk clock's sitting.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChunkArgs {
    /// `status`, `snooze`, `reset`, `close` or `budget`.
    pub action: String,
    /// `status` as JSON.
    #[serde(default)]
    pub json: bool,
    /// `budget`'s duration, in seconds.
    #[serde(default)]
    pub budget_secs: Option<u64>,
}

/// `health`: say why the mark is up, and forget the failures when asked to.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HealthArgs {
    /// Forget the failures once they're listed.
    #[serde(default)]
    pub ack: bool,
}

/// `health note`: set, replace or clear one source's note on the mark.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HealthNoteArgs {
    /// Who says it: the key it is replaced and cleared by.
    pub source: String,
    /// What it says; ignored with `clear`.
    #[serde(default)]
    pub text: Option<String>,
    /// Take the source's note away instead.
    #[serde(default)]
    pub clear: bool,
    /// Seconds until it stops being said unless set again.
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

/// [`build_id`] as a compile-time constant.
///
/// Exists because clap's `version` attribute takes a `&'static str` and cannot
/// call a function, and having two spellings of the build id would be two
/// things to keep in step. `build_id()` returns this.
pub const BUILD_ID: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("TMUX_COMPANION_BUILD"));

/// One line from a client: which command, its arguments, and which build sent
/// it.
#[derive(Serialize, Deserialize, Debug)]
pub struct Request {
    /// Command name, matched by the server's dispatch.
    pub cmd: String,
    /// The command's own args struct, serialised.
    pub args: serde_json::Value,
    /// The client's build id.
    ///
    /// Defaulted rather than required so a daemon from before this field
    /// existed can still read a new client's request: serde ignores what it
    /// does not know, and this side supplies nothing when the other end is
    /// old.
    #[serde(default)]
    pub version: String,
}

/// One line back: what to print, what went wrong, and which build answered.
#[derive(Serialize, Deserialize, Debug)]
pub struct Response {
    /// What the client prints, which for a segment is tmux markup.
    pub output: String,
    /// Set when the command failed; the client prints it to stderr.
    pub error: Option<String>,
    /// The daemon's build id, empty from a daemon that predates the field.
    #[serde(default)]
    pub version: String,
}

impl Response {
    /// A successful response.
    pub fn ok(output: String) -> Self {
        Self {
            output,
            error: None,
            version: build_id(),
        }
    }

    /// A failed one, with empty output.
    pub fn err(e: impl std::fmt::Display) -> Self {
        Self {
            output: String::new(),
            error: Some(e.to_string()),
            version: build_id(),
        }
    }
}

// ── Per-command arguments ────────────────────────────────────────────────────
//
// One struct per command, serialised by the client and deserialised by the
// handler, so the clap flags, the wire and the handler share a single
// definition.  What this replaces was a hand-built `json!` block on one side
// and `req.args["name"]` reads on the other, where a key that was never sent,
// or was sent under a different spelling, read back as `None` and silently
// changed behaviour instead of failing.
//
// `deny_unknown_fields` is what turns that class of drift into an error with a
// field name in it.  It also means a new client talking to a daemon from an
// older build gets a parse error rather than a wrong answer, which is the
// symptom the version handshake in phase 0 step 10 turns into a restart.

use std::path::PathBuf;

use crate::tmux::format::Style;

/// Arguments for `gst`, the git status segment.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GstArgs {
    /// Repository path; `None` means the server's own working directory.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Pane pid, which turns on the suspended-job marker.  Never sent by
    /// `status-right`: it costs a whole-process-table scan.
    #[serde(default)]
    pub pane_pid: Option<u32>,
    /// Bypass the cache for this call. The fresh result is still stored.
    #[serde(default)]
    pub force: bool,
    /// Fill, outline or outline-bright.
    #[serde(default)]
    pub style: Style,
    /// Omit the trailing end cap.
    #[serde(default)]
    pub no_cap: bool,
    /// Middle-ellipsize a branch name longer than this.
    #[serde(default)]
    pub branch_max_len: Option<usize>,
    /// Draw the git glyph before the branch name.
    #[serde(default)]
    pub branch_icon: bool,
    /// Cache freshness window in seconds.  Zero disables the cache.
    #[serde(default = "default_ttl_secs")]
    pub ttl_secs: f64,
}

/// Arguments for `status-right`, the whole right-hand side in one call.
///
/// Deliberately not `GstArgs`: there is no `pane_pid` here and no `no_cap`,
/// because the server sets both itself.  A shared struct would offer the
/// caller two fields that do nothing.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StatusRightArgs {
    /// The active pane's directory.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Fill, outline or outline-bright.
    #[serde(default)]
    pub style: Style,
    /// Middle-ellipsize a branch name longer than this.
    #[serde(default)]
    pub branch_max_len: Option<usize>,
    /// Draw the git glyph before the branch name.
    #[serde(default)]
    pub branch_icon: bool,
    /// Bypass the git cache for this call.
    #[serde(default)]
    pub force: bool,
    /// Git cache freshness window in seconds. Bandwidth is always live.
    #[serde(default = "default_ttl_secs")]
    pub ttl_secs: f64,
}

/// Arguments for `clients`, the multi-client indicator.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct ClientsArgs {
    /// `#{session_attached}`: clients attached to this session, including this one.
    #[serde(default)]
    pub session_attached: u32,
    /// `#{window_active_clients}`: clients with this window active.
    #[serde(default)]
    pub window_active_clients: u32,
}

/// Arguments for `sh-jobs`, the stopped-and-background-jobs segment.
///
/// Also what the deprecated `vim-bg` sends: the old name is the new command
/// with the default job table, so one struct serves both.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct ShJobsArgs {
    /// The pane whose descendants to look through.
    #[serde(default)]
    pub pane_pid: u32,
}

#[doc(hidden)]
/// Arguments for `dirs`: a directory source's command, for the daemon to run
/// or to answer from its cache.
///
/// The client works out what to run and what to watch, so a daemon started
/// from another environment still runs the client's source: `env` carries
/// the variables the source reads, such as zoxide's `_ZO_DATA_DIR`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct DirsArgs {
    /// The command, one absolute path per line on its standard output.
    pub command: Vec<String>,
    /// Variables to run it with.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// A file whose modification time says when the answer changed: the
    /// source's database. Without one the answer is kept for a fixed time.
    #[serde(default)]
    pub watch: Option<String>,
}

/// Arguments for `keys`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct KeysArgs {
    /// Only rows whose note or chord contains this.
    #[serde(default)]
    pub query: String,
    /// Rebuild from tmux even if the cached rows look current.
    #[serde(default)]
    pub refresh: bool,
}

/// The default `--ttl`, kept here rather than imported from `server::state` so
/// the wire types do not depend on the server.
pub(crate) fn default_ttl_secs() -> f64 {
    5.0
}

/// The defaults are the ones a request that leaves every field out gets, read
/// from the serde attributes rather than written a second time here.
impl Default for GstArgs {
    fn default() -> Self {
        serde_json::from_str("{}").expect("every GstArgs field has a serde default")
    }
}

/// As for [`GstArgs`]: the wire's defaults, from the serde attributes.
impl Default for StatusRightArgs {
    fn default() -> Self {
        serde_json::from_str("{}").expect("every StatusRightArgs field has a serde default")
    }
}

impl Request {
    /// Build a request from a typed args struct.
    ///
    /// Serialisation of a struct of plain fields cannot fail, so this does not
    /// return a `Result`: a panic here would mean the struct grew a field
    /// serde cannot represent, which is a bug to fix rather than an error to
    /// handle at a call site.
    pub fn build<T: Serialize>(cmd: &str, args: &T) -> Self {
        Self {
            cmd: cmd.to_string(),
            args: serde_json::to_value(args).expect("args struct is serialisable"),
            version: build_id(),
        }
    }

    /// A request with arguments already in JSON form.
    ///
    /// For the diagnostics and the tests, which have a `Value` rather than a
    /// typed struct. Everything else goes through `build`.
    pub fn raw(cmd: &str, args: serde_json::Value) -> Self {
        Self {
            cmd: cmd.to_string(),
            args,
            version: build_id(),
        }
    }

    /// Read this request's arguments as `T`, naming the command and the field
    /// serde tripped on.
    pub fn parse_args<T: serde::de::DeserializeOwned>(&self) -> anyhow::Result<T> {
        serde_json::from_value(self.args.clone())
            .map_err(|e| anyhow::anyhow!("invalid {} args: {}", self.cmd, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_constant_and_the_function_cannot_drift() {
        // clap takes the constant and the wire handshake takes the function,
        // so a build where they disagree would report one version and compare
        // another.
        assert_eq!(build_id(), BUILD_ID);
        assert!(BUILD_ID.contains('+'), "{BUILD_ID}");
        assert!(
            BUILD_ID.starts_with(env!("CARGO_PKG_VERSION")),
            "{BUILD_ID}"
        );
    }

    #[test]
    fn the_stamp_starts_with_a_run_of_digits_whatever_follows() {
        // The seconds are what a snapshot header compares numerically, so
        // the commit that build.rs appends must come after them, never
        // before or instead.
        let (_, stamp) = BUILD_ID.split_once('+').expect("a stamp");
        let digits: String = stamp.chars().take_while(char::is_ascii_digit).collect();
        assert!(!digits.is_empty(), "{BUILD_ID}");
        assert!(digits.parse::<u64>().is_ok(), "{BUILD_ID}");
        let rest = &stamp[digits.len()..];
        assert!(rest.is_empty() || rest.starts_with('.'), "{BUILD_ID}");
    }

    #[test]
    fn response_ok_has_no_error() {
        let r = Response::ok("hello".into());
        assert_eq!(r.output, "hello");
        assert!(r.error.is_none());
    }

    #[test]
    fn response_err_has_empty_output() {
        let r = Response::err("boom");
        assert_eq!(r.output, "");
        assert_eq!(r.error.as_deref(), Some("boom"));
    }

    #[test]
    fn request_serde_roundtrip() {
        let req = Request::raw("gst", serde_json::json!({"path": "/tmp"}));
        let json = serde_json::to_string(&req).unwrap();
        let decoded: Request = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.cmd, "gst");
        assert_eq!(decoded.args["path"], "/tmp");
    }

    #[test]
    fn response_serde_roundtrip_ok() {
        let r = Response::ok("result".into());
        let json = serde_json::to_string(&r).unwrap();
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.output, "result");
        assert!(decoded.error.is_none());
    }

    #[test]
    fn response_serde_roundtrip_err() {
        let r = Response::err("oops");
        let json = serde_json::to_string(&r).unwrap();
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.output, "");
        assert_eq!(decoded.error.as_deref(), Some("oops"));
    }

    #[test]
    fn request_with_null_args_field() {
        let req = Request::raw("battery", serde_json::Value::Null);
        let json = serde_json::to_string(&req).unwrap();
        let decoded: Request = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.cmd, "battery");
    }

    // ── typed args ───────────────────────────────────────────────────────────

    #[test]
    fn gst_args_round_trip_through_a_request() {
        let sent = GstArgs {
            path: Some(PathBuf::from("/tmp/repo")),
            pane_pid: Some(7),
            force: true,
            style: Style::Fill,
            no_cap: true,
            branch_max_len: Some(40),
            branch_icon: true,
            ttl_secs: 0.0,
        };
        let req = Request::build("gst", &sent);
        assert_eq!(req.cmd, "gst");
        assert_eq!(req.parse_args::<GstArgs>().unwrap(), sent);
    }

    #[test]
    fn gst_args_defaults_match_the_cli_defaults() {
        let req = Request::raw("gst", serde_json::json!({}));
        let a: GstArgs = req.parse_args().unwrap();
        assert_eq!(a.ttl_secs, 5.0);
        assert_eq!(a.style, Style::OutlineBright);
        assert!(!a.force && !a.no_cap && !a.branch_icon);
        assert!(a.path.is_none() && a.pane_pid.is_none() && a.branch_max_len.is_none());
    }

    #[test]
    fn style_crosses_the_wire_as_the_string_the_flag_uses() {
        // `--style outline-bright` and the JSON value have to agree, or a bar
        // rendered through the wire looks different from `preview`.
        let v = serde_json::to_value(Style::OutlineBright).unwrap();
        assert_eq!(v, serde_json::json!("outline-bright"));
        assert_eq!(serde_json::to_value(Style::Fill).unwrap(), "fill");
        assert_eq!(serde_json::to_value(Style::Outline).unwrap(), "outline");
    }

    #[test]
    fn an_unknown_key_names_the_command_and_the_key() {
        let req = Request::raw("clients", serde_json::json!({"session_atached": 2}));
        let e = req.parse_args::<ClientsArgs>().unwrap_err().to_string();
        assert!(e.contains("invalid clients args"), "{e}");
        assert!(e.contains("session_atached"), "{e}");
    }

    #[test]
    fn argument_free_commands_send_an_empty_object() {
        // `battery`, `net` and `noop` carry nothing, and the handler reads
        // nothing, so the shape only has to be something serde accepts.
        let req = Request::build("battery", &());
        assert_eq!(req.cmd, "battery");
        assert!(req.args.is_null() || req.args.as_object().is_some_and(|m| m.is_empty()));
    }

    #[test]
    fn response_with_unicode_output() {
        // Verify high-codepoint chars survive JSON round-trip.
        let icon = "\u{f0f0f}"; // U+F0F0F selected index icon
        let r = Response::ok(icon.to_string());
        let json = serde_json::to_string(&r).unwrap();
        let decoded: Response = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.output, icon);
        assert_eq!(decoded.output.as_bytes(), icon.as_bytes());
    }
}
