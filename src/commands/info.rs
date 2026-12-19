// SPDX-License-Identifier: GPL-3.0-or-later
//! Subcommands that report on the setup: `langs`, `themes`, `lang FILE`,
//! `plugins`, `init`.

use crate::{git, highlight, plugins};
use std::path::Component;
use std::process::ExitCode;

fn print_warnings(reg: &highlight::Registry) {
    if !reg.warnings.is_empty() {
        println!("\nWarnings:");
        for w in &reg.warnings {
            println!("  {w}");
        }
    }
}

/// `approbo langs`: the config directory, every language with its aliases, and
/// grammar warnings.
pub fn langs() -> ExitCode {
    let reg = highlight::Registry::load();
    println!("Config dir: {}\n", highlight::config_dir().display());
    for (name, aliases) in reg.grammars() {
        let user = if reg.user_names.contains(&name) {
            "  [user]"
        } else {
            ""
        };
        let mut aliases = aliases.join(" ");
        if aliases.chars().count() > 60 {
            aliases = format!("{}...", aliases.chars().take(57).collect::<String>());
        }
        println!("{name:<34} {aliases:<60}{user}");
    }
    print_warnings(&reg);
    ExitCode::SUCCESS
}

/// `approbo themes`: every syntax theme, with `*` on the active one.
pub fn themes() -> ExitCode {
    let reg = highlight::Registry::load();
    for (name, user) in &reg.themes {
        let mark = if *name == reg.theme_name { "*" } else { " " };
        println!("{mark} {name}{}", if *user { "  [user]" } else { "" });
    }
    print_warnings(&reg);
    ExitCode::SUCCESS
}

/// `approbo keys`: every action `[keys]` can rebind, with the keys it has now.
pub fn keys() -> ExitCode {
    use crate::ui::keys::{ACTIONS, load_keymap};
    let warnings = load_keymap();
    let map = crate::ui::keys::keymap();
    let width = ACTIONS.iter().map(|a| a.name.len()).max().unwrap_or(0);
    for a in ACTIONS {
        let mark = if map.is_custom(a.command) { "*" } else { " " };
        let keys = match map.label(a.command) {
            k if k.is_empty() => "(none)".to_owned(),
            k => k,
        };
        println!("{mark} {:<width$}  {:<22}  {}", a.name, keys, a.title);
    }
    for w in warnings {
        eprintln!("approbo: {w}");
    }
    ExitCode::SUCCESS
}

/// `approbo lang FILE`: the language `file` is highlighted as.
pub fn lang(file: &str) -> ExitCode {
    let reg = highlight::Registry::load();
    let first = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| t.lines().next().map(|l| format!("{l}\n")));
    // Associations with "/" match repo-relative paths.
    let rel = repo_relative(file).unwrap_or_else(|| file.to_owned());
    match reg.lang_for(&rel, first.as_deref()) {
        Some(l) => println!("{l}"),
        None => println!("plain text (no language matched)"),
    }
    ExitCode::SUCCESS
}

/// `file` relative to the root of the repository it's in, with `/` between its
/// parts, or `None` outside a repository. `file` doesn't have to exist: the part
/// of it that does is resolved on disk (symlinks, Windows' `\\?\` prefix) and
/// the rest is added on lexically, so `./a/new.env`, `../a/new.env` and an
/// absolute path all give `a/new.env`.
fn repo_relative(file: &str) -> Option<String> {
    let raw = std::env::current_dir().ok()?.join(file);
    let base = raw.ancestors().find(|a| a.exists())?;
    let rest = raw.strip_prefix(base).ok()?;
    let dir = if base.is_dir() { base } else { base.parent()? };
    let top = std::fs::canonicalize(git::toplevel(dir)?).ok()?;
    let mut abs = std::fs::canonicalize(base).ok()?;
    for c in rest.components() {
        match c {
            Component::ParentDir => {
                abs.pop();
            }
            Component::Normal(part) => abs.push(part),
            _ => {}
        }
    }
    let rel = abs.strip_prefix(&top).ok()?;
    let parts: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
    Some(parts.join("/"))
}

/// `approbo plugins`: the plugins folder, each plugin with what it contributes,
/// and why any plugin or pack didn't load.
pub fn plugins() -> ExitCode {
    let dir = plugins::dir();
    let loaded = plugins::load(&dir);
    println!("Plugins dir: {}", dir.display());
    if loaded.plugins.is_empty() {
        println!("\nNo plugins.");
    }
    for p in &loaded.plugins {
        println!();
        if p.description.is_empty() {
            println!("{}", p.name);
        } else {
            println!("{}: {}", p.name, p.description);
        }
        println!("  {}", p.dir.display());
        for pack in &p.packs {
            let builtin = crate::packs::builtin().iter().any(|b| b.name == pack.name);
            let files = pack
                .extensions
                .iter()
                .map(|e| format!(".{e}"))
                .chain(pack.grammars.iter().map(|g| format!("grammar {g}")))
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "  pack {}{}{}",
                pack.name,
                if files.is_empty() {
                    String::new()
                } else {
                    format!(" ({files})")
                },
                if builtin { "  [replaces built-in]" } else { "" }
            );
        }
        for agent in &p.agents {
            let builtin = crate::agents::builtin()
                .iter()
                .any(|b| b.name == agent.name);
            println!(
                "  agent {} ({}){}",
                agent.name,
                agent.display,
                if builtin { "  [replaces built-in]" } else { "" }
            );
        }
    }
    if !loaded.warnings.is_empty() {
        println!("\nWarnings:");
        for w in &loaded.warnings {
            println!("  {w}");
        }
    }
    ExitCode::SUCCESS
}

