// SPDX-License-Identifier: GPL-3.0-or-later
//! Global per-session state for `approbo hook` and `approbo session`.
//!
//! Hook reviews are completely separate from manual `approbo` and `.git/approbo/approved.json`.
//! Each agent session has its own directory under `<config_dir>/sessions/<id>/`:
//!
//! - `state.json`: metadata, known repos, and the pre-edit baseline of every file the
//!   agent has changed and the reviewer hasn't approved yet;
//! - `blobs/<n>`: raw pre-edit bytes (or approved mixed bytes after partial approval);
//! - `pending.md`: feedback queued for the next `UserPromptSubmit` when a session is
//!   reviewed later via `approbo session <id>` while still running;
//! - `feedback.md`: long feedback written to disk when it won't fit inline.
//!
//! Because pre-edit bytes are captured on `PreToolUse` (for `Edit|Write|MultiEdit|NotebookEdit`)
//! and around `Bash` commands (on `PreToolUse`/`PostToolUse`), commits, amends, staging,
//! and edits in repositories other than the starting `cwd` are all tracked reliably.

use crate::agents::{self, Agent};
use crate::diff::{self, Decision, FileDiff, Versions};
use crate::followup::{Asked, Resolution};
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
    /// sessions recorded before approbo knew more than one agent: Claude Code's.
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
    /// The id the next review's first feedback item gets, so an id is never
    /// reused within a session (0 in sessions recorded before items had ids).
    #[serde(default)]
    pub next_ask: u32,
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
    /// Number of active `Bash` tool calls (`PreToolUse` minus `PostToolUse`).
    #[serde(default)]
    pub bash_active: usize,
    /// Display path (from the last opened review) -> normalized abs path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub display_map: BTreeMap<String, String>,
    /// Normalized abs paths this session changed since its last
    /// `approbo hook --commit`: what that command commits.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub committable: BTreeSet<String>,
    /// The last review asked for a commit with nothing else to do, so
    /// `approbo hook --commit` may commit `committable`. A later review that doesn't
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
    /// Replace the last review's items with `asked`, keep their ids from being
    /// handed out again, and record what each item's file holds now, so the next
    /// review can tell whether the agent changed it.
    pub fn set_asked(&mut self, mut asked: Vec<Asked>) {
        if let Some(max) = asked.iter().map(|a| a.id).max() {
            self.next_ask = self.next_ask.max(max + 1);
        }
        for a in &mut asked {
            a.changed = None;
            a.seen = self.file_key(&a.path).map(|key| crate::followup::Seen {
                hash: crate::followup::fingerprint_file(Path::new(&key)),
                key,
            });
        }
        self.asked = asked;
    }

    /// The last review's items, each marked with whether its file changed since.
    pub fn prior(&self) -> Vec<Asked> {
        let mut v = self.asked.clone();
        for a in &mut v {
            a.mark_changed();
        }
        v
    }

    /// The absolute path of `display`, a path as the session's review names it.
    fn file_key(&self, display: &str) -> Option<String> {
        if display.is_empty() {
            return None;
        }
        if let Some(k) = self.display_map.get(display) {
            return Some(k.clone());
        }
        let cwd = PathBuf::from(self.cwd.as_deref()?);
        let root = git::toplevel(&cwd).unwrap_or(cwd);
        Some(path_key(&normalize_path(&root.join(display))))
    }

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
        self.note_repo_with_home(dir, normalized_home().as_deref());
    }

    fn note_repo_with_home(&mut self, dir: &Path, home: Option<&Path>) {
        if is_ignored_path_with_home(&normalize_path(dir), home) {
            return;
        }
        if let Some(root) = git::toplevel(dir) {
            let norm_root = normalize_path(&root);
            if is_ignored_path_with_home(&norm_root, home) {
                return;
            }
            let key = path_key(&norm_root);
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

    fn snapshot_disk(
        &mut self,
        sdir: &Path,
        abs: &Path,
        exec_bit: bool,
        stored: Option<&[u8]>,
    ) -> FileBaseline {
        match read_disk_file(abs, None, exec_bit, stored) {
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

fn session_dir_in(root: &Path, id: &str) -> Option<PathBuf> {
    Some(root.join(session::safe_id(id)?))
}

fn session_dir(id: &str) -> Option<PathBuf> {
    session_dir_in(&root_dir(), id)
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

fn load_in(sdir: &Path) -> Option<SessionState> {
    let text = std::fs::read_to_string(state_path(sdir)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Load a session's state, if it exists.
pub fn load(id: &str) -> Option<SessionState> {
    load_in(&session_dir(id)?)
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
    loop {
        match file.lock() {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    Some(file)
}

/// Like [`lock_session`], but returns `None` without creating `sdir` when no
/// session state exists yet.
fn lock_existing_session(sdir: &Path) -> Option<std::fs::File> {
    if !state_path(sdir).exists() {
        return None;
    }
    lock_session(sdir)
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

/// Normalize a working-tree file path without dereferencing a symlink at the
/// final component. Canonicalizes the parent directory (resolving symlinks and
/// `..` in ancestors) and appends the final filename as-is so symlinks stay
/// symlinks when inspected with `symlink_metadata`.
pub fn normalize_file_path(path: &Path) -> PathBuf {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        return normalize_path(parent).join(name);
    }
    normalize_path(path)
}

fn path_key(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Returns true if `path` exists as a regular file (not a directory or symlink).
fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir() && !m.file_type().is_symlink())
}

/// Working-tree files among `paths` whose git-stored form differs from disk bytes
/// (e.g. `core.autocrlf`, `eol` attributes, or clean filters), mapped to their stored bytes.
fn stored_forms(repo: &Path, paths: &[&str]) -> HashMap<String, Vec<u8>> {
    if paths.is_empty() {
        return HashMap::new();
    }
    let Ok((raw, stored)) = git::hash_files_both(repo, paths) else {
        return HashMap::new();
    };
    let (converted, oids): (Vec<&str>, Vec<&str>) = paths
        .iter()
        .zip(raw.iter().zip(&stored))
        .filter(|(_, (r, s))| r != s)
        .map(|(p, (_, s))| (*p, s.as_str()))
        .unzip();
    if converted.is_empty() {
        return HashMap::new();
    }
    let Ok(blobs) = git::blobs(repo, &oids) else {
        return HashMap::new();
    };
    converted.into_iter().map(String::from).zip(blobs).collect()
}

/// Read a regular file or symlink from disk. Returns `None` for missing paths or directories.
/// When `stored` is provided for a regular file, uses those normalized git-stored bytes.
fn read_disk_file(
    path: &Path,
    tracked: Option<Mode>,
    exec_bit: bool,
    stored: Option<&[u8]>,
) -> Option<(Mode, Vec<u8>)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_dir() {
        return None;
    }
    if meta.file_type().is_symlink() {
        let bytes = git::link_target(path)?;
        return Some((Mode::Symlink, bytes));
    }
    let bytes = match stored {
        Some(b) => b.to_vec(),
        None => std::fs::read(path).ok()?,
    };
    let mode = git::worktree_mode(&meta, tracked, exec_bit);
    Some((mode, bytes))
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

fn session_mtime(path: &Path, entry: &std::fs::DirEntry) -> Option<SystemTime> {
    let state_mtime = std::fs::metadata(state_path(path))
        .and_then(|m| m.modified())
        .ok();
    let pending_mtime = std::fs::metadata(path.join("pending.md"))
        .and_then(|m| m.modified())
        .ok();
    match (state_mtime, pending_mtime) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
    .or_else(|| entry.metadata().and_then(|m| m.modified()).ok())
}

fn is_expired(mtime: Option<SystemTime>, now: SystemTime) -> bool {
    mtime.is_some_and(|t| now.duration_since(t).is_ok_and(|d| d > MAX_AGE))
}

/// Remove session directories in `active_sdir`'s parent older than [`MAX_AGE`],
/// skipping `active_sdir` itself, sessions with recent `pending.md`, or locked sessions.
fn prune_old_sessions(active_sdir: &Path) {
    let Some(sessions_root) = active_sdir.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(sessions_root) else {
        return;
    };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let path = e.path();
        if path == active_sdir || !path.is_dir() {
            continue;
        }
        if !is_expired(session_mtime(&path, &e), now) {
            continue;
        }
        let lock_path = path.join("state.lock");
        let Ok(lock_file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
        else {
            continue;
        };
        if lock_file.try_lock().is_err() {
            continue;
        }
        if !is_expired(session_mtime(&path, &e), SystemTime::now()) {
            continue;
        }
        #[cfg(windows)]
        drop(lock_file);
        let _ = std::fs::remove_dir_all(&path);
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
    prompt_submit_in(&root_dir(), id, agent, cwd, transcript, prompt)
}

fn prompt_submit_in(
    root: &Path,
    id: &str,
    agent: &str,
    cwd: &Path,
    transcript: Option<&str>,
    prompt: &str,
) -> Option<String> {
    let sdir = session_dir_in(root, id)?;
    let _lock = lock_session(&sdir);
    prune_old_sessions(&sdir);
    let mut state = load_in(&sdir).unwrap_or_else(|| SessionState {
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
        state.bash_active = 0;
        gc_blobs(&sdir, &state);
    }
    let queued = take_pending_in(&sdir);
    let fresh = !continuing && queued.is_none() && !turn::is_review_text(prompt);
    if fresh {
        state.asked.clear();
    }
    save(&sdir, &state);
    queued
}

fn normalized_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .map(|h| normalize_path(&h))
}

/// Returns true if `abs` lives inside a `.git` metadata directory or a known
/// agent home-state directory (`~/.gemini`, `~/.claude`, `~/.codex`, `~/.antigravity`).
fn is_ignored_path_with_home(abs: &Path, home: Option<&Path>) -> bool {
    if abs
        .components()
        .any(|c| c.as_os_str() == std::ffi::OsStr::new(".git"))
    {
        return true;
    }
    if let Some(home) = home {
        for dir in [".gemini", ".claude", ".codex", ".antigravity"] {
            if abs.starts_with(home.join(dir)) {
                return true;
            }
        }
    }
    false
}

/// Per-call cache for `git::toplevel` and `$HOME` normalization so batch
/// operations (`load_diffs`, `active_repos`) don't spawn a `git` subprocess per file.
struct GitRootCache {
    home: Option<PathBuf>,
    dirs: HashMap<PathBuf, Option<PathBuf>>,
}

impl GitRootCache {
    fn new() -> Self {
        Self {
            home: normalized_home(),
            dirs: HashMap::new(),
        }
    }

    fn root_for(&mut self, abs: &Path) -> Option<PathBuf> {
        if is_ignored_path_with_home(abs, self.home.as_deref()) {
            return None;
        }
        let dir = abs.ancestors().skip(1).find(|d| d.is_dir())?;
        let root = if let Some(cached) = self.dirs.get(dir) {
            cached.clone()?
        } else {
            let resolved = git::toplevel(dir).map(|r| normalize_path(&r));
            self.dirs.insert(dir.to_path_buf(), resolved.clone());
            resolved?
        };
        if abs.starts_with(&root) {
            Some(root)
        } else {
            None
        }
    }
}

/// Resolve the normalized git repository root containing `abs`, or `None` when
/// `abs` is outside any git repository or inside an ignored path (such as `.git`
/// or agent memory/state directories).
pub fn git_root_for(abs: &Path) -> Option<PathBuf> {
    if is_ignored_path_with_home(abs, normalized_home().as_deref()) {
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
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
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
    let abs = normalize_file_path(&joined);
    let Some(root) = git_root_for(&abs) else {
        return;
    };
    let root_key = path_key(&root);
    if !state.repos.contains(&root_key) {
        state.repos.push(root_key);
    }
    let key = path_key(&abs);
    if !state.files.contains_key(&key) {
        let exec_bit = git::tracks_exec_bit(&root);
        let rel = abs.strip_prefix(&root).ok().map(slash_path);
        let stored = rel
            .as_deref()
            .filter(|_| is_regular_file(&abs))
            .map(|r| stored_forms(&root, &[r]))
            .unwrap_or_default();
        let stored_bytes = rel
            .as_deref()
            .and_then(|r| stored.get(r).map(Vec::as_slice));
        let base = state.snapshot_disk(&sdir, &abs, exec_bit, stored_bytes);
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
    pre_bash_with_home(id, cwd, command, normalized_home().as_deref());
}

fn pre_bash_with_home(id: &str, cwd: &Path, command: &str, home: Option<&Path>) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
    let Some(mut state) = load(id) else {
        return;
    };
    if !state.open {
        return;
    }
    state.note_repo_with_home(cwd, home);
    for dir in dirs_in_command(cwd, command) {
        state.note_repo_with_home(&dir, home);
    }
    if state.bash_active == 0 {
        state.bash_pre.clear();
    }
    state.bash_active = state.bash_active.saturating_add(1);
    let repos = state.repos.clone();
    for repo_str in repos {
        if state.bash_pre.contains_key(&repo_str) {
            continue;
        }
        let repo = Path::new(&repo_str);
        if !repo.is_dir() {
            continue;
        }
        let exec_bit = git::tracks_exec_bit(repo);
        let head = rev_parse_head(repo);
        let branch = symbolic_head(repo);
        let dirty_rels: Vec<String> = porcelain_paths(repo)
            .into_iter()
            .filter(|rel| !is_ignored_path_with_home(&normalize_file_path(&repo.join(rel)), home))
            .collect();
        let regular: Vec<&str> = dirty_rels
            .iter()
            .map(String::as_str)
            .filter(|rel| is_regular_file(&repo.join(rel)))
            .collect();
        let mut stored = stored_forms(repo, &regular);
        let mut dirty = BTreeMap::new();
        for rel in dirty_rels {
            let abs = normalize_file_path(&repo.join(&rel));
            let snap = state.snapshot_disk(&sdir, &abs, exec_bit, stored.remove(&rel).as_deref());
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
    post_bash_with_home(id, normalized_home().as_deref());
}

fn post_bash_with_home(id: &str, home: Option<&Path>) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
    let Some(mut state) = load(id) else {
        return;
    };
    if !state.open || (state.bash_active == 0 && state.bash_pre.is_empty()) {
        return;
    }
    state.bash_active = state.bash_active.saturating_sub(1);
    let bash_pre = if state.bash_active == 0 {
        std::mem::take(&mut state.bash_pre)
    } else {
        state.bash_pre.clone()
    };
    for (repo_str, pre) in bash_pre {
        let repo = Path::new(&repo_str);
        if !repo.is_dir() {
            continue;
        }
        let exec_bit = git::tracks_exec_bit(repo);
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
        candidates.retain(|rel| {
            let abs = normalize_file_path(&repo.join(rel));
            !is_ignored_path_with_home(&abs, home)
        });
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
        let on_disk: Vec<&str> = candidates
            .iter()
            .map(String::as_str)
            .filter(|rel| is_regular_file(&repo.join(rel)))
            .collect();
        let stored = stored_forms(repo, &on_disk);
        for rel in candidates {
            let abs = normalize_file_path(&repo.join(&rel));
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
            let tracked = pre_file.as_ref().map(|(m, _)| *m);
            let stored_bytes = stored.get(&rel).map(Vec::as_slice);
            let now_file = read_disk_file(&abs, tracked, exec_bit, stored_bytes);
            if now_file == pre_file {
                continue;
            }
            if outside_move && !pre.dirty.contains_key(&rel) {
                let post_tracked = post_head_files.get(&rel).map(|(m, _)| *m);
                let now_for_post = if !exec_bit && post_tracked != tracked {
                    read_disk_file(&abs, post_tracked, exec_bit, stored_bytes)
                } else {
                    now_file.clone()
                };
                if now_for_post == post_head_files.get(&rel).cloned() {
                    continue;
                }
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

/// `SessionEnd`: mark the session as ended so `approbo --session` knows to resume it.
pub fn session_end(id: &str) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
    let Some(mut state) = load(id) else {
        return;
    };
    state.ended = true;
    save(&sdir, &state);
}

/// Remove a tracked session directory from approbo's local store without touching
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
    finish_stop_in(&root_dir(), id, blocked, asked, turn_to);
}

fn finish_stop_in(
    root: &Path,
    id: &str,
    blocked: bool,
    asked: Option<Vec<Asked>>,
    turn_to: Option<u64>,
) {
    let Some(sdir) = session_dir_in(root, id) else {
        return;
    };
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
    let Some(mut state) = load_in(&sdir) else {
        return;
    };
    if turn_to.is_some() {
        state.turn_to = turn_to;
    }
    state.turn_touched.clear();
    state.bash_pre.clear();
    state.bash_active = 0;
    state.gate_bounces = 0;
    state.open = blocked;
    if let Some(a) = asked {
        state.set_asked(a);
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
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
    let Some(mut state) = load(id) else {
        return;
    };
    state.gate_bounces = state.gate_bounces.saturating_add(1);
    state.open = true;
    save(&sdir, &state);
}

/// Update `asked` after a manual `approbo --session` review submits feedback.
pub fn set_asked(id: &str, asked: Vec<Asked>) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
    let Some(mut state) = load(id) else {
        return;
    };
    state.set_asked(asked);
    save(&sdir, &state);
}

/// Record the agent's reply to item `ask` of session `id`'s last review. Returns
/// the item as it is now.
pub fn resolve(id: &str, ask: u32, resolution: Resolution) -> Result<Asked, String> {
    let sdir = session_dir(id).ok_or_else(|| format!("no session {id}"))?;
    let _lock = lock_existing_session(&sdir).ok_or_else(|| format!("no session {id}"))?;
    let mut state = load(id).ok_or_else(|| format!("no session {id}"))?;
    let Some(a) = state.asked.iter_mut().find(|a| a.id == ask) else {
        return Err(missing_ask(ask, &state.asked));
    };
    a.resolution = Some(resolution);
    let out = a.clone();
    save(&sdir, &state);
    Ok(out)
}

fn missing_ask(ask: u32, asked: &[Asked]) -> String {
    let ids: Vec<String> = asked.iter().filter_map(Asked::tag).collect();
    let tag = crate::followup::tag(ask);
    if ids.is_empty() {
        format!("{tag} isn't open: the last review left nothing to resolve")
    } else {
        format!(
            "{tag} isn't open: the last review's items are {}",
            ids.join(", ")
        )
    }
}

// ---------------------------------------------------------------- diff loading & approvals

/// Build the `FileDiff`s for session `id`, returning `(review_root, files)`.
///
/// When `only_turn` is true (`Stop` hook), only files in `state.turn_touched` are
/// included; when false (`approbo --session`), all unapproved files in `state.files`
/// are included. When `only_display` is `Some`, restricts to those display paths.
pub fn load_diffs(
    id: &str,
    only_turn: bool,
    only_display: Option<&HashSet<String>>,
) -> Option<(PathBuf, Vec<FileDiff>)> {
    let sdir = session_dir(id)?;
    let _lock = lock_existing_session(&sdir)?;
    let mut state = load(id)?;

    let mut root_cache = GitRootCache::new();
    let mut all_keys: Vec<String> = Vec::new();
    let mut roots: HashMap<String, PathBuf> = HashMap::new();
    for k in state.files.keys() {
        if let Some(root) = root_cache.root_for(Path::new(k)) {
            roots.insert(k.clone(), root);
            all_keys.push(k.clone());
        }
    }
    all_keys.sort();

    // Each repository's `.approboignore` leaves its files out of the review.
    let mut ignores: HashMap<PathBuf, crate::ignore::Ignore> = HashMap::new();
    let mut ignored = |k: &str| {
        let Some(root) = roots.get(k) else {
            return false;
        };
        let Ok(rel) = Path::new(k).strip_prefix(root) else {
            return false;
        };
        ignores
            .entry(root.clone())
            .or_insert_with(|| crate::ignore::Ignore::load(root))
            .ignores(&slash_path(rel))
    };
    let keys: Vec<String> = all_keys
        .iter()
        .filter(|k| (!only_turn || state.turn_touched.contains(*k)) && !ignored(k))
        .cloned()
        .collect();
    if keys.is_empty() {
        return None;
    }

    // Compute display paths against the session's full set of active repos so
    // `only_turn = true` and `only_turn = false` always produce identical names.
    let (review_root, display_for) =
        compute_display_paths_with_roots(&all_keys, &roots, state.cwd.as_deref());
    let mut by_repo: HashMap<PathBuf, Vec<(String, String)>> = HashMap::new();
    for key in &keys {
        let Some(display) = display_for.get(key) else {
            continue;
        };
        if only_display.is_some_and(|o| !o.contains(display)) {
            continue;
        }
        if let Some(root) = roots.get(key)
            && let Ok(rel) = Path::new(key).strip_prefix(root)
            && is_regular_file(Path::new(key))
        {
            by_repo
                .entry(root.clone())
                .or_default()
                .push((key.clone(), slash_path(rel)));
        }
    }
    let mut stored_by_key: HashMap<String, Vec<u8>> = HashMap::new();
    for (root, pairs) in by_repo {
        let rels: Vec<&str> = pairs.iter().map(|(_, r)| r.as_str()).collect();
        let mut stored = stored_forms(&root, &rels);
        for (key, rel) in pairs {
            if let Some(bytes) = stored.remove(&rel) {
                stored_by_key.insert(key, bytes);
            }
        }
    }
    let mut diffs = Vec::new();
    let mut pruned: Vec<String> = Vec::new();
    for key in &keys {
        let Some(display) = display_for.get(key) else {
            continue;
        };
        if only_display.is_some_and(|o| !o.contains(display)) {
            continue;
        }
        let Some(base) = state.files.get(key) else {
            continue;
        };
        let old_bytes = read_blob(&sdir, base);
        let exec_bit = roots.get(key).is_some_and(|r| git::tracks_exec_bit(r));
        let tracked = base
            .existed
            .then(|| Mode::parse(&base.mode).unwrap_or(Mode::Regular));
        let disk = read_disk_file(
            Path::new(key),
            tracked,
            exec_bit,
            stored_by_key.get(key).map(Vec::as_slice),
        );
        let (status, new_bytes, mode, old_mode) = match (base.existed, disk) {
            (false, None) => {
                pruned.push(key.clone());
                continue;
            }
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
        } else {
            pruned.push(key.clone());
        }
    }

    let mut dirty = false;
    if !pruned.is_empty() {
        for key in &pruned {
            state.files.remove(key);
            state.turn_touched.remove(key);
            state.committable.remove(key);
        }
        gc_blobs(&sdir, &state);
        dirty = true;
    }
    let new_display_map: BTreeMap<String, String> = all_keys
        .iter()
        .filter(|k| state.files.contains_key(*k))
        .filter_map(|k| Some((display_for.get(k)?.clone(), k.clone())))
        .collect();
    if new_display_map != state.display_map {
        state.display_map = new_display_map;
        dirty = true;
    }
    if dirty {
        save(&sdir, &state);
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
    let Some(_lock) = lock_existing_session(&sdir) else {
        return Ok(());
    };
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
/// for changes. A commit with nothing else to do allows `approbo hook --commit`. A
/// commit with changes to make waits for the next review. A review that doesn't
/// ask for a commit takes back an earlier one. The files the review showed count
/// as the session's work either way.
pub fn record_commit(id: &str, files: &[FileDiff], commit: bool, feedback: bool) {
    let Some(sdir) = session_dir(id) else {
        return;
    };
    let Some(_lock) = lock_existing_session(&sdir) else {
        return;
    };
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

/// The files `approbo hook --commit` commits for session `id`: everything the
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
    let Some(_lock) = lock_existing_session(&sdir) else {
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
#[cfg(test)]
fn compute_display_paths(keys: &[String], cwd: Option<&str>) -> (PathBuf, HashMap<String, String>) {
    let mut cache = GitRootCache::new();
    let mut roots = HashMap::new();
    for k in keys {
        if let Some(root) = cache.root_for(Path::new(k)) {
            roots.insert(k.clone(), root);
        }
    }
    compute_display_paths_with_roots(keys, &roots, cwd)
}

fn compute_display_paths_with_roots(
    keys: &[String],
    roots: &HashMap<String, PathBuf>,
    cwd: Option<&str>,
) -> (PathBuf, HashMap<String, String>) {
    let mut distinct_repos: BTreeSet<PathBuf> = BTreeSet::new();
    for k in keys {
        if let Some(root) = roots.get(k) {
            distinct_repos.insert(root.clone());
        }
    }

    // Single-repo case: all files live inside the same git repo.
    if distinct_repos.len() == 1 && keys.iter().all(|k| roots.contains_key(k)) {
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
        let display = if let Some(repo_root) = roots.get(k)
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
    let mut cache = GitRootCache::new();
    let mut set: BTreeSet<PathBuf> = BTreeSet::new();
    for k in state.files.keys() {
        if let Some(root) = cache.root_for(Path::new(k)) {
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

/// One row for `approbo session --list`.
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
    list_entries(true)
}

/// [`list`] with every `summary` left empty. A summary parses the session's
/// transcript, which is too slow for the inbox's once-a-second scan.
pub fn list_without_summaries() -> Vec<SessionEntry> {
    list_entries(false)
}

fn list_entries(summaries: bool) -> Vec<SessionEntry> {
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
            summary: if summaries {
                s.summary_text()
            } else {
                String::new()
            },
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
    let _lock = lock_session(&sdir);
    store::write_atomic(&sdir.join("pending.md"), text)
}

fn take_pending_in(sdir: &Path) -> Option<String> {
    let p = sdir.join("pending.md");
    let text = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    (!text.trim().is_empty()).then_some(text)
}

/// Take queued feedback for `id`, removing the file.
#[cfg(test)]
pub fn take_pending(id: &str) -> Option<String> {
    let sdir = session_dir(id)?;
    if !sdir.is_dir() {
        return None;
    }
    let _lock = lock_session(&sdir);
    take_pending_in(&sdir)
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

/// Deliver feedback to a session reviewed via `approbo --session <id>`.
pub fn deliver(state: &SessionState, feedback: &str, terminal: &[String]) -> String {
    let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    deliver_with(state, feedback, terminal, is_tty, None)
}

fn deliver_with(
    state: &SessionState,
    feedback: &str,
    terminal: &[String],
    is_tty: bool,
    resume_override: Option<Vec<String>>,
) -> String {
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
        let resume = resume_override.or_else(|| state.agent().resume_command(id, &msg));
        if let Some(argv) = resume.as_deref().filter(|a| !a.is_empty()) {
            if is_tty {
                let status = std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .current_dir(&dir)
                    .status();
                if status.is_ok_and(|s| s.success()) {
                    return format!("resumed session {label}");
                }
            } else if !terminal.is_empty() {
                let mut cmd = std::process::Command::new(&terminal[0]);
                cmd.args(&terminal[1..]).args(argv).current_dir(&dir);
                if let Ok(mut child) = cmd.spawn() {
                    let _ = std::thread::Builder::new()
                        .name("approbo-reap-terminal".into())
                        .spawn(move || {
                            let _ = child.wait();
                        });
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

    fn unique_session_id(prefix: &str) -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("test-{prefix}-{}-{n}", std::process::id())
    }

    #[test]
    fn concurrent_pre_edit_and_commit_done_do_not_lose_updates_or_collide_blobs() {
        let repo = testutil::repo("hook-concurrent");
        let id = unique_session_id("concurrent");
        prompt_submit(&id, "claude", &repo, None, "concurrent edits");

        let count = 8usize;
        let mut paths = Vec::new();
        for i in 0..count {
            let p = repo.join(format!("file_{i}.txt"));
            std::fs::write(&p, format!("baseline-{i}\n")).unwrap();
            paths.push(p);
        }

        std::thread::scope(|s| {
            for p in &paths {
                let id = id.clone();
                let repo = repo.clone();
                let raw = p.to_string_lossy().into_owned();
                s.spawn(move || {
                    pre_edit(&id, &repo, &raw);
                });
            }
        });

        let state = load(&id).expect("session state");
        let sdir = session_dir(&id).unwrap();
        assert_eq!(state.files.len(), count);
        assert_eq!(state.turn_touched.len(), count);
        assert_eq!(state.committable.len(), count);

        let mut seen_blobs = HashSet::new();
        for (i, p) in paths.iter().enumerate() {
            let key = path_key(&normalize_file_path(p));
            let base = state.files.get(&key).expect("tracked file");
            assert!(base.existed);
            let blob_id = base.blob.expect("blob id");
            assert!(
                seen_blobs.insert(blob_id),
                "blob id {blob_id} collided across files"
            );
            assert_eq!(read_blob(&sdir, base), format!("baseline-{i}\n").as_bytes());
        }

        // Concurrently mark half the files committed while editing new files.
        let extra = repo.join("extra.txt");
        std::fs::write(&extra, "extra\n").unwrap();
        let half: Vec<PathBuf> = paths[..4].iter().map(|p| normalize_file_path(p)).collect();
        std::thread::scope(|s| {
            let id1 = id.clone();
            let half_ref = &half;
            s.spawn(move || commit_done(&id1, half_ref));
            let id2 = id.clone();
            let repo2 = repo.clone();
            let raw = extra.to_string_lossy().into_owned();
            s.spawn(move || pre_edit(&id2, &repo2, &raw));
        });

        let state = load(&id).unwrap();
        assert_eq!(state.committable.len(), count - 4 + 1);
        assert!(
            state
                .committable
                .contains(&path_key(&normalize_file_path(&extra)))
        );

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[cfg(unix)]
    #[test]
    fn post_bash_preserves_symlinks_without_corrupting_target_baselines() {
        use std::os::unix::fs::symlink;

        let repo = testutil::repo("hook-symlink");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("target.txt"), "target content\n").unwrap();
        std::fs::write(repo.join("sub/inside.txt"), "inside\n").unwrap();
        symlink("target.txt", repo.join("link_file")).unwrap();
        symlink("sub", repo.join("link_dir")).unwrap();
        symlink("/outside/original", repo.join("link_ext")).unwrap();
        testutil::git(&repo, &["add", "."]);
        testutil::git(&repo, &["commit", "-qm", "init"]);

        let id = unique_session_id("symlink");
        prompt_submit(&id, "claude", &repo, None, "symlink bash");
        pre_bash(&id, &repo, "ln -sfn /outside/updated link_ext");

        // Update link_ext and touch another file; leave link_file, link_dir, target.txt untouched.
        std::fs::remove_file(repo.join("link_ext")).unwrap();
        symlink("/outside/updated", repo.join("link_ext")).unwrap();
        std::fs::write(repo.join("other.txt"), "new\n").unwrap();
        testutil::git(&repo, &["add", "other.txt", "link_ext"]);
        testutil::git(&repo, &["commit", "-qm", "update"]);

        post_bash(&id);

        let state = load(&id).unwrap();
        let target_key = path_key(&normalize_file_path(&repo.join("target.txt")));
        let link_file_key = path_key(&normalize_file_path(&repo.join("link_file")));
        let link_dir_key = path_key(&normalize_file_path(&repo.join("link_dir")));
        let link_ext_key = path_key(&normalize_file_path(&repo.join("link_ext")));

        assert!(
            !state.files.contains_key(&target_key),
            "symlink target must not be corrupted: {:?}",
            state.files
        );
        assert!(!state.files.contains_key(&link_file_key));
        assert!(!state.files.contains_key(&link_dir_key));
        let ext_base = state
            .files
            .get(&link_ext_key)
            .expect("external symlink change must be tracked");
        assert_eq!(ext_base.mode, Mode::Symlink.as_str());
        assert_eq!(
            read_blob(&session_dir(&id).unwrap(), ext_base),
            b"/outside/original"
        );

        let (_, diffs) = load_diffs(&id, false, None).unwrap();
        let ext_diff = diffs
            .iter()
            .find(|d| d.path == "link_ext")
            .expect("link_ext diff");
        assert_eq!(ext_diff.mode, Mode::Symlink);

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[cfg(unix)]
    #[test]
    fn post_bash_respects_core_filemode_and_owner_exec_bit() {
        use std::os::unix::fs::PermissionsExt;

        // Part A: core.fileMode = false should ignore +x on disk.
        let repo = testutil::repo("hook-filemode-false");
        testutil::git(&repo, &["config", "core.fileMode", "false"]);
        std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
        testutil::git(&repo, &["add", "."]);
        testutil::git(&repo, &["commit", "-qm", "init"]);
        std::fs::set_permissions(repo.join("a.txt"), std::fs::Permissions::from_mode(0o755))
            .unwrap();

        let id = unique_session_id("filemode-false");
        prompt_submit(&id, "claude", &repo, None, "commit on filemode false");
        pre_bash(&id, &repo, "git commit");
        // Commit a different file while a.txt has 0o755 on disk under core.fileMode=false.
        std::fs::write(repo.join("b.txt"), "second\n").unwrap();
        testutil::git(&repo, &["add", "b.txt"]);
        testutil::git(&repo, &["commit", "-qm", "add b"]);
        post_bash(&id);

        let state = load(&id).unwrap();
        let a_key = path_key(&normalize_file_path(&repo.join("a.txt")));
        assert!(
            !state.files.contains_key(&a_key),
            "clean file under core.fileMode=false must not be flagged: {:?}",
            state.files
        );
        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);

        // Part B: core.fileMode = true with group/other +x (0o655, no owner 0o100).
        let repo2 = testutil::repo("hook-filemode-group");
        testutil::git(&repo2, &["config", "core.fileMode", "true"]);
        std::fs::write(repo2.join("g.txt"), "hello\n").unwrap();
        testutil::git(&repo2, &["add", "."]);
        testutil::git(&repo2, &["commit", "-qm", "init"]);
        std::fs::set_permissions(repo2.join("g.txt"), std::fs::Permissions::from_mode(0o655))
            .unwrap();

        let id2 = unique_session_id("filemode-group");
        prompt_submit(&id2, "claude", &repo2, None, "group exec bit");
        pre_bash(&id2, &repo2, "git commit");
        std::fs::write(repo2.join("c.txt"), "third\n").unwrap();
        testutil::git(&repo2, &["add", "c.txt"]);
        testutil::git(&repo2, &["commit", "-qm", "add c"]);
        post_bash(&id2);

        let state2 = load(&id2).unwrap();
        let g_key = path_key(&normalize_file_path(&repo2.join("g.txt")));
        assert!(
            !state2.files.contains_key(&g_key),
            "group/other +x without 0o100 must not be flagged: {:?}",
            state2.files
        );
        remove(&id2);
        let _ = std::fs::remove_dir_all(&repo2);
    }

    #[test]
    fn load_diffs_keeps_stable_display_paths_across_only_turn_in_multi_repo_session() {
        let base = testutil::temp_dir("hook-multi-turn");
        let repo_a = base.join("repo_a");
        let repo_b = base.join("repo_b");
        std::fs::create_dir_all(repo_a.join("src")).unwrap();
        std::fs::create_dir_all(repo_b.join("src")).unwrap();
        testutil::git(&repo_a, &["init", "-q"]);
        testutil::git(&repo_b, &["init", "-q"]);

        let a_lib = repo_a.join("src/lib.rs");
        let b_lib = repo_b.join("src/lib.rs");
        std::fs::write(&a_lib, "fn a() {}\n").unwrap();
        std::fs::write(&b_lib, "fn b() {}\n").unwrap();

        let id = unique_session_id("multi-turn");
        prompt_submit(&id, "claude", &repo_a, None, "multi repo");
        pre_edit(&id, &repo_a, &a_lib.to_string_lossy());
        std::fs::write(&a_lib, "fn a() { 1; }\n").unwrap();
        pre_edit(&id, &repo_b, &b_lib.to_string_lossy());
        std::fs::write(&b_lib, "fn b() { 1; }\n").unwrap();
        finish_stop(&id, false, None, None);

        // Turn 2 edits only repo_b/src/lib.rs.
        prompt_submit(&id, "claude", &repo_b, None, "second turn");
        pre_edit(&id, &repo_b, &b_lib.to_string_lossy());
        std::fs::write(&b_lib, "fn b() { 2; }\n").unwrap();

        let (_, turn_diffs) = load_diffs(&id, true, None).unwrap();
        assert_eq!(turn_diffs.len(), 1);
        assert_eq!(turn_diffs[0].path, "repo_b/src/lib.rs");

        // Reloading with only_turn=false and only_display from the turn review still matches.
        let only: HashSet<String> = [turn_diffs[0].path.clone()].into();
        let (_, filtered) = load_diffs(&id, false, Some(&only)).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].path, "repo_b/src/lib.rs");

        // Approving repo_b/src/lib.rs removes only repo_b's file, not repo_a's.
        let mut to_approve = filtered;
        for h in &mut to_approve[0].hunks {
            h.decision = Decision::Approve;
        }
        apply_approvals(&id, &to_approve).unwrap();
        let state = load(&id).unwrap();
        let a_key = path_key(&normalize_file_path(&a_lib));
        let b_key = path_key(&normalize_file_path(&b_lib));
        assert!(state.files.contains_key(&a_key));
        assert!(!state.files.contains_key(&b_key));

        remove(&id);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn load_diffs_leaves_out_approboignored_files() {
        let repo = testutil::repo("hook-approboignore");
        std::fs::write(repo.join(".approboignore"), "*.lock\n").unwrap();
        let lock = repo.join("Cargo.lock");
        let code = repo.join("main.rs");
        let id = unique_session_id("approboignore");
        prompt_submit(&id, "claude", &repo, None, "ignore test");
        pre_edit(&id, &repo, &lock.to_string_lossy());
        std::fs::write(&lock, "generated\n").unwrap();

        // Only an ignored file changed: nothing to review.
        assert!(load_diffs(&id, true, None).is_none());

        pre_edit(&id, &repo, &code.to_string_lossy());
        std::fs::write(&code, "fn main() {}\n").unwrap();
        let (_, diffs) = load_diffs(&id, true, None).unwrap();
        let paths: Vec<_> = diffs.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, ["main.rs"]);

        remove(&id);
    }

    #[test]
    fn load_diffs_prunes_reverted_and_deleted_new_files() {
        let repo = testutil::repo("hook-prune");
        let rev = repo.join("reverted.txt");
        let kept = repo.join("kept.txt");
        let new_gone = repo.join("new_gone.txt");
        std::fs::write(&rev, "orig\n").unwrap();
        std::fs::write(&kept, "orig\n").unwrap();

        let id = unique_session_id("prune");
        prompt_submit(&id, "claude", &repo, None, "prune test");
        pre_edit(&id, &repo, &rev.to_string_lossy());
        pre_edit(&id, &repo, &kept.to_string_lossy());
        pre_edit(&id, &repo, &new_gone.to_string_lossy());

        // Edit and revert `rev`, create and delete `new_gone`, genuinely modify `kept`.
        std::fs::write(&rev, "temp\n").unwrap();
        std::fs::write(&rev, "orig\n").unwrap();
        std::fs::write(&new_gone, "temp\n").unwrap();
        std::fs::remove_file(&new_gone).unwrap();
        std::fs::write(&kept, "modified\n").unwrap();

        let (_, diffs) = load_diffs(&id, false, None).unwrap();
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "kept.txt");

        let state = load(&id).unwrap();
        assert_eq!(state.files.len(), 1);
        assert!(
            state
                .files
                .contains_key(&path_key(&normalize_file_path(&kept)))
        );

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn deliver_falls_back_to_queue_pending_on_nonzero_resume_exit() {
        let repo = testutil::repo("hook-deliver");
        let id = unique_session_id("deliver");
        prompt_submit(&id, "claude", &repo, None, "deliver test");
        session_end(&id);
        let state = load(&id).unwrap();
        assert!(state.ended);

        // Passing a command that exits non-zero (git with invalid flag) must fall back to queueing.
        let msg = deliver_with(
            &state,
            "please fix",
            &[],
            true,
            Some(vec!["git".into(), "--not-a-real-flag".into()]),
        );
        assert!(
            msg.starts_with("queued feedback"),
            "expected fallback to queue_pending, got: {msg}"
        );
        assert_eq!(take_pending(&id).as_deref(), Some("please fix"));

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn concurrent_bash_calls_preserve_earliest_baseline_and_record_all_edits() {
        let repo = testutil::repo("hook-concurrent-bash");
        let repo2 = testutil::repo("hook-concurrent-bash-2");
        std::fs::write(repo.join("a.txt"), "a0\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b0\n").unwrap();
        testutil::git(&repo, &["add", "."]);
        testutil::git(&repo, &["commit", "-qm", "init"]);
        std::fs::write(repo2.join("c.txt"), "c0\n").unwrap();
        testutil::git(&repo2, &["add", "."]);
        testutil::git(&repo2, &["commit", "-qm", "init"]);

        let id = unique_session_id("concurrent-bash");
        prompt_submit(&id, "claude", &repo, None, "parallel bash");

        // Call 1 starts, then edits a.txt while Call 2 starts concurrently in repo2.
        pre_bash(&id, &repo, "echo a1 > a.txt");
        std::fs::write(repo.join("a.txt"), "a1\n").unwrap();
        pre_bash(&id, &repo2, "echo c1 > c.txt");
        std::fs::write(repo.join("b.txt"), "b1\n").unwrap();
        std::fs::write(repo2.join("c.txt"), "c1\n").unwrap();

        // Call 1 finishes before Call 2; both edits and the earliest baseline for a.txt must survive.
        post_bash(&id);
        let mid = load(&id).unwrap();
        assert_eq!(mid.bash_active, 1);
        assert!(!mid.bash_pre.is_empty());

        post_bash(&id);
        let state = load(&id).unwrap();
        assert_eq!(state.bash_active, 0);
        assert!(state.bash_pre.is_empty());

        let a_key = path_key(&normalize_file_path(&repo.join("a.txt")));
        let b_key = path_key(&normalize_file_path(&repo.join("b.txt")));
        let c_key = path_key(&normalize_file_path(&repo2.join("c.txt")));
        for key in [&a_key, &b_key, &c_key] {
            assert!(state.files.contains_key(key), "missing from files: {key}");
            assert!(
                state.committable.contains(key),
                "missing from committable: {key}"
            );
            assert!(
                state.turn_touched.contains(key),
                "missing from turn_touched: {key}"
            );
        }
        let sdir = session_dir(&id).unwrap();
        assert_eq!(read_blob(&sdir, &state.files[&a_key]), b"a0\n");
        assert_eq!(read_blob(&sdir, &state.files[&b_key]), b"b0\n");
        assert_eq!(read_blob(&sdir, &state.files[&c_key]), b"c0\n");

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&repo2);
    }

    #[test]
    fn crlf_repo_normalizes_disk_bytes_to_stored_form_in_post_bash_and_load_diffs() {
        let repo = testutil::repo("hook-crlf");
        std::fs::write(repo.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
        std::fs::write(repo.join("a.txt"), "line1\nline2\n").unwrap();
        std::fs::write(repo.join("b.txt"), "main1\nmain2\n").unwrap();
        testutil::git(&repo, &["add", "."]);
        testutil::git(&repo, &["commit", "-qm", "main"]);
        let main_branch = testutil::git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let main_branch = main_branch.trim().to_owned();

        testutil::git(&repo, &["checkout", "-qb", "other"]);
        std::fs::write(repo.join("b.txt"), "other1\nother2\n").unwrap();
        testutil::git(&repo, &["add", "b.txt"]);
        testutil::git(&repo, &["commit", "-qm", "other"]);
        testutil::git(&repo, &["checkout", "-q", &main_branch]);
        // Re-checkout to ensure working tree files have CRLF as eol=crlf specifies.
        testutil::git(&repo, &["checkout", "-qf", "--", "."]);
        assert!(
            std::fs::read(repo.join("b.txt"))
                .unwrap()
                .windows(2)
                .any(|w| w == b"\r\n"),
            "expected CRLF on disk"
        );

        let id = unique_session_id("crlf");
        prompt_submit(&id, "claude", &repo, None, "crlf test");

        // Part A: outside branch switch in Bash must not flag CRLF files as edited.
        pre_bash(&id, &repo, "git checkout other");
        testutil::git(&repo, &["checkout", "-q", "other"]);
        post_bash(&id);
        let state = load(&id).unwrap();
        let b_key = path_key(&normalize_file_path(&repo.join("b.txt")));
        assert!(
            !state.files.contains_key(&b_key),
            "CRLF file matching new HEAD must not be flagged as edited: {:?}",
            state.files
        );

        // Part B: editing one line in a CRLF file must only diff that line, not the whole file.
        pre_bash(&id, &repo, "edit a.txt");
        std::fs::write(repo.join("a.txt"), "line1\r\nchanged\r\n").unwrap();
        post_bash(&id);
        let (_, diffs) = load_diffs(&id, false, None).unwrap();
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "a.txt");
        let hunks = &diffs[0].hunks;
        assert_eq!(hunks.len(), 1);
        let summary: Vec<(diff::Kind, &str)> = hunks[0]
            .lines
            .iter()
            .map(|l| (l.kind, l.text.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (diff::Kind::Ctx, "line1"),
                (diff::Kind::Del, "line2"),
                (diff::Kind::Add, "changed"),
            ],
            "only line2->changed should diff, without CRLF mismatch on line1"
        );

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn post_bash_and_note_repo_ignore_dot_git_and_agent_home_dirs() {
        let fake_home = testutil::temp_dir("hook-fake-home");
        testutil::git(&fake_home, &["init", "-q"]);
        testutil::git(&fake_home, &["config", "user.email", "t@e.st"]);
        testutil::git(&fake_home, &["config", "user.name", "T"]);
        let claude_dir = fake_home.join(".claude");
        let project = fake_home.join("project");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("keep.txt"), "v0\n").unwrap();
        testutil::git(&fake_home, &["add", "."]);
        testutil::git(&fake_home, &["commit", "-qm", "init"]);

        // The `_with_home` functions take an already normalized home, as
        // `normalized_home()` gives them (on Windows the temp path can be an 8.3 short name).
        let home = normalize_path(&fake_home);

        // Part A: note_repo_with_home skips .claude and .git paths.
        let mut st = SessionState::default();
        st.note_repo_with_home(&claude_dir, Some(&home));
        st.note_repo_with_home(&fake_home.join(".git"), Some(&home));
        assert!(st.repos.is_empty(), "ignored path should not note repo");

        // Part B: post_bash_with_home skips files inside ~/.claude even if $HOME is tracked.
        let id = unique_session_id("ignore-home");
        prompt_submit(&id, "claude", &project, None, "edit project");
        pre_bash_with_home(&id, &project, "echo hi", Some(&home));
        std::fs::write(claude_dir.join("todos.json"), "{}\n").unwrap();
        std::fs::write(project.join("keep.txt"), "v1\n").unwrap();
        post_bash_with_home(&id, Some(&home));

        let state = load(&id).unwrap();
        let claude_key = path_key(&normalize_file_path(&claude_dir.join("todos.json")));
        let keep_key = path_key(&normalize_file_path(&project.join("keep.txt")));
        assert!(!state.files.contains_key(&claude_key));
        assert!(!state.committable.contains(&claude_key));
        assert!(!state.turn_touched.contains(&claude_key));
        assert!(state.files.contains_key(&keep_key));
        assert!(state.committable.contains(&keep_key));

        remove(&id);
        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[test]
    fn load_diffs_removes_pruned_files_from_committable() {
        let repo = testutil::repo("hook-prune-commit");
        let pre_local = repo.join("pre_local.txt");
        let kept = repo.join("kept.txt");
        let new_gone = repo.join("new_gone.txt");
        std::fs::write(&pre_local, "committed\n").unwrap();
        std::fs::write(&kept, "committed\n").unwrap();
        testutil::git(&repo, &["add", "."]);
        testutil::git(&repo, &["commit", "-qm", "init"]);

        // Pre-session local edit present before session starts.
        std::fs::write(&pre_local, "pre-session-edit\n").unwrap();

        let id = unique_session_id("prune-committable");
        prompt_submit(&id, "claude", &repo, None, "prune committable");
        pre_edit(&id, &repo, &pre_local.to_string_lossy());
        pre_edit(&id, &repo, &kept.to_string_lossy());
        pre_edit(&id, &repo, &new_gone.to_string_lossy());

        std::fs::write(&pre_local, "temp\n").unwrap();
        std::fs::write(&pre_local, "pre-session-edit\n").unwrap();
        std::fs::write(&new_gone, "temp\n").unwrap();
        std::fs::remove_file(&new_gone).unwrap();
        std::fs::write(&kept, "edited\n").unwrap();

        let (_, diffs) = load_diffs(&id, false, None).unwrap();
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "kept.txt");

        let state = load(&id).unwrap();
        let pre_local_key = path_key(&normalize_file_path(&pre_local));
        let new_gone_key = path_key(&normalize_file_path(&new_gone));
        let kept_key = path_key(&normalize_file_path(&kept));
        assert!(!state.committable.contains(&pre_local_key));
        assert!(!state.committable.contains(&new_gone_key));
        assert!(state.committable.contains(&kept_key));

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn prune_old_sessions_skips_active_recent_pending_and_locked_sessions() {
        let base = testutil::temp_dir("hook-prune-old");
        let sessions = base.join("sessions");
        let active = sessions.join("active");
        let with_pending = sessions.join("with_pending");
        let locked = sessions.join("locked");
        let stale = sessions.join("stale");
        let old = SystemTime::now() - MAX_AGE - Duration::from_secs(120);

        for d in [&active, &with_pending, &locked, &stale] {
            std::fs::create_dir_all(d).unwrap();
            let sp = state_path(d);
            std::fs::write(&sp, "{}").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&sp)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        std::fs::write(with_pending.join("pending.md"), "queued feedback\n").unwrap();
        let lock_guard = lock_session(&locked).expect("lock held");

        prune_old_sessions(&active);

        assert!(active.is_dir(), "active session must not be pruned");
        assert!(
            with_pending.is_dir(),
            "session with fresh pending.md must not be pruned"
        );
        assert!(locked.is_dir(), "locked session must not be pruned");
        assert!(!stale.is_dir(), "unlocked stale session must be pruned");
        drop(lock_guard);

        // Also verify prompt_submit does not prune its own >14-day-old session before loading,
        // using the isolated temporary `sessions` root so parallel tests cannot race on it.
        let repo = testutil::repo("hook-self-prune");
        let id = unique_session_id("self-old");
        prompt_submit_in(&sessions, &id, "claude", &repo, None, "initial summary");
        finish_stop_in(&sessions, &id, false, None, None);
        let sdir = session_dir_in(&sessions, &id).unwrap();
        std::fs::File::options()
            .write(true)
            .open(state_path(&sdir))
            .unwrap()
            .set_modified(old)
            .unwrap();
        prompt_submit_in(&sessions, &id, "claude", &repo, None, "second prompt");
        let reloaded = load_in(&sdir).expect("session must survive prompt_submit");
        assert_eq!(reloaded.summary.as_deref(), Some("initial summary"));

        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn queue_pending_waits_for_state_lock() {
        let repo = testutil::repo("hook-pending-lock");
        let id = unique_session_id("pending-lock");
        prompt_submit(&id, "claude", &repo, None, "lock test");
        let sdir = session_dir(&id).unwrap();
        let guard = lock_session(&sdir).expect("acquire lock");

        let id_bg = id.clone();
        let handle = std::thread::spawn(move || queue_pending(&id_bg, "feedback under lock"));
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !sdir.join("pending.md").exists(),
            "queue_pending must wait for state.lock before writing pending.md"
        );

        drop(guard);
        handle.join().unwrap().unwrap();
        assert_eq!(take_pending(&id).as_deref(), Some("feedback under lock"));

        remove(&id);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn resolving_records_the_reply_and_ids_are_never_reused() {
        use crate::followup::{AskKind, ResolutionKind};
        let dir = crate::testutil::repo("resolve_items");
        let id = format!(
            "resolve-items-{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        prompt_submit(&id, "claude", &dir, None, "hi");
        let mut asked = vec![
            Asked::new("a.rs", AskKind::Reject, "no"),
            Asked::new("", AskKind::General, "thanks"),
        ];
        crate::followup::number(&mut asked, 1);
        set_asked(&id, asked);
        assert_eq!(load(&id).unwrap().next_ask, 3);

        let reply = |text: &str| Resolution {
            kind: ResolutionKind::Fixed,
            text: text.into(),
            path: None,
            line: None,
        };
        let a = resolve(&id, 1, reply("undid it")).unwrap();
        assert_eq!(a.resolution.unwrap().text, "undid it");
        // Resolving again replaces the reply.
        resolve(&id, 1, reply("undid it properly")).unwrap();
        let state = load(&id).unwrap();
        assert_eq!(
            state.asked[0].resolution.as_ref().unwrap().text,
            "undid it properly"
        );
        assert!(state.asked[1].resolution.is_none());
        let e = resolve(&id, 9, reply("x")).unwrap_err();
        assert!(e.contains("F9 isn't open") && e.contains("F1, F2"), "{e}");

        // A review that asks for nothing clears the items but keeps the counter.
        set_asked(&id, Vec::new());
        assert_eq!(load(&id).unwrap().next_ask, 3);
        let e = resolve(&id, 1, reply("x")).unwrap_err();
        assert!(e.contains("left nothing to resolve"), "{e}");
        let _ = std::fs::remove_dir_all(session_dir(&id).unwrap());
    }
}
