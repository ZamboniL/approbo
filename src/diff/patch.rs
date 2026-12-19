// SPDX-License-Identifier: GPL-3.0-or-later
//! Reviews of a diff that isn't read from git directly: a patch file, `git diff`
//! piped in (pager mode), `jj diff --git`, a GitHub pull request's patch, or two
//! files compared by `git difftool`.
//!
//! A patch only holds the changed lines and a little context. When it names the
//! old blob (`index abc123..def456`) and the repository has it, approbo reads the
//! whole old file and applies the patch to it, so the review has full files: the
//! full-file view works and highlighting starts from line 1. Otherwise each file is
//! rebuilt from the patch alone, with the lines it doesn't show left blank.

use super::load::{Versions, build};
use super::{FileDiff, Hunk};
use crate::git::{self, Mode, Status};
use std::path::Path;

/// One file in a patch, as parsed.
#[derive(Default, Debug)]
struct PFile {
    old_path: Option<String>,
    new_path: Option<String>,
    old_oid: Option<String>,
    mode: Option<Mode>,
    /// The mode before the change, from `old mode`, `deleted file mode` or the
    /// `index` line.
    old_mode: Option<Mode>,
    created: bool,
    /// A copy (`copy from`/`copy to`): `old_path` is the source, which stays.
    copied: bool,
    /// Which commit of a `git log -p` or patch series it's in, counted from 0.
    section: usize,
    deleted: bool,
    binary: bool,
    hunks: Vec<PHunk>,
}

#[derive(Debug)]
struct PHunk {
    old_start: usize,
    /// (' ' | '-' | '+', text with its line ending).
    lines: Vec<(char, String)>,
}

/// Remove terminal escape sequences (`git diff` piped to a pager is colored,
/// and tools like `delta` may emit OSC 8 hyperlinks).
pub fn strip_ansi(s: &str) -> String {
    struct Strip<'a>(&'a mut String);
    impl anstyle_parse::Perform for Strip<'_> {
        fn print(&mut self, c: char) {
            self.0.push(c);
        }
        fn execute(&mut self, byte: u8) {
            self.0.push(byte as char);
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut parser = anstyle_parse::Parser::<anstyle_parse::DefaultCharAccumulator>::new();
    let mut sink = Strip(&mut out);
    for b in s.bytes() {
        parser.advance(&mut sink, b);
    }
    out
}

/// Incremental line-by-line diff detector, avoiding O(N^2) re-decoding and
/// ANSI-stripping when input arrives in small chunks.
#[derive(Default)]
pub struct DiffSniffer {
    scanned: usize,
    header: bool,
    found: bool,
}

impl DiffSniffer {
    fn check_line(&mut self, raw: &[u8]) {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        let text = String::from_utf8_lossy(raw);
        let line = strip_ansi(&text);
        if line.starts_with("diff --git ") || line.starts_with("--- ") || line.starts_with("+++ ") {
            self.header = true;
        } else if self.header && (line.starts_with("@@ ") || line.starts_with("Binary files ")) {
            self.found = true;
        }
    }

    /// Scan any newly completed `\n`-terminated lines in `buf`.
    pub fn feed(&mut self, buf: &[u8]) -> bool {
        while !self.found {
            let Some(rel_nl) = buf[self.scanned..].iter().position(|&b| b == b'\n') else {
                break;
            };
            let line = &buf[self.scanned..self.scanned + rel_nl];
            self.scanned += rel_nl + 1;
            self.check_line(line);
        }
        self.found
    }

    /// Scan all remaining bytes in `buf` (including a final line without `\n`).
    pub fn finish(&mut self, buf: &[u8]) -> bool {
        self.feed(buf);
        if !self.found && self.scanned < buf.len() {
            self.check_line(&buf[self.scanned..]);
        }
        self.found
    }
}

/// Whether `text` looks like a diff (it has a file header and a hunk, or a binary
/// file line).
#[cfg(test)]
pub fn looks_like_diff(text: &str) -> bool {
    let mut s = DiffSniffer::default();
    s.finish(text.as_bytes())
}

/// `a/src/x.rs` -> `src/x.rs`; `/dev/null` -> None. Handles git's quoted paths.
fn clean_path(raw: &str) -> Option<String> {
    let raw = raw.split('\t').next().unwrap_or(raw).trim_end();
    let p = unquote(raw);
    if p == "/dev/null" {
        return None;
    }
    let p = p
        .strip_prefix("a/")
        .or_else(|| p.strip_prefix("b/"))
        .unwrap_or(&p)
        .to_owned();
    Some(p)
}

