// SPDX-License-Identifier: GPL-3.0-or-later
//! The Claude Code hooks: what the Stop hook reviews after each turn, and where
//! the feedback goes.

use crate::harness::*;

#[test]
fn hook_reviews_only_the_files_the_turn_changed() {
    let w = World::with("hook-own", &[("a.txt", "a\n"), ("mine.txt", "m\n")]);
    // The user's own edit, there before the turn.
    w.write("mine.txt", "m edited by me\n");
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "a by agent\n");
    agent.edit("new.txt", "brand new\n");
    agent.says("Done.");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "new.txt"]);
    assert_eq!(s.changes("a.txt"), ["-a", "+a by agent"]);
    assert_eq!(s.0["agent_message"], "Done.");
    r.approve_all();
    assert_eq!(r.submit(), None);
    assert_eq!(Agent::blocked(&r.finish()), None);
}

#[test]
fn hook_opens_nothing_for_a_turn_that_only_chatted() {
    let w = World::with("hook-chat", &[("a.txt", "a\n")]);
    w.write("a.txt", "left over\n");
    let agent = Agent::new(&w, "s1");
    agent.prompt("explain a");
    agent.tool("Read", json!({ "file_path": w.repo.join("a.txt") }));
    agent.says("It holds a.");
    let mut r = agent.stop();
    assert!(r.open().is_none());
    assert_eq!(Agent::blocked(&r.finish()), None);
}

#[test]
fn hook_opens_nothing_without_a_turn_start() {
    let w = World::with("hook-no-start", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.edit("a.txt", "b\n");
    let mut r = agent.stop();
    assert!(r.open().is_none());
    r.finish();
}

#[test]
fn hook_keeps_the_agents_commits_in_review() {
    let w = World::with("hook-commit", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a and commit");
    agent.edit("a.txt", "a\ncommitted\n");
    agent.git(&["commit", "-qam", "agent"]);
    agent.edit("b.txt", "b\n");
    agent.git(&["add", "b.txt"]);
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    assert_eq!(s.changes("a.txt"), ["+committed"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_rejection_sends_the_agent_back_and_shows_its_fix_in_full() {
    let w = World::with("hook-reject", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "debug!")]));
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.hunks("a.txt"), 2);
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "no debug output");
    r.submit();
    let reason = Agent::blocked(&r.finish()).expect("sent back to work");
    assert!(reason.contains("no debug output"), "{reason}");

    // Same turn: the agent fixes it, and the next Stop shows what's still
    // unapproved, against the approved version.
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["-line 10", "+last"]);
    assert_eq!(s.old("a.txt"), ten_with(&[(1, "first")]));
    r.approve_all();
    assert_eq!(r.submit(), None);
    assert_eq!(Agent::blocked(&r.finish()), None);
}

