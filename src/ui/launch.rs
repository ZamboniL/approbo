// SPDX-License-Identifier: GPL-3.0-or-later
//! Running the terminal interface somewhere it can own a terminal when verdict
//! runs as a hook: a tmux popup, pane or window, or a terminal emulator. The
//! review runs in a child `verdict __tui` process that reports back through files.

use super::{Mode, Outcome, TmuxPlace, UiConfig, run_tui, ui_config};
use crate::git::Source;
use crate::review::Review;
use crate::store;
use std::path::Path;

/// Run the terminal interface in a tmux popup or a new terminal window, as a child
/// `verdict __tui` process, and wait for its result. `None` if there's nowhere to run it.
pub(super) fn elsewhere(
    repo: &Path,
    review: &Review,
    cfg: &UiConfig,
) -> Option<Result<Option<Outcome>, String>> {
    let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    if !in_tmux && cfg.terminal.is_empty() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let dir = match tempfile::Builder::new().prefix("verdict-").tempdir() {
        Ok(d) => d,
        Err(e) => return Some(Err(format!("temp dir: {e}"))),
    };
    Some(child_review(repo, review, cfg, in_tmux, &exe, dir.path()))
}

fn child_review(
    repo: &Path,
    review: &Review,
    cfg: &UiConfig,
    in_tmux: bool,
    exe: &Path,
    dir: &Path,
) -> Result<Option<Outcome>, String> {
    std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    let list = dir.join("files");
    let out = dir.join("result.json");
    let pid = dir.join("pid");
    write_file_list(&list, review)?;
    let session_id = match &review.source {
        Source::Session { id } => Some(id.clone()),
        _ => None,
    };
    let ctx = Context {
        agent_message: review.agent_message.clone(),
        session: review.session.clone(),
        session_id,
        turn: review.turn.clone(),
        prior: review.prior.clone(),
    };
    let ctx_path = dir.join("context.json");
    let text = serde_json::to_string(&ctx).map_err(|e| e.to_string())?;
    std::fs::write(&ctx_path, text).map_err(io_err(&ctx_path))?;
    let child_args = [
        exe.as_os_str(),
        "__tui".as_ref(),
        repo.as_os_str(),
        dir.as_os_str(),
    ];

    let tmux_pane = std::env::var("TMUX_PANE").ok();
    let mut cmd = build_launch_command(repo, cfg, in_tmux, tmux_pane.as_deref(), child_args);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut launcher = cmd
        .spawn()
        .map_err(|e| format!("could not start {:?}: {e}", cmd.get_program()))?;

    // Launchers differ: tmux waits for the popup, most terminal emulators return at
    // once. So wait on the files the child writes rather than on the launcher.
    let start = std::time::Instant::now();
    let mut launcher_status: Option<std::process::ExitStatus> = None;
    loop {
        if let Ok(text) = std::fs::read_to_string(&out) {
            let _ = launcher.try_wait();
            return parse_result(&text);
        }
        if launcher_status.is_none()
            && let Ok(Some(status)) = launcher.try_wait()
        {
            launcher_status = Some(status);
        }
        match std::fs::read_to_string(&pid)
            .ok()
            .and_then(|p| p.trim().parse::<u32>().ok())
        {
            Some(p) if !alive(p) => {
                // It may have written the result just before exiting.
                return match std::fs::read_to_string(&out) {
                    Ok(text) => parse_result(&text),
                    Err(_) => Ok(None),
                };
            }
            Some(_) => {}
            None => {
                if let Some(status) = launcher_status {
                    if !status.success() {
                        if let Ok(text) = std::fs::read_to_string(&out) {
                            return parse_result(&text);
                        }
                        return Err(format!(
                            "the terminal interface failed to start (launcher exited with {status})"
                        ));
                    }
                    if start.elapsed().as_secs() > 15 {
                        return Err("the terminal interface did not start".into());
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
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
fn alive(pid: u32) -> bool {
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

fn parse_result(text: &str) -> Result<Option<Outcome>, String> {
    let v: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| format!("unreadable result from the terminal review: {e}"))?;
    if let Some(e) = v["error"].as_str() {
        return Err(e.to_owned());
    }
    if v["submitted"].as_bool() != Some(true) {
        return Ok(None);
    }
    Ok(Some(Outcome {
        message: v["message"].as_str().map(String::from),
        asked: serde_json::from_value(v["asked"].clone()).unwrap_or_default(),
        github: None,
    }))
}

/// What the child needs besides the files to show the same review.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Context {
    agent_message: Option<String>,
    session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    turn: Option<crate::turn::TurnInfo>,
    #[serde(default)]
    prior: Vec<crate::followup::Asked>,
}

/// Entry point of the child process: `verdict __tui REPO DIR`. Reviews the files
/// listed in DIR/files and writes DIR/result.json.
pub fn tui_child(repo: &Path, dir: &Path) -> std::process::ExitCode {
    let _ = write_child_pid(dir);
    // The hook's own terminal: the first place it can ask.
    crate::commands::setup::offer_in_terminal();
    let result = (|| -> Result<Option<Outcome>, String> {
        let only = read_file_list(&dir.join("files"))?;
        let mut ctx: Context = std::fs::read_to_string(dir.join("context.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let (files, source) = match ctx.session_id.take() {
            Some(id) => {
                let Some((_, f)) = crate::hook_session::load_diffs(&id, false, Some(&only)) else {
                    return Ok(None);
                };
                (f, Source::Session { id })
            }
            None => (
                crate::diff::load(repo, &crate::git::Source::Worktree, Some(&only))?,
                Source::Worktree,
            ),
        };
        if files.is_empty() {
            return Ok(None);
        }
        let ui_cfg = ui_config();
        let review = build_child_review(repo, files, source, ctx, &ui_cfg);
        run_tui(repo.to_path_buf(), review, Mode::Hook)
    })();
    let v = match result {
        Ok(Some(o)) => {
            serde_json::json!({ "submitted": true, "message": o.message, "asked": o.asked })
        }
        Ok(None) => serde_json::json!({ "submitted": false }),
        Err(e) => serde_json::json!({ "error": e }),
    };
    // The parent polls for this file, so it must never see half of it.
    let _ = store::write_atomic(&dir.join("result.json"), v.to_string());
    std::process::ExitCode::SUCCESS
}

/// A failed file operation on `path`, as a message that names it.
fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

fn write_child_pid(dir: &Path) -> std::io::Result<()> {
    store::write_atomic(&dir.join("pid"), std::process::id().to_string())
}

fn write_file_list(path: &Path, review: &Review) -> Result<(), String> {
    // Both sides of a rename, so the child pairs them again; JSON preserves paths containing `\n`.
    let paths: Vec<&str> = review
        .files
        .iter()
        .flat_map(|f| std::iter::once(f.path.as_str()).chain(f.old_path.as_deref()))
        .collect();
    let text = serde_json::to_string(&paths).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(io_err(path))
}

fn read_file_list(path: &Path) -> Result<std::collections::HashSet<String>, String> {
    let text = std::fs::read_to_string(path).map_err(io_err(path))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn build_launch_command(
    repo: &Path,
    cfg: &UiConfig,
    in_tmux: bool,
    tmux_pane: Option<&str>,
    child_args: [&std::ffi::OsStr; 4],
) -> std::process::Command {
    if in_tmux {
        let mut c = std::process::Command::new("tmux");
        match cfg.tmux {
            TmuxPlace::Popup => c.args(["display-popup", "-E", "-w", "95%", "-h", "95%", "-d"]),
            TmuxPlace::Split => c.args(["split-window", "-h", "-l", "60%", "-c"]),
            TmuxPlace::Window => c.args(["new-window", "-n", "verdict", "-c"]),
        };
        c.arg(repo);
        // Next to the agent's own pane, not whichever pane is active.
        if let (TmuxPlace::Split, Some(pane)) = (cfg.tmux, tmux_pane)
            && !pane.trim().is_empty()
        {
            c.args(["-t", pane]);
        }
        c.arg("--").args(child_args);
        c
    } else {
        let mut c = std::process::Command::new(&cfg.terminal[0]);
        c.args(&cfg.terminal[1..])
            .args(child_args)
            .current_dir(repo);
        c
    }
}

fn build_child_review(
    repo: &Path,
    files: Vec<crate::diff::FileDiff>,
    source: Source,
    ctx: Context,
    ui_cfg: &UiConfig,
) -> Review {
    let mut review = Review::new(files, ui_cfg.split, source);
    review.auto_split = ui_cfg.auto_split;
    review.agent_message = ctx.agent_message;
    review.session = ctx.session;
    review.turn = ctx.turn;
    review.prior = ctx.prior;
    review.cfg = crate::config::load_for(repo);
    review.watch = Some(crate::watch::Watch::lazy(repo, None, Vec::new()));
    review.prepare_fast(repo);
    review
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_child_review_sets_auto_split_watch_and_defers_risk() {
        let dir = tempfile::tempdir().unwrap();
        let ui_cfg = UiConfig {
            split: false,
            auto_split: true,
            ..UiConfig::default()
        };
        let review = build_child_review(
            dir.path(),
            Vec::new(),
            Source::Worktree,
            Context::default(),
            &ui_cfg,
        );
        assert!(review.auto_split);
        assert!(review.watch.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn child_review_fails_fast_on_nonzero_launcher_exit() {
        let dir = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let review = Review::new(Vec::new(), false, Source::Worktree);
        let cfg = UiConfig {
            terminal: vec!["sh".into(), "-c".into(), "exit 7".into(), "--".into()],
            ..UiConfig::default()
        };
        let start = std::time::Instant::now();
        let Err(err) = child_review(
            repo.path(),
            &review,
            &cfg,
            false,
            Path::new("/bin/true"),
            dir.path(),
        ) else {
            panic!("expected launcher failure");
        };
        assert!(
            start.elapsed().as_secs() < 5,
            "should fail immediately instead of stalling 15s: elapsed {:?}",
            start.elapsed()
        );
        assert!(
            err.contains("7") || err.contains("exit"),
            "error should report launcher exit status: {err}"
        );
    }

    #[test]
    fn write_child_pid_replaces_pid_file_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("pid");
        let link_path = dir.path().join("pid.link");
        std::fs::write(&pid_path, "stale").unwrap();
        std::fs::hard_link(&pid_path, &link_path).unwrap();

        write_child_pid(dir.path()).unwrap();

        assert_eq!(
            std::fs::read_to_string(&pid_path).unwrap(),
            std::process::id().to_string()
        );
        // Atomic rename leaves the prior hard-linked inode untouched instead of truncating in place.
        assert_eq!(std::fs::read_to_string(&link_path).unwrap(), "stale");
    }

    #[test]
    fn file_list_round_trips_paths_containing_newlines() {
        let dir = tempfile::tempdir().unwrap();
        let list_path = dir.path().join("files");
        let f = crate::diff::build_file(crate::diff::Versions {
            path: "dir/new\nname.txt".into(),
            old_path: Some("dir/old\nname.txt".into()),
            status: crate::git::Status::Renamed,
            mode: crate::git::Mode::Regular,
            old_mode: Some(crate::git::Mode::Regular),
            old: b"a\n".to_vec(),
            new: Some(b"b\n".to_vec()),
        })
        .unwrap();
        let review = Review::new(vec![f], false, Source::Worktree);

        write_file_list(&list_path, &review).unwrap();
        let parsed = read_file_list(&list_path).unwrap();

        assert_eq!(parsed.len(), 2);
        assert!(parsed.contains("dir/new\nname.txt"));
        assert!(parsed.contains("dir/old\nname.txt"));
    }

    #[test]
    fn build_launch_command_treats_empty_tmux_pane_as_unset() {
        let repo = Path::new("/tmp/repo");
        let dir = Path::new("/tmp/dir");
        let child_args = [
            std::ffi::OsStr::new("verdict"),
            std::ffi::OsStr::new("__tui"),
            repo.as_os_str(),
            dir.as_os_str(),
        ];
        let cfg = UiConfig {
            tmux: TmuxPlace::Split,
            ..UiConfig::default()
        };

        for empty in [None, Some(""), Some("   ")] {
            let cmd = build_launch_command(repo, &cfg, true, empty, child_args);
            let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
            assert!(
                !args.contains(&"-t"),
                "empty TMUX_PANE ({empty:?}) must not pass -t: {args:?}"
            );
        }

        let cmd = build_launch_command(repo, &cfg, true, Some("%42"), child_args);
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        let pos = args.iter().position(|&a| a == "-t").expect("expected -t");
        assert_eq!(args[pos + 1], "%42");
    }
}
