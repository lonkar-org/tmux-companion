//! Open a URL or a file reference found in text.
//!
//! Driven from tmux copy mode: a selection, a line, or the token under the
//! cursor. URLs go to a browser, files go to an editor, and a file token may
//! carry `:line` or `:line:col` the way compiler and grep output does.
//!
//! Nearly all of this is extraction, which is why nearly all of it is pure. The
//! only impure parts are asking the filesystem whether a path exists and
//! handing the answer to something else.

/// What was found in a piece of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A URL, to open in a browser.
    Url(String),
    /// A file, with the line and column when the token carried them.
    File {
        /// The resolved path.
        path: std::path::PathBuf,
        /// One-based line, or zero when the token had none.
        line: u32,
        /// One-based column, or zero.
        column: u32,
    },
}

/// Strip the punctuation a token picks up from prose, diffs and logs.
///
/// A leading bracket or quote, then any number of trailing ones, then a
/// trailing dot or colon: `(src/main.rs:12)` and `see src/main.rs.` both name
/// a file, and neither is spelled the way the filesystem spells it.
pub fn clean_token(token: &str) -> &str {
    const LEAD: [char; 6] = ['(', '[', '{', '<', '"', '\''];
    const TRAIL: [char; 9] = [')', ']', '}', '>', '"', '\'', '`', ',', ';'];

    let mut t = token;
    if let Some(first) = t.chars().next()
        && LEAD.contains(&first)
    {
        t = &t[first.len_utf8()..];
    }
    while let Some(last) = t.chars().last() {
        if !TRAIL.contains(&last) && last != '.' && last != ':' {
            break;
        }
        t = &t[..t.len() - last.len_utf8()];
    }
    t
}

/// Split a token into a path and its `:line:col` suffix, if it has one.
pub fn split_position(token: &str) -> (&str, u32, u32) {
    let parts: Vec<&str> = token.rsplitn(3, ':').collect();
    match parts.as_slice() {
        // rsplitn gives them backwards: col, line, rest.
        [col, line, rest] => match (col.parse::<u32>(), line.parse::<u32>()) {
            (Ok(c), Ok(l)) if !rest.is_empty() => {
                (&token[..token.len() - col.len() - line.len() - 2], l, c)
            }
            _ => split_line_only(token),
        },
        _ => split_line_only(token),
    }
}

/// The `:line` case, for a token with only one number on the end.
fn split_line_only(token: &str) -> (&str, u32, u32) {
    match token.rsplit_once(':') {
        Some((rest, line)) if !rest.is_empty() => match line.parse::<u32>() {
            Ok(l) => (rest, l, 0),
            Err(_) => (token, 0, 0),
        },
        _ => (token, 0, 0),
    }
}

/// The first URL in a piece of text.
///
/// The character class excludes whitespace and the brackets and quotes prose
/// wraps a link in, which is what stops a trailing `)` becoming part of the
/// address.
pub fn find_url(text: &str) -> Option<String> {
    let start = text.find("http://").or_else(|| text.find("https://"))?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '<' | '>' | '"' | '\'' | '(' | ')' | '{' | '}' | '[' | ']'
                )
        })
        .unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(['.', ',', ';', ':']);
    (url.len() > "https://".len()).then(|| url.to_string())
}

/// Expand `~` and resolve a path against a base directory.
pub fn absolute(path: &str, base: &std::path::Path, home: &str) -> std::path::PathBuf {
    let expanded = match path.strip_prefix("~/") {
        Some(rest) => format!("{home}/{rest}"),
        None if path == "~" => home.to_string(),
        None => path.to_string(),
    };
    let p = std::path::PathBuf::from(&expanded);
    if p.is_absolute() { p } else { base.join(p) }
}

/// The candidate paths a token could mean, in the order to try them.
///
/// The `a/` and `b/` prefixes are git's, and a path copied out of a diff has
/// one on it. Trying the bare form second means `a/src/main.rs` finds
/// `src/main.rs` without a diff-shaped path ever being preferred over a real
/// directory called `a`.
pub fn candidates(token: &str) -> Vec<&str> {
    let mut out = vec![token];
    if let Some(rest) = token
        .strip_prefix("a/")
        .or_else(|| token.strip_prefix("b/"))
    {
        out.push(rest);
    }
    out
}

/// Break a token on the characters that glue a path to something else.
///
/// `Update(some/path.zsh)` and `key=some/path:12` both contain a path that a
/// whitespace split leaves welded to its neighbour.
pub fn fragments(token: &str) -> Vec<&str> {
    token
        .split([
            '(', ')', '[', ']', '{', '}', '<', '>', '"', '\'', '=', ',', ';',
        ])
        .filter(|f| !f.is_empty())
        .collect()
}

