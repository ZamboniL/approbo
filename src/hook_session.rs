// SPDX-License-Identifier: GPL-3.0-or-later
//! Global per-session state for `verdict hook` and `verdict session`.
//!
//! Hook reviews are completely separate from manual `verdict` and `.git/verdict/base.json`.
//! Each agent session has its own directory under `<config_dir>/sessions/<id>/`:
//!
//! - `state.json`: metadata, known repos, and the pre-edit baseline of every file the
//!   agent has changed and the reviewer hasn't approved yet;
//! - `blobs/<n>`: raw pre-edit bytes (or approved mixed bytes after partial approval);
//! - `pending.md`: feedback queued for the next `UserPromptSubmit` when a session is
//!   reviewed later via `verdict session <id>` while still running;
//! - `feedback.md`: long feedback written to disk when it won't fit inline.
//!
//! Because pre-edit bytes are captured on `PreToolUse` (for `Edit|Write|MultiEdit|NotebookEdit`)
//! and around `Bash` commands (on `PreToolUse`/`PostToolUse`), commits, amends, staging,
//! and edits in repositories other than the starting `cwd` are all tracked reliably.

use crate::agents::{self, Agent};
use crate::diff::{self, Decision, FileDiff, Versions};
use crate::followup::Asked;
use crate::git::{self, Mode, Rev, Status};
use crate::{session, store, turn};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Session directories older than this are pruned.
const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 3600);

/// Longest feedback passed as a command-line argument.
const ARG_MAX: usize = 100_000;

/// Longest feedback added to a prompt by `UserPromptSubmit`.
const HOOK_MAX: usize = 9_000;

/// Pre-edit (or last-approved) state of one file tracked by a session.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FileBaseline {
    pub existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<u64>,
    #[serde(default)]
    pub mode: String,
}

/// Snapshot of one git repository taken right before a `Bash` tool call.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PreBashRepo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Repo-relative paths that were dirty or untracked before `Bash` ran.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dirty: BTreeMap<String, FileBaseline>,
}

/// Persistent state for one agent session.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct SessionState {
    pub id: String,
    /// The agent pack the session's hooks came from ([`crate::agents`]). Unset in
    /// sessions recorded before verdict knew more than one agent: Claude Code's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(default)]
    pub ended: bool,
    #[serde(default)]
    pub open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_from: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_to: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<Asked>,
    /// Normalized git repo roots this session has worked in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    #[serde(default)]
    pub next_blob: u64,
    /// Unapproved files tracked for this session: normalized abs path -> baseline.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, FileBaseline>,
    /// Normalized abs paths touched during the current turn (cleared after `Stop`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub turn_touched: BTreeSet<String>,
    /// Temporary snapshots taken on `PreToolUse(Bash)` and consumed on `PostToolUse(Bash)`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bash_pre: BTreeMap<String, PreBashRepo>,
    /// Display path (from the last opened review) -> normalized abs path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub display_map: BTreeMap<String, String>,
    /// Normalized abs paths this session changed since its last
    /// `verdict hook --commit`: what that command commits.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub committable: BTreeSet<String>,
    /// The last review asked for a commit with nothing else to do, so
    /// `verdict hook --commit` may commit `committable`. A later review that doesn't
    /// ask for one takes it back; prompts in between don't.
    #[serde(default)]
    pub commit_ok: bool,
    /// The reviewer asked for a commit along with changes to make: the next review
    /// starts with the commit asked for, so approving the fixes grants it.
    #[serde(default)]
    pub commit_next: bool,
    /// Number of times the pre-stop gate has bounced this turn back to the agent.
    #[serde(default)]
    pub gate_bounces: u8,
}

impl SessionState {
    /// One-line summary of the session: first user prompt (captured or from the
    /// transcript), falling back to the repository or working directory name.
    pub fn summary_text(&self) -> String {
        if let Some(s) = self.summary.as_deref().filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
        if let Some(p) = self
            .transcript
            .as_deref()
            .and_then(|t| self.agent().first_prompt(Path::new(t)))
        {
            return p;
        }
        if let Some(name) = self
            .repos
            .first()
            .or(self.cwd.as_ref())
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
        {
            return name.to_owned();
        }
        "(no summary)".into()
    }

    /// Short id and summary, to show which session this is.
    pub fn label(&self) -> String {
        let short: String = self.id.chars().take(8).collect();
        let sum = self.summary_text();
        if sum == "(no summary)" {
            short
        } else {
            format!("{short} \u{b7} {sum}")
        }
    }

