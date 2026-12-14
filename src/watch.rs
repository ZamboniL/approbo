// SPDX-License-Identifier: GPL-3.0-or-later
//! Watch mode (`--watch`): the review follows the diff while the agent keeps
//! working. Once a second verdict checks whether the changes under review moved;
//! when they did, it reloads them and keeps every decision, note and comment on
//! hunks that are still exactly the same, so you only review what's new.

use crate::git::{self, Source};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What changes when the diff under review does.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Print {
    /// The changed files' content, of the files the review follows, and verdict's
    /// base (a review approving part of a file changes its diff). Git's own index
    /// doesn't matter: staging changes nothing under review.
    Worktree(crate::session::Snapshot, String),
    /// `git diff --cached --raw`.
    Staged(Vec<u8>),
}

fn print(repo: &Path, source: &Source) -> Option<Print> {
    match source {
        Source::Worktree => {
            let (snap, base) = crate::session::snapshot_and_base(repo).ok()?;
            Some(Print::Worktree(snap, format!("{base:?}")))
        }
        Source::Staged => git::run(repo, &["diff", "--cached", "--raw", "-z", "--no-renames"])
            .ok()
            .map(Print::Staged),
        Source::Range { .. } | Source::Patch { .. } | Source::Session { .. } => None,
    }
}

/// Whether `source` can change under an open review.
pub fn watchable(source: &Source) -> bool {
    matches!(source, Source::Worktree | Source::Staged)
}

/// How often watch mode checks the repository for changes. Tests can shorten it
/// via `VERDICT_WATCH_MS` so they don't wait whole seconds per reload.
fn poll_interval() -> Duration {
    std::env::var("VERDICT_WATCH_MS")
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
}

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
        }
    }

    /// What the diff under review is now, limited to the files this review shows.
    fn print(&self, source: &Source) -> Option<Print> {
        match print(&self.repo, source)? {
            Print::Worktree(mut snap, base) => {
                snap.retain(|p, _| self.wants(p, None));
                Some(Print::Worktree(snap, base))
            }
            Print::Staged(raw) => Some(Print::Staged(self.filter_staged_raw(&raw))),
        }
    }

    /// Filter NUL-delimited `git diff --cached --raw -z --no-renames` records so
    /// staged changes outside `only` / `pathspec` don't alter the fingerprint.
    fn filter_staged_raw(&self, raw: &[u8]) -> Vec<u8> {
        if self.only.is_none() && self.pathspec.is_empty() {
            return raw.to_vec();
        }
        let mut out = Vec::with_capacity(raw.len());
        let mut parts = raw.split(|&b| b == 0);
        while let Some(meta) = parts.next() {
            if meta.is_empty() {
                continue;
            }
            let Some(path) = parts.next() else {
                break;
            };
            let path_str = String::from_utf8_lossy(path);
            if self.wants(&path_str, None) {
                out.extend_from_slice(meta);
                out.push(0);
                out.extend_from_slice(path);
                out.push(0);
            }
        }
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

    /// Whether `path` is one this review shows.
    pub fn wants(&self, path: &str, old_path: Option<&str>) -> bool {
        let paths = || std::iter::once(path).chain(old_path);
        self.only
            .as_ref()
            .is_none_or(|o| paths().any(|p| o.contains(p)))
            && (self.pathspec.is_empty()
                || self.pathspec.iter().any(|w| {
                    let w = w.trim_end_matches('/');
                    w.is_empty() || paths().any(|p| p == w || p.starts_with(&format!("{w}/")))
                }))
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
    fn filters_like_the_review() {
        let w = Watch {
            repo: PathBuf::new(),
            last: None,
            interval: Duration::from_secs(1),
            next: Instant::now(),
            only: Some(["src/a.rs".to_owned()].into()),
            pathspec: vec!["src/".into()],
        };
        assert!(w.wants("src/a.rs", None));
        assert!(!w.wants("src/b.rs", None));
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
}
