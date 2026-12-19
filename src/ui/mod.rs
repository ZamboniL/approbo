// SPDX-License-Identifier: GPL-3.0-or-later
//! What both interfaces share: the review mode and outcome, the background
//! highlighter, choosing between the window and the terminal, and launching the
//! terminal interface somewhere it can own a terminal (tmux, or a terminal emulator)
//! when approbo runs as a hook.

#[cfg(not(any(feature = "gui", feature = "tui")))]
compile_error!("enable at least one of the `gui` and `tui` features");

mod config;
#[cfg(feature = "gui")]
mod gui;
mod highlighter;
pub(crate) mod keys;
mod launch;
mod script;
#[cfg(feature = "tui")]
mod tui;

pub use config::{Choice, TmuxPlace, UiConfig, choice, inbox_enabled, ui_config};
#[cfg(feature = "tui")]
pub use highlighter::spawn_highlighter;
#[cfg(feature = "gui")]
pub use highlighter::spawn_highlighter_with_theme;
pub use highlighter::{HlReceiver, REG, hl_jobs};
pub use launch::tui_child;

use crate::draft::Drafts;
use crate::review::Review;
use highlighter::HlJob;
use launch::elsewhere;
use std::path::{Path, PathBuf};

/// What a reload produced: the files to highlight and, when the review emptied
/// out, a message for the reviewer.
pub(crate) type Reloaded = (Vec<HlJob>, Option<String>);

/// Reload the review from git: when its diff changed and it follows it (`--watch`),
/// or right away when `now` (asked for with Ctrl+R). Returns the files to
/// highlight and, only when the review emptied out, what to tell the reviewer;
/// `None` when there was nothing to do.
pub(crate) fn reload(
    repo: &Path,
    r: &mut Review,
    drafts: &mut Drafts,
    now: bool,
) -> Result<Option<Reloaded>, String> {
    let Some(w) = r.watch.as_mut() else {
        return if now {
            Err(format!(
                "a review of {} can't be reloaded",
                r.source.describe()
            ))
        } else {
            Ok(None)
        };
    };
    if now {
        w.seen(&r.source);
    } else if !r.auto_reload || !w.changed(&r.source) {
        return Ok(None);
    }
    let raw_files = match &r.source {
        crate::git::Source::Session { id } => crate::hook_session::load_diffs(id, false, None)
            .map(|(_, f)| f)
            .unwrap_or_default(),
        _ => match crate::diff::load(repo, &r.source, None) {
            Ok(files) => files,
            Err(e) => {
                return if w.failed() || now {
                    Err(e.into())
                } else {
                    Ok(None)
                };
            }
        },
    };
    w.loaded();
    let files: Vec<_> = raw_files
        .into_iter()
        .filter(|f| w.wants(&f.path, f.old_path.as_deref()))
        .collect();
    drafts.save(r);
    let old: std::collections::HashSet<String> = r.files.iter().map(|f| f.path.clone()).collect();
    let mut new = r.reloaded_fast(repo, files);
    drafts.reloaded(&mut new, &old);
    *r = new;
    // A routine reload is visible in the diff itself; only say so when nothing is left.
    let msg = r
        .files
        .is_empty()
        .then(|| "no changes left to review".to_owned());
    Ok(Some((hl_jobs(&r.files), msg)))
}

/// How the review was started, which decides where its feedback goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Launched by the Claude Code Stop hook: feedback goes back to the agent.
    Hook,
    /// Launched by hand: feedback is printed / copied.
    Manual,
    /// Launched by hand on changes a session made: feedback goes back to that
    /// session, resuming it or waiting for its next prompt.
    Session,
}

/// What a submitted review produced.
pub struct Outcome {
    pub message: Option<String>,
    /// What the review asked for, for the session's next review.
    pub asked: Vec<crate::followup::Asked>,
    /// The review to post to a pull request.
    pub github: Option<serde_json::Value>,
}

