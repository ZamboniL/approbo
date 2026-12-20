// SPDX-License-Identifier: GPL-3.0-or-later
//! Recording the approvals: the approved version of each file goes in approbo's
//! base (see `base.rs`). Nothing else changes. The working tree, git's index and
//! HEAD are the agent's, and the rest of the review goes to it as feedback.

use super::{BINARY, Decision, FileDiff, Hunk, Kind, MODE_CHANGED};
use crate::git::{self, Mode};
use std::path::Path;

/// `f` with the new side of the hunks `pick` chooses and the old side of the rest.
/// Text between hunks is identical on both sides, so it's copied from `old`.
/// Hunks with per-line decisions fold only their approved lines into the baseline.
fn mix(f: &FileDiff, pick: impl Fn(&Hunk) -> bool) -> Vec<String> {
    let mut out = Vec::with_capacity(f.new.len());
    let mut cur = 0;
    for h in &f.hunks {
        out.extend_from_slice(&f.old[cur..h.old.start]);
        if pick(h) {
            out.extend_from_slice(&f.new[h.new.clone()]);
        } else if h.has_line_decisions() {
            mix_hunk_lines(f, h, &mut out);
        } else {
            out.extend_from_slice(&f.old[h.old.clone()]);
        }
        cur = h.old.end;
    }
    out.extend_from_slice(&f.old[cur..]);
    out
}

/// Fold only the approved lines inside a partially-decided hunk `h` into `out`.
///
/// A diff lists a block of changed lines as all its removed lines, then all its
/// added ones, so taking them in that order would put an approved replacement
/// after the old lines kept around it: approving `a -> A` alone in
/// `-a -b -c +A +B +C` would give `b c A`. Instead the block is walked row by row
/// as the side-by-side view pairs it, each removed line with the line that
/// replaces it, and each row gives its kept old line, then its approved new one.
fn mix_hunk_lines(f: &FileDiff, h: &Hunk, out: &mut Vec<String>) {
    let Some(first) = h
        .lines
        .iter()
        .position(|l| l.kind != Kind::Ctx && l.is_code())
    else {
        out.extend_from_slice(&f.old[h.old.clone()]);
        return;
    };
    let last = h
        .lines
        .iter()
        .rposition(|l| l.kind != Kind::Ctx && l.is_code())
        .unwrap_or(first);
    let inside = |i: &usize| (first..=last).contains(i);
    let old_line = |i: usize| h.lines[i].old_no.and_then(|n| f.old.get(n - 1));
    let new_line = |i: usize| h.lines[i].new_no.and_then(|n| f.new.get(n - 1));
    let approved = |i: usize| h.lines[i].decision.unwrap_or(h.decision) == Decision::Approve;
    for (o, n) in super::split_pairs(&h.lines) {
        let (o, n) = (o.filter(inside), n.filter(inside));
        if let (Some(a), Some(b)) = (o, n)
            && a == b
        {
            // A context line: the same on both sides.
            out.extend(old_line(a).cloned());
            continue;
        }
        if let Some(i) = o.filter(|&i| !approved(i)) {
            out.extend(old_line(i).cloned());
        }
        if let Some(i) = n.filter(|&i| approved(i)) {
            out.extend(new_line(i).cloned());
        }
    }
}

/// An approved version of a file: its path and its mode and blob, or `None` when
/// the approved version is a deletion.
type Version = (String, Option<(Mode, String)>);

/// A [`Version`] whose content hasn't been written to git yet.
type Pending = (String, Option<(Mode, Vec<u8>)>);

