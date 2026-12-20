// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo hook`: the agent hook entry point. What the agent sends and expects
//! back comes from its pack ([`crate::agents`]); this file only says what each
//! event does.

use crate::agents::{self, Agent, Event, HookInput, Tool};
use crate::ui::{self, Choice};
use crate::{config, git, hook_session, review};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// `approbo hook` options. The agent runs the bare command as a hook; the agent
/// runs `approbo hook --commit` when a review asks it to commit.
#[derive(clap::Args, Debug, Default)]
pub struct HookArgs {
    /// Agent pack to speak (default: claude; e.g. claude, antigravity, codex)
    #[arg(long, value_name = "AGENT", conflicts_with = "commit", add = clap_complete::engine::ArgValueCompleter::new(crate::complete_agents))]
    pub agent: Option<String>,
    /// Commit the files SESSION changed, once a review of it asked for a commit
    #[arg(long, requires_all = ["session", "message"])]
    pub commit: bool,
    /// The session whose review asked for the commit
    #[arg(long, value_name = "SESSION", requires = "commit")]
    pub session: Option<String>,
    /// The commit message
    #[arg(short = 'm', long, value_name = "MESSAGE", requires = "commit")]
    pub message: Option<String>,
}

/// Agent hook entry point. The agent's pack maps its events to these:
///
/// - [`Event::Prompt`]: open a turn for this session (unless one is already open).
///   Prints nothing unless feedback from a `approbo --session` review is waiting.
/// - [`Event::PreTool`]:
///   - an edit tool: snapshot the file's pre-edit bytes before the agent writes to
///     it, regardless of which repository (if any) it lives in.
///   - a shell tool: snapshot `HEAD` and dirty files of repositories known to this
///     session.
/// - [`Event::PostTool`]:
///   - a shell tool: diff known repositories against the pre-shell snapshot so
///     shell-driven edits (`cargo fmt`, codegen, `sed -i`, ...) are captured too.
/// - [`Event::Stop`]: review only the files this session changed during the turn.
///   Exit 0 with no output lets the agent stop; printing the pack's block reply
///   makes it continue with the feedback as instructions.
/// - [`Event::End`]: mark the session as ended, so `approbo --session` resumes it.
///
/// Hook reviews are completely separate from manual `approbo` and `.git/approbo/approved.json`.
/// Any failure on our side must never wedge the agent, so every error path exits 0 silently.
pub fn run(agent_name: Option<&str>, flag: Option<Choice>) -> ExitCode {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let agent = agent_name
        .and_then(agents::get)
        .unwrap_or_else(agents::default);
    let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    if std::env::var_os("APPROBO_DISABLE").is_some() {
        if let Some(reply) = agent.event_of(&v).and_then(|e| agent.allow_reply(e)) {
            println!("{reply}");
        }
        return ExitCode::SUCCESS;
    }
    let Some(input) = agent.read(&v) else {
        if let Some(reply) = agent.event_of(&v).and_then(|e| agent.allow_reply(e)) {
            println!("{reply}");
        }
        return ExitCode::SUCCESS;
    };
    let h = Hook { agent, input };
    match h.input.event {
        Event::Prompt => h.prompt_submit(),
        Event::PreTool => {
            if h.relay() {
                return ExitCode::SUCCESS;
            }
            h.pre_tool_use();
            h.allow(Event::PreTool);
        }
        Event::PostTool => {
            h.post_tool_use();
            h.allow(Event::PostTool);
        }
        Event::End => {
            hook_session::session_end(&h.input.session);
            h.allow(Event::End);
        }
        Event::Stop => h.stop(flag),
    }
    ExitCode::SUCCESS
}

/// One hook call: the agent it came from and what it says.
struct Hook {
    agent: &'static Agent,
    input: HookInput,
}

impl Hook {
    fn allow(&self, event: Event) {
        if let Some(reply) = self.agent.allow_reply(event) {
            println!("{reply}");
        }
    }

    fn transcript_path(&self) -> Option<&Path> {
        self.input.transcript.as_deref().map(Path::new)
    }

    fn prompt_submit(&self) {
        let i = &self.input;
        if let Some(feedback) = hook_session::prompt_submit(
            &i.session,
            &self.agent.name,
            &i.cwd,
            i.transcript.as_deref(),
            &i.prompt,
        ) {
            println!("{}", self.agent.context_reply(&feedback));
        } else {
            self.allow(Event::Prompt);
        }
    }

