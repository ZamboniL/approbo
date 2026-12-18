// SPDX-License-Identifier: GPL-3.0-or-later
//! `verdict doctor`: diagnose hooks, config, repo `.verdict.toml`, packs,
//! plugins, external tools, and interface availability, and migrate 0.x configs.

use crate::commands::setup;
use crate::{config, git, highlight, plugins, ui, update};
use clap::{Args, ValueHint};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// Options for `verdict doctor`.
#[derive(Args, Debug)]
#[command(
    about = "Check hooks, config, packs, plugins, and external tools",
    long_about = "\
Check hooks, config, packs, plugins, and external tools.

Inspects your global config.toml, any repository .verdict.toml and its trust
status, installed agent hooks, loaded plugins and grammars, git/rg/gh
availability, and compiled UI interfaces.

Pass --fix to migrate a 0.x config.toml to version = 1 (and rename legacy
`check` to `checks`), preserving comments and formatting."
)]
pub struct DoctorArgs {
    /// Migrate 0.x config.toml to version = 1 in place
    #[arg(long)]
    pub fix: bool,
    /// Repository path to inspect (default: .)
    #[arg(value_name = "PATH", value_hint = ValueHint::DirPath)]
    pub path: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    fn tag(self) -> &'static str {
        match self {
            Status::Ok => "ok  ",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

struct Report {
    lines: Vec<(Status, String, String)>,
}

impl Report {
    fn new() -> Self {
        Self { lines: Vec::new() }
    }

    fn push(&mut self, status: Status, label: impl Into<String>, detail: impl Into<String>) {
        self.lines.push((status, label.into(), detail.into()));
    }

    fn ok(&mut self, label: impl Into<String>, detail: impl Into<String>) {
        self.push(Status::Ok, label, detail);
    }

    fn warn(&mut self, label: impl Into<String>, detail: impl Into<String>) {
        self.push(Status::Warn, label, detail);
    }

    fn fail(&mut self, label: impl Into<String>, detail: impl Into<String>) {
        self.push(Status::Fail, label, detail);
    }

    fn counts(&self) -> (usize, usize, usize) {
        let mut ok = 0;
        let mut warn = 0;
        let mut fail = 0;
        for (s, _, _) in &self.lines {
            match s {
                Status::Ok => ok += 1,
                Status::Warn => warn += 1,
                Status::Fail => fail += 1,
            }
        }
        (ok, warn, fail)
    }

    fn print(&self) {
        for (status, label, detail) in &self.lines {
            println!("[{}] {:<16} {}", status.tag(), label, detail);
        }
        let (ok, warn, fail) = self.counts();
        println!("\nSummary: {ok} ok, {warn} warning(s), {fail} failure(s)");
    }
}

pub fn run(args: DoctorArgs) -> ExitCode {
    let mut report = Report::new();

    // 1. Binary & version.
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "unknown".into());
    report.ok("verdict", format!("v{} ({exe})", update::CURRENT_VERSION));

    // 2. Global config.toml (+ optional --fix migration).
    let cfg_path = highlight::config_dir().join("config.toml");
    check_global_config(&cfg_path, args.fix, &mut report);

    // 3. Repo .verdict.toml and trust status.
    let target = args.path.as_deref().unwrap_or(Path::new("."));
    if let Some(repo) = git::toplevel(target) {
        check_repo_config(&repo, &mut report);
    } else if args.path.is_some() {
        report.warn(
            "repo",
            format!("{} is not inside a git repository", target.display()),
        );
    }

    // 4. Agent hooks & skills.
    check_hooks(Some(target), &mut report);

    // 5. Plugins and syntax grammars.
    check_plugins_and_grammars(&mut report);

    // 6. External tools.
    check_tools(&mut report);

    // 7. Interface support.
    check_interfaces(&mut report);

    report.print();
    let (_, _, fail) = report.counts();
    if fail > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn check_global_config(path: &Path, fix: bool, report: &mut Report) {
    let mut text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            report.ok(
                "config",
                format!(
                    "{} (not created yet; run `verdict init` or `verdict setup`)",
                    path.display()
                ),
            );
            return;
        }
        Err(e) => {
            report.fail("config", format!("{}: {e}", path.display()));
            return;
        }
    };

    if fix {
        match config::migrate(&text) {
            Ok(Some(updated)) => {
                if let Err(e) = crate::store::write_atomic(path, &updated) {
                    report.fail("config", format!("could not write {}: {e}", path.display()));
                    return;
                }
                text = updated;
                report.ok(
                    "config migrate",
                    format!(
                        "migrated {} to version = {}",
                        path.display(),
                        config::CONFIG_VERSION
                    ),
                );
            }
            Ok(None) => {}
            Err(e) => {
                report.fail("config", format!("could not parse {}: {e}", path.display()));
                return;
            }
        }
    }

