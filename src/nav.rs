// SPDX-License-Identifier: GPL-3.0-or-later
//! Code navigation & comprehension shared by both interfaces:
//!
//! - Identifier extraction and whole-word occurrence matching.
//! - Quick-open fuzzy index over changed files and diff symbols (`Ctrl+P` / `@symbol`).
//! - Fast zero-setup Peek Definition & Find References (`git grep` / `rg` + language packs).
//! - External editor launching at `file:line` with auto-detected flags and lifecycle handling.

use crate::diff::{DLine, FileDiff, Hunk, Kind};
use crate::packs;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

// ---------------------------------------------------------------------------
// 1. Identifiers & Occurrence Matching
// ---------------------------------------------------------------------------

/// Whether `c` can be part of a code identifier.
pub fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `c` can start a code identifier.
pub fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// Whether `s` is a single valid identifier.
pub fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_ident_start(first) && chars.all(is_ident_char)
}

/// Extract the identifier around `char_idx` (0-based char offset) in `line`.
pub fn ident_at_char(line: &str, char_idx: usize) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = if char_idx < chars.len() && is_ident_char(chars[char_idx]) {
        char_idx
    } else if char_idx > 0 && char_idx <= chars.len() && is_ident_char(chars[char_idx - 1]) {
        char_idx - 1
    } else {
        return None;
    };
    let mut start = idx;
    while start > 0 && is_ident_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_ident_char(chars[end]) {
        end += 1;
    }
    if !is_ident_start(chars[start]) {
        return None;
    }
    Some(chars[start..end].iter().collect())
}

/// All whole-word byte ranges of `ident` in `line`.
pub fn find_occurrences(line: &str, ident: &str) -> Vec<Range<usize>> {
    if ident.is_empty() || line.len() < ident.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = line[from..].find(ident) {
        let start = from + pos;
        let end = start + ident.len();
        let prev_ok = line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let next_ok = line[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if prev_ok && next_ok {
            out.push(start..end);
        }
        from = end;
    }
    out
}

/// Deduplicated identifiers in `line`, with non-keywords first, by the keywords
/// of `pack` ([`packs::is_keyword`]).
pub fn identifiers_in_line(line: &str, pack: Option<&'static packs::Pack>) -> Vec<String> {
    let mut primary = Vec::new();
    let mut secondary = Vec::new();
    let mut seen = HashSet::new();
    let mut start: Option<usize> = None;
    for (i, c) in line.char_indices() {
        if is_ident_char(c) {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            push_ident(&line[s..i], pack, &mut seen, &mut primary, &mut secondary);
        }
    }
    if let Some(s) = start {
        push_ident(&line[s..], pack, &mut seen, &mut primary, &mut secondary);
    }
    primary.extend(secondary);
    primary
}

fn push_ident(
    tok: &str,
    pack: Option<&'static packs::Pack>,
    seen: &mut HashSet<String>,
    primary: &mut Vec<String>,
    secondary: &mut Vec<String>,
) {
    if tok.len() < 2 || !is_ident(tok) || !seen.insert(tok.to_owned()) {
        return;
    }
    if packs::is_keyword(pack, tok) {
        secondary.push(tok.to_owned());
    } else {
        primary.push(tok.to_owned());
    }
}

/// Deduplicated candidate identifiers for a hunk, preferring `preferred_line` (if any),
/// then changed lines (`Add`/`Del`), then context lines. `pack` is the file's.
pub fn identifiers_in_hunk(
    hunk: &Hunk,
    pack: Option<&'static packs::Pack>,
    preferred_line: Option<usize>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add_line = |text: &str| {
        for id in identifiers_in_line(text, pack) {
            if seen.insert(id.clone()) {
                out.push(id);
            }
        }
    };
    if let Some(li) = preferred_line
        && let Some(l) = hunk.lines.get(li)
    {
        add_line(&l.text);
    }
    for l in &hunk.lines {
        if l.kind != Kind::Ctx {
            add_line(&l.text);
        }
    }
    for l in &hunk.lines {
        if l.kind == Kind::Ctx {
            add_line(&l.text);
        }
    }
    out.truncate(40);
    out
}

// ---------------------------------------------------------------------------
// 2. Quick-Open Index & Fuzzy Matching (Ctrl+P / @symbol)
// ---------------------------------------------------------------------------

/// One item in the Quick-Open palette (`Ctrl+P`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickItem {
    File {
        fi: usize,
        path: String,
        added: usize,
        removed: usize,
    },
    Symbol {
        fi: usize,
        hi: usize,
        /// Index into `files[fi].hunks[hi].lines`, when the symbol is on a line in the hunk.
        li: Option<usize>,
        line_no: Option<usize>,
        name: String,
        kind: &'static str,
        path: String,
    },
}

impl QuickItem {
    pub fn file_index(&self) -> usize {
        match self {
            QuickItem::File { fi, .. } | QuickItem::Symbol { fi, .. } => *fi,
        }
    }

    pub fn hunk_index(&self) -> usize {
        match self {
            QuickItem::File { .. } => 0,
            QuickItem::Symbol { hi, .. } => *hi,
        }
    }

    pub fn line_index(&self) -> Option<usize> {
        match self {
            QuickItem::File { .. } => None,
            QuickItem::Symbol { li, .. } => *li,
        }
    }

    pub fn is_symbol(&self) -> bool {
        matches!(self, QuickItem::Symbol { .. })
    }

    /// Primary text matched against the fuzzy query.
    pub fn match_text(&self) -> &str {
        match self {
            QuickItem::File { path, .. } => path,
            QuickItem::Symbol { name, .. } => name,
        }
    }

    /// Go where `Enter` on this item goes: a file's first hunk, or a symbol's line,
    /// with the symbol highlighted.
    pub fn go(&self, r: &mut crate::review::Review) {
        let ident = match self {
            QuickItem::File { .. } => None,
            QuickItem::Symbol { name, .. } => Some(name.clone()),
        };
        r.jump_to(
            self.file_index(),
            self.hunk_index(),
            self.line_index(),
            ident,
        );
    }
}

/// Collect all files and touched/defined symbols in the diff for `Ctrl+P` / `@symbol`.
pub fn collect_quick_items(files: &[FileDiff]) -> Vec<QuickItem> {
    let mut items = Vec::with_capacity(files.len() * 2);
    for (fi, f) in files.iter().enumerate() {
        let stats = f.line_stats();
        items.push(QuickItem::File {
            fi,
            path: f.path.clone(),
            added: stats.added,
            removed: stats.removed,
        });
        let pack = packs::for_file(&f.path, None);
        let mut seen_in_file: HashSet<(usize, String)> = HashSet::new();
        for (hi, h) in f.hunks.iter().enumerate() {
            // 1. Check added/removed/context lines in the hunk first so an explicit
            // definition inside the hunk records its exact line index and number.
            for (li, l) in h.lines.iter().enumerate() {
                if let Some((name, kind)) = packs::definition_in(pack, &l.text)
                    && seen_in_file.insert((hi, name.clone()))
                {
                    items.push(QuickItem::Symbol {
                        fi,
                        hi,
                        li: Some(li),
                        line_no: l.new_no.or(l.old_no),
                        name,
                        kind,
                        path: f.path.clone(),
                    });
                }
            }
            // 2. Fall back to hunk header context (`@@ -a,b +c,d @@ fn foo(...)`)
            // when the enclosing definition lies above the hunk.
            if let Some(ctx) = hunk_header_context(&h.header)
                && let Some((name, kind)) = packs::definition_in(pack, ctx)
                && seen_in_file.insert((hi, name.clone()))
            {
                let line_no = h.lines.first().and_then(|l| l.new_no.or(l.old_no));
                items.push(QuickItem::Symbol {
                    fi,
                    hi,
                    li: (!h.lines.is_empty()).then_some(0),
                    line_no,
                    name,
                    kind,
                    path: f.path.clone(),
                });
            }
        }
    }
    items
}

fn hunk_header_context(header: &str) -> Option<&str> {
    let rest = header.strip_prefix("@@")?;
    let end = rest.find("@@")?;
    let ctx = rest[end + 2..].trim();
    (!ctx.is_empty()).then_some(ctx)
}

/// Reusable `nucleo-matcher` scratch state (the DP matrix is ~135 KB, so
/// keeping one per thread avoids reallocating it on every query or frame).
struct FuzzyScratch {
    matcher: nucleo_matcher::Matcher,
    hay_buf: Vec<char>,
    indices: Vec<u32>,
}

thread_local! {
    static FUZZY: std::cell::RefCell<FuzzyScratch> = std::cell::RefCell::new(FuzzyScratch {
        matcher: nucleo_matcher::Matcher::new(nucleo_matcher::Config::DEFAULT),
        hay_buf: Vec::new(),
        indices: Vec::new(),
    });
}

/// Run `f` with the thread-local [`nucleo_matcher::Matcher`] configured for
/// either file paths (`match_paths = true`) or plain identifiers/titles.
pub(crate) fn with_fuzzy<R>(
    match_paths: bool,
    f: impl FnOnce(&mut nucleo_matcher::Matcher, &mut Vec<char>, &mut Vec<u32>) -> R,
) -> R {
    FUZZY.with(|cell| {
        let mut s = cell.borrow_mut();
        s.matcher.config = if match_paths {
            nucleo_matcher::Config::DEFAULT.match_paths()
        } else {
            nucleo_matcher::Config::DEFAULT
        };
        let FuzzyScratch {
            matcher,
            hay_buf,
            indices,
        } = &mut *s;
        f(matcher, hay_buf, indices)
    })
}

/// Parse a user fuzzy query into a multi-term smart-case [`nucleo_matcher::pattern::Pattern`].
pub(crate) fn parse_fuzzy_pattern(query: &str) -> nucleo_matcher::pattern::Pattern {
    nucleo_matcher::pattern::Pattern::parse(
        query,
        nucleo_matcher::pattern::CaseMatching::Smart,
        nucleo_matcher::pattern::Normalization::Smart,
    )
}