    /// The agent this session belongs to.
    pub fn agent(&self) -> &'static Agent {
        agents::for_session(self.agent.as_deref())
    }

    /// The agent's last reply in the turn that made the changes.
    pub fn last_reply(&self) -> Option<String> {
        self.agent()
            .last_reply(Path::new(self.transcript.as_deref()?), self.turn_to)
    }

    /// What the turn that made the changes did, read from the transcript.
    pub fn turn(&self, repo: &Path) -> Option<crate::turn::TurnInfo> {
        self.agent().turn(
            Path::new(self.transcript.as_deref()?),
            repo,
            self.turn_from,
            self.turn_to,
        )
    }

    fn note_repo(&mut self, dir: &Path) {
        if let Some(root) = git::toplevel(dir) {
            let key = path_key(&normalize_path(&root));
            if !self.repos.contains(&key) {
                self.repos.push(key);
            }
        }
    }

    fn alloc_blob(&mut self, sdir: &Path, bytes: &[u8]) -> std::io::Result<u64> {
        self.next_blob += 1;
        let id = self.next_blob;
        store::write_atomic(&blob_path(sdir, id), bytes)?;
        Ok(id)
    }

    fn snapshot_disk(&mut self, sdir: &Path, abs: &Path) -> FileBaseline {
        match read_disk_file(abs) {
            Some((mode, bytes)) => {
                let blob = self.alloc_blob(sdir, &bytes).ok();
                FileBaseline {
                    existed: true,
                    blob,
                    mode: mode.as_str().to_owned(),
                }
            }
            None => FileBaseline {
                existed: false,
                blob: None,
                mode: Mode::Regular.as_str().to_owned(),
            },
        }
    }
}

/// Root directory for global hook session state.
pub fn root_dir() -> PathBuf {
    crate::highlight::config_dir().join("sessions")
}

fn session_dir(id: &str) -> Option<PathBuf> {
    Some(root_dir().join(session::safe_id(id)?))
}

fn state_path(sdir: &Path) -> PathBuf {
    sdir.join("state.json")
}

fn blob_path(sdir: &Path, blob_id: u64) -> PathBuf {
    sdir.join("blobs").join(blob_id.to_string())
}

fn read_blob(sdir: &Path, b: &FileBaseline) -> Vec<u8> {
    if !b.existed {
        return Vec::new();
    }
    b.blob
        .and_then(|id| std::fs::read(blob_path(sdir, id)).ok())
        .unwrap_or_default()
}

/// Load a session's state, if it exists.
pub fn load(id: &str) -> Option<SessionState> {
    let sdir = session_dir(id)?;
    let text = std::fs::read_to_string(state_path(&sdir)).ok()?;
    serde_json::from_str(&text).ok()
}

fn save(sdir: &Path, state: &SessionState) {
    if let Ok(text) = serde_json::to_string(state) {
        let _ = store::write_atomic(&state_path(sdir), text);
    }
}

/// Acquire an exclusive OS advisory lock on `state.lock` inside `sdir` so
/// concurrent hooks and inbox operations serialize `state.json` read-modify-writes.
fn lock_session(sdir: &Path) -> Option<std::fs::File> {
    let _ = std::fs::create_dir_all(sdir);
    let lock_path = sdir.join("state.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .ok()?;
    let _ = file.lock();
    Some(file)
}

/// Strip Windows' `\\?\` prefix so paths are clean for display and `git`.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

/// Normalize `path` to an absolute path, canonicalizing the nearest existing ancestor
/// so symlinks and relative segments resolve even for files that don't exist yet.
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return strip_verbatim(c);
    }
    let mut missing = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            let mut out = strip_verbatim(c);
            for name in missing.into_iter().rev() {
                out.push(name);
            }
            return out;
        }
        let Some(name) = cur.file_name().map(std::ffi::OsStr::to_os_string) else {
            return strip_verbatim(path.to_path_buf());
        };
        missing.push(name);
        if !cur.pop() {
            return strip_verbatim(path.to_path_buf());
        }
    }
}

fn path_key(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Read a regular file or symlink from disk. Returns `None` for missing paths or directories.
fn read_disk_file(path: &Path) -> Option<(Mode, Vec<u8>)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_dir() {
        return None;
    }
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        let bytes = target.to_string_lossy().into_owned().into_bytes();
        return Some((Mode::Symlink, bytes));
    }
    let bytes = std::fs::read(path).ok()?;
    let mode = file_mode(&meta);
    Some((mode, bytes))
}

#[cfg(unix)]
fn file_mode(meta: &std::fs::Metadata) -> Mode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 {
        Mode::Executable
    } else {
        Mode::Regular
    }
}

#[cfg(not(unix))]
fn file_mode(_meta: &std::fs::Metadata) -> Mode {
    Mode::Regular
}

