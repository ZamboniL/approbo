// SPDX-License-Identifier: GPL-3.0-or-later
//! Cutting a file's two versions into hunks, and marking the words that changed
//! in each line.

use super::{CONTEXT, DLine, Decision, Hunk, Kind, SuggestedEdit, strip_eol};
use crate::config::DiffAlgorithm;
use similar::{Algorithm, DiffOp, DiffTag, capture_diff_slices_deadline, group_diff_ops};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::time::{Duration, Instant};

/// Upper bound on a single file's line diff so pathological generated/minified
/// inputs cannot stall the UI.
const HUNK_DIFF_DEADLINE: Duration = Duration::from_millis(500);

/// Upper bound on a single paired line's inline word diff.
const WORD_DIFF_DEADLINE: Duration = Duration::from_millis(50);

/// Zero-allocation line wrapper that ignores all whitespace during comparison
/// and hashing, avoiding allocating normalized copies of both files.
#[derive(Clone, Copy)]
struct NoWs<'a>(&'a str);

impl NoWs<'_> {
    fn chars(&self) -> impl Iterator<Item = char> + '_ {
        self.0.chars().filter(|c| !c.is_whitespace())
    }
}

impl PartialEq for NoWs<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.chars().eq(other.chars())
    }
}

impl Eq for NoWs<'_> {}

impl Hash for NoWs<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut len = 0usize;
        for c in self.chars() {
            c.hash(state);
            len += 1;
        }
        len.hash(state);
    }
}

/// The hunks that turn `old` into `new`, each with [`CONTEXT`] lines around it,
/// using the default diff algorithm ([`DiffAlgorithm::Histogram`]).
pub fn compute_hunks(old: &[String], new: &[String]) -> Vec<Hunk> {
    compute_hunks_with(old, new, DiffAlgorithm::default())
}

/// Like [`compute_hunks`], using the given [`DiffAlgorithm`].
pub fn compute_hunks_with(old: &[String], new: &[String], alg: DiffAlgorithm) -> Vec<Hunk> {
    let deadline = Instant::now() + HUNK_DIFF_DEADLINE;
    let ops = capture_diff_slices_deadline(alg.to_similar(), old, new, Some(deadline));
    build_hunks(old, new, ops)
}

/// Like [`compute_hunks`], but treats lines that differ only in whitespace as
/// equal (matching `git diff -w`). The returned lines keep their original text.
#[cfg(test)]
pub fn compute_hunks_ignore_ws(old: &[String], new: &[String]) -> Vec<Hunk> {
    compute_hunks_ignore_ws_with(old, new, DiffAlgorithm::default())
}

/// Like [`compute_hunks_ignore_ws`], using the given [`DiffAlgorithm`].
pub fn compute_hunks_ignore_ws_with(
    old: &[String],
    new: &[String],
    alg: DiffAlgorithm,
) -> Vec<Hunk> {
    let old_norm: Vec<NoWs<'_>> = old.iter().map(|s| NoWs(s.as_str())).collect();
    let new_norm: Vec<NoWs<'_>> = new.iter().map(|s| NoWs(s.as_str())).collect();
    let deadline = Instant::now() + HUNK_DIFF_DEADLINE;
    let ops = capture_diff_slices_deadline(alg.to_similar(), &old_norm, &new_norm, Some(deadline));
    build_hunks(old, new, ops)
}

fn build_hunks(old: &[String], new: &[String], ops: Vec<DiffOp>) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    for group in group_diff_ops(ops, CONTEXT) {
        let changes: Vec<&DiffOp> = group.iter().filter(|o| o.tag() != DiffTag::Equal).collect();
        let (Some(first), Some(last)) = (changes.first(), changes.last()) else {
            continue;
        };
        let old_span = first.old_range().start..last.old_range().end;
        let new_span = first.new_range().start..last.new_range().end;

        let mut lines = Vec::new();
        for op in &group {
            let (tag, o, n) = op.as_tag_tuple();
            if tag == DiffTag::Equal {
                for (i, j) in o.zip(n) {
                    lines.push(DLine::new(
                        Kind::Ctx,
                        Some(i + 1),
                        Some(j + 1),
                        strip_eol(&new[j]),
                    ));
                }
            } else {
                for i in o {
                    lines.push(DLine::new(Kind::Del, Some(i + 1), None, strip_eol(&old[i])));
                }
                for j in n {
                    lines.push(DLine::new(Kind::Add, None, Some(j + 1), strip_eol(&new[j])));
                }
            }
        }
        emphasize(&mut lines);

        let co = group[0].old_range().start..group[group.len() - 1].old_range().end;
        let cn = group[0].new_range().start..group[group.len() - 1].new_range().end;
        let start = |r: &Range<usize>| if r.is_empty() { r.start } else { r.start + 1 };
        let header = format!(
            "@@ -{},{} +{},{} @@",
            start(&co),
            co.len(),
            start(&cn),
            cn.len()
        );
        hunks.push(Hunk {
            old: old_span,
            new: new_span,
            ctx_old: co,
            ctx_new: cn,
            header,
            lines,
            decision: Decision::Pending,
            note: String::new(),
            comments: Vec::new(),
            suggestions: Vec::new(),
            mechanical: None,
        });
    }
    hunks
}

fn format_header(co: &Range<usize>, cn: &Range<usize>, tail: &str) -> String {
    let start = |r: &Range<usize>| if r.is_empty() { r.start } else { r.start + 1 };
    format!(
        "@@ -{},{} +{},{} @@{tail}",
        start(co),
        co.len(),
        start(cn),
        cn.len()
    )
}

