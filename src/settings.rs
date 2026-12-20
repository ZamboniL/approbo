// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading and in-place editing of `config.toml` for the Settings modal.
//!
//! Uses `toml_edit` so user comments, formatting, and untouched keys stay intact
//! whenever a setting changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item};

fn gate_str(g: crate::config::GateLevel) -> &'static str {
    match g {
        crate::config::GateLevel::Off => "off",
        crate::config::GateLevel::High => "high",
        crate::config::GateLevel::Medium => "medium",
    }
}

/// All user-configurable settings from `config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// `[ui] mode`: `"auto"`, `"gui"`, or `"tui"`.
    pub mode: String,
    /// `[ui] layout`: `"unified"`, `"split"`, or `"auto"`.
    pub layout: String,
    /// `[ui] tmux`: `"popup"`, `"split"`, or `"window"`.
    pub tmux: String,
    /// `[ui] terminal`: command + args for launching a terminal emulator.
    pub terminal: Vec<String>,
    /// `[ui] editor`: external editor command or template (empty = unset).
    pub editor: String,
    /// `[ui] inbox`: open `approbo hook` reviews in a single shared `approbo inbox` (default: `true`).
    pub inbox: bool,
    /// `[highlight] theme`: syntax theme name, which also colors the window.
    pub syntax_theme: String,
    /// `[review] order`: `"risk"` or `"path"`.
    pub order: String,
    /// `[review] diff_algorithm`: `"histogram"`, `"patience"`, or `"myers"`.
    pub diff_algorithm: String,
    /// `[review] rules_file`: repo-relative path for project rules.
    pub rules_file: String,
    /// `[review] commit_when_approved`: ask agent to commit when all approved.
    pub commit_when_approved: bool,
    /// `[review] gate`: `"off"`, `"high"`, or `"medium"`.
    pub gate: String,
    /// `[review] gate_max_bounces`: max automatic bounces per turn.
    pub gate_max_bounces: u8,
    /// `[review] noise_defaults`: include built-in lockfile/generated globs.
    pub noise_defaults: bool,
    /// `[review] noise`: extra noise globs.
    pub noise: Vec<String>,
    /// `[review] checks`: shell commands run on working-tree reviews.
    pub checks: Vec<String>,
    /// `[review] reasons`: quick-pick rejection/comment chips.
    pub reasons: Vec<String>,
    /// `[languages]`: file glob -> language name associations.
    pub languages: Vec<(String, String)>,
    /// `[update] check`: check for updates (GitHub Releases, or crates.io for a
    /// `cargo install`) and show notifications.
    pub update_check: bool,
    /// `[keys]`: action name -> the keys that replace its defaults, by name.
    pub keys: Vec<(String, Vec<String>)>,
    /// `[preview] images`: draw changed images in the window.
    pub preview_images: bool,
    /// `[preview] max_mb`: the biggest file, in megabytes, the window decodes.
    pub preview_max_mb: usize,
    /// `[preview] video`: describe and show frames from changed videos.
    pub preview_video: bool,
    /// `[preview] ffmpeg`: where ffmpeg is; empty for `PATH`.
    pub preview_ffmpeg: String,
}

impl Default for Settings {
    fn default() -> Self {
        let review = crate::config::ReviewConfig::default();
        Self {
            mode: "auto".into(),
            layout: "unified".into(),
            tmux: "popup".into(),
            terminal: Vec::new(),
            editor: String::new(),
            inbox: true,
            syntax_theme: crate::highlight::DEFAULT_THEME.into(),
            order: if review.risk_order { "risk" } else { "path" }.into(),
            diff_algorithm: review.diff_algorithm.as_str().into(),
            rules_file: review.rules_file,
            commit_when_approved: review.commit_when_approved,
            gate: gate_str(review.gate).into(),
            gate_max_bounces: review.gate_max_bounces,
            noise_defaults: review.noise_defaults,
            noise: review.noise,
            checks: review.checks,
            reasons: review.reasons,
            languages: Vec::new(),
            update_check: crate::update::UpdateConfig::default().check,
            keys: Vec::new(),
            preview_images: crate::preview::config::PreviewConfig::default().images,
            preview_max_mb: crate::preview::config::DEFAULT_MAX_MB,
            preview_video: false,
            preview_ffmpeg: String::new(),
        }
    }
}