/// Remove blob files in `sdir/blobs/` that are no longer referenced by `state`.
fn gc_blobs(sdir: &Path, state: &SessionState) {
    let mut keep: HashSet<u64> = state.files.values().filter_map(|b| b.blob).collect();
    for repo in state.bash_pre.values() {
        keep.extend(repo.dirty.values().filter_map(|b| b.blob));
    }
    let Ok(entries) = std::fs::read_dir(sdir.join("blobs")) else {
        return;
    };
    for e in entries.flatten() {
        let keep_it = e
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|id| keep.contains(&id));
        if !keep_it {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Remove session directories older than [`MAX_AGE`].
fn prune_old_sessions() {
    let Ok(entries) = std::fs::read_dir(root_dir()) else {
        return;
    };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let path = e.path();
        if !path.is_dir() {
            continue;
        }
        let mtime = std::fs::metadata(state_path(&path))
            .or_else(|_| e.metadata())
            .and_then(|m| m.modified())
            .ok();
        if mtime.is_some_and(|t| now.duration_since(t).is_ok_and(|d| d > MAX_AGE)) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

// ---------------------------------------------------------------- hook events

/// A prompt (`UserPromptSubmit`): open a turn (unless already open) and return any
/// queued feedback. `agent` names the agent pack the hook came from.
pub fn prompt_submit(
    id: &str,
    agent: &str,
    cwd: &Path,
    transcript: Option<&str>,
    prompt: &str,
) -> Option<String> {
    prune_old_sessions();
    let sdir = session_dir(id)?;
    let _lock = lock_session(&sdir);
    let mut state = load(id).unwrap_or_else(|| SessionState {
        id: id.to_owned(),
        ..Default::default()
    });
    state.agent = Some(agent.to_owned());
    if state.summary.is_none() {
        let one: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        if !one.is_empty() && !turn::is_review_text(&one) {
            state.summary = Some(truncate_chars(&one, 120));
        }
    }
    let continuing = state.open;
    state.cwd = Some(path_key(&normalize_path(cwd)));
    if let Some(t) = transcript {
        state.transcript = Some(t.to_owned());
    }
    state.ended = false;
    state.note_repo(cwd);
    if !continuing {
        state.open = true;
        state.gate_bounces = 0;
        state.turn_from = transcript.and_then(|t| std::fs::metadata(t).ok().map(|m| m.len()));
        state.turn_touched.clear();
        state.bash_pre.clear();
        gc_blobs(&sdir, &state);
    }
    let queued = take_pending(id);
    let fresh = !continuing && queued.is_none() && !turn::is_review_text(prompt);
    if fresh {
        state.asked.clear();
    }
    save(&sdir, &state);
    queued
}

/// Returns true if `abs` lives inside a `.git` metadata directory or a known
/// agent home-state directory (`~/.gemini`, `~/.claude`, `~/.codex`, `~/.antigravity`).
fn is_ignored_path(abs: &Path) -> bool {
    if abs
        .components()
        .any(|c| c.as_os_str() == std::ffi::OsStr::new(".git"))
    {
        return true;
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .map(|h| normalize_path(&h));
    if let Some(home) = home {
        for dir in [".gemini", ".claude", ".codex", ".antigravity"] {
            if abs.starts_with(home.join(dir)) {
                return true;
            }
        }
    }
    false
}

/// Resolve the normalized git repository root containing `abs`, or `None` when
/// `abs` is outside any git repository or inside an ignored path (such as `.git`
/// or agent memory/state directories).
pub fn git_root_for(abs: &Path) -> Option<PathBuf> {
    if is_ignored_path(abs) {
        return None;
    }
    let dir = abs.ancestors().skip(1).find(|d| d.is_dir())?;
    let root = normalize_path(&git::toplevel(dir)?);
    if abs.starts_with(&root) {
        Some(root)
    } else {
        None
    }
}

/// `PreToolUse` on `Edit|Write|MultiEdit|NotebookEdit`: snapshot the file's pre-edit
/// bytes before the agent modifies it, ignoring files outside git repositories.
pub fn pre_edit(id: &str, cwd: &Path, raw_path: &str) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    if !state.open {
        return;
    }
    let p = Path::new(raw_path);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    let abs = normalize_path(&joined);
    let Some(root) = git_root_for(&abs) else {
        return;
    };
    let root_key = path_key(&root);
    if !state.repos.contains(&root_key) {
        state.repos.push(root_key);
    }
    let key = path_key(&abs);
    if !state.files.contains_key(&key) {
        let base = state.snapshot_disk(&sdir, &abs);
        state.files.insert(key.clone(), base);
    }
    state.committable.insert(key.clone());
    state.turn_touched.insert(key);
    save(&sdir, &state);
}

/// `PreToolUse` on `Bash`: snapshot `HEAD` and dirty files in all repos known to this
/// session (including any repos referenced by paths in `command`) so `post_bash` can
/// detect any files modified by the shell command.
pub fn pre_bash(id: &str, cwd: &Path, command: &str) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    if !state.open {
        return;
    }
    state.note_repo(cwd);
    for dir in dirs_in_command(cwd, command) {
        state.note_repo(&dir);
    }
    state.bash_pre.clear();
    let repos = state.repos.clone();
    for repo_str in repos {
        let repo = Path::new(&repo_str);
        if !repo.is_dir() {
            continue;
        }
        let head = rev_parse_head(repo);
        let branch = symbolic_head(repo);
        let mut dirty = BTreeMap::new();
        for rel in porcelain_paths(repo) {
            let abs = normalize_path(&repo.join(&rel));
            let snap = state.snapshot_disk(&sdir, &abs);
            dirty.insert(rel, snap);
        }
        state.bash_pre.insert(
            repo_str,
            PreBashRepo {
                head,
                branch,
                dirty,
            },
        );
    }
    save(&sdir, &state);
}

/// `PostToolUse` on `Bash`: diff known repos against the `pre_bash` snapshot and record
/// any files whose on-disk content changed during the command.
pub fn post_bash(id: &str) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    if !state.open || state.bash_pre.is_empty() {
        return;
    }
    let bash_pre = std::mem::take(&mut state.bash_pre);
    for (repo_str, pre) in bash_pre {
        let repo = Path::new(&repo_str);
        if !repo.is_dir() {
            continue;
        }
        let mut candidates: BTreeSet<String> = pre.dirty.keys().cloned().collect();
        candidates.extend(porcelain_paths(repo));
        let post_head = rev_parse_head(repo);
        let post_branch = symbolic_head(repo);
        let head_moved = post_head != pre.head;
        let branch_switched = post_branch != pre.branch;
        if head_moved {
            candidates.extend(head_change_paths(
                repo,
                pre.head.as_deref(),
                post_head.as_deref(),
            ));
        }
        if candidates.is_empty() {
            continue;
        }
        // Batch-read pre-Bash HEAD blobs for candidates that weren't dirty beforehand.
        let from_head: Vec<&str> = candidates
            .iter()
            .filter(|p| !pre.dirty.contains_key(p.as_str()))
            .map(String::as_str)
            .collect();
        let head_files = match pre.head.as_deref() {
            Some(h) if !from_head.is_empty() => read_commit_files(repo, h, &from_head),
            _ => HashMap::new(),
        };
        // If Bash switched branches, reset, rebased, or merged outside commits, files
        // that were clean beforehand and now match the new HEAD came from git history,
        // not from the agent editing them.
        let outside_move = head_moved
            && (branch_switched
                || is_outside_head_move(repo, pre.head.as_deref(), post_head.as_deref()));
        let post_head_files = match post_head.as_deref() {
            Some(h) if outside_move && !from_head.is_empty() => {
                read_commit_files(repo, h, &from_head)
            }
            _ => HashMap::new(),
        };
        for rel in candidates {
            let abs = normalize_path(&repo.join(&rel));
            let key = path_key(&abs);
            let pre_file: Option<(Mode, Vec<u8>)> = if let Some(b) = pre.dirty.get(&rel) {
                if b.existed {
                    let mode = Mode::parse(&b.mode).unwrap_or(Mode::Regular);
                    Some((mode, read_blob(&sdir, b)))
                } else {
                    None
                }
            } else {
                head_files.get(&rel).cloned()
            };
            let now_file = read_disk_file(&abs);
            if now_file == pre_file {
                continue;
            }
            if outside_move
                && !pre.dirty.contains_key(&rel)
                && now_file == post_head_files.get(&rel).cloned()
            {
                continue;
            }
            if !state.files.contains_key(&key) {
                let baseline = if let Some(b) = pre.dirty.get(&rel) {
                    b.clone()
                } else if let Some((mode, bytes)) = pre_file {
                    let blob = state.alloc_blob(&sdir, &bytes).ok();
                    FileBaseline {
                        existed: true,
                        blob,
                        mode: mode.as_str().to_owned(),
                    }
                } else {
                    FileBaseline {
                        existed: false,
                        blob: None,
                        mode: Mode::Regular.as_str().to_owned(),
                    }
                };
                state.files.insert(key.clone(), baseline);
            }
            state.committable.insert(key.clone());
            state.turn_touched.insert(key);
        }
    }
    gc_blobs(&sdir, &state);
    save(&sdir, &state);
}

/// `SessionEnd`: mark the session as ended so `verdict --session` knows to resume it.
pub fn session_end(id: &str) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    state.ended = true;
    save(&sdir, &state);
}

