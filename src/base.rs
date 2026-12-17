// SPDX-License-Identifier: GPL-3.0-or-later
//! What a manual `verdict` compares the working tree with: HEAD, and the versions
//! of files the reviewer approved.
//!
//! The old side is always HEAD, so a bare `verdict` shows what `git diff HEAD`
//! shows, less what was already approved. Nothing else is saved: commits, branch
//! switches, resets and merges are taken as they come.
//!
//! Approvals are kept per file in `.git/verdict/approved.json`: the content the
//! reviewer approved, and what HEAD held for the file at the time. An approval
//! counts only while HEAD still holds that; once a commit changes the file (with
//! the approved content or anything else) it's dropped and the file is compared
//! with HEAD again. A stale approval shows a change again, it never hides one.
//!
//! Approved content sits in git's object database with nothing referring to it, so
//! `git gc` may prune it after a couple of weeks. An approval whose content is gone
//! is dropped the same way.

use crate::git::{self, Entry, Index, Item, Mode, Rev, Status};
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// An approved version of a file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    /// HEAD's blob for the file when it was approved, empty if it had none.
    pub base: String,
    /// HEAD's mode for the file when it was approved, empty if it had none.
    #[serde(default)]
    pub base_mode: String,
    /// The approved content's blob, or `-` for an approved deletion.
    pub oid: String,
    /// The approved content's mode, as git writes it.
    #[serde(default)]
    pub mode: String,
}

impl Approval {
    fn deleted(&self) -> bool {
        self.oid == "-"
    }

    /// `item` is this approved version, mode included.
    fn is(&self, item: Option<&Item>) -> bool {
        match item {
            None => self.deleted(),
            Some(i) => i.oid == self.oid && Mode::parse(&self.mode).is_none_or(|m| m == i.mode),
        }
    }

    /// HEAD's entry `item` still matches what HEAD held when this was approved.
    fn matches_base(&self, item: Option<&Item>) -> bool {
        match item {
            None => self.base.is_empty(),
            Some(i) => {
                i.oid == self.base && Mode::parse(&self.base_mode).is_none_or(|m| m == i.mode)
            }
        }
    }
}

/// HEAD and the approvals that still hold against it.
#[derive(Debug, PartialEq, Eq)]
pub struct Base {
    /// HEAD's commit; empty before the repository's first commit.
    pub commit: String,
    pub approved: BTreeMap<String, Approval>,
}

fn file(repo: &Path, name: &str) -> git::Result<PathBuf> {
    store::dir(repo)
        .map(|d| d.join(name))
        .ok_or_else(|| git::Error::Invalid("not a git repository".into()))
}

/// The file's contents, or `None` when it's missing or doesn't parse, so a corrupt
/// file is handled like a missing one rather than read as the default.
fn read<T: for<'de> Deserialize<'de>>(repo: &Path, name: &str) -> Option<T> {
    let text = std::fs::read_to_string(file(repo, name).ok()?).ok()?;
    serde_json::from_str(&text).ok()
}

fn write<T: Serialize>(repo: &Path, name: &str, value: &T) -> git::Result<()> {
    let path = file(repo, name)?;
    let text = serde_json::to_string(value).map_err(|e| git::Error::Invalid(e.to_string()))?;
    store::write_atomic(&path, text).map_err(git::Error::io(&path.display().to_string()))
}

/// The commit HEAD is on; empty before the first commit.
fn head(repo: &Path) -> git::Result<String> {
    match git::run(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]) {
        Ok(o) => Ok(String::from_utf8_lossy(&o).trim().to_owned()),
        Err(git::Error::Git { ref stderr, .. })
            if stderr.is_empty() && git::run(repo, &["symbolic-ref", "-q", "HEAD"]).is_ok() =>
        {
            Ok(String::new())
        }
        Err(e) => Err(e),
    }
}

/// The entries `commit` holds for `paths` (none before the first commit).
fn items_at(repo: &Path, commit: &str, paths: &[&str]) -> git::Result<HashMap<String, Item>> {
    if commit.is_empty() || paths.is_empty() {
        return Ok(HashMap::new());
    }
    git::items(repo, Rev::Tree(commit), paths)
}

