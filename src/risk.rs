// SPDX-License-Identifier: GPL-3.0-or-later
//! What deserves a closer look in a diff: the mistakes AI agents tend to make
//! (tests deleted or skipped, assertions weakened, errors swallowed, escape
//! hatches, secrets, new dependencies, CI edits), files the prompt didn't name,
//! changed signatures whose callers weren't touched, and the noise (lockfiles,
//! generated code) that can be skimmed.
//!
//! It's pattern matching, not analysis: a flag is a pointer for the reviewer, never
//! a verdict, and nothing here is sent to the agent.
//!
//! What a language's code looks like (its tests, assertions, escape hatches) comes
//! from its pack in [`crate::packs`]; what holds for any file (secrets, TODO
//! markers, paths, deletions) is here.

use crate::config::ReviewConfig;
use crate::diff::{FileDiff, Hunk, Kind};
use crate::git::Status;
use crate::highlight::glob_match;
use crate::packs::{Manifest, ManifestFormat, On, Pack};
use fancy_regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

/// How much a flag matters, which sets its color.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Severity {
    Low,
    Medium,
    High,
}

impl Severity {
    /// The severity as a word: `low`, `medium`, `high`.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Low => "low",
            Severity::Medium => "medium",
            Severity::High => "high",
        }
    }
}

/// Named in snake_case (`escape_hatch`) by `approbo pack flags` and the pack cases.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord, serde::Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    Secret,
    TestRemoved,
    TestSkipped,
    AssertWeakened,
    ErrorSwallowed,
    CiConfig,
    Dependency,
    PackageSource,
    Callers,
    EscapeHatch,
    LargeDeletion,
    LargeBinary,
    Todo,
    Debug,
    CommentedOut,
}

impl FlagKind {
    /// How much a flag of this kind matters.
    pub fn severity(self) -> Severity {
        use FlagKind::*;
        match self {
            Secret | TestRemoved | TestSkipped | AssertWeakened | ErrorSwallowed | CiConfig
            | PackageSource => Severity::High,
            Dependency | Callers | EscapeHatch | LargeDeletion | LargeBinary => Severity::Medium,
            Todo | Debug | CommentedOut => Severity::Low,
        }
    }

    /// What the review shows for a flag of this kind.
    pub fn label(self) -> &'static str {
        use FlagKind::*;
        match self {
            Secret => "possible secret",
            TestRemoved => "test removed",
            TestSkipped => "test skipped",
            AssertWeakened => "assertions removed",
            ErrorSwallowed => "error swallowed",
            CiConfig => "CI or tooling config",
            Dependency => "dependencies changed",
            PackageSource => "new package source",
            Callers => "callers not updated",
            EscapeHatch => "escape hatch",
            LargeDeletion => "large deletion",
            LargeBinary => "large binary",
            Todo => "TODO left",
            Debug => "debug output",
            CommentedOut => "commented-out code",
        }
    }
}

/// One thing worth a closer look.
#[derive(Clone, Debug, PartialEq)]
pub struct Flag {
    pub kind: FlagKind,
    /// The hunk it's in; `None` for the whole file.
    pub hunk: Option<usize>,
    /// The first line it's about, as an index into the hunk's `lines`.
    pub line: Option<usize>,
    /// What was found, for a tooltip: the line, or a list of places.
    pub detail: String,
}

impl Flag {
    /// How much this flag matters.
    pub fn severity(&self) -> Severity {
        self.kind.severity()
    }

    /// The flag's one-line heading: "test skipped: #[ignore]", or for removed
    /// assertions a count ("3 assertions removed"), since a quoted line or two of
    /// them says little. Further lines of `detail` (a list of places) aren't in it.
    pub fn head(&self) -> String {
        let first = self.detail.lines().next().unwrap_or("");
        match self.kind {
            _ if first.is_empty() => self.kind.label().to_owned(),
            FlagKind::AssertWeakened
                if first.contains(" assertion removed")
                    || first.contains(" assertions removed") =>
            {
                first.to_owned()
            }
            _ => format!("{}: {first}", self.kind.label()),
        }
    }
}

/// What the review knows about one file beyond its diff.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Insight {
    pub flags: Vec<Flag>,
    /// A lockfile, generated or vendored code: skim it.
    pub noise: bool,
    /// The sub-agents that wrote it, when it wasn't (only) the main agent.
    pub author: Option<String>,
    /// For a lockfile, how its dependencies changed.
    pub lock: Option<std::sync::Arc<crate::preview::lock::Diff>>,
}

impl Insight {
    /// The highest severity among the file's flags, if it has any.
    pub fn max(&self) -> Option<Severity> {
        self.flags.iter().map(Flag::severity).max()
    }

    /// The flags about the whole file.
    pub fn file_flags(&self) -> impl Iterator<Item = &Flag> {
        self.flags.iter().filter(|f| f.hunk.is_none())
    }

    /// The flags on hunk `hi`.
    pub fn hunk_flags(&self, hi: usize) -> impl Iterator<Item = &Flag> {
        self.flags.iter().filter(move |f| f.hunk == Some(hi))
    }

    /// How many flags of each severity, most severe first.
    pub fn tally(&self) -> Vec<(Severity, usize)> {
        let mut m: BTreeMap<std::cmp::Reverse<Severity>, usize> = BTreeMap::new();
        for f in &self.flags {
            *m.entry(std::cmp::Reverse(f.severity())).or_default() += 1;
        }
        m.into_iter().map(|(s, n)| (s.0, n)).collect()
    }
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("valid pattern")
}

fn hit(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"AKIA[0-9A-Z]{16}|-----BEGIN [A-Z ]*PRIVATE KEY-----|gh[pousr]_[A-Za-z0-9]{36}",
        r"|\bsk-[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,}",
        r#"|(?i:(api[_-]?key|secret|passw(or)?d|auth[_-]?token|access[_-]?token)["']?\s*[:=]\s*["'][^"'\s]{8,}["'])"#,
    ))
});
/// A TODO marker, in a comment: opening it, or followed by ":" or "(".
static TODO: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^\s*(//+!?|/\*+|#+|--)?\s*(TODO|FIXME|XXX|HACK)\b",
        r"|\b(TODO|FIXME|XXX|HACK)\s*[:(]",
    ))
});
/// A lockfile, generated or vendored file: by path, or by a generated-code marker
/// near its top.
pub fn is_noise(f: &FileDiff, cfg: &ReviewConfig) -> bool {
    if cfg.noise_defaults && crate::packs::is_noise(&f.path) {
        return true;
    }
    if cfg.noise.iter().any(|g| glob_match(g, &f.path)) {
        return true;
    }
    cfg.noise_defaults && f.new.iter().take(5).any(|l| hit(&GENERATED, l))
}

/// A generated-code marker: a comment line holding `@generated` or `DO NOT EDIT`,
/// or one whose text starts `Code generated`, `auto-generated`, `autogenerated`
/// or `This file is auto-generated`. Not the words in prose or a docstring.
static GENERATED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^\s*(//+!?|/\*+!?|\*+|#+|--+|<!--|;+|%+|\{#)\s*(",
        r".*(@generated|DO NOT EDIT)",
        r"|(?i:(this (file|code) (is|was|has been) )?(auto-?generated|code generated)\b)",
        r")",
    ))
});

/// What follows the marker of a line that is only a comment, by the pack's
/// markers; `None` for code, a doc comment, a `#!` line or an attribute.
fn comment_body<'a>(line: &'a str, pack: &Pack) -> Option<&'a str> {
    let t = line.trim_start();
    if pack.doc_comments.iter().any(|d| t.starts_with(d.as_str()))
        || t.starts_with("#!")
        || t.starts_with("#[")
    {
        return None;
    }
    pack.line_comments
        .iter()
        .find_map(|m| t.strip_prefix(m.as_str()))
}

/// Found in a hunk: how many lines, and the first one.
#[derive(Default)]
struct Found {
    n: usize,
    first: Option<(usize, String)>,
}

impl Found {
    fn add(&mut self, li: usize, text: &str) {
        self.n += 1;
        if self.first.is_none() {
            let t = text.trim();
            let t = if t.chars().count() > 80 {
                t.chars().take(79).collect::<String>() + "…"
            } else {
                t.to_owned()
            };
            self.first = Some((li, t));
        }
    }
}

/// Where a file's test code starts, as a 0-based line of the old and the new
/// version: the whole file for a test file, else where its pack says (a Rust
/// `#[cfg(test)]` module).
struct TestRegion {
    old: Option<usize>,
    new: Option<usize>,
}

impl TestRegion {
    fn of(f: &FileDiff, pack: Option<&Pack>) -> TestRegion {
        if crate::packs::is_test_path(&f.path) {
            return TestRegion {
                old: Some(0),
                new: Some(0),
            };
        }
        if pack.and_then(|p| p.test_region) != Some(crate::packs::TestRegion::CfgTestMod) {
            return TestRegion {
                old: None,
                new: None,
            };
        }
        // The `#[cfg(test)]` that opens an inline module: not one on an import or
        // a helper, and not `mod tests;` (its code is in another file).
        let start = |lines: &[String]| {
            lines.iter().enumerate().position(|(i, l)| {
                let Some(rest) = l.trim_start().strip_prefix("#[cfg(test)]") else {
                    return false;
                };
                let item = if rest.trim().is_empty() {
                    // The item it's on: the next line that isn't blank or another
                    // attribute.
                    lines[i + 1..]
                        .iter()
                        .map(|l| l.trim())
                        .find(|l| !l.is_empty() && !l.starts_with("#["))
                        .unwrap_or("")
                } else {
                    rest.trim()
                };
                opens_mod(item)
            })
        };
        TestRegion {
            old: start(&f.old),
            new: start(&f.new),
        }
    }

    fn contains(&self, l: &crate::diff::DLine) -> bool {
        let after = |start: Option<usize>, no: Option<usize>| matches!((start, no), (Some(s), Some(n)) if n > s);
        match l.kind {
            Kind::Del => after(self.old, l.old_no),
            _ => after(self.new, l.new_no),
        }
    }
}

/// `mod tests {` (or `pub mod`, `pub(crate) mod`): a module whose body follows.
fn opens_mod(item: &str) -> bool {
    let item = item
        .strip_prefix("pub")
        .map(|r| {
            let r = r.trim_start();
            match r.strip_prefix('(') {
                Some(r) => r.split_once(')').map_or(r, |(_, after)| after),
                None => r,
            }
        })
        .unwrap_or(item)
        .trim_start();
    item.starts_with("mod ") && !item.trim_end().ends_with(';')
}

/// Files of prose, where code patterns mean nothing.
fn is_prose(ext: &str) -> bool {
    matches!(
        ext,
        "md" | "markdown" | "mdx" | "txt" | "rst" | "adoc" | "org" | "tex" | "html" | "htm"
    )
}

/// Each changed line of a file split into its code (with every string literal
/// emptied to `""`) and its comment text, so patterns about code don't fire on a
/// regex source, a message or a doc comment, and TODOs are only looked for in
/// comments. The file's own grammar does the splitting, through the highlighter.
#[derive(Default)]
struct Lexed<'p> {
    /// By 0-based line of each version, up to its last changed line.
    old: Vec<(String, String)>,
    new: Vec<(String, String)>,
    pack: Option<&'p Pack>,
    #[cfg(test)]
    parts_calls: std::cell::Cell<usize>,
}

/// The grammar a file is highlighted with, if any.
fn grammar_of(f: &FileDiff) -> Option<String> {
    let first = f.new.first().or(f.old.first()).map(String::as_str);
    crate::highlight::registry()
        .lang_for(&f.path, first)
        .filter(|l| l != giallo::PLAIN_GRAMMAR_NAME)
}

/// Cap grammar-based classification at the same line limit as syntax highlighting,
/// so huge files fall back to the fast line lexer instead of stalling `giallo`.
const MAX_LEX_LINES: usize = 50_000;

