// SPDX-License-Identifier: GPL-3.0-or-later
//! Unsubmitted reviews, saved as you go, so a crash, a closed window or a hook that
//! timed out doesn't lose your decisions and notes.
//!
//! Drafts live in `.git/verdict/draft.json`, one entry per file. An entry is keyed by
//! the file's path and both its versions' content, so it only comes back for exactly
//! the diff it was written for. Entries for other files are left alone, so two
//! reviews open in the same repo don't overwrite each other's drafts. Submitting, or
//! discarding the review on purpose, removes its entries.

use crate::diff::{self, Decision, FileDiff, LineComment, SuggestedEdit};
use crate::git::Source;
use crate::review::Review;
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Wait this long after the last edit before writing `draft.json`, so typing
/// doesn't hit disk on every keystroke.
const DEBOUNCE: Duration = Duration::from_millis(400);

/// Entries older than this are dropped the next time a draft is saved.
const MAX_AGE_SECS: u64 = 14 * 24 * 3600;

#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    files: BTreeMap<String, FileDraft>,
    /// General messages, keyed by the set of files they were written for.
    #[serde(default)]
    general: BTreeMap<String, Stamped>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Stamped {
    saved: u64,
    text: String,
    /// Project rules being written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rules: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct FileDraft {
    saved: u64,
    path: String,
    #[serde(
        default,
        deserialize_with = "opt_decision",
        skip_serializing_if = "Option::is_none"
    )]
    file_mode: Option<Decision>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    splits: Vec<usize>,
    hunks: Vec<HunkDraft>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct HunkDraft {
    /// Checked on restore, as a guard against a changed diff algorithm.
    header: String,
    #[serde(deserialize_with = "decision_or_pending")]
    decision: Decision,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    comments: Vec<CommentDraft>,
    #[serde(
        default,
        deserialize_with = "line_decisions_or_drop",
        skip_serializing_if = "Vec::is_empty"
    )]
    line_decisions: Vec<(usize, Decision)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    suggestions: Vec<SuggestDraft>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct SuggestDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    range: Option<(usize, usize)>,
    original: String,
    edited: String,
}

fn parse_decision(v: serde_json::Value) -> Option<Decision> {
    serde_json::from_value(v).ok()
}

/// A saved decision. One verdict no longer has (a hunk edited by the reviewer,
/// before editing was removed) comes back undecided.
fn decision_or_pending<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Decision, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_decision(v).unwrap_or(Decision::Pending))
}

/// An optional saved decision: unknown variants come back `None`.
fn opt_decision<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Decision>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_decision(v))
}

/// Per-line saved decisions: entries with unknown variants are dropped.
fn line_decisions_or_drop<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<(usize, Decision)>, D::Error> {
    let items: Vec<(usize, serde_json::Value)> = Vec::deserialize(d)?;
    Ok(items
        .into_iter()
        .filter_map(|(i, v)| parse_decision(v).map(|dec| (i, dec)))
        .collect())
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct CommentDraft {
    first: usize,
    last: usize,
    text: String,
}

/// FNV-1a: stable across builds, unlike `DefaultHasher`.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    /// Feed `bytes`, then a separator, so ("ab", "c") and ("a", "bc") differ.
    fn feed(&mut self, bytes: &[u8]) -> &mut Fnv {
        for &b in bytes.iter().chain(&(bytes.len() as u64).to_le_bytes()) {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
        self
    }

    fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }
}

fn source_key(s: &Source) -> String {
    match s {
        Source::Worktree => "worktree".into(),
        Source::Staged => "staged".into(),
        Source::Range { old, new, .. } => format!("{old}..{new}"),
        Source::Patch { label } => format!("patch:{label}"),
        Source::Session { id } => format!("session:{id}"),
    }
}