/// Acquire an exclusive advisory lock on `.git/verdict/approved.lock` so
/// concurrent `load`, `record`, and `reset` calls serialize read-modify-writes
/// on `approved.json`.
fn lock(repo: &Path) -> git::Result<std::fs::File> {
    let dir = file(repo, "")?;
    std::fs::create_dir_all(&dir).map_err(git::Error::io(&dir.display().to_string()))?;
    let lock_path = dir.join("approved.lock");
    let label = lock_path.display().to_string();
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(git::Error::io(&label))?;
    loop {
        match f.lock() {
            Ok(()) => return Ok(f),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(git::Error::io(&label)(e)),
        }
    }
}

/// HEAD, with the approvals that still hold against it.
pub fn load(repo: &Path) -> git::Result<Base> {
    let _lock = lock(repo)?;
    load_locked(repo)
}

fn load_locked(repo: &Path) -> git::Result<Base> {
    let head = head(repo)?;
    if let Ok(dir) = file(repo, "") {
        migrate(repo, &head);
        // Versions up to 0.6 kept a base commit of their own here.
        let _ = std::fs::remove_file(dir.join("base.json"));
    }
    let all: BTreeMap<String, Approval> = read(repo, "approved.json").unwrap_or_default();
    let saved = all.len();
    let approved = holding(repo, &head, all)?;
    if approved.len() != saved {
        write(repo, "approved.json", &approved)?;
    }
    Ok(Base {
        commit: head,
        approved,
    })
}

/// The approvals in `all` that still hold against `commit`.
fn holding(
    repo: &Path,
    commit: &str,
    all: BTreeMap<String, Approval>,
) -> git::Result<BTreeMap<String, Approval>> {
    if all.is_empty() {
        return Ok(all);
    }
    let paths: Vec<&str> = all.keys().map(String::as_str).collect();
    let at = items_at(repo, commit, &paths)?;
    let oids: Vec<&str> = all
        .values()
        .filter(|a| {
            !a.deleted()
                && !a.oid.is_empty()
                && !a.oid.chars().any(|c| c.is_whitespace() || c == '\0')
        })
        .map(|a| a.oid.as_str())
        .collect();
    let stored = git::present(repo, &oids)?;
    Ok(all
        .into_iter()
        .filter(|(p, a)| a.matches_base(at.get(p)) && (a.deleted() || stored.contains(&a.oid)))
        .collect())
}

/// Forget every saved approval, so the review shows all of `git diff HEAD` again.
/// Returns how many files had one.
pub fn reset(repo: &Path) -> git::Result<usize> {
    let _lock = lock(repo)?;
    let n = load_locked(repo)?.approved.len();
    write(repo, "approved.json", &BTreeMap::<String, Approval>::new())?;
    Ok(n)
}

/// Record approved versions of files: a path with its mode and blob, or `None` for
/// an approved deletion.
pub fn record(repo: &Path, versions: Vec<(String, Option<(Mode, String)>)>) -> git::Result<()> {
    let _lock = lock(repo)?;
    let b = load_locked(repo)?;
    let paths: Vec<&str> = versions.iter().map(|v| v.0.as_str()).collect();
    let at = items_at(repo, &b.commit, &paths)?;
    let mut approved = b.approved;
    for (path, version) in versions {
        let base_item = at.get(&path);
        let base = base_item.map_or("", |i| i.oid.as_str()).to_owned();
        let base_mode = base_item.map_or("", |i| i.mode.as_str()).to_owned();
        let (oid, mode) = match version {
            Some((mode, oid)) => (oid, mode.as_str().to_owned()),
            None => ("-".to_owned(), String::new()),
        };
        let a = Approval {
            base,
            base_mode,
            oid,
            mode,
        };
        // Approving HEAD's own content leaves nothing to remember.
        if a.is(base_item) {
            approved.remove(&path);
        } else {
            approved.insert(path, a);
        }
    }
    write(repo, "approved.json", &approved)
}

