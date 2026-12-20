// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading the changed files from git, and pairing deletions with additions into
//! renames.

use super::{BINARY, FileDiff, Hunk, MODE_CHANGED, compute_hunks, is_binary, split_lines};
use crate::git::{self, Index, Mode, Rev, Status};
use similar::{Algorithm, capture_diff_slices_deadline, diff_ratio};
use std::collections::HashMap;
use std::path::Path;

/// Load the files changed in `source`, restricted to `only` (repo-relative paths)
/// when given. For the working tree, the old side is approbo's base (the approved
/// version of a file, else the base commit's) and the new side is read from disk;
/// otherwise both sides are read from git.
pub fn load(
    repo: &Path,
    source: &git::Source,
    only: Option<&std::collections::HashSet<String>>,
) -> git::Result<Vec<FileDiff>> {
    let worktree = *source == git::Source::Worktree;
    let base = if worktree {
        Some(crate::base::load(repo)?)
    } else {
        None
    };
    let changed = match &base {
        Some(b) => b.changed(repo)?,
        None => git::changed_in(repo, source)?,
    };
    load_inner(repo, source, base, changed, only)
}

fn load_inner(
    repo: &Path,
    source: &git::Source,
    base: Option<crate::base::Base>,
    changed: Vec<git::Entry>,
    only: Option<&std::collections::HashSet<String>>,
) -> git::Result<Vec<FileDiff>> {
    let worktree = *source == git::Source::Worktree;
    let (old_rev, new_rev) = match (&base, source.revs()) {
        (Some(_), _) => (Rev::Tree("HEAD"), Rev::Tree("HEAD")),
        (None, Some(r)) => r,
        (None, None) => {
            return Err(git::Error::Invalid(format!(
                "{} isn't read from git",
                source.describe()
            )));
        }
    };
    let mut ignore = crate::ignore::Ignore::load(repo);
    let entries: Vec<git::Entry> = changed
        .into_iter()
        .filter(|e| only.is_none_or(|o| o.contains(&e.path)) && !ignore.ignores(&e.path))
        .collect();
    let paths = |skip: Status| -> Vec<&str> {
        entries
            .iter()
            .filter(|e| e.status != skip)
            .map(|e| e.path.as_str())
            .collect()
    };
    // Added files have no old side and deleted files no new side. The working
    // tree's side is read from disk instead.
    let old_items = match &base {
        Some(b) => b.items(repo, &paths(Status::Untracked))?,
        None => git::items(repo, old_rev, &paths(Status::Untracked))?,
    };
    let new_items = if worktree {
        Default::default()
    } else {
        git::items(repo, new_rev, &paths(Status::Deleted))?
    };
    let missing = |rev: Rev, p: &str| {
        let rev = match (rev, &base) {
            (_, Some(b)) => b.describe(),
            (Rev::Index(Index::Git), _) => "the index".into(),
            (Rev::Index(Index::File(_)), _) => "an index file".into(),
            (Rev::Tree(t), _) => t.to_owned(),
        };
        git::Error::Invalid(format!("{p}: not in {rev}"))
    };

    let exec_bit = worktree && git::tracks_exec_bit(repo);
    let mut wanted = Vec::new();
    for mut e in entries {
        let old = match e.status {
            Status::Untracked => None,
            _ => Some(
                old_items
                    .get(&e.path)
                    .ok_or_else(|| missing(old_rev, &e.path))?,
            ),
        };
        let (new, mode) = if worktree {
            let meta = std::fs::symlink_metadata(repo.join(&e.path)).ok();
            match meta.as_ref().filter(|m| !m.is_dir()) {
                // A symlink's content is its target, as git stores it.
                Some(m) => (
                    Some(New::Disk),
                    git::worktree_mode(m, old.map(|i| i.mode), exec_bit),
                ),
                // A directory: a submodule or a nested repository, out of scope; or
                // where a file was, which makes that file deleted.
                None if meta.is_some() && old.is_none_or(|i| !i.mode.is_blob()) => continue,
                // Gone from disk (deleted since the list of changes was read, or
                // replaced by a directory): deleted if it had an old side, and
                // nothing at all if it didn't.
                None => match old {
                    Some(i) => {
                        e.status = Status::Deleted;
                        (None, i.mode)
                    }
                    None => continue,
                },
            }
        } else {
            let new = match e.status {
                Status::Deleted => None,
                _ => Some(
                    new_items
                        .get(&e.path)
                        .ok_or_else(|| missing(new_rev, &e.path))?,
                ),
            };
            // The mode of the side the file is on now.
            let mode = new.or(old).map_or(Mode::Regular, |i| i.mode);
            (new.map(|i| New::Blob(i.oid.as_str())), mode)
        };
        if mode.is_blob() && old.is_none_or(|i| i.mode.is_blob()) {
            let old_mode = old.map(|i| i.mode);
            wanted.push(Wanted {
                entry: e,
                mode,
                old_mode,
                old_oid: old.map(|i| i.oid.as_str()),
                new,
            });
        }
    }
    load_wanted(repo, wanted)
}

