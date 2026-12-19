// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo` run by hand: what it shows, and what submitting records.

use crate::harness::*;

#[test]
fn plain_shows_edits_new_and_deleted_files_with_their_content() {
    let w = World::with(
        "plain-basic",
        &[("a.txt", "one\ntwo\n"), ("gone.txt", "bye\n")],
    );
    w.write("a.txt", "one\nTWO\n");
    w.write("b.txt", "fresh\n");
    w.remove("gone.txt");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "b.txt", "gone.txt"]);
    assert_eq!(s.status("a.txt"), "M");
    assert_eq!(s.old("a.txt"), "one\ntwo\n");
    assert_eq!(s.new_side("a.txt").as_deref(), Some("one\nTWO\n"));
    assert_eq!(s.changes("a.txt"), ["-two", "+TWO"]);
    assert_eq!(s.status("b.txt"), "A");
    assert_eq!(s.changes("b.txt"), ["+fresh"]);
    assert_eq!(s.status("gone.txt"), "D");
    assert_eq!(s.new_side("gone.txt"), None);
    assert_eq!(s.changes("gone.txt"), ["-bye"]);
    // Nothing decided, nothing to send.
    assert_eq!(r.submit(), None);
    r.finish();
}

#[test]
fn plain_with_nothing_changed_opens_nothing() {
    let w = World::with("plain-empty", &[("a.txt", "one\n")]);
    let out = w.approbo_quiet(&[]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("no unreviewed changes"));
}

#[test]
fn ignored_files_and_unchanged_touches_are_left_out() {
    let w = World::with(
        "plain-ignored",
        &[(".gitignore", "*.log\n"), ("a.txt", "one\n")],
    );
    w.write("debug.log", "noise\n");
    // Same content, new modification time: git's stat data is stale.
    let f = std::fs::File::options()
        .write(true)
        .open(w.repo.join("a.txt"))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
    w.approbo_quiet(&[]);
}

#[test]
fn an_approved_hunk_leaves_and_the_rest_stays_with_the_approval_as_old_side() {
    let w = World::with("plain-partial", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.hunks("a.txt"), 2);
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "keep line 10");
    let msg = r.submit().unwrap();
    assert!(msg.contains("keep line 10"), "{msg}");
    r.finish();

    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.hunks("a.txt"), 1);
    assert_eq!(s.changes("a.txt"), ["-line 10", "+last"]);
    // The approved hunk is part of the old side now.
    assert_eq!(s.old("a.txt"), ten_with(&[(1, "first")]));
    r.quit();
    r.finish();
}

#[test]
fn a_later_edit_to_an_approved_file_shows_only_the_new_change() {
    let w = World::with("plain-later", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    w.write("new.txt", &ten());
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);

    w.write("a.txt", "one\ntwo\nthree\n");
    w.write("new.txt", &ten_with(&[(5, "five")]));
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["+three"]);
    assert_eq!(s.old("a.txt"), "one\ntwo\n");
    // A new file approved whole shows only the edit, not the file again.
    assert_eq!(s.status("new.txt"), "M");
    assert_eq!(s.changes("new.txt"), ["-line 5", "+five"]);
    r.quit();
    r.finish();
}

