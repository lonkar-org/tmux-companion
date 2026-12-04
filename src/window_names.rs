//! Naming windows after what is running in them, from the job table.
//!
//! `[[sh_jobs.job]]` already maps a process-name pattern to an icon for the
//! status bar. Giving a row a `window_name` makes the same row answer a second
//! question, which is what a window holding that process should be called, and
//! the scan is one tmux call rather than the process-table walk the bar pays
//! for.
//!
//! Credit: `ofirgall/tmux-window-name` is this idea and it is a Python daemon,
//! so this removes a language runtime as well as a process, and
//! `joshmedeski/tmux-nerd-font-window-name` is the icon half. Both are alive
//! and worth installing if you are not running this.
//!
//! What it will not do is take a name away from somebody who set one. A window
//! with `automatic-rename` off was pinned deliberately, by `hold_name` in a
//! layout or by hand, and this leaves it alone unless it was the one that
//! pinned it.
//!
//! "The one that pinned it" means the name on the window is still the name
//! this gave. `rename-window` turns `automatic-rename` off too, so a window
//! this named and somebody then renamed by hand looks exactly like this
//! loop's own pin; only the name tells them apart. The marker holds that
//! name, and a window whose name has moved on is somebody else's from then.

use crate::config::ShJobs;

/// The window option this sets on a window it named, holding the name it
/// gave, so a later pass can tell its own work from a rename since.
///
/// Builds before the name was kept here wrote `1`, which [`plan`] still reads.
pub const MARKER: &str = "@tmux-companion-named";

/// What builds before the name was kept wrote in [`MARKER`].
const LEGACY_MARK: &str = "1";

/// One window as tmux reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRow {
    /// `#{window_id}`, which survives renumbering.
    pub id: String,
    /// `#{window_name}`.
    pub name: String,
    /// `#{pane_current_command}` of the active pane.
    pub command: String,
    /// Whether `automatic-rename` is on.
    pub automatic: bool,
    /// What [`MARKER`] holds on this window, empty when it is unset.
    pub mark: String,
}

/// What a pass decides to do about one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Give it this name and stop tmux renaming it.
    Rename(String, String),
    /// Hand it back: tmux renames it again and the marker goes.
    Release(String),
    /// Somebody renamed it since: the marker goes and the name stays theirs,
    /// pinned the way their rename left it.
    Disown(String),
}

/// Parse `list-windows -a -F` in the format [`window_format`] asks for.
pub fn parse_windows(text: &str) -> Vec<WindowRow> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| {
            let f: Vec<&str> = l.splitn(5, '\t').collect();
            (f.len() == 5).then(|| WindowRow {
                id: f[0].to_string(),
                name: f[1].to_string(),
                command: f[2].to_string(),
                automatic: f[3].trim() == "on" || f[3].trim() == "1",
                mark: f[4].to_string(),
            })
        })
        .collect()
}

/// The `-F` string that produces what [`parse_windows`] reads.
pub fn window_format() -> String {
    format!(
        "#{{window_id}}\t#{{window_name}}\t#{{pane_current_command}}\t#{{automatic-rename}}\t#{{{MARKER}}}"
    )
}

/// The name the job table gives a window running `command`, if any.
///
/// First matching row wins, the same rule the icons use, so one table is read
/// one way.
pub fn name_for(command: &str, config: &ShJobs) -> Option<String> {
    config
        .job
        .iter()
        .find(|j| j.window_name.is_some() && j.matches(command))
        .and_then(|j| j.window_name.clone())
}

/// Whether the name on `w` is still the one this gave it.
///
/// A legacy `1` says only that this named it once, so it counts while the
/// name is one the table gives: a window renamed by hand since is called
/// something else, and one left as this named it is not.
fn still_ours(w: &WindowRow, config: &ShJobs) -> bool {
    if w.mark.is_empty() {
        return false;
    }
    if w.mark == w.name {
        return true;
    }
    w.mark == LEGACY_MARK
        && config
            .job
            .iter()
            .any(|j| j.window_name.as_deref() == Some(w.name.as_str()))
}

/// What to do about every window in one pass.
pub fn plan(rows: &[WindowRow], config: &ShJobs) -> Vec<Action> {
    let mut out = Vec::new();
    for w in rows {
        let ours = still_ours(w, config);
        // Marked, and called something else since: renamed by hand, so the
        // name is theirs. Without this the rename read as this loop's pin,
        // and the next pass took it back.
        if !w.mark.is_empty() && !ours {
            out.push(Action::Disown(w.id.clone()));
        }
        match name_for(&w.command, config) {
            Some(name) => {
                // Somebody else pinned this name. `hold_name` in a layout does
                // exactly this, and an editor window called `edit` should not
                // start being called whatever the table says.
                if !w.automatic && !ours {
                    continue;
                }
                if w.name != name {
                    out.push(Action::Rename(w.id.clone(), name));
                } else if w.mark == LEGACY_MARK {
                    // Already right under a legacy mark: stamp the name, so
                    // a rename from here on is told apart by name alone.
                    out.push(Action::Rename(w.id.clone(), name));
                }
            }
            // It matched last pass and does not now, so the name this put
            // there is stale. Handing it back is better than leaving a window
            // called `edit` with nothing running in it.
            None if ours => out.push(Action::Release(w.id.clone())),
            None => {}
        }
    }
    out
}