struct Wanted<'a> {
    entry: git::Entry,
    mode: Mode,
    old_mode: Option<Mode>,
    old_oid: Option<&'a str>,
    new: Option<New<'a>>,
}

fn load_wanted(repo: &Path, wanted: Vec<Wanted<'_>>) -> git::Result<Vec<FileDiff>> {
    let oids: Vec<&str> = wanted
        .iter()
        .flat_map(|w| {
            let new = match w.new {
                Some(New::Blob(oid)) => Some(oid),
                _ => None,
            };
            [w.old_oid, new]
        })
        .flatten()
        .collect();
    let mut blobs = git::blobs(repo, &oids)?.into_iter();
    let on_disk: Vec<&str> = wanted
        .iter()
        .filter(|w| matches!(w.new, Some(New::Disk)))
        .map(|w| w.entry.path.as_str())
        .collect();
    let mut stored = stored_forms(repo, &on_disk)?;

    let mut files = Vec::new();
    for w in wanted {
        let mut e = w.entry;
        let mut mode = w.mode;
        let old = w.old_oid.map(|_| blobs.next().unwrap_or_default());
        let new = match w.new {
            Some(New::Blob(_)) => Some(blobs.next().unwrap_or_default()),
            Some(New::Disk) => match stored.remove(&e.path) {
                Some(b) => Some(b),
                None => {
                    let p = repo.join(&e.path);
                    match git::link_target(&p) {
                        Some(target) => Some(target),
                        None => match std::fs::read(&p) {
                            Ok(b) => Some(b),
                            // Deleted or replaced by a directory since it was looked at.
                            Err(err) if is_vanished_read_error(&p, &err) => {
                                if old.is_none() {
                                    continue;
                                }
                                e.status = Status::Deleted;
                                mode = w.old_mode.unwrap_or(mode);
                                None
                            }
                            Err(err) => return Err(git::Error::io(&e.path)(err)),
                        },
                    }
                }
            },
            None => None,
        };
        files.extend(build(Versions {
            path: e.path,
            old_path: None,
            status: e.status,
            mode,
            old_mode: w.old_mode,
            old: old.unwrap_or_default(),
            new,
        }));
    }
    let mut files = pair_renames(files);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn is_missing_or_dir(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(m) => m.is_dir(),
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
    }
}

fn is_vanished_read_error(path: &Path, err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound
            | std::io::ErrorKind::IsADirectory
            | std::io::ErrorKind::NotADirectory
    ) || is_missing_or_dir(path)
}