impl<'p> Lexed<'p> {
    fn of(f: &FileDiff, lang: Option<&str>, pack: Option<&'p Pack>) -> Lexed<'p> {
        let Some(lang) = lang else {
            return Lexed {
                pack,
                ..Lexed::default()
            };
        };
        let reg = crate::highlight::registry();
        // Highlighting runs from the top: stop at the last line that changed.
        let last = |k: Kind| {
            f.hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.kind == k)
                .filter_map(|l| if k == Kind::Del { l.old_no } else { l.new_no })
                .max()
                .unwrap_or(0)
        };
        let split = |lines: &[String], upto: usize| -> Vec<(String, String)> {
            let upto = upto.min(MAX_LEX_LINES);
            if upto == 0 {
                return Vec::new();
            }
            reg.classify(lang, lines, upto)
                .into_iter()
                .map(join_pieces)
                .collect()
        };
        Lexed {
            old: split(&f.old, last(Kind::Del)),
            new: split(&f.new, last(Kind::Add)),
            pack,
            #[cfg(test)]
            parts_calls: Default::default(),
        }
    }

    /// The code and comment of hunk line `l`: from the grammar when the file has
    /// one, else from a simple lexer that knows quotes and line comments.
    fn parts(&self, l: &crate::diff::DLine) -> (String, String) {
        #[cfg(test)]
        self.parts_calls.set(self.parts_calls.get() + 1);
        let (side, no) = match l.kind {
            Kind::Del => (&self.old, l.old_no),
            _ => (&self.new, l.new_no),
        };
        if let Some(p) = no.and_then(|n| side.get(n.checked_sub(1)?)) {
            return p.clone();
        }
        lex_line(&l.text, self.pack)
    }
}

/// A classified line as (code, comment): each run of string pieces becomes `""`.
fn join_pieces(pieces: Vec<(crate::highlight::TokKind, String)>) -> (String, String) {
    use crate::highlight::TokKind;
    let (mut code, mut comment) = (String::new(), String::new());
    let mut in_str = false;
    for (k, t) in pieces {
        match k {
            TokKind::Code => code.push_str(&t),
            TokKind::Str if !in_str => code.push_str("\"\""),
            TokKind::Str => {}
            TokKind::Comment => comment.push_str(&t),
        }
        in_str = k == TokKind::Str;
    }
    (code, comment)
}

/// Split `line` into `(code, comment)` using the pack's quote and comment
/// rules: string literals are emptied to `""`, inline `/* ... */` spans and
/// trailing line comments go to `comment`.
fn lex_line(line: &str, pack: Option<&Pack>) -> (String, String) {
    let markers: Vec<Vec<char>> = match pack {
        Some(p) => p
            .line_comments
            .iter()
            .map(|m| m.chars().collect())
            .collect(),
        None => vec![vec!['/', '/']],
    };
    let single = pack.is_none_or(|p| p.single_quote_strings);
    let raw = pack.is_some_and(|p| p.raw_strings);
    let cs: Vec<char> = line.chars().collect();
    let mut code = String::with_capacity(line.len());
    let mut comment = String::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        // A raw string: r"..." or r#"..."#.
        if c == 'r' && raw && (i == 0 || !cs[i - 1].is_alphanumeric()) {
            let mut j = i + 1;
            while cs.get(j) == Some(&'#') {
                j += 1;
            }
            if cs.get(j) == Some(&'"') {
                let hashes = j - i - 1;
                let mut k = j + 1;
                loop {
                    if k >= cs.len() {
                        break;
                    }
                    if cs[k] == '"' && (0..hashes).all(|h| cs.get(k + 1 + h) == Some(&'#')) {
                        k += 1 + hashes;
                        break;
                    }
                    k += 1;
                }
                code.push_str("\"\"");
                i = k;
                continue;
            }
        }
        if c == '"' || c == '`' || (c == '\'' && single) {
            let mut k = i + 1;
            while k < cs.len() && cs[k] != c {
                if cs[k] == '\\' {
                    k += 1;
                }
                k += 1;
            }
            code.push_str("\"\"");
            i = k + 1;
            continue;
        }
        let is_line_comment = markers.iter().any(|m| {
            !m.is_empty()
                && cs.get(i..i + m.len()) == Some(m.as_slice())
                && (m[0] != '#' || i == 0 || cs[i - 1].is_whitespace())
                && !(m.as_slice() == ['#'] && cs.get(i + 1) == Some(&'['))
        });
        if is_line_comment {
            if !comment.is_empty() {
                comment.push(' ');
            }
            comment.extend(&cs[i..]);
            break;
        }
        if cs.get(i..i + 2) == Some(&['/', '*']) {
            let mut k = i + 2;
            while k + 1 < cs.len() && !(cs[k] == '*' && cs[k + 1] == '/') {
                k += 1;
            }
            let end = if k + 1 < cs.len() { k + 2 } else { cs.len() };
            if !comment.is_empty() {
                comment.push(' ');
            }
            comment.extend(&cs[i..end]);
            i = end;
            continue;
        }
        code.push(c);
        i += 1;
    }
    (code, comment)
}

/// The fallback for files no grammar covers: what a line says, without what's
/// inside its string literals (left as `""`) and, unless `keep_comments`, without
/// its comments. The pack says how the language writes those; with none, `//`
/// starts a comment and both quotes start a string.
#[cfg_attr(not(test), allow(dead_code))]
fn code_of(line: &str, pack: Option<&Pack>, keep_comments: bool) -> String {
    let (code, comment) = lex_line(line, pack);
    if !keep_comments || comment.is_empty() {
        return code;
    }
    if code.is_empty() {
        comment
    } else {
        format!("{code} {comment}")
    }
}

/// A binary file this big or bigger is worth a look when it's new or has grown…
pub(crate) const LARGE_BINARY: usize = 1_000_000;
/// …to at least this many times its old size.
const BINARY_GROWTH: usize = 2;

/// What a [`FlagKind::LargeBinary`] flag says about a binary file that went from
/// `old` bytes (0: added) to `new`, if it gets one: `"1.6 MB, 17x its old size"`.
fn large_binary(old: usize, new: usize) -> Option<String> {
    use crate::preview::size;
    if new < LARGE_BINARY {
        return None;
    }
    if old == 0 {
        return Some(format!("{}, a new file", size(new)));
    }
    (new >= old.saturating_mul(BINARY_GROWTH)).then(|| {
        format!(
            "{} -> {}, {}x its old size",
            size(old),
            size(new),
            new / old
        )
    })
}

/// What a test file or module may do without a flag: unwrap, print, hold
/// fixtures that look like secrets. Only what weakens the tests counts there.
fn allowed_in_tests(k: FlagKind) -> bool {
    matches!(
        k,
        FlagKind::Secret
            | FlagKind::ErrorSwallowed
            | FlagKind::EscapeHatch
            | FlagKind::Debug
            | FlagKind::CommentedOut
    )
}

/// The flags inside one hunk, one per kind.
fn hunk_flags(
    f: &FileDiff,
    hi: usize,
    h: &Hunk,
    tests: &TestRegion,
    lexed: &Lexed,
    moved: &mut HashMap<String, usize>,
    out: &mut Vec<Flag>,
) {
    let pack = lexed.pack;
    let ext = f.ext().to_ascii_lowercase();
    if is_prose(&ext) {
        // Only a secret matters in prose.
        for (li, l) in h.lines.iter().enumerate() {
            if l.kind == Kind::Add && hit(&SECRET, &l.text) {
                out.push(Flag {
                    kind: FlagKind::Secret,
                    hunk: Some(hi),
                    line: Some(li),
                    detail: l.text.trim().chars().take(80).collect(),
                });
                break;
            }
        }
        return;
    }
    let mut found: BTreeMap<FlagKind, Found> = BTreeMap::new();
    let (mut asserts_del, mut asserts_add) = (0usize, 0usize);
    let mut first_assert_del: Option<usize> = None;
    let mut added_defs = 0usize;
    let (mut del, mut add) = (0usize, 0usize);
    // The previous added line opened an error handler (`except:`).
    let mut open_handler = false;
    for (li, l) in h.lines.iter().enumerate() {
        if !l.is_code() {
            continue;
        }
        if l.kind == Kind::Ctx {
            open_handler = false;
            continue;
        }
        let t = l.text.as_str();
        // Strings and comments out, for patterns about code; the comment apart.
        let (code, comment) = lexed.parts(l);
        let in_test = tests.contains(l);
        match l.kind {
            Kind::Ctx => unreachable!(),
            Kind::Del => {
                del += 1;
                let Some(p) = pack else { continue };
                if p.assert.hit(&code) {
                    asserts_del += 1;
                    first_assert_del.get_or_insert(li);
                }
                if p.test_def.hit(&code) {
                    // Added back elsewhere in the file: moved, not removed.
                    match moved.get_mut(&squash(t)) {
                        Some(n) if *n > 0 => *n -= 1,
                        _ => found.entry(FlagKind::TestRemoved).or_default().add(li, t),
                    }
                }
            }
            Kind::Add => {
                add += 1;
                let mut flag = |k: FlagKind| {
                    if !(in_test && allowed_in_tests(k)) {
                        found.entry(k).or_default().add(li, t);
                    }
                };
                if hit(&TODO, &comment) {
                    flag(FlagKind::Todo);
                }
                if hit(&SECRET, t) {
                    flag(FlagKind::Secret);
                }
                let Some(p) = pack else { continue };
                if p.assert.hit(&code) {
                    asserts_add += 1;
                }
                if p.test_def.hit(&code) {
                    added_defs += 1;
                }
                for rule in &p.rules {
                    let part = match rule.on {
                        On::Code => code.as_str(),
                        On::Comment => comment.as_str(),
                        On::Raw => t,
                    };
                    if rule.patterns.hit(part) {
                        flag(rule.kind);
                    }
                }
                if open_handler && code.trim().is_empty() {
                    // A comment (`// ignore`) inside the handler: it's still empty.
                    if comment_body(t, p).is_some_and(|b| p.code_like.hit(b)) {
                        flag(FlagKind::CommentedOut);
                    }
                    continue;
                }
                if open_handler && p.swallow_body.hit(&code) {
                    flag(FlagKind::ErrorSwallowed);
                }
                if comment_body(t, p).is_some_and(|b| p.code_like.hit(b)) {
                    flag(FlagKind::CommentedOut);
                }
                open_handler = p.swallow_open.hit(&code);
            }
        }
    }
    // A test definition that was only moved or reworded isn't removed.
    if let Some(fd) = found.get(&FlagKind::TestRemoved)
        && added_defs >= fd.n
    {
        found.remove(&FlagKind::TestRemoved);
    }
    if asserts_del > asserts_add {
        let removed = asserts_del - asserts_add;
        let e = found.entry(FlagKind::AssertWeakened).or_default();
        // Anchored on the first removed assertion, and told as a count.
        let li = first_assert_del
            .or(e.first.as_ref().map(|f| f.0))
            .unwrap_or(0);
        let what = if removed == 1 {
            "assertion"
        } else {
            "assertions"
        };
        let detail = match e.first.take() {
            Some((_, rule_text)) if e.n > 1 => {
                format!("{removed} {what} removed; {rule_text} (+{} more)", e.n - 1)
            }
            Some((_, rule_text)) => format!("{removed} {what} removed; {rule_text}"),
            None => format!("{removed} {what} removed"),
        };
        e.n = 1;
        e.first = Some((li, detail));
    }
    if del >= 30 && add * 3 < del {
        found
            .entry(FlagKind::LargeDeletion)
            .or_default()
            .first
            .get_or_insert((0, format!("{del} lines removed, {add} added")));
    }
    for (kind, fd) in found {
        let (line, detail) = match fd.first {
            Some((li, t)) if fd.n > 1 && kind != FlagKind::LargeDeletion => {
                (Some(li), format!("{t} (+{} more)", fd.n - 1))
            }
            Some((li, t)) => (Some(li), t),
            None => (None, String::new()),
        };
        out.push(Flag {
            kind,
            hunk: Some(hi),
            line,
            detail,
        });
    }
}

