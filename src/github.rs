// SPDX-License-Identifier: GPL-3.0-or-later
//! Posting a review of a pull request back to GitHub (`approbo pr N --post`):
//! each rejection, comment and question becomes a review comment on its lines,
//! and the review requests changes when anything was rejected.

use crate::diff::{Decision, FileDiff, Hunk, Kind};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Where a review goes: `owner/repo`, the pull request, and the commit reviewed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub slug: String,
    pub number: u64,
    pub commit: String,
    pub host: Option<String>,
}

/// The line a comment on lines `first..=last` of `h` anchors to: (line, side,
/// start line). New lines when there are any, else removed ones.
fn anchor(h: &Hunk, first: usize, last: usize) -> Option<(usize, &'static str, Option<usize>)> {
    let span = h.lines.get(first..=last)?;
    let new: Vec<usize> = span.iter().filter_map(|l| l.new_no).collect();
    let (nums, side) = if span.iter().any(|l| l.kind != Kind::Del) && !new.is_empty() {
        (new, "RIGHT")
    } else {
        (span.iter().filter_map(|l| l.old_no).collect(), "LEFT")
    };
    let (a, b) = (*nums.first()?, *nums.last()?);
    Some((b, side, (a != b).then_some(a)))
}

/// The changed lines of `h` (no context): its first and last as indices.
fn changed_span(h: &Hunk) -> Option<(usize, usize)> {
    let first = h
        .lines
        .iter()
        .position(|l| l.kind != Kind::Ctx && l.is_code())?;
    let last = h
        .lines
        .iter()
        .rposition(|l| l.kind != Kind::Ctx && l.is_code())?;
    Some((first, last))
}

/// Contiguous runs of rejected changed code lines, grouped by diff side (`LEFT`/`RIGHT`).
fn rejected_runs(h: &Hunk) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize, Kind)> = Vec::new();
    for (i, l) in h.lines.iter().enumerate() {
        if l.kind == Kind::Ctx || !l.is_code() || l.decision != Some(Decision::Reject) {
            continue;
        }
        match runs.last_mut() {
            Some((_, end, kind)) if *end + 1 == i && *kind == l.kind => *end = i,
            _ => runs.push((i, i, l.kind)),
        }
    }
    runs.into_iter().map(|(a, b, _)| (a, b)).collect()
}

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

fn push_body_note(body: &mut String, path: &str, header: &str, text: &str) {
    if header.is_empty() {
        body.push_str(&format!("**`{path}`**: {text}\n\n"));
    } else {
        body.push_str(&format!("**`{path}`** ({header}): {text}\n\n"));
    }
}

fn comment(path: &str, h: &Hunk, first: usize, last: usize, body: String) -> Option<Value> {
    let (line, side, start) = anchor(h, first, last)?;
    let mut c = json!({ "path": path, "line": line, "side": side, "body": body });
    if let Some(s) = start {
        c["start_line"] = json!(s);
        c["start_side"] = json!(side);
    }
    Some(c)
}