fn header_tail(header: &str) -> &str {
    header
        .strip_prefix("@@")
        .and_then(|r| r.find("@@").map(|i| &r[i + 2..]))
        .unwrap_or("")
}

/// Contiguous clusters of changed (`Del` / `Add`) code lines inside `h`.
fn change_clusters(h: &Hunk) -> Vec<(usize, usize)> {
    let mut clusters = Vec::new();
    let mut start: Option<usize> = None;
    for (i, l) in h.lines.iter().enumerate() {
        if l.kind != Kind::Ctx && l.is_code() {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            clusters.push((s, i));
        }
    }
    if let Some(s) = start {
        clusters.push((s, h.lines.len()));
    }
    clusters
}

/// Whether `h` has multiple change clusters separated by internal context lines
/// and can be split into independent sub-hunks.
pub fn can_split_hunk(h: &Hunk) -> bool {
    change_clusters(h).len() >= 2
}

/// Split a multi-change hunk into smaller sub-hunks at internal context boundaries
/// (like `git add -p`'s `s`), preserving existing decisions, notes, line decisions,
/// line comments and suggested edits. Returns `None` if `h` has fewer than two
/// change clusters, or a suggested edit changes lines no sub-hunk would show (it
/// would be lost).
pub fn split_hunk(h: &Hunk) -> Option<Vec<Hunk>> {
    let clusters = change_clusters(h);
    if clusters.len() < 2 {
        return None;
    }
    let tail = header_tail(&h.header);
    let mut spans: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(clusters.len());
    let mut out: Vec<Hunk> = Vec::with_capacity(clusters.len());

    for (idx, &(s, e)) in clusters.iter().enumerate() {
        let pre_bound = if idx == 0 {
            0
        } else {
            let prev_e = clusters[idx - 1].1;
            prev_e + (s - prev_e).div_ceil(2)
        };
        let post_bound = if idx + 1 == clusters.len() {
            h.lines.len()
        } else {
            let next_s = clusters[idx + 1].0;
            e + (next_s - e).div_ceil(2)
        };
        let pre_start = pre_bound.max(s.saturating_sub(CONTEXT));
        let post_end = post_bound.min(e + CONTEXT);
        let pre_len = s - pre_start;
        let post_len = post_end - e;

        let dels: Vec<usize> = h.lines[s..e]
            .iter()
            .filter(|l| l.kind == Kind::Del)
            .filter_map(|l| l.old_no)
            .collect();
        let old = match (dels.first(), dels.last()) {
            (Some(&a), Some(&b)) => (a - 1)..b,
            _ => {
                let o = h.lines[..s]
                    .iter()
                    .rev()
                    .find_map(|l| l.old_no)
                    .unwrap_or(h.ctx_old.start);
                o..o
            }
        };

        let adds: Vec<usize> = h.lines[s..e]
            .iter()
            .filter(|l| l.kind == Kind::Add)
            .filter_map(|l| l.new_no)
            .collect();
        let new = match (adds.first(), adds.last()) {
            (Some(&a), Some(&b)) => (a - 1)..b,
            _ => {
                let n = h.lines[..s]
                    .iter()
                    .rev()
                    .find_map(|l| l.new_no)
                    .unwrap_or(h.ctx_new.start);
                n..n
            }
        };

        let ctx_old = old.start.saturating_sub(pre_len)..(old.end + post_len);
        let ctx_new = new.start.saturating_sub(pre_len)..(new.end + post_len);
        let header = format_header(&ctx_old, &ctx_new, tail);
        let lines = h.lines[pre_start..post_end].to_vec();

        spans.push((pre_start, post_end, s, e));
        out.push(Hunk {
            old,
            new,
            ctx_old,
            ctx_new,
            header,
            lines,
            decision: h.decision,
            note: h.note.clone(),
            comments: Vec::new(),
            suggestions: Vec::new(),
            mechanical: None,
        });
    }

    let pick_owner = |first: usize, last: usize| -> usize {
        // Prefer the sub-hunk whose changed lines overlap [first, last], else the
        // one whose context span covers the midpoint.
        if let Some(i) = spans
            .iter()
            .position(|&(_, _, s, e)| first < e && last >= s)
        {
            return i;
        }
        let mid = (first + last) / 2;
        spans
            .iter()
            .enumerate()
            .min_by_key(|&(_, &(ps, pe, s, e))| {
                let contains = usize::from(!(first >= ps && last < pe));
                let dist = if mid < s {
                    s - mid
                } else if mid >= e {
                    mid - e + 1
                } else {
                    0
                };
                (contains, dist)
            })
            .map_or(0, |(i, _)| i)
    };

    for c in &h.comments {
        let owner = pick_owner(c.first, c.last);
        let ps = spans[owner].0;
        let max_li = out[owner].lines.len().saturating_sub(1);
        let first = c.first.saturating_sub(ps).min(max_li);
        let last = c.last.saturating_sub(ps).min(max_li).max(first);
        out[owner].comments.push(super::LineComment {
            first,
            last,
            text: c.text.clone(),
        });
    }

    for sug in &h.suggestions {
        match sug.range {
            Some((a, b)) => {
                if let Some((owner, &(ps, _, _, _))) = spans
                    .iter()
                    .enumerate()
                    .find(|&(_, &(ps, pe, _, _))| a >= ps && b < pe)
                {
                    let max_li = out[owner].lines.len().saturating_sub(1);
                    let first = a.saturating_sub(ps).min(max_li);
                    let last = b.saturating_sub(ps).min(max_li).max(first);
                    out[owner].suggestions.push(SuggestedEdit {
                        range: Some((first, last)),
                        original: sug.original.clone(),
                        edited: sug.edited.clone(),
                    });
                } else if !distribute_suggestion(h, sug, &mut out) {
                    return None;
                }
            }
            None => {
                if !distribute_suggestion(h, sug, &mut out) {
                    return None;
                }
            }
        }
    }

    for sub in &mut out {
        sub.sync_decision_from_lines();
    }
    Some(out)
}

