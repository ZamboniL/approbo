// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing the diff view: scrolling the selection into view, then each visible row.

use super::App;
use super::rows::{Row, RowKind};
use super::theme::{
    decision_color, decision_label, fg, line_bg, pal, severity_color, status_color,
};
use crate::diff::{self, DLine, Decision, FileDiff, FileHl, Kind};
use crate::git::Status;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Widget};

/// How a file's code lines are drawn.
#[derive(Clone, Copy)]
struct Code<'a> {
    hl: Option<&'a FileHl>,
    /// Line-number width, fixed per file so gutters line up.
    digits: usize,
    /// The identifier highlighted in this file.
    ident: Option<&'a str>,
    /// The line holding the search's current match, if it's in this file, and which
    /// of that line's matches it is. Lines are told apart by address.
    current: Option<(&'a DLine, usize)>,
}

/// Line-number width for file `f`: wide enough for its longest side, and at least 3.
pub(super) fn digits(f: &FileDiff) -> usize {
    f.old.len().max(f.new.len()).to_string().len().max(3)
}

impl App {
    pub(super) fn diff_view(&mut self, f: &mut Frame, area: Rect) {
        self.main_area = area;
        self.visible.clear();
        if self.r.files.is_empty() {
            self.rows_cache.clear();
            self.rows_key = None;
            f.render_widget(
                Line::from(" No changes to review.").style(fg(pal::DIM)),
                area,
            );
            return;
        }
        let width = area.width as usize;
        let key = (self.r.view_rev, width);
        if self.rows_key != Some(key) {
            self.rows_cache = self.rows(width);
            self.rows_key = Some(key);
        }
        let rows = std::mem::take(&mut self.rows_cache);
        let h = area.height as usize;
        if self.r.take_moved() {
            self.scroll_into_view(&rows, h);
        }
        self.scroll = self.scroll.min(rows.len().saturating_sub(1));
        self.visible.clear();
        let sel = self.r.sel_pair().map(|(fi, hi)| (fi, Some(hi)));
        let buf = f.buffer_mut();
        for (i, r) in rows.iter().skip(self.scroll).take(h).enumerate() {
            let rect = Rect {
                y: area.y.saturating_add(super::cells(i)),
                height: 1,
                ..area
            };
            self.visible.push((r.fi, r.hi, r.lines()));
            self.render_row(buf, rect, r, sel == Some((r.fi, r.hi)));
        }
        // The file and hunk the top rows belong to keep their headers in sight.
        for (i, at) in sticky(&rows, self.scroll, h).into_iter().enumerate() {
            let r = &rows[at];
            let rect = Rect {
                y: area.y.saturating_add(super::cells(i)),
                height: 1,
                ..area
            };
            Clear.render(rect, buf);
            self.visible[i] = (r.fi, r.hi, r.lines());
            self.render_row(buf, rect, r, sel == Some((r.fi, r.hi)));
        }
        // Scroll position, when it doesn't all fit.
        if rows.len() > h && h > 0 {
            let pct = (self.scroll * 100) / rows.len().saturating_sub(h).max(1);
            let label = format!(" {}% ", pct.min(100));
            let w = super::cells(label.len());
            if area.width >= w {
                let x = area.right() - w;
                buf.set_string(x, area.bottom() - 1, label, fg(pal::DIM).bg(pal::PANEL));
            }
        }
        self.rows_cache = rows;
    }

