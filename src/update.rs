//! `update`: put the newest release in place of this binary and say what
//! changed between the two versions.
//!
//! The release is found the way `scripts/install.sh` finds it: the newest tag
//! from GitHub's API, the archive for this machine and `checksums.txt` from the
//! same release, and nothing is moved into place unless the archive's
//! SHA-256 is the one published. The changelog is `CHANGELOG.md` at the new
//! tag, cut down to the sections newer than this version.
//!
//! How this binary was installed decides how it's replaced. One that Homebrew
//! owns is upgraded with `brew upgrade`, one from `cargo install` with
//! `cargo install`, and anything else in place: a copy written beside it and
//! renamed over it, so nothing ever runs a half-written file. A daemon that
//! was running is restarted on the new binary, by path, because a replaced
//! file's own name for itself on Linux ends in `(deleted)`.
//!
//! Downloads go through `curl`, checksums through `sha256sum` or `shasum` and
//! the archive through `tar`, the same three tools the install script needs,
//! so the binary carries no HTTP client of its own.
//!
//! `TMUX_COMPANION_RELEASES` points every fetch at another base URL, laid out
//! as `BASE/latest`, `BASE/download/TAG/ASSET` and `BASE/raw/TAG/CHANGELOG.md`.
//! It exists for tests, which use `file://`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The GitHub repository releases come from.
pub const REPO: &str = "lonkar-org/tmux-companion";

/// The binary's name, in archives and on disk.
const BIN: &str = "tmux-companion";

/// Where the three things `update` fetches live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    latest: String,
    download: String,
    raw: String,
}

impl Source {
    /// GitHub, or the base `TMUX_COMPANION_RELEASES` names.
    pub fn from_env() -> Self {
        match std::env::var("TMUX_COMPANION_RELEASES") {
            Ok(base) if !base.trim().is_empty() => Self::at(base.trim().trim_end_matches('/')),
            _ => Self {
                latest: format!("https://api.github.com/repos/{REPO}/releases/latest"),
                download: format!("https://github.com/{REPO}/releases/download"),
                raw: format!("https://raw.githubusercontent.com/{REPO}"),
            },
        }
    }

    /// Everything under one base URL.
    pub fn at(base: &str) -> Self {
        Self {
            latest: format!("{base}/latest"),
            download: format!("{base}/download"),
            raw: format!("{base}/raw"),
        }
    }

    fn asset(&self, tag: &str, name: &str) -> String {
        format!("{}/{tag}/{name}", self.download)
    }

    fn changelog(&self, tag: &str) -> String {
        format!("{}/{tag}/CHANGELOG.md", self.raw)
    }
}

/// A release version, `MAJOR.MINOR.PATCH`.
pub type Version = (u64, u64, u64);

/// `v0.10.1`, `0.10.1` or `0.10.1+stamp.sha` as numbers; a pre-release
/// (`0.11.0-rc1`) or anything else isn't a version here.
pub fn parse_version(s: &str) -> Option<Version> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let s = s.split('+').next()?;
    let mut parts = s.split('.').map(|p| p.parse::<u64>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// The version in words, `0.10.1`.
pub fn words(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// The `tag_name` of GitHub's answer for the latest release.
pub fn tag_of(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("tag_name")?.as_str().map(str::to_string)
}

/// The sections of a changelog for the versions after `from` up to and
/// including `to`, newest first as the file has them, each its heading
/// without the `## ` and its lines with the blank ones at either end gone.
///
/// A heading is `## 0.10.1 - 2026-10-22`; `## Unreleased` and anything that
/// isn't a version is skipped along with what's under it.
pub fn changes_between(changelog: &str, from: Version, to: Version) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut keep = false;
    for line in changelog.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            let v = head.split_whitespace().next().and_then(parse_version);
            keep = v.is_some_and(|v| v > from && v <= to);
            if keep {
                out.push((head.trim().to_string(), String::new()));
            }
            continue;
        }
        if keep && let Some((_, body)) = out.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    for (_, body) in &mut out {
        *body = body.trim_matches('\n').to_string();
    }
    out
}

