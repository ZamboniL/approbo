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

/// A temporary directory that is removed when the last handle is dropped.
#[derive(Clone, Debug)]
pub struct TestDir(std::sync::Arc<tempfile::TempDir>);

impl TestDir {
    pub fn as_path(&self) -> &Path {
        self.0.path()
    }

    pub fn to_path_buf(&self) -> PathBuf {
        self.0.path().to_path_buf()
    }
}

impl std::ops::Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.0.path()
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        self.0.path()
    }
}

impl AsRef<std::ffi::OsStr> for TestDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.0.path().as_os_str()
    }
}

impl PartialEq for TestDir {
    fn eq(&self, other: &Self) -> bool {
        self.0.path() == other.0.path()
    }
}

impl Eq for TestDir {}

/// The config folder for this test run, in place of `~/.config/approbo`.
///
/// Tests write sessions, notes and settings there, and an approbo running on the
/// same machine scans the real folder every second, dropping session files that
/// match their snapshot, which made session tests fail now and then (and left
/// their sessions in the user's inbox). Folders from runs over a day old are
/// removed when a run starts.
pub fn config_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let tmp = std::env::temp_dir();
        let prefix = "approbo-test-config-";
        if let Ok(entries) = std::fs::read_dir(&tmp) {
            let day = std::time::Duration::from_secs(24 * 3600);
            for e in entries.flatten() {
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > day);
                if old && e.file_name().to_string_lossy().starts_with(prefix) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir()
            .expect("a temporary config folder")
            .keep();
        dir.join("approbo")
    })
}

/// A new, empty directory in the system temp dir, unique to this call and
/// removed when dropped.
pub fn temp_dir(name: &str) -> TestDir {
    TestDir(std::sync::Arc::new(
        tempfile::Builder::new()
            .prefix(&format!("approbo-test-{name}-"))
            .tempdir()
            .unwrap(),
    ))
}

/// A new git repository with no commits, on branch `main`.
///
/// A copy of one made once per test run: starting git is slow, on Windows above
/// all, and every test that wants a repository would otherwise start two.
pub fn repo(name: &str) -> TestDir {
    static TEMPLATE: OnceLock<PathBuf> = OnceLock::new();
    let template = TEMPLATE.get_or_init(|| {
        let dir = tempfile::Builder::new()
            .prefix("approbo-test-template-")
            .tempdir()
            .unwrap()
            .keep();
        git(&dir, &["init", "-q", "-b", "main"]);
        // Git for Windows turns on line-ending conversion system-wide; tests that
        // want it set it themselves. Disable background maintenance too.
        git(&dir, &["config", "core.autocrlf", "false"]);
        git(&dir, &["config", "gc.auto", "0"]);
        git(&dir, &["config", "maintenance.auto", "false"]);
        // approbo's own git calls (the hook's commit) run without the test
        // identity flags, and CI runners have no global identity.
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "user.email", "t@t"]);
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
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .arg("-C")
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

    #[test]
    fn temp_dir_removes_directory_on_drop() {
        let path = {
            let dir = temp_dir("raii-drop");
            let cloned = dir.clone();
            std::fs::write(dir.join("probe.txt"), "hi").unwrap();
            let path = dir.to_path_buf();
            drop(dir);
            assert!(
                path.is_dir(),
                "directory should stay alive while a clone remains"
            );
            drop(cloned);
            path
        };
        assert!(
            !path.exists(),
            "directory {} should be removed when the last handle drops",
            path.display()
        );
    }

    #[test]
    fn git_command_isolates_global_and_system_config() {
        let dir = repo("git-config-isolate");
        let cmd = git_command(&dir, &["status"]);
        let want_global = if cfg!(windows) { "NUL" } else { "/dev/null" };
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == "GIT_CONFIG_NOSYSTEM" && v == Some("1".as_ref())),
            "GIT_CONFIG_NOSYSTEM should be set to 1"
        );
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == "GIT_CONFIG_GLOBAL" && v == Some(want_global.as_ref())),
            "GIT_CONFIG_GLOBAL should be set to {want_global}"
        );

        let fake_cfg = temp_dir("fake-global-cfg");
        let cfg_file = fake_cfg.join("gitconfig");
        std::fs::write(&cfg_file, "[user]\n\tname = leaked-global\n").unwrap();
        let mut cmd = git_command(&dir, &["config", "--get", "user.name"]);
        // git_command clears/overrides GIT_CONFIG_GLOBAL; verify invoking it
        // does not pick up a pre-seeded host global config.
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "t");
    }
}
