//! Media from another host: a video, a song, a picture or a PDF opened on a
//! host plays or shows on the machine looking at it through a mirror session.
//!
//! The host's daemon mints a handle for the file, 16 random bytes that are
//! the only name the other machine ever has for it, and its bridge offers it
//! over the link's `watch`. The machine looking picks the app from its own
//! config by the file's kind. Video and audio play from [`gateway`], a
//! loopback HTTP server that answers the player's range requests with
//! `Bridge.read` calls over the link, so a seek costs a round trip and not
//! the file. Pictures and PDFs are fetched whole first, since Preview, Loupe
//! and Papers open files rather than URLs.
//!
//! `docs/dev/design-remote-media.md` is the design and
//! `docs/dev/analysis-media-http.md` says why the gateway speaks HTTP/1.1.
//!
//! The pure parts are here: kinds, names, offers, handles and byte ranges.
//! [`players`] picks and starts the app; [`gateway`] serves it.

pub mod cli;
pub mod gateway;
pub mod handlers;
pub mod players;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The most one `Bridge.read` answers with.
pub const MAX_READ: u32 = 1 << 20;

/// The size of each read the gateway asks for.
pub const CHUNK: u64 = 512 * 1024;

/// Reads the gateway keeps in flight for one response: 2 MiB, which bounds
/// how long the bar's next push waits behind media on the link.
pub const IN_FLIGHT: usize = 4;

/// How long an offer waits in the host's daemon for a bridge to push it. A
/// link that comes up later than this doesn't replay it, so a reconnect
/// never opens a player nobody asked for just now.
pub const OFFER_HOLD: Duration = Duration::from_secs(20);

/// The fewest seconds between two offers acted on from one host.
pub const OFFER_GAP: Duration = Duration::from_secs(1);

/// How long a stream nobody has read from is kept, and the gateway with it.
pub const STREAM_IDLE: Duration = Duration::from_secs(6 * 3600);

/// How many notes `media` keeps for `--print`.
const NOTES: usize = 8;

/// What a file is, which decides how it's opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Played from the gateway.
    Video,
    /// Played from the gateway.
    Audio,
    /// Fetched whole, then shown.
    Image,
    /// Fetched whole, then shown.
    Pdf,
}

impl Kind {
    /// The word on the wire and in every line.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Image => "image",
            Kind::Pdf => "pdf",
        }
    }

    /// The kind a word on the wire names, and nothing else.
    pub fn from_word(word: &str) -> Option<Kind> {
        match word {
            "video" => Some(Kind::Video),
            "audio" => Some(Kind::Audio),
            "image" => Some(Kind::Image),
            "pdf" => Some(Kind::Pdf),
            _ => None,
        }
    }

    /// Whether it plays from the gateway rather than being fetched whole.
    pub fn streams(self) -> bool {
        matches!(self, Kind::Video | Kind::Audio)
    }

    /// What the app does with it, for the line that announces it.
    pub fn verb(self) -> &'static str {
        if self.streams() { "playing" } else { "showing" }
    }
}

/// The extension of a name, lowercased, or empty.
pub fn ext(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The kind of file an extension names, `None` for one this doesn't open.
pub fn kind_of_ext(ext: &str) -> Option<Kind> {
    Some(match ext {
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "ts"
        | "m2ts" | "3gp" | "ogv" => Kind::Video,
        "mp3" | "m4a" | "aac" | "wav" | "aif" | "aiff" | "flac" | "ogg" | "oga" | "opus"
        | "wma" | "alac" => Kind::Audio,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "tif" | "tiff" | "bmp"
        | "avif" => Kind::Image,
        "pdf" => Kind::Pdf,
        _ => return None,
    })
}

/// The kind of file a path names, by its extension.
pub fn kind_of(path: &Path) -> Option<Kind> {
    kind_of_ext(&ext(&path.to_string_lossy()))
}

/// The `Content-Type` the gateway sends for an extension. QuickTime reads it.
pub fn mime(ext: &str) -> &'static str {
    match ext {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "mpg" | "mpeg" => "video/mpeg",
        "ts" | "m2ts" => "video/mp2t",
        "3gp" => "video/3gpp",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "m4a" | "alac" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "aif" | "aiff" => "audio/aiff",
        "flac" => "audio/flac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wma" => "audio/x-ms-wma",
        _ => "application/octet-stream",
    }
}