/// Undo git's C-style quoting of unusual paths: `"a/caf\303\251.txt"`.
fn unquote(s: &str) -> String {
    let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return s.to_owned();
    };
    let mut bytes = Vec::new();
    let mut it = inner.bytes().peekable();
    while let Some(b) = it.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        match it.next() {
            Some(b'n') => bytes.push(b'\n'),
            Some(b't') => bytes.push(b'\t'),
            Some(d @ b'0'..=b'7') => {
                let mut v = u32::from(d - b'0');
                for _ in 0..2 {
                    if let Some(&n @ b'0'..=b'7') = it.peek() {
                        v = v * 8 + u32::from(n - b'0');
                        it.next();
                    }
                }
                bytes.push(v as u8);
            }
            Some(o) => bytes.push(o),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The two paths of `diff --git a/x b/y`, when they can be told apart. Either can
/// be quoted (git quotes each path that needs it on its own).
fn git_header_paths(rest: &str) -> (Option<String>, Option<String>) {
    let split = if rest.starts_with('"') {
        // Split after the first path's closing quote, the first one not escaped.
        quoted_len(rest).and_then(|end| Some((&rest[..end], rest[end..].strip_prefix(' ')?)))
    } else {
        same_halves(rest)
            .or_else(|| {
                // An unquoted path and a quoted one. Inside quotes, a `"` always
                // follows a backslash, so the last ` "` opens the second path.
                let i = rest.ends_with('"').then(|| rest.rfind(" \""))??;
                Some((&rest[..i], &rest[i + 1..]))
            })
            .or_else(|| rest.find(" b/").map(|i| (&rest[..i], &rest[i + 1..])))
    };
    match split {
        Some((a, b)) => (clean_path(a), clean_path(b.trim())),
        None => (None, None),
    }
}

/// The length of the quoted path `s` starts with, both quotes included.
fn quoted_len(s: &str) -> Option<usize> {
    let mut bytes = s.bytes().enumerate().skip(1);
    while let Some((i, b)) = bytes.next() {
        match b {
            b'\\' => {
                bytes.next();
            }
            b'"' => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// "a/P b/P": two unquoted halves, the same P but for the prefix (not renamed).
fn same_halves(rest: &str) -> Option<(&str, &str)> {
    let n = rest.len();
    // The middle byte is a space (ASCII), so both halves are whole UTF-8.
    if n % 2 == 1 && rest.as_bytes()[n / 2] == b' ' {
        let (a, b) = (&rest[..n / 2], &rest[n / 2 + 1..]);
        if a.get(2..) == b.get(2..) {
            return Some((a, b));
        }
    }
    None
}

/// "@@ -12,5 +12,7 @@ fn x" -> (12, 5, 7): where the hunk starts in the old file,
/// and how many old and new lines it has (1 when the count is left out).
fn hunk_header(line: &str) -> Option<(usize, usize, usize)> {
    let mut parts = line.split_whitespace().skip(1);
    let range = |s: &str| -> Option<(usize, usize)> {
        let mut it = s.splitn(2, ',');
        let start = it.next()?.parse().ok()?;
        let count = match it.next() {
            Some(c) => c.parse().ok()?,
            None => 1,
        };
        Some((start, count))
    };
    let (old_start, old_count) = range(parts.next()?.strip_prefix('-')?)?;
    let (_, new_count) = range(parts.next()?.strip_prefix('+')?)?;
    Some((old_start, old_count, new_count))
}

fn parse(text: &str) -> Vec<PFile> {
    let mut files: Vec<PFile> = Vec::new();
    let mut cur: Option<PFile> = None;
    // Old and new lines still to come in the current hunk, from its header. A hunk
    // ends when both are used up, so whatever follows it (the next file, a blank
    // line and the next commit in `git log -p`) is never taken for its lines.
    let mut left: Option<(usize, usize)> = None;
    let mut section = 0;
    let flush = |cur: &mut Option<PFile>, files: &mut Vec<PFile>| {
        if let Some(f) = cur.take()
            && (f.old_path.is_some() || f.new_path.is_some())
        {
            files.push(f);
        }
    };
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\n', '\r']);
        if let Some((old, new)) = left {
            let f = cur.as_mut().expect("a hunk is inside a file");
            let h = f.hunks.last_mut().expect("in a hunk");
            let c = match line.chars().next() {
                Some(c @ (' ' | '-' | '+')) => Some(c),
                // An empty context line whose leading space was stripped.
                None => Some(' '),
                _ => None,
            };
            let fits = match c {
                Some(' ') => old > 0 && new > 0,
                Some('-') => old > 0,
                Some('+') => new > 0,
                _ => false,
            };
            if let (Some(c), true) = (c, fits) {
                let body = if line.is_empty() {
                    raw.to_owned()
                } else {
                    raw[1..].to_owned()
                };
                h.lines.push((c, body));
                let (old, new) = match c {
                    ' ' => (old - 1, new - 1),
                    '-' => (old - 1, new),
                    _ => (old, new - 1),
                };
                left = (old > 0 || new > 0).then_some((old, new));
                continue;
            }
            if !line.starts_with('\\') {
                // The hunk is shorter than its header said: take it as it is.
                left = None;
            }
        }
        if line.starts_with('\\') {
            // "\ No newline at end of file": the line before has no newline.
            if let Some((_, t)) = cur
                .as_mut()
                .and_then(|f| f.hunks.last_mut())
                .and_then(|h| h.lines.last_mut())
            {
                let trimmed = t.trim_end_matches(['\n', '\r']).len();
                t.truncate(trimmed);
            }
            continue;
        }
        if line.starts_with("commit ") || line.starts_with("From ") {
            // The next commit of `git log -p`, or the next mail of a patch series.
            flush(&mut cur, &mut files);
            section += 1;
            continue;
        }
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut cur, &mut files);
            let (a, b) = git_header_paths(rest);
            cur = Some(PFile {
                old_path: a,
                new_path: b,
                section,
                ..PFile::default()
            });
        } else if let Some(rest) = line.strip_prefix("--- ") {
            if cur.as_ref().is_none_or(|f| !f.hunks.is_empty()) {
                flush(&mut cur, &mut files);
                cur = Some(PFile {
                    section,
                    ..PFile::default()
                });
            }
            let f = cur.as_mut().expect("just set");
            match clean_path(rest) {
                Some(p) => f.old_path = Some(p),
                None => f.created = true,
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            if let Some(f) = cur.as_mut() {
                match clean_path(rest) {
                    Some(p) => f.new_path = Some(p),
                    None => f.deleted = true,
                }
            }
        } else if line.starts_with("@@ ") {
            let Some(f) = cur.as_mut() else { continue };
            if let Some((o, old, new)) = hunk_header(line) {
                f.hunks.push(PHunk {
                    old_start: o,
                    lines: Vec::new(),
                });
                left = (old > 0 || new > 0).then_some((old, new));
            }
        } else if let Some(f) = cur.as_mut() {
            if let Some(m) = line
                .strip_prefix("new file mode ")
                .or_else(|| line.strip_prefix("new mode "))
            {
                f.mode = Mode::parse(m.trim());
                f.created |= line.starts_with("new file");
            } else if let Some(m) = line.strip_prefix("old mode ") {
                f.old_mode = Mode::parse(m.trim());
            } else if let Some(m) = line.strip_prefix("deleted file mode ") {
                f.deleted = true;
                f.mode = Mode::parse(m.trim());
                f.old_mode = f.mode;
            } else if let Some(p) = line.strip_prefix("copy from ") {
                f.old_path = Some(unquote(p));
                f.copied = true;
            } else if let Some(p) = line.strip_prefix("copy to ") {
                f.new_path = Some(unquote(p));
            } else if let Some(p) = line.strip_prefix("rename from ") {
                f.old_path = Some(unquote(p));
            } else if let Some(p) = line.strip_prefix("rename to ") {
                f.new_path = Some(unquote(p));
            } else if let Some(rest) = line.strip_prefix("index ") {
                let mut parts = rest.split_whitespace();
                if let Some(range) = parts.next() {
                    let old = range.split("..").next().unwrap_or("");
                    if !old.chars().all(|c| c == '0') {
                        f.old_oid = Some(old.to_owned());
                    }
                }
                if let Some(m) = parts.next() {
                    f.mode = f.mode.or(Mode::parse(m));
                    // The same mode on both sides: the line only has one when the
                    // mode didn't change.
                    f.old_mode = f.old_mode.or(Mode::parse(m));
                }
            } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                f.binary = true;
            }
        }
    }
    flush(&mut cur, &mut files);
    files
}

/// Batch-fetch all unique `old_oid`s referenced by `parsed` in a single `git cat-file --batch`.
fn old_blobs(repo: Option<&Path>, parsed: &[PFile]) -> std::collections::HashMap<String, Vec<u8>> {
    let mut map = std::collections::HashMap::new();
    let Some(repo) = repo else {
        return map;
    };
    let mut seen = std::collections::HashSet::new();
    let oids: Vec<&str> = parsed
        .iter()
        .filter(|p| !p.created && !p.binary)
        .filter_map(|p| p.old_oid.as_deref())
        .filter(|oid| seen.insert(*oid))
        .collect();
    if oids.is_empty() {
        return map;
    }
    if let Ok(blobs) = git::blobs_opt(repo, &oids) {
        for (oid, blob) in oids.into_iter().zip(blobs) {
            if let Some(b) = blob {
                map.insert(oid.to_owned(), b);
            }
        }
    }
    map
}

/// Apply `hunks` to `old`. `None` if they don't fit (the context doesn't match).
fn apply(old: &[String], hunks: &[PHunk]) -> Option<Vec<String>> {
    let mut out = Vec::with_capacity(old.len());
    let mut at = 0usize;
    for h in hunks {
        // A hunk with no old lines starts after line old_start, not at it.
        let has_old = h.lines.iter().any(|(c, _)| *c != '+');
        let start = if has_old {
            h.old_start.checked_sub(1)?
        } else {
            h.old_start
        };
        if start < at || start > old.len() {
            return None;
        }
        out.extend_from_slice(&old[at..start]);
        at = start;
        for (c, t) in &h.lines {
            match c {
                '+' => out.push(t.clone()),
                _ => {
                    let o = old.get(at)?;
                    if o.trim_end_matches(['\n', '\r']) != t.trim_end_matches(['\n', '\r']) {
                        return None;
                    }
                    if *c == ' ' {
                        out.push(o.clone());
                    }
                    at += 1;
                }
            }
        }
    }
    out.extend_from_slice(old.get(at..)?);
    Some(out)
}

/// Most blank lines put in for the lines a patch doesn't show, over the whole
/// patch. A hunk header can claim any line number: one that says line 1000000000
/// mustn't allocate a billion lines.
const MAX_SPARSE_PADDING: usize = 1_000_000;

/// Both versions rebuilt from the hunks alone. Lines the patch doesn't show are
/// blank, the same on both sides, so they diff as unchanged. Once `budget` blank
/// lines are used up, a gap between hunks is `2 * CONTEXT + 1` blank lines so the
/// hunks stay apart, even though their line numbers are no longer the file's.
fn sparse(hunks: &[PHunk], budget: &mut usize) -> (Vec<String>, Vec<String>) {
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for h in hunks {
        let has_old = h.lines.iter().any(|(c, _)| *c != '+');
        let o0 = if has_old {
            h.old_start.saturating_sub(1)
        } else {
            h.old_start
        };
        // Pad the gap before the hunk, the same length on both sides.
        let mut gap = o0.saturating_sub(old.len());
        if gap > *budget {
            gap = if old.is_empty() {
                0
            } else {
                2 * super::CONTEXT + 1
            };
        }
        *budget = budget.saturating_sub(gap);
        old.resize(old.len() + gap, "\n".to_owned());
        new.resize(new.len() + gap, "\n".to_owned());
        for (c, t) in &h.lines {
            match c {
                '+' => new.push(t.clone()),
                '-' => old.push(t.clone()),
                _ => {
                    old.push(t.clone());
                    new.push(t.clone());
                }
            }
        }
    }
    (old, new)
}

/// The files of a unified diff, ready to review. `repo`, when given, supplies whole
/// old files (see the module docs).
pub fn files_from_patch(text: &str, repo: Option<&Path>) -> Result<Vec<FileDiff>, String> {
    let text = strip_ansi(text);
    let parsed = parse(&text);
    if parsed.is_empty() {
        return Err("no diff found in the input".into());
    }
    let old_map = old_blobs(repo, &parsed);
    let mut padding = MAX_SPARSE_PADDING;
    let mut out = Vec::new();
    let mut texts = Vec::new();
    for p in parsed {
        let path = match (&p.new_path, &p.old_path) {
            (Some(n), _) if !p.deleted => n.clone(),
            (_, Some(o)) => o.clone(),
            (Some(n), None) => n.clone(),
            (None, None) => continue,
        };
        let renamed = match (&p.old_path, &p.new_path) {
            (Some(o), Some(n)) if o != n && !p.created && !p.deleted && !p.copied => {
                Some(o.clone())
            }
            _ => None,
        };
        // A copy is a new file, as a review read from git shows it.
        let status = if p.created || p.copied {
            Status::Untracked
        } else if p.deleted {
            Status::Deleted
        } else if renamed.is_some() {
            Status::Renamed
        } else {
            Status::Modified
        };
        let mode = p.mode.unwrap_or(Mode::Regular);
        // A symlink is reviewed as a file holding its target; a submodule isn't.
        if !mode.is_blob() {
            continue;
        }
        let old_mode = if p.created || p.copied {
            None
        } else {
            p.old_mode.or(p.mode)
        };
        if p.binary {
            let mut f = build(Versions {
                path: path.clone(),
                old_path: renamed,
                status,
                mode,
                old_mode,
                old: Vec::new(),
                new: (!p.deleted).then(Vec::new),
            })
            .unwrap_or_else(|| empty_file(&path, status, mode));
            f.binary = true;
            // Keep the mode change, if there is one.
            f.hunks.retain(|h| h.header == super::MODE_CHANGED);
            f.hunks.push(Hunk::placeholder(
                super::BINARY,
                "binary content changed (not shown in the patch)".into(),
            ));
            out.push(f);
            continue;
        }
        if p.copied && p.hunks.is_empty() && p.old_oid.is_none() {
            // An exact copy: the patch names the source but holds none of it.
            let mut f = empty_file(&path, status, mode);
            f.binary = false;
            f.hunks = vec![Hunk::placeholder(
                "copied, content unchanged",
                format!(
                    "copy of {} (not shown in the patch)",
                    p.old_path.as_deref().unwrap_or_default()
                ),
            )];
            out.push(f);
            continue;
        }
        let whole_old = if p.created {
            Some(Vec::new())
        } else {
            p.old_oid
                .as_deref()
                .and_then(|oid| old_map.get(oid))
                .filter(|b| !super::is_binary(b))
                .map(|b| super::split_lines(&String::from_utf8_lossy(b)))
        };
        let (old, new, whole) = match whole_old.and_then(|o| apply(&o, &p.hunks).map(|n| (o, n))) {
            Some((o, n)) => (o, n, true),
            None => {
                let (o, n) = sparse(&p.hunks, &mut padding);
                (o, n, false)
            }
        };
        let join = |v: &[String]| v.concat().into_bytes();
        texts.push(Text {
            whole,
            section: p.section,
            v: Versions {
                path,
                old_path: renamed,
                status,
                mode,
                old_mode,
                // A copy's old side is its source, which isn't part of the change.
                old: if p.copied { Vec::new() } else { join(&old) },
                new: (!p.deleted).then(|| join(&new)),
            },
        });
    }
    for v in merge_repeats(texts) {
        out.extend(build(v));
    }
    // Stable: a file that's still in the list more than once keeps its order.
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// One text file's versions as read from a patch, and whether they're whole files
/// (the patch applied to the old blob) rather than rebuilt from the hunks.
struct Text {
    whole: bool,
    /// The commit it's in (see `PFile::section`).
    section: usize,
    v: Versions,
}

/// A file a patch changes more than once (`git log -p`, a patch series) becomes
/// one diff, from its first version to its last, when the changes follow on from
/// each other: each one's new file is the next one's old file. That's the net
/// change, as `git diff` over those commits would show it. Otherwise (commits
/// filtered out in between, or files rebuilt from hunks) each change stays its own
/// diff.
fn merge_repeats(texts: Vec<Text>) -> Vec<Versions> {
    let mut groups: Vec<Vec<Text>> = Vec::new();
    let mut by_path: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for t in texts {
        match by_path.get(&t.v.path) {
            Some(&i) => groups[i].push(t),
            None => {
                by_path.insert(t.v.path.clone(), groups.len());
                groups.push(vec![t]);
            }
        }
    }
    let mut out = Vec::new();
    for mut g in groups {
        if g.len() == 1 {
            out.extend(g.pop().map(|t| t.v));
            continue;
        }
        // `b` carries on from `a`: it starts from `a`'s content and mode. A file that
        // still exists isn't created again. A deleted one is only when both are in
        // the same commit: that's how git writes a file turned into a symlink. In
        // different commits the ones in between may have been left out.
        let follows = |a: &Text, b: &Text| match &a.v.new {
            Some(new) => {
                b.v.status != Status::Untracked
                    && *new == b.v.old
                    && b.v.old_mode.is_none_or(|m| m == a.v.mode)
            }
            None => b.v.status == Status::Untracked && a.section == b.section,
        };
        let mergeable = g.iter().all(|t| t.whole && t.v.old_path.is_none());
        let in_order = |g: &[Text]| g.windows(2).all(|w| follows(&w[0], &w[1]));
        // `git log -p` lists the newest commit first; a patch series, the oldest.
        // Newest first, it's the commits that go the other way round, not the
        // changes inside one (a type change is a deletion, then a new file).
        if mergeable && !in_order(&g) {
            g = reverse_commits(g);
            if !in_order(&g) {
                // Neither way: keep the order they came in.
                g = reverse_commits(g);
            }
        }
        if mergeable && in_order(&g) {
            let last = g.pop().expect("two or more");
            let first = g.swap_remove(0);
            if first.v.status == Status::Untracked && last.v.new.is_none() {
                // Created, then deleted again: no change at all.
                continue;
            }
            let status = match (first.v.status, last.v.new.is_some()) {
                (_, false) => Status::Deleted,
                (Status::Untracked, true) => Status::Untracked,
                _ => Status::Modified,
            };
            out.push(Versions {
                status,
                mode: last.v.mode,
                new: last.v.new,
                ..first.v
            });
        } else {
            out.extend(g.into_iter().map(|t| t.v));
        }
    }
    out
}

/// The changes of a file in the opposite order of commits, each commit's own
/// changes still in order. Doing it twice gives the original order back.
fn reverse_commits(g: Vec<Text>) -> Vec<Text> {
    let mut commits: Vec<Vec<Text>> = Vec::new();
    for t in g {
        match commits.last_mut() {
            Some(c) if c[0].section == t.section => c.push(t),
            _ => commits.push(vec![t]),
        }
    }
    commits.into_iter().rev().flatten().collect()
}

fn empty_file(path: &str, status: Status, mode: Mode) -> FileDiff {
    FileDiff {
        path: path.to_owned(),
        old_path: None,
        status,
        mode,
        old_mode: None,
        binary: true,
        new_exists: status != Status::Deleted,
        old_bytes: Vec::new(),
        new_bytes: Vec::new(),
        old: Vec::new(),
        new: Vec::new(),
        hunks: Vec::new(),
        hl: None,
        file_mode: None,
        note: String::new(),
        split_ops: Vec::new(),
    }
}

/// The empty file git and shells pass for a side that doesn't exist: `/dev/null`,
/// or on Windows `NUL` in any case (reading it gives zero bytes, which would make
/// the file look emptied rather than added or deleted).
fn is_null_device(p: &Path) -> bool {
    p == Path::new("/dev/null") || (cfg!(windows) && p.to_str().is_some_and(is_windows_nul))
}

fn is_windows_nul(s: &str) -> bool {
    let name = s
        .strip_prefix(r"\\.\")
        .or_else(|| s.strip_prefix("//./"))
        .unwrap_or(s);
    name.eq_ignore_ascii_case("nul")
}

/// Two files compared, as `git difftool` hands them over: `path` is the name to
/// show (the repo path git passes as `$MERGED`).
pub fn files_from_pair(left: &Path, right: &Path, path: &str) -> Result<Vec<FileDiff>, String> {
    let read = |p: &Path| -> Result<Option<Vec<u8>>, String> {
        if is_null_device(p) {
            return Ok(None);
        }
        match std::fs::read(p) {
            Ok(b) => Ok(Some(b)),
            // git passes /dev/null (or a missing file) for the absent side.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", p.display())),
        }
    };
    let (old, new) = (read(left)?, read(right)?);
    let status = match (&old, &new) {
        (None, _) => Status::Untracked,
        (_, None) => Status::Deleted,
        _ => Status::Modified,
    };
    Ok(build(Versions {
        path: path.to_owned(),
        old_path: None,
        status,
        mode: Mode::Regular,
        old_mode: None,
        old: old.unwrap_or_default(),
        new,
    })
    .into_iter()
    .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::Kind;
    use crate::testutil::{self, git};

    const PATCH: &str = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -2,3 +2,4 @@ fn main() {
 two
-three
+THREE
+three and a half
 four
@@ -10,2 +11,2 @@
 ten
-eleven
+ELEVEN
diff --git a/new.txt b/new.txt
new file mode 100755
index 0000000..3333333
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+hello
+world
\\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 4444444..0000000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/img.png b/img.png
index 5555555..6666666 100644
Binary files a/img.png and b/img.png differ
";

    #[test]
    fn parses_a_git_patch_without_a_repo() {
        let files = files_from_patch(PATCH, None).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            ["gone.txt", "img.png", "new name.txt", "new.txt", "src/a.rs"]
        );
        let a = &files[4];
        assert_eq!(a.status, Status::Modified);
        assert_eq!(a.hunks.len(), 2);
        // Line numbers are the file's real ones, even without the whole file.
        let added: Vec<usize> = a.hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == Kind::Add)
            .filter_map(|l| l.new_no)
            .collect();
        assert_eq!(added, [3, 4]);
        assert_eq!(
            a.hunks[1]
                .lines
                .iter()
                .find(|l| l.kind == Kind::Add)
                .unwrap()
                .new_no,
            Some(12)
        );
        let new = &files[3];
        assert_eq!(new.status, Status::Untracked);
        assert_eq!(new.mode, Mode::Executable);
        assert_eq!(new.new_bytes, b"hello\nworld");
        assert_eq!(files[0].status, Status::Deleted);
        assert!(!files[0].new_exists);
        assert_eq!(files[2].status, Status::Renamed);
        assert_eq!(files[2].old_path.as_deref(), Some("old name.txt"));
        assert!(files[1].binary);
    }

    #[test]
    fn uses_the_repos_blob_for_whole_files() {
        let dir = testutil::repo("patch-blob");
        let body: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("f.txt"), &body).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c"]);
        std::fs::write(
            dir.join("f.txt"),
            body.replace("line 15\n", "line fifteen\n"),
        )
        .unwrap();
        let patch = git(&dir, &["diff", "--color=always"]);
        assert!(patch.contains('\u{1b}'));
        let files = files_from_patch(&patch, Some(&dir)).unwrap();
        assert_eq!(files[0].new.len(), 30);
        assert_eq!(files[0].old[0], "line 1\n");
        assert_eq!(files[0].hunks.len(), 1);
        // Without the repo, the lines the patch doesn't show are blank.
        let sparse = files_from_patch(&patch, None).unwrap();
        assert_eq!(sparse[0].old[0], "\n");
        assert_eq!(sparse[0].hunks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_unified_diffs_and_odd_input() {
        let plain = "--- a.txt\t2024-01-01\n+++ a.txt\t2024-01-02\n@@ -1,2 +1,2 @@\n x\n-y\n+z\n";
        let f = files_from_patch(plain, None).unwrap();
        assert_eq!(f[0].path, "a.txt");
        assert!(files_from_patch("just some text\n", None).is_err());
        assert!(looks_like_diff(plain));
        assert!(!looks_like_diff("commit abc\nAuthor: x\n"));
        assert_eq!(unquote("\"caf\\303\\251.txt\""), "café.txt");
        assert_eq!(strip_ansi("\u{1b}[32m+x\u{1b}[m"), "+x");
    }

    #[test]
    fn git_log_p_reads_each_commit_and_merges_repeated_files() {
        let dir = testutil::repo("patch-log");
        let body: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("f.txt"), &body).unwrap();
        std::fs::write(dir.join("g.txt"), "g\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        let one = body.replace("line 20\n", "line twenty\n");
        std::fs::write(dir.join("f.txt"), &one).unwrap();
        git(&dir, &["commit", "-qam", "one"]);
        std::fs::write(dir.join("f.txt"), one.replace("line 2\n", "line two\n")).unwrap();
        std::fs::write(dir.join("g.txt"), "G\n").unwrap();
        git(&dir, &["commit", "-qam", "two"]);
        // Newest first, a blank line and the next commit's header after each diff.
        let log = git(&dir, &["log", "-p", "-2", "--color=always"]);
        let files = files_from_patch(&log, Some(&dir)).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["f.txt", "g.txt"]);
        // Whole files, and the net change of both commits.
        let f = &files[0];
        assert_eq!(f.old.len(), 20);
        assert_eq!(f.new.len(), 20);
        assert_eq!(f.old[19], "line 20\n");
        assert_eq!(f.new[1], "line two\n");
        assert_eq!(f.new[19], "line twenty\n");
        assert_eq!(f.hunks.len(), 2);
        // Oldest first works too.
        let rev = git(&dir, &["log", "-p", "-2", "--reverse"]);
        assert_eq!(files_from_patch(&rev, Some(&dir)).unwrap().len(), 2);
        // With a commit missing in between, each change stays its own diff.
        let gap = git(&dir, &["log", "-p", "--", "f.txt"]);
        let skip: String = gap
            .split("\ncommit ")
            .step_by(2)
            .collect::<Vec<_>>()
            .join("\ncommit ");
        assert!(skip.contains("two") && !skip.contains("\n    one\n"));
        let apart = files_from_patch(&skip, Some(&dir)).unwrap();
        assert_eq!(apart.len(), 2);
        assert!(apart.iter().all(|f| f.path == "f.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hunks_end_where_their_header_says() {
        // A removed "-- a/x" line followed by an added "++ b/x" line looks like the
        // next file's header; the counts say it isn't.
        let p = "--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n keep\n--- a/x\n+++ b/x\n\ncommit abc\n";
        let f = files_from_patch(p, None).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].old, ["keep\n", "-- a/x\n"]);
        assert_eq!(f[0].new, ["keep\n", "++ b/x\n"]);
    }

    #[test]
    fn difftool_pairs() {
        let dir = testutil::temp_dir("pair");
        std::fs::write(dir.join("l"), "a\nb\n").unwrap();
        std::fs::write(dir.join("r"), "a\nc\n").unwrap();
        let f = files_from_pair(&dir.join("l"), &dir.join("r"), "src/x.txt").unwrap();
        assert_eq!(f[0].path, "src/x.txt");
        assert_eq!(f[0].hunks.len(), 1);
        let added = files_from_pair(Path::new("/dev/null"), &dir.join("r"), "y").unwrap();
        assert_eq!(added[0].status, Status::Untracked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_patch_keeps_mode_changes() {
        // `git diff` after `chmod +x s.sh` and an edit to u.sh.
        let p = "\
diff --git a/s.sh b/s.sh
old mode 100644
new mode 100755
diff --git a/u.sh b/u.sh
old mode 100644
new mode 100755
index 1111111..2222222
--- a/u.sh
+++ b/u.sh
@@ -1 +1 @@
-a
+b
";
        let files = files_from_patch(p, None).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["s.sh", "u.sh"]);
        for f in &files {
            assert_eq!(f.old_mode, Some(Mode::Regular), "{}", f.path);
            assert_eq!(f.hunks[0].header, crate::diff::MODE_CHANGED, "{}", f.path);
        }
    }

    #[test]
    fn a_patch_reviews_symlinks_as_files_holding_their_target() {
        // `git diff` of a commit that adds a symlink `link` -> `t.txt`.
        let p = "\
diff --git a/link b/link
new file mode 120000
index 0000000..3333333
--- /dev/null
+++ b/link
@@ -0,0 +1 @@
+t.txt
\\ No newline at end of file
";
        let files = files_from_patch(p, None).unwrap();
        assert_eq!(files.len(), 1, "the new symlink is left out");
        assert_eq!(files[0].path, "link");
        assert_eq!(files[0].mode, Mode::Symlink);
        assert_eq!(files[0].new_bytes, b"t.txt");
    }

    #[test]
    fn a_file_created_and_deleted_in_one_log_nets_to_nothing() {
        let dir = testutil::repo("patch-create-delete");
        std::fs::write(dir.join("keep.txt"), "k\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("tmp.txt"), "temp\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "add tmp"]);
        git(&dir, &["rm", "-q", "tmp.txt"]);
        git(&dir, &["commit", "-qm", "drop tmp"]);
        let log = git(&dir, &["log", "-p", "-2"]);
        let r = files_from_patch(&log, Some(&dir));
        let paths: Vec<String> = r
            .iter()
            .flatten()
            .map(|f| format!("{} {:?}", f.path, f.status))
            .collect();
        assert!(paths.is_empty(), "net change is nothing, got {paths:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_patch_copy_is_not_a_rename() {
        // `git show -C -C` of a commit that copies a.txt to b.txt.
        let p = "\
diff --git a/a.txt b/b.txt
similarity index 100%
copy from a.txt
copy to b.txt
";
        let files = files_from_patch(p, None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "b.txt");
        assert_ne!(
            files[0].status,
            Status::Renamed,
            "a copy leaves a.txt in place"
        );
    }

    #[test]
    fn a_patch_copy_with_edits_is_a_new_file_with_the_whole_content() {
        let dir = testutil::repo("patch-copy");
        std::fs::write(dir.join("a.txt"), "a\nb\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("b.txt"), "a\nb\nc\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "copy"]);
        let show = git(&dir, &["show", "-C", "-C", "--format=", "HEAD"]);
        assert!(show.contains("copy from a.txt"), "{show}");
        let files = files_from_patch(&show, Some(&dir)).unwrap();
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(
            (f.path.as_str(), f.status, &f.old_path),
            ("b.txt", Status::Untracked, &None)
        );
        assert!(f.old_bytes.is_empty());
        assert_eq!(f.new_bytes, b"a\nb\nc\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_turned_into_a_symlink_is_one_mode_change() {
        let dir = testutil::repo("patch-typechange");
        std::fs::write(dir.join("f"), "x\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        // git writes a type change as a deletion and a new file of the same path.
        let p = format!(
            "\
diff --git a/f b/f
deleted file mode 100644
index {}..0000000
--- a/f
+++ /dev/null
@@ -1 +0,0 @@
-x
diff --git a/f b/f
new file mode 120000
index 0000000..8d14cbf
--- /dev/null
+++ b/f
@@ -0,0 +1 @@
+a.txt
\\ No newline at end of file
",
            git(&dir, &["rev-parse", "HEAD:f"]).trim()
        );
        let files = files_from_patch(&p, Some(&dir)).unwrap();
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(
            (f.status, f.old_mode, f.mode),
            (Status::Modified, Some(Mode::Regular), Mode::Symlink)
        );
        assert_eq!(f.hunks[0].header, crate::diff::MODE_CHANGED);
        assert_eq!(f.new_bytes, b"a.txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each file a patch review shows, as "path status".
    fn rows(files: &[FileDiff]) -> Vec<String> {
        files
            .iter()
            .map(|f| format!("{} {:?}", f.path, f.status))
            .collect()
    }

    #[test]
    fn a_log_with_a_commit_left_out_keeps_each_change() {
        let dir = testutil::repo("patch-filtered-log");
        std::fs::write(dir.join("keep.txt"), "k\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("f"), "v1\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "add f"]);
        std::fs::write(dir.join("f"), "v2\n").unwrap();
        git(&dir, &["commit", "-qam", "edit f"]);
        git(&dir, &["rm", "-q", "f"]);
        git(&dir, &["commit", "-qm", "del f"]);
        // "edit f" is left out, so the deletion doesn't follow on from the add.
        let log = git(&dir, &["log", "-p", "--grep=add f", "--grep=del f"]);
        let files = files_from_patch(&log, Some(&dir)).unwrap();
        assert_eq!(rows(&files), ["f Deleted", "f Untracked"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_turned_into_a_symlink_to_its_own_content_is_a_mode_change() {
        let dir = testutil::repo("patch-typechange-same");
        std::fs::write(dir.join("f"), "t.txt").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        let oid = git(&dir, &["rev-parse", "HEAD:f"]);
        let oid = oid.trim();
        let p = format!(
            "\
diff --git a/f b/f
deleted file mode 100644
index {oid}..0000000
--- a/f
+++ /dev/null
@@ -1 +0,0 @@
-t.txt
\\ No newline at end of file
diff --git a/f b/f
new file mode 120000
index 0000000..{oid}
--- /dev/null
+++ b/f
@@ -0,0 +1 @@
+t.txt
\\ No newline at end of file
"
        );
        let files = files_from_patch(&p, Some(&dir)).unwrap();
        assert_eq!(rows(&files), ["f Modified"]);
        assert_eq!(files[0].mode, Mode::Symlink);
        assert_eq!(files[0].hunks.len(), 1);
        assert_eq!(files[0].hunks[0].header, crate::diff::MODE_CHANGED);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_deleted_and_added_back_in_a_series_keeps_both_changes() {
        let dir = testutil::repo("patch-readd");
        std::fs::write(dir.join("g.sh"), "echo\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        git(&dir, &["rm", "-q", "g.sh"]);
        git(&dir, &["commit", "-qm", "del g"]);
        std::fs::write(dir.join("g.sh"), "echo\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["update-index", "--chmod=+x", "g.sh"]);
        git(&dir, &["commit", "-qm", "add g back"]);
        let log = git(&dir, &["log", "-p", "-2", "--reverse"]);
        let files = files_from_patch(&log, Some(&dir)).unwrap();
        assert_eq!(rows(&files), ["g.sh Deleted", "g.sh Untracked"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_binary_file_keeps_its_mode_change() {
        let p = "\
diff --git a/x.bin b/x.bin
old mode 100644
new mode 100755
index 1111111..2222222
Binary files a/x.bin and b/x.bin differ
";
        let files = files_from_patch(p, None).unwrap();
        let headers: Vec<&str> = files[0].hunks.iter().map(|h| h.header.as_str()).collect();
        assert_eq!(headers, [crate::diff::MODE_CHANGED, crate::diff::BINARY]);
    }

    /// What `git diff` writes for a binary file only made executable: no
    /// "Binary files" line, so no content hunk, as for a worktree review.
    #[test]
    fn a_binary_file_with_only_a_mode_change_has_only_the_mode_hunk() {
        let p = "\
diff --git a/x.bin b/x.bin
old mode 100644
new mode 100755
";
        let files = files_from_patch(p, None).unwrap();
        let headers: Vec<&str> = files[0].hunks.iter().map(|h| h.header.as_str()).collect();
        assert_eq!(headers, [crate::diff::MODE_CHANGED]);
    }

    #[test]
    fn strip_ansi_removes_csi_and_osc_sequences() {
        let colored = "\x1b[32m+hello\x1b[0m\t\x1b]8;;https://example.com\x07link\x1b]8;;\x07\n";
        assert_eq!(strip_ansi(colored), "+hello\tlink\n");
        let st_osc = "\x1b]8;;file:///a.rs\x1b\\a.rs\x1b]8;;\x1b\\";
        assert_eq!(strip_ansi(st_osc), "a.rs");
    }

    fn paths(rest: &str) -> (Option<String>, Option<String>) {
        git_header_paths(rest)
    }

    fn both(a: &str, b: &str) -> (Option<String>, Option<String>) {
        (Some(a.into()), Some(b.into()))
    }

    #[test]
    fn git_headers_with_non_ascii_paths_of_odd_length_dont_panic() {
        // The middle byte falls inside `é`.
        assert_eq!(paths("a/xé b/y"), both("xé", "y"));
        assert_eq!(paths("a/x b/éxxxxx"), both("x", "éxxxxx"));
        assert_eq!(paths("a/é b/é"), both("é", "é"));
        assert_eq!(paths("a/é b/c d"), both("é", "c d"));
        // A mode-only change has nothing but this header to name the file.
        let p = "diff --git a/xé b/xé\nold mode 100644\nnew mode 100755\n";
        assert_eq!(files_from_patch(p, None).unwrap()[0].path, "xé");
        let p = "diff --git a/x b/éxxxxx\nsimilarity index 100%\n";
        assert!(files_from_patch(p, None).is_ok());
    }

    #[test]
    fn git_headers_with_escaped_quotes_and_mixed_quoting() {
        assert_eq!(
            paths(r#""a/foo\" bar.txt" "b/foo\" bar.txt""#),
            both("foo\" bar.txt", "foo\" bar.txt")
        );
        assert_eq!(paths(r#""a/x\\" "b/x\\""#), both("x\\", "x\\"));
        assert_eq!(
            paths(r#"a/old.txt "b/caf\303\251.txt""#),
            both("old.txt", "café.txt")
        );
        assert_eq!(
            paths(r#""a/caf\303\251.txt" b/new.txt"#),
            both("café.txt", "new.txt")
        );
        assert_eq!(paths(r#""a/unterminated b/x"#), (None, None));
        let p = "diff --git a/old.txt \"b/caf\\303\\251.txt\"\nold mode 100644\nnew mode 100755\n";
        assert_eq!(files_from_patch(p, None).unwrap()[0].path, "café.txt");
    }

    #[test]
    fn a_hunk_claiming_a_huge_line_number_doesnt_allocate_it() {
        let p = "--- a/x\n+++ b/x\n@@ -1000000000,1 +1000000000,1 @@\n-a\n+b\n\
                 @@ -2000000000,1 +2000000000,1 @@\n-c\n+d\n";
        let f = files_from_patch(p, None).unwrap();
        assert_eq!(f.len(), 1);
        assert!(
            f[0].old.len() < 10 && f[0].new.len() < 10,
            "{}",
            f[0].old.len()
        );
        assert_eq!(f[0].hunks.len(), 2, "the hunks stay apart");
        // Small gaps keep the file's line numbers.
        let p = "--- a/x\n+++ b/x\n@@ -1000,1 +1000,1 @@\n-a\n+b\n";
        let f = files_from_patch(p, None).unwrap();
        let del = f[0].hunks[0].lines.iter().find(|l| l.kind == Kind::Del);
        assert_eq!(del.unwrap().old_no, Some(1000));
    }

    /// `git log -p` of a file edited, then turned into a symlink: newest first,
    /// the type change (a deletion and a new file, in that order) before the edit.
    #[cfg(unix)]
    #[test]
    fn git_log_p_merges_an_edit_and_a_later_type_change() {
        let dir = testutil::repo("patch-log-typechange");
        std::fs::write(dir.join("f"), "x\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("f"), "y\n").unwrap();
        git(&dir, &["commit", "-qam", "edit"]);
        std::fs::remove_file(dir.join("f")).unwrap();
        std::os::unix::fs::symlink("a.txt", dir.join("f")).unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "symlink"]);
        let log = git(&dir, &["log", "-p", "-2"]);
        assert!(log.contains("deleted file mode") && log.contains("new file mode 120000"));
        let files = files_from_patch(&log, Some(&dir)).unwrap();
        assert_eq!(rows(&files), ["f Modified"]);
        let f = &files[0];
        assert_eq!((f.old_mode, f.mode), (Some(Mode::Regular), Mode::Symlink));
        assert_eq!(
            (f.old_bytes.as_slice(), f.new_bytes.as_slice()),
            (&b"x\n"[..], &b"a.txt"[..])
        );
        // Oldest first too.
        let rev = git(&dir, &["log", "-p", "-2", "--reverse"]);
        assert_eq!(
            rows(&files_from_patch(&rev, Some(&dir)).unwrap()),
            ["f Modified"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_files_group_by_path() {
        // Thousands of files, each changed in two commits of a series.
        let mut texts = Vec::new();
        for section in 0..2 {
            for i in 0..3000 {
                texts.push(Text {
                    whole: true,
                    section,
                    v: Versions {
                        path: format!("f{i}"),
                        old_path: None,
                        status: Status::Modified,
                        mode: Mode::Regular,
                        old_mode: Some(Mode::Regular),
                        old: format!("{section}\n").into_bytes(),
                        new: Some(format!("{}\n", section + 1).into_bytes()),
                    },
                });
            }
        }
        let merged = merge_repeats(texts);
        assert_eq!(merged.len(), 3000);
        assert!(
            merged
                .iter()
                .all(|v| v.old == b"0\n" && v.new.as_deref() == Some(&b"2\n"[..]))
        );
    }

    #[test]
    fn windows_nul_matches_in_any_case() {
        for s in ["nul", "NUL", "Nul", r"\\.\nul", r"\\.\NUL", "//./NUL"] {
            assert!(is_windows_nul(s), "{s}");
        }
        for s in ["null", "nul.txt", "dir/nul", "/dev/null"] {
            assert!(!is_windows_nul(s), "{s}");
        }
        assert!(is_null_device(Path::new("/dev/null")));
        assert_eq!(is_null_device(Path::new("NUL")), cfg!(windows));
    }

    #[test]
    fn commit_or_from_flushes_cur_before_next_commit_message() {
        let p = "\
commit 1111111111111111111111111111111111111111
Author: A <a@example.com>

    first commit

diff --git a/a.txt b/a.txt
index 1111111..2222222 100644
--- a/a.txt
+++ b/a.txt
@@ -1 +1 @@
-old
+new
commit 2222222222222222222222222222222222222222
Author: B <b@example.com>

    unindented commit body lines mimicking diff headers:
+++ b/hijacked.txt
index 0000000..9999999 100755
Binary files a/a.txt and b/a.txt differ
rename from bogus.txt

diff --git a/b.txt b/b.txt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/b.txt
@@ -0,0 +1 @@
+hello
From 3333333333333333333333333333333333333333 Mon Sep 17 00:00:00 2001
From: C <c@example.com>
Subject: [PATCH] third

+++ b/hijacked2.txt
Binary files a/b.txt and b/b.txt differ
";
        let files = files_from_patch(p, None).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "a.txt");
        assert!(!files[0].binary);
        assert_eq!(files[0].old_path, None);
        assert_eq!(files[1].path, "b.txt");
        assert!(!files[1].binary);
    }
}
