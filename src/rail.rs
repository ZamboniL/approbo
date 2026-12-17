// SPDX-License-Identifier: GPL-3.0-or-later
//! File rail organization shared by both interfaces:
//! - Quick filters: undecided only, flagged only, and path/glob matching.
//! - Toggleable collapsible directory tree with path compaction and per-folder
//!   progress/risk summaries for folder-level fold and approve actions.

use crate::diff::{Decision, FileDiff};
use crate::review::Review;
use crate::risk::Insight;
use globset::GlobBuilder;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// The file rail's layout and filters, kept the same way by both interfaces.
#[derive(Default)]
pub struct Rail {
    /// A collapsible directory tree (`true`) or a flat list in review order.
    pub tree: bool,
    pub filter: RailFilter,
    /// Directories closed in the tree, by full path.
    collapsed_dirs: HashSet<String>,
    /// Monotonic counter bumped whenever `collapsed_dirs` changes.
    dirs_gen: u64,
    /// Cached compiled path matcher and built rows, invalidated automatically
    /// when filter, tree, collapsed dirs, or review file/decision state changes.
    cache: RefCell<RailCache>,
}

#[derive(Default)]
struct RailCache {
    matcher_query: Option<String>,
    matcher: Option<PathMatcher>,
    key: Option<RailCacheKey>,
    rows: Arc<[RailRow]>,
    shown: usize,
    #[cfg(test)]
    matcher_compiles: usize,
    #[cfg(test)]
    row_builds: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct RailCacheKey {
    tree: bool,
    undecided_only: bool,
    flagged_only: bool,
    path_query: String,
    dirs_gen: u64,
    file_count: usize,
    folded_count: usize,
    view_rev: u64,
}

impl RailCacheKey {
    fn matches(
        &self,
        tree: bool,
        filter: &RailFilter,
        dirs_gen: u64,
        file_count: usize,
        folded_count: usize,
        view_rev: u64,
    ) -> bool {
        self.tree == tree
            && self.undecided_only == filter.undecided_only
            && self.flagged_only == filter.flagged_only
            && self.dirs_gen == dirs_gen
            && self.file_count == file_count
            && self.folded_count == folded_count
            && self.view_rev == view_rev
            && self.path_query == filter.path_query
    }
}

impl Rail {
    /// The rows to show for `r`'s files, and how many files pass the filters.
    pub fn rows(&self, r: &Review) -> (Arc<[RailRow]>, usize) {
        let mut cache = self.cache.borrow_mut();
        if cache.key.as_ref().is_some_and(|k| {
            k.matches(
                self.tree,
                &self.filter,
                self.dirs_gen,
                r.files.len(),
                r.collapsed.len(),
                r.view_rev,
            )
        }) {
            return (Arc::clone(&cache.rows), cache.shown);
        }

        if cache.matcher_query.as_deref() != Some(self.filter.path_query.as_str()) {
            cache.matcher = Some(PathMatcher::compile(&self.filter.path_query));
            cache.matcher_query = Some(self.filter.path_query.clone());
            #[cfg(test)]
            {
                cache.matcher_compiles += 1;
            }
        }
        let matcher = cache.matcher.as_ref().unwrap();
        let visible = self.filter.filter_files_with(&r.files, &r.insight, matcher);
        let rows: Arc<[RailRow]> = build_rail_rows(
            &r.files,
            &r.insight,
            &r.collapsed,
            &visible,
            self.tree,
            &self.collapsed_dirs,
        )
        .into();
        let shown = visible.len();
        cache.key = Some(RailCacheKey {
            tree: self.tree,
            undecided_only: self.filter.undecided_only,
            flagged_only: self.filter.flagged_only,
            path_query: self.filter.path_query.clone(),
            dirs_gen: self.dirs_gen,
            file_count: r.files.len(),
            folded_count: r.collapsed.len(),
            view_rev: r.view_rev,
        });
        cache.rows = Arc::clone(&rows);
        cache.shown = shown;
        #[cfg(test)]
        {
            cache.row_builds += 1;
        }
        (rows, shown)
    }