/// A file name from a host made safe to show and to write under: cleaned
/// like any remote string, no `/`, no leading dot, at most 255 bytes, and
/// `file` when nothing is left.
pub fn clean_name(name: &str) -> String {
    let cleaned = crate::link::clean(name).replace(['/', '\\'], "_");
    let trimmed = cleaned.trim().trim_start_matches('.');
    let mut out = String::new();
    for c in trimmed.chars() {
        if out.len() + c.len_utf8() > 255 {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        "file".to_string()
    } else {
        out
    }
}

/// A name for the path of a URL: unreserved characters as they are, every
/// other byte percent-encoded.
pub fn url_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 16 bytes from the kernel's random source.
pub fn random16() -> std::io::Result<[u8; 16]> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b)
}

/// Bytes as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hex back to bytes, `None` for anything that isn't.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A size in words: `1.2 GB`, `340 MB`, `12 KB`, `512 bytes`.
pub fn size_words(bytes: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "KB")];
    for (unit, word) in UNITS {
        if bytes >= unit {
            let v = bytes as f64 / unit as f64;
            return if v < 10.0 {
                format!("{v:.1} {word}")
            } else {
                format!("{v:.0} {word}")
            };
        }
    }
    format!("{bytes} bytes")
}

/// A file offered to a machine, as the host's daemon holds it until a
/// bridge pushes it, and as the machine looking reads it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    /// The handle, as hex.
    pub handle: String,
    /// The file's name, cleaned.
    pub name: String,
    /// Its size in bytes when it was offered.
    pub size: u64,
    /// `video`, `audio`, `image` or `pdf`.
    pub kind: String,
    /// The machine it was offered to: the grouped session's `@tc-mirror`.
    pub machine: String,
    /// Unix seconds it was offered.
    pub at: u64,
}

/// A file the host's daemon minted a handle for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minted {
    /// Where it is.
    pub path: PathBuf,
    /// Its device and inode when offered: a path that names another file
    /// by the time it's read is refused rather than followed.
    pub dev: u64,
    /// See `dev`.
    pub ino: u64,
    /// Its size when offered.
    pub size: u64,
    /// The machine it was offered to; nobody else reads it.
    pub machine: String,
    /// When it was last read, or offered.
    pub used: Instant,
}

/// What `__media_handle` answers a bridge with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandleAnswer {
    /// The path to open.
    pub path: PathBuf,
    /// What it must still be when opened.
    pub dev: u64,
    /// See `dev`.
    pub ino: u64,
}

/// What `media-play` answers the client that asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayAnswer {
    /// The machine it was offered to, or `None` when the pane isn't shown
    /// on another machine and the client opens it here.
    pub machine: Option<String>,
}

/// One stream or fetch on the machine looking.
#[derive(Debug, Clone)]
pub struct Stream {
    /// The gateway's own 16 random bytes for it, as hex: the URL's secret.
    pub token: String,
    /// The host it's from.
    pub host: String,
    /// The host's handle.
    pub handle: Vec<u8>,
    /// The cleaned file name.
    pub name: String,
    /// Its size.
    pub size: u64,
    /// What it is.
    pub kind: Kind,
    /// The app it was opened in.
    pub app: String,
    /// The last request for it.
    pub last: Instant,
}

/// Everything media keeps, on either side. Only synchronous methods, like
/// the rest of `ServerState`.
#[derive(Debug, Default)]
pub struct Media {
    /// Host side: handles minted, by hex.
    pub minted: HashMap<String, Minted>,
    /// Host side: offers waiting for a bridge to push them.
    pub offers: Vec<Offer>,
    /// Looking side: what's playing or was fetched.
    pub streams: Vec<Stream>,
    /// Looking side: the gateway's port while it's up.
    pub port: Option<u16>,
    /// Looking side: the last offer acted on from each host.
    pub last_offer: HashMap<String, Instant>,
    /// Lines for `media --print`: offers dropped and opens that failed,
    /// newest last, each with its unix seconds.
    pub notes: Vec<(u64, String)>,
}

