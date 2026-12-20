// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening a changed file in the app the system picks for it (`O`): an image in
//! the image viewer, a PDF in the PDF reader. The new version opens from the
//! working tree when it's the same there; anything else, the original version
//! included, is written to a temporary file first.

use crate::diff::FileDiff;
use crate::git::{Source, Status};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Open file `f` of the review of `repo` in the system's default app: its new
/// version, or the `original` one. A deleted file opens its original. Returns
/// what to tell the reviewer.
pub fn open(repo: &Path, source: &Source, f: &FileDiff, original: bool) -> Result<String, String> {
    let (path, what) = target(repo, source, f, original)?;
    let argv = opener(&path)?;
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    crate::nav::spawn_detached(cmd).map_err(|e| format!("could not launch `{}`: {e}", argv[0]))?;
    Ok(format!("Opened {what} in the default app."))
}

/// [`open`] the file of the selected hunk.
pub fn open_selected(
    repo: &Path,
    r: &crate::review::Review,
    original: bool,
) -> Result<String, String> {
    let (fi, _) = r.sel_pair().ok_or("No file selected to open.")?;
    open(repo, &r.source, &r.files[fi], original)
}

/// The file to hand to the opener for `f`, and how to name it to the reviewer.
fn target(
    repo: &Path,
    source: &Source,
    f: &FileDiff,
    original: bool,
) -> Result<(PathBuf, String), String> {
    if matches!(source, Source::Patch { .. }) {
        return Err(format!(
            "A patch holds only the changed lines, so {} can't be opened from it.",
            f.path
        ));
    }
    if original || !f.new_exists {
        if f.status == Status::Untracked && f.old_bytes.is_empty() {
            return Err(format!("{} is new, so it has no original version.", f.path));
        }
        let name = f.old_path.as_deref().unwrap_or(&f.path);
        let what = if f.new_exists {
            format!("the original {name}")
        } else {
            format!("{name} (deleted, so its original)")
        };
        return Ok((temp_copy(name, &f.old_bytes)?, what));
    }
    let abs = repo.join(&f.path);
    if std::fs::read(&abs).is_ok_and(|b| b == f.new_bytes) {
        return Ok((abs, f.path.clone()));
    }
    Ok((temp_copy(&f.path, &f.new_bytes)?, f.path.clone()))
}

/// `bytes` saved under the file name of `path`, in a folder of the system's
/// temporary directory named for the content. The files stay after approbo quits,
/// since the app opening one may still be reading it; the same content reuses the
/// same file.
fn temp_copy(path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    let dir = std::env::temp_dir()
        .join("approbo-open")
        .join(format!("{:016x}", h.finish()));
    let name = Path::new(path)
        .file_name()
        .ok_or_else(|| format!("{path} has no file name"))?;
    let file = dir.join(name);
    let fail = |e: std::io::Error| format!("could not write a copy of {path}: {e}");
    if std::fs::read(&file).ok().as_deref() != Some(bytes) {
        std::fs::create_dir_all(&dir).map_err(fail)?;
        std::fs::write(&file, bytes).map_err(fail)?;
    }
    Ok(file)
}

/// The command that opens `path` in its default app.
fn opener(path: &Path) -> Result<Vec<String>, String> {
    let p = path.display().to_string();
    if cfg!(target_os = "macos") {
        return Ok(vec!["open".into(), p]);
    }
    if cfg!(windows) {
        return Ok(vec!["explorer".into(), p]);
    }
    if !is_wsl() {
        return Ok(vec!["xdg-open".into(), p]);
    }
    // Under WSL the Windows side opens it: `wslview` when it's installed, else
    // Explorer with the path as Windows sees it.
    if on_path("wslview") {
        return Ok(vec!["wslview".into(), p]);
    }
    let out = Command::new("wslpath")
        .arg("-w")
        .arg(path)
        .output()
        .map_err(|e| format!("could not run `wslpath`: {e}"))?;
    let win = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || win.is_empty() {
        return Err(format!("`wslpath` couldn't convert {p} to a Windows path"));
    }
    Ok(vec!["explorer.exe".into(), win])
}

fn is_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
        || Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists()
}

pub(crate) fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Mode;

    fn test_file(path: &str, old: &[u8], new: &[u8]) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
            old_mode: None,
            binary: true,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            old: Vec::new(),
            new: Vec::new(),
            hunks: Vec::new(),
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
        }
    }

    fn worktree() -> Source {
        Source::Worktree
    }

    #[test]
    fn new_version_opens_from_the_working_tree_when_it_matches() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), b"\0new").unwrap();
        let f = test_file("a.bin", b"\0old", b"\0new");
        let (p, what) = target(dir.path(), &worktree(), &f, false).unwrap();
        assert_eq!(p, dir.path().join("a.bin"));
        assert_eq!(what, "a.bin");

        // Changed on disk since: the copy approbo has is what opens.
        std::fs::write(dir.path().join("a.bin"), b"\0newer").unwrap();
        let (p, _) = target(dir.path(), &worktree(), &f, false).unwrap();
        assert_ne!(p, dir.path().join("a.bin"));
        assert_eq!(p.file_name().unwrap(), "a.bin");
        assert_eq!(std::fs::read(&p).unwrap(), b"\0new");
    }

    #[test]
    fn original_and_deleted_files_open_a_copy_of_the_old_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let f = test_file("img/logo.png", b"\0old", b"\0new");
        let (p, what) = target(dir.path(), &worktree(), &f, true).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"\0old");
        assert_eq!(p.file_name().unwrap(), "logo.png");
        assert_eq!(what, "the original img/logo.png");

        let mut gone = test_file("logo.png", b"\0old", b"");
        gone.new_exists = false;
        gone.status = Status::Deleted;
        let (p, what) = target(dir.path(), &worktree(), &gone, false).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"\0old");
        assert_eq!(what, "logo.png (deleted, so its original)");
    }

    #[test]
    fn refuses_what_it_has_no_bytes_for() {
        let dir = tempfile::tempdir().unwrap();
        let mut added = test_file("new.png", b"", b"\0new");
        added.status = Status::Untracked;
        let e = target(dir.path(), &worktree(), &added, true).unwrap_err();
        assert_eq!(e, "new.png is new, so it has no original version.");

        let f = test_file("a.bin", b"\0old", b"\0new");
        let patch = Source::Patch {
            label: "x.patch".into(),
        };
        assert!(target(dir.path(), &patch, &f, false).is_err());
    }
}
