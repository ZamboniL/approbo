// SPDX-License-Identifier: GPL-3.0-or-later
//! What a turn looked like from the agent's side, read from its Claude Code
//! transcript: what the user asked, the commands it ran and whether they passed,
//! and which sub-agents wrote which files. The review shows it so the reviewer
//! can judge whether to trust the diff, not just read it.

use crate::packs::Commands;
use crate::session::{self, repo_path};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

/// Who made an edit when it wasn't the main agent.
pub const MAIN: &str = "main agent";

/// What sort of check a shell command is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CmdKind {
    Test,
    Build,
    Lint,
    Other,
}

impl CmdKind {
    /// The kind as a word: `test`, `build`, ...
    pub fn label(self) -> &'static str {
        match self {
            CmdKind::Test => "test",
            CmdKind::Build => "build",
            CmdKind::Lint => "lint",
            CmdKind::Other => "command",
        }
    }
}

/// One shell command the agent ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cmd {
    pub command: String,
    pub kind: CmdKind,
    /// Exited successfully; `None` when no result was recorded (interrupted, or the
    /// turn's still going).
    pub ok: Option<bool>,
    /// The end of its output.
    pub output: String,
    /// Its place among the turn's tool calls, to compare with edits.
    pub seq: usize,
    /// The sub-agent that ran it, if not the main agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

impl Cmd {
    /// The command on one line, cut to `max` characters.
    pub fn short(&self, max: usize) -> String {
        let one = self
            .command
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if one.chars().count() > max {
            one.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
        } else {
            one
        }
    }
}

/// Whether the agent checked its own work, judged from the commands it ran.
#[derive(Clone, Debug, PartialEq)]
pub enum Verify {
    /// It edited files and ran no test, build or lint at all.
    Nothing,
    /// The last check of the strongest kind it ran failed.
    Failing(Cmd),
    /// The last check passed, but files were edited after it.
    Stale(Cmd),
    /// The last check passed after the last edit. `tests` is false when it was only
    /// a build or a lint.
    Passed { cmd: Cmd, tests: bool },
    /// No edits this turn: nothing to verify.
    NoEdits,
}

impl Verify {
    /// One line for a status pill.
    pub fn short(&self) -> String {
        match self {
            Verify::Nothing => "no tests or builds run".into(),
            Verify::Failing(c) => format!("{} failing", c.kind.label()),
            Verify::Stale(c) => format!("edited after last {}", c.kind.label()),
            Verify::Passed { cmd, tests: true } => format!("{} passed", cmd.kind.label()),
            Verify::Passed { cmd, .. } => format!("{} passed, no tests run", cmd.kind.label()),
            Verify::NoEdits => "no edits".into(),
        }
    }

    /// A sentence explaining it.
    pub fn long(&self) -> String {
        match self {
            Verify::Nothing => "The agent edited files but never ran a test, build or lint \
                                this turn."
                .into(),
            Verify::Failing(c) => {
                format!(
                    "The last {} it ran failed: `{}`",
                    c.kind.label(),
                    c.short(80)
                )
            }
            Verify::Stale(c) => format!(
                "Files were edited after the last passing {}: `{}`. What you're reviewing \
                 hasn't been checked.",
                c.kind.label(),
                c.short(80)
            ),
            Verify::Passed { cmd, tests: true } => {
                format!("Tests passed after the last edit: `{}`", cmd.short(80))
            }
            Verify::Passed { cmd, .. } => format!(
                "A {} passed after the last edit (`{}`), but no tests were run.",
                cmd.kind.label(),
                cmd.short(80)
            ),
            Verify::NoEdits => "No files were edited through the agent's tools.".into(),
        }
    }
}

/// One file edit the agent made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    /// Its place among the turn's tool calls, to compare with commands.
    pub seq: usize,
    /// The file, relative to the repository; `None` when it's outside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The sub-agent that made it, if not the main agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// What the turn's transcript says.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnInfo {
    /// What the user asked for, in full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Shell commands, in order.
    #[serde(default)]
    pub commands: Vec<Cmd>,
    /// Each file edit, in order.
    #[serde(default)]
    pub edits: Vec<Edit>,
    /// Repo-relative path -> who edited it (sub-agent descriptions, or [`MAIN`]).
    #[serde(default)]
    pub authors: BTreeMap<String, BTreeSet<String>>,
    /// The sub-agents started this turn, by description.
    #[serde(default)]
    pub subagents: Vec<String>,
}

impl TurnInfo {
    /// How well the checks the agent ran back up its edits this turn.
    pub fn verify(&self) -> Verify {
        if self.edits.is_empty() {
            return Verify::NoEdits;
        }
        let ran = |k: CmdKind| self.commands.iter().any(|c| c.kind == k && c.ok.is_some());
        let kind = [CmdKind::Test, CmdKind::Build, CmdKind::Lint]
            .into_iter()
            .find(|&k| ran(k));
        let Some(kind) = kind else {
            return Verify::Nothing;
        };
        // The one that ran last, wherever it's listed: a sub-agent's checks are
        // numbered by when they ran, between the main agent's.
        let last = self
            .commands
            .iter()
            .filter(|c| c.kind == kind && c.ok.is_some())
            .max_by_key(|c| c.seq)
            .cloned()
            .expect("found above");
        if last.ok == Some(false) {
            return Verify::Failing(last);
        }
        // A later Build or Lint check that still failed (without a subsequent
        // pass of that kind) overrides an earlier passing Test/Build.
        if let Some(later_fail) = [CmdKind::Build, CmdKind::Lint]
            .into_iter()
            .filter_map(|k| {
                self.commands
                    .iter()
                    .filter(|c| c.kind == k && c.ok.is_some())
                    .max_by_key(|c| c.seq)
            })
            .filter(|c| c.seq > last.seq && c.ok == Some(false))
            .max_by_key(|c| c.seq)
            .cloned()
        {
            return Verify::Failing(later_fail);
        }
        let last_edit = self.edits.iter().map(|e| e.seq).max().unwrap_or(0);
        if last_edit > last.seq {
            return Verify::Stale(last);
        }
        Verify::Passed {
            tests: kind == CmdKind::Test,
            cmd: last,
        }
    }

    /// The place of the last passing test, build or lint, which covers every edit
    /// made before it. `None` when none passed.
    pub fn checked_through(&self) -> Option<usize> {
        self.commands
            .iter()
            .filter(|c| c.kind != CmdKind::Other && c.ok == Some(true))
            .map(|c| c.seq)
            .max()
    }

    /// The repository files edited after the last passing check (all of them when
    /// none passed), in the order first edited.
    pub fn unchecked(&self) -> Vec<&str> {
        let through = self.checked_through().unwrap_or(0);
        let mut out: Vec<&str> = Vec::new();
        for e in self.edits.iter().filter(|e| e.seq > through) {
            if let Some(p) = e.path.as_deref()
                && !out.contains(&p)
            {
                out.push(p);
            }
        }
        out
    }

    /// Who edited `path`, when a sub-agent had a hand in it.
    pub fn subagent_authors(&self, path: &str) -> Option<String> {
        let a = self.authors.get(path)?;
        if a.iter().all(|x| x == MAIN) {
            return None;
        }
        Some(a.iter().cloned().collect::<Vec<_>>().join(", "))
    }
}

/// What a shell command checks, from what it runs.
///
/// Each command of the line (split at `&&`, `||`, `;`, `|` and `&`) is matched
/// by whole words, so `jest` isn't found in `majesty` nor `tox` in `detox`.
/// Commands that only print or search text (`grep "cargo test" README.md`,
/// `git commit -m "make it pass"`) don't count, whatever they mention. Which
/// commands test, lint, build or install comes from the language packs.
pub fn classify(command: &str) -> CmdKind {
    const TEXT: &[&str] = &[
        "grep", "rg", "ag", "ack", "echo", "printf", "cat", "less", "more", "head", "tail", "sed",
        "awk", "git", "gh", "jj", "find", "ls", "man", "which", "type", "command", "wc", "sort",
        "diff", "touch", "rm", "mv", "cp", "mkdir",
    ];
    let text = command.to_ascii_lowercase();
    let mut raw_segments = Vec::new();
    split_shell_segments(&text, 0, &mut raw_segments);
    let commands: Vec<Vec<String>> = raw_segments
        .into_iter()
        .map(|words| {
            // Leading `VAR=value` settings aren't the program.
            let start = words
                .iter()
                .position(|w| !(w.contains('=') && !w.starts_with('-')))
                .unwrap_or(words.len());
            words[start..].to_vec()
        })
        .filter(|w| w.first().is_some_and(|p| !TEXT.contains(&p.as_str())))
        .collect();
    let packs = crate::packs::all();
    let contains = |w: &[String], p: &[String]| w.windows(p.len()).any(|win| win == p);
    // Installing a test tool (`pip install pytest`) runs nothing.
    let commands: Vec<&Vec<String>> = commands
        .iter()
        .filter(|w| {
            let head = &w[..w.len().min(5)];
            !packs
                .iter()
                .flat_map(|p| &p.commands.install)
                .any(|p| contains(head, p))
        })
        .collect();
    // Each pack lists its tools' commands.
    let has = |pick: fn(&Commands) -> &Vec<Vec<String>>| {
        packs
            .iter()
            .flat_map(|p| pick(&p.commands))
            .any(|p| commands.iter().any(|w| contains(w, p)))
    };
    if has(|c| &c.test) {
        CmdKind::Test
    } else if has(|c| &c.lint) {
        CmdKind::Lint
    } else if has(|c| &c.build) {
        CmdKind::Build
    } else {
        CmdKind::Other
    }
}

fn normalize_shell_word(w: &str) -> String {
    let w = w.trim_matches(|c| matches!(c, '(' | ')'));
    // `./gradlew`, `.\gradlew`, `node_modules\.bin\jest`: the program's name.
    let base = match w.rsplit_once(['/', '\\']) {
        Some((_, name)) if !w.starts_with('-') && !name.is_empty() => name,
        _ => w,
    };
    let base = if !w.starts_with('-') {
        base.strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".cmd"))
            .or_else(|| base.strip_suffix(".bat"))
            .filter(|s| !s.is_empty())
            .unwrap_or(base)
    } else {
        base
    };
    base.to_owned()
}

fn is_shell_meta(c: char) -> bool {
    matches!(
        c,
        '\'' | '"'
            | '\\'
            | ' '
            | '\t'
            | '\r'
            | '\n'
            | '&'
            | '|'
            | ';'
            | '$'
            | '`'
            | '('
            | ')'
            | '<'
            | '>'
    )
}

