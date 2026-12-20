// SPDX-License-Identifier: GPL-3.0-or-later
//! The diff under review: files cut into hunks, each with the reviewer's decision.
//!
//! - [`load`] reads the changed files from git.
//! - [`hunks`] cuts a file's two versions into hunks and marks the words that
//!   changed in each line.
//! - [`apply`] records the approvals in approbo's base. Nothing else in git or
//!   the working tree changes.
//! - [`feedback`] writes the message handed back to the agent.

mod apply;
mod feedback;
mod hunks;
mod load;
pub mod moves;
mod patch;

pub use apply::apply;
pub(crate) use apply::versions as approved_versions;
#[cfg(test)]
pub use feedback::feedback;
pub use feedback::{Extra, feedback_with};
pub use hunks::{
    Pair, can_split_hunk, compute_hunks, compute_hunks_ignore_ws_with, compute_hunks_with,
    cut_emph, format_suggested_diff, split_hunk, split_pairs,
};
pub use load::load;
pub(crate) use load::{Versions, build as build_file, pair_renames};
pub use moves::Mechanical;
pub use patch::{DiffSniffer, files_from_pair, files_from_patch};

use crate::git::{Mode, Status};
use std::ops::Range;
use std::path::Path;

/// Lines of unchanged code shown around each hunk.
pub const CONTEXT: usize = 3;

/// What a diff line is: context, removed or added.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ctx,
    Del,
    Add,
}

/// One line of a hunk, with its line numbers in the old and new versions.
#[derive(Clone)]
pub struct DLine {
    pub kind: Kind,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    pub text: String,
    /// Byte ranges of `text` that changed, word by word, against the line it's paired
    /// with (a removed line with the added line that replaces it). Empty when there's
    /// no pair or the two have too little in common for it to help.
    pub emph: Vec<Range<usize>>,
    /// Per-line decision (`Approve` or `Reject`) when decided in line mode.
    pub decision: Option<Decision>,
}

impl DLine {
    /// A line with no word-level highlights.
    pub fn new(kind: Kind, old_no: Option<usize>, new_no: Option<usize>, text: String) -> DLine {
        DLine {
            kind,
            old_no,
            new_no,
            text,
            emph: Vec::new(),
            decision: None,
        }
    }

    /// A line of the file (not a placeholder such as a binary file's summary), so a
    /// comment can point at it.
    pub fn is_code(&self) -> bool {
        self.old_no.is_some() || self.new_no.is_some()
    }
}

/// What the reviewer decided about a hunk.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Pending,
    Approve,
    Reject,
    Comment,
    /// A question: the agent answers it and leaves the code alone.
    Ask,
}

/// A comment on some of a hunk's lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineComment {
    /// First and last line it covers, as indices into the hunk's `lines`.
    pub first: usize,
    pub last: usize,
    pub text: String,
}

/// A non-destructive code edit suggested by the reviewer for a hunk or line range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuggestedEdit {
    /// Line range in `Hunk::lines` this suggestion replaces (`None` = whole hunk).
    pub range: Option<(usize, usize)>,
    /// Original text that was replaced (empty when inserting at removed-only lines).
    pub original: String,
    /// Replacement code written by the reviewer.
    pub edited: String,
}

/// One hunk: a changed span, its lines with context, and the reviewer's decision
/// and notes on it.
#[derive(Clone)]
pub struct Hunk {
    /// Changed span in old/new line indices (context excluded).
    pub old: Range<usize>,
    pub new: Range<usize>,
    /// The span shown, context included, in old/new line indices.
    pub ctx_old: Range<usize>,
    pub ctx_new: Range<usize>,
    pub header: String,
    pub lines: Vec<DLine>,
    pub decision: Decision,
    pub note: String,
    /// Comments on single lines or line ranges, kept in the order they were added.
    pub comments: Vec<LineComment>,
    /// Suggested code edits attached to the hunk or selected lines.
    pub suggestions: Vec<SuggestedEdit>,
    /// Set when this hunk is a moved block, formatting-only change, or import reorder.
    pub mechanical: Option<Mechanical>,
}

impl Hunk {
    /// A hunk that stands for a change with no lines to show (a binary file, a move
    /// without edits): one placeholder line with `text`, to approve or reject whole.
    pub fn placeholder(header: &str, text: String) -> Hunk {
        Hunk {
            old: 0..0,
            new: 0..0,
            ctx_old: 0..0,
            ctx_new: 0..0,
            header: header.to_owned(),
            lines: vec![DLine::new(Kind::Ctx, None, None, text)],
            decision: Decision::Pending,
            note: String::new(),
            comments: Vec::new(),
            suggestions: Vec::new(),
            mechanical: None,
        }
    }