#[test]
fn undoing_an_approved_change_shows_the_undo() {
    let w = World::with("plain-undo", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    w.write("other.txt", "x\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.submit();
    r.finish();

    w.write("a.txt", "one\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "other.txt"]);
    assert_eq!(s.changes("a.txt"), ["-two"]);
    r.quit();
    r.finish();
}

#[test]
fn staged_changes_stay_until_reviewed_and_commits_leave() {
    let w = World::with("plain-staged", &[("a.txt", "one\n"), ("b.txt", "b\n")]);
    w.write("a.txt", "one\nstaged\n");
    w.git(&["add", "a.txt"]);
    w.write("b.txt", "b\ncommitted\n");
    w.git(&["commit", "-qm", "agent work", "--", "b.txt"]);
    // Like `git diff HEAD`: the staged change shows, the committed one doesn't.
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.changes("a.txt"), ["+staged"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn a_review_changes_nothing_in_the_tree_or_in_git() {
    let w = World::with("plain-untouched", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    w.write("b.txt", "new\n");
    let index = std::fs::read(w.repo.join(".git/index")).unwrap();
    let head = w.git(&["rev-parse", "HEAD"]);
    let status = w.git(&["status", "--porcelain"]);
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "no");
    r.reject("b.txt", 0, "drop it");
    r.submit();
    r.finish();
    assert_eq!(w.read("a.txt"), ten_with(&[(1, "first"), (10, "last")]));
    assert_eq!(w.read("b.txt"), "new\n");
    assert_eq!(std::fs::read(w.repo.join(".git/index")).unwrap(), index);
    assert_eq!(w.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(w.git(&["status", "--porcelain"]), status);
}

#[test]
fn renames_show_as_one_file_and_approving_takes_the_move() {
    let body = lines(&["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]);
    let w = World::with("plain-rename", &[("old.txt", &body)]);
    w.remove("old.txt");
    w.write("sub/new.txt", &body.replace("delta", "DELTA"));
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["sub/new.txt"]);
    assert_eq!(s.status("sub/new.txt"), "R");
    assert_eq!(s.file("sub/new.txt")["old_path"], "old.txt");
    assert_eq!(s.changes("sub/new.txt"), ["-delta", "+DELTA"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn binary_files_show_as_one_hunk() {
    let w = World::with("plain-binary", &[("a.txt", "x\n")]);
    std::fs::write(w.repo.join("img.bin"), [0u8, 159, 146, 150, 0, 1]).unwrap();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert!(s.file("img.bin")["binary"].as_bool().unwrap());
    assert_eq!(s.hunks("img.bin"), 1);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn a_pathspec_limits_the_review() {
    let w = World::with(
        "plain-pathspec",
        &[("src/a.rs", "a\n"), ("docs/b.md", "b\n")],
    );
    w.write("src/a.rs", "a2\n");
    w.write("docs/b.md", "b2\n");
    let mut r = w.review(&["--", "src"]);
    assert_eq!(r.open().unwrap().files(), ["src/a.rs"]);
    r.quit();
    r.finish();
}

#[test]
fn an_unsubmitted_review_comes_back() {
    let w = World::with("plain-draft", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "not this");
    r.quit();
    r.finish();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.decision("a.txt", 0), "approve");
    assert_eq!(s.decision("a.txt", 1), "reject");
    r.quit();
    r.finish();
    // Decisions come back only for a file whose content is what was reviewed.
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "LAST")]));
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.decision("a.txt", 0), "pending");
    assert_eq!(s.decision("a.txt", 1), "pending");
    r.quit();
    r.finish();
}

#[test]
fn switching_branches_shows_only_the_carried_edits() {
    let w = World::with("plain-switch", &[("a.txt", "one\n"), ("b.txt", "b\n")]);
    w.git(&["checkout", "-qb", "side"]);
    w.write("a.txt", "side\n");
    w.write("c.txt", "c\n");
    w.commit_all("on side");
    w.git(&["checkout", "-q", "main"]);
    w.approbo_quiet(&[]);
    w.write("b.txt", "b edited\n");
    // side has main in its history: only the branch name tells a switch apart.
    w.git(&["checkout", "-q", "side"]);
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.changes("b.txt"), ["-b", "+b edited"]);
    r.quit();
    r.finish();
}

#[test]
fn a_hard_reset_to_another_commit_leaves_nothing_behind() {
    let w = World::with("plain-reset", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    w.commit_all("two");
    w.write("a.txt", "one\ntwo\nthree\n");
    w.write("b.txt", "b\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.submit();
    r.finish();
    // Back to before the commit: the base follows, and the approval goes too.
    w.git(&["reset", "-q", "--hard", "HEAD~1"]);
    w.remove("b.txt");
    w.approbo_quiet(&[]);
}

#[test]
fn a_hard_reset_in_place_shows_the_approved_change_undone() {
    // HEAD doesn't move, so approbo can't tell this from the agent undoing
    // approved work, which is worth seeing.
    let w = World::with("plain-reset-here", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    w.write("b.txt", "b\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.submit();
    r.finish();
    w.git(&["reset", "-q", "--hard"]);
    w.remove("b.txt");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.changes("a.txt"), ["-two"]);
    r.quit();
    r.finish();
}

#[test]
fn feedback_is_saved_and_printed() {
    let w = World::with("plain-feedback", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.decide("ask", "a.txt", 0, "why two?");
    let msg = r.submit().unwrap();
    let out = r.finish();
    assert_eq!(String::from_utf8_lossy(&out.stdout), msg);
    let saved = std::fs::read_to_string(w.repo.join(".git/approbo-feedback.md")).unwrap();
    assert_eq!(saved, msg);
    assert!(msg.contains("why two?"));
}

// ------------------------------------------------------------ edge cases

#[test]
fn empty_files_created_or_deleted_are_reviewed() {
    let w = World::with("plain-empty-files", &[("keep.txt", ""), ("a.txt", "a\n")]);
    // An agent creating `__init__.py` or deleting a placeholder is still a change.
    w.write("pkg/__init__.py", "");
    w.remove("keep.txt");
    let mut r = w.review(&[]);
    let s = r.open().expect("empty files are changes too");
    assert_eq!(s.files(), ["keep.txt", "pkg/__init__.py"]);
    assert_eq!(s.status("pkg/__init__.py"), "A");
    assert_eq!(s.status("keep.txt"), "D");
    assert_eq!(s.hunks("pkg/__init__.py"), 1);
    assert_eq!(s.hunks("keep.txt"), 1);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn emptying_a_file_shows_every_line_removed() {
    let w = World::with("plain-truncate", &[("a.txt", "one\ntwo\n")]);
    w.write("a.txt", "");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.status("a.txt"), "M");
    assert_eq!(s.changes("a.txt"), ["-one", "-two"]);
    assert_eq!(s.new_side("a.txt").as_deref(), Some(""));
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn a_missing_final_newline_is_a_change_and_approves_cleanly() {
    let w = World::with("plain-eof", &[("a.txt", "one\ntwo"), ("b.txt", "x")]);
    w.write("a.txt", "one\ntwo\nthree");
    // Only the final newline added.
    w.write("b.txt", "x\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    assert_eq!(s.hunks("b.txt"), 1);
    assert_eq!(s.new_side("a.txt").as_deref(), Some("one\ntwo\nthree"));
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn partial_approval_keeps_a_file_without_a_final_newline_intact() {
    let base = ten().trim_end().to_owned();
    let w = World::with("plain-eof-partial", &[("a.txt", &base)]);
    let edited = ten_with(&[(1, "first"), (10, "last")]);
    w.write("a.txt", edited.trim_end());
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().hunks("a.txt"), 2);
    r.reject("a.txt", 0, "keep line 1");
    r.approve("a.txt", 1);
    r.submit();
    r.finish();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    // The approved version is the base with only the last line changed, and
    // still no newline at the end.
    assert_eq!(s.old("a.txt"), ten_with(&[(10, "last")]).trim_end());
    assert_eq!(s.changes("a.txt"), ["-line 1", "+first"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn crlf_files_show_only_the_edited_line() {
    let w = World::with("plain-crlf", &[("a.txt", "one\r\ntwo\r\nthree\r\n")]);
    w.write("a.txt", "one\r\nTWO\r\nthree\r\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["-two", "+TWO"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
    // Switching the line endings alone is a change to review.
    w.write("a.txt", "one\nTWO\nthree\n");
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().hunks("a.txt"), 1);
    r.quit();
    r.finish();
}

#[test]
fn paths_with_spaces_unicode_and_quotes_are_reviewed() {
    let names: Vec<&str> = [
        "dir with space/file name.txt",
        "ünïcødé/日本語.txt",
        "quote\"d.txt",
        "-leading-dash.txt",
    ]
    .into_iter()
    // Windows doesn't allow `"` in file names.
    .filter(|n| !(cfg!(windows) && n.contains('"')))
    .collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (*n, "old\n")).collect();
    let w = World::with("plain-paths", &files);
    for n in &names {
        w.write(n, "new\n");
    }
    w.write("new dir/ñ.txt", "fresh\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    for n in &names {
        assert_eq!(s.changes(n), ["-old", "+new"], "{n}");
    }
    assert_eq!(s.status("new dir/ñ.txt"), "A");
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn works_before_the_first_commit() {
    let w = World::new("plain-unborn");
    w.write("a.txt", "one\n");
    w.write("sub/b.txt", "two\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "sub/b.txt"]);
    assert_eq!(s.status("a.txt"), "A");
    r.approve("a.txt", 0);
    r.submit();
    r.finish();
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().files(), ["sub/b.txt"]);
    r.quit();
    r.finish();
    // The first commit holds both files, so nothing is left to review.
    w.commit_all("first");
    w.approbo_quiet(&[]);
}

#[cfg(unix)]
#[test]
fn making_a_file_executable_is_a_change() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::with("plain-chmod", &[("run.sh", "echo hi\n")]);
    let p = w.repo.join("run.sh");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut r = w.review(&[]);
    let s = r.open().expect("a mode change is a change");
    assert_eq!(s.files(), ["run.sh"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[cfg(unix)]
#[test]
fn a_new_executable_file_approves_cleanly() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::with("plain-new-exec", &[("a.txt", "a\n")]);
    w.write("run.sh", "#!/bin/sh\necho hi\n");
    let p = w.repo.join("run.sh");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().files(), ["run.sh"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[cfg(unix)]
#[test]
fn replacing_a_file_with_a_symlink_is_not_hidden() {
    let w = World::with(
        "plain-symlink-swap",
        &[("conf.txt", "safe = true\n"), ("other.txt", "x\n")],
    );
    w.remove("conf.txt");
    std::os::unix::fs::symlink("/etc/passwd", w.repo.join("conf.txt")).unwrap();
    let mut r = w.review(&[]);
    let s = r
        .open()
        .expect("a file swapped for a symlink must be reviewed");
    assert_eq!(s.files(), ["conf.txt"]);
    // The type change, then the content: the link's target.
    assert_eq!(s.hunks("conf.txt"), 2);
    assert_eq!(s.file("conf.txt")["hunks"][0]["header"], "mode changed");
    assert_eq!(s.changes("conf.txt"), ["-safe = true", "+/etc/passwd"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
    // Pointing the link somewhere else is a change.
    w.remove("conf.txt");
    std::os::unix::fs::symlink("other.txt", w.repo.join("conf.txt")).unwrap();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.changes("conf.txt"), ["-/etc/passwd", "+other.txt"]);
    r.quit();
    r.finish();
}

#[cfg(unix)]
#[test]
fn a_rejected_mode_change_stays_and_the_content_can_still_be_approved() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::with("plain-chmod-reject", &[("run.sh", "echo hi\n")]);
    w.write("run.sh", "echo bye\n");
    let p = w.repo.join("run.sh");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.hunks("run.sh"), 2);
    assert_eq!(s.file("run.sh")["hunks"][0]["header"], "mode changed");
    r.reject("run.sh", 0, "not executable");
    r.approve("run.sh", 1);
    let msg = r.submit().unwrap();
    assert!(msg.contains("not executable"), "{msg}");
    r.finish();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    // Only the mode change is left; the content was approved.
    assert_eq!(s.hunks("run.sh"), 1);
    assert_eq!(s.file("run.sh")["hunks"][0]["header"], "mode changed");
    assert!(s.changes("run.sh").is_empty());
    r.quit();
    r.finish();
    // Undoing the mode change leaves nothing.
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    w.approbo_quiet(&[]);
}

#[cfg(unix)]
#[test]
fn a_new_symlink_does_not_break_the_review() {
    let w = World::with("plain-symlink-new", &[("a.txt", "a\n")]);
    std::os::unix::fs::symlink("a.txt", w.repo.join("link")).unwrap();
    std::os::unix::fs::symlink("/nowhere", w.repo.join("dangling")).unwrap();
    w.write("a.txt", "a2\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert!(s.files().contains(&"a.txt".to_owned()), "{:?}", s.files());
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn a_file_replaced_by_a_directory_shows_both() {
    let w = World::with("plain-file-to-dir", &[("x", "was a file\n")]);
    w.remove("x");
    w.write("x/y.txt", "now a dir\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["x", "x/y.txt"]);
    assert_eq!(s.status("x"), "D");
    assert_eq!(s.status("x/y.txt"), "A");
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn deleting_a_directory_shows_every_file_deleted() {
    let w = World::with(
        "plain-rmdir",
        &[
            ("d/a.txt", "a\n"),
            ("d/e/b.txt", "b\n"),
            ("keep.txt", "k\n"),
        ],
    );
    std::fs::remove_dir_all(w.repo.join("d")).unwrap();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["d/a.txt", "d/e/b.txt"]);
    assert_eq!(s.status("d/a.txt"), "D");
    r.quit();
    r.finish();
}

#[test]
fn an_approved_new_file_deleted_later_shows_the_deletion() {
    let w = World::with("plain-new-then-gone", &[("a.txt", "a\n")]);
    w.write("new.txt", "fresh\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();
    w.remove("new.txt");
    let mut r = w.review(&[]);
    let s = r
        .open()
        .expect("the approved file's deletion is unreviewed");
    assert_eq!(s.status("new.txt"), "D");
    assert_eq!(s.old("new.txt"), "fresh\n");
    assert_eq!(s.changes("new.txt"), ["-fresh"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn an_approved_deletion_recreated_later_shows_as_new() {
    let w = World::with(
        "plain-gone-then-back",
        &[("a.txt", "a\n"), ("b.txt", "b\n")],
    );
    w.remove("a.txt");
    w.write("b.txt", "b2\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.submit();
    r.finish();
    w.write("a.txt", "a\n");
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    assert_eq!(s.status("a.txt"), "A");
    assert_eq!(s.changes("a.txt"), ["+a"]);
    r.quit();
    r.finish();
}

#[test]
fn an_approved_rename_then_edited_shows_only_the_edit() {
    let body = lines(&["alpha", "beta", "gamma", "delta", "epsilon", "zeta"]);
    let w = World::with("plain-rename-edit", &[("old.txt", &body)]);
    w.remove("old.txt");
    w.write("new.txt", &body);
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();
    w.write("new.txt", &body.replace("zeta", "ZETA"));
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["new.txt"]);
    assert_eq!(s.changes("new.txt"), ["-zeta", "+ZETA"]);
    r.quit();
    r.finish();
}

#[test]
fn a_tracked_file_that_matches_gitignore_is_still_reviewed() {
    let w = World::with("plain-tracked-ignored", &[("app.log", "one\n")]);
    w.write(".gitignore", "*.log\n");
    w.commit_all("ignore logs");
    w.write("app.log", "two\n");
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().files(), ["app.log"]);
    r.quit();
    r.finish();
}

#[test]
fn files_in_ignored_directories_stay_out() {
    let w = World::with("plain-ignored-dir", &[(".gitignore", "target/\n")]);
    w.write("target/debug/out.txt", "build\n");
    w.write("src/nested/.gitignore", "*.tmp\n");
    w.write("src/nested/x.tmp", "tmp\n");
    let mut r = w.review(&[]);
    // Only the new nested .gitignore itself is a change.
    assert_eq!(r.open().unwrap().files(), ["src/nested/.gitignore"]);
    r.quit();
    r.finish();
}

#[test]
fn rejecting_everything_records_nothing_and_shows_it_all_again() {
    let w = World::with("plain-reject-all", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.reject("a.txt", 0, "no");
    r.reject("a.txt", 1, "no");
    let msg = r.submit().unwrap();
    assert!(msg.contains("a.txt"), "{msg}");
    r.finish();
    assert!(
        !w.repo.join(".git/approbo/approved.json").exists()
            || w.read(".git/approbo/approved.json").trim() == "{}"
    );
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.hunks("a.txt"), 2);
    // A submitted review's decisions aren't restored as a draft.
    assert_eq!(s.decision("a.txt", 0), "pending");
    assert_eq!(s.decision("a.txt", 1), "pending");
    r.quit();
    r.finish();
}

#[test]
fn comments_and_questions_keep_the_hunk_in_review() {
    let w = World::with("plain-comment", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.decide("comment", "a.txt", 0, "rename this");
    r.decide("ask", "a.txt", 1, "why last?");
    let msg = r.submit().unwrap();
    assert!(
        msg.contains("rename this") && msg.contains("why last?"),
        "{msg}"
    );
    r.finish();
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().hunks("a.txt"), 2);
    r.quit();
    r.finish();
}

#[test]
fn a_general_note_alone_is_sent() {
    let w = World::with("plain-general", &[("a.txt", "a\n")]);
    w.write("a.txt", "a2\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "general", "note": "also update the changelog" }));
    let msg = r.submit().expect("the general note is feedback");
    assert!(msg.contains("also update the changelog"), "{msg}");
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn feedback_quotes_code_that_contains_a_fence() {
    let w = World::with("plain-fence", &[("README.md", "# t\n")]);
    w.write("README.md", "# t\n```sh\nrm -rf /\n```\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.reject("README.md", 0, "not this command");
    let msg = r.submit().unwrap();
    // The quoted diff must not end the message's own code block early.
    assert!(msg.contains("````diff\n"), "{msg}");
    assert!(msg.contains("\n````\n"), "{msg}");
    assert!(msg.contains("not this command"), "{msg}");
    r.finish();
}

#[test]
fn approving_everything_under_a_pathspec_keeps_other_files_in_review() {
    let w = World::with(
        "plain-pathspec-rest",
        &[("src/a.rs", "a\n"), ("docs/b.md", "b\n")],
    );
    w.write("src/a.rs", "a2\n");
    w.write("docs/b.md", "b2\n");
    let mut r = w.review(&["--", "src"]);
    assert_eq!(r.open().unwrap().files(), ["src/a.rs"]);
    r.approve_all();
    r.submit();
    r.finish();
    // docs/ was never shown, so it was never approved.
    let mut r = w.review(&[]);
    let s = r
        .open()
        .expect("the unreviewed docs/ change must stay in review");
    assert_eq!(s.files(), ["docs/b.md"]);
    assert_eq!(s.changes("docs/b.md"), ["-b", "+b2"]);
    r.quit();
    r.finish();
}

#[test]
fn a_pathspec_is_relative_to_the_current_directory() {
    let w = World::with(
        "plain-pathspec-cwd",
        &[
            ("src/a.rs", "a\n"),
            ("docs/b.md", "b\n"),
            ("top.txt", "t\n"),
        ],
    );
    w.write("src/a.rs", "a2\n");
    w.write("docs/b.md", "b2\n");
    w.write("top.txt", "t2\n");
    let mut c = w.approbo(&["--", "."]);
    c.current_dir(w.repo.join("src"));
    let mut r = Review::start(&w, c, None);
    assert_eq!(r.open().unwrap().files(), ["src/a.rs"]);
    r.quit();
    r.finish();
    // Without a pathspec, a subdirectory still reviews the whole repository.
    let mut c = w.approbo(&[]);
    c.current_dir(w.repo.join("docs"));
    let mut r = Review::start(&w, c, None);
    assert_eq!(
        r.open().unwrap().files(),
        ["docs/b.md", "src/a.rs", "top.txt"]
    );
    r.quit();
    r.finish();
}

#[test]
fn a_range_review_records_no_approvals() {
    let w = World::with("plain-range", &[("a.txt", "a\n")]);
    w.write("a.txt", "a2\n");
    w.commit_all("agent");
    w.write("a.txt", "a3\n");
    let mut r = w.review(&["HEAD~1.."]);
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["-a", "+a2"]);
    r.approve_all();
    r.submit();
    r.finish();
    // The working tree's change is still unreviewed.
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().changes("a.txt"), ["-a2", "+a3"]);
    r.quit();
    r.finish();
}

#[test]
fn staged_shows_only_the_index() {
    let w = World::with("plain-staged-only", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    w.git(&["add", "a.txt"]);
    w.write("a.txt", "one\ntwo\nthree\n");
    w.write("b.txt", "untracked\n");
    let mut r = w.review(&["--staged"]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.changes("a.txt"), ["+two"]);
    r.quit();
    r.finish();
}

#[test]
fn a_draft_for_one_source_does_not_leak_into_another() {
    let w = World::with("plain-draft-source", &[("a.txt", "one\n")]);
    w.write("a.txt", "one\ntwo\n");
    w.git(&["add", "a.txt"]);
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.reject("a.txt", 0, "worktree draft");
    r.quit();
    r.finish();
    let mut r = w.review(&["--staged"]);
    assert_eq!(r.open().unwrap().decision("a.txt", 0), "pending");
    r.quit();
    r.finish();
}

#[test]
fn corrupt_state_files_never_hide_changes() {
    let w = World::with("plain-corrupt", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.write("a.txt", "a2\n");
    w.write("b.txt", "b2\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.submit();
    r.finish();
    w.write(".git/approbo/approved.json", "{ not json");
    w.write(".git/approbo/base.json", "\0\0garbage");
    let mut r = w.review(&[]);
    let s = r
        .open()
        .expect("corrupt state must not crash or hide changes");
    // Losing the approval shows a's change again; b's is still there.
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn a_linked_worktree_has_a_review_of_its_own() {
    let w = World::with("plain-worktree", &[("a.txt", "a\n")]);
    let wt = w.root.join("wt");
    // Git can't create a worktree at a canonical Windows path (`\\?\C:\...`).
    let arg = wt.to_str().unwrap();
    let arg = arg.strip_prefix(r"\\?\").unwrap_or(arg);
    w.git(&["worktree", "add", "-q", "-b", "wt", arg]);
    std::fs::write(wt.join("a.txt"), "a in wt\n").unwrap();
    w.write("a.txt", "a in main\n");
    let mut c = w.approbo(&[]);
    c.current_dir(&wt);
    let mut r = Review::start(&w, c, None);
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["-a", "+a in wt"]);
    r.approve_all();
    r.submit();
    r.finish();
    // Approving in the linked worktree leaves the main one's change alone.
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().changes("a.txt"), ["-a", "+a in main"]);
    r.quit();
    r.finish();
}

#[test]
fn an_edited_binary_file_shows_again_after_approval() {
    let w = World::with("plain-binary-edit", &[("a.txt", "x\n")]);
    std::fs::write(w.repo.join("img.bin"), [0u8, 1, 2, 3]).unwrap();
    w.commit_all("bin");
    std::fs::write(w.repo.join("img.bin"), [0u8, 1, 2, 4]).unwrap();
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.status("img.bin"), "M");
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
    std::fs::write(w.repo.join("img.bin"), [0u8, 1, 2, 5]).unwrap();
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().files(), ["img.bin"]);
    r.quit();
    r.finish();
}

#[test]
fn a_hunk_index_out_of_range_is_an_error_not_a_crash() {
    let w = World::with("plain-bad-hunk", &[("a.txt", "a\n")]);
    w.write("a.txt", "a2\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    // Sent raw: `approve` waits for the review to sync, and the error comes first.
    r.send(json!({ "do": "approve", "file": "a.txt", "hunk": 5 }));
    let v = r.next_raw();
    assert_eq!(v["event"], "error", "{v}");
    r.quit();
    r.finish();
}

#[test]
fn base_outside_pr_is_an_error() {
    let w = World::with("base-not-pr", &[("a.txt", "a\n")]);
    w.write("a.txt", "b\n");
    let mut r = w.review(&["--base", "main"]);
    assert!(r.open().is_none(), "--base was ignored: a review opened");
    let out = r.out.take().expect("approbo exited");
    assert!(!out.status.success(), "--base was ignored");
    assert!(String::from_utf8_lossy(&out.stderr).contains("--base"));
}

#[test]
fn a_bare_review_shows_git_diff_head_and_reset_forgets_approvals() {
    let w = World::with("plain-reset", &[("a.txt", "one\n"), ("b.txt", "b\n")]);
    w.approbo_quiet(&[]);
    w.write("a.txt", "committed\n");
    w.commit_all("c2");
    w.write("b.txt", "uncommitted\n");
    // A commit made after the last review isn't shown: the old side is HEAD.
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
    // `approbo reset` forgets the approval, so b.txt shows again.
    let out = w.approbo(&["reset"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 file"));
    let mut r = w.review(&[]);
    assert_eq!(r.open().unwrap().files(), ["b.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_turn_does_not_mutate_manual_base() {
    let w = World::with("plain-hook-sep", &[("a.txt", "one\n")]);
    w.write("a.txt", "two\n");
    // Inspect and quit without submitting.
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.quit();
    r.finish();
    // User commits their own work, then runs an agent hook turn.
    w.commit_all("user commit");
    let agent = Agent::new(&w, "s1");
    agent.prompt("add b");
    agent.edit("b.txt", "b\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
    // Manual `approbo` is completely separate from hook approvals, so `b.txt` is
    // still an uncommitted file in the working tree.
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn split_hunk_and_suggest_edit_end_to_end_leave_files_untouched() {
    let old = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let new = "one\nTWO\nthree\nfour\nfive\nSIX\nseven\n";
    let w = World::with("plain-surgical", &[("a.txt", old)]);
    w.write("a.txt", new);

    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert_eq!(s.hunks("a.txt"), 1);
    assert_eq!(s.file("a.txt")["hunks"][0]["can_split"], true);

    // Split the multi-change hunk into 2, approve the first half, attach a suggested edit to the second.
    r.send(serde_json::json!({ "do": "split", "file": "a.txt", "hunk": 0 }));
    r.approve("a.txt", 0);
    r.send(serde_json::json!({
        "do": "suggest_edit",
        "file": "a.txt",
        "hunk": 1,
        "edited": "four\nfive\nsix_fixed\nseven"
    }));
    r.sync();
    let msg = r.submit().unwrap();
    r.finish();

    // Feedback carries a clean Suggested edit diff block, and disk was never modified.
    assert!(msg.contains("**Suggested edit"), "{msg}");
    assert!(msg.contains("-SIX\n+six_fixed\n"), "{msg}");
    assert_eq!(std::fs::read_to_string(w.repo.join("a.txt")).unwrap(), new);

    // Reopening shows only the unapproved second half (TWO was folded into base).
    let mut r2 = w.review(&[]);
    let s2 = r2.open().unwrap();
    assert_eq!(s2.changes("a.txt"), ["-six", "+SIX"]);
    r2.quit();
    r2.finish();
}

#[test]
fn line_level_decisions_fold_approved_lines_and_report_rejected_lines() {
    let old = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let new = "one\nTWO\nthree\nfour\nfive\nSIX\nseven\n";
    let w = World::with("plain-line-decisions", &[("a.txt", old)]);
    w.write("a.txt", new);

    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    let lines = s.file("a.txt")["hunks"][0]["lines"].as_array().unwrap();
    let two_del = lines.iter().position(|l| l == "-two").unwrap();
    let two_add = lines.iter().position(|l| l == "+TWO").unwrap();
    let six_del = lines.iter().position(|l| l == "-six").unwrap();
    let six_add = lines.iter().position(|l| l == "+SIX").unwrap();

    r.send(serde_json::json!({
        "do": "approve_lines",
        "file": "a.txt",
        "hunk": 0,
        "first": two_del,
        "last": two_add
    }));
    r.send(serde_json::json!({
        "do": "reject_lines",
        "file": "a.txt",
        "hunk": 0,
        "first": six_del,
        "last": six_add,
        "note": "keep lowercase"
    }));
    r.sync();
    let msg = r.submit().unwrap();
    r.finish();

    assert!(msg.contains("**Rejected lines:**"), "{msg}");
    assert!(msg.contains("+SIX\n"), "{msg}");
    assert!(msg.contains("keep lowercase"), "{msg}");

    // Only six -> SIX remains unapproved in the next review.
    let mut r2 = w.review(&[]);
    let s2 = r2.open().unwrap();
    assert_eq!(s2.changes("a.txt"), ["-six", "+SIX"]);
    r2.quit();
    r2.finish();
}