fn find_subshell_end(s: &str) -> Option<usize> {
    let mut i = 0;
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    while i < s.len() {
        let ch = s[i..].chars().next()?;
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                }
                i += ch.len_utf8();
            }
            Some('"') => {
                if ch == '\\' {
                    i += 1;
                    if let Some(next) = s[i..].chars().next()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        i += next.len_utf8();
                    }
                } else if ch == '"' {
                    quote = None;
                    i += 1;
                } else {
                    i += ch.len_utf8();
                }
            }
            Some(_) => unreachable!(),
            None => match ch {
                '\\' => {
                    i += 1;
                    if let Some(next) = s[i..].chars().next()
                        && is_shell_meta(next)
                    {
                        i += next.len_utf8();
                    }
                }
                '\'' | '"' => {
                    quote = Some(ch);
                    i += 1;
                }
                '(' => {
                    depth += 1;
                    i += 1;
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                    i += 1;
                }
                _ => i += ch.len_utf8(),
            },
        }
    }
    None
}

fn find_backtick_end(s: &str) -> Option<usize> {
    let mut i = 0;
    while i < s.len() {
        let ch = s[i..].chars().next()?;
        if ch == '\\' {
            i += 1;
            if let Some(next) = s[i..].chars().next() {
                i += next.len_utf8();
            }
        } else if ch == '`' {
            return Some(i);
        } else {
            i += ch.len_utf8();
        }
    }
    None
}

/// If `words` runs a sub-shell with `-c` (e.g. `bash -c "cargo test"`), return
/// the inline script argument so it can be split and classified recursively.
fn shell_inline_script(words: &[String]) -> Option<&str> {
    let start = words
        .iter()
        .position(|w| !(w.contains('=') && !w.starts_with('-')))?;
    let cmd = &words[start..];
    for (idx, w) in cmd.iter().enumerate() {
        let is_posix_shell = matches!(
            w.as_str(),
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "ash"
        );
        let is_cmd = w == "cmd";
        if !is_posix_shell && !is_cmd {
            continue;
        }
        let mut j = idx + 1;
        while j < cmd.len() {
            let flag = &cmd[j];
            if flag == "--" {
                break;
            }
            if is_cmd && flag == "/c" {
                return cmd.get(j + 1).map(String::as_str);
            }
            if is_posix_shell
                && flag.starts_with('-')
                && !flag.starts_with("--")
                && flag[1..].contains('c')
            {
                return cmd.get(j + 1).map(String::as_str);
            }
            if !flag.starts_with('-') && !(is_cmd && flag.starts_with('/')) {
                break;
            }
            j += 1;
        }
    }
    None
}

fn split_shell_segments(s: &str, depth: u8, out: &mut Vec<Vec<String>>) {
    let mut cur_cmd: Vec<String> = Vec::new();
    let mut cur_word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;

    let flush_word = |cur_cmd: &mut Vec<String>, cur_word: &mut String, in_word: &mut bool| {
        if *in_word {
            let norm = normalize_shell_word(cur_word);
            if !norm.is_empty() {
                cur_cmd.push(norm);
            }
            cur_word.clear();
            *in_word = false;
        }
    };
    let push_cmd = |cur_cmd: &mut Vec<String>, out: &mut Vec<Vec<String>>| {
        if cur_cmd.is_empty() {
            return;
        }
        let cmd = std::mem::take(cur_cmd);
        let first = cmd
            .iter()
            .find(|w| !(w.contains('=') && !w.starts_with('-')))
            .map(String::as_str);
        // Never expand `-c` arguments for text commands (`echo`, `git`, `grep`, ...).
        let is_text = first.is_some_and(|p| {
            matches!(
                p,
                "grep"
                    | "rg"
                    | "ag"
                    | "ack"
                    | "echo"
                    | "printf"
                    | "cat"
                    | "less"
                    | "more"
                    | "head"
                    | "tail"
                    | "sed"
                    | "awk"
                    | "git"
                    | "gh"
                    | "jj"
                    | "find"
                    | "ls"
                    | "man"
                    | "which"
                    | "type"
                    | "command"
                    | "wc"
                    | "sort"
                    | "diff"
                    | "touch"
                    | "rm"
                    | "mv"
                    | "cp"
                    | "mkdir"
            )
        });
        if !is_text
            && depth < 4
            && let Some(script) = shell_inline_script(&cmd)
        {
            split_shell_segments(script, depth + 1, out);
        } else {
            out.push(cmd);
        }
    };

    let mut i = 0;
    while i < s.len() {
        let ch = match s[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    cur_word.push(ch);
                }
                i += ch.len_utf8();
            }
            Some('"') => {
                if ch == '\\' {
                    i += 1;
                    if let Some(next) = s[i..].chars().next()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        cur_word.push(next);
                        i += next.len_utf8();
                    } else {
                        cur_word.push('\\');
                    }
                } else if ch == '"' {
                    quote = None;
                    i += 1;
                } else if ch == '$'
                    && s[i + 1..].starts_with('(')
                    && depth < 4
                    && let Some(len) = find_subshell_end(&s[i + 2..])
                {
                    split_shell_segments(&s[i + 2..i + 2 + len], depth + 1, out);
                    i += 2 + len + 1;
                } else if ch == '`'
                    && depth < 4
                    && let Some(len) = find_backtick_end(&s[i + 1..])
                {
                    split_shell_segments(&s[i + 1..i + 1 + len], depth + 1, out);
                    i += 1 + len + 1;
                } else {
                    cur_word.push(ch);
                    i += ch.len_utf8();
                }
            }
            Some(_) => unreachable!(),
            None => {
                if ch == '\\' {
                    i += 1;
                    if let Some(next) = s[i..].chars().next()
                        && is_shell_meta(next)
                    {
                        cur_word.push(next);
                        in_word = true;
                        i += next.len_utf8();
                    } else {
                        // Preserve Windows path separators (`.\gradlew`, `C:\tools\cargo.exe`).
                        cur_word.push('\\');
                        in_word = true;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    in_word = true;
                    i += 1;
                } else if ch == '$'
                    && s[i + 1..].starts_with('(')
                    && depth < 4
                    && let Some(len) = find_subshell_end(&s[i + 2..])
                {
                    split_shell_segments(&s[i + 2..i + 2 + len], depth + 1, out);
                    i += 2 + len + 1;
                } else if ch == '`'
                    && depth < 4
                    && let Some(len) = find_backtick_end(&s[i + 1..])
                {
                    split_shell_segments(&s[i + 1..i + 1 + len], depth + 1, out);
                    i += 1 + len + 1;
                } else if s[i..].starts_with("&&") || s[i..].starts_with("||") {
                    flush_word(&mut cur_cmd, &mut cur_word, &mut in_word);
                    push_cmd(&mut cur_cmd, out);
                    i += 2;
                } else if ch == '&' {
                    let prev_redir = i > 0 && matches!(s.as_bytes()[i - 1], b'>' | b'<');
                    let next_redir = s[i + 1..].starts_with('>');
                    if prev_redir || next_redir {
                        cur_word.push(ch);
                        in_word = true;
                    } else {
                        flush_word(&mut cur_cmd, &mut cur_word, &mut in_word);
                        push_cmd(&mut cur_cmd, out);
                    }
                    i += 1;
                } else if matches!(ch, ';' | '|' | '\n' | '(' | ')') {
                    flush_word(&mut cur_cmd, &mut cur_word, &mut in_word);
                    push_cmd(&mut cur_cmd, out);
                    i += 1;
                } else if ch.is_whitespace() {
                    flush_word(&mut cur_cmd, &mut cur_word, &mut in_word);
                    i += ch.len_utf8();
                } else {
                    cur_word.push(ch);
                    in_word = true;
                    i += ch.len_utf8();
                }
            }
        }
    }
    flush_word(&mut cur_cmd, &mut cur_word, &mut in_word);
    push_cmd(&mut cur_cmd, out);
}

/// Text verdict itself sent the agent, which isn't what the user asked for.
pub fn is_review_text(s: &str) -> bool {
    let s = s.trim_start();
    s.starts_with("# Code review of")
        || s.starts_with("The code review of your changes")
        || s.starts_with("Stop hook feedback")
        || s.starts_with("verdict:")
}