/// Identifies one file's diff in one kind of review.
fn file_key(source: &str, f: &FileDiff) -> String {
    Fnv::new()
        .feed(source.as_bytes())
        .feed(f.path.as_bytes())
        .feed(f.old_path.as_deref().unwrap_or("").as_bytes())
        .feed(&f.old_bytes)
        .feed(&f.new_bytes)
        .hex()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What there is to save for a file: `None` when nothing was decided or written.
fn capture(f: &FileDiff, saved: u64) -> Option<FileDraft> {
    let hunks: Vec<HunkDraft> = f
        .hunks
        .iter()
        .map(|h| HunkDraft {
            header: h.header.clone(),
            decision: h.decision,
            note: h.note.clone(),
            comments: h
                .comments
                .iter()
                .map(|c| CommentDraft {
                    first: c.first,
                    last: c.last,
                    text: c.text.clone(),
                })
                .collect(),
            line_decisions: h
                .lines
                .iter()
                .enumerate()
                .filter_map(|(i, l)| l.decision.map(|d| (i, d)))
                .collect(),
            suggestions: h
                .suggestions
                .iter()
                .map(|s| SuggestDraft {
                    range: s.range,
                    original: s.original.clone(),
                    edited: s.edited.clone(),
                })
                .collect(),
        })
        .collect();
    let empty = f.file_mode.is_none()
        && f.note.is_empty()
        && f.split_ops.is_empty()
        && hunks.iter().all(|h| {
            h.decision == Decision::Pending
                && h.note.is_empty()
                && h.comments.is_empty()
                && h.line_decisions.is_empty()
                && h.suggestions.is_empty()
        });
    (!empty).then(|| FileDraft {
        saved,
        path: f.path.clone(),
        file_mode: f.file_mode,
        note: f.note.clone(),
        splits: f.split_ops.clone(),
        hunks,
    })
}

/// Put a saved draft back into `f`. False if it doesn't fit the file's hunks.
fn restore(f: &mut FileDiff, d: &FileDraft) -> bool {
    let mut hunks = f.hunks.clone();
    for &hi in &d.splits {
        let Some(parts) = hunks.get(hi).and_then(diff::split_hunk) else {
            return false;
        };
        hunks.splice(hi..=hi, parts);
    }
    let fits = d.hunks.len() == hunks.len()
        && d.hunks.iter().zip(&hunks).all(|(dh, h)| {
            dh.header == h.header
                && dh
                    .comments
                    .iter()
                    .all(|c| c.first <= c.last && c.last < h.lines.len())
                && dh.line_decisions.iter().all(|&(li, _)| li < h.lines.len())
                && dh
                    .suggestions
                    .iter()
                    .all(|s| s.range.is_none_or(|(a, b)| a <= b && b < h.lines.len()))
        });
    if !fits {
        return false;
    }
    f.hunks = hunks;
    f.split_ops.clone_from(&d.splits);
    f.file_mode = d.file_mode;
    f.note.clone_from(&d.note);
    for (h, dh) in f.hunks.iter_mut().zip(&d.hunks) {
        h.decision = dh.decision;
        h.note.clone_from(&dh.note);
        for l in &mut h.lines {
            l.decision = None;
        }
        for &(li, dec) in &dh.line_decisions {
            h.lines[li].decision = Some(dec);
        }
        h.comments = dh
            .comments
            .iter()
            .map(|c| LineComment {
                first: c.first,
                last: c.last,
                text: c.text.clone(),
            })
            .collect();
        h.suggestions = dh
            .suggestions
            .iter()
            .map(|s| SuggestedEdit {
                range: s.range,
                original: s.original.clone(),
                edited: s.edited.clone(),
            })
            .collect();
    }
    true
}

/// One thing the reviewer has decided or written and not submitted yet, for
/// `verdict notes --reviewer`.
#[derive(Serialize, Debug, PartialEq)]
pub struct Peek {
    /// Empty for the general message.
    pub path: String,
    /// The first line of the new version the hunk shows, or the comment's line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// approve, reject, edit, comment, ask, file-reject, file-comment, or general.
    pub decision: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// The new side's start line in a hunk header: 15 in "@@ -15,6 +15,7 @@".
fn header_line(header: &str) -> Option<usize> {
    let plus = header.split_whitespace().find(|w| w.starts_with('+'))?;
    let n: usize = plus[1..].split(',').next()?.parse().ok()?;
    Some(n.max(1))
}

/// What the reviewer has decided or written in unsubmitted reviews of this repo,
/// newest first.
pub fn peek(repo: &Path) -> Vec<Peek> {
    let d = Drafts {
        path: store::dir(repo).map(|d| d.join("draft.json")),
        keys: Vec::new(),
        review: String::new(),
        last: None,
        last_rev: None,
        pending_since: None,
        superseded: Vec::new(),
    };
    let store = d.load().unwrap_or_default();
    let mut files: Vec<&FileDraft> = store.files.values().collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.saved));
    let name = |d: Decision| {
        serde_json::to_value(d)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for g in store.general.values() {
        let text = g.text.trim();
        let rules: Vec<&str> = g
            .rules
            .iter()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .collect();
        if !text.is_empty() || !g.rules.is_empty() {
            let note = match (text.is_empty(), rules.is_empty()) {
                (false, true) => text.to_owned(),
                (false, false) => format!("{text}\nrules: {}", rules.join("; ")),
                (true, false) => format!("rules: {}", rules.join("; ")),
                (true, true) => String::new(),
            };
            out.push(Peek {
                path: String::new(),
                line: None,
                decision: "general".into(),
                note,
            });
        }
    }
    for f in files {
        if let Some(m) = f.file_mode {
            out.push(Peek {
                path: f.path.clone(),
                line: None,
                decision: format!("file-{}", name(m)),
                note: f.note.trim().to_owned(),
            });
        }
        for h in &f.hunks {
            let line = header_line(&h.header);
            if h.decision != Decision::Pending || !h.note.trim().is_empty() {
                out.push(Peek {
                    path: f.path.clone(),
                    line,
                    decision: name(h.decision),
                    note: h.note.trim().to_owned(),
                });
            }
            for c in h.comments.iter().filter(|c| !c.text.trim().is_empty()) {
                out.push(Peek {
                    path: f.path.clone(),
                    line,
                    decision: format!("line-comment (hunk lines {}-{})", c.first + 1, c.last + 1),
                    note: c.text.trim().to_owned(),
                });
            }
            for &(li, d) in &h.line_decisions {
                out.push(Peek {
                    path: f.path.clone(),
                    line,
                    decision: format!("line-{} (hunk line {})", name(d), li + 1),
                    note: String::new(),
                });
            }
            for s in &h.suggestions {
                if s.edited != s.original {
                    out.push(Peek {
                        path: f.path.clone(),
                        line,
                        decision: match s.range {
                            Some((a, b)) => {
                                format!("suggest-edit (hunk lines {}-{})", a + 1, b + 1)
                            }
                            None => "suggest-edit".into(),
                        },
                        note: s.edited.trim().to_owned(),
                    });
                }
            }
        }
    }
    // A reload saves what it carried under the new keys too: list it once.
    let mut unique: Vec<Peek> = Vec::with_capacity(out.len());
    for p in out {
        if !unique.contains(&p) {
            unique.push(p);
        }
    }
    unique
}

/// The draft of one open review.
pub struct Drafts {
    /// None when there's no git dir to write to: drafts are then off.
    path: Option<PathBuf>,
    /// One key per file, in review order.
    keys: Vec<String>,
    /// Key for the general message: the whole set of files.
    review: String,
    /// What was last written for this review, to skip saves that change nothing.
    last: Option<String>,
    /// `Review::rev` at the last save or debounce check, so idle frames are O(1).
    last_rev: Option<u64>,
    /// When the latest unsaved edit happened; flushed after `DEBOUNCE`.
    pending_since: Option<Instant>,
    /// File and general-message keys this review had before a reload, forgotten
    /// with the current ones when it's discarded.
    superseded: Vec<String>,
}

impl Drafts {
    /// Find the draft for `r` and put it back. Returns the drafts and how many files
    /// got something back.
    pub fn open(repo: &Path, r: &mut Review) -> (Drafts, usize) {
        let (keys, review) = keys(r);
        let mut d = Drafts {
            path: store::dir(repo).map(|d| d.join("draft.json")),
            keys,
            review,
            last: None,
            last_rev: None,
            pending_since: None,
            superseded: Vec::new(),
        };
        let store = d.load().unwrap_or_default();
        let mut restored = 0;
        for (f, k) in r.files.iter_mut().zip(&d.keys) {
            if store.files.get(k).is_some_and(|fd| restore(f, fd)) {
                restored += 1;
            }
        }
        if let Some(g) = store.general.get(&d.review) {
            r.general.clone_from(&g.text);
            r.rules.clone_from(&g.rules);
        }
        if restored > 0 {
            r.sync_after_draft_restore();
        }
        if restored > 0 || !r.general.is_empty() || !r.rules.is_empty() {
            r.dirty = true;
            r.touch();
        }
        d.last = Some(snapshot(r, 0));
        d.last_rev = Some(r.rev);
        (d, restored)
    }

    /// Follow `r`, the review just reloaded from this one: save under its files'
    /// keys from now on. `r` already carries the decisions and general message, so
    /// only files new to the review (not in `before`) get their drafts back; an
    /// entry for a changed file or file set holds older state from this same review.
    pub fn reloaded(&mut self, r: &mut Review, before: &HashSet<String>) {
        if self.path.is_none() {
            return;
        }
        let (keys, review) = keys(r);
        let old_keys = std::mem::replace(&mut self.keys, keys);
        let old_review = std::mem::replace(&mut self.review, review);
        self.superseded.extend(old_keys);
        self.superseded.push(old_review);
        let store = self.load().unwrap_or_default();
        let mut restored = false;
        let mut touched = false;
        for (f, k) in r.files.iter_mut().zip(&self.keys) {
            if !before.contains(&f.path)
                && !self.superseded.contains(k)
                && store.files.get(k).is_some_and(|fd| restore(f, fd))
            {
                restored = true;
            }
        }
        if restored {
            r.sync_after_draft_restore();
            r.dirty = true;
            touched = true;
        }
        // A general message saved for this file set by an earlier session, unless
        // this one already wrote under it or has its own text to carry.
        if r.general.trim().is_empty()
            && r.rules.is_empty()
            && !self.superseded.contains(&self.review)
            && let Some(g) = store.general.get(&self.review)
        {
            r.general.clone_from(&g.text);
            r.rules.clone_from(&g.rules);
            r.dirty = true;
            touched = true;
        }
        if touched {
            r.touch();
        }
        // The next save writes the reloaded review under its new keys.
        self.last = None;
        self.last_rev = None;
        self.pending_since = Some(Instant::now());
    }

    /// Drafts that neither restore nor save, e.g. for scripted screenshots, which must
    /// look the same every run and leave nothing behind.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn off() -> Drafts {
        Drafts {
            path: None,
            keys: Vec::new(),
            review: String::new(),
            last: None,
            last_rev: None,
            pending_since: None,
            superseded: Vec::new(),
        }
    }

    /// Acquire an exclusive OS advisory lock on `draft.lock` next to `draft.json`
    /// so concurrent reviews in the same repo serialize their read-modify-write.
    fn lock(&self) -> std::io::Result<std::fs::File> {
        self.lock_using(|f| f.lock())
    }

    fn lock_using(
        &self,
        lock_fn: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
    ) -> std::io::Result<std::fs::File> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| std::io::Error::other("drafts disabled"))?;
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let lock_path = path.with_file_name("draft.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        lock_fn(&file)?;
        Ok(file)
    }

    fn load(&self) -> Result<Store, String> {
        let Some(path) = &self.path else {
            return Ok(Store::default());
        };
        match std::fs::read_to_string(path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, store: &Store) {
        let Some(path) = &self.path else { return };
        if store.files.is_empty() && store.general.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        let Ok(text) = serde_json::to_string(store) else {
            return;
        };
        let _ = store::write_atomic(path, text);
    }

    /// Check whether `r` has edits to save, debouncing rapid edits (typing) so
    /// frames stay O(1) and keystrokes don't block on disk I/O. Returns how long
    /// until the next flush when a debounced save is pending.
    pub fn tick(&mut self, r: &Review) -> Option<Duration> {
        self.path.as_ref()?;
        let now = Instant::now();
        if self.last_rev != Some(r.rev) {
            self.last_rev = Some(r.rev);
            self.pending_since = Some(now);
            return Some(DEBOUNCE);
        }
        if let Some(at) = self.pending_since {
            let elapsed = now.saturating_duration_since(at);
            if elapsed >= DEBOUNCE {
                self.save(r);
                return None;
            }
            return Some(DEBOUNCE - elapsed);
        }
        None
    }

    /// Save the review immediately if anything changed since the last save.
    pub fn save(&mut self, r: &Review) {
        if self.path.is_none() {
            return;
        }
        self.last_rev = Some(r.rev);
        self.pending_since = None;
        let snap = snapshot(r, 0);
        if self.last.as_ref() == Some(&snap) {
            return;
        }
        let t = now();
        let Ok(_lock) = self.lock() else {
            return;
        };
        let Ok(mut store) = self.load() else {
            return;
        };
        store
            .files
            .retain(|_, f| t.saturating_sub(f.saved) < MAX_AGE_SECS);
        store
            .general
            .retain(|_, g| t.saturating_sub(g.saved) < MAX_AGE_SECS);
        // Prune keys superseded by earlier reloads before writing the current keys,
        // so stale pre-reload decisions don't linger in `peek()` or re-apply later.
        for k in &self.superseded {
            store.files.remove(k);
            store.general.remove(k);
        }
        for (f, k) in r.files.iter().zip(&self.keys) {
            match capture(f, t) {
                Some(d) => store.files.insert(k.clone(), d),
                None => store.files.remove(k),
            };
        }
        if r.general.trim().is_empty() && r.rules.is_empty() {
            store.general.remove(&self.review);
        } else {
            store.general.insert(
                self.review.clone(),
                Stamped {
                    saved: t,
                    text: r.general.clone(),
                    rules: r.rules.clone(),
                },
            );
        }
        self.write(&store);
        self.superseded.clear();
        self.last = Some(snap);
    }

    /// The review was submitted or deliberately thrown away: forget its draft.
    pub fn discard(&mut self) {
        if self.path.is_none() {
            return;
        }
        let Ok(_lock) = self.lock() else {
            return;
        };
        let Ok(mut store) = self.load() else {
            return;
        };
        for k in self.keys.iter().chain(&self.superseded) {
            store.files.remove(k);
        }
        for k in std::iter::once(&self.review).chain(&self.superseded) {
            store.general.remove(k);
        }
        self.write(&store);
        // Nothing more is saved for it, even if a frame is drawn after this.
        self.path = None;
        self.pending_since = None;
        self.superseded.clear();
    }
}