/// `approbo init`: create the config directory and its folders, and an example
/// `config.toml` unless there's one already.
pub fn init() -> ExitCode {
    let dir = highlight::config_dir();
    for sub in ["grammars", "themes", "extensions", "plugins"] {
        if let Err(e) = std::fs::create_dir_all(dir.join(sub)) {
            eprintln!("approbo: {e}");
            return ExitCode::FAILURE;
        }
    }
    let cfg = dir.join("config.toml");
    if cfg.exists() {
        println!("{} already exists, left untouched", cfg.display());
    } else if let Err(e) = std::fs::write(&cfg, highlight::EXAMPLE_CONFIG) {
        eprintln!("approbo: {e}");
        return ExitCode::FAILURE;
    } else {
        println!("wrote {}", cfg.display());
    }
    println!(
        "drop grammars in {}/grammars, themes in {}/themes,",
        dir.display(),
        dir.display()
    );
    println!(
        "unpacked VS Code extensions in {}/extensions,",
        dir.display()
    );
    println!("or approbo plugins in {}/plugins", dir.display());
    println!("`approbo setup` asks for your preferences and writes them for you");
    ExitCode::SUCCESS
}

/// `approbo reset [PATH]`: forget the approvals a manual review saved, so the next
/// `approbo` shows everything `git diff HEAD` shows.
pub fn reset(path: Option<&std::path::Path>) -> ExitCode {
    let dir = path.unwrap_or(std::path::Path::new("."));
    let Some(repo) = git::toplevel(dir) else {
        eprintln!("approbo: {} is not inside a git repository", dir.display());
        return ExitCode::FAILURE;
    };
    match crate::base::reset(&repo) {
        Ok(0) => {
            println!("approbo: no saved approvals");
            ExitCode::SUCCESS
        }
        Ok(n) => {
            println!("approbo: forgot saved approvals for {n} file(s)");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("approbo: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `approbo trust [--revoke | --list] [PATH]`: allow or revoke `[review].checks`
/// from a repository's `.approbo.toml`.
pub fn trust(path: Option<&std::path::Path>, revoke: bool, list: bool) -> ExitCode {
    if list {
        let map = match crate::config::list_trusted() {
            Ok(map) => map,
            Err(e) => {
                eprintln!("approbo: {e}");
                return ExitCode::FAILURE;
            }
        };
        if map.is_empty() {
            println!("No trusted repositories.");
        } else {
            for (repo, checks) in map {
                println!("{repo}");
                for c in checks {
                    println!("  {c}");
                }
            }
        }
        return ExitCode::SUCCESS;
    }

    let dir = path.unwrap_or(std::path::Path::new("."));
    let Some(repo) = git::toplevel(dir) else {
        eprintln!("approbo: {} is not inside a git repository", dir.display());
        return ExitCode::FAILURE;
    };

    if revoke {
        return match crate::config::revoke_trust(&repo) {
            Ok(true) => {
                println!("approbo: revoked trust for {}", repo.display());
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("approbo: {} was not trusted", repo.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("approbo: {e}");
                ExitCode::FAILURE
            }
        };
    }

    let cfg_path = crate::config::repo_config_path(&repo);
    let text = match read_repo_config(&repo, &cfg_path) {
        Ok(t) => t,
        Err(msg) => {
            eprintln!("approbo: {msg}");
            return ExitCode::FAILURE;
        }
    };
    let info = crate::config::inspect(&text);
    if let Some(err) = info.parse_error {
        eprintln!("approbo: {}: {err}", cfg_path.display());
        return ExitCode::FAILURE;
    }
    let checks = crate::config::parse_checks(&text);
    if checks.is_empty() {
        println!(
            "approbo: {} has no checks to trust (other settings already apply automatically)",
            cfg_path.display()
        );
        return ExitCode::SUCCESS;
    }
    if let Err(e) = crate::config::trust_repo(&repo, &checks) {
        eprintln!("approbo: {e}");
        return ExitCode::FAILURE;
    }
    println!("approbo: trusted checks for {}:", repo.display());
    for c in &checks {
        println!("  {c}");
    }
    ExitCode::SUCCESS
}

fn read_repo_config(repo: &std::path::Path, cfg_path: &std::path::Path) -> Result<String, String> {
    std::fs::read_to_string(cfg_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "no {} in {}",
                crate::config::REPO_CONFIG_FILE,
                repo.display()
            )
        } else {
            format!("{}: {e}", cfg_path.display())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_repo_config_distinguishes_not_found_from_other_read_errors() {
        let dir = crate::testutil::temp_dir("info-trust-read-err");
        let cfg = crate::config::repo_config_path(&dir);

        let missing_err = read_repo_config(&dir, &cfg).unwrap_err();
        assert!(
            missing_err.contains("no .approbo.toml in"),
            "expected NotFound message, got: {missing_err}"
        );

        std::fs::write(&cfg, b"\xff\xfe[review]\n").unwrap();
        let utf8_err = read_repo_config(&dir, &cfg).unwrap_err();
        assert!(
            utf8_err.contains(&cfg.display().to_string()),
            "expected path in read error, got: {utf8_err}"
        );
        assert!(
            !utf8_err.contains("no .approbo.toml in"),
            "non-NotFound error must not be masked as missing file: {utf8_err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