/// Match a pre-parsed `pattern` against `haystack`, returning `(score, sorted_unique_char_indices)`.
pub(crate) fn match_pattern(
    matcher: &mut nucleo_matcher::Matcher,
    hay_buf: &mut Vec<char>,
    indices: &mut Vec<u32>,
    haystack: &str,
    pattern: &nucleo_matcher::pattern::Pattern,
) -> Option<(i32, Vec<usize>)> {
    hay_buf.clear();
    indices.clear();
    let hay = nucleo_matcher::Utf32Str::new(haystack, hay_buf);
    let score = pattern.indices(hay, matcher, indices)?;
    indices.sort_unstable();
    indices.dedup();
    Some((
        score.min(i32::MAX as u32) as i32,
        indices.iter().map(|&i| i as usize).collect(),
    ))
}

/// Smart-case fuzzy match powered by `nucleo-matcher` (supporting multi-term
/// queries, `'exact`, `^prefix`, `suffix$`, and `!negation`).
/// Returns `(score, matched_char_indices)`. Higher score = better match.
#[cfg(test)]
pub fn fuzzy_score(haystack: &str, needle: &str) -> Option<(i32, Vec<usize>)> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Some((0, Vec::new()));
    }
    let pattern = parse_fuzzy_pattern(needle);
    with_fuzzy(true, |matcher, hay_buf, indices| {
        match_pattern(matcher, hay_buf, indices, haystack, &pattern)
    })
}

/// Filter and rank `items` for a Quick-Open query.
/// A leading `@` switches to symbol-only mode; `file@sym` (or `file@`) filters symbols
/// to files matching `file` and symbol names matching `sym`; otherwise files are matched.
pub fn filter_quick_items<'a>(
    items: &'a [QuickItem],
    raw_query: &str,
) -> Vec<(&'a QuickItem, Vec<usize>)> {
    filter_quick_item_indices(items, raw_query)
        .into_iter()
        .map(|(idx, pos)| (&items[idx], pos))
        .collect()
}

fn filter_quick_item_indices(items: &[QuickItem], raw_query: &str) -> Vec<(usize, Vec<usize>)> {
    let trimmed = raw_query.trim();
    if let Some((file_part, sym_part)) = trimmed.split_once('@') {
        let file_q = file_part.trim();
        let sym_q = sym_part.trim();
        if file_q.is_empty() {
            return filter_items_single(items, true, sym_q);
        }
        let file_pat = parse_fuzzy_pattern(file_q);
        let sym_pat = (!sym_q.is_empty()).then(|| parse_fuzzy_pattern(sym_q));
        let mut candidates: Vec<(i32, usize)> = Vec::new();
        with_fuzzy(true, |matcher, hay_buf, indices| {
            for (idx, item) in items.iter().enumerate() {
                let QuickItem::Symbol { path, .. } = item else {
                    continue;
                };
                if let Some((file_score, _)) =
                    match_pattern(matcher, hay_buf, indices, path, &file_pat)
                {
                    candidates.push((file_score, idx));
                }
            }
        });
        let mut scored: Vec<(i32, usize, Vec<usize>)> = Vec::new();
        if let Some(sym_pat) = sym_pat {
            with_fuzzy(false, |matcher, hay_buf, indices| {
                for (file_score, idx) in candidates {
                    if let Some((sym_score, pos)) =
                        match_pattern(matcher, hay_buf, indices, items[idx].match_text(), &sym_pat)
                    {
                        scored.push((file_score.saturating_add(sym_score), idx, pos));
                    }
                }
            });
        } else {
            scored.extend(
                candidates
                    .into_iter()
                    .map(|(file_score, idx)| (file_score, idx, Vec::new())),
            );
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        return scored.into_iter().map(|(_, idx, pos)| (idx, pos)).collect();
    }
    filter_items_single(items, false, trimmed)
}

fn filter_items_single(
    items: &[QuickItem],
    symbols_only: bool,
    query: &str,
) -> Vec<(usize, Vec<usize>)> {
    if query.is_empty() {
        return items
            .iter()
            .enumerate()
            .filter(|(_, item)| symbols_only == item.is_symbol())
            .map(|(idx, _)| (idx, Vec::new()))
            .collect();
    }
    let pattern = parse_fuzzy_pattern(query);
    let mut scored: Vec<(i32, usize, Vec<usize>)> = Vec::new();
    with_fuzzy(!symbols_only, |matcher, hay_buf, indices| {
        for (idx, item) in items.iter().enumerate() {
            if symbols_only != item.is_symbol() {
                continue;
            }
            if let Some((score, pos)) =
                match_pattern(matcher, hay_buf, indices, item.match_text(), &pattern)
            {
                scored.push((score, idx, pos));
            }
        }
    });
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, idx, pos)| (idx, pos)).collect()
}

// ---------------------------------------------------------------------------
// 3. Peek Definition & Find References
// ---------------------------------------------------------------------------

/// One definition or reference hit returned by [`peek_symbol`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeekHit {
    pub path: String,
    /// 1-based line number.
    pub line: usize,
    /// The matched line text (trimmed of trailing newline).
    pub text: String,
    /// Small context snippet `(1-based line_no, text)` around `line`.
    pub snippet: Vec<(usize, String)>,
    /// Whether this hit is a definition (vs reference).
    pub is_def: bool,
    /// If this file & line is inside the current review diff, `(fi, hi, li)`.
    pub diff_loc: Option<(usize, usize, Option<usize>)>,
}

/// Result of looking up a symbol across the repository.
#[derive(Clone, Debug, Default)]
pub struct PeekResult {
    pub symbol: String,
    pub defs: Vec<PeekHit>,
    pub refs: Vec<PeekHit>,
    pub truncated: bool,
}

/// Run [`peek_symbol`] on a background thread, so a repo-wide search never blocks the
/// interface. The result arrives on the returned channel; call [`locate_in_diff`] on it.
pub fn spawn_peek(
    repo: PathBuf,
    symbol: String,
    origin_ext: Option<String>,
) -> mpsc::Receiver<PeekResult> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(peek_symbol(&repo, &symbol, origin_ext.as_deref()));
    });
    rx
}

/// Point each hit that falls on a line of the review's diff at that line.
pub fn locate_in_diff(res: &mut PeekResult, files: &[FileDiff]) {
    if res.defs.is_empty() && res.refs.is_empty() {
        return;
    }
    let index = diff_line_index(files);
    for hit in res.defs.iter_mut().chain(res.refs.iter_mut()) {
        hit.diff_loc = index
            .get(&(hit.path.as_str(), hit.line))
            .map(|&(fi, hi, li)| (fi, hi, Some(li)));
    }
}

/// Search the repository for definitions and references of `symbol`.
/// Uses `rg` if available on PATH, falling back to `git grep`. Hits have no
/// `diff_loc` until [`locate_in_diff`] fills it in.
pub fn peek_symbol(repo: &Path, symbol: &str, origin_ext: Option<&str>) -> PeekResult {
    let symbol = symbol.trim();
    if !is_ident(symbol) {
        return PeekResult {
            symbol: symbol.to_owned(),
            ..Default::default()
        };
    }
    let hits = grep_rg(repo, symbol).unwrap_or_else(|| grep_git(repo, symbol));
    classify_hits(repo, symbol, origin_ext, hits)
}

/// One line a search matched: repo-relative path, 1-based line number, the line.
type GrepHit = (String, usize, String);

/// Sort `raw_hits` into definitions and references of `symbol`, with snippets.
fn classify_hits(
    repo: &Path,
    symbol: &str,
    origin_ext: Option<&str>,
    raw_hits: Vec<GrepHit>,
) -> PeekResult {
    let mut res = PeekResult {
        symbol: symbol.to_owned(),
        ..Default::default()
    };

    // Cache file contents so we only read each matched file once for snippets.
    let mut file_lines: HashMap<String, Vec<String>> = HashMap::new();
    let max_defs = 50usize;
    let max_refs = 120usize;

    // Sort hits so same-extension files come first, then by path & line.
    // Precompute the same-extension flag once per hit rather than calling Path::extension on every comparison.
    let origin_ext = origin_ext.filter(|e| !e.is_empty());
    let mut ranked: Vec<(bool, GrepHit)> = raw_hits
        .into_iter()
        .map(|hit| {
            let other_ext = !origin_ext.is_some_and(|oe| {
                Path::new(&hit.0)
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| oe.eq_ignore_ascii_case(e))
            });
            (other_ext, hit)
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.0.cmp(&b.1.0))
            .then_with(|| a.1.1.cmp(&b.1.1))
    });

    for (_, (path, line_no, content)) in ranked {
        if res.defs.len() >= max_defs && res.refs.len() >= max_refs {
            res.truncated = true;
            break;
        }
        let pack = packs::for_file(&path, None);
        let is_def = packs::definition_in(pack, &content).is_some_and(|(n, _)| n == symbol);
        if is_def && res.defs.len() >= max_defs {
            res.truncated = true;
            continue;
        }
        if !is_def && res.refs.len() >= max_refs {
            res.truncated = true;
            continue;
        }
        let lines = file_lines
            .entry(path.clone())
            .or_insert_with(|| read_snippet_lines(&repo.join(&path)));
        let snippet = build_snippet(lines, line_no, &content);
        let hit = PeekHit {
            path,
            line: line_no,
            text: content,
            snippet,
            is_def,
            diff_loc: None,
        };
        if is_def {
            res.defs.push(hit);
        } else {
            res.refs.push(hit);
        }
    }
    res
}

/// Maximum raw hits streamed from `rg` / `git grep` before stopping early.
const MAX_GREP_HITS: usize = 5_000;
/// Maximum bytes kept per matched line from grep stdout (caps minified lines).
const MAX_GREP_LINE_BYTES: usize = 16 * 1024;