/// Remove a tracked session directory from verdict's local store without touching
/// any repository files or git history.
pub fn remove(id: &str) -> bool {
    let Some(sdir) = session_dir(id) else {
        return false;
    };
    std::fs::remove_dir_all(sdir).is_ok()
}

/// Record the result of a `Stop` hook turn (whether the agent was blocked, what was
/// asked, and optionally the transcript end offset when the turn had changes).
pub fn finish_stop(id: &str, blocked: bool, asked: Option<Vec<Asked>>, turn_to: Option<u64>) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    if turn_to.is_some() {
        state.turn_to = turn_to;
    }
    state.turn_touched.clear();
    state.bash_pre.clear();
    state.gate_bounces = 0;
    state.open = blocked;
    if let Some(a) = asked {
        state.asked = a;
    }
    gc_blobs(&sdir, &state);
    save(&sdir, &state);
}

/// Record that the pre-stop gate bounced the agent back for this turn, keeping
/// `open` and `turn_touched` intact so the next `Stop` reviews the same files.
pub fn record_gate_bounce(id: &str) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    state.gate_bounces = state.gate_bounces.saturating_add(1);
    state.open = true;
    save(&sdir, &state);
}

/// Update `asked` after a manual `verdict --session` review submits feedback.
pub fn set_asked(id: &str, asked: Vec<Asked>) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    state.asked = asked;
    save(&sdir, &state);
}

// ---------------------------------------------------------------- diff loading & approvals