impl From<crate::review::Submitted> for Outcome {
    fn from(s: crate::review::Submitted) -> Outcome {
        Outcome {
            message: s.message,
            asked: s.asked,
            github: s.github,
        }
    }
}

/// Whether a native window can open here.
fn has_display() -> bool {
    if !cfg!(feature = "gui") {
        return false;
    }
    if cfg!(any(target_os = "macos", windows)) {
        return true;
    }
    let has = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    has("DISPLAY") || has("WAYLAND_DISPLAY")
}

/// Whether `approbo hook` can safely spawn a detached GUI `approbo inbox` window.
pub fn can_spawn_gui_inbox(c: Choice) -> bool {
    script::dir().is_none() && !want_tui(c) && has_display()
}

fn want_tui(c: Choice) -> bool {
    match c {
        Choice::Tui => true,
        Choice::Gui => false,
        Choice::Auto => !has_display() && cfg!(feature = "tui"),
    }
}

/// Use the `[keys]` of config.toml, saying on stderr what it skips.
fn load_keys() {
    for w in keys::load_keymap() {
        eprintln!("approbo: {w}");
    }
}

/// Run the review in the chosen interface.
pub fn run(
    repo: PathBuf,
    review: Review,
    mode: Mode,
    choice: Choice,
    cfg: &UiConfig,
) -> Result<Option<Outcome>, String> {
    load_keys();
    if let Some(dir) = script::dir() {
        return script::run(repo, review, mode, dir);
    }
    if !want_tui(choice) {
        return run_gui(repo, review, mode);
    }
    match mode {
        Mode::Manual | Mode::Session => run_tui(repo, review, mode),
        // The agent's own interface owns our terminal, so the review needs another one.
        Mode::Hook if !cfg!(feature = "tui") => run_tui(repo, review, mode),
        Mode::Hook => match elsewhere(&repo, &review, cfg) {
            Some(r) => r,
            None if has_display() => run_gui(repo, review, mode),
            None => Err(
                "the terminal interface needs tmux, or a `terminal` command in the \
                         [ui] section of config.toml, when run from a hook"
                    .into(),
            ),
        },
    }
}

/// Run the multi-session inbox in the chosen interface.
pub fn run_inbox(inbox: crate::inbox::Inbox, choice: Choice, cfg: &UiConfig) -> Result<(), String> {
    load_keys();
    if let Some(dir) = script::dir() {
        return script::run_inbox(inbox, cfg, dir);
    }
    if !want_tui(choice) {
        return run_gui_inbox(inbox, cfg);
    }
    run_tui_inbox(inbox, cfg)
}

#[cfg(feature = "gui")]
fn run_gui(repo: PathBuf, review: Review, mode: Mode) -> Result<Option<Outcome>, String> {
    gui::run(repo, review, mode)
}

#[cfg(not(feature = "gui"))]
fn run_gui(_: PathBuf, _: Review, _: Mode) -> Result<Option<Outcome>, String> {
    Err("approbo was built without the `gui` feature".into())
}

#[cfg(feature = "gui")]
fn run_gui_inbox(inbox: crate::inbox::Inbox, cfg: &UiConfig) -> Result<(), String> {
    gui::run_inbox(inbox, cfg)
}

#[cfg(not(feature = "gui"))]
fn run_gui_inbox(_: crate::inbox::Inbox, _: &UiConfig) -> Result<(), String> {
    Err("approbo was built without the `gui` feature".into())
}

#[cfg(feature = "tui")]
fn run_tui(repo: PathBuf, review: Review, mode: Mode) -> Result<Option<Outcome>, String> {
    tui::run(repo, review, mode)
}

#[cfg(not(feature = "tui"))]
fn run_tui(_: PathBuf, _: Review, _: Mode) -> Result<Option<Outcome>, String> {
    Err("approbo was built without the `tui` feature".into())
}

#[cfg(feature = "tui")]
fn run_tui_inbox(inbox: crate::inbox::Inbox, cfg: &UiConfig) -> Result<(), String> {
    tui::run_inbox(inbox, cfg)
}