    let info = config::inspect(&text);
    if let Some(err) = info.parse_error {
        report.fail("config", format!("{}: {err}", path.display()));
        return;
    }
    if info.invalid_version {
        report.fail(
            "config",
            format!("{}: `version` must be an integer", path.display()),
        );
        return;
    }
    if let Some(v) = info.version {
        if v > config::CONFIG_VERSION {
            report.warn(
                "config",
                format!(
                    "{}: version = {v} is newer than supported version {}",
                    path.display(),
                    config::CONFIG_VERSION
                ),
            );
            return;
        }
        if v < config::CONFIG_VERSION {
            report.warn(
                "config",
                format!(
                    "{}: version = {v} is older than supported version {}",
                    path.display(),
                    config::CONFIG_VERSION
                ),
            );
            return;
        }
    }
    if info.needs_migration() {
        let mut reasons = Vec::new();
        if info.version.is_none() {
            reasons.push("missing `version = 1`".to_owned());
        }
        if !info.legacy_keys.is_empty() {
            reasons.push(format!("legacy key(s): {}", info.legacy_keys.join(", ")));
        }
        report.warn(
            "config",
            format!(
                "{} ({}; run `verdict doctor --fix` to migrate)",
                path.display(),
                reasons.join(", ")
            ),
        );
    }
    if !info.unknown_keys.is_empty() {
        report.warn(
            "config",
            format!(
                "{} has unknown key(s): {}",
                path.display(),
                info.unknown_keys.join(", ")
            ),
        );
    }
    let (_, key_warnings) = ui::keys::Keymap::parse(&text);
    for w in &key_warnings {
        report.warn("config", format!("{}: {w}", path.display()));
    }
    if !info.needs_migration() && info.unknown_keys.is_empty() && key_warnings.is_empty() {
        report.ok(
            "config",
            format!("{} (version = {})", path.display(), config::CONFIG_VERSION),
        );
    }
}

fn check_repo_config(repo: &Path, report: &mut Report) {
    let path = config::repo_config_path(repo);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            report.ok(
                "repo config",
                format!("no {} in {}", config::REPO_CONFIG_FILE, repo.display()),
            );
            return;
        }
        Err(e) => {
            report.fail("repo config", format!("{}: {e}", path.display()));
            return;
        }
    };
    let info = config::inspect(&text);
    if let Some(err) = info.parse_error {
        report.fail("repo config", format!("{}: {err}", path.display()));
        return;
    }
    if info.invalid_version {
        report.fail(
            "repo config",
            format!("{}: `version` must be an integer", path.display()),
        );
        return;
    }
    if !info.unknown_keys.is_empty() {
        report.warn(
            "repo config",
            format!(
                "{} has unknown key(s): {}",
                path.display(),
                info.unknown_keys.join(", ")
            ),
        );
    } else {
        report.ok("repo config", path.display().to_string());
    }

    let checks = config::parse_checks(&text);
    if !checks.is_empty() {
        if config::is_trusted(repo, &checks) {
            report.ok(
                "repo checks",
                format!("trusted ({} command(s))", checks.len()),
            );
        } else if let Err(e) = config::list_trusted() {
            // `verdict trust` would fail the same way, so don't send them there.
            report.warn("repo checks", format!("not trusted: {e}"));
        } else {
            report.warn(
                "repo checks",
                format!(
                    "{} check(s) in {} are not trusted yet; run `verdict trust` to allow them",
                    checks.len(),
                    config::REPO_CONFIG_FILE
                ),
            );
        }
    }
}

fn check_hooks(target: Option<&Path>, report: &mut Report) {
    let stale = setup::stale_for(target);
    if stale.is_empty() {
        report.ok("hooks", "no out-of-date agent hooks found");
    } else {
        for s in stale {
            report.warn(
                "hooks",
                format!(
                    "{} ({}) is missing {}; run `verdict setup --hooks --agent {}`",
                    s.file.display(),
                    s.agent,
                    s.missing.join(", "),
                    s.agent
                ),
            );
        }
    }
}

fn check_plugins_and_grammars(report: &mut Report) {
    let loaded = plugins::load(&plugins::dir());
    if loaded.warnings.is_empty() {
        report.ok(
            "plugins",
            format!(
                "{} plugin(s), {} built-in + user language pack(s)",
                loaded.plugins.len(),
                crate::packs::all().len()
            ),
        );
    } else {
        for w in &loaded.warnings {
            report.warn("plugins", w.clone());
        }
    }

    let reg = highlight::Registry::load();
    if reg.warnings.is_empty() {
        report.ok("highlighting", format!("theme `{}`", reg.theme_name));
    } else {
        for w in &reg.warnings {
            report.warn("highlighting", w.clone());
        }
    }
}

fn tool_version(bin: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(bin).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    s.lines().next().map(|l| l.trim().to_owned())
}

