// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a session's review stands, for the agent: which of its changes the
//! reviewer has approved, which hunks are still waiting, and which of those the
//! last review said something about. `approbo status` prints it.
//!
//! Everything still waiting is the diff from each file's baseline (what the
//! reviewer last approved) to the file now, so a hunk listed here is one the
//! reviewer hasn't approved, whether they haven't looked at it yet or rejected it.
//! A review that's open but not submitted isn't reflected: the agent sees only what
//! the reviewer has sent.

use crate::diff::{FileDiff, Hunk};
use crate::followup::{self, Asked};
use crate::hook_session::{self, SessionState};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::Path;

/// A session's review, as `approbo status` reports it.
#[derive(Serialize, Debug, PartialEq)]
pub struct Status {
    pub session: String,
    /// Files with changes the reviewer hasn't approved yet.
    pub waiting: Vec<FileStatus>,
    /// Files the session changed that the reviewer approved in full, since approbo
    /// last committed for the session.
    pub approved: Vec<String>,
    /// Items of the last review that asked for a change in a file the agent
    /// hasn't changed since, whether or not the file still has something waiting.
    pub not_addressed: Vec<ItemRef>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct FileStatus {
    pub path: String,
    /// `modified`, `added`, `deleted` or `renamed`.
    pub change: &'static str,
    /// The session changed it in the turn that's running (or the last one).
    pub this_turn: bool,
    /// Items of the last review about the file as a whole.
    pub items: Vec<ItemRef>,
    pub hunks: Vec<HunkStatus>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct HunkStatus {
    /// 1-based, as `approbo note --hunk` takes it.
    pub hunk: usize,
    /// The lines of the file as it is now, or of the old version for a hunk that
    /// only removes lines (`old` is then true).
    pub lines: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub old: bool,
    /// Items of the last review that land on this hunk.
    pub items: Vec<ItemRef>,
}

/// One item of the last review, by id.
#[derive(Serialize, Debug, PartialEq)]
pub struct ItemRef {
    /// `F3`, or empty for an item from before items had ids.
    pub id: String,
    /// `reject`, `comment`, `ask`, ...
    pub kind: followup::AskKind,
    /// `open`, or what the agent recorded: `fixed`, `answered`, `declined`.
    pub status: &'static str,
    pub path: String,
}

impl ItemRef {
    fn of(a: &Asked) -> ItemRef {
        ItemRef {
            id: a.tag().unwrap_or_default(),
            kind: a.kind,
            status: a.resolution.as_ref().map_or("open", |r| r.kind.word()),
            path: a.path.clone(),
        }
    }
}

/// Where session `id`'s review stands now. `None` when there's no such session.
pub fn of_session(id: &str) -> Option<Status> {
    let loaded = hook_session::load_diffs(id, false, None);
    // Loading the diffs refreshes the display names and drops files that are
    // back to their baseline, so read the state after it.
    let state = hook_session::load(id)?;
    let (root, files) = match loaded {
        Some(l) => l,
        // Nothing waiting: name approved files from the session's repository.
        None => {
            let cwd = std::path::PathBuf::from(state.cwd.clone().unwrap_or_default());
            (crate::git::toplevel(&cwd).unwrap_or(cwd), Vec::new())
        }
    };
    Some(build(&state, &root, &files))
}

fn build(state: &SessionState, root: &Path, files: &[FileDiff]) -> Status {
    let prior = state.prior();
    let linked = followup::link(&prior, files);
    let item = |i: usize| ItemRef::of(&prior[i]);
    let waiting = files
        .iter()
        .enumerate()
        .map(|(fi, f)| FileStatus {
            path: f.path.clone(),
            change: change_word(f),
            this_turn: state
                .display_map
                .get(&f.path)
                .is_some_and(|k| state.turn_touched.contains(k)),
            items: linked.on_file(fi).map(item).collect(),
            hunks: f
                .hunks
                .iter()
                .enumerate()
                .map(|(hi, h)| {
                    let (lines, old) = hunk_lines(h);
                    HunkStatus {
                        hunk: hi + 1,
                        lines,
                        old,
                        items: linked.on_hunk(fi, hi).map(item).collect(),
                    }
                })
                .collect(),
        })
        .collect();
    let mut approved: Vec<String> = state
        .committable
        .iter()
        .filter(|k| !state.files.contains_key(*k))
        .map(|k| {
            Path::new(k)
                .strip_prefix(root)
                .map_or_else(|_| k.clone(), |r| r.to_string_lossy().replace('\\', "/"))
        })
        .collect();
    approved.sort();
    Status {
        session: state.id.clone(),
        waiting,
        approved,
        not_addressed: linked.unaddressed.iter().map(|&i| item(i)).collect(),
    }
}

fn change_word(f: &FileDiff) -> &'static str {
    match f.status {
        crate::git::Status::Modified => "modified",
        crate::git::Status::Untracked => "added",
        crate::git::Status::Deleted => "deleted",
        crate::git::Status::Renamed => "renamed",
    }
}

/// "12-18": the first to the last line the hunk adds, in the file as it is now,
/// or the first to the last it removes, in the old version, for a hunk that only
/// removes lines. Context lines don't count, so this names the lines that need a
/// look even when the hunk's own range is wider.
fn hunk_lines(h: &Hunk) -> (String, bool) {
    use crate::diff::Kind;
    let span = |nos: Vec<usize>| match (nos.iter().min(), nos.iter().max()) {
        (Some(a), Some(b)) if a == b => a.to_string(),
        (Some(a), Some(b)) => format!("{a}-{b}"),
        _ => String::new(),
    };
    let added: Vec<usize> = h
        .lines
        .iter()
        .filter(|l| l.kind == Kind::Add)
        .filter_map(|l| l.new_no)
        .collect();
    if added.is_empty() {
        let removed = h
            .lines
            .iter()
            .filter(|l| l.kind == Kind::Del)
            .filter_map(|l| l.old_no)
            .collect();
        (span(removed), true)
    } else {
        (span(added), false)
    }
}

/// `status` as `approbo status` prints it.
pub fn text(s: &Status) -> String {
    let mut out = String::new();
    let hunks: usize = s.waiting.iter().map(|f| f.hunks.len()).sum();
    if s.waiting.is_empty() {
        out.push_str("Nothing is waiting for review: the reviewer approved everything.\n");
    } else {
        let _ = writeln!(
            out,
            "Waiting for review: {hunks} {} in {} {}.",
            plural(hunks, "hunk", "hunks"),
            s.waiting.len(),
            plural(s.waiting.len(), "file", "files"),
        );
    }
    for f in &s.waiting {
        let turn = if f.this_turn {
            ", changed this turn"
        } else {
            ""
        };
        let _ = writeln!(out, "\n{} ({}{turn})", f.path, f.change);
        for i in &f.items {
            let _ = writeln!(out, "  whole file   {}", item_text(i));
        }
        for h in &f.hunks {
            let lines = if h.old {
                format!("old {}", h.lines)
            } else {
                h.lines.clone()
            };
            let place = format!("hunk {} ({lines})", h.hunk);
            if h.items.is_empty() {
                let _ = writeln!(out, "  {place}");
            }
            for (n, i) in h.items.iter().enumerate() {
                let lead = if n == 0 { place.as_str() } else { "" };
                let _ = writeln!(out, "  {lead:<22} {}", item_text(i));
            }
        }
    }
    if !s.approved.is_empty() {
        let _ = writeln!(out, "\nApproved, not committed yet:");
        for p in &s.approved {
            let _ = writeln!(out, "  {p}");
        }
    }
    if !s.not_addressed.is_empty() {
        let _ = writeln!(
            out,
            "\nNot addressed (asked for a change in a file you haven't changed since):"
        );
        for i in &s.not_addressed {
            let _ = writeln!(out, "  {} ({})", item_text(i), i.path);
        }
    }
    out
}

/// "F3 reject, open".
fn item_text(i: &ItemRef) -> String {
    let kind = serde_json::to_value(i.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if i.id.is_empty() {
        format!("{kind}, {}", i.status)
    } else {
        format!("{} {kind}, {}", i.id, i.status)
    }
}

fn plural<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 { one } else { many }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::followup::AskKind;

    #[test]
    fn prints_waiting_hunks_with_their_items() {
        let item = |id: &str, kind, status| ItemRef {
            id: id.into(),
            kind,
            status,
            path: "src/a.rs".into(),
        };
        let s = Status {
            session: "s1".into(),
            waiting: vec![FileStatus {
                path: "src/a.rs".into(),
                change: "modified",
                this_turn: true,
                items: vec![],
                hunks: vec![
                    HunkStatus {
                        hunk: 1,
                        lines: "3-5".into(),
                        old: false,
                        items: vec![
                            item("F3", AskKind::Reject, "open"),
                            item("F4", AskKind::Comment, "fixed"),
                        ],
                    },
                    HunkStatus {
                        hunk: 2,
                        lines: "9".into(),
                        old: true,
                        items: vec![],
                    },
                ],
            }],
            approved: vec!["src/b.rs".into()],
            not_addressed: vec![item("F5", AskKind::Comment, "fixed")],
        };
        let t = text(&s);
        assert!(
            t.starts_with("Waiting for review: 2 hunks in 1 file.\n"),
            "{t}"
        );
        assert!(t.contains("src/a.rs (modified, changed this turn)"), "{t}");
        assert!(
            t.contains("  hunk 1 (3-5)           F3 reject, open\n"),
            "{t}"
        );
        assert!(
            t.contains("                         F4 comment, fixed\n"),
            "{t}"
        );
        assert!(t.contains("  hunk 2 (old 9)\n"), "{t}");
        assert!(
            t.contains("Approved, not committed yet:\n  src/b.rs"),
            "{t}"
        );
        assert!(t.contains("F5 comment, fixed (src/a.rs)"), "{t}");

        let none = Status {
            session: "s1".into(),
            waiting: vec![],
            approved: vec![],
            not_addressed: vec![],
        };
        assert_eq!(
            text(&none),
            "Nothing is waiting for review: the reviewer approved everything.\n"
        );
    }
}
