// SPDX-License-Identifier: GPL-3.0-or-later
//! What every workflow test shares: a repository with a home of its own, a
//! scripted review of the built binary, and a simulated Claude Code session.

pub use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- the world

/// Git repository and config override variables stripped by [`World::env`] so
/// host hooks, rebases, or global git config cannot leak into isolated tests.
const GIT_OVERRIDE_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
];

/// A repository, plus a home directory of its own so the user's config and git
/// settings don't leak in.
pub struct World {
    pub root: PathBuf,
    pub repo: PathBuf,
    pub home: PathBuf,
}

impl World {
    pub fn new(name: &str) -> World {
        static N: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "verdict-it-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("repo")).unwrap();
        std::fs::create_dir_all(root.join("home/.config")).unwrap();
        // Canonical, so paths in transcripts match what verdict resolves.
        let root = std::fs::canonicalize(&root).unwrap();
        let w = World {
            repo: root.join("repo"),
            home: root.join("home"),
            root,
        };
        copy_git_dir(&template().repo.join(".git"), &w.repo.join(".git"));
        w
    }

    /// Environment shared by git and verdict.
    pub fn env(&self, c: &mut Command) {
        c.env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("APPDATA", self.home.join(".config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("VERDICT_WATCH_MS", "50")
            .env_remove("VERDICT_DISABLE")
            .env_remove("VERDICT_INBOX")
            .env_remove("VERDICT_UI")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("VERDICT_SESSION")
            .env_remove("TMUX");
        for var in GIT_OVERRIDE_ENV_VARS {
            c.env_remove(var);
        }
    }

    pub fn git(&self, args: &[&str]) -> String {
        let mut c = Command::new("git");
        c.arg("-C").arg(&self.repo).args(args);
        self.env(&mut c);
        let out = c.output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    pub fn write(&self, path: &str, text: &str) {
        let p = self.repo.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.repo.join(path)).unwrap()
    }

    pub fn remove(&self, path: &str) {
        std::fs::remove_file(self.repo.join(path)).unwrap();
    }

    pub fn commit_all(&self, msg: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", msg]);
    }

    /// A repository with `files` committed. Cached per unique file set so tests
    /// starting from the same initial tree copy a committed repo instead of
    /// spawning `git add` + `git commit` every time.
    pub fn with(name: &str, files: &[(&str, &str)]) -> World {
        let src = committed_template(files);
        let w = World::empty(name);
        copy_tree(&src, &w.repo);
        w
    }

    /// An empty `World` directory with no `.git` copied in yet.
    fn empty(name: &str) -> World {
        static N: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "verdict-it-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("repo")).unwrap();
        std::fs::create_dir_all(root.join("home/.config")).unwrap();
        // Canonical, so paths in transcripts match what verdict resolves.
        let root = std::fs::canonicalize(&root).unwrap();
        World {
            repo: root.join("repo"),
            home: root.join("home"),
            root,
        }
    }

    pub fn verdict(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_verdict"));
        c.args(args).current_dir(&self.repo);
        self.env(&mut c);
        c
    }

    /// Start a scripted review of `verdict ARGS`.
    pub fn review(&self, args: &[&str]) -> Review {
        Review::start(self, self.verdict(args), None)
    }

    /// Run `verdict ARGS` expecting no review to open.
    pub fn verdict_quiet(&self, args: &[&str]) -> Output {
        let mut r = self.review(args);
        assert!(r.open().is_none(), "a review opened for verdict {args:?}");
        r.finish()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

/// An empty repository on branch `main`, made once per test run and copied for
/// every [`World`]: starting git is slow, on Windows above all, and every test
/// would otherwise start two. In a static, so it's never dropped and removed.
fn template() -> &'static World {
    static TEMPLATE: OnceLock<World> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("verdict-it-template-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let w = World {
            repo: root.join("repo"),
            home: root.join("home"),
            root,
        };
        std::fs::create_dir_all(&w.repo).unwrap();
        std::fs::create_dir_all(&w.home).unwrap();
        w.git(&["init", "-q", "-b", "main"]);
        // Git for Windows turns on line-ending conversion system-wide, and git
        // 2.40+ spawns background `git maintenance` after commits, which races
        // with copying cached template `.git` directories.
        w.git(&["config", "core.autocrlf", "false"]);
        w.git(&["config", "gc.auto", "0"]);
        w.git(&["config", "maintenance.auto", "false"]);
        w
    })
}

/// A committed repository holding `files`, built once per unique file set and
/// kept alive for the test binary's lifetime.
fn committed_template(files: &[(&str, &str)]) -> PathBuf {
    type TemplateKey = Vec<(String, String)>;
    static CACHE: OnceLock<Mutex<HashMap<TemplateKey, PathBuf>>> = OnceLock::new();
    let key: Vec<(String, String)> = files
        .iter()
        .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
        .collect();
    let mut cache = CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    if let Some(dir) = cache.get(&key) {
        return dir.clone();
    }
    static N: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "verdict-it-tpl-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let w = World {
        repo: root.join("repo"),
        home: root.join("home"),
        root,
    };
    std::fs::create_dir_all(&w.repo).unwrap();
    std::fs::create_dir_all(&w.home).unwrap();
    copy_git_dir(&template().repo.join(".git"), &w.repo.join(".git"));
    for (p, t) in files {
        w.write(p, t);
    }
    w.commit_all("init");
    let repo = w.repo.clone();
    // Leak the World so Drop doesn't remove the cached template directory.
    std::mem::forget(w);
    cache.insert(key, repo.clone());
    repo
}