/// The tmux commands one action needs.
pub fn commands(action: &Action) -> Vec<Vec<String>> {
    let arg = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    match action {
        Action::Rename(id, name) => vec![
            arg(&["rename-window", "-t", id, name]),
            arg(&["set-window-option", "-t", id, "automatic-rename", "off"]),
            arg(&["set-option", "-w", "-t", id, MARKER, name]),
        ],
        Action::Release(id) => vec![
            arg(&["set-window-option", "-t", id, "automatic-rename", "on"]),
            arg(&["set-option", "-w", "-t", id, "-u", MARKER]),
        ],
        Action::Disown(id) => vec![arg(&["set-option", "-w", "-t", id, "-u", MARKER])],
    }
}

/// The task: look at every window, rename what the table claims.
pub async fn window_names_loop(settings: crate::config::WindowNames, jobs: ShJobs) {
    let interval = std::time::Duration::from_secs(settings.interval_secs.max(1));
    loop {
        tokio::time::sleep(interval).await;
        let listing = crate::tmux::command()
            .args(["list-windows", "-a", "-F", &window_format()])
            .stderr(std::process::Stdio::null())
            .output()
            .await
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .unwrap_or_default();
        for action in plan(&parse_windows(&listing), &jobs) {
            for cmd in commands(&action) {
                let _ = crate::tmux::command()
                    .args(&cmd)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::JobEntry;

    fn entry(pattern: &str, name: Option<&str>) -> JobEntry {
        JobEntry {
            match_: pattern.to_string(),
            icon: "x".to_string(),
            color: String::new(),
            window_name: name.map(str::to_string),
        }
    }

    fn table(entries: Vec<JobEntry>) -> ShJobs {
        ShJobs {
            job: entries,
            ..Default::default()
        }
    }

    /// `mark` is what [`MARKER`] holds: empty for a window this never named.
    fn row(name: &str, command: &str, automatic: bool, mark: &str) -> WindowRow {
        WindowRow {
            id: "@1".to_string(),
            name: name.to_string(),
            command: command.to_string(),
            automatic,
            mark: mark.to_string(),
        }
    }

    #[test]
    fn a_row_with_no_window_name_says_nothing_about_names() {
        // Every entry written before the field existed is one of these, and it
        // has to keep drawing its icon and nothing else.
        let t = table(vec![entry("nvim", None)]);
        assert_eq!(name_for("nvim", &t), None);
    }

    #[test]
    fn the_first_matching_row_wins_as_it_does_for_icons() {
        let t = table(vec![
            entry("^n", Some("first")),
            entry("nvim", Some("second")),
        ]);
        assert_eq!(name_for("nvim", &t).as_deref(), Some("first"));
    }

    #[test]
    fn a_row_without_a_name_does_not_shadow_a_later_one_that_has_it() {
        // The icon table and the name table are the same table, so an
        // icon-only row for nvim must not stop a naming row for nvim.
        let t = table(vec![entry("nvim", None), entry("nvim", Some("edit"))]);
        assert_eq!(name_for("nvim", &t).as_deref(), Some("edit"));
    }

    #[test]
    fn matching_is_the_same_regex_the_icons_use() {
        let t = table(vec![entry("^claude$", Some("ai"))]);
        assert_eq!(name_for("claude", &t).as_deref(), Some("ai"));
        assert_eq!(name_for("claudette", &t), None);
    }

    #[test]
    fn a_window_already_called_the_right_thing_is_left_alone() {
        // Renaming a window to what it is called already is a tmux call per
        // pass forever, and it fights nothing.
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert!(plan(&[row("edit", "nvim", true, "")], &t).is_empty());
        assert!(plan(&[row("edit", "nvim", false, "edit")], &t).is_empty());
    }

    #[test]
    fn a_window_somebody_pinned_is_not_renamed() {
        // hold_name in a layout turns automatic-rename off, and a window
        // called `edit` on purpose should not start being called whatever the
        // table says.
        let t = table(vec![entry("nvim", Some("editor"))]);
        assert!(plan(&[row("mine", "nvim", false, "")], &t).is_empty());
    }

    #[test]
    fn a_window_this_named_before_can_be_renamed_again() {
        // It has automatic-rename off because this turned it off, so the
        // marker is what tells the two cases apart.
        let t = table(vec![entry("claude", Some("ai"))]);
        assert_eq!(
            plan(&[row("edit", "claude", false, "edit")], &t),
            vec![Action::Rename("@1".to_string(), "ai".to_string())]
        );
    }

    #[test]
    fn a_window_that_stopped_matching_is_handed_back_to_tmux() {
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert_eq!(
            plan(&[row("edit", "zsh", false, "edit")], &t),
            vec![Action::Release("@1".to_string())]
        );
    }

    #[test]
    fn a_window_nobody_here_ever_touched_is_never_released() {
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert!(plan(&[row("shell", "zsh", true, "")], &t).is_empty());
    }

    #[test]
    fn a_window_renamed_by_hand_after_this_named_it_is_left_with_its_name() {
        // rename-window turns automatic-rename off, the same as this loop's
        // own pin, so only the name says somebody renamed it. Read as ours, it
        // was renamed back on the next pass, a few seconds after the rename.
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert_eq!(
            plan(&[row("notes", "nvim", false, "edit")], &t),
            vec![Action::Disown("@1".to_string())]
        );
    }

    #[test]
    fn a_window_renamed_by_hand_is_not_handed_back_when_its_program_ends() {
        // Releasing it would turn automatic-rename on and tmux would call it
        // after the shell, which is the same name lost a different way.
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert_eq!(
            plan(&[row("notes", "zsh", false, "edit")], &t),
            vec![Action::Disown("@1".to_string())]
        );
    }

    #[test]
    fn once_disowned_a_renamed_window_is_somebody_elses_pin() {
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert!(plan(&[row("notes", "nvim", false, "")], &t).is_empty());
        assert!(plan(&[row("notes", "zsh", false, "")], &t).is_empty());
    }

    #[test]
    fn a_window_handed_back_to_tmux_by_hand_is_named_again() {
        // Somebody turned automatic-rename back on, tmux called it after the
        // program, and the stale marker goes before the name is put back.
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert_eq!(
            plan(&[row("nvim", "nvim", true, "edit")], &t),
            vec![
                Action::Disown("@1".to_string()),
                Action::Rename("@1".to_string(), "edit".to_string())
            ]
        );
    }

    #[test]
    fn a_legacy_mark_on_a_name_from_the_table_is_still_ours() {
        // Builds before this kept the name wrote `1`. A window still called
        // what the table gives is this loop's, and gets its name stamped.
        let t = table(vec![
            entry("nvim", Some("edit")),
            entry("claude", Some("ai")),
        ]);
        assert_eq!(
            plan(&[row("edit", "nvim", false, "1")], &t),
            vec![Action::Rename("@1".to_string(), "edit".to_string())]
        );
        assert_eq!(
            plan(&[row("edit", "claude", false, "1")], &t),
            vec![Action::Rename("@1".to_string(), "ai".to_string())]
        );
        assert_eq!(
            plan(&[row("edit", "zsh", false, "1")], &t),
            vec![Action::Release("@1".to_string())]
        );
    }

    #[test]
    fn a_legacy_mark_on_a_name_the_table_never_gives_was_renamed_by_hand() {
        let t = table(vec![entry("nvim", Some("edit"))]);
        assert_eq!(
            plan(&[row("notes", "nvim", false, "1")], &t),
            vec![Action::Disown("@1".to_string())]
        );
    }

    #[test]
    fn disowning_only_unsets_the_marker() {
        let joined: Vec<String> = commands(&Action::Disown("@1".into()))
            .iter()
            .map(|c| c.join(" "))
            .collect();
        assert_eq!(joined, vec![format!("set-option -w -t @1 -u {MARKER}")]);
    }

    #[test]
    fn renaming_pins_the_name_and_leaves_the_marker() {
        let cmds = commands(&Action::Rename("@1".into(), "edit".into()));
        let joined: Vec<String> = cmds.iter().map(|c| c.join(" ")).collect();
        assert_eq!(joined[0], "rename-window -t @1 edit");
        assert!(joined[1].contains("automatic-rename off"), "{joined:?}");
        assert_eq!(joined[2], format!("set-option -w -t @1 {MARKER} edit"));
    }

    #[test]
    fn releasing_turns_renaming_back_on_and_unsets_the_marker() {
        let joined: Vec<String> = commands(&Action::Release("@1".into()))
            .iter()
            .map(|c| c.join(" "))
            .collect();
        assert!(joined[0].contains("automatic-rename on"), "{joined:?}");
        assert!(joined[1].contains("-u"), "{joined:?}");
    }

    #[test]
    fn the_format_and_the_parser_agree_on_their_field_count() {
        assert_eq!(window_format().matches('\t').count(), 4);
    }

    #[test]
    fn parsing_reads_both_spellings_of_an_option_being_on() {
        let rows = parse_windows("@1\tedit\tnvim\ton\t\n@2\tai\tclaude\t1\tai\n");
        assert!(rows[0].automatic && rows[0].mark.is_empty());
        assert!(rows[1].automatic && rows[1].mark == "ai");
    }

    #[test]
    fn a_window_name_containing_a_tab_cannot_break_the_parse() {
        // The command is the third field and the marker the fifth, so a name
        // with a tab in it would shift everything. splitn caps the damage at
        // the last field rather than dropping the row.
        let rows = parse_windows("@1\ta\tb\ton\t\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].command, "b");
    }

    #[test]
    fn a_short_line_is_skipped_rather_than_panicking() {
        assert!(parse_windows("@1\tedit\n").is_empty());
    }
}