/// What versions before 0.3 kept: a reviewed index in `.git/verdict/index`. Its
/// differences from HEAD become approvals, and it's removed.
fn migrate(repo: &Path, head: &str) {
    let Ok(dir) = file(repo, "") else {
        return;
    };
    let index = dir.join("index");
    if !index.is_file() {
        return;
    }
    if !head.is_empty()
        && let Ok(out) = git::run_in(
            repo,
            Index::File(&index),
            &["diff-index", "--cached", "-z", "--no-renames", head],
        )
    {
        // ":<old mode> <new mode> <old oid> <new oid> <status>\0<path>\0"
        let mut approved = BTreeMap::new();
        let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
        while let (Some(meta), Some(p)) = (fields.next(), fields.next()) {
            let Some(p) = git::utf8_path(p) else {
                continue;
            };
            let meta = String::from_utf8_lossy(meta);
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let [old_mode, new_mode, old_oid, new_oid, _] = f.as_slice() else {
                continue;
            };
            let zero = |o: &str| o.bytes().all(|b| b == b'0');
            approved.insert(
                p,
                Approval {
                    base: if zero(old_oid) {
                        String::new()
                    } else {
                        (*old_oid).to_owned()
                    },
                    base_mode: if zero(old_oid) {
                        String::new()
                    } else {
                        (*old_mode).to_owned()
                    },
                    oid: if zero(new_oid) {
                        "-".into()
                    } else {
                        (*new_oid).to_owned()
                    },
                    mode: if zero(new_oid) {
                        String::new()
                    } else {
                        (*new_mode).to_owned()
                    },
                },
            );
        }
        let _ = write(repo, "approved.json", &approved);
    }
    let _ = std::fs::remove_file(&index);
    let _ = std::fs::remove_file(dir.join("baseline-head"));
    let _ = git::run(repo, &["update-ref", "-d", "refs/verdict/baseline"]);
}

impl Base {
    /// The tree to diff against: HEAD, or the empty tree.
    fn tree(&self, repo: &Path) -> git::Result<String> {
        if !self.commit.is_empty() {
            return Ok(self.commit.clone());
        }
        git::empty_tree(repo)
    }