    /// Scroll so the selected hunk is in view (with its file header, if it's the
    /// first), or the line a jump asked for, or in line mode the line cursor.
    fn scroll_into_view(&mut self, rows: &[Row], h: usize) {
        let Some((fi, hi)) = self.r.sel_pair() else {
            return;
        };
        let row_of = |(lfi, lhi, li): (usize, usize, usize)| {
            rows.iter().position(|r| {
                (r.fi, r.hi) == (lfi, Some(lhi)) && [r.lines().0, r.lines().1].contains(&Some(li))
            })
        };
        let hidden = |scroll: usize, at: usize| at < scroll + sticky(rows, scroll, h).len();
        // The rows are all laid out by now, so a jump's line is either here or never.
        if let Some(at) = self.r.jump_line.take().and_then(row_of) {
            if hidden(self.scroll, at) || at + 1 > self.scroll + h {
                // A third of the way down, with what leads up to it above.
                self.scroll = top_for(rows, at.saturating_sub(h / 3), h);
            }
            return;
        }
        let cursor = self.r.lines.and_then(|l| row_of((l.fi, l.hi, l.cursor)));
        if let Some(at) = cursor {
            if hidden(self.scroll, at) {
                self.scroll = top_for(rows, at, h);
            } else if at + 1 > self.scroll + h {
                self.scroll = (at + 1).saturating_sub(h);
            }
            return;
        }
        let collapsed = self.r.collapsed.contains(&fi);
        let mut range = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.fi == fi && (r.hi == Some(hi) || collapsed))
            .map(|(i, _)| i);
        let Some(first) = range.next() else {
            return;
        };
        let last = range.next_back().unwrap_or(first);
        let first = if hi == 0 || collapsed {
            rows.iter().position(|r| r.fi == fi).unwrap_or(first)
        } else {
            first
        };
        if hidden(self.scroll, first) {
            self.scroll = top_for(rows, first, h);
        } else if last + 1 > self.scroll + h {
            self.scroll = (last + 1).saturating_sub(h).min(top_for(rows, first, h));
        }
    }

    fn render_row(&self, buf: &mut Buffer, rect: Rect, r: &Row, selected: bool) {
        let f = &self.r.files[r.fi];
        let bar = if selected {
            Span::styled("▌", fg(pal::ACCENT))
        } else {
            Span::raw(" ")
        };
        let code = Code {
            hl: f.hl.as_ref(),
            digits: digits(f),
            ident: self.r.highlight_in(r.fi),
            current: self
                .search
                .current_match()
                .filter(|m| m.fi == r.fi)
                .and_then(|m| f.hunks.get(m.hi)?.lines.get(m.li).map(|line| (line, m.nth))),
        };
        let hi = r.hi.unwrap_or(0);
        match &r.kind {
            RowKind::FileHeader => self.file_header(buf, rect, r.fi, f),
            RowKind::Folded => {
                let n = f.hunks.len();
                let hunks = if n == 1 { "hunk" } else { "hunks" };
                Line::from(Span::styled(
                    format!("   {n} {hunks} folded (Space to expand)"),
                    fg(pal::DIM),
                ))
                .render(rect, buf);
            }
            RowKind::HunkHeader => hunk_header(buf, rect, bar, f, hi),
            RowKind::Diff(li) => {
                let bar = self.line_bar(r.fi, hi, &[*li], bar);
                self.render_dline(buf, rect, bar, &f.hunks[hi].lines[*li], code);
                self.mark_line_in(buf, after_bar(rect), r.fi, hi, *li);
            }
            RowKind::SplitDiff(left, right) => {
                let lines = &f.hunks[hi].lines;
                let pick = |i: &Option<usize>| i.map(|i| &lines[i]);
                let both: Vec<usize> = left.iter().chain(right).copied().collect();
                let bar = self.line_bar(r.fi, hi, &both, bar);
                self.render_split(buf, rect, bar, pick(left), pick(right), code);
                let inner = rect.width.saturating_sub(2);
                let lw = self.split_left_width(inner);
                if let Some(li) = *left {
                    let left_area = Rect {
                        x: rect.x.saturating_add(1),
                        width: lw,
                        ..rect
                    };
                    self.mark_line_in(buf, left_area, r.fi, hi, li);
                }
                if let Some(li) = *right {
                    let right_area = Rect {
                        x: rect.x.saturating_add(2).saturating_add(lw),
                        width: inner.saturating_sub(lw),
                        ..rect
                    };
                    self.mark_line_in(buf, right_area, r.fi, hi, li);
                }
            }
            RowKind::Gap(g, li) => {
                let gap = self.r.full.get(&r.fi).and_then(|gs| gs.get(*g));
                if let Some(l) = gap.and_then(|g| g.get(*li)) {
                    if self.r.is_file_split(r.fi) {
                        self.render_split(buf, rect, bar, Some(l), Some(l), code);
                    } else {
                        self.render_dline(buf, rect, bar, l, code);
                    }
                }
            }
            RowKind::Text {
                indent,
                text,
                style,
            } => {
                Line::from(vec![
                    bar,
                    Span::raw(" ".repeat(*indent as usize)),
                    Span::styled(text.clone(), *style),
                ])
                .render(rect, buf);
            }
            RowKind::Blank => {}
        }
    }

    /// Fold arrow, status, path, what the view shows, progress, and a badge when the
    /// file was decided as a whole.
    fn file_header(&self, buf: &mut Buffer, rect: Rect, fi: usize, f: &FileDiff) {
        buf.set_style(rect, Style::new().bg(pal::FILE));
        let total = f.hunks.len();
        let decided = f
            .hunks
            .iter()
            .filter(|h| h.decision != Decision::Pending)
            .count();
        let kind = match f.status {
            Status::Modified => "modified",
            Status::Deleted => "deleted",
            Status::Untracked => "new file",
            Status::Renamed => "renamed",
        };
        let arrow = if self.r.collapsed.contains(&fi) {
            "▸"
        } else {
            "▾"
        };
        let mut spans = vec![
            Span::styled(format!(" {arrow} "), fg(pal::DIM)),
            Span::styled(
                format!("{} ", f.status.letter()),
                fg(status_color(f.status)),
            ),
            Span::styled(
                f.path.clone(),
                Style::new().fg(pal::TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                match &f.old_path {
                    Some(from) => format!("  renamed from {from}"),
                    None => format!("  {kind}"),
                },
                fg(pal::DIM),
            ),
        ];
        spans.extend(stat_spans(f.line_stats()));
        if let Some(hl) = &f.hl {
            spans.push(Span::styled(format!(" · {}", hl.lang), fg(pal::DIM)));
        }
        if self.r.full.contains_key(&fi) {
            spans.push(Span::styled(" · full file", fg(pal::ACCENT)));
        }
        if self.r.split {
            spans.push(Span::styled(" · split", fg(pal::ACCENT)));
        }
        spans.push(Span::styled(
            format!(" · {decided}/{total} decided"),
            fg(pal::DIM),
        ));
        if let Some(ins) = self.r.insight.get(fi) {
            if ins.noise {
                spans.push(Span::styled(
                    " · generated/lockfile (z approves)",
                    fg(pal::DIM),
                ));
            }
            for (sev, n) in ins.tally() {
                spans.push(Span::styled(
                    format!(" · ⚠ {n} {}", sev.label()),
                    fg(severity_color(sev)),
                ));
            }
        }
        Line::from(spans).render(rect, buf);
        let badge = if f.all(Decision::Approve) {
            Some(("file approved", pal::GREEN))
        } else if f.file_mode == Some(Decision::Reject) {
            Some(("file rejected", pal::RED))
        } else if f.file_mode == Some(Decision::Comment) {
            Some(("file commented", pal::AMBER))
        } else {
            None
        };
        if let Some((label, col)) = badge {
            Line::from(Span::styled(
                format!(" {label} "),
                Style::new().fg(Color::Black).bg(col),
            ))
            .right_aligned()
            .render(rect, buf);
        }
    }

    /// The selection bar, or the line cursor's arrow on the line it's on.
    fn line_bar(&self, fi: usize, hi: usize, lis: &[usize], bar: Span<'static>) -> Span<'static> {
        match self.r.lines {
            Some(l) if (l.fi, l.hi) == (fi, hi) && lis.contains(&l.cursor) => {
                Span::styled("▶", fg(pal::ACCENT))
            }
            _ => bar,
        }
    }

    /// Shade a line picked for a comment and draw its per-line decision (`✓`/`✗`)
    /// or comment (`●`) marker in the leftmost column of `area`.
    fn mark_line_in(&self, buf: &mut Buffer, area: Rect, fi: usize, hi: usize, li: usize) {
        if area.width == 0 {
            return;
        }
        if self.r.lines.is_some_and(|l| l.contains(fi, hi, li)) {
            buf.set_style(area, Style::new().bg(pal::PICKED));
        }
        let Some(h) = self.r.files.get(fi).and_then(|f| f.hunks.get(hi)) else {
            return;
        };
        let line_dec = h
            .lines
            .get(li)
            .and_then(|l| l.decision)
            .filter(|d| matches!(d, Decision::Approve | Decision::Reject));
        if let Some(d) = line_dec {
            let (sym, col) = match d {
                Decision::Approve => ("✓", pal::GREEN),
                _ => ("✗", pal::RED),
            };
            buf.set_string(area.x, area.y, sym, fg(col));
        } else if h.comments.iter().any(|c| (c.first..=c.last).contains(&li)) {
            buf.set_string(area.x, area.y, "●", fg(pal::AMBER));
        }
    }

    fn render_dline(&self, buf: &mut Buffer, rect: Rect, bar: Span<'static>, l: &DLine, c: Code) {
        if let Some(bg) = line_bg(l.kind) {
            buf.set_style(after_bar(rect), Style::new().bg(bg));
        }
        let mut spans = vec![
            bar,
            Span::styled(
                format!(" {} {} ", num(l.old_no, c.digits), num(l.new_no, c.digits)),
                fg(pal::DIM),
            ),
        ];
        spans.extend(self.code_spans(l, c, self.hscroll_left));
        Line::from(spans).render(rect, buf);
    }

    /// Width of the left pane in split view given `inner` columns (excluding bar & divider).
    pub(super) fn split_left_width(&self, inner: u16) -> u16 {
        let min_side = 10u16.min(inner / 2);
        let max_left = inner.saturating_sub(min_side).max(min_side);
        let raw = (inner as f32 * self.split_ratio).round() as u16;
        raw.clamp(min_side, max_left)
    }

    /// One side-by-side row: `bar`, then the old side, a divider and the new side, each
    /// with its own line number and independent horizontal scroll. A missing side is shaded.
    fn render_split(
        &self,
        buf: &mut Buffer,
        rect: Rect,
        bar: Span<'static>,
        left: Option<&DLine>,
        right: Option<&DLine>,
        c: Code,
    ) {
        if rect.width == 0 {
            return;
        }
        let at = |x: u16, width: u16| Rect {
            x: rect.x + x,
            width,
            ..rect
        };
        Line::from(bar).render(at(0, 1), buf);
        if rect.width == 1 {
            return;
        }
        let inner = rect.width - 2;
        let lw = self.split_left_width(inner);
        Line::from(Span::styled("│", fg(pal::SEL))).render(at(1 + lw, 1), buf);
        let halves = [
            (at(1, lw), left, true, self.hscroll_left),
            (at(2 + lw, inner - lw), right, false, self.hscroll_right),
        ];
        for (area, line, old, hscroll) in halves {
            let Some(l) = line else {
                buf.set_style(area, Style::new().bg(pal::EMPTY));
                continue;
            };
            if let Some(bg) = line_bg(l.kind) {
                buf.set_style(area, Style::new().bg(bg));
            }
            let no = if old { l.old_no } else { l.new_no };
            let mut spans = vec![Span::styled(
                format!(" {} ", num(no, c.digits)),
                fg(pal::DIM),
            )];
            spans.extend(self.code_spans(l, c, hscroll));
            Line::from(spans).render(area, buf);
        }
    }

    /// The +/- sign and the highlighted code, scrolled sideways by `hscroll`.
    fn code_spans(&self, l: &DLine, c: Code, hscroll: usize) -> Vec<Span<'static>> {
        let (sign, sign_col) = match l.kind {
            Kind::Ctx => (' ', pal::DIM),
            Kind::Add => ('+', pal::GREEN),
            Kind::Del => ('-', pal::RED),
        };
        let mut spans = vec![Span::styled(format!("{sign} "), fg(sign_col))];
        let hl_line = c.hl.and_then(|hl| match l.kind {
            Kind::Del => hl.old.get(l.old_no? - 1),
            _ => hl.new.get(l.new_no? - 1),
        });
        let raw: Vec<(&str, Style)> = match hl_line {
            Some(sp) if !sp.is_empty() => sp
                .iter()
                .map(|s| {
                    let mut st = fg(Color::Rgb(s.rgb[0], s.rgb[1], s.rgb[2]));
                    if s.italic {
                        st = st.add_modifier(Modifier::ITALIC);
                    }
                    if s.underline {
                        st = st.add_modifier(Modifier::UNDERLINED);
                    }
                    (s.text.trim_end_matches(['\n', '\r']), st)
                })
                .collect(),
            _ => vec![(l.text.as_str(), fg(pal::TEXT))],
        };
        let emph = match l.kind {
            Kind::Add => pal::ADD_EMPH,
            _ => pal::DEL_EMPH,
        };
        // The highlighted identifier's occurrences and the search's matches, cut out
        // the same way as the changed words. A search match is drawn over the rest.
        let occurrences = c
            .ident
            .map(|ident| crate::nav::find_occurrences(&l.text, ident))
            .unwrap_or_default();
        let search_ranges = self
            .search
            .compiled()
            .map(|c| c.find_byte_ranges(&l.text))
            .unwrap_or_default();
        let current_range: Vec<std::ops::Range<usize>> = c
            .current
            .filter(|(cl, _)| std::ptr::eq(*cl, l))
            .and_then(|(_, nth)| search_ranges.get(nth).cloned())
            .into_iter()
            .collect();
        let emphasized = diff::cut_emph(raw, &l.emph)
            .into_iter()
            .map(|(text, st, inside)| (text, if inside { st.bg(emph) } else { st }));
        let marked =
            diff::cut_emph(emphasized, &occurrences)
                .into_iter()
                .map(|(text, st, ident)| {
                    let st = if ident {
                        st.bg(pal::IDENT).add_modifier(Modifier::UNDERLINED)
                    } else {
                        st
                    };
                    (text, st)
                });
        let segs = diff::cut_emph(marked, &search_ranges)
            .into_iter()
            .map(|(text, st, hit)| {
                let st = if hit {
                    Style::new()
                        .fg(Color::Black)
                        .bg(pal::AMBER)
                        .add_modifier(Modifier::BOLD)
                } else {
                    st
                };
                (text, st)
            });
        // The current match, drawn over the other matches in the accent color.
        let segs = diff::cut_emph(segs, &current_range)
            .into_iter()
            .map(|(text, st, current)| {
                let st = if current { st.bg(pal::ACCENT) } else { st };
                (text.replace('\t', "    "), st)
            });
        use unicode_width::UnicodeWidthChar;
        let mut skip = hscroll;
        let mut skipping = hscroll > 0;
        for (text, st) in segs {
            if !skipping {
                spans.push(Span::styled(text, st));
                continue;
            }
            let mut out = String::new();
            for ch in text.chars() {
                if !skipping {
                    out.push(ch);
                    continue;
                }
                let cw = ch.width().unwrap_or(0);
                if cw == 0 {
                    // Combining / zero-width chars before the first kept visible char
                    // belong to skipped cells and must not attach to following text.
                    continue;
                }
                if skip == 0 {
                    out.push(ch);
                    skipping = false;
                } else if skip >= cw {
                    skip -= cw;
                } else {
                    for _ in 0..(cw - skip) {
                        out.push(' ');
                    }
                    skip = 0;
                    skipping = false;
                }
            }
            if !out.is_empty() {
                spans.push(Span::styled(out, st));
            }
        }
        spans
    }
}