fn check_tools(report: &mut Report) {
    match tool_version("git", &["--version"]) {
        Some(v) => report.ok("git", v),
        None => report.fail("git", "git not found on PATH (required)"),
    }
    match tool_version("rg", &["--version"]) {
        Some(v) => report.ok("ripgrep", v),
        None => report.ok(
            "ripgrep",
            "not found (optional; Peek falls back to `git grep`)",
        ),
    }
    match tool_version("gh", &["--version"]) {
        Some(v) => report.ok("gh", v),
        None => report.ok("gh", "not found (optional; needed for `verdict pr --post`)"),
    }
}

fn check_interfaces(report: &mut Report) {
    let mut built = Vec::new();
    if cfg!(feature = "gui") {
        built.push("gui");
    }
    if cfg!(feature = "tui") {
        built.push("tui");
    }
    let cfg = ui::ui_config();
    let mode = match cfg.mode {
        Some(ui::Choice::Gui) => "gui",
        Some(ui::Choice::Tui) => "tui",
        Some(ui::Choice::Auto) | None => "auto",
    };
    report.ok(
        "interfaces",
        format!(
            "built with [{}]; configured mode = `{mode}`",
            built.join(", ")
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_global_config_flags_0x_and_fixes_it() {
        let dir = crate::testutil::temp_dir("doctor-migrate");
        let path = dir.join("config.toml");
        std::fs::write(&path, "# comment\n[review]\ncheck = \"cargo test\"\n").unwrap();

        let mut report = Report::new();
        check_global_config(&path, false, &mut report);
        assert_eq!(report.counts(), (0, 1, 0));

        let mut fixed = Report::new();
        check_global_config(&path, true, &mut fixed);
        assert_eq!(fixed.counts(), (2, 0, 0));

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("version = 1"));
        assert!(text.contains("checks = \"cargo test\""));
    }

    #[test]
    fn check_global_config_fails_on_invalid_toml() {
        let dir = crate::testutil::temp_dir("doctor-bad-toml");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[review\nbroken = ").unwrap();

        let mut report = Report::new();
        check_global_config(&path, false, &mut report);
        assert_eq!(report.counts(), (0, 0, 1));
    }

    #[test]
    fn check_global_and_repo_config_fail_on_non_utf8_read_errors() {
        let dir = crate::testutil::temp_dir("doctor-non-utf8");
        let global = dir.join("config.toml");
        std::fs::write(&global, b"\xff\xfe[review]\n").unwrap();

        let mut report = Report::new();
        check_global_config(&global, false, &mut report);
        assert_eq!(report.counts(), (0, 0, 1));

        let repo_file = config::repo_config_path(&dir);
        std::fs::write(&repo_file, b"\xff\xfe[review]\n").unwrap();
        let mut repo_report = Report::new();
        check_repo_config(&dir, &mut repo_report);
        assert_eq!(repo_report.counts(), (0, 0, 1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_global_config_warns_when_version_is_below_supported() {
        let dir = crate::testutil::temp_dir("doctor-version-zero");
        let path = dir.join("config.toml");
        std::fs::write(&path, "version = 0\n").unwrap();

        let mut report = Report::new();
        check_global_config(&path, false, &mut report);
        assert_eq!(report.counts(), (0, 1, 0));
        assert!(report.lines[0].2.contains("version = 0"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_hooks_inspects_target_repo_not_cwd() {
        let repo = crate::testutil::repo("doctor-target-hooks");
        let claude_dir = repo.join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        let settings = claude_dir.join("settings.json");
        // Older Claude setup: only Stop hook, missing newer hooks and commit permission.
        std::fs::write(
            &settings,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"verdict hook"}]}]}}"#,
        )
        .unwrap();

        let mut report = Report::new();
        check_hooks(Some(&repo), &mut report);
        let expected = crate::git::toplevel(&repo)
            .unwrap()
            .join(".claude")
            .join("settings.json")
            .display()
            .to_string();
        assert!(
            report
                .lines
                .iter()
                .any(|(status, label, detail)| *status == Status::Warn
                    && label == "hooks"
                    && detail.contains(&expected)),
            "expected stale hook warning for {expected}, got: {:?}",
            report.lines
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn check_global_config_warns_about_unknown_keys_even_when_migration_needed() {
        let dir = crate::testutil::temp_dir("doctor-migrate-and-unknown");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[review]\ncheck = \"cargo test\"\nbogus_key = true\n",
        )
        .unwrap();

        let mut report = Report::new();
        check_global_config(&path, false, &mut report);
        assert_eq!(report.counts(), (0, 2, 0), "{:?}", report.lines);
        assert!(
            report
                .lines
                .iter()
                .any(|(s, _, d)| *s == Status::Warn && d.contains("doctor --fix")),
            "{:?}",
            report.lines
        );
        assert!(
            report
                .lines
                .iter()
                .any(|(s, _, d)| *s == Status::Warn && d.contains("review.bogus_key")),
            "{:?}",
            report.lines
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