/// Find something openable in a piece of text.
///
/// A URL first, because a line holding both is almost always about the link.
/// Then each whitespace-separated token, cleaned, tried whole and then broken
/// into fragments. `exists` is passed in so the whole search is testable
/// without touching a filesystem.
pub fn scan(
    text: &str,
    base: &std::path::Path,
    home: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<Target> {
    scan_at(text, None, base, home, exists)
}

/// Where each whitespace-separated word sits, in columns.
///
/// Columns and not bytes, because the number this is compared against comes
/// from tmux's `#{copy_cursor_x}`, which counts cells on the screen.
fn word_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut start: Option<(usize, usize)> = None;
    for (col, (byte, ch)) in text.char_indices().enumerate() {
        if ch.is_whitespace() {
            if let Some((c0, b0)) = start.take() {
                out.push((c0, col, &text[b0..byte]));
            }
        } else if start.is_none() {
            start = Some((col, byte));
        }
    }
    if let Some((c0, b0)) = start {
        out.push((c0, text.chars().count(), &text[b0..]));
    }
    out
}

/// How far a word is from the cursor: zero when the cursor is inside it.
fn distance_from(span: (usize, usize), cursor: usize) -> usize {
    let (start, end) = span;
    if cursor >= start && cursor < end {
        0
    } else if cursor < start {
        start - cursor
    } else {
        cursor + 1 - end
    }
}

/// Scan text, preferring whatever sits under a cursor column.
///
/// This is what the copy-mode binding uses. Selecting the path first is work
/// nobody should have to do: the cursor is already on the thing, and a line
/// like `see src/a.rs:2 and src/b.rs:9` has two right answers where only the
/// one under the cursor is the one meant. With no cursor the order is the
/// line's own, which is what every other caller wants.
///
/// One base directory and only what is found; [`look_up`] is the whole of it.
pub fn scan_at(
    text: &str,
    cursor: Option<usize>,
    base: &std::path::Path,
    home: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<Target> {
    match look_up(text, cursor, &[base.to_path_buf()], home, exists)? {
        Lookup::Found(target) => Some(target),
        Lookup::Search(_) => None,
    }
}

/// What a piece of text came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// Something to open as it is.
    Found(Target),
    /// A file name that no base directory has, to look for under one.
    Search(Wanted),
}

/// A file somebody pointed at by name, without the directory it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// The name as written, or the end of a path: `widget.rs`, `deep/widget.rs`.
    pub name: String,
    /// One-based line, or zero.
    pub line: u32,
    /// One-based column, or zero.
    pub column: u32,
}