/// The hunk's number, `@@` header and decision.
fn hunk_header(buf: &mut Buffer, rect: Rect, bar: Span<'static>, f: &FileDiff, hi: usize) {
    let h = &f.hunks[hi];
    let col = decision_color(h.decision);
    let total = f.hunks.len();
    let mut spans = vec![bar, Span::styled(" ● ", fg(col))];
    if total > 1 {
        spans.push(Span::styled(
            format!("{}/{total} ", hi + 1),
            Style::new().fg(pal::TEXT).add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(h.header.clone(), fg(pal::DIM)));
    Line::from(spans).render(rect, buf);
    let badge = if h.has_line_decisions() {
        Span::styled(" partial ", Style::new().fg(Color::Black).bg(pal::AMBER))
    } else if h.decision == Decision::Pending {
        Span::styled(" pending ", fg(pal::DIM))
    } else {
        Span::styled(
            format!(" {} ", decision_label(h.decision)),
            Style::new().fg(Color::Black).bg(col),
        )
    };
    Line::from(badge).right_aligned().render(rect, buf);
}

/// The headers pinned over the top of the view when scrolled from `scroll`, as row
/// indices: the file header of the top row, then the header of its hunk. A header
/// already at its own place isn't repeated.
fn sticky(rows: &[Row], scroll: usize, h: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(top) = rows.get(scroll) else {
        return out;
    };
    let file = rows[..scroll]
        .iter()
        .rposition(|r| r.fi == top.fi && matches!(r.kind, RowKind::FileHeader));
    let Some(file) = file else {
        return out;
    };
    if h < 2 {
        return out;
    }
    out.push(file);
    // The hunk of the row under the pinned file header.
    let Some(below) = rows.get(scroll + 1) else {
        return out;
    };
    if h < 4 || below.fi != top.fi || matches!(below.kind, RowKind::HunkHeader) {
        return out;
    }
    let Some(hi) = below.hi else {
        return out;
    };
    let hunk = rows[..=scroll]
        .iter()
        .rposition(|r| r.fi == top.fi && r.hi == Some(hi) && matches!(r.kind, RowKind::HunkHeader));
    out.extend(hunk);
    out
}

/// The scroll nearest `at` that shows it below the pinned headers.
fn top_for(rows: &[Row], at: usize, h: usize) -> usize {
    let mut s = at;
    while s > 0 && at < s + sticky(rows, s, h).len() {
        s -= 1;
    }
    s
}

/// The row after its one-column selection bar.
fn after_bar(rect: Rect) -> Rect {
    Rect {
        x: rect.x + 1,
        width: rect.width.saturating_sub(1),
        ..rect
    }
}

/// A line number right-aligned in `digits` columns, or blanks.
fn num(n: Option<usize>, digits: usize) -> String {
    let n = n.map(|n| n.to_string()).unwrap_or_default();
    format!("{n:>digits$}")
}

/// " · +5 −10" in green and red; a zero side is left out, and nothing when both are.
pub(super) fn stat_spans(s: crate::diff::LineStats) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    if s.added == 0 && s.removed == 0 {
        return out;
    }
    out.push(Span::styled(" ·", fg(pal::DIM)));
    if s.added > 0 {
        out.push(Span::styled(format!(" +{}", s.added), fg(pal::GREEN)));
    }
    if s.removed > 0 {
        out.push(Span::styled(format!(" −{}", s.removed), fg(pal::RED)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: RowKind, fi: usize, hi: Option<usize>) -> Row {
        Row { kind, fi, hi }
    }

    /// File 0: header, hunk 0 (header, 3 lines), blank, hunk 1 (header, 3 lines), blank.
    fn rows() -> Vec<Row> {
        let mut v = vec![row(RowKind::FileHeader, 0, None)];
        for hi in 0..2 {
            v.push(row(RowKind::HunkHeader, 0, Some(hi)));
            for li in 0..3 {
                v.push(row(RowKind::Diff(li), 0, Some(hi)));
            }
        }
        v.push(row(RowKind::Blank, 0, None));
        v
    }

    #[test]
    fn pins_file_and_hunk_headers() {
        let rows = rows();
        assert!(sticky(&rows, 0, 20).is_empty());
        // Top row is hunk 0's header: only the file is pinned over it.
        assert_eq!(sticky(&rows, 1, 20), [0, 1]);
        assert_eq!(sticky(&rows, 2, 20), [0, 1]);
        // Hunk 1's header sits right under the file header: not repeated.
        assert_eq!(sticky(&rows, 4, 20), [0]);
        assert_eq!(sticky(&rows, 6, 20), [0, 5]);
        // A short view pins less.
        assert_eq!(sticky(&rows, 6, 3), [0]);
    }

    #[test]
    fn marks_only_the_current_occurrence_of_the_search_in_the_accent_color() {
        let mut app = super::super::input::tests::test_app();
        app.search.query = "c".into();
        app.search.open(&app.r.files);
        let l = DLine::new(Kind::Add, None, Some(2), "c = c2 + c;".into());
        let other = DLine::new(Kind::Add, None, Some(3), "c = c2 + c;".into());
        let code = Code {
            hl: None,
            digits: 3,
            ident: None,
            current: Some((&l, 1)),
        };
        let spans = app.code_spans(&l, code, 0);
        let with = |bg| -> Vec<(String, usize)> {
            let mut col = 0;
            spans
                .iter()
                .filter_map(|s| {
                    let at = col;
                    col += s.content.chars().count();
                    (s.style.bg == Some(bg)).then(|| (s.content.to_string(), at))
                })
                .collect()
        };
        // After the two-cell sign, `c2`'s `c` (column 6) is the second match.
        assert_eq!(with(pal::ACCENT), [("c".to_string(), 6)]);
        assert_eq!(with(pal::AMBER).len(), 2);
        // The same text on another line isn't the current match.
        assert!(
            app.code_spans(&other, code, 0)
                .iter()
                .all(|s| s.style.bg != Some(pal::ACCENT))
        );
    }

    #[test]
    fn marks_each_occurrence_of_the_highlighted_identifier() {
        let app = super::super::input::tests::test_app();
        let l = DLine::new(Kind::Add, None, Some(2), "c = c2 + c;".into());
        let code = Code {
            hl: None,
            digits: 3,
            ident: Some("c"),
            current: None,
        };
        let marked: Vec<String> = app
            .code_spans(&l, code, 0)
            .into_iter()
            .filter(|s| s.style.bg == Some(pal::IDENT))
            .map(|s| s.content.into_owned())
            .collect();
        // Whole words only: `c2` isn't `c`.
        assert_eq!(marked, ["c", "c"]);
        let none = Code {
            ident: None,
            ..code
        };
        assert!(
            app.code_spans(&l, none, 0)
                .iter()
                .all(|s| s.style.bg != Some(pal::IDENT))
        );
    }

    #[test]
    fn a_jump_scrolls_its_line_into_view_once() {
        let mut app = super::super::input::tests::test_app();
        // Hunk 0's third line is row 4; a 3-row view at the top doesn't show it.
        let rows = rows();
        app.scroll = 0;
        app.r.jump_line = Some((0, 0, 2));
        app.scroll_into_view(&rows, 3);
        let shown = app.scroll + sticky(&rows, app.scroll, 3).len()..app.scroll + 3;
        assert!(shown.contains(&4), "scroll {} shows {shown:?}", app.scroll);
        assert_eq!(app.r.jump_line, None);
    }

    #[test]
    fn scrolls_a_hunk_header_below_the_pinned_file_header() {
        let rows = rows();
        assert_eq!(top_for(&rows, 5, 20), 4);
        assert_eq!(top_for(&rows, 7, 20), 5);
        assert_eq!(top_for(&rows, 0, 20), 0);
    }

    #[test]
    fn search_recomputes_after_split_hunk_and_whitespace_toggle_without_panic() {
        use crate::diff::{FileDiff, compute_hunks, split_lines};
        use crate::git::{Source, Status};
        use crate::review::Review;
        use crate::ui::keys::Command;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let old = "one\n  two\nthree\nfour\nfive\nsix\n";
        let new = "ONE\n  two\nthree\nfour\nFIVE_TARGET\nsix\n";
        let o = split_lines(old);
        let n = split_lines(new);
        let f = FileDiff {
            path: "split.rs".into(),
            old_path: None,
            status: Status::Modified,
            mode: crate::git::Mode::Regular,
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
        };
        let mut app = super::super::input::tests::test_app();
        app.r = Review::new(vec![f], false, Source::Worktree);
        app.search.open(&app.r.files);
        app.search.query = "FIVE_TARGET".into();
        app.search.edited(&app.r.files);
        assert_eq!(app.search.matches().len(), 1);
        assert_eq!(app.search.current_match().unwrap().hi, 0);

        // Split the hunk: search must recompute so `current_match` stays in bounds.
        app.run(Command::SplitHunk);
        assert!(app.r.files[0].hunks.len() > 1);
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| app.diff_view(f, Rect::new(0, 0, 80, 20)))
            .unwrap();
        let m = app.search.current_match().unwrap();
        assert!(m.hi < app.r.files[0].hunks.len());
        assert!(m.li < app.r.files[0].hunks[m.hi].lines.len());

        // Toggle whitespace: search must recompute and drawing must not panic.
        app.run(Command::ToggleWhitespace);
        term.draw(|f| app.diff_view(f, Rect::new(0, 0, 80, 20)))
            .unwrap();
    }

    #[test]
    fn split_view_marks_left_and_right_panes_independently() {
        use crate::diff::{Decision, LineComment};
        use ratatui::buffer::Buffer;

        let mut app = super::super::input::tests::test_app();
        app.r.split = true;
        // Hunk 0 lines: 0="a"(Ctx), 1="-b"(Del), 2="+c"(Add), 3="d"(Ctx).
        app.r.files[0].hunks[0].lines[1].decision = Some(Decision::Approve);
        app.r.files[0].hunks[0].lines[2].decision = Some(Decision::Reject);

        let rect = Rect::new(0, 0, 60, 1);
        let mut buf = Buffer::empty(rect);
        let row = Row {
            fi: 0,
            hi: Some(0),
            kind: RowKind::SplitDiff(Some(1), Some(2)),
        };
        app.render_row(&mut buf, rect, &row, false);
        let lw = app.split_left_width(rect.width.saturating_sub(2));
        let left_cell = &buf[(1, 0)];
        let right_cell = &buf[(2 + lw, 0)];
        assert_eq!(left_cell.symbol(), "✓");
        assert_eq!(left_cell.fg, pal::GREEN);
        assert_eq!(right_cell.symbol(), "✗");
        assert_eq!(right_cell.fg, pal::RED);

        // When only the right side is present with a comment, the marker goes in the
        // right pane and the empty left pane stays clear.
        app.r.files[0].hunks[0].lines[2].decision = None;
        app.r.files[0].hunks[0].comments.push(LineComment {
            first: 2,
            last: 2,
            text: "note".into(),
        });
        let mut buf2 = Buffer::empty(rect);
        let right_only = Row {
            fi: 0,
            hi: Some(0),
            kind: RowKind::SplitDiff(None, Some(2)),
        };
        app.render_row(&mut buf2, rect, &right_only, false);
        assert_eq!(buf2[(1, 0)].symbol(), " ");
        assert_eq!(buf2[(2 + lw, 0)].symbol(), "●");
        assert_eq!(buf2[(2 + lw, 0)].fg, pal::AMBER);
    }

    #[test]
    fn code_spans_scrolls_by_display_cells_for_wide_and_combining_chars() {
        let app = super::super::input::tests::test_app();
        let code = Code {
            hl: None,
            digits: 3,
            ident: None,
            current: None,
        };
        let wide = DLine::new(Kind::Add, None, Some(1), "あいう foo".into());
        let text = |spans: Vec<Span<'_>>| -> String {
            spans
                .into_iter()
                .skip(1)
                .map(|s| s.content.into_owned())
                .collect()
        };
        // Each CJK char is 2 cells wide: hscroll=2 skips 'あ', hscroll=1 pads half of 'あ'.
        assert_eq!(text(app.code_spans(&wide, code, 2)), "いう foo");
        assert_eq!(text(app.code_spans(&wide, code, 1)), " いう foo");
        // "あいう " takes 7 display cells, so hscroll=7 lands at "foo".
        assert_eq!(text(app.code_spans(&wide, code, 7)), "foo");

        // Combining mark after 'e' has 0 cells: hscroll=1 skips both 'e' and '\u{0301}'.
        let combining = DLine::new(Kind::Add, None, Some(2), "e\u{0301} bar".into());
        assert_eq!(text(app.code_spans(&combining, code, 1)), " bar");
        assert_eq!(text(app.code_spans(&combining, code, 2)), "bar");
    }

    #[test]
    fn scroll_pct_does_not_write_left_of_area_when_narrow() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let sentinel = Rect::new(0, 0, 10, 3);
        let cases = [(0usize, 3u16), (usize::MAX, 5u16)];

        for (scroll, width) in cases {
            let mut app = super::super::input::tests::test_app();
            app.r.take_moved();
            app.scroll = scroll;
            let mut term = Terminal::new(TestBackend::new(20, 3)).unwrap();
            let narrow = Rect::new(10, 0, width, 3);
            term.draw(|f| {
                for y in 0..3 {
                    f.buffer_mut()
                        .set_string(sentinel.x, y, "XXXXXXXXXX", Style::default());
                }
                app.diff_view(f, narrow);
            })
            .unwrap();
            if scroll > 0 {
                // `test_app` has > 3 rows, so clamping to `rows.len() - 1` keeps `scroll >= 3`
                // and forces `pct == 100` (" 100% ", 6 cells > width 5).
                assert!(app.scroll >= 3);
            }
            let buf = term.backend().buffer();
            for y in 0..3 {
                for x in 0..narrow.x {
                    assert_eq!(
                        buf[(x, y)].symbol(),
                        "X",
                        "diff_view overwrote left of narrow area at ({x}, {y}) for width={width}, scroll={scroll}"
                    );
                }
            }
            let bottom = narrow.bottom() - 1;
            for x in narrow.x..narrow.right() {
                let cell = &buf[(x, bottom)];
                assert_ne!(
                    cell.symbol(),
                    "%",
                    "overflowing scroll percentage written inside narrow area at ({x}, {bottom}) for width={width}, scroll={scroll}"
                );
                assert_ne!(
                    cell.bg,
                    pal::PANEL,
                    "scroll percentage background written inside narrow area at ({x}, {bottom}) for width={width}, scroll={scroll}"
                );
            }
        }
    }

    #[test]
    fn render_split_does_not_draw_divider_outside_narrow_rect() {
        use ratatui::buffer::Buffer;

        let app = super::super::input::tests::test_app();
        let l = DLine::new(Kind::Ctx, Some(1), Some(1), "abc".into());
        let code = Code {
            hl: None,
            digits: 3,
            ident: None,
            current: None,
        };

        for width in [0u16, 1u16] {
            let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
            buf.set_string(0, 0, "ZZZZZZ", Style::default());
            app.render_split(
                &mut buf,
                Rect::new(2, 0, width, 1),
                Span::raw(" "),
                Some(&l),
                Some(&l),
                code,
            );
            assert_ne!(
                buf[(3, 0)].symbol(),
                "│",
                "divider written outside rect of width {width}"
            );
            assert_eq!(buf[(3, 0)].symbol(), "Z");
        }

        // Also ensure a rect at the right edge of the buffer does not panic.
        let mut edge = Buffer::empty(Rect::new(0, 0, 1, 1));
        app.render_split(
            &mut edge,
            Rect::new(0, 0, 1, 1),
            Span::raw("▌"),
            Some(&l),
            Some(&l),
            code,
        );
        assert_eq!(edge[(0, 0)].symbol(), "▌");
    }
}