impl Media {
    /// Mint a handle for `path` for `machine`, and, with `push`, keep the
    /// offer for a bridge to push; an offer the machine asked for is
    /// answered directly instead. Handles not used within `ttl` go first.
    #[allow(clippy::too_many_arguments)]
    pub fn mint(
        &mut self,
        handle: [u8; 16],
        path: PathBuf,
        dev: u64,
        ino: u64,
        size: u64,
        kind: Kind,
        machine: &str,
        now: u64,
        ttl: Duration,
        push: bool,
    ) -> Offer {
        self.minted.retain(|_, m| m.used.elapsed() < ttl);
        self.offers
            .retain(|o| now.saturating_sub(o.at) < OFFER_HOLD.as_secs());
        let name = clean_name(&path.file_name().unwrap_or_default().to_string_lossy());
        let offer = Offer {
            handle: hex(&handle),
            name,
            size,
            kind: kind.word().to_string(),
            machine: machine.to_string(),
            at: now,
        };
        self.minted.insert(
            offer.handle.clone(),
            Minted {
                path,
                dev,
                ino,
                size,
                machine: machine.to_string(),
                used: Instant::now(),
            },
        );
        if push {
            self.offers.push(offer.clone());
        }
        offer
    }

    /// The offers for `machine` still waiting.
    pub fn offers_for(&self, machine: &str, now: u64) -> Vec<Offer> {
        self.offers
            .iter()
            .filter(|o| o.machine == machine && now.saturating_sub(o.at) < OFFER_HOLD.as_secs())
            .cloned()
            .collect()
    }

    /// The file behind a handle for `machine`, marked used; `None` for a
    /// handle never minted, run out, or minted for another machine.
    pub fn resolve(&mut self, handle: &str, machine: &str, ttl: Duration) -> Option<HandleAnswer> {
        let m = self.minted.get_mut(handle)?;
        if m.machine != machine || m.used.elapsed() >= ttl {
            return None;
        }
        m.used = Instant::now();
        Some(HandleAnswer {
            path: m.path.clone(),
            dev: m.dev,
            ino: m.ino,
        })
    }

    /// Keep a note for `media --print`.
    pub fn note(&mut self, now: u64, line: String) {
        self.notes.push((now, line));
        if self.notes.len() > NOTES {
            self.notes.remove(0);
        }
    }

    /// Whether an offer from `host` may be acted on now, by [`OFFER_GAP`];
    /// marks it acted on when it may.
    pub fn may_act(&mut self, host: &str) -> bool {
        if self
            .last_offer
            .get(host)
            .is_some_and(|t| t.elapsed() < OFFER_GAP)
        {
            return false;
        }
        self.last_offer.insert(host.to_string(), Instant::now());
        true
    }

    /// The stream a token names, marked read.
    pub fn touch(&mut self, token: &str) -> Option<Stream> {
        let s = self.streams.iter_mut().find(|s| s.token == token)?;
        s.last = Instant::now();
        Some(s.clone())
    }

    /// Drop streams nobody read within [`STREAM_IDLE`]; whether any remain.
    pub fn prune(&mut self) -> bool {
        self.streams.retain(|s| s.last.elapsed() < STREAM_IDLE);
        !self.streams.is_empty()
    }

    /// Stop the streams `name` names, or every one with `all`; how many.
    pub fn stop(&mut self, name: Option<&str>, all: bool) -> usize {
        let before = self.streams.len();
        self.streams
            .retain(|s| !(all || name.is_some_and(|n| s.name == n)));
        before - self.streams.len()
    }

    /// The lines `media --print` reads: each stream in the order it began,
    /// then the notes, oldest first. No glyph, no padding.
    pub fn lines(&self, now: u64) -> Vec<String> {
        let mut out: Vec<String> = self
            .streams
            .iter()
            .map(|s| {
                format!(
                    "{}, {}, from {}, {} in {}, last read {} ago",
                    s.name,
                    size_words(s.size),
                    s.host,
                    s.kind.verb(),
                    s.app,
                    crate::panes::age(s.last.elapsed().as_secs())
                )
            })
            .collect();
        out.extend(self.notes.iter().map(|(at, line)| {
            format!("{line}, {} ago", crate::panes::age(now.saturating_sub(*at)))
        }));
        out
    }
}

/// Which bytes a `Range` header asks for, of a file of `size` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    /// No range, or one this ignores (several, or malformed): the whole file.
    Whole,
    /// From and to, both inclusive.
    Part(u64, u64),
    /// A range that starts past the end: 416.
    Unsatisfiable,
}

