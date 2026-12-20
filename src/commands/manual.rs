// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo [--staged | RANGE] [PATH]`: a review started by hand, completely
//! separate from `approbo hook` unless `--session ID` is passed explicitly.

use super::sources::{self, Input};
use crate::diff::FileDiff;
use crate::ui::{self, Choice};
use crate::watch::{self, Watch};
use crate::{config, diff, git, hook_session, review};
use std::path::{Path, PathBuf};

/// How a review by hand was asked for, besides its range and path.
#[derive(Default)]
pub struct Opts {
    pub staged: bool,
    pub flag: Option<Choice>,
    pub sess: SessionArg,
    /// A file of notes about the change (`--agent-context`), `-` for stdin.
    pub agent_context: Option<String>,
    /// What to review, when it's not the working tree, the index or a range.
    pub input: Input,
    /// The commit range to review (`approbo A..B`), with the default input.
    pub range: Option<String>,
    /// Repository path when supplied by a subcommand (`show`, `pr`, ...).
    pub path: Option<PathBuf>,
    /// Only files under these paths (`-- PATH...`).
    pub pathspec: Vec<String>,
    /// The base branch of a pull request (`--base`).
    pub base: Option<String>,
    /// Follow the diff while the review is open (`--watch`).
    pub watch: bool,
    /// Post the review to the pull request (`approbo pr N --post`).
    pub post: bool,
}

/// Which session a review by hand sends its feedback to.
#[derive(Default)]
pub enum SessionArg {
    /// Review this Claude Code session's captured changes and send feedback to it.
    Id(String),
    /// Pure manual review: never auto-attach to a hook session.
    #[default]
    Off,
}