/// Path to `config.toml`.
pub fn config_path() -> PathBuf {
    crate::highlight::config_dir().join("config.toml")
}

/// Parse all settings from `text` (`config.toml`). `fallback_theme` is used when
/// `[highlight] theme` is absent or empty.
pub fn parse(text: &str, fallback_theme: &str) -> Settings {
    let review = crate::config::parse(text);
    let table = text.parse::<toml::Table>().unwrap_or_default();
    let ui = table.get("ui").and_then(toml::Value::as_table);

    let ui_str = |key: &str, ok: &[&str], default: &str| {
        let v = ui
            .and_then(|u| u.get(key))
            .and_then(toml::Value::as_str)
            .map(|v| v.trim().to_ascii_lowercase());
        match v.as_deref() {
            Some("window") if key == "mode" => "gui".to_owned(),
            Some("terminal") if key == "mode" => "tui".to_owned(),
            Some(v) if ok.contains(&v) => v.to_owned(),
            _ => default.to_owned(),
        }
    };

    let terminal = match ui.and_then(|u| u.get("terminal")) {
        Some(toml::Value::String(s)) => s.split_whitespace().map(String::from).collect(),
        Some(toml::Value::Array(a)) => {
            let mut v: Vec<String> = a
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
            if let Some(cmd) = v.first_mut() {
                let trimmed = cmd.trim().to_owned();
                if trimmed.is_empty() {
                    v.clear();
                } else {
                    *cmd = trimmed;
                }
            }
            v
        }
        _ => Vec::new(),
    };

    let editor = ui
        .and_then(|u| u.get("editor"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let inbox = ui
        .and_then(|u| u.get("inbox"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);

    let highlight = table.get("highlight").and_then(toml::Value::as_table);
    let syntax_theme = highlight
        .and_then(|h| h.get("theme"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_theme)
        .to_owned();

    let languages = table
        .get("languages")
        .and_then(toml::Value::as_table)
        .map(|t| {
            let sorted: BTreeMap<String, String> = t
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect();
            sorted.into_iter().collect()
        })
        .unwrap_or_default();

    let update = crate::update::parse_config(text);
    let preview = crate::preview::config::parse(text);

    Settings {
        mode: ui_str("mode", &["auto", "gui", "tui"], "auto"),
        layout: ui_str("layout", &["unified", "split", "auto"], "unified"),
        tmux: ui_str("tmux", &["popup", "split", "window"], "popup"),
        terminal,
        editor,
        inbox,
        syntax_theme,
        order: if review.risk_order { "risk" } else { "path" }.into(),
        diff_algorithm: review.diff_algorithm.as_str().into(),
        rules_file: review.rules_file,
        commit_when_approved: review.commit_when_approved,
        gate: gate_str(review.gate).into(),
        gate_max_bounces: review.gate_max_bounces,
        noise_defaults: review.noise_defaults,
        noise: review.noise,
        checks: review.checks,
        reasons: review.reasons,
        languages,
        update_check: update.check,
        keys: crate::ui::keys::entries(text),
        preview_images: preview.images,
        preview_max_mb: preview.max_mb,
        preview_video: preview.video,
        preview_ffmpeg: preview.ffmpeg.unwrap_or_default(),
    }
}

/// Load settings from `config.toml`, returning any I/O or TOML parse error
/// without discarding defaults.
pub fn load(fallback_theme: &str) -> (Settings, Option<String>) {
    load_from(&config_path(), fallback_theme)
}

fn load_from(path: &Path, fallback_theme: &str) -> (Settings, Option<String>) {
    let defaults = || Settings {
        syntax_theme: fallback_theme.to_owned(),
        ..Settings::default()
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (defaults(), None),
        Err(e) => {
            return (
                defaults(),
                Some(format!("can't read {}: {e}", path.display())),
            );
        }
    };
    if let Err(e) = text.parse::<DocumentMut>() {
        return (
            parse(&text, fallback_theme),
            Some(format!(
                "config.toml has invalid TOML ({e}); fix it before saving"
            )),
        );
    }
    (parse(&text, fallback_theme), None)
}

use crate::config::{set_toml_value as set, toml_array as array};

fn remove(doc: &mut DocumentMut, table: &str, key: &str) {
    if let Some(t) = doc.get_mut(table).and_then(Item::as_table_like_mut) {
        t.remove(key);
    }
}

/// Return `text` with every key that differs between `old` and `new` updated.
pub fn apply(text: &str, old: &Settings, new: &Settings) -> Result<String, String> {
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("config.toml isn't valid TOML ({e}); fix it first"))?;

    let strs = [
        ("ui", "mode", &old.mode, &new.mode),
        ("ui", "layout", &old.layout, &new.layout),
        ("ui", "tmux", &old.tmux, &new.tmux),
        ("highlight", "theme", &old.syntax_theme, &new.syntax_theme),
        ("review", "order", &old.order, &new.order),
        (
            "review",
            "diff_algorithm",
            &old.diff_algorithm,
            &new.diff_algorithm,
        ),
        ("review", "gate", &old.gate, &new.gate),
    ];
    for (table, key, o, n) in strs {
        if o != n {
            set(&mut doc, table, key, n.as_str().into())?;
        }
    }

    if old.editor != new.editor {
        let trimmed = new.editor.trim();
        if trimmed.is_empty() {
            remove(&mut doc, "ui", "editor");
        } else {
            set(&mut doc, "ui", "editor", trimmed.into())?;
        }
    }

    // A blank rules_file is ignored on load (falling back to the default), so
    // clearing the field removes the key rather than writing a dead value.
    if old.rules_file.trim() != new.rules_file.trim() {
        let trimmed = new.rules_file.trim();
        if trimmed.is_empty() {
            remove(&mut doc, "review", "rules_file");
        } else {
            set(&mut doc, "review", "rules_file", trimmed.into())?;
        }
    }

    if old.terminal != new.terminal {
        if new.terminal.is_empty() {
            remove(&mut doc, "ui", "terminal");
        } else {
            set(&mut doc, "ui", "terminal", array(&new.terminal))?;
        }
    }

    if old.inbox != new.inbox {
        set(&mut doc, "ui", "inbox", new.inbox.into())?;
    }

    if old.preview_images != new.preview_images {
        set(&mut doc, "preview", "images", new.preview_images.into())?;
    }

    if old.preview_max_mb != new.preview_max_mb {
        let mb = i64::try_from(new.preview_max_mb).unwrap_or(i64::MAX);
        set(&mut doc, "preview", "max_mb", mb.into())?;
    }

    if old.preview_video != new.preview_video {
        set(&mut doc, "preview", "video", new.preview_video.into())?;
    }

    if old.preview_ffmpeg != new.preview_ffmpeg {
        let trimmed = new.preview_ffmpeg.trim();
        if trimmed.is_empty() {
            remove(&mut doc, "preview", "ffmpeg");
        } else {
            set(&mut doc, "preview", "ffmpeg", trimmed.into())?;
        }
    }

    if old.commit_when_approved != new.commit_when_approved {
        set(
            &mut doc,
            "review",
            "commit_when_approved",
            new.commit_when_approved.into(),
        )?;
    }

    if old.gate_max_bounces != new.gate_max_bounces {
        set(
            &mut doc,
            "review",
            "gate_max_bounces",
            i64::from(new.gate_max_bounces).into(),
        )?;
    }

    if old.noise_defaults != new.noise_defaults {
        set(
            &mut doc,
            "review",
            "noise_defaults",
            new.noise_defaults.into(),
        )?;
    }

    if old.noise != new.noise {
        set(&mut doc, "review", "noise", array(&new.noise))?;
    }

    if old.checks != new.checks {
        set(&mut doc, "review", "checks", array(&new.checks))?;
        remove(&mut doc, "review", "check");
    }

    if old.reasons != new.reasons {
        set(&mut doc, "review", "reasons", array(&new.reasons))?;
    }

    if old.languages != new.languages {
        let old_keys: Vec<String> = old.languages.iter().map(|(k, _)| k.clone()).collect();
        let new_map: BTreeMap<&str, &str> = new
            .languages
            .iter()
            .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect();
        if let Some(t) = doc.get_mut("languages").and_then(Item::as_table_like_mut) {
            for k in &old_keys {
                if !new_map.contains_key(k.as_str()) {
                    t.remove(k);
                }
            }
        }
        for (k, v) in new_map {
            set(&mut doc, "languages", k, v.into())?;
        }
    }

    if old.update_check != new.update_check {
        set(&mut doc, "update", "check", new.update_check.into())?;
    }

    if old.keys != new.keys {
        if let Some(t) = doc.get_mut("keys").and_then(Item::as_table_like_mut) {
            for (k, _) in &old.keys {
                if !new.keys.iter().any(|(n, _)| n == k) {
                    t.remove(k);
                }
            }
        }
        for (name, specs) in &new.keys {
            if old.keys.iter().any(|(o, s)| o == name && s == specs) {
                continue;
            }
            let v = match specs.as_slice() {
                [one] => one.as_str().into(),
                many => array(many),
            };
            set(&mut doc, "keys", name, v)?;
        }
    }

    Ok(doc.to_string())
}

/// Persist changes from `old` to `new` into `config.toml` atomically.
pub fn save(old: &Settings, new: &Settings) -> Result<(), String> {
    save_to(&crate::highlight::config_dir(), old, new)
}

fn save_to(dir: &Path, old: &Settings, new: &Settings) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    let file = dir.join("config.toml");
    let existing = match std::fs::read_to_string(&file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("can't read {}: {e}", file.display())),
    };
    let text = existing
        .clone()
        .unwrap_or_else(|| crate::highlight::EXAMPLE_CONFIG.to_owned());
    let out = apply(&text, old, new)?;
    if existing.as_deref() == Some(out.as_str()) {
        return Ok(());
    }
    for sub in ["grammars", "themes", "extensions", "plugins"] {
        std::fs::create_dir_all(dir.join(sub))
            .map_err(|e| format!("{}: {e}", dir.join(sub).display()))?;
    }
    crate::store::write_atomic(&file, &out).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_round_trips_all_keys() {
        let text = r#"# user comment
[ui]
mode = "gui"
layout = "split"
tmux = "window"
terminal = ["kitty", "--single"]
editor = "nvim"

[highlight]
theme = "nord"

[review]
order = "path"
diff_algorithm = "patience"
rules_file = "AGENTS.md"
commit_when_approved = true
noise_defaults = false
noise = ["docs/gen/**"]
checks = ["cargo test"]
reasons = ["Needs a test"]

[languages]
"*.mdx" = "markdown"

[update]
check = false
"#;
        let old = parse(text, "dark-plus");
        assert_eq!(old.mode, "gui");
        assert_eq!(old.layout, "split");
        assert_eq!(old.tmux, "window");
        assert_eq!(old.terminal, ["kitty", "--single"]);
        assert_eq!(old.editor, "nvim");
        assert_eq!(old.syntax_theme, "nord");
        assert_eq!(old.order, "path");
        assert_eq!(old.diff_algorithm, "patience");
        assert_eq!(old.rules_file, "AGENTS.md");
        assert!(old.commit_when_approved);
        assert!(!old.noise_defaults);
        assert_eq!(old.noise, ["docs/gen/**"]);
        assert_eq!(old.checks, ["cargo test"]);
        assert_eq!(old.reasons, ["Needs a test"]);
        assert_eq!(old.languages, vec![("*.mdx".into(), "markdown".into())]);
        assert!(!old.update_check);

        // No-op apply leaves file untouched.
        assert_eq!(apply(text, &old, &old).unwrap(), text);

        // Changing a subset preserves comments and untouched keys.
        let mut new = old.clone();
        new.layout = "auto".into();
        new.diff_algorithm = "myers".into();
        new.syntax_theme = "catppuccin-latte".into();
        new.editor = String::new();
        new.inbox = false;
        new.noise_defaults = true;
        new.languages.push(("Justfile".into(), "make".into()));
        new.update_check = true;
        new.preview_images = false;
        new.preview_max_mb = 8;
        new.preview_video = true;
        new.preview_ffmpeg = " /opt/ff/ffmpeg ".into();
        let out = apply(text, &old, &new).unwrap();
        assert!(out.contains("# user comment"));
        assert!(out.contains("layout = \"auto\""));
        assert!(out.contains("diff_algorithm = \"myers\""));
        assert!(!out.contains("editor ="));
        assert!(out.contains("inbox = false"));
        assert!(out.contains("noise_defaults = true"));
        assert!(out.contains("Justfile = \"make\""));
        assert!(out.contains("check = true"));
        assert!(out.contains(
            "[preview]\nimages = false\nmax_mb = 8\nvideo = true\nffmpeg = \"/opt/ff/ffmpeg\""
        ));
        let reparsed = parse(&out, "dark-plus");
        assert_eq!(reparsed.layout, "auto");
        assert_eq!(reparsed.diff_algorithm, "myers");
        assert_eq!(reparsed.syntax_theme, "catppuccin-latte");
        assert_eq!(reparsed.editor, "");
        assert!(!reparsed.inbox);
        assert!(reparsed.noise_defaults);
        assert!(reparsed.update_check);
        assert!(!reparsed.preview_images);
        assert_eq!(reparsed.preview_max_mb, 8);
        assert!(reparsed.preview_video);
        assert_eq!(reparsed.preview_ffmpeg, "/opt/ff/ffmpeg");
        assert_eq!(
            reparsed.languages,
            vec![
                ("*.mdx".into(), "markdown".into()),
                ("Justfile".into(), "make".into()),
            ]
        );
    }

    #[test]
    fn clearing_rules_file_removes_the_key() {
        let text = "[review]\nrules_file = \"AGENTS.md\" # where rules go\norder = \"path\"\n";
        let old = parse(text, "dark-plus");
        assert_eq!(old.rules_file, "AGENTS.md");

        for blank in ["", "   "] {
            let mut new = old.clone();
            new.rules_file = blank.into();
            let out = apply(text, &old, &new).unwrap();
            assert!(!out.contains("rules_file"), "{blank:?} left the key: {out}");
            assert!(out.contains("order = \"path\""));
            assert_eq!(parse(&out, "dark-plus").rules_file, "CLAUDE.md");
        }

        let mut new = old.clone();
        new.rules_file = "  docs/RULES.md ".into();
        let out = apply(text, &old, &new).unwrap();
        assert!(out.contains("rules_file = \"docs/RULES.md\" # where rules go"));
        assert_eq!(parse(&out, "dark-plus").rules_file, "docs/RULES.md");

        // Only whitespace changed: nothing to write.
        new.rules_file = " AGENTS.md ".into();
        assert_eq!(apply(text, &old, &new).unwrap(), text);
    }

    #[test]
    fn refuses_invalid_toml() {
        let old = Settings::default();
        let mut new = old.clone();
        new.layout = "split".into();
        assert!(apply("[ui\n", &old, &new).is_err());
    }

    #[test]
    fn save_and_load_refuse_non_notfound_read_errors_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");

        // Missing file (NotFound) loads defaults cleanly and writes EXAMPLE_CONFIG + diff on save.
        let (loaded, err) = load_from(&file, "dark-plus");
        assert!(err.is_none());
        let mut changed = loaded.clone();
        changed.layout = "split".into();
        save_to(dir.path(), &loaded, &changed).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("layout = \"split\"")
        );

        // Invalid UTF-8 triggers a non-NotFound read error: must report an error and never overwrite.
        let raw = b"# important user comment\n\xff\xfe\n";
        std::fs::write(&file, raw).unwrap();
        let (_, err) = load_from(&file, "dark-plus");
        assert!(err.is_some(), "expected read error from load_from");
        let save_err = save_to(dir.path(), &loaded, &changed).unwrap_err();
        assert!(save_err.contains("config.toml"), "{save_err}");
        assert_eq!(std::fs::read(&file).unwrap(), raw);

        // A directory at config.toml also fails without clobbering.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let (_, err) = load_from(&file, "dark-plus");
        assert!(
            err.is_some(),
            "expected directory read error from load_from"
        );
        assert!(save_to(dir.path(), &loaded, &changed).is_err());
        assert!(file.is_dir());
    }

    #[test]
    fn ui_parsing_normalizes_case_whitespace_and_blank_terminal() {
        let s = parse(
            "[ui]\nmode = \" WINDOW \"\nlayout = \" SPLIT \"\ntmux = \" Window \"\nterminal = [\"\"]\n",
            "dark-plus",
        );
        assert_eq!(s.mode, "gui");
        assert_eq!(s.layout, "split");
        assert_eq!(s.tmux, "window");
        assert!(s.terminal.is_empty());

        assert!(
            parse("[ui]\nterminal = [\"   \"]\n", "dark-plus")
                .terminal
                .is_empty()
        );
        assert!(
            parse("[ui]\nterminal = [\"\", \"--flag\"]\n", "dark-plus")
                .terminal
                .is_empty()
        );
        assert_eq!(
            parse(
                "[ui]\nterminal = [\"  wezterm  \", \"start\", \"--\"]\n",
                "dark-plus"
            )
            .terminal,
            vec!["wezterm", "start", "--"]
        );
        assert_eq!(
            parse(
                "[ui]\nterminal = [\"kitty\", \"--title\", \"\"]\n",
                "dark-plus"
            )
            .terminal,
            vec!["kitty", "--title", ""]
        );
    }

    #[test]
    fn keys_round_trip_as_strings_or_lists() {
        let text = "[keys]\n# mine\napprove = \"y\"\nnext = [\"j\", \"Down\"]\n";
        let old = parse(text, "dark-plus");
        assert_eq!(
            old.keys,
            vec![
                ("approve".to_owned(), vec!["y".to_owned()]),
                ("next".to_owned(), vec!["j".to_owned(), "Down".to_owned()]),
            ]
        );
        let mut new = old.clone();
        new.keys.retain(|(n, _)| n != "next");
        new.keys[0].1 = vec!["Y".into()];
        new.keys.push(("quit".into(), Vec::new()));
        new.keys
            .push(("reject".into(), vec!["n".into(), "N".into()]));
        let out = apply(text, &old, &new).unwrap();
        assert!(out.contains("# mine"), "{out}");
        assert!(out.contains("approve = \"Y\""), "{out}");
        assert!(!out.contains("next ="), "{out}");
        assert!(out.contains("quit = []"), "{out}");
        assert!(out.contains("reject = [\"n\", \"N\"]"), "{out}");
        assert_eq!(parse(&out, "dark-plus").keys, new.keys);
    }
}