    /// Open the directory at `path` in the tree if it's closed, or close it.
    pub fn toggle_dir(&mut self, path: &str) {
        if !self.collapsed_dirs.remove(path) {
            self.collapsed_dirs.insert(path.to_owned());
        }
        self.dirs_gen = self.dirs_gen.wrapping_add(1);
    }
}

/// Quick filters applied to the file rail.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct RailFilter {
    /// Show only files that still have at least one undecided (pending) hunk.
    pub undecided_only: bool,
    /// Show only files that have at least one risk flag.
    pub flagged_only: bool,
    /// Filter files by path substring or glob (e.g. `*.rs`, `src/ui/**`).
    pub path_query: String,
}

impl RailFilter {
    pub fn is_active(&self) -> bool {
        self.undecided_only || self.flagged_only || !self.path_query.trim().is_empty()
    }

    pub fn clear(&mut self) {
        self.undecided_only = false;
        self.flagged_only = false;
        self.path_query.clear();
    }

    /// Return the indices of `files` that pass all active filters, preserving order.
    #[cfg(test)]
    pub fn filter_files(&self, files: &[FileDiff], insight: &[Insight]) -> Vec<usize> {
        if !self.is_active() {
            return (0..files.len()).collect();
        }
        let path_matcher = PathMatcher::compile(&self.path_query);
        self.filter_files_with(files, insight, &path_matcher)
    }

    fn filter_files_with(
        &self,
        files: &[FileDiff],
        insight: &[Insight],
        path_matcher: &PathMatcher,
    ) -> Vec<usize> {
        if !self.is_active() {
            return (0..files.len()).collect();
        }
        files
            .iter()
            .enumerate()
            .filter(|&(fi, f)| {
                if self.undecided_only && !f.hunks.iter().any(|h| h.decision == Decision::Pending) {
                    return false;
                }
                if self.flagged_only && !insight.get(fi).is_some_and(|ins| !ins.flags.is_empty()) {
                    return false;
                }
                if !path_matcher.matches(&f.path, f.old_path.as_deref()) {
                    return false;
                }
                true
            })
            .map(|(fi, _)| fi)
            .collect()
    }
}

enum PathMatcher {
    All,
    Substring(String),
    Globs(Vec<globset::GlobMatcher>),
}

impl PathMatcher {
    fn compile(raw: &str) -> Self {
        let q = raw.trim();
        if q.is_empty() {
            return Self::All;
        }
        let is_glob = q.contains('*') || q.contains('?');
        if !is_glob {
            return Self::Substring(q.to_lowercase());
        }
        let mut matchers = Vec::new();
        let mut push = |pat: &str| {
            if let Ok(g) = GlobBuilder::new(pat)
                .case_insensitive(true)
                .literal_separator(false)
                .build()
            {
                matchers.push(g.compile_matcher());
            }
        };
        push(q);
        // If the user typed `*.rs` without a directory prefix, also match nested paths.
        if !q.contains('/') {
            push(&format!("**/{q}"));
        }
        if matchers.is_empty() {
            Self::Substring(q.to_lowercase())
        } else {
            Self::Globs(matchers)
        }
    }

    fn matches(&self, path: &str, old_path: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Substring(needle) => {
                contains_ignore_case(path, needle)
                    || old_path.is_some_and(|o| contains_ignore_case(o, needle))
            }
            Self::Globs(globs) => globs
                .iter()
                .any(|g| g.is_match(path) || old_path.is_some_and(|o| g.is_match(o))),
        }
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        return h
            .windows(n.len())
            .any(|w| w.iter().zip(n).all(|(&a, &b)| a.to_ascii_lowercase() == b));
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// One visible row in the file rail (either a directory header or a file entry).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailRow {
    Dir {
        /// Full directory path relative to repo root (e.g. `src/ui/gui`).
        path: String,
        /// Display segment, compacted across single-child directories (e.g. `ui/gui`).
        label: String,
        depth: usize,
        collapsed: bool,
        /// Indices into `Review::files` of all visible files under this directory.
        file_indices: Vec<usize>,
        decided: usize,
        total: usize,
        has_reject: bool,
        has_risk: bool,
        /// True when every visible file under this directory is currently folded in the diff.
        all_folded: bool,
    },
    File {
        fi: usize,
        depth: usize,
    },
}