/// Map a whole-hunk or cross-cluster `SuggestedEdit` onto whichever split sub-hunks
/// contain the suggested changes. A change that spans sub-hunks is cut at their
/// boundary: each one removes its own part of the lines, and the first one holds
/// the replacement, so applying every part gives the original edit. False (and
/// nothing added) when part of the edit falls outside every sub-hunk, where no
/// sub-hunk could carry it.
fn distribute_suggestion(h: &Hunk, sug: &SuggestedEdit, subs: &mut [Hunk]) -> bool {
    let (_, base, after) = splice_suggested_lines(h, sug);
    if base == after {
        return true;
    }
    let base_start = first_new_line_no(h);
    let ops = capture_diff_slices_deadline(
        Algorithm::Histogram,
        &base,
        &after,
        Some(Instant::now() + HUNK_DIFF_DEADLINE),
    );
    // Each sub-hunk's new-side lines, as a range of `base`.
    let spans: Vec<(usize, usize)> = subs
        .iter()
        .map(|sub| {
            let start = first_new_line_no(sub)
                .saturating_sub(base_start)
                .min(base.len());
            let len = sub
                .lines
                .iter()
                .filter(|l| l.kind != Kind::Del && l.is_code())
                .count();
            (start, (start + len).min(base.len()))
        })
        .collect();
    // Per sub-hunk: the lines of `base` it replaces, and with what.
    let mut edits: Vec<Vec<(usize, usize, &[String])>> = vec![Vec::new(); subs.len()];
    for op in &ops {
        if op.tag() == DiffTag::Equal {
            continue;
        }
        let o = op.old_range();
        let repl = &after[op.new_range()];
        if o.is_empty() {
            // An insertion goes to the first sub-hunk it touches, even at its
            // very edge: on a boundary between two, the earlier one.
            let Some(i) = spans
                .iter()
                .position(|&(s, e)| s <= o.start && o.start <= e)
            else {
                return false;
            };
            edits[i].push((o.start, o.start, repl));
            continue;
        }
        let mut covered = o.start;
        for (i, &(s, e)) in spans.iter().enumerate() {
            let (from, to) = (o.start.max(s), o.end.min(e));
            if from >= to {
                continue;
            }
            if from > covered {
                // Lines in between that no sub-hunk shows.
                return false;
            }
            let with: &[String] = if covered == o.start { repl } else { &[] };
            edits[i].push((from, to, with));
            covered = to;
        }
        if covered < o.end {
            return false;
        }
    }
    for ((sub, &(start, end)), edits) in subs.iter_mut().zip(&spans).zip(edits) {
        if edits.is_empty() {
            continue;
        }
        let mut edited: Vec<&str> = Vec::new();
        let mut cursor = start;
        for (from, to, with) in edits {
            edited.extend(base[cursor..from].iter().map(String::as_str));
            edited.extend(with.iter().map(String::as_str));
            cursor = to;
        }
        edited.extend(base[cursor..end].iter().map(String::as_str));
        let original = base[start..end].join("\n");
        let edited = edited.join("\n");
        if original != edited {
            sub.suggestions.push(SuggestedEdit {
                range: None,
                original,
                edited,
            });
        }
    }
    true
}

fn first_new_line_no(h: &Hunk) -> usize {
    h.lines
        .iter()
        .filter(|l| l.kind != Kind::Del && l.is_code())
        .find_map(|l| l.new_no)
        .unwrap_or(h.ctx_new.start + 1)
}

fn splice_suggested_lines(h: &Hunk, sug: &SuggestedEdit) -> (usize, Vec<String>, Vec<String>) {
    let base: Vec<String> = h
        .lines
        .iter()
        .filter(|l| l.kind != Kind::Del && l.is_code())
        .map(|l| l.text.clone())
        .collect();
    let (rep_start, rep_end) = match sug.range {
        None => (0, base.len()),
        Some((first, last)) => {
            let last = last.min(h.lines.len().saturating_sub(1));
            if first > last {
                (0, 0)
            } else {
                let pre = h.lines[..first]
                    .iter()
                    .filter(|l| l.kind != Kind::Del && l.is_code())
                    .count();
                let span = h.lines[first..=last]
                    .iter()
                    .filter(|l| l.kind != Kind::Del && l.is_code())
                    .count();
                (pre, pre + span)
            }
        }
    };
    let norm = sug.edited.replace("\r\n", "\n");
    let edited: Vec<String> = if norm.is_empty() {
        Vec::new()
    } else {
        norm.split('\n').map(String::from).collect()
    };
    let mut after = Vec::with_capacity(base.len() + edited.len());
    after.extend_from_slice(&base[..rep_start]);
    after.extend(edited);
    after.extend_from_slice(&base[rep_end..]);
    (first_new_line_no(h), base, after)
}