/// Copy a directory tree `from` to `to`, skipping `.git/hooks`.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            if e.file_name() == ".git" {
                copy_git_dir(&e.path(), &dest);
            } else {
                copy_tree(&e.path(), &dest);
            }
        } else {
            std::fs::copy(e.path(), &dest).unwrap_or_else(|err| {
                panic!("copy {} to {}: {err}", e.path().display(), dest.display())
            });
        }
    }
}

/// Copy the `.git` directory `from` to `to`, without the sample hooks or
/// transient lock files.
fn copy_git_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let name = e.file_name();
        let dest = to.join(&name);
        if e.file_type().unwrap().is_dir() {
            if name != "hooks" {
                copy_git_dir(&e.path(), &dest);
            }
        } else if Path::new(&name).extension().is_none_or(|ext| ext != "lock") {
            std::fs::copy(e.path(), &dest).unwrap_or_else(|err| {
                panic!("copy {} to {}: {err}", e.path().display(), dest.display())
            });
        }
    }
}

// ---------------------------------------------------------------- reviews

/// A running review: what it shows, and the commands sent to it.
pub struct Review {
    pub child: Option<Child>,
    pub dir: PathBuf,
    pub seen: usize,
    pub out: Option<Output>,
}

impl Review {
    pub fn start(w: &World, mut c: Command, stdin: Option<String>) -> Review {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = w
            .root
            .join(format!("script-{}", N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("commands"), "").unwrap();
        c.env("VERDICT_SCRIPT", &dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let write_res = stdin.map(|s| input.write_all(s.as_bytes()));
        drop(input);
        if let Some(Err(e)) = write_res {
            let out = child.wait_with_output().unwrap();
            panic!(
                "writing review stdin failed ({e}); status={}; stdout={}; stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
        Review {
            child: Some(child),
            dir,
            seen: 0,
            out: None,
        }
    }

    pub fn shown(&self) -> Vec<Value> {
        parse_shown_lines(
            &std::fs::read_to_string(self.dir.join("shown.jsonl")).unwrap_or_default(),
        )
    }

    /// The next state the review shows, or `None` if verdict exits first.
    pub fn next(&mut self) -> Option<Value> {
        let v = self.next_any()?;
        if v["event"] == "error" {
            panic!("script error: {}", v["error"]);
        }
        Some(v)
    }

    /// The next thing the review writes, errors included.
    pub fn next_raw(&mut self) -> Value {
        self.next_any()
            .unwrap_or_else(|| panic!("{}", self.exit_summary()))
    }

    fn exit_summary(&self) -> String {
        match &self.out {
            Some(out) => format!(
                "verdict exited ({}): stdout={} stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            ),
            None => "verdict exited".to_string(),
        }
    }

    fn next_any(&mut self) -> Option<Value> {
        let start = Instant::now();
        let mut poll_ms = 1u64;
        loop {
            let shown = self.shown();
            if let Some(v) = shown.get(self.seen) {
                self.seen += 1;
                return Some(v.clone());
            }
            if let Some(child) = self.child.as_mut()
                && child.try_wait().unwrap().is_some()
            {
                let out = self.child.take().unwrap().wait_with_output().unwrap();
                let failed = !out.status.success();
                self.out = Some(out);
                // It may have written its last state just before exiting.
                let next = self.shown().get(self.seen).cloned().inspect(|_| {
                    self.seen += 1;
                });
                if next.is_none() && failed {
                    eprintln!("{}", self.exit_summary());
                }
                return next;
            }
            self.child.as_ref()?;
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the review showed nothing new in 30s"
            );
            std::thread::sleep(Duration::from_millis(poll_ms));
            poll_ms = (poll_ms * 2).min(5);
        }
    }

    /// The review as it opens, or `None` when verdict decides there's nothing to
    /// review.
    pub fn open(&mut self) -> Option<Shown> {
        let v = self.next()?;
        assert_eq!(v["event"], "open", "{v}");
        Some(Shown(v))
    }

    pub fn expect(&mut self, event: &str) -> Shown {
        let v = self
            .next()
            .unwrap_or_else(|| panic!("no {event}: {}", self.exit_summary()));
        assert_eq!(v["event"], event, "{v}");
        Shown(v)
    }

    pub fn send(&mut self, c: Value) {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(self.dir.join("commands"))
            .unwrap();
        writeln!(f, "{c}").unwrap();
    }

    /// Wait until the review has done every command sent so far. Without it, a
    /// file written right after a decision can reach watch mode first, and the
    /// reload it shows doesn't have the decision yet.
    pub fn sync(&mut self) {
        self.send(json!({ "do": "sync" }));
        self.expect("synced");
    }

    pub fn decide(&mut self, what: &str, file: &str, hunk: usize, note: &str) {
        self.send(json!({ "do": what, "file": file, "hunk": hunk, "note": note }));
        self.sync();
    }

    pub fn approve(&mut self, file: &str, hunk: usize) {
        self.decide("approve", file, hunk, "");
    }

    pub fn reject(&mut self, file: &str, hunk: usize, why: &str) {
        self.decide("reject", file, hunk, why);
    }

    pub fn approve_all(&mut self) {
        self.send(json!({ "do": "approve_all" }));
        self.sync();
    }

    /// Submit; the feedback it sent, if any.
    pub fn submit(&mut self) -> Option<String> {
        self.send(json!({ "do": "submit" }));
        let v = self.expect("submitted");
        v.0["message"].as_str().map(String::from)
    }

    pub fn quit(&mut self) {
        self.send(json!({ "do": "quit" }));
        self.expect("closed");
    }

    /// Wait for verdict to exit, and return its output.
    pub fn finish(&mut self) -> Output {
        if let Some(child) = self.child.take() {
            self.out = Some(child.wait_with_output().unwrap());
        }
        let out = self.out.take().expect("finished once");
        assert!(
            out.status.success(),
            "verdict failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// One state of a review.
pub struct Shown(pub Value);

impl Shown {
    pub fn files(&self) -> Vec<String> {
        self.0["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap().to_owned())
            .collect()
    }

    pub fn file(&self, path: &str) -> &Value {
        self.0["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("{path} not shown; shown: {:?}", self.files()))
    }

    pub fn status(&self, path: &str) -> String {
        self.file(path)["status"].as_str().unwrap().to_owned()
    }

    /// The file's old side, as the review compares it.
    pub fn old(&self, path: &str) -> String {
        self.file(path)["old"].as_str().unwrap().to_owned()
    }

    pub fn new_side(&self, path: &str) -> Option<String> {
        self.file(path)["new"].as_str().map(String::from)
    }

    pub fn hunks(&self, path: &str) -> usize {
        self.file(path)["hunks"].as_array().unwrap().len()
    }

    /// The changed lines of every hunk in `path`, `-old` and `+new`.
    pub fn changes(&self, path: &str) -> Vec<String> {
        self.file(path)["hunks"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|h| h["lines"].as_array().unwrap().iter())
            .map(|l| l.as_str().unwrap().to_owned())
            .filter(|l| l.starts_with(['-', '+']))
            .collect()
    }

    pub fn decision(&self, path: &str, hunk: usize) -> String {
        self.file(path)["hunks"][hunk]["decision"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

pub fn lines(text: &[&str]) -> String {
    text.iter().map(|l| format!("{l}\n")).collect()
}

/// Ten numbered lines, far enough apart that edits to the first and last make two
/// hunks.
pub fn ten() -> String {
    (1..=10).map(|i| format!("line {i}\n")).collect()
}

pub fn ten_with(edits: &[(usize, &str)]) -> String {
    (1..=10)
        .map(|i| match edits.iter().find(|e| e.0 == i) {
            Some((_, t)) => format!("{t}\n"),
            None => format!("line {i}\n"),
        })
        .collect()
}

// ---------------------------------------------------------------- the agent

/// A simulated Claude Code session working in `w`: its transcript and hook calls.
pub struct Agent<'a> {
    pub w: &'a World,
    pub id: String,
    pub transcript: PathBuf,
    /// The agent pack its hooks run with: `verdict hook --agent PACK`.
    pub pack: Option<&'static str>,
}

impl<'a> Agent<'a> {
    pub fn new(w: &'a World, id: &str) -> Agent<'a> {
        let transcript = w.root.join(format!("{id}.jsonl"));
        std::fs::write(&transcript, "").unwrap();
        Agent {
            w,
            id: id.to_owned(),
            transcript,
            pack: None,
        }
    }

    /// An agent whose hooks run `verdict hook --agent PACK`, for a pack that reads
    /// the same hook input as Claude Code's.
    pub fn with_pack(w: &'a World, id: &str, pack: &'static str) -> Agent<'a> {
        Agent {
            pack: Some(pack),
            ..Agent::new(w, id)
        }
    }

    /// `verdict hook`, with this agent's pack.
    fn hook_command(&self) -> Command {
        match self.pack {
            Some(p) => self.w.verdict(&["hook", "--agent", p]),
            None => self.w.verdict(&["hook"]),
        }
    }

    pub fn log(&self, v: Value) {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.transcript)
            .unwrap();
        writeln!(f, "{v}").unwrap();
    }

    pub fn hook_input(&self, event: &str, extra: Value) -> String {
        let mut v = json!({
            "hook_event_name": event,
            "session_id": self.id,
            "cwd": self.w.repo,
            "transcript_path": self.transcript,
        });
        if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
            m.extend(e);
        }
        v.to_string()
    }

    /// Fire a hook event that expects no UI (UserPromptSubmit, PreToolUse, PostToolUse, SessionEnd).
    pub fn fire_hook(&self, event: &str, extra: Value) -> String {
        run_hook_cmd(self.hook_command(), &self.hook_input(event, extra), event)
    }

    /// The user sends a prompt. Returns what the hook printed (feedback queued for
    /// this session, if any).
    pub fn prompt(&self, text: &str) -> String {
        self.log(json!({ "type": "user", "message": { "content": text } }));
        self.fire_hook("UserPromptSubmit", json!({ "prompt": text }))
    }

    pub fn tool(&self, name: &str, input: Value) {
        self.log(json!({
            "type": "assistant",
            "message": { "content": [{ "type": "tool_use", "name": name, "input": input }] }
        }));
        self.log(json!({
            "type": "user",
            "message": { "content": [{ "type": "tool_result", "content": "ok" }] }
        }));
    }

    /// The agent writes `path` with its Write tool.
    pub fn edit(&self, path: &str, text: &str) {
        let full = self.w.repo.join(path);
        let input = json!({ "file_path": full, "content": text });
        self.fire_hook(
            "PreToolUse",
            json!({ "tool_name": "Write", "tool_input": input }),
        );
        self.w.write(path, text);
        self.tool("Write", input);
    }

    /// The agent runs a shell command (simulated by `f`) through its Bash tool.
    pub fn bash(&self, command: &str, f: impl FnOnce()) {
        let input = json!({ "command": command });
        self.fire_hook(
            "PreToolUse",
            json!({ "tool_name": "Bash", "tool_input": input }),
        );
        f();
        self.fire_hook(
            "PostToolUse",
            json!({ "tool_name": "Bash", "tool_input": input }),
        );
        self.tool("Bash", input);
    }

    /// The agent runs git through its Bash tool.
    pub fn git(&self, args: &[&str]) {
        let cmd = format!("git {}", args.join(" "));
        self.bash(&cmd, || {
            self.w.git(args);
        });
    }

    pub fn says(&self, text: &str) {
        self.log(json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": text }] }
        }));
    }

    /// The agent finishes its turn: the Stop hook runs.
    pub fn stop(&self) -> Review {
        let input = self.hook_input("Stop", json!({}));
        Review::start(self.w, self.hook_command(), Some(input))
    }

    /// The Stop hook's verdict on the turn: `Some(reason)` sends the agent back to
    /// work, `None` lets it stop.
    pub fn blocked(out: &Output) -> Option<String> {
        let text = String::from_utf8_lossy(&out.stdout);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["decision"], "block");
        Some(v["reason"].as_str().unwrap().to_owned())
    }
}

/// Run a hook command with `input` on stdin, surfacing captured stderr if the
/// child exits early (including `BrokenPipe` while writing stdin).
fn run_hook_cmd(mut c: Command, input: &str, label: &str) -> String {
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let write_res = {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes())
    };
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "hook {label} failed ({}): stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    if let Err(e) = write_res {
        panic!(
            "writing hook {label} stdin failed ({e}); status={}; stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
        );
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Parse complete newline-terminated lines from `shown.jsonl`, ignoring any
/// incomplete trailing line currently being written by the child process.
fn parse_shown_lines(text: &str) -> Vec<Value> {
    let Some(end) = text.rfind('\n') else {
        return Vec::new();
    };
    text[..end]
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_ignores_incomplete_trailing_line_without_newline() {
        let w = World::new("shown-partial");
        let dir = w.root.join("script-partial");
        std::fs::create_dir_all(&dir).unwrap();
        let r = Review {
            child: None,
            dir: dir.clone(),
            seen: 0,
            out: None,
        };
        std::fs::write(dir.join("shown.jsonl"), "{\"event\":\"open").unwrap();
        assert!(r.shown().is_empty());

        std::fs::write(
            dir.join("shown.jsonl"),
            "{\"event\":\"open\"}\n{\"event\":\"reloa",
        )
        .unwrap();
        let got = r.shown();
        assert_eq!(got, vec![json!({ "event": "open" })]);
    }

    #[test]
    fn world_env_strips_verdict_inbox_and_git_overrides() {
        let w = World::new("world-env-strip");
        let mut cmd = Command::new("git");
        w.env(&mut cmd);
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == "VERDICT_INBOX" && v.is_none()),
            "VERDICT_INBOX should be stripped by World::env"
        );
        for &var in GIT_OVERRIDE_ENV_VARS {
            assert!(
                cmd.get_envs().any(|(k, v)| k == var && v.is_none()),
                "{var} should be stripped by World::env"
            );
        }
    }

    #[test]
    fn review_early_exit_includes_stderr_diagnostics() {
        let w = World::with("review-early-exit", &[("a.txt", "a\n")]);
        let mut r = w.review(&["--bogus-flag-for-test"]);
        let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            r.expect("open");
        }))
        .unwrap_err();
        let msg = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(
            msg.contains("stderr=") && msg.contains("--bogus-flag-for-test"),
            "expected stderr diagnostics in panic message, got: {msg}"
        );
    }

    #[test]
    fn agent_fire_hook_broken_pipe_includes_stderr_diagnostics() {
        let w = World::with("fire-hook-stderr", &[("a.txt", "a\n")]);
        let big_payload = "x".repeat(256 * 1024);
        let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_hook_cmd(
                w.verdict(&["hook", "--bogus-flag-for-test"]),
                &big_payload,
                "Stop",
            );
        }))
        .unwrap_err();
        let msg = err
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(
            msg.contains("stderr=") && msg.contains("--bogus-flag-for-test"),
            "expected stderr diagnostics in panic message, got: {msg}"
        );
    }
}
