// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeping track of a session's approvals across turns, beyond what git records:
//! what the reviewer approved stays approved, what they rejected keeps waiting,
//! and every view of it agrees. After each turn, [`check`] compares three views
//! of the session: `approbo status` (what the agent sees), a review of the session
//! opened by hand (what the reviewer sees), and `approbo feedback` (the last
//! review's items). The scenarios then say what each view should hold.

use crate::harness::*;

/// The session as every view of it showed it, once they agreed.
struct Standing {
    status: Value,
    /// The review opened by hand, `None` when there was nothing to review.
    review: Option<Shown>,
    feedback: Value,
}

impl Standing {
    /// The files waiting for review.
    fn waiting(&self) -> Vec<String> {
        self.status["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap().to_owned())
            .collect()
    }

    fn approved(&self) -> Vec<String> {
        strings(&self.status["approved"])
    }

    /// The ids of the items on hunk `hunk` (0-based) of `path`.
    fn items_on(&self, path: &str, hunk: usize) -> Vec<String> {
        let f = self.status["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("{path} isn't waiting: {}", self.status));
        f["hunks"][hunk]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_owned())
            .collect()
    }

    fn not_addressed(&self) -> Vec<String> {
        self.status["not_addressed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The ids `approbo feedback` lists, with their status.
    fn items(&self) -> Vec<(String, String)> {
        self.feedback["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["id"].as_str().unwrap().to_owned(),
                    i["status"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn review(&self) -> &Shown {
        self.review.as_ref().expect("a review to open")
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

fn json_of(w: &World, args: &[&str]) -> Value {
    let out = w.approbo(args).output().unwrap();
    assert!(
        out.status.success(),
        "approbo {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// `@@ -a,b +c,d @@` -> the changed lines of a hunk as `approbo status` names
/// them: the new version's, or the old one's for a hunk that only removes lines.
fn changed_lines(header: &str, lines: &[Value]) -> (String, bool) {
    let nums = |side: char| -> usize {
        let part = header
            .split_whitespace()
            .find(|p| p.starts_with(side))
            .unwrap_or_else(|| panic!("no {side} side in {header}"));
        part[1..].split(',').next().unwrap().parse().unwrap()
    };
    let (mut old, mut new) = (nums('-'), nums('+'));
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    for l in lines {
        match l.as_str().unwrap().chars().next() {
            Some('+') => {
                added.push(new);
                new += 1;
            }
            Some('-') => {
                removed.push(old);
                old += 1;
            }
            _ => {
                old += 1;
                new += 1;
            }
        }
    }
    let span = |v: &[usize]| match (v.first(), v.last()) {
        (Some(a), Some(b)) if a == b => a.to_string(),
        (Some(a), Some(b)) => format!("{a}-{b}"),
        _ => String::new(),
    };
    if added.is_empty() {
        (span(&removed), true)
    } else {
        (span(&added), false)
    }
}

/// Every view of session `id` agrees: `approbo status` lists exactly the files and
/// hunks a review of the session shows, with the same items of the last review on
/// each, and the same ones not addressed; nothing is both approved and waiting;
/// and `approbo feedback` lists each item once, by a unique id.
fn check(w: &World, id: &str) -> Standing {
    let status = json_of(w, &["status", "--json", "--session", id]);
    let feedback = json_of(w, &["feedback", "--json", "--session", id]);
    // With nothing waiting, a review of the session has nothing to open.
    let review = if status["waiting"].as_array().unwrap().is_empty() {
        let out = w.approbo(&["session", id]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("no unreviewed changes"), "{err}");
        None
    } else {
        let mut r = w.review(&["session", id]);
        let review = r.open();
        if review.is_some() {
            r.quit();
        }
        r.finish();
        review
    };
    let s = Standing {
        status,
        review,
        feedback,
    };

    let waiting = s.waiting();
    for p in s.approved() {
        assert!(
            !waiting.contains(&p),
            "{p} is approved and waiting: {}",
            s.status
        );
    }
    let mut ids: Vec<String> = s.items().into_iter().map(|(id, _)| id).collect();
    assert!(ids.iter().all(|i| !i.is_empty()), "{}", s.feedback);
    let n = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), n, "repeated ids: {}", s.feedback);

    let Some(review) = &s.review else {
        assert!(waiting.is_empty(), "no review, yet waiting: {}", s.status);
        return s;
    };
    assert_eq!(review.files(), waiting, "status: {}", s.status);
    for f in s.status["waiting"].as_array().unwrap() {
        let path = f["path"].as_str().unwrap();
        let shown = review.file(path)["hunks"].as_array().unwrap();
        let listed = f["hunks"].as_array().unwrap();
        assert_eq!(shown.len(), listed.len(), "{path}: status {}", s.status);
        for (h, l) in shown.iter().zip(listed) {
            let (lines, old) = changed_lines(
                h["header"].as_str().unwrap(),
                h["lines"].as_array().unwrap(),
            );
            assert_eq!(l["lines"], lines.as_str(), "{path} {h}: status {l}");
            assert_eq!(l["old"].as_bool().unwrap_or(false), old, "{path} {h}");
        }
    }
    let mut unaddressed = Vec::new();
    for p in review.0["prior"].as_array().unwrap() {
        let pid = p["id"].as_str().unwrap();
        if p["unaddressed"] == true {
            unaddressed.push(pid.to_owned());
        }
        let on = &p["on"];
        if on.is_null() {
            continue;
        }
        let path = on[0].as_str().unwrap();
        let f = s.status["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .unwrap();
        let items = match on[1].as_u64() {
            Some(h) => &f["hunks"][h as usize]["items"],
            None => &f["items"],
        };
        assert!(
            items.as_array().unwrap().iter().any(|i| i["id"] == pid),
            "{pid} is on {on} in the review, not in status: {}",
            s.status
        );
    }
    assert_eq!(unaddressed, s.not_addressed(), "status: {}", s.status);
    s
}

fn resolve(w: &World, args: &[&str]) {
    let mut a = vec!["resolve"];
    a.extend_from_slice(args);
    a.extend_from_slice(&["--session", "s1"]);
    let out = w.approbo(&a).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn an_approved_hunk_stays_approved_when_lines_shift_above_it() {
    let w = World::with("track-shift", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "debug!")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "no debug output");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());

    let s = check(&w, "s1");
    assert_eq!(s.waiting(), ["a.txt"]);
    assert_eq!(s.review().changes("a.txt"), ["-line 10", "+debug!"]);
    assert_eq!(s.items_on("a.txt", 0), ["F1"]);
    assert_eq!(s.items(), [("F1".into(), "open".into())]);
    // The agent hasn't touched a.txt since the review.
    assert_eq!(s.not_addressed(), ["F1"]);

    // The agent adds three lines at the top, which moves everything below, and
    // fixes the rejected line, now line 13.
    let mut fixed: String = "new 1\nnew 2\nnew 3\n".into();
    fixed.push_str(&ten_with(&[(1, "first"), (10, "last")]));
    agent.edit("a.txt", &fixed);
    resolve(&w, &["F1", "--fixed", "replaced it"]);
    let s = check(&w, "s1");
    // The approved first line isn't shown again; the new lines and the fix are.
    assert_eq!(
        s.review().changes("a.txt"),
        ["+new 1", "+new 2", "+new 3", "-line 10", "+last"]
    );
    assert_eq!(s.items_on("a.txt", 1), ["F1"]);
    assert!(s.not_addressed().is_empty(), "{}", s.status);

    let mut r = agent.stop();
    let shown = r.open().unwrap();
    assert_eq!(shown.0["prior"][0]["on"], json!(["a.txt", 1]));
    r.approve_all();
    assert_eq!(r.submit(), None);
    assert_eq!(Agent::blocked(&r.finish()), None);

    let s = check(&w, "s1");
    assert!(s.waiting().is_empty());
    assert_eq!(s.approved(), ["a.txt"]);
    assert!(
        s.items().is_empty(),
        "approving everything leaves nothing open"
    );
}

#[test]
fn reverting_a_rejected_change_addresses_it() {
    let w = World::with("track-revert", &[("a.txt", &ten()), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a and b");
    agent.edit("a.txt", &ten_with(&[(10, "debug!")]));
    agent.edit("b.txt", "b2\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 0, "undo this");
    r.decide("comment", "b.txt", 0, "rename b2");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());

    // The agent undoes a.txt, as asked, and leaves b.txt alone.
    agent.edit("a.txt", &ten());
    let s = check(&w, "s1");
    assert_eq!(s.waiting(), ["b.txt"]);
    assert_eq!(s.items_on("b.txt", 0), ["F2"]);
    // a.txt changed since the review, so F1 was addressed; b.txt didn't.
    assert_eq!(s.not_addressed(), ["F2"]);
}

#[test]
fn a_rejected_hunk_the_agent_ignores_keeps_waiting_and_is_not_addressed() {
    let w = World::with("track-ignore", &[("a.txt", &ten()), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(10, "debug!")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 0, "no debug output");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());

    // The agent works on b.txt instead.
    agent.edit("b.txt", "b2\n");
    let s = check(&w, "s1");
    assert_eq!(s.waiting(), ["a.txt", "b.txt"]);
    assert_eq!(s.items_on("a.txt", 0), ["F1"]);
    assert_eq!(s.not_addressed(), ["F1"]);

    // The turn's own review shows b.txt only, and says the same about F1.
    let mut r = agent.stop();
    let shown = r.open().unwrap();
    assert_eq!(shown.files(), ["b.txt"]);
    assert_eq!(shown.0["prior"][0]["unaddressed"], true);
    r.approve_all();
    r.submit();
    r.finish();
    let s = check(&w, "s1");
    assert_eq!(s.waiting(), ["a.txt"]);
    assert_eq!(s.approved(), ["b.txt"]);
}

#[test]
fn approvals_hold_when_the_agent_commits_between_turns() {
    let w = World::with("track-commit", &[("a.txt", &ten()), ("b.txt", "b\n")]);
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

    // The agent commits everything, rejected hunk included, then fixes it.
    agent.git(&["add", "-A"]);
    agent.git(&["commit", "-qm", "wip"]);
    let s = check(&w, "s1");
    assert_eq!(s.waiting(), ["a.txt"]);
    assert_eq!(s.review().changes("a.txt"), ["-line 10", "+debug!"]);
    assert_eq!(s.approved(), ["b.txt"]);

    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let s = check(&w, "s1");
    assert_eq!(s.review().changes("a.txt"), ["-line 10", "+last"]);
    assert_eq!(
        s.review().old("a.txt"),
        ten_with(&[(1, "first")]),
        "compared with what the reviewer approved, not with the commit"
    );
    assert_eq!(s.items_on("a.txt", 0), ["F1"]);
}

/// Approve some lines of `-a -b -c +A +B +C` and reject the rest, and return the
/// session as it stands after.
fn approve_lines_of_abc(w: &World, approve: &[usize], reject: &[usize]) -> Standing {
    let agent = Agent::new(w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", "A\nB\nC\n");
    let mut r = agent.stop();
    let s = r.open().unwrap();
    assert_eq!(s.changes("a.txt"), ["-a", "-b", "-c", "+A", "+B", "+C"]);
    for &l in approve {
        r.send(json!({ "do": "approve_lines", "file": "a.txt", "hunk": 0, "first": l, "last": l }));
    }
    // One reason, on the first rejected line: each note is an item of its own.
    for (n, &l) in reject.iter().enumerate() {
        let note = if n == 0 { "not these" } else { "" };
        r.send(json!({
            "do": "reject_lines", "file": "a.txt", "hunk": 0, "first": l, "last": l,
            "note": note
        }));
    }
    r.sync();
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    check(w, "s1")
}

#[test]
fn a_partly_approved_hunk_waits_with_only_its_other_lines() {
    let w = World::with("track-lines", &[("a.txt", "a\nb\nc\n")]);
    // Approve the last pair (-c, +C), reject the rest.
    let s = approve_lines_of_abc(&w, &[2, 5], &[0, 1, 3, 4]);
    assert_eq!(s.review().old("a.txt"), "a\nb\nC\n");
    assert_eq!(s.review().changes("a.txt"), ["-a", "-b", "+A", "+B"]);
    assert_eq!(s.items_on("a.txt", 0), ["F1"]);
    assert_eq!(s.not_addressed(), ["F1"]);
}

/// Approving the first pair of a block of changed lines keeps the approved line
/// where the line it replaces was, not after the old lines kept around it.
#[test]
fn approving_the_first_pair_of_a_block_keeps_it_in_place() {
    let w = World::with("track-lines-first", &[("a.txt", "a\nb\nc\n")]);
    let s = approve_lines_of_abc(&w, &[0, 3], &[1, 2, 4, 5]);
    assert_eq!(s.review().old("a.txt"), "A\nb\nc\n");
    assert_eq!(s.review().changes("a.txt"), ["-b", "-c", "+B", "+C"]);
}

#[test]
fn ids_keep_counting_through_reviews_and_new_prompts() {
    let w = World::with("track-ids", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 0, "not first");
    r.decide("ask", "a.txt", 1, "why last?");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    let s = check(&w, "s1");
    assert_eq!(
        s.items(),
        [("F1".into(), "open".into()), ("F2".into(), "open".into())]
    );
    resolve(&w, &["F2", "--answered", "it ends the list"]);

    agent.edit("a.txt", &ten_with(&[(1, "one"), (10, "last")]));
    let mut r = agent.stop();
    let shown = r.open().unwrap();
    assert_eq!(
        shown.0["prior"][1]["reply"],
        "Agent answered: it ends the list"
    );
    r.reject("a.txt", 0, "still not it");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    let s = check(&w, "s1");
    assert_eq!(s.items(), [("F3".into(), "open".into())]);
    // The earlier review's items are gone, and their ids aren't reused.
    let out = w
        .approbo(&["resolve", "F1", "--fixed", "x", "--session", "s1"])
        .output()
        .unwrap();
    assert!(!out.status.success());

    // The reviewer approves the rest; a new prompt of theirs starts a new task,
    // and its first item still gets a new id.
    agent.edit("a.txt", &ten_with(&[(10, "last")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.approve_all();
    r.submit();
    assert_eq!(Agent::blocked(&r.finish()), None);
    agent.prompt("now b");
    agent.edit("b.txt", "b\n");
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("b.txt", 0, "no b");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    let s = check(&w, "s1");
    assert_eq!(s.items(), [("F4".into(), "open".into())]);
    assert_eq!(s.approved(), ["a.txt"]);
}

#[test]
fn a_review_by_hand_between_turns_numbers_its_items_and_shows_in_status() {
    let w = World::with("track-by-hand", &[("a.txt", &ten())]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("edit a");
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "last")]));
    let mut r = agent.stop();
    r.open().unwrap();
    r.reject("a.txt", 1, "not last");
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());
    agent.edit("a.txt", &ten_with(&[(1, "first"), (10, "end")]));
    // The agent stops without the reviewer looking; they review it later by hand.
    let mut r = agent.stop();
    r.open().unwrap();
    r.quit();
    r.finish();

    let mut r = w.review(&["session", "s1"]);
    r.open().unwrap();
    r.approve("a.txt", 0);
    r.reject("a.txt", 1, "not end either");
    let sent = r.submit().unwrap();
    r.finish();
    assert!(sent.contains("[F2]"), "{sent}");
    let s = check(&w, "s1");
    assert_eq!(s.review().changes("a.txt"), ["-line 10", "+end"]);
    assert_eq!(s.items_on("a.txt", 0), ["F2"]);
    // The agent gets it with its next prompt.
    let said = agent.prompt("continue");
    assert!(said.contains("not end either"), "{said}");
}

#[test]
fn files_the_agent_deletes_or_writes_from_the_shell_are_tracked() {
    let w = World::with("track-shell", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let agent = Agent::new(&w, "s1");
    agent.prompt("clean up");
    agent.bash("rm a.txt && echo c > c.txt", || {
        w.remove("a.txt");
        w.write("c.txt", "c\n");
    });
    let mut r = agent.stop();
    let shown = r.open().unwrap();
    assert_eq!(shown.files(), ["a.txt", "c.txt"]);
    r.reject("a.txt", 0, "keep a");
    r.approve("c.txt", 0);
    r.submit();
    assert!(Agent::blocked(&r.finish()).is_some());

    let s = check(&w, "s1");
    assert_eq!(s.waiting(), ["a.txt"]);
    assert_eq!(s.review().status("a.txt"), "D");
    assert_eq!(s.approved(), ["c.txt"]);
    assert_eq!(s.items_on("a.txt", 0), ["F1"]);

    // Restoring it from the shell addresses it and leaves nothing waiting.
    agent.bash("git checkout a.txt", || {
        w.git(&["checkout", "a.txt"]);
    });
    let s = check(&w, "s1");
    assert!(s.waiting().is_empty(), "{}", s.status);
    assert!(s.not_addressed().is_empty(), "{}", s.status);
}
