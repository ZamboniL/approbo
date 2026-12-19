// SPDX-License-Identifier: GPL-3.0-or-later
//! Updates for a copy installed with `cargo install approbo`: new versions come
//! from crates.io, and updating runs `cargo install` again with the features the
//! copy was built with, instead of swapping in a prebuilt binary.

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The source cargo records for crates.io in `.crates2.json`.
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// cargo's sparse index entry for approbo: one JSON object per published version.
pub(super) const INDEX_URL: &str = "https://index.crates.io/ap/pr/approbo";

/// A copy of approbo that `cargo install` put in place from crates.io.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoInstall {
    /// cargo's home: `$CARGO_HOME`, or `~/.cargo`.
    pub home: PathBuf,
    /// The `--features` it was built with.
    pub features: Vec<String>,
    pub no_default_features: bool,
    pub all_features: bool,
}

impl CargoInstall {
    /// The running copy, if `cargo install approbo` installed it from crates.io.
    pub fn current() -> Option<CargoInstall> {
        let home = std::env::var_os("CARGO_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".cargo"))
            })?;
        let exe = std::env::current_exe().ok()?;
        Self::find(&exe, &home)
    }

    /// The install of `exe` recorded in cargo's `home`, if it came from crates.io.
    /// A copy built from a checkout (`--path`) or a git URL isn't one: crates.io
    /// may not have what it was built from.
    pub(super) fn find(exe: &Path, home: &Path) -> Option<CargoInstall> {
        let bin = std::fs::canonicalize(home.join("bin")).ok()?;
        let exe = std::fs::canonicalize(exe).ok()?;
        if exe.parent()? != bin {
            return None;
        }
        let record = std::fs::read_to_string(home.join(".crates2.json")).ok()?;
        let record: Value = serde_json::from_str(&record).ok()?;
        let (_, install) = record["installs"].as_object()?.iter().find(|(key, _)| {
            // "approbo 0.7.4 (registry+https://github.com/rust-lang/crates.io-index)"
            key.strip_prefix("approbo ")
                .and_then(|rest| rest.split_once(' '))
                .is_some_and(|(_, source)| source == format!("({CRATES_IO})"))
        })?;
        Some(CargoInstall {
            home: home.to_path_buf(),
            features: install["features"]
                .as_array()
                .map(|f| {
                    f.iter()
                        .filter_map(|f| f.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            no_default_features: install["no_default_features"].as_bool().unwrap_or(false),
            all_features: install["all_features"].as_bool().unwrap_or(false),
        })
    }

    /// The `cargo install` arguments that build `version` the way this copy was built.
    pub(super) fn args(&self, version: &str) -> Vec<String> {
        let mut args: Vec<String> = ["install", "approbo", "--locked", "--version"]
            .map(str::to_owned)
            .into();
        args.push(format!("={version}"));
        if self.all_features {
            args.push("--all-features".into());
        } else {
            if self.no_default_features {
                args.push("--no-default-features".into());
            }
            if !self.features.is_empty() {
                args.push("--features".into());
                args.push(self.features.join(","));
            }
        }
        args
    }

    /// The `cargo` to run: the one in cargo's home (rustup's proxy), or the
    /// one on `PATH`.
    fn cargo(&self) -> PathBuf {
        let name = if cfg!(windows) { "cargo.exe" } else { "cargo" };
        let own = self.home.join("bin").join(name);
        if own.is_file() {
            own
        } else {
            PathBuf::from(name)
        }
    }

    /// Where `cargo install` puts approbo.
    pub(super) fn exe(&self) -> PathBuf {
        let name = if cfg!(windows) {
            "approbo.exe"
        } else {
            "approbo"
        };
        self.home.join("bin").join(name)
    }

    /// Build and install `version` with `cargo install`, passing each line cargo
    /// prints to `on_progress`. `Ok(false)` when there's no cargo to run.
    pub(super) fn install(
        &self,
        version: &str,
        on_progress: &dyn Fn(&str),
    ) -> Result<bool, String> {
        let mut cmd = Command::new(self.cargo());
        cmd.args(self.args(version))
            .env("CARGO_HOME", &self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // Windows won't overwrite a running .exe, but it will rename one: move
        // this copy aside for cargo, and put it back if cargo fails.
        #[cfg(windows)]
        let moved = {
            let exe = self.exe();
            let old = super::old_exe_path(&exe);
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&exe, &old).ok().map(|()| (exe, old))
        };
        let result = run(cmd, on_progress);
        #[cfg(windows)]
        if let Some((exe, old)) = moved
            && !matches!(result, Ok(true))
            && !exe.exists()
        {
            let _ = std::fs::rename(old, exe);
        }
        result
    }
}

fn run(mut cmd: Command, on_progress: &dyn Fn(&str)) -> Result<bool, String> {
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("could not run cargo: {e}")),
    };
    let mut last = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            on_progress(line);
            // Kept to explain a failure: cargo ends with the error.
            last.push(line.to_owned());
            if last.len() > 8 {
                last.remove(0);
            }
        }
    }
    let status = child
        .wait()
        .map_err(|e| format!("could not run cargo: {e}"))?;
    if status.success() {
        Ok(true)
    } else {
        Err(format!(
            "`cargo install approbo` failed ({status}):\n{}",
            last.join("\n")
        ))
    }
}