#[test]
fn hook_rejected_hunk_left_alone_comes_back() {
    let w = World::with("hook-ignored", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 0, "revert this");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    // The agent edits another file and ignores the rejection.
    agent.edit("b.txt", "b2\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    // Only b changed this round, so only b is reviewed.
    assert_eq!(s.files(), ["b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
    // The session review still shows the ignored change, while manual `approbo`
    // stays separate from hook approvals.
    let mut r = w.review(&["session", "s1"]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.changes("a.txt"), ["-a", "+a2"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_approved_work_committed_next_turn_isnt_shown_again() {
    let w = World::with("hook-next-turn", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();

    agent.prompt("commit that, then add b");
    agent.git(&["commit", "-qam", "a2"]);
    agent.edit("b.txt", "b\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_unapproved_commit_stays_into_the_next_turn() {
    let w = World::with("hook-pending", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit and commit");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    agent.git(&["commit", "-qam", "agent"]);
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve("a.txt", 0);
    // The reviewer leaves hunk 1 undecided and closes without feedback.
    assert_eq!(r.submit(), None);
    r.finish();

    // A new turn: the committed, unreviewed hunk is still there.
    agent.prompt("touch a again");
    agent.edit(
        "a.txt",
        &ten_with(&[(1, "first"), (5, "five"), (10, "last")]),
    );
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(
        s.changes("a.txt"),
        ["-line 5", "+five", "-line 10", "+last"]
    );
    assert_eq!(s.old("a.txt"), ten_with(&[(1, "first")]));
    r.quit();
    r.finish();
}

#[test]
fn hook_users_commits_between_turns_are_taken_as_they_are() {
    let w = World::with("hook-user-commit", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();
    // The user commits their own work between turns.
    w.write("a.txt", "a2\nby the user\n");
    w.commit_all("mine");
    agent.prompt("edit a again");
    agent.edit("a.txt", "a2\nby the user\nby the agent\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["+by the agent"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_branch_switch_mid_turn_shows_only_the_agents_edits() {
    let w = World::with("hook-switch", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.git(&["checkout", "-qb", "feature"]);
    w.write("a.txt", "a on feature\n");
    w.write("f.txt", "feature file\n");
    w.commit_all("feature work");
    w.git(&["checkout", "-q", "main"]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("move to feature and edit b");
    agent.edit("b.txt", "b by agent\n");
    agent.git(&["checkout", "-q", "feature"]);
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.changes("b.txt"), ["-b", "+b by agent"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_merging_main_mid_turn_shows_only_the_agents_edits() {
    let w = World::with("hook-merge", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.git(&["checkout", "-qb", "feature"]);
    w.write("f.txt", "feature\n");
    w.commit_all("feature work");
    // Someone else's work lands on main after feature forked.
    w.git(&["checkout", "-q", "main"]);
    w.write("a.txt", "a on main\n");
    w.write("m.txt", "main file\n");
    w.commit_all("main work");
    w.git(&["checkout", "-q", "feature"]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("merge main and edit b");
    agent.git(&["merge", "-q", "--no-edit", "main"]);
    agent.edit("b.txt", "b by agent\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.changes("b.txt"), ["-b", "+b by agent"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_merging_main_into_unreviewed_commits_drops_what_came_in() {
    let w = World::with("hook-merge-pending", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    w.git(&["checkout", "-qb", "feature"]);
    w.git(&["checkout", "-q", "main"]);
    w.write("m.txt", "main file\n");
    w.commit_all("main work");
    // As a fetch would leave it: main's new work is on the remote.
    w.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    w.git(&["checkout", "-q", "feature"]);
    // A turn whose commit the reviewer leaves unapproved, so the base stays put.
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a and commit");
    agent.edit("a.txt", "a by agent\n");
    agent.git(&["commit", "-qam", "agent"]);
    let mut r = agent.stop();
    r.open().unwrap();
    assert_eq!(r.submit(), None);
    r.finish();
    // The next turn merges main, then edits b.
    agent.prompt("merge main and edit b");
    agent.git(&["merge", "-q", "--no-edit", "origin/main"]);
    agent.edit("b.txt", "b by agent\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_merging_the_agents_own_branch_keeps_it_in_review() {
    let w = World::with("hook-merge-own", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("work on a branch and merge it");
    agent.git(&["checkout", "-qb", "topic"]);
    agent.edit("t.txt", "topic\n");
    agent.git(&["add", "t.txt"]);
    agent.git(&["commit", "-qm", "topic"]);
    agent.git(&["checkout", "-q", "main"]);
    agent.edit("a.txt", "a by agent\n");
    agent.git(&["commit", "-qam", "main side"]);
    agent.git(&["merge", "-q", "--no-edit", "topic"]);
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "t.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_asks_for_a_commit_when_told_to() {
    let w = World::with("hook-commit-ask", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    r.submit().expect("a commit request");
    let reason = Agent::blocked(&r.finish()).unwrap();
    assert!(reason.to_lowercase().contains("commit"), "{reason}");
}

#[test]
fn hook_closed_review_can_be_finished_by_hand_and_reaches_the_session() {
    let w = World::with("hook-later", &[("a.txt", "a\n")]);
    w.write("other.txt", "not the agent's\n");
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    agent.says("Changed a.");
    let mut r = agent.stop();
    r.open().unwrap();
    r.quit();
    assert_eq!(Agent::blocked(&r.finish()), None);

    // Later, by hand: bare `approbo` does not auto-attach to the session, while
    // `approbo session s1` opens only the session's changes and delivers feedback.
    let mut r = w.review(&["session", "s1"]);
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert!(s.0["session"].as_str().is_some());
    r.reject("a.txt", 0, "use a3");
    r.submit();
    r.finish();
    // The session is still open, so the feedback waits for its next prompt.
    let printed = agent.prompt("anything new?");
    assert!(printed.contains("use a3"), "{printed}");
}

#[test]
fn hook_two_sessions_each_see_their_own_files() {
    let w = World::with("hook-two", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let one = Agent::new(&w, "one");
    let two = Agent::new(&w, "two");
    one.prompt("edit a");
    two.prompt("edit b");
    one.edit("a.txt", "a by one\n");
    two.edit("b.txt", "b by two\n");
    let mut r = one.stop();
    assert_eq!(r.open().unwrap().files(), ["a.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
    let mut r = two.stop();
    assert_eq!(r.open().unwrap().files(), ["b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_reviews_what_a_shell_command_changed() {
    let w = World::with("hook-bash", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("rename a");
    agent.git(&["mv", "a.txt", "b.txt"]);
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.status("b.txt"), "R");
    r.approve_all();
    r.submit();
    r.finish();
}

// ------------------------------------------------------------ edge cases

#[test]
fn hook_prompt_queued_mid_turn_keeps_the_turn_going() {
    let w = World::with("hook-queued", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    // The user types another message while the agent is still working.
    agent.prompt("and b too");
    agent.edit("b.txt", "b2\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "b.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_reviews_what_a_sub_agent_changed() {
    let w = World::with("hook-subagent", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("delegate");
    // In Claude Code, sub-agent Write/Edit tool calls fire PreToolUse in the
    // parent session even though they aren't logged in the parent's transcript.
    let a_full = w.repo.join("a.txt");
    let new_full = w.repo.join("new.txt");
    agent.fire_hook(
        "PreToolUse",
        json!({ "tool_name": "Write", "tool_input": { "file_path": a_full } }),
    );
    w.write("a.txt", "a by sub-agent\n");
    agent.fire_hook(
        "PreToolUse",
        json!({ "tool_name": "Write", "tool_input": { "file_path": new_full } }),
    );
    w.write("new.txt", "new by sub-agent\n");
    agent.tool("Task", json!({ "prompt": "edit a" }));
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt", "new.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_reviews_a_file_the_agent_deleted() {
    let w = World::with("hook-delete", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("remove a");
    agent.bash("rm a.txt", || w.remove("a.txt"));
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.status("a.txt"), "D");
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_change_undone_in_the_same_turn_opens_nothing() {
    let w = World::with("hook-undone", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("try something");
    agent.edit("a.txt", "a2\n");
    agent.edit("tmp.txt", "scratch\n");
    agent.edit("a.txt", "a\n");
    w.remove("tmp.txt");
    agent.tool("Bash", json!({ "command": "rm tmp.txt" }));
    let mut r = agent.stop();
    assert!(r.open().is_none());
    assert_eq!(Agent::blocked(&r.finish()), None);
}

#[test]
fn hook_reverting_a_rejected_change_lets_the_agent_stop() {
    let w = World::with("hook-revert", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 0, "undo this");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    agent.edit("a.txt", "a\n");
    let mut r = agent.stop();
    assert!(r.open().is_none(), "nothing left to review after the undo");
    assert_eq!(Agent::blocked(&r.finish()), None);
    w.approbo_quiet(&[]);
}

#[test]
fn hook_edit_to_an_approved_hunk_in_the_fix_round_shows_again() {
    let w = World::with("hook-reedit", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "not last");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    // While fixing hunk 1 the agent also changes the hunk already approved.
    agent.edit("a.txt", &ten_with(&[(1, "FIRST!"), (10, "end")]));
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(
        s.changes("a.txt"),
        ["-first", "+FIRST!", "-line 10", "+end"]
    );
    r.quit();
    r.finish();
}

#[test]
fn hook_comments_and_questions_send_the_agent_back() {
    let w = World::with("hook-ask", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.decide("comment", "a.txt", 0, "name it better");
    r.decide("ask", "a.txt", 1, "is last needed?");
    r.submit();
    let reason = Agent::blocked(&r.finish()).expect("feedback to act on");
    assert!(reason.contains("name it better"), "{reason}");
    assert!(reason.contains("is last needed?"), "{reason}");
}

#[test]
fn hook_feedback_items_have_ids_the_agent_resolves_and_the_next_review_shows() {
    let w = World::with("hook-resolve", &[("a.txt", &ten()), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a and b");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "debug!")]));
    agent.edit("b.txt", "b2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "no debug output");
    r.decide("comment", "b.txt", 0, "rename it");
    r.submit();
    let reason = Agent::blocked(&r.finish()).expect("sent back to work");
    assert!(
        reason.contains("[F1]") && reason.contains("[F2]"),
        "{reason}"
    );
    assert!(reason.contains("resolve ID --fixed"), "{reason}");

    let run = |args: &[&str]| {
        let out = w.approbo(args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        (out.status.success(), text)
    };
    let (ok, said) = run(&["resolve", "F1", "--fixed", "replaced it", "--session", "s1"]);
    assert!(ok && said.contains("F1 fixed"), "{said}");
    // The agent says it fixed b.txt too, but never touches it again.
    assert!(run(&["resolve", "F2", "--fixed", "renamed", "--session", "s1"]).0);
    let (ok, said) = run(&["resolve", "F7", "--fixed", "x", "--session", "s1"]);
    assert!(!ok && said.contains("F7 isn't open"), "{said}");
    let (ok, listed) = run(&["feedback", "--session", "s1"]);
    assert!(ok, "{listed}");
    assert!(
        listed.contains("F1   fixed") && listed.contains("↳ renamed"),
        "{listed}"
    );

    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = agent.stop();
    let s = r.open().unwrap();
    let prior = s.0["prior"].as_array().unwrap();
    assert_eq!(prior[0]["text"], "F1 You rejected: no debug output");
    assert_eq!(prior[0]["reply"], "Agent fixed it: replaced it");
    assert_eq!(prior[0]["unaddressed"], false);
    // Its file says otherwise, so the claimed fix is still not addressed.
    assert_eq!(prior[1]["reply"], "Agent fixed it: renamed");
    assert_eq!(prior[1]["unaddressed"], true);
    r.reject("a.txt", 0, "still not right");
    r.submit();
    // The next review's items carry on from F3: ids are never reused.
    let reason = Agent::blocked(&r.finish()).expect("sent back again");
    assert!(
        reason.contains("[F3]") && !reason.contains("[F1]"),
        "{reason}"
    );
}

#[test]
fn hook_status_tells_the_agent_what_is_approved_and_what_waits() {
    let w = World::with("hook-status", &[("a.txt", &ten()), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a and b");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "debug!")]));
    agent.edit("b.txt", "b2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "no debug output");
    r.approve("b.txt", 0);
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());

    let status = || {
        let out = w
            .approbo(&["status", "--json", "--session", "s1"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let s = status();
    // Only the rejected hunk waits; the approved one is gone from a.txt's diff.
    let waiting = s["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{s}");
    assert_eq!(waiting[0]["path"], "a.txt");
    let hunks = waiting[0]["hunks"].as_array().unwrap();
    assert_eq!(hunks.len(), 1, "{s}");
    assert_eq!(hunks[0]["lines"], "10");
    assert_eq!(hunks[0]["items"][0]["id"], "F1");
    assert_eq!(hunks[0]["items"][0]["kind"], "reject");
    assert_eq!(hunks[0]["items"][0]["status"], "open");
    assert_eq!(s["approved"], json!(["b.txt"]));

    // Resolving shows in the status; the text form names the same things.
    let out = w
        .approbo(&["resolve", "F1", "--fixed", "removed it", "--session", "s1"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        status()["waiting"][0]["hunks"][0]["items"][0]["status"],
        "fixed"
    );
    let out = w.approbo(&["status", "--session", "s1"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("Waiting for review: 1 hunk in 1 file."),
        "{text}"
    );
    assert!(text.contains("F1 reject, fixed"), "{text}");
    assert!(
        text.contains("Approved, not committed yet:\n  b.txt"),
        "{text}"
    );
}

#[test]
fn hook_reviews_by_snapshot_when_the_transcript_is_missing() {
    let w = World::with("hook-no-transcript", &[("a.txt", "a\n")]);
    w.write("mine.txt", "user's\n");
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    std::fs::remove_file(&agent.transcript).unwrap();
    let mut r = agent.stop();
    let s = r.open().unwrap();
    // The snapshot alone still keeps the user's earlier edit out.
    assert_eq!(s.files(), ["a.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_ignores_edits_outside_the_repository() {
    let w = World::with("hook-outside", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("write a note in /tmp");
    let outside = w.root.join("outside.txt");
    std::fs::write(&outside, "x\n").unwrap();
    agent.tool("Write", json!({ "file_path": outside, "content": "x\n" }));
    let mut r = agent.stop();
    assert!(r.open().is_none());
    assert_eq!(Agent::blocked(&r.finish()), None);
}

#[test]
fn hook_does_nothing_when_disabled() {
    let w = World::with("hook-disabled", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut c = w.approbo(&["hook"]);
    c.env("APPROBO_DISABLE", "1");
    let mut r = Review::start(&w, c, Some(agent.hook_input("Stop", json!({}))));
    assert!(r.open().is_none());
    let out = r.finish();
    assert!(out.stdout.is_empty());
}

#[test]
fn hook_bad_input_never_fails_the_agent() {
    let w = World::with("hook-bad-input", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    let outside = w.root.join("not-a-repo");
    std::fs::create_dir_all(&outside).unwrap();
    for input in [
        String::new(),
        "not json".to_owned(),
        "[]".to_owned(),
        json!({ "hook_event_name": "Stop" }).to_string(),
        agent.hook_input("Stop", json!({ "session_id": 42 })),
        agent.hook_input("Stop", json!({ "cwd": outside })),
        agent.hook_input("Stop", json!({ "cwd": w.root.join("missing") })),
        agent.hook_input("UserPromptSubmit", json!({ "transcript_path": "/nope" })),
        agent.hook_input("SomethingNew", json!({})),
    ] {
        let mut r = Review::start(&w, w.approbo(&["hook"]), Some(input.clone()));
        assert!(r.open().is_none(), "{input}");
        let out = r.finish();
        assert!(out.stdout.is_empty(), "{input}");
    }
}

#[test]
fn hook_works_from_a_subdirectory() {
    let w = World::with("hook-subdir", &[("src/a.rs", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    // Claude Code started in src/.
    let sub = w.repo.join("src");
    let input = |a: &Agent, ev: &str| a.hook_input(ev, json!({ "cwd": sub, "prompt": "edit" }));
    agent.log(json!({ "type": "user", "message": { "content": "edit" } }));
    let mut r = Review::start(
        &w,
        w.approbo(&["hook"]),
        Some(input(&agent, "UserPromptSubmit")),
    );
    r.finish();
    agent.edit("src/a.rs", "a2\n");
    agent.edit("b.txt", "b2\n");
    let mut r = Review::start(&w, w.approbo(&["hook"]), Some(input(&agent, "Stop")));
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt", "src/a.rs"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_session_id_cannot_escape_approbos_directory() {
    let w = World::with("hook-session-id", &[("a.txt", "a\n")]);
    let transcript = w.root.join("evil.jsonl");
    std::fs::write(&transcript, "").unwrap();
    let agent = Agent {
        w: &w,
        id: "../../../escaped".into(),
        transcript,
        pack: None,
    };
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.quit();
    r.finish();
    for p in [
        w.repo.join("escaped.json"),
        w.repo.join(".git/escaped.json"),
        w.repo.join(".git/approbo/escaped.json"),
        w.root.join("escaped.json"),
        w.home.join("escaped"),
        w.home.join(".config/escaped"),
    ] {
        assert!(!p.exists(), "{} was written", p.display());
    }
    let sessions = w.home.join(".config/approbo/sessions");
    let state = sessions.join("escaped/state.json");
    assert!(
        state.is_file(),
        "expected sanitized session state.json at {}",
        state.display()
    );
}

#[test]
fn hook_reload_during_review_keeps_to_the_sessions_files() {
    let w = World::with("hook-reload", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    assert_eq!(r.open().unwrap().files(), ["a.txt"]);
    // The user edits another file while the review is open, and fixes a by hand.
    w.write("b.txt", "b by the user\n");
    w.write("a.txt", "a3\n");
    r.send(json!({ "do": "reload" }));
    let s = r.expect("reload");
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.changes("a.txt"), ["-a", "+a3"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_one_sessions_approval_keeps_anothers_commit_in_review() {
    let w = World::with("hook-two-commit", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let one = Agent::new(&w, "one");
    let two = Agent::new(&w, "two");
    one.prompt("edit a");
    two.prompt("edit b and commit");
    two.edit("b.txt", "b by two\n");
    two.git(&["commit", "-qm", "two", "--", "b.txt"]);
    one.edit("a.txt", "a by one\n");
    let mut r = one.stop();
    assert_eq!(r.open().unwrap().files(), ["a.txt"]);
    r.approve_all();
    r.submit();
    r.finish();
    // One approved all it was shown; two's commit was never reviewed.
    let mut r = two.stop();
    let s = r
        .open()
        .expect("two's unreviewed commit must still be reviewed");
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.changes("b.txt"), ["-b", "+b by two"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_two_sessions_in_one_file_each_see_the_file() {
    let w = World::with("hook-two-same", &[("a.txt", &ten())]);
    let one = Agent::new(&w, "one");
    let two = Agent::new(&w, "two");
    one.prompt("edit the top");
    two.prompt("edit the bottom");
    one.edit("a.txt", &ten_with(&[(1, "one was here")]));
    let both = ten_with(&[(1, "one was here"), (10, "two was here")]);
    two.edit("a.txt", &both);
    let mut r = one.stop();
    assert_eq!(r.open().unwrap().files(), ["a.txt"]);
    r.approve("a.txt", 0);
    r.submit();
    r.finish();
    let mut r = two.stop();
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["-line 10", "+two was here"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_sessionend_then_new_session_starts_clean() {
    let w = World::with("hook-end", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let one = Agent::new(&w, "one");
    one.prompt("edit a");
    one.edit("a.txt", "a2\n");
    let mut r = one.stop();
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();
    let mut r = Review::start(
        &w,
        w.approbo(&["hook"]),
        Some(one.hook_input("SessionEnd", json!({}))),
    );
    r.finish();
    let two = Agent::new(&w, "two");
    two.prompt("edit b");
    two.edit("b.txt", "b2\n");
    let mut r = two.stop();
    assert_eq!(r.open().unwrap().files(), ["b.txt"]);
    r.quit();
    r.finish();
}

#[cfg(unix)]
#[test]
fn hook_reviews_a_file_the_agent_made_executable() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::with("hook-chmod", &[("run.sh", "echo hi\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("make it runnable");
    let p = w.repo.join("run.sh");
    agent.bash("chmod +x run.sh", || {
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    });
    let mut r = agent.stop();
    let s = r.open().expect("a chmod is a change the turn made");
    assert_eq!(s.files(), ["run.sh"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_review_by_hand_shows_the_reply_of_the_turn_that_made_the_changes() {
    let w = World::with("hook-later-reply", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "b\n");
    agent.says("Changed a to b.");
    let mut r = agent.stop();
    r.open().unwrap();
    r.quit();
    r.finish();
    // A later turn that only chats.
    agent.prompt("capital of France?");
    agent.says("Paris.");
    let mut r = agent.stop();
    assert!(r.open().is_none());
    r.finish();

    let mut r = w.review(&["session", "s1"]);
    let s = r.open().unwrap();
    assert!(s.0["session"].as_str().is_some());
    assert_eq!(s.0["agent_message"], "Changed a to b.");
    r.quit();
    r.finish();
}

#[test]
fn session_list_prints_id_and_summary_table() {
    let w = World::with("session-list", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "4f2a9c1e0001");
    agent.prompt("Refill bucket by elapsed time");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.quit();
    r.finish();

    let out = w.approbo(&["session", "--list"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("ID"), "{stdout}");
    assert!(stdout.contains("SUMMARY"), "{stdout}");
    assert!(stdout.contains("4f2a9c1e"), "{stdout}");
    assert!(
        stdout.contains("Refill bucket by elapsed time (1 file)"),
        "{stdout}"
    );
}

#[test]
fn hook_tracks_edits_in_another_repository_and_across_commits() {
    let w = World::with("hook-other-a", &[("a.txt", "a\n")]);
    let other = World::with("hook-other-b", &[("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    // Session starts in `w.repo`, edits and commits in `other.repo`.
    agent.prompt("edit b in the other repo and commit");
    let b_full = other.repo.join("b.txt");
    agent.fire_hook(
        "PreToolUse",
        json!({ "tool_name": "Write", "tool_input": { "file_path": b_full } }),
    );
    other.write("b.txt", "b edited\n");
    agent.bash("git -C other commit -am agent", || {
        other.commit_all("agent commit in other repo");
    });
    let mut r = agent.stop();
    let s = r.open().expect("other-repo edit should be reviewed");
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.changes("b.txt"), ["-b", "+b edited"]);
    r.approve_all();
    r.submit();
    r.finish();
}

#[test]
fn hook_is_completely_separate_from_manual_approbo() {
    let w = World::with("hook-sep", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    r.approve_all();
    r.submit();
    r.finish();

    // Bare `approbo` is pure manual git diff: it never auto-attaches to `s1` and
    // is unaffected by hook approvals.
    let mut r = w.review(&[]);
    let s = r.open().unwrap();
    assert!(s.0["session"].is_null());
    assert_eq!(s.files(), ["a.txt"]);
    r.quit();
    r.finish();
}

#[test]
fn hook_tracks_bash_edits_in_another_repository() {
    let w = World::with("hook-bash-other-a", &[("a.txt", "a\n")]);
    let other = World::with("hook-bash-other-b", &[("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit b in the other repo via bash");
    let cmd = format!("cd {} && sed -i 's/b/b2/' b.txt", other.repo.display());
    agent.bash(&cmd, || {
        other.write("b.txt", "b2\n");
    });
    let mut r = agent.stop();
    let s = r
        .open()
        .expect("bash edit in another repository should be reviewed");
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(s.changes("b.txt"), ["-b", "+b2"]);
    r.approve_all();
    r.submit();
    r.finish();
}

/// `approbo hook --commit` for session `s1`, as the agent would run it.
fn hook_commit(w: &World, msg: &str) -> std::process::Output {
    w.approbo(&["hook", "--commit", "--session", "s1", "-m", msg])
        .output()
        .unwrap()
}

#[test]
fn hook_commit_commits_what_the_review_asked_for_once() {
    let w = World::with(
        "hook-commit-grant",
        &[("a.txt", "a\n"), ("mine.txt", "m\n")],
    );
    w.write("mine.txt", "m edited by me\n");
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a and add b");
    agent.edit("a.txt", "a2\n");
    agent.edit("b.txt", "b\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    let msg = r.submit().expect("a commit request");
    assert!(msg.contains("hook --commit --session s1 -m"), "{msg}");
    r.finish();
    let out = hook_commit(&w, "Change a and add b");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        w.git(&["log", "-1", "--format=%s"]).trim(),
        "Change a and add b"
    );
    let files = w.git(&["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(
        files.split_whitespace().collect::<Vec<_>>(),
        ["a.txt", "b.txt"]
    );
    // The user's own edit wasn't in the review, so it isn't committed.
    assert_eq!(w.git(&["status", "--porcelain"]).trim(), "M mine.txt");
    // The grant is used up.
    w.write("a.txt", "a3\n");
    let again = hook_commit(&w, "again");
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("didn't ask for a commit"));
}

#[test]
fn hook_commit_commits_the_files_as_they_are_now() {
    let w = World::with("hook-commit-changed", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    r.submit().expect("a commit request");
    r.finish();
    // The grant is a permission to commit, not a snapshot: later edits go in too.
    w.write("a.txt", "a3\n");
    assert!(hook_commit(&w, "msg").status.success());
    assert_eq!(w.git(&["show", "HEAD:a.txt"]), "a3\n");
}

#[test]
fn hook_commit_carries_files_from_earlier_reviews() {
    let w = World::with("hook-commit-carry", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    r.submit().expect("a commit request");
    r.finish();
    // No commit yet; the next turn changes b, and its review asks again.
    agent.prompt("also change b");
    agent.edit("b.txt", "b2\n");
    let mut r = agent.stop();
    assert_eq!(r.open().unwrap().files(), ["b.txt"]);
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    r.submit().expect("a commit request");
    r.finish();
    assert!(hook_commit(&w, "a and b").status.success());
    let files = w.git(&["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(
        files.split_whitespace().collect::<Vec<_>>(),
        ["a.txt", "b.txt"]
    );
    assert!(w.git(&["status", "--porcelain"]).trim().is_empty());
}

#[test]
fn hook_commit_needs_a_review_that_asked_for_it() {
    let w = World::with("hook-commit-none", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    assert_eq!(r.submit(), None);
    r.finish();
    assert!(!hook_commit(&w, "msg").status.success());
}

#[test]
fn hook_commit_with_changes_to_make_waits_for_the_next_review() {
    let w = World::with("hook-commit-later", &[("a.txt", "a\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 0, "say a3");
    r.send(json!({ "do": "commit" }));
    let msg = r.submit().unwrap();
    assert!(msg.contains("Don't commit yet"), "{msg}");
    r.finish();
    assert!(!hook_commit(&w, "msg").status.success());
    // The agent fixes it; the next review starts with the commit asked for.
    agent.edit("a.txt", "a3\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    let msg = r.submit().expect("the commit is still asked for");
    assert!(msg.contains("hook --commit --session s1"), "{msg}");
    r.finish();
    assert!(hook_commit(&w, "Say a3").status.success());
    assert_eq!(w.read("a.txt"), "a3\n");
    assert!(w.git(&["status", "--porcelain"]).trim().is_empty());
}

#[test]
fn a_new_prompt_keeps_the_commit_and_a_later_review_takes_it_back() {
    let w = World::with("hook-commit-lapse", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("change a");
    agent.edit("a.txt", "a2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    r.submit().expect("a commit request");
    r.finish();
    // The user answers a question about the commit: the grant still holds.
    agent.prompt("go ahead and commit");
    agent.edit("b.txt", "b2\n");
    // A later review that doesn't ask for a commit takes it back.
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    assert_eq!(r.submit(), None);
    r.finish();
    assert!(!hook_commit(&w, "msg").status.success());
}

/// What a pack's relay reply says the command printed, or `None` when the hook
/// let the agent run the command itself.
fn relayed(out: &str) -> Option<String> {
    let out = out.trim();
    if out.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(out).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["permissionDecision"], "deny", "{out}");
    Some(h["permissionDecisionReason"].as_str().unwrap().to_owned())
}

#[test]
fn hook_relays_notes_for_an_agent_whose_pack_says_so() {
    let w = World::with("hook-relay-note", &[("a.txt", "a\n")]);
    let agent = Agent::with_pack(&w, "s1", "codex");
    agent.prompt("change a");
    let note = |command: &str| {
        agent.fire_hook(
            "PreToolUse",
            json!({ "tool_name": "Bash", "tool_input": { "command": command } }),
        )
    };
    let out = note(r#"approbo note a.txt:1 "Why a changed" --why 'It had to.'"#);
    let said = relayed(&out).expect("the hook ran the note");
    assert!(
        said.contains("status 0") && said.contains("saved"),
        "{said}"
    );
    let notes = w.read(".git/approbo/notes.json");
    assert!(
        notes.contains("Why a changed") && notes.contains("It had to."),
        "{notes}"
    );
    assert!(notes.contains(r#""author": "Codex""#), "{notes}");
    // A failing note is relayed too, with its error, so the agent can fix it.
    let said = relayed(&note("approbo note")).unwrap();
    assert!(!said.contains("status 0"), "{said}");
    // Anything more than one approbo command runs in the agent, as it is.
    assert_eq!(relayed(&note("approbo note a.txt:1 x && echo hi")), None);
    // Claude Code's pack doesn't relay.
    let claude = Agent::new(&w, "s2");
    claude.prompt("hi");
    let out = claude.fire_hook(
        "PreToolUse",
        json!({ "tool_name": "Bash", "tool_input": { "command": "approbo note a.txt:1 x" } }),
    );
    assert_eq!(relayed(&out), None);
}

#[test]
fn hook_relays_the_commit_a_review_asked_for() {
    let w = World::with("hook-relay-commit", &[("a.txt", "a\n")]);
    let agent = Agent::with_pack(&w, "s1", "codex");
    agent.prompt("change a");
    agent.bash("apply_patch", || w.write("a.txt", "a2\n"));
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.send(json!({ "do": "commit" }));
    let msg = r.submit().expect("a commit request");
    r.finish();
    let line = msg
        .lines()
        .find(|l| l.contains(" hook --commit --session s1 -m "))
        .unwrap_or_else(|| panic!("{msg}"));
    let command = line.replace("\"MESSAGE\"", "\"Change a\"");
    let out = agent.fire_hook(
        "PreToolUse",
        json!({ "tool_name": "Bash", "tool_input": { "command": command } }),
    );
    let said = relayed(&out).expect("the hook ran the commit");
    assert!(said.contains("status 0"), "{said}");
    assert_eq!(w.git(&["log", "-1", "--format=%s"]).trim(), "Change a");
    assert_eq!(w.git(&["status", "--porcelain"]).trim(), "");
}

#[test]
fn hook_pre_stop_gate_bounces_once_and_respects_notes() {
    let w = World::with(
        "hook-gate",
        &[
            (".approbo.toml", "version = 1\n[review]\ngate = \"high\"\n"),
            (
                "src/lib.rs",
                "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[test]\nfn keeps_working() {\n    assert_eq!(add(1, 2), 3);\n}\n",
            ),
        ],
    );
    let agent = Agent::new(&w, "s1");
    agent.prompt("clean up lib.rs");
    // Remove the test without leaving an agent note.
    agent.edit(
        "src/lib.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    );

    // First Stop: pre-stop gate bounces the agent back without opening the review.
    let bounced = agent.fire_hook("Stop", json!({}));
    let reply: serde_json::Value = serde_json::from_str(&bounced).unwrap();
    assert_eq!(reply["decision"], "block", "{bounced}");
    let reason = reply["reason"].as_str().unwrap_or("");
    assert!(reason.contains("# Pre-review check"), "{reason}");
    assert!(reason.contains("test removed"), "{reason}");

    // Second Stop (even without a new edit): max bounces (1) reached, so the review opens
    // with the same file still tracked.
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["src/lib.rs"]);
    r.approve_all();
    r.submit();
    r.finish();

    // New turn: removing a test WITH a `approbo note` passes the gate immediately.
    let agent2 = Agent::new(&w, "s2");
    w.write(
        "src/lib.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[test]\nfn another() {\n    assert_eq!(add(2, 2), 4);\n}\n",
    );
    w.git(&["add", "-A"]);
    w.git(&["commit", "-qm", "add another test"]);

    agent2.prompt("move test elsewhere");
    agent2.edit(
        "src/lib.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    );
    let note_out = w.approbo_quiet(&[
        "note",
        "--file",
        "src/lib.rs",
        "Moved test into integration suite",
    ]);
    assert!(note_out.status.success());

    let mut r2 = agent2.stop();
    let s2 = r2.open().unwrap();
    assert_eq!(s2.files(), ["src/lib.rs"]);
    r2.approve_all();
    r2.submit();
    r2.finish();
}

#[test]
fn inbox_lists_switches_and_advances_across_parallel_sessions() {
    let w = World::with("inbox-multi", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let a1 = Agent::new(&w, "sess-alpha");
    a1.prompt("Update alpha");
    a1.edit("a.txt", "A\n");
    let mut r1 = a1.stop();
    r1.open().unwrap();
    r1.quit();
    r1.finish();

    let a2 = Agent::new(&w, "sess-beta");
    a2.prompt("Update beta");
    a2.edit("b.txt", "B\n");
    let mut r2 = a2.stop();
    r2.open().unwrap();
    r2.quit();
    r2.finish();

    // `approbo inbox --list` lists both pending sessions.
    let list = w.approbo(&["inbox", "--list"]).output().unwrap();
    assert!(list.status.success(), "{list:?}");
    let table = String::from_utf8_lossy(&list.stdout);
    assert!(table.contains("Update alpha"), "{table}");
    assert!(table.contains("Update beta"), "{table}");

    // Opening `approbo inbox` loads one, switches to the other, and auto-advances on submit.
    let mut inbox = w.review(&["inbox"]);
    let open = inbox.open().unwrap();
    let items = open.0["inbox"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{}", open.0);

    inbox.send(json!({ "do": "switch", "id": "sess-alpha" }));
    let sw = inbox.expect("switched");
    assert_eq!(sw.0["inbox"]["active"], "sess-alpha");
    assert_eq!(sw.files(), ["a.txt"]);

    inbox.approve_all();
    inbox.send(json!({ "do": "submit" }));
    let sub1 = inbox.expect("submitted");
    assert_eq!(sub1.0["next"], "sess-beta");
    assert_eq!(sub1.0["inbox"]["active"], "sess-beta");
    assert_eq!(sub1.files(), ["b.txt"]);

    inbox.approve_all();
    inbox.send(json!({ "do": "submit" }));
    let sub2 = inbox.expect("submitted");
    assert!(sub2.0["next"].is_null(), "{}", sub2.0);
    assert!(sub2.0["inbox"]["items"].as_array().unwrap().is_empty());

    inbox.quit();
    inbox.finish();
}

/// RAII guard for an asynchronous `approbo hook` subprocess so a panicking test
/// kills and reaps the child instead of leaving it orphaned.
struct SpawnedHook {
    child: Option<std::process::Child>,
    stdout: Option<std::thread::JoinHandle<Vec<u8>>>,
    stderr: Option<std::thread::JoinHandle<Vec<u8>>>,
}

impl SpawnedHook {
    fn spawn(mut cmd: std::process::Command, payload: &str) -> Self {
        use std::io::{Read, Write};
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let write_res = {
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(payload.as_bytes())
        };
        let mut stdout_pipe = child.stdout.take().unwrap();
        let mut stderr_pipe = child.stderr.take().unwrap();
        let stdout = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            buf
        });
        let stderr = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buf);
            buf
        });
        let guard = Self {
            child: Some(child),
            stdout: Some(stdout),
            stderr: Some(stderr),
        };
        if let Err(e) = write_res {
            let out = guard.wait();
            panic!(
                "writing hook stdin failed ({e}); status={}; stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stderr),
            );
        }
        guard
    }

    fn wait(mut self) -> std::process::Output {
        let status = self.child.take().unwrap().wait().unwrap();
        let stdout = self.stdout.take().unwrap().join().unwrap();
        let stderr = self.stderr.take().unwrap().join().unwrap();
        std::process::Output {
            status,
            stdout,
            stderr,
        }
    }
}

impl Drop for SpawnedHook {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(h) = self.stdout.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr.take() {
            let _ = h.join();
        }
    }
}

fn spawn_inbox_stop(w: &World, a: &Agent) -> SpawnedHook {
    let mut stop_cmd = w.approbo(&["hook"]);
    stop_cmd.env("APPROBO_INBOX", "1");
    let payload = a.hook_input("Stop", json!({}));
    SpawnedHook::spawn(stop_cmd, &payload)
}

#[test]
fn hook_routes_into_running_inbox_when_enabled() {
    let w = World::with("inbox-route", &[("a.txt", "one\n")]);
    let cfg_dir = w.home.join(".config").join("approbo");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "version = 1\n\n[ui]\ninbox = true\n",
    )
    .unwrap();

    // Start `approbo inbox` first (empty, waiting for incoming turns).
    let mut inbox = w.review(&["inbox"]);
    let open = inbox.open().unwrap();
    assert!(open.0["inbox"]["items"].as_array().unwrap().is_empty());

    // Agent makes an edit and fires Stop in a background subprocess: it routes into the inbox.
    let a = Agent::new(&w, "live-sess");
    a.prompt("Rename one");
    a.edit("a.txt", "two\n");
    let hook = spawn_inbox_stop(&w, &a);

    inbox.send(
        json!({ "do": "wait_inbox", "min_items": 1, "waiting_hook": true, "timeout_ms": 10_000 }),
    );
    let upd = inbox.expect("inbox_update");
    assert_eq!(upd.0["inbox"]["active"], "live-sess");
    assert_eq!(upd.0["inbox"]["items"][0]["waiting_hook"], true);

    inbox.reject("a.txt", 0, "keep one");
    inbox.send(json!({ "do": "submit" }));
    let _ = inbox.expect("submitted");
    inbox.quit();
    inbox.finish();

    let hook_out = hook.wait();
    assert!(hook_out.status.success(), "{hook_out:?}");
    let reply: Value = serde_json::from_slice(&hook_out.stdout).unwrap();
    assert_eq!(reply["decision"], "block");
    assert!(reply["reason"].as_str().unwrap().contains("keep one"));
}

#[test]
fn inbox_closed_before_submit_ends_the_turn() {
    let w = World::with("inbox-closed", &[("a.txt", "one\n")]);
    let cfg_dir = w.home.join(".config").join("approbo");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "version = 1\n\n[ui]\ninbox = true\n",
    )
    .unwrap();

    let mut inbox = w.review(&["inbox"]);
    inbox.open().unwrap();

    let a = Agent::new(&w, "closed-sess");
    a.prompt("Rename one");
    a.edit("a.txt", "two\n");
    let hook = spawn_inbox_stop(&w, &a);

    inbox.send(
        json!({ "do": "wait_inbox", "min_items": 1, "waiting_hook": true, "timeout_ms": 10_000 }),
    );
    inbox.expect("inbox_update");
    // Close the inbox without submitting: the agent may stop.
    inbox.quit();
    inbox.finish();
    let hook_out = hook.wait();
    assert!(hook_out.status.success(), "{hook_out:?}");
    assert_eq!(Agent::blocked(&hook_out), None);

    // The next turn only chats, so its Stop has nothing to review.
    a.prompt("capital of France?");
    a.says("Paris.");
    let mut r = a.stop();
    assert!(r.open().is_none(), "the closed turn's files came back");
    r.finish();
}

#[test]
fn a_session_review_shows_only_that_sessions_notes() {
    let w = World::with("notes-per-session", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let note = |session: &str, args: &[&str]| {
        let out = w
            .approbo(&[&["note"], args].concat())
            .env("APPROBO_SESSION", session)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };

    let one = Agent::new(&w, "s1");
    one.prompt("change a");
    one.edit("a.txt", "A\n");
    note("s1", &["a.txt:1", "Uppercased a"]);
    note("s1", &["--tour", "a.txt:1", "Start with a"]);
    note("s1", &["--summary", "Uppercase a"]);

    // Another session working in the same repo writes about the same file.
    let two = Agent::new(&w, "s2");
    two.prompt("change b");
    two.edit("b.txt", "B\n");
    note("s2", &["a.txt:1", "Not this session's note"]);
    note("s2", &["--tour", "a.txt:1", "Not this session's step"]);
    note("s2", &["--summary", "Uppercase b"]);

    let mut r = one.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["a.txt"]);
    assert_eq!(s.0["notes"]["summary"], "Uppercase a");
    assert_eq!(s.0["notes"]["tour"], json!(["Start with a"]));
    assert_eq!(s.0["notes"]["on"], json!([["a.txt", "Uppercased a"]]));
    r.approve_all();
    r.submit();
    r.finish();

    // Submitting s1's review cleared only s1's notes: s2's are still there.
    let left = w.approbo(&["notes", "--json"]).output().unwrap();
    let left: Value = serde_json::from_slice(&left.stdout).unwrap();
    assert_eq!(
        left["files"][0]["annotations"][0]["summary"],
        "Not this session's note"
    );
    assert_eq!(left["tour"][0]["title"], "Not this session's step");
    assert_eq!(left["sessionSummaries"], json!({ "s2": "Uppercase b" }));
}

#[test]
fn a_note_on_an_approved_file_is_listed_and_then_cleared() {
    let w = World::with("notes-approved", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let a = Agent::new(&w, "s1");
    a.prompt("change a");
    a.edit("a.txt", "A\n");
    let mut r = a.stop();
    r.open().unwrap();
    r.approve_all();
    r.submit();
    r.finish();

    // Next turn: the agent changes b, and explains a, which is already approved.
    a.prompt("change b");
    a.edit("b.txt", "B\n");
    let out = w
        .approbo(&["note", "a.txt:1", "Uppercased for the header"])
        .env("APPROBO_SESSION", "s1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let mut r = a.stop();
    let s = r.open().unwrap();
    assert_eq!(s.files(), ["b.txt"]);
    assert_eq!(
        s.0["notes"]["others"],
        json!([["a.txt", "Uppercased for the header"]])
    );
    r.approve_all();
    r.submit();
    r.finish();

    // It was shown, so submitting cleared it like the others.
    let left = w.approbo(&["notes", "--json"]).output().unwrap();
    let left: Value = serde_json::from_slice(&left.stdout).unwrap();
    assert_eq!(left["files"], json!([]), "{left}");
}

#[test]
fn orphaned_inbox_request_falls_back_to_session_delivery() {
    let w = World::with("inbox-orphan", &[("a.txt", "one\n")]);
    let cfg_dir = w.home.join(".config").join("approbo");
    let req_dir = cfg_dir.join("inbox").join("requests");
    std::fs::create_dir_all(&req_dir).unwrap();

    let a = Agent::new(&w, "orphan-sess");
    a.prompt("Rename one");
    a.edit("a.txt", "two\n");

    // Plant an orphaned request file left behind by a killed hook process.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let req_path = req_dir.join("orphan-sess.json");
    std::fs::write(
        &req_path,
        json!({
            "id": "orphan-sess",
            "repo_root": w.repo,
            "created": now,
            "pid": u32::MAX - 1,
            "heartbeat": now,
        })
        .to_string(),
    )
    .unwrap();

    let mut inbox = w.review(&["inbox"]);
    let open = inbox.open().unwrap();
    let items = open.0["inbox"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["waiting_hook"], false);
    assert!(!req_path.exists(), "orphaned request should be cleaned up");

    inbox.reject("a.txt", 0, "fix orphan");
    inbox.send(json!({ "do": "submit" }));
    let _ = inbox.expect("submitted");
    inbox.quit();
    inbox.finish();

    let resp_path = cfg_dir
        .join("inbox")
        .join("responses")
        .join("orphan-sess.json");
    assert!(!resp_path.exists(), "must not leak response for dead hook");

    let state_path = cfg_dir
        .join("sessions")
        .join("orphan-sess")
        .join("state.json");
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(state["open"], true);
    let asked = state["asked"].as_array().unwrap();
    assert!(
        asked
            .iter()
            .any(|a| a["note"].as_str() == Some("fix orphan")),
        "finish_stop should persist asked: {state}"
    );

    // Feedback was queued via hook_session::deliver rather than silently dropped.
    let pending_path = cfg_dir
        .join("sessions")
        .join("orphan-sess")
        .join("pending.md");
    let pending = std::fs::read_to_string(&pending_path).unwrap();
    assert!(pending.contains("fix orphan"), "{pending}");
}

#[test]
fn inbox_scan_cache_invalidates_on_disk_edit_after_pre_edit() {
    let w = World::with("inbox-cache", &[("a.txt", "one\n")]);
    let mut inbox = w.review(&["inbox"]);
    let open = inbox.open().unwrap();
    assert!(open.0["inbox"]["items"].as_array().unwrap().is_empty());

    // Start a turn and fire PreToolUse(Edit) BEFORE writing the file on disk.
    let a = Agent::new(&w, "cache-sess");
    a.prompt("Edit a.txt");
    let pre = json!({
        "hook_event_name": "PreToolUse",
        "session_id": "cache-sess",
        "cwd": w.repo,
        "transcript_path": a.transcript,
        "tool_name": "Edit",
        "tool_input": { "file_path": w.repo.join("a.txt") },
    })
    .to_string();
    let out = {
        use std::io::Write;
        let mut child = w
            .approbo(&["hook"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(pre.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    assert!(out.status.success(), "{out:?}");

    // Sync inbox while disk still matches baseline: caches `item: None`.
    inbox.send(json!({ "do": "sync" }));
    let synced = inbox.expect("synced");
    assert!(synced.0["inbox"]["items"].as_array().unwrap().is_empty());

    // Now the tool writes the file on disk without touching `state.json`.
    std::fs::write(w.repo.join("a.txt"), "two\n").unwrap();

    inbox.send(json!({ "do": "wait_inbox", "min_items": 1, "timeout_ms": 5_000 }));
    let upd = inbox.expect("inbox_update");
    let items = upd.0["inbox"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], "cache-sess");
    assert_eq!(items[0]["pending_hunks"], 1);

    inbox.quit();
    inbox.finish();
}

#[test]
fn hook_routed_submit_finalizes_state_before_reload() {
    let w = World::with("inbox-sync-stop", &[("a.txt", "one\n")]);
    let cfg_dir = w.home.join(".config").join("approbo");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "version = 1\n\n[ui]\ninbox = true\n",
    )
    .unwrap();

    let mut inbox = w.review(&["inbox"]);
    inbox.open().unwrap();

    let a = Agent::new(&w, "sync-sess");
    a.prompt("Rename one");
    a.edit("a.txt", "two\n");
    a.says("Renamed to two.");

    let hook = spawn_inbox_stop(&w, &a);

    inbox.send(
        json!({ "do": "wait_inbox", "min_items": 1, "waiting_hook": true, "timeout_ms": 10_000 }),
    );
    inbox.expect("inbox_update");

    inbox.reject("a.txt", 0, "keep one");
    inbox.send(json!({ "do": "submit" }));
    let _sub = inbox.expect("submitted");

    // Immediately after `submitted` (before quitting or waiting for the hook),
    // `state.json` must already be finalized with `asked` and `turn_to`.
    let state_path = cfg_dir
        .join("sessions")
        .join("sync-sess")
        .join("state.json");
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(state["open"], true);
    assert!(state["turn_to"].as_u64().is_some_and(|n| n > 0), "{state}");
    let asked = state["asked"].as_array().unwrap();
    assert!(
        asked.iter().any(|a| a["note"].as_str() == Some("keep one")),
        "state.asked should already be persisted on submit: {state}"
    );

    inbox.quit();
    inbox.finish();

    let hook_out = hook.wait();
    assert!(hook_out.status.success(), "{hook_out:?}");
    let reply: Value = serde_json::from_slice(&hook_out.stdout).unwrap();
    assert_eq!(reply["decision"], "block");
    assert!(reply["reason"].as_str().unwrap().contains("keep one"));
}

#[test]
fn spawned_hook_kills_subprocess_on_drop_without_wait() {
    let w = World::with("hook-raii-drop", &[("a.txt", "one\n")]);
    let cfg_dir = w.home.join(".config").join("approbo");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "version = 1\n\n[ui]\ninbox = true\n",
    )
    .unwrap();

    let mut inbox = w.review(&["inbox"]);
    inbox.open().unwrap();

    let a = Agent::new(&w, "drop-sess");
    a.prompt("Rename one");
    a.edit("a.txt", "two\n");
    let hook = spawn_inbox_stop(&w, &a);

    inbox.send(
        json!({ "do": "wait_inbox", "min_items": 1, "waiting_hook": true, "timeout_ms": 10_000 }),
    );
    inbox.expect("inbox_update");

    // Dropping the guard while the hook is still blocked on the inbox must kill
    // and reap the child immediately rather than blocking or orphaning it.
    let start = std::time::Instant::now();
    drop(hook);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "dropping SpawnedHook took too long"
    );

    inbox.quit();
    inbox.finish();
}
