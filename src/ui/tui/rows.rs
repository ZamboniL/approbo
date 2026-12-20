// SPDX-License-Identifier: GPL-3.0-or-later
//! The diff view as a list of one-line rows: file headers, hunk headers, diff
//! lines, notes and comments. Built fresh each frame, then scrolled and drawn.

use super::App;
use super::theme::{decision_color, fg, pal, severity_color};
use crate::diff::{self, Decision, FileDiff, Hunk};
use crate::risk::Flag;
use ratatui::style::{Color, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(super) enum RowKind {
    FileHeader,
    Folded,
    HunkHeader,
    Diff(usize),
    /// Side-by-side row: removed/context line on the left, added/context on the right.
    SplitDiff(Option<usize>, Option<usize>),
    /// Unchanged line of the full-file view: gap index, line index.
    Gap(usize, usize),
    Text {
        indent: u16,
        text: String,
        style: Style,
    },
    Blank,
}

pub(super) struct Row {
    pub kind: RowKind,
    pub fi: usize,
    /// The hunk this row belongs to; clicking it selects that hunk.
    pub hi: Option<usize>,
}

impl Row {
    /// The hunk lines this row shows, left and right: the same line twice in the
    /// unified view.
    pub fn lines(&self) -> diff::Pair {
        match self.kind {
            RowKind::Diff(li) => (Some(li), Some(li)),
            RowKind::SplitDiff(l, r) => (l, r),
            _ => (None, None),
        }
    }
}

/// Collects the rows of one file.
struct Rows<'a> {
    out: &'a mut Vec<Row>,
    fi: usize,
    /// Width notes wrap at.
    text_w: usize,
}

impl Rows<'_> {
    fn push(&mut self, kind: RowKind, hi: Option<usize>) {
        self.out.push(Row {
            kind,
            fi: self.fi,
            hi,
        });
    }

    fn text(&mut self, hi: Option<usize>, indent: u16, text: String, style: Style) {
        self.push(
            RowKind::Text {
                indent,
                text,
                style,
            },
            hi,
        );
    }

    /// `text` wrapped to the room left after `indent`, one row per line.
    fn wrapped(&mut self, hi: Option<usize>, indent: u16, text: &str, style: Style) {
        let width = self.text_w.saturating_sub(indent as usize).max(10);
        for line in wrap(text, width) {
            self.text(hi, indent, line, style);
        }
    }

    /// `label` then `note`, wrapped, or a reminder to write it when it's empty.
    fn note(&mut self, hi: Option<usize>, indent: u16, label: &str, note: &str, col: Color) {
        let note = note.trim();
        if note.is_empty() {
            let text = match crate::ui::keys::key(crate::ui::keys::Command::Note) {
                Some(k) => format!("{label}(empty, press {k} to write it)"),
                None => format!("{label}(empty)"),
            };
            self.text(hi, indent, text, fg(pal::DIM));
            return;
        }
        let pad = label.width();
        let width = self.text_w.saturating_sub(pad + indent as usize).max(10);
        for (i, line) in wrap(note, width).into_iter().enumerate() {
            let lead = if i == 0 {
                label.to_owned()
            } else {
                " ".repeat(pad)
            };
            self.text(hi, indent, format!("{lead}{line}"), fg(col));
        }
    }

    /// The unchanged lines of gap `g` (full-file view).
    fn gap(&mut self, g: usize, lines: &[diff::DLine]) {
        for li in 0..lines.len() {
            self.push(RowKind::Gap(g, li), None);
        }
    }
}

impl App {
    pub(super) fn rows(&self, width: usize) -> Vec<Row> {
        let mut out = Vec::new();
        let text_w = width.saturating_sub(8).max(20);
        for (fi, f) in self.r.files.iter().enumerate() {
            let mut rows = Rows {
                out: &mut out,
                fi,
                text_w,
            };
            self.file_rows(&mut rows, f);
            rows.push(RowKind::Blank, None);
        }
        out
    }

