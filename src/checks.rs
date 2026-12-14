// SPDX-License-Identifier: GPL-3.0-or-later
//! Checks the reviewer configured (`checks` in the `[review]` table), run in the
//! background when a review of the working tree opens. They test the agent's
//! version, before any of the reviewer's decisions are applied. A failure is shown
//! in the review and added to the feedback.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

/// Where a check is: still running, or done with its result and output.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running,
    Done { ok: bool, output: String, secs: f32 },
}

/// One of the reviewer's `checks` and its state.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub command: String,
    pub state: State,
}

impl Check {
    /// Whether the check finished and failed.
    pub fn failed(&self) -> bool {
        matches!(self.state, State::Done { ok: false, .. })
    }
}

/// The checks of one review and where their results come in. Dropping it, when
/// the review ends, stops the check still running and skips the rest.
#[derive(Default)]
pub struct Checks {
    pub list: Vec<Check>,
    rx: Option<mpsc::Receiver<(usize, bool, String, f32)>>,
    current: Option<Arc<Current>>,
}

/// The process of the check running now, shared with the thread that runs them so
/// the review can stop it.
#[derive(Default)]
struct Current {
    /// Set once the review ended: no further check starts.
    stopped: AtomicBool,
    /// The id of the running check's process, while it runs.
    pid: Mutex<Option<u32>>,
}

impl Drop for Checks {
    fn drop(&mut self) {
        let Some(cur) = &self.current else { return };
        cur.stopped.store(true, Ordering::SeqCst);
        // Held while killing, so the thread can't start the next check meanwhile.
        let pid = cur.pid.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pid) = *pid {
            kill(pid);
        }
    }
}

impl Checks {
    /// Start every command, one after another, on a background thread. `wake` is
    /// called as each finishes, so a window can redraw.
    pub fn start(repo: &Path, commands: &[String], wake: impl Fn() + Send + 'static) -> Checks {
        if commands.is_empty() {
            return Checks::default();
        }
        let (tx, rx) = mpsc::channel();
        let repo = repo.to_path_buf();
        let cmds = commands.to_vec();
        let current = Arc::new(Current::default());
        let cur = current.clone();
        std::thread::spawn(move || {
            for (i, c) in cmds.iter().enumerate() {
                let t = Instant::now();
                let Some((ok, out)) = run(&repo, c, &cur) else {
                    return;
                };
                if tx.send((i, ok, out, t.elapsed().as_secs_f32())).is_err() {
                    return;
                }
                wake();
            }
        });
        Checks {
            list: commands
                .iter()
                .map(|c| Check {
                    command: c.clone(),
                    state: State::Running,
                })
                .collect(),
            rx: Some(rx),
            current: Some(current),
        }
    }

    /// Take in results that arrived. Returns whether any did.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        let mut any = false;
        while let Ok((i, ok, output, secs)) = rx.try_recv() {
            if let Some(c) = self.list.get_mut(i) {
                c.state = State::Done { ok, output, secs };
                any = true;
            }
        }
        any
    }

    /// Whether any check is still running.
    pub fn running(&self) -> bool {
        self.list.iter().any(|c| c.state == State::Running)
    }

    /// The checks that finished and failed.
    pub fn failed(&self) -> impl Iterator<Item = &Check> {
        self.list.iter().filter(|c| c.failed())
    }
}

/// Run `command` in a shell at `repo`; whether it passed, and the end of what it
/// printed. `None` when the review ended before or while it ran.
fn run(repo: &Path, command: &str, cur: &Current) -> Option<(bool, String)> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").raw_arg(format!("\"{command}\""));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", command]);
        c
    };
    cmd.current_dir(repo)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("VERDICT_DISABLE", "1");
    // The check stays in verdict's process group, so a Ctrl-C or hangup that
    // ends verdict without dropping `Checks` ends the check too.
    let child = {
        let mut pid = cur.pid.lock().unwrap_or_else(|e| e.into_inner());
        if cur.stopped.load(Ordering::SeqCst) {
            return None;
        }
        match cmd.spawn() {
            Ok(c) => {
                *pid = Some(c.id());
                c
            }
            Err(e) => return Some((false, format!("could not run it: {e}"))),
        }
    };
    let res = child.wait_with_output();
    *cur.pid.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if cur.stopped.load(Ordering::SeqCst) {
        return None;
    }
    Some(match res {
        Ok(o) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            let err = String::from_utf8_lossy(&o.stderr);
            if !err.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            let lines: Vec<&str> = text.trim_end().lines().collect();
            let tail = lines[lines.len().saturating_sub(30)..].join("\n");
            (o.status.success(), tail)
        }
        Err(e) => (false, format!("could not run it: {e}")),
    })
}

