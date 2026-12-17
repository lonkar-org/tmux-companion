//! `update` against a release published on `file://`: a copy of the built
//! binary checks, refuses a bad checksum, replaces itself and prints the
//! changelog between the two versions. No network, no daemon, no tmux.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TAG: &str = "v99.0.0";

struct Release {
    _dir: tempfile_dir::Dir,
    root: PathBuf,
    exe: PathBuf,
    man: PathBuf,
    home: PathBuf,
}

/// A tiny temp-dir guard, so the suite needs no crate for one.
mod tempfile_dir {
    pub struct Dir(pub std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Run it, again while the kernel calls the file busy. These tests run
/// binaries they have just copied, side by side: a child another test forks
/// during the copy holds the file open for writing until it execs, and Linux
/// refuses to run it until then. It failed the 0.12.0 release's gate once.
fn output(cmd: &mut Command) -> Output {
    for _ in 0..100 {
        match cmd.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            o => return o.expect("run"),
        }
    }
    panic!("{cmd:?} stayed busy for two seconds");
}

fn sh(cmd: &mut Command) -> Output {
    let o = output(cmd);
    assert!(
        o.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    o
}

fn sha256(file: &Path) -> String {
    let o = Command::new("shasum")
        .args(["-a", "256"])
        .arg(file)
        .output()
        .or_else(|_| Command::new("sha256sum").arg(file).output())
        .expect("a sha256 tool");
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .next()
        .expect("a sum")
        .to_string()
}

fn current() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// A release `TAG` whose archive holds a script that says it's 99.0.0, the
/// built binary copied into a prefix of its own, and a changelog.
fn release(name: &str) -> Release {
    let dir = std::env::temp_dir().join(format!("tc-update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let guard = tempfile_dir::Dir(dir.clone());
    let root = dir.join("rel");
    let triple = tmux_companion::update::triple().expect("a release target");
    let asset = format!("tmux-companion-{TAG}-{triple}.tar.gz");
    let dl = root.join("download").join(TAG);
    std::fs::create_dir_all(&dl).unwrap();
    let staging = dir.join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let script = staging.join("tmux-companion");
    std::fs::write(&script, "#!/bin/sh\necho 'tmux-companion 99.0.0+test'\n").unwrap();
    std::fs::write(staging.join("tmux-companion.1"), ".Dd fake\n").unwrap();
    sh(Command::new("tar")
        .arg("-czf")
        .arg(dl.join(&asset))
        .arg("-C")
        .arg(&staging)
        .arg("."));
    std::fs::write(
        dl.join("checksums.txt"),
        format!("{}  {asset}\n", sha256(&dl.join(&asset))),
    )
    .unwrap();
    std::fs::write(root.join("latest"), format!(r#"{{"tag_name":"{TAG}"}}"#)).unwrap();
    let raw = root.join("raw").join(TAG);
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(
        raw.join("CHANGELOG.md"),
        format!(
            "# Changelog\n\n## Unreleased\n\n- later\n\n## 99.0.0 - 2027-01-02\n\nThe big one.\n\n\
             ### Added\n\n- self update\n\n## 98.0.0 - 2027-01-01\n\n### Fixed\n\n- a fix\n\n\
             ## {} - 2026-10-22\n\n- what this build already has\n",
            current()
        ),
    )
    .unwrap();

    let bin = dir.join("prefix/bin");
    let man = dir.join("prefix/share/man/man1");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&man).unwrap();
    let exe = bin.join("tmux-companion");
    std::fs::copy(env!("CARGO_BIN_EXE_tmux-companion"), &exe).unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Release {
        _dir: guard,
        root,
        exe,
        man,
        home,
    }
}

fn update(r: &Release, args: &[&str]) -> (bool, String) {
    let o = output(
        Command::new(&r.exe)
            .arg("update")
            .args(args)
            .env(
                "TMUX_COMPANION_RELEASES",
                format!("file://{}", r.root.display()),
            )
            .env("HOME", &r.home)
            .env_remove("CARGO_HOME")
            .env("TMUX_COMPANION_SOCK", r.home.join("no-daemon.sock")),
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    (o.status.success(), text)
}

fn version_of(exe: &Path) -> String {
    String::from_utf8_lossy(&sh(Command::new(exe).arg("--version")).stdout)
        .trim()
        .to_string()
}

#[test]
fn check_says_whats_out_and_what_changed_and_installs_nothing() {
    let r = release("check");
    let before = version_of(&r.exe);
    let (ok, out) = update(&r, &["--check"]);
    assert!(ok, "{out}");
    assert!(
        out.contains(&format!("99.0.0 is out and this is {}", current())),
        "{out}"
    );
    assert!(out.contains("99.0.0 - 2027-01-02"), "{out}");
    assert!(out.contains("The big one."), "{out}");
    assert!(out.contains("98.0.0 - 2027-01-01"), "{out}");
    assert!(!out.contains("what this build already has"), "{out}");
    assert!(
        !out.contains("Unreleased") && !out.contains("- later"),
        "{out}"
    );
    assert!(
        !out.lines().any(|l| l.starts_with("## ")),
        "version headings print without their hashes: {out}"
    );
    assert_eq!(version_of(&r.exe), before);
}

#[test]
fn a_bad_checksum_installs_nothing() {
    let r = release("badsum");
    let before = version_of(&r.exe);
    let sums = r.root.join("download").join(TAG).join("checksums.txt");
    let text = std::fs::read_to_string(&sums).unwrap();
    std::fs::write(&sums, format!("{}{}", "0".repeat(64), &text[64..])).unwrap();
    let (ok, out) = update(&r, &[]);
    assert!(!ok, "{out}");
    assert!(out.contains("checksum mismatch"), "{out}");
    assert!(out.contains("nothing was installed"), "{out}");
    assert_eq!(version_of(&r.exe), before);
    let strays: Vec<_> = std::fs::read_dir(r.exe.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(strays, vec![std::ffi::OsString::from("tmux-companion")]);
}

#[test]
fn update_replaces_the_binary_and_prints_the_changelog_since_this_version() {
    let r = release("install");
    let (ok, out) = update(&r, &[]);
    assert!(ok, "{out}");
    assert!(
        out.contains(&format!("updated from {} to 99.0.0", current())),
        "{out}"
    );
    assert!(
        out.contains(&format!("What changed since {}:", current())),
        "{out}"
    );
    let big = out.find("99.0.0 - 2027-01-02").expect("99.0.0 section");
    let fix = out.find("98.0.0 - 2027-01-01").expect("98.0.0 section");
    assert!(big < fix, "newest first: {out}");
    assert!(!out.contains("what this build already has"), "{out}");
    assert!(
        !out.contains("restart"),
        "no daemon was running, so none is started: {out}"
    );
    assert_eq!(version_of(&r.exe), "tmux-companion 99.0.0+test");
    assert_eq!(
        std::fs::read_to_string(r.man.join("tmux-companion.1")).unwrap(),
        ".Dd fake\n"
    );
}

#[test]
fn the_newest_release_already_here_is_nothing_to_do() {
    let r = release("same");
    std::fs::write(
        r.root.join("latest"),
        format!(r#"{{"tag_name":"v{}"}}"#, current()),
    )
    .unwrap();
    let before = version_of(&r.exe);
    let (ok, out) = update(&r, &[]);
    assert!(ok, "{out}");
    assert!(out.contains("nothing to update"), "{out}");
    assert_eq!(version_of(&r.exe), before);
}