/// Build the `FileDiff`s for session `id`, returning `(review_root, files)`.
///
/// When `only_turn` is true (`Stop` hook), only files in `state.turn_touched` are
/// included; when false (`verdict --session`), all unapproved files in `state.files`
/// are included. When `only_display` is `Some`, restricts to those display paths.
pub fn load_diffs(
    id: &str,
    only_turn: bool,
    only_display: Option<&HashSet<String>>,
) -> Option<(PathBuf, Vec<FileDiff>)> {
    let sdir = session_dir(id)?;
    let state = load(id)?;
    let mut keys: Vec<String> = state
        .files
        .keys()
        .filter(|k| !only_turn || state.turn_touched.contains(*k))
        .filter(|k| git_root_for(Path::new(k)).is_some())
        .cloned()
        .collect();
    if keys.is_empty() {
        return None;
    }
    keys.sort();

    let (review_root, display_for) = compute_display_paths(&keys, state.cwd.as_deref());
    let mut display_map = state.display_map.clone();
    let mut diffs = Vec::new();
    for key in &keys {
        let Some(display) = display_for.get(key) else {
            continue;
        };
        if only_display.is_some_and(|o| !o.contains(display)) {
            continue;
        }
        display_map.insert(display.clone(), key.clone());
        let Some(base) = state.files.get(key) else {
            continue;
        };
        let old_bytes = read_blob(&sdir, base);
        let disk = read_disk_file(Path::new(key));
        let (status, new_bytes, mode, old_mode) = match (base.existed, disk) {
            (false, None) => continue,
            (false, Some((m, bytes))) => (Status::Untracked, Some(bytes), m, None),
            (true, None) => {
                let om = Mode::parse(&base.mode).unwrap_or(Mode::Regular);
                (Status::Deleted, None, om, Some(om))
            }
            (true, Some((m, bytes))) => {
                let om = Mode::parse(&base.mode).unwrap_or(Mode::Regular);
                (Status::Modified, Some(bytes), m, Some(om))
            }
        };
        if let Some(fd) = diff::build_file(Versions {
            path: display.clone(),
            old_path: None,
            status,
            mode,
            old_mode,
            old: old_bytes,
            new: new_bytes,
        }) {
            diffs.push(fd);
        }
    }
    if display_map != state.display_map {
        let _lock = lock_session(&sdir);
        if let Some(mut latest) = load(id) {
            latest.display_map.extend(display_map);
            save(&sdir, &latest);
        }
    }
    let mut diffs = diff::pair_renames(diffs);
    diffs.sort_by(|a, b| a.path.cmp(&b.path));
    Some((review_root, diffs))
}

/// Apply the reviewer's hunk approvals to session `id`'s baselines.
pub fn apply_approvals(id: &str, files: &[FileDiff]) -> Result<(), String> {
    let Some(sdir) = session_dir(id) else {
        return Ok(());
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return Ok(());
    };
    for f in files {
        let Some(key) = state.display_map.get(&f.path).cloned() else {
            continue;
        };
        if f.all(Decision::Approve) {
            state.files.remove(&key);
            if let Some(old_p) = &f.old_path
                && let Some(old_key) = state.display_map.get(old_p).cloned()
            {
                state.files.remove(&old_key);
            }
            continue;
        }
        for (p, ver) in diff::approved_versions(f) {
            let Some(k) = state.display_map.get(&p).cloned() else {
                continue;
            };
            match ver {
                None => {
                    state.files.remove(&k);
                }
                Some((mode, content)) => {
                    let blob = state
                        .alloc_blob(&sdir, &content)
                        .map_err(|e| format!("saving approved content: {e}"))?;
                    state.files.insert(
                        k,
                        FileBaseline {
                            existed: true,
                            blob: Some(blob),
                            mode: mode.as_str().to_owned(),
                        },
                    );
                }
            }
        }
    }
    gc_blobs(&sdir, &state);
    save(&sdir, &state);
    Ok(())
}

/// Record what a submitted review of session `id` decided about committing.
/// `commit` says the review asked for a commit, and `feedback` that it also asked
/// for changes. A commit with nothing else to do allows `verdict hook --commit`. A
/// commit with changes to make waits for the next review. A review that doesn't
/// ask for a commit takes back an earlier one. The files the review showed count
/// as the session's work either way.
pub fn record_commit(id: &str, files: &[FileDiff], commit: bool, feedback: bool) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let _lock = lock_session(&sdir);
    let Some(mut state) = load(id) else {
        return;
    };
    for p in files
        .iter()
        .flat_map(|f| std::iter::once(&f.path).chain(&f.old_path))
    {
        if let Some(key) = state.display_map.get(p).cloned() {
            state.committable.insert(key);
        }
    }
    state.commit_ok = commit && !feedback;
    state.commit_next = commit && feedback;
    save(&sdir, &state);
}

/// Whether the next review of session `id` starts with a commit asked for.
pub fn commit_next(id: &str) -> bool {
    load(id).is_some_and(|s| s.commit_next)
}

/// The files `verdict hook --commit` commits for session `id`: everything the
/// session changed since its last commit, once a review has asked for one. `Err`
/// says why it can't commit.
pub fn commit_files(id: &str) -> Result<Vec<PathBuf>, String> {
    session_dir(id).ok_or("that isn't a session id")?;
    let state = load(id).ok_or_else(|| format!("no session {id}"))?;
    if !state.commit_ok {
        return Err("the last review of this session didn't ask for a commit \
                    (or the commit was already made)"
            .into());
    }
    Ok(state.committable.into_iter().map(PathBuf::from).collect())
}

/// The commit was made: the permission is used up, and `committed` are no longer
/// work waiting for a commit.
pub fn commit_done(id: &str, committed: &[PathBuf]) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let Some(mut state) = load(id) else {
        return;
    };
    state.commit_ok = false;
    for p in committed {
        state.committable.remove(&path_key(p));
    }
    save(&sdir, &state);
}

