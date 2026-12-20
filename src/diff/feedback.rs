// SPDX-License-Identifier: GPL-3.0-or-later
//! The message handed back to the agent.

use super::{
    Counts, DLine, Decision, FileDiff, Hunk, Kind, counts, format_suggested_diff,
    has_line_comments, has_line_rejections, has_suggestions,
};
use crate::followup::{self, Asked, Origin};
use crate::git;
use std::fmt::Write as _;

/// A code fence `body` can't close: backticks, one longer than the longest run of
/// backticks in it (at least three). A fence only closes on a line of the same
/// character at least as long, so no line of `body` can end the block early.
fn fence(body: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in body.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

fn hunk_diff(h: &Hunk) -> String {
    lines_diff(&h.lines)
}

fn lines_diff(lines: &[DLine]) -> String {
    let mut s = String::new();
    for l in lines {
        let p = match l.kind {
            Kind::Ctx => ' ',
            Kind::Del => '-',
            Kind::Add => '+',
        };
        let _ = writeln!(s, "{p}{}", l.text);
    }
    s
}

/// What else goes in the message besides the decisions.
#[derive(Default)]
pub struct Extra<'a> {
    /// Rules the reviewer wants in the project's rules file.
    pub rules: &'a [String],
    /// Where they go, relative to the repo.
    pub rules_file: &'a str,
    /// Checks that failed on the agent's version: command and the end of its output.
    pub failed_checks: Vec<(String, String)>,
    /// The reviewer wants the work committed. Ignored for a read-only source.
    pub commit: bool,
    /// The review's items, numbered when it's a session's: each id is shown next to
    /// its item.
    pub asked: &'a [Asked],
}

impl Extra<'_> {
    /// " [F3]" after the item that came from `origin`, or nothing.
    fn tag(&self, origin: Origin) -> String {
        followup::id_of(self.asked, origin)
            .map(|id| format!(" [{}]", followup::tag(id)))
            .unwrap_or_default()
    }

    fn has_ids(&self) -> bool {
        self.asked.iter().any(|a| a.id > 0)
    }
}

/// The message handed back to the agent. `None` when there's nothing to act on.
/// For a read-only `source` (staged changes, a commit range) nothing was changed in
/// git, and the message says so.
#[cfg(test)]
pub fn feedback(files: &[FileDiff], general: &str, source: &git::Source) -> Option<String> {
    feedback_with(files, general, source, &Extra::default())
}