/// Search with ripgrep: fast, and it skips what `.gitignore` ignores. `None` when `rg`
/// isn't installed or fails, so the caller falls back to [`grep_git`]. It searches the
/// same files `git grep --untracked` does: hidden ones too, but not `.git` itself.
fn grep_rg(repo: &Path, symbol: &str) -> Option<Vec<GrepHit>> {
    let mut cmd = Command::new("rg");
    cmd.current_dir(repo).args([
        // The user's ripgreprc could change the output (`--column`, `--json`).
        "--no-config",
        "--no-heading",
        "--line-number",
        "--null",
        "--color=never",
        "--hidden",
        "--glob=!.git",
        "--fixed-strings",
        "--word-regexp",
        "--max-filesize=1M",
        "--",
        symbol,
    ]);
    grep_rg_cmd(cmd)
}

fn grep_rg_cmd(cmd: Command) -> Option<Vec<GrepHit>> {
    let (hits, capped, status) = run_grep_stream(cmd)?;
    // 0 = matches found, 1 = no match, 2 = partial error (e.g. unreadable path)
    // where valid matches may still have been emitted.
    if capped
        || status.success()
        || status.code() == Some(1)
        || (status.code() == Some(2) && !hits.is_empty())
    {
        Some(hits)
    } else {
        None
    }
}

/// Search with `git grep`, which every repository verdict reviews has.
fn grep_git(repo: &Path, symbol: &str) -> Vec<GrepHit> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "grep",
            "-n",
            "-z",
            "-I",
            "-w",
            "--untracked",
            "-F",
            "-e",
            symbol,
        ]);
    let Some((hits, capped, status)) = run_grep_stream(cmd) else {
        return Vec::new();
    };
    if capped || status.success() || status.code() == Some(1) || !hits.is_empty() {
        hits
    } else {
        Vec::new()
    }
}

fn run_grep_stream(mut cmd: Command) -> Option<(Vec<GrepHit>, bool, std::process::ExitStatus)> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (hits, capped) = stream_grep(
        std::io::BufReader::new(stdout),
        MAX_GREP_HITS,
        MAX_GREP_LINE_BYTES,
    );
    if capped {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    Some((hits, capped, status))
}

fn read_line_bounded(
    reader: &mut impl std::io::BufRead,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            return Ok(total);
        }
        let (done, chunk_len) = match avail.iter().position(|&b| b == b'\n') {
            Some(pos) => (true, pos + 1),
            None => (false, avail.len()),
        };
        if buf.len() < max_bytes {
            let keep = chunk_len.min(max_bytes - buf.len());
            buf.extend_from_slice(&avail[..keep]);
        }
        reader.consume(chunk_len);
        total += chunk_len;
        if done {
            return Ok(total);
        }
    }
}

fn stream_grep(
    mut reader: impl std::io::BufRead,
    max_hits: usize,
    max_line_bytes: usize,
) -> (Vec<GrepHit>, bool) {
    let mut hits = Vec::new();
    let mut buf = Vec::new();
    while hits.len() < max_hits {
        match read_line_bounded(&mut reader, &mut buf, max_line_bytes) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if let Some(hit) = parse_grep_line(&buf) {
                    hits.push(hit);
                }
            }
        }
    }
    let capped = hits.len() >= max_hits;
    (hits, capped)
}

/// Read one `rg --null` or `git grep -z` line. Both end the path with a NUL, so a
/// path may contain `:`. After the line number, rg writes `:` and git grep a NUL.
fn parse_grep_line(raw: &[u8]) -> Option<GrepHit> {
    let line = String::from_utf8_lossy(raw);
    let line = line.trim_end_matches(['\n', '\r']);
    let (path, rest) = line.split_once('\0')?;
    let (line_no, content) = rest.split_once(['\0', ':'])?;
    Some((
        path.replace('\\', "/"),
        line_no.parse().ok()?,
        content.to_owned(),
    ))
}

#[cfg(test)]
fn parse_grep(out: &[u8]) -> Vec<GrepHit> {
    stream_grep(std::io::Cursor::new(out), usize::MAX, usize::MAX).0
}

/// Maximum file size read into memory to expand a peek snippet (1 MiB, matching
/// `rg --max-filesize=1M`). Larger files fall back to the matched line alone.
const MAX_SNIPPET_FILE_BYTES: u64 = 1024 * 1024;

fn read_snippet_lines(path: &Path) -> Vec<String> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if file
        .metadata()
        .is_ok_and(|m| m.len() > MAX_SNIPPET_FILE_BYTES)
    {
        return Vec::new();
    }
    let mut buf = String::new();
    if file
        .take(MAX_SNIPPET_FILE_BYTES + 1)
        .read_to_string(&mut buf)
        .is_err()
        || buf.len() as u64 > MAX_SNIPPET_FILE_BYTES
    {
        return Vec::new();
    }
    buf.lines().map(String::from).collect()
}

fn build_snippet(lines: &[String], line_no: usize, fallback: &str) -> Vec<(usize, String)> {
    if lines.is_empty() || line_no == 0 || line_no > lines.len() {
        return vec![(line_no, fallback.to_owned())];
    }
    let idx = line_no - 1;
    let start = idx.saturating_sub(2);
    let end = (idx + 9).min(lines.len());
    (start..end).map(|i| (i + 1, lines[i].clone())).collect()
}

/// Where each line of the diff is, by path and working-tree line number, as
/// `(fi, hi, li)`. Grep reports working-tree line numbers, so only the new side is
/// indexed. A line outside every hunk isn't in the diff, so the caller opens the
/// editor for it instead.
fn diff_line_index(files: &[FileDiff]) -> HashMap<(&str, usize), (usize, usize, usize)> {
    let mut index = HashMap::new();
    for (fi, f) in files.iter().enumerate() {
        for (hi, h) in f.hunks.iter().enumerate() {
            for (li, l) in h.lines.iter().enumerate() {
                if let Some(n) = l.new_no {
                    // Hunks don't overlap; should two ever share a line, the first wins.
                    index.entry((f.path.as_str(), n)).or_insert((fi, hi, li));
                }
            }
        }
    }
    index
}

// ---------------------------------------------------------------------------
// 3b. The Peek popup: what both interfaces show and how it answers keys
// ---------------------------------------------------------------------------

/// Which list the Peek popup shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PeekTab {
    #[default]
    Definitions,
    References,
}

impl PeekTab {
    pub fn other(self) -> PeekTab {
        match self {
            PeekTab::Definitions => PeekTab::References,
            PeekTab::References => PeekTab::Definitions,
        }
    }
}

/// `selected` moved by `delta` in a list of `n`, wrapping at both ends.
pub(crate) fn wrap_move(selected: usize, delta: isize, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    (selected.min(n - 1) as isize + delta).rem_euclid(n as isize) as usize
}

/// Quick-Open (`Ctrl+P`) as both interfaces show it: the changed files and the
/// diff's symbols, the query typed so far, and the selected match.
pub struct QuickOpen {
    pub query: String,
    /// Index into [`QuickOpen::matches`].
    selected: usize,
    items: Vec<QuickItem>,
    cache: std::cell::RefCell<QuickOpenCache>,
}

#[derive(Default)]
struct QuickOpenCache {
    query: Option<String>,
    entries: Vec<(usize, Vec<usize>)>,
    #[cfg(test)]
    recomputes: usize,
}

impl QuickOpen {
    /// Quick-Open over `files` as they are now, with an empty query.
    pub fn new(files: &[FileDiff]) -> QuickOpen {
        QuickOpen {
            query: String::new(),
            selected: 0,
            items: collect_quick_items(files),
            cache: std::cell::RefCell::new(QuickOpenCache::default()),
        }
    }

    fn ensure_cache(&self) {
        let mut cache = self.cache.borrow_mut();
        if cache.query.as_deref() == Some(self.query.as_str()) {
            return;
        }
        cache.entries = filter_quick_item_indices(&self.items, &self.query);
        cache.query = Some(self.query.clone());
        #[cfg(test)]
        {
            cache.recomputes += 1;
        }
    }

    /// The items the query matches, best first, with the matched characters.
    pub fn matches(&self) -> Vec<(&QuickItem, Vec<usize>)> {
        self.ensure_cache();
        self.cache
            .borrow()
            .entries
            .iter()
            .map(|(idx, pos)| (&self.items[*idx], pos.clone()))
            .collect()
    }

    pub fn selected(&self) -> usize {
        self.ensure_cache();
        let len = self.cache.borrow().entries.len();
        self.selected.min(len.saturating_sub(1))
    }

    /// Select `idx` in [`QuickOpen::matches`], e.g. for a click.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn select(&mut self, idx: usize) {
        self.ensure_cache();
        let len = self.cache.borrow().entries.len();
        self.selected = idx.min(len.saturating_sub(1));
    }

    pub fn move_by(&mut self, delta: isize) {
        self.ensure_cache();
        let len = self.cache.borrow().entries.len();
        self.selected = wrap_move(self.selected, delta, len);
    }

    /// Call after changing `query`: the selection goes back to the first match.
    pub fn edited(&mut self) {
        self.selected = 0;
        self.cache.get_mut().query = None;
    }

    /// The Command Palette's query, when the one typed here asks for the palette
    /// by starting with `>`.
    pub fn palette_query(&self) -> Option<&str> {
        self.query.strip_prefix('>')
    }

    /// Whether the query looks for symbols (`@name` or `file@name`) rather than files.
    pub fn symbols(&self) -> bool {
        self.query.contains('@')
    }

    /// Go to the selected match ([`QuickItem::go`]). False when nothing matches.
    pub fn go(&self, r: &mut crate::review::Review) -> bool {
        self.ensure_cache();
        let item_idx = {
            let cache = self.cache.borrow();
            let Some(&(idx, _)) = cache
                .entries
                .get(self.selected.min(cache.entries.len().saturating_sub(1)))
            else {
                return false;
            };
            idx
        };
        self.items[item_idx].go(r);
        true
    }
}