    fn file_rows(&self, rows: &mut Rows, f: &FileDiff) {
        rows.push(RowKind::FileHeader, None);
        let fi = rows.fi;
        if let Some(ins) = self.r.insight.get(fi) {
            if let Some(a) = &ins.author {
                rows.text(
                    None,
                    2,
                    format!("written by sub-agent: {a}"),
                    fg(pal::ACCENT),
                );
            }
            for flag in ins.file_flags() {
                flag_rows(rows, None, flag);
            }
            if let Some(d) = &ins.lock {
                lock_rows(rows, d);
            }
        }
        let tour_total = self.r.notes.tour.len();
        for step in self.r.notes.tour_on_file(fi) {
            rows.note(
                None,
                2,
                &format!("▸ Tour {}/{tour_total}: ", step.number),
                &step.title,
                pal::BLUE,
            );
            for l in step
                .description
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(4)
            {
                rows.wrapped(None, 6, l, fg(pal::DIM));
            }
        }
        if let Some(s) = self.r.notes.summary_of(fi) {
            rows.note(None, 2, "✎ Agent: ", s, pal::TEAL);
        }
        let mut reply = false;
        for i in self.r.linked.on_file(fi) {
            reply = true;
            prior_rows(rows, None, &self.r.prior[i]);
        }
        for n in self.r.notes.on_file(fi) {
            note_rows(rows, None, n, reply);
        }
        if let Some(m) = f.file_mode {
            let (label, col) = if m == Decision::Reject {
                ("Why the file is rejected: ", pal::RED)
            } else {
                ("About the file: ", pal::AMBER)
            };
            rows.note(None, 2, label, &f.note, col);
        }
        if self.r.collapsed.contains(&rows.fi) {
            rows.push(RowKind::Folded, None);
            return;
        }
        let gaps = self.r.full.get(&rows.fi);
        let total = f.hunks.len();
        let file_reason = f.file_mode == Some(Decision::Reject);
        for (hi, h) in f.hunks.iter().enumerate() {
            if let Some(g) = gaps.and_then(|g| g.get(hi)) {
                rows.gap(hi, g);
            }
            rows.push(RowKind::HunkHeader, Some(hi));
            let mut reply = false;
            for i in self.r.linked.on_hunk(rows.fi, hi) {
                reply = true;
                prior_rows(rows, Some(hi), &self.r.prior[i]);
            }
            for step in self.r.notes.tour_on_hunk(rows.fi, hi) {
                rows.note(
                    Some(hi),
                    4,
                    &format!("▸ Tour {}/{tour_total}: ", step.number),
                    &step.title,
                    pal::BLUE,
                );
                for l in step
                    .description
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(4)
                {
                    rows.wrapped(Some(hi), 8, l, fg(pal::DIM));
                }
            }
            for n in self.r.notes.on_hunk(rows.fi, hi) {
                note_rows(rows, Some(hi), n, reply);
            }
            if let Some(ins) = self.r.insight.get(rows.fi) {
                for flag in ins.hunk_flags(hi) {
                    flag_rows(rows, Some(hi), flag);
                }
            }
            if let Some(mech) = &h.mechanical {
                let collapsed = self.r.collapsed_hunks.contains(&(rows.fi, hi));
                let banner = mech.banner(&f.path);
                let verb = if collapsed { "expand" } else { "collapse" };
                let hint = match crate::ui::keys::key(crate::ui::keys::Command::ToggleHunkFold) {
                    Some(k) => format!("{banner}  [{k} to {verb}]"),
                    None => banner.to_string(),
                };
                rows.wrapped(Some(hi), 4, &hint, fg(pal::DIM));
                if !collapsed {
                    self.line_rows(rows, hi, h);
                }
            } else {
                self.line_rows(rows, hi, h);
            }
            decision_rows(rows, hi, h, file_reason);
            for sug in &h.suggestions {
                let diff_text = diff::format_suggested_diff(h, sug);
                if diff_text.is_empty() {
                    continue;
                }
                let scope = h.suggest_scope(sug.range);
                rows.text(
                    Some(hi),
                    4,
                    format!("Suggested edit ({scope}):"),
                    fg(pal::GREEN),
                );
                for line in diff_text.lines() {
                    let col = if line.starts_with('+') {
                        pal::GREEN
                    } else if line.starts_with('-') {
                        pal::RED
                    } else {
                        pal::DIM
                    };
                    rows.text(Some(hi), 6, line.to_owned(), fg(col));
                }
            }
            if gaps.is_none() && hi + 1 < total {
                rows.push(RowKind::Blank, Some(hi));
            }
        }
        if let Some(g) = gaps.and_then(|g| g.get(total)) {
            rows.gap(total, g);
        }
    }