/// One key per file of `r`, in review order, and the key for its general message:
/// the whole set of files.
fn keys(r: &Review) -> (Vec<String>, String) {
    let source = source_key(&r.source);
    let keys: Vec<String> = r.files.iter().map(|f| file_key(&source, f)).collect();
    let mut all = Fnv::new();
    for k in &keys {
        all.feed(k.as_bytes());
    }
    (keys, all.hex())
}

/// This review's part of the store, as text, to compare with the last save.
fn snapshot(r: &Review, saved: u64) -> String {
    let files: Vec<Option<FileDraft>> = r.files.iter().map(|f| capture(f, saved)).collect();
    serde_json::to_string(&(files, &r.general, &r.rules)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{compute_hunks, split_lines};
    use crate::git::Status;

    fn file(path: &str, old: &str, new: &str) -> FileDiff {
        let o = split_lines(old);
        let n = split_lines(new);
        FileDiff {
            path: path.into(),
            old_path: None,
            status: Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        }
    }

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";
    const NEW: &str = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";

    fn repo() -> crate::testutil::TestDir {
        crate::testutil::repo("draft")
    }

    fn review(files: Vec<FileDiff>) -> Review {
        Review::new(files, false, Source::Worktree)
    }

    #[test]
    fn an_edit_from_an_older_verdict_comes_back_undecided() {
        let h: HunkDraft =
            serde_json::from_str(r#"{"header":"@@ -1 +1 @@","decision":"edit","edit":"x\n"}"#)
                .unwrap();
        assert_eq!(h.decision, Decision::Pending);
    }

    #[test]
    fn decisions_notes_and_comments_come_back() {
        let dir = repo();
        let mut r = review(vec![file("a.txt", OLD, NEW), file("b.txt", "x\n", "y\n")]);
        let (mut d, n) = Drafts::open(&dir, &mut r);
        assert_eq!(n, 0);
        r.set_decision(Decision::Reject);
        r.files[0].hunks[0].note = "no capitals".into();
        r.files[0].hunks[1].decision = Decision::Ask;
        r.files[0].hunks[1].comments.push(LineComment {
            first: 3,
            last: 4,
            text: "why?".into(),
        });
        r.general = "thanks".into();
        r.rules = vec!["Never unwrap".into()];
        d.save(&r);

        // Reopened with the same diff: everything is back.
        let mut again = review(vec![file("a.txt", OLD, NEW), file("b.txt", "x\n", "y\n")]);
        let (_, n) = Drafts::open(&dir, &mut again);
        assert_eq!(n, 1);
        let h = &again.files[0].hunks;
        assert_eq!(h[0].decision, Decision::Reject);
        assert_eq!(h[0].note, "no capitals");
        assert_eq!(h[1].decision, Decision::Ask);
        assert_eq!(h[1].comments[0].text, "why?");
        assert_eq!(again.files[1].hunks[0].decision, Decision::Pending);
        assert_eq!(again.general, "thanks");
        assert_eq!(again.rules, ["Never unwrap"]);
        assert!(again.dirty);

        // A changed file doesn't get the old decisions.
        let mut changed = review(vec![file("a.txt", OLD, &NEW.replace('L', "Z"))]);
        assert_eq!(Drafts::open(&dir, &mut changed).1, 0);
        assert_eq!(changed.files[0].hunks[0].decision, Decision::Pending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_forgets_only_this_review() {
        let dir = repo();
        let mut a = review(vec![file("a.txt", OLD, NEW)]);
        let mut b = review(vec![file("b.txt", "x\n", "y\n")]);
        let (mut da, _) = Drafts::open(&dir, &mut a);
        let (mut db, _) = Drafts::open(&dir, &mut b);
        a.set_decision(Decision::Approve);
        b.set_decision(Decision::Approve);
        da.save(&a);
        db.save(&b);
        da.discard();
        // Saving after discarding does nothing.
        a.set_decision(Decision::Reject);
        da.save(&a);

        let mut a2 = review(vec![file("a.txt", OLD, NEW)]);
        let mut b2 = review(vec![file("b.txt", "x\n", "y\n")]);
        assert_eq!(Drafts::open(&dir, &mut a2).1, 0);
        assert_eq!(Drafts::open(&dir, &mut b2).1, 1);
        // Clearing every decision removes the entry, and the empty store goes away.
        let (mut db2, _) = Drafts::open(&dir, &mut b2);
        b2.select(0);
        b2.clear();
        db2.save(&b2);
        assert!(!store::dir(&dir).unwrap().join("draft.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_only_reviews_keep_their_own_drafts() {
        let dir = repo();
        let mut w = review(vec![file("a.txt", OLD, NEW)]);
        let (mut d, _) = Drafts::open(&dir, &mut w);
        w.set_decision(Decision::Approve);
        d.save(&w);
        let mut staged = Review::new(vec![file("a.txt", OLD, NEW)], false, Source::Staged);
        assert_eq!(Drafts::open(&dir, &mut staged).1, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn splits_line_decisions_and_suggestions_come_back() {
        let dir = repo();
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nf\nG\nh\n";
        let mut r = review(vec![file("a.txt", old, new)]);
        let (mut d, _) = Drafts::open(&dir, &mut r);
        assert!(r.split_hunk().is_some());
        assert_eq!(r.files[0].hunks.len(), 2);
        r.files[0].hunks[0].lines[1].decision = Some(Decision::Reject);
        r.files[0].hunks[0].lines[2].decision = Some(Decision::Approve);
        r.files[0].hunks[1].suggestions.push(SuggestedEdit {
            range: None,
            original: "G".into(),
            edited: "GG".into(),
        });
        d.save(&r);

        let mut again = review(vec![file("a.txt", old, new)]);
        let (_, n) = Drafts::open(&dir, &mut again);
        assert_eq!(n, 1);
        assert_eq!(again.files[0].hunks.len(), 2);
        assert_eq!(again.files[0].split_ops, vec![0]);
        assert_eq!(
            again.files[0].hunks[0].lines[1].decision,
            Some(Decision::Reject)
        );
        assert_eq!(
            again.files[0].hunks[0].lines[2].decision,
            Some(Decision::Approve)
        );
        assert_eq!(again.files[0].hunks[1].suggestions.len(), 1);
        assert_eq!(again.files[0].hunks[1].suggestions[0].edited, "GG");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reloaded_syncs_flat_and_rev_after_restoring_split_hunks() {
        let dir = repo();
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nf\nG\nh\n";

        // Pre-seed a saved draft for `b.txt` with a split hunk (1 -> 2 hunks).
        let mut seed = review(vec![file("b.txt", old, new)]);
        let (mut ds, _) = Drafts::open(&dir, &mut seed);
        assert!(seed.split_hunk().is_some());
        assert_eq!(seed.files[0].hunks.len(), 2);
        seed.files[0].hunks[1].decision = Decision::Reject;
        ds.save(&seed);

        // Open a review containing only `a.txt`, then reload with `b.txt` appearing.
        let mut r = review(vec![file("a.txt", "x\n", "y\n")]);
        let (mut d, _) = Drafts::open(&dir, &mut r);
        let before: HashSet<String> = r.files.iter().map(|f| f.path.clone()).collect();
        let mut reloaded = r.reloaded_fast(
            &dir,
            vec![file("a.txt", "x\n", "y\n"), file("b.txt", old, new)],
        );
        let rev_before = reloaded.rev;
        d.reloaded(&mut reloaded, &before);

        assert_eq!(reloaded.files[1].hunks.len(), 2);
        assert_eq!(reloaded.files[1].hunks[1].decision, Decision::Reject);
        reloaded.select(0);
        assert_eq!(reloaded.sel_pair(), Some((0, 0)));
        reloaded.select(1);
        assert_eq!(reloaded.sel_pair(), Some((1, 0)));
        reloaded.select(2);
        assert_eq!(reloaded.sel_pair(), Some((1, 1)));
        assert!(reloaded.dirty);
        assert!(reloaded.rev > rev_before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reloaded_prunes_superseded_keys_from_peek_and_blocks_stale_reapply() {
        let dir = repo();

        // Part 1: changing or clearing a decision after reload must not leave
        // stale pre-reload entries visible to `peek()`.
        let mut r = review(vec![file("a.txt", OLD, NEW)]);
        let (mut d, _) = Drafts::open(&dir, &mut r);
        r.files[0].hunks[0].decision = Decision::Reject;
        r.files[0].hunks[0].note = "old reason".into();
        d.save(&r);
        assert_eq!(peek(&dir).len(), 1);

        let before: HashSet<String> = r.files.iter().map(|f| f.path.clone()).collect();
        let mut reloaded = r.reloaded_fast(&dir, vec![file("a.txt", OLD, &NEW.replace('L', "Z"))]);
        d.reloaded(&mut reloaded, &before);
        // Clear the carried decision after reload and save.
        reloaded.files[0].hunks[0].decision = Decision::Pending;
        reloaded.files[0].hunks[0].note.clear();
        d.save(&reloaded);
        assert!(
            peek(&dir).is_empty(),
            "superseded pre-reload draft leaked into peek: {:?}",
            peek(&dir)
        );

        // Part 2: a file that disappears on one reload and reappears with its
        // original bytes on a later reload (even before `save()` flushes) must
        // not have its superseded draft re-applied.
        let mut r2 = review(vec![file("a.txt", OLD, NEW), file("b.txt", "x\n", "y\n")]);
        let (mut d2, _) = Drafts::open(&dir, &mut r2);
        r2.files[0].hunks[0].decision = Decision::Reject;
        d2.save(&r2);

        let before1: HashSet<String> = r2.files.iter().map(|f| f.path.clone()).collect();
        let mut step1 = r2.reloaded_fast(&dir, vec![file("b.txt", "x\n", "y\n")]);
        d2.reloaded(&mut step1, &before1);
        // Intentionally do not call d2.save(&step1) before the next reload.
        let before2: HashSet<String> = step1.files.iter().map(|f| f.path.clone()).collect();
        let mut step2 = step1.reloaded_fast(
            &dir,
            vec![file("a.txt", OLD, NEW), file("b.txt", "x\n", "y\n")],
        );
        d2.reloaded(&mut step2, &before2);
        assert_eq!(step2.files[0].hunks[0].decision, Decision::Pending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_saves_do_not_lose_each_others_drafts() {
        let dir = repo();
        let threads: Vec<_> = (0..4)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let name = format!("f{i}.txt");
                    let old = format!("old-{i}\n");
                    let new = format!("new-{i}\n");
                    let mut r = review(vec![file(&name, &old, &new)]);
                    let (mut d, _) = Drafts::open(&dir, &mut r);
                    for round in 0..10 {
                        r.files[0].hunks[0].decision = Decision::Reject;
                        r.files[0].hunks[0].note = format!("note-{i}-{round}");
                        r.touch();
                        d.save(&r);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }

        let files: Vec<FileDiff> = (0..4)
            .map(|i| {
                file(
                    &format!("f{i}.txt"),
                    &format!("old-{i}\n"),
                    &format!("new-{i}\n"),
                )
            })
            .collect();
        let mut all = review(files);
        let (_, restored) = Drafts::open(&dir, &mut all);
        assert_eq!(restored, 4);
        for (i, f) in all.files.iter().enumerate() {
            assert_eq!(f.hunks[0].decision, Decision::Reject);
            assert_eq!(f.hunks[0].note, format!("note-{i}-9"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_discard_do_not_wipe_drafts_on_read_or_parse_error() {
        let dir = repo();
        let draft_path = store::dir(&dir).unwrap().join("draft.json");
        std::fs::create_dir_all(draft_path.parent().unwrap()).unwrap();

        // Parse error: corrupt JSON must not be overwritten by save or deleted by discard.
        std::fs::write(&draft_path, "{corrupt json").unwrap();
        let mut r = review(vec![file("a.txt", OLD, NEW)]);
        let (mut d, restored) = Drafts::open(&dir, &mut r);
        assert_eq!(restored, 0);
        r.set_decision(Decision::Approve);
        d.save(&r);
        assert_eq!(
            std::fs::read_to_string(&draft_path).unwrap(),
            "{corrupt json"
        );
        let (mut d_other, _) = Drafts::open(&dir, &mut review(vec![file("b.txt", "x\n", "y\n")]));
        d_other.discard();
        assert_eq!(
            std::fs::read_to_string(&draft_path).unwrap(),
            "{corrupt json"
        );

        // I/O error (non-UTF8): must not be overwritten by save or deleted by discard.
        std::fs::write(&draft_path, b"\xff\xfe\xfd").unwrap();
        d.save(&r);
        assert_eq!(std::fs::read(&draft_path).unwrap(), b"\xff\xfe\xfd");
        let (mut d_other2, _) = Drafts::open(&dir, &mut review(vec![file("b.txt", "x\n", "y\n")]));
        d_other2.discard();
        assert_eq!(std::fs::read(&draft_path).unwrap(), b"\xff\xfe\xfd");

        // Once the error is cleared (e.g. file removed -> NotFound), the skipped save still succeeds.
        std::fs::remove_file(&draft_path).unwrap();
        d.save(&r);
        let mut again = review(vec![file("a.txt", OLD, NEW)]);
        assert_eq!(Drafts::open(&dir, &mut again).1, 1);
        assert_eq!(again.files[0].hunks[0].decision, Decision::Approve);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_decision_variants_in_file_mode_and_line_decisions_do_not_fail_store_load() {
        let dir = repo();
        let draft_path = store::dir(&dir).unwrap().join("draft.json");
        std::fs::create_dir_all(draft_path.parent().unwrap()).unwrap();

        let r = review(vec![file("a.txt", OLD, NEW)]);
        let (keys, _) = keys(&r);
        let h0 = r.files[0].hunks[0].header.clone();
        let h1 = r.files[0].hunks[1].header.clone();
        let payload = serde_json::json!({
            "files": {
                &keys[0]: {
                    "saved": now(),
                    "path": "a.txt",
                    "file_mode": "edit",
                    "hunks": [
                        {
                            "header": h0,
                            "decision": "approve",
                            "line_decisions": [[0, "approve"], [1, "edit"], [2, "reject"]]
                        },
                        {
                            "header": h1,
                            "decision": "edit"
                        }
                    ]
                }
            },
            "general": {}
        });
        std::fs::write(&draft_path, payload.to_string()).unwrap();

        let mut restored_review = review(vec![file("a.txt", OLD, NEW)]);
        let (_, n) = Drafts::open(&dir, &mut restored_review);
        assert_eq!(n, 1);
        assert_eq!(restored_review.files[0].file_mode, None);
        assert_eq!(
            restored_review.files[0].hunks[0].decision,
            Decision::Approve
        );
        assert_eq!(
            restored_review.files[0].hunks[0].lines[0].decision,
            Some(Decision::Approve)
        );
        assert_eq!(restored_review.files[0].hunks[0].lines[1].decision, None);
        assert_eq!(
            restored_review.files[0].hunks[0].lines[2].decision,
            Some(Decision::Reject)
        );
        assert_eq!(
            restored_review.files[0].hunks[1].decision,
            Decision::Pending
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_error_propagates_and_save_discard_skip_writing_when_lock_fails() {
        let dir = repo();
        let mut a = review(vec![file("a.txt", OLD, NEW)]);
        let (mut da, _) = Drafts::open(&dir, &mut a);
        a.set_decision(Decision::Approve);
        da.save(&a);

        // `lock_using` must propagate errors returned by `file.lock()`.
        let err = da
            .lock_using(|_| Err(std::io::Error::other("lock failed")))
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Other);

        let draft_path = store::dir(&dir).unwrap().join("draft.json");
        let before = std::fs::read_to_string(&draft_path).unwrap();

        // Make acquiring `draft.lock` fail by placing a directory at its path.
        let lock_path = draft_path.with_file_name("draft.lock");
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::create_dir_all(&lock_path).unwrap();

        let mut b = review(vec![file("b.txt", "x\n", "y\n")]);
        let (mut db, _) = Drafts::open(&dir, &mut b);
        b.set_decision(Decision::Reject);
        db.save(&b);
        assert_eq!(std::fs::read_to_string(&draft_path).unwrap(), before);

        da.discard();
        assert_eq!(std::fs::read_to_string(&draft_path).unwrap(), before);

        std::fs::remove_dir(&lock_path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peek_includes_rules_only_general_entries() {
        let dir = repo();
        let mut r = review(vec![file("a.txt", OLD, NEW)]);
        let (mut d, _) = Drafts::open(&dir, &mut r);
        r.rules = vec!["Never unwrap".into(), "Keep functions small".into()];
        d.save(&r);

        let items = peek(&dir);
        assert_eq!(
            items,
            vec![Peek {
                path: String::new(),
                line: None,
                decision: "general".into(),
                note: "rules: Never unwrap; Keep functions small".into(),
            }]
        );

        r.general = "Looks solid overall".into();
        r.touch();
        d.save(&r);
        let items = peek(&dir);
        assert_eq!(
            items,
            vec![Peek {
                path: String::new(),
                line: None,
                decision: "general".into(),
                note: "Looks solid overall\nrules: Never unwrap; Keep functions small".into(),
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