fn prompt_text(v: &serde_json::Value) -> String {
    let content = &v["message"]["content"];
    match content.as_str() {
        Some(s) => s.to_owned(),
        None => content
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn result_text(b: &serde_json::Value) -> String {
    let c = &b["content"];
    match c.as_str() {
        Some(s) => s.to_owned(),
        None => c
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The last `lines` lines of `s`, at most `max` bytes.
fn tail(s: &str, lines: usize, max: usize) -> String {
    let all: Vec<&str> = s.trim_end().lines().collect();
    let mut t = all[all.len().saturating_sub(lines)..].join("\n");
    if t.len() > max {
        let mut cut = t.len() - max;
        while !t.is_char_boundary(cut) {
            cut += 1;
        }
        t = format!("…{}", &t[cut..]);
    }
    t
}

/// A check's output says it failed, whatever its exit code (a pipe into `tail`
/// or `grep` hides it). Each pack lists what its tools print when they fail.
fn shows_failure(output: &str) -> bool {
    crate::packs::shows_failure(output)
}

const EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];
const AGENT_TOOLS: &[&str] = &["Agent", "Task"];

/// How far apart the main agent's tool calls are numbered, leaving room for a
/// sub-agent's calls right after the call that started it.
const STEP: usize = 10_000;

/// Collects one transcript's tool calls.
struct Reader<'a> {
    repo: &'a Path,
    info: TurnInfo,
    /// The main agent's last tool call.
    seq: usize,
    /// While reading a sub-agent's transcript: the call that started it, and the
    /// sub-agent's last call, numbered on from there (and before the main agent's
    /// next one).
    sub: Option<(usize, usize)>,
    /// tool_use id -> index into `info.commands`.
    pending: HashMap<String, usize>,
    /// Agent tool_use id -> the sub-agent's description and the number of the
    /// call that started it, for the agents started this turn.
    agents: HashMap<String, (String, usize)>,
}

impl Reader<'_> {
    fn entry(&mut self, v: &serde_json::Value, by: Option<&str>) {
        let content = &v["message"]["content"];
        let sidechain = v["isSidechain"].as_bool() == Some(true);
        let by = by.or(sidechain.then_some("sub-agent"));
        match v["type"].as_str() {
            Some("assistant") => {
                for b in content.as_array().into_iter().flatten() {
                    if b["type"].as_str() == Some("tool_use") {
                        self.tool_use(b, by);
                    }
                }
            }
            Some("user") => {
                for b in content.as_array().into_iter().flatten() {
                    if b["type"].as_str() != Some("tool_result") {
                        continue;
                    }
                    let Some(&i) = b["tool_use_id"]
                        .as_str()
                        .and_then(|id| self.pending.get(id))
                    else {
                        continue;
                    };
                    let c = &mut self.info.commands[i];
                    let err = b["is_error"].as_bool() == Some(true);
                    let text = result_text(b);
                    // `cargo test | tail` exits 0 when the tests fail: for a check,
                    // its output has the last word.
                    let hidden = c.kind != CmdKind::Other && shows_failure(&text);
                    c.ok = Some(!err && !hidden);
                    c.output = tail(&text, 20, 2000);
                }
            }
            _ => {}
        }
    }

    fn tool_use(&mut self, b: &serde_json::Value, by: Option<&str>) {
        let seq = match self.sub {
            Some((started, last)) => {
                let next = (last + 1).min(started + STEP - 1);
                self.sub = Some((started, next));
                next
            }
            None => {
                self.seq += STEP;
                self.seq
            }
        };
        let name = b["name"].as_str().unwrap_or("");
        let input = &b["input"];
        if name == "Bash" {
            let command = input["command"].as_str().unwrap_or("").to_owned();
            if command.trim().is_empty() {
                return;
            }
            if let Some(id) = b["id"].as_str() {
                self.pending.insert(id.to_owned(), self.info.commands.len());
            }
            self.info.commands.push(Cmd {
                kind: classify(&command),
                command,
                ok: None,
                output: String::new(),
                seq,
                by: by.map(String::from),
            });
        } else if EDIT_TOOLS.contains(&name) {
            let p = input["file_path"]
                .as_str()
                .or(input["notebook_path"].as_str());
            let path = p.and_then(|p| repo_path(self.repo, Path::new(p)));
            if let Some(rel) = &path {
                self.info
                    .authors
                    .entry(rel.clone())
                    .or_default()
                    .insert(by.unwrap_or(MAIN).to_owned());
            }
            self.info.edits.push(Edit {
                seq,
                path,
                by: by.map(String::from),
            });
        } else if AGENT_TOOLS.contains(&name) && by.is_none() {
            let desc = input["description"]
                .as_str()
                .or(input["subagent_type"].as_str())
                .unwrap_or("sub-agent")
                .to_owned();
            if let Some(id) = b["id"].as_str() {
                self.agents.insert(id.to_owned(), (desc.clone(), seq));
            }
            self.info.subagents.push(desc);
        }
    }
}

/// Where Claude Code keeps a session's sub-agent transcripts.
fn subagent_files(transcript: &Path) -> Vec<PathBuf> {
    let dir = transcript.with_extension("").join("subagents");
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    v.sort();
    v
}

/// One sub-agent the main agent started, anywhere in the session.
struct AgentCall {
    /// The Agent call's tool_use id.
    id: String,
    prompt: String,
    /// When the main agent started it, if recorded in the transcript.
    ts: Option<String>,
    /// The sub-agent's id, from the call's result: its transcript is
    /// `agent-<id>.jsonl`.
    agent: Option<String>,
}

fn collect_agent_calls_entry(
    v: &serde_json::Value,
    calls: &mut Vec<AgentCall>,
    by_id: &mut HashMap<String, usize>,
) {
    if v["isSidechain"].as_bool() == Some(true) {
        return;
    }
    let entry_ts = v["timestamp"].as_str();
    for b in v["message"]["content"].as_array().into_iter().flatten() {
        match b["type"].as_str() {
            Some("tool_use") if AGENT_TOOLS.contains(&b["name"].as_str().unwrap_or("")) => {
                let Some(id) = b["id"].as_str() else {
                    continue;
                };
                by_id.insert(id.to_owned(), calls.len());
                calls.push(AgentCall {
                    id: id.to_owned(),
                    prompt: b["input"]["prompt"]
                        .as_str()
                        .unwrap_or("")
                        .trim()
                        .to_owned(),
                    ts: entry_ts.map(str::to_owned),
                    agent: None,
                });
            }
            Some("tool_result") => {
                let call = b["tool_use_id"].as_str().and_then(|id| by_id.get(id));
                if let (Some(&i), Some(agent)) = (call, v["toolUseResult"]["agentId"].as_str()) {
                    calls[i].agent = Some(agent.to_owned());
                }
            }
            _ => {}
        }
    }
}

/// Every sub-agent the main agent started in the transcript, in order, streamed
/// without buffering all entries in memory.
fn agent_calls_in_file(transcript: &Path) -> Vec<AgentCall> {
    use std::io::{BufRead, BufReader};
    let Ok(file) = std::fs::File::open(transcript) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut calls: Vec<AgentCall> = Vec::new();
    let mut by_id = HashMap::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if (line.contains("tool_use") || line.contains("tool_result"))
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim())
        {
            collect_agent_calls_entry(&v, &mut calls, &mut by_id);
        }
        line.clear();
    }
    calls
}

/// The current turn's sub-agent transcripts, each with the id of the Agent call
/// that started it. A file is named after the sub-agent's id, which the call's
/// result gives; historical named files whose call id isn't in `wanted` are
/// skipped before reading or parsing. A file no result names (an older Claude
/// Code, a call with no result yet) is only read when at least one wanted call
/// lacks a named transcript, and goes to a call with the same prompt that has no
/// named file (last-to-last, so an earlier turn's sub-agent stays with its own
/// call).
fn subagents(
    transcript: &Path,
    calls: &[AgentCall],
    wanted: &HashMap<String, (String, usize)>,
) -> Vec<(String, Vec<serde_json::Value>)> {
    let named: HashMap<&str, &str> = calls
        .iter()
        .filter_map(|c| Some((c.agent.as_deref()?, c.id.as_str())))
        .collect();
    let wanted_unnamed_prompts: std::collections::HashSet<&str> = calls
        .iter()
        .filter(|c| c.agent.is_none() && wanted.contains_key(&c.id))
        .map(|c| c.prompt.as_str())
        .collect();
    let need_unnamed = !wanted_unnamed_prompts.is_empty();
    let mut out = Vec::new();
    // Prompt -> (first timestamp, file, entries) of the files no result names.
    type Unnamed = Vec<(String, PathBuf, Vec<serde_json::Value>)>;
    let mut unnamed: BTreeMap<String, Unnamed> = BTreeMap::new();
    for f in subagent_files(transcript) {
        let agent = f
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("agent-"));
        if let Some(&id) = agent.and_then(|a| named.get(a)) {
            if !wanted.contains_key(id) {
                continue;
            }
            let Ok(t) = std::fs::read_to_string(&f) else {
                continue;
            };
            let entries: Vec<serde_json::Value> = t
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            out.push((id.to_owned(), entries));
            continue;
        }
        if !need_unnamed {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(&f) else {
            continue;
        };
        let entries: Vec<serde_json::Value> = t
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let Some(task) = entries
            .iter()
            .find(|v| v["type"].as_str() == Some("user"))
            .map(|v| prompt_text(v).trim().to_owned())
        else {
            continue;
        };
        if !wanted_unnamed_prompts.contains(task.as_str()) {
            continue;
        }
        let first = entries
            .iter()
            .find_map(|v| v["timestamp"].as_str())
            .unwrap_or("")
            .to_owned();
        unnamed.entry(task).or_default().push((first, f, entries));
    }
    for (prompt, mut files) in unnamed {
        files.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        let free: Vec<&AgentCall> = calls
            .iter()
            .filter(|c| c.agent.is_none() && c.prompt == prompt)
            .collect();
        if free.is_empty() {
            continue;
        }
        // Drop any unnamed file whose timestamp predates the earliest free call.
        if let Some(earliest_call_ts) = free[0].ts.as_deref() {
            files.retain(|(first_ts, _, _)| {
                first_ts.is_empty() || first_ts.as_str() >= earliest_call_ts
            });
        }
        // Pair oldest-to-oldest when `files.len() <= free.len()` so an older
        // turn's file is never attributed to a newer call that has no file yet.
        // Excess leading files (orphans) are skipped from the front.
        let skip = files.len().saturating_sub(free.len());
        for ((first_ts, _, entries), c) in files.into_iter().skip(skip).zip(free) {
            if !first_ts.is_empty() && c.ts.as_deref().is_some_and(|ct| first_ts.as_str() < ct) {
                continue;
            }
            if wanted.contains_key(&c.id) {
                out.push((c.id.clone(), entries));
            }
        }
    }
    out
}

fn resolve_end(file: &mut std::fs::File, to: Option<u64>) -> Option<(u64, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let len = file.metadata().ok()?.len();
    let Some(n) = to else {
        return Some((len, len));
    };
    if n >= len {
        return Some((len, len));
    }
    file.seek(SeekFrom::Start(n)).ok()?;
    let mut b = [0u8; 1];
    file.read_exact(&mut b).ok()?;
    if (b[0] & 0xC0) == 0x80 {
        Some((len, len))
    } else {
        Some((n, len))
    }
}

/// Whether `limit` splits a line whose non-whitespace content continues past `limit`.
fn line_crosses_limit(file: &mut std::fs::File, limit: u64, file_len: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    if limit == 0 || limit >= file_len || file.seek(SeekFrom::Start(limit - 1)).is_err() {
        return false;
    }
    let mut prev = [0u8; 1];
    if file.read_exact(&mut prev).is_err() || prev[0] == b'\n' {
        return false;
    }
    let mut buf = [0u8; 256];
    loop {
        let Ok(n) = file.read(&mut buf) else {
            return false;
        };
        if n == 0 {
            return false;
        }
        for &b in &buf[..n] {
            if b == b'\n' {
                return false;
            }
            if !b.is_ascii_whitespace() {
                return true;
            }
        }
    }
}