/// Compute unified diff hunks comparing `h`'s new-side code against `sug`.
pub fn suggested_diff(h: &Hunk, sug: &SuggestedEdit) -> Vec<Hunk> {
    let (base_start, base, after) = splice_suggested_lines(h, sug);
    if base == after {
        return Vec::new();
    }
    let ops = capture_diff_slices_deadline(
        Algorithm::Histogram,
        &base,
        &after,
        Some(Instant::now() + HUNK_DIFF_DEADLINE),
    );
    let mut hunks = build_hunks(&base, &after, ops);
    let offset = base_start.saturating_sub(1);
    for sh in &mut hunks {
        sh.old = (sh.old.start + offset)..(sh.old.end + offset);
        sh.new = (sh.new.start + offset)..(sh.new.end + offset);
        sh.ctx_old = (sh.ctx_old.start + offset)..(sh.ctx_old.end + offset);
        sh.ctx_new = (sh.ctx_new.start + offset)..(sh.ctx_new.end + offset);
        sh.header = format_header(&sh.ctx_old, &sh.ctx_new, "");
        for l in &mut sh.lines {
            if let Some(o) = &mut l.old_no {
                *o += offset;
            }
            if let Some(n) = &mut l.new_no {
                *n += offset;
            }
        }
    }
    hunks
}

/// Format `sug` as a clean unified diff block against `h`'s new-side code.
pub fn format_suggested_diff(h: &Hunk, sug: &SuggestedEdit) -> String {
    use std::fmt::Write as _;
    let hunks = suggested_diff(h, sug);
    if hunks.is_empty() {
        return String::new();
    }
    let mut s = String::new();
    for sh in &hunks {
        let _ = writeln!(s, "{}", sh.header);
        for l in &sh.lines {
            let p = match l.kind {
                Kind::Ctx => ' ',
                Kind::Del => '-',
                Kind::Add => '+',
            };
            let _ = writeln!(s, "{p}{}", l.text);
        }
    }
    s
}

/// Mark the words that changed in each removed line and the added line paired with
/// it (paired as in the split view).
fn emphasize(lines: &mut [DLine]) {
    for (d, a) in split_pairs(lines) {
        let (Some(d), Some(a)) = (d, a) else { continue };
        if lines[d].kind != Kind::Del || lines[a].kind != Kind::Add {
            continue;
        }
        let (old, new) = word_diff(&lines[d].text, &lines[a].text);
        lines[d].emph = old;
        lines[a].emph = new;
    }
}

/// Words, runs of whitespace, and single punctuation characters.
fn tokens(s: &str) -> Vec<&str> {
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let mut out = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let k = class(c);
        let mut end = i + c.len_utf8();
        if k != 2 {
            while let Some(&(j, d)) = it.peek() {
                if class(d) != k {
                    break;
                }
                end = j + d.len_utf8();
                it.next();
            }
        }
        out.push(&s[i..end]);
    }
    out
}

/// Byte ranges that differ between `old` and `new`, word by word, for each side.
/// Both empty when the lines share less than half their content: marking nearly
/// everything would only add noise.
pub fn word_diff(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    const MAX: usize = 2_000;
    if old.len() > MAX || new.len() > MAX {
        return Default::default();
    }
    let solid = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
    let (solid_old, solid_new) = (solid(old), solid(new));
    let longest = solid_old.max(solid_new);
    // Quick upper-bound check: even if every non-whitespace char of the shorter
    // line matched, it couldn't reach half of the longer line.
    if longest == 0 || solid_old.min(solid_new) * 2 < longest {
        return Default::default();
    }
    let (a, b) = (tokens(old), tokens(new));
    let offsets = |t: &[&str]| -> Vec<usize> {
        let mut v = vec![0];
        for tok in t {
            v.push(v[v.len() - 1] + tok.len());
        }
        v
    };
    let (oa, ob) = (offsets(&a), offsets(&b));
    let deadline = Instant::now() + WORD_DIFF_DEADLINE;
    let mut ops = capture_diff_slices_deadline(Algorithm::Myers, &a, &b, Some(deadline));
    shift_semantic_boundaries(&a, &b, &mut ops);
    let (mut ea, mut eb, mut same) = (Vec::new(), Vec::new(), 0);
    for op in ops {
        let (tag, o, n) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            same += a[o].iter().map(|t| solid(t)).sum::<usize>();
            continue;
        }
        if !o.is_empty() {
            ea.push(oa[o.start]..oa[o.end]);
        }
        if !n.is_empty() {
            eb.push(ob[n.start]..ob[n.end]);
        }
    }
    if same * 2 < longest {
        return Default::default();
    }
    (join_ranges(ea, old), join_ranges(eb, new))
}

/// Score a token boundary for readability (higher is a cleaner split point),
/// following `similar`'s `semantic_boundary_score` heuristic.
fn boundary_score(seq: &[&str], left_end: usize, right_start: usize) -> usize {
    if left_end == 0 || right_start >= seq.len() {
        return 6;
    }
    let Some(c1) = seq[left_end - 1].chars().next_back() else {
        return 0;
    };
    let Some(c2) = seq[right_start].chars().next() else {
        return 0;
    };
    let non_alnum1 = !c1.is_alphanumeric() && c1 != '_';
    let non_alnum2 = !c2.is_alphanumeric() && c2 != '_';
    let ws1 = non_alnum1 && c1.is_whitespace();
    let ws2 = non_alnum2 && c2.is_whitespace();
    if non_alnum1 && !ws1 && ws2 {
        3
    } else if ws1 || ws2 {
        2
    } else if non_alnum1 || non_alnum2 {
        1
    } else {
        0
    }
}