/// Choose the review root directory and human-friendly display path for each file.
///
/// When every file belongs to the same git repository, that repository is the root
/// and paths are repo-relative (`src/foo.rs`). When files span multiple repositories
/// or live outside git, paths are shown relative to `cwd` when inside it, else
/// `<repo-name>/<rel>` (when unique), else the normalized path.
fn compute_display_paths(keys: &[String], cwd: Option<&str>) -> (PathBuf, HashMap<String, String>) {
    let mut repos: HashMap<&str, Option<PathBuf>> = HashMap::new();
    let mut distinct_repos: BTreeSet<PathBuf> = BTreeSet::new();
    for k in keys {
        let r = git_root_for(Path::new(k));
        if let Some(ref root) = r {
            distinct_repos.insert(root.clone());
        }
        repos.insert(k.as_str(), r);
    }

    // Single-repo case: all files live inside the same git repo.
    if distinct_repos.len() == 1 && repos.values().all(Option::is_some) {
        let root = distinct_repos.into_iter().next().unwrap();
        let map = keys
            .iter()
            .map(|k| {
                let rel = Path::new(k)
                    .strip_prefix(&root)
                    .map(slash_path)
                    .unwrap_or_else(|_| slash_path(Path::new(k)));
                (k.clone(), rel)
            })
            .collect();
        return (root, map);
    }

    // Multi-repo case: prefix every file with `<repo-name>/<rel>` when basenames
    // are unique so frontend + backend group symmetrically.
    let review_root = cwd
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| distinct_repos.iter().next().cloned())
        .or_else(|| {
            keys.first()
                .and_then(|k| Path::new(k).parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| PathBuf::from("."));

    // Count repo basenames so we only use `<repo-name>/<rel>` when unambiguous.
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for r in &distinct_repos {
        if let Some(name) = r.file_name().and_then(|n| n.to_str()) {
            *name_counts.entry(name.to_owned()).or_insert(0) += 1;
        }
    }

    let mut map = HashMap::new();
    for k in keys {
        let p = Path::new(k);
        let display = if let Some(Some(repo_root)) = repos.get(k.as_str())
            && let Some(name) = repo_root.file_name().and_then(|n| n.to_str())
            && name_counts.get(name) == Some(&1)
            && let Ok(rel) = p.strip_prefix(repo_root)
        {
            format!("{name}/{}", slash_path(rel))
        } else if let Ok(rel) = p.strip_prefix(&review_root) {
            slash_path(rel)
        } else {
            slash_path(p)
        };
        map.insert(k.clone(), display);
    }
    (review_root, map)
}

/// Distinct git repository roots touched by unapproved files in session `id`,
/// falling back to `state.repos` that still exist on disk.
pub fn active_repos(id: &str) -> Vec<PathBuf> {
    let Some(state) = load(id) else {
        return Vec::new();
    };
    let mut set: BTreeSet<PathBuf> = BTreeSet::new();
    for k in state.files.keys() {
        if let Some(root) = git_root_for(Path::new(k)) {
            set.insert(root);
        }
    }
    if set.is_empty() {
        for r in &state.repos {
            let p = PathBuf::from(r);
            if p.is_dir() && git::toplevel(&p).is_some() {
                set.insert(normalize_path(&p));
            }
        }
    }
    set.into_iter().collect()
}

/// Resolve the git repository root and repo-relative path for a `display` path
/// shown in session `id`'s review.
#[cfg(feature = "gui")]
pub fn repo_and_rel_for_display(id: &str, display: &str) -> Option<(PathBuf, String)> {
    let state = load(id)?;
    let abs = PathBuf::from(state.display_map.get(display)?);
    let root = git_root_for(&abs)?;
    let rel = abs.strip_prefix(&root).ok().map(slash_path)?;
    Some((root, rel))
}

fn slash_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

// ---------------------------------------------------------------- lookup & handoff

/// One row for `verdict session --list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry {
    pub id: String,
    pub short_id: String,
    pub summary: String,
    pub files: usize,
}

impl SessionEntry {
    /// Summary with pending file count suffix.
    pub fn display_summary(&self) -> String {
        match self.files {
            0 => format!("{} (no pending changes)", self.summary),
            1 => format!("{} (1 file)", self.summary),
            n => format!("{} ({n} files)", self.summary),
        }
    }
}

/// List all stored sessions, most recently updated first.
pub fn list() -> Vec<SessionEntry> {
    let Ok(entries) = std::fs::read_dir(root_dir()) else {
        return Vec::new();
    };
    let mut rows: Vec<(SystemTime, SessionEntry)> = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        if !path.is_dir() {
            continue;
        }
        let sp = state_path(&path);
        let Ok(text) = std::fs::read_to_string(&sp) else {
            continue;
        };
        let Ok(s) = serde_json::from_str::<SessionState>(&text) else {
            continue;
        };
        let mtime = std::fs::metadata(&sp)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let short_id: String = s.id.chars().take(8).collect();
        let entry = SessionEntry {
            summary: s.summary_text(),
            files: s.files.len(),
            id: s.id,
            short_id,
        };
        rows.push((mtime, entry));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    rows.into_iter().map(|(_, e)| e).collect()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('\u{2026}');
    }
    out
}