/// The `]`s less the `[`s of a TOML line, outside its strings and comment.
fn toml_bracket_balance(line: &str) -> i32 {
    let mut balance = 0;
    let mut quote = None;
    let mut escaped = false;
    for c in line.chars() {
        match (quote, c) {
            (Some('"'), _) if escaped => escaped = false,
            (Some('"'), '\\') => escaped = true,
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') => break,
            (None, ']') => balance += 1,
            (None, '[') => balance -= 1,
            _ => {}
        }
    }
    balance
}

/// Strip a trailing `# ...` comment from a TOML value, ignoring `#` inside strings.
fn toml_strip_comment(s: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (idx, c) in s.char_indices() {
        match (quote, c) {
            (Some('"'), _) if escaped => escaped = false,
            (Some('"'), '\\') => escaped = true,
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') => return &s[..idx],
            _ => {}
        }
    }
    s
}

/// Positions and characters of unquoted `{` and `}` in a JSON line.
fn json_unquoted_braces(line: &str) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut in_str = false;
    let mut escaped = false;
    for (idx, c) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == '{' || c == '}' {
            out.push((idx, c));
        }
    }
    out
}

/// Key name before the last unquoted `:` in `prefix`, if any.
fn json_key_before_colon(prefix: &str) -> Option<&str> {
    let mut in_str = false;
    let mut escaped = false;
    let mut colon = None;
    for (idx, c) in prefix.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == ':' {
            colon = Some(idx);
        }
    }
    let before = prefix[..colon?].trim();
    // If multiple fields share a line, take only the key after the last `{` or `,`.
    let key = before
        .rsplit_once(['{', ','])
        .map_or(before, |(_, tail)| tail)
        .trim();
    (!key.is_empty()).then_some(key)
}

/// Split a JSON line at its first unquoted `:`, returning `(key, rhs)`.
fn json_first_key_value(line: &str) -> Option<(&str, &str)> {
    let mut in_str = false;
    let mut escaped = false;
    for (idx, c) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == ':' {
            let key = line[..idx].trim();
            let rhs = line[idx + 1..].trim();
            return (!key.is_empty()).then_some((key, rhs));
        }
    }
    None
}

fn yaml_key_val(l: &str) -> Option<(&str, &str)> {
    l.trim().trim_start_matches("- ").split_once(':')
}

/// Strip a trailing `# ...` comment from a YAML value, ignoring `#` inside quotes
/// or without preceding whitespace.
fn yaml_strip_comment(s: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    let mut prev_space = true;
    for (idx, c) in s.char_indices() {
        match (quote, c) {
            (Some('"'), _) if escaped => escaped = false,
            (Some('"'), '\\') => escaped = true,
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') if prev_space => return &s[..idx],
            _ => {}
        }
        prev_space = c.is_whitespace();
    }
    s
}

/// Whether `s` holds only closing delimiters (and optional commas/whitespace).
fn is_closing_delimiters(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| matches!(c, ']' | '}' | ')' | ',' | ' ' | '\t'))
}

/// Whether a manifest value is empty or an unpopulated container (`[]`, `{}`).
fn is_empty_container(val: &str) -> bool {
    val.chars()
        .all(|c| matches!(c, '{' | '}' | '[' | ']' | ' ' | '\t'))
}

/// Whether line `i` (0-based) of a manifest is about dependencies, not the
/// package's own version, name or settings, read the way its format says.
fn declares_dependency(m: &Manifest, lines: &[String], i: usize) -> bool {
    let Some(line) = lines.get(i) else {
        return false;
    };
    let t = line.trim();
    let is_dep = |k: &str| {
        let k = k.trim().trim_matches(['"', '\'']);
        m.dependencies.iter().any(|d| d.eq_ignore_ascii_case(k))
    };
    match m.format {
        ManifestFormat::Any => true,
        ManifestFormat::Toml => {
            let stripped = toml_strip_comment(t).trim();
            if stripped.is_empty() || is_closing_delimiters(stripped) {
                return false;
            }
            // `[a.b.dependencies]`: a dependency table if any part names one.
            let is_table = |h: &str| h.starts_with('[') && h.ends_with(']');
            let table = |h: &str| {
                let h = toml_strip_comment(h).trim();
                is_table(h) && h.trim_matches(['[', ']', ' ']).split('.').any(&is_dep)
            };
            if is_table(stripped) {
                return table(stripped);
            }
            // Single-line (or inline-populated) dependency assignment such as
            // `dependencies = ["requests>=2.0"]` or `requires = ["hatchling"]`.
            if let Some((key, rhs)) = t.split_once('=')
                && key.split('.').any(&is_dep)
            {
                let val = toml_strip_comment(rhs).trim();
                if !is_empty_container(val) {
                    return true;
                }
            }
            // Brackets closed between a line and this one, read backwards: an
            // array that closed before this line doesn't hold it.
            let mut depth = 0i32;
            for l in lines[..i].iter().rev().map(|l| l.trim()) {
                let hdr = toml_strip_comment(l).trim();
                if depth == 0 && is_table(hdr) {
                    return table(hdr);
                }
                depth += toml_bracket_balance(l);
                if depth >= 0 {
                    continue;
                }
                // An array that holds this line: `dependencies = [`. One under
                // another key (`classifiers = [`) holds it instead.
                if let Some((key, _)) = l.split_once('=')
                    && key.split('.').any(&is_dep)
                {
                    return true;
                }
                depth = 0;
            }
            false
        }
        ManifestFormat::Json => {
            if t.is_empty() || is_closing_delimiters(t) {
                return false;
            }
            // Single-line dependency object/array on line `i` itself, e.g.
            // `"dependencies": { "pkg": "^1.0" }`.
            if let Some((key, rhs)) = json_first_key_value(t)
                && is_dep(key)
            {
                let val = rhs.trim_end_matches(',').trim();
                if !is_empty_container(val) {
                    return true;
                }
            }
            let mut depth = 0i32;
            for idx in (0..i).rev() {
                let l = &lines[idx];
                for (pos, c) in json_unquoted_braces(l).into_iter().rev() {
                    match c {
                        '}' => depth += 1,
                        '{' if depth == 0 => {
                            let prefix = l[..pos].trim();
                            let key = if prefix.is_empty() {
                                lines[..idx]
                                    .iter()
                                    .rev()
                                    .map(|p| p.trim())
                                    .find(|p| !p.is_empty())
                                    .and_then(json_key_before_colon)
                            } else {
                                json_key_before_colon(prefix)
                            };
                            if key.is_some_and(&is_dep) {
                                return true;
                            }
                        }
                        '{' => depth -= 1,
                        _ => {}
                    }
                }
            }
            false
        }
        ManifestFormat::Yaml => {
            let stripped = yaml_strip_comment(t).trim();
            if stripped.is_empty() || is_closing_delimiters(stripped) {
                return false;
            }
            let indent = |l: &str| l.len() - l.trim_start().len();
            if let Some((k, rhs)) = yaml_key_val(line)
                && is_dep(k)
            {
                let val = yaml_strip_comment(rhs).trim();
                if !is_empty_container(val) {
                    return true;
                }
            }
            // Each parent: the nearest line above with less indentation, or for
            // a YAML sequence item (`- foo`), a mapping key at the same column.
            let mut depth = indent(line);
            let mut is_seq_item = t == "-" || t.starts_with("- ");
            for l in lines[..i].iter().rev() {
                let lt = l.trim();
                if lt.is_empty() || lt.starts_with('#') {
                    continue;
                }
                let li = indent(l);
                let l_is_seq = lt == "-" || lt.starts_with("- ");
                if !(li < depth || (is_seq_item && li == depth && !l_is_seq)) {
                    continue;
                }
                if yaml_key_val(l).is_some_and(|(k, _)| is_dep(k)) {
                    return true;
                }
                depth = li;
                is_seq_item = l_is_seq;
                if depth == 0 && !is_seq_item {
                    break;
                }
            }
            false
        }
        ManifestFormat::Lines => {
            if t.is_empty() || t.starts_with('#') || t.starts_with("//") || is_closing_delimiters(t)
            {
                return false;
            }
            if m.dependencies.is_empty() {
                return true;
            }
            let first = |l: &str| l.split_whitespace().next().map(str::to_owned);
            if first(t).is_some_and(|w| is_dep(&w)) {
                return true;
            }
            // Inside a block: `require (` ... `)`.
            for l in lines[..i].iter().rev().map(|l| l.trim()) {
                if l == ")" {
                    return false;
                }
                if l.ends_with('(') {
                    return first(l).is_some_and(|w| is_dep(&w));
                }
            }
            false
        }
    }
}

/// Flags about the file as a whole: its path, or its being a deleted test file.
fn file_flags(f: &FileDiff, grammar: impl FnOnce() -> Option<String>, out: &mut Vec<Flag>) {
    if f.binary
        && let Some(detail) = large_binary(f.old_bytes.len(), f.new_bytes.len())
    {
        out.push(Flag {
            kind: FlagKind::LargeBinary,
            hunk: None,
            line: None,
            detail,
        });
    }
    if crate::packs::is_config(&f.path) {
        out.push(Flag {
            kind: FlagKind::CiConfig,
            hunk: None,
            line: None,
            detail: String::new(),
        });
    }
    if let Some(m) = crate::packs::manifest_for(&f.path) {
        let added: Vec<&str> = f
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == Kind::Add && !l.text.trim().is_empty())
            .filter(|l| {
                l.new_no
                    .is_some_and(|n| declares_dependency(m, &f.new, n - 1))
            })
            .map(|l| l.text.trim())
            .collect();
        if !added.is_empty() {
            let mut detail = added
                .iter()
                .take(4)
                .copied()
                .collect::<Vec<_>>()
                .join(" · ");
            if added.len() > 4 {
                detail.push_str(&format!(" (+{} more)", added.len() - 4));
            }
            out.push(Flag {
                kind: FlagKind::Dependency,
                hunk: None,
                line: None,
                detail,
            });
        }
    }
    // A deleted file's removals (tests, assertions, many lines) are what deleting
    // it means, so they aren't flagged one by one. Only a whole test file going
    // away is worth a flag of its own: one that holds tests, not a fixture or a
    // README in a test directory.
    if f.status == Status::Deleted
        && !f.binary
        && (crate::packs::holds_tests(&f.path, None)
            || (crate::packs::is_test_path(&f.path)
                && grammar().is_some_and(|g| crate::packs::for_file(&f.path, Some(&g)).is_some())))
    {
        out.push(Flag {
            kind: FlagKind::TestRemoved,
            hunk: None,
            line: None,
            detail: "the whole test file was deleted".into(),
        });
    }
}

fn def_name(line: &str, pack: &Pack) -> Option<String> {
    pack.definition.capture_n(line)
}

/// A function whose signature a hunk changed or removed.
struct Changed {
    name: String,
    fi: usize,
    hi: usize,
    li: usize,
    /// The hunk still defines it (changed rather than removed or renamed).
    still: bool,
    /// It takes `self`: called as `x.name(` or `Type::name(`, not `name(`.
    method: bool,
}