    /// The hunk's lines, each line comment right under the last line it covers.
    fn line_rows(&self, rows: &mut Rows, hi: usize, h: &Hunk) {
        let comments_after = |rows: &mut Rows, ends: &[usize]| {
            for c in h.comments.iter().filter(|c| ends.contains(&c.last)) {
                let label = format!("{}: ", capitalize(&h.lines_label(c.first, c.last)));
                rows.note(Some(hi), 6, &label, &c.text, pal::AMBER);
            }
        };
        if self.r.is_file_split(rows.fi) {
            for (l, r) in diff::split_pairs(&h.lines) {
                rows.push(RowKind::SplitDiff(l, r), Some(hi));
                let ends: Vec<usize> = l.into_iter().chain(r).collect();
                comments_after(rows, &ends);
            }
        } else {
            for li in 0..h.lines.len() {
                rows.push(RowKind::Diff(li), Some(hi));
                comments_after(rows, &[li]);
            }
        }
    }
}

/// A note from the agent: its headline, then why, quieter. `reply` when it follows
/// what you said last time.
/// What you said last time, and the agent's reply to it if it recorded one.
fn prior_rows(rows: &mut Rows, hi: Option<usize>, a: &crate::followup::Asked) {
    let indent = if hi.is_some() { 4 } else { 2 };
    let label = match a.tag() {
        Some(t) => format!("↺ {t} {}: ", a.kind.label()),
        None => format!("↺ {}: ", a.kind.label()),
    };
    rows.note(hi, indent, &label, &a.note, pal::VIOLET);
    if let Some((label, text)) = a.reply() {
        rows.note(hi, indent, &format!("↳ ✎ {label}: "), text, pal::TEAL);
    }
}

fn note_rows(rows: &mut Rows, hi: Option<usize>, n: &crate::notes::Note, reply: bool) {
    let indent = if hi.is_some() { 4 } else { 2 };
    let head = n.headline();
    let (who, what) = head.split_once(": ").unwrap_or(("Agent", head.as_str()));
    let label = format!("{}✎ {who}: ", if reply { "↳ " } else { "" });
    rows.note(hi, indent, &label, what, pal::TEAL);
    for l in n.rationale.lines().filter(|l| !l.trim().is_empty()).take(6) {
        rows.wrapped(hi, indent + 4, l, fg(pal::DIM));
    }
}

/// A risk flag: its label and first line, then any list of places under it.
/// How many of a lockfile's changes the file lists; the rest are counted.
const LOCK_LINES: usize = 12;

/// A lockfile's dependency changes, under its header and above its folded hunks.
fn lock_rows(rows: &mut Rows, d: &crate::preview::lock::Diff) {
    use crate::preview::lock::Mark;
    rows.text(
        None,
        2,
        format!("dependencies: {}", d.summary()),
        fg(pal::TEXT),
    );
    let lines = d.lines();
    for l in lines.iter().take(LOCK_LINES) {
        let col = match l.mark {
            Mark::Source => pal::RED,
            Mark::Major => pal::AMBER,
            Mark::Bump => pal::BLUE,
            Mark::Added => pal::GREEN,
            Mark::Removed => pal::RED,
        };
        rows.text(None, 4, format!("{} {}", l.mark.sign(), l.text), fg(col));
    }
    if lines.len() > LOCK_LINES {
        rows.text(
            None,
            4,
            format!("and {} more", lines.len() - LOCK_LINES),
            fg(pal::DIM),
        );
    }
}

