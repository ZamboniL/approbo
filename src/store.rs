// SPDX-License-Identifier: GPL-3.0-or-later
//! Where approbo keeps its state: `.git/approbo` in the repository, written so a
//! reader never sees half a file.

use crate::git;
use std::path::{Path, PathBuf};

/// `.git/approbo` (or the worktree's own git dir's). `None` outside a repository.
pub fn dir(repo: &Path) -> Option<PathBuf> {
    Some(git::git_dir(repo)?.join("approbo"))
}

/// Write `contents` to `path` through a temporary file and a rename, so a crash or
/// a concurrent reader never sees it half written. Creates the parent directory.
pub fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write;
    let parent = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => {
            std::fs::create_dir_all(d)?;
            d
        }
        _ => Path::new("."),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(contents.as_ref())?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;

    #[test]
    fn writes_whole_files_and_creates_directories() {
        let dir = testutil::temp_dir("store");
        let p = dir.join("a/b/c.json");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        // Nothing left behind but the file itself.
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
