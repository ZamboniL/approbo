// SPDX-License-Identifier: GPL-3.0-or-later
//! Detect moved code blocks (within and across files), pure formatting changes,
//! and import-only reorders so large AI refactors can be collapsed and approved
//! safely.

use super::{FileDiff, Hunk, Kind};
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline, diff_ratio};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Upper bound on a single candidate pair comparison during move detection.
const MOVE_DIFF_DEADLINE: Duration = Duration::from_millis(50);

/// Minimum non-empty lines required for a block to be classified as moved.
const MIN_MOVE_LINES: usize = 4;

/// Minimum similarity ratio for a moved block (allows small edits inside a move).
const MIN_MOVE_RATIO: f32 = 0.80;

/// Most candidate pairs diffed in one review: past that, a huge refactor's
/// remaining pairs aren't checked for moves rather than stalling the load.
const MAX_MOVE_COMPARISONS: usize = 5_000;

/// Each distinct line of `lines` and how many times it occurs, in first-seen order.
fn line_counts(lines: &[String]) -> Vec<(&str, usize)> {
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<(&str, usize)> = Vec::new();
    for l in lines {
        match index.get(l.as_str()) {
            Some(&i) => out[i].1 += 1,
            None => {
                index.insert(l, out.len());
                out.push((l, 1));
            }
        }
    }
    out
}

/// Why a hunk is considered mechanical (moved, reformatted, or reordered imports).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mechanical {
    /// Block moved from or to another hunk in this review.
    Moved {
        /// Peer file path (source for `is_dest == true`, destination for `is_dest == false`).
        peer_path: String,
        /// 1-based starting line of the peer block.
        peer_line: usize,
        /// True when this hunk is the destination (added block), false when it is the origin (removed block).
        is_dest: bool,
        /// Non-empty lines matched verbatim (ignoring indentation).
        matched_lines: usize,
        /// Non-empty lines that differ inside the moved block (`0` = pure move).
        changed_lines: usize,
    },
    /// Every changed line is identical once whitespace and line wrapping are ignored.
    Formatting,
    /// Only import/use/include statements were reordered with no additions or removals.
    ImportsReordered,
}

impl Mechanical {
    /// True when the hunk contains no semantic edits and is safe to auto-collapse
    /// and approve with `Z` (approve mechanical).
    pub fn is_pure(&self) -> bool {
        match self {
            Mechanical::Formatting | Mechanical::ImportsReordered => true,
            Mechanical::Moved { changed_lines, .. } => *changed_lines == 0,
        }
    }

    /// Short banner label shown on the hunk header or collapsed row.
    pub fn banner(&self, current_path: &str) -> String {
        match self {
            Mechanical::Formatting => "≈ formatting only".to_owned(),
            Mechanical::ImportsReordered => "≈ imports reordered".to_owned(),
            Mechanical::Moved {
                peer_path,
                peer_line,
                is_dest,
                matched_lines,
                changed_lines,
            } => {
                let dir = if *is_dest { "moved from" } else { "moved to" };
                let loc = if peer_path == current_path {
                    format!("line {peer_line}")
                } else {
                    format!("{peer_path}:{peer_line}")
                };
                if *changed_lines == 0 {
                    format!("↔ {dir} {loc} ({matched_lines} lines, unchanged)")
                } else {
                    format!(
                        "↔ {dir} {loc} ({matched_lines} lines, {changed_lines} line{} changed)",
                        if *changed_lines == 1 { "" } else { "s" }
                    )
                }
            }
        }
    }
}

/// Annotate every hunk across `files` with [`Mechanical`] metadata when detected.
pub fn annotate(files: &mut [FileDiff]) {
    for f in files.iter_mut() {
        for h in &mut f.hunks {
            h.mechanical = None;
            if f.binary {
                continue;
            }
            if is_imports_reordered(h) {
                h.mechanical = Some(Mechanical::ImportsReordered);
            } else if is_formatting_only(h) {
                h.mechanical = Some(Mechanical::Formatting);
            }
        }
    }

    detect_moves(files);
}

fn is_formatting_only(h: &Hunk) -> bool {
    let mut del_tokens = String::new();
    let mut add_tokens = String::new();
    let mut has_del = false;
    let mut has_add = false;
    for l in &h.lines {
        match l.kind {
            Kind::Del => {
                has_del = true;
                for tok in l.text.split_whitespace() {
                    del_tokens.push_str(tok);
                }
            }
            Kind::Add => {
                has_add = true;
                for tok in l.text.split_whitespace() {
                    add_tokens.push_str(tok);
                }
            }
            Kind::Ctx => {}
        }
    }
    has_del && has_add && !del_tokens.is_empty() && del_tokens == add_tokens
}