fn flag_rows(rows: &mut Rows, hi: Option<usize>, flag: &Flag) {
    let col = severity_color(flag.severity());
    let indent = if hi.is_some() { 4 } else { 2 };
    rows.text(hi, indent, format!("⚠ {}", flag.head()), fg(col));
    for l in flag.detail.lines().skip(1).take(4) {
        rows.wrapped(hi, indent + 4, l, fg(pal::DIM));
    }
}

/// The reason, comment or question under a decided hunk.
fn decision_rows(rows: &mut Rows, hi: usize, h: &Hunk, file_reason: bool) {
    let col = decision_color(h.decision);
    let hi = Some(hi);
    match h.decision {
        Decision::Reject if file_reason && h.note.trim().is_empty() => {}
        // Line comments carry it; don't nag for a hunk-wide note too.
        Decision::Reject | Decision::Comment | Decision::Ask
            if !h.comments.is_empty() && h.note.trim().is_empty() => {}
        Decision::Reject => rows.note(hi, 4, "Why: ", &h.note, col),
        Decision::Comment => rows.note(hi, 4, "Comment: ", &h.note, col),
        Decision::Ask => rows.note(hi, 4, "Question: ", &h.note, col),
        Decision::Pending | Decision::Approve => {}
    }
}

/// Greedy word wrap to `width` terminal cells, keeping explicit line breaks. A
/// word wider than a whole line (a URL, text without spaces) breaks between
/// characters.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.lines() {
        let indent_len = para.bytes().take_while(|&b| b == b' ').count();
        let rest = &para[indent_len..];
        if rest.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut len = 0;
        let lead = indent_len.min(width.saturating_sub(1));
        if lead > 0 {
            line.push_str(&para[..lead]);
            len = lead;
        }
        let mut has_word = false;
        for word in rest.split(' ') {
            let w = word.width();
            if has_word && len + 1 + w > width {
                out.push(std::mem::take(&mut line));
                len = 0;
                has_word = false;
            }
            if has_word {
                line.push(' ');
                len += 1;
            }
            if len + w <= width {
                line.push_str(word);
                len += w;
                has_word = true;
                continue;
            }
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if len > 0 && len + cw > width {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                }
                line.push(c);
                len += cw;
            }
            has_word = true;
        }
        out.push(line);
    }
    out
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_breaks_on_words() {
        assert_eq!(wrap("aaa bbb ccc", 7), ["aaa bbb", "ccc"]);
        assert_eq!(wrap("one\ntwo", 80), ["one", "two"]);
    }

    #[test]
    fn wrap_preserves_leading_indentation() {
        assert_eq!(
            wrap("  - sub-item\n    nested", 80),
            ["  - sub-item", "    nested"]
        );
        assert_eq!(wrap("  aaa bbb", 6), ["  aaa", "bbb"]);
        assert_eq!(wrap("   ", 10), [""]);
    }

    /// Text without spaces (Japanese, a long URL) still fits the width, in cells.
    #[test]
    fn wrap_fits_text_without_spaces() {
        let width = |s: &str| ratatui::text::Line::raw(s).width();
        let cjk = format!("{}終", "あ".repeat(61));
        let lines = wrap(&cjk, 30);
        assert!(lines.iter().all(|l| width(l) <= 30), "{lines:?}");
        assert_eq!(lines.concat(), cjk);
        let url = format!("https://example.com/{}", "x".repeat(130));
        let lines = wrap(&url, 40);
        assert!(lines.iter().all(|l| width(l) <= 40), "{lines:?}");
    }

    /// A long rationale under an agent note wraps like the headline does.
    #[test]
    fn note_rationale_wraps() {
        let mut out = Vec::new();
        let mut rows = Rows {
            out: &mut out,
            fi: 0,
            text_w: 72,
        };
        let note = crate::notes::Note {
            summary: "Moved the check".into(),
            rationale: "word ".repeat(26),
            ..Default::default()
        };
        note_rows(&mut rows, Some(0), &note, false);
        for r in &out {
            if let RowKind::Text { indent, text, .. } = &r.kind {
                let w = *indent as usize + text.chars().count();
                assert!(w <= 72, "row {w} cells wide: {text:?}");
            }
        }
    }
}