/// `approbo [--staged | RANGE] [PATH]`, or a subcommand's review. The command line
/// has already sorted the range from the path (see `parse_target` in `main.rs`).
pub fn run(opts: Opts) -> Result<(), String> {
    let Opts {
        staged,
        flag,
        sess,
        agent_context,
        input,
        range,
        path,
        pathspec,
        base,
        watch,
        post,
    } = opts;
    let extra_notes = match agent_context.as_deref() {
        None => crate::notes::NoteFile::default(),
        Some(p) => {
            let text = if p == "-" {
                let mut t = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut t)
                    .map_err(|e| format!("--agent-context: {e}"))?;
                t
            } else {
                std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?
            };
            crate::notes::parse(&text).map_err(|e| format!("{p}: {e}"))?
        }
    };
    let mut github = None;
    let (repo, source, files, picked) = if input != Input::Default {
        let path = path.as_deref().unwrap_or(Path::new("."));
        let r = sources::resolve(&input, path, base.as_deref())?
            .expect("non-default input always resolves");
        github = r.github;
        let files = match r.files {
            Some(f) => f,
            None => diff::load(&r.repo, &r.source, None)?,
        };
        (r.repo, r.source, files, None)
    } else if let SessionArg::Id(id) = sess {
        if range.is_some() || staged {
            return Err("--session only works for a session's captured changes".into());
        }
        let Some((full_id, state)) = hook_session::find(&id) else {
            return Err(format!("no session matching {id} was found"));
        };
        let Some((review_root, files)) = hook_session::load_diffs(&full_id, false, None) else {
            return Err(format!(
                "session {id} has no unreviewed changes left on disk"
            ));
        };
        if files.is_empty() {
            return Err(format!(
                "session {id} has no unreviewed changes left on disk"
            ));
        }
        eprintln!(
            "approbo: reviewing the changes of session {}",
            state.label()
        );
        let source = git::Source::Session {
            id: full_id.clone(),
        };
        (review_root, source, files, Some((full_id, state)))
    } else {
        let path = path.as_deref().unwrap_or(Path::new("."));
        let repo = git::toplevel(path)
            .ok_or_else(|| format!("{} is not inside a git repository", path.display()))?;
        let source = match range.as_deref() {
            Some(r) => git::parse_range(&repo, r)?,
            None if staged => git::Source::Staged,
            None => git::Source::Worktree,
        };
        let files = diff::load(&repo, &source, None)?;
        (repo, source, files, None)
    };
    crate::perf::mark("diff_loaded");
    let follow = if watch {
        Watch::new(&repo, &source, None, repo_paths(&pathspec, &repo))
    } else {
        Watch::lazy(&repo, None, repo_paths(&pathspec, &repo))
    };
    let files: Vec<FileDiff> = files
        .into_iter()
        .filter(|f| follow.wants(&f.path, f.old_path.as_deref()))
        .collect();
    if watch && !watch::watchable(&source) {
        return Err(format!(
            "--watch follows the working tree or staged changes; {} doesn't change",
            source.describe()
        ));
    }
    if files.is_empty() && watch {
        eprintln!("approbo: nothing to review yet; watching for changes");
    } else if files.is_empty() {
        match &source {
            git::Source::Worktree => eprintln!("approbo: no unreviewed changes"),
            git::Source::Range { label, .. } => {
                eprintln!("approbo: no changes in {label} to review");
            }
            s => eprintln!("approbo: no {} to review", s.describe()),
        }
        return Ok(());
    }
    let cfg = ui::ui_config();
    let choice = ui::choice(flag, &cfg);
    let mut review = review::Review::new(files, cfg.split, source);
    review.auto_split = cfg.auto_split;
    review.cfg = config::load_for(&repo);
    if !review.cfg.untrusted_repo_checks.is_empty() {
        eprintln!(
            "approbo: {} defines checks that aren't trusted yet; run `approbo trust` to allow them",
            config::REPO_CONFIG_FILE
        );
    }
    review.extra_notes = extra_notes;
    if post {
        review.github = Some(github.ok_or(
            "can't tell which GitHub repository the pull request is in; use OWNER/REPO#N",
        )?);
    }
    if watch::watchable(&review.source) || matches!(review.source, git::Source::Session { .. }) {
        review.watch = Some(follow);
        review.auto_reload = watch;
    }
    let mode = match &picked {
        Some((_, state)) => {
            review.session = Some(state.label());
            review.agent_message = state.last_reply();
            review.turn = state.turn(&repo);
            review.prior = state.prior();
            ui::Mode::Session
        }
        None => ui::Mode::Manual,
    };
    review.prepare_fast(&repo);
    crate::perf::mark("review_ready");
    let review_target = review.github.clone();
    let outcome = ui::run(repo.clone(), review, mode, choice, &cfg)?;
    if let Some(Some(gh)) = outcome.as_ref().map(|o| o.github.as_ref()) {
        let t = review_target.as_ref().expect("set with --post");
        match crate::github::post(t, gh) {
            Ok(url) => eprintln!("approbo: review posted to {}#{} {url}", t.slug, t.number),
            Err(e) => {
                eprintln!("approbo: {e}");
                // Keep the review, so the work isn't lost and can be posted again.
                let dir = git::git_dir(&repo).unwrap_or_else(|| repo.clone());
                match crate::github::save_unposted(&dir, t, gh) {
                    Ok((file, cmd)) => eprintln!(
                        "approbo: the review is saved in {}; to post it again:\n  {cmd}",
                        file.display()
                    ),
                    Err(e) => eprintln!("approbo: could not save the review: {e}"),
                }
            }
        }
    }
    let Some(outcome) = outcome else {
        return Ok(());
    };
    let Some(m) = finish_session_outcome(picked.as_ref().map(|(id, _)| id.as_str()), outcome)
    else {
        return Ok(());
    };
    if let Some(p) = git::git_dir(&repo) {
        let saved = p.join("approbo-feedback.md");
        if let Err(e) = std::fs::write(&saved, &m) {
            eprintln!("approbo: could not save {}: {e}", saved.display());
        }
    }
    match &picked {
        Some((id, state)) => {
            let said = deliver_session_feedback(id, state, &m, &cfg.terminal);
            eprintln!("approbo: {said}");
        }
        None => print!("{m}"),
    }
    Ok(())
}