/// The SHA-256 `checksums.txt` publishes for `asset`.
pub fn checksum_for(checksums: &str, asset: &str) -> Option<String> {
    checksums.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        let sum = w.next()?;
        let file = w.next()?;
        (file.trim_start_matches('*') == asset).then(|| sum.to_ascii_lowercase())
    })
}

/// The release target this binary was built for, as archives name it.
pub fn triple() -> Option<&'static str> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    match (std::env::consts::OS, arch) {
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        _ => None,
    }
}

/// How this binary got where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// Under Homebrew's `Cellar`; the prefix holds `bin/tmux-companion`.
    Homebrew { prefix: PathBuf },
    /// In cargo's `bin`, put there by `cargo install`.
    Cargo,
    /// Anywhere else: a release archive, the install script or a source build.
    InPlace,
}

/// Which of the three `exe`, already canonical, is.
pub fn installed(exe: &Path, cargo_home: Option<&Path>, home: Option<&Path>) -> Installed {
    let s = exe.to_string_lossy();
    if let Some(i) = s.find("/Cellar/") {
        return Installed::Homebrew {
            prefix: PathBuf::from(&s[..i]),
        };
    }
    let cargo_bin = cargo_home
        .map(Path::to_path_buf)
        .or_else(|| home.map(|h| h.join(".cargo")))
        .map(|c| c.join("bin"));
    if cargo_bin.is_some_and(|b| exe.parent() == Some(b.as_path())) {
        return Installed::Cargo;
    }
    Installed::InPlace
}

/// What `update` was asked to do.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ask {
    /// Say what's newer and what changed, and install nothing.
    pub check: bool,
    /// Install the newest release even when it's this version or older.
    pub force: bool,
}

/// `update` and `update --check`.
pub fn run(ask: Ask) -> anyhow::Result<()> {
    let have = parse_version(env!("CARGO_PKG_VERSION"))
        .ok_or_else(|| anyhow::anyhow!("this build's version isn't MAJOR.MINOR.PATCH"))?;
    let source = Source::from_env();
    let tag = tag_of(
        &fetch_text(&source.latest)
            .map_err(|e| anyhow::anyhow!("couldn't ask which release is newest: {e}"))?,
    )
    .ok_or_else(|| anyhow::anyhow!("the answer for the newest release named no tag"))?;
    let newest = parse_version(&tag)
        .ok_or_else(|| anyhow::anyhow!("the newest release's tag, {tag}, isn't a version"))?;

    if newest <= have && !ask.force {
        if newest < have {
            println!(
                "this is {}, newer than the newest release, {}: nothing to update",
                words(have),
                words(newest)
            );
        } else {
            println!(
                "{} is the newest release and this is it: nothing to update",
                words(have)
            );
        }
        return Ok(());
    }

    let notes = fetch_text(&source.changelog(&tag));
    if ask.check {
        println!(
            "{} is out and this is {}: tmux-companion update installs it",
            words(newest),
            words(have)
        );
        print_changes(&notes, have, newest, &tag);
        return Ok(());
    }

    let exe = std::env::current_exe()?.canonicalize()?;
    let how = installed(
        &exe,
        std::env::var_os("CARGO_HOME").map(PathBuf::from).as_deref(),
        std::env::var_os("HOME").map(PathBuf::from).as_deref(),
    );
    let after = match &how {
        Installed::Homebrew { prefix } => {
            println!("Homebrew installed this one, so: brew upgrade {BIN}");
            status("brew", &["upgrade", BIN])?;
            prefix.join("bin").join(BIN)
        }
        Installed::Cargo => {
            println!("cargo installed this one, so: cargo install --locked {BIN}");
            status(
                "nice",
                &["-n", "15", "cargo", "install", "--locked", "-j", "4", BIN],
            )?;
            exe.clone()
        }
        Installed::InPlace => {
            replace(&source, &tag, &exe)?;
            println!("installed {} at {}", words(newest), exe.display());
            exe.clone()
        }
    };
    println!("updated from {} to {}", words(have), words(newest));
    restart(&after);
    print_changes(&notes, have, newest, &tag);
    Ok(())
}

