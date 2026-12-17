// SPDX-License-Identifier: GPL-3.0-or-later
//! `verdict lang FILE` matches path associations however FILE is spelled, and
//! whether or not it exists.

use std::path::Path;
use std::process::Command;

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
];

fn isolate(cmd: &mut Command, root: &Path) {
    cmd.env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("APPDATA", root.join("config"))
        .env("GIT_CONFIG_GLOBAL", root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for var in GIT_OVERRIDE_ENV_VARS {
        cmd.env_remove(var);
    }
}

fn lang(root: &Path, dir: &Path, file: &str) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_verdict"));
    cmd.args(["lang", file]).current_dir(dir);
    isolate(&mut cmd, root);
    let out = cmd.output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn a_missing_file_matches_path_associations_however_it_is_spelled() {
    let root = std::env::temp_dir().join(format!("verdict-lang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("docker/a")).unwrap();
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::create_dir_all(root.join("config/verdict")).unwrap();
    std::fs::write(
        root.join("config/verdict/config.toml"),
        "[languages]\n\"docker/**/*.env\" = \"shellscript\"\n",
    )
    .unwrap();
    let mut init = Command::new("git");
    init.args(["init", "-q"]).current_dir(&repo);
    isolate(&mut init, &root);
    let ok = init.status().unwrap();
    assert!(ok.success());
    assert_eq!(lang(&root, &repo, "docker/a/nonexist.env"), "shellscript");
    assert_eq!(lang(&root, &repo, "./docker/a/nonexist.env"), "shellscript");
    let abs = repo.join("docker/a/nonexist.env");
    assert_eq!(lang(&root, &repo, abs.to_str().unwrap()), "shellscript");
    assert_eq!(
        lang(&root, &repo.join("sub"), "../docker/a/nonexist.env"),
        "shellscript"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn isolate_strips_git_repo_and_global_config_overrides() {
    let root = Path::new("/tmp/lang-isolate-test");
    let mut cmd = Command::new("git");
    cmd.env("GIT_DIR", "/other/.git")
        .env("GIT_WORK_TREE", "/other")
        .env("GIT_INDEX_FILE", "/other/index")
        .env("GIT_CONFIG_GLOBAL", "/other/gitconfig");
    isolate(&mut cmd, root);
    assert!(
        cmd.get_envs()
            .any(|(k, v)| k == "GIT_CONFIG_GLOBAL" && v == Some(root.join("gitconfig").as_os_str())),
        "GIT_CONFIG_GLOBAL should be isolated to root/gitconfig"
    );
    for &var in GIT_OVERRIDE_ENV_VARS {
        assert!(
            cmd.get_envs().any(|(k, v)| k == var && v.is_none()),
            "{var} should be explicitly removed by isolate()"
        );
    }
}