    /// Files whose working-tree content differs from the base (new files
    /// included): from the approved version when there is one, else from HEAD.
    pub fn changed(&self, repo: &Path) -> git::Result<Vec<Entry>> {
        let tree = self.tree(repo)?;
        let mut found: BTreeMap<String, Status> = BTreeMap::new();
        // Plumbing, not `git diff`: that one rewrites git's index to refresh its stat
        // data, even with optional locks off, and the agent's own git commands would
        // then fail on index.lock. Files whose stat data is stale are listed as
        // modified, so those are hashed to check.
        let out = git::run(repo, &["diff-index", "-z", "--no-renames", &tree, "--"])?;
        let mut maybe: Vec<(String, String)> = Vec::new();
        // ":<old mode> <new mode> <old oid> <new oid> <status>\0<path>\0"
        let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
        while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
            let meta = String::from_utf8_lossy(meta);
            let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let [old_mode, new_mode, old_oid, _, st] = f.as_slice() else {
                continue;
            };
            let Some(path) = git::utf8_path(path) else {
                continue;
            };
            let status = match st.as_bytes().first() {
                Some(b'A') => Status::Untracked,
                Some(b'D') => Status::Deleted,
                Some(b'M' | b'T') => {
                    // A mode change is a change even when the content isn't.
                    if old_mode == new_mode {
                        maybe.push((path.clone(), (*old_oid).to_owned()));
                    }
                    Status::Modified
                }
                _ => continue,
            };
            found.insert(path, status);
        }
        let on_disk: Vec<&(String, String)> = maybe
            .iter()
            .filter(|(p, _)| git::on_disk(repo, p))
            .collect();
        let paths: Vec<&str> = on_disk.iter().map(|(p, _)| p.as_str()).collect();
        let hashes = git::hash_files(repo, &paths, git::Hash::Stored)?;
        for ((p, old), h) in on_disk.into_iter().zip(hashes) {
            if *old == h {
                found.remove(p);
            }
        }
        let out = git::run(
            repo,
            &["ls-files", "-z", "--others", "--exclude-standard", "--"],
        )?;
        for p in out.split(|b| *b == 0).filter(|f| !f.is_empty()) {
            let Some(p) = git::utf8_path(p) else {
                continue;
            };
            // Taken out of git's index but still on disk: not deleted.
            let status = match found.get(&p) {
                Some(Status::Deleted) => Status::Modified,
                _ => Status::Untracked,
            };
            found.insert(p, status);
        }
        if !self.approved.is_empty() {
            let present: Vec<&str> = self
                .approved
                .keys()
                .map(String::as_str)
                .filter(|p| git::on_disk(repo, p))
                .collect();
            let hashes = git::hash_files(repo, &present, git::Hash::Stored)?;
            let on_disk: HashMap<&str, String> = present.into_iter().zip(hashes).collect();
            let exec_bit = git::tracks_exec_bit(repo);
            // The file on disk has the approved mode.
            let same_mode = |p: &str, a: &Approval| {
                let Some(m) = Mode::parse(&a.mode) else {
                    return true;
                };
                std::fs::symlink_metadata(repo.join(p))
                    .is_ok_and(|meta| git::worktree_mode(&meta, Some(m), exec_bit) == m)
            };
            for (p, a) in &self.approved {
                let status = match (a.deleted(), on_disk.get(p.as_str())) {
                    (true, None) => None,
                    (true, Some(_)) => Some(Status::Untracked),
                    (false, None) => Some(Status::Deleted),
                    (false, Some(h)) if *h == a.oid && same_mode(p, a) => None,
                    (false, Some(_)) => Some(Status::Modified),
                };
                match status {
                    Some(s) => found.insert(p.clone(), s),
                    None => found.remove(p),
                };
            }
        }
        Ok(found
            .into_iter()
            .map(|(path, status)| Entry { path, status })
            .collect())
    }

    /// The old side of `paths`: the approved version, else HEAD's.
    /// Paths with neither are left out.
    pub fn items(&self, repo: &Path, paths: &[&str]) -> git::Result<HashMap<String, Item>> {
        let mut at = items_at(repo, &self.commit, paths)?;
        for p in paths {
            let Some(a) = self.approved.get(*p) else {
                continue;
            };
            if a.deleted() {
                at.remove(*p);
                continue;
            }
            let mode = Mode::parse(&a.mode)
                .or_else(|| at.get(*p).map(|i| i.mode))
                .unwrap_or(Mode::Regular);
            at.insert(
                (*p).to_owned(),
                Item {
                    mode,
                    oid: a.oid.clone(),
                },
            );
        }
        Ok(at)
    }

    /// A short description of what the old side is, for errors.
    pub fn describe(&self) -> String {
        if self.commit.is_empty() {
            "the empty tree".into()
        } else {
            format!("HEAD ({})", &self.commit[..self.commit.len().min(12)])
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::{self, git};
    use std::collections::HashSet;

    /// What the old side holds for `path`: the approved version or HEAD's.
    pub fn blob(dir: &Path, path: &str) -> Option<String> {
        let b = load(dir).unwrap();
        b.items(dir, &[path])
            .unwrap()
            .remove(path)
            .map(|i| String::from_utf8(git::blobs(dir, &[&i.oid]).unwrap().remove(0)).unwrap())
    }

    pub fn changed(dir: &Path) -> Vec<String> {
        load(dir)
            .unwrap()
            .changed(dir)
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect()
    }

    /// Approve the working tree's version of `path` (deleted if it's gone).
    pub fn approve(dir: &Path, path: &str) {
        let v = std::fs::read(dir.join(path))
            .ok()
            .map(|c| (Mode::Regular, git::hash_object(dir, &c).unwrap()));
        record(dir, vec![(path.to_owned(), v)]).unwrap();
    }

    /// Paths whose content is approved.
    fn approved_paths(dir: &Path) -> HashSet<String> {
        load(dir).unwrap().approved.into_keys().collect()
    }

    fn commit(dir: &Path, msg: &str) {
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", msg]);
    }

    #[test]
    fn the_old_side_is_always_head() {
        let dir = testutil::repo("base-head");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        assert!(changed(&dir).is_empty());
        // Staged and unstaged edits both show, like `git diff HEAD`.
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        git(&dir, &["add", "b.txt"]);
        assert_eq!(changed(&dir), ["a.txt", "b.txt"]);
        // Committing takes a change out of the review.
        commit(&dir, "c2");
        assert!(changed(&dir).is_empty());
        assert_eq!(load(&dir).unwrap().commit, head(&dir).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_leftover_base_json_is_ignored_and_removed() {
        let dir = testutil::repo("base-leftover");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        let first = head(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        commit(&dir, "c2");
        let old = store::dir(&dir).unwrap().join("base.json");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(
            &old,
            format!(r#"{{"commit":"{first}","branch":"refs/heads/main","pending":true}}"#),
        )
        .unwrap();
        assert!(changed(&dir).is_empty());
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approvals_last_until_head_changes_the_file() {
        let dir = testutil::repo("base-approved");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("b.txt"), "b2\n").unwrap();
        approve(&dir, "a.txt");
        assert_eq!(changed(&dir), ["b.txt"]);
        // A later edit to an approved file is compared with the approved version.
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        assert_eq!(changed(&dir), ["a.txt", "b.txt"]);
        assert_eq!(blob(&dir, "a.txt").as_deref(), Some("one\ntwo\n"));
        // Committing another file keeps a's approval.
        git(&dir, &["add", "b.txt"]);
        git(&dir, &["commit", "-qm", "b"]);
        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());
        // Committing a drops it: HEAD is the old side again.
        commit(&dir, "a");
        assert!(changed(&dir).is_empty());
        assert!(approved_paths(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hard_reset_throws_approvals_away_with_the_change() {
        let dir = testutil::repo("base-reset-hard");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        commit(&dir, "c2");
        std::fs::write(dir.join("a.txt"), "three\n").unwrap();
        approve(&dir, "a.txt");
        git(&dir, &["reset", "-q", "--hard", "HEAD~1"]);
        assert!(changed(&dir).is_empty());
        assert!(approved_paths(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_approved_blob_drops_the_approval() {
        let dir = testutil::repo("base-gc");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let mut approved = BTreeMap::new();
        approved.insert(
            "a.txt".to_owned(),
            Approval {
                base: items_at(&dir, &head(&dir).unwrap(), &["a.txt"]).unwrap()["a.txt"]
                    .oid
                    .clone(),
                base_mode: "100644".into(),
                oid: "1".repeat(40),
                mode: "100644".into(),
            },
        );
        load(&dir).unwrap();
        write(&dir, "approved.json", &approved).unwrap();
        assert_eq!(changed(&dir), ["a.txt"]);
        assert!(approved_paths(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_reviewed_index_becomes_approvals() {
        let dir = testutil::repo("base-migrate");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        // What 0.2 left: a reviewed index with a's change and gone's deletion.
        let index = dir.join(".git/verdict/index");
        std::fs::create_dir_all(index.parent().unwrap()).unwrap();
        std::fs::copy(dir.join(".git/index"), &index).unwrap();
        let env = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .env("GIT_INDEX_FILE", &index)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        env(&["add", "-A"]);
        git(&dir, &["update-ref", "refs/verdict/baseline", "HEAD"]);
        assert!(changed(&dir).is_empty());
        assert!(!index.exists());
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["rev-parse", "--verify", "--quiet", "refs/verdict/baseline"])
                .output()
                .unwrap()
                .stdout
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn works_before_the_first_commit() {
        let dir = testutil::repo("base-unborn");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        assert_eq!(changed(&dir), ["a.txt"]);
        approve(&dir, "a.txt");
        assert!(changed(&dir).is_empty());
        commit(&dir, "c1");
        assert!(changed(&dir).is_empty());
        assert!(approved_paths(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_clears_approvals() {
        let dir = testutil::repo("base-reset");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();
        approve(&dir, "a.txt");
        assert_eq!(changed(&dir), ["b.txt"]);
        assert_eq!(reset(&dir).unwrap(), 1);
        assert!(approved_paths(&dir).is_empty());
        assert_eq!(changed(&dir), ["a.txt", "b.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn head_resolution_error_does_not_wipe_approvals() {
        let dir = testutil::repo("base-head-error");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        approve(&dir, "a.txt");
        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());

        // Break HEAD (detached missing commit) so `head()` fails without being an unborn repo.
        let head_path = dir.join(".git/HEAD");
        let saved_head = std::fs::read(&head_path).unwrap();
        std::fs::write(&head_path, format!("{}\n", "1".repeat(40))).unwrap();
        assert!(load(&dir).is_err());

        // Restore HEAD and verify approved.json was not wiped.
        std::fs::write(&head_path, saved_head).unwrap();
        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());
        assert!(changed(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mode_only_commit_in_head_invalidates_approval() {
        let dir = testutil::repo("base-mode-commit");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        approve(&dir, "a.txt");
        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());

        // Change only the mode in HEAD (same blob OID as c1).
        git(&dir, &["update-index", "--chmod=+x", "a.txt"]);
        git(&dir, &["commit", "-qm", "chmod"]);

        // The stale approval must be dropped rather than surviving the mode-only commit.
        assert!(approved_paths(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_approval_without_base_mode_still_holds() {
        let dir = testutil::repo("base-legacy-approval");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let base_oid = items_at(&dir, &head(&dir).unwrap(), &["a.txt"]).unwrap()["a.txt"]
            .oid
            .clone();
        let approved_oid = git::hash_object(&dir, b"two\n").unwrap();
        let path = file(&dir, "approved.json").unwrap();
        store::write_atomic(
            &path,
            format!(
                r#"{{"a.txt":{{"base":"{base_oid}","oid":"{approved_oid}","mode":"100644"}}}}"#
            ),
        )
        .unwrap();
        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approved_lock_serializes_access() {
        let dir = testutil::repo("base-lock-serializes");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let oid = git::hash_object(&dir, b"two\n").unwrap();

        let lock_file = lock(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let dir_clone = dir.clone();
        let oid_clone = oid.clone();
        let handle = std::thread::spawn(move || {
            record(
                &dir_clone,
                vec![("a.txt".to_owned(), Some((Mode::Regular, oid_clone)))],
            )
            .unwrap();
            tx.send(()).unwrap();
        });

        assert!(
            matches!(
                rx.recv_timeout(std::time::Duration::from_millis(80)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "record must block while approved.lock is held"
        );
        drop(lock_file);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        handle.join().unwrap();

        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_record_and_load_do_not_lose_approvals() {
        let dir = testutil::repo("base-concurrent-rmw");
        std::fs::write(dir.join("base.txt"), "base\n").unwrap();
        commit(&dir, "c1");

        let mut per_thread: Vec<Vec<(String, String)>> = Vec::new();
        let mut expected = HashSet::new();
        for t in 0..8 {
            let mut batch = Vec::new();
            for j in 0..3 {
                let name = format!("f_{t}_{j}.txt");
                let content = format!("content {t} {j}\n");
                std::fs::write(dir.join(&name), &content).unwrap();
                let oid = git::hash_object(&dir, content.as_bytes()).unwrap();
                expected.insert(name.clone());
                batch.push((name, oid));
            }
            per_thread.push(batch);
        }

        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let dir_ref = &dir;
            let done_ref = &done;
            let poller = s.spawn(move || {
                while !done_ref.load(std::sync::atomic::Ordering::Relaxed) {
                    load(dir_ref).unwrap();
                }
            });
            let writers: Vec<_> = per_thread
                .into_iter()
                .map(|batch| {
                    s.spawn(move || {
                        for (name, oid) in batch {
                            record(dir_ref, vec![(name, Some((Mode::Regular, oid)))]).unwrap();
                        }
                    })
                })
                .collect();
            for w in writers {
                w.join().unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            poller.join().unwrap();
        });

        assert_eq!(approved_paths(&dir), expected);
        assert!(changed(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_non_blob_and_whitespace_approvals_are_dropped() {
        let dir = testutil::repo("base-invalid-oids");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("b.txt"), "one\n").unwrap();
        std::fs::write(dir.join("c.txt"), "one\n").unwrap();
        commit(&dir, "c1");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("b.txt"), "two\n").unwrap();
        std::fs::write(dir.join("c.txt"), "two\n").unwrap();

        let commit_oid = head(&dir).unwrap();
        let base_items = items_at(&dir, &commit_oid, &["a.txt", "b.txt", "c.txt"]).unwrap();
        let valid_blob = git::hash_object(&dir, b"two\n").unwrap();

        let mut approved = BTreeMap::new();
        approved.insert(
            "a.txt".to_owned(),
            Approval {
                base: base_items["a.txt"].oid.clone(),
                base_mode: "100644".into(),
                oid: valid_blob.clone(),
                mode: "100644".into(),
            },
        );
        approved.insert(
            "b.txt".to_owned(),
            Approval {
                base: base_items["b.txt"].oid.clone(),
                base_mode: "100644".into(),
                oid: commit_oid,
                mode: "100644".into(),
            },
        );
        approved.insert(
            "c.txt".to_owned(),
            Approval {
                base: base_items["c.txt"].oid.clone(),
                base_mode: "100644".into(),
                oid: format!("{valid_blob}\n{valid_blob}"),
                mode: "100644".into(),
            },
        );
        load(&dir).unwrap();
        write(&dir, "approved.json", &approved).unwrap();

        assert_eq!(approved_paths(&dir), ["a.txt".to_owned()].into());
        assert_eq!(changed(&dir), ["b.txt", "c.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
