// SPDX-License-Identifier: GPL-3.0-or-later
//! Watch mode (`--watch`): the review follows the diff while the agent keeps
//! working. Once a second approbo checks whether the changes under review moved;
//! when they did, it reloads them and keeps every decision, note and comment on
//! hunks that are still exactly the same, so you only review what's new.

use crate::git::{self, Source};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What changes when the diff under review does.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Print {
    /// The changed files' content, of the files the review follows, and approbo's
    /// filtered base (a review approving part of a file changes its diff). Git's
    /// own index doesn't matter: staging changes nothing under review.
    Worktree(
        crate::session::Snapshot,
        (String, BTreeMap<String, crate::base::Approval>),
    ),
    /// `git diff --cached --raw`.
    Staged(Vec<u8>),
}

/// Whether `source` can change under an open review.
pub fn watchable(source: &Source) -> bool {
    matches!(source, Source::Worktree | Source::Staged)
}

/// How often watch mode checks the repository for changes. Tests can shorten it
/// via `APPROBO_WATCH_MS` so they don't wait whole seconds per reload.
fn poll_interval() -> Duration {
    std::env::var("APPROBO_WATCH_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(|ms| Duration::from_millis(ms.max(10)))
        .unwrap_or_else(|| Duration::from_secs(1))
}

/// Follows a review's diff.
pub struct Watch {
    repo: PathBuf,
    last: Option<Print>,
    interval: Duration,
    next: Instant,
    /// Only these files (a session's), when set.
    pub only: Option<HashSet<String>>,
    /// Only files under these repo paths (`-- PATH`), when not empty.
    pub pathspec: Vec<String>,
    /// Rename targets currently under review (matched via `old_path`).
    tracked: HashSet<String>,
    /// Reloads that failed in a row since the last one that worked.
    failures: u32,
}

/// Failed reloads in a row before watch mode reports one. A file the agent is in
/// the middle of writing can't be read, and the next look usually can.
const QUIET_FAILURES: u32 = 3;

impl Watch {
    /// Watch what `source` shows in `repo`, limited to `only` and `pathspec`.
    pub fn new(
        repo: &Path,
        source: &Source,
        only: Option<HashSet<String>>,
        pathspec: Vec<String>,
    ) -> Watch {
        let interval = poll_interval();
        let mut w = Watch {
            repo: repo.to_path_buf(),
            last: None,
            interval,
            next: Instant::now() + interval,
            only,
            pathspec,
            tracked: HashSet::new(),
            failures: 0,
        };
        w.last = w.print(source);
        w
    }

    /// Like [`Watch::new`], without taking an initial snapshot. Use when
    /// `auto_reload` is off and `Watch` only serves manual `Ctrl+R` reloads.
    pub fn lazy(repo: &Path, only: Option<HashSet<String>>, pathspec: Vec<String>) -> Watch {
        let interval = poll_interval();
        Watch {
            repo: repo.to_path_buf(),
            last: None,
            interval,
            next: Instant::now() + interval,
            only,
            pathspec,
            tracked: HashSet::new(),
            failures: 0,
        }
    }

    fn has_filter(&self) -> bool {
        self.only.is_some() || !self.pathspec.is_empty()
    }

    /// What the diff under review is now, limited to the files this review shows.
    fn print(&mut self, source: &Source) -> Option<Print> {
        match source {
            Source::Worktree => {
                let (mut snap, mut base) = crate::session::snapshot_and_base(&self.repo).ok()?;
                if self.has_filter() {
                    let has_wanted_del = snap
                        .iter()
                        .any(|(p, sha)| sha == "-" && self.wants(p, None));
                    let has_unwanted_present = snap
                        .iter()
                        .any(|(p, sha)| sha != "-" && !self.wants(p, None));
                    if has_wanted_del
                        && has_unwanted_present
                        && let Ok(files) = crate::diff::load(&self.repo, source, None)
                    {
                        for f in files {
                            if f.old_path.is_some()
                                && !self.wants(&f.path, None)
                                && self.wants(&f.path, f.old_path.as_deref())
                            {
                                self.tracked.insert(f.path);
                            }
                        }
                    }
                    self.tracked
                        .retain(|p| snap.contains_key(p) || base.approved.contains_key(p));
                    snap.retain(|p, _| self.wants(p, None));
                    base.approved.retain(|p, _| self.wants(p, None));
                }
                Some(Print::Worktree(snap, (base.commit, base.approved)))
            }
            Source::Staged => {
                let args: &[&str] = if self.has_filter() {
                    &["diff", "--cached", "--raw", "-z", "-M"]
                } else {
                    &["diff", "--cached", "--raw", "-z", "--no-renames"]
                };
                let raw = git::run(&self.repo, args).ok()?;
                Some(Print::Staged(self.filter_staged_raw(&raw)))
            }
            Source::Range { .. } | Source::Patch { .. } | Source::Session { .. } => None,
        }
    }

    /// Filter NUL-delimited `git diff --cached --raw -z` records so staged
    /// changes outside `only` / `pathspec` don't alter the fingerprint, while
    /// tracking rename targets matched via `old_path`.
    fn filter_staged_raw(&mut self, raw: &[u8]) -> Vec<u8> {
        if !self.has_filter() {
            return raw.to_vec();
        }
        let mut out = Vec::with_capacity(raw.len());
        let mut seen = HashSet::new();
        let mut parts = raw.split(|&b| b == 0);
        while let Some(meta) = parts.next() {
            if meta.is_empty() {
                continue;
            }
            let status = meta.rsplit(|&b| b == b' ').next().unwrap_or(&[]);
            let has_old = matches!(status.first(), Some(b'R' | b'C'));
            let Some(first_path) = parts.next() else {
                break;
            };
            let (old_path, path) = if has_old {
                let Some(new_path) = parts.next() else {
                    break;
                };
                (Some(first_path), new_path)
            } else {
                (None, first_path)
            };
            let path_str = String::from_utf8_lossy(path);
            let old_str = old_path.map(|p| String::from_utf8_lossy(p));
            if self.wants(&path_str, old_str.as_deref()) {
                if old_str.is_some() && !self.wants(&path_str, None) {
                    self.tracked.insert(path_str.as_ref().to_owned());
                }
                seen.insert(path_str.into_owned());
                out.extend_from_slice(meta);
                out.push(0);
                if let Some(old) = old_path {
                    out.extend_from_slice(old);
                    out.push(0);
                }
                out.extend_from_slice(path);
                out.push(0);
            }
        }
        self.tracked.retain(|p| seen.contains(p));
        out
    }

    /// Whether the diff changed since the last look. Looks at most once per
    /// `interval` (1s by default).
    pub fn changed(&mut self, source: &Source) -> bool {
        let now = Instant::now();
        if now < self.next {
            return false;
        }
        self.next = now + self.interval;
        let p = self.print(source);
        if p.is_none() || p == self.last {
            return false;
        }
        self.last = p;
        true
    }

    /// Take the current state as seen, after a reload by hand.
    pub fn seen(&mut self, source: &Source) {
        self.last = self.print(source);
    }

    /// The reload after the last look worked.
    pub fn loaded(&mut self) {
        self.failures = 0;
    }

    /// The reload after the last look failed: the next look reloads again, even if
    /// nothing changed since. Returns whether it has failed often enough in a row
    /// to report.
    pub fn failed(&mut self) -> bool {
        self.last = None;
        self.failures += 1;
        self.failures >= QUIET_FAILURES
    }

    fn matches_pathspec(&self, path: &str) -> bool {
        self.pathspec.is_empty()
            || self.pathspec.iter().any(|w| {
                let w = w.trim_end_matches('/');
                w.is_empty()
                    || path
                        .strip_prefix(w)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
    }

    /// Whether `path` is one this review shows.
    pub fn wants(&self, path: &str, old_path: Option<&str>) -> bool {
        if self.tracked.contains(path) {
            return true;
        }
        let mut paths = std::iter::once(path).chain(old_path);
        let in_only = self
            .only
            .as_ref()
            .is_none_or(|o| paths.clone().any(|p| o.contains(p)));
        let in_pathspec = paths.any(|p| self.matches_pathspec(p));
        in_only && in_pathspec
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, git};

    #[test]
    fn notices_edits_but_not_staging() {
        let dir = testutil::repo("watch");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c"]);
        let mut w = Watch::new(&dir, &Source::Worktree, None, Vec::new());
        w.next = Instant::now();
        assert!(!w.changed(&Source::Worktree));
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree));
        w.next = Instant::now();
        assert!(!w.changed(&Source::Worktree));
        // Staging changes nothing under review; approving part of it does.
        git(&dir, &["add", "a.txt"]);
        w.next = Instant::now();
        assert!(!w.changed(&Source::Worktree));
        crate::base::tests::approve(&dir, "a.txt");
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree));
        std::fs::write(dir.join("a.txt"), "two\nthree\n").unwrap();
        // Rate limited: a second look within the second doesn't run.
        std::fs::write(dir.join("a.txt"), "five\n").unwrap();
        assert!(!w.changed(&Source::Worktree));
        assert!(!watchable(&Source::Patch { label: "x".into() }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_reload_is_retried_and_reported_only_when_it_persists() {
        let dir = testutil::repo("watch-failed");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let mut w = Watch::new(&dir, &Source::Worktree, None, Vec::new());
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree));
        assert!(!w.failed());
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree));
        assert!(!w.failed());
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree));
        assert!(w.failed());
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree));
        w.loaded();
        w.next = Instant::now();
        assert!(!w.changed(&Source::Worktree));
        assert!(!w.failed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_like_the_review() {
        let w = Watch {
            repo: PathBuf::new(),
            last: None,
            interval: Duration::from_secs(1),
            next: Instant::now(),
            only: Some(["src/a.rs".to_owned()].into()),
            pathspec: vec!["src/".into()],
            tracked: HashSet::new(),
            failures: 0,
        };
        assert!(w.wants("src/a.rs", None));
        assert!(!w.wants("src/b.rs", None));
        assert!(!w.wants("src2/a.rs", None));
        assert!(w.wants("src/new.rs", Some("src/a.rs")));
    }

    #[test]
    fn staged_watch_ignores_unrelated_paths_under_pathspec_and_only() {
        let dir = testutil::repo("watch-staged-filter");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "a1\n").unwrap();
        std::fs::write(dir.join("src/c.rs"), "c1\n").unwrap();
        std::fs::write(dir.join("other/b.rs"), "b1\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        // Pathspec filter: staging outside src/ must not trigger reload.
        let mut w = Watch::new(&dir, &Source::Staged, None, vec!["src/".into()]);
        std::fs::write(dir.join("other/b.rs"), "b2\n").unwrap();
        git(&dir, &["add", "other/b.rs"]);
        w.next = Instant::now();
        assert!(!w.changed(&Source::Staged));

        // Staging inside src/ must trigger reload.
        std::fs::write(dir.join("src/a.rs"), "a2\n").unwrap();
        git(&dir, &["add", "src/a.rs"]);
        w.next = Instant::now();
        assert!(w.changed(&Source::Staged));

        // `only` filter: staging src/c.rs must not trigger reload when only tracks src/a.rs.
        let mut w_only = Watch::new(
            &dir,
            &Source::Staged,
            Some(["src/a.rs".to_owned()].into()),
            Vec::new(),
        );
        std::fs::write(dir.join("src/c.rs"), "c2\n").unwrap();
        git(&dir, &["add", "src/c.rs"]);
        w_only.next = Instant::now();
        assert!(!w_only.changed(&Source::Staged));

        std::fs::write(dir.join("src/a.rs"), "a3\n").unwrap();
        git(&dir, &["add", "src/a.rs"]);
        w_only.next = Instant::now();
        assert!(w_only.changed(&Source::Staged));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_detects_edits_to_files_renamed_out_of_pathspec_and_only() {
        let dir = testutil::repo("watch-rename-out");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("other")).unwrap();
        let body = "line 1\nline 2\nline 3\nline 4\nline 5\n";
        std::fs::write(dir.join("src/a.rs"), body).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        // Worktree + pathspec: rename src/a.rs -> other/b.rs, then edit other/b.rs.
        let mut w = Watch::new(&dir, &Source::Worktree, None, vec!["src/".into()]);
        std::fs::remove_file(dir.join("src/a.rs")).unwrap();
        std::fs::write(dir.join("other/b.rs"), body).unwrap();
        w.next = Instant::now();
        assert!(w.changed(&Source::Worktree), "rename itself should reload");
        assert!(w.wants("other/b.rs", None), "rename target must be tracked");

        std::fs::write(dir.join("other/b.rs"), format!("{body}line 6\n")).unwrap();
        w.next = Instant::now();
        assert!(
            w.changed(&Source::Worktree),
            "subsequent edit to renamed target outside pathspec must trigger reload"
        );

        // Worktree + only: rename src/a.rs -> other/b.rs already in place, then edit other/b.rs.
        let mut w_only = Watch::new(
            &dir,
            &Source::Worktree,
            Some(["src/a.rs".to_owned()].into()),
            Vec::new(),
        );
        std::fs::write(dir.join("other/b.rs"), format!("{body}line 6\nline 7\n")).unwrap();
        w_only.next = Instant::now();
        assert!(
            w_only.changed(&Source::Worktree),
            "edit to renamed target outside `only` must trigger reload"
        );

        // Staged + pathspec: stage rename src/a.rs -> other/b.rs, then stage edit to other/b.rs.
        let mut w_staged = Watch::new(&dir, &Source::Staged, None, vec!["src/".into()]);
        git(&dir, &["add", "-A"]);
        w_staged.next = Instant::now();
        assert!(
            w_staged.changed(&Source::Staged),
            "staged rename out of pathspec must trigger reload"
        );
        std::fs::write(dir.join("other/b.rs"), "completely rewritten\n").unwrap();
        git(&dir, &["add", "other/b.rs"]);
        w_staged.next = Instant::now();
        assert!(
            w_staged.changed(&Source::Staged),
            "staged edit to rename target outside pathspec must trigger reload"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktree_watch_ignores_base_approvals_outside_filter() {
        let dir = testutil::repo("watch-base-filter");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "a1\n").unwrap();
        std::fs::write(dir.join("other/b.rs"), "b1\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);

        std::fs::write(dir.join("src/a.rs"), "a2\n").unwrap();
        std::fs::write(dir.join("other/b.rs"), "b2\n").unwrap();

        let mut w = Watch::new(
            &dir,
            &Source::Worktree,
            Some(["src/a.rs".to_owned()].into()),
            vec!["src/".into()],
        );

        // Approving an unrelated file outside `only`/`pathspec` must not trigger reload.
        crate::base::tests::approve(&dir, "other/b.rs");
        w.next = Instant::now();
        assert!(
            !w.changed(&Source::Worktree),
            "approval outside filter must not change fingerprint"
        );

        // Approving the watched file itself must still trigger reload.
        crate::base::tests::approve(&dir, "src/a.rs");
        w.next = Instant::now();
        assert!(
            w.changed(&Source::Worktree),
            "approval inside filter must change fingerprint"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