/// The review to post, as GitHub's "create a review" request body. `None` when
/// there's nothing to say (every hunk left undecided and no notes).
pub fn review(files: &[FileDiff], general: &str, target: &Target) -> Option<Value> {
    let mut comments = Vec::new();
    let mut body = String::new();
    let general = general.trim();
    if !general.is_empty() {
        body.push_str(general);
        body.push_str("\n\n");
    }
    let (mut rejected, mut approved, mut total) = (0, 0, 0);
    for f in files {
        if let Some(n) = f.file_note() {
            let what = if f.file_mode == Some(Decision::Reject) {
                "rejected"
            } else {
                "about the file"
            };
            body.push_str(&format!("**`{}`** ({what}): {n}\n\n", f.path));
        }
        let file_reject = f.file_mode == Some(Decision::Reject) && f.file_note().is_some();
        for h in &f.hunks {
            total += 1;
            let line_reject = h.decision != Decision::Reject && h.any_line_rejected();
            let note = h.note.trim();
            let text = match h.decision {
                Decision::Approve if !line_reject => {
                    approved += 1;
                    None
                }
                Decision::Reject => {
                    rejected += 1;
                    if file_reject && note.is_empty() {
                        None
                    } else if note.is_empty() {
                        Some("**Rejected.**".to_owned())
                    } else {
                        Some(format!("**Rejected:** {note}"))
                    }
                }
                _ if line_reject => {
                    rejected += 1;
                    if note.is_empty() {
                        Some("**Rejected lines.**".to_owned())
                    } else {
                        Some(format!("**Rejected lines:** {note}"))
                    }
                }
                Decision::Comment if !note.is_empty() => Some(note.to_owned()),
                Decision::Ask => Some(format!(
                    "**Question:** {}",
                    if note.is_empty() {
                        "(see the line comments)"
                    } else {
                        note
                    }
                )),
                _ => None,
            };
            if let Some(t) = text {
                let mut posted_any = false;
                if line_reject {
                    for (a, b) in rejected_runs(h) {
                        if let Some(c) = comment(&f.path, h, a, b, t.clone()) {
                            comments.push(c);
                            posted_any = true;
                        }
                    }
                } else if let Some(c) =
                    changed_span(h).and_then(|(a, b)| comment(&f.path, h, a, b, t.clone()))
                {
                    comments.push(c);
                    posted_any = true;
                }
                if !posted_any {
                    push_body_note(&mut body, &f.path, &h.header, &t);
                }
            }
            for s in &h.suggestions {
                let sug = crate::diff::format_suggested_diff(h, s);
                if sug.is_empty() {
                    continue;
                }
                let fe = fence(&sug);
                let sug_body = format!("**Suggested edit:**\n{fe}diff\n{sug}{fe}");
                let posted = s.range.or_else(|| changed_span(h)).and_then(|(a, b)| {
                    let b = b.min(h.lines.len().saturating_sub(1));
                    (a <= b)
                        .then(|| comment(&f.path, h, a, b, sug_body.clone()))
                        .flatten()
                });
                match posted {
                    Some(c) => comments.push(c),
                    None => push_body_note(&mut body, &f.path, &h.header, &sug_body),
                }
            }
            for c in h.written_comments() {
                let text = c.text.trim();
                match comment(&f.path, h, c.first, c.last, text.to_owned()) {
                    Some(posted) => comments.push(posted),
                    None => push_body_note(&mut body, &f.path, &h.header, text),
                }
            }
        }
    }
    let event = if rejected > 0 {
        "REQUEST_CHANGES"
    } else if total > 0 && approved == total {
        "APPROVE"
    } else {
        "COMMENT"
    };
    if rejected == 0 && approved == 0 && comments.is_empty() && body.is_empty() {
        return None;
    }
    body.push_str(&format!(
        "_Reviewed hunk by hunk with approbo: {approved} of {total} approved, {rejected} rejected._"
    ));
    Some(json!({
        "commit_id": target.commit,
        "event": event,
        "body": body,
        "comments": comments,
    }))
}

/// GitHub doesn't let you approve or request changes on your own pull request. When
/// `error` says that's why `review` was refused, the same review as a comment,
/// with its verdict written at the top of the body.
pub fn as_comment(review: &Value, error: &str) -> Option<Value> {
    let event = review["event"].as_str()?;
    if event == "COMMENT" || !error.to_ascii_lowercase().contains("your own pull request") {
        return None;
    }
    let verdict = if event == "REQUEST_CHANGES" {
        "Changes requested"
    } else {
        "Approved"
    };
    let mut r = review.clone();
    r["event"] = json!("COMMENT");
    r["body"] = json!(format!(
        "**{verdict}** (posted as a comment: GitHub doesn't take a verdict on your own pull request)\n\n{}",
        review["body"].as_str().unwrap_or("")
    ));
    Some(r)
}