/// The newest version in approbo's crates.io index entry, skipping yanked
/// versions and prereleases.
pub(super) fn latest_in_index(body: &str) -> Result<String, String> {
    body.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| !v["yanked"].as_bool().unwrap_or(false))
        .filter_map(|v| v["vers"].as_str().map(str::to_owned))
        .filter(|v| !v.contains('-'))
        .reduce(|best, v| if super::is_newer(&best, &v) { v } else { best })
        .ok_or_else(|| "crates.io lists no released version of approbo".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(home: &Path, key: &str, install: &str) {
        std::fs::write(
            home.join(".crates2.json"),
            format!(r#"{{"installs": {{"{key}": {install}}}}}"#),
        )
        .unwrap();
    }

    fn home_with_exe(name: &str) -> (crate::testutil::TestDir, PathBuf) {
        let home = crate::testutil::temp_dir(name);
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let exe = home.join("bin").join("approbo");
        std::fs::write(&exe, b"").unwrap();
        (home, exe)
    }

    #[test]
    fn finds_a_crates_io_install_and_its_features() {
        let (home, exe) = home_with_exe("cargo-install-registry");
        record(
            &home,
            "approbo 0.7.4 (registry+https://github.com/rust-lang/crates.io-index)",
            r#"{"bins": ["approbo"], "features": ["tui"], "all_features": false, "no_default_features": true}"#,
        );
        let install = CargoInstall::find(&exe, &home).unwrap();
        assert_eq!(install.features, ["tui"]);
        assert!(install.no_default_features);
        assert_eq!(
            install.args("0.8.0"),
            [
                "install",
                "approbo",
                "--locked",
                "--version",
                "=0.8.0",
                "--no-default-features",
                "--features",
                "tui"
            ]
        );
    }

    #[test]
    fn a_checkout_or_git_install_is_not_updated_from_crates_io() {
        let (home, exe) = home_with_exe("cargo-install-path");
        record(
            &home,
            "approbo 0.7.4 (path+file:///home/me/approbo)",
            r#"{"bins": ["approbo"], "features": []}"#,
        );
        assert_eq!(CargoInstall::find(&exe, &home), None);
        record(
            &home,
            "approbo 0.7.4 (git+https://github.com/ZamboniL/approbo#abc)",
            r#"{"bins": ["approbo"], "features": []}"#,
        );
        assert_eq!(CargoInstall::find(&exe, &home), None);
    }

    #[test]
    fn a_copy_outside_cargos_bin_is_not_a_cargo_install() {
        let (home, _) = home_with_exe("cargo-install-elsewhere");
        record(
            &home,
            "approbo 0.7.4 (registry+https://github.com/rust-lang/crates.io-index)",
            r#"{"bins": ["approbo"], "features": []}"#,
        );
        let elsewhere = crate::testutil::temp_dir("cargo-install-other");
        let other = elsewhere.join("approbo");
        std::fs::write(&other, b"").unwrap();
        assert_eq!(CargoInstall::find(&other, &home), None);
    }

    #[test]
    fn default_builds_pass_no_feature_flags() {
        let install = CargoInstall {
            home: PathBuf::from("/c"),
            features: vec![],
            no_default_features: false,
            all_features: false,
        };
        assert_eq!(
            install.args("1.0.0"),
            ["install", "approbo", "--locked", "--version", "=1.0.0"]
        );
    }

    #[test]
    fn the_latest_skips_yanked_versions_and_prereleases() {
        let index = [
            r#"{"name":"approbo","vers":"0.7.4","yanked":false}"#,
            r#"{"name":"approbo","vers":"0.10.0","yanked":false}"#,
            r#"{"name":"approbo","vers":"0.11.0","yanked":true}"#,
            r#"{"name":"approbo","vers":"0.12.0-rc.1","yanked":false}"#,
            r#"{"name":"approbo","vers":"0.9.0","yanked":false}"#,
        ]
        .join("\n");
        assert_eq!(latest_in_index(&index).unwrap(), "0.10.0");
        assert!(latest_in_index("").is_err());
    }
}