    /// Line comments that have something written in them.
    pub fn written_comments(&self) -> impl Iterator<Item = &LineComment> {
        self.comments.iter().filter(|c| !c.text.trim().is_empty())
    }

    /// Whether any line inside this hunk has an individual line-level decision.
    pub fn has_line_decisions(&self) -> bool {
        self.lines.iter().any(|l| l.decision.is_some())
    }

    /// Whether the hunk or any changed line inside it is approved.
    pub fn any_line_approved(&self) -> bool {
        self.decision == Decision::Approve
            || self.lines.iter().any(|l| {
                l.kind != Kind::Ctx && l.is_code() && l.decision == Some(Decision::Approve)
            })
    }

    /// Whether the hunk or any changed line inside it is rejected.
    pub fn any_line_rejected(&self) -> bool {
        self.decision == Decision::Reject
            || self
                .lines
                .iter()
                .any(|l| l.kind != Kind::Ctx && l.is_code() && l.decision == Some(Decision::Reject))
    }

    /// Counts `(approved, rejected, pending)` among changed code lines.
    pub fn line_decision_counts(&self) -> (usize, usize, usize) {
        let (mut app, mut rej, mut pen) = (0, 0, 0);
        for l in &self.lines {
            if l.kind == Kind::Ctx || !l.is_code() {
                continue;
            }
            match l.decision {
                Some(Decision::Approve) => app += 1,
                Some(Decision::Reject) => rej += 1,
                _ => pen += 1,
            }
        }
        (app, rej, pen)
    }

    /// Reconcile `self.decision` with per-line decisions: collapse uniform
    /// approvals/rejections into `self.decision`, keep `Pending` while lines remain
    /// undecided, and mark `Reject` when all lines are decided with at least one
    /// rejection.
    pub fn sync_decision_from_lines(&mut self) {
        if !self.has_line_decisions() {
            return;
        }
        let (app, rej, pen) = self.line_decision_counts();
        let total = app + rej + pen;
        if total == 0 {
            for l in &mut self.lines {
                l.decision = None;
            }
            return;
        }
        if app == total {
            self.decision = Decision::Approve;
            for l in &mut self.lines {
                l.decision = None;
            }
        } else if rej == total {
            self.decision = Decision::Reject;
            for l in &mut self.lines {
                l.decision = None;
            }
        } else if pen == total {
            if matches!(self.decision, Decision::Approve | Decision::Reject) {
                self.decision = Decision::Pending;
            }
            for l in &mut self.lines {
                l.decision = None;
            }
        } else if pen == 0 && rej > 0 {
            self.decision = Decision::Reject;
        } else if matches!(self.decision, Decision::Approve | Decision::Reject) {
            self.decision = Decision::Pending;
        }
    }

    /// Whether this hunk has any suggested edit that changes code.
    pub fn has_suggestions(&self) -> bool {
        self.suggestions
            .iter()
            .any(|s| !format_suggested_diff(self, s).is_empty())
    }

    /// `(original, prefill)` for opening an inline suggested-edit buffer on this
    /// hunk or `range`. `None` for non-code placeholder hunks.
    pub fn suggest_prefill(&self, range: Option<(usize, usize)>) -> Option<(String, String)> {
        if !self.lines.iter().any(DLine::is_code) {
            return None;
        }
        match range {
            None => {
                let text = self
                    .lines
                    .iter()
                    .filter(|l| l.kind != Kind::Del && l.is_code())
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                Some((text.clone(), text))
            }
            Some((first, last)) => {
                let last = last.min(self.lines.len().saturating_sub(1));
                if first > last {
                    return None;
                }
                let span = &self.lines[first..=last];
                let new_lines: Vec<&str> = span
                    .iter()
                    .filter(|l| l.kind != Kind::Del && l.is_code())
                    .map(|l| l.text.as_str())
                    .collect();
                if !new_lines.is_empty() {
                    let text = new_lines.join("\n");
                    return Some((text.clone(), text));
                }
                let del_lines: Vec<&str> = span
                    .iter()
                    .filter(|l| l.kind == Kind::Del && l.is_code())
                    .map(|l| l.text.as_str())
                    .collect();
                if del_lines.is_empty() {
                    return None;
                }
                Some((String::new(), del_lines.join("\n")))
            }
        }
    }

    /// Human-readable scope label for a suggested edit (`"lines 12-14"` or `"hunk"`).
    pub fn suggest_scope(&self, range: Option<(usize, usize)>) -> String {
        match range {
            Some((a, b)) => self.lines_label(a, b),
            None => "hunk".to_owned(),
        }
    }