/// The `gh api` path a review of `target` is posted to.
pub fn reviews_path(target: &Target) -> String {
    format!("repos/{}/pulls/{}/reviews", target.slug, target.number)
}

/// Post `review` with `gh api`, as a comment if GitHub won't take its verdict.
/// Returns the review's URL.
pub fn post(target: &Target, review: &Value) -> Result<String, String> {
    match send(target, review) {
        Err(e) => match as_comment(review, &e) {
            Some(r) => send(target, &r),
            None => Err(e),
        },
        ok => ok,
    }
}

fn gh_api_args(target: &Target, path: &str) -> Vec<String> {
    let mut args = vec!["api".into(), "--method".into(), "POST".into()];
    if let Some(host) = target.host.as_deref().filter(|h| !h.is_empty()) {
        args.push("--hostname".into());
        args.push(host.into());
    }
    args.push(path.into());
    args.push("--input".into());
    args.push("-".into());
    args
}

fn send(target: &Target, review: &Value) -> Result<String, String> {
    let path = reviews_path(target);
    let mut cmd = std::process::Command::new("gh");
    cmd.args(gh_api_args(target, &path));
    run_gh(cmd, &path, review.to_string().as_bytes())
}

fn run_gh(mut cmd: std::process::Command, path: &str, input: &[u8]) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("posting needs the GitHub CLI (gh): {e}"))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let (wrote, out) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(input));
        let out = child.wait_with_output();
        (writer.join(), out)
    });
    let out = out.map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "gh api {path} failed: {} {}",
            String::from_utf8_lossy(&out.stderr).trim(),
            String::from_utf8_lossy(&out.stdout).trim()
        ));
    }
    match wrote {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("gh api {path}: {e}")),
        Err(_) => return Err("writing to gh panicked".into()),
    }
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    Ok(v["html_url"].as_str().unwrap_or("").to_owned())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Keep a review that couldn't be posted in `dir`, so it isn't lost: returns the
/// file and the command that posts it.
pub fn save_unposted(
    dir: &Path,
    target: &Target,
    review: &Value,
) -> Result<(PathBuf, String), String> {
    let file = dir.join(format!("approbo-review-{}.json", target.number));
    let text = serde_json::to_string_pretty(review).map_err(|e| e.to_string())?;
    crate::store::write_atomic(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
    let host_flag = match target.host.as_deref().filter(|h| !h.is_empty()) {
        Some(h) => format!("--hostname {} ", shell_quote(h)),
        None => String::new(),
    };
    let cmd = format!(
        "gh api --method POST {host_flag}{} --input {}",
        reviews_path(target),
        shell_quote(&file.display().to_string()),
    );
    Ok((file, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{LineComment, compute_hunks, split_lines};
    use crate::git::{Mode, Status};

    fn file(path: &str, old: &str, new: &str) -> FileDiff {
        let o = split_lines(old);
        let n = split_lines(new);
        FileDiff {
            path: path.into(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        }
    }

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";
    const NEW: &str = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nm\n";

    fn target() -> Target {
        Target {
            slug: "o/r".into(),
            number: 3,
            commit: "abc".into(),
            host: None,
        }
    }

    #[test]
    fn builds_review_comments_on_the_right_lines() {
        let mut f = file("a.txt", OLD, NEW);
        f.hunks[0].decision = Decision::Reject;
        f.hunks[0].note = "keep b".into();
        // The second hunk only removes "l" (old line 12): it anchors on the left.
        f.hunks[1].decision = Decision::Ask;
        f.hunks[1].note = "why drop l?".into();
        f.hunks[1].comments.push(LineComment {
            first: 0,
            last: 1,
            text: "context".into(),
        });
        let r = review(&[f], "Nice start", &target()).unwrap();
        assert_eq!(r["event"], "REQUEST_CHANGES");
        assert_eq!(r["commit_id"], "abc");
        assert!(r["body"].as_str().unwrap().starts_with("Nice start"));
        let c = r["comments"].as_array().unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c[0]["body"], "**Rejected:** keep b");
        assert_eq!(
            (c[0]["line"].as_u64(), c[0]["side"].as_str()),
            (Some(2), Some("RIGHT"))
        );
        assert_eq!(
            (c[1]["line"].as_u64(), c[1]["side"].as_str()),
            (Some(12), Some("LEFT"))
        );
        assert_eq!(c[2]["start_line"].as_u64(), Some(9));
    }

    #[test]
    fn own_pull_request_falls_back_to_a_comment() {
        let mut f = file("a.txt", OLD, NEW);
        f.hunks[0].decision = Decision::Reject;
        let r = review(&[f], "", &target()).unwrap();
        let err =
            "gh: Unprocessable Entity (HTTP 422) Can not request changes on your own pull request";
        let c = as_comment(&r, err).unwrap();
        assert_eq!(c["event"], "COMMENT");
        assert!(
            c["body"]
                .as_str()
                .unwrap()
                .starts_with("**Changes requested**")
        );
        assert_eq!(c["comments"], r["comments"]);
        // Other errors, and comments already, aren't retried.
        assert!(as_comment(&r, "HTTP 422: Line could not be resolved").is_none());
        assert!(as_comment(&c, err).is_none());
    }

    #[test]
    fn a_review_that_fails_to_post_is_kept() {
        let dir = crate::testutil::temp_dir("unposted");
        let r = json!({ "event": "COMMENT", "body": "b", "comments": [] });
        let (file, cmd) = save_unposted(&dir, &target(), &r).unwrap();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(back, r);
        assert!(cmd.contains("repos/o/r/pulls/3/reviews"), "{cmd}");
        assert!(cmd.contains(&file.display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_approved_is_an_approval_and_nothing_is_nothing() {
        let mut f = file("a.txt", OLD, NEW);
        assert!(review(std::slice::from_ref(&f), "", &target()).is_none());
        for h in &mut f.hunks {
            h.decision = Decision::Approve;
        }
        assert_eq!(review(&[f], "", &target()).unwrap()["event"], "APPROVE");
    }

    #[test]
    fn includes_suggested_edits_and_partial_rejections() {
        let mut f = file("a.txt", "a\nb\nc\nd\ne\nf\ng\n", "a\nB\nc\nd\ne\nF\ng\n");
        let h = &mut f.hunks[0];
        let f_idx = h.lines.iter().position(|l| l.text == "F").unwrap();
        h.lines[f_idx].decision = Some(Decision::Reject);
        h.suggestions.push(crate::diff::SuggestedEdit {
            range: Some((f_idx, f_idx)),
            original: "F".into(),
            edited: "Better".into(),
        });
        let r = review(&[f], "", &target()).unwrap();
        assert_eq!(r["event"], "REQUEST_CHANGES");
        let cs = r["comments"].as_array().unwrap();
        assert!(
            cs.iter()
                .any(|c| c["body"].as_str().unwrap().contains("Suggested edit:"))
        );
        assert!(
            cs.iter()
                .any(|c| c["body"].as_str().unwrap().contains("Rejected lines."))
        );
    }

    #[test]
    fn all_approved_with_general_note_file_note_or_line_comment_still_approves() {
        let mut f = file("a.txt", OLD, NEW);
        for h in &mut f.hunks {
            h.decision = Decision::Approve;
        }
        // General note only.
        let r = review(std::slice::from_ref(&f), "LGTM!", &target()).unwrap();
        assert_eq!(r["event"], "APPROVE");
        assert!(r["body"].as_str().unwrap().starts_with("LGTM!"));

        // File note + line comment.
        f.file_mode = Some(Decision::Approve);
        f.note = "nice cleanup".into();
        f.hunks[0].comments.push(LineComment {
            first: 1,
            last: 1,
            text: "good catch".into(),
        });
        let r = review(&[f], "", &target()).unwrap();
        assert_eq!(r["event"], "APPROVE");
        assert!(r["body"].as_str().unwrap().contains("nice cleanup"));
        assert_eq!(r["comments"].as_array().unwrap().len(), 1);

        // Zero hunks with a general note must NOT become APPROVE.
        let r = review(&[], "just a note", &target()).unwrap();
        assert_eq!(r["event"], "COMMENT");
    }

    #[test]
    fn placeholder_hunk_feedback_is_written_to_review_body() {
        let placeholder_file = |path: &str, header: &str, decision: Decision, note: &str| {
            let mut h = Hunk::placeholder(header, "summary".into());
            h.decision = decision;
            h.note = note.into();
            FileDiff {
                path: path.into(),
                old_path: None,
                status: Status::Modified,
                mode: Mode::Regular,
                binary: true,
                new_exists: true,
                old_bytes: Vec::new(),
                new_bytes: Vec::new(),
                hunks: vec![h],
                hl: None,
                file_mode: None,
                old_mode: None,
                note: String::new(),
                split_ops: Vec::new(),
                old: Vec::new(),
                new: Vec::new(),
            }
        };

        // Comment-only on a placeholder hunk must still produce a review.
        let f_comment =
            placeholder_file("logo.png", "binary file", Decision::Comment, "looks crisp");
        let r = review(&[f_comment], "", &target()).unwrap();
        assert_eq!(r["event"], "COMMENT");
        let body = r["body"].as_str().unwrap();
        assert!(body.contains("logo.png"), "{body}");
        assert!(body.contains("binary file"), "{body}");
        assert!(body.contains("looks crisp"), "{body}");

        // Ask-only on a placeholder hunk must still produce a review.
        let f_ask = placeholder_file("run.sh", "mode changed", Decision::Ask, "why +x?");
        let r = review(&[f_ask], "", &target()).unwrap();
        assert_eq!(r["event"], "COMMENT");
        let body = r["body"].as_str().unwrap();
        assert!(body.contains("run.sh"), "{body}");
        assert!(body.contains("mode changed"), "{body}");
        assert!(body.contains("why +x?"), "{body}");

        // Reject on a placeholder hunk must request changes and include note in body.
        let f_reject =
            placeholder_file("empty.txt", "new empty file", Decision::Reject, "drop this");
        let r = review(&[f_reject], "", &target()).unwrap();
        assert_eq!(r["event"], "REQUEST_CHANGES");
        let body = r["body"].as_str().unwrap();
        assert!(body.contains("empty.txt"), "{body}");
        assert!(body.contains("new empty file"), "{body}");
        assert!(body.contains("drop this"), "{body}");
    }

    #[test]
    fn run_gh_returns_child_stderr_when_child_exits_early_before_draining_stdin() {
        // Large payload (> OS pipe buffer) so a synchronous write_all would hit BrokenPipe.
        let big_payload = vec![b'x'; 256 * 1024];
        #[cfg(unix)]
        let cmd = {
            let mut c = std::process::Command::new("sh");
            c.args([
                "-c",
                "echo 'Can not request changes on your own pull request' >&2; exit 1",
            ]);
            c
        };
        #[cfg(windows)]
        let cmd = {
            let mut c = std::process::Command::new("cmd");
            c.args([
                "/C",
                "echo Can not request changes on your own pull request 1>&2 & exit /B 1",
            ]);
            c
        };
        let err = run_gh(cmd, "repos/o/r/pulls/3/reviews", &big_payload).unwrap_err();
        assert!(
            err.contains("Can not request changes on your own pull request"),
            "expected stderr from child, got: {err}"
        );
    }

    #[test]
    fn non_adjacent_line_rejections_do_not_span_context_onto_right_side() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nc\nd\ne\nf\nh\n";
        let mut f = file("a.txt", old, new);
        let h = &mut f.hunks[0];
        let del_indices: Vec<usize> = h
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind == Kind::Del)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(del_indices.len(), 2);
        h.lines[del_indices[0]].decision = Some(Decision::Reject);
        h.lines[del_indices[1]].decision = Some(Decision::Reject);
        h.note = "keep both".into();

        let r = review(&[f], "", &target()).unwrap();
        assert_eq!(r["event"], "REQUEST_CHANGES");
        let cs = r["comments"].as_array().unwrap();
        assert_eq!(cs.len(), 2, "expected two separate comments: {cs:?}");
        assert_eq!(
            (
                cs[0]["line"].as_u64(),
                cs[0]["side"].as_str(),
                cs[0]["start_line"].as_u64()
            ),
            (Some(2), Some("LEFT"), None)
        );
        assert_eq!(
            (
                cs[1]["line"].as_u64(),
                cs[1]["side"].as_str(),
                cs[1]["start_line"].as_u64()
            ),
            (Some(7), Some("LEFT"), None)
        );
    }

    #[test]
    fn enterprise_host_is_passed_to_gh_api_and_retry_command() {
        let mut ghe = target();
        ghe.host = Some("ghe.example.com".into());
        let path = reviews_path(&ghe);
        let args = gh_api_args(&ghe, &path);
        assert_eq!(
            args,
            vec![
                "api",
                "--method",
                "POST",
                "--hostname",
                "ghe.example.com",
                "repos/o/r/pulls/3/reviews",
                "--input",
                "-",
            ]
        );
        let dotcom_args = gh_api_args(&target(), &path);
        assert!(!dotcom_args.contains(&"--hostname".to_owned()));

        let dir = crate::testutil::temp_dir("ghe-unposted");
        let r = json!({ "event": "COMMENT", "body": "b", "comments": [] });
        let (_file, cmd) = save_unposted(&dir, &ghe, &r).unwrap();
        assert!(cmd.contains("--hostname 'ghe.example.com'"), "{cmd}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unanchorable_line_comments_fall_back_to_body_and_suggestions_use_dynamic_fence() {
        let mut ph = Hunk::placeholder("binary file", "binary changed".into());
        ph.comments.push(LineComment {
            first: 0,
            last: 0,
            text: "please verify checksum".into(),
        });
        let f_ph = FileDiff {
            path: "blob.bin".into(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
            binary: true,
            new_exists: true,
            old_bytes: Vec::new(),
            new_bytes: Vec::new(),
            hunks: vec![ph],
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: Vec::new(),
            new: Vec::new(),
        };
        let r = review(&[f_ph], "", &target()).unwrap();
        assert_eq!(r["event"], "COMMENT");
        let body = r["body"].as_str().unwrap();
        assert!(body.contains("blob.bin"), "{body}");
        assert!(body.contains("please verify checksum"), "{body}");

        let mut f = file("doc.md", "a\nb\nc\n", "a\nB\nc\n");
        let b_idx = f.hunks[0].lines.iter().position(|l| l.text == "B").unwrap();
        f.hunks[0].suggestions.push(crate::diff::SuggestedEdit {
            range: Some((b_idx, b_idx)),
            original: "B".into(),
            edited: "```rust\nfn x() {}\n```".into(),
        });
        let r = review(&[f], "", &target()).unwrap();
        let sug_body = r["comments"][0]["body"].as_str().unwrap();
        assert!(
            sug_body.starts_with("**Suggested edit:**\n````diff\n"),
            "expected 4-backtick fence: {sug_body}"
        );
        assert!(sug_body.ends_with("\n````"), "{sug_body}");
    }

    #[test]
    fn save_unposted_escapes_single_quotes_in_retry_command() {
        let dir = crate::testutil::temp_dir("unposted-it's-quoted");
        let r = json!({ "event": "COMMENT", "body": "b", "comments": [] });
        let (file, cmd) = save_unposted(&dir, &target(), &r).unwrap();
        let expected = format!("'{}'", file.display().to_string().replace('\'', "'\\''"));
        assert!(cmd.contains(&expected), "expected {expected} in {cmd}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