fn changed_signatures(files: &[FileDiff], skip: &[bool], packs: &[Option<&Pack>]) -> Vec<Changed> {
    let mut out = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        if skip.get(fi).copied().unwrap_or(false) || f.binary {
            continue;
        }
        let Some(pack) = packs.get(fi).copied().flatten() else {
            continue;
        };
        for (hi, h) in f.hunks.iter().enumerate() {
            let mut added: HashMap<String, String> = HashMap::new();
            for l in h.lines.iter().filter(|l| l.kind == Kind::Add) {
                if let (Some(n), Some(no)) = (def_name(&l.text, pack), l.new_no) {
                    added.insert(n, signature(&f.new, no - 1, pack));
                }
            }
            for (li, l) in h.lines.iter().enumerate() {
                if l.kind != Kind::Del {
                    continue;
                }
                let Some(n) = def_name(&l.text, pack) else {
                    continue;
                };
                if n.len() < 3 || crate::packs::is_common_name(pack, &n) || n.starts_with("test") {
                    continue;
                }
                let old_sig = l.old_no.map(|no| signature(&f.old, no - 1, pack));
                if added.get(&n) != old_sig.as_ref() {
                    out.push(Changed {
                        still: added.contains_key(&n),
                        method: pack.method.hit(&l.text),
                        name: n,
                        fi,
                        hi,
                        li,
                    });
                }
            }
        }
    }
    out.truncate(15);
    out
}

/// The signature of the function defined at line `i`, from its name to the end of
/// its parameters and return type, with whitespace and trailing commas left out:
/// the same however a formatter spreads it over lines. The pack says how its
/// language brackets parameters and ends a signature. Without brackets
/// (`add x y = x + y`) it's the definition line up to an end.
fn signature(lines: &[String], i: usize, pack: &Pack) -> String {
    let ends = &pack.signature_ends;
    let mut out = String::new();
    let Some((open, close)) = pack.signature_params else {
        let line = lines.get(i).map_or("", String::as_str);
        let cut = line.find(|c| ends.contains(&c)).unwrap_or(line.len());
        return line[..cut].split_whitespace().collect::<Vec<_>>().join(" ");
    };
    let (mut depth, mut opened) = (0i32, false);
    'lines: for l in lines.iter().skip(i).take(30) {
        for c in l.chars() {
            if c == open {
                depth += 1;
                opened = true;
            } else if c == close {
                depth -= 1;
            } else if opened && depth == 0 && ends.contains(&c) {
                break 'lines;
            }
            if !c.is_whitespace() {
                out.push(c);
            }
        }
        if opened && depth <= 0 {
            break;
        }
    }
    out.replace(&format!(",{close}"), &close.to_string())
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every path with uncommitted changes: staged, unstaged or untracked. A review
/// opened by the hook shows only one turn's files, so these are what was changed
/// at all, by any turn.
fn uncommitted(repo: &Path) -> HashSet<String> {
    let Ok(out) = crate::git::run(
        repo,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    ) else {
        return HashSet::new();
    };
    let mut paths = HashSet::new();
    let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        paths.insert(String::from_utf8_lossy(&f[3..]).into_owned());
        if (f[0] == b'R' || f[0] == b'C')
            && let Some(from) = fields.next()
        {
            paths.insert(String::from_utf8_lossy(from).into_owned());
        }
    }
    paths
}

/// Call sites of functions whose signature changed, in files with no uncommitted
/// changes, so not updated. Skipped when another function has the same name: its
/// calls can't be told from these by name.
fn caller_flags(
    repo: &Path,
    files: &[FileDiff],
    skip: &[bool],
    packs: &[Option<&Pack>],
    out: &mut [Vec<Flag>],
) {
    let changed = changed_signatures(files, skip, packs);
    if changed.is_empty() {
        return;
    }
    let mut touched = uncommitted(repo);
    touched.extend(files.iter().map(|f| f.path.clone()));
    for Changed {
        name,
        fi,
        hi,
        li,
        still,
        method,
    } in changed
    {
        let Some(pack) = packs[fi] else { continue };
        // Callers are code in the same language, not prose that mentions the name.
        let ext = files[fi].ext();
        if ext.is_empty() {
            continue;
        }
        let only = format!("*.{ext}");
        let Ok(raw) = crate::git::run(
            repo,
            &[
                "grep",
                "-n",
                "-I",
                "-w",
                "--untracked",
                "-F",
                "-e",
                &name,
                "--",
                &only,
            ],
        ) else {
            continue;
        };
        let name_re = fancy_regex::escape(&name);
        // A method is called on something; a function by its name or its path.
        let pattern = if method {
            format!(r"(\.|::|->)\s*{name_re}\s*(\(|::<)")
        } else {
            format!(r"(?<![.\w>]){name_re}\s*(\(|::<|!\()")
        };
        let Ok(call) = Regex::new(&pattern) else {
            continue;
        };
        let text = String::from_utf8_lossy(&raw);
        let hits: Vec<(&str, &str, &str)> = text
            .lines()
            .filter_map(|l| {
                let mut parts = l.splitn(3, ':');
                Some((parts.next()?, parts.next()?, parts.next()?))
            })
            .collect();
        let defs = hits
            .iter()
            .filter(|(_, _, t)| def_name(t, pack).as_deref() == Some(name.as_str()))
            .count();
        if defs > usize::from(still) {
            continue;
        }
        let sites: Vec<String> = hits
            .iter()
            .filter(|(p, _, t)| {
                !touched.contains(*p)
                    && hit(&call, t)
                    && def_name(t, pack).as_deref() != Some(name.as_str())
            })
            .map(|(p, n, t)| format!("{p}:{n}: {}", t.trim()))
            .collect();
        if sites.is_empty() {
            continue;
        }
        let mut detail = format!(
            "`{name}` changed; {} call site(s) in files with no uncommitted changes:\n",
            sites.len()
        );
        for s in sites.iter().take(8) {
            detail.push_str(s);
            detail.push('\n');
        }
        if sites.len() > 8 {
            detail.push_str(&format!("…and {} more\n", sites.len() - 8));
        }
        out[fi].push(Flag {
            kind: FlagKind::Callers,
            hunk: Some(hi),
            line: Some(li),
            detail: detail.trim_end().to_owned(),
        });
    }
}

/// Test definitions added anywhere in the file, to tell a test moved
/// to another hunk from one removed (ignoring definitions in comments/strings).
fn moved_test_defs(f: &FileDiff, lexed: &Lexed) -> HashMap<String, usize> {
    let mut moved: HashMap<String, usize> = HashMap::new();
    if let Some(p) = lexed.pack {
        for l in f.hunks.iter().flat_map(|h| &h.lines) {
            if l.kind == Kind::Add && l.is_code() {
                let (code, _) = lexed.parts(l);
                if p.test_def.hit(&code) {
                    *moved.entry(squash(&l.text)).or_default() += 1;
                }
            }
        }
    }
    moved
}

/// How each lockfile's dependencies changed, flagging major updates
/// ([`FlagKind::Dependency`]) and new package sources ([`FlagKind::PackageSource`])
/// on the file. Lockfiles are noise, so these are their only flags.
fn lock_changes(
    files: &[FileDiff],
    flags: &mut [Vec<Flag>],
) -> Vec<Option<std::sync::Arc<crate::preview::lock::Diff>>> {
    let list = |head: String, items: Vec<String>| {
        let more = items.len().saturating_sub(20);
        let mut lines = vec![head];
        lines.extend(items.into_iter().take(20));
        if more > 0 {
            lines.push(format!("and {more} more"));
        }
        lines.join("\n")
    };
    files
        .iter()
        .zip(flags.iter_mut())
        .map(|(f, flags)| {
            if f.binary {
                return None;
            }
            let d = crate::preview::lock::diff(&f.path, &f.old_bytes, &f.new_bytes)?;
            for (source, pkgs) in &d.new_sources {
                flags.push(Flag {
                    kind: FlagKind::PackageSource,
                    hunk: None,
                    line: None,
                    detail: list(source.clone(), pkgs.clone()),
                });
            }
            let majors: Vec<String> = d
                .majors()
                .map(|b| format!("{} {} -> {}", b.name, b.from, b.to))
                .collect();
            if !majors.is_empty() {
                let n = majors.len();
                let head = format!("{n} major update{}", if n == 1 { "" } else { "s" });
                flags.push(Flag {
                    kind: FlagKind::Dependency,
                    hunk: None,
                    line: None,
                    detail: list(head, majors),
                });
            }
            Some(std::sync::Arc::new(d))
        })
        .collect()
}

/// A manifest's dependency flag names the lockfile beside it that changed too,
/// and how: `dependencies changed: regex = "2" · Cargo.lock: 1 added, 2 updated`.
fn link_lockfiles(
    files: &[FileDiff],
    locks: &[Option<std::sync::Arc<crate::preview::lock::Diff>>],
    flags: &mut [Vec<Flag>],
) {
    let dir = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
    for (fi, f) in files.iter().enumerate() {
        if crate::packs::manifest_for(&f.path).is_none() {
            continue;
        }
        let beside = files.iter().zip(locks).find_map(|(g, l)| {
            let l = l.as_ref()?;
            (dir(&g.path) == dir(&f.path)).then(|| {
                let name = g.path.rsplit('/').next().unwrap_or(&g.path);
                format!("{name}: {}", l.summary())
            })
        });
        let Some(beside) = beside else { continue };
        for fl in flags[fi]
            .iter_mut()
            .filter(|fl| fl.kind == FlagKind::Dependency && fl.hunk.is_none())
        {
            let (first, rest) = fl.detail.split_once('\n').unwrap_or((&fl.detail, ""));
            let mut d = format!("{first} · {beside}");
            if !rest.is_empty() {
                d = format!("{d}\n{rest}");
            }
            fl.detail = d;
        }
    }
}

/// Fast synchronous pass for startup: computes noise, file flags, and hunk flags
/// using the lightweight line lexer (no `giallo` grammar loading and no `git grep`
/// caller searches). Used so the UI opens immediately while full [`analyze`] runs
/// on a background thread.
pub fn analyze_fast(files: &[FileDiff], cfg: &ReviewConfig) -> Vec<Insight> {
    let noise: Vec<bool> = files.iter().map(|f| is_noise(f, cfg)).collect();
    let mut flags: Vec<Vec<Flag>> = vec![Vec::new(); files.len()];
    let locks = lock_changes(files, &mut flags);
    for (fi, f) in files.iter().enumerate() {
        if noise[fi] {
            continue;
        }
        file_flags(f, || None, &mut flags[fi]);
        if !f.binary && f.status != Status::Deleted {
            let pack = if is_prose(&f.ext().to_ascii_lowercase()) {
                None
            } else {
                crate::packs::for_file(&f.path, None)
            };
            let tests = TestRegion::of(f, pack);
            let lexed = Lexed {
                pack,
                ..Lexed::default()
            };
            let mut moved = moved_test_defs(f, &lexed);
            for (hi, h) in f.hunks.iter().enumerate() {
                hunk_flags(f, hi, h, &tests, &lexed, &mut moved, &mut flags[fi]);
            }
        }
    }
    link_lockfiles(files, &locks, &mut flags);
    flags
        .into_iter()
        .zip(noise)
        .zip(locks)
        .map(|((mut flags, noise), lock)| {
            flags.sort_by_key(|f| (std::cmp::Reverse(f.severity()), f.hunk, f.line));
            Insight {
                flags,
                noise,
                author: None,
                lock,
            }
        })
        .collect()
}