/// Picking which identifier to peek at, when `d` has no identifier to go on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeekPicker {
    pub query: String,
    /// Index into [`PeekPicker::matches`].
    pub selected: usize,
    pub candidates: Vec<String>,
}

impl PeekPicker {
    /// The identifiers in hunk `hi` of file `fi`, the line cursor's first when line
    /// mode is on in that hunk. `candidates` is empty when the hunk has none.
    pub fn for_hunk(r: &crate::review::Review, fi: usize, hi: usize) -> PeekPicker {
        let pref = r
            .lines
            .filter(|ls| ls.fi == fi && ls.hi == hi)
            .map(|ls| ls.cursor);
        PeekPicker {
            candidates: identifiers_in_hunk(
                &r.files[fi].hunks[hi],
                packs::for_file(&r.files[fi].path, None),
                pref,
            ),
            ..Default::default()
        }
    }

    /// The candidates the query matches, in their order, with the matched characters.
    pub fn matches(&self) -> Vec<(&str, Vec<usize>)> {
        let q = self.query.trim();
        if q.is_empty() {
            return self
                .candidates
                .iter()
                .map(|c| (c.as_str(), Vec::new()))
                .collect();
        }
        let pattern = parse_fuzzy_pattern(q);
        with_fuzzy(false, |matcher, hay_buf, indices| {
            self.candidates
                .iter()
                .filter_map(|c| {
                    match_pattern(matcher, hay_buf, indices, c, &pattern)
                        .map(|(_, pos)| (c.as_str(), pos))
                })
                .collect()
        })
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn move_by(&mut self, delta: isize) {
        self.selected = wrap_move(self.selected, delta, self.matches().len());
    }

    /// Call after changing `query`: the selection goes back to the first match.
    pub fn edited(&mut self) {
        self.selected = 0;
    }

    /// The symbol `Enter` looks up: the selected match, or the query itself when
    /// nothing matches and it's an identifier.
    pub fn picked(&self) -> Option<String> {
        let matches = self.matches();
        match matches.get(self.selected.min(matches.len().saturating_sub(1))) {
            Some((sym, _)) => Some((*sym).to_owned()),
            None => is_ident(self.query.trim()).then(|| self.query.trim().to_owned()),
        }
    }
}

/// The Peek Definition & Find References popup, as both interfaces show it.
pub enum Peek {
    /// Choosing the identifier to look up.
    Pick(PeekPicker),
    /// The repository search for `symbol` is running; its result arrives on `rx`.
    /// `tab` is the list to show when it does.
    Searching {
        symbol: String,
        tab: PeekTab,
        rx: mpsc::Receiver<PeekResult>,
    },
    /// The definitions and references found.
    View {
        tab: PeekTab,
        /// Index into the active tab's hits.
        selected: usize,
        result: PeekResult,
    },
}

/// Where the popup sends the reviewer for a hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeekGo {
    /// The hit is on a line of the diff: select that hunk, and the line when known.
    Jump {
        fi: usize,
        hi: usize,
        li: Option<usize>,
    },
    /// Open repo-relative `path` at 1-based `line` in the external editor.
    Editor { path: String, line: usize },
}

impl Peek {
    /// Open the popup for `d`: look up the identifier highlighted in the selected
    /// file, or else let the reviewer pick one of the selected hunk's identifiers.
    /// An error says why there's nothing to peek at.
    pub fn start(repo: &Path, r: &crate::review::Review) -> Result<Peek, String> {
        let (fi, hi) = r.sel_pair().ok_or("no hunk selected")?;
        if let Some(ident) = r.highlight_in(fi) {
            return Ok(Peek::search(
                repo,
                r,
                ident.to_owned(),
                PeekTab::Definitions,
            ));
        }
        let picker = PeekPicker::for_hunk(r, fi, hi);
        if picker.candidates.is_empty() {
            return Err("no identifiers found in this hunk".into());
        }
        Ok(Peek::Pick(picker))
    }

    /// Act on `Enter` (or `e`, with `editor`): a jump into the diff is made here,
    /// selecting the hit's line and highlighting the symbol, after which the caller
    /// closes the popup. An editor target is left to the caller to open.
    pub fn enter(&self, r: &mut crate::review::Review, editor: bool) -> Option<PeekGo> {
        let go = self.go(editor)?;
        if let PeekGo::Jump { fi, hi, li } = go {
            r.jump_to(fi, hi, li, self.symbol().map(str::to_owned));
        }
        Some(go)
    }

    /// Start looking up `symbol`, showing `tab` once the result arrives. Hits in files
    /// with the same extension as the selected file come first.
    pub fn search(repo: &Path, r: &crate::review::Review, symbol: String, tab: PeekTab) -> Peek {
        let ext = r
            .cur_file()
            .and_then(|fi| r.files.get(fi))
            .map(|f| f.ext().to_owned());
        Peek::Searching {
            rx: spawn_peek(repo.to_owned(), symbol.clone(), ext),
            symbol,
            tab,
        }
    }

    /// Show the search's result once it has arrived. `Ok(true)` when the popup
    /// changed. An error means the search died without a result: close the popup
    /// and show the message.
    pub fn poll(&mut self, files: &[FileDiff]) -> Result<bool, String> {
        let Peek::Searching { tab, rx, .. } = self else {
            return Ok(false);
        };
        match rx.try_recv() {
            Ok(mut result) => {
                locate_in_diff(&mut result, files);
                // Nothing to define it, but uses: show the uses instead of an empty list.
                let tab = match *tab {
                    PeekTab::Definitions if result.defs.is_empty() && !result.refs.is_empty() => {
                        PeekTab::References
                    }
                    t => t,
                };
                *self = Peek::View {
                    tab,
                    selected: 0,
                    result,
                };
                Ok(true)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => Err("symbol search failed".into()),
        }
    }

    /// The symbol being looked up, once it's been picked.
    pub fn symbol(&self) -> Option<&str> {
        match self {
            Peek::Pick(_) => None,
            Peek::Searching { symbol, .. } => Some(symbol),
            Peek::View { result, .. } => Some(&result.symbol),
        }
    }

    /// What the search found, once it's done.
    pub fn result(&self) -> Option<&PeekResult> {
        match self {
            Peek::View { result, .. } => Some(result),
            _ => None,
        }
    }

    /// The list shown, or shown once the search is done.
    pub fn tab(&self) -> PeekTab {
        match self {
            Peek::Pick(_) => PeekTab::Definitions,
            Peek::Searching { tab, .. } | Peek::View { tab, .. } => *tab,
        }
    }

    /// The active tab's hits: none until the search is done.
    pub fn hits(&self) -> &[PeekHit] {
        match self {
            Peek::View { tab, result, .. } => match tab {
                PeekTab::Definitions => &result.defs,
                PeekTab::References => &result.refs,
            },
            _ => &[],
        }
    }

    /// The selected hit's index, within [`Peek::hits`] when there are any.
    pub fn selected(&self) -> usize {
        match self {
            Peek::View { selected, .. } => (*selected).min(self.hits().len().saturating_sub(1)),
            _ => 0,
        }
    }

    pub fn set_tab(&mut self, to: PeekTab) {
        match self {
            Peek::Searching { tab, .. } => *tab = to,
            Peek::View { tab, selected, .. } => {
                *tab = to;
                *selected = 0;
            }
            Peek::Pick(_) => {}
        }
    }

    pub fn switch_tab(&mut self) {
        self.set_tab(self.tab().other());
    }

    pub fn move_by(&mut self, delta: isize) {
        let n = self.hits().len();
        if let Peek::View { selected, .. } = self {
            *selected = wrap_move(*selected, delta, n);
        }
    }

    pub fn select(&mut self, idx: usize) {
        let n = self.hits().len();
        if let Peek::View { selected, .. } = self {
            *selected = idx.min(n.saturating_sub(1));
        }
    }

    /// Where the selected hit sends the reviewer: into the diff when it's on a line
    /// there, unless `editor` asks for the editor anyway.
    pub fn go(&self, editor: bool) -> Option<PeekGo> {
        let hit = self.hits().get(self.selected())?;
        Some(match hit.diff_loc {
            Some((fi, hi, li)) if !editor => PeekGo::Jump { fi, hi, li },
            _ => PeekGo::Editor {
                path: hit.path.clone(),
                line: hit.line,
            },
        })
    }
}

// ---------------------------------------------------------------------------
// 4. Open in External Editor at file:line
// ---------------------------------------------------------------------------

/// Where to open an external editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorTarget {
    pub path: PathBuf,
    /// 1-based line number.
    pub line: usize,
}

/// How an external editor should be launched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorPlan {
    /// Display name for error/status messages.
    pub name: String,
    /// Executable program.
    pub program: String,
    /// Arguments passed to `program`.
    pub args: Vec<String>,
    /// True for terminal editors (`vim`, `nvim`, `hx`, `nano`, `emacs -nw`), false for GUI editors.
    pub is_terminal: bool,
}

/// Determine the current file & 1-based line number from a `Review`'s selection.
pub fn current_editor_target(
    repo: &Path,
    r: &crate::review::Review,
) -> Result<EditorTarget, String> {
    let (fi, hi) = r
        .sel_pair()
        .ok_or_else(|| "no hunk selected to open".to_owned())?;
    let file = &r.files[fi];
    let hunk = &file.hunks[hi];
    let line = if let Some(ls) = r.lines
        && ls.fi == fi
        && ls.hi == hi
    {
        working_line(&hunk.lines, ls.cursor)
    } else {
        first_change_line(&hunk.lines)
    }
    .unwrap_or(1);
    let abs = repo.join(&file.path);
    if !abs.exists() {
        return Err(format!("{} is not in the working tree", file.path));
    }
    Ok(EditorTarget { path: abs, line })
}

