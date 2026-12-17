// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-session turn tracking, so a session only reviews what *it* changed.
//!
//! On `UserPromptSubmit` we snapshot the working tree (content hash of every file
//! that differs from verdict's base, new files included). On `Stop` we snapshot again
//! and review only files whose content changed during the turn. A session that
//! only chatted changes nothing, so it never opens a review, even if the repo has
//! unreviewed changes from someone else.
//!
//! A turn lasts from a prompt to the `Stop` that ends it. `UserPromptSubmit` also
//! fires in the middle of a turn, for prompts queued while the agent works (a
//! message typed meanwhile, a background task finishing). Those don't start a new
//! turn, or what the agent changed before them would never be reviewed.

use crate::git::{self, Status};
#[cfg(test)]
use crate::store;
#[cfg(test)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::HashSet;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
#[cfg(test)]
use std::time::{Duration, SystemTime};

/// path -> blob sha of the working-tree content, or "-" if the file is deleted. An
/// executable file's sha is followed by " x", so that making a file executable, or
/// not, changes it.
pub type Snapshot = BTreeMap<String, String>;

/// The content hash of every changed file in `repo`, as the hooks record it.
#[cfg(test)]
pub fn snapshot(repo: &Path) -> git::Result<Snapshot> {
    snapshot_and_base(repo).map(|(snap, _)| snap)
}

/// Like [`snapshot`], also returning the loaded [`crate::base::Base`] so callers
/// that need both don't load `Base` twice.
pub fn snapshot_and_base(repo: &Path) -> git::Result<(Snapshot, crate::base::Base)> {
    let base = crate::base::load(repo)?;
    let entries = base.changed(repo)?;
    let snap = snapshot_from_entries(repo, &entries)?;
    Ok((snap, base))
}

/// Build a [`Snapshot`] from already-computed [`crate::base::Base::changed`] entries.
pub fn snapshot_from_entries(repo: &Path, entries: &[git::Entry]) -> git::Result<Snapshot> {
    let mut snap = Snapshot::new();
    let mut present = Vec::new();
    for e in entries {
        if e.status == Status::Deleted || !git::on_disk(repo, &e.path) {
            snap.insert(e.path.clone(), "-".into());
        } else {
            present.push(e.path.as_str());
        }
    }
    let shas = git::hash_files(repo, &present, git::Hash::Raw)?;
    let exec_bit = git::tracks_exec_bit(repo);
    snap.extend(present.into_iter().zip(shas).map(|(p, sha)| {
        let exec = exec_bit
            && std::fs::symlink_metadata(repo.join(p))
                .is_ok_and(|m| git::worktree_mode(&m, None, exec_bit) == git::Mode::Executable);
        let sha = if exec { sha + " x" } else { sha };
        (p.to_owned(), sha)
    }));
    Ok(snap)
}

/// Files that differ now and whose content changed since `base`.
#[cfg(test)]
pub fn touched(base: &Snapshot, now: &Snapshot) -> HashSet<String> {
    now.iter()
        .filter(|(p, sha)| base.get(*p) != Some(sha))
        .map(|(p, _)| p.clone())
        .collect()
}

#[cfg(test)]
fn dir(repo: &Path) -> Option<PathBuf> {
    Some(store::dir(repo)?.join("sessions"))
}

/// A session id that's safe to use as a file name. `None` if nothing is left.
pub fn safe_id(session: &str) -> Option<String> {
    let safe: String = session
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!safe.is_empty()).then_some(safe)
}

#[cfg(test)]
fn file(repo: &Path, session: &str) -> Option<PathBuf> {
    Some(dir(repo)?.join(format!("{}.json", safe_id(session)?)))
}

/// Where a session's current turn started.
#[cfg(test)]
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Turn {
    /// The working tree when the turn started.
    pub base: Snapshot,
    /// A `Stop` hasn't ended the turn yet.
    pub open: bool,
    /// How long the transcript was when the turn started, in bytes, so its activity
    /// is read from there. `None` if unknown.
    pub transcript_at: Option<u64>,
}