/// Scan backwards in chunks from `limit` to find the last JSONL entry matching `pred`
/// whose trimmed content ends at or before `limit`.
fn find_last_matching_before<F>(
    file: &mut std::fs::File,
    limit: u64,
    file_len: u64,
    mut pred: F,
) -> Option<(u64, serde_json::Value)>
where
    F: FnMut(&serde_json::Value) -> bool,
{
    use std::io::{Read, Seek, SeekFrom};
    if limit == 0 {
        return None;
    }
    let skip_crossing_tail = line_crosses_limit(file, limit, file_len);
    const CHUNK: u64 = 64 * 1024;
    let mut pos = limit;
    let mut tail: Vec<u8> = Vec::new();
    let mut first_chunk = true;

    while pos > 0 {
        let chunk_start = pos.saturating_sub(CHUNK);
        let to_read = (pos - chunk_start) as usize;
        let mut buf = vec![0u8; to_read];
        file.seek(SeekFrom::Start(chunk_start)).ok()?;
        file.read_exact(&mut buf).ok()?;
        if !tail.is_empty() {
            buf.extend_from_slice(&tail);
            tail.clear();
        }
        let body_start = if chunk_start > 0 {
            match buf.iter().position(|&b| b == b'\n') {
                Some(nl) => {
                    tail = buf[..=nl].to_vec();
                    nl + 1
                }
                None => {
                    tail = buf;
                    pos = chunk_start;
                    continue;
                }
            }
        } else {
            0
        };

        let slice = &buf[body_start..];
        let base = chunk_start + body_start as u64;
        // Collect (line_start_offset, line_bytes) within `slice`, then scan in reverse.
        let mut spans: Vec<(u64, &[u8])> = Vec::new();
        let mut rel = 0usize;
        for part in slice.split_inclusive(|&b| b == b'\n') {
            let line = part.strip_suffix(b"\n").unwrap_or(part);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            spans.push((base + rel as u64, line));
            rel += part.len();
        }

        let skip_last = first_chunk && skip_crossing_tail;
        first_chunk = false;
        let end_idx = if skip_last && !spans.is_empty() {
            spans.len() - 1
        } else {
            spans.len()
        };
        for &(at, raw) in spans[..end_idx].iter().rev() {
            let trimmed_len = raw
                .iter()
                .rposition(|b| !b.is_ascii_whitespace())
                .map_or(0, |i| i + 1);
            if at + trimmed_len as u64 > limit {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(raw)
                && let Ok(j) = serde_json::from_str::<serde_json::Value>(s.trim())
                && pred(&j)
            {
                return Some((at, j));
            }
        }
        pos = chunk_start;
    }
    None
}

/// Read and parse only the JSONL entries in `[start, end]`, without reading bytes
/// before `start` or after the line containing `end`.
fn read_window_lines(
    file: &mut std::fs::File,
    start: u64,
    end: u64,
) -> Option<Vec<(u64, serde_json::Value)>> {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
    if start >= end {
        return Some(Vec::new());
    }
    let mut skip_first_partial = false;
    if start > 0 {
        file.seek(SeekFrom::Start(start - 1)).ok()?;
        let mut prev = [0u8; 1];
        file.read_exact(&mut prev).ok()?;
        skip_first_partial = prev[0] != b'\n';
    } else {
        file.seek(SeekFrom::Start(0)).ok()?;
    }
    let mut reader = BufReader::new(file);
    let mut at = start;
    let mut buf = Vec::new();
    let mut out = Vec::new();
    if skip_first_partial {
        let n = reader.read_until(b'\n', &mut buf).ok()?;
        at += n as u64;
        buf.clear();
    }
    while at < end {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            break;
        }
        let trimmed_len = buf
            .iter()
            .rposition(|b| !b.is_ascii_whitespace())
            .map_or(0, |i| i + 1) as u64;
        if at + trimmed_len > end {
            break;
        }
        let s = std::str::from_utf8(&buf).ok()?;
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(s.trim()) {
            out.push((at, j));
        }
        at += n as u64;
    }
    Some(out)
}

/// Read the turn that starts at byte `from` of `transcript` (or, without it, at the
/// last prompt) and ends at byte `to` (or the end). `None` when the transcript
/// can't be read.
pub fn read(
    transcript: &Path,
    repo: &Path,
    from: Option<u64>,
    to: Option<u64>,
) -> Option<TurnInfo> {
    let mut file = std::fs::File::open(transcript).ok()?;
    let (end, file_len) = resolve_end(&mut file, to)?;
    let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let typed = |v: &serde_json::Value| {
        v["type"].as_str() == Some("user")
            && v["isSidechain"].as_bool() != Some(true)
            && session::is_prompt(v)
            && !is_review_text(&prompt_text(v))
    };

    let (start, turn_lines, prior_prompt) = match from.filter(|&n| n <= end) {
        Some(n) => {
            let window = read_window_lines(&mut file, n, end)?;
            let in_turn = window
                .iter()
                .find(|(_, v)| typed(v))
                .map(|(_, v)| prompt_text(v).trim().to_owned());
            let prompt = match in_turn {
                Some(p) => Some(p),
                None => find_last_matching_before(&mut file, n, file_len, typed)
                    .map(|(_, v)| prompt_text(&v).trim().to_owned()),
            };
            (n, window, prompt)
        }
        None => {
            let found = find_last_matching_before(&mut file, end, file_len, typed);
            let (s, prompt) = match found {
                Some((at, v)) => (at, Some(prompt_text(&v).trim().to_owned())),
                None => (0, None),
            };
            let window = read_window_lines(&mut file, s, end)?;
            (s, window, prompt)
        }
    };
    let prompt = prior_prompt.filter(|p| !p.is_empty());
    let mut r = Reader {
        repo: &repo,
        info: TurnInfo {
            prompt,
            ..TurnInfo::default()
        },
        seq: 0,
        sub: None,
        pending: HashMap::new(),
        agents: HashMap::new(),
    };
    for (_, v) in turn_lines.iter().filter(|(at, _)| *at >= start) {
        r.entry(v, None);
    }
    // Sub-agents started this turn, from their own transcripts. Their tool calls
    // are placed right after the call that started them, in their own order.
    if !r.agents.is_empty() {
        let calls = agent_calls_in_file(transcript);
        for (id, entries) in subagents(transcript, &calls, &r.agents) {
            let Some((desc, started)) = r.agents.get(&id).cloned() else {
                continue;
            };
            r.sub = Some((started, started));
            for v in &entries {
                r.entry(v, Some(&desc));
            }
            r.sub = None;
        }
    }
    // In the order they ran, sub-agents' among the main agent's.
    r.info.commands.sort_by_key(|c| c.seq);
    r.info.edits.sort_by_key(|e| e.seq);
    Some(r.info)
}

// ---------------------------------------------------------------- declarative JSONL reader

/// Declarative description of a JSONL transcript format, from an agent pack's
/// `[transcript]` table.
#[derive(Debug)]
pub struct JsonlSpec {
    pub kind: Vec<String>,
    pub prompt_kind: Vec<String>,
    pub prompt: Vec<String>,
    pub prompt_tag: Option<String>,
    pub assistant_kind: Vec<String>,
    pub reply: Vec<String>,
    pub tool_calls: Vec<String>,
    pub tool_name: Vec<String>,
    pub tool_id: Vec<String>,
    pub tool_file: Vec<String>,
    pub tool_command: Vec<String>,
    pub subagent_tools: Vec<String>,
    pub subagent_name: Vec<String>,
    pub result_kind: Vec<String>,
    pub result_id: Vec<String>,
    pub result_output: Vec<String>,
    pub result_error: Vec<String>,
    pub result_exit_code: Option<regex::Regex>,
}

fn ptr_str<'a>(ptrs: &[String], v: &'a serde_json::Value) -> Option<&'a str> {
    ptrs.iter().find_map(|p| v.pointer(p)?.as_str())
}

fn ptr_text(ptrs: &[String], v: &serde_json::Value) -> Option<String> {
    for p in ptrs {
        let Some(val) = v.pointer(p) else {
            continue;
        };
        if let Some(s) = val.as_str() {
            return Some(s.to_owned());
        }
        if let Some(arr) = val.as_array() {
            let joined: Vec<&str> = arr.iter().filter_map(|b| b["text"].as_str()).collect();
            if !joined.is_empty() {
                return Some(joined.join("\n"));
            }
        }
    }
    None
}

fn ptr_bool(ptrs: &[String], v: &serde_json::Value) -> Option<bool> {
    ptrs.iter().find_map(|p| v.pointer(p)?.as_bool())
}

fn ptr_array<'a>(ptrs: &[String], v: &'a serde_json::Value) -> Option<&'a [serde_json::Value]> {
    ptrs.iter()
        .find_map(|p| v.pointer(p)?.as_array().map(Vec::as_slice))
}

fn extract_prompt(spec: &JsonlSpec, v: &serde_json::Value) -> Option<String> {
    let raw = ptr_text(&spec.prompt, v)?;
    let text = match spec.prompt_tag.as_deref() {
        Some(tag) => {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            if let Some((_, rest)) = raw.split_once(&open)
                && let Some((inner, _)) = rest.split_once(&close)
            {
                inner.trim().to_owned()
            } else {
                raw.trim().to_owned()
            }
        }
        None => raw.trim().to_owned(),
    };
    (!text.is_empty()).then_some(text)
}

fn kind_in(spec: &JsonlSpec, v: &serde_json::Value, kinds: &[String]) -> bool {
    ptr_str(&spec.kind, v).is_some_and(|k| kinds.iter().any(|want| want == k))
}

/// First user prompt in a JSONL transcript described by `spec`, truncated to one
/// 60-character line for session summaries.
pub fn first_prompt_jsonl(spec: &JsonlSpec, transcript: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(std::fs::File::open(transcript).ok()?);
    let mut line = String::new();
    while reader.read_line(&mut line).ok()? > 0 {
        let parsed = serde_json::from_str::<serde_json::Value>(&line);
        line.clear();
        let Ok(v) = parsed else {
            continue;
        };
        if !kind_in(spec, &v, &spec.prompt_kind) {
            continue;
        }
        let Some(p) = extract_prompt(spec, &v) else {
            continue;
        };
        if is_review_text(&p) {
            continue;
        }
        let one: String = p.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.is_empty() {
            continue;
        }
        return Some(if one.chars().count() > 60 {
            one.chars().take(59).collect::<String>() + "…"
        } else {
            one
        });
    }
    None
}

/// Last assistant reply in a JSONL transcript described by `spec`, up to byte
/// `to` (or the end). Only text after the last tool call counts.
pub fn last_reply_jsonl(spec: &JsonlSpec, transcript: &Path, to: Option<u64>) -> Option<String> {
    let text = std::fs::read_to_string(transcript).ok()?;
    let end = match to.and_then(|n| usize::try_from(n).ok()) {
        Some(n) if n <= text.len() && text.is_char_boundary(n) => n,
        _ => text.len(),
    };
    let mut reply: Vec<String> = Vec::new();
    for line in text[..end].lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if kind_in(spec, &v, &spec.prompt_kind) {
            reply.clear();
        } else if kind_in(spec, &v, &spec.assistant_kind) {
            let has_tools = ptr_array(&spec.tool_calls, &v).is_some_and(|a| !a.is_empty());
            if has_tools {
                reply.clear();
            } else if let Some(t) = ptr_text(&spec.reply, &v) {
                let t = t.trim();
                if !t.is_empty() {
                    reply.push(t.to_owned());
                }
            }
        }
    }
    (!reply.is_empty()).then(|| reply.join("\n\n"))
}

fn is_result(spec: &JsonlSpec, v: &serde_json::Value) -> bool {
    if !kind_in(spec, v, &spec.result_kind) {
        return false;
    }
    if !kind_in(spec, v, &spec.prompt_kind) {
        return true;
    }
    if !spec.result_id.is_empty() {
        return ptr_str(&spec.result_id, v).is_some();
    }
    extract_prompt(spec, v).is_none()
        && (ptr_text(&spec.result_output, v).is_some() || ptr_bool(&spec.result_error, v).is_some())
}