    /// "line 12", "lines 12-14", or "removed line 7" when the lines exist only on the
    /// old side.
    pub fn lines_label(&self, first: usize, last: usize) -> String {
        let span = self.lines.get(first..=last).unwrap_or_default();
        let new: Vec<usize> = span.iter().filter_map(|l| l.new_no).collect();
        let (nums, side) = if new.is_empty() {
            (span.iter().filter_map(|l| l.old_no).collect(), "removed ")
        } else {
            (new, "")
        };
        match (nums.first(), nums.last()) {
            (Some(a), Some(b)) if a == b => format!("{side}line {a}"),
            (Some(a), Some(b)) => format!("{side}lines {a}-{b}"),
            _ => "lines".into(),
        }
    }
}

/// One file of the diff under review, its hunks, and the reviewer's decisions on it.
pub struct FileDiff {
    pub path: String,
    /// Where the file was before it was renamed (`status` is `Renamed`).
    pub old_path: Option<String>,
    pub status: Status,
    pub mode: Mode,
    /// The mode the file had, when it had one. When it isn't `mode`, the file's first
    /// hunk is the mode change (headed [`MODE_CHANGED`]).
    pub old_mode: Option<Mode>,
    pub binary: bool,
    pub new_exists: bool,
    pub old_bytes: Vec<u8>,
    pub new_bytes: Vec<u8>,
    pub old: Vec<String>,
    pub new: Vec<String>,
    pub hunks: Vec<Hunk>,
    /// Filled in by the background highlighter.
    pub hl: Option<FileHl>,
    /// A whole-file action is active: `Reject` (every hunk rejected with one reason)
    /// or `Comment` (a note about the file, hunks decided individually).
    pub file_mode: Option<Decision>,
    /// The reason / comment for the whole file.
    pub note: String,
    /// Ordered hunk indices split during review (so drafts and reloads can replay them).
    pub split_ops: Vec<usize>,
}

impl FileDiff {
    /// Clone only the fields [`crate::risk::analyze`] reads, skipping raw byte
    /// buffers (except a lockfile's, and a binary file's big enough to be flagged
    /// as large, which it reads), highlighting, and notes.
    pub fn clone_for_risk(&self) -> FileDiff {
        let lock = crate::preview::lock::is_lockfile(&self.path);
        let large = self.binary && self.new_bytes.len() >= crate::risk::LARGE_BINARY;
        let bytes = |b: &Vec<u8>| if lock || large { b.clone() } else { Vec::new() };
        FileDiff {
            path: self.path.clone(),
            old_path: self.old_path.clone(),
            status: self.status,
            mode: self.mode,
            old_mode: self.old_mode,
            binary: self.binary,
            new_exists: self.new_exists,
            old_bytes: bytes(&self.old_bytes),
            new_bytes: bytes(&self.new_bytes),
            old: self.old.clone(),
            new: self.new.clone(),
            hunks: self.hunks.clone(),
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
        }
    }
}

/// The header of the hunk that stands for a file's mode change.
pub const MODE_CHANGED: &str = "mode changed";
/// The header of the hunk that stands for a binary file's content.
pub const BINARY: &str = "binary file";

/// A file's syntax highlighting, for both versions.
pub struct FileHl {
    pub lang: String,
    /// Highlighted lines of the index version / working-tree version, from line 1.
    pub old: Vec<crate::highlight::Line>,
    pub new: Vec<crate::highlight::Line>,
}

impl FileDiff {
    /// The whole-file note, if one is active and non-empty.
    pub fn file_note(&self) -> Option<&str> {
        let n = self.note.trim();
        (self.file_mode.is_some() && !n.is_empty()).then_some(n)
    }

    /// Every hunk has decision `d`.
    pub fn all(&self, d: Decision) -> bool {
        self.hunks.iter().all(|h| h.decision == d)
    }

    /// True when the file only exists on one side (brand-new or deleted), so
    /// split view renders it full-width instead of wasting half the view on an
    /// empty column.
    pub fn is_one_sided(&self) -> bool {
        matches!(self.status, Status::Untracked | Status::Deleted)
            || (self.old.is_empty() != self.new.is_empty())
    }

    /// Unchanged lines around the hunks, for the full-file view: one block before
    /// each hunk plus one after the last (`hunks.len() + 1` blocks, some empty).
    pub fn gaps(&self) -> Vec<Vec<DLine>> {
        if self.binary {
            return Vec::new();
        }
        (0..=self.hunks.len())
            .map(|i| {
                let (_, _, len) = self.gap_span(i);
                self.gap_lines(i, 0, len)
            })
            .collect()
    }