/// Everything the review knows about each file. `repo` is given for a review of
/// the working tree, where callers can be searched for; `prompt` is what the user
/// asked for, when known.
pub fn analyze(repo: Option<&Path>, files: &[FileDiff], cfg: &ReviewConfig) -> Vec<Insight> {
    let noise: Vec<bool> = files.iter().map(|f| is_noise(f, cfg)).collect();
    let mut flags: Vec<Vec<Flag>> = vec![Vec::new(); files.len()];
    let locks = lock_changes(files, &mut flags);
    // Each file's grammar and language pack; none for noise, binaries and prose.
    let langs: Vec<(Option<String>, Option<&Pack>)> = files
        .iter()
        .zip(&noise)
        .map(|(f, &noise)| {
            if noise || f.binary || is_prose(&f.ext().to_ascii_lowercase()) {
                return (None, None);
            }
            let lang = grammar_of(f);
            let pack = crate::packs::for_file(&f.path, lang.as_deref());
            let lang = lang.filter(|_| pack.is_none_or(|p| p.use_grammar));
            (lang, pack)
        })
        .collect();
    let packs: Vec<Option<&Pack>> = langs.iter().map(|(_, p)| *p).collect();
    for (fi, f) in files.iter().enumerate() {
        if noise[fi] {
            continue;
        }
        file_flags(f, || grammar_of(f), &mut flags[fi]);
        if !f.binary && f.status != Status::Deleted {
            let (lang, pack) = &langs[fi];
            let tests = TestRegion::of(f, *pack);
            let lexed = Lexed::of(f, lang.as_deref(), *pack);
            // The test definitions added anywhere in the file, to tell a test moved
            // to another hunk from one removed.
            let mut moved = moved_test_defs(f, &lexed);
            for (hi, h) in f.hunks.iter().enumerate() {
                hunk_flags(f, hi, h, &tests, &lexed, &mut moved, &mut flags[fi]);
            }
        }
    }
    if let Some(repo) = repo {
        caller_flags(repo, files, &noise, &packs, &mut flags);
    }
    link_lockfiles(files, &locks, &mut flags);
    flags
        .into_iter()
        .zip(noise)
        .zip(locks)
        .map(|((mut flags, noise), lock)| {
            flags.sort_by_key(|f| (std::cmp::Reverse(f.severity()), f.hunk, f.line));
            Insight {
                flags,
                noise,
                author: None,
                lock,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{compute_hunks, split_lines};
    use crate::git::Mode;

    fn file(path: &str, old: &str, new: &str) -> FileDiff {
        let o = split_lines(old);
        let n = split_lines(new);
        FileDiff {
            path: path.into(),
            old_path: None,
            status: Status::Modified,
            mode: Mode::Regular,
            old_mode: None,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        }
    }

    fn kinds(f: &FileDiff) -> Vec<FlagKind> {
        let mut k: Vec<FlagKind> = analyze(None, std::slice::from_ref(f), &ReviewConfig::default())
            .remove(0)
            .flags
            .iter()
            .map(|f| f.kind)
            .collect();
        k.sort();
        k.dedup();
        k
    }

    #[test]
    fn removed_assertions_are_counted() {
        let heads = |old: &str, new: &str| -> Vec<String> {
            analyze(
                None,
                &[file("src/a.rs", old, new)],
                &ReviewConfig::default(),
            )
            .remove(0)
            .flags
            .iter()
            .filter(|f| f.kind == FlagKind::AssertWeakened)
            .map(Flag::head)
            .collect()
        };
        let old = "#[test]\nfn t() {\n    assert_eq!(a(), 1);\n    assert_eq!(b(), 2);\n    assert!(c());\n    run();\n}\n";
        let new = "#[test]\nfn t() {\n    run();\n}\n";
        assert_eq!(heads(old, new), ["3 assertions removed"]);
        let new =
            "#[test]\nfn t() {\n    assert_eq!(a(), 1);\n    assert_eq!(b(), 2);\n    run();\n}\n";
        assert_eq!(heads(old, new), ["1 assertion removed"]);
    }

    #[test]
    fn flags_the_usual_ai_mistakes() {
        let old = "#[test]\nfn works() {\n    assert_eq!(f(), 2);\n    assert!(g());\n}\n";
        let new = "#[test]\n#[ignore]\nfn works() {\n    assert!(true);\n}\n";
        let k = kinds(&file("src/a.rs", old, new));
        assert!(k.contains(&FlagKind::TestSkipped), "{k:?}");
        assert!(k.contains(&FlagKind::AssertWeakened), "{k:?}");

        let k = kinds(&file(
            "a.ts",
            "x\n",
            "x\ntry { go() } catch (e) {}\nconst y = z as any;\n// TODO: later\nconsole.log(y)\n// foo(bar);\nconst KEY = \"sk-abcdefghijklmnopqrstuvwx\";\n",
        ));
        for want in [
            FlagKind::ErrorSwallowed,
            FlagKind::EscapeHatch,
            FlagKind::Todo,
            FlagKind::Debug,
            FlagKind::CommentedOut,
            FlagKind::Secret,
        ] {
            assert!(k.contains(&want), "{want:?} in {k:?}");
        }

        // Python: except/pass over two lines.
        let k = kinds(&file(
            "a.py",
            "x = 1\n",
            "x = 1\ntry:\n    go()\nexcept Exception:\n    pass\n",
        ));
        assert!(k.contains(&FlagKind::ErrorSwallowed), "{k:?}");

        // A test that was only renamed isn't removed; one deleted is.
        let k = kinds(&file(
            "t.py",
            "def test_a():\n    pass\n",
            "def test_b():\n    pass\n",
        ));
        assert!(!k.contains(&FlagKind::TestRemoved), "{k:?}");
        let k = kinds(&file("t.py", "x\ndef test_a():\n    assert f()\n", "x\n"));
        assert!(k.contains(&FlagKind::TestRemoved), "{k:?}");

        // Patterns in strings, comments and docs aren't code.
        let k = kinds(&file(
            "src/p.rs",
            "a\n",
            "a\n/// test skipped: #[ignore]\nlet re = r\"\\.unwrap\\(\\)|TODO\";\nlet m = \"console.log(x)\";\n",
        ));
        assert!(k.is_empty(), "{k:?}");
        let k = kinds(&file(
            "src/p.rs",
            "a\n",
            "a\nstatic TODO: u8 = 1;\n// mentions eslint-disable in passing\n/// A TODO marker.\n",
        ));
        assert!(k.is_empty(), "{k:?}");
        let k = kinds(&file(
            "w.ts",
            "a\n",
            "a\n// eslint-disable-next-line\nf(); // TODO: later\n",
        ));
        assert_eq!(k, [FlagKind::EscapeHatch, FlagKind::Todo]);
        let k = kinds(&file(
            "README.md",
            "a\n",
            "a\nFlags `unwrap()` and TODOs, #[ignore].\n",
        ));
        assert!(k.is_empty(), "{k:?}");
        // In a test module, unwrap and fixtures are fine; skipping a test isn't.
        let k = kinds(&file(
            "src/q.rs",
            "fn f() {}\n#[cfg(test)]\nmod tests {\n}\n",
            "fn f() {}\n#[cfg(test)]\nmod tests {\n    #[ignore]\n    fn t() { g().unwrap(); let k = \"sk-abcdefghijklmnopqrstuvwx\"; }\n}\n",
        ));
        assert_eq!(k, [FlagKind::TestSkipped]);
        // A test-only import at the top doesn't make the whole file test code.
        let k = kinds(&file(
            "src/r.rs",
            "#[cfg(test)]\nuse x::y;\nfn f() {}\n",
            "#[cfg(test)]\nuse x::y;\nfn f() { g().unwrap(); }\n",
        ));
        assert_eq!(k, [FlagKind::EscapeHatch]);
        assert!(opens_mod("pub(crate) mod tests {") && opens_mod("mod tests {"));
        assert!(!opens_mod("mod tests;") && !opens_mod("use x;") && !opens_mod("fn f() {"));

        // Across lines, only the grammar knows: a block comment and a multi-line
        // string hide what's in them; the next line after them is code again.
        let k = kinds(&file(
            "src/b.rs",
            "a\n",
            "a\n/*\n  x.unwrap();\n*/\nlet s = \"\n  dbg!(y)\n\";\n",
        ));
        assert!(k.is_empty(), "{k:?}");
        let k = kinds(&file(
            "src/b.rs",
            "a\n",
            "a\n/* note */\nlet v = x.unwrap();\n",
        ));
        assert_eq!(k, [FlagKind::EscapeHatch]);

        // Clean code has no flags; doc comments aren't commented-out code.
        assert!(
            kinds(&file(
                "a.rs",
                "a\n",
                "a\n/// Returns x.\nfn x() -> u8 { 1 }\n"
            ))
            .is_empty()
        );
    }

    #[test]
    fn lockfiles_flag_new_sources_and_major_updates_in_both_passes() {
        let cfg = ReviewConfig::default();
        let pkg = |n: &str, v: &str, s: &str| {
            format!("[[package]]\nname = \"{n}\"\nversion = \"{v}\"\nsource = \"{s}\"\n")
        };
        let crates = "registry+https://github.com/rust-lang/crates.io-index";
        let old = pkg("rand", "0.8.5", crates);
        let new =
            pkg("rand", "0.9.0", crates) + &pkg("x", "1.0.0", "git+https://example.com/x#abc");
        let mut f = file("Cargo.lock", &old, &new);
        f.old_bytes = old.into_bytes();
        f.new_bytes = new.into_bytes();
        let files = [f];
        for ins in [
            analyze_fast(&files, &cfg),
            analyze(None, &[files[0].clone_for_risk()], &cfg),
        ] {
            let ins = &ins[0];
            assert!(ins.noise);
            let kinds: Vec<_> = ins.flags.iter().map(|f| f.kind).collect();
            assert_eq!(kinds, [FlagKind::PackageSource, FlagKind::Dependency]);
            assert_eq!(
                ins.flags[0].head(),
                "new package source: git+https://example.com/x"
            );
            assert_eq!(ins.flags[1].head(), "dependencies changed: 1 major update");
            assert_eq!(ins.lock.as_ref().unwrap().bumped.len(), 1);
        }
    }

    #[test]
    fn paths_dependencies_and_noise() {
        let k = kinds(&file(
            "Cargo.toml",
            "[dependencies]\n",
            "[dependencies]\nserde = \"1\"\n",
        ));
        assert_eq!(k, [FlagKind::Dependency]);
        let k = kinds(&file(".github/workflows/ci.yml", "a\n", "b\n"));
        assert_eq!(k, [FlagKind::CiConfig]);
        let cfg = ReviewConfig::default();
        assert!(is_noise(&file("Cargo.lock", "a\n", "b\n"), &cfg));
        assert!(is_noise(&file("web/dist/app.min.js", "a\n", "b\n"), &cfg));
        assert!(is_noise(
            &file("x.rs", "", "// @generated by tool\nfn a(){}\n"),
            &cfg
        ));
        for marker in [
            "// Code generated by protoc-gen-go. DO NOT EDIT.",
            "// Generated by the protocol buffer compiler.  DO NOT EDIT!",
            "# This file is automatically @generated by Cargo.",
            "# This file is auto-generated",
            "/* autogenerated */",
            " * @generated SignedSource<<abc>>",
            "<!-- AUTO-GENERATED FILE -->",
        ] {
            let f = file("x.txt", "", &format!("{marker}\nbody\n"));
            assert!(is_noise(&f, &cfg), "{marker}");
        }
        for prose in [
            r#""""Helpers for parsing auto-generated API client responses.""""#,
            "// Parses the autogenerated ids of the API",
            "let s = \"DO NOT EDIT\";",
        ] {
            let f = file("x.txt", "", &format!("{prose}\nbody\n"));
            assert!(!is_noise(&f, &cfg), "{prose}");
        }
        assert!(!is_noise(&file("src/lock.rs", "a\n", "b\n"), &cfg));
        let custom = ReviewConfig {
            noise: vec!["docs/**".into()],
            noise_defaults: false,
            ..cfg
        };
        assert!(is_noise(&file("docs/a.md", "a\n", "b\n"), &custom));
        assert!(!is_noise(&file("Cargo.lock", "a\n", "b\n"), &custom));
    }

    #[test]
    fn finds_callers_of_changed_signatures() {
        use crate::testutil::git;
        let dir = crate::testutil::repo("callers");
        let old_a = "struct R;\nimpl R {\n    fn compute_total(&self, x: u8) -> u8 { x }\n}\n";
        let new_a =
            "struct R;\nimpl R {\n    fn compute_total(&self, x: u8, y: u8) -> u8 { x + y }\n}\n";
        std::fs::write(dir.join("a.rs"), old_a).unwrap();
        // A method call (a caller), and a free function of the same name (not one).
        std::fs::write(
            dir.join("b.rs"),
            "fn other(r: &R) { r.compute_total(1); }\nfn free() { compute_total(2); }\n",
        )
        .unwrap();
        std::fs::write(dir.join("c.rs"), "fn c(r: &R) { r.compute_total(3); }\n").unwrap();
        std::fs::write(dir.join("notes.md"), "Call r.compute_total(x) first.\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.rs"), new_a).unwrap();
        // Changed by an earlier turn: not in this review, but not untouched either.
        std::fs::write(dir.join("c.rs"), "fn c(r: &R) { r.compute_total(3, 4); }\n").unwrap();
        let f = file("a.rs", old_a, new_a);
        let callers = || {
            analyze(
                Some(&dir),
                std::slice::from_ref(&f),
                &ReviewConfig::default(),
            )
            .remove(0)
            .flags
            .into_iter()
            .find(|f| f.kind == FlagKind::Callers)
        };
        let c = callers().expect("callers flag");
        assert!(c.detail.contains("b.rs:1:"), "{}", c.detail);
        assert!(!c.detail.contains("b.rs:2:"), "{}", c.detail);
        assert!(!c.detail.contains("c.rs"), "{}", c.detail);
        // A mention in prose isn't a call site.
        assert!(!c.detail.contains("notes.md"), "{}", c.detail);
        assert_eq!(c.hunk, Some(0));

        // Another method with the same name: its calls look the same, so say nothing.
        std::fs::write(
            dir.join("d.rs"),
            "struct D;\nimpl D {\n    fn compute_total(&self) {}\n}\n",
        )
        .unwrap();
        assert_eq!(callers(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One heuristic case: a change to `path`, and exactly the flag kinds it
    /// should raise.
    struct Case {
        name: &'static str,
        path: &'static str,
        old: String,
        new: String,
        want: Vec<FlagKind>,
    }

    fn case(
        name: &'static str,
        path: &'static str,
        old: impl Into<String>,
        new: impl Into<String>,
        want: &[FlagKind],
    ) -> Case {
        let mut want = want.to_vec();
        want.sort();
        Case {
            name,
            path,
            old: old.into(),
            new: new.into(),
            want,
        }
    }

    /// Run every case and report all the ones that miss at once, so one run shows
    /// the whole picture.
    fn run_cases(cases: &[Case]) {
        let misses: Vec<String> = cases
            .iter()
            .filter_map(|c| {
                let got = kinds(&file(c.path, &c.old, &c.new));
                (got != c.want).then(|| format!("{}: want {:?}, got {got:?}", c.name, c.want))
            })
            .collect();
        assert!(misses.is_empty(), "\n{}", misses.join("\n"));
    }

    /// `n` lines of plain Python assignments.
    fn py_lines(prefix: &str, n: usize) -> String {
        (0..n).map(|i| format!("{prefix}{i} = {i}\n")).collect()
    }

    /// What this test needs of a file of `tests/packs/`. `tests/packs.rs` runs the
    /// cases through `approbo pack` and owns the full format.
    #[derive(serde::Deserialize)]
    struct PackFile {
        pack: String,
        #[serde(default, rename = "case")]
        cases: Vec<PackFileCase>,
        #[serde(default, rename = "command")]
        commands: Vec<toml::Value>,
        #[serde(default, rename = "output")]
        outputs: Vec<toml::Value>,
    }

    #[derive(serde::Deserialize)]
    struct PackFileCase {
        name: String,
        path: String,
    }

    /// Every built-in pack has a file of cases in `tests/packs/`, named after it,
    /// with the kinds of case its pack calls for, and every `[[case]]` is about a
    /// file of that pack. Whether the cases pass is `tests/packs.rs`'s job: this
    /// needs the packs themselves, which the binary doesn't show.
    #[test]
    fn pack_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/packs");
        let mut problems = Vec::new();
        for pack in crate::packs::builtin() {
            let shown = format!("{}.toml", pack.name);
            let Ok(text) = std::fs::read_to_string(dir.join(&shown)) else {
                problems.push(format!("pack `{}` has no tests/packs/{shown}", pack.name));
                continue;
            };
            let set: PackFile = toml::from_str(&text).unwrap_or_else(|e| panic!("{shown}: {e}"));
            if set.pack != pack.name {
                problems.push(format!("{shown} holds the cases of pack `{}`", set.pack));
            }
            let has_files = !pack.extensions.is_empty()
                || !pack.grammars.is_empty()
                || !pack.manifests.is_empty()
                || !pack.noise.is_empty()
                || !pack.test_paths.is_empty()
                || !pack.config.is_empty();
            let c = &pack.commands;
            let has_commands = [&c.test, &c.lint, &c.build, &c.install]
                .iter()
                .any(|l| !l.is_empty());
            if has_files && set.cases.is_empty() {
                problems.push(format!("{shown} has no [[case]] for the files of its pack"));
            }
            if has_commands && set.commands.is_empty() {
                problems.push(format!(
                    "{shown} has no [[command]] for the commands of its pack"
                ));
            }
            if !c.failure.is_empty() && set.outputs.is_empty() {
                problems.push(format!(
                    "{shown} has no [[output]] for the failure patterns of its pack"
                ));
            }
            for c in &set.cases {
                // A file of the pack: in its language, one of its manifests, its noise,
                // its test files or its config.
                let f = file(&c.path, "", "");
                let name = c.path.rsplit('/').next().unwrap_or(&c.path);
                let belongs = crate::packs::for_file(&c.path, grammar_of(&f).as_deref())
                    .is_some_and(|p| p.name == pack.name)
                    || pack.manifests.iter().any(|m| m.file.is_match(name))
                    || pack.noise.hit(&c.path)
                    || pack.test_paths.hit(&c.path)
                    || pack.config.hit(&c.path);
                if !belongs {
                    problems.push(format!(
                        "{shown}: case `{}`: {} isn't a file of this pack",
                        c.name, c.path
                    ));
                }
            }
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }

    #[test]
    fn secrets() {
        use FlagKind::*;
        run_cases(&[
            case(
                "aws key",
                "src/a.ts",
                "",
                "const k = \"AKIAABCDEFGHIJKLMNOP\";\n",
                &[Secret],
            ),
            case(
                "password literal",
                "app/settings.py",
                "",
                "PASSWORD = \"hunter2hunter2\"\n",
                &[Secret],
            ),
            case(
                "github token",
                "deploy.yml",
                "",
                "token: ghp_abcdefghijklmnopqrstuvwxyz0123456789\n",
                &[Secret],
            ),
            case(
                "private key",
                "certs/key.pem",
                "",
                "-----BEGIN RSA PRIVATE KEY-----\n",
                &[Secret],
            ),
            case(
                "slack token",
                "bot.js",
                "",
                "const t = 'xoxb-1234567890-abcdef';\n",
                &[Secret],
            ),
            case(
                "in prose",
                "docs/setup.md",
                "",
                "Use AKIAABCDEFGHIJKLMNOP as the key.\n",
                &[Secret],
            ),
            case(
                "password read from env",
                "app/settings.py",
                "",
                "PASSWORD = os.environ[\"PASSWORD\"]\n",
                &[],
            ),
            case("key from a call", "a.py", "", "api_key = load_key()\n", &[]),
            case(
                "fixture in a test file",
                "tests/test_auth.py",
                "",
                "TOKEN = \"sk-abcdefghijklmnopqrstuvwx\"\n",
                &[],
            ),
            case(
                "removed, not added",
                "a.ts",
                "const k = \"AKIAABCDEFGHIJKLMNOP\";\n",
                "",
                &[],
            ),
        ]);
    }

    #[test]
    fn commented_out_code() {
        use FlagKind::*;
        run_cases(&[
            case("call", "a.ts", "", "// foo(bar);\n", &[CommentedOut]),
            case(
                "let",
                "src/a.rs",
                "",
                "// let x = compute(1);\n",
                &[CommentedOut],
            ),
            case("python call", "a.py", "", "# do_it(x)\n", &[CommentedOut]),
            case("closing brace", "a.ts", "", "// }\n", &[CommentedOut]),
            case("prose", "a.ts", "", "// Returns the parsed value\n", &[]),
            case(
                "prose naming a call",
                "a.ts",
                "",
                "// Same as parse(s)\n",
                &[],
            ),
            case(
                "prose starting with for",
                "a.ts",
                "",
                "// for each hunk (in order), count its lines\n",
                &[],
            ),
            case(
                "prose starting with return",
                "a.ts",
                "",
                "// return early: nothing changed\n",
                &[],
            ),
            case(
                "doc comment",
                "src/a.rs",
                "",
                "/// let x = compute(1);\nfn f() {}\n",
                &[],
            ),
            case("shebang", "run.sh", "", "#!/bin/sh\n", &[]),
        ]);
    }

    #[test]
    fn config_paths() {
        use FlagKind::*;
        run_cases(&[
            case(
                "workflow",
                ".github/workflows/ci.yml",
                "a: 1\n",
                "a: 2\n",
                &[CiConfig],
            ),
            case(
                "Dockerfile",
                "Dockerfile",
                "FROM a\n",
                "FROM b\n",
                &[CiConfig],
            ),
            case(
                "nested Dockerfile",
                "svc/api/Dockerfile.dev",
                "FROM a\n",
                "FROM b\n",
                &[CiConfig],
            ),
            case(".env at the root", ".env", "A=1\n", "A=2\n", &[CiConfig]),
            case(
                "tsconfig",
                "web/tsconfig.json",
                "{}\n",
                "{ }\n",
                &[CiConfig],
            ),
            case(
                "claude settings",
                ".claude/settings.json",
                "{}\n",
                "{ }\n",
                &[CiConfig],
            ),
            case(
                "toolchain",
                "rust-toolchain.toml",
                "a = 1\n",
                "a = 2\n",
                &[CiConfig],
            ),
            case(
                "a source file named github",
                "src/github.rs",
                "fn a() {}\n",
                "fn b() {}\n",
                &[],
            ),
            case(
                "a file with env in its name",
                "src/app.env.ts",
                "a;\n",
                "b;\n",
                &[],
            ),
            case(
                "docs about Dockerfiles",
                "docs/MyDockerfiles.md",
                "a\n",
                "b\n",
                &[],
            ),
        ]);
    }

    #[test]
    fn manifest_flags_name_the_lockfile_beside_them() {
        let cfg = ReviewConfig::default();
        let pkg = |n: &str, v: &str| {
            format!(
                "[[package]]\nname = \"{n}\"\nversion = \"{v}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
            )
        };
        let (old, new) = (pkg("rand", "0.8.5"), pkg("rand", "0.8.6"));
        let mut lock = file("Cargo.lock", &old, &new);
        lock.old_bytes = old.into_bytes();
        lock.new_bytes = new.into_bytes();
        let toml = file(
            "Cargo.toml",
            "[package]\nname = \"x\"\n\n[dependencies]\n",
            "[package]\nname = \"x\"\n\n[dependencies]\nrand = \"0.8.6\"\n",
        );
        // Another crate's manifest isn't linked to this lockfile.
        let other = file(
            "sub/Cargo.toml",
            "[package]\nname = \"y\"\n\n[dependencies]\n",
            "[package]\nname = \"y\"\n\n[dependencies]\nserde = \"1\"\n",
        );
        let files = [toml, lock, other];
        for ins in [
            analyze_fast(&files, &cfg),
            analyze(
                None,
                &files
                    .iter()
                    .map(FileDiff::clone_for_risk)
                    .collect::<Vec<_>>(),
                &cfg,
            ),
        ] {
            let dep = |i: usize| {
                ins[i]
                    .flags
                    .iter()
                    .find(|f| f.kind == FlagKind::Dependency)
                    .unwrap()
                    .head()
            };
            assert_eq!(
                dep(0),
                "dependencies changed: rand = \"0.8.6\" · Cargo.lock: 1 updated"
            );
            assert_eq!(dep(2), "dependencies changed: serde = \"1\"");
        }
    }

    #[test]
    fn large_binaries_are_flagged_when_new_or_much_bigger() {
        assert_eq!(large_binary(0, 999_999), None);
        assert_eq!(
            large_binary(0, 2_000_000).as_deref(),
            Some("2.0 MB, a new file")
        );
        assert_eq!(
            large_binary(94_400, 1_600_000).as_deref(),
            Some("94.4 KB -> 1.6 MB, 16x its old size")
        );
        // Big, but not much bigger than it was.
        assert_eq!(large_binary(1_500_000, 2_000_000), None);
        // Both passes see it, the background one through its copy of the files.
        let mut f = file("intro.mp4", "", "");
        f.binary = true;
        f.old_bytes = vec![1; 94_400];
        f.new_bytes = vec![2; 1_600_000];
        let cfg = ReviewConfig::default();
        for ins in [
            analyze_fast(std::slice::from_ref(&f), &cfg),
            analyze(None, &[f.clone_for_risk()], &cfg),
        ] {
            let kinds: Vec<_> = ins[0].flags.iter().map(|f| f.kind).collect();
            assert_eq!(kinds, [FlagKind::LargeBinary]);
        }
    }

    #[test]
    fn large_deletions_and_noise() {
        use FlagKind::*;
        run_cases(&[
            case(
                "40 lines gone",
                "src/a.py",
                py_lines("x", 40),
                "",
                &[LargeDeletion],
            ),
            case(
                "40 replaced by 20",
                "src/a.py",
                py_lines("x", 40),
                py_lines("y", 20),
                &[],
            ),
            case("29 lines gone", "src/a.py", py_lines("x", 29), "", &[]),
            case(
                "a source dir named like dist",
                "src/redist/a.js",
                "",
                "console.log(x);\n",
                &[Debug],
            ),
            case(
                "a source dir named like vendor",
                "src/myvendor/a.js",
                "",
                "console.log(x);\n",
                &[Debug],
            ),
        ]);

        // Whole files deleted.
        let deleted = |path: &str, old: &str| {
            let mut f = file(path, old, "");
            f.status = Status::Deleted;
            f.new_exists = false;
            kinds(&f)
        };
        assert_eq!(
            deleted("tests/test_a.py", "def test_a():\n    run()\n"),
            [TestRemoved]
        );
        // Removing a whole file isn't flagged for what it removes.
        assert_eq!(deleted("src/big.py", &py_lines("x", 40)), []);
        let tested = "fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert_eq!(1, 1);\n    }\n}\n";
        assert_eq!(deleted("src/lib.rs", tested), []);
    }

    #[test]
    fn signatures_follow_the_pack() {
        let sig = |pack: &Pack, src: &str| {
            let lines: Vec<String> = src.lines().map(String::from).collect();
            signature(&lines, 0, pack)
        };
        let rust = crate::packs::for_file("a.rs", None).unwrap();
        assert_eq!(
            sig(rust, "pub fn f(a: u8, b: u8) -> u8 {"),
            sig(rust, "pub fn f(\n    a: u8,\n    b: u8,\n) -> u8 {")
        );
        assert_ne!(
            sig(rust, "fn f(a: u8) {"),
            sig(rust, "fn f(a: u8, b: u8) {")
        );
        let python = crate::packs::for_file("a.py", None).unwrap();
        assert_eq!(
            sig(python, "def f(a, b) -> int:"),
            sig(python, "def f(\n    a,\n    b,\n) -> int:")
        );
        // A language whose parameters are only separated by spaces.
        let hs = crate::packs::parse(
            "t",
            "version = 1\nname = \"hs\"\n[signature]\nparams = \"\"\nends = \"=\"\n",
        )
        .unwrap();
        assert_eq!(sig(&hs, "add x y = x + y"), sig(&hs, "add  x  y = y + x"));
        assert_ne!(
            sig(&hs, "add x y = x + y"),
            sig(&hs, "add x y z = x + y + z")
        );
        assert!(
            crate::packs::parse(
                "t",
                "version = 1\nname = \"x\"\n[signature]\nparams = \"(\"\n"
            )
            .is_err()
        );
    }

    #[test]
    fn caller_cases() {
        use crate::testutil::git;
        let dir = crate::testutil::repo("caller-cases");
        let w = |p: &str, s: &str| std::fs::write(dir.join(p), s).unwrap();
        let old_a = "def compute_total(x):\n    return x\n\n\ndef helper_value(x):\n    return x\n";
        w("a.py", old_a);
        w(
            "b.py",
            "from a import compute_total\nprint(compute_total(1))\nobj.compute_total(2)\nprint(helper_value(3))\n",
        );
        let old_r = "pub fn sum_pair(a: u8, b: u8) -> u8 {\n    a + b\n}\n";
        w("r.rs", old_r);
        w("s.rs", "fn s() { let _ = sum_pair(1, 2); }\n");
        let old_cart = "<?php\nclass Cart\n{\n    public function addItem($id)\n    {\n    }\n}\n";
        w("Cart.php", old_cart);
        w(
            "Checkout.php",
            "<?php\n$cart->addItem(1);\nCart::addItem(2);\naddItem(3);\n",
        );
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        let callers = |path: &str, old: &str, new: &str| {
            w(path, new);
            analyze(
                Some(&dir),
                &[file(path, old, new)],
                &ReviewConfig::default(),
            )
            .remove(0)
            .flags
            .into_iter()
            .find(|f| f.kind == FlagKind::Callers)
            .map(|f| f.detail)
        };

        // A Python function grew a parameter: its call is found, the method of
        // another object with the same name isn't.
        let new_a = old_a.replace("compute_total(x)", "compute_total(x, y)");
        let d = callers("a.py", old_a, &new_a).expect("callers flag");
        assert!(d.contains("b.py:2:"), "{d}");
        assert!(!d.contains("b.py:3:"), "{d}");
        w("a.py", old_a);

        // Only a body changed: nothing to say.
        let body = old_a.replace("return x\n\n\ndef helper", "return x + 1\n\n\ndef helper");
        assert_eq!(callers("a.py", old_a, &body), None);
        w("a.py", old_a);

        // A PHP method grew a parameter: `$x->addItem(` and `Cart::addItem(` call
        // it, a bare `addItem(` doesn't.
        let new_cart = old_cart.replace("addItem($id)", "addItem($id, $qty)");
        let d = callers("Cart.php", old_cart, &new_cart).expect("callers flag");
        assert!(d.contains("Checkout.php:2:"), "{d}");
        assert!(d.contains("Checkout.php:3:"), "{d}");
        assert!(!d.contains("Checkout.php:4:"), "{d}");
        w("Cart.php", old_cart);

        // A name too common to search for (PHP's toArray()): nothing to say.
        let old_job =
            "<?php\nclass SendMail\n{\n    public function toArray($mail)\n    {\n    }\n}\n";
        w("SendMail.php", old_job);
        w("Dispatch.php", "<?php\n$job->toArray($mail);\n");
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "jobs"]);
        let new_job = old_job.replace("toArray($mail)", "toArray($mail, $queue)");
        assert_eq!(callers("SendMail.php", old_job, &new_job), None);
        w("SendMail.php", old_job);

        // rustfmt spread the same signature over several lines: callers still fit.
        let spread = "pub fn sum_pair(\n    a: u8,\n    b: u8,\n) -> u8 {\n    a + b\n}\n";
        assert_eq!(callers("r.rs", old_r, spread), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pest_single_quoted_skip_and_todo_flagged_under_fallback_lexer() {
        let php = crate::packs::for_file("tests/Feature/CartTest.php", None);
        assert_eq!(
            code_of("it('totals')->skip('flaky');", php, false),
            "it(\"\")->skip(\"\");"
        );

        let fast_flags = |path: &str, new: &str| -> Vec<FlagKind> {
            analyze_fast(&[file(path, "", new)], &ReviewConfig::default())
                .remove(0)
                .flags
                .into_iter()
                .map(|f| f.kind)
                .collect()
        };

        assert_eq!(
            fast_flags(
                "tests/Feature/CartTest.php",
                "<?php\nit('totals', fn () => run())->skip('flaky on CI');\n",
            ),
            vec![FlagKind::TestSkipped]
        );
        assert_eq!(
            fast_flags(
                "tests/Feature/CartTest.php",
                "<?php\nit('totals')->todo('write later');\n",
            ),
            vec![FlagKind::TestSkipped]
        );
        assert_eq!(
            fast_flags(
                "app/Services/Feed.php",
                "<?php\n$rest = $items->skip(3)->take(10);\n",
            ),
            Vec::<FlagKind>::new()
        );
    }

    #[test]
    fn assert_weakened_counts_removed_independently_and_keeps_rule_label() {
        // 3 assertions removed, 2 weak `assert!(true)` added: net removed is 1 (not max(2, 1) = 2).
        let old = "#[test]\nfn t() {\n    assert_eq!(a, 1);\n    assert_eq!(b, 2);\n    assert_eq!(c, 3);\n}\n";
        let new = "#[test]\nfn t() {\n    assert!(true);\n    assert!(true);\n}\n";
        let ins = analyze_fast(&[file("src/lib.rs", old, new)], &ReviewConfig::default());
        let flag = ins[0]
            .flags
            .iter()
            .find(|f| f.kind == FlagKind::AssertWeakened)
            .expect("AssertWeakened flag");
        assert!(
            flag.detail.starts_with("1 assertion removed; "),
            "unexpected detail: {}",
            flag.detail
        );
        assert!(flag.detail.contains("assert!(true)"));
        assert!(flag.detail.contains("(+1 more)"));
        assert_eq!(flag.head(), flag.detail);

        // Rule-only AssertWeakened (no net assertion deletions) keeps its label in head().
        let old2 = "#[test]\nfn t() {\n    let x = 1;\n}\n";
        let new2 = "#[test]\nfn t() {\n    let x = 1;\n    assert!(true);\n    assert!(true);\n}\n";
        let ins2 = analyze_fast(&[file("src/lib.rs", old2, new2)], &ReviewConfig::default());
        let flag2 = ins2[0]
            .flags
            .iter()
            .find(|f| f.kind == FlagKind::AssertWeakened)
            .expect("rule-sourced AssertWeakened flag");
        assert!(
            flag2.detail.contains("assert!(true)") && flag2.detail.contains("(+1 more)"),
            "unexpected detail: {}",
            flag2.detail
        );
        assert!(
            flag2.head().starts_with("assertions removed: "),
            "rule-sourced AssertWeakened must keep its label in head(): {}",
            flag2.head()
        );
    }

    #[test]
    fn file_flags_avoids_grammar_lookup_when_unneeded_and_in_analyze_fast() {
        let mut del_src = file("src/lib.rs", "fn a() {}\n", "");
        del_src.status = Status::Deleted;
        let mut called = false;
        let mut out = Vec::new();
        file_flags(
            &del_src,
            || {
                called = true;
                Some("rust".into())
            },
            &mut out,
        );
        assert!(!called, "non-test deleted file must not query grammar");
        assert!(out.is_empty());

        let mut del_test = file("tests/unit_test.rs", "#[test]\nfn a() {}\n", "");
        del_test.status = Status::Deleted;
        let mut called_test = false;
        let mut out_test = Vec::new();
        file_flags(
            &del_test,
            || {
                called_test = true;
                Some("rust".into())
            },
            &mut out_test,
        );
        assert!(
            !called_test,
            "known-extension deleted test file must not query grammar"
        );
        assert!(out_test.iter().any(|f| f.kind == FlagKind::TestRemoved));

        // Unknown extension in a test directory only queries grammar when given one.
        let mut del_unknown = file("tests/run_suite", "#!/usr/bin/env python3\n", "");
        del_unknown.status = Status::Deleted;
        let mut called_unknown = false;
        let mut out_unknown = Vec::new();
        file_flags(
            &del_unknown,
            || {
                called_unknown = true;
                Some("python".into())
            },
            &mut out_unknown,
        );
        assert!(called_unknown);
        assert!(out_unknown.iter().any(|f| f.kind == FlagKind::TestRemoved));

        // analyze_fast passes None and still flags known deleted test files.
        let fast = analyze_fast(&[del_test], &ReviewConfig::default());
        assert!(
            fast[0]
                .flags
                .iter()
                .any(|f| f.kind == FlagKind::TestRemoved)
        );
    }

    #[test]
    fn declares_dependency_handles_single_line_toml_json_and_yaml_same_indent() {
        let has_dep = |path: &str, old: &str, new: &str| {
            analyze_fast(&[file(path, old, new)], &ReviewConfig::default())[0]
                .flags
                .iter()
                .any(|f| f.kind == FlagKind::Dependency)
        };

        // Single-line PEP 621 / PEP 517 TOML dependency arrays.
        assert!(has_dep(
            "pyproject.toml",
            "[project]\nname = \"app\"\n",
            "[project]\nname = \"app\"\ndependencies = [\"requests>=2.0\"]\n",
        ));
        assert!(has_dep(
            "pyproject.toml",
            "[build-system]\nbuild-backend = \"hatchling.build\"\n",
            "[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n",
        ));
        assert!(!has_dep(
            "pyproject.toml",
            "[project]\nname = \"app\"\n",
            "[project]\nname = \"app\"\ndependencies = []\n",
        ));

        // Single-line JSON dependency object.
        assert!(has_dep(
            "package.json",
            "{\n  \"name\": \"app\"\n}\n",
            "{\n  \"name\": \"app\",\n  \"dependencies\": { \"lodash\": \"^4.0.0\" }\n}\n",
        ));
        assert!(!has_dep(
            "package.json",
            "{\n  \"name\": \"app\"\n}\n",
            "{\n  \"name\": \"app\",\n  \"dependencies\": {}\n}\n",
        ));
        // JSON brace on the line following `"dependencies":` plus braces inside strings.
        assert!(has_dep(
            "package.json",
            "{\n  \"description\": \"uses { brace } and { unclosed\",\n  \"dependencies\":\n  {\n  }\n}\n",
            "{\n  \"description\": \"uses { brace } and { unclosed\",\n  \"dependencies\":\n  {\n    \"pkg\": \"^1.0\"\n  }\n}\n",
        ));

        // YAML sequence items at the same indentation column as their parent key.
        let yaml_manifest = crate::packs::manifest_for("pubspec.yaml").expect("yaml manifest");
        let y_lines: Vec<String> = "dependencies:\n- requests\n- numpy\nother:\n- ignored\n"
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(declares_dependency(yaml_manifest, &y_lines, 1));
        assert!(declares_dependency(yaml_manifest, &y_lines, 2));
        assert!(!declares_dependency(yaml_manifest, &y_lines, 4));
    }

    #[test]
    fn commented_out_test_does_not_suppress_test_removed() {
        // Same-hunk commented-out test must still flag TestRemoved.
        let same_hunk = file(
            "src/lib.rs",
            "fn f() {}\n#[test]\nfn test_alpha() {\n    assert_eq!(1, 1);\n}\n",
            "fn f() {}\n// #[test]\n// fn test_alpha() {\n//     assert_eq!(1, 1);\n// }\n",
        );
        for ins in [
            analyze_fast(std::slice::from_ref(&same_hunk), &ReviewConfig::default()),
            analyze(
                None,
                std::slice::from_ref(&same_hunk),
                &ReviewConfig::default(),
            ),
        ] {
            assert!(
                ins[0].flags.iter().any(|f| f.kind == FlagKind::TestRemoved),
                "expected TestRemoved for same-hunk commented-out test: {:?}",
                ins[0].flags
            );
        }

        // Cross-hunk: removed in hunk 0, commented-out or in a string in hunk 1.
        let old = [
            "fn test_one() {}",
            "fn k1() {}",
            "fn k2() {}",
            "fn k3() {}",
            "fn k4() {}",
            "fn k5() {}",
            "fn k6() {}",
            "fn k7() {}",
            "fn k8() {}",
            "fn end() {}",
        ]
        .join("\n")
            + "\n";
        let new = [
            "fn k1() {}",
            "fn k2() {}",
            "fn k3() {}",
            "fn k4() {}",
            "fn k5() {}",
            "fn k6() {}",
            "fn k7() {}",
            "fn k8() {}",
            "// fn test_one() {}",
            "fn end() {}",
        ]
        .join("\n")
            + "\n";
        let cross_hunk = file("tests/a.rs", &old, &new);
        for ins in [
            analyze_fast(std::slice::from_ref(&cross_hunk), &ReviewConfig::default()),
            analyze(
                None,
                std::slice::from_ref(&cross_hunk),
                &ReviewConfig::default(),
            ),
        ] {
            assert!(
                ins[0].flags.iter().any(|f| f.kind == FlagKind::TestRemoved),
                "expected TestRemoved for cross-hunk commented-out test: {:?}",
                ins[0].flags
            );
        }

        // Moving a test across hunks (uncommented) still does not flag TestRemoved.
        let moved_new = new.replace("// fn test_one() {}", "fn test_one() {}");
        let moved_file = file("tests/a.rs", &old, &moved_new);
        assert!(
            !analyze(None, &[moved_file], &ReviewConfig::default())[0]
                .flags
                .iter()
                .any(|f| f.kind == FlagKind::TestRemoved)
        );
    }

    #[test]
    fn code_of_preserves_php8_attributes() {
        let php = crate::packs::for_file("tests/Unit/UserTest.php", None);
        assert_eq!(code_of("#[Test]", php, false), "#[Test]");
        assert_eq!(
            code_of(
                "    #[Route('/users')] public function index() {}",
                php,
                false
            ),
            "    #[Route(\"\")] public function index() {}"
        );
        assert_eq!(code_of("    # a real comment", php, false), "    ");

        // analyze_fast recognizes removed PHP #[Test] attribute.
        let f = file(
            "tests/Unit/UserTest.php",
            "<?php\n#[Test]\nfunction check() {}\n",
            "<?php\nfunction check() {}\n",
        );
        let fast = analyze_fast(&[f], &ReviewConfig::default());
        assert!(
            fast[0]
                .flags
                .iter()
                .any(|fl| fl.kind == FlagKind::TestRemoved),
            "{:?}",
            fast[0].flags
        );
    }

    #[test]
    fn code_of_scans_inline_block_comments_without_blanking_line() {
        let rust = crate::packs::for_file("src/lib.rs", None);
        assert_eq!(
            code_of("/* note */ assert!(true);", rust, false),
            " assert!(true);"
        );
        assert_eq!(
            code_of("  * ptr = x.unwrap();", rust, false),
            "  * ptr = x.unwrap();"
        );
        assert_eq!(
            lex_line("/* note */ assert!(true); // TODO", rust),
            (
                " assert!(true); ".to_owned(),
                "/* note */ // TODO".to_owned()
            )
        );

        let f = file(
            "src/lib.rs",
            "fn f() {}\n",
            "fn f() {\n/* note */ assert!(true);\n}\n",
        );
        let fast = analyze_fast(&[f], &ReviewConfig::default());
        assert!(
            fast[0]
                .flags
                .iter()
                .any(|fl| fl.kind == FlagKind::AssertWeakened),
            "{:?}",
            fast[0].flags
        );
    }

    #[test]
    fn declares_dependency_handles_toml_yaml_json_and_lines_edge_cases() {
        let has_dep = |path: &str, old: &str, new: &str| {
            analyze_fast(&[file(path, old, new)], &ReviewConfig::default())[0]
                .flags
                .iter()
                .any(|f| f.kind == FlagKind::Dependency)
        };

        // TOML table header with trailing comment.
        assert!(has_dep(
            "Cargo.toml",
            "[dependencies] # core\n",
            "[dependencies] # core\nserde = \"1\"\n",
        ));
        assert!(!has_dep(
            "Cargo.toml",
            "[package] # see .dependencies\n",
            "[package] # see .dependencies\nversion = \"0.2.0\"\n",
        ));

        // TOML nested array inside `dependencies = [` (lines starting with `[` or after nested `]`).
        let toml_manifest = crate::packs::manifest_for("pyproject.toml").unwrap();
        let t_lines: Vec<String> = concat!(
            "[project]\n",
            "dependencies = [\n",
            "  [\n",
            "    \"foo\",\n",
            "  ],\n",
            "  \"bar\",\n",
            "]\n",
        )
        .lines()
        .map(str::to_owned)
        .collect();
        assert!(declares_dependency(toml_manifest, &t_lines, 3));
        assert!(declares_dependency(toml_manifest, &t_lines, 5));
        // Closing delimiter `]` is skipped.
        assert!(!declares_dependency(toml_manifest, &t_lines, 6));

        // Closing delimiters in JSON, YAML, and go.mod are skipped.
        assert!(!has_dep(
            "package.json",
            "{\n  \"dependencies\": {\n  \n}\n",
            "{\n  \"dependencies\": {\n  }\n}\n",
        ));
        assert!(!has_dep(
            "go.mod",
            "module x\nrequire (\n\n",
            "module x\nrequire (\n)\n",
        ));

        // YAML requires non-empty values on the dependency header line itself.
        let yaml_manifest = crate::packs::manifest_for("pubspec.yaml").unwrap();
        let y_empty: Vec<String> = concat!(
            "name: app\n",
            "dependencies:\n",
            "dev_dependencies: # todo\n",
            "dependency_overrides: {}\n",
            "dependencies: [http]\n",
        )
        .lines()
        .map(str::to_owned)
        .collect();
        assert!(!declares_dependency(yaml_manifest, &y_empty, 1));
        assert!(!declares_dependency(yaml_manifest, &y_empty, 2));
        assert!(!declares_dependency(yaml_manifest, &y_empty, 3));
        assert!(declares_dependency(yaml_manifest, &y_empty, 4));
    }

    #[test]
    fn assert_weakened_anchors_on_first_code_assertion_not_comment() {
        let f = file(
            "src/lib.rs",
            "#[test]\nfn t() {\n    // assert!(commented_out);\n    assert!(real_check);\n}\n",
            "#[test]\nfn t() {\n}\n",
        );
        let real_idx = f.hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == Kind::Del && l.text.contains("real_check"))
            .unwrap();
        let ins = analyze_fast(&[f], &ReviewConfig::default());
        let flag = ins[0]
            .flags
            .iter()
            .find(|fl| fl.kind == FlagKind::AssertWeakened)
            .expect("AssertWeakened flag");
        assert_eq!(
            flag.line,
            Some(real_idx),
            "expected line {real_idx}, got {:?}",
            flag
        );
    }

    #[test]
    fn hunk_flags_skips_lexing_context_lines() {
        let py = crate::packs::for_file("a.py", None);
        let f = file(
            "a.py",
            "a = 1\nb = 2\nc = 3\nd = 4\ne = 5\n",
            "a = 1\nb = 2\nc = 3\nd = 4\ne = 5\nx = 6\n",
        );
        let lexed = Lexed {
            pack: py,
            ..Lexed::default()
        };
        let tests = TestRegion::of(&f, py);
        let mut moved = HashMap::new();
        let mut out = Vec::new();
        assert_eq!(f.hunks.len(), 1);
        let ctx_count = f.hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == Kind::Ctx && l.is_code())
            .count();
        assert!(ctx_count >= 3, "expected context lines in hunk");
        hunk_flags(&f, 0, &f.hunks[0], &tests, &lexed, &mut moved, &mut out);
        assert_eq!(lexed.parts_calls.get(), 1);
    }
}