/// Parse a `Range` header the way RFC 9110 says a server may: one byte range
/// honoured, anything else ignored and the whole file sent.
pub fn span(header: Option<&str>, size: u64) -> Span {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Span::Whole;
    };
    if spec.contains(',') {
        return Span::Whole;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return Span::Whole;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // The last `b` bytes.
        let Ok(n) = b.parse::<u64>() else {
            return Span::Whole;
        };
        if n == 0 || size == 0 {
            return Span::Unsatisfiable;
        }
        return Span::Part(size - n.min(size), size - 1);
    }
    let Ok(start) = a.parse::<u64>() else {
        return Span::Whole;
    };
    let end = if b.is_empty() {
        size.saturating_sub(1)
    } else {
        match b.parse::<u64>() {
            Ok(e) if e >= start => e.min(size.saturating_sub(1)),
            _ => return Span::Whole,
        }
    };
    if start >= size {
        return Span::Unsatisfiable;
    }
    Span::Part(start, end)
}

/// The reads one span takes, at most [`CHUNK`] each, as offset and length.
pub fn chunks(start: u64, end_inclusive: u64) -> Vec<(u64, u32)> {
    let mut out = Vec::new();
    let mut at = start;
    while at <= end_inclusive {
        let len = (end_inclusive - at + 1).min(CHUNK);
        out.push((at, len as u32));
        at += len;
    }
    out
}

/// The directory fetched files and playlists go in:
/// `$TMPDIR/tmux-companion-media-<uid>`, made 0700, refused when it exists
/// and isn't this user's or is open to others.
pub fn private_dir() -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let uid = nix::unistd::getuid().as_raw();
    let dir = std::env::temp_dir().join(format!("tmux-companion-media-{uid}"));
    match std::fs::symlink_metadata(&dir) {
        Ok(m) => {
            if !m.is_dir() || m.uid() != uid || m.permissions().mode() & 0o077 != 0 {
                return Err(format!(
                    "{} isn't a private directory of this user's",
                    dir.display()
                ));
            }
        }
        Err(_) => {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    Ok(dir)
}

/// Remove files in the private directory older than a day.
pub fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(86_400));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Write `bytes` to a new file in `dir` that only this user can read.
pub fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = dir.join(name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    f.write_all(bytes)?;
    Ok(path)
}