/// Working-tree line number of `lines[li]`. A removed line no longer exists there, so
/// it maps to where it used to be: the next surviving line, or one past the previous one.
pub fn working_line(lines: &[DLine], li: usize) -> Option<usize> {
    let l = lines.get(li)?;
    if let Some(n) = l.new_no {
        return Some(n);
    }
    if let Some(n) = lines[li + 1..].iter().find_map(|l| l.new_no) {
        return Some(n);
    }
    lines[..li]
        .iter()
        .rev()
        .find_map(|l| l.new_no)
        .map(|n| n + 1)
}

/// Working-tree line number of the first changed line in `lines` (or of the first line).
pub fn first_change_line(lines: &[DLine]) -> Option<usize> {
    let li = lines.iter().position(|l| l.kind != Kind::Ctx).unwrap_or(0);
    working_line(lines, li)
}

/// Resolve the editor command from `[ui] editor`, `$VISUAL`, or `$EDITOR`.
pub fn resolve_editor_spec(config_editor: Option<&str>) -> Option<String> {
    if let Some(e) = config_editor.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(e.to_owned());
    }
    ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty())
}

/// Build an [`EditorPlan`] for opening `target` in `editor_spec`.
pub fn build_editor_plan(editor_spec: &str, target: &EditorTarget) -> Option<EditorPlan> {
    let tokens: Vec<String> = split_command(editor_spec);
    let program = tokens.first()?.clone();
    if program.trim().is_empty() {
        return None;
    }
    let extra = &tokens[1..];
    let file_str = target.path.to_string_lossy().into_owned();
    let line_str = target.line.max(1).to_string();

    let base = Path::new(&program)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&program)
        .to_ascii_lowercase();

    let is_terminal = is_terminal_editor(&base, extra);

    // Explicit template placeholders `{file}` / `{line}` in config.
    if tokens
        .iter()
        .any(|t| t.contains("{file}") || t.contains("{line}"))
    {
        let fill = |a: &String| expand_editor_template(a, &file_str, &line_str);
        let program = fill(&program);
        let mut args: Vec<String> = extra.iter().map(fill).collect();
        // A template that only places the line still needs the file.
        if !tokens.iter().any(|t| t.contains("{file}")) {
            args.push(file_str);
        }
        return Some(EditorPlan {
            name: program.clone(),
            program,
            args,
            is_terminal,
        });
    }

    let mut args: Vec<String> = extra.to_vec();
    match base.as_str() {
        "code" | "code-insiders" | "cursor" | "windsurf" | "codium" | "vscodium" => {
            args.push("--goto".into());
            args.push(format!("{file_str}:{line_str}"));
        }
        "zed" | "zeditor" | "subl" | "sublime_text" | "hx" | "helix" | "micro" => {
            args.push(format!("{file_str}:{line_str}"));
        }
        "vim" | "nvim" | "vi" | "gvim" | "mvim" | "nano" | "emacs" | "emacsclient" | "kak" => {
            args.push(format!("+{line_str}"));
            args.push(file_str);
        }
        "idea" | "rustrover" | "goland" | "pycharm" | "webstorm" | "clion" | "phpstorm"
        | "rubymine" | "rider" | "fleet" => {
            args.push("--line".into());
            args.push(line_str);
            args.push(file_str);
        }
        "kate" => {
            args.push("-l".into());
            args.push(line_str);
            args.push(file_str);
        }
        _ => {
            // Unknown editor: pass file path directly.
            args.push(file_str);
        }
    }

    Some(EditorPlan {
        name: program.clone(),
        program,
        args,
        is_terminal,
    })
}

/// Single-pass replacement of `{file}` and `{line}` so a file path containing
/// the literal substring `{line}` (or `{file}`) is never rewritten a second time.
fn expand_editor_template(s: &str, file: &str, line: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("{file}") {
            out.push_str(file);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{line}") {
            out.push_str(line);
            rest = after;
        } else {
            let skip = ch.len_utf8();
            let next = rest[skip..].find('{').map_or(rest.len(), |i| skip + i);
            out.push_str(&rest[..next]);
            rest = &rest[next..];
        }
    }
    out
}

fn is_terminal_editor(base: &str, extra: &[String]) -> bool {
    match base {
        "vim" | "nvim" | "vi" | "hx" | "helix" | "nano" | "micro" | "kak" | "joe" | "ed" => true,
        "emacs" | "emacsclient" => extra.iter().any(|a| a == "-nw" || a == "-t"),
        _ => false,
    }
}

/// Split an editor command into words, the way a shell does, without running one:
/// whitespace separates words, and quotes keep them together. A backslash escapes
/// the next character outside quotes, and `"`, `\`, `$` or `` ` `` inside double
/// quotes; in single quotes it's literal. On Windows a backslash is always literal,
/// because it's the path separator there (`C:\Tools\editor.exe`).
fn split_command(s: &str) -> Vec<String> {
    split_words(s, !cfg!(windows))
}

fn split_words(s: &str, backslash_escapes: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    // Whether a word has started, so a quoted empty string (`""`) is still one.
    let mut word = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"')
                if c == '\\'
                    && backslash_escapes
                    && chars
                        .peek()
                        .is_some_and(|n| matches!(n, '"' | '\\' | '$' | '`')) =>
            {
                cur.extend(chars.next());
            }
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word = true;
            }
            None if c == '\\' && backslash_escapes => {
                // A trailing backslash has nothing to escape: keep it.
                cur.push(chars.next().unwrap_or('\\'));
                word = true;
            }
            None if c.is_whitespace() => {
                if word {
                    out.push(std::mem::take(&mut cur));
                    word = false;
                }
            }
            None => {
                cur.push(c);
                word = true;
            }
        }
    }
    if word {
        out.push(cur);
    }
    out
}

/// Spawn a detached editor process (for GUI editors, or a terminal editor wrapped in `[ui] terminal`).
pub fn spawn_editor_detached(plan: &EditorPlan, terminal: &[String]) -> Result<(), String> {
    if plan.is_terminal {
        if terminal.is_empty() {
            return Err(format!(
                "`{}` is a terminal editor; set `[ui] editor = \"code\"` or `[ui] terminal` in config.toml",
                plan.name
            ));
        }
        let mut cmd = Command::new(&terminal[0]);
        cmd.args(&terminal[1..]).arg(&plan.program).args(&plan.args);
        spawn_detached(cmd).map_err(|e| format!("could not launch `{}`: {e}", terminal[0]))
    } else {
        let mut cmd = Command::new(&plan.program);
        cmd.args(&plan.args);
        spawn_detached(cmd).map_err(|e| format!("could not launch `{}`: {e}", plan.name))
    }
}