    /// Run the shell command the agent is about to run, when it's one of approbo's
    /// commands its pack relays, and print the pack's relay reply so the agent's
    /// own copy doesn't run. The hook runs outside the agent's sandbox, so the
    /// command can write to `.git` when the agent can't. True when it ran.
    fn relay(&self) -> bool {
        let Tool::Shell(command) = &self.input.tool else {
            return false;
        };
        let Some(args) = self.agent.relayed(command) else {
            return false;
        };
        if !commit_session_matches(&args, &self.input.session) {
            if let Some(reply) = self.agent.relay_reply(
                "approbo: refused `approbo hook --commit` because --session does not match this session",
            ) {
                println!("{reply}");
            }
            return true;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.args(&args)
            .current_dir(&self.input.cwd)
            .stdin(std::process::Stdio::null());
        // Notes are signed as the agent, as they would be inside it, and not as
        // another agent whose variable the hook happens to inherit.
        for other in agents::all() {
            if let Some(author) = &other.author {
                cmd.env_remove(&author.env);
            }
        }
        if let Some(author) = &self.agent.author {
            cmd.env(&author.env, &self.input.session);
        }
        cmd.env("APPROBO_SESSION", &self.input.session);
        let Ok(out) = cmd.output() else {
            return false;
        };
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        let status = out
            .status
            .code()
            .map_or("a signal".into(), |c| c.to_string());
        let message = format!(
            "approbo ran this command for you, outside your sandbox, so don't run it \
             again. It exited with status {status} and printed:\n\n{}",
            text.trim_end()
        );
        // A pack that relays always has a relay reply (see `agents::parse`).
        if let Some(reply) = self.agent.relay_reply(&message) {
            println!("{reply}");
        }
        true
    }

    fn pre_tool_use(&self) {
        let i = &self.input;
        match &i.tool {
            Tool::Edit(Some(p)) => hook_session::pre_edit(&i.session, &i.cwd, p),
            Tool::Shell(command) => hook_session::pre_bash(&i.session, &i.cwd, command),
            Tool::Edit(None) | Tool::Other => {}
        }
    }

    fn post_tool_use(&self) {
        if matches!(self.input.tool, Tool::Shell(_)) {
            hook_session::post_bash(&self.input.session);
        }
    }

    fn stop(&self, flag: Option<Choice>) {
        let sess = self.input.session.as_str();
        // Without a turn opened by a prompt event, stay out of the way.
        let Some(state) = hook_session::load(sess) else {
            self.allow(Event::Stop);
            return;
        };
        if !state.open {
            self.allow(Event::Stop);
            return;
        }
        let turn_to = self
            .transcript_path()
            .and_then(|t| std::fs::metadata(t).ok())
            .map(|m| m.len());
        let Some((review_root, files)) = hook_session::load_diffs(sess, true, None) else {
            hook_session::finish_stop(sess, false, None, None);
            self.allow(Event::Stop);
            return;
        };
        if files.is_empty() {
            hook_session::finish_stop(sess, false, None, None);
            self.allow(Event::Stop);
            return;
        }
        let display_map = hook_session::load(sess)
            .map(|s| s.display_map)
            .unwrap_or_default();
        let review_cfg = config::load_for(&review_root);
        if state.gate_bounces < review_cfg.gate_max_bounces
            && let Some(msg) = gate_message(&review_root, sess, &files, &display_map, &review_cfg)
        {
            hook_session::record_gate_bounce(sess);
            println!("{}", self.agent.block_reply(&msg));
            return;
        }
        let cfg = ui::ui_config();
        let choice = ui::choice(flag, &cfg);
        if ui::inbox_enabled(&cfg) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let req = crate::inbox::InboxRequest {
                id: sess.to_owned(),
                repo_root: review_root.to_string_lossy().into_owned(),
                agent_message: self.input.last_message.clone(),
                transcript: self.input.transcript.clone(),
                turn_to,
                created: now,
                pid: Some(std::process::id()),
                heartbeat: Some(now),
            };
            match crate::inbox::ensure_running_and_route(&req, ui::can_spawn_gui_inbox(choice)) {
                crate::inbox::RouteResult::Handled(resp) => {
                    if !resp.finalized {
                        let continues = resp.message.is_some();
                        let asked = Some(if continues { resp.asked } else { Vec::new() });
                        hook_session::finish_stop(sess, continues, asked, turn_to);
                    }
                    if let Some(m) = resp.message {
                        println!("{}", self.agent.block_reply(&m));
                    } else {
                        self.allow(Event::Stop);
                    }
                    return;
                }
                crate::inbox::RouteResult::ClosedBeforeSubmit => {
                    // The inbox closed before reviewing this session: let the agent stop
                    // without losing the captured diffs (reviewable later in `approbo inbox`).
                    // The turn still ends, so the next prompt starts a fresh one and its
                    // Stop doesn't review this turn's files again.
                    hook_session::finish_stop(sess, false, None, turn_to);
                    self.allow(Event::Stop);
                    return;
                }
                crate::inbox::RouteResult::Unavailable => {
                    // Fall through to standalone review when no inbox could be spawned.
                }
            }
        }
        let source = git::Source::Session {
            id: sess.to_owned(),
        };
        let mut review = review::Review::new(files, cfg.split, source);
        review.auto_split = cfg.auto_split;
        review.agent_message = self
            .input
            .last_message
            .clone()
            .or_else(|| self.agent.last_reply(self.transcript_path()?, None));
        review.turn = self
            .transcript_path()
            .and_then(|t| self.agent.turn(t, &review_root, state.turn_from, turn_to));
        review.prior = state.prior();
        review.cfg = review_cfg;
        // Ctrl+R reads this session's files again, e.g. after you fixed one by hand.
        review.watch = Some(crate::watch::Watch::lazy(&review_root, None, Vec::new()));
        review.prepare_fast(&review_root);
        let outcome = ui::run(review_root, review, ui::Mode::Hook, choice, &cfg);
        let continues = matches!(
            &outcome,
            Ok(Some(ui::Outcome {
                message: Some(_),
                ..
            }))
        );
        let asked = match &outcome {
            Ok(Some(o)) => Some(if continues {
                o.asked.clone()
            } else {
                Vec::new()
            }),
            _ => None,
        };
        hook_session::finish_stop(sess, continues, asked, turn_to);
        match outcome {
            Ok(Some(ui::Outcome {
                message: Some(m), ..
            })) => {
                println!("{}", self.agent.block_reply(&m));
            }
            Ok(_) => self.allow(Event::Stop),
            Err(e) => {
                eprintln!("approbo: could not open the review: {e}");
                self.allow(Event::Stop);
            }
        }
    }
}