/// The file a client asked to play, checked: a regular file whose kind this
/// opens. Its metadata comes back for the handle.
pub fn checked(path: &Path) -> Result<(std::fs::Metadata, Kind), String> {
    let shown = path.display();
    let kind =
        kind_of(path).ok_or_else(|| format!("{shown} isn't a video, audio, image or pdf"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} isn't a regular file"));
    }
    Ok((meta, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_honoured_one_at_a_time_and_ignored_otherwise() {
        assert_eq!(span(None, 100), Span::Whole);
        assert_eq!(span(Some("bytes=0-1"), 100), Span::Part(0, 1));
        assert_eq!(span(Some("bytes=10-"), 100), Span::Part(10, 99));
        assert_eq!(span(Some("bytes=-10"), 100), Span::Part(90, 99));
        assert_eq!(span(Some("bytes=-500"), 100), Span::Part(0, 99));
        assert_eq!(
            span(Some("bytes=90-500"), 100),
            Span::Part(90, 99),
            "the end is clamped"
        );
        assert_eq!(span(Some("bytes=100-"), 100), Span::Unsatisfiable);
        assert_eq!(span(Some("bytes=-0"), 100), Span::Unsatisfiable);
        assert_eq!(
            span(Some("bytes=0-1,5-6"), 100),
            Span::Whole,
            "several: the whole file"
        );
        assert_eq!(
            span(Some("bytes=5-1"), 100),
            Span::Whole,
            "backwards: ignored"
        );
        assert_eq!(span(Some("items=0-1"), 100), Span::Whole);
        assert_eq!(span(Some("bytes=x-"), 100), Span::Whole);
    }

    #[test]
    fn a_span_is_read_in_chunks_that_cover_it_exactly() {
        assert_eq!(chunks(0, 0), vec![(0, 1)]);
        let c = chunks(10, 10 + CHUNK * 2);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0], (10, CHUNK as u32));
        assert_eq!(c[2], (10 + CHUNK * 2, 1));
        let total: u64 = c.iter().map(|(_, l)| u64::from(*l)).sum();
        assert_eq!(total, CHUNK * 2 + 1);
    }

    #[test]
    fn a_name_from_a_host_is_never_a_path_and_never_markup() {
        assert_eq!(clean_name("rec.mkv"), "rec.mkv");
        assert_eq!(clean_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(clean_name(".hidden.mp4"), "hidden.mp4");
        assert_eq!(clean_name("a\u{1b}[31mb.mp3"), "a[31mb.mp3");
        assert_eq!(clean_name(""), "file");
        assert!(clean_name(&"é".repeat(300)).len() <= 255);
        assert_eq!(url_name("my rec#1.mkv"), "my%20rec%231.mkv");
    }

    #[test]
    fn kinds_come_from_the_extension_and_say_how_they_open() {
        assert_eq!(kind_of(Path::new("/x/A.MKV")), Some(Kind::Video));
        assert_eq!(kind_of(Path::new("song.flac")), Some(Kind::Audio));
        assert_eq!(kind_of(Path::new("p.heic")), Some(Kind::Image));
        assert_eq!(kind_of(Path::new("doc.pdf")), Some(Kind::Pdf));
        assert_eq!(kind_of(Path::new("main.rs")), None);
        assert!(Kind::Video.streams() && !Kind::Pdf.streams());
        for k in [Kind::Video, Kind::Audio, Kind::Image, Kind::Pdf] {
            assert_eq!(Kind::from_word(k.word()), Some(k));
        }
        assert_eq!(Kind::from_word("exe"), None);
    }

    #[test]
    fn hex_round_trips_and_refuses_what_isnt() {
        let b = [0u8, 1, 0xab, 0xff];
        assert_eq!(hex(&b), "0001abff");
        assert_eq!(unhex("0001abff").as_deref(), Some(&b[..]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn sizes_read_as_words() {
        assert_eq!(size_words(512), "512 bytes");
        assert_eq!(size_words(12_000), "12 KB");
        assert_eq!(size_words(1_234_000_000), "1.2 GB");
        assert_eq!(size_words(340_000_000), "340 MB");
    }

    #[test]
    fn a_handle_reads_only_for_its_machine_and_only_until_it_runs_out() {
        let mut m = Media::default();
        let ttl = Duration::from_secs(60);
        let o = m.mint(
            [7; 16],
            "/v/rec.mkv".into(),
            1,
            2,
            30,
            Kind::Video,
            "mac",
            100,
            ttl,
            true,
        );
        let asked = m.mint(
            [8; 16],
            "/v/b.mkv".into(),
            1,
            3,
            30,
            Kind::Video,
            "mac",
            100,
            ttl,
            false,
        );
        assert!(
            m.resolve(&asked.handle, "mac", ttl).is_some(),
            "asked for: readable"
        );
        assert_eq!(o.name, "rec.mkv");
        assert_eq!(o.kind, "video");
        assert!(m.resolve(&o.handle, "mac", ttl).is_some());
        assert!(
            m.resolve(&o.handle, "other", ttl).is_none(),
            "another machine"
        );
        assert!(m.resolve("00", "mac", ttl).is_none(), "never minted");
        assert!(
            m.resolve(&o.handle, "mac", Duration::ZERO).is_none(),
            "run out"
        );
        assert_eq!(m.offers_for("mac", 100).len(), 1);
        assert!(m.offers_for("other", 100).is_empty());
        assert!(
            m.offers_for("mac", 100 + OFFER_HOLD.as_secs()).is_empty(),
            "an old offer is never pushed"
        );
    }

    #[test]
    fn offers_from_one_host_are_acted_on_at_most_once_a_second() {
        let mut m = Media::default();
        assert!(m.may_act("vm"));
        assert!(!m.may_act("vm"));
        assert!(m.may_act("other"));
    }

    #[test]
    fn the_printed_lines_say_everything_in_words() {
        let mut m = Media::default();
        m.streams.push(Stream {
            token: "t".into(),
            host: "vm".into(),
            handle: vec![1],
            name: "rec.mkv".into(),
            size: 1_200_000_000,
            kind: Kind::Video,
            app: "VLC".into(),
            last: Instant::now(),
        });
        m.note(
            100,
            "dropped a.mp4 from vm: nobody is in a session on vm".into(),
        );
        let lines = m.lines(160);
        assert_eq!(
            lines[0],
            "rec.mkv, 1.2 GB, from vm, playing in VLC, last read 0s ago"
        );
        assert_eq!(
            lines[1],
            "dropped a.mp4 from vm: nobody is in a session on vm, 1m ago"
        );
        assert_eq!(m.stop(Some("rec.mkv"), false), 1);
        assert!(m.streams.is_empty());
    }
}