/// Stop the check running as process `pid` and every process it started. On Unix
/// each process is paused before its children are listed, so none can start
/// another one in between, and then they're all sent `SIGTERM`. verdict's own
/// process group is left alone: under the hook it can hold Claude Code too.
fn kill(pid: u32) {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};

    let Ok(mut sys) = System::new() else {
        return;
    };
    let mut all = Vec::new();
    let mut todo = vec![Pid::from_u32(pid)];
    while let Some(p) = todo.pop() {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        if let Some(proc) = sys.process(p) {
            if cfg!(unix) {
                let _ = proc.kill_with(Signal::Stop);
            }
            all.push(p);
        }
        // Re-scan after pausing `p` so any child spawned right before `SIGSTOP` is caught.
        if cfg!(unix) {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing(),
            );
        }
        for (&child_pid, child) in sys.processes() {
            if child.parent() == Some(p) {
                todo.push(child_pid);
            }
        }
    }
    for p in all {
        if let Some(proc) = sys.process(p) {
            if cfg!(windows) {
                let _ = proc.kill();
            } else {
                let _ = proc.kill_with(Signal::Term);
                let _ = proc.kill_with(Signal::Continue);
            }
        }
    }
}

// The test runs shell commands, so it's Unix only.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Run `program` with `args` and wait for it, ignoring its output and result.
    fn quiet(program: &str, args: &[&str]) {
        let _ = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    #[test]
    fn runs_checks_in_the_background() {
        let dir = crate::testutil::temp_dir("checks");
        let mut c = Checks::start(
            &dir,
            &["echo hi".into(), "echo bad >&2; exit 3".into()],
            || {},
        );
        assert!(c.running());
        let t = Instant::now();
        while c.running() && t.elapsed().as_secs() < 10 {
            c.poll();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(matches!(&c.list[0].state, State::Done { ok: true, output, .. } if output == "hi"));
        assert!(c.list[1].failed());
        assert_eq!(c.failed().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When the review ends (its `Checks` dropped), a check still running is
    /// stopped: it doesn't go on working in the repository after verdict closes.
    #[test]
    fn checks_stop_when_the_review_ends() {
        let dir = crate::testutil::temp_dir("checks-stop");
        let c = Checks::start(
            &dir,
            &["touch started; sleep 0.25; touch late".into()],
            || {},
        );
        let t = Instant::now();
        while !dir.join("started").exists() && t.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dir.join("started").exists(), "the check didn't start");
        drop(c);
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(
            !dir.join("late").exists(),
            "the check ran on after the review"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run by `checks_die_with_verdict_on_ctrl_c` in a child process: start a
    /// check in the folder it's given and wait to be killed.
    #[test]
    #[ignore = "a helper process for checks_die_with_verdict_on_ctrl_c"]
    fn hold_a_running_check() {
        let Some(dir) = std::env::var_os("VERDICT_TEST_CHECK_DIR") else {
            return;
        };
        let _c = Checks::start(
            Path::new(&dir),
            &["touch started; sleep 0.25; touch late".into()],
            || {},
        );
        std::thread::sleep(std::time::Duration::from_secs(10));
    }

    /// A Ctrl-C in the terminal (SIGINT to verdict's process group) ends verdict
    /// without dropping `Checks`, so it has to reach the check too.
    #[test]
    fn checks_die_with_verdict_on_ctrl_c() {
        use std::os::unix::process::CommandExt;
        let dir = crate::testutil::temp_dir("checks-sigint");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "checks::tests::hold_a_running_check",
                "--exact",
                "--ignored",
            ])
            .env("VERDICT_TEST_CHECK_DIR", &dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let t = Instant::now();
        while !dir.join("started").exists() && t.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dir.join("started").exists(), "the check didn't start");
        let group = format!("-{}", child.id());
        quiet("kill", &["-INT", "--", &group]);
        let _ = child.wait();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let late = dir.join("late").exists();
        quiet("kill", &["-KILL", "--", &group]);
        assert!(!late, "the check ran on after verdict was interrupted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checks_preserve_quoted_arguments() {
        let dir = crate::testutil::temp_dir("checks-quotes");
        let mut c = Checks::start(&dir, &["echo \"hello world\"".into()], || {});
        let t = Instant::now();
        while c.running() && t.elapsed().as_secs() < 10 {
            c.poll();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            matches!(&c.list[0].state, State::Done { ok: true, output, .. } if output.contains("hello world") && !output.contains("\\\"")),
            "unexpected check state: {:?}",
            c.list[0].state
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