/// Read the turn from byte `from` (or the last user prompt) to byte `to` (or the
/// end) of a JSONL transcript described by `spec`.
pub fn read_jsonl(
    spec: &JsonlSpec,
    edit_tools: &[String],
    shell_tools: &[String],
    transcript: &Path,
    repo: &Path,
    from: Option<u64>,
    to: Option<u64>,
) -> Option<TurnInfo> {
    let mut file = std::fs::File::open(transcript).ok()?;
    let (end, file_len) = resolve_end(&mut file, to)?;
    let repo = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let typed = |v: &serde_json::Value| {
        !is_result(spec, v)
            && kind_in(spec, v, &spec.prompt_kind)
            && extract_prompt(spec, v).is_some_and(|p| !is_review_text(&p))
    };
    let (start, turn_lines, prompt) = match from.filter(|&n| n <= end) {
        Some(n) => {
            let window = read_window_lines(&mut file, n, end)?;
            let in_turn = window
                .iter()
                .find(|(_, v)| typed(v))
                .and_then(|(_, v)| extract_prompt(spec, v));
            let prompt = match in_turn {
                Some(p) => Some(p),
                None => find_last_matching_before(&mut file, n, file_len, typed)
                    .and_then(|(_, v)| extract_prompt(spec, &v)),
            };
            (n, window, prompt)
        }
        None => {
            let found = find_last_matching_before(&mut file, end, file_len, typed);
            let (s, prompt) = match found {
                Some((at, v)) => (at, extract_prompt(spec, &v)),
                None => (0, None),
            };
            let window = read_window_lines(&mut file, s, end)?;
            (s, window, prompt)
        }
    };

    let mut info = TurnInfo {
        prompt,
        ..TurnInfo::default()
    };
    let mut seq = 0usize;
    let use_fifo = spec.result_id.is_empty();
    let mut pending_by_id: HashMap<String, usize> = HashMap::new();
    let mut pending_fifo: VecDeque<Option<usize>> = VecDeque::new();

    for (_, v) in turn_lines.iter().filter(|(at, _)| *at >= start) {
        if is_result(spec, v) {
            let idx = if use_fifo {
                pending_fifo.pop_front().flatten()
            } else {
                ptr_str(&spec.result_id, v).and_then(|id| pending_by_id.get(id).copied())
            };
            let Some(i) = idx else {
                continue;
            };
            let c = &mut info.commands[i];
            let text = ptr_text(&spec.result_output, v).unwrap_or_default();
            let base_ok = if let Some(err) = ptr_bool(&spec.result_error, v) {
                Some(!err)
            } else if let Some(re) = &spec.result_exit_code {
                re.captures(&text)
                    .and_then(|cap| cap.get(1)?.as_str().parse::<i32>().ok())
                    .map(|code| code == 0)
            } else {
                Some(true)
            };
            let hidden = c.kind != CmdKind::Other && shows_failure(&text);
            c.ok = if hidden { Some(false) } else { base_ok };
            c.output = tail(&text, 20, 2000);
        } else if kind_in(spec, v, &spec.prompt_kind) {
            if use_fifo {
                pending_fifo.clear();
            }
        } else if kind_in(spec, v, &spec.assistant_kind) {
            let calls = ptr_array(&spec.tool_calls, v).unwrap_or(&[]);
            for call in calls {
                seq += STEP;
                let name = ptr_str(&spec.tool_name, call).unwrap_or("");
                if shell_tools.iter().any(|s| s == name) {
                    let command = ptr_str(&spec.tool_command, call).unwrap_or("").to_owned();
                    if command.trim().is_empty() {
                        if use_fifo {
                            pending_fifo.push_back(None);
                        }
                        continue;
                    }
                    let idx = info.commands.len();
                    if !use_fifo && let Some(id) = ptr_str(&spec.tool_id, call) {
                        pending_by_id.insert(id.to_owned(), idx);
                    }
                    if use_fifo {
                        pending_fifo.push_back(Some(idx));
                    }
                    info.commands.push(Cmd {
                        kind: classify(&command),
                        command,
                        ok: None,
                        output: String::new(),
                        seq,
                        by: None,
                    });
                } else if edit_tools.iter().any(|e| e == name) {
                    let path =
                        ptr_str(&spec.tool_file, call).and_then(|p| repo_path(&repo, Path::new(p)));
                    if let Some(rel) = &path {
                        info.authors
                            .entry(rel.clone())
                            .or_default()
                            .insert(MAIN.to_owned());
                    }
                    info.edits.push(Edit {
                        seq,
                        path,
                        by: None,
                    });
                    if use_fifo {
                        pending_fifo.push_back(None);
                    }
                } else if spec.subagent_tools.iter().any(|s| s == name) {
                    let desc = ptr_str(&spec.subagent_name, call)
                        .unwrap_or("sub-agent")
                        .to_owned();
                    info.subagents.push(desc);
                    if use_fifo {
                        pending_fifo.push_back(None);
                    }
                } else if use_fifo {
                    pending_fifo.push_back(None);
                }
            }
        }
    }

    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;

    fn user(c: &str) -> String {
        format!(r#"{{"type":"user","message":{{"content":{c}}}}}"#)
    }

    fn tool(id: &str, name: &str, input: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"{name}","input":{input}}}]}}}}"#
        )
    }

    fn result(id: &str, err: bool, out: &str) -> String {
        format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","is_error":{err},"content":"{out}"}}]}}}}"#
        )
    }

    #[test]
    fn piped_failures_still_fail() {
        assert!(shows_failure(
            "running 3 tests\ntest result: FAILED. 2 passed; 1 failed"
        ));
        assert!(shows_failure("error[E0308]: mismatched types"));
        assert!(shows_failure("Tests:       1 failed, 4 passed, 5 total"));
        assert!(shows_failure("===== 2 failed, 10 passed in 0.3s ====="));
        assert!(!shows_failure("test result: ok. 3 passed; 0 failed"));
        assert!(!shows_failure("Finished dev profile, 0 errors"));
    }

    /// A passing run whose test names mention errors still passed.
    #[test]
    fn passing_run_naming_errors_in_a_test_title_passes() {
        let out = "PASS src/form.test.js\n  \u{2713} returns 2 errors for an empty form (3 ms)\n\nTests:       2 passed, 2 total";
        assert!(!shows_failure(out));
    }

    #[test]
    fn classifies_commands() {
        assert_eq!(classify("cargo test --all"), CmdKind::Test);
        assert_eq!(classify("cd web && npm run test"), CmdKind::Test);
        assert_eq!(classify("cargo clippy -- -D warnings"), CmdKind::Lint);
        assert_eq!(classify("cargo install --path ."), CmdKind::Build);
        assert_eq!(classify("ls -la"), CmdKind::Other);
        // Whole words, the program's name, settings before it, any command of the line.
        assert_eq!(classify("./gradlew test"), CmdKind::Test);
        assert_eq!(
            classify("RUST_LOG=1 cargo test -q 2>&1 | tail"),
            CmdKind::Test
        );
        assert_eq!(classify("echo start && npx jest"), CmdKind::Test);
        assert_eq!(classify("bash -c \"cargo test\""), CmdKind::Test);
        assert_eq!(classify("cargo fmt -- --check"), CmdKind::Lint);
        // Words inside other words, and text that only mentions a check.
        assert_eq!(classify("python majesty.py"), CmdKind::Other);
        assert_eq!(classify("detox build"), CmdKind::Other);
        assert_eq!(
            classify("grep -rn \"cargo test\" README.md"),
            CmdKind::Other
        );
        assert_eq!(
            classify("git commit -m \"make tests pass\""),
            CmdKind::Other
        );
        assert_eq!(classify("cat Makefile"), CmdKind::Other);
    }

    #[test]
    fn classify_cases() {
        use CmdKind::*;
        let cases = [
            ("npx vitest run", Test),
            ("python -m pytest -x tests/", Test),
            ("uv run pytest", Test),
            ("go test ./...", Test),
            ("python3 -m unittest discover", Test),
            ("timeout 120 cargo test", Test),
            ("cd web; npm test", Test),
            ("cargo test 2>&1 | grep -E 'FAILED|panicked'", Test),
            ("cargo nextest run", Test),
            ("npx eslint src", Lint),
            ("ruff check .", Lint),
            ("npx tsc --noEmit", Build),
            ("make", Build),
            ("cargo build --release", Build),
            ("npm install", Other),
            ("cargo run -- --help", Other),
            // Installing a test or lint tool runs nothing.
            ("pip install pytest", Other),
            ("python -m pip install -U pytest", Other),
            ("npm i -D jest vitest", Other),
            ("brew install shellcheck", Other),
            ("composer require --dev phpunit/phpunit", Other),
            ("cargo install cargo-nextest", Build),
            ("go get ./...", Other),
            // Opening or writing a file named after a tool isn't running it.
            ("vim jest.config.js", Other),
            ("rm -rf .pytest_cache", Other),
        ];
        let misses: Vec<String> = cases
            .iter()
            .filter(|(c, want)| classify(c) != *want)
            .map(|(c, want)| format!("{c:?}: want {want:?}, got {:?}", classify(c)))
            .collect();
        assert!(misses.is_empty(), "\n{}", misses.join("\n"));
    }

    #[test]
    fn failure_output_cases() {
        let failing = [
            "FAILED tests/test_a.py::test_x - assert 1 == 2\n==== 1 failed, 3 passed in 0.2s ====",
            "FAIL src/a.test.ts\n  ● a › works",
            "--- FAIL: TestA (0.00s)\nFAIL\texample.com/a\t0.01s",
            "error: could not compile `verdict` (bin \"verdict\") due to 2 previous errors",
            "src/a.ts(3,1): error TS2304: Cannot find name 'x'.\nFound 2 errors.",
            " Test Files  1 failed | 2 passed (3)",
            "thread 'main' panicked at src/main.rs:3:5:",
            "npm ERR! Test failed.",
        ];
        let passing = [
            "test result: ok. 10 passed; 0 failed; 0 ignored",
            "==== 5 passed, 1 warning in 0.4s ====",
            "Tests:       5 passed, 5 total",
            "ok  \texample.com/a\t0.01s",
            "Found 0 errors. Watching for file changes.",
            "   Compiling error-chain v0.12.4\n    Finished dev profile",
            "test errors::reports_2_errors ... ok",
            "warning: `verdict` (bin \"verdict\") generated 3 warnings",
        ];
        let misses: Vec<String> = failing
            .iter()
            .filter(|o| !shows_failure(o))
            .map(|o| format!("should fail: {o:?}"))
            .chain(
                passing
                    .iter()
                    .filter(|o| shows_failure(o))
                    .map(|o| format!("should pass: {o:?}")),
            )
            .collect();
        assert!(misses.is_empty(), "\n{}", misses.join("\n"));
    }

    #[test]
    fn reads_prompt_commands_and_verification() {
        let dir = testutil::temp_dir("turn");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let a = repo
            .join("a.rs")
            .display()
            .to_string()
            .replace('\\', "\\\\");
        let f = repo.join("t.jsonl");
        let edit = |id: &str| tool(id, "Edit", &format!(r#"{{"file_path":"{a}"}}"#));
        let write = |lines: &[String]| std::fs::write(&f, lines.join("\n")).unwrap();

        // Edited, tested (pass), edited again: stale.
        write(&[
            user(r#""old prompt""#),
            user(r#""fix the limiter""#),
            edit("1"),
            tool("2", "Bash", r#"{"command":"cargo test"}"#),
            result("2", false, "test result: ok"),
            edit("3"),
        ]);
        let t = read(&f, &repo, None, None).unwrap();
        assert_eq!(t.prompt.as_deref(), Some("fix the limiter"));
        assert_eq!(t.commands.len(), 1);
        assert_eq!(t.commands[0].ok, Some(true));
        assert!(t.commands[0].output.contains("test result"));
        assert!(matches!(t.verify(), Verify::Stale(_)));
        assert_eq!(t.authors["a.rs"].iter().next().unwrap(), MAIN);

        // Test after the last edit passes; a failing one is caught.
        write(&[
            user(r#""go""#),
            edit("1"),
            tool("2", "Bash", r#"{"command":"cargo test"}"#),
            result("2", true, "1 failed"),
        ]);
        assert!(matches!(
            read(&f, &repo, None, None).unwrap().verify(),
            Verify::Failing(_)
        ));
        // `cargo test 2>&1 | tail` exits 0 when tests fail; the output tells.
        write(&[
            user(r#""go""#),
            edit("1"),
            tool("2", "Bash", r#"{"command":"cargo test 2>&1 | tail -5"}"#),
            result("2", false, "test result: FAILED. 1 passed; 1 failed"),
        ]);
        assert!(matches!(
            read(&f, &repo, None, None).unwrap().verify(),
            Verify::Failing(_)
        ));
        write(&[
            user(r#""go""#),
            edit("1"),
            tool("2", "Bash", r#"{"command":"cargo build"}"#),
            result("2", false, "ok"),
        ]);
        assert!(matches!(
            read(&f, &repo, None, None).unwrap().verify(),
            Verify::Passed { tests: false, .. }
        ));
        write(&[user(r#""go""#), edit("1")]);
        assert_eq!(
            read(&f, &repo, None, None).unwrap().verify(),
            Verify::Nothing
        );

        // A turn continued after verdict's feedback keeps the original prompt.
        let before = [user(r#""add retries""#), edit("1")];
        write(&before);
        let from = std::fs::metadata(&f).unwrap().len();
        let mut lines = before.to_vec();
        lines.push(user(r##""# Code review of your changes\n...""##));
        lines.push(edit("2"));
        write(&lines);
        let t = read(&f, &repo, Some(from), None).unwrap();
        assert_eq!(t.prompt.as_deref(), Some("add retries"));
        assert_eq!(t.edits.len(), 1);

        // Read later, by hand: the turn that made the changes, not the chat after.
        let to = std::fs::metadata(&f).unwrap().len();
        lines.push(user(r#""why is it like this?""#));
        write(&lines);
        let t = read(&f, &repo, Some(from), Some(to)).unwrap();
        assert_eq!(t.prompt.as_deref(), Some("add retries"));
        assert_eq!(t.edits.len(), 1);
        let last = read(&f, &repo, None, None).unwrap();
        assert_eq!(last.prompt.as_deref(), Some("why is it like this?"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attributes_files_to_subagents() {
        let dir = testutil::temp_dir("turn-sub");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let b = repo
            .join("b.rs")
            .display()
            .to_string()
            .replace('\\', "\\\\");
        let f = repo.join("s.jsonl");
        std::fs::write(
            &f,
            [
                user(r#""refactor""#),
                tool(
                    "1",
                    "Agent",
                    r#"{"description":"Port the parser","prompt":"port it"}"#,
                ),
                tool("2", "Bash", r#"{"command":"cargo test"}"#),
                result("2", false, "test result: ok. 3 passed"),
            ]
            .join("\n"),
        )
        .unwrap();
        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("agent-x.jsonl"),
            [
                user(r#""port it""#),
                tool("9", "Write", &format!(r#"{{"file_path":"{b}"}}"#)),
                tool("10", "Bash", r#"{"command":"cargo test"}"#),
            ]
            .join("\n"),
        )
        .unwrap();
        let t = read(&f, &repo, None, None).unwrap();
        // The sub-agent edited, then the main agent tested after it came back:
        // the edit comes before that test, so the test covers it.
        let main_test = t.commands.iter().find(|c| c.by.is_none()).unwrap();
        assert!(t.edits[0].seq < main_test.seq, "{t:?}");
        assert!(
            matches!(t.verify(), Verify::Passed { .. }),
            "{:?}",
            t.verify()
        );
        assert_eq!(t.subagents, ["Port the parser"]);
        assert_eq!(
            t.subagent_authors("b.rs").as_deref(),
            Some("Port the parser")
        );
        // Listed in the order they ran: the sub-agent's test before the main agent's.
        assert_eq!(t.commands[0].by.as_deref(), Some("Port the parser"));
        assert_eq!(t.commands[1].by, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The check that ran last decides, wherever its line sits in the list: a
    /// sub-agent's failing test is overtaken by the main agent's passing one.
    #[test]
    fn last_check_is_the_latest_run_not_the_last_listed() {
        let dir = testutil::temp_dir("turn-sub-order");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let a = repo
            .join("a.rs")
            .display()
            .to_string()
            .replace('\\', "\\\\");
        let f = repo.join("s.jsonl");
        std::fs::write(
            &f,
            [
                user(r#""fix it""#),
                tool(
                    "1",
                    "Agent",
                    r#"{"description":"impl","prompt":"implement it"}"#,
                ),
                tool("2", "Bash", r#"{"command":"cargo test"}"#),
                result("2", false, "test result: ok. 3 passed; 0 failed"),
            ]
            .join("\n"),
        )
        .unwrap();
        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("agent-x.jsonl"),
            [
                user(r#""implement it""#),
                tool("9", "Write", &format!(r#"{{"file_path":"{a}"}}"#)),
                tool("10", "Bash", r#"{"command":"cargo test"}"#),
                result("10", true, "test result: FAILED. 2 passed; 1 failed"),
            ]
            .join("\n"),
        )
        .unwrap();
        let t = read(&f, &repo, None, None).unwrap();
        assert!(
            matches!(t.verify(), Verify::Passed { tests: true, .. }),
            "{:?}",
            t.verify()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sub-agent transcript left from an earlier turn isn't read into this turn
    /// because this turn's sub-agent was given the same prompt.
    #[test]
    fn earlier_turns_subagent_with_same_prompt_is_not_counted() {
        let dir = testutil::temp_dir("turn-sub-old");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let path = |n: &str| repo.join(n).display().to_string().replace('\\', "\\\\");
        let (a, b) = (path("a.rs"), path("b.rs"));
        let f = repo.join("s.jsonl");
        let mut lines = vec![
            user(r#""first""#),
            tool(
                "1",
                "Agent",
                r#"{"description":"fixer one","prompt":"Fix the failing tests"}"#,
            ),
        ];
        std::fs::write(&f, lines.join("\n") + "\n").unwrap();
        let from = std::fs::metadata(&f).unwrap().len();
        lines.extend([
            user(r#""second""#),
            tool(
                "2",
                "Agent",
                r#"{"description":"fixer two","prompt":"Fix the failing tests"}"#,
            ),
        ]);
        std::fs::write(&f, lines.join("\n")).unwrap();
        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("agent-1.jsonl"),
            [
                user(r#""Fix the failing tests""#),
                tool("9", "Write", &format!(r#"{{"file_path":"{a}"}}"#)),
                tool("10", "Bash", r#"{"command":"cargo test"}"#),
                result("10", true, "test result: FAILED. 2 passed; 1 failed"),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            sub.join("agent-2.jsonl"),
            [
                user(r#""Fix the failing tests""#),
                tool("19", "Write", &format!(r#"{{"file_path":"{b}"}}"#)),
            ]
            .join("\n"),
        )
        .unwrap();
        for from in [Some(from), None] {
            let t = read(&f, &repo, from, None).unwrap();
            assert!(!t.authors.contains_key("a.rs"), "{from:?}: {t:?}");
            assert!(t.commands.is_empty(), "{from:?}: {t:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each Agent call's result names its sub-agent, whose transcript is
    /// `agent-<id>.jsonl`: that link wins over the order of same-prompt files.
    #[test]
    fn subagent_is_found_by_the_id_its_call_returned() {
        let dir = testutil::temp_dir("turn-sub-id");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let path = |n: &str| repo.join(n).display().to_string().replace('\\', "\\\\");
        let (a, b) = (path("a.rs"), path("b.rs"));
        let started = |id: &str, agent: &str| {
            format!(
                r#"{{"type":"user","toolUseResult":{{"agentId":"{agent}"}},"message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":"launched"}}]}}}}"#
            )
        };
        let agent = r#"{"description":"fixer","prompt":"Fix it"}"#;
        let f = repo.join("s.jsonl");
        std::fs::write(
            &f,
            [
                user(r#""first""#),
                tool("1", "Agent", agent),
                started("1", "old"),
                user(r#""second""#),
                tool("2", "Agent", agent),
                started("2", "new"),
            ]
            .join("\n"),
        )
        .unwrap();
        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        // By name alone, `new` sorts first and would be taken for the older call.
        for (name, file) in [("old", &a), ("new", &b)] {
            std::fs::write(
                sub.join(format!("agent-{name}.jsonl")),
                [
                    user(r#""Fix it""#),
                    tool("9", "Write", &format!(r#"{{"file_path":"{file}"}}"#)),
                ]
                .join("\n"),
            )
            .unwrap();
        }
        let t = read(&f, &repo, None, None).unwrap();
        assert!(!t.authors.contains_key("a.rs"), "{t:?}");
        assert_eq!(t.subagent_authors("b.rs").as_deref(), Some("fixer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classify_strips_windows_backslash_paths() {
        assert_eq!(classify(r".\gradlew test"), CmdKind::Test);
        assert_eq!(classify(r"node_modules\.bin\jest"), CmdKind::Test);
        assert_eq!(classify(r"node_modules\.bin\jest.cmd"), CmdKind::Test);
        assert_eq!(classify(r"C:\tools\cargo.exe clippy"), CmdKind::Lint);
        assert_eq!(classify(r".\gradlew.bat build"), CmdKind::Build);
    }

    #[test]
    fn read_sorts_edits_and_unchecked_chronologically_with_subagents() {
        let dir = testutil::temp_dir("turn-edit-order");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let path = |n: &str| repo.join(n).display().to_string().replace('\\', "\\\\");
        let (sub_f, main_f) = (path("sub.rs"), path("main.rs"));
        let started = |id: &str, agent: &str| {
            format!(
                r#"{{"type":"user","toolUseResult":{{"agentId":"{agent}"}},"message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":"launched"}}]}}}}"#
            )
        };
        let f = repo.join("s.jsonl");
        std::fs::write(
            &f,
            [
                user(r#""do both""#),
                tool(
                    "1",
                    "Agent",
                    r#"{"description":"helper","prompt":"edit sub"}"#,
                ),
                started("1", "helper1"),
                tool("2", "Edit", &format!(r#"{{"file_path":"{main_f}"}}"#)),
            ]
            .join("\n"),
        )
        .unwrap();
        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("agent-helper1.jsonl"),
            [
                user(r#""edit sub""#),
                tool("9", "Edit", &format!(r#"{{"file_path":"{sub_f}"}}"#)),
            ]
            .join("\n"),
        )
        .unwrap();

        let t = read(&f, &repo, None, None).unwrap();
        let seqs: Vec<usize> = t.edits.iter().map(|e| e.seq).collect();
        assert!(
            seqs.windows(2).all(|w| w[0] <= w[1]),
            "edits not sorted: {t:?}"
        );
        assert_eq!(t.unchecked(), vec!["sub.rs", "main.rs"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagents_skips_historical_transcripts_before_reading() {
        let dir = testutil::temp_dir("turn-sub-skip");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let path = |n: &str| repo.join(n).display().to_string().replace('\\', "\\\\");
        let cur = path("cur.rs");
        let started = |id: &str, agent: &str| {
            format!(
                r#"{{"type":"user","toolUseResult":{{"agentId":"{agent}"}},"message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":"launched"}}]}}}}"#
            )
        };
        let f = repo.join("s.jsonl");
        std::fs::write(
            &f,
            [
                user(r#""turn 1""#),
                tool("1", "Agent", r#"{"description":"old","prompt":"old task"}"#),
                started("1", "old"),
                user(r#""turn 2""#),
                tool("2", "Agent", r#"{"description":"cur","prompt":"cur task"}"#),
                started("2", "cur"),
            ]
            .join("\n"),
        )
        .unwrap();
        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        // Historical named file + unrelated unnamed file.
        std::fs::write(
            sub.join("agent-old.jsonl"),
            [
                user(r#""old task""#),
                tool("8", "Write", r#"{"file_path":"/x"}"#),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            sub.join("agent-orphan.jsonl"),
            [
                user(r#""orphan""#),
                tool("7", "Write", r#"{"file_path":"/y"}"#),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            sub.join("agent-cur.jsonl"),
            [
                user(r#""cur task""#),
                tool("9", "Write", &format!(r#"{{"file_path":"{cur}"}}"#)),
            ]
            .join("\n"),
        )
        .unwrap();

        let calls = vec![
            AgentCall {
                id: "1".into(),
                prompt: "old task".into(),
                ts: None,
                agent: Some("old".into()),
            },
            AgentCall {
                id: "2".into(),
                prompt: "cur task".into(),
                ts: None,
                agent: Some("cur".into()),
            },
        ];
        let mut wanted = HashMap::new();
        wanted.insert("2".to_owned(), ("cur".to_owned(), 10_000));
        let loaded = subagents(&f, &calls, &wanted);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0, "2");

        let t = read(&f, &repo, None, None).unwrap();
        assert_eq!(t.subagent_authors("cur.rs").as_deref(), Some("cur"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_jsonl_spec(result_id: &[&str], exit_re: Option<&str>) -> JsonlSpec {
        JsonlSpec {
            kind: vec!["/kind".into()],
            prompt_kind: vec!["user".into()],
            prompt: vec!["/text".into()],
            prompt_tag: None,
            assistant_kind: vec!["model".into()],
            reply: vec!["/text".into()],
            tool_calls: vec!["/calls".into()],
            tool_name: vec!["/tool".into()],
            tool_id: vec!["/id".into()],
            tool_file: vec!["/args/path".into()],
            tool_command: vec!["/args/cmd".into()],
            subagent_tools: Vec::new(),
            subagent_name: Vec::new(),
            result_kind: vec!["result".into()],
            result_id: result_id.iter().map(|s| (*s).to_owned()).collect(),
            result_output: vec!["/out".into()],
            result_error: vec!["/failed".into()],
            result_exit_code: exit_re.map(|p| regex::Regex::new(p).unwrap()),
        }
    }

    #[test]
    fn classify_ignores_operators_inside_quotes_and_escapes() {
        assert_eq!(classify(r#"echo "a && cargo test""#), CmdKind::Other);
        assert_eq!(
            classify(r#"git commit -m "fix | cargo test""#),
            CmdKind::Other
        );
        assert_eq!(
            classify(r#"grep -rn "a; pytest" README.md"#),
            CmdKind::Other
        );
        assert_eq!(classify(r"echo 'foo; cargo clippy'"), CmdKind::Other);
        assert_eq!(classify(r"echo foo\&\&cargo test"), CmdKind::Other);
        assert_eq!(
            classify(r#"mytool --msg "a && cargo test""#),
            CmdKind::Other
        );
        assert_eq!(classify(r#"VAR="a && cargo test" ls"#), CmdKind::Other);
        assert_eq!(classify(r#"VAR="a && b" cargo test"#), CmdKind::Test);
        assert_eq!(
            classify(r#"bash -c "echo hi && cargo test""#),
            CmdKind::Test
        );
        assert_eq!(
            classify(r#"bash -c "git commit -m 'x && cargo test'""#),
            CmdKind::Other
        );
    }

    #[test]
    fn read_jsonl_does_not_mix_pending_by_id_and_pending_fifo() {
        let dir = testutil::temp_dir("turn-jsonl-id-fifo");
        let f = dir.join("t.jsonl");
        std::fs::write(
            &f,
            [
                r#"{"kind":"user","text":"run tests"}"#,
                r#"{"kind":"model","calls":[{"tool":"shell","id":"c1","args":{"cmd":"cargo test"}}]}"#,
                r#"{"kind":"result","call_id":"c1","failed":false,"out":"test result: ok"}"#,
                r#"{"kind":"result","failed":true,"out":"unrelated result without id"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        let spec = test_jsonl_spec(&["/call_id"], None);
        let info = read_jsonl(
            &spec,
            &["edit".into()],
            &["shell".into()],
            &f,
            &dir,
            None,
            None,
        )
        .unwrap();
        assert_eq!(info.commands.len(), 1);
        assert_eq!(info.commands[0].ok, Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_jsonl_marks_shows_failure_even_when_base_ok_is_none() {
        let dir = testutil::temp_dir("turn-jsonl-hidden-none");
        let f = dir.join("t.jsonl");
        std::fs::write(
            &f,
            [
                r#"{"kind":"user","text":"run tests"}"#,
                r#"{"kind":"model","calls":[{"tool":"shell","id":"c1","args":{"cmd":"cargo test"}}]}"#,
                r#"{"kind":"result","call_id":"c1","out":"test result: FAILED. 1 passed; 1 failed"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        let mut spec = test_jsonl_spec(&["/call_id"], Some(r"exit: (\d+)"));
        spec.result_error.clear();
        let info = read_jsonl(
            &spec,
            &["edit".into()],
            &["shell".into()],
            &f,
            &dir,
            None,
            None,
        )
        .unwrap();
        assert_eq!(info.commands.len(), 1);
        assert_eq!(info.commands[0].ok, Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_reports_failing_build_or_lint_after_passing_test() {
        let cmd = |kind, seq, ok| Cmd {
            command: format!("{kind:?}"),
            kind,
            ok: Some(ok),
            output: String::new(),
            seq,
            by: None,
        };
        let edit = Edit {
            seq: 1000,
            path: Some("a.rs".into()),
            by: None,
        };

        // Passing test followed by failing lint -> Failing(lint).
        let t1 = TurnInfo {
            edits: vec![edit.clone()],
            commands: vec![
                cmd(CmdKind::Test, 10_000, true),
                cmd(CmdKind::Lint, 20_000, false),
            ],
            ..Default::default()
        };
        assert!(matches!(t1.verify(), Verify::Failing(c) if c.kind == CmdKind::Lint));

        // Passing test followed by failing build -> Failing(build).
        let t2 = TurnInfo {
            edits: vec![edit.clone()],
            commands: vec![
                cmd(CmdKind::Test, 10_000, true),
                cmd(CmdKind::Build, 20_000, false),
            ],
            ..Default::default()
        };
        assert!(matches!(t2.verify(), Verify::Failing(c) if c.kind == CmdKind::Build));

        // Passing test, failing lint, then passing lint -> Passed.
        let t3 = TurnInfo {
            edits: vec![edit.clone()],
            commands: vec![
                cmd(CmdKind::Test, 10_000, true),
                cmd(CmdKind::Lint, 20_000, false),
                cmd(CmdKind::Lint, 30_000, true),
            ],
            ..Default::default()
        };
        assert!(matches!(t3.verify(), Verify::Passed { tests: true, .. }));

        // Earlier failing build superseded by later passing test -> Passed.
        let t4 = TurnInfo {
            edits: vec![edit],
            commands: vec![
                cmd(CmdKind::Build, 10_000, false),
                cmd(CmdKind::Test, 20_000, true),
            ],
            ..Default::default()
        };
        assert!(matches!(t4.verify(), Verify::Passed { tests: true, .. }));
    }

    #[test]
    fn read_jsonl_handles_shared_prompt_and_result_kind() {
        let dir = testutil::temp_dir("turn-jsonl-shared-kind");
        let f = dir.join("t.jsonl");
        std::fs::write(
            &f,
            [
                r#"{"kind":"user","text":"fix tests"}"#,
                r#"{"kind":"model","calls":[{"tool":"shell","id":"c1","args":{"cmd":"cargo test"}}]}"#,
                r#"{"kind":"user","call_id":"c1","failed":false,"text":"test result: ok"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        let mut spec = test_jsonl_spec(&["/call_id"], None);
        spec.result_kind = vec!["user".into()];
        spec.result_output = vec!["/text".into()];
        let info = read_jsonl(
            &spec,
            &["edit".into()],
            &["shell".into()],
            &f,
            &dir,
            None,
            None,
        )
        .unwrap();
        assert_eq!(info.prompt.as_deref(), Some("fix tests"));
        assert_eq!(info.commands.len(), 1);
        assert_eq!(info.commands[0].ok, Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn earlier_turns_unnamed_subagent_is_not_paired_with_newer_call_without_file() {
        let dir = testutil::temp_dir("turn-sub-unpaired");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let a = repo
            .join("a.rs")
            .display()
            .to_string()
            .replace('\\', "\\\\");
        let f = repo.join("s.jsonl");
        let turn1 = [
            user(r#""first""#),
            tool("1", "Agent", r#"{"description":"old","prompt":"Fix it"}"#),
        ];
        std::fs::write(&f, turn1.join("\n") + "\n").unwrap();
        let from = std::fs::metadata(&f).unwrap().len();
        let mut all = turn1.to_vec();
        all.extend([
            user(r#""second""#),
            tool("2", "Agent", r#"{"description":"new","prompt":"Fix it"}"#),
        ]);
        std::fs::write(&f, all.join("\n")).unwrap();

        let sub = repo.join("s").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        // Only Turn 1's unnamed sub-agent file exists; Turn 2 has no file yet.
        std::fs::write(
            sub.join("agent-1.jsonl"),
            [
                user(r#""Fix it""#),
                tool("9", "Write", &format!(r#"{{"file_path":"{a}"}}"#)),
                tool("10", "Bash", r#"{"command":"cargo test"}"#),
                result("10", true, "test result: FAILED. 1 passed; 1 failed"),
            ]
            .join("\n"),
        )
        .unwrap();

        let t = read(&f, &repo, Some(from), None).unwrap();
        assert!(!t.authors.contains_key("a.rs"), "{t:?}");
        assert!(t.commands.is_empty(), "{t:?}");

        // Even with timestamps where the earlier call isn't free, an older file
        // cannot pair with a newer timestamped call.
        std::fs::write(
            sub.join("agent-1.jsonl"),
            [
                r#"{"type":"user","timestamp":"2026-01-01T00:00:01Z","message":{"content":"Fix it"}}"#,
                &tool("9", "Write", &format!(r#"{{"file_path":"{a}"}}"#)),
            ]
            .join("\n"),
        )
        .unwrap();
        let calls = vec![AgentCall {
            id: "2".into(),
            prompt: "Fix it".into(),
            ts: Some("2026-01-01T00:05:00Z".into()),
            agent: None,
        }];
        let mut wanted = HashMap::new();
        wanted.insert("2".into(), ("new".into(), 10_000));
        assert!(subagents(&f, &calls, &wanted).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_and_read_jsonl_skip_bytes_outside_from_to_window() {
        let dir = testutil::temp_dir("turn-window-bytes");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let a = repo
            .join("a.rs")
            .display()
            .to_string()
            .replace('\\', "\\\\");

        // Claude transcript with invalid UTF-8 before `from` and after `to`.
        let claude = repo.join("claude.jsonl");
        let mut bytes = b"\xff\xfe\xfd{\"bad\":\n".to_vec();
        let from = bytes.len() as u64;
        let window = [
            user(r#""window prompt""#),
            tool("1", "Edit", &format!(r#"{{"file_path":"{a}"}}"#)),
            tool("2", "Bash", r#"{"command":"cargo test"}"#),
            result("2", false, "test result: ok"),
        ]
        .join("\n");
        bytes.extend_from_slice(window.as_bytes());
        let to = bytes.len() as u64;
        bytes.extend_from_slice(b"\n\xff\xfe\xfdtrailing-bad\n");
        std::fs::write(&claude, &bytes).unwrap();

        let t = read(&claude, &repo, Some(from), Some(to)).unwrap();
        assert_eq!(t.prompt.as_deref(), Some("window prompt"));
        assert_eq!(t.edits.len(), 1);
        assert_eq!(t.commands.len(), 1);
        assert_eq!(t.commands[0].ok, Some(true));

        // Declarative JSONL transcript with invalid UTF-8 before `from` and after `to`.
        let jsonl = repo.join("decl.jsonl");
        let mut jbytes = b"\xff\xfe\xfd\n".to_vec();
        let jfrom = jbytes.len() as u64;
        let jwindow = [
            r#"{"kind":"user","text":"decl prompt"}"#.to_owned(),
            format!(
                r#"{{"kind":"model","calls":[{{"tool":"edit","id":"e1","args":{{"path":"{a}"}}}},{{"tool":"shell","id":"c1","args":{{"cmd":"cargo test"}}}}]}}"#
            ),
            r#"{"kind":"result","call_id":"c1","failed":false,"out":"test result: ok"}"#.to_owned(),
        ]
        .join("\n");
        jbytes.extend_from_slice(jwindow.as_bytes());
        let jto = jbytes.len() as u64;
        jbytes.extend_from_slice(b"\n\xff\xfe\xfd\n");
        std::fs::write(&jsonl, &jbytes).unwrap();

        let spec = test_jsonl_spec(&["/call_id"], None);
        let jt = read_jsonl(
            &spec,
            &["edit".into()],
            &["shell".into()],
            &jsonl,
            &repo,
            Some(jfrom),
            Some(jto),
        )
        .unwrap();
        assert_eq!(jt.prompt.as_deref(), Some("decl prompt"));
        assert_eq!(jt.edits.len(), 1);
        assert_eq!(jt.commands.len(), 1);
        assert_eq!(jt.commands[0].ok, Some(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_and_read_jsonl_find_prompt_at_newline_boundary() {
        let dir = testutil::temp_dir("turn-nl-boundary");
        let repo = std::fs::canonicalize(&dir).unwrap();
        let a = repo
            .join("a.rs")
            .display()
            .to_string()
            .replace('\\', "\\\\");

        // Claude transcript where each line ends with `\n` (and CRLF variant)
        // and the next line immediately starts with `{`.
        let claude = repo.join("claude.jsonl");
        let earlier = format!("{}\n", user(r#""earlier""#));
        let prompt_line = format!("{}\n", user(r#""target prompt""#));
        let turn_body = format!(
            "{}\n{}\n{}\n",
            tool("1", "Edit", &format!(r#"{{"file_path":"{a}"}}"#)),
            tool("2", "Bash", r#"{"command":"cargo test"}"#),
            result("2", false, "test result: ok"),
        );
        let mut bytes = Vec::new();
        bytes.extend_from_slice(earlier.as_bytes());
        bytes.extend_from_slice(prompt_line.as_bytes());
        let boundary = bytes.len() as u64;
        bytes.extend_from_slice(turn_body.as_bytes());
        std::fs::write(&claude, &bytes).unwrap();

        // 1. `from = Some(boundary)` with no prompt in `[boundary, end)`:
        // `find_last_matching_before` must still match `prompt_line` ending at `boundary - 1`.
        let t_from = read(&claude, &repo, Some(boundary), None).unwrap();
        assert_eq!(t_from.prompt.as_deref(), Some("target prompt"));
        assert_eq!(t_from.edits.len(), 1);
        assert_eq!(t_from.commands.len(), 1);

        // 2. `from = None, to = Some(boundary)` where `prompt_line` ends at `boundary - 1`
        // and is followed immediately by `{...}` at `boundary`.
        let t_to = read(&claude, &repo, None, Some(boundary)).unwrap();
        assert_eq!(t_to.prompt.as_deref(), Some("target prompt"));

        // 3. CRLF line endings: boundary right after `\r\n` and right between `\r` and `\n`.
        let claude_crlf = repo.join("claude_crlf.jsonl");
        let prompt_crlf = format!("{}\r\n", user(r#""crlf prompt""#));
        let body_crlf = format!(
            "{}\r\n",
            tool("1", "Edit", &format!(r#"{{"file_path":"{a}"}}"#))
        );
        let crlf_boundary = prompt_crlf.len() as u64;
        std::fs::write(&claude_crlf, format!("{prompt_crlf}{body_crlf}")).unwrap();
        let t_crlf = read(&claude_crlf, &repo, Some(crlf_boundary), None).unwrap();
        assert_eq!(t_crlf.prompt.as_deref(), Some("crlf prompt"));
        let t_crlf_to = read(&claude_crlf, &repo, None, Some(crlf_boundary)).unwrap();
        assert_eq!(t_crlf_to.prompt.as_deref(), Some("crlf prompt"));
        let t_between_cr_lf = read(&claude_crlf, &repo, None, Some(crlf_boundary - 1)).unwrap();
        assert_eq!(t_between_cr_lf.prompt.as_deref(), Some("crlf prompt"));

        // 4. Declarative JSONL transcript (`read_jsonl`) at a newline boundary.
        let jsonl = repo.join("decl.jsonl");
        let j_earlier = "{\"kind\":\"user\",\"text\":\"earlier decl\"}\n";
        let j_prompt = "{\"kind\":\"user\",\"text\":\"target decl\"}\n";
        let j_body = format!(
            "{}\n{}\n",
            format_args!(
                r#"{{"kind":"model","calls":[{{"tool":"edit","id":"e1","args":{{"path":"{a}"}}}},{{"tool":"shell","id":"c1","args":{{"cmd":"cargo test"}}}}]}}"#
            ),
            r#"{"kind":"result","call_id":"c1","failed":false,"out":"test result: ok"}"#,
        );
        let mut jbytes = Vec::new();
        jbytes.extend_from_slice(j_earlier.as_bytes());
        jbytes.extend_from_slice(j_prompt.as_bytes());
        let jboundary = jbytes.len() as u64;
        jbytes.extend_from_slice(j_body.as_bytes());
        std::fs::write(&jsonl, &jbytes).unwrap();

        let spec = test_jsonl_spec(&["/call_id"], None);
        let jt_from = read_jsonl(
            &spec,
            &["edit".into()],
            &["shell".into()],
            &jsonl,
            &repo,
            Some(jboundary),
            None,
        )
        .unwrap();
        assert_eq!(jt_from.prompt.as_deref(), Some("target decl"));
        assert_eq!(jt_from.edits.len(), 1);
        assert_eq!(jt_from.commands.len(), 1);

        let jt_to = read_jsonl(
            &spec,
            &["edit".into()],
            &["shell".into()],
            &jsonl,
            &repo,
            None,
            Some(jboundary),
        )
        .unwrap();
        assert_eq!(jt_to.prompt.as_deref(), Some("target decl"));

        // 5. Mid-line `limit` still excludes the partial line that crosses `limit`.
        let mut file = std::fs::File::open(&claude).unwrap();
        let file_len = bytes.len() as u64;
        let mid_prompt = earlier.len() as u64 + 10;
        assert!(line_crosses_limit(&mut file, mid_prompt, file_len));
        let found = find_last_matching_before(&mut file, mid_prompt, file_len, |v| {
            v["type"].as_str() == Some("user")
        })
        .unwrap();
        assert_eq!(prompt_text(&found.1).trim(), "earlier");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