/// The versions approving `f`'s approved hunks makes. Approving a renamed file's
/// hunks approves the move: the old path is approved as deleted.
pub(crate) fn versions(f: &FileDiff) -> Vec<Pending> {
    let whole_approved = |h: &Hunk| h.decision == Decision::Approve;
    if !f.hunks.iter().any(Hunk::any_line_approved) {
        return Vec::new();
    }
    if !f.new_exists && f.all(Decision::Approve) {
        return vec![(f.path.clone(), None)];
    }
    let picked = |header: &str| {
        f.hunks
            .iter()
            .find(|h| h.header == header)
            .map(whole_approved)
    };
    let content = if f.binary {
        if picked(BINARY) == Some(false) {
            f.old_bytes.clone()
        } else {
            f.new_bytes.clone()
        }
    } else if f.all(Decision::Approve) {
        // Everything approved is the new file, byte for byte. Rebuilding it from
        // the hunks would lose what lies outside them when they don't cover
        // every difference: whitespace changes while they're hidden (the
        // "whitespace changes hidden" stand-in covers no lines at all).
        f.new_bytes.clone()
    } else {
        mix(f, whole_approved).concat().into_bytes()
    };
    // A rejected mode change keeps the mode the file had.
    let mode = match (picked(MODE_CHANGED), f.old_mode) {
        (Some(false), Some(m)) => m,
        _ => f.mode,
    };
    let mut out = vec![(f.path.clone(), Some((mode, content)))];
    if let Some(from) = &f.old_path {
        out.push((from.clone(), None));
    }
    out
}