/// The working-tree files among `paths` that git stores differently from how they
/// are on disk, with the form it stores: line endings converted (`core.autocrlf`,
/// `eol` attributes) or a clean filter run (Git LFS, ...). That's the form the index
/// side is in, so it's the one to diff against it and to approve. Files stored as they
/// are aren't listed: their bytes on disk are that form already.
fn stored_forms(repo: &Path, paths: &[&str]) -> git::Result<HashMap<String, Vec<u8>>> {
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    let (converted, oids): (Vec<String>, Vec<String>) = match git::hash_files_both(repo, paths) {
        Ok((raw, stored)) => paths
            .iter()
            .zip(raw.into_iter().zip(stored))
            .filter(|(_, (r, s))| r != s)
            .map(|(p, (_, s))| ((*p).to_owned(), s))
            .unzip(),
        Err(git::Error::Spawn(e)) => return Err(git::Error::Spawn(e)),
        Err(_) => {
            let mut converted = Vec::new();
            let mut oids = Vec::new();
            for &p in paths {
                if is_missing_or_dir(&repo.join(p)) {
                    continue;
                }
                match git::hash_files_both(repo, &[p]) {
                    Ok((raw, stored)) => {
                        if raw[0] != stored[0] {
                            converted.push(p.to_owned());
                            oids.extend(stored.into_iter().next());
                        }
                    }
                    Err(git::Error::Spawn(e)) => return Err(git::Error::Spawn(e)),
                    Err(e) => {
                        if !is_missing_or_dir(&repo.join(p)) {
                            return Err(e);
                        }
                    }
                }
            }
            (converted, oids)
        }
    };
    if converted.is_empty() {
        return Ok(HashMap::new());
    }
    let oid_refs: Vec<&str> = oids.iter().map(String::as_str).collect();
    let blobs = git::blobs(repo, &oid_refs)?;
    Ok(converted.into_iter().zip(blobs).collect())
}

/// Where a file's new side is read from.
enum New<'a> {
    /// This blob.
    Blob(&'a str),
    /// The working tree.
    Disk,
}

