// SPDX-License-Identifier: GPL-3.0-or-later
//! Multi-session inbox: discover pending agent turns across all repositories,
//! route `approbo hook` Stop events into a running inbox window via atomic files
//! under `<config_dir>/inbox/`, and switch or auto-advance between sessions.

use crate::config;
use crate::followup::Asked;
use crate::git;
use crate::hook_session::{self, SessionState};
use crate::review::{Review, Submitted};
use crate::risk::{self, Severity};
use crate::session;
use crate::store;
use crate::ui::{Mode, UiConfig};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A running inbox refreshes its heartbeat every 2 seconds; hooks treat a lease
/// older than this as stale so a crashed inbox can never wedge an agent.
const LEASE_STALE_SECS: u64 = 10;
const LEASE_HEARTBEAT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const LAUNCH_WAIT_TIMEOUT: Duration = Duration::from_secs(6);

#[cfg(test)]
std::thread_local! {
    static TEST_INBOX_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// `<config_dir>/inbox/`.
pub fn inbox_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_INBOX_DIR.with(|c| c.borrow().clone()) {
        return dir;
    }
    crate::highlight::config_dir().join("inbox")
}

fn active_path() -> PathBuf {
    inbox_dir().join("active.json")
}

fn launch_lock_path() -> PathBuf {
    inbox_dir().join("launch.lock")
}

/// Result of attempting to route a `approbo hook` Stop event into the inbox.
#[derive(Debug)]
pub enum RouteResult {
    /// The reviewer submitted a decision in the inbox.
    Handled(InboxResponse),
    /// The inbox was running and accepted the request, then closed before submitting.
    ClosedBeforeSubmit,
    /// No inbox was running and one could not be spawned (caller should fall back).
    Unavailable,
}

struct LaunchLock {
    _file: std::fs::File,
}

impl LaunchLock {
    fn try_acquire_at(path: PathBuf) -> Option<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Use an OS advisory lock rather than unlink-then-create: the kernel
        // releases it automatically if the launcher crashes, avoiding TOCTOU races.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .ok()?;
        file.try_lock().ok()?;
        Some(Self { _file: file })
    }
}

impl Drop for LaunchLock {
    fn drop(&mut self) {
        // Unlock explicitly before closing the fd so an in-flight forked child
        // (between fork and exec) cannot keep the advisory lock held.
        let _ = self._file.unlock();
    }
}