#[derive(Default)]
struct TreeNode {
    dirs: BTreeMap<String, TreeNode>,
    files: Vec<usize>,
}

impl TreeNode {
    fn insert(&mut self, path: &str, fi: usize) {
        let Some((head, tail)) = path.split_once('/') else {
            self.files.push(fi);
            return;
        };
        if let Some(child) = self.dirs.get_mut(head) {
            child.insert(tail, fi);
        } else {
            self.dirs
                .entry(head.to_owned())
                .or_default()
                .insert(tail, fi);
        }
    }

    fn collect_all_files(&self, out: &mut Vec<usize>) {
        out.extend_from_slice(&self.files);
        for child in self.dirs.values() {
            child.collect_all_files(out);
        }
    }
}

/// Build the ordered rows to render in the file rail.
///
/// In flat mode (`tree_mode == false`), returns one [`RailRow::File`] per visible file
/// in its original review order. In tree mode, groups visible files into a sorted
/// collapsible directory tree with single-child directory compaction.
fn build_rail_rows(
    files: &[FileDiff],
    insight: &[Insight],
    folded_files: &HashSet<usize>,
    visible_files: &[usize],
    tree_mode: bool,
    collapsed_dirs: &HashSet<String>,
) -> Vec<RailRow> {
    if !tree_mode {
        return visible_files
            .iter()
            .map(|&fi| RailRow::File { fi, depth: 0 })
            .collect();
    }

    let mut root = TreeNode::default();
    for &fi in visible_files {
        root.insert(&files[fi].path, fi);
    }

    let mut out = Vec::new();
    emit_children(
        &mut root,
        "",
        0,
        files,
        insight,
        folded_files,
        collapsed_dirs,
        &mut out,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn emit_children(
    node: &mut TreeNode,
    prefix: &str,
    depth: usize,
    files: &[FileDiff],
    insight: &[Insight],
    folded_files: &HashSet<usize>,
    collapsed_dirs: &HashSet<String>,
    out: &mut Vec<RailRow>,
) {
    // Directories first (sorted alphabetically), then direct files (sorted by filename).
    for (name, child) in &mut node.dirs {
        // Compact single-child directory chains that have no direct files.
        let mut label = name.clone();
        let mut full_path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let mut cur = child;
        while !collapsed_dirs.contains(&full_path) && cur.files.is_empty() && cur.dirs.len() == 1 {
            let (next_name, next_node) = cur.dirs.iter_mut().next().unwrap();
            label.push('/');
            label.push_str(next_name);
            full_path.push('/');
            full_path.push_str(next_name);
            cur = next_node;
        }

        let mut file_indices = Vec::new();
        cur.collect_all_files(&mut file_indices);

        let mut decided = 0usize;
        let mut total = 0usize;
        let mut has_reject = false;
        let mut has_risk = false;
        let mut all_folded = !file_indices.is_empty();
        for &fi in &file_indices {
            let f = &files[fi];
            total += f.hunks.len();
            for h in &f.hunks {
                if h.decision != Decision::Pending {
                    decided += 1;
                }
                if h.decision == Decision::Reject {
                    has_reject = true;
                }
            }
            if insight.get(fi).is_some_and(|i| !i.flags.is_empty()) {
                has_risk = true;
            }
            if !folded_files.contains(&fi) {
                all_folded = false;
            }
        }

        let collapsed = collapsed_dirs.contains(&full_path);
        out.push(RailRow::Dir {
            path: full_path.clone(),
            label,
            depth,
            collapsed,
            file_indices,
            decided,
            total,
            has_reject,
            has_risk,
            all_folded,
        });

        if !collapsed {
            emit_children(
                cur,
                &full_path,
                depth + 1,
                files,
                insight,
                folded_files,
                collapsed_dirs,
                out,
            );
        }
    }

    node.files.sort_by(|&a, &b| {
        let na = files[a].path.rsplit('/').next().unwrap_or(&files[a].path);
        let nb = files[b].path.rsplit('/').next().unwrap_or(&files[b].path);
        na.cmp(nb)
    });
    for &fi in &node.files {
        out.push(RailRow::File { fi, depth });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{DLine, Hunk, Kind};
    use crate::git::Status;
    use crate::risk::{Flag, FlagKind};

    fn fake_file(path: &str, decisions: &[Decision]) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: None,
            status: Status::Modified,
            binary: false,
            old: Vec::new(),
            new: Vec::new(),
            hunks: decisions
                .iter()
                .map(|&d| Hunk {
                    old: 0..0,
                    new: 0..1,
                    ctx_old: 0..0,
                    ctx_new: 0..1,
                    header: "@@ -1,1 +1,1 @@".into(),
                    lines: vec![DLine::new(Kind::Add, None, Some(1), "x".into())],
                    decision: d,
                    note: String::new(),
                    comments: Vec::new(),
                    suggestions: Vec::new(),
                    mechanical: None,
                })
                .collect(),
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            hl: None,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            new_exists: true,
            old_bytes: Vec::new(),
            new_bytes: Vec::new(),
        }
    }

    fn flagged_insight() -> Insight {
        Insight {
            flags: vec![Flag {
                kind: FlagKind::Todo,
                hunk: Some(0),
                line: Some(0),
                detail: "detail".into(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn filters_undecided_flagged_and_glob() {
        let files = vec![
            fake_file("src/ui/gui/mod.rs", &[Decision::Approve]),
            fake_file("src/ui/tui/mod.rs", &[Decision::Pending]),
            fake_file("README.md", &[Decision::Pending]),
        ];
        let insights = vec![Insight::default(), flagged_insight(), Insight::default()];

        let f_undecided = RailFilter {
            undecided_only: true,
            ..Default::default()
        };
        assert_eq!(f_undecided.filter_files(&files, &insights), vec![1, 2]);

        let f_flagged = RailFilter {
            flagged_only: true,
            ..Default::default()
        };
        assert_eq!(f_flagged.filter_files(&files, &insights), vec![1]);

        let f_glob = RailFilter {
            path_query: "*.rs".into(),
            ..Default::default()
        };
        assert_eq!(f_glob.filter_files(&files, &insights), vec![0, 1]);

        let f_sub = RailFilter {
            path_query: "tui".into(),
            ..Default::default()
        };
        assert_eq!(f_sub.filter_files(&files, &insights), vec![1]);
    }

    #[test]
    fn rail_rows_follow_its_tree_mode_filters_and_closed_dirs() {
        let r = Review::new(
            vec![
                fake_file("src/a.rs", &[Decision::Pending]),
                fake_file("src/b.rs", &[Decision::Approve]),
                fake_file("README.md", &[Decision::Pending]),
            ],
            false,
            crate::git::Source::Worktree,
        );
        let mut rail = Rail::default();
        let (rows, shown) = rail.rows(&r);
        assert_eq!((rows.as_ref(), shown), (rows_of(&[0, 1, 2]).as_slice(), 3));

        rail.tree = true;
        let (rows, shown) = rail.rows(&r);
        assert_eq!((rows.len(), shown), (4, 3), "src/, its two files, README");
        rail.toggle_dir("src");
        assert_eq!(rail.rows(&r).0.len(), 2);
        rail.toggle_dir("src");
        assert_eq!(rail.rows(&r).0.len(), 4);

        rail.filter.undecided_only = true;
        assert_eq!(rail.rows(&r).1, 2);
    }

    fn rows_of(fis: &[usize]) -> Vec<RailRow> {
        fis.iter()
            .map(|&fi| RailRow::File { fi, depth: 0 })
            .collect()
    }

    #[test]
    fn tree_compacts_single_child_dirs_and_respects_collapse() {
        let files = vec![
            fake_file("src/ui/gui/mod.rs", &[Decision::Approve]),
            fake_file("src/ui/gui/diff.rs", &[Decision::Pending]),
            fake_file("src/ui/tui/mod.rs", &[Decision::Reject]),
            fake_file("Cargo.toml", &[Decision::Pending]),
        ];
        let insights = vec![Insight::default(); files.len()];
        let folded = HashSet::new();
        let visible = vec![0, 1, 2, 3];
        let mut collapsed = HashSet::new();

        let rows = build_rail_rows(&files, &insights, &folded, &visible, true, &collapsed);
        // Expect: Dir("src/ui"), Dir("src/ui/gui"), File(1 diff.rs), File(0 mod.rs),
        //         Dir("src/ui/tui"), File(2 mod.rs), File(3 Cargo.toml)
        assert!(matches!(
            &rows[0],
            RailRow::Dir { path, label, depth: 0, decided: 2, total: 3, has_reject: true, .. }
            if path == "src/ui" && label == "src/ui"
        ));
        assert!(matches!(
            &rows[1],
            RailRow::Dir { path, label, depth: 1, decided: 1, total: 2, .. }
            if path == "src/ui/gui" && label == "gui"
        ));
        assert_eq!(rows[2], RailRow::File { fi: 1, depth: 2 });
        assert_eq!(rows[3], RailRow::File { fi: 0, depth: 2 });
        assert!(matches!(
            &rows[4],
            RailRow::Dir { path, label, depth: 1, .. }
            if path == "src/ui/tui" && label == "tui"
        ));
        assert_eq!(rows[5], RailRow::File { fi: 2, depth: 2 });
        assert_eq!(rows[6], RailRow::File { fi: 3, depth: 0 });

        // Collapsing "src/ui/gui" hides its two files.
        collapsed.insert("src/ui/gui".into());
        let rows2 = build_rail_rows(&files, &insights, &folded, &visible, true, &collapsed);
        assert_eq!(rows2.len(), 5);
    }

    #[test]
    fn rail_rows_caches_tree_and_glob_matcher_across_frames_and_invalidates_on_changes() {
        let mut r = Review::new(
            vec![
                fake_file("src/a.rs", &[Decision::Pending]),
                fake_file("src/b.rs", &[Decision::Pending]),
                fake_file("README.md", &[Decision::Pending]),
            ],
            false,
            crate::git::Source::Worktree,
        );
        let mut rail = Rail {
            tree: true,
            filter: RailFilter {
                path_query: "*.rs".into(),
                ..Default::default()
            },
            ..Default::default()
        };

        let (rows1, shown1) = rail.rows(&r);
        let (rows2, shown2) = rail.rows(&r);
        assert_eq!(shown1, 2);
        assert_eq!(shown2, 2);
        assert!(
            Arc::ptr_eq(&rows1, &rows2),
            "repeated frame must reuse cached rows"
        );
        assert_eq!(rail.cache.borrow().row_builds, 1);
        assert_eq!(rail.cache.borrow().matcher_compiles, 1);

        // Changing a hunk decision invalidates the rows cache, but keeps the compiled glob matcher.
        r.files[0].hunks[0].decision = Decision::Approve;
        r.touch();
        let (rows3, _) = rail.rows(&r);
        assert!(!Arc::ptr_eq(&rows1, &rows3));
        assert_eq!(rail.cache.borrow().row_builds, 2);
        assert_eq!(rail.cache.borrow().matcher_compiles, 1);
        assert!(matches!(
            &rows3[0],
            RailRow::Dir {
                decided: 1,
                total: 2,
                ..
            }
        ));

        // Folding a file invalidates the rows cache (updating `all_folded`).
        r.collapsed.insert(0);
        r.collapsed.insert(1);
        r.touch_view();
        let (rows4, _) = rail.rows(&r);
        assert_eq!(rail.cache.borrow().row_builds, 3);
        assert_eq!(rail.cache.borrow().matcher_compiles, 1);
        assert!(matches!(
            &rows4[0],
            RailRow::Dir {
                all_folded: true,
                ..
            }
        ));

        // Changing path_query recompiles the matcher and rebuilds rows.
        rail.filter.path_query = "README".into();
        let (rows5, shown5) = rail.rows(&r);
        assert_eq!(shown5, 1);
        assert_eq!(rows5.as_ref(), &[RailRow::File { fi: 2, depth: 0 }]);
        assert_eq!(rail.cache.borrow().row_builds, 4);
        assert_eq!(rail.cache.borrow().matcher_compiles, 2);
    }

    #[test]
    fn path_matcher_treats_brackets_and_braces_as_literals_and_folds_unicode_case() {
        let files = vec![
            fake_file("app/users/[id]/page.tsx", &[Decision::Pending]),
            fake_file("src/routes/{locale}/index.ts", &[Decision::Pending]),
            fake_file("docs/CAFÉ.md", &[Decision::Pending]),
        ];
        let insights = vec![Insight::default(); files.len()];

        let f_bracket = RailFilter {
            path_query: "[id]".into(),
            ..Default::default()
        };
        assert_eq!(f_bracket.filter_files(&files, &insights), vec![0]);

        let f_brace = RailFilter {
            path_query: "{locale}".into(),
            ..Default::default()
        };
        assert_eq!(f_brace.filter_files(&files, &insights), vec![1]);

        let f_unicode = RailFilter {
            path_query: "café".into(),
            ..Default::default()
        };
        assert_eq!(f_unicode.filter_files(&files, &insights), vec![2]);

        let f_glob = RailFilter {
            path_query: "*/*.tsx".into(),
            ..Default::default()
        };
        assert_eq!(f_glob.filter_files(&files, &insights), vec![0]);
    }

    #[test]
    fn collapsed_parent_dir_stays_collapsed_when_filter_leaves_single_child() {
        let r = Review::new(
            vec![
                fake_file("src/a/foo.rs", &[Decision::Pending]),
                fake_file("src/b/bar.rs", &[Decision::Pending]),
            ],
            false,
            crate::git::Source::Worktree,
        );
        let mut rail = Rail {
            tree: true,
            ..Default::default()
        };
        rail.toggle_dir("src");
        assert_eq!(rail.rows(&r).0.len(), 1);

        // Filtering down to a single child under `src` must not compact past
        // the collapsed `src` directory and unexpectedly expand it.
        rail.filter.path_query = "foo".into();
        let (rows, shown) = rail.rows(&r);
        assert_eq!(shown, 1);
        assert_eq!(rows.len(), 1);
        assert!(matches!(
            &rows[0],
            RailRow::Dir {
                path,
                collapsed: true,
                file_indices,
                ..
            } if path == "src" && file_indices == &[0]
        ));

        // Toggling `src` expands it again cleanly.
        rail.toggle_dir("src");
        let (rows_open, _) = rail.rows(&r);
        assert_eq!(rows_open.len(), 2);
        assert!(matches!(
            &rows_open[0],
            RailRow::Dir {
                path,
                collapsed: false,
                ..
            } if path == "src/a"
        ));
        assert_eq!(rows_open[1], RailRow::File { fi: 0, depth: 1 });
    }

    #[test]
    fn rail_rows_cache_keys_on_view_rev_without_recomputing_fingerprint() {
        let mut r = Review::new(
            vec![
                fake_file("src/a.rs", &[Decision::Pending]),
                fake_file("src/b.rs", &[Decision::Pending]),
            ],
            false,
            crate::git::Source::Worktree,
        );
        let rail = Rail {
            tree: true,
            ..Default::default()
        };
        let (rows1, _) = rail.rows(&r);
        assert_eq!(rail.cache.borrow().row_builds, 1);

        // Mutating a hunk decision without bumping `view_rev` demonstrates that
        // `Rail::rows` hits the O(1) `view_rev` cache rather than scanning all
        // hunks every frame.
        r.files[0].hunks[0].decision = Decision::Approve;
        let (rows2, _) = rail.rows(&r);
        assert!(Arc::ptr_eq(&rows1, &rows2));
        assert_eq!(rail.cache.borrow().row_builds, 1);

        // Bumping `view_rev` invalidates the cache and reflects the updated decision.
        r.touch();
        let (rows3, _) = rail.rows(&r);
        assert!(!Arc::ptr_eq(&rows1, &rows3));
        assert_eq!(rail.cache.borrow().row_builds, 2);
        assert!(matches!(
            &rows3[0],
            RailRow::Dir {
                decided: 1,
                total: 2,
                ..
            }
        ));
    }
}