/// Deleted files paired with added files of mostly the same content (half their
/// lines or more, like git's rename detection), each pair turned into one renamed
/// file whose hunks are the edits made along with the move.
pub(crate) fn pair_renames(files: Vec<FileDiff>) -> Vec<FileDiff> {
    let gone: Vec<usize> = (0..files.len())
        .filter(|&i| files[i].status == Status::Deleted && !files[i].old_bytes.is_empty())
        .collect();
    let added: Vec<usize> = (0..files.len())
        .filter(|&i| files[i].status == Status::Untracked && !files[i].new_bytes.is_empty())
        .collect();
    // Every pair is compared, so give up on huge deletions plus additions.
    if gone.is_empty() || added.is_empty() || gone.len() * added.len() > 2_500 {
        return files;
    }
    let mut cands = Vec::new();
    for &d in &gone {
        for &a in &added {
            let s = similarity(&files[d], &files[a]);
            if s >= 0.5 {
                cands.push((s, d, a));
            }
        }
    }
    // Best matches first; ties go to the order git listed them in.
    cands.sort_by(|x, y| y.0.total_cmp(&x.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    let mut slots: Vec<Option<FileDiff>> = files.into_iter().map(Some).collect();
    let mut out = Vec::new();
    for (_, d, a) in cands {
        let (Some(del), Some(add)) = (slots[d].take(), slots[a].take()) else {
            continue;
        };
        out.extend(build(Versions {
            path: add.path,
            old_path: Some(del.path),
            status: Status::Renamed,
            mode: add.mode,
            old_mode: Some(del.mode),
            old: del.old_bytes,
            new: Some(add.new_bytes),
        }));
    }
    out.extend(slots.into_iter().flatten());
    out
}

/// How much of a deleted file lives on in an added one: the share of their lines
/// that match, from 0 to 1.
fn similarity(del: &FileDiff, add: &FileDiff) -> f32 {
    if del.old_bytes == add.new_bytes {
        return 1.0;
    }
    if del.binary || add.binary {
        return 0.0;
    }
    let (a, b) = (&del.old, &add.new);
    let total = (a.len() + b.len()) as f32;
    // Even if every line of the shorter file matched, it couldn't reach half.
    if 2.0 * a.len().min(b.len()) as f32 / total < 0.5 {
        return 0.0;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, a, b, Some(deadline));
    diff_ratio(&ops, a.len(), b.len())
}

/// The two versions of a file, to diff.
pub(crate) struct Versions {
    pub(crate) path: String,
    /// Where it was before a rename.
    pub(crate) old_path: Option<String>,
    pub(crate) status: Status,
    pub(crate) mode: Mode,
    /// The mode the file had, when it had one.
    pub(crate) old_mode: Option<Mode>,
    /// Empty for an added file.
    pub(crate) old: Vec<u8>,
    /// `None` when the file was deleted.
    pub(crate) new: Option<Vec<u8>>,
}

/// A file's diff from its two versions. `None` when they don't differ (unless it was
/// renamed: the move alone is something to review).
/// After each notebook hunk's `@@` header, the cells it changes: `In [3]`.
fn name_cells(hunks: &mut [Hunk], old: &[u8], new: &[u8]) {
    use crate::preview::notebook::{cells_named, read};
    let read = |b: &[u8]| std::str::from_utf8(b).ok().and_then(read);
    let (o, n) = (read(old), read(new));
    for h in hunks {
        if let Some(name) = cells_named(o.as_ref(), n.as_ref(), &h.old, &h.new) {
            h.header = format!("{} {name}", h.header);
        }
    }
}

pub(crate) fn build(v: Versions) -> Option<FileDiff> {
    let Versions {
        path,
        old_path,
        status,
        mode,
        old_mode,
        old: old_bytes,
        new,
    } = v;
    let new_exists = new.is_some();
    let new_bytes = new.unwrap_or_default();
    let binary = is_binary(&old_bytes) || is_binary(&new_bytes);
    // A mode change is one more thing to approve or reject, apart from the content.
    let mode_hunk = old_mode.filter(|m| new_exists && *m != mode).map(|m| {
        Hunk::placeholder(
            MODE_CHANGED,
            format!(
                "{} -> {} ({} -> {})",
                m.describe(),
                mode.describe(),
                m.as_str(),
                mode.as_str()
            ),
        )
    });
    let mut f = FileDiff {
        path,
        old_path,
        status,
        mode,
        old_mode,
        binary,
        new_exists,
        old: Vec::new(),
        new: Vec::new(),
        old_bytes,
        new_bytes,
        hunks: Vec::new(),
        hl: None,
        file_mode: None,
        note: String::new(),
        split_ops: Vec::new(),
    };
    f.hunks.extend(mode_hunk);
    if binary {
        // Only a content change gets the placeholder: a binary file that was just
        // moved or chmodded is handled below like an unchanged text file.
        if f.old_bytes != f.new_bytes {
            f.hunks.push(Hunk::placeholder(
                BINARY,
                crate::preview::summary(&f.old_bytes, &f.new_bytes),
            ));
        }
    } else {
        // Not binary, so both sides are UTF-8.
        let text = |b: &[u8]| split_lines(std::str::from_utf8(b).unwrap_or_default());
        f.old = text(&f.old_bytes);
        f.new = text(&f.new_bytes);
        let mut hunks = compute_hunks(&f.old, &f.new);
        if crate::preview::notebook::is_notebook(&f.path) {
            name_cells(&mut hunks, &f.old_bytes, &f.new_bytes);
        }
        f.hunks.extend(hunks);
    }
    if f.hunks.is_empty() {
        // One hunk stands for a change with no lines to show, to approve or reject.
        let (header, text) = match (&f.old_path, f.status, f.new_exists) {
            (Some(from), _, _) => (
                "renamed, content unchanged",
                format!("{from} -> {}", f.path),
            ),
            (None, Status::Untracked, true) => ("new empty file", f.path.clone()),
            (None, Status::Deleted, false) => ("deleted empty file", f.path.clone()),
            _ => return None,
        };
        f.hunks.push(Hunk::placeholder(header, text));
    }
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::BODY;
    use crate::diff::*;
    use crate::testutil::{self, git};

    #[test]
    fn staged_and_range_sources() {
        let dir = testutil::repo("sources");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c1"]);
        // Commit 2: modify a, delete gone, add b.
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::remove_file(dir.join("gone.txt")).unwrap();
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "c2"]);
        // Staged change, plus an unstaged one that --staged must not show.
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();

        let staged = load(&dir, &git::Source::Staged, None).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].new.concat(), "one\ntwo\nthree\n");

        let range = git::parse_range(&dir, "HEAD~1..").unwrap();
        let files = load(&dir, &range, None).unwrap();
        let got: Vec<(&str, Status)> = files.iter().map(|f| (f.path.as_str(), f.status)).collect();
        assert_eq!(
            got,
            [
                ("a.txt", Status::Modified),
                ("b.txt", Status::Untracked),
                ("gone.txt", Status::Deleted)
            ]
        );
        assert_eq!(files[0].old.concat(), "one\n");
        assert_eq!(files[0].new.concat(), "one\ntwo\n");
        assert!(files[2].new.is_empty() && files[2].old.concat() == "bye\n");

        // A...B starts from the merge base: a branch off c1 compared with main.
        git(&dir, &["branch", "side", "HEAD~1"]);
        let tri = git::parse_range(&dir, "side...main").unwrap();
        assert_eq!(load(&dir, &tri, None).unwrap().len(), 3);
        assert!(git::parse_range(&dir, "nope..").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approboignore_leaves_files_out() {
        let dir = testutil::repo("approboignore");
        std::fs::write(dir.join("keep.rs"), "one\n").unwrap();
        std::fs::write(dir.join("gen.lock"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("keep.rs"), "two\n").unwrap();
        std::fs::write(dir.join("gen.lock"), "two\n").unwrap();
        std::fs::create_dir_all(dir.join("snap")).unwrap();
        std::fs::write(dir.join("snap/a.snap"), "new\n").unwrap();
        std::fs::write(dir.join(".approboignore"), "*.lock\nsnap/\n").unwrap();
        // A nested file leaves out paths relative to its own directory.
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/.approboignore"), "/gen.txt\n").unwrap();
        std::fs::write(dir.join("sub/gen.txt"), "new\n").unwrap();
        std::fs::write(dir.join("gen.txt"), "new\n").unwrap();

        let paths = |source: &git::Source| -> Vec<String> {
            let mut p: Vec<_> = load(&dir, source, None)
                .unwrap()
                .into_iter()
                .map(|f| f.path)
                .collect();
            p.sort();
            p
        };
        assert_eq!(
            paths(&git::Source::Worktree),
            [".approboignore", "gen.txt", "keep.rs", "sub/.approboignore"]
        );
        // The worktree's file applies to commits too.
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "two"]);
        let range = git::parse_range(&dir, "HEAD~1..HEAD").unwrap();
        assert_eq!(
            paths(&range),
            [".approboignore", "gen.txt", "keep.rs", "sub/.approboignore"]
        );
    }

    #[test]
    fn renames_are_paired_and_applied() {
        let dir = testutil::repo("rename");
        std::fs::write(dir.join("old.txt"), BODY).unwrap();
        std::fs::write(dir.join("other.txt"), "unrelated\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        // Moved with one line changed, and an unrelated new file.
        std::fs::remove_file(dir.join("old.txt")).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/new.txt"), BODY.replace("four", "FOUR")).unwrap();
        std::fs::write(dir.join("fresh.txt"), "hello\n").unwrap();

        let files = load(&dir, &git::Source::Worktree, None).unwrap();
        let got: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.status, f.old_path.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("fresh.txt", Status::Untracked, None),
                ("sub/new.txt", Status::Renamed, Some("old.txt"))
            ]
        );
        assert_eq!(files[1].hunks.len(), 1);
        let m = {
            let mut f = load(&dir, &git::Source::Worktree, None).unwrap();
            f[1].hunks[0].decision = Decision::Comment;
            f[1].hunks[0].note = "ok".into();
            feedback(&f, "", &git::Source::Worktree).unwrap()
        };
        assert!(
            m.contains("### `sub/new.txt` (renamed from `old.txt`)"),
            "{m}"
        );

        // Approving approves the move.
        let mut files = load(&dir, &git::Source::Worktree, None).unwrap();
        files[1].hunks[0].decision = Decision::Approve;
        apply(&dir, &files).unwrap();
        use crate::base::tests::blob;
        assert_eq!(blob(&dir, "old.txt"), None);
        assert_eq!(
            blob(&dir, "sub/new.txt").unwrap(),
            BODY.replace("four", "FOUR")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unchanged_binary_gets_no_content_hunk() {
        use std::os::unix::fs::PermissionsExt;
        let dir = testutil::repo("binary-unchanged");
        std::fs::write(dir.join("img.bin"), b"a\0b").unwrap();
        std::fs::write(dir.join("b.bin"), b"x\0y").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        // Made executable, content untouched; and moved, content untouched.
        let p = dir.join("img.bin");
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&p, perm).unwrap();
        std::fs::rename(dir.join("b.bin"), dir.join("c.bin")).unwrap();

        let files = load(&dir, &git::Source::Worktree, None).unwrap();
        let headers = |path: &str| -> Vec<String> {
            let f = files.iter().find(|f| f.path == path).unwrap();
            f.hunks.iter().map(|h| h.header.clone()).collect()
        };
        assert_eq!(headers("img.bin"), [MODE_CHANGED]);
        assert_eq!(headers("c.bin"), ["renamed, content unchanged"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_binary_hunk_describes_the_file() {
        let png = |w: u8, h: u8| {
            let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0".to_vec();
            b.extend([w, 0, 0, 0, h, 8, 6, 0, 0, 0]);
            b
        };
        let dir = testutil::repo("binary-summary");
        std::fs::write(dir.join("logo.png"), png(16, 16)).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("logo.png"), png(32, 16)).unwrap();

        let files = load(&dir, &git::Source::Worktree, None).unwrap();
        let h = &files[0].hunks[0];
        assert_eq!(h.header, BINARY);
        assert_eq!(
            h.lines[0].text,
            "PNG image, 16x16 -> 32x16, 29 bytes -> 29 bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Linux file systems allow file names that aren't UTF-8; others don't.
    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_file_names_dont_break_the_review() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = testutil::repo("non-utf8-names");
        let bad = dir.join(OsStr::from_bytes(b"bad\xff.txt"));
        std::fs::write(&bad, "one\n").unwrap();
        std::fs::write(dir.join("ok.txt"), "ok\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        // A tracked file with such a name, edited, plus a normal edit.
        std::fs::write(&bad, "two\n").unwrap();
        std::fs::write(dir.join("ok.txt"), "OK\n").unwrap();
        let files = load(&dir, &git::Source::Worktree, None);
        let files = files.expect("the review still opens");
        assert!(files.iter().any(|f| f.path == "ok.txt"));
        let _ = std::fs::remove_dir_all(&dir);

        // A new file with such a name isn't shown as a deleted empty file.
        let dir = testutil::repo("non-utf8-new");
        std::fs::write(dir.join("ok.txt"), "ok\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join(OsStr::from_bytes(b"new\xfe.txt")), "hello\n").unwrap();
        let files = load(&dir, &git::Source::Worktree, None).unwrap();
        for f in &files {
            let headers: Vec<&str> = f.hunks.iter().map(|h| h.header.as_str()).collect();
            assert!(
                !headers.contains(&"deleted empty file"),
                "{}: {headers:?}",
                f.path
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renames_in_commit_ranges() {
        let dir = testutil::repo("rename-range");
        std::fs::write(dir.join("a.txt"), BODY).unwrap();
        std::fs::write(dir.join("b.txt"), "something else entirely\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c1"]);
        git(&dir, &["mv", "a.txt", "c.txt"]);
        git(&dir, &["rm", "-q", "b.txt"]);
        std::fs::write(dir.join("d.txt"), "a brand new file\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c2"]);
        let range = git::parse_range(&dir, "HEAD~1..").unwrap();
        let files = load(&dir, &range, None).unwrap();
        let got: Vec<_> = files.iter().map(|f| (f.path.as_str(), f.status)).collect();
        // Dissimilar files aren't paired.
        assert_eq!(
            got,
            [
                ("b.txt", Status::Deleted),
                ("c.txt", Status::Renamed),
                ("d.txt", Status::Untracked)
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Files deleted between listing the changes and reading them (an agent's
    /// temporary files during a watch refresh): a modified file is deleted, and a
    /// new one is nothing at all rather than a "deleted empty file".
    #[test]
    fn files_gone_after_listing_are_deleted_or_left_out() {
        let dir = testutil::repo("load-vanished");
        std::fs::write(dir.join("kept.txt"), "k\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("kept.txt"), "changed\n").unwrap();
        std::fs::write(dir.join("tmp.txt"), "temp\n").unwrap();
        let base = crate::base::load(&dir).unwrap();
        let changed = base.changed(&dir).unwrap();
        assert_eq!(changed.len(), 2);
        std::fs::remove_file(dir.join("kept.txt")).unwrap();
        std::fs::remove_file(dir.join("tmp.txt")).unwrap();
        let files = load_inner(&dir, &git::Source::Worktree, Some(base), changed, None).unwrap();
        let got: Vec<_> = files.iter().map(|f| (f.path.as_str(), f.status)).collect();
        assert_eq!(got, [("kept.txt", Status::Deleted)]);
        assert!(!files[0].new_exists);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn neither_side_existing_is_no_diff() {
        let none = build(Versions {
            path: "x".into(),
            old_path: None,
            status: Status::Untracked,
            mode: Mode::Regular,
            old_mode: None,
            old: Vec::new(),
            new: None,
        });
        assert!(none.is_none());
    }

    #[test]
    fn vanished_or_dir_replaced_files_mid_scan_do_not_abort_load() {
        let dir = testutil::repo("load-mid-scan");
        std::fs::write(dir.join(".gitattributes"), "crlf.txt text eol=lf\n").unwrap();
        std::fs::write(dir.join("crlf.txt"), "one\n").unwrap();
        std::fs::write(dir.join("vanished.txt"), "old-v\n").unwrap();
        std::fs::write(dir.join("replaced_dir.txt"), "old-d\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);

        std::fs::write(dir.join("crlf.txt"), "one\r\ntwo\r\n").unwrap();
        let old_items = git::items(
            &dir,
            Rev::Tree("HEAD"),
            &["crlf.txt", "vanished.txt", "replaced_dir.txt"],
        )
        .unwrap();

        // Simulate files vanishing or turning into directories after `wanted`
        // was built (i.e., right before `stored_forms` and `fs::read`).
        std::fs::remove_file(dir.join("vanished.txt")).unwrap();
        std::fs::remove_file(dir.join("replaced_dir.txt")).unwrap();
        std::fs::create_dir(dir.join("replaced_dir.txt")).unwrap();
        std::fs::create_dir(dir.join("untracked_dir")).unwrap();

        // `stored_forms` falls back per-path and preserves converted bytes for surviving files.
        let forms = stored_forms(
            &dir,
            &[
                "crlf.txt",
                "vanished.txt",
                "replaced_dir.txt",
                "missing_untracked.txt",
            ],
        )
        .unwrap();
        assert_eq!(
            forms.get("crlf.txt").map(Vec::as_slice),
            Some(&b"one\ntwo\n"[..])
        );

        let wanted = vec![
            Wanted {
                entry: git::Entry {
                    path: "crlf.txt".into(),
                    status: Status::Modified,
                },
                mode: Mode::Regular,
                old_mode: Some(Mode::Regular),
                old_oid: Some(old_items["crlf.txt"].oid.as_str()),
                new: Some(New::Disk),
            },
            Wanted {
                entry: git::Entry {
                    path: "vanished.txt".into(),
                    status: Status::Modified,
                },
                mode: Mode::Regular,
                old_mode: Some(Mode::Regular),
                old_oid: Some(old_items["vanished.txt"].oid.as_str()),
                new: Some(New::Disk),
            },
            Wanted {
                entry: git::Entry {
                    path: "replaced_dir.txt".into(),
                    status: Status::Modified,
                },
                mode: Mode::Regular,
                old_mode: Some(Mode::Regular),
                old_oid: Some(old_items["replaced_dir.txt"].oid.as_str()),
                new: Some(New::Disk),
            },
            Wanted {
                entry: git::Entry {
                    path: "missing_untracked.txt".into(),
                    status: Status::Untracked,
                },
                mode: Mode::Regular,
                old_mode: None,
                old_oid: None,
                new: Some(New::Disk),
            },
            Wanted {
                entry: git::Entry {
                    path: "untracked_dir".into(),
                    status: Status::Untracked,
                },
                mode: Mode::Regular,
                old_mode: None,
                old_oid: None,
                new: Some(New::Disk),
            },
        ];
        let files = load_wanted(&dir, wanted).unwrap();
        let got: Vec<(&str, Status, bool)> = files
            .iter()
            .map(|f| (f.path.as_str(), f.status, f.new_exists))
            .collect();
        assert_eq!(
            got,
            [
                ("crlf.txt", Status::Modified, true),
                ("replaced_dir.txt", Status::Deleted, false),
                ("vanished.txt", Status::Deleted, false),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