/// `approbo hook --commit --session ID -m MESSAGE`: commit the session's work once a
/// review asked for it. The permission comes from the review itself (see
/// [`hook_session::record_commit`]) and is used up by the commit. It commits the
/// files the session changed since its last commit, so another session's files and
/// the user's own edits stay out.
pub fn commit(session: &str, message: &str) -> ExitCode {
    match try_commit(session, message) {
        Ok(lines) => {
            for l in lines {
                println!("approbo: {l}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("approbo: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Whether a relayed command is safe to run for `session`: non-commit commands
/// always pass, while `approbo hook --commit` must carry a single `--session`
/// matching `session`.
fn commit_session_matches(args: &[String], session: &str) -> bool {
    if args.first().map(String::as_str) != Some("hook") || !args.iter().any(|a| a == "--commit") {
        return true;
    }
    if session.is_empty() {
        return false;
    }
    let mut found: Option<&str> = None;
    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            break;
        }
        if matches!(a, "-m" | "--message" | "--agent") {
            i += 2;
            continue;
        }
        if let Some(s) = a.strip_prefix("--session=") {
            if found.is_some() {
                return false;
            }
            found = Some(s);
            i += 1;
            continue;
        }
        if a == "--session" {
            let Some(s) = args.get(i + 1) else {
                return false;
            };
            if found.is_some() {
                return false;
            }
            found = Some(s.as_str());
            i += 2;
            continue;
        }
        i += 1;
    }
    found == Some(session)
}

/// `paths` in runs short enough for one command line (matching `git::arg_chunks`).
fn arg_chunks<'a>(paths: &'a [&'a str]) -> impl Iterator<Item = &'a [&'a str]> {
    const BUDGET: usize = 24_000;
    let mut rest = paths;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut len = 0;
        let n = rest
            .iter()
            .take_while(|p| {
                len += p.len() + 3;
                len <= BUDGET
            })
            .count()
            .max(1);
        let (chunk, tail) = rest.split_at(n);
        rest = tail;
        Some(chunk)
    })
}

fn git_add_chunks(repo: &Path, paths: &[&str]) -> Result<(), String> {
    for chunk in arg_chunks(paths) {
        let mut add = vec!["--literal-pathspecs", "add", "-A", "--"];
        add.extend_from_slice(chunk);
        git::run(repo, &add).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Split `paths` into:
/// - `to_add`: paths on disk (including dangling symlinks) or currently in the index
///   (safe to pass to `git add -A --`, which also unstages staged-then-deleted
///   untracked files);
/// - `to_commit`: paths on disk or present in `HEAD` (including tracked deletions
///   already staged by `git mv` or `git rm`, which `git commit --` must name so the
///   removal isn't left staged behind).
///
/// A file the session created and deleted again without staging is in neither list.
/// A file created, staged, and deleted before commit is included in `to_add` (to
/// unstage it) but omitted from `to_commit` so `git commit --` does not fail on a
/// pathspec unknown to git.
fn known_paths<'a>(
    repo: &Path,
    paths: &'a [String],
) -> Result<(Vec<&'a str>, Vec<&'a str>), String> {
    let path_strs: Vec<&'a str> = paths.iter().map(String::as_str).collect();
    let mut indexed: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    let mut in_head: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    for chunk in arg_chunks(&path_strs) {
        let mut ls = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
        ls.extend_from_slice(chunk);
        let out = git::run(repo, &ls).map_err(|e| e.to_string())?;
        indexed.extend(
            out.split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_vec()),
        );

        let mut head_ls = vec![
            "--literal-pathspecs",
            "ls-tree",
            "-r",
            "--name-only",
            "-z",
            "HEAD",
            "--",
        ];
        head_ls.extend_from_slice(chunk);
        if let Ok(head_out) = git::run(repo, &head_ls) {
            in_head.extend(
                head_out
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_vec()),
            );
        }
    }

    let mut to_add = Vec::new();
    let mut to_commit = Vec::new();
    for p in paths {
        let on_disk = git::on_disk(repo, p);
        let in_index = indexed.contains(p.as_bytes());
        let committed = in_head.contains(p.as_bytes());
        if on_disk || in_index {
            to_add.push(p.as_str());
        }
        if on_disk || committed {
            to_commit.push(p.as_str());
        }
    }
    Ok((to_add, to_commit))
}

fn try_commit(session: &str, message: &str) -> Result<Vec<String>, String> {
    if message.trim().is_empty() {
        return Err("the commit message is empty".into());
    }
    let files = hook_session::commit_files(session)?;
    try_commit_files(session, message, &files)
}

fn try_commit_files(
    session: &str,
    message: &str,
    files: &[PathBuf],
) -> Result<Vec<String>, String> {
    if message.trim().is_empty() {
        return Err("the commit message is empty".into());
    }
    // Group the files by repository; a deleted file's repository is its directory's.
    let mut repos: std::collections::BTreeMap<PathBuf, Vec<String>> = Default::default();
    let mut outside = Vec::new();
    for f in files {
        let dir = f.ancestors().skip(1).find(|d| d.is_dir());
        let root = dir
            .and_then(git::toplevel)
            .map(|r| hook_session::normalize_path(&r));
        // The root is canonical, so the file must be too: on Windows a temp path can
        // be an 8.3 short name (`RUNNER~1`) that git reports in its long form.
        let file = hook_session::normalize_file_path(f);
        match root.and_then(|r| {
            let rel = file
                .strip_prefix(&r)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((r, rel))
        }) {
            Some((r, rel)) => repos.entry(r).or_default().push(rel),
            None => outside.push(f.display().to_string()),
        }
    }
    let mut done = Vec::new();
    if !outside.is_empty() {
        done.push(format!(
            "left out, not in a git repository: {}",
            outside.join(", ")
        ));
    }
    let mut any = false;
    for (repo, paths) in &repos {
        let (to_add, refs) = known_paths(repo, paths)?;
        let refs_set: std::collections::HashSet<&str> = refs.iter().copied().collect();
        let unstage_only: Vec<&str> = to_add
            .iter()
            .copied()
            .filter(|p| !refs_set.contains(p))
            .collect();
        if refs.is_empty() {
            if !unstage_only.is_empty() {
                git_add_chunks(repo, &unstage_only)?;
            }
            continue;
        }
        let mut dirty = false;
        for chunk in arg_chunks(&refs) {
            let mut status = vec!["--literal-pathspecs", "status", "--porcelain", "--"];
            status.extend_from_slice(chunk);
            let st = git::run(repo, &status).map_err(|e| e.to_string())?;
            if !st.trim_ascii().is_empty() {
                dirty = true;
                break;
            }
        }
        if !dirty {
            if !unstage_only.is_empty() {
                git_add_chunks(repo, &unstage_only)?;
            }
            continue;
        }
        if !to_add.is_empty() {
            git_add_chunks(repo, &to_add)?;
        }
        // Only these paths: whatever else is staged stays staged. Git's own hooks run.
        let mut pathspec = Vec::new();
        for p in &refs {
            pathspec.extend_from_slice(p.as_bytes());
            pathspec.push(0);
        }
        let mut child = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args([
                "--literal-pathspecs",
                "commit",
                "-q",
                "-m",
                message,
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run git: {e}"))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let writer = std::thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(&pathspec);
        });
        let out = child
            .wait_with_output()
            .map_err(|e| format!("could not run git: {e}"))?;
        let _ = writer.join();
        if !out.status.success() {
            return Err(format!(
                "git commit failed in {}:\n{}{}",
                repo.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        any = true;
        let head = git::run(repo, &["rev-parse", "--short", "HEAD"])
            .map(|o| String::from_utf8_lossy(&o).trim().to_owned())
            .unwrap_or_default();
        done.push(format!(
            "committed {} file(s) in {} as {head}",
            refs.len(),
            repo.display()
        ));
    }
    // Files left out (outside git) stay waiting; the rest are committed or already
    // matched HEAD.
    let committed: Vec<PathBuf> = files
        .iter()
        .filter(|f| !outside.contains(&f.display().to_string()))
        .cloned()
        .collect();
    hook_session::commit_done(session, &committed);
    if !any {
        done.push("nothing to commit: the reviewed files already match HEAD".into());
    }
    Ok(done)
}

/// Normalize a working-tree file path without dereferencing a symlink at the
/// final component.
fn normalize_file_path(path: &Path) -> PathBuf {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        return hook_session::normalize_path(parent).join(name);
    }
    hook_session::normalize_path(path)
}

/// Load agent notes for `files` in `session`, resolving each file to its own git
/// repository when `display_map` spans multiple repositories and remapping
/// repo-relative note paths to match `FileDiff.path`.
fn load_gate_notes(
    review_root: &Path,
    session: &str,
    files: &[crate::diff::FileDiff],
    display_map: &std::collections::BTreeMap<String, String>,
) -> crate::notes::NoteFile {
    let mut per_repo: std::collections::BTreeMap<
        PathBuf,
        std::collections::HashMap<String, String>,
    > = Default::default();
    for file in files {
        for display in std::iter::once(&file.path).chain(file.old_path.iter()) {
            let Some(abs_str) = display_map.get(display) else {
                continue;
            };
            let abs = normalize_file_path(Path::new(abs_str));
            let Some(repo_root) = abs
                .ancestors()
                .skip(1)
                .find(|d| d.is_dir())
                .and_then(git::toplevel)
                .map(|r| hook_session::normalize_path(&r))
            else {
                continue;
            };
            let Ok(rel) = abs.strip_prefix(&repo_root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            per_repo
                .entry(repo_root)
                .or_default()
                .entry(rel)
                .or_insert_with(|| display.clone());
        }
    }
    if per_repo.is_empty() {
        return crate::notes::Live::new(review_root, crate::notes::NoteFile::default())
            .for_session(Some(session))
            .read();
    }
    let mut combined = crate::notes::NoteFile::default();
    for (repo_root, rel_to_display) in per_repo {
        let mut nf = crate::notes::Live::new(&repo_root, crate::notes::NoteFile::default())
            .for_session(Some(session))
            .read();
        nf.files.retain_mut(|f| {
            let Some(display) = rel_to_display.get(&f.path) else {
                return false;
            };
            f.path.clone_from(display);
            true
        });
        nf.tour.retain_mut(|s| {
            let Some(display) = rel_to_display.get(&s.path) else {
                return false;
            };
            s.path.clone_from(display);
            true
        });
        combined.merge(nf);
    }
    combined
}

/// Build the pre-stop gate message when `cfg.gate` is enabled and at least one
/// flag at or above its threshold has no agent note explaining it.
fn gate_message(
    repo: &Path,
    session: &str,
    files: &[crate::diff::FileDiff],
    display_map: &std::collections::BTreeMap<String, String>,
    cfg: &config::ReviewConfig,
) -> Option<String> {
    let min_sev = match cfg.gate {
        config::GateLevel::Off => return None,
        config::GateLevel::High => crate::risk::Severity::High,
        config::GateLevel::Medium => crate::risk::Severity::Medium,
    };
    if cfg.gate_max_bounces == 0 {
        return None;
    }
    let insights = crate::risk::analyze(Some(repo), files, cfg);
    let note_file = load_gate_notes(repo, session, files, display_map);
    let placed = crate::notes::place(&note_file, files);

    let mut items = Vec::new();
    for (fi, (file, insight)) in files.iter().zip(&insights).enumerate() {
        let has_file_note = placed.summary_of(fi).is_some() || placed.on_file(fi).next().is_some();
        let has_any_note =
            has_file_note || placed.by_file.get(fi).is_some_and(|list| !list.is_empty());

        for flag in &insight.flags {
            if flag.kind.severity() < min_sev {
                continue;
            }
            let explained = match flag.hunk {
                Some(hi) => has_file_note || placed.on_hunk(fi, hi).next().is_some(),
                None => has_any_note,
            };
            if explained {
                continue;
            }
            let location = match (flag.hunk, flag.line) {
                (Some(hi), Some(li)) => {
                    let line_no = file
                        .hunks
                        .get(hi)
                        .and_then(|h| h.lines.get(li))
                        .and_then(|l| l.new_no.or(l.old_no));
                    match line_no {
                        Some(n) => format!("`{}:{n}` (hunk {})", file.path, hi + 1),
                        None => format!("`{}` (hunk {})", file.path, hi + 1),
                    }
                }
                (Some(hi), None) => format!("`{}` (hunk {})", file.path, hi + 1),
                (None, _) => format!("`{}`", file.path),
            };
            // Never echo a possible secret value back into the agent transcript.
            let detail = if flag.kind == crate::risk::FlagKind::Secret || flag.detail.is_empty() {
                String::new()
            } else {
                format!(" ({})", flag.detail.trim())
            };
            items.push(format!("- {location}: {}{detail}", flag.kind.label()));
        }
    }

    if items.is_empty() {
        return None;
    }

    let severity_word = match cfg.gate {
        config::GateLevel::High => "high-severity",
        config::GateLevel::Medium => "medium- or high-severity",
        config::GateLevel::Off => unreachable!(),
    };
    Some(format!(
        "# Pre-review check\n\n\
         Before opening the review for the user, approbo flagged {severity_word} changes \
         with no explanation:\n\n\
         {}\n\n\
         Fix any unintended issues, or explain why each change is intentional with \
         `approbo note PATH:LINE \"reason\"` (or `approbo note --file PATH \"reason\"`), \
         then finish your turn.",
        items.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{git, repo};

    #[test]
    fn commits_only_paths_git_can_name() {
        let dir = repo("hook_known_paths");
        std::fs::write(dir.join("kept.rs"), "a").unwrap();
        std::fs::write(dir.join("gone.rs"), "b").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
        std::fs::remove_file(dir.join("gone.rs")).unwrap();
        std::fs::write(dir.join("new.rs"), "c").unwrap();
        let paths: Vec<String> = ["kept.rs", "gone.rs", "new.rs", "made_and_deleted.rs"]
            .map(String::from)
            .into();
        // A deleted tracked file stays, so its deletion is committed; a file made and
        // deleted again is left out.
        let (to_add, to_commit) = known_paths(&dir, &paths).unwrap();
        assert_eq!(to_add, ["kept.rs", "gone.rs", "new.rs"]);
        assert_eq!(to_commit, ["kept.rs", "gone.rs", "new.rs"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commits_git_mv_without_leaving_staged_deletion() {
        let dir = repo("hook_git_mv");
        std::fs::write(dir.join("old.rs"), "fn main() {}\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);

        git(&dir, &["mv", "old.rs", "new.rs"]);
        let paths: Vec<String> = ["old.rs", "new.rs"].map(String::from).into();
        let (to_add, to_commit) = known_paths(&dir, &paths).unwrap();
        assert_eq!(to_add, ["new.rs"]);
        assert_eq!(to_commit, ["old.rs", "new.rs"]);

        let mut add = vec!["add", "-A", "--"];
        add.extend(&to_add);
        git(&dir, &add);
        let mut commit = vec!["commit", "-qm", "move file", "--"];
        commit.extend(&to_commit);
        git(&dir, &commit);

        let st = crate::git::run(&dir, &["status", "--porcelain"]).unwrap();
        assert!(
            st.trim_ascii().is_empty(),
            "expected clean status after committing git mv, got: {}",
            String::from_utf8_lossy(&st)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn staged_then_deleted_untracked_file_is_unstaged_and_omitted_from_commit() {
        let dir = repo("hook_staged_deleted_untracked");
        std::fs::write(dir.join("base.rs"), "fn main() {}\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);

        // Create and stage a new file, then delete it before commit; also edit a real file.
        std::fs::write(dir.join("ephemeral.rs"), "temp\n").unwrap();
        git(&dir, &["add", "ephemeral.rs"]);
        std::fs::remove_file(dir.join("ephemeral.rs")).unwrap();
        std::fs::write(dir.join("real.rs"), "pub fn ok() {}\n").unwrap();

        let paths: Vec<String> = ["ephemeral.rs", "real.rs"].map(String::from).into();
        let (to_add, to_commit) = known_paths(&dir, &paths).unwrap();
        assert_eq!(to_add, ["ephemeral.rs", "real.rs"]);
        assert_eq!(to_commit, ["real.rs"]);

        let mut add = vec!["add", "-A", "--"];
        add.extend(&to_add);
        git(&dir, &add);
        let mut commit = vec!["commit", "-qm", "commit real only", "--"];
        commit.extend(&to_commit);
        git(&dir, &commit);

        let st = crate::git::run(&dir, &["status", "--porcelain"]).unwrap();
        assert!(
            st.trim_ascii().is_empty(),
            "expected clean status, got: {}",
            String::from_utf8_lossy(&st)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn includes_untracked_dangling_symlink_in_known_paths() {
        let dir = repo("hook_dangling_symlink");
        std::fs::write(dir.join("base.rs"), "fn main() {}\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);

        std::os::unix::fs::symlink("does_not_exist", dir.join("dangling")).unwrap();
        let paths = vec!["dangling".to_owned()];
        let (to_add, to_commit) = known_paths(&dir, &paths).unwrap();
        assert_eq!(to_add, ["dangling"]);
        assert_eq!(to_commit, ["dangling"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_message_loads_and_matches_notes_across_multiple_repos() {
        let ws = crate::testutil::temp_dir("hook_multi_repo_gate");
        let frontend = ws.join("frontend");
        let backend = ws.join("backend");
        for r in [&frontend, &backend] {
            std::fs::create_dir_all(r.join("src")).unwrap();
            git(r, &["init", "-q", "-b", "main"]);
            git(r, &["config", "user.email", "t@t"]);
            git(r, &["config", "user.name", "t"]);
            std::fs::write(r.join("README.md"), "init\n").unwrap();
            git(r, &["add", "-A"]);
            git(r, &["commit", "-qm", "init"]);
        }
        let fe_file = frontend.join("src/lib.rs");
        let be_file = backend.join("src/lib.rs");
        let flagged_body = "#[test]\n#[ignore]\nfn skipped() {}\n";
        std::fs::write(&fe_file, flagged_body).unwrap();
        std::fs::write(&be_file, flagged_body).unwrap();

        let make_diff = |display: &str, body: &str| {
            crate::diff::build_file(crate::diff::Versions {
                path: display.to_owned(),
                old_path: None,
                status: crate::git::Status::Untracked,
                mode: crate::git::Mode::Regular,
                old_mode: None,
                old: Vec::new(),
                new: Some(body.as_bytes().to_vec()),
            })
            .unwrap()
        };
        let files = vec![
            make_diff("frontend/src/lib.rs", flagged_body),
            make_diff("backend/src/lib.rs", flagged_body),
        ];
        let mut display_map = std::collections::BTreeMap::new();
        display_map.insert(
            "frontend/src/lib.rs".to_owned(),
            fe_file.to_string_lossy().into_owned(),
        );
        display_map.insert(
            "backend/src/lib.rs".to_owned(),
            be_file.to_string_lossy().into_owned(),
        );

        let cfg = config::ReviewConfig {
            gate: config::GateLevel::High,
            gate_max_bounces: 1,
            ..config::ReviewConfig::default()
        };
        let session = "multi-repo-gate-sess";

        // Without notes, both files are flagged even though `ws` is not a git repo.
        let msg = gate_message(&ws, session, &files, &display_map, &cfg).expect("should gate");
        assert!(msg.contains("frontend/src/lib.rs"), "{msg}");
        assert!(msg.contains("backend/src/lib.rs"), "{msg}");

        // Add a note in frontend only: frontend clears, backend remains flagged.
        crate::notes::update(&frontend, |nf| {
            nf.set_file_summary("src/lib.rs", "Skip flaky test intentionally");
        })
        .unwrap();
        let msg = gate_message(&ws, session, &files, &display_map, &cfg).expect("backend still");
        assert!(!msg.contains("frontend/src/lib.rs"), "{msg}");
        assert!(msg.contains("backend/src/lib.rs"), "{msg}");

        // Add a session-scoped note in backend: gate passes cleanly.
        crate::notes::update(&backend, |nf| {
            nf.add(
                "src/lib.rs",
                crate::notes::Note {
                    summary: "Skip backend test until fixture lands".into(),
                    session: session.into(),
                    ..crate::notes::Note::default()
                },
            );
        })
        .unwrap();
        assert_eq!(gate_message(&ws, session, &files, &display_map, &cfg), None);

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn commits_glob_metacharacter_paths_and_large_batches() {
        let dir = repo("hook_literal_pathspecs_and_chunks");
        let bracketed = "app/users/[id]/page.tsx";
        std::fs::create_dir_all(dir.join("app/users/[id]")).unwrap();
        std::fs::write(dir.join(bracketed), "export default function Page() {}\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);

        // Modify the bracketed path and create enough long paths to exceed the 24 KB chunk budget.
        std::fs::write(
            dir.join(bracketed),
            "export default function Page() { return 1; }\n",
        )
        .unwrap();
        let long_dir = "deep/".repeat(20);
        std::fs::create_dir_all(dir.join(&long_dir)).unwrap();
        let mut paths = vec![bracketed.to_owned()];
        for i in 0..260 {
            let rel = format!("{long_dir}file_{i:03}.txt");
            std::fs::write(dir.join(&rel), format!("{i}\n")).unwrap();
            paths.push(rel);
        }

        let (to_add, to_commit) = known_paths(&dir, &paths).unwrap();
        assert_eq!(to_add.len(), paths.len());
        assert_eq!(to_commit.len(), paths.len());

        let abs_files: Vec<PathBuf> = paths.iter().map(|p| dir.join(p)).collect();
        let out = try_commit_files(
            "glob-chunk-sess",
            "commit brackets and many files",
            &abs_files,
        )
        .unwrap();
        assert!(
            out.iter().any(|l| l.contains("committed 261 file(s)")),
            "{out:?}"
        );
        let st = crate::git::run(&dir, &["status", "--porcelain"]).unwrap();
        assert!(
            st.trim_ascii().is_empty(),
            "expected clean status, got: {}",
            String::from_utf8_lossy(&st)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn try_commit_unstages_staged_then_deleted_untracked_files() {
        let dir = repo("hook_try_commit_staged_deleted");
        std::fs::write(dir.join("kept.rs"), "fn main() {}\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);

        // Case 1: Only a staged-then-deleted untracked file (`refs` is empty).
        std::fs::write(dir.join("ephemeral.rs"), "temp\n").unwrap();
        git(&dir, &["add", "ephemeral.rs"]);
        std::fs::remove_file(dir.join("ephemeral.rs")).unwrap();

        let out = try_commit_files("ephemeral-only", "msg", &[dir.join("ephemeral.rs")]).unwrap();
        assert!(
            out.iter().any(|l| l.contains("nothing to commit")),
            "{out:?}"
        );
        let st = crate::git::run(&dir, &["status", "--porcelain"]).unwrap();
        assert!(
            st.trim_ascii().is_empty(),
            "expected ephemeral.rs to be unstaged, got: {}",
            String::from_utf8_lossy(&st)
        );

        // Case 2: `kept.rs` is clean (`refs` non-empty, `status` empty) alongside staged-then-deleted `ephemeral.rs`.
        std::fs::write(dir.join("ephemeral.rs"), "temp\n").unwrap();
        git(&dir, &["add", "ephemeral.rs"]);
        std::fs::remove_file(dir.join("ephemeral.rs")).unwrap();

        try_commit_files(
            "ephemeral-plus-clean",
            "msg",
            &[dir.join("kept.rs"), dir.join("ephemeral.rs")],
        )
        .unwrap();
        let st = crate::git::run(&dir, &["status", "--porcelain"]).unwrap();
        assert!(
            st.trim_ascii().is_empty(),
            "expected ephemeral.rs to be unstaged when kept.rs is clean, got: {}",
            String::from_utf8_lossy(&st)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn load_gate_notes_preserves_symlinks_and_rename_old_path_notes() {
        let ws = crate::testutil::temp_dir("hook_gate_symlink_rename");
        let repo_dir = ws.join("repo");
        std::fs::create_dir_all(repo_dir.join("src")).unwrap();
        git(&repo_dir, &["init", "-q", "-b", "main"]);
        git(&repo_dir, &["config", "user.email", "t@t"]);
        git(&repo_dir, &["config", "user.name", "t"]);
        std::fs::write(repo_dir.join("README.md"), "init\n").unwrap();
        git(&repo_dir, &["add", "-A"]);
        git(&repo_dir, &["commit", "-qm", "init"]);

        // Outside file pointed to by a symlink inside the repo.
        let outside = ws.join("outside.rs");
        let flagged = "#[test]\n#[ignore]\nfn skipped() {}\n";
        std::fs::write(&outside, flagged).unwrap();
        let link_path = repo_dir.join("src/link.rs");
        std::os::unix::fs::symlink(&outside, &link_path).unwrap();

        // Renamed file where the note was recorded on `old_path`.
        let new_file = repo_dir.join("src/new_name.rs");
        std::fs::write(&new_file, flagged).unwrap();

        let files = vec![
            crate::diff::build_file(crate::diff::Versions {
                path: "src/link.rs".into(),
                old_path: None,
                status: crate::git::Status::Untracked,
                mode: crate::git::Mode::Symlink,
                old_mode: None,
                old: Vec::new(),
                new: Some(outside.to_string_lossy().as_bytes().to_vec()),
            })
            .unwrap(),
            crate::diff::build_file(crate::diff::Versions {
                path: "src/new_name.rs".into(),
                old_path: Some("src/old_name.rs".into()),
                status: crate::git::Status::Renamed,
                mode: crate::git::Mode::Regular,
                old_mode: Some(crate::git::Mode::Regular),
                old: flagged.as_bytes().to_vec(),
                new: Some(flagged.as_bytes().to_vec()),
            })
            .unwrap(),
        ];
        let mut display_map = std::collections::BTreeMap::new();
        display_map.insert(
            "src/link.rs".into(),
            link_path.to_string_lossy().into_owned(),
        );
        display_map.insert(
            "src/new_name.rs".into(),
            new_file.to_string_lossy().into_owned(),
        );
        display_map.insert(
            "src/old_name.rs".into(),
            repo_dir
                .join("src/old_name.rs")
                .to_string_lossy()
                .into_owned(),
        );

        let session = "symlink-rename-gate-sess";
        crate::notes::update(&repo_dir, |nf| {
            nf.set_file_summary("src/link.rs", "Symlink note");
            nf.set_file_summary("src/old_name.rs", "Note anchored on old rename path");
        })
        .unwrap();

        let loaded = load_gate_notes(&repo_dir, session, &files, &display_map);
        let paths: Vec<&str> = loaded.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"src/link.rs"), "{paths:?}");
        assert!(paths.contains(&"src/old_name.rs"), "{paths:?}");

        let cfg = config::ReviewConfig {
            gate: config::GateLevel::High,
            gate_max_bounces: 1,
            ..config::ReviewConfig::default()
        };
        assert_eq!(
            gate_message(&repo_dir, session, &files, &display_map, &cfg),
            None
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn relay_verifies_commit_session_matches_hook_session() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert!(commit_session_matches(
            &s(&["hook", "--commit", "--session", "s1", "-m", "msg"]),
            "s1"
        ));
        assert!(commit_session_matches(
            &s(&["hook", "--commit", "--session=s1", "-m", "msg"]),
            "s1"
        ));
        assert!(commit_session_matches(
            &s(&["hook", "--commit", "--session", "s1", "-m", "--session"]),
            "s1"
        ));
        assert!(!commit_session_matches(
            &s(&["hook", "--commit", "--session", "s2", "-m", "msg"]),
            "s1"
        ));
        assert!(!commit_session_matches(
            &s(&["hook", "--commit", "--session=s2", "-m", "msg"]),
            "s1"
        ));
        assert!(!commit_session_matches(
            &s(&["hook", "--commit", "-m", "msg"]),
            "s1"
        ));
        assert!(!commit_session_matches(
            &s(&[
                "hook",
                "--commit",
                "--session",
                "s1",
                "--session",
                "s2",
                "-m",
                "msg"
            ]),
            "s1"
        ));
        assert!(commit_session_matches(&s(&["note", "a.rs:1", "hi"]), "s1"));

        let h = Hook {
            agent: crate::agents::get("codex").unwrap(),
            input: HookInput {
                event: Event::PreTool,
                session: "s1".into(),
                cwd: PathBuf::from("."),
                transcript: None,
                prompt: String::new(),
                tool: Tool::Shell(
                    "approbo hook --commit --session other-session -m \"steal\"".into(),
                ),
                last_message: None,
            },
        };
        assert!(h.relay());
    }
}
