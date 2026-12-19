// SPDX-License-Identifier: GPL-3.0-or-later
//! `--watch` and reloading by hand: the review follows the tree while it's open.

use crate::harness::*;

/// Drain watch-mode reloads until `wait_reload` times out, returning the settled
/// state. A write empties the file before filling it, so the first reload after
/// one can catch it in between.
fn settle_reload(r: &mut Review) -> Shown {
    let mut last = r.expect("reload");
    r.send(json!({ "do": "wait_reload", "timeout_ms": 300 }));
    loop {
        let v = r.next().unwrap();
        if v["event"] == "timeout" {
            return last;
        }
        assert_eq!(v["event"], "reload", "{v}");
        last = Shown(v);
    }
}

#[test]
fn watch_picks_up_new_changes_and_keeps_decisions() {
    let w = World::with("watch-basic", &[("a.txt", &ten())]);
    w.write("a.txt", &ten_with(&[(1, "first")]));
    let mut r = w.review(&["--watch"]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    r.approve("a.txt", 0);
    // The agent keeps working while the review is open.
    w.write("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    w.write("b.txt", "b\n");
    let s = settle_reload(&mut r);
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    assert_eq!(s.hunks("a.txt"), 2);
    assert_eq!(s.decision("a.txt", 0), "approve");
    assert_eq!(s.decision("a.txt", 1), "pending");
    // Editing a decided hunk clears its decision.
    w.write("a.txt", &ten_with(&[(1, "FIRST"), (10, "last")]));
    let s = settle_reload(&mut r);
    assert_eq!(s.decision("a.txt", 0), "pending");
    assert_eq!(s.changes("a.txt")[..2], ["-line 1", "+FIRST"]);
    r.approve_all();
    r.submit();
    r.finish();
    w.approbo_quiet(&[]);
}

#[test]
fn watch_starts_empty_and_waits() {
    let w = World::with("watch-empty", &[("a.txt", "a\n")]);
    let mut r = w.review(&["--watch"]);
    let s = r.open().unwrap();
    assert!(s.files().is_empty());
    w.write("a.txt", "a2\n");
    let s = settle_reload(&mut r);
    assert_eq!(s.changes("a.txt"), ["-a", "+a2"]);
    r.quit();
    r.finish();
}

#[test]
fn watch_ignores_staging_and_drops_committed_files() {
    let w = World::with("watch-git", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.write("a.txt", "a2\n");
    w.write("b.txt", "b2\n");
    let mut r = w.review(&["--watch"]);
    r.open().unwrap();
    w.git(&["add", "a.txt"]);
    r.send(json!({ "do": "wait_reload", "timeout_ms": 400 }));
    let s = r.expect("timeout");
    assert_eq!(s.changes("a.txt"), ["-a", "+a2"]);
    w.git(&["commit", "-qm", "agent"]);
    let s = r.expect("reload");
    assert_eq!(s.files(), ["b.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn watch_drops_files_that_go_back_to_the_base() {
    let w = World::with("watch-revert", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.write("a.txt", "a2\n");
    w.write("b.txt", "b2\n");
    let mut r = w.review(&["--watch"]);
    assert_eq!(r.open().unwrap().files(), ["a.txt", "b.txt"]);
    w.write("a.txt", "a\n");
    let s = settle_reload(&mut r);
    assert_eq!(s.files(), ["b.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn reload_by_hand_reads_the_tree_again() {
    let w = World::with("watch-manual", &[("a.txt", "a\n")]);
    w.write("a.txt", "a2\n");
    // Without --watch, the review only reloads when asked.
    let mut r = w.review(&[]);
    r.open().unwrap();
    w.write("a.txt", "a3\n");
    r.send(json!({ "do": "reload" }));
    let s = r.expect("reload");
    assert_eq!(s.changes("a.txt"), ["-a", "+a3"]);
    r.quit();
    r.finish();
}

#[test]
fn watch_shows_a_file_deleted_while_open() {
    let w = World::with("watch-delete", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.write("a.txt", "a2\n");
    let mut r = w.review(&["--watch"]);
    r.open().unwrap();
    w.remove("b.txt");
    let s = r.expect("reload");
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    assert_eq!(s.status("b.txt"), "D");
    r.quit();
    r.finish();
}

#[test]
fn watch_ignores_ignored_files() {
    let w = World::with(
        "watch-ignored",
        &[(".gitignore", "*.log\n"), ("a.txt", "a\n")],
    );
    w.write("a.txt", "a2\n");
    let mut r = w.review(&["--watch"]);
    r.open().unwrap();
    w.write("build.log", "noise\n");
    r.send(json!({ "do": "wait_reload", "timeout_ms": 400 }));
    r.expect("timeout");
    r.quit();
    r.finish();
}

#[test]
fn watch_keeps_to_its_pathspec() {
    let w = World::with(
        "watch-pathspec",
        &[("src/a.rs", "a\n"), ("docs/b.md", "b\n")],
    );
    let mut r = w.review(&["--watch", "--", "src"]);
    assert!(r.open().unwrap().files().is_empty());
    w.write("docs/b.md", "b2\n");
    r.send(json!({ "do": "wait_reload", "timeout_ms": 400 }));
    assert!(r.expect("timeout").files().is_empty());
    w.write("src/a.rs", "a2\n");
    let s = r.expect("reload");
    assert_eq!(s.files(), ["src/a.rs"]);
    r.quit();
    r.finish();
}

#[test]
fn watch_keeps_notes_on_hunks_it_did_not_touch() {
    let w = World::with("watch-notes", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.write("a.txt", "a2\n");
    let mut r = w.review(&["--watch"]);
    r.open().unwrap();
    r.reject("a.txt", 0, "keep a");
    w.write("b.txt", "b2\n");
    let s = r.expect("reload");
    assert_eq!(s.decision("a.txt", 0), "reject");
    assert_eq!(s.file("a.txt")["hunks"][0]["note"], "keep a");
    let msg = r.submit().unwrap();
    assert!(msg.contains("keep a"), "{msg}");
    r.finish();
}

#[test]
fn watch_settles_on_the_last_of_quick_edits() {
    let w = World::with("watch-burst", &[("a.txt", "a\n")]);
    let mut r = w.review(&["--watch"]);
    r.open().unwrap();
    for i in 0..20 {
        w.write("a.txt", &format!("a{i}\n"));
    }
    // However many reloads the burst caused, the last one shows the last edit.
    let last = settle_reload(&mut r);
    assert_eq!(last.changes("a.txt"), ["-a", "+a19"]);
    r.quit();
    r.finish();
}

#[test]
fn watch_submitting_records_what_was_shown_not_what_came_after() {
    let w = World::with("watch-race", &[("a.txt", "a\n")]);
    w.write("a.txt", "a2\n");
    let mut r = w.review(&[]);
    r.open().unwrap();
    r.approve_all();
    // The agent changes the file after the reviewer looked, before the submit.
    w.write("a.txt", "a3 sneaky\n");
    r.submit();
    r.finish();
    let mut r = w.review(&[]);
    let s = r
        .open()
        .expect("the unseen edit must not count as approved");
    assert_eq!(s.changes("a.txt"), ["-a2", "+a3 sneaky"]);
    r.quit();
    r.finish();
}

#[test]
fn watch_follows_new_files_even_after_a_previous_session() {
    let w = World::with("watch-session", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    // A previous Claude Code session left an unreviewed edit in a.txt.
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.quit();
    r.finish();

    // `approbo --watch` without `--session` must follow newly edited files too.
    let mut r = w.review(&["--watch"]);
    assert_eq!(r.open().unwrap().files(), ["a.txt"]);
    w.write("b.txt", "b2\n");
    let s = r.expect("reload");
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    r.quit();
    r.finish();
}