/// Find a session by full id or unique prefix (matching most recently updated on tie).
pub fn find(prefix: &str) -> Option<(String, SessionState)> {
    if let Some(s) = load(prefix) {
        return Some((s.id.clone(), s));
    }
    let Ok(entries) = std::fs::read_dir(root_dir()) else {
        return None;
    };
    let mut matches: Vec<(SystemTime, SessionState)> = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(state_path(&path)) else {
            continue;
        };
        let Ok(s) = serde_json::from_str::<SessionState>(&text) else {
            continue;
        };
        if s.id.starts_with(prefix) {
            let mtime = std::fs::metadata(state_path(&path))
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            matches.push((mtime, s));
        }
    }
    matches.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    matches.into_iter().next().map(|(_, s)| (s.id.clone(), s))
}

/// Queue feedback for `id` so its next `UserPromptSubmit` hook delivers it.
pub fn queue_pending(id: &str, text: &str) -> std::io::Result<()> {
    let Some(sdir) = session_dir(id) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid session id",
        ));
    };
    store::write_atomic(&sdir.join("pending.md"), text)
}

/// Take queued feedback for `id`, removing the file.
pub fn take_pending(id: &str) -> Option<String> {
    let sdir = session_dir(id)?;
    let p = sdir.join("pending.md");
    let text = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    (!text.trim().is_empty()).then_some(text)
}

/// Save feedback too long to pass inline, returning its file path.
fn save_feedback_file(id: &str, text: &str) -> Option<PathBuf> {
    let sdir = session_dir(id)?;
    let p = sdir.join("feedback.md");
    store::write_atomic(&p, text).ok()?;
    Some(p)
}

fn pointer(path: &Path) -> String {
    format!(
        "# Code review of your changes\n\n\
         The review is too long to pass inline. Read it from `{}` and act on every \
         item in it.\n",
        path.display()
    )
}

fn bound(id: &str, text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    match save_feedback_file(id, text) {
        Some(p) => pointer(&p),
        None => text.to_owned(),
    }
}

/// Deliver feedback to a session reviewed via `verdict --session <id>`.
pub fn deliver(state: &SessionState, feedback: &str, terminal: &[String]) -> String {
    let id = &state.id;
    let label = state.label();
    if state.ended {
        let dir = state
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."));
        let msg = bound(id, feedback, ARG_MAX);
        let resume = state.agent().resume_command(id, &msg);
        if let Some(argv) = resume.as_deref().filter(|a| !a.is_empty()) {
            if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                let status = std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .current_dir(&dir)
                    .status();
                if status.is_ok() {
                    return format!("resumed session {label}");
                }
            } else if !terminal.is_empty() {
                let mut cmd = std::process::Command::new(&terminal[0]);
                cmd.args(&terminal[1..]).args(argv).current_dir(&dir);
                if cmd.spawn().is_ok() {
                    return format!("resumed session {label} in a new terminal");
                }
            }
        }
    }
    let msg = bound(id, feedback, HOOK_MAX);
    match queue_pending(id, &msg) {
        Ok(()) => format!("queued feedback for session {label} (delivered on its next prompt)"),
        Err(e) => format!("could not queue feedback for session {label}: {e}"),
    }
}

// ---------------------------------------------------------------- git helpers for Bash tracking

/// Extract existing directories referenced by path-like tokens in a shell `command`
/// (e.g. `cd ../other`, `git -C /path/to/repo`, `sed -i ... /path/to/repo/file.rs`).
fn dirs_in_command(cwd: &Path, command: &str) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    for raw in command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>'))
    {
        let tok = raw.trim_matches(|c| matches!(c, '\'' | '"' | '`' | ','));
        // Handle `--flag=/path/to/repo` or `VAR=/path/to/repo`.
        let tok = tok.rsplit_once('=').map_or(tok, |(_, rhs)| rhs);
        let tok = tok.trim_matches(|c| matches!(c, '\'' | '"'));
        if tok.is_empty()
            || tok.starts_with('-')
            || tok.contains("://")
            || (!tok.contains('/') && !tok.contains('\\') && tok != "..")
        {
            continue;
        }
        let candidate = if let Some(rest) = tok.strip_prefix("~/") {
            match &home {
                Some(h) => h.join(rest),
                None => continue,
            }
        } else {
            let p = Path::new(tok);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        };
        let dir = if candidate.is_dir() {
            Some(candidate)
        } else {
            candidate
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_path_buf)
        };
        if let Some(d) = dir {
            let norm = normalize_path(&d);
            if seen.insert(norm.clone()) {
                dirs.push(norm);
            }
        }
    }
    dirs
}