#[cfg(test)]
impl Turn {
    /// A turn under way since now: `base` is the working tree, and the turn's
    /// activity is whatever `transcript` records from here on.
    pub fn open(base: Snapshot, transcript: Option<&Path>) -> Turn {
        Turn {
            base,
            open: true,
            transcript_at: transcript
                .and_then(|t| std::fs::metadata(t).ok())
                .map(|m| m.len()),
        }
    }

    /// An ended turn: the next prompt starts a new one.
    pub fn closed(base: Snapshot) -> Turn {
        Turn {
            base,
            open: false,
            transcript_at: None,
        }
    }
}

/// On a prompt: start a turn, unless one is already under way.
#[cfg(test)]
pub fn start_turn(repo: &Path, session: &str, transcript: Option<&Path>) {
    if load(repo, session).is_some_and(|t| t.open) {
        return;
    }
    if let Ok(snap) = snapshot(repo) {
        save(repo, session, &Turn::open(snap, transcript));
    }
}

/// End the session's turn, keeping the snapshot it started from.
#[cfg(test)]
pub fn end_turn(repo: &Path, session: &str) {
    if let Some(t) = load(repo, session).filter(|t| t.open) {
        save(repo, session, &Turn::closed(t.base));
    }
}

/// The turn `session` is in, as its last prompt started it, if verdict recorded one.
#[cfg(test)]
pub fn load(repo: &Path, session: &str) -> Option<Turn> {
    let text = std::fs::read_to_string(file(repo, session)?).ok()?;
    serde_json::from_str(&text)
        .ok()
        // Older versions saved the bare snapshot.
        .or_else(|| serde_json::from_str(&text).ok().map(Turn::closed))
}

/// Record the turn `session` is in. Failures are ignored: a hook must never fail.
#[cfg(test)]
pub fn save(repo: &Path, session: &str, turn: &Turn) {
    let (Some(d), Some(f)) = (dir(repo), file(repo, session)) else {
        return;
    };
    if let Ok(text) = serde_json::to_string(turn) {
        let _ = store::write_atomic(&f, text);
    }
    // Forget sessions idle for a week.
    let cutoff = SystemTime::now() - Duration::from_secs(7 * 24 * 3600);
    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < cutoff);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// What the session did this turn, read from its Claude Code transcript.
#[cfg(test)]
#[derive(Debug, PartialEq)]
pub enum Activity {
    /// Transcript missing or unreadable: rely on the snapshot alone.
    Unknown,
    /// No tool that can modify files was used (e.g. the session only chatted).
    NoEdits,
    /// Only file-editing tools with known targets: these repo-relative paths.
    Paths(HashSet<String>),
    /// Shell commands, sub-agents or other tools ran: anything may have changed.
    Any,
}

#[cfg(test)]
const PATH_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];
/// Claude Code's tools that can't change files. Any tool not listed here or in
/// [`PATH_TOOLS`] (Bash, PowerShell, sub-agents, MCP tools...) may change anything.
#[cfg(test)]
const READ_ONLY_TOOLS: &[&str] = &[
    "Read",
    "Glob",
    "Grep",
    "LS",
    "NotebookRead",
    "WebFetch",
    "WebSearch",
    "TodoWrite",
    "TodoRead",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskUpdate",
    "TaskOutput",
    "BashOutput",
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "Skill",
    "ToolSearch",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
];