fn spawn_detached_inbox() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["inbox", "--gui"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Start in its own session so the agent closing its hook process group
        // never kills the persistent inbox window.
        unsafe {
            cmd.pre_exec(|| {
                let _ = rustix::process::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().is_ok()
}

fn wait_for_running(timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if is_running() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    is_running()
}

/// Ensure a single-instance `approbo inbox` is running (spawning a detached GUI
/// window on demand when `can_spawn_gui` is true) and route `req` into it.
pub fn ensure_running_and_route(req: &InboxRequest, can_spawn_gui: bool) -> RouteResult {
    if !is_running() {
        if !can_spawn_gui {
            return RouteResult::Unavailable;
        }
        if let Some(_lock) = LaunchLock::try_acquire_at(launch_lock_path()) {
            if !is_running() {
                if !spawn_detached_inbox() {
                    return RouteResult::Unavailable;
                }
                if !wait_for_running(LAUNCH_WAIT_TIMEOUT) {
                    return RouteResult::Unavailable;
                }
            }
        } else if !wait_for_running(LAUNCH_WAIT_TIMEOUT) {
            return RouteResult::Unavailable;
        }
    }
    route_hook(req)
}

fn request_path(id: &str) -> Option<PathBuf> {
    Some(
        inbox_dir()
            .join("requests")
            .join(format!("{}.json", session::safe_id(id)?)),
    )
}

fn response_path(id: &str) -> Option<PathBuf> {
    Some(
        inbox_dir()
            .join("responses")
            .join(format!("{}.json", session::safe_id(id)?)),
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    let Some(pid) = rustix::process::Pid::from_raw(raw) else {
        return false;
    };
    matches!(
        rustix::process::test_kill_process(pid),
        Ok(()) | Err(rustix::io::Errno::PERM)
    )
}

#[cfg(not(unix))]
fn process_alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let Ok(mut sys) = System::new() else {
        return false;
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    sys.process(pid).is_some()
}

fn lock_lease_file(active: &Path) -> Option<std::fs::File> {
    if let Some(parent) = active.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let lock_path = active.with_file_name("active.lock");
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

fn active_owner_live(path: &Path, my_pid: u32) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(cur) = serde_json::from_str::<ActiveLease>(&text) else {
        return false;
    };
    cur.pid != my_pid
        && now_secs().saturating_sub(cur.updated) <= LEASE_STALE_SECS
        && process_alive(cur.pid)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct ActiveLease {
    pid: u32,
    updated: u64,
}

/// RAII lease advertising a running `approbo inbox` process to hooks.
pub struct InboxLease {
    path: PathBuf,
    pid: u32,
    last_beat: Option<Instant>,
}

impl InboxLease {
    /// Claim the inbox lease and write the initial heartbeat, returning `None`
    /// if another live inbox process already holds a fresh lease.
    pub fn try_acquire() -> Option<Self> {
        Self::try_acquire_at(active_path())
    }

    fn try_acquire_at(path: PathBuf) -> Option<Self> {
        let pid = std::process::id();
        let _lock = lock_lease_file(&path);
        if active_owner_live(&path, pid) {
            return None;
        }
        let body = ActiveLease {
            pid,
            updated: now_secs(),
        };
        if let Ok(json) = serde_json::to_vec(&body) {
            let _ = store::write_atomic(&path, &json);
        }
        Some(Self {
            path,
            pid,
            last_beat: Some(Instant::now()),
        })
    }

    /// Refresh the heartbeat file if at least `LEASE_HEARTBEAT` has elapsed.
    pub fn beat(&mut self) {
        if self
            .last_beat
            .is_some_and(|t| t.elapsed() < LEASE_HEARTBEAT)
        {
            return;
        }
        let _lock = lock_lease_file(&self.path);
        if active_owner_live(&self.path, self.pid) {
            self.last_beat = Some(Instant::now());
            return;
        }
        let body = ActiveLease {
            pid: self.pid,
            updated: now_secs(),
        };
        if let Ok(json) = serde_json::to_vec(&body) {
            let _ = store::write_atomic(&self.path, &json);
        }
        self.last_beat = Some(Instant::now());
    }
}

impl Drop for InboxLease {
    fn drop(&mut self) {
        let _lock = lock_lease_file(&self.path);
        if let Ok(text) = std::fs::read_to_string(&self.path)
            && let Ok(cur) = serde_json::from_str::<ActiveLease>(&text)
            && cur.pid == self.pid
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// True when a `approbo inbox` instance is currently alive and heartbeating.
pub fn is_running() -> bool {
    is_running_at(&active_path())
}

fn is_running_at(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(cur) = serde_json::from_str::<ActiveLease>(&text) else {
        return false;
    };
    now_secs().saturating_sub(cur.updated) <= LEASE_STALE_SECS && process_alive(cur.pid)
}

/// Payload written by a `approbo hook` Stop process when routing into the inbox.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InboxRequest {
    pub id: String,
    pub repo_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_to: Option<u64>,
    pub created: u64,
    /// PID of the waiting `approbo hook` Stop process, used to detect orphaned
    /// request files when a hook is terminated externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Periodic liveness timestamp updated by `route_hook`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<u64>,
}

/// Reply written by `approbo inbox` when the reviewer submits a waiting hook session.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InboxResponse {
    pub submitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<Asked>,
    /// True when the inbox already ran `hook_session::finish_stop` before writing
    /// this response, so the waking hook process does not race on `state.json`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finalized: bool,
}

fn request_is_live(req: &InboxRequest) -> bool {
    let Some(pid) = req.pid else {
        return false;
    };
    if !process_alive(pid) {
        return false;
    }
    let last = req.heartbeat.unwrap_or(req.created);
    now_secs().saturating_sub(last) <= LEASE_STALE_SECS
}

/// Hand a Stop-hook review to a running `approbo inbox` and wait for its decision.
/// Returns `RouteResult::Unavailable` if no inbox is running or writing the request
/// fails before handoff, and `RouteResult::ClosedBeforeSubmit` if the inbox closes
/// after accepting the request.
pub fn route_hook(req: &InboxRequest) -> RouteResult {
    if !is_running() {
        return RouteResult::Unavailable;
    }
    let Some(req_path) = request_path(&req.id) else {
        return RouteResult::Unavailable;
    };
    let Some(resp_path) = response_path(&req.id) else {
        return RouteResult::Unavailable;
    };
    let _ = std::fs::remove_file(&resp_path);
    let mut live_req = req.clone();
    live_req.pid = live_req.pid.or_else(|| Some(std::process::id()));
    live_req.heartbeat = Some(now_secs());
    let Ok(bytes) = serde_json::to_vec(&live_req) else {
        return RouteResult::Unavailable;
    };
    if store::write_atomic(&req_path, &bytes).is_err() {
        return RouteResult::Unavailable;
    }
    let mut last_beat = Instant::now();

    loop {
        if let Ok(text) = std::fs::read_to_string(&resp_path)
            && let Ok(resp) = serde_json::from_str::<InboxResponse>(&text)
        {
            let _ = std::fs::remove_file(&resp_path);
            let _ = std::fs::remove_file(&req_path);
            return RouteResult::Handled(resp);
        }
        if !is_running() {
            let _ = std::fs::remove_file(&req_path);
            return RouteResult::ClosedBeforeSubmit;
        }
        if last_beat.elapsed() >= LEASE_HEARTBEAT {
            if req_path.exists() && !resp_path.exists() {
                live_req.heartbeat = Some(now_secs());
                if let Ok(bytes) = serde_json::to_vec(&live_req) {
                    let _ = store::write_atomic(&req_path, &bytes);
                }
            }
            last_beat = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn read_request(id: &str) -> Option<InboxRequest> {
    let p = request_path(id)?;
    let text = std::fs::read_to_string(&p).ok()?;
    let req: InboxRequest = serde_json::from_str(&text).ok()?;
    if !request_is_live(&req) {
        let _ = std::fs::remove_file(&p);
        return None;
    }
    Some(req)
}

fn read_all_requests() -> HashMap<String, InboxRequest> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(inbox_dir().join("requests")) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        if let Ok(req) = serde_json::from_str::<InboxRequest>(&text) {
            if request_is_live(&req) {
                out.insert(req.id.clone(), req);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    out
}

/// One pending session shown in the multi-session inbox sidebar/switcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxItem {
    pub id: String,
    pub short_id: String,
    pub repo_name: String,
    pub repo_root: PathBuf,
    /// All distinct git repositories touched by this session.
    pub repos: Vec<PathBuf>,
    pub agent: String,
    pub summary: String,
    pub files: usize,
    pub pending_hunks: usize,
    pub high_flags: usize,
    /// True when a live `approbo hook` Stop process is waiting on this review.
    pub waiting_hook: bool,
    pub updated_at: u64,
}

impl InboxItem {
    /// Compact human-readable age (`"now"`, `"4m"`, `"2h"`, `"3d"`).
    pub fn age_label(&self) -> String {
        format_age(self.updated_at, now_secs())
    }
}

/// Format an elapsed duration between two Unix timestamps.
pub fn format_age(updated_at: u64, now: u64) -> String {
    let diff = now.saturating_sub(updated_at);
    if diff < 60 {
        "now".into()
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else {
        format!("{}d", diff / 86_400)
    }
}

#[derive(Clone)]
struct CachedScan {
    state_meta: Option<(u128, u64)>,
    file_count: usize,
    waiting_hook: bool,
    waiting_created: Option<u64>,
    tracked_paths: Vec<PathBuf>,
    files_sig: Vec<Option<(u128, u64)>>,
    item: Option<InboxItem>,
}

/// What the inbox tests' session ids start with.
const TEST_SESSION_PREFIX: &str = "inbox-test-";

/// Scan all sessions with pending changes across all repositories.
fn scan_items(cache: &mut HashMap<String, CachedScan>) -> Vec<InboxItem> {
    let requests = read_all_requests();
    // Not `list()`: its summaries read each session's transcript, and this runs
    // every second over every stored session.
    let entries = hook_session::list_without_summaries();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for entry in entries {
        // Tests share one sessions folder, and loading a session drops the files
        // it tracks that didn't change, so a scan from an inbox test would prune
        // files from other tests' sessions while they run. It looks at its own.
        if cfg!(test) && !entry.id.starts_with(TEST_SESSION_PREFIX) {
            continue;
        }
        let waiting = requests.get(&entry.id);
        if entry.files == 0 && waiting.is_none() {
            cache.remove(&entry.id);
            continue;
        }
        seen.insert(entry.id.clone());
        let state_meta = session_state_meta(&entry.id);
        let waiting_hook = waiting.is_some();
        let waiting_created = waiting.map(|r| r.created);
        if let Some(hit) = cache.get(&entry.id)
            && hit.state_meta == state_meta
            && hit.file_count == entry.files
            && hit.waiting_hook == waiting_hook
            && hit.waiting_created == waiting_created
            && tracked_files_sig(&hit.tracked_paths) == hit.files_sig
        {
            if let Some(item) = &hit.item {
                out.push(item.clone());
            }
            continue;
        }

        let Some(pre_state) = hook_session::load(&entry.id) else {
            cache.remove(&entry.id);
            continue;
        };
        let built = build_item(&entry.id, pre_state, state_meta, waiting, waiting_created);
        cache.insert(
            entry.id.clone(),
            CachedScan {
                state_meta: built.state_meta,
                file_count: built.file_count,
                waiting_hook,
                waiting_created,
                tracked_paths: built.tracked_paths,
                files_sig: built.files_sig,
                item: built.item.clone(),
            },
        );
        if let Some(item) = built.item {
            out.push(item);
        }
    }
    cache.retain(|k, _| seen.contains(k));

    out.sort_by(|a, b| {
        b.waiting_hook
            .cmp(&a.waiting_hook)
            .then_with(|| (b.high_flags > 0).cmp(&(a.high_flags > 0)))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

fn file_meta_key(path: &Path) -> Option<(u128, u64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let nanos = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((nanos, meta.len()))
}

fn session_state_meta(id: &str) -> Option<(u128, u64)> {
    let safe = session::safe_id(id)?;
    let sp = crate::highlight::config_dir()
        .join("sessions")
        .join(safe)
        .join("state.json");
    file_meta_key(&sp)
}

fn tracked_files_sig(paths: &[PathBuf]) -> Vec<Option<(u128, u64)>> {
    paths.iter().map(|p| file_meta_key(p)).collect()
}

fn format_repo_names(repos: &[PathBuf], fallback: &Path) -> String {
    let names: Vec<String> = repos
        .iter()
        .filter_map(|r| r.file_name().and_then(|n| n.to_str()))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    match names.as_slice() {
        [] => fallback
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(".")
            .to_owned(),
        [only] => only.clone(),
        [a, b] => format!("{a}, {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} +{}", rest.len()),
    }
}

struct BuiltScan {
    item: Option<InboxItem>,
    state_meta: Option<(u128, u64)>,
    file_count: usize,
    tracked_paths: Vec<PathBuf>,
    files_sig: Vec<Option<(u128, u64)>>,
}

fn tracked_sig_for_state(state: &SessionState) -> (Vec<PathBuf>, Vec<Option<(u128, u64)>>) {
    let tracked_paths: Vec<PathBuf> = state.files.keys().map(PathBuf::from).collect();
    let files_sig = tracked_files_sig(&tracked_paths);
    (tracked_paths, files_sig)
}

fn build_item(
    id: &str,
    pre_state: SessionState,
    pre_meta: Option<(u128, u64)>,
    waiting: Option<&InboxRequest>,
    waiting_created: Option<u64>,
) -> BuiltScan {
    let loaded_diffs = hook_session::load_diffs(id, waiting.is_some(), None);
    let post_meta = session_state_meta(id);
    // `load_diffs` can prune reverted/deleted files and update `display_map`,
    // rewriting `state.json`; refresh our cached metadata when that happens so
    // the next `scan_items` poll hits the cache instead of rebuilding again.
    let (state, state_meta) = if post_meta != pre_meta {
        match hook_session::load(id) {
            Some(refreshed) => (refreshed, post_meta),
            None => (pre_state, pre_meta),
        }
    } else {
        (pre_state, pre_meta)
    };
    // Count the state read here, not the earlier `hook_session::list()` snapshot:
    // another scanner may have pruned `state.json` in between, and a stale count
    // would never match `list()` again, so every later poll would miss the cache.
    let file_count = state.files.len();
    let (tracked_paths, files_sig) = tracked_sig_for_state(&state);
    let max_file_secs = files_sig
        .iter()
        .filter_map(|m| m.map(|(nanos, _)| (nanos / 1_000_000_000) as u64))
        .max()
        .unwrap_or(0);
    let state_secs = state_meta.map_or(0, |(nanos, _)| (nanos / 1_000_000_000) as u64);
    let updated_at = state_secs
        .max(waiting_created.unwrap_or(0))
        .max(max_file_secs);

    let item = (|| {
        let (repo_root, files) = loaded_diffs?;
        if files.is_empty() {
            return None;
        }
        let repos = hook_session::active_repos(id);
        if repos.is_empty() {
            return None;
        }
        let review_cfg = config::load_for(&repo_root);
        let insights = risk::analyze_fast(&files, &review_cfg);
        let high_flags: usize = insights
            .iter()
            .flat_map(|ins| &ins.flags)
            .filter(|f| f.severity() == Severity::High)
            .count();
        let pending_hunks: usize = files.iter().map(|f| f.hunks.len()).sum();
        let repo_name = format_repo_names(&repos, &repo_root);
        let short_id: String = id.chars().take(8).collect();
        Some(InboxItem {
            id: id.to_owned(),
            short_id,
            repo_name,
            repo_root,
            repos,
            agent: state.agent().name.clone(),
            summary: state.summary_text(),
            files: files.len(),
            pending_hunks,
            high_flags,
            waiting_hook: waiting.is_some(),
            updated_at,
        })
    })();

    BuiltScan {
        item,
        state_meta,
        file_count,
        tracked_paths,
        files_sig,
    }
}

/// Shared multi-session inbox controller used by both GUI and TUI.
pub struct Inbox {
    wants_lease: bool,
    lease: Option<InboxLease>,
    pub items: Vec<InboxItem>,
    pub active_id: Option<String>,
    active_request: Option<InboxRequest>,
    cache: HashMap<String, CachedScan>,
    last_poll: Instant,
}

impl Inbox {
    #[cfg(all(test, feature = "gui"))]
    pub fn for_test(items: Vec<InboxItem>, active_id: Option<String>) -> Self {
        Self {
            wants_lease: false,
            lease: None,
            items,
            active_id,
            active_request: None,
            cache: HashMap::new(),
            last_poll: Instant::now(),
        }
    }

    /// Open an inbox, optionally claiming the live heartbeat lease for hook routing.
    pub fn open(acquire_lease: bool) -> Self {
        let mut inbox = Self {
            wants_lease: acquire_lease,
            lease: if acquire_lease {
                InboxLease::try_acquire()
            } else {
                None
            },
            items: Vec::new(),
            active_id: None,
            active_request: None,
            cache: HashMap::new(),
            last_poll: Instant::now(),
        };
        inbox.refresh();
        inbox
    }

    /// Re-scan all pending sessions right now. Returns `true` if the list changed.
    pub fn refresh(&mut self) -> bool {
        let next = scan_items(&mut self.cache);
        let changed = next != self.items;
        self.items = next;
        self.last_poll = Instant::now();
        changed
    }

    /// Keep the heartbeat alive and periodically re-scan for new or updated sessions.
    pub fn poll(&mut self) -> bool {
        if let Some(lease) = &mut self.lease {
            lease.beat();
        } else if self.wants_lease {
            self.lease = InboxLease::try_acquire();
        }
        if self.last_poll.elapsed() < POLL_INTERVAL {
            return false;
        }
        self.refresh()
    }

    /// The first pending session to open initially (waiting hook first).
    pub fn first_id(&self) -> Option<String> {
        self.items.first().map(|i| i.id.clone())
    }

    /// The [`InboxItem`] for the currently active session, if still pending.
    pub fn active_item(&self) -> Option<&InboxItem> {
        let id = self.active_id.as_deref()?;
        self.items.iter().find(|i| i.id == id)
    }

    /// Build a [`Review`] for session `id`, ready to display in GUI or TUI.
    pub fn load_session(
        &mut self,
        id: &str,
        ui_cfg: &UiConfig,
    ) -> Result<(PathBuf, Review, Mode), String> {
        let state =
            hook_session::load(id).ok_or_else(|| format!("session {id} is no longer available"))?;
        let req = read_request(id);
        let waiting = req.is_some();
        let (review_root, files) = hook_session::load_diffs(id, waiting, None)
            .filter(|(_, f)| !f.is_empty())
            .ok_or_else(|| format!("session {id} has no pending changes left"))?;
        let review_cfg = config::load_for(&review_root);
        let source = git::Source::Session { id: id.to_owned() };
        let mut review = Review::new(files, ui_cfg.split, source);
        review.auto_split = ui_cfg.auto_split;
        review.cfg = review_cfg;
        apply_turn_meta(&state, req.as_ref(), &review_root, &mut review);
        // `Source::Session` already scopes reloads to this session's files via
        // `hook_session::load_diffs`; don't freeze `Watch::only` to the initial set.
        review.watch = Some(crate::watch::Watch::lazy(&review_root, None, Vec::new()));
        review.prepare_fast(&review_root);
        self.active_id = Some(id.to_owned());
        let mode = if req.is_some() {
            Mode::Hook
        } else {
            Mode::Session
        };
        self.active_request = req;
        Ok((review_root, review, mode))
    }

    /// Refresh Turn-tab metadata (`session`, `prior`, `agent_message`, `turn`) for
    /// the currently active inbox session from the latest `SessionState` and any
    /// waiting `InboxRequest`. Call before reloading so `prepare_fast` re-links `prior`.
    #[cfg(feature = "gui")]
    pub fn refresh_active_turn_meta(&self, repo: &Path, review: &mut Review) {
        let Some(id) = self.active_id.as_deref() else {
            return;
        };
        let Some(state) = hook_session::load(id) else {
            return;
        };
        let req = read_request(id);
        apply_turn_meta(&state, req.as_ref(), repo, review);
    }

    /// Empty placeholder review shown when the inbox has no pending sessions yet.
    pub fn empty_review(ui_cfg: &UiConfig) -> (PathBuf, Review, Mode) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut review = Review::new(Vec::new(), ui_cfg.split, git::Source::Worktree);
        review.auto_split = ui_cfg.auto_split;
        (cwd, review, Mode::Session)
    }

    /// Deliver feedback for the active session after `Review::submit`, refresh the
    /// inbox list, and return `(optional_notice, next_session_id)`.
    pub fn complete_submit(
        &mut self,
        submitted: &Submitted,
        mode: Mode,
        ui_cfg: &UiConfig,
    ) -> (Option<String>, Option<String>) {
        let Some(id) = self.active_id.clone() else {
            return (Some("No active session.".into()), self.first_id());
        };
        let expected_req = self.active_request.take();
        let notice = deliver_session_submit(&id, mode, expected_req.as_ref(), submitted, ui_cfg);
        self.cache.remove(&id);
        self.active_id = None;
        self.refresh();
        let next = self
            .items
            .iter()
            .find(|i| i.id != id)
            .or_else(|| self.items.first())
            .map(|i| i.id.clone());
        (notice, next)
    }

    /// Dismiss and remove session `id` from the inbox without touching any repo files.
    /// If a live `approbo hook` Stop process is waiting on it, unblock the hook cleanly.
    /// Returns `(status_notice, switch_target)` where `switch_target` is `Some(next)`
    /// only when the removed session was the currently active one.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn remove_session(&mut self, id: &str) -> (String, Option<Option<String>>) {
        if read_request(id).is_some() {
            let resp = InboxResponse {
                submitted: false,
                message: None,
                asked: Vec::new(),
                finalized: false,
            };
            if let (Some(resp_p), Ok(bytes)) = (response_path(id), serde_json::to_vec(&resp)) {
                let _ = store::write_atomic(&resp_p, &bytes);
            }
            if let Some(req_p) = request_path(id) {
                let _ = std::fs::remove_file(req_p);
            }
        }
        hook_session::remove(id);
        self.cache.remove(id);
        let was_active = self.active_id.as_deref() == Some(id);
        if was_active {
            self.active_id = None;
            self.active_request = None;
        }
        self.refresh();
        let short: String = id.chars().take(8).collect();
        let notice = format!("Removed session {short} from inbox.");
        let switch = was_active.then(|| self.first_id());
        (notice, switch)
    }

    /// Format pending inbox items as a plain-text table for `approbo inbox --list`.
    pub fn format_table(items: &[InboxItem]) -> String {
        if items.is_empty() {
            return "No pending sessions.\n".into();
        }
        let repo_w = items
            .iter()
            .map(|i| i.repo_name.chars().count())
            .max()
            .unwrap_or(4)
            .max(4);
        let agent_w = items
            .iter()
            .map(|i| i.agent.chars().count())
            .max()
            .unwrap_or(5)
            .max(5);
        let mut out = format!(
            "{:<4}  {:<repo_w$}  {:<agent_w$}  {:>5}  {:>5}  {:>4}  SUMMARY\n",
            "LIVE", "REPO", "AGENT", "HUNKS", "HIGH", "AGE"
        );
        for i in items {
            let live = if i.waiting_hook { "●" } else { " " };
            out.push_str(&format!(
                "{:<4}  {:<repo_w$}  {:<agent_w$}  {:>5}  {:>5}  {:>4}  {}\n",
                live,
                i.repo_name,
                i.agent,
                i.pending_hunks,
                i.high_flags,
                i.age_label(),
                i.summary
            ));
        }
        out
    }
}

fn apply_turn_meta(
    state: &SessionState,
    req: Option<&InboxRequest>,
    review_root: &Path,
    review: &mut Review,
) {
    review.session = Some(state.label());
    review.prior = state.prior();
    let transcript = req
        .and_then(|r| r.transcript.as_deref())
        .or(state.transcript.as_deref())
        .map(Path::new);
    let turn_to = req
        .and_then(|r| r.turn_to)
        .or(state.turn_to)
        .filter(|&to| state.turn_from.is_none_or(|from| to >= from));
    review.agent_message = req
        .and_then(|r| r.agent_message.clone())
        .or_else(|| transcript.and_then(|t| state.agent().last_reply(t, turn_to)));
    review.turn =
        transcript.and_then(|t| state.agent().turn(t, review_root, state.turn_from, turn_to));
}

fn same_request(a: &InboxRequest, b: &InboxRequest) -> bool {
    a.id == b.id && a.created == b.created && a.pid == b.pid && a.turn_to == b.turn_to
}

fn deliver_session_submit(
    id: &str,
    mode: Mode,
    expected_req: Option<&InboxRequest>,
    submitted: &Submitted,
    ui_cfg: &UiConfig,
) -> Option<String> {
    let live_req = read_request(id);
    let matched_req = if mode == Mode::Hook {
        live_req
            .as_ref()
            .filter(|req| expected_req.is_none_or(|exp| same_request(exp, req)))
    } else {
        None
    };
    let continues = submitted.message.is_some();
    let asked = if continues {
        submitted.asked.clone()
    } else {
        Vec::new()
    };
    if let Some(req) = matched_req {
        // Finalize `state.json` synchronously before unblocking a waiting hook or
        // returning to `complete_submit`, so reloading the session sees up-to-date
        // `asked`/`turn_to`/`open` and never races with the hook process.
        hook_session::finish_stop(id, continues, Some(asked.clone()), req.turn_to);
        let resp = InboxResponse {
            submitted: true,
            message: submitted.message.clone(),
            asked,
            finalized: true,
        };
        if let (Some(resp_p), Ok(bytes)) = (response_path(id), serde_json::to_vec(&resp)) {
            let _ = store::write_atomic(&resp_p, &bytes);
        }
        if let Some(req_p) = request_path(id) {
            let _ = std::fs::remove_file(req_p);
        }
        return None;
    }

    if live_req.is_some() {
        // A different/newer Stop hook is currently waiting; preserve its
        // `turn_touched` and `turn_to` while persisting `asked`.
        hook_session::set_asked(id, asked);
    } else {
        hook_session::finish_stop(
            id,
            continues,
            Some(asked),
            expected_req.and_then(|r| r.turn_to),
        );
    }

    let state: Option<SessionState> = hook_session::load(id);
    if let (Some(msg), Some(st)) = (&submitted.message, state) {
        Some(hook_session::deliver(&st, msg, &ui_cfg.terminal))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_age_buckets_seconds_minutes_hours_days() {
        assert_eq!(format_age(100, 120), "now");
        assert_eq!(format_age(100, 340), "4m");
        assert_eq!(format_age(100, 7400), "2h");
        assert_eq!(format_age(100, 260_000), "3d");
    }

    #[test]
    fn format_table_lists_waiting_and_counts() {
        let items = vec![InboxItem {
            id: "sess-12345678".into(),
            short_id: "sess-123".into(),
            repo_name: "approbo".into(),
            repo_root: PathBuf::from("/tmp/approbo"),
            repos: vec![PathBuf::from("/tmp/approbo")],
            agent: "claude".into(),
            summary: "Fix token bucket".into(),
            files: 2,
            pending_hunks: 5,
            high_flags: 1,
            waiting_hook: true,
            updated_at: now_secs(),
        }];
        let t = Inbox::format_table(&items);
        assert!(t.contains("approbo"), "{t}");
        assert!(t.contains("claude"), "{t}");
        assert!(t.contains("Fix token bucket"), "{t}");
        assert!(t.contains('●'), "{t}");
    }

    #[test]
    fn active_item_tracks_currently_selected_session() {
        let mut inbox = Inbox {
            wants_lease: false,
            lease: None,
            items: vec![InboxItem {
                id: "sess-a".into(),
                short_id: "sess-a".into(),
                repo_name: "approbo".into(),
                repo_root: PathBuf::from("/tmp/approbo"),
                repos: vec![PathBuf::from("/tmp/approbo")],
                agent: "claude".into(),
                summary: "Work".into(),
                files: 1,
                pending_hunks: 2,
                high_flags: 0,
                waiting_hook: false,
                updated_at: 100,
            }],
            active_id: Some("sess-a".into()),
            active_request: None,
            cache: HashMap::new(),
            last_poll: Instant::now(),
        };
        assert_eq!(inbox.active_item().map(|i| i.pending_hunks), Some(2));
        inbox.items[0].pending_hunks = 10;
        assert_eq!(inbox.active_item().map(|i| i.pending_hunks), Some(10));
        inbox.active_id = None;
        assert!(inbox.active_item().is_none());
    }

    #[test]
    fn format_repo_names_handles_single_and_multi_repo() {
        let fb = Path::new("/tmp/fallback");
        assert_eq!(
            format_repo_names(&[PathBuf::from("/work/approbo")], fb),
            "approbo"
        );
        assert_eq!(
            format_repo_names(
                &[
                    PathBuf::from("/work/frontend"),
                    PathBuf::from("/work/backend")
                ],
                fb,
            ),
            "frontend, backend"
        );
        assert_eq!(
            format_repo_names(
                &[
                    PathBuf::from("/work/a"),
                    PathBuf::from("/work/b"),
                    PathBuf::from("/work/c"),
                ],
                fb,
            ),
            "a, b +1"
        );
    }

    #[test]
    fn launch_lock_is_exclusive_until_dropped() {
        let dir = crate::testutil::temp_dir("inbox-lock");
        let lock_path = dir.join("launch.lock");
        {
            let first = LaunchLock::try_acquire_at(lock_path.clone());
            assert!(first.is_some());
            assert!(LaunchLock::try_acquire_at(lock_path.clone()).is_none());
            // Concurrent threads cannot break the held OS advisory lock.
            let p = lock_path.clone();
            let t = std::thread::spawn(move || LaunchLock::try_acquire_at(p).is_some());
            assert!(!t.join().unwrap());
        }
        assert!(LaunchLock::try_acquire_at(lock_path).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lease_acquire_writes_heartbeat_and_respects_live_owner() {
        let dir = crate::testutil::temp_dir("inbox-lease");
        let active = dir.join("active.json");

        // Fresh acquire succeeds without subtracting from Instant::now().
        {
            let mut lease = InboxLease::try_acquire_at(active.clone()).expect("acquire lease");
            assert!(is_running_at(&active));
            lease.beat();
            assert!(is_running_at(&active));
        }
        assert!(!active.exists(), "drop should remove own active.json");

        // Dead PID with a fresh timestamp is treated as not running and can be taken over.
        let dead = ActiveLease {
            pid: u32::MAX - 1,
            updated: now_secs(),
        };
        store::write_atomic(&active, serde_json::to_vec(&dead).unwrap()).unwrap();
        assert!(!is_running_at(&active));
        {
            let lease = InboxLease::try_acquire_at(active.clone());
            assert!(lease.is_some(), "dead PID lease should be reclaimed");
        }

        // Another live PID holding a fresh lease must not be overwritten.
        #[cfg(unix)]
        {
            let parent_pid = std::os::unix::process::parent_id();
            assert_ne!(parent_pid, std::process::id());
            let live_other = ActiveLease {
                pid: parent_pid,
                updated: now_secs(),
            };
            store::write_atomic(&active, serde_json::to_vec(&live_other).unwrap()).unwrap();
            assert!(is_running_at(&active));
            assert!(
                InboxLease::try_acquire_at(active.clone()).is_none(),
                "must not hijack another live inbox's lease"
            );
            let still: ActiveLease =
                serde_json::from_str(&std::fs::read_to_string(&active).unwrap()).unwrap();
            assert_eq!(still.pid, parent_pid);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn request_is_live_rejects_missing_dead_and_stale_hooks() {
        let now = now_secs();
        let base = InboxRequest {
            id: "s1".into(),
            repo_root: "/tmp/repo".into(),
            agent_message: None,
            transcript: None,
            turn_to: None,
            created: now,
            pid: Some(std::process::id()),
            heartbeat: Some(now),
        };
        assert!(request_is_live(&base));

        let no_pid = InboxRequest {
            pid: None,
            ..base.clone()
        };
        assert!(!request_is_live(&no_pid));

        let dead_pid = InboxRequest {
            pid: Some(u32::MAX - 1),
            ..base.clone()
        };
        assert!(!request_is_live(&dead_pid));

        let stale = InboxRequest {
            heartbeat: Some(now.saturating_sub(LEASE_STALE_SECS + 5)),
            ..base
        };
        assert!(!request_is_live(&stale));
    }

    #[test]
    fn file_meta_key_detects_subsecond_disk_writes() {
        let dir = crate::testutil::temp_dir("inbox-meta");
        let p = dir.join("a.txt");
        std::fs::write(&p, "one\n").unwrap();
        let before = file_meta_key(&p);
        assert!(before.is_some());

        // Write different length immediately (within the same second).
        std::fs::write(&p, "one\ntwo\n").unwrap();
        let after = file_meta_key(&p);
        assert_ne!(before, after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct TestInboxDir {
        _dir: crate::testutil::TestDir,
    }

    impl TestInboxDir {
        fn new(name: &str) -> Self {
            let dir = crate::testutil::temp_dir(name);
            TEST_INBOX_DIR.with(|c| *c.borrow_mut() = Some(dir.to_path_buf()));
            Self { _dir: dir }
        }
    }

    impl Drop for TestInboxDir {
        fn drop(&mut self) {
            TEST_INBOX_DIR.with(|c| *c.borrow_mut() = None);
        }
    }

    struct TestSessionGuard {
        id: String,
        repo: crate::testutil::TestDir,
    }

    impl TestSessionGuard {
        fn new(name: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let id = format!("{TEST_SESSION_PREFIX}{name}-{}-{n}", std::process::id());
            let repo = crate::testutil::repo(name);
            Self { id, repo }
        }
    }

    impl Drop for TestSessionGuard {
        fn drop(&mut self) {
            hook_session::remove(&self.id);
        }
    }

    #[test]
    fn route_hook_distinguishes_unavailable_from_closed_before_submit() {
        let _guard = TestInboxDir::new("inbox-route-result");
        let now = now_secs();
        let valid_req = InboxRequest {
            id: "route-sess".into(),
            repo_root: "/tmp/repo".into(),
            agent_message: None,
            transcript: None,
            turn_to: None,
            created: now,
            pid: Some(std::process::id()),
            heartbeat: Some(now),
        };

        // No active inbox -> Unavailable.
        assert!(matches!(
            ensure_running_and_route(&valid_req, false),
            RouteResult::Unavailable
        ));

        // Live inbox, but pre-write failure (invalid/empty session id) -> Unavailable, not ClosedBeforeSubmit.
        let lease = InboxLease::try_acquire().expect("acquire lease");
        let invalid_req = InboxRequest {
            id: "../..".into(),
            ..valid_req.clone()
        };
        assert!(matches!(route_hook(&invalid_req), RouteResult::Unavailable));

        // Live inbox accepts request, then closes before responding -> ClosedBeforeSubmit.
        let req_file = request_path(&valid_req.id).unwrap();
        let closer = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !req_file.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(lease);
        });
        assert!(matches!(
            route_hook(&valid_req),
            RouteResult::ClosedBeforeSubmit
        ));
        closer.join().unwrap();
        assert!(!request_path(&valid_req.id).unwrap().exists());
    }

    #[cfg(unix)]
    #[test]
    fn second_inbox_acquires_lease_when_first_closes() {
        let _guard = TestInboxDir::new("inbox-second-lease");
        let parent_pid = std::os::unix::process::parent_id();
        assert_ne!(parent_pid, std::process::id());
        let first = ActiveLease {
            pid: parent_pid,
            updated: now_secs(),
        };
        store::write_atomic(&active_path(), serde_json::to_vec(&first).unwrap()).unwrap();

        let mut second = Inbox::open(true);
        assert!(second.wants_lease);
        assert!(
            second.lease.is_none(),
            "second inbox must defer while first holds live lease"
        );

        // First inbox closes and removes active.json.
        std::fs::remove_file(active_path()).unwrap();
        assert!(!is_running());

        second.poll();
        assert!(
            second.lease.is_some(),
            "second inbox must acquire lease on poll once first closes"
        );
        assert!(is_running());
    }

    #[test]
    fn session_mode_submit_does_not_hijack_later_hook_request() {
        let _inbox_guard = TestInboxDir::new("inbox-session-submit");
        let sess = TestSessionGuard::new("session-no-hijack");
        std::fs::write(sess.repo.join("a.txt"), "one\n").unwrap();
        crate::testutil::git(&sess.repo, &["add", "."]);
        crate::testutil::git(&sess.repo, &["commit", "-qm", "init"]);

        hook_session::prompt_submit(&sess.id, "claude", &sess.repo, None, "edit a");
        let a_path = sess.repo.join("a.txt");
        hook_session::pre_edit(&sess.id, &sess.repo, &a_path.to_string_lossy());
        std::fs::write(&a_path, "two\n").unwrap();

        let ui_cfg = UiConfig::default();
        let mut inbox = Inbox::open(false);
        let (_, _, mode) = inbox.load_session(&sess.id, &ui_cfg).unwrap();
        assert!(mode == Mode::Session);

        // A Stop hook arrives after load_session while the reviewer is still reviewing Mode::Session.
        let now = now_secs();
        let later_req = InboxRequest {
            id: sess.id.clone(),
            repo_root: sess.repo.to_string_lossy().into_owned(),
            agent_message: None,
            transcript: None,
            turn_to: Some(42),
            created: now,
            pid: Some(std::process::id()),
            heartbeat: Some(now),
        };
        let req_p = request_path(&sess.id).unwrap();
        store::write_atomic(&req_p, serde_json::to_vec(&later_req).unwrap()).unwrap();

        let submitted = Submitted {
            message: Some("please fix".into()),
            asked: vec![],
            github: None,
        };
        let (notice, _) = inbox.complete_submit(&submitted, mode, &ui_cfg);
        assert!(notice.is_some(), "expected fallback delivery notice");
        assert!(
            !response_path(&sess.id).unwrap().exists(),
            "Mode::Session submit must not answer a later hook request"
        );
        assert!(
            req_p.exists(),
            "Mode::Session submit must not remove a later hook request"
        );
        let state = hook_session::load(&sess.id).unwrap();
        assert!(
            !state.turn_touched.is_empty(),
            "later turn's turn_touched must not be cleared"
        );
        let pending = crate::highlight::config_dir()
            .join("sessions")
            .join(&sess.id)
            .join("pending.md");
        assert!(
            std::fs::read_to_string(pending)
                .unwrap()
                .contains("please fix")
        );
    }

    #[test]
    fn hook_mode_submit_verifies_request_identity_before_responding() {
        let _inbox_guard = TestInboxDir::new("inbox-hook-identity");
        let sess = TestSessionGuard::new("hook-identity");
        std::fs::write(sess.repo.join("a.txt"), "one\n").unwrap();
        crate::testutil::git(&sess.repo, &["add", "."]);
        crate::testutil::git(&sess.repo, &["commit", "-qm", "init"]);

        hook_session::prompt_submit(&sess.id, "claude", &sess.repo, None, "edit a");
        let a_path = sess.repo.join("a.txt");
        hook_session::pre_edit(&sess.id, &sess.repo, &a_path.to_string_lossy());
        std::fs::write(&a_path, "two\n").unwrap();

        let now = now_secs();
        let req_1 = InboxRequest {
            id: sess.id.clone(),
            repo_root: sess.repo.to_string_lossy().into_owned(),
            agent_message: None,
            transcript: None,
            turn_to: Some(10),
            created: now,
            pid: Some(std::process::id()),
            heartbeat: Some(now),
        };
        let req_p = request_path(&sess.id).unwrap();
        store::write_atomic(&req_p, serde_json::to_vec(&req_1).unwrap()).unwrap();

        let ui_cfg = UiConfig::default();
        let mut inbox = Inbox::open(false);
        let (_, _, mode) = inbox.load_session(&sess.id, &ui_cfg).unwrap();
        assert!(mode == Mode::Hook);

        // Original hook request is replaced by a newer hook request before submit.
        let req_2 = InboxRequest {
            turn_to: Some(20),
            created: now + 1,
            ..req_1
        };
        store::write_atomic(&req_p, serde_json::to_vec(&req_2).unwrap()).unwrap();

        let submitted = Submitted {
            message: Some("fix old turn".into()),
            asked: vec![],
            github: None,
        };
        let (notice, _) = inbox.complete_submit(&submitted, mode, &ui_cfg);
        assert!(notice.is_some());
        assert!(
            !response_path(&sess.id).unwrap().exists(),
            "must not respond to a replaced hook request"
        );
        let remaining: InboxRequest =
            serde_json::from_str(&std::fs::read_to_string(&req_p).unwrap()).unwrap();
        assert_eq!(remaining.turn_to, Some(20));
        let pending = crate::highlight::config_dir()
            .join("sessions")
            .join(&sess.id)
            .join("pending.md");
        assert!(
            std::fs::read_to_string(pending)
                .unwrap()
                .contains("fix old turn")
        );
    }

    #[test]
    fn scan_items_caches_post_prune_state_without_redundant_miss() {
        let _inbox_guard = TestInboxDir::new("inbox-post-prune-cache");
        let sess = TestSessionGuard::new("post-prune-cache");
        let a_path = sess.repo.join("a.txt");
        let b_path = sess.repo.join("b.txt");
        std::fs::write(&a_path, "one\n").unwrap();
        std::fs::write(&b_path, "two\n").unwrap();
        crate::testutil::git(&sess.repo, &["add", "."]);
        crate::testutil::git(&sess.repo, &["commit", "-qm", "init"]);

        hook_session::prompt_submit(&sess.id, "claude", &sess.repo, None, "edit files");
        hook_session::pre_edit(&sess.id, &sess.repo, &a_path.to_string_lossy());
        hook_session::pre_edit(&sess.id, &sess.repo, &b_path.to_string_lossy());
        // Modify only a.txt; b.txt stays unchanged so load_diffs prunes b.txt from state.json.
        std::fs::write(&a_path, "one-edited\n").unwrap();

        let mut cache = HashMap::new();
        let first = scan_items(&mut cache);
        let item1 = first
            .iter()
            .find(|i| i.id == sess.id)
            .expect("session item built");
        assert_eq!(item1.files, 1);

        let entry = cache.get_mut(&sess.id).expect("cached entry");
        assert_eq!(entry.file_count, 1);
        assert_eq!(entry.tracked_paths.len(), 1);
        assert_eq!(entry.state_meta, session_state_meta(&sess.id));
        entry.item.as_mut().unwrap().summary = "cached-hit-sentinel".into();

        // Next scan immediately after pruning must hit the cache instead of rebuilding.
        let second = scan_items(&mut cache);
        let item2 = second
            .iter()
            .find(|i| i.id == sess.id)
            .expect("cached item returned");
        assert_eq!(item2.summary, "cached-hit-sentinel");
    }

    #[test]
    fn format_table_aligns_multibyte_utf8_columns_by_char_count() {
        let items = vec![
            InboxItem {
                id: "s1".into(),
                short_id: "s1".into(),
                repo_name: "café".into(), // 4 chars, 5 UTF-8 bytes
                repo_root: PathBuf::from("/tmp/cafe"),
                repos: vec![PathBuf::from("/tmp/cafe")],
                agent: "αβγδε".into(), // 5 chars, 10 UTF-8 bytes
                summary: "first".into(),
                files: 1,
                pending_hunks: 1,
                high_flags: 0,
                waiting_hook: false,
                updated_at: now_secs(),
            },
            InboxItem {
                id: "s2".into(),
                short_id: "s2".into(),
                repo_name: "app".into(),
                repo_root: PathBuf::from("/tmp/app"),
                repos: vec![PathBuf::from("/tmp/app")],
                agent: "codex".into(),
                summary: "second".into(),
                files: 1,
                pending_hunks: 2,
                high_flags: 0,
                waiting_hook: true,
                updated_at: now_secs(),
            },
        ];
        let table = Inbox::format_table(&items);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3);
        let summary_col = lines[0].find("SUMMARY").unwrap();
        let header_prefix_chars = lines[0][..summary_col].chars().count();
        assert_eq!(
            lines[1][..lines[1].find("first").unwrap()].chars().count(),
            header_prefix_chars,
            "row 1 misaligned:\n{table}"
        );
        assert_eq!(
            lines[2][..lines[2].find("second").unwrap()].chars().count(),
            header_prefix_chars,
            "row 2 misaligned:\n{table}"
        );
        assert!(
            lines[0].starts_with("LIVE  REPO  AGENT  "),
            "unexpected byte-padded header:\n{table}"
        );
    }
}