/// Reload `id`'s current state before delivering feedback so changes recorded
/// while the review was open (such as `Event::End`) aren't missed.
fn deliver_session_feedback(
    id: &str,
    fallback: &hook_session::SessionState,
    feedback: &str,
    terminal: &[String],
) -> String {
    let current = hook_session::load(id).unwrap_or_else(|| fallback.clone());
    hook_session::deliver(&current, feedback, terminal)
}

/// Persist the session's `asked` follow-ups from a submitted review `outcome`
/// (clearing stale entries when approved without feedback) and return the
/// feedback message to deliver, if any.
fn finish_session_outcome(session_id: Option<&str>, outcome: ui::Outcome) -> Option<String> {
    let ui::Outcome { message, asked, .. } = outcome;
    if let Some(id) = session_id {
        hook_session::set_asked(id, if message.is_some() { asked } else { Vec::new() });
    }
    message
}

/// `pathspec` (paths relative to the current directory) as repo paths.
fn repo_paths(pathspec: &[String], repo: &Path) -> Vec<String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| repo.to_path_buf());
    let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    pathspec
        .iter()
        .map(|p| {
            crate::session::repo_path(&repo, &cwd.join(p))
                .unwrap_or_else(|| p.trim_start_matches("./").to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_session_review_clears_stale_asked_follow_ups() {
        let dir = crate::testutil::repo("manual_clear_asked");
        let id = format!(
            "manual-clear-asked-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        hook_session::prompt_submit(&id, "claude", &dir, None, "hi");
        let stale = vec![crate::followup::Asked {
            id: 0,
            resolution: None,
            seen: None,
            changed: None,
            origin: None,
            path: "a.rs".into(),
            kind: crate::followup::AskKind::Comment,
            note: "why?".into(),
            line: Some(1),
        }];
        // Saved items also record what their file held, to tell later whether
        // the agent changed it; compare the rest.
        let saved = || -> Vec<crate::followup::Asked> {
            let mut v = hook_session::load(&id).unwrap().asked;
            for a in &mut v {
                assert!(a.seen.take().is_some(), "{a:?}");
            }
            v
        };
        hook_session::set_asked(&id, stale.clone());
        assert_eq!(saved(), stale);

        // Submitting an approval with no feedback clears prior asked items.
        let msg = finish_session_outcome(
            Some(&id),
            ui::Outcome {
                message: None,
                asked: Vec::new(),
                github: None,
            },
        );
        assert_eq!(msg, None);
        assert!(hook_session::load(&id).unwrap().asked.is_empty());

        // Submitting feedback persists the new asked items.
        let msg = finish_session_outcome(
            Some(&id),
            ui::Outcome {
                message: Some("please fix".into()),
                asked: stale.clone(),
                github: None,
            },
        );
        assert_eq!(msg.as_deref(), Some("please fix"));
        assert_eq!(saved(), stale);

        hook_session::remove(&id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deliver_session_feedback_reloads_current_state_before_delivering() {
        let dir = crate::testutil::repo("manual_reload_deliver");
        let id = format!(
            "manual-reload-deliver-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        hook_session::prompt_submit(&id, "claude", &dir, None, "hi");
        let pre_review = hook_session::load(&id).unwrap();
        assert!(!pre_review.ended);

        // Session ends while the manual review is open.
        hook_session::session_end(&id);
        assert!(hook_session::load(&id).unwrap().ended);

        let said = deliver_session_feedback(&id, &pre_review, "please fix", &["true".into()]);
        assert!(
            said.starts_with("resumed session "),
            "expected resume using reloaded ended=true state, got: {said}"
        );

        hook_session::remove(&id);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