/// `from` is where the turn starts in the transcript, in bytes (see
/// [`Turn::transcript_at`]). Without it, the turn starts at the last prompt.
#[cfg(test)]
pub fn turn_activity(transcript: &Path, repo: &Path, from: Option<u64>) -> Activity {
    let Ok(text) = std::fs::read_to_string(transcript) else {
        return Activity::Unknown;
    };
    // A transcript shorter than `from` was rewritten: fall back to prompts.
    let turn = from.and_then(|n| text.get(usize::try_from(n).ok()?..));
    let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let text = turn.unwrap_or(&text);
    let mut saw_prompt = turn.is_some();
    let mut opaque = false;
    let mut paths = HashSet::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("user") => {
                if turn.is_none() && is_prompt(&v) {
                    saw_prompt = true;
                    opaque = false;
                    paths.clear();
                }
            }
            Some("assistant") => {
                for b in content.as_array().into_iter().flatten() {
                    if b["type"].as_str() != Some("tool_use") {
                        continue;
                    }
                    let name = b["name"].as_str().unwrap_or("");
                    if READ_ONLY_TOOLS.contains(&name) {
                        continue;
                    }
                    if PATH_TOOLS.contains(&name) {
                        let input = &b["input"];
                        let p = input["file_path"]
                            .as_str()
                            .or(input["notebook_path"].as_str());
                        match p.map(|p| repo_path(&repo, Path::new(p))) {
                            Some(Some(rel)) => {
                                paths.insert(rel);
                            }
                            Some(None) => {}
                            None => opaque = true,
                        }
                    } else {
                        opaque = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !saw_prompt {
        Activity::Unknown
    } else if opaque {
        Activity::Any
    } else if paths.is_empty() {
        Activity::NoEdits
    } else {
        Activity::Paths(paths)
    }
}

/// `path` relative to `repo` (canonical), with `/` between its parts as git writes
/// paths; `None` when it's outside the repo. A file whose parent directories don't
/// exist yet is placed by canonicalizing its nearest existing ancestor and
/// resolving `.`/`..` components lexically on the remaining suffix, so it still
/// matches when the two are spelled differently (a symlink, or Windows' `\\?\`
/// prefix) and never allows `..` to escape `repo`.
pub fn repo_path(repo: &Path, path: &Path) -> Option<String> {
    use std::path::Component;
    let joined;
    let path = if path.is_relative() {
        joined = repo.join(path);
        joined.as_path()
    } else {
        path
    };
    let abs = if let Ok(c) = std::fs::canonicalize(path) {
        c
    } else {
        let base = path
            .ancestors()
            .find(|a| !a.as_os_str().is_empty() && a.exists())?;
        let rest = path.strip_prefix(base).ok()?;
        let mut abs = std::fs::canonicalize(base).ok()?;
        for c in rest.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !abs.pop() {
                        return None;
                    }
                }
                Component::Normal(part) => abs.push(part),
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        abs
    };
    let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let rel = abs.strip_prefix(&repo).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(part) => parts.push(part.to_string_lossy()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// The agent's final reply this turn: its text after the last tool call, reading
/// the transcript up to byte `to` (or the end). `None` if the transcript can't be
/// read or the turn has no text.
pub fn last_reply(transcript: &Path, to: Option<u64>) -> Option<String> {
    use std::io::{BufRead, BufReader, Read};
    let file = std::fs::File::open(transcript).ok()?;
    let mut reader = BufReader::new(file.take(to.unwrap_or(u64::MAX)));
    let mut buf = Vec::new();
    let mut reply: Vec<String> = Vec::new();
    while reader.read_until(b'\n', &mut buf).ok()? > 0 {
        let parsed = serde_json::from_slice::<serde_json::Value>(&buf);
        buf.clear();
        let Ok(v) = parsed else {
            continue;
        };
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("user") if is_prompt(&v) => reply.clear(),
            Some("assistant") => {
                for b in content.as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("tool_use") => reply.clear(),
                        Some("text") => {
                            if let Some(t) = b["text"].as_str().filter(|t| !t.trim().is_empty()) {
                                reply.push(t.trim().to_owned());
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    (!reply.is_empty()).then(|| reply.join("\n\n"))
}

/// The first thing the user typed in the session, on one line, to name it.
pub fn first_prompt(transcript: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(std::fs::File::open(transcript).ok()?);
    let mut line = String::new();
    while reader.read_line(&mut line).ok()? > 0 {
        let parsed = serde_json::from_str::<serde_json::Value>(&line);
        line.clear();
        let Ok(v) = parsed else {
            continue;
        };
        if v["type"].as_str() != Some("user") || !is_prompt(&v) {
            continue;
        }
        let content = &v["message"]["content"];
        let typed = match content.as_str() {
            Some(s) => s.to_owned(),
            None => content
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join(" "),
        };
        let one: String = typed.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.is_empty() {
            continue;
        }
        return Some(if one.chars().count() > 60 {
            one.chars().take(59).collect::<String>() + "…"
        } else {
            one
        });
    }
    None
}

/// A user entry that starts a turn: a typed prompt, not a tool result or an
/// injected meta message.
pub fn is_prompt(v: &serde_json::Value) -> bool {
    let content = &v["message"]["content"];
    v["isMeta"].as_bool() != Some(true)
        && (content.is_string()
            || content.as_array().is_some_and(|a| {
                a.iter()
                    .any(|b| matches!(b["type"].as_str(), Some("text" | "image")))
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, git};

    /// Paths `--stdin-paths` can't take one per line still get their own hash. Such
    /// names can't exist on Windows.
    #[cfg(unix)]
    #[test]
    fn snapshot_hashes_odd_paths() {
        let dir = testutil::repo("odd");
        let names = ["plain.txt", "two\nlines.txt", "\"quoted\".txt", "cr\r.txt"];
        for (i, n) in names.iter().enumerate() {
            std::fs::write(dir.join(n), format!("{i}\n")).unwrap();
        }
        let snap = snapshot(&dir).unwrap();
        for (i, n) in names.iter().enumerate() {
            let expect = crate::git::hash_object(&dir, format!("{i}\n").as_bytes()).unwrap();
            assert_eq!(snap.get(*n), Some(&expect), "{n:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_reply_is_the_text_after_the_last_tool_call() {
        let dir = testutil::temp_dir("reply");
        let f = dir.join("t.jsonl");
        let user = |c: &str| format!(r#"{{"type":"user","message":{{"content":{c}}}}}"#);
        let text = |t: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{t}"}}]}}}}"#
            )
        };
        let tool = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{}}]}}"#;
        std::fs::write(
            &f,
            [
                user(r#""first""#),
                text("old turn"),
                user(r#""fix the limiter""#),
                text("Looking at it."),
                tool.to_owned(),
                user(r#"[{"type":"tool_result","content":"ok"}]"#),
                text("Fixed the refill."),
                text("Left a println for now."),
            ]
            .join("\n"),
        )
        .unwrap();
        assert_eq!(
            last_reply(&f, None).as_deref(),
            Some("Fixed the refill.\n\nLeft a println for now.")
        );
        // Read up to a byte offset: the reply of the turn that ends there, not a
        // later one.
        let first = user(r#""first""#).len() + 1 + text("old turn").len() + 1;
        assert_eq!(
            last_reply(&f, Some(first as u64)).as_deref(),
            Some("old turn")
        );
        // A turn that ends on a tool call has no reply yet.
        std::fs::write(
            &f,
            [user(r#""go""#), text("On it."), tool.to_owned()].join("\n"),
        )
        .unwrap();
        assert_eq!(last_reply(&f, None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Claude Code's PowerShell tool and MCP tools can change files just as Bash
    /// can: a turn that used one is not a turn that only chatted.
    #[test]
    fn unknown_file_changing_tools_are_opaque() {
        let dir = testutil::temp_dir("activity-opaque");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let f = repo.join("t.jsonl");
        let user = |c: &str| format!(r#"{{"type":"user","message":{{"content":{c}}}}}"#);
        let tool = |name: &str, input: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"{name}","input":{input}}}]}}}}"#
            )
        };
        for (name, input) in [
            ("PowerShell", r#"{"command":"Set-Content a.txt x"}"#),
            (
                "mcp__serena__replace_symbol_body",
                r#"{"relative_path":"a.txt","body":"x"}"#,
            ),
        ] {
            std::fs::write(&f, [user(r#""go""#), tool(name, input)].join("\n")).unwrap();
            assert_eq!(turn_activity(&f, &repo, None), Activity::Any, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_turn_activity_from_transcript() {
        let dir = testutil::temp_dir("activity");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let f = repo.join("t.jsonl");
        let user = |c: &str| format!(r#"{{"type":"user","message":{{"content":{c}}}}}"#);
        let tool = |name: &str, input: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"{name}","input":{input}}}]}}}}"#
            )
        };
        // As it appears inside a JSON string: Windows paths have backslashes.
        let a = repo.join("src").join("a.rs").display().to_string();
        let a = a.replace('\\', "\\\\");
        let write = |lines: &[String]| std::fs::write(&f, lines.join("\n")).unwrap();

        // Earlier turn edited a file; this turn only chatted.
        write(&[
            user(r#""fix it""#),
            tool("Edit", &format!(r#"{{"file_path":"{a}"}}"#)),
            user(r#"[{"type":"tool_result","content":"ok"}]"#),
            user(r#""thanks, how does this work?""#),
            tool("Read", r#"{"file_path":"/x"}"#),
        ]);
        assert_eq!(turn_activity(&f, &repo, None), Activity::NoEdits);

        // This turn edited a.rs (tool results don't start a new turn).
        write(&[
            user(r#""fix it""#),
            tool("Edit", &format!(r#"{{"file_path":"{a}"}}"#)),
            user(r#"[{"type":"tool_result","content":"ok"}]"#),
            tool("Write", r#"{"file_path":"/elsewhere/x"}"#),
        ]);
        assert_eq!(
            turn_activity(&f, &repo, None),
            Activity::Paths(["src/a.rs".to_string()].into())
        );

        // A shell command makes it opaque.
        write(&[user(r#""go""#), tool("Bash", r#"{"command":"sed -i ..."}"#)]);
        assert_eq!(turn_activity(&f, &repo, None), Activity::Any);

        // Meta messages don't start turns; no prompt at all means unknown.
        write(&[
            r#"{"type":"user","isMeta":true,"message":{"content":[{"type":"text","text":"x"}]}}"#
                .into(),
        ]);
        assert_eq!(turn_activity(&f, &repo, None), Activity::Unknown);

        // From where the turn started, a prompt queued mid-turn doesn't hide what
        // came before it.
        let before = [user(r#""old turn""#), tool("Bash", r#"{"command":"x"}"#)];
        write(&before);
        let from = std::fs::metadata(&f).unwrap().len();
        let mut lines = before.to_vec();
        lines.extend([
            user(r#""fix it""#),
            tool("Edit", &format!(r#"{{"file_path":"{a}"}}"#)),
            user(r#""<task-notification>build done</task-notification>""#),
            tool("Read", r#"{"file_path":"/x"}"#),
        ]);
        write(&lines);
        assert_eq!(
            turn_activity(&f, &repo, Some(from)),
            Activity::Paths(["src/a.rs".to_string()].into())
        );
        // Without it, the queued prompt looks like the turn's start.
        assert_eq!(turn_activity(&f, &repo, None), Activity::NoEdits);
        // A rewritten transcript, shorter than the offset, falls back to prompts.
        assert_eq!(turn_activity(&f, &repo, Some(1 << 40)), Activity::NoEdits);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_turn_changes_count() {
        let dir = testutil::repo("turn-changes");
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        // Someone else's leftover change, present before the turn starts.
        std::fs::write(dir.join("a.txt"), "a changed by another session\n").unwrap();
        let base = snapshot(&dir).unwrap();
        save(&dir, "sess-1", &Turn::closed(base.clone()));
        assert_eq!(load(&dir, "sess-1").unwrap().base, base);

        // A chat-only turn: nothing touched.
        assert!(touched(&base, &snapshot(&dir).unwrap()).is_empty());

        // This turn edits b and creates c.
        std::fs::write(dir.join("b.txt"), "b edited\n").unwrap();
        std::fs::write(dir.join("c.txt"), "new\n").unwrap();
        let t = touched(&base, &snapshot(&dir).unwrap());
        let mut v: Vec<_> = t.into_iter().collect();
        v.sort();
        assert_eq!(v, ["b.txt", "c.txt"]);

        // Editing the leftover file again during the turn does count.
        std::fs::write(dir.join("a.txt"), "a edited this turn\n").unwrap();
        assert!(touched(&base, &snapshot(&dir).unwrap()).contains("a.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prompt_mid_turn_keeps_the_turns_snapshot() {
        let dir = testutil::repo("turn-queued");

        // The turn starts, then the agent writes a file.
        start_turn(&dir, "s", None);
        std::fs::write(dir.join("early.txt"), "1\n").unwrap();
        // A prompt queued mid-turn (a background task finished) changes nothing.
        start_turn(&dir, "s", None);
        std::fs::write(dir.join("late.txt"), "2\n").unwrap();
        let turn = load(&dir, "s").unwrap();
        assert!(turn.open);
        let mut t: Vec<_> = touched(&turn.base, &snapshot(&dir).unwrap())
            .into_iter()
            .collect();
        t.sort();
        assert_eq!(t, ["early.txt", "late.txt"]);

        // Once Stop ends the turn, the next prompt starts a new one.
        end_turn(&dir, "s");
        assert!(!load(&dir, "s").unwrap().open);
        start_turn(&dir, "s", None);
        let turn = load(&dir, "s").unwrap();
        assert!(turn.open);
        assert!(touched(&turn.base, &snapshot(&dir).unwrap()).is_empty());

        // A turn saved by an older version (a bare snapshot) still loads.
        let old = r#"{"x.txt":"abc"}"#;
        std::fs::write(file(&dir, "old").unwrap(), old).unwrap();
        let turn = load(&dir, "old").unwrap();
        assert_eq!(turn.base.get("x.txt").map(String::as_str), Some("abc"));
        assert!(!turn.open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repo_path_handles_missing_ancestors_and_rejects_parent_traversal() {
        let dir = testutil::temp_dir("repo-path");
        let repo = std::fs::canonicalize(&dir).unwrap();

        // Deeply nested missing subdirectories still resolve inside repo.
        assert_eq!(
            repo_path(&repo, &repo.join("a/b/c/new.rs")).as_deref(),
            Some("a/b/c/new.rs")
        );
        // `.` and internal `..` that stay inside repo normalize cleanly.
        assert_eq!(
            repo_path(&repo, &repo.join("a/b/../c/./new.rs")).as_deref(),
            Some("a/c/new.rs")
        );
        // `..` after a missing directory must never escape the repo root.
        assert_eq!(
            repo_path(&repo, &repo.join("nonexistent/../../outside.txt")),
            None
        );
        assert_eq!(repo_path(&repo, &repo.join("../outside.txt")), None);

        #[cfg(unix)]
        {
            let link_parent = testutil::temp_dir("repo-path-link");
            let link = link_parent.join("alias");
            std::os::unix::fs::symlink(&repo, &link).unwrap();
            assert_eq!(
                repo_path(&repo, &link.join("missing/dir/file.rs")).as_deref(),
                Some("missing/dir/file.rs")
            );
            assert_eq!(
                repo_path(&repo, &link.join("missing/../../escape.rs")),
                None
            );
            let _ = std::fs::remove_dir_all(&link_parent);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_prompt_streams_and_stops_at_first_prompt() {
        let dir = testutil::temp_dir("first-prompt-stream");
        let f = dir.join("t.jsonl");
        let mut bytes =
            br#"{"type":"user","message":{"content":"hello streaming world"}}"#.to_vec();
        bytes.push(b'\n');
        // Invalid UTF-8 on line 2 would fail `read_to_string`, proving we stopped after line 1.
        bytes.extend_from_slice(b"\xff\xfeinvalid\n");
        std::fs::write(&f, &bytes).unwrap();
        assert_eq!(first_prompt(&f).as_deref(), Some("hello streaming world"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_reply_streams_up_to_byte_limit_without_reading_past_to() {
        let dir = testutil::temp_dir("last-reply-stream");
        let f = dir.join("t.jsonl");
        let prefix = concat!(
            r#"{"type":"user","message":{"content":"go"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"reply before to"}]}}"#,
            "\n",
        );
        let to = prefix.len() as u64;
        let mut bytes = prefix.as_bytes().to_vec();
        // Invalid UTF-8 after `to` would fail `read_to_string`, proving `last_reply` streams with `take(to)`.
        bytes.extend_from_slice(b"\xff\xfeinvalid\n");
        std::fs::write(&f, &bytes).unwrap();
        assert_eq!(last_reply(&f, Some(to)).as_deref(), Some("reply before to"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repo_path_resolves_relative_paths_against_repo_not_cwd() {
        let dir = testutil::temp_dir("repo-path-relative");
        let repo = std::fs::canonicalize(&dir).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/existing.rs"), "fn main() {}\n").unwrap();

        assert_eq!(
            repo_path(&repo, Path::new("src/existing.rs")).as_deref(),
            Some("src/existing.rs")
        );
        assert_eq!(
            repo_path(&repo, Path::new("src/missing/new.rs")).as_deref(),
            Some("src/missing/new.rs")
        );
        assert_eq!(repo_path(&repo, Path::new("../outside.rs")), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