/// Shift single-sided `Insert` / `Delete` ops sandwiched between two `Equal`
/// ops across repeated tokens to land on cleaner semantic boundaries
/// (punctuation/whitespace rather than mid-expression).
fn shift_semantic_boundaries(a: &[&str], b: &[&str], ops: &mut [DiffOp]) {
    if ops.len() < 3 {
        return;
    }
    for i in 1..ops.len() - 1 {
        let (prev, edit, next) = (ops[i - 1], ops[i], ops[i + 1]);
        match (prev, edit, next) {
            (
                DiffOp::Equal {
                    old_index: po,
                    new_index: pn,
                    len: plen,
                },
                DiffOp::Insert {
                    old_index: eo,
                    new_index: en,
                    new_len: elen,
                },
                DiffOp::Equal {
                    old_index: no,
                    new_index: nn,
                    len: nlen,
                },
            ) => {
                // Slide left as far as possible while prev's tail matches edit's tail.
                let mut left_shift = 0;
                while left_shift < plen
                    && left_shift < elen
                    && b[pn + plen - 1 - left_shift] == b[en + elen - 1 - left_shift]
                {
                    left_shift += 1;
                }
                let mut p_len = plen - left_shift;
                let mut e_old = eo - left_shift;
                let mut e_new = en - left_shift;
                let mut n_old = no - left_shift;
                let mut n_new = nn - left_shift;
                let mut n_len = nlen + left_shift;

                let mut best = (p_len, e_old, e_new, n_old, n_new, n_len);
                let mut best_score =
                    boundary_score(b, pn + p_len, e_new) + boundary_score(b, e_new + elen, n_new);

                // Slide right while edit's head matches next's head, keeping the highest score.
                while n_len > 0 && elen > 0 && b[e_new] == b[n_new] {
                    p_len += 1;
                    e_old += 1;
                    e_new += 1;
                    n_old += 1;
                    n_new += 1;
                    n_len -= 1;
                    let score = boundary_score(b, pn + p_len, e_new)
                        + boundary_score(b, e_new + elen, n_new);
                    if score >= best_score {
                        best_score = score;
                        best = (p_len, e_old, e_new, n_old, n_new, n_len);
                    }
                }
                let (p_len, e_old, e_new, n_old, n_new, n_len) = best;
                ops[i - 1] = DiffOp::Equal {
                    old_index: po,
                    new_index: pn,
                    len: p_len,
                };
                ops[i] = DiffOp::Insert {
                    old_index: e_old,
                    new_index: e_new,
                    new_len: elen,
                };
                ops[i + 1] = DiffOp::Equal {
                    old_index: n_old,
                    new_index: n_new,
                    len: n_len,
                };
            }
            (
                DiffOp::Equal {
                    old_index: po,
                    new_index: pn,
                    len: plen,
                },
                DiffOp::Delete {
                    old_index: eo,
                    old_len: elen,
                    new_index: en,
                },
                DiffOp::Equal {
                    old_index: no,
                    new_index: nn,
                    len: nlen,
                },
            ) => {
                let mut left_shift = 0;
                while left_shift < plen
                    && left_shift < elen
                    && a[po + plen - 1 - left_shift] == a[eo + elen - 1 - left_shift]
                {
                    left_shift += 1;
                }
                let mut p_len = plen - left_shift;
                let mut e_old = eo - left_shift;
                let mut e_new = en - left_shift;
                let mut n_old = no - left_shift;
                let mut n_new = nn - left_shift;
                let mut n_len = nlen + left_shift;

                let mut best = (p_len, e_old, e_new, n_old, n_new, n_len);
                let mut best_score =
                    boundary_score(a, po + p_len, e_old) + boundary_score(a, e_old + elen, n_old);

                while n_len > 0 && elen > 0 && a[e_old] == a[n_old] {
                    p_len += 1;
                    e_old += 1;
                    e_new += 1;
                    n_old += 1;
                    n_new += 1;
                    n_len -= 1;
                    let score = boundary_score(a, po + p_len, e_old)
                        + boundary_score(a, e_old + elen, n_old);
                    if score >= best_score {
                        best_score = score;
                        best = (p_len, e_old, e_new, n_old, n_new, n_len);
                    }
                }
                let (p_len, e_old, e_new, n_old, n_new, n_len) = best;
                ops[i - 1] = DiffOp::Equal {
                    old_index: po,
                    new_index: pn,
                    len: p_len,
                };
                ops[i] = DiffOp::Delete {
                    old_index: e_old,
                    old_len: elen,
                    new_index: e_new,
                };
                ops[i + 1] = DiffOp::Equal {
                    old_index: n_old,
                    new_index: n_new,
                    len: n_len,
                };
            }
            _ => {}
        }
    }
}

/// Merge ranges separated only by whitespace, so a changed phrase reads as one, and
/// trim the whitespace at their edges (unless whitespace is all that changed).
fn join_ranges(ranges: Vec<Range<usize>>, s: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        let text = &s[r.clone()];
        let trimmed = text.trim();
        let r = if trimmed.is_empty() {
            r
        } else {
            let lead = text.len() - text.trim_start().len();
            r.start + lead..r.start + lead + trimmed.len()
        };
        match out.last_mut() {
            Some(last) if s[last.end..r.start].chars().all(char::is_whitespace) => last.end = r.end,
            _ => out.push(r),
        }
    }
    out
}

/// Split consecutive pieces of a line (`segs`, e.g. highlighted spans) at the edges
/// of `emph`, flagging the pieces inside an emphasized range.
pub fn cut_emph<'a, T: Copy>(
    segs: impl IntoIterator<Item = (&'a str, T)>,
    emph: &[Range<usize>],
) -> Vec<(&'a str, T, bool)> {
    let mut out = Vec::new();
    let mut pos = 0;
    for (text, t) in segs {
        let mut rest = text;
        while !rest.is_empty() {
            let (inside, until) = match emph.iter().find(|r| r.end > pos) {
                Some(r) if r.start <= pos => (true, r.end),
                Some(r) => (false, r.start),
                None => (false, usize::MAX),
            };
            let mut take = (until - pos).min(rest.len());
            while !rest.is_char_boundary(take) {
                take += 1;
            }
            out.push((&rest[..take], t, inside));
            rest = &rest[take..];
            pos += take;
        }
    }
    out
}