/// Start `cmd` with no stdio and don't wait for it. A thread waits for it to exit
/// instead, so it doesn't linger as a zombie process until verdict quits.
fn spawn_detached(mut cmd: Command) -> std::io::Result<()> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ident_at_char_extracts_whole_word() {
        let line = "    let count_items = total_count + 1;";
        assert_eq!(ident_at_char(line, 8), Some("count_items".into()));
        assert_eq!(ident_at_char(line, 18), Some("count_items".into()));
        assert_eq!(ident_at_char(line, 0), None);
        assert_eq!(ident_at_char(line, 36), None); // '1'
    }

    #[test]
    fn find_occurrences_respects_word_boundaries() {
        let line = "foo + foo_bar + bar_foo + foo()";
        let hits = find_occurrences(line, "foo");
        assert_eq!(hits, vec![0..3, 26..29]);
    }

    #[test]
    fn definitions_come_from_the_files_pack_or_any_pack_when_none_covers_it() {
        let def = |path: &str, line: &str| packs::definition_in(packs::for_file(path, None), line);
        let named = |n: &str, k: &'static str| Some((n.to_owned(), k));
        assert_eq!(
            def("a.rs", "pub(crate) struct Totals {"),
            named("Totals", "struct")
        );
        assert_eq!(def("a.rs", "pub const fn limit() {"), named("limit", "fn"));
        assert_eq!(
            def("a.rs", "static mut COUNT: u8 = 0;"),
            named("COUNT", "const")
        );
        assert_eq!(def("a.rs", "macro_rules! hit {"), named("hit", "macro"));
        assert_eq!(
            def("a.ts", "export interface Props {"),
            named("Props", "iface")
        );
        assert_eq!(def("a.go", "type Server struct {"), named("Server", "type"));
        assert_eq!(def("a.kt", "enum class Color {"), named("Color", "enum"));
        assert_eq!(def("a.rb", "module Billing"), named("Billing", "mod"));
        // A JS `const` is a symbol at the top level only: locals would turn every
        // function's `result` into a definition when peeking.
        assert_eq!(
            def("a.ts", "export const handler = () => {"),
            named("handler", "const")
        );
        assert_eq!(def("a.ts", "    const result = total();"), None);
        // A pack's patterns stay out of the files of other packs.
        assert_eq!(def("a.py", "struct Totals {"), None);
        // No pack covers C or C#: every pack's patterns apply, the general pack's too.
        assert_eq!(def("a.c", "#define MAX 3"), named("MAX", "const"));
        assert_eq!(
            def("a.cs", "public sealed class Cart {"),
            named("Cart", "class")
        );
        assert_eq!(def("a.zig", "fn add(a: i32) i32 {"), named("add", "fn"));
    }

    #[test]
    fn keywords_of_the_files_pack_and_the_general_pack_come_last() {
        let rust = packs::for_file("a.rs", None);
        let python = packs::for_file("a.py", None);
        let line = "if let Some(x) = None { return total; }";
        assert_eq!(
            identifiers_in_line(line, rust),
            ["total", "if", "let", "Some", "None", "return"]
        );
        // `Some` is Rust's, not Python's.
        assert_eq!(
            identifiers_in_line(line, python),
            ["Some", "total", "if", "let", "None", "return"]
        );
    }

    #[test]
    fn fuzzy_score_ranks_tight_boundary_matches_higher() {
        let (s1, _) = fuzzy_score("src/ui/gui/code.rs", "code").unwrap();
        let (s2, _) = fuzzy_score("src/commands/setup_old_data_extra.rs", "code").unwrap();
        assert!(s1 > s2, "expected {s1} > {s2}");
        // Optimal DP picks the contiguous filename match over earlier scattered letters.
        let (_, pos) = fuzzy_score("src/config/code.rs", "code").unwrap();
        assert_eq!(pos, [11, 12, 13, 14]);
        assert!(fuzzy_score("src/main.rs", "zzz").is_none());
    }

    #[test]
    fn build_editor_plan_detects_common_editors() {
        let t = EditorTarget {
            path: PathBuf::from("/repo/src/main.rs"),
            line: 42,
        };
        let p = build_editor_plan("code", &t).unwrap();
        assert!(!p.is_terminal);
        assert_eq!(p.args, vec!["--goto", "/repo/src/main.rs:42"]);

        let p = build_editor_plan("nvim", &t).unwrap();
        assert!(p.is_terminal);
        assert_eq!(p.args, vec!["+42", "/repo/src/main.rs"]);

        let p = build_editor_plan("zed", &t).unwrap();
        assert!(!p.is_terminal);
        assert_eq!(p.args, vec!["/repo/src/main.rs:42"]);

        let p = build_editor_plan("myed --open {file} --at {line}", &t).unwrap();
        assert_eq!(p.args, vec!["--open", "/repo/src/main.rs", "--at", "42"]);

        let p = build_editor_plan("myed --line {line}", &t).unwrap();
        assert_eq!(p.args, vec!["--line", "42", "/repo/src/main.rs"]);
    }

    #[test]
    fn working_line_maps_removed_lines_to_the_new_side() {
        let l = |kind, old: Option<usize>, new: Option<usize>| {
            DLine::new(kind, old, new, String::new())
        };
        // An earlier hunk shifted lines: old 100 sits at new 140.
        let lines = vec![
            l(Kind::Ctx, Some(99), Some(139)),
            l(Kind::Del, Some(100), None),
            l(Kind::Ctx, Some(101), Some(140)),
        ];
        assert_eq!(working_line(&lines, 1), Some(140));
        assert_eq!(first_change_line(&lines), Some(140));
        // A trailing deletion maps one past the previous surviving line.
        let tail = vec![
            l(Kind::Ctx, Some(9), Some(20)),
            l(Kind::Del, Some(10), None),
        ];
        assert_eq!(working_line(&tail, 1), Some(21));
    }

    #[test]
    fn peek_symbol_finds_defs_and_refs_in_repo() {
        let dir = crate::testutil::repo("peek");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn compute_total(x: i32) -> i32 {\n    x + 1\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/main.rs"),
            "fn main() {\n    let v = compute_total(5);\n    println!(\"{v}\");\n}\n",
        )
        .unwrap();
        crate::testutil::git(&dir, &["add", "-A"]);
        crate::testutil::git(&dir, &["commit", "-qm", "init"]);

        let res = spawn_peek(dir.to_path_buf(), "compute_total".into(), Some("rs".into()))
            .recv()
            .unwrap();
        assert_eq!(res.defs.len(), 1);
        assert_eq!(res.defs[0].path, "src/lib.rs");
        assert_eq!(res.defs[0].line, 1);
        assert_eq!(res.refs.len(), 1);
        assert_eq!(res.refs[0].path, "src/main.rs");
        assert_eq!(res.refs[0].line, 2);
    }

    /// A repository with `compute` in the places the two searches used to disagree on.
    fn grep_repo(name: &str) -> crate::testutil::TestDir {
        let dir = crate::testutil::repo(name);
        let write = |p: &str, t: &str| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        write(
            "src/lib.rs",
            "pub fn compute() {}\n// computed, not compute_all\n",
        );
        write(".github/ci.yml", "run: compute\n");
        write(".gitignore", "ignored.txt\n");
        write("ignored.txt", "compute\n");
        // A path with a colon, where the line number used to be looked for.
        if !cfg!(windows) {
            write("odd:name.txt", "x\ncompute: 1\n");
        }
        crate::testutil::git(&dir, &["add", "-A"]);
        crate::testutil::git(&dir, &["commit", "-qm", "init"]);
        write("new.rs", "compute();\n");
        dir
    }

    fn sorted(mut hits: Vec<GrepHit>) -> Vec<GrepHit> {
        hits.sort();
        hits
    }

    fn expected_hits() -> Vec<GrepHit> {
        let mut want = vec![
            (".github/ci.yml".into(), 1, "run: compute".into()),
            ("new.rs".into(), 1, "compute();".into()),
            ("src/lib.rs".into(), 1, "pub fn compute() {}".into()),
        ];
        if !cfg!(windows) {
            want.push(("odd:name.txt".into(), 2, "compute: 1".into()));
        }
        sorted(want)
    }

    #[test]
    fn git_grep_finds_tracked_hidden_untracked_and_odd_paths_but_not_ignored() {
        let dir = grep_repo("grep-git");
        assert_eq!(sorted(grep_git(&dir, "compute")), expected_hits());
    }

    #[test]
    fn ripgrep_finds_the_same_lines_as_git_grep() {
        let dir = grep_repo("grep-rg");
        let Some(hits) = grep_rg(&dir, "compute") else {
            eprintln!("rg is not installed; skipping");
            return;
        };
        assert_eq!(sorted(hits), expected_hits());
        assert_eq!(sorted(grep_git(&dir, "compute")), expected_hits());
    }

    #[test]
    fn parse_grep_reads_both_separators_and_keeps_colons_in_paths_and_text() {
        let out = b"a:b.rs\x0012:let x = y: z;\r\nsrc\\c.rs\x003\x00c::d\nbroken line\n";
        assert_eq!(
            parse_grep(out),
            [
                ("a:b.rs".to_owned(), 12, "let x = y: z;".to_owned()),
                ("src/c.rs".to_owned(), 3, "c::d".to_owned()),
            ]
        );
    }

    #[test]
    fn classify_hits_puts_definitions_first_and_same_extension_files_first() {
        let dir = crate::testutil::temp_dir("classify");
        let hits = vec![
            ("b.py".into(), 1, "def compute(): pass".into()),
            ("z.rs".into(), 4, "compute();".into()),
            ("a.rs".into(), 2, "fn compute() {}".into()),
            ("a.py".into(), 9, "compute()".into()),
        ];
        let res = classify_hits(&dir, "compute", Some("rs"), hits);
        let paths = |h: &[PeekHit]| h.iter().map(|h| h.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&res.defs), ["a.rs", "b.py"]);
        assert_eq!(paths(&res.refs), ["z.rs", "a.py"]);
        // The file isn't on disk: the snippet is the matched line alone.
        assert_eq!(res.defs[0].snippet, [(2, "fn compute() {}".to_owned())]);
        assert!(!res.truncated);
    }

    #[test]
    fn locate_in_diff_matches_only_new_side_lines_inside_hunks() {
        let l = |kind, old: Option<usize>, new: Option<usize>| {
            DLine::new(kind, old, new, String::new())
        };
        let hunk = |lines| Hunk {
            lines,
            ..Hunk::placeholder("@@", String::new())
        };
        let files = [FileDiff {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: Vec::new(),
            new_bytes: Vec::new(),
            hunks: vec![
                hunk(vec![
                    l(Kind::Del, Some(50), None),
                    l(Kind::Ctx, Some(51), Some(10)),
                ]),
                hunk(vec![l(Kind::Add, None, Some(50))]),
            ],
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            old: Vec::new(),
            new: Vec::new(),
            split_ops: Vec::new(),
        }];
        let mut res = PeekResult {
            refs: vec![
                // Old line 50 was deleted in the first hunk; new line 50 is in the second.
                hit("a.rs", 50, None),
                hit("a.rs", 10, None),
                hit("a.rs", 300, None),
                hit("b.rs", 50, None),
            ],
            ..Default::default()
        };
        locate_in_diff(&mut res, &files);
        let locs: Vec<_> = res.refs.iter().map(|h| h.diff_loc).collect();
        assert_eq!(
            locs,
            [Some((0, 1, Some(0))), Some((0, 0, Some(1))), None, None]
        );
    }

    #[test]
    fn quick_open_selects_goes_and_hands_off_to_the_palette() {
        let mut r = crate::review::tests::review();
        let mut qo = QuickOpen::new(&r.files);
        assert_eq!(qo.matches().len(), 2, "both files");
        qo.move_by(-1);
        assert_eq!(qo.selected(), 1);
        qo.query = "b.txt".into();
        qo.edited();
        assert_eq!(qo.selected(), 0);
        assert!(qo.go(&mut r));
        assert_eq!(r.cur_file(), Some(1));

        qo.query = "zzz".into();
        qo.edited();
        assert!(!qo.go(&mut r));
        assert_eq!(qo.palette_query(), None);
        qo.query = ">quit".into();
        assert_eq!(qo.palette_query(), Some("quit"));
        qo.query = " @x".into();
        assert!(qo.symbols());
    }

    #[test]
    fn wrap_move_wraps_at_both_ends_and_survives_an_empty_or_shrunk_list() {
        assert_eq!(wrap_move(0, -1, 3), 2);
        assert_eq!(wrap_move(2, 1, 3), 0);
        assert_eq!(wrap_move(1, 1, 3), 2);
        assert_eq!(wrap_move(5, 0, 0), 0);
        // The list got shorter under the selection: start from its last item.
        assert_eq!(wrap_move(9, -1, 3), 1);
    }

    fn picker(query: &str) -> PeekPicker {
        PeekPicker {
            query: query.into(),
            selected: 0,
            candidates: vec!["total".into(), "to_vec".into(), "main".into()],
        }
    }

    #[test]
    fn picker_matches_in_order_and_enter_takes_the_selected_match() {
        let mut p = picker("to");
        let names: Vec<&str> = p.matches().into_iter().map(|(c, _)| c).collect();
        assert_eq!(names, ["total", "to_vec"]);
        p.move_by(1);
        assert_eq!(p.picked().as_deref(), Some("to_vec"));
        p.move_by(1);
        assert_eq!(p.picked().as_deref(), Some("total"));
        // Typing narrows the list; the selection starts over.
        p.query.push('t');
        p.edited();
        assert_eq!(p.picked().as_deref(), Some("total"));
    }

    #[test]
    fn picker_looks_up_a_typed_identifier_that_matches_no_candidate() {
        assert_eq!(
            picker(" other_name ").picked().as_deref(),
            Some("other_name")
        );
        assert_eq!(picker("not an ident").picked(), None);
    }

    fn hit(path: &str, line: usize, diff_loc: Option<(usize, usize, Option<usize>)>) -> PeekHit {
        PeekHit {
            path: path.into(),
            line,
            text: String::new(),
            snippet: Vec::new(),
            is_def: false,
            diff_loc,
        }
    }

    /// A popup whose search is running, and the sender that finishes it.
    fn searching(tab: PeekTab) -> (Peek, mpsc::Sender<PeekResult>) {
        let (tx, rx) = mpsc::channel();
        let peek = Peek::Searching {
            symbol: "total".into(),
            tab,
            rx,
        };
        (peek, tx)
    }

    #[test]
    fn poll_shows_the_asked_tab_unless_definitions_are_empty_and_references_are_not() {
        let only_refs = PeekResult {
            symbol: "total".into(),
            refs: vec![hit("a.rs", 3, None)],
            ..Default::default()
        };
        let (mut p, tx) = searching(PeekTab::Definitions);
        assert_eq!(p.poll(&[]), Ok(false));
        assert!(p.hits().is_empty());
        tx.send(only_refs.clone()).unwrap();
        assert_eq!(p.poll(&[]), Ok(true));
        assert_eq!(p.tab(), PeekTab::References);
        assert_eq!(p.symbol(), Some("total"));

        // Nothing at all: the asked-for tab stays, empty.
        let (mut p, tx) = searching(PeekTab::Definitions);
        tx.send(PeekResult::default()).unwrap();
        p.poll(&[]).unwrap();
        assert_eq!(p.tab(), PeekTab::Definitions);

        // Switching tabs while the search runs is kept.
        let (mut p, tx) = searching(PeekTab::Definitions);
        p.switch_tab();
        tx.send(only_refs).unwrap();
        p.poll(&[]).unwrap();
        assert_eq!(p.tab(), PeekTab::References);
    }

    #[test]
    fn poll_reports_a_search_that_died_without_a_result() {
        let (mut p, tx) = searching(PeekTab::Definitions);
        drop(tx);
        assert_eq!(p.poll(&[]), Err("symbol search failed".into()));
    }

    #[test]
    fn enter_jumps_into_the_diff_or_opens_the_editor_and_e_always_opens_it() {
        let mut p = Peek::View {
            tab: PeekTab::References,
            selected: 0,
            result: PeekResult {
                refs: vec![hit("a.rs", 3, Some((0, 1, Some(2)))), hit("b.rs", 7, None)],
                ..Default::default()
            },
        };
        assert_eq!(
            p.go(false),
            Some(PeekGo::Jump {
                fi: 0,
                hi: 1,
                li: Some(2)
            })
        );
        let editor = |path: &str, line| {
            Some(PeekGo::Editor {
                path: path.into(),
                line,
            })
        };
        assert_eq!(p.go(true), editor("a.rs", 3));
        p.move_by(1);
        assert_eq!(p.go(false), editor("b.rs", 7));
        p.select(99);
        assert_eq!(p.selected(), 1);
        // The other tab is empty: nothing to go to, and the selection resets.
        p.switch_tab();
        assert_eq!(p.selected(), 0);
        assert_eq!(p.go(false), None);
    }

    /// A review of a.rs, changed from `old` to `new`.
    fn review_of(old: &str, new: &str) -> crate::review::Review {
        let (o, n) = (crate::diff::split_lines(old), crate::diff::split_lines(new));
        let f = FileDiff {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: crate::diff::compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            old: o,
            new: n,
            split_ops: Vec::new(),
        };
        crate::review::Review::new(vec![f], false, crate::git::Source::Worktree)
    }

    #[test]
    fn start_looks_up_the_highlight_in_the_selected_file_or_offers_the_hunks_identifiers() {
        let dir = crate::testutil::temp_dir("peek-start");
        let mut r = review_of("fn a() {}\n", "fn total() {}\n");
        let Ok(Peek::Pick(picker)) = Peek::start(&dir, &r) else {
            panic!("expected the picker");
        };
        assert!(picker.candidates.contains(&"total".to_owned()));
        r.set_highlight(0, Some("total".into()));
        assert!(matches!(
            Peek::start(&dir, &r),
            Ok(Peek::Searching { symbol, .. }) if symbol == "total"
        ));
        // A highlight in another file is someone else's `total`.
        r.highlight = Some((1, "total".into()));
        assert!(matches!(Peek::start(&dir, &r), Ok(Peek::Pick(_))));

        let r = review_of("1\n", "2\n");
        assert_eq!(
            Peek::start(&dir, &r).err().as_deref(),
            Some("no identifiers found in this hunk")
        );
    }

    #[test]
    fn enter_on_a_hit_in_the_diff_jumps_there_and_highlights_the_symbol() {
        let mut r = review_of("fn a() {}\n", "fn total() {}\n");
        let p = Peek::View {
            tab: PeekTab::Definitions,
            selected: 0,
            result: PeekResult {
                symbol: "total".into(),
                defs: vec![hit("a.rs", 1, Some((0, 0, Some(1))))],
                ..Default::default()
            },
        };
        assert!(matches!(p.enter(&mut r, false), Some(PeekGo::Jump { .. })));
        assert_eq!(r.jump_line, Some((0, 0, 1)));
        assert_eq!(r.highlight_in(0), Some("total"));
        // `e` opens the editor and leaves the review where it is.
        r.jump_line = None;
        assert!(matches!(p.enter(&mut r, true), Some(PeekGo::Editor { .. })));
        assert_eq!(r.jump_line, None);
    }

    #[test]
    fn quick_open_goes_to_a_symbols_line_highlighting_it_or_to_a_files_first_hunk() {
        let mut r = review_of("fn a() {}\n", "fn total() {}\n");
        let items = collect_quick_items(&r.files);
        let (sym, _) = filter_quick_items(&items, "@total")[0];
        sym.go(&mut r);
        assert_eq!(r.highlight_in(0), Some("total"));
        assert!(r.jump_line.is_some());
        r.clear_highlight();
        let (file, _) = filter_quick_items(&items, "a.rs")[0];
        file.go(&mut r);
        assert_eq!(r.sel_pair(), Some((0, 0)));
        assert_eq!((r.highlight.as_ref(), r.jump_line), (None, None));
    }

    #[test]
    fn split_words_quotes_and_escapes_like_a_shell() {
        let words = |s| split_words(s, true);
        assert_eq!(words("code --wait"), ["code", "--wait"]);
        assert_eq!(
            words(r#""/opt/My Editor/bin/ed" -n"#),
            ["/opt/My Editor/bin/ed", "-n"]
        );
        assert_eq!(words(r"/opt/My\ Editor/ed"), ["/opt/My Editor/ed"]);
        // Inside double quotes only `"`, `\`, `$` and `` ` `` are escaped.
        assert_eq!(words(r#"ed "say \"hi\" \n""#), ["ed", r#"say "hi" \n"#]);
        // Inside single quotes nothing is.
        assert_eq!(words(r"ed 'a\ b'"), ["ed", r"a\ b"]);
        // A quoted empty word is still a word.
        assert_eq!(words(r#"ed --title "" x"#), ["ed", "--title", "", "x"]);
        assert_eq!(words(r#"ed --opt="a b""#), ["ed", "--opt=a b"]);
        assert_eq!(words("  "), Vec::<String>::new());
        assert_eq!(words(r"ed \"), ["ed", r"\"]);
    }

    #[test]
    fn split_words_keeps_backslashes_in_windows_paths() {
        assert_eq!(
            split_words(r#""C:\Program Files\Ed\ed.exe" C:\x\{file}"#, false),
            [r"C:\Program Files\Ed\ed.exe", r"C:\x\{file}"]
        );
    }

    #[test]
    fn build_editor_plan_fills_a_quoted_template() {
        let target = EditorTarget {
            path: PathBuf::from("/r/a b.rs"),
            line: 7,
        };
        let plan = build_editor_plan(r#""/opt/My Ed/ed" --goto "{file}:{line}""#, &target).unwrap();
        assert_eq!(plan.program, "/opt/My Ed/ed");
        assert_eq!(plan.args, ["--goto", "/r/a b.rs:7"]);
    }

    /// Without someone waiting for it, an editor that exits stays a zombie process
    /// until verdict quits.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_detached_editor_is_reaped_when_it_exits() {
        let dir = crate::testutil::temp_dir("reap");
        let pid_file = dir.join("pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(r#"echo $$ > "$0""#).arg(&pid_file);
        spawn_detached(cmd).unwrap();
        let start = std::time::Instant::now();
        let pid = loop {
            if let Ok(s) = std::fs::read_to_string(&pid_file)
                && s.ends_with('\n')
            {
                break s.trim().to_owned();
            }
            assert!(start.elapsed().as_secs() < 5, "the child never ran");
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        // Its /proc entry goes once it's been waited for; a zombie keeps one.
        let proc_dir = PathBuf::from(format!("/proc/{pid}"));
        while proc_dir.exists() {
            assert!(
                start.elapsed().as_secs() < 5,
                "pid {pid} wasn't reaped: {}",
                std::fs::read_to_string(proc_dir.join("stat")).unwrap_or_default()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn build_editor_plan_does_not_corrupt_paths_containing_placeholders() {
        let target = EditorTarget {
            path: PathBuf::from("/repo/{line}/café/{file}.rs"),
            line: 42,
        };
        let plan = build_editor_plan("myed --goto {file}:{line}", &target).unwrap();
        assert_eq!(plan.args, ["--goto", "/repo/{line}/café/{file}.rs:42"]);
    }

    #[test]
    fn collect_quick_items_prefers_in_hunk_definition_line_over_hunk_header() {
        let l = |kind, old: Option<usize>, new: Option<usize>, text: &str| {
            DLine::new(kind, old, new, text.into())
        };
        let hunk = Hunk {
            header: "@@ -10,4 +10,5 @@ fn target_fn() {".into(),
            lines: vec![
                l(Kind::Ctx, Some(10), Some(10), "// doc comment"),
                l(Kind::Ctx, Some(11), Some(11), "#[inline]"),
                l(Kind::Add, None, Some(12), "pub fn target_fn() {"),
                l(Kind::Ctx, Some(12), Some(13), "    42"),
            ],
            ..Hunk::placeholder("@@ -10,4 +10,5 @@ fn target_fn() {", String::new())
        };
        let file = FileDiff {
            path: "src/lib.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: Vec::new(),
            new_bytes: Vec::new(),
            hunks: vec![hunk],
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            old: Vec::new(),
            new: Vec::new(),
            split_ops: Vec::new(),
        };
        let items = collect_quick_items(&[file]);
        let syms: Vec<_> = items.iter().filter(|i| i.is_symbol()).collect();
        assert_eq!(syms.len(), 1);
        assert!(matches!(
            syms[0],
            QuickItem::Symbol {
                li: Some(2),
                line_no: Some(12),
                name,
                ..
            } if name == "target_fn"
        ));
    }

    #[test]
    fn peek_symbol_trims_whitespace_and_is_ident_rejects_untrimmed() {
        assert!(!is_ident(" foo "));
        assert!(is_ident("foo"));

        let dir = crate::testutil::repo("peek-trim");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn compute_total(x: i32) -> i32 { x + 1 }\nfn main() { compute_total(1); }\n",
        )
        .unwrap();
        crate::testutil::git(&dir, &["add", "-A"]);
        crate::testutil::git(&dir, &["commit", "-qm", "init"]);

        let res = peek_symbol(&dir, "  compute_total\t", Some("rs"));
        assert_eq!(res.symbol, "compute_total");
        assert_eq!(res.defs.len(), 1);
        assert_eq!(res.defs[0].line, 1);
        assert_eq!(res.refs.len(), 1);
        assert_eq!(res.refs[0].line, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_quick_items_supports_file_at_symbol_queries() {
        let items = vec![
            QuickItem::File {
                fi: 0,
                path: "src/alpha.rs".into(),
                added: 1,
                removed: 0,
            },
            QuickItem::Symbol {
                fi: 0,
                hi: 0,
                li: Some(0),
                line_no: Some(1),
                name: "helper".into(),
                kind: "fn",
                path: "src/alpha.rs".into(),
            },
            QuickItem::Symbol {
                fi: 0,
                hi: 0,
                li: Some(3),
                line_no: Some(4),
                name: "other".into(),
                kind: "fn",
                path: "src/alpha.rs".into(),
            },
            QuickItem::File {
                fi: 1,
                path: "src/beta.rs".into(),
                added: 1,
                removed: 0,
            },
            QuickItem::Symbol {
                fi: 1,
                hi: 0,
                li: Some(0),
                line_no: Some(1),
                name: "helper".into(),
                kind: "fn",
                path: "src/beta.rs".into(),
            },
        ];

        // `file@sym` matches only symbols whose path matches `file` and name matches `sym`.
        let hits = filter_quick_items(&items, "beta@help");
        assert_eq!(hits.len(), 1);
        assert!(matches!(
            hits[0].0,
            QuickItem::Symbol { path, name, .. } if path == "src/beta.rs" && name == "helper"
        ));
        assert_eq!(hits[0].1, vec![0, 1, 2, 3]);

        // `file@` lists all symbols in matching files.
        let hits = filter_quick_items(&items, "alpha@");
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|(i, _)| matches!(
            i,
            QuickItem::Symbol { path, .. } if path == "src/alpha.rs"
        )));

        // `QuickOpen::symbols()` recognizes both `@sym` and `file@sym`.
        let mut qo = QuickOpen::new(&[]);
        qo.query = "beta@help".into();
        assert!(qo.symbols());
    }

    #[test]
    fn classify_hits_caps_truncation_and_skips_oversized_snippet_files() {
        let dir = crate::testutil::temp_dir("classify-caps");
        // Write a file strictly larger than MAX_SNIPPET_FILE_BYTES (1 MiB).
        let big_path = dir.join("big.rs");
        let mut big = String::from("fn huge() {}\n");
        big.push_str(&"a".repeat(MAX_SNIPPET_FILE_BYTES as usize + 64));
        std::fs::write(&big_path, &big).unwrap();

        let mut hits = Vec::new();
        for i in 1..=60 {
            hits.push(("big.rs".into(), i, "fn huge() {}".into()));
        }
        for i in 1..=140 {
            hits.push(("big.rs".into(), 100 + i, "huge();".into()));
        }
        let res = classify_hits(&dir, "huge", Some("rs"), hits);
        assert_eq!(res.defs.len(), 50);
        assert_eq!(res.refs.len(), 120);
        assert!(res.truncated);
        // Oversized file must fall back to the single matched line rather than reading 1+ MiB.
        assert_eq!(res.defs[0].snippet, [(1, "fn huge() {}".to_owned())]);

        // Exact cap (50 defs + 120 refs, no extra hits) must not mark truncated.
        let mut exact = Vec::new();
        for i in 1..=50 {
            exact.push(("missing.rs".into(), i, "fn huge() {}".into()));
        }
        for i in 1..=120 {
            exact.push(("missing.rs".into(), 100 + i, "huge();".into()));
        }
        let res_exact = classify_hits(&dir, "huge", Some("rs"), exact);
        assert_eq!(res_exact.defs.len(), 50);
        assert_eq!(res_exact.refs.len(), 120);
        assert!(!res_exact.truncated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_open_caches_matches_across_calls_until_query_changes() {
        let mut r = crate::review::tests::review();
        let mut qo = QuickOpen::new(&r.files);
        let _ = qo.matches();
        let _ = qo.matches();
        qo.move_by(1);
        assert!(qo.go(&mut r));
        assert_eq!(qo.cache.borrow().recomputes, 1);

        qo.query = "b.txt".into();
        qo.edited();
        assert_eq!(qo.matches().len(), 1);
        let _ = qo.matches();
        assert_eq!(qo.cache.borrow().recomputes, 2);

        // Even a direct query mutation without `edited()` invalidates the cache.
        qo.query = "a.txt".into();
        assert_eq!(qo.matches().len(), 1);
        assert_eq!(qo.cache.borrow().recomputes, 3);
    }

    #[test]
    fn stream_grep_bounds_hits_and_line_length() {
        let mut raw = Vec::new();
        for i in 1..=20 {
            raw.extend_from_slice(format!("a.rs\0{i}:let x = {};\n", "a".repeat(200)).as_bytes());
        }
        let (hits, capped) = stream_grep(std::io::Cursor::new(&raw), 5, 64);
        assert!(capped);
        assert_eq!(hits.len(), 5);
        assert!(hits.iter().all(|h| h.2.len() <= 64));

        // When under the hit cap, capped is false and all hits are returned.
        let (all_hits, capped_all) = stream_grep(std::io::Cursor::new(&raw), 100, 1024);
        assert!(!capped_all);
        assert_eq!(all_hits.len(), 20);
    }

    #[test]
    fn classify_hits_sorts_same_extension_first() {
        let dir = crate::testutil::temp_dir("classify-ext-sort");
        let hits = vec![
            ("z.md".into(), 1, "hit();".into()),
            ("z.RS".into(), 2, "hit();".into()),
            ("a.ts".into(), 1, "hit();".into()),
            ("a.rs".into(), 3, "hit();".into()),
        ];
        let res = classify_hits(&dir, "hit", Some("rs"), hits);
        let paths: Vec<&str> = res.refs.iter().map(|h| h.path.as_str()).collect();
        assert_eq!(paths, ["a.rs", "z.RS", "a.ts", "z.md"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn grep_rg_keeps_valid_matches_on_exit_code_2() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(r#"printf 'a.rs\0001:fn hit() {}\n'; exit 2"#);
        let hits = grep_rg_cmd(cmd).expect("exit code 2 with matches must be kept");
        assert_eq!(hits, vec![("a.rs".into(), 1, "fn hit() {}".into())]);

        // Exit code 2 with zero matches falls back (`None`).
        let mut empty_err = Command::new("sh");
        empty_err.arg("-c").arg("exit 2");
        assert!(grep_rg_cmd(empty_err).is_none());
    }

    #[test]
    fn quick_open_selected_and_select_clamp_to_active_match_count() {
        let r = crate::review::tests::review();
        let mut qo = QuickOpen::new(&r.files);
        qo.select(999);
        let count = qo.matches().len();
        assert!(count > 0);
        assert_eq!(qo.selected(), count - 1);

        // Narrowing the query directly clamps `selected()` to the active match count.
        qo.query = "b.txt".into();
        assert_eq!(qo.matches().len(), 1);
        assert_eq!(qo.selected(), 0);

        // When no items match, both `select` and `selected()` clamp to 0.
        qo.query = "zzz_no_match_zzz".into();
        qo.select(10);
        assert_eq!(qo.matches().len(), 0);
        assert_eq!(qo.selected(), 0);
    }

    #[test]
    fn build_editor_plan_rejects_empty_quoted_program() {
        let target = EditorTarget {
            path: PathBuf::from("/r/a.rs"),
            line: 10,
        };
        assert!(build_editor_plan(r#""""#, &target).is_none());
        assert!(build_editor_plan(r#"'' --wait"#, &target).is_none());
        assert!(build_editor_plan(r#""   " {file}"#, &target).is_none());
    }
}
