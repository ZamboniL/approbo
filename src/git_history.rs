// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only GitLens-style repository history queries for the GUI Git sidebar
//! tab: branch commits, recent log, per-file history, branches, worktrees, and
//! single-commit diff inspection.

use crate::diff::{self, FileDiff};
use crate::git;
use std::path::{Path, PathBuf};

/// One commit row shown in the Git sidebar tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitEntry {
    pub hash: String,
    pub short_hash: String,
    pub author: String,
    pub relative_date: String,
    pub subject: String,
    /// Comma-separated ref decorations (`HEAD -> main, origin/main`), if any.
    pub refs: String,
}

/// One local branch entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchEntry {
    pub name: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub track: String,
}

/// One git worktree entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head_short: String,
    pub is_current: bool,
}

/// Complete read-only snapshot rendered by the Git sidebar pane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoSnapshot {
    pub repo_root: PathBuf,
    pub repo_name: String,
    pub branch: String,
    pub head_short: String,
    pub base_ref: Option<String>,
    pub branch_commits: Vec<CommitEntry>,
    pub recent_commits: Vec<CommitEntry>,
    pub file_path: Option<String>,
    pub file_commits: Vec<CommitEntry>,
    pub branches: Vec<BranchEntry>,
    pub worktrees: Vec<WorktreeEntry>,
}

const LOG_FORMAT: &str = "%H%x1f%h%x1f%an%x1f%cr%x1f%s%x1f%D";

/// Load a read-only history snapshot for `repo_root` and optional repo-relative
/// `active_file_rel`. Safe to call on a background thread.
pub fn load_snapshot(repo_root: &Path, active_file_rel: Option<&str>) -> RepoSnapshot {
    let repo_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(".")
        .to_owned();

    let branch = git_trimmed(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|| "HEAD".into());
    let head_short = git_trimmed(repo_root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    let base_ref = detect_base_ref(repo_root, &branch);

    let branch_commits = match base_ref.as_deref() {
        Some(base) => {
            let range = format!("{base}..HEAD");
            git_log(
                repo_root,
                &[
                    "log",
                    &format!("--format={LOG_FORMAT}"),
                    "-n",
                    "50",
                    &range,
                    "--",
                ],
            )
        }
        None => Vec::new(),
    };

    let recent_commits = git_log(
        repo_root,
        &["log", &format!("--format={LOG_FORMAT}"), "-n", "50", "--"],
    );

    let file_commits = match active_file_rel.filter(|s| !s.is_empty()) {
        Some(rel) => git_log(
            repo_root,
            &[
                "log",
                "--follow",
                &format!("--format={LOG_FORMAT}"),
                "-n",
                "30",
                "--",
                rel,
            ],
        ),
        None => Vec::new(),
    };

    let branches = load_branches(repo_root);
    let worktrees = load_worktrees(repo_root);

    RepoSnapshot {
        repo_root: repo_root.to_path_buf(),
        repo_name,
        branch,
        head_short,
        base_ref,
        branch_commits,
        recent_commits,
        file_path: active_file_rel.map(str::to_owned),
        file_commits,
        branches,
        worktrees,
    }
}

/// Load the read-only diff of a single commit (`hash^..hash`, or empty tree -> `hash`
/// for root commits).
pub fn load_commit_diff(
    repo_root: &Path,
    hash: &str,
    short_hash: &str,
) -> Result<(git::Source, Vec<FileDiff>), String> {
    if hash.is_empty() || hash.starts_with('-') {
        return Err(format!("{hash}: not a commit"));
    }
    let commit_spec = format!("{hash}^{{commit}}");
    let new_out = git::run(
        repo_root,
        &["rev-parse", "--verify", "--quiet", &commit_spec],
    )
    .map_err(|e| format!("{hash}: not a commit ({e})"))?;
    let new = String::from_utf8_lossy(&new_out).trim().to_owned();
    if new.is_empty() {
        return Err(format!("{hash}: not a commit"));
    }

    let parents_out = git::run(repo_root, &["rev-list", "--parents", "-n", "1", &new])
        .map_err(|e| e.to_string())?;
    let parents_line = String::from_utf8_lossy(&parents_out);
    let old = match parents_line.split_whitespace().nth(1) {
        Some(parent) => parent.to_owned(),
        None => git::empty_tree(repo_root).map_err(|e| e.to_string())?,
    };

    let source = git::Source::Range {
        old,
        new,
        label: short_hash.to_owned(),
    };
    let files = diff::load(repo_root, &source, None).map_err(|e| e.to_string())?;
    Ok((source, files))
}

fn git_trimmed(repo: &Path, args: &[&str]) -> Option<String> {
    let out = git::run(repo, args).ok()?;
    let s = String::from_utf8_lossy(&out).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn pick_base_ref(for_each_ref_out: &str, current_branch: &str) -> Option<String> {
    const CANDIDATES: [(&str, &str); 4] = [
        ("origin/main", "refs/remotes/origin/main"),
        ("main", "refs/heads/main"),
        ("origin/master", "refs/remotes/origin/master"),
        ("master", "refs/heads/master"),
    ];
    let present: std::collections::HashSet<&str> = for_each_ref_out.lines().collect();
    for (name, full_ref) in CANDIDATES {
        if name != current_branch && present.contains(full_ref) {
            return Some(name.to_owned());
        }
    }
    None
}

fn detect_base_ref(repo: &Path, current_branch: &str) -> Option<String> {
    let out = git::run(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes/origin/main",
            "refs/heads/main",
            "refs/remotes/origin/master",
            "refs/heads/master",
        ],
    )
    .ok()?;
    if let Some(found) = pick_base_ref(&String::from_utf8_lossy(&out), current_branch) {
        return Some(found);
    }
    if current_branch != "HEAD"
        && git::run(repo, &["rev-parse", "--verify", "--quiet", "@{u}"]).is_ok()
    {
        return Some("@{u}".to_owned());
    }
    None
}

fn git_log(repo: &Path, args: &[&str]) -> Vec<CommitEntry> {
    let Ok(out) = git::run(repo, args) else {
        return Vec::new();
    };
    parse_log_output(&String::from_utf8_lossy(&out))
}

/// Parse `git log --format=%H%x1f%h%x1f%an%x1f%cr%x1f%s%x1f%D` lines.
pub fn parse_log_output(text: &str) -> Vec<CommitEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(6, '\x1f');
        let Some(hash) = parts.next() else { continue };
        let Some(short_hash) = parts.next() else {
            continue;
        };
        let Some(author) = parts.next() else { continue };
        let Some(relative_date) = parts.next() else {
            continue;
        };
        let Some(subject) = parts.next() else {
            continue;
        };
        let refs = parts.next().unwrap_or("").trim().to_owned();
        if hash.is_empty() {
            continue;
        }
        out.push(CommitEntry {
            hash: hash.to_owned(),
            short_hash: short_hash.to_owned(),
            author: author.to_owned(),
            relative_date: relative_date.to_owned(),
            subject: subject.to_owned(),
            refs,
        });
    }
    out
}