    /// Unchanged lines in gap `gap_idx` (`0..=self.hunks.len()`): `(old_start, new_start, len)`.
    pub fn gap_span(&self, gap_idx: usize) -> (usize, usize, usize) {
        if self.binary || gap_idx > self.hunks.len() {
            return (0, 0, 0);
        }
        let (o0, n0) = if gap_idx == 0 {
            (0, 0)
        } else {
            let prev = &self.hunks[gap_idx - 1];
            (prev.ctx_old.end, prev.ctx_new.end)
        };
        let n1 = if gap_idx < self.hunks.len() {
            self.hunks[gap_idx].ctx_new.start.max(n0)
        } else {
            self.new.len().max(n0)
        }
        .min(self.new.len());
        (o0, n0, n1.saturating_sub(n0))
    }

    /// Build `DLine`s for a slice `offset..offset + count` within gap `gap_idx`.
    pub fn gap_lines(&self, gap_idx: usize, offset: usize, count: usize) -> Vec<DLine> {
        let (o0, n0, total) = self.gap_span(gap_idx);
        let start = offset.min(total);
        let end = start.saturating_add(count).min(total);
        (start..end)
            .map(|i| {
                let j = n0 + i;
                DLine::new(
                    Kind::Ctx,
                    Some(o0 + i + 1),
                    Some(j + 1),
                    strip_eol(&self.new[j]),
                )
            })
            .collect()
    }

    /// Lines added and removed across the file's hunks.
    pub fn line_stats(&self) -> LineStats {
        line_stats(std::slice::from_ref(self))
    }

    /// The file's extension, or `""`.
    pub fn ext(&self) -> &str {
        Path::new(&self.path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
    }
}

/// `s` as lines, each keeping its line ending.
pub fn split_lines(s: &str) -> Vec<String> {
    s.split_inclusive('\n').map(String::from).collect()
}

pub(super) fn strip_eol(s: &str) -> String {
    s.trim_end_matches(['\n', '\r']).to_owned()
}

pub(super) fn is_binary(b: &[u8]) -> bool {
    b[..b.len().min(8000)].contains(&0) || std::str::from_utf8(b).is_err()
}

/// How many hunks have each decision.
#[derive(Default)]
pub struct Counts {
    pub total: usize,
    pub pending: usize,
    pub approve: usize,
    pub reject: usize,
    pub comment: usize,
    pub ask: usize,
}

/// How many hunks of `files` have each decision.
pub fn counts(files: &[FileDiff]) -> Counts {
    let mut c = Counts::default();
    for h in files.iter().flat_map(|f| &f.hunks) {
        c.total += 1;
        match h.decision {
            Decision::Pending => c.pending += 1,
            Decision::Approve => c.approve += 1,
            Decision::Reject => c.reject += 1,
            Decision::Comment => c.comment += 1,
            Decision::Ask => c.ask += 1,
        }
    }
    c
}

/// Lines added and removed, like `git diff --stat`'s `+5 -10`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct LineStats {
    pub added: usize,
    pub removed: usize,
}

/// Lines added and removed across every file's hunks. A binary file's placeholder
/// lines don't count.
pub fn line_stats(files: &[FileDiff]) -> LineStats {
    let mut s = LineStats::default();
    for l in files.iter().flat_map(|f| &f.hunks).flat_map(|h| &h.lines) {
        if !l.is_code() {
            continue;
        }
        match l.kind {
            Kind::Add => s.added += 1,
            Kind::Del => s.removed += 1,
            Kind::Ctx => {}
        }
    }
    s
}

/// Some hunk has a line comment with text in it.
pub fn has_line_comments(files: &[FileDiff]) -> bool {
    files
        .iter()
        .flat_map(|f| &f.hunks)
        .any(|h| h.written_comments().next().is_some())
}

/// Some hunk has a suggested edit with changes.
pub fn has_suggestions(files: &[FileDiff]) -> bool {
    files
        .iter()
        .flat_map(|f| &f.hunks)
        .any(Hunk::has_suggestions)
}