fn looks_like_import(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("use ")
        || t.starts_with("pub use ")
        || t.starts_with("import ")
        || t.starts_with("from ")
        || t.starts_with("#include ")
        || t.starts_with("using ")
        || t.starts_with("require ")
        || t.starts_with("require(")
        || t.starts_with("extern crate ")
}

fn is_imports_reordered(h: &Hunk) -> bool {
    let mut dels: Vec<&str> = Vec::new();
    let mut adds: Vec<&str> = Vec::new();
    for l in &h.lines {
        let trimmed = l.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        match l.kind {
            Kind::Del => dels.push(trimmed),
            Kind::Add => adds.push(trimmed),
            Kind::Ctx => {}
        }
    }
    if dels.is_empty() || dels.len() != adds.len() {
        return false;
    }
    if !dels.iter().all(|l| looks_like_import(l)) || !adds.iter().all(|l| looks_like_import(l)) {
        return false;
    }
    dels.sort_unstable();
    adds.sort_unstable();
    dels == adds
}

struct Block {
    fi: usize,
    hi: usize,
    start_line: usize,
    lines: Vec<String>,
    /// Non-empty lines of the other kind in the hunk (additions in a removed
    /// block, removals in an added one): changes the move doesn't account for.
    other: usize,
}

fn extract_block(fi: usize, hi: usize, h: &Hunk, want: Kind) -> Option<Block> {
    let other = match want {
        Kind::Del => Kind::Add,
        Kind::Add => Kind::Del,
        Kind::Ctx => return None,
    };
    let mut lines = Vec::new();
    let mut other_non_empty = 0usize;
    let mut start_line = None;
    for l in &h.lines {
        let trimmed = l.text.trim();
        if l.kind == want {
            if start_line.is_none() {
                start_line = match want {
                    Kind::Del => l.old_no,
                    Kind::Add => l.new_no,
                    Kind::Ctx => None,
                };
            }
            if !trimmed.is_empty() {
                lines.push(trimmed.to_owned());
            }
        } else if l.kind == other && !trimmed.is_empty() {
            other_non_empty += 1;
        }
    }
    // Only treat a hunk as a move source/destination if it is overwhelmingly
    // deletions or additions (not an unrelated mixed edit).
    if lines.len() < MIN_MOVE_LINES || other_non_empty * 3 > lines.len() {
        return None;
    }
    Some(Block {
        fi,
        hi,
        start_line: start_line.unwrap_or(1),
        lines,
        other: other_non_empty,
    })
}