/// The changelog part of the output, or where to read it when it couldn't be
/// fetched.
fn print_changes(notes: &Result<String, String>, have: Version, newest: Version, tag: &str) {
    let web = format!("https://github.com/{REPO}/blob/{tag}/CHANGELOG.md");
    match notes {
        Err(e) => println!("the changelog couldn't be read ({e}); it's at {web}"),
        Ok(text) => {
            let sections = changes_between(text, have, newest);
            if sections.is_empty() {
                println!(
                    "the changelog at {tag} has no section after {}; it's at {web}",
                    words(have)
                );
                return;
            }
            println!();
            println!("What changed since {}:", words(have));
            for (head, body) in sections {
                println!();
                println!("{head}");
                if !body.is_empty() {
                    println!();
                    println!("{body}");
                }
            }
        }
    }
}

/// Download, check, unpack and rename the release over `exe`, and the manual
/// beside it when there's a `share/man/man1` to put it in.
fn replace(source: &Source, tag: &str, exe: &Path) -> anyhow::Result<()> {
    let triple = triple().ok_or_else(|| {
        anyhow::anyhow!("no release is built for this machine; build from source")
    })?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("{} has no directory", exe.display()))?;
    let asset = format!("{BIN}-{tag}-{triple}.tar.gz");
    let tmp = tempdir()?;
    let result = (|| -> anyhow::Result<()> {
        let archive = tmp.join(&asset);
        println!("downloading {asset}");
        fetch_file(&source.asset(tag, &asset), &archive)
            .map_err(|e| anyhow::anyhow!("no {asset} in {tag}: {e}"))?;
        let sums = fetch_text(&source.asset(tag, "checksums.txt")).map_err(|e| {
            anyhow::anyhow!("{tag} has no checksums.txt ({e}); nothing was installed")
        })?;
        let want = checksum_for(&sums, &asset).ok_or_else(|| {
            anyhow::anyhow!("{asset} isn't in checksums.txt; nothing was installed")
        })?;
        let got = sha256(&archive)?;
        if want != got {
            anyhow::bail!(
                "checksum mismatch for {asset}: published {want}, downloaded {got}; nothing was installed"
            );
        }
        let out = tmp.join("unpacked");
        std::fs::create_dir(&out)?;
        status_quiet(
            "tar",
            &[
                "-xzf".as_ref(),
                archive.as_os_str(),
                "-C".as_ref(),
                out.as_os_str(),
            ],
        )?;
        let new = out.join(BIN);
        if !new.is_file() {
            anyhow::bail!("{asset} has no {BIN} in it; nothing was installed");
        }
        // Beside the old one, so the rename stays on one filesystem and is
        // atomic: a client started meanwhile runs one binary or the other.
        let staged = dir.join(format!(".{BIN}.update-{}", std::process::id()));
        if let Err(e) = std::fs::copy(&new, &staged) {
            anyhow::bail!(
                "can't write in {} ({e}): run update as the user who owns it",
                dir.display()
            );
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        if let Err(e) = std::fs::rename(&staged, exe) {
            let _ = std::fs::remove_file(&staged);
            anyhow::bail!("can't replace {} ({e})", exe.display());
        }
        let page = out.join(format!("{BIN}.1"));
        if let Some(man) = dir.parent().map(|p| p.join("share/man/man1"))
            && page.is_file()
            && man.is_dir()
            && std::fs::copy(&page, man.join(format!("{BIN}.1"))).is_ok()
        {
            println!("installed the manual in {}", man.display());
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// Restart a daemon that's running on `exe`'s socket, with `exe`, and say
/// what happened; no daemon running means none is started.
fn restart(exe: &Path) {
    let sock = crate::client::sock_path();
    if std::os::unix::net::UnixStream::connect(&sock).is_err() {
        return;
    }
    match Command::new(exe)
        .arg("restart")
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => print!("{}", String::from_utf8_lossy(&o.stdout)),
        Ok(o) => println!(
            "the daemon didn't restart: {}; run tmux-companion restart",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => println!("the daemon didn't restart: {e}; run tmux-companion restart"),
    }
}

/// curl's flags: fail on an HTTP error, quiet, follow redirects, and HTTPS
/// only unless a test pointed the source at `file://`.
fn curl(url: &str) -> Command {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--retry", "2", "--connect-timeout", "15"]);
    if !url.starts_with("file://") {
        c.args(["--proto", "=https", "--proto-redir", "=https"]);
    }
    c.stdin(Stdio::null());
    c
}

fn fetch_text(url: &str) -> Result<String, String> {
    let o = curl(url)
        .arg(url)
        .output()
        .map_err(|e| format!("can't run curl: {e}"))?;
    if !o.status.success() {
        let why = String::from_utf8_lossy(&o.stderr).trim().to_string();
        return Err(if why.is_empty() {
            format!("curl failed on {url}")
        } else {
            why
        });
    }
    String::from_utf8(o.stdout).map_err(|_| format!("{url} isn't text"))
}

fn fetch_file(url: &str, to: &Path) -> Result<(), String> {
    let o = curl(url)
        .arg("-o")
        .arg(to)
        .arg(url)
        .output()
        .map_err(|e| format!("can't run curl: {e}"))?;
    if o.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// The file's SHA-256 in lowercase hex, from `sha256sum` or macOS's `shasum`.
fn sha256(file: &Path) -> anyhow::Result<String> {
    for (prog, args) in [("sha256sum", &[][..]), ("shasum", &["-a", "256"][..])] {
        if let Ok(o) = Command::new(prog).args(args).arg(file).output()
            && o.status.success()
        {
            let s = String::from_utf8_lossy(&o.stdout);
            if let Some(sum) = s.split_whitespace().next() {
                return Ok(sum.to_ascii_lowercase());
            }
        }
    }
    anyhow::bail!("no sha256sum or shasum to check the download; nothing was installed")
}

/// Run a command with the terminal, for brew and cargo, whose own output is
/// the progress.
fn status(prog: &str, args: &[&str]) -> anyhow::Result<()> {
    let s = Command::new(prog)
        .args(args)
        .status()
        .map_err(|e| anyhow::anyhow!("can't run {prog}: {e}"))?;
    if !s.success() {
        anyhow::bail!("{prog} {} failed ({s})", args.join(" "));
    }
    Ok(())
}

fn status_quiet(prog: &str, args: &[&std::ffi::OsStr]) -> anyhow::Result<()> {
    let o = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("can't run {prog}: {e}"))?;
    if !o.status.success() {
        anyhow::bail!(
            "{prog} failed: {}; nothing was installed",
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok(())
}

/// A private directory for the download, 0700.
fn tempdir() -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::env::temp_dir();
    for n in 0..100u32 {
        let d = base.join(format!("{BIN}-update-{}-{n}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&d) {
            Ok(()) => return Ok(d),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("no temporary directory for the download")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_read_with_or_without_v_and_build_stamp() {
        assert_eq!(parse_version("v0.10.1"), Some((0, 10, 1)));
        assert_eq!(parse_version("0.10.1+1796399307.f510548"), Some((0, 10, 1)));
        assert_eq!(parse_version("0.11.0-rc1"), None);
        assert_eq!(parse_version("0.10"), None);
        assert_eq!(parse_version("0.10.1.2"), None);
        assert!(parse_version("0.10.10") > parse_version("0.10.9"));
    }

    #[test]
    fn the_tag_comes_out_of_githubs_answer() {
        assert_eq!(
            tag_of(r#"{"url":"x","tag_name":"v0.11.0","name":"0.11.0"}"#).as_deref(),
            Some("v0.11.0")
        );
        assert_eq!(tag_of(r#"{"message":"Not Found"}"#), None);
        assert_eq!(tag_of("<html>"), None);
    }

    const LOG: &str = "# Changelog\n\n## Unreleased\n\n### Added\n\n- not out yet\n\n\
        ## 0.11.0 - 2026-12-01\n\nWhat matters.\n\n### Added\n\n- media\n\n\
        ## 0.10.2 - 2026-11-01\n\n### Fixed\n\n- a fix\n\n\
        ## 0.10.1 - 2026-10-22\n\n- already have this\n";

    #[test]
    fn the_changelog_is_cut_to_what_is_newer_than_this_up_to_the_new_one() {
        let s = changes_between(LOG, (0, 10, 1), (0, 11, 0));
        assert_eq!(
            s.iter().map(|(h, _)| h.as_str()).collect::<Vec<_>>(),
            ["0.11.0 - 2026-12-01", "0.10.2 - 2026-11-01"]
        );
        assert_eq!(s[0].1, "What matters.\n\n### Added\n\n- media");
        assert_eq!(s[1].1, "### Fixed\n\n- a fix");
        let s = changes_between(LOG, (0, 10, 1), (0, 10, 2));
        assert_eq!(s.len(), 1, "a newer section than the target stays out");
        assert!(changes_between(LOG, (0, 11, 0), (0, 11, 0)).is_empty());
    }

    #[test]
    fn a_checksum_is_found_by_file_name_star_or_not() {
        let sums = "AAA  tmux-companion-v1.0.0-x86_64-apple-darwin.tar.gz\n\
                    bbb *tmux-companion-v1.0.0-aarch64-apple-darwin.tar.gz\n";
        assert_eq!(
            checksum_for(sums, "tmux-companion-v1.0.0-x86_64-apple-darwin.tar.gz").as_deref(),
            Some("aaa")
        );
        assert_eq!(
            checksum_for(sums, "tmux-companion-v1.0.0-aarch64-apple-darwin.tar.gz").as_deref(),
            Some("bbb")
        );
        assert_eq!(
            checksum_for(sums, "tmux-companion-v1.0.0-x86_64.tar.gz"),
            None
        );
    }

    #[test]
    fn homebrew_cargo_and_everything_else_are_told_apart() {
        let home = Path::new("/Users/me");
        assert_eq!(
            installed(
                Path::new("/opt/homebrew/Cellar/tmux-companion/0.10.1/bin/tmux-companion"),
                None,
                Some(home)
            ),
            Installed::Homebrew {
                prefix: PathBuf::from("/opt/homebrew")
            }
        );
        assert_eq!(
            installed(
                Path::new("/Users/me/.cargo/bin/tmux-companion"),
                None,
                Some(home)
            ),
            Installed::Cargo
        );
        assert_eq!(
            installed(
                Path::new("/opt/cargo/bin/tmux-companion"),
                Some(Path::new("/opt/cargo")),
                Some(home)
            ),
            Installed::Cargo
        );
        assert_eq!(
            installed(Path::new("/usr/local/bin/tmux-companion"), None, Some(home)),
            Installed::InPlace
        );
    }

    #[test]
    fn the_source_lays_out_github_or_one_base() {
        let s = Source::at("file:///tmp/r");
        assert_eq!(
            s.asset("v1.0.0", "checksums.txt"),
            "file:///tmp/r/download/v1.0.0/checksums.txt"
        );
        assert_eq!(
            s.changelog("v1.0.0"),
            "file:///tmp/r/raw/v1.0.0/CHANGELOG.md"
        );
    }

    #[test]
    fn this_machine_has_a_release_target() {
        if cfg!(any(target_os = "macos", target_os = "linux"))
            && cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        {
            assert!(triple().is_some());
        }
    }
}