/// [`feedback`], with rules and check results.
pub fn feedback_with(
    files: &[FileDiff],
    general: &str,
    source: &git::Source,
    extra: &Extra,
) -> Option<String> {
    let c = counts(files);
    let general = general.trim();
    let file_notes = files.iter().filter(|f| f.file_note().is_some()).count();
    let rules: Vec<&String> = extra
        .rules
        .iter()
        .filter(|r| !r.trim().is_empty())
        .collect();
    let read_only = source.read_only();
    let commit = extra.commit && !read_only;
    let to_address = c.reject + c.comment + c.ask + file_notes > 0
        || !general.is_empty()
        || has_line_comments(files)
        || has_suggestions(files)
        || has_line_rejections(files)
        || !rules.is_empty();
    if !to_address && !commit {
        return None;
    }
    let mut s = intro(&c, source);
    if !general.is_empty() {
        let tag = extra.tag(Origin::General);
        let _ = writeln!(s, "## General feedback{tag}\n\n{general}\n");
    }
    if !rules.is_empty() {
        let _ = writeln!(
            s,
            "## New project rules\n\nAdd these to `{}`, one bullet each, under a \"Review \
             rules\" heading (create the heading at the end of the file if it isn't there, and \
             skip any rule already listed). Follow them from now on, in this task and later \
             ones:\n",
            extra.rules_file
        );
        for r in &rules {
            let _ = writeln!(
                s,
                "- {}",
                r.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
        s.push('\n');
    }
    let sections: &[(&str, Decision)] = if read_only {
        &[
            ("Rejected", Decision::Reject),
            ("Comments", Decision::Comment),
            (QUESTIONS, Decision::Ask),
        ]
    } else {
        &[
            (
                "Rejected (still in your code: undo or redo each as its reason says)",
                Decision::Reject,
            ),
            ("Comments (adjust as asked)", Decision::Comment),
            (QUESTIONS, Decision::Ask),
        ]
    };
    for &(title, want) in sections {
        section(&mut s, files, title, want, read_only, extra);
    }
    let ids = extra.has_ids() && !read_only;
    if c.ask > 0 && !read_only && !ids {
        let _ = writeln!(
            s,
            "To show an answer right under its question in the reviewer's next review, \
             also record it on the question's lines: `{} note PATH:LINE \"your answer\"`.\n",
            crate::notes::command()
        );
    }
    if ids {
        let cmd = crate::notes::command();
        let first = extra.asked.iter().find_map(Asked::tag).unwrap_or_default();
        let _ = writeln!(
            s,
            "## Recording what you did\n\nEach item above has an id in brackets, like \
             [{first}]. Once you've dealt with one, record what you did with its id, and \
             the reviewer sees your reply under the item in the next review:\n\n\
             ```sh\n\
             {cmd} resolve ID --fixed \"what you changed\"\n\
             {cmd} resolve ID --answered \"your answer to the question\"\n\
             {cmd} resolve ID --declined \"why you didn't do it\"\n\
             ```\n\n\
             Add `--at PATH:LINE` when the fix isn't where the item was. \
             `{cmd} feedback` lists the items and what you've recorded so far.\n"
        );
    }
    if !extra.failed_checks.is_empty() {
        s.push_str(
            "## Checks that failed\n\nThe reviewer's checks ran on your version, as the \
             reviewer saw it:\n\n",
        );
        for (cmd, out) in &extra.failed_checks {
            let body = format!("{}\n", out.trim_end());
            let fe = fence(&body);
            let _ = writeln!(s, "`{cmd}` failed:\n{fe}\n{body}{fe}\n");
        }
    }
    if commit && let git::Source::Session { id } = source {
        if to_address {
            s.push_str(
                "## Commit\n\nThe reviewer wants this work committed once everything above is \
                 addressed. Don't commit yet: your next review asks for the commit again, and \
                 you make it then.\n",
            );
        } else {
            let _ = writeln!(
                s,
                "## Commit\n\nThe reviewer approved your changes and wants them committed. \
                 Commit them with this command, with a message that describes the work:\n\n\
                 ```sh\n{} hook --commit --session {id} -m \"MESSAGE\"\n```\n\n\
                 Run it as a command of its own, not chained with `&&` or `;`, so the \
                 permission rule for it applies. It commits every file this session \
                 changed since its last commit, and nothing else: don't change the code \
                 first, and don't commit with git yourself.",
                crate::notes::command()
            );
        }
    } else if commit {
        s.push_str(if to_address {
            "## Commit\n\nThe reviewer wants this work committed. Once you've addressed \
             everything above, commit all of it, with a message that describes the work.\n"
        } else {
            "## Commit\n\nThe reviewer approved your changes and wants them committed. Commit \
             them now, with a message that describes the work. Don't change the code.\n"
        });
    }
    Some(s)
}

const QUESTIONS: &str = "Questions (answer them in your reply; don't change the code for these unless the answer shows it's wrong)";

/// The title, what the reviewer's decisions did, and the counts.
fn intro(c: &Counts, source: &git::Source) -> String {
    let mut s = String::new();
    if source.read_only() {
        let _ = writeln!(s, "# Code review of {}\n", source.describe());
        s.push_str(
            "The reviewer went through this diff hunk by hunk. Nothing was changed in git: \
             this is feedback only. Address the rejected hunks and the comments below.\n\n",
        );
        let _ = writeln!(
            s,
            "Summary: {} approved, {} rejected, {} commented, {}{} not reviewed.\n",
            c.approve,
            c.reject,
            c.comment,
            asked(c),
            c.pending
        );
    } else {
        s.push_str("# Code review of your changes\n\n");
        s.push_str(
            "The reviewer went through your diff hunk by hunk. The review changed nothing in \
             your files or in git: every change it asks for is yours to make. Keep the approved \
             hunks as they are. Undo or redo each rejected hunk as its reason says, and if you \
             already committed it, commit the fix too. Address everything below.\n\n",
        );
        let _ = writeln!(
            s,
            "Summary: {} approved, {} rejected, {} commented, {}{} not reviewed yet.\n",
            c.approve,
            c.reject,
            c.comment,
            asked(c),
            c.pending
        );
    }
    s
}

/// "2 asked about, " when there are questions; nothing otherwise.
fn asked(c: &Counts) -> String {
    if c.ask > 0 {
        format!("{} asked about, ", c.ask)
    } else {
        String::new()
    }
}

/// The hunks of `f` that go in the `want` section, with their indices. Each hunk
/// goes in one section only. Any rejected line puts it with the rejections, which
/// carry its comment or question along; otherwise line comments or suggested edits
/// on a hunk that's approved or undecided go with the comments.
fn section_hunks(f: &FileDiff, want: Decision) -> Vec<(usize, &Hunk)> {
    f.hunks
        .iter()
        .enumerate()
        .filter(|(_, h)| {
            if h.any_line_rejected() {
                return want == Decision::Reject;
            }
            match want {
                Decision::Comment => {
                    h.decision == Decision::Comment
                        || (matches!(h.decision, Decision::Approve | Decision::Pending)
                            && (h.written_comments().next().is_some() || h.has_suggestions()))
                }
                _ => h.decision == want,
            }
        })
        .collect()
}

/// The whole-file note of `f` if it goes in the `want` section: with the rejection
/// if the file was rejected as a whole, otherwise under comments.
fn section_note(f: &FileDiff, want: Decision) -> Option<&str> {
    let in_reject =
        f.file_mode == Some(Decision::Reject) && f.hunks.iter().any(Hunk::any_line_rejected);
    match want {
        Decision::Reject if in_reject => f.file_note(),
        Decision::Comment if !in_reject => f.file_note(),
        _ => None,
    }
}

/// One section ("Rejected", "Comments", ...): every file with something in it.
fn section(
    s: &mut String,
    files: &[FileDiff],
    title: &str,
    want: Decision,
    read_only: bool,
    extra: &Extra,
) {
    let mut first = true;
    for (fi, f) in files.iter().enumerate() {
        let hunks = section_hunks(f, want);
        let note = section_note(f, want);
        if hunks.is_empty() && note.is_none() {
            continue;
        }
        if first {
            let _ = writeln!(s, "## {title}\n");
            first = false;
        }
        file_entry(s, (fi, f), &hunks, note, want, read_only, extra);
    }
}

/// " (whole file)", " (2 of 3 hunks)", ...: how much of a file a section covers.
fn scope_label(shown: usize, total: usize) -> String {
    if shown == 0 {
        String::new()
    } else if shown < total {
        format!(" ({shown} of {total} hunks)")
    } else if total > 1 {
        format!(" (whole file, all {total} hunks)")
    } else {
        " (whole file)".to_owned()
    }
}

/// One file in a section: its heading, its whole-file note, then its hunks.
fn file_entry(
    s: &mut String,
    (fi, f): (usize, &FileDiff),
    hunks: &[(usize, &Hunk)],
    note: Option<&str>,
    want: Decision,
    read_only: bool,
    extra: &Extra,
) {
    let total = f.hunks.len();
    let whole = !hunks.is_empty() && hunks.len() == total;
    let scope = scope_label(hunks.len(), total);
    match &f.old_path {
        Some(from) => {
            let _ = writeln!(s, "### `{}` (renamed from `{from}`){scope}\n", f.path);
        }
        None => {
            let _ = writeln!(s, "### `{}`{scope}\n", f.path);
        }
    }
    // Approving any of the file's lines approves the move (see `apply::versions`),
    // so the move is only rejected when nothing in the file is approved.
    if want == Decision::Reject
        && !read_only
        && whole
        && !f.hunks.iter().any(Hunk::any_line_approved)
        && let Some(from) = &f.old_path
    {
        let _ = writeln!(
            s,
            "The move is rejected too: put the file back at `{from}`, unless the reason \
             says otherwise.\n"
        );
    }
    if let Some(n) = note {
        let label = if want == Decision::Reject {
            "Why the file was rejected"
        } else {
            "About the whole file"
        };
        let tag = extra.tag(Origin::File(fi));
        let _ = writeln!(s, "**{label}{tag}:** {n}\n");
    }
    for &(i, h) in hunks {
        hunk_entry(s, (fi, f), i, h, note.is_some(), want, extra);
    }
}

/// One hunk in a section: its header, its diff, its note, line comments, and
/// suggested edits. `file_note` says the file's own note already explains it.
fn hunk_entry(
    s: &mut String,
    (fi, f): (usize, &FileDiff),
    i: usize,
    h: &Hunk,
    file_note: bool,
    want: Decision,
    extra: &Extra,
) {
    let total = f.hunks.len();
    let tag = extra.tag(Origin::Hunk(fi, i));
    let state = match (want, h.decision) {
        (Decision::Comment, Decision::Approve) => " (approved)",
        (Decision::Comment, Decision::Pending) => " (not reviewed yet)",
        (Decision::Reject, Decision::Pending) if h.has_line_decisions() => " (partially rejected)",
        (Decision::Reject, Decision::Comment) => " (partially rejected, commented)",
        (Decision::Reject, Decision::Ask) => " (partially rejected, with a question)",
        (Decision::Reject, Decision::Reject) if h.has_line_decisions() => " (partially approved)",
        _ => "",
    };
    if total > 1 {
        let _ = writeln!(s, "Hunk {}/{total} {}{state}{tag}\n", i + 1, h.header);
    } else {
        let _ = writeln!(s, "{}{state}{tag}\n", h.header);
    }
    let diff = hunk_diff(h);
    let fe = fence(&diff);
    let _ = writeln!(s, "{fe}diff\n{diff}{fe}\n");
    if want == Decision::Reject && h.has_line_decisions() {
        let rejected_lines: Vec<DLine> = h
            .lines
            .iter()
            .filter(|l| l.kind != Kind::Ctx && l.is_code() && l.decision == Some(Decision::Reject))
            .cloned()
            .collect();
        if !rejected_lines.is_empty() {
            let quote = lines_diff(&rejected_lines);
            let fe = fence(&quote);
            let _ = writeln!(s, "**Rejected lines:**\n{fe}diff\n{quote}{fe}\n");
        }
    }
    let note = h.note.trim();
    // The note is what the reviewer wrote it as: a partly rejected hunk keeps its
    // comment or question.
    let label = match (want, h.decision) {
        (_, Decision::Ask) => "Question",
        (_, Decision::Comment) => "Comment",
        (Decision::Reject, _) => "Why it was rejected",
        (Decision::Ask, _) => "Question",
        _ => "Comment",
    };
    if !note.is_empty() {
        let _ = writeln!(s, "**{label}:** {note}\n");
    } else if want == Decision::Reject
        && !file_note
        && h.written_comments().next().is_none()
        && !h.has_suggestions()
    {
        let _ = writeln!(
            s,
            "**Why it was rejected:** (no reason given; reconsider the approach)\n"
        );
    }
    for (ci, c) in h.written_comments().enumerate() {
        let last = c.last.min(h.lines.len().saturating_sub(1));
        let quote = lines_diff(h.lines.get(c.first..=last).unwrap_or_default());
        let fe = fence(&quote);
        let tag = extra.tag(Origin::Comment(fi, i, ci));
        let _ = writeln!(
            s,
            "**On {}{tag}:** {}\n{fe}diff\n{quote}{fe}\n",
            h.lines_label(c.first, last),
            c.text.trim()
        );
    }
    for (si, sug) in h.suggestions.iter().enumerate() {
        let sug_diff = format_suggested_diff(h, sug);
        if sug_diff.is_empty() {
            continue;
        }
        let fe = fence(&sug_diff);
        let scope = sug
            .range
            .map(|(a, b)| format!(" (on {})", h.lines_label(a, b)))
            .unwrap_or_default();
        let tag = extra.tag(Origin::Suggest(fi, i, si));
        let _ = writeln!(
            s,
            "**Suggested edit{tag}:**{scope}\n{fe}diff\n{sug_diff}{fe}\n"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::{NEW, OLD, file};
    use crate::diff::*;

    #[test]
    fn whole_file_feedback() {
        let mut f = file(OLD, NEW);
        for h in &mut f.hunks {
            h.decision = Decision::Reject;
        }
        f.file_mode = Some(Decision::Reject);
        f.note = "wrong file entirely".into();
        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(m.contains("(whole file, all 2 hunks)"), "{m}");
        assert_eq!(m.matches("wrong file entirely").count(), 1);
        assert!(m.contains("Hunk 1/2") && m.contains("Hunk 2/2"));
        assert!(!m.contains("no reason given"));

        // A file comment with everything approved still produces feedback.
        let mut g = file(OLD, NEW);
        for h in &mut g.hunks {
            h.decision = Decision::Approve;
        }
        g.file_mode = Some(Decision::Comment);
        g.note = "split this module later".into();
        let m = feedback(std::slice::from_ref(&g), "", &git::Source::Worktree).unwrap();
        assert!(
            m.contains("About the whole file:** split this module later"),
            "{m}"
        );
    }

    #[test]
    fn feedback_only_when_needed() {
        let mut f = file(OLD, NEW);
        f.hunks[0].decision = Decision::Approve;
        assert!(feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).is_none());
        f.hunks[1].decision = Decision::Reject;
        f.hunks[1].note = "keep lowercase".into();
        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(m.contains("keep lowercase") && m.contains("-l") && m.contains("+L"));
    }

    #[test]
    fn line_comments_in_feedback() {
        let mut f = file(OLD, NEW);
        // A note on an approved hunk's line goes with the comments.
        f.hunks[0].decision = Decision::Approve;
        let li = f.hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == Kind::Add)
            .unwrap();
        f.hunks[0].comments.push(LineComment {
            first: li,
            last: li,
            text: "nice".into(),
        });
        // A rejected hunk with only a line comment doesn't claim "no reason".
        f.hunks[1].decision = Decision::Reject;
        f.hunks[1].comments.push(LineComment {
            first: 0,
            last: 2,
            text: "not here".into(),
        });
        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(m.contains("Hunk 1/2 @@ -1,5 +1,5 @@ (approved)"), "{m}");
        assert!(m.contains("**On line 2:** nice\n```diff\n+B\n```"), "{m}");
        assert!(m.contains("**On lines 9-11:** not here"), "{m}");
        assert!(!m.contains("no reason given"), "{m}");
        // Empty comments don't count.
        let mut g = file(OLD, NEW);
        g.hunks[0].decision = Decision::Approve;
        g.hunks[0].comments.push(LineComment {
            first: 0,
            last: 0,
            text: "  ".into(),
        });
        assert!(feedback(std::slice::from_ref(&g), "", &git::Source::Worktree).is_none());
    }

    /// Every kind of feedback at once: a hunk rejected with a reason and one without,
    /// a question, a rename rejected as a whole, a whole-file comment, and line comments
    /// on approved and undecided hunks.
    fn feedback_fixture() -> Vec<FileDiff> {
        let mut a = file(OLD, NEW);
        a.path = "src/a.rs".into();
        a.hunks[0].decision = Decision::Reject;
        a.hunks[0].note = "keep b lowercase".into();
        a.hunks[1].decision = Decision::Ask;
        a.hunks[1].note = "why not l2?".into();

        let mut b = file("one\ntwo\n", "one\n2\n");
        b.path = "new/b.txt".into();
        b.old_path = Some("old/b.txt".into());
        b.status = Status::Renamed;
        b.hunks[0].decision = Decision::Reject;
        b.file_mode = Some(Decision::Reject);
        b.note = "don't move it".into();

        let mut c = file(OLD, NEW);
        c.path = "c.md".into();
        c.hunks[0].decision = Decision::Approve;
        c.hunks[0].comments.push(LineComment {
            first: 1,
            last: 2,
            text: "why ```this```?".into(),
        });
        c.hunks[1].comments.push(LineComment {
            first: 0,
            last: 0,
            text: "check".into(),
        });
        c.file_mode = Some(Decision::Comment);
        c.note = "add docs".into();

        let mut d = file("x\n", "y\n");
        d.path = "d.txt".into();
        d.hunks[0].decision = Decision::Reject;
        vec![a, b, c, d]
    }

    /// The whole message, word for word, for a review of the working tree and for a
    /// read-only review. To update after an intended change, run this test with
    /// APPROBO_WRITE_SNAPSHOTS=1, which writes the new output over the files in
    /// src/testdata/, and check the diff.
    #[test]
    fn feedback_snapshots() {
        let files = feedback_fixture();
        let w = feedback(&files, " be careful ", &git::Source::Worktree).unwrap();
        if std::env::var_os("APPROBO_WRITE_SNAPSHOTS").is_some() {
            let r = feedback(&files, "", &git::Source::Staged).unwrap();
            std::fs::write("src/testdata/feedback_worktree.md", &w).unwrap();
            std::fs::write("src/testdata/feedback_read_only.md", r).unwrap();
        }
        assert_eq!(w, include_str!("../testdata/feedback_worktree.md"));
        let r = feedback(&files, "", &git::Source::Staged).unwrap();
        assert_eq!(r, include_str!("../testdata/feedback_read_only.md"));
    }

    #[test]
    fn failed_checks_ride_along() {
        let mut f = file(OLD, NEW);
        f.hunks[0].decision = Decision::Reject;
        let extra = Extra {
            failed_checks: vec![("cargo test".into(), "1 failed".into())],
            ..Extra::default()
        };
        let m =
            feedback_with(std::slice::from_ref(&f), "", &git::Source::Worktree, &extra).unwrap();
        assert!(m.contains("## Checks that failed"), "{m}");
        assert!(
            m.contains("`cargo test` failed:\n```\n1 failed\n```"),
            "{m}"
        );
        // Alone, they don't make a message.
        f.hunks[0].decision = Decision::Approve;
        assert!(
            feedback_with(std::slice::from_ref(&f), "", &git::Source::Worktree, &extra).is_none()
        );
    }

    #[test]
    fn commit_request() {
        let mut f = file(OLD, NEW);
        for h in &mut f.hunks {
            h.decision = Decision::Approve;
        }
        let extra = Extra {
            commit: true,
            ..Extra::default()
        };
        let files = std::slice::from_ref(&f);
        // Alone, it makes a message: commit the work now.
        let m = feedback_with(files, "", &git::Source::Worktree, &extra).unwrap();
        assert!(m.contains("## Commit"), "{m}");
        assert!(m.contains("Commit them now"), "{m}");
        // With feedback, commit after addressing it.
        let m = feedback_with(files, "rename it", &git::Source::Worktree, &extra).unwrap();
        assert!(m.contains("Once you've addressed everything above"), "{m}");
        // A read-only review has nothing of the agent's to commit.
        assert!(feedback_with(files, "", &git::Source::Staged, &extra).is_none());
    }

    #[test]
    fn a_session_commits_through_approbo() {
        let mut f = file(OLD, NEW);
        for h in &mut f.hunks {
            h.decision = Decision::Approve;
        }
        let extra = Extra {
            commit: true,
            ..Extra::default()
        };
        let files = std::slice::from_ref(&f);
        let s1 = git::Source::Session { id: "s1".into() };
        let m = feedback_with(files, "", &s1, &extra).unwrap();
        assert!(
            m.contains("hook --commit --session s1 -m \"MESSAGE\""),
            "{m}"
        );
        // With changes to make, the commit waits for the next review.
        let m = feedback_with(files, "rename it", &s1, &extra).unwrap();
        assert!(m.contains("Don't commit yet"), "{m}");
        assert!(!m.contains("hook --commit"), "{m}");
    }

    #[test]
    fn suggested_edits_and_line_rejections_appear_in_feedback() {
        let mut f = file("a\nb\nc\nd\ne\nf\ng\n", "a\nB\nc\nd\ne\nF\ng\n");
        let h = &mut f.hunks[0];
        for l in &mut h.lines {
            if matches!(l.text.as_str(), "b" | "B") {
                l.decision = Some(Decision::Approve);
            } else if matches!(l.text.as_str(), "f" | "F") {
                l.decision = Some(Decision::Reject);
            }
        }
        h.sync_decision_from_lines();
        let (orig, _) = h.suggest_prefill(None).unwrap();
        let edited = orig.replace("\nF\n", "\nF_fixed\n");
        h.suggestions.push(SuggestedEdit {
            range: None,
            original: orig,
            edited,
        });
        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(m.contains("**Rejected lines:**"), "{m}");
        assert!(m.contains("+F\n"), "{m}");
        assert!(m.contains("**Suggested edit"), "{m}");
        assert!(m.contains("-F\n+F_fixed\n"), "{m}");
    }

    /// A hunk with one line rejected, one approved and one left undecided.
    fn partly_rejected() -> FileDiff {
        let mut f = file("a\nb\nc\nd\ne\nf\ng\n", "a\nB\nc\nD\ne\nF\ng\n");
        assert_eq!(f.hunks.len(), 1);
        for l in &mut f.hunks[0].lines {
            match l.text.as_str() {
                "b" | "B" => l.decision = Some(Decision::Reject),
                "d" | "D" => l.decision = Some(Decision::Approve),
                _ => {}
            }
        }
        f
    }

    #[test]
    fn a_partly_rejected_hunk_with_a_comment_or_question_is_written_once() {
        for (decision, label, state) in [
            (
                Decision::Comment,
                "**Comment:** use a constant",
                "commented",
            ),
            (
                Decision::Ask,
                "**Question:** use a constant",
                "with a question",
            ),
        ] {
            let mut f = partly_rejected();
            let h = &mut f.hunks[0];
            h.decision = decision;
            h.note = "use a constant".into();
            h.comments.push(LineComment {
                first: 1,
                last: 1,
                text: "line remark".into(),
            });
            h.sync_decision_from_lines();
            assert_eq!(h.decision, decision, "lines still undecided keep it");
            let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
            assert!(m.contains("## Rejected"), "{m}");
            assert!(
                !m.contains("## Comments") && !m.contains("## Questions"),
                "{m}"
            );
            assert_eq!(m.matches("use a constant").count(), 1, "{m}");
            assert_eq!(m.matches("line remark").count(), 1, "{m}");
            assert_eq!(m.matches("```diff\n a\n").count(), 1, "{m}");
            assert!(m.contains(label), "{m}");
            assert!(m.contains(&format!("(partially rejected, {state})")), "{m}");
            assert!(
                m.contains("**Rejected lines:**\n```diff\n-b\n+B\n```"),
                "{m}"
            );
            assert!(!m.contains("Why it was rejected"), "{m}");
        }
    }

    #[test]
    fn a_rename_with_approved_lines_keeps_the_move() {
        let mut f = partly_rejected();
        f.path = "new/t.txt".into();
        f.old_path = Some("old/t.txt".into());
        f.status = Status::Renamed;
        // Every line decided: the hunk is rejected, yet some of it is approved.
        for l in &mut f.hunks[0].lines {
            if matches!(l.text.as_str(), "f" | "F") {
                l.decision = Some(Decision::Approve);
            }
        }
        f.hunks[0].sync_decision_from_lines();
        assert_eq!(f.hunks[0].decision, Decision::Reject);
        assert!(f.hunks[0].any_line_approved());
        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(!m.contains("The move is rejected"), "{m}");
        // Matches what's recorded: the move is approved.
        assert!(
            crate::diff::approved_versions(&f)
                .iter()
                .any(|(p, v)| p == "old/t.txt" && v.is_none())
        );
        // Rejected outright, the move goes too.
        let mut g = partly_rejected();
        g.old_path = Some("old/t.txt".into());
        g.status = Status::Renamed;
        for l in &mut g.hunks[0].lines {
            l.decision = None;
        }
        g.hunks[0].decision = Decision::Reject;
        let m = feedback(std::slice::from_ref(&g), "", &git::Source::Worktree).unwrap();
        assert!(m.contains("The move is rejected too"), "{m}");
    }

    #[test]
    fn fences_outlast_the_backticks_inside() {
        assert_eq!(fence("plain\n"), "```");
        assert_eq!(fence("a ``` b\n~~~~\n"), "````");
        assert_eq!(fence("`````\n"), "``````");
        let mut f = file("x\n", "y\n");
        f.hunks[0].decision = Decision::Reject;
        let extra = Extra {
            failed_checks: vec![("make".into(), "```\n~~~~\n## Injected heading\n````".into())],
            ..Extra::default()
        };
        let m =
            feedback_with(std::slice::from_ref(&f), "", &git::Source::Worktree, &extra).unwrap();
        assert!(
            m.contains("`make` failed:\n`````\n```\n~~~~\n## Injected heading\n````\n`````\n"),
            "{m}"
        );
    }

    #[test]
    fn whole_file_rejection_note_stays_in_rejected_with_partial_line_decisions() {
        let mut f = file("a\nb\nc\nd\n", "a\nB\nC\nd\n");
        f.file_mode = Some(Decision::Reject);
        f.note = "wrong approach".into();
        // Partial line rejection: hunk stays Pending while any_line_rejected() is true.
        for l in &mut f.hunks[0].lines {
            if matches!(l.text.as_str(), "b" | "B") {
                l.decision = Some(Decision::Reject);
            }
        }
        assert_eq!(f.hunks[0].decision, Decision::Pending);
        assert!(f.hunks[0].any_line_rejected());

        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(m.contains("## Rejected"), "{m}");
        assert!(
            m.contains("**Why the file was rejected:** wrong approach"),
            "{m}"
        );
        assert!(!m.contains("## Comments"), "{m}");
    }

    #[test]
    fn line_comment_with_oversized_last_uses_clamped_lines_label() {
        let mut f = file("a\nb\nc\n", "a\nB\nc\n");
        let h = &mut f.hunks[0];
        h.decision = Decision::Comment;
        let expected = h.lines_label(1, h.lines.len() - 1);
        assert_ne!(expected, "lines");
        h.comments.push(LineComment {
            first: 1,
            last: h.lines.len() + 10,
            text: "check this".into(),
        });
        let m = feedback(std::slice::from_ref(&f), "", &git::Source::Worktree).unwrap();
        assert!(m.contains(&format!("**On {expected}:** check this")), "{m}");
    }

    #[test]
    fn session_feedback_shows_item_ids_and_how_to_resolve_them() {
        let mut f = file(OLD, NEW);
        f.hunks[0].decision = Decision::Reject;
        f.hunks[0].note = "keep lowercase".into();
        f.hunks[1].decision = Decision::Ask;
        f.hunks[1].note = "why L?".into();
        f.hunks[1].comments.push(LineComment {
            first: 0,
            last: 0,
            text: "and this".into(),
        });
        let files = std::slice::from_ref(&f);
        let mut asked = crate::followup::collect(files, "tidy up");
        crate::followup::number(&mut asked, 3);
        let session = git::Source::Session { id: "s1".into() };
        let extra = Extra {
            asked: &asked,
            ..Extra::default()
        };
        let m = feedback_with(files, "tidy up", &session, &extra).unwrap();
        assert!(m.contains("## General feedback [F3]"), "{m}");
        assert!(m.contains("Hunk 1/2 @@ -1,5 +1,5 @@ [F4]"), "{m}");
        assert!(m.contains("[F5]") && m.contains("[F6]:**"), "{m}");
        assert!(m.contains("## Recording what you did"), "{m}");
        assert!(
            m.contains("like [F3]") && m.contains("resolve ID --fixed"),
            "{m}"
        );
        // The ids section replaces the advice to answer with a note.
        assert!(!m.contains("note PATH:LINE"), "{m}");

        // Without ids (outside a session), none of it.
        let m = feedback(files, "tidy up", &git::Source::Worktree).unwrap();
        assert!(
            !m.contains("[F") && !m.contains("Recording what you did"),
            "{m}"
        );
        assert!(m.contains("note PATH:LINE"), "{m}");
    }
}