fn rev_parse_head(repo: &Path) -> Option<String> {
    let out = git::run(repo, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok()?;
    let s = String::from_utf8_lossy(&out).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn symbolic_head(repo: &Path) -> Option<String> {
    let out = git::run(repo, &["symbolic-ref", "--quiet", "HEAD"]).ok()?;
    let s = String::from_utf8_lossy(&out).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// Repo-relative paths that are currently modified, staged, deleted, or untracked.
fn porcelain_paths(repo: &Path) -> Vec<String> {
    let Ok(out) = git::run(
        repo,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    ) else {
        return Vec::new();
    };
    let mut fields = out.split(|b| *b == 0);
    let mut paths = Vec::new();
    while let Some(entry) = fields.next() {
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[..2];
        let p = String::from_utf8_lossy(&entry[3..]).into_owned();
        paths.push(p);
        // Renames/copies in porcelain -z emit a second NUL-terminated original path.
        if (xy[0] == b'R' || xy[0] == b'C' || xy[1] == b'R' || xy[1] == b'C')
            && let Some(orig) = fields.next()
            && !orig.is_empty()
        {
            paths.push(String::from_utf8_lossy(orig).into_owned());
        }
    }
    paths
}

/// Whether HEAD moved via a merge, branch switch, reset, or rebase (rather than a
/// normal single-parent commit descending from `old_head`).
fn is_outside_head_move(repo: &Path, old_head: Option<&str>, new_head: Option<&str>) -> bool {
    let Some(new_h) = new_head else {
        return true;
    };
    // Merge commit (2+ parents): rev-list --parents prints `<commit> <p1> <p2>...`.
    if let Ok(out) = git::run(repo, &["rev-list", "--parents", "-n", "1", new_h])
        && String::from_utf8_lossy(&out).split_whitespace().count() >= 3
    {
        return true;
    }
    match old_head {
        Some(old_h) => git::run(repo, &["merge-base", "--is-ancestor", old_h, new_h]).is_err(),
        None => false,
    }
}

/// Repo-relative paths whose committed content differed between `old_head` and `new_head`.
fn head_change_paths(repo: &Path, old_head: Option<&str>, new_head: Option<&str>) -> Vec<String> {
    let out = match (old_head, new_head) {
        (Some(a), Some(b)) => git::run(repo, &["diff", "--name-only", "-z", a, b]).ok(),
        (None, Some(b)) => git::run(repo, &["ls-tree", "-r", "--name-only", "-z", b]).ok(),
        (Some(a), None) => git::run(repo, &["ls-tree", "-r", "--name-only", "-z", a]).ok(),
        (None, None) => None,
    };
    let Some(out) = out else {
        return Vec::new();
    };
    out.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Batch-read `(Mode, bytes)` for `paths` as they existed in `commit`.
fn read_commit_files(
    repo: &Path,
    commit: &str,
    paths: &[&str],
) -> HashMap<String, (Mode, Vec<u8>)> {
    let Ok(items) = git::items(repo, Rev::Tree(commit), paths) else {
        return HashMap::new();
    };
    let mut ordered: Vec<(String, Mode, String)> = Vec::new();
    for (p, item) in items {
        if item.mode.is_blob() {
            ordered.push((p, item.mode, item.oid));
        }
    }
    if ordered.is_empty() {
        return HashMap::new();
    }
    let oids: Vec<&str> = ordered.iter().map(|(_, _, o)| o.as_str()).collect();
    let Ok(blobs) = git::blobs(repo, &oids) else {
        return HashMap::new();
    };
    ordered
        .into_iter()
        .zip(blobs)
        .map(|((p, mode, _), bytes)| (p, (mode, bytes)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;

    #[test]
    fn normalize_resolves_nonexistent_file() {
        let dir = testutil::temp_dir("hook-norm");
        let p = normalize_path(&dir.join("sub/new.txt"));
        assert!(p.is_absolute());
        assert!(p.ends_with(Path::new("sub").join("new.txt")));
        assert!(!p.to_string_lossy().starts_with(r"\\?\"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_root_for_ignores_non_git_and_dot_git_paths() {
        let non_git = testutil::temp_dir("hook-nongit");
        let outside = normalize_path(&non_git.join("memory.md"));
        assert_eq!(git_root_for(&outside), None);

        let repo = testutil::temp_dir("hook-git");
        testutil::git(&repo, &["init", "-q"]);
        let inside = normalize_path(&repo.join("src/new_file.rs"));
        assert_eq!(git_root_for(&inside), Some(normalize_path(&repo)));

        let dot_git = normalize_path(&repo.join(".git/config"));
        assert_eq!(git_root_for(&dot_git), None);

        let _ = std::fs::remove_dir_all(&non_git);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn compute_display_paths_prefixes_both_repos_symmetrically() {
        let base = testutil::temp_dir("hook-multi");
        let front = base.join("frontend");
        let back = base.join("backend");
        std::fs::create_dir_all(&front).unwrap();
        std::fs::create_dir_all(&back).unwrap();
        testutil::git(&front, &["init", "-q"]);
        testutil::git(&back, &["init", "-q"]);

        let f1 = path_key(&normalize_path(&front.join("src/App.tsx")));
        let f2 = path_key(&normalize_path(&back.join("src/main.rs")));
        let (_, map) = compute_display_paths(&[f1.clone(), f2.clone()], Some(&path_key(&front)));
        assert_eq!(
            map.get(&f1).map(String::as_str),
            Some("frontend/src/App.tsx")
        );
        assert_eq!(
            map.get(&f2).map(String::as_str),
            Some("backend/src/main.rs")
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