fn load_branches(repo: &Path) -> Vec<BranchEntry> {
    let Ok(out) = git::run(
        repo,
        &[
            "branch",
            "--sort=-committerdate",
            "--format=%(HEAD)%09%(refname:short)%09%(upstream:short)%09%(upstream:trackshort)",
        ],
    ) else {
        return Vec::new();
    };
    parse_branches(&String::from_utf8_lossy(&out))
}

/// Parse `git branch --format=%(HEAD)%09%(refname:short)%09%(upstream:short)%09%(upstream:trackshort)`.
pub fn parse_branches(text: &str) -> Vec<BranchEntry> {
    let mut out = Vec::new();
    for line in text.lines().take(30) {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let head = parts.next().unwrap_or("");
        let Some(name) = parts.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let upstream = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let track = parts.next().unwrap_or("").trim().to_owned();
        out.push(BranchEntry {
            name: name.to_owned(),
            current: head.trim() == "*",
            upstream,
            track,
        });
    }
    out
}

fn load_worktrees(repo: &Path) -> Vec<WorktreeEntry> {
    let Ok(out) = git::run(repo, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    parse_worktrees(&String::from_utf8_lossy(&out), repo)
}

/// Parse `git worktree list --porcelain` blocks. Both sides are normalized before
/// comparing with `current_root`, since normalizing can rewrite a path (`/tmp` is
/// `/private/tmp` on macOS).
pub fn parse_worktrees(text: &str, current_root: &Path) -> Vec<WorktreeEntry> {
    let current_root = crate::hook_session::normalize_path(current_root);
    let current_root = current_root.as_path();
    let mut out = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut head_short = String::new();
    let mut branch: Option<String> = None;

    let flush = |out: &mut Vec<WorktreeEntry>,
                 path: &mut Option<PathBuf>,
                 head_short: &mut String,
                 branch: &mut Option<String>| {
        if let Some(p) = path.take() {
            let norm = crate::hook_session::normalize_path(&p);
            let is_current = norm == current_root;
            out.push(WorktreeEntry {
                path: norm,
                branch: branch.take(),
                head_short: std::mem::take(head_short),
                is_current,
            });
        }
    };

    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&mut out, &mut path, &mut head_short, &mut branch);
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(&mut out, &mut path, &mut head_short, &mut branch);
            path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            head_short = rest.trim().chars().take(7).collect();
        } else if let Some(rest) = line.strip_prefix("branch ") {
            let r = rest.trim();
            branch = Some(r.strip_prefix("refs/heads/").unwrap_or(r).to_owned());
        } else if line.trim() == "detached" {
            branch = None;
        }
    }
    flush(&mut out, &mut path, &mut head_short, &mut branch);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_log_handles_refs_and_empty_refs() {
        let raw = "aaaa1111\x1faaaa111\x1fAlice\x1f2 hours ago\x1fAdd git tab\x1fHEAD -> main\n\
                   bbbb2222\x1fbbbb222\x1fBob\x1f1 day ago\x1fInitial commit\x1f\n";
        let commits = parse_log_output(raw);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_hash, "aaaa111");
        assert_eq!(commits[0].author, "Alice");
        assert_eq!(commits[0].refs, "HEAD -> main");
        assert_eq!(commits[1].subject, "Initial commit");
        assert!(commits[1].refs.is_empty());
    }

    #[test]
    fn parse_branches_extracts_current_and_upstream() {
        let raw = "*\tmain\torigin/main\t>\n \tfeat/inbox\t\t\n";
        let branches = parse_branches(raw);
        assert_eq!(branches.len(), 2);
        assert!(branches[0].current);
        assert_eq!(branches[0].name, "main");
        assert_eq!(branches[0].upstream.as_deref(), Some("origin/main"));
        assert_eq!(branches[0].track, ">");
        assert!(!branches[1].current);
        assert_eq!(branches[1].name, "feat/inbox");
        assert!(branches[1].upstream.is_none());
    }

    #[test]
    fn parse_worktrees_handles_main_and_linked() {
        let raw = "\
worktree /tmp/repo
HEAD 1234567890abcdef
branch refs/heads/main

worktree /tmp/repo-wt
HEAD fedcba0987654321
detached
";
        let wts = parse_worktrees(raw, Path::new("/tmp/repo"));
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[0].branch.as_deref(), Some("main"));
        assert_eq!(wts[0].head_short, "1234567");
        assert!(wts[0].is_current);
        assert_eq!(wts[1].branch, None);
        assert_eq!(wts[1].head_short, "fedcba0");
        assert!(!wts[1].is_current);
    }

    #[test]
    fn load_commit_diff_handles_sha256_root_commit() {
        let dir = crate::testutil::temp_dir("git-history-sha256");
        let init = std::process::Command::new("git")
            .args(["init", "-q", "--object-format=sha256"])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(init.status.success(), "{:?}", init);
        crate::testutil::git(&dir, &["config", "user.email", "t@t"]);
        crate::testutil::git(&dir, &["config", "user.name", "t"]);
        std::fs::write(dir.join("hello.txt"), "hello sha256\n").unwrap();
        crate::testutil::git(&dir, &["add", "hello.txt"]);
        crate::testutil::git(&dir, &["commit", "-qm", "root"]);
        let hash = git_trimmed(&dir, &["rev-parse", "HEAD"]).unwrap();
        assert_eq!(hash.len(), 64);

        let (source, files) = load_commit_diff(&dir, &hash, &hash[..7]).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "hello.txt");
        match source {
            git::Source::Range { old, new, .. } => {
                assert_eq!(old.len(), 64);
                assert_eq!(new, hash);
            }
            other => panic!("expected Range, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_commit_diff_rejects_invalid_and_flag_like_hashes() {
        let dir = crate::testutil::repo("git-history-invalid");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        crate::testutil::git(&dir, &["add", "a.txt"]);
        crate::testutil::git(&dir, &["commit", "-qm", "c1"]);

        let missing = "0".repeat(40);
        let err = load_commit_diff(&dir, &missing, "0000000").err().unwrap();
        assert!(err.contains("not a commit"), "{err}");

        let err = load_commit_diff(&dir, "--stat", "--stat").err().unwrap();
        assert!(err.contains("not a commit"), "{err}");

        let err = load_commit_diff(&dir, "", "").err().unwrap();
        assert!(err.contains("not a commit"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_snapshot_disambiguates_branch_range_from_worktree_path() {
        let dir = crate::testutil::repo("git-history-range-path");
        crate::testutil::git(&dir, &["checkout", "-qb", "main"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        crate::testutil::git(&dir, &["add", "a.txt"]);
        crate::testutil::git(&dir, &["commit", "-qm", "base"]);

        crate::testutil::git(&dir, &["checkout", "-qb", "feat"]);
        std::fs::write(dir.join("main..HEAD"), "colliding filename\n").unwrap();
        crate::testutil::git(&dir, &["add", "main..HEAD"]);
        crate::testutil::git(&dir, &["commit", "-qm", "feature commit"]);

        let snap = load_snapshot(&dir, None);
        assert_eq!(snap.base_ref.as_deref(), Some("main"));
        assert_eq!(snap.branch_commits.len(), 1);
        assert_eq!(snap.branch_commits[0].subject, "feature commit");
        assert_eq!(snap.recent_commits.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_base_ref_batches_candidates_and_preserves_priority() {
        // Unordered `for-each-ref` output still resolves in strict priority order,
        // skipping `current_branch`.
        let refs_out = "\
refs/heads/main
refs/heads/master
refs/remotes/origin/master
refs/remotes/origin/main
";
        assert_eq!(
            pick_base_ref(refs_out, "feat").as_deref(),
            Some("origin/main")
        );
        assert_eq!(
            pick_base_ref("refs/heads/main\nrefs/remotes/origin/master\n", "main",).as_deref(),
            Some("origin/master")
        );
        assert_eq!(pick_base_ref("refs/heads/main\n", "main"), None);

        // End-to-end against a repository with candidate refs and `@{u}` fallback.
        let dir = crate::testutil::repo("git-history-detect-base");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        crate::testutil::git(&dir, &["add", "a.txt"]);
        crate::testutil::git(&dir, &["commit", "-qm", "c1"]);

        crate::testutil::git(&dir, &["branch", "-M", "master"]);
        crate::testutil::git(&dir, &["branch", "main"]);
        crate::testutil::git(&dir, &["branch", "other"]);
        let head = git_trimmed(&dir, &["rev-parse", "HEAD"]).unwrap();
        crate::testutil::git(&dir, &["update-ref", "refs/remotes/origin/main", &head]);
        crate::testutil::git(&dir, &["update-ref", "refs/remotes/origin/master", &head]);
        crate::testutil::git(&dir, &["checkout", "-qb", "feat"]);

        assert_eq!(
            detect_base_ref(&dir, "feat").as_deref(),
            Some("origin/main")
        );

        crate::testutil::git(&dir, &["update-ref", "-d", "refs/remotes/origin/main"]);
        assert_eq!(detect_base_ref(&dir, "feat").as_deref(), Some("main"));
        assert_eq!(
            detect_base_ref(&dir, "main").as_deref(),
            Some("origin/master")
        );

        crate::testutil::git(&dir, &["update-ref", "-d", "refs/remotes/origin/master"]);
        assert_eq!(detect_base_ref(&dir, "main").as_deref(), Some("master"));

        // Removing all standard candidates falls back to `@{u}` for the current branch.
        crate::testutil::git(&dir, &["branch", "-D", "main"]);
        crate::testutil::git(&dir, &["branch", "-D", "master"]);
        assert_eq!(detect_base_ref(&dir, "feat"), None);
        crate::testutil::git(&dir, &["branch", "--set-upstream-to=other", "feat"]);
        assert_eq!(detect_base_ref(&dir, "feat").as_deref(), Some("@{u}"));
        assert_eq!(detect_base_ref(&dir, "HEAD"), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