fn detect_moves(files: &mut [FileDiff]) {
    let mut dels = Vec::new();
    let mut adds = Vec::new();

    for (fi, f) in files.iter().enumerate() {
        if f.binary {
            continue;
        }
        for (hi, h) in f.hunks.iter().enumerate() {
            if h.mechanical.is_some() {
                continue;
            }
            if let Some(b) = extract_block(fi, hi, h, Kind::Del) {
                dels.push(b);
            } else if let Some(b) = extract_block(fi, hi, h, Kind::Add) {
                adds.push(b);
            }
        }
    }

    if dels.is_empty() || adds.is_empty() {
        return;
    }

    // Index normalized lines of `adds`, with how often each occurs, so we only run
    // a diff on pairs that could match well enough.
    let mut line_to_adds: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (ai, b) in adds.iter().enumerate() {
        for (line, n) in line_counts(&b.lines) {
            line_to_adds.entry(line).or_default().push((ai, n));
        }
    }

    struct Candidate {
        di: usize,
        ai: usize,
        matched: usize,
        changed: usize,
        ratio_bp: u32,
    }

    let mut candidates = Vec::new();
    let mut comparisons = 0usize;
    for (di, d) in dels.iter().enumerate() {
        // Lines both blocks have, each counted as often as the block with fewer
        // of it has it: a removed block full of `}` doesn't match one `}` many
        // times over. That's an upper bound on the lines a diff can match.
        let mut counts: HashMap<usize, usize> = HashMap::new();
        for (line, nd) in line_counts(&d.lines) {
            if let Some(list) = line_to_adds.get(line) {
                for &(ai, na) in list {
                    *counts.entry(ai).or_default() += nd.min(na);
                }
            }
        }
        // In order, so which pairs get compared doesn't depend on hashing.
        let mut counts: Vec<(usize, usize)> = counts.into_iter().collect();
        counts.sort_unstable();
        for (ai, shared) in counts {
            if shared < MIN_MOVE_LINES {
                continue;
            }
            let a = &adds[ai];
            if d.fi == a.fi && d.hi == a.hi {
                continue;
            }
            let total = (d.lines.len() + a.lines.len()) as f32;
            // Even if every shared line matched, the pair couldn't reach MIN_MOVE_RATIO.
            if 2.0 * shared as f32 / total < MIN_MOVE_RATIO {
                continue;
            }
            if comparisons == MAX_MOVE_COMPARISONS {
                break;
            }
            comparisons += 1;
            let deadline = Instant::now() + MOVE_DIFF_DEADLINE;
            let ops =
                capture_diff_slices_deadline(Algorithm::Myers, &d.lines, &a.lines, Some(deadline));
            let ratio = diff_ratio(&ops, d.lines.len(), a.lines.len());
            if ratio < MIN_MOVE_RATIO {
                continue;
            }
            let mut matched = 0usize;
            let mut del_diff = 0usize;
            let mut add_diff = 0usize;
            for op in &ops {
                match *op {
                    DiffOp::Equal { len, .. } => matched += len,
                    DiffOp::Delete { old_len, .. } => del_diff += old_len,
                    DiffOp::Insert { new_len, .. } => add_diff += new_len,
                    DiffOp::Replace {
                        old_len, new_len, ..
                    } => {
                        del_diff += old_len;
                        add_diff += new_len;
                    }
                }
            }
            if matched < MIN_MOVE_LINES {
                continue;
            }
            let changed = del_diff.max(add_diff);
            candidates.push(Candidate {
                di,
                ai,
                matched,
                changed,
                ratio_bp: (ratio * 10_000.0) as u32,
            });
        }
    }

    // Best matches first: most matched lines, then highest similarity ratio.
    candidates.sort_by(|a, b| {
        b.matched
            .cmp(&a.matched)
            .then_with(|| b.ratio_bp.cmp(&a.ratio_bp))
    });

    let mut used_del = HashSet::new();
    let mut used_add = HashSet::new();
    let mut assignments: Vec<(usize, usize, Mechanical)> = Vec::new();

    for c in candidates {
        if !used_del.insert(c.di) {
            continue;
        }
        if !used_add.insert(c.ai) {
            used_del.remove(&c.di);
            continue;
        }
        let d = &dels[c.di];
        let a = &adds[c.ai];
        let del_path = files[d.fi].path.clone();
        let add_path = files[a.fi].path.clone();
        // Each side's own other-kind lines are changes too: lines added in the
        // hunk a block was removed from (or removed where it was added) aren't
        // part of the move, so the hunk isn't a pure move.
        assignments.push((
            d.fi,
            d.hi,
            Mechanical::Moved {
                peer_path: add_path,
                peer_line: a.start_line,
                is_dest: false,
                matched_lines: c.matched,
                changed_lines: c.changed + d.other,
            },
        ));
        assignments.push((
            a.fi,
            a.hi,
            Mechanical::Moved {
                peer_path: del_path,
                peer_line: d.start_line,
                is_dest: true,
                matched_lines: c.matched,
                changed_lines: c.changed + a.other,
            },
        ));
    }

    for (fi, hi, mech) in assignments {
        files[fi].hunks[hi].mechanical = Some(mech);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::compute_hunks;
    use crate::git::{Mode, Status};

    fn make_file(path: &str, old: &str, new: &str) -> FileDiff {
        let old_lines: Vec<String> = old.lines().map(String::from).collect();
        let new_lines: Vec<String> = new.lines().map(String::from).collect();
        let hunks = compute_hunks(&old_lines, &new_lines);
        FileDiff {
            path: path.to_owned(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
            old_mode: Some(Mode::Regular),
            binary: false,
            new_exists: true,
            old_bytes: old.as_bytes().to_vec(),
            new_bytes: new.as_bytes().to_vec(),
            old: old_lines,
            new: new_lines,
            hunks,
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
        }
    }

    #[test]
    fn detects_formatting_only_hunks() {
        let mut files = vec![make_file(
            "a.rs",
            "fn f(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
            "fn f(\n    a: i32,\n    b: i32\n) -> i32 {\n    a + b\n}\n",
        )];
        annotate(&mut files);
        assert_eq!(files[0].hunks[0].mechanical, Some(Mechanical::Formatting));
        assert!(files[0].hunks[0].mechanical.as_ref().unwrap().is_pure());
    }

    #[test]
    fn detects_reordered_imports_but_not_added_ones() {
        let mut files = vec![make_file(
            "a.rs",
            "use std::path::Path;\nuse std::fs;\n\nfn main() {}\n",
            "use std::fs;\nuse std::path::Path;\n\nfn main() {}\n",
        )];
        annotate(&mut files);
        assert_eq!(
            files[0].hunks[0].mechanical,
            Some(Mechanical::ImportsReordered)
        );

        let mut added = vec![make_file(
            "a.rs",
            "use std::path::Path;\nuse std::fs;\n",
            "use std::fs;\nuse std::io;\nuse std::path::Path;\n",
        )];
        annotate(&mut added);
        assert_eq!(added[0].hunks[0].mechanical, None);
    }

    #[test]
    fn detects_moved_block_across_files_pure_and_edited() {
        let body =
            "fn helper(x: i32) -> i32 {\n    let y = x * 2;\n    let z = y + 1;\n    z * 3\n}\n";
        let mut files = vec![
            make_file(
                "a.rs",
                &format!("fn keep() {{}}\n\n{body}"),
                "fn keep() {}\n",
            ),
            make_file(
                "b.rs",
                "fn other() {}\n",
                &format!("fn other() {{}}\n\n{body}"),
            ),
        ];
        annotate(&mut files);
        assert!(matches!(
            files[0].hunks[0].mechanical,
            Some(Mechanical::Moved {
                is_dest: false,
                changed_lines: 0,
                ..
            })
        ));
        assert!(matches!(
            files[1].hunks[0].mechanical,
            Some(Mechanical::Moved {
                is_dest: true,
                changed_lines: 0,
                ..
            })
        ));
        assert!(files[1].hunks[0].mechanical.as_ref().unwrap().is_pure());

        // Now edit 1 line inside the moved block: still detected, but not pure.
        let edited_body =
            "fn helper(x: i32) -> i32 {\n    let y = x * 2;\n    let z = y + 99;\n    z * 3\n}\n";
        let mut edited = vec![
            make_file(
                "a.rs",
                &format!("fn keep() {{}}\n\n{body}"),
                "fn keep() {}\n",
            ),
            make_file(
                "b.rs",
                "fn other() {}\n",
                &format!("fn other() {{}}\n\n{edited_body}"),
            ),
        ];
        annotate(&mut edited);
        let m = edited[1].hunks[0].mechanical.as_ref().unwrap();
        assert!(!m.is_pure());
        assert!(matches!(
            m,
            Mechanical::Moved {
                is_dest: true,
                changed_lines: 1,
                ..
            }
        ));
    }

    #[test]
    fn new_lines_beside_a_moved_block_are_not_a_pure_move() {
        let body =
            "fn helper(x: i32) -> i32 {\n    let y = x * 2;\n    let z = y + 1;\n    z * 3\n}\n";
        let mut files = vec![
            // The block leaves a.rs, and a new line takes its place.
            make_file(
                "a.rs",
                &format!("fn keep() {{}}\n\n{body}"),
                "fn keep() {}\nlaunch_missiles();\n",
            ),
            make_file(
                "b.rs",
                "fn other() {}\n",
                &format!("fn other() {{}}\n\n{body}"),
            ),
        ];
        annotate(&mut files);
        let src = files[0].hunks[0].mechanical.as_ref().unwrap();
        assert!(
            matches!(
                src,
                Mechanical::Moved {
                    is_dest: false,
                    changed_lines: 1,
                    ..
                }
            ),
            "{src:?}"
        );
        assert!(!src.is_pure(), "the added line still needs review");
        assert!(src.banner("a.rs").contains("1 line changed"));
        // The destination is the block exactly as it was.
        assert!(files[1].hunks[0].mechanical.as_ref().unwrap().is_pure());

        // Same the other way: a line removed where the block lands.
        let mut files = vec![
            make_file(
                "a.rs",
                &format!("fn keep() {{}}\n\n{body}"),
                "fn keep() {}\n",
            ),
            make_file(
                "b.rs",
                "fn other() {}\nsafety_check();\n",
                &format!("fn other() {{}}\n\n{body}"),
            ),
        ];
        annotate(&mut files);
        assert!(files[0].hunks[0].mechanical.as_ref().unwrap().is_pure());
        let dest = files[1].hunks[0].mechanical.as_ref().unwrap();
        assert!(!dest.is_pure(), "{dest:?}");
    }

    #[test]
    fn repeated_lines_count_once_per_occurrence_when_matching_blocks() {
        let lines: Vec<String> = ["}", "x", "}", "}"].iter().map(|s| s.to_string()).collect();
        assert_eq!(line_counts(&lines), [("}", 3), ("x", 1)]);
        // Four closing braces don't make a block with one brace a move.
        let mut files = vec![
            make_file(
                "a.rs",
                "keep\n}\n}\n}\n}\nalpha();\n",
                "keep\n",
            ),
            make_file(
                "b.rs",
                "keep\n",
                "keep\nbeta();\n}\ngamma();\ndelta();\n",
            ),
        ];
        annotate(&mut files);
        assert_eq!(files[0].hunks[0].mechanical, None);
        assert_eq!(files[1].hunks[0].mechanical, None);
    }
}
