// SPDX-License-Identifier: GPL-3.0-or-later
//! `.approboignore`: files a review leaves out, in `.gitignore`'s syntax.
//!
//! Like `.gitignore`, the file can sit in any directory of the repository, and
//! its patterns match paths relative to that directory. Each line is a pattern:
//! `#` starts a comment, `!` re-includes, a trailing `/` matches only directories,
//! a `/` at the start or in the middle anchors the pattern to the file's
//! directory, `*` and `?` stay within one path component and `**` crosses them.
//! The file closest to a path decides, and within a file the last matching
//! pattern does. A file under an ignored directory stays ignored, even when a
//! later `!` pattern names it, as in git.

use globset::{GlobBuilder, GlobMatcher};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The file's name, in the repository's root or any directory below it.
pub const FILE: &str = ".approboignore";

struct Rule {
    glob: GlobMatcher,
    negate: bool,
    dir_only: bool,
}

/// One repository's `.approboignore` files, read as the paths asked about need
/// them. Ignores nothing when there are none.
#[derive(Default)]
pub struct Ignore {
    /// Where to read the files from; `None` reads none beyond those given.
    repo: Option<PathBuf>,
    /// Each directory's rules, by repo-relative path (`""` for the root).
    dirs: HashMap<String, Vec<Rule>>,
}

impl Ignore {
    /// The `.approboignore` files of `repo`'s working tree. A missing or unreadable
    /// file ignores nothing.
    pub fn load(repo: &Path) -> Ignore {
        Ignore {
            repo: Some(repo.to_path_buf()),
            dirs: HashMap::new(),
        }
    }

    /// The rules in `text`, as the root's only file. A pattern that doesn't
    /// compile is skipped.
    #[cfg(test)]
    fn parse(text: &str) -> Ignore {
        Ignore {
            repo: None,
            dirs: HashMap::from([(String::new(), parse(text))]),
        }
    }

    /// The rules of directory `dir`'s file, read on first use.
    fn rules(&mut self, dir: &str) -> &[Rule] {
        let repo = self.repo.as_deref();
        self.dirs.entry(dir.to_owned()).or_insert_with(|| {
            repo.and_then(|r| std::fs::read_to_string(r.join(dir).join(FILE)).ok())
                .map(|t| parse(&t))
                .unwrap_or_default()
        })
    }

    /// Whether `path` (repo-relative, `/`-separated) is left out of the review.
    pub fn ignores(&mut self, path: &str) -> bool {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        for end in 1..=parts.len() {
            let is_dir = end < parts.len();
            // The closest file with a matching pattern decides.
            let hit = (0..end).rev().find_map(|k| {
                let rel = parts[k..end].join("/");
                self.rules(&parts[..k].join("/"))
                    .iter()
                    .rev()
                    .find(|r| (is_dir || !r.dir_only) && r.glob.is_match(&rel))
                    .map(|r| r.negate)
            });
            if hit == Some(false) {
                return true;
            }
        }
        false
    }
}

/// The rules in one file's text.
fn parse(text: &str) -> Vec<Rule> {
    text.lines().filter_map(rule).collect()
}

fn rule(line: &str) -> Option<Rule> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.starts_with('#') {
        return None;
    }
    let line = trim_trailing_spaces(line);
    let (negate, line) = match line.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    // `\#` and `\!` stand for a literal first character.
    let line = match line.strip_prefix('\\') {
        Some(rest) if rest.starts_with(['#', '!']) => rest,
        _ => line,
    };
    let (dir_only, line) = match line.strip_suffix('/') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    if line.is_empty() {
        return None;
    }
    let anchored = line.contains('/');
    let line = line.strip_prefix('/').unwrap_or(line);
    let pattern = if anchored {
        line.to_owned()
    } else {
        format!("**/{line}")
    };
    let glob = GlobBuilder::new(&pattern)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .ok()?
        .compile_matcher();
    Some(Rule {
        glob,
        negate,
        dir_only,
    })
}

/// Drop trailing spaces unless escaped with a backslash, as git does.
fn trim_trailing_spaces(line: &str) -> &str {
    let mut end = line.len();
    while line[..end].ends_with(' ') && !line[..end - 1].ends_with('\\') {
        end -= 1;
    }
    &line[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ignores(text: &str, path: &str) -> bool {
        Ignore::parse(text).ignores(path)
    }

    #[test]
    fn unanchored_patterns_match_at_any_depth() {
        assert!(ignores("*.lock\n", "Cargo.lock"));
        assert!(ignores("*.lock\n", "web/pnpm.lock"));
        assert!(!ignores("*.lock\n", "src/lock.rs"));
        // `*` doesn't cross a `/`.
        assert!(!ignores("foo*bar\n", "foo/bar"));
        assert!(ignores("foo*bar\n", "x/foo-bar"));
    }

    #[test]
    fn anchored_patterns_match_from_the_root() {
        assert!(ignores("/dist\n", "dist/app.js"));
        assert!(!ignores("/dist\n", "web/dist/app.js"));
        assert!(ignores("docs/gen\n", "docs/gen/a.md"));
        assert!(!ignores("docs/gen\n", "x/docs/gen/a.md"));
        assert!(ignores("a/**/b.txt\n", "a/x/y/b.txt"));
        assert!(ignores("a/**/b.txt\n", "a/b.txt"));
    }

    #[test]
    fn directory_patterns_match_only_directories() {
        assert!(ignores("snapshots/\n", "tests/snapshots/a.snap"));
        assert!(!ignores("snapshots/\n", "snapshots"));
        assert!(ignores("snapshots\n", "snapshots"));
    }

    #[test]
    fn negation_and_comments() {
        let text = "# generated\n*.json\n!package.json\n";
        assert!(ignores(text, "data/a.json"));
        assert!(!ignores(text, "package.json"));
        assert!(!ignores(text, "# generated"));
        // A file under an ignored directory can't be re-included.
        assert!(ignores("vendor/\n!vendor/keep.rs\n", "vendor/keep.rs"));
        assert!(!ignores("vendor/*\n!vendor/keep.rs\n", "vendor/keep.rs"));
        assert!(ignores("\\#x\n", "#x"));
        assert!(ignores("\\!x\n", "!x"));
    }

    #[test]
    fn blank_lines_crlf_and_trailing_spaces() {
        let mut ig = Ignore::parse("\r\n  \n*.log  \r\n");
        assert!(ig.ignores("a.log"));
        assert!(!ig.ignores("a.rs"));
        assert!(ignores("a\\ \n", "a "));
        assert!(!Ignore::default().ignores("anything"));
    }

    #[test]
    fn nested_files_match_relative_to_their_directory() {
        let dir = crate::testutil::temp_dir("approboignore-nested");
        let write = |path: &str, text: &str| {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        write(".approboignore", "*.log\n");
        write("web/.approboignore", "/dist/\n*.snap\n!keep.log\n");
        write("web/app/.approboignore", "!*.snap\n");
        let mut ig = Ignore::load(&dir);
        // The nested file's patterns are relative to its directory.
        assert!(ig.ignores("web/dist/a.js"));
        assert!(!ig.ignores("dist/a.js"));
        assert!(!ig.ignores("web/app/dist/a.js"));
        assert!(ig.ignores("web/x/a.snap"));
        assert!(!ig.ignores("a.snap"));
        // The closest file decides.
        assert!(!ig.ignores("web/app/a.snap"));
        assert!(!ig.ignores("web/keep.log"));
        assert!(ig.ignores("web/other.log"));
        assert!(ig.ignores("a.log"));
    }
}