#[cfg(not(feature = "tui"))]
fn run_tui_inbox(_: crate::inbox::Inbox, _: &UiConfig) -> Result<(), String> {
    Err("approbo was built without the `tui` feature".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::Decision;
    use crate::git::Source;
    use crate::testutil::{self, git};

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";

    /// A repo with `files` committed as OLD and changed in the worktree to `new`,
    /// and a watched review of it with its draft.
    fn watched(files: &[(&str, &str)]) -> (testutil::TestDir, Review, Drafts) {
        let dir = testutil::repo("reload-draft");
        for (p, _) in files {
            std::fs::write(dir.join(p), OLD).unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c"]);
        for (p, new) in files {
            std::fs::write(dir.join(p), new).unwrap();
        }
        let mut r = open(&dir);
        let (d, _) = Drafts::open(&dir, &mut r);
        (dir, r, d)
    }

    fn open(dir: &Path) -> Review {
        let files = crate::diff::load(dir, &Source::Worktree, None).unwrap();
        let mut r = Review::new(files, false, Source::Worktree);
        r.watch = Some(crate::watch::Watch::new(
            dir,
            &Source::Worktree,
            None,
            Vec::new(),
        ));
        r
    }

    fn decisions(r: &Review, i: usize) -> Vec<Decision> {
        r.files[i].hunks.iter().map(|h| h.decision).collect()
    }

    #[test]
    fn a_reloaded_review_is_saved_to_its_draft() {
        let two = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";
        let (dir, mut r, mut d) = watched(&[
            ("f.txt", "a\nb\nC\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n"),
            ("g.txt", two),
        ]);
        r.general = "general".into();
        r.files[1].hunks[0].decision = Decision::Reject;
        r.files[1].hunks[0].note = "no".into();
        d.save(&r);
        // g.txt's other hunk changes; the reload carries hunk 0's rejection.
        std::fs::write(dir.join("g.txt"), two.replace('L', "Z")).unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        assert_eq!(decisions(&r, 1), [Decision::Reject, Decision::Pending]);
        d.save(&r);
        // Closed without submitting and opened again: the draft holds it.
        let mut again = open(&dir);
        Drafts::open(&dir, &mut again);
        assert_eq!(decisions(&again, 1), [Decision::Reject, Decision::Pending]);
        assert_eq!(again.general, "general");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reload_back_to_an_older_diff_keeps_the_newer_decisions() {
        let v1 = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";
        let (dir, mut r, mut d) = watched(&[("a.txt", v1)]);
        r.files[0].hunks[0].decision = Decision::Approve;
        r.files[0].hunks[1].decision = Decision::Approve;
        r.general = "first message".into();
        d.save(&r);
        std::fs::write(dir.join("a.txt"), v1.replace('L', "Z")).unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        assert_eq!(decisions(&r, 0), [Decision::Approve, Decision::Pending]);
        r.files[0].hunks[0].decision = Decision::Reject;
        r.files[0].hunks[0].note = "changed my mind".into();
        d.save(&r);
        // The agent puts the second hunk back as it was.
        std::fs::write(dir.join("a.txt"), v1).unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        assert_eq!(r.files[0].hunks[0].decision, Decision::Reject);
        assert_eq!(r.files[0].hunks[0].note, "changed my mind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reload_back_to_an_older_diff_keeps_the_newer_general_message() {
        let v1 = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";
        let (dir, mut r, mut d) = watched(&[("a.txt", v1)]);
        r.files[0].hunks[0].decision = Decision::Approve;
        r.files[0].hunks[1].decision = Decision::Approve;
        r.general = "first message".into();
        d.save(&r);
        std::fs::write(dir.join("a.txt"), v1.replace('L', "Z")).unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        assert_eq!(decisions(&r, 0), [Decision::Approve, Decision::Pending]);
        r.general = "second message".into();
        d.save(&r);
        // The agent puts the second hunk back as it was.
        std::fs::write(dir.join("a.txt"), v1).unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        assert_eq!(r.general, "second message");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn submitting_after_a_reload_forgets_the_whole_draft() {
        let (dir, mut r, mut d) = watched(&[
            ("a.txt", "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n"),
            ("b.txt", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n"),
        ]);
        r.files[0].hunks[0].decision = Decision::Approve;
        r.files[1].hunks[0].decision = Decision::Reject;
        r.files[1].hunks[0].note = "no".into();
        d.save(&r);
        std::fs::write(dir.join("a.txt"), "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nM\n").unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        for f in &mut r.files {
            for h in &mut f.hunks {
                h.decision = Decision::Approve;
            }
        }
        d.save(&r);
        d.discard();
        assert_eq!(crate::draft::peek(&dir), []);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reload_back_to_a_file_set_restores_its_general_message_from_an_earlier_session() {
        let b = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";
        let (dir, mut r, mut d) = watched(&[
            ("a.txt", "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n"),
            ("b.txt", b),
        ]);
        r.general = "written in session 1".into();
        d.save(&r);
        // Quit unsubmitted; b.txt is reverted and the next session sees only a.txt.
        std::fs::write(dir.join("b.txt"), OLD).unwrap();
        let mut r = open(&dir);
        let (mut d, _) = Drafts::open(&dir, &mut r);
        assert_eq!(r.general, "");
        // b.txt comes back as it was: the file set of session 1 again.
        std::fs::write(dir.join("b.txt"), b).unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        assert_eq!(r.general, "written in session 1");
        d.save(&r);
        let mut again = open(&dir);
        Drafts::open(&dir, &mut again);
        assert_eq!(again.general, "written in session 1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_general_message_carried_by_a_reload_is_listed_once() {
        let (dir, mut r, mut d) = watched(&[("a.txt", "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n")]);
        r.general = "general".into();
        d.save(&r);
        std::fs::write(dir.join("a.txt"), "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nM\n").unwrap();
        reload(&dir, &mut r, &mut d, true).unwrap();
        d.save(&r);
        let general = crate::draft::peek(&dir)
            .into_iter()
            .filter(|p| p.decision == "general")
            .count();
        assert_eq!(general, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn want_tui_respects_explicit_choice_regardless_of_enabled_features() {
        assert!(want_tui(Choice::Tui));
        assert!(!want_tui(Choice::Gui));
    }

    #[cfg(not(feature = "gui"))]
    #[test]
    fn explicit_gui_choice_reports_missing_gui_feature() {
        let dir = tempfile::tempdir().unwrap();
        let review = Review::new(Vec::new(), false, Source::Worktree);
        let err = run(
            dir.path().to_path_buf(),
            review,
            Mode::Manual,
            Choice::Gui,
            &UiConfig::default(),
        )
        .err()
        .expect("explicit Gui without gui feature should error");
        assert!(err.contains("gui"), "unexpected error: {err}");

        let inbox = crate::inbox::Inbox::open(false);
        let err = run_inbox(inbox, Choice::Gui, &UiConfig::default())
            .expect_err("explicit Gui inbox without gui feature should error");
        assert!(err.contains("gui"), "unexpected error: {err}");
    }

    #[cfg(not(feature = "tui"))]
    #[test]
    fn explicit_tui_choice_reports_missing_tui_feature() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [Mode::Manual, Mode::Session, Mode::Hook] {
            let review = Review::new(Vec::new(), false, Source::Worktree);
            let err = run(
                dir.path().to_path_buf(),
                review,
                mode,
                Choice::Tui,
                &UiConfig::default(),
            )
            .err()
            .expect("explicit Tui without tui feature should error");
            assert!(err.contains("tui"), "unexpected error: {err}");
        }

        let inbox = crate::inbox::Inbox::open(false);
        let err = run_inbox(inbox, Choice::Tui, &UiConfig::default())
            .expect_err("explicit Tui inbox without tui feature should error");
        assert!(err.contains("tui"), "unexpected error: {err}");
    }
}