/// Record every approved hunk in `files`. Approved hunks then leave the review
/// until their code changes again or a commit changes the file; everything else
/// stays in it.
pub fn apply(repo: &Path, files: &[FileDiff]) -> git::Result<()> {
    let pending: Vec<Pending> = files.iter().flat_map(versions).collect();
    // One git process writes every blob: approving thousands of files would
    // otherwise start thousands of them.
    let contents: Vec<&[u8]> = pending
        .iter()
        .filter_map(|(_, v)| v.as_ref().map(|(_, c)| c.as_slice()))
        .collect();
    let mut oids = git::hash_objects(repo, &contents)?.into_iter();
    let all: Vec<Version> = pending
        .into_iter()
        .map(|(path, v)| {
            let v = v.map(|(mode, _)| (mode, oids.next().expect("one oid per blob")));
            (path, v)
        })
        .collect();
    crate::base::record(repo, all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::tests::blob;
    use crate::diff::tests::{BODY, NEW, OLD, file};
    use crate::diff::*;
    use crate::testutil::{self, git};

    #[test]
    fn mix_picks_per_hunk() {
        let mut f = file(OLD, NEW);
        f.hunks[0].decision = Decision::Approve;
        f.hunks[1].decision = Decision::Reject;
        let approved = mix(&f, |h| h.decision == Decision::Approve);
        assert_eq!(approved.concat(), OLD.replace("b\n", "B\n"));
        assert_eq!(mix(&f, |_| true).concat(), NEW);
        assert_eq!(mix(&f, |_| false).concat(), OLD);
    }

    #[test]
    fn only_approvals_are_recorded() {
        let dir = testutil::repo("apply");
        std::fs::write(dir.join("t.txt"), OLD).unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("t.txt"), NEW).unwrap();
        std::fs::write(dir.join("new.txt"), "fresh\n").unwrap();
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        let index_before = std::fs::read(dir.join(".git/index")).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["gone.txt", "new.txt", "t.txt"]);
        files[0].hunks[0].decision = Decision::Approve; // the deletion
        files[1].hunks[0].decision = Decision::Reject;
        files[2].hunks[0].decision = Decision::Approve; // b -> B
        files[2].hunks[1].decision = Decision::Reject;
        apply(&dir, &files).unwrap();

        // Nothing on disk or in git's index changed.
        assert_eq!(std::fs::read_to_string(dir.join("t.txt")).unwrap(), NEW);
        assert!(dir.join("new.txt").exists());
        assert_eq!(std::fs::read(dir.join(".git/index")).unwrap(), index_before);
        // The base has the approvals.
        assert_eq!(blob(&dir, "gone.txt"), None);
        assert_eq!(blob(&dir, "new.txt"), None);
        assert_eq!(blob(&dir, "t.txt").unwrap(), OLD.replace("b\n", "B\n"));
        // The rejected changes are still under review, and nothing else.
        let left = load(&dir, &git::Source::Worktree, None).unwrap();
        let names: Vec<_> = left.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["new.txt", "t.txt"]);
        assert_eq!(left[1].hunks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn staged_changes_stay_under_review_and_committed_ones_leave() {
        let dir = testutil::repo("apply-staged");
        std::fs::write(dir.join("t.txt"), OLD).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        // The agent edits, stages everything and adds a file, then commits part.
        std::fs::write(dir.join("t.txt"), NEW).unwrap();
        std::fs::write(dir.join("new.txt"), "fresh\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "agent", "--", "new.txt"]);

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        let names: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["t.txt"]);
        files[0].hunks[0].decision = Decision::Approve; // staged
        apply(&dir, &files).unwrap();
        let left = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].hunks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review a file git converts between disk and index: `setup` configures the
    /// repo, `disk` turns stored text into what's on disk. The diff must show only
    /// the real edits, and the approval must record the stored form.
    fn review_converted(name: &str, setup: impl Fn(&Path), disk: impl Fn(&str) -> String) {
        let dir = testutil::repo(name);
        setup(&dir);
        std::fs::write(dir.join("t.txt"), disk(OLD)).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        assert_eq!(git::index_blob(&dir, "t.txt").unwrap(), OLD.as_bytes());
        std::fs::write(dir.join("t.txt"), disk(NEW)).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(files.len(), 1, "{name}");
        assert_eq!(files[0].line_stats(), file(OLD, NEW).line_stats(), "{name}");
        assert_eq!(files[0].hunks.len(), 2, "{name}");
        for h in &mut files[0].hunks {
            h.decision = Decision::Approve;
        }
        apply(&dir, &files).unwrap();
        assert_eq!(blob(&dir, "t.txt").unwrap(), NEW, "{name}");
        assert!(load(&dir, &git::Source::Worktree, None).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn crlf(s: &str) -> String {
        s.replace('\n', "\r\n")
    }

    #[test]
    fn autocrlf_files_diff_and_approve_in_git_form() {
        let setup = |d: &Path| {
            git(d, &["config", "core.autocrlf", "true"]);
        };
        review_converted("autocrlf", setup, crlf);
    }

    #[test]
    fn autocrlf_keeps_crlf_already_in_the_index() {
        // Committed with CRLF before autocrlf was turned on: git keeps storing CRLF
        // (it doesn't convert files whose index blob has CRs), so one edited line is
        // one changed line.
        let dir = testutil::repo("autocrlf-crlf-index");
        std::fs::write(dir.join("t.txt"), crlf(OLD)).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        git(&dir, &["config", "core.autocrlf", "true"]);
        std::fs::write(dir.join("t.txt"), crlf(NEW)).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].line_stats(),
            file(&crlf(OLD), &crlf(NEW)).line_stats()
        );
        for h in &mut files[0].hunks {
            h.decision = Decision::Approve;
        }
        apply(&dir, &files).unwrap();
        // What `git add` would store: CRLF kept.
        assert_eq!(blob(&dir, "t.txt").unwrap(), crlf(NEW));
        assert!(load(&dir, &git::Source::Worktree, None).unwrap().is_empty());
        // The index copy the stored form came from is gone, and the index is as it was.
        let left = std::fs::read_dir(dir.join(".git/approbo")).unwrap();
        assert!(
            left.flatten()
                .all(|e| !e.file_name().to_string_lossy().starts_with("index"))
        );
        assert!(git::run(&dir, &["diff", "--cached", "--quiet"]).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_same_size_edit_in_the_index_second_is_still_seen() {
        // git re-reads an entry whose file has the same mtime as the index file
        // ("racily clean"). Set that up in the past, then edit the file without
        // changing its size or mtime, so only that re-read finds the edit.
        let dir = testutil::repo("autocrlf-racy");
        git(&dir, &["config", "core.trustctime", "false"]);
        std::fs::write(dir.join("t.txt"), "a\r\nb\r\nc\r\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        git(&dir, &["config", "core.autocrlf", "true"]);
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        let set = |p: &Path| {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(when)
                .unwrap()
        };
        set(&dir.join("t.txt"));
        git(&dir, &["update-index", "--refresh"]);
        std::fs::write(dir.join("t.txt"), "a\r\nB\r\nc\r\n").unwrap();
        set(&dir.join("t.txt"));
        set(&dir.join(".git/index"));

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(files.len(), 1, "the edit is shown");
        for h in &mut files[0].hunks {
            h.decision = Decision::Approve;
        }
        apply(&dir, &files).unwrap();
        assert_eq!(blob(&dir, "t.txt").unwrap(), "a\r\nB\r\nc\r\n");
        assert!(load(&dir, &git::Source::Worktree, None).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn eol_attribute_files_diff_and_approve_in_git_form() {
        let setup =
            |d: &Path| std::fs::write(d.join(".gitattributes"), "t.txt text eol=crlf\n").unwrap();
        review_converted("eol", setup, crlf);
    }

    #[test]
    fn filtered_files_diff_and_approve_in_git_form() {
        // Like Git LFS: what git stores isn't what's on disk. rot13 is its own inverse.
        let rot13 = |s: &str| -> String {
            s.chars()
                .map(|c| match c {
                    'a'..='m' | 'A'..='M' => char::from(c as u8 + 13),
                    'n'..='z' | 'N'..='Z' => char::from(c as u8 - 13),
                    _ => c,
                })
                .collect()
        };
        let setup = |d: &Path| {
            let tr = "tr a-zA-Z n-za-mN-ZA-M";
            git(d, &["config", "filter.rot.clean", tr]);
            git(d, &["config", "filter.rot.smudge", tr]);
            std::fs::write(d.join(".gitattributes"), "t.txt filter=rot\n").unwrap();
        };
        review_converted("filter", setup, rot13);
    }

    #[test]
    fn approving_a_rename_approves_the_move() {
        let dir = testutil::repo("rename-approve");
        std::fs::write(dir.join("old.txt"), BODY).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::rename(dir.join("old.txt"), dir.join("new.txt")).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(files.len(), 1);
        // Nothing changed but the path: one hunk stands for the move.
        assert_eq!(files[0].hunks[0].header, "renamed, content unchanged");
        files[0].hunks[0].decision = Decision::Reject;
        apply(&dir, &files).unwrap();
        assert_eq!(load(&dir, &git::Source::Worktree, None).unwrap().len(), 1);
        files[0].hunks[0].decision = Decision::Approve;
        apply(&dir, &files).unwrap();
        assert_eq!(blob(&dir, "old.txt"), None);
        assert_eq!(blob(&dir, "new.txt").unwrap(), BODY);
        assert!(load(&dir, &git::Source::Worktree, None).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn approving_an_unchanged_binary_records_its_mode_and_move() {
        use std::os::unix::fs::PermissionsExt;
        let dir = testutil::repo("binary-unchanged-approve");
        std::fs::write(dir.join("img.bin"), b"a\0b").unwrap();
        std::fs::write(dir.join("b.bin"), b"x\0y").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        let p = dir.join("img.bin");
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&p, perm).unwrap();
        std::fs::rename(dir.join("b.bin"), dir.join("c.bin")).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        for f in &mut files {
            assert_eq!(f.hunks.len(), 1, "{}", f.path);
            f.hunks[0].decision = Decision::Approve;
        }
        apply(&dir, &files).unwrap();
        // The mode and the move are approved, the bytes untouched.
        assert!(load(&dir, &git::Source::Worktree, None).unwrap().is_empty());
        assert_eq!(blob(&dir, "b.bin"), None);
        assert_eq!(blob(&dir, "c.bin").unwrap(), "x\0y");
        assert_eq!(blob(&dir, "img.bin").unwrap(), "a\0b");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Enough files that git's output fills a pipe before it has read all its
    /// input, and more than one batch of pathspecs.
    #[test]
    fn many_files_load_and_approve() {
        let dir = testutil::repo("many");
        // Long paths, so the paths sent to git outgrow a pipe too (64 KiB on Linux)
        // and span several 24 KiB pathspec batches without creating thousands of files.
        let sub = "a_long_directory_name_so_that_every_path_sent_to_git_outgrows_the_pipe_buffer_and_pathspec_batch_limit_quickly_here";
        std::fs::create_dir(dir.join(sub)).unwrap();
        let name = |i: usize| format!("{sub}/file_number_{i:04}.txt");
        let old = "old content padded so git's batch output also exceeds the 64 KiB pipe buffer across all files\n";
        let n = 600;
        for i in 0..n {
            std::fs::write(dir.join(name(i)), old).unwrap();
        }
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        for i in 0..n {
            std::fs::write(dir.join(name(i)), format!("new {i}\n")).unwrap();
        }
        assert_eq!(crate::session::snapshot(&dir).unwrap().len(), n);
        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(files.len(), n);
        assert_eq!(files[7].old, [old]);
        assert_eq!(files[7].new, ["new 7\n"]);
        for f in &mut files {
            f.hunks[0].decision = Decision::Approve;
        }
        apply(&dir, &files).unwrap();
        assert!(load(&dir, &git::Source::Worktree, None).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `old` -> `new` as one hunk, with the lines whose text is in `approve`
    /// approved and every other changed line rejected, mixed into the approved
    /// version.
    fn mix_lines(old: &str, new: &str, approve: &[&str]) -> String {
        let o = crate::diff::split_lines(old);
        let n = crate::diff::split_lines(new);
        let mut f = crate::diff::tests::file(old, new);
        f.hunks = crate::diff::compute_hunks(&o, &n);
        assert_eq!(f.hunks.len(), 1);
        let h = &mut f.hunks[0];
        for l in &mut h.lines {
            if l.kind != Kind::Ctx {
                l.decision = Some(if approve.contains(&l.text.as_str()) {
                    Decision::Approve
                } else {
                    Decision::Reject
                });
            }
        }
        h.sync_decision_from_lines();
        mix(&f, |h| h.decision == Decision::Approve).concat()
    }

    #[test]
    fn approved_lines_stay_where_the_lines_they_replace_were() {
        let (old, new) = ("a\nb\nc\n", "A\nB\nC\n");
        assert_eq!(mix_lines(old, new, &["a", "A"]), "A\nb\nc\n");
        assert_eq!(mix_lines(old, new, &["b", "B"]), "a\nB\nc\n");
        assert_eq!(mix_lines(old, new, &["c", "C"]), "a\nb\nC\n");
        assert_eq!(mix_lines(old, new, &["a", "A", "c", "C"]), "A\nb\nC\n");
        // Only the removal, or only the addition, of a pair.
        assert_eq!(mix_lines(old, new, &["a"]), "b\nc\n");
        assert_eq!(mix_lines(old, new, &["A"]), "a\nA\nb\nc\n");
        // A changed line with lines inserted after it.
        let (old, new) = (
            "x\nfn run() {}\ny\n",
            "x\nfn run() { go() }\nfn stop() {}\ny\n",
        );
        assert_eq!(
            mix_lines(old, new, &["fn run() {}", "fn run() { go() }"]),
            "x\nfn run() { go() }\ny\n"
        );
        assert_eq!(
            mix_lines(old, new, &["fn stop() {}"]),
            "x\nfn run() {}\nfn stop() {}\ny\n"
        );
    }

    #[test]
    fn partial_line_decisions_fold_only_approved_lines() {
        let dir = testutil::repo("partial-lines-apply");
        let old = "a\nb\nc\nd\ne\nf\ng\n";
        let new = "a\nB\nc\nd\ne\nF\ng\n";
        std::fs::write(dir.join("t.txt"), old).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("t.txt"), new).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(files[0].hunks.len(), 1);
        for l in &mut files[0].hunks[0].lines {
            if matches!(l.text.as_str(), "b" | "B") {
                l.decision = Some(Decision::Approve);
            } else if matches!(l.text.as_str(), "f" | "F") {
                l.decision = Some(Decision::Reject);
            }
        }
        files[0].hunks[0].sync_decision_from_lines();
        apply(&dir, &files).unwrap();

        // Only b -> B was absorbed into the baseline; f -> F remains in the diff.
        let left = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].hunks.len(), 1);
        assert!(left[0].hunks[0].lines.iter().any(|l| l.text == "f"));
        assert!(left[0].hunks[0].lines.iter().any(|l| l.text == "F"));
        assert!(!left[0].hunks[0].lines.iter().any(|l| l.text == "b"));
        // Working tree on disk was never touched.
        assert_eq!(std::fs::read_to_string(dir.join("t.txt")).unwrap(), new);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approving_everything_with_whitespace_hidden_approves_the_whitespace_too() {
        let ws_hunks =
            |f: &FileDiff| compute_hunks_ignore_ws_with(&f.old, &f.new, Default::default());
        // Only whitespace changed: the review shows a stand-in covering no lines.
        let mut f = file("let x = 1;\nlet y = 2;\n", "    let x = 1;\nlet y = 2;\n");
        f.hunks = ws_hunks(&f);
        assert!(f.hunks.is_empty());
        let mut stand_in = Hunk::placeholder("whitespace changes hidden", String::new());
        stand_in.decision = Decision::Approve;
        f.hunks.push(stand_in);
        let v = versions(&f);
        assert_eq!(v.len(), 1);
        assert_eq!(
            v[0].1.as_ref().unwrap().1,
            f.new_bytes,
            "the new file is approved"
        );

        // A real change plus a hidden whitespace change elsewhere, both approved.
        let mut g = file(
            "a\nb\nc\nd\ne\nf\ng\nh\ni\n",
            "a\nB\nc\nd\ne\nf\ng\nh\n  i\n",
        );
        g.hunks = ws_hunks(&g);
        assert_eq!(g.hunks.len(), 1);
        g.hunks[0].decision = Decision::Approve;
        assert_eq!(versions(&g)[0].1.as_ref().unwrap().1, g.new_bytes);
        // Only some of it approved: the hidden whitespace stays unapproved.
        g.hunks.insert(0, Hunk::placeholder("other", String::new()));
        assert_eq!(
            versions(&g)[0].1.as_ref().unwrap().1,
            b"a\nB\nc\nd\ne\nf\ng\nh\ni\n"
        );
    }

    #[test]
    fn split_sub_hunk_folds_independently() {
        let dir = testutil::repo("split-hunk-apply");
        let old = "a\nb\nc\nd\ne\nf\ng\n";
        let new = "a\nB\nc\nd\ne\nF\ng\n";
        std::fs::write(dir.join("t.txt"), old).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("t.txt"), new).unwrap();

        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        let parts = crate::diff::split_hunk(&files[0].hunks[0]).unwrap();
        files[0].hunks.splice(0..=0, parts);
        files[0].hunks[0].decision = Decision::Approve;
        files[0].hunks[1].decision = Decision::Reject;
        apply(&dir, &files).unwrap();

        let left = load(&dir, &git::Source::Worktree, None).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].hunks.len(), 1);
        assert!(left[0].hunks[0].lines.iter().any(|l| l.text == "F"));
        assert!(!left[0].hunks[0].lines.iter().any(|l| l.text == "b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
