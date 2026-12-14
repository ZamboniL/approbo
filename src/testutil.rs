// SPDX-License-Identifier: GPL-3.0-or-later
//! For tests: scratch directories and real git repositories to run against.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Git repository-override environment variables that take precedence over `-C <dir>`
/// (e.g. when `cargo test` runs from a Git hook or `git rebase --exec`).
const GIT_REPO_ENV_VARS: &[&str] = &[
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
];

/// A new, empty directory in the system temp dir, unique to this call.
pub fn temp_dir(name: &str) -> PathBuf {
    tempfile::Builder::new()
        .prefix(&format!("verdict-test-{name}-"))
        .tempdir()
        .unwrap()
        .keep()
}

/// A new git repository with no commits, on branch `main`.
///
/// A copy of one made once per test run: starting git is slow, on Windows above
/// all, and every test that wants a repository would otherwise start two.
pub fn repo(name: &str) -> PathBuf {
    static TEMPLATE: OnceLock<PathBuf> = OnceLock::new();
    let template = TEMPLATE.get_or_init(|| {
        let dir = temp_dir("template");
        git(&dir, &["init", "-q", "-b", "main"]);
        // Git for Windows turns on line-ending conversion system-wide; tests that
        // want it set it themselves. Disable background maintenance too.
        git(&dir, &["config", "core.autocrlf", "false"]);
        git(&dir, &["config", "gc.auto", "0"]);
        git(&dir, &["config", "maintenance.auto", "false"]);
        dir
    });
    let dir = temp_dir(name);
    copy_git_dir(&template.join(".git"), &dir.join(".git"));
    dir
}

/// Copy the `.git` directory `from` to `to`, without the sample hooks.
fn copy_git_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            if e.file_name() != "hooks" {
                copy_git_dir(&e.path(), &dest);
            }
        } else {
            std::fs::copy(e.path(), &dest).unwrap_or_else(|err| {
                panic!("copy {} to {}: {err}", e.path().display(), dest.display())
            });
        }
    }
}

/// Remove repository-override environment variables so `git -C <dir>` operates
/// strictly on `<dir>`, even when tests run inside a Git hook.
fn clear_git_repo_env(cmd: &mut Command) {
    for var in GIT_REPO_ENV_VARS {
        cmd.env_remove(var);
    }
}

fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    clear_git_repo_env(&mut cmd);
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args);
    cmd
}

/// Run git in `dir` as a test user. Panics with git's error if it fails; returns
/// its output.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command(dir, args).output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dir_creates_distinct_empty_directories() {
        let a = temp_dir("unique");
        let b = temp_dir("unique");
        assert_ne!(a, b);
        assert!(a.is_dir());
        assert!(b.is_dir());
        assert!(std::fs::read_dir(&a).unwrap().next().is_none());
        assert!(std::fs::read_dir(&b).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn git_command_clears_repo_override_env_vars() {
        let dir = repo("git-env-clear");
        let cmd = git_command(&dir, &["status"]);
        for &var in GIT_REPO_ENV_VARS {
            assert!(
                cmd.get_envs().any(|(k, v)| k == var && v.is_none()),
                "{var} should be explicitly removed from git Command"
            );
        }

        // Verify that clearing repo env vars overrides a pre-seeded GIT_DIR/GIT_WORK_TREE
        // pointing at a different repository so git targets `dir` instead.
        let other = repo("git-env-other");
        let mut cmd = Command::new("git");
        cmd.env("GIT_DIR", other.join(".git"))
            .env("GIT_WORK_TREE", &other);
        clear_git_repo_env(&mut cmd);
        let out = cmd
            .arg("-C")
            .arg(&dir)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let toplevel = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        assert_eq!(
            std::fs::canonicalize(&toplevel).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }
}