/// Find what a piece of text points at, against several base directories.
///
/// A relative name is tried against each base in turn, so a name printed
/// before a `cd` and one printed after both resolve. Only a regular file
/// counts: `exists` is asked about files, and a directory never opens,
/// because an editor on a directory shows its listing, which is not what
/// anybody pointed at.
///
/// With a cursor, the word under it decides. When that word looks like a file
/// name and no base has it, the answer is [`Lookup::Search`] for it, never a
/// neighbouring word that happens to exist: `edited widget.rs in src` with the
/// cursor on `widget.rs` is about the file, not the directory named after it.
/// A cursor on a word that is not a file name, or on whitespace, keeps the
/// nearest-word order.
///
/// With no cursor, a text that is one word naming nothing found is a search
/// too, which is "open the selection" on a bare name.
pub fn look_up(
    text: &str,
    cursor: Option<usize>,
    bases: &[std::path::PathBuf],
    home: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<Lookup> {
    let mut words = word_spans(text);
    if let Some(cursor) = cursor {
        words.sort_by_key(|(start, end, _)| distance_from((*start, *end), cursor));
        // Nearest first, and a URL is only preferred over a file when it is
        // the nearer of the two, so a cursor sitting on a path does not open a
        // browser because the line also mentioned a link.
        for (start, end, raw) in &words {
            if let Some(url) = find_url(raw) {
                return Some(Lookup::Found(Target::Url(url)));
            }
            if let Some(target) = file_in(raw, bases, home, exists) {
                return Some(Lookup::Found(target));
            }
            if distance_from((*start, *end), cursor) == 0
                && let Some(wanted) = wanted_in(raw)
            {
                return Some(Lookup::Search(wanted));
            }
        }
        return None;
    }
    if let Some(url) = find_url(text) {
        return Some(Lookup::Found(Target::Url(url)));
    }
    for raw in text.split_whitespace() {
        if let Some(target) = file_in(raw, bases, home, exists) {
            return Some(Lookup::Found(target));
        }
    }
    match words.as_slice() {
        [(_, _, only)] => wanted_in(only).map(Lookup::Search),
        _ => None,
    }
}

/// The file one word names, if it names one that exists under a base.
fn file_in(
    raw: &str,
    bases: &[std::path::PathBuf],
    home: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Option<Target> {
    let token = clean_token(raw);
    if token.is_empty() {
        return None;
    }
    let mut tries: Vec<&str> = vec![token];
    tries.extend(fragments(token).into_iter().filter(|f| *f != token));
    for candidate in tries {
        let (path, line, column) = split_position(clean_token(candidate));
        for form in candidates(path) {
            for base in bases {
                let abs = absolute(form, base, home);
                if exists(&abs) {
                    return Some(Target::File {
                        path: abs,
                        line,
                        column,
                    });
                }
            }
        }
    }
    None
}

/// Whether a path as written looks like it names a file: a `/` in it, or a
/// dot with something on both sides. `widget.rs` and `src/x` do, `the` and
/// `...` do not, which is what keeps a cursor on prose from opening a picker.
pub fn looks_like_a_file(path: &str) -> bool {
    if path.is_empty() || path.starts_with("~") || path.chars().all(|c| c == '.' || c == '/') {
        return false;
    }
    if path.contains('/') {
        return true;
    }
    path.trim_start_matches('.')
        .split_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
}

/// The file name a word asks for, when it looks like one.
///
/// The fragments a path is welded into (`Update(widget.rs)`), and never the
/// whole word: unlike [`file_in`] there is no filesystem here to say that a
/// name with a bracket in it is real. The position is split off and git's
/// `a/` taken away, so the name is the one the filesystem spells.
pub fn wanted_in(raw: &str) -> Option<Wanted> {
    fragments(clean_token(raw))
        .into_iter()
        .find_map(|candidate| {
            let (path, line, column) = split_position(clean_token(candidate));
            let path = candidates(path).pop().unwrap_or(path);
            let path = path.trim_start_matches("./");
            (looks_like_a_file(path) && !path.starts_with('/')).then(|| Wanted {
                name: path.to_string(),
                line,
                column,
            })
        })
}

/// A wanted name written back as text, `name:line:column` with whatever
/// position it had, so the popup that picks it reads what this read.
pub fn wanted_text(wanted: &Wanted) -> String {
    match (wanted.line, wanted.column) {
        (0, _) => wanted.name.clone(),
        (l, 0) => format!("{}:{l}", wanted.name),
        (l, c) => format!("{}:{l}:{c}", wanted.name),
    }
}

/// A path with the home directory written `~`, for a title.
pub fn with_tilde(path: &str, home: &str) -> String {
    if home.is_empty() || home == "/" {
        return path.to_string();
    }
    match path.strip_prefix(home) {
        Some("") => "~".to_string(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// The directories a relative name is tried against, in order: where the
/// pane is now, then where it started. Empty ones are left out and a
/// repeat is tried once.
pub fn bases(current: &str, start: &str) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for dir in [current, start] {
        let dir = std::path::PathBuf::from(dir);
        if !dir.as_os_str().is_empty() && !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

/// The directory a name is looked for under when no base has it.
///
/// The directory the thing that printed it started in. With a shell in
/// front, that is the pane's own start, `#{pane_start_path}`, since the
/// shell may have `cd`'d since. With any other program in front, an agent
/// or a build, it is that program's own directory, `#{pane_current_path}`,
/// which a program does not change under itself the way a shell does, and
/// which is where an agent started even when its pane did not. Either one
/// stands in for the other when it is empty; `None` when both are.
pub fn listing_root(current: &str, start: &str, command: &str) -> Option<std::path::PathBuf> {
    let shell = crate::kill::is_shell(command.trim_start_matches('-'));
    let (first, second) = if shell {
        (start, current)
    } else {
        (current, start)
    };
    [first, second]
        .into_iter()
        .find(|d| !d.is_empty())
        .map(std::path::PathBuf::from)
}

/// Whether a relative path ends in the name asked for, a whole component at
/// a time: `deep/widget.rs` is in `src/deep/widget.rs` and `widget.rs` is
/// not in `my-widget.rs`.
pub fn names_the(relative: &str, name: &str) -> bool {
    relative == name
        || relative
            .strip_suffix(name)
            .is_some_and(|rest| rest.ends_with('/'))
}

/// A directory the file listing does not go into: a hidden one (`.git`,
/// `.cache`), and the two that hold more files than the rest of a project
/// put together and none that anybody prints the name of.
pub fn skipped_dir(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules" || name == "target"
}

/// The most files [`files_under`] lists. A root of `$HOME` is a real
/// possibility, and a picker over a whole home directory is no use to
/// anybody; a project fits many times over.
pub const MAX_LISTED: usize = 20_000;

/// Every file under `root`, as paths relative to it, nearest first.
///
/// Breadth first, sorted within a directory, so what a cap cuts off is the
/// deepest of it and the order is the same every time. Symlinked directories
/// are not followed, which is what stops a loop.
pub fn files_under(root: &std::path::Path, cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([std::path::PathBuf::new()]);
    while let Some(rel) = queue.pop_front() {
        let Ok(read) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        let mut entries: Vec<(String, bool)> = read
            .filter_map(Result::ok)
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                let name = e.file_name().to_string_lossy().into_owned();
                if kind.is_dir() {
                    (!skipped_dir(&name)).then_some((name, true))
                } else if kind.is_file() || (kind.is_symlink() && e.path().is_file()) {
                    Some((name, false))
                } else {
                    None
                }
            })
            .collect();
        entries.sort();
        for (name, dir) in entries {
            let path = rel.join(&name);
            if dir {
                queue.push_back(path);
            } else {
                out.push(path.to_string_lossy().into_owned());
                if out.len() >= cap {
                    return out;
                }
            }
        }
    }
    out
}

/// One application's command, with the target filled in.
///
/// `{url}` and `{path}` both take the target, because a browser template names
/// one and an editor template names the other and neither should have to know
/// which kind of thing it was handed. A URL has no line or column, so those are
/// zero there, which is what an editor template does with a file it was given
/// no position for anyway.
///
/// Pure, and the reason the chooser is testable without opening anything.
pub fn application_command(template: &str, target: &str, line: usize, column: usize) -> String {
    template
        .replace("{url}", target)
        .replace("{path}", target)
        .replace("{line}", &line.to_string())
        .replace("{column}", &column.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_application_template_takes_either_name_for_the_target() {
        // A browser template names `{url}` and an editor template names
        // `{path}`, and neither should have to know which it was handed.
        assert_eq!(
            application_command("open -a 'Google Chrome' {url}", "https://x.test", 0, 0),
            "open -a 'Google Chrome' https://x.test"
        );
        assert_eq!(
            application_command("nvim '+call cursor({line},{column})' {path}", "a.rs", 12, 4),
            "nvim '+call cursor(12,4)' a.rs"
        );
    }

    #[test]
    fn a_template_naming_nothing_is_left_alone() {
        assert_eq!(application_command("lazygit", "a.rs", 1, 1), "lazygit");
    }
    use std::path::{Path, PathBuf};

    /// A filesystem that knows about exactly these paths.
    fn knows(paths: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| paths.iter().any(|k| p == Path::new(k))
    }

    #[test]
    fn a_url_is_found_in_prose() {
        assert_eq!(
            find_url("see https://example.com/a for more"),
            Some("https://example.com/a".to_string())
        );
    }

    #[test]
    fn a_wrapped_url_does_not_keep_its_bracket() {
        assert_eq!(
            find_url("(https://example.com/a)"),
            Some("https://example.com/a".to_string())
        );
        assert_eq!(
            find_url("see <https://example.com/a>."),
            Some("https://example.com/a".to_string())
        );
    }

    #[test]
    fn a_trailing_full_stop_is_not_part_of_the_address() {
        assert_eq!(
            find_url("at https://example.com/a."),
            Some("https://example.com/a".to_string())
        );
    }

    #[test]
    fn text_with_no_link_has_no_url() {
        assert_eq!(find_url("nothing here"), None);
        assert_eq!(find_url("ftp://example.com"), None);
    }

    #[test]
    fn a_token_loses_the_punctuation_prose_put_on_it() {
        assert_eq!(clean_token("(src/main.rs)"), "src/main.rs");
        assert_eq!(clean_token("'src/main.rs',"), "src/main.rs");
        assert_eq!(clean_token("src/main.rs."), "src/main.rs");
        assert_eq!(clean_token("src/main.rs:"), "src/main.rs");
    }

    #[test]
    fn a_clean_token_is_left_alone() {
        assert_eq!(clean_token("src/main.rs"), "src/main.rs");
        assert_eq!(clean_token(""), "");
    }

    #[test]
    fn a_line_and_column_are_split_off() {
        assert_eq!(split_position("src/main.rs:12:5"), ("src/main.rs", 12, 5));
        assert_eq!(split_position("src/main.rs:12"), ("src/main.rs", 12, 0));
        assert_eq!(split_position("src/main.rs"), ("src/main.rs", 0, 0));
    }

    #[test]
    fn something_that_is_not_a_number_is_part_of_the_path() {
        // A windows-style path or a URL fragment is not a line number.
        assert_eq!(split_position("src/main.rs:abc"), ("src/main.rs:abc", 0, 0));
        assert_eq!(split_position("C:/tmp/file"), ("C:/tmp/file", 0, 0));
    }

    #[test]
    fn a_tilde_is_the_home_directory() {
        assert_eq!(
            absolute("~/notes.txt", Path::new("/tmp"), "/home/me"),
            PathBuf::from("/home/me/notes.txt")
        );
    }

    #[test]
    fn a_relative_path_resolves_against_the_pane() {
        assert_eq!(
            absolute("src/main.rs", Path::new("/work/repo"), "/home/me"),
            PathBuf::from("/work/repo/src/main.rs")
        );
    }

    #[test]
    fn an_absolute_path_is_left_alone() {
        assert_eq!(
            absolute("/etc/hosts", Path::new("/work"), "/home/me"),
            PathBuf::from("/etc/hosts")
        );
    }

    #[test]
    fn a_diff_path_is_tried_with_and_without_its_prefix() {
        assert_eq!(
            candidates("a/src/main.rs"),
            vec!["a/src/main.rs", "src/main.rs"]
        );
        assert_eq!(candidates("src/main.rs"), vec!["src/main.rs"]);
    }

    #[test]
    fn a_path_welded_to_its_neighbour_is_still_found() {
        let fs = knows(&["/repo/some/path.zsh"]);
        let found = scan("Update(some/path.zsh)", Path::new("/repo"), "/home/me", &fs);
        assert_eq!(
            found,
            Some(Target::File {
                path: PathBuf::from("/repo/some/path.zsh"),
                line: 0,
                column: 0
            })
        );
    }

    #[test]
    fn a_key_equals_path_with_a_line_number_is_found() {
        let fs = knows(&["/repo/some/path"]);
        let found = scan("key=some/path:12", Path::new("/repo"), "/home/me", &fs);
        assert_eq!(
            found,
            Some(Target::File {
                path: PathBuf::from("/repo/some/path"),
                line: 12,
                column: 0
            })
        );
    }

    #[test]
    fn compiler_output_gives_a_line_and_a_column() {
        let fs = knows(&["/repo/src/main.rs"]);
        let found = scan(
            "error at src/main.rs:42:9: something",
            Path::new("/repo"),
            "/home/me",
            &fs,
        );
        assert_eq!(
            found,
            Some(Target::File {
                path: PathBuf::from("/repo/src/main.rs"),
                line: 42,
                column: 9
            })
        );
    }

    #[test]
    fn a_url_wins_over_a_file_on_the_same_line() {
        // A line holding both is almost always about the link.
        let fs = knows(&["/repo/README.md"]);
        let found = scan(
            "README.md says https://example.com/a",
            Path::new("/repo"),
            "/home/me",
            &fs,
        );
        assert_eq!(
            found,
            Some(Target::Url("https://example.com/a".to_string()))
        );
    }

    #[test]
    fn a_path_that_is_not_there_is_not_a_target() {
        let fs = knows(&[]);
        assert_eq!(
            scan("src/nope.rs", Path::new("/repo"), "/home/me", &fs),
            None
        );
    }

    #[test]
    fn a_git_diff_path_resolves_without_its_prefix() {
        let fs = knows(&["/repo/src/main.rs"]);
        let found = scan("--- a/src/main.rs", Path::new("/repo"), "/home/me", &fs);
        assert_eq!(
            found,
            Some(Target::File {
                path: PathBuf::from("/repo/src/main.rs"),
                line: 0,
                column: 0
            })
        );
    }

    #[test]
    fn empty_text_finds_nothing_rather_than_panicking() {
        let fs = knows(&[]);
        assert_eq!(scan("", Path::new("/repo"), "/home/me", &fs), None);
        assert_eq!(scan("   \t  ", Path::new("/repo"), "/home/me", &fs), None);
    }
}

/// Quote one argument for the shell tmux runs a split's command through.
///
/// Single quotes, with any single quote inside closed, escaped and reopened,
/// which is the only form that needs no other escaping.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The command that opens an editor on a file, at a line and column.
///
/// `{path}`, `{line}` and `{column}` in the template are replaced; the path is
/// quoted for the shell and the numbers are not, because they are numbers.
///
/// This exists because the command was built as
/// `nvim +call cursor(2,22) src/main.rs` and handed to `split-window`, which
/// runs it through `sh`. Unquoted parentheses are a syntax error there, so the
/// pane opened, the shell complained to a pane nobody was looking at, and it
/// closed again. Opening a file at a line had never worked.
pub fn editor_command(template: &str, path: &str, line: usize, column: usize) -> String {
    template
        .replace("{path}", &shell_quote(path))
        .replace("{line}", &line.max(1).to_string())
        .replace("{column}", &column.max(1).to_string())
}

#[cfg(test)]
mod editor_command_tests {
    use super::*;

    #[test]
    fn the_cursor_call_survives_a_shell() {
        let cmd = editor_command(
            "nvim '+call cursor({line},{column})' {path}",
            "src/main.rs",
            2,
            22,
        );
        assert_eq!(cmd, "nvim '+call cursor(2,22)' 'src/main.rs'");

        // The whole point: `sh -c` has to accept it.
        let status = std::process::Command::new("sh")
            .arg("-n")
            .arg("-c")
            .arg(&cmd)
            .status()
            .expect("sh runs");
        assert!(status.success(), "sh cannot parse: {cmd}");
    }

    #[test]
    fn a_path_with_a_space_or_a_quote_is_still_one_argument() {
        let cmd = editor_command("nvim {path}", "/tmp/my notes/it's here.md", 1, 1);
        assert_eq!(cmd, "nvim '/tmp/my notes/it'\\''s here.md'");
        let status = std::process::Command::new("sh")
            .arg("-n")
            .arg("-c")
            .arg(&cmd)
            .status()
            .expect("sh runs");
        assert!(status.success(), "sh cannot parse: {cmd}");
    }

    #[test]
    fn a_file_with_no_line_opens_at_the_top() {
        // `open` reports 0 for "no line was in the text", and no editor takes
        // line zero.
        let cmd = editor_command("nvim '+call cursor({line},{column})' {path}", "a.rs", 0, 0);
        assert_eq!(cmd, "nvim '+call cursor(1,1)' 'a.rs'");
    }
}

/// The `split-window` argument vector that opens the editor.
///
/// `target` is the pane to split, which is `$TMUX_PANE` when there is one.
/// Leaving it out is what the first version did, and tmux then splits the
/// current pane of the most recently used session rather than the pane the
/// command was run in. With one session nobody notices; with a second session
/// touched more recently the editor opens in a window the person is not
/// looking at, having reported success.
pub fn split_window_args(
    config: &crate::config::Open,
    command: String,
    target: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["split-window".into(), config.split.flag().to_string()];
    if let Some(pane) = target {
        args.push("-t".into());
        args.push(pane.to_string());
    }
    if config.size_percent > 0 {
        args.push("-l".into());
        args.push(format!("{}%", config.size_percent.min(95)));
    }
    args.push(command);
    args
}

#[cfg(test)]
mod scan_at_tests {
    use super::*;
    use std::path::Path;

    fn exists(names: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| names.iter().any(|n| p.to_string_lossy().ends_with(n))
    }

    fn file_name(t: Option<Target>) -> String {
        match t {
            Some(Target::File { path, .. }) => path.display().to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn words_are_measured_in_columns() {
        assert_eq!(
            word_spans("ab  cde f"),
            vec![(0, 2, "ab"), (4, 7, "cde"), (8, 9, "f")]
        );
    }

    #[test]
    fn a_word_at_the_end_is_not_lost() {
        assert_eq!(word_spans("one two"), vec![(0, 3, "one"), (4, 7, "two")]);
    }

    #[test]
    fn a_cursor_inside_a_word_is_no_distance_from_it() {
        assert_eq!(distance_from((4, 7), 4), 0);
        assert_eq!(distance_from((4, 7), 6), 0);
        assert_eq!(distance_from((4, 7), 7), 1);
        assert_eq!(distance_from((4, 7), 2), 2);
    }

    #[test]
    fn the_cursor_picks_between_two_paths_on_one_line() {
        // The reason this exists. Both paths are real and the line's own order
        // would always answer with the first, which is wrong half the time.
        let text = "see src/a.rs:2 and src/b.rs:9";
        let e = exists(&["src/a.rs", "src/b.rs"]);
        let base = Path::new("/repo");
        assert!(file_name(scan_at(text, Some(5), base, "/home/y", &e)).ends_with("src/a.rs"));
        assert!(file_name(scan_at(text, Some(20), base, "/home/y", &e)).ends_with("src/b.rs"));
    }

    #[test]
    fn a_cursor_on_a_path_does_not_open_the_line_s_url() {
        // Without the cursor, find_url runs over the whole line first and wins.
        // With one, the nearest word decides, so sitting on a path opens an
        // editor rather than a browser.
        let text = "https://example.com src/a.rs:2";
        let e = exists(&["src/a.rs"]);
        let base = Path::new("/repo");
        assert!(file_name(scan_at(text, Some(22), base, "/home/y", &e)).ends_with("src/a.rs"));
        assert!(matches!(
            scan_at(text, Some(2), base, "/home/y", &e),
            Some(Target::Url(_))
        ));
    }

    #[test]
    fn the_nearest_word_wins_when_the_cursor_is_on_whitespace() {
        let text = "src/a.rs:2   plain";
        let e = exists(&["src/a.rs"]);
        assert!(
            file_name(scan_at(text, Some(11), Path::new("/repo"), "/home/y", &e))
                .ends_with("src/a.rs")
        );
    }

    #[test]
    fn no_cursor_keeps_the_old_order() {
        // Every other caller passes None and must see exactly what it saw
        // before this existed: the first URL on the line, whatever else is on
        // it.
        let text = "src/a.rs:2 https://example.com";
        let e = exists(&["src/a.rs"]);
        assert!(matches!(
            scan_at(text, None, Path::new("/repo"), "/home/y", &e),
            Some(Target::Url(_))
        ));
    }

    #[test]
    fn a_line_with_nothing_on_it_finds_nothing() {
        let e = exists(&[]);
        assert!(
            scan_at(
                "just some words",
                Some(3),
                Path::new("/repo"),
                "/home/y",
                &e
            )
            .is_none()
        );
        assert!(scan_at("", Some(0), Path::new("/repo"), "/home/y", &e).is_none());
    }

    #[test]
    fn the_cursor_may_sit_past_the_end_of_the_line() {
        // tmux reports the cursor where it is, and in copy mode that can be
        // one past the last character of a short line.
        let e = exists(&["src/a.rs"]);
        assert!(
            file_name(scan_at(
                "src/a.rs:2",
                Some(99),
                Path::new("/repo"),
                "/home/y",
                &e
            ))
            .ends_with("src/a.rs")
        );
    }
}

#[cfg(test)]
mod look_up_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn files(names: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| names.iter().any(|n| p == Path::new(n))
    }

    fn search(name: &str, line: u32, column: u32) -> Option<Lookup> {
        Some(Lookup::Search(Wanted {
            name: name.into(),
            line,
            column,
        }))
    }

    #[test]
    fn a_name_not_found_is_searched_for_not_swapped_for_a_neighbour() {
        // The bug: the cursor on `widget.rs`, which is not in the pane's
        // directory, fell through to `src`, a directory that is, and the
        // editor opened on its listing. `exists` answers for files only, so
        // `src` is no longer a candidate either way.
        let fs = files(&[]);
        let base = [PathBuf::from("/proj")];
        assert_eq!(
            look_up("edited widget.rs:12 in src", Some(8), &base, "/h", &fs),
            search("widget.rs", 12, 0)
        );
    }

    #[test]
    fn each_base_is_tried_in_turn() {
        let fs = files(&["/proj/src/a.rs"]);
        let bases = [PathBuf::from("/proj/docs"), PathBuf::from("/proj")];
        assert_eq!(
            look_up("src/a.rs:3", Some(0), &bases, "/h", &fs),
            Some(Lookup::Found(Target::File {
                path: "/proj/src/a.rs".into(),
                line: 3,
                column: 0
            }))
        );
    }

    #[test]
    fn a_cursor_on_prose_still_finds_the_nearest_file() {
        let fs = files(&["/proj/a.rs"]);
        let base = [PathBuf::from("/proj")];
        assert!(matches!(
            look_up("see a.rs here", Some(10), &base, "/h", &fs),
            Some(Lookup::Found(_))
        ));
        // And a line of prose with no file anywhere is nothing at all.
        assert_eq!(look_up("just words", Some(1), &base, "/h", &fs), None);
    }

    #[test]
    fn a_selected_bare_name_is_a_search() {
        let fs = files(&[]);
        let base = [PathBuf::from("/proj")];
        assert_eq!(
            look_up("Update(deep/widget.rs)", None, &base, "/h", &fs),
            search("deep/widget.rs", 0, 0)
        );
        assert_eq!(look_up("two words.rs", None, &base, "/h", &fs), None);
    }

    #[test]
    fn what_looks_like_a_file() {
        for yes in ["widget.rs", "src/x", ".env.local", "a/b.c", "Makefile.am"] {
            assert!(looks_like_a_file(yes), "{yes}");
        }
        for no in [
            "the", "...", ".", "..", "/", "~", "~/x.rs", "e.", ".bashrc", "",
        ] {
            assert!(!looks_like_a_file(no), "{no}");
        }
    }

    #[test]
    fn a_wanted_name_loses_its_diff_prefix_and_its_dot_slash() {
        assert_eq!(wanted_in("b/src/x.rs:4:2").unwrap().name, "src/x.rs");
        assert_eq!(wanted_in("./x.rs").unwrap().name, "x.rs");
        assert!(
            wanted_in("/abs/x.rs").is_none(),
            "an absolute path is not a name"
        );
    }

    #[test]
    fn a_wanted_name_goes_back_to_text_the_way_it_came() {
        for text in ["deep/w.rs", "w.rs:3", "w.rs:3:7"] {
            assert_eq!(wanted_text(&wanted_in(text).unwrap()), text);
        }
    }

    #[test]
    fn home_is_a_tilde_in_a_title() {
        assert_eq!(with_tilde("/Users/me/proj", "/Users/me"), "~/proj");
        assert_eq!(with_tilde("/Users/me", "/Users/me"), "~");
        assert_eq!(with_tilde("/Users/meow", "/Users/me"), "/Users/meow");
        assert_eq!(with_tilde("/srv", ""), "/srv");
    }

    #[test]
    fn bases_are_now_then_start_without_repeats() {
        assert_eq!(
            bases("/p/docs", "/p"),
            vec![PathBuf::from("/p/docs"), "/p".into()]
        );
        assert_eq!(bases("/p", "/p"), vec![PathBuf::from("/p")]);
        assert_eq!(bases("", "/p"), vec![PathBuf::from("/p")]);
        assert!(bases("", "").is_empty());
    }

    #[test]
    fn a_shell_lists_where_the_pane_started_and_a_program_where_it_is() {
        assert_eq!(listing_root("/p/docs", "/p", "zsh"), Some("/p".into()));
        assert_eq!(listing_root("/p/docs", "/p", "-bash"), Some("/p".into()));
        // An agent's own directory, which is where it started.
        assert_eq!(listing_root("/q", "/home", "2.1.3"), Some("/q".into()));
        // Unknown: whichever is known, and today's directory last of all.
        assert_eq!(listing_root("/p/docs", "", "zsh"), Some("/p/docs".into()));
        assert_eq!(listing_root("", "", "zsh"), None);
    }

    #[test]
    fn a_name_matches_whole_components_from_the_end() {
        assert!(names_the("src/deep/widget.rs", "widget.rs"));
        assert!(names_the("src/deep/widget.rs", "deep/widget.rs"));
        assert!(names_the("widget.rs", "widget.rs"));
        assert!(!names_the("src/my-widget.rs", "widget.rs"));
        assert!(!names_the("src/deep/widget.rs", "eep/widget.rs"));
    }

    #[test]
    fn the_listing_is_nearest_first_skips_the_heavy_and_stops_at_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for f in [
            "top.rs",
            "src/a.rs",
            "src/deep/b.rs",
            ".git/config",
            "node_modules/x/index.js",
            "target/debug/out",
            ".env",
        ] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "").unwrap();
        }
        std::fs::create_dir_all(root.join("empty")).unwrap();
        assert_eq!(
            files_under(root, 100),
            vec![".env", "top.rs", "src/a.rs", "src/deep/b.rs"]
        );
        assert_eq!(files_under(root, 2), vec![".env", "top.rs"]);
        assert!(files_under(&root.join("missing"), 10).is_empty());
    }
}

#[cfg(test)]
mod split_window_args_tests {
    use super::*;
    use crate::config::{Open, Split};

    fn config(split: Split, size_percent: u16) -> Open {
        Open {
            split,
            size_percent,
            editor: String::new(),
            ..Open::default()
        }
    }

    #[test]
    fn a_pane_is_targeted_when_there_is_one() {
        let args = split_window_args(&config(Split::Right, 0), "nvim a.rs".into(), Some("%7"));
        assert_eq!(args, vec!["split-window", "-h", "-t", "%7", "nvim a.rs"]);
    }

    #[test]
    fn no_pane_leaves_the_target_off() {
        // Outside tmux there is no $TMUX_PANE, and an empty -t is worse than
        // no -t: tmux takes it as a target it cannot resolve and fails.
        let args = split_window_args(&config(Split::Right, 0), "nvim a.rs".into(), None);
        assert_eq!(args, vec!["split-window", "-h", "nvim a.rs"]);
    }

    #[test]
    fn a_size_follows_the_target() {
        let args = split_window_args(&config(Split::Bottom, 40), "nvim a.rs".into(), Some("%7"));
        assert_eq!(
            args,
            vec!["split-window", "-v", "-t", "%7", "-l", "40%", "nvim a.rs"]
        );
    }

    #[test]
    fn a_size_over_ninety_five_is_clamped() {
        let args = split_window_args(&config(Split::Bottom, 400), "nvim a.rs".into(), None);
        assert!(args.contains(&"95%".to_string()), "{args:?}");
    }
}