/// A row of the side-by-side view: indices of its old-side and new-side lines.
pub type Pair = (Option<usize>, Option<usize>);

/// Lines of a diff paired for the side-by-side view, as indices into it: context
/// lines sit on both sides, and each run of removed and added lines is aligned by
/// token similarity so modified lines sit across from their counterparts (with
/// blank spacers for genuinely inserted or deleted lines).
pub fn split_pairs(lines: &[DLine]) -> Vec<Pair> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == Kind::Ctx {
            out.push((Some(i), Some(i)));
            i += 1;
            continue;
        }
        let dels: Vec<usize> = (i..lines.len())
            .take_while(|&j| lines[j].kind == Kind::Del)
            .collect();
        let after = i + dels.len();
        let adds: Vec<usize> = (after..lines.len())
            .take_while(|&j| lines[j].kind == Kind::Add)
            .collect();
        pair_block(lines, &dels, &adds, &mut out);
        i = after + adds.len();
    }
    out
}

/// Pair a contiguous block of removed lines (`dels`) and added lines (`adds`).
/// Finds the highest-similarity order-preserving anchor matches, then compacts
/// any unmatched slices between anchors side-by-side.
fn pair_block(lines: &[DLine], dels: &[usize], adds: &[usize], out: &mut Vec<Pair>) {
    let m = dels.len();
    let n = adds.len();
    if m == 0 || n == 0 || (m == 1 && n == 1) || m > 150 || n > 150 || m * n > 20_000 {
        for k in 0..m.max(n) {
            out.push((dels.get(k).copied(), adds.get(k).copied()));
        }
        return;
    }

    // Minimum token-overlap similarity (0..=100) to anchor a removed line with an added line.
    const MIN_SIM: u32 = 40;
    let del_toks: Vec<Vec<&str>> = dels.iter().map(|&i| solid_tokens(&lines[i].text)).collect();
    let add_toks: Vec<Vec<&str>> = adds.iter().map(|&i| solid_tokens(&lines[i].text)).collect();

    // Precompute pairwise similarity scores.
    let mut sim = vec![0u32; m * n];
    for (di, dt) in del_toks.iter().enumerate() {
        for (ai, at) in add_toks.iter().enumerate() {
            sim[di * n + ai] = token_similarity(dt, at);
        }
    }

    // Bottom-up DP for maximum total similarity of order-preserving anchors.
    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];
    for di in (0..m).rev() {
        for ai in (0..n).rev() {
            let mut best = dp[(di + 1) * cols + ai].max(dp[di * cols + (ai + 1)]);
            let s = sim[di * n + ai];
            if s >= MIN_SIM {
                best = best.max(s + dp[(di + 1) * cols + (ai + 1)]);
            }
            dp[di * cols + ai] = best;
        }
    }

    // Reconstruct anchors and emit compacted unmatched slices between them.
    let mut anchors = Vec::new();
    let (mut di, mut ai) = (0, 0);
    while di < m && ai < n {
        let s = sim[di * n + ai];
        if s >= MIN_SIM && dp[di * cols + ai] == s + dp[(di + 1) * cols + (ai + 1)] {
            anchors.push((di, ai));
            di += 1;
            ai += 1;
        } else if dp[(di + 1) * cols + ai] >= dp[di * cols + (ai + 1)] {
            di += 1;
        } else {
            ai += 1;
        }
    }

    let mut d_pos = 0;
    let mut a_pos = 0;
    for (ad, aa) in anchors {
        let dl = ad - d_pos;
        let al = aa - a_pos;
        for k in 0..dl.max(al) {
            out.push((
                (k < dl).then(|| dels[d_pos + k]),
                (k < al).then(|| adds[a_pos + k]),
            ));
        }
        out.push((Some(dels[ad]), Some(adds[aa])));
        d_pos = ad + 1;
        a_pos = aa + 1;
    }
    let dl = m - d_pos;
    let al = n - a_pos;
    for k in 0..dl.max(al) {
        out.push((
            (k < dl).then(|| dels[d_pos + k]),
            (k < al).then(|| adds[a_pos + k]),
        ));
    }
}

/// Non-whitespace tokens of `s`, sorted for fast multiset overlap.
fn solid_tokens(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = tokens(s)
        .into_iter()
        .filter(|t| !t.chars().all(char::is_whitespace))
        .collect();
    v.sort_unstable();
    v
}