/// Some hunk has a whole-hunk or per-line rejection.
pub fn has_line_rejections(files: &[FileDiff]) -> bool {
    files
        .iter()
        .flat_map(|f| &f.hunks)
        .any(Hunk::any_line_rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn file(old: &str, new: &str) -> FileDiff {
        let o = split_lines(old);
        let n = split_lines(new);
        FileDiff {
            path: "t.txt".into(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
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

    pub(super) const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";
    pub(super) const NEW: &str = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\nn\n";

    #[test]
    pub(super) fn line_stats_per_file_and_total() {
        // b→B and l→L replace a line each; n is added at the end.
        let a = file(OLD, NEW);
        assert_eq!(
            a.line_stats(),
            LineStats {
                added: 3,
                removed: 2
            }
        );
        let b = file("x\ny\n", "x\n");
        assert_eq!(
            line_stats(&[a, b]),
            LineStats {
                added: 3,
                removed: 3
            }
        );
    }

    #[test]
    pub(super) fn gaps_tile_the_file() {
        let f = file(OLD, NEW);
        let gaps = f.gaps();
        assert_eq!(gaps.len(), f.hunks.len() + 1);
        // gaps + hunk context lines cover every new line exactly once, in order
        let mut seen = Vec::new();
        for (i, g) in gaps.iter().enumerate() {
            seen.extend(g.iter().map(|l| l.new_no.unwrap()));
            if let Some(h) = f.hunks.get(i) {
                seen.extend(h.lines.iter().filter_map(|l| l.new_no));
            }
        }
        assert_eq!(seen, (1..=f.new.len()).collect::<Vec<_>>());
        // and old numbers stay in sync in the gaps
        for l in gaps.iter().flatten() {
            assert_eq!(f.old[l.old_no.unwrap() - 1], f.new[l.new_no.unwrap() - 1]);
        }
        // gap_lines slices match the full gap cleanly
        let (_, _, middle_len) = f.gap_span(1);
        assert_eq!(middle_len, gaps[1].len());
        let first_two = f.gap_lines(1, 0, 2);
        assert_eq!(first_two.len(), middle_len.min(2));
        for (a, b) in first_two.iter().zip(&gaps[1]) {
            assert_eq!((a.old_no, a.new_no, &a.text), (b.old_no, b.new_no, &b.text));
        }
        // "The rest of the gap" from an offset doesn't overflow.
        let rest = f.gap_lines(1, 1, usize::MAX);
        assert_eq!(rest.len(), middle_len.saturating_sub(1));
        assert!(f.gap_lines(1, usize::MAX, usize::MAX).is_empty());
    }

    pub(super) const BODY: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";

    #[test]
    pub(super) fn modes_parse() {
        assert_eq!(Mode::parse("100644"), Some(Mode::Regular));
        assert_eq!(Mode::parse("100664"), Some(Mode::Regular));
        assert_eq!(Mode::parse("100755"), Some(Mode::Executable));
        assert_eq!(Mode::parse("120000"), Some(Mode::Symlink));
        assert_eq!(Mode::parse("160000"), Some(Mode::Gitlink));
        assert_eq!(Mode::parse("040000"), None);
        assert!(Mode::Symlink.is_blob() && !Mode::Gitlink.is_blob());
    }

    #[test]
    fn sync_decision_from_lines_does_not_flip_undecided_lines_to_reject() {
        let mut f = file("a\nb\nc\nd\ne\nf\ng\n", "a\nB\nc\nd\ne\nF\ng\n");
        let h = &mut f.hunks[0];
        h.decision = Decision::Approve;
        // Reject only the first changed line pair without first materializing `h.decision`.
        for l in &mut h.lines {
            if matches!(l.text.as_str(), "b" | "B") {
                l.decision = Some(Decision::Reject);
            }
        }
        h.sync_decision_from_lines();
        assert_eq!(h.decision, Decision::Pending);
        assert!(
            h.lines
                .iter()
                .filter(|l| matches!(l.text.as_str(), "f" | "F"))
                .all(|l| l.decision.is_none())
        );

        // Also check clearing one line when `h.decision` is `Reject`.
        for l in &mut h.lines {
            if matches!(l.text.as_str(), "b" | "B") {
                l.decision = Some(Decision::Approve);
            } else if matches!(l.text.as_str(), "f" | "F") {
                l.decision = None;
            }
        }
        h.decision = Decision::Reject;
        h.sync_decision_from_lines();
        assert_eq!(h.decision, Decision::Pending);
    }

    #[test]
    fn gap_span_and_gap_lines_clamp_to_new_len() {
        let mut f = file("a\nb\n", "a\nB\n");
        assert_eq!(f.new.len(), 2);
        f.hunks[0].ctx_new = 10..12;
        assert_eq!(f.gap_span(0), (0, 0, 2));
        assert_eq!(f.gap_span(1), (f.hunks[0].ctx_old.end, 12, 0));
        assert_eq!(f.gap_lines(0, 0, 10).len(), 2);
        assert!(f.gap_lines(1, 0, 10).is_empty());
    }
}