/// Dice similarity (0..=100) between two sorted non-whitespace token lists,
/// weighted by character length.
fn token_similarity(a: &[&str], b: &[&str]) -> u32 {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let total: usize = a.iter().chain(b).map(|t| t.chars().count()).sum();
    if total == 0 {
        return 0;
    }
    let (mut i, mut j, mut shared) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(b[j]) {
            std::cmp::Ordering::Equal => {
                shared += a[i].chars().count();
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    ((shared * 200) / total) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::{NEW, OLD, file};
    use crate::diff::*;

    #[test]
    fn two_hunks() {
        let f = file(OLD, NEW);
        assert_eq!(f.hunks.len(), 2);
        assert_eq!(f.new[f.hunks[0].new.clone()].concat(), "B\n");
    }

    #[test]
    fn split_pairs_match_removed_with_added() {
        let f = file("a\nb\nc\nd\n", "a\nB\nC\nX\nd\n");
        let lines = &f.hunks[0].lines;
        let text = |i: Option<usize>| i.map_or("", |i| lines[i].text.as_str());
        let rows: Vec<(&str, &str)> = split_pairs(lines)
            .into_iter()
            .map(|(l, r)| (text(l), text(r)))
            .collect();
        assert_eq!(
            rows,
            [("a", "a"), ("b", "B"), ("c", "C"), ("", "X"), ("d", "d")]
        );
        // only removals
        let g = file("a\nb\nc\n", "a\nc\n");
        let pairs = split_pairs(&g.hunks[0].lines);
        assert_eq!(pairs.iter().filter(|p| p.1.is_none()).count(), 1);
        assert_eq!(pairs.len(), g.hunks[0].lines.len());
    }

    #[test]
    fn word_diff_marks_changed_words() {
        let (old, new) = word_diff("let x = foo(a, b);", "let x = bar(a, c);");
        let at = |s: &str, r: &[Range<usize>]| {
            r.iter()
                .map(|r| s[r.clone()].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(at("let x = foo(a, b);", &old), ["foo", "b"]);
        assert_eq!(at("let x = bar(a, c);", &new), ["bar", "c"]);
        // Rewritten lines get no emphasis at all.
        assert_eq!(word_diff("alpha beta", "gamma delta"), (vec![], vec![]));
        // Words separated only by spaces merge into one range.
        let (o, _) = word_diff(
            "call(one two, keep_this_long_name)",
            "call(three four, keep_this_long_name)",
        );
        assert_eq!(at("call(one two, keep_this_long_name)", &o), ["one two"]);
    }

    #[test]
    fn hunks_pair_removed_and_added_lines_for_emphasis() {
        let f = file("a\nfn run(x: u8) {}\nc\n", "a\nfn run(x: u16) {}\nc\n");
        let lines = &f.hunks[0].lines;
        let del = lines.iter().find(|l| l.kind == Kind::Del).unwrap();
        let add = lines.iter().find(|l| l.kind == Kind::Add).unwrap();
        assert_eq!(&del.text[del.emph[0].clone()], "u8");
        assert_eq!(&add.text[add.emph[0].clone()], "u16");
        assert!(
            lines
                .iter()
                .filter(|l| l.kind == Kind::Ctx)
                .all(|l| l.emph.is_empty())
        );
    }

    #[test]
    fn cut_emph_splits_spans_at_edges() {
        let segs = [("let ", 1), ("x = 10", 2)];
        let got = cut_emph(segs, &[2..5, 9..10]);
        assert_eq!(
            got,
            [
                ("le", 1, false),
                ("t ", 1, true),
                ("x", 2, true),
                (" = 1", 2, false),
                ("0", 2, true)
            ]
        );
    }

    #[test]
    fn split_pairs_aligns_similar_lines_across_insertions() {
        let f = file(
            "ctx\nlet total = compute_sum(items, 10);\nend\n",
            "ctx\n// New comment before the call.\nlet total = compute_sum(items, 20);\nend\n",
        );
        let lines = &f.hunks[0].lines;
        let text = |i: Option<usize>| i.map_or("", |i| lines[i].text.as_str());
        let rows: Vec<(&str, &str)> = split_pairs(lines)
            .into_iter()
            .map(|(l, r)| (text(l), text(r)))
            .collect();
        assert_eq!(
            rows,
            [
                ("ctx", "ctx"),
                ("", "// New comment before the call."),
                (
                    "let total = compute_sum(items, 10);",
                    "let total = compute_sum(items, 20);"
                ),
                ("end", "end"),
            ]
        );
        // Word-diff emphasis also lands on the aligned pair.
        let del = lines.iter().find(|l| l.kind == Kind::Del).unwrap();
        let add = lines
            .iter()
            .find(|l| l.text.contains("compute_sum") && l.kind == Kind::Add)
            .unwrap();
        assert_eq!(&del.text[del.emph[0].clone()], "10");
        assert_eq!(&add.text[add.emph[0].clone()], "20");
    }

    #[test]
    fn compute_hunks_ignore_ws_hides_indentation_only_edits() {
        let old = split_lines("fn f() {\n    let x = 1;\n    let y = 2;\n}\n");
        let new = split_lines("fn f() {\n        let x = 1;\n    let y = 3;\n}\n");
        let regular = compute_hunks(&old, &new);
        assert_eq!(
            regular[0]
                .lines
                .iter()
                .filter(|l| l.kind == Kind::Del)
                .count(),
            2
        );

        let no_ws = compute_hunks_ignore_ws(&old, &new);
        assert_eq!(no_ws.len(), 1);
        let dels: Vec<&str> = no_ws[0]
            .lines
            .iter()
            .filter(|l| l.kind == Kind::Del)
            .map(|l| l.text.as_str())
            .collect();
        let adds: Vec<&str> = no_ws[0]
            .lines
            .iter()
            .filter(|l| l.kind == Kind::Add)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(dels, ["    let y = 2;"]);
        assert_eq!(adds, ["    let y = 3;"]);
    }

    #[test]
    fn split_hunk_divides_at_internal_context_and_maps_comments_and_lines() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nF\ng\nh\n";
        let f = file(old, new);
        assert_eq!(f.hunks.len(), 1);
        let mut h = f.hunks[0].clone();
        assert!(can_split_hunk(&h));
        h.comments.push(LineComment {
            first: 1,
            last: 2,
            text: "fix b".into(),
        });
        h.lines[1].decision = Some(Decision::Reject);
        let parts = split_hunk(&h).unwrap();
        assert_eq!(parts.len(), 2);
        assert!(!can_split_hunk(&parts[0]));
        assert!(!can_split_hunk(&parts[1]));
        assert_eq!(parts[0].comments.len(), 1);
        assert_eq!(parts[0].comments[0].text, "fix b");
        assert!(parts[1].comments.is_empty());
        assert_eq!(parts[0].lines[1].decision, Some(Decision::Reject));
        // Context ranges remain non-overlapping and reconstruct the same changed lines.
        assert!(parts[0].ctx_new.end <= parts[1].ctx_new.start);
        assert!(parts[0].lines.iter().any(|l| l.text == "B"));
        assert!(parts[1].lines.iter().any(|l| l.text == "F"));
    }

    /// Split `a/-b+B/c/d` | `e/-f+F/g/h` with a whole-hunk suggested edit, and
    /// return each part's suggestion (edited text, or None).
    fn split_with_suggestion(edited: &str) -> Vec<Option<String>> {
        let f = file("a\nb\nc\nd\ne\nf\ng\nh\n", "a\nB\nc\nd\ne\nF\ng\nh\n");
        let mut h = f.hunks[0].clone();
        let (orig, _) = h.suggest_prefill(None).unwrap();
        assert_eq!(orig, "a\nB\nc\nd\ne\nF\ng\nh");
        h.suggestions.push(SuggestedEdit {
            range: None,
            original: orig,
            edited: edited.into(),
        });
        let parts = split_hunk(&h).unwrap();
        assert_eq!(parts.len(), 2);
        // Applying every part's suggestion gives the whole edit back.
        let applied: Vec<String> = parts
            .iter()
            .map(|p| match p.suggestions.as_slice() {
                [] => p.suggest_prefill(None).unwrap().0,
                [s] => {
                    assert_eq!(s.original, p.suggest_prefill(None).unwrap().0);
                    s.edited.clone()
                }
                more => panic!("one suggestion per part, got {}", more.len()),
            })
            .filter(|t| !t.is_empty())
            .collect();
        assert_eq!(applied.join("\n"), edited);
        parts
            .iter()
            .map(|p| p.suggestions.first().map(|s| s.edited.clone()))
            .collect()
    }

    #[test]
    fn splitting_cuts_a_suggested_edit_across_the_boundary() {
        // d, e and F become X: the change starts in the first part, ends in the second.
        assert_eq!(
            split_with_suggestion("a\nB\nc\nX\ng\nh"),
            [Some("a\nB\nc\nX".into()), Some("g\nh".into())]
        );
        // Deleting across the boundary.
        assert_eq!(
            split_with_suggestion("a\nB\nc\ng\nh"),
            [Some("a\nB\nc".into()), Some("g\nh".into())]
        );
    }

    #[test]
    fn splitting_keeps_suggested_insertions_in_context_lines() {
        // Into the trailing and leading context of the parts.
        assert_eq!(
            split_with_suggestion("a\nB\nc\nd\ne\nF\ng\nNEW\nh"),
            [None, Some("e\nF\ng\nNEW\nh".into())]
        );
        assert_eq!(
            split_with_suggestion("TOP\na\nB\nc\nd\ne\nF\ng\nh"),
            [Some("TOP\na\nB\nc\nd".into()), None]
        );
        // On the boundary between the parts: one of them, not both.
        assert_eq!(
            split_with_suggestion("a\nB\nc\nd\nMID\ne\nF\ng\nh"),
            [Some("a\nB\nc\nd\nMID".into()), None]
        );
    }

    #[test]
    fn suggested_diff_computes_clean_unified_patch() {
        let f = file("a\nb\nc\n", "a\nB\nc\n");
        let h = &f.hunks[0];
        let (orig, prefill) = h.suggest_prefill(None).unwrap();
        assert_eq!(orig, "a\nB\nc");
        assert_eq!(prefill, "a\nB\nc");
        let diff = format_suggested_diff(
            h,
            &SuggestedEdit {
                range: None,
                original: orig,
                edited: "a\nBetter\nc".into(),
            },
        );
        assert!(diff.contains("-B\n+Better\n"), "{diff}");
        assert!(!diff.contains("-a\n"), "{diff}");
    }

    #[test]
    fn word_diff_shifts_ambiguous_insertions_to_clean_boundaries() {
        // Inserting a duplicate argument `a, ` should highlight cleanly at the
        // separator/argument boundary rather than straddling tokens awkwardly.
        let old = "call(a, b, keep_this_long_name)";
        let new = "call(a, a, b, keep_this_long_name)";
        let (o, n) = word_diff(old, new);
        assert!(o.is_empty());
        assert_eq!(n.len(), 1);
        let highlighted = &new[n[0].clone()];
        assert!(
            highlighted == "a," || highlighted == ", a",
            "unexpected highlight: {highlighted:?}"
        );
    }

    #[test]
    fn compute_hunks_with_supports_all_algorithms() {
        let old = split_lines("fn a() {\n    work_a();\n}\n");
        let new = split_lines("fn b() {\n    work_b();\n}\n\nfn a() {\n    work_a();\n}\n");
        for alg in [
            DiffAlgorithm::Histogram,
            DiffAlgorithm::Patience,
            DiffAlgorithm::Myers,
        ] {
            let hunks = compute_hunks_with(&old, &new, alg);
            assert_eq!(hunks.len(), 1, "{alg:?}");
            assert!(
                hunks[0]
                    .lines
                    .iter()
                    .any(|l| l.kind == Kind::Add && l.text == "fn b() {"),
                "{alg:?}"
            );
        }
        // Anchored algorithms (Histogram, Patience) keep `fn a()` intact without deleting `}`.
        for alg in [DiffAlgorithm::Histogram, DiffAlgorithm::Patience] {
            let hunks = compute_hunks_with(&old, &new, alg);
            assert!(
                hunks[0].lines.iter().all(|l| l.kind != Kind::Del),
                "{alg:?} should insert fn b() cleanly without deletions"
            );
        }
    }
}
