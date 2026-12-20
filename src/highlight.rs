// SPDX-License-Identifier: GPL-3.0-or-later
//! Syntax highlighting with giallo, which runs VS Code's TextMate grammars and
//! themes as they are, plus the user's own.
//!
//! Layout of the config dir (`$XDG_CONFIG_HOME/approbo`, default `~/.config/approbo`):
//!
//!   config.toml       interface choice, theme, file associations
//!   grammars/         *.tmLanguage, *.tmLanguage.json
//!   themes/           VS Code *.json color themes, *.tmTheme
//!   extensions/       unpacked VS Code extensions (anything with a package.json
//!                     that contributes grammars/languages/themes)

use crate::{langs, tm};
use fancy_regex::Regex;
use giallo::{FontStyle, HighlightOptions, ThemeVariant};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// VS Code's default dark theme.
pub const DEFAULT_THEME: &str = "dark-plus";

/// Loaded once, and shared: by the background highlighter, and by the risk
/// analysis, which asks the grammars where strings and comments are.
pub static REG: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();

/// The shared registry, loading it if no one has yet.
pub fn registry() -> &'static Registry {
    REG.get_or_init(Registry::load)
}

/// A theme no one sees: it paints comments, strings and the rest each in a color
/// of its own, so highlighting with it tells which parts of a line are which. It
/// uses the grammars' standard scopes, so it works for every language they cover.
/// Code embedded in a string (an interpolation) is code again.
const PROBE_THEME: &str = r##"{
  "name": "approbo-probe",
  "type": "dark",
  "colors": { "editor.foreground": "#010101", "editor.background": "#000000" },
  "tokenColors": [
    { "scope": ["comment"], "settings": { "foreground": "#020202" } },
    { "scope": ["string", "constant.character", "constant.other.symbol"],
      "settings": { "foreground": "#030303" } },
    { "scope": ["meta.embedded", "meta.template.expression", "meta.interpolation",
                "source.embedded", "punctuation.section.embedded",
                "punctuation.definition.template-expression"],
      "settings": { "foreground": "#010101" } }
  ]
}"##;
const PROBE_NAME: &str = "approbo-probe";

/// What part of a line a piece of text is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokKind {
    Code,
    Comment,
    Str,
}

/// A run of text in one style.
#[derive(Clone, Debug)]
pub struct Span {
    pub rgb: [u8; 3],
    pub italic: bool,
    pub underline: bool,
    pub text: String,
}

/// A highlighted line.
pub type Line = Vec<Span>;

/// `$XDG_CONFIG_HOME/approbo`, else `~/.config/approbo`, or `%APPDATA%\approbo` on
/// Windows.
///
/// Tests get a folder of their own instead ([`crate::testutil::config_dir`]): a
/// running approbo prunes the sessions it finds in the real one.
pub fn config_dir() -> PathBuf {
    #[cfg(test)]
    return crate::testutil::config_dir().to_path_buf();
    #[cfg_attr(test, allow(unreachable_code))]
    let var = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = var("XDG_CONFIG_HOME").unwrap_or_else(|| {
        if cfg!(windows) {
            var("APPDATA").unwrap_or_else(|| PathBuf::from("."))
        } else {
            var("HOME")
                .unwrap_or_else(|| PathBuf::from("/"))
                .join(".config")
        }
    });
    base.join("approbo")
}

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    highlight: HighlightCfg,
    /// glob -> language (a name or alias from `approbo langs`, or an extension)
    #[serde(default)]
    languages: BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
struct HighlightCfg {
    theme: Option<String>,
}

/// The `config.toml` that `approbo init` writes.
pub const EXAMPLE_CONFIG: &str = r#"# approbo configuration
version = 1

[ui]
# "gui" (native window), "tui" (terminal) or "auto": the window when a display is
# available, else the terminal. `--gui` / `--tui` and $APPROBO_UI override this.
mode = "auto"
# "unified" (one column, - and + lines interleaved), "split" (old | new side by
# side), or "auto" (split when the window or terminal is wide enough). Toggle it
# while reviewing with `s`.
layout = "unified"
# From the Claude Code hook, the terminal interface can't use the agent's terminal.
# Inside tmux it opens in a popup. Elsewhere, give a command that opens a terminal
# emulator and runs the program appended to it:
# terminal = ["wezterm", "start", "--"]
# terminal = ["kitty"]
# terminal = ["gnome-terminal", "--wait", "--"]
# Inside tmux: "popup" (over the agent), "split" (a pane next to the agent, so you
# can read what it said while reviewing) or "window" (a new tmux window).
# tmux = "popup"

[review]
# Riskiest files first ("risk"), or in git's order ("path").
# order = "risk"
# Lockfiles, minified and generated files are folded and sorted last. Add your own
# globs (repo-relative, "**" crosses directories); noise_defaults = false keeps
# only yours.
# noise = ["docs/api/**"]
# noise_defaults = true
# Quick picks for a reason or comment (Ctrl+R in the terminal, chips in the window).
# reasons = ["Needs a test", "Too clever: simplify it", "Out of scope for this task"]
# Commands run when a review of your working tree opens. Failures are shown and
# go in the feedback you send.
# checks = ["cargo test"]
# Where the agent is asked to add rules made with `!`, under a "Review rules" heading.
# rules_file = "CLAUDE.md"
# Bounce the agent back once before opening a hook review if unexplained
# high-severity (or "medium") risk flags are present. Default "off".
# gate = "high"
# gate_max_bounces = 1

[highlight]
# Any builtin theme (`approbo themes` lists them) or the name of a theme you drop
# into themes/ or ship in an extension under extensions/.
theme = "dark-plus"

# File associations, like VS Code's "files.associations".
# Keys are globs: a pattern without "/" matches the file name, otherwise the
# repo-relative path ("**" crosses directories). Values are a language name or
# alias (`approbo langs`) or an extension such as "ts". When several globs
# match, the longest one wins.
[languages]
# "*.mdx" = "markdown"
# "Justfile" = "make"
# "*.conf" = "ini"
# "docker/**/*.env" = "shellscript"

# Rebind shortcuts: an action name from `approbo keys`, and one key or a list.
# A rebound action loses its default keys, and its new keys stop doing their
# default action. Line mode's keys stay as they are.
[keys]
# approve = "y"
# next = ["j", "Down"]
# submit = "Ctrl+Enter"

[preview]
# Draw changed images and GIFs under their hunk in the window.
# images = true
# Files bigger than this many megabytes get only their one-line summary.
# max_mb = 32

[update]
# Check for newer versions (on GitHub Releases, or crates.io if you installed
# with cargo) and show update notifications.
# Set to false to silence all update notifications in the CLI and UI.
# check = true
"#;

/// `[languages]` associations in the order [`Registry::lang_for`] tries them. As in
/// VS Code, the longest matching glob wins, so `docker/**/*.env` beats `*.env`.
/// Globs of equal length go in alphabetical order (TOML tables have no order).
fn by_precedence(languages: BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut assoc: Vec<_> = languages.into_iter().collect();
    // Stable sort: the BTreeMap order breaks ties.
    assoc.sort_by_key(|(glob, _)| std::cmp::Reverse(glob.chars().count()));
    assoc
}

/// A TextMate grammar the user added, with what an extension says about it.
struct Source {
    path: PathBuf,
    name: Option<String>,
    aliases: Vec<String>,
    extensions: Vec<String>,
    filenames: Vec<String>,
    first_line: Option<String>,
}

struct ThemeSource {
    path: PathBuf,
    name: String,
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut visited = HashSet::new();
    walk_rec(dir, &mut visited, out);
}

fn walk_rec(dir: &Path, visited: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let Ok(canon) = std::fs::canonicalize(dir) else {
        return;
    };
    if !visited.insert(canon) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if p.file_name()
                .is_some_and(|n| n == "node_modules" || n == ".git")
            {
                continue;
            }
            walk_rec(&p, visited, out);
        } else {
            out.push(p);
        }
    }
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `s` without `suffix` (an ASCII suffix, matched ignoring case), or `s` as it is.
fn strip_suffix_ignore_case<'a>(s: &'a str, suffix: &str) -> &'a str {
    s.len()
        .checked_sub(suffix.len())
        .filter(|&cut| {
            s.get(cut..)
                .is_some_and(|end| end.eq_ignore_ascii_case(suffix))
        })
        .map_or(s, |cut| &s[..cut])
}

fn discover(dir: &Path, warnings: &mut Vec<String>) -> (Vec<Source>, Vec<ThemeSource>) {
    let mut sources = Vec::new();
    let mut themes = Vec::new();

    let mut files = Vec::new();
    walk(&dir.join("grammars"), &mut files);
    for p in files {
        // Extensions in any case: Foo.tmlanguage and foo.JSON load too.
        let n = name_of(&p).to_ascii_lowercase();
        if n.ends_with(".sublime-syntax") {
            warnings.push(format!(
                "{}: .sublime-syntax grammars aren't supported, use a TextMate grammar",
                p.display()
            ));
        } else if n.ends_with(".tmlanguage") || n.ends_with(".json") {
            sources.push(Source {
                path: p,
                name: None,
                aliases: vec![],
                extensions: vec![],
                filenames: vec![],
                first_line: None,
            });
        }
    }

    let mut files = Vec::new();
    walk(&dir.join("themes"), &mut files);
    for p in files {
        let n = name_of(&p);
        let lower = n.to_ascii_lowercase();
        if lower.ends_with(".tmtheme") || lower.ends_with(".json") {
            // Match the extension test above: ignore case, so `Mine.JSON` is `Mine`.
            let mut stem = n.as_str();
            for suffix in [".json", ".tmtheme", "-color-theme"] {
                stem = strip_suffix_ignore_case(stem, suffix);
            }
            themes.push(ThemeSource {
                path: p,
                name: stem.to_owned(),
            });
        }
    }

    // VS Code extensions: read package.json "contributes".
    let mut files = Vec::new();
    walk(&dir.join("extensions"), &mut files);
    for manifest in files.into_iter().filter(|p| name_of(p) == "package.json") {
        let Some(base) = manifest.parent().map(Path::to_path_buf) else {
            continue;
        };
        let pkg = match tm::read_doc(&manifest) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("{}: {e}", manifest.display()));
                continue;
            }
        };
        let contrib = &pkg["contributes"];
        if !contrib.is_object() {
            continue;
        }
        let mut langs: HashMap<String, ExtLanguage> = HashMap::new();
        for l in contrib["languages"].as_array().into_iter().flatten() {
            let Some(id) = l["id"].as_str() else { continue };
            let strs = |k: &str| -> Vec<String> {
                l[k].as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            };
            let e = langs.entry(id.to_owned()).or_default();
            e.extensions.extend(
                strs("extensions")
                    .into_iter()
                    .map(|x| x.trim_start_matches('.').to_owned()),
            );
            e.filenames.extend(strs("filenames"));
            if e.first_line.is_none() {
                e.first_line = l["firstLine"].as_str().map(str::to_owned);
            }
            e.aliases.extend(strs("aliases"));
        }
        for g in contrib["grammars"].as_array().into_iter().flatten() {
            // Injection grammars (no language of their own) aren't supported.
            let (Some(lang), Some(path)) = (g["language"].as_str(), g["path"].as_str()) else {
                continue;
            };
            let info = langs.get(lang).cloned().unwrap_or_default();
            let name = info
                .aliases
                .first()
                .cloned()
                .unwrap_or_else(|| lang.to_owned());
            let mut aliases = Vec::with_capacity(info.aliases.len() + 1);
            aliases.push(lang.to_owned());
            aliases.extend(info.aliases);
            let p = base.join(path);
            sources.push(Source {
                path: p,
                name: Some(name),
                aliases,
                extensions: info.extensions,
                filenames: info.filenames,
                first_line: info.first_line,
            });
        }
        for t in contrib["themes"].as_array().into_iter().flatten() {
            let (Some(label), Some(path)) =
                (t["label"].as_str().or(t["id"].as_str()), t["path"].as_str())
            else {
                continue;
            };
            themes.push(ThemeSource {
                path: base.join(path),
                name: label.to_owned(),
            });
        }
    }
    (sources, themes)
}

/// A language an extension declares in `contributes.languages`.
#[derive(Clone, Default)]
struct ExtLanguage {
    extensions: Vec<String>,
    filenames: Vec<String>,
    first_line: Option<String>,
    aliases: Vec<String>,
}

/// The languages and themes approbo knows: giallo's built-in ones and the user's.
pub struct Registry {
    hl: giallo::Registry,
    pub theme_name: String,
    /// (name, from user dir)
    pub themes: Vec<(String, bool)>,
    /// Languages that come from the user's config dir.
    pub user_names: Vec<String>,
    /// Built-in grammar names shadowed by a user grammar with the same name/alias.
    shadowed_builtins: HashSet<String>,
    /// Name or alias (lowercase) -> the grammar's display name, so "rs" shows as "rust".
    canonical: HashMap<String, String>,
    /// From user grammars and extensions: extension / file name / scope -> grammar.
    user_exts: HashMap<String, String>,
    user_filenames: HashMap<String, String>,
    user_scopes: HashMap<String, String>,
    user_first_lines: Vec<(Regex, String)>,
    /// (matcher, match_full_path, target language)
    assoc: Vec<(globset::GlobMatcher, bool, String)>,
    pub warnings: Vec<String>,
}

impl Registry {
    /// Load the built-in languages and themes and the user's, from [`config_dir`].
    pub fn load() -> Registry {
        Registry::load_from(&config_dir())
    }

    /// Load the builtin set plus what the config dir `dir` adds.
    fn load_from(dir: &Path) -> Registry {
        let mut warnings = Vec::new();
        let cfg: Config = match std::fs::read_to_string(dir.join("config.toml")) {
            Ok(t) => toml::from_str(&t).unwrap_or_else(|e| {
                warnings.push(format!("config.toml: {e}"));
                Config::default()
            }),
            Err(_) => Config::default(),
        };
        let (sources, theme_sources) = discover(dir, &mut warnings);

        let hl = giallo::Registry::builtin().unwrap_or_else(|e| {
            warnings.push(format!("builtin grammars failed to load: {e}"));
            giallo::Registry::default()
        });
        let mut r = Registry {
            hl,
            theme_name: String::new(),
            themes: Vec::new(),
            user_names: Vec::new(),
            shadowed_builtins: HashSet::new(),
            canonical: HashMap::new(),
            user_exts: HashMap::new(),
            user_filenames: HashMap::new(),
            user_scopes: HashMap::new(),
            user_first_lines: Vec::new(),
            assoc: Vec::new(),
            warnings: Vec::new(),
        };
        for src in sources {
            r.add_grammar(src, &mut warnings);
        }

        // Collect built-in names/aliases before linking so any built-in shadowed
        // by a user grammar transfers its aliases to the overriding user grammar.
        let builtins: Vec<(String, Vec<String>)> = r
            .hl
            .get_grammar_names()
            .into_iter()
            .filter(|n| !n.name.starts_with(USER_PREFIX) && n.name != giallo::PLAIN_GRAMMAR_NAME)
            .map(|n| (n.name.to_owned(), n.aliases.to_vec()))
            .collect();
        r.resolve_builtins(builtins);
        r.hl.link_grammars();

        let mut user_themes = Vec::new();
        for t in theme_sources {
            let added = tm::theme_json(&t.path, &t.name).and_then(|doc| {
                let bytes = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
                r.hl.add_theme_from_bytes(&bytes).map_err(|e| e.to_string())
            });
            match added {
                Ok(()) => user_themes.push(t.name),
                Err(e) => warnings.push(format!("{}: {e}", t.path.display())),
            }
        }

        let mut theme_map: HashMap<String, (String, bool)> = HashMap::new();
        for t in langs::BUILTIN_THEMES {
            theme_map.insert(t.to_lowercase(), ((*t).to_owned(), false));
        }
        for t in user_themes {
            theme_map.insert(t.to_lowercase(), (t, true));
        }

        r.theme_name = match cfg.highlight.theme {
            Some(t) if !t.eq_ignore_ascii_case(PROBE_NAME) && r.hl.contains_theme(&t) => theme_map
                .get(&t.to_lowercase())
                .map(|(canon, _)| canon.clone())
                .unwrap_or(t),
            Some(t) => {
                warnings.push(format!("theme \"{t}\" not found, using {DEFAULT_THEME}"));
                DEFAULT_THEME.to_owned()
            }
            None => DEFAULT_THEME.to_owned(),
        };

        if let Err(e) = r.hl.add_theme_from_bytes(PROBE_THEME.as_bytes()) {
            warnings.push(format!("internal probe theme: {e}"));
        }

        r.themes = theme_map.into_values().collect();
        r.themes.sort_by_key(|t| t.0.to_lowercase());

        for (glob, target) in by_precedence(cfg.languages) {
            if r.resolve(&target).is_none() {
                warnings.push(format!(
                    "[languages] \"{glob}\": no language \"{target}\" (see `approbo langs`)"
                ));
            }
            match compile_glob(&glob) {
                Ok(g) => r
                    .assoc
                    .push((g.compile_matcher(), glob.contains('/'), target)),
                Err(e) => warnings.push(format!("[languages] \"{glob}\": {e}")),
            }
        }
        r.warnings = warnings;
        r
    }

    /// Register built-in grammars in `canonical`, transferring aliases only for
    /// built-ins shadowed by a previously loaded user grammar.
    fn resolve_builtins(&mut self, builtins: Vec<(String, Vec<String>)>) {
        // Snapshot user overrides before inserting built-in aliases so an
        // earlier built-in's alias never shadows a later built-in of that name.
        let user_overrides = self.canonical.clone();
        for (name, aliases) in builtins {
            if let Some(override_label) = user_overrides.get(&name.to_lowercase()) {
                self.shadowed_builtins.insert(name);
                let user_id = format!("{USER_PREFIX}{}", override_label.to_lowercase());
                for alias in aliases {
                    let akey = alias.to_lowercase();
                    if let std::collections::hash_map::Entry::Vacant(e) = self.canonical.entry(akey)
                    {
                        e.insert(override_label.clone());
                        self.hl.add_alias(&user_id, &alias);
                    }
                }
            } else {
                self.canonical.insert(name.to_lowercase(), name.clone());
                for alias in aliases {
                    self.canonical
                        .entry(alias.to_lowercase())
                        .or_insert_with(|| name.clone());
                }
            }
        }
    }

    /// Add a user grammar. A builtin can't be replaced once linked, so each gets its
    /// own name and takes over its label as an alias.
    fn add_grammar(&mut self, src: Source, warnings: &mut Vec<String>) {
        let path = src.path.display();
        let mut doc = match tm::read_doc(&src.path) {
            Ok(d) => d,
            Err(e) => return warnings.push(format!("{path}: {e}")),
        };
        let Some(obj) = doc.as_object_mut() else {
            return warnings.push(format!("{path}: grammar must be a JSON object"));
        };
        let Some(label) = src
            .name
            .or_else(|| obj.get("name").and_then(Value::as_str).map(str::to_owned))
            .or_else(|| {
                obj.get("scopeName")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        else {
            return warnings.push(format!("{path}: grammar has no name"));
        };
        if self
            .user_names
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&label))
        {
            return warnings.push(format!("{path}: duplicate grammar \"{label}\""));
        }
        let id = format!("{USER_PREFIX}{}", label.to_lowercase());
        obj.insert("name".into(), Value::String(id.clone()));
        let bytes = serde_json::to_vec(&doc).unwrap_or_default();
        if let Err(e) = self.hl.add_grammar_from_bytes(&bytes) {
            return warnings.push(format!("{path}: {e}"));
        }
        self.hl.add_alias(&id, &label);

        let key = label.to_lowercase();
        let file_types = doc["fileTypes"].as_array().into_iter().flatten();
        let exts = src
            .extensions
            .into_iter()
            .chain(file_types.filter_map(|v| v.as_str().map(str::to_owned)));
        for e in exts {
            self.user_exts
                .insert(e.trim_start_matches('.').to_lowercase(), key.clone());
        }
        for f in src.filenames {
            self.user_filenames.insert(f, key.clone());
        }
        if let Some(scope) = doc["scopeName"].as_str() {
            self.user_scopes.insert(scope.to_owned(), key.clone());
        }
        let first_line = src
            .first_line
            .or_else(|| doc["firstLineMatch"].as_str().map(str::to_owned));
        if let Some(l) = first_line {
            match Regex::new(&l) {
                Ok(re) => self.user_first_lines.push((re, key.clone())),
                Err(e) => warnings.push(format!("{path}: first line pattern: {e}")),
            }
        }
        self.canonical.insert(key.clone(), label.clone());
        for alias in src.aliases {
            let akey = alias.to_lowercase();
            if akey != key {
                self.hl.add_alias(&id, &alias);
                self.canonical.entry(akey).or_insert_with(|| label.clone());
            }
        }
        if !self
            .user_names
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&label))
        {
            self.user_names.push(label);
        }
    }

    /// Every language, with its aliases.
    pub fn grammars(&self) -> Vec<(String, Vec<String>)> {
        let mut v: Vec<_> = self
            .hl
            .get_grammar_names()
            .into_iter()
            .filter(|n| {
                n.name != giallo::PLAIN_GRAMMAR_NAME && !self.shadowed_builtins.contains(n.name)
            })
            .map(|n| match n.name.strip_prefix(USER_PREFIX) {
                // Its first alias is the label, lowercased by giallo.
                Some(_) => {
                    let a = n.aliases.first().cloned().unwrap_or_default();
                    let display = self.canonical.get(&a).cloned().unwrap_or(a);
                    let display_lower = display.to_lowercase();
                    let mut aliases: Vec<String> = n
                        .aliases
                        .iter()
                        .filter(|al| al.to_lowercase() != display_lower)
                        .cloned()
                        .collect();
                    aliases.sort();
                    aliases.dedup();
                    (display, aliases)
                }
                None => (n.name.to_owned(), n.aliases.to_vec()),
            })
            .collect();
        v.sort_by_key(|g| g.0.to_lowercase());
        v.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
        v
    }

    /// A language name, alias, user grammar scope or extension -> its display name.
    fn resolve(&self, target: &str) -> Option<String> {
        if let Some(k) = self.user_scopes.get(target) {
            return self.canonical.get(k).cloned();
        }
        let t = target.trim_start_matches('.').to_lowercase();
        self.canonical.get(&t).cloned().or_else(|| self.by_ext(&t))
    }

    fn by_ext(&self, ext: &str) -> Option<String> {
        let ext = ext.to_lowercase();
        if let Some(k) = self.user_exts.get(&ext) {
            return self.canonical.get(k).cloned();
        }
        if let Some(c) = self.canonical.get(&ext) {
            return Some(c.clone());
        }
        let (_, lang) = langs::EXTENSIONS.iter().find(|(e, _)| *e == ext)?;
        self.canonical.get(*lang).cloned()
    }

    /// Pick the language for a repo-relative path, VS Code style:
    /// user associations > exact file names > extension > first line.
    pub fn lang_for(&self, path: &str, first_line: Option<&str>) -> Option<String> {
        let normalized = if path.contains('\\') {
            std::borrow::Cow::Owned(path.replace('\\', "/"))
        } else {
            std::borrow::Cow::Borrowed(path)
        };
        let path = normalized.as_ref();
        let fname = path.rsplit('/').next().unwrap_or(path);
        for (matcher, has_slash, target) in &self.assoc {
            let subject = if *has_slash { path } else { fname };
            if matcher.is_match(subject)
                && let Some(s) = self.resolve(target)
            {
                return Some(s);
            }
        }
        if let Some(k) = self.user_filenames.get(fname) {
            return self.canonical.get(k).cloned();
        }
        if let Some((_, l)) = langs::FILENAMES.iter().find(|(f, _)| *f == fname) {
            return self.canonical.get(*l).cloned();
        }
        // Longest compound extension first: "d.ts" before "ts".
        let mut rest = fname;
        while let Some((_, ext)) = rest.split_once('.') {
            if let Some(s) = self.by_ext(ext) {
                return Some(s);
            }
            rest = ext;
        }
        let line = first_line?;
        for (re, k) in &self.user_first_lines {
            if re.is_match(line).unwrap_or(false) {
                return self.canonical.get(k).cloned();
            }
        }
        self.resolve(langs::from_first_line(line)?)
    }

    /// Split `lines` into code, comments and strings, from the top, stopping after
    /// `upto` lines (or before a line too long to highlight). Each line is its
    /// pieces in order. Empty when the language can't be highlighted.
    pub fn classify(
        &self,
        lang: &str,
        lines: &[String],
        upto: usize,
    ) -> Vec<Vec<(TokKind, String)>> {
        let Some((text, n)) = source_text(lines, upto) else {
            return Vec::new();
        };
        let opts = HighlightOptions::new(lang, ThemeVariant::Single(PROBE_NAME));
        let Ok(hl) = self.hl.highlight(&text, &opts) else {
            return Vec::new();
        };
        hl.tokens
            .into_iter()
            .take(n)
            .map(|toks| {
                toks.into_iter()
                    .filter_map(|t| {
                        let ThemeVariant::Single(st) = t.style else {
                            return None;
                        };
                        let hex = st.foreground.as_hex();
                        let kind = if hex.starts_with("#020202") {
                            TokKind::Comment
                        } else if hex.starts_with("#030303") {
                            TokKind::Str
                        } else {
                            TokKind::Code
                        };
                        Some((kind, t.text.trim_end_matches('\n').to_owned()))
                    })
                    .collect()
            })
            .collect()
    }

    /// Highlight `lines` (each ending in '\n') from the top, stopping after `upto` lines.
    #[cfg(test)]
    pub fn highlight(&self, lang: &str, lines: &[String], upto: usize) -> Vec<Line> {
        self.highlight_with_theme(lang, lines, upto, None)
    }

    /// Like [`highlight`], optionally overriding the theme name (used when the GUI
    /// toggles between its dark and light palettes).
    pub fn highlight_with_theme(
        &self,
        lang: &str,
        lines: &[String],
        upto: usize,
        theme: Option<&str>,
    ) -> Vec<Line> {
        let Some((text, n)) = source_text(lines, upto) else {
            return Vec::new();
        };
        let name = theme
            .filter(|t| self.hl.contains_theme(t))
            .unwrap_or(&self.theme_name);
        let opts = HighlightOptions::new(lang, ThemeVariant::Single(name));
        let Ok(hl) = self.hl.highlight(&text, &opts) else {
            return Vec::new();
        };
        let mut out: Vec<Line> = hl
            .tokens
            .into_iter()
            .take(n)
            .map(|toks| {
                toks.into_iter()
                    .filter_map(|t| {
                        let ThemeVariant::Single(st) = t.style else {
                            return None;
                        };
                        Some(Span {
                            rgb: hex_rgb(&st.foreground.as_hex()),
                            italic: st.font_style.contains(FontStyle::ITALIC),
                            underline: st.font_style.contains(FontStyle::UNDERLINE),
                            text: t.text.trim_end_matches('\n').to_owned(),
                        })
                    })
                    .collect()
            })
            .collect();
        // Put back the '\r's we blanked, so spans reproduce the source exactly.
        for (line, src) in out.iter_mut().zip(lines) {
            let body = src.trim_end_matches(['\n', '\r']);
            if body.contains('\r') {
                let mut at = 0;
                for sp in line.iter_mut() {
                    let len = sp.text.len();
                    if let Some(orig) = body.get(at..at + len) {
                        orig.clone_into(&mut sp.text);
                    }
                    at += len;
                }
            }
        }
        out
    }

    /// Highlight a standalone code snippet (e.g. a Markdown fenced block) given a
    /// language tag (`rs`, `rust`, `ts`, ...). Returns `None` when `lang_tag` is
    /// empty or unknown.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn highlight_snippet(
        &self,
        lang_tag: &str,
        code: &str,
        theme: Option<&str>,
    ) -> Option<Vec<Line>> {
        let lang = self.resolve(lang_tag.trim())?;
        let lines: Vec<String> = code.split('\n').map(|l| format!("{l}\n")).collect();
        let spans = self.highlight_with_theme(&lang, &lines, lines.len(), theme);
        (!spans.is_empty()).then_some(spans)
    }

    /// The editor colors of `theme` (or the configured theme when `None` or
    /// unknown), which the window builds its whole palette from.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn editor_colors(&self, theme: Option<&str>) -> Option<EditorColors> {
        let name = theme
            .filter(|t| self.hl.contains_theme(t))
            .unwrap_or(&self.theme_name);
        let opts = HighlightOptions::new(giallo::PLAIN_GRAMMAR_NAME, ThemeVariant::Single(name));
        let hl = self.hl.highlight(" ", &opts).ok()?;
        let ThemeVariant::Single(t) = hl.theme else {
            return None;
        };
        Some(EditorColors {
            background: hex_rgb(&t.default_style.background.as_hex()),
            foreground: hex_rgb(&t.default_style.foreground.as_hex()),
            line_number: t.line_number_foreground.map(|c| hex_rgb(&c.as_hex())),
        })
    }
}

/// A syntax theme's `editor.background`, `editor.foreground` and
/// `editorLineNumber.foreground`.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorColors {
    pub background: [u8; 3],
    pub foreground: [u8; 3],
    pub line_number: Option<[u8; 3]>,
}

/// Names user grammars get inside giallo, so they never clash with a builtin.
const USER_PREFIX: &str = "user:";

fn hex_rgb(h: &str) -> [u8; 3] {
    let h = h.trim_start_matches('#');
    let c = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok());
    [
        c(0).unwrap_or(0xd4),
        c(2).unwrap_or(0xd4),
        c(4).unwrap_or(0xd4),
    ]
}

/// `lines` up to `upto` as one text for giallo, and how many lines it holds.
/// `None` when there's nothing to highlight.
fn source_text(lines: &[String], upto: usize) -> Option<(String, usize)> {
    let n = upto.min(lines.len());
    // Minified/generated files: stop rather than stall.
    let n = lines[..n].iter().position(|l| l.len() > 5000).unwrap_or(n);
    if n == 0 {
        return None;
    }
    // giallo breaks lines at a lone '\r' too; blank those to keep our numbering.
    let cap: usize = lines[..n].iter().map(|l| l.len() + 1).sum();
    let mut text = String::with_capacity(cap);
    for l in &lines[..n] {
        let trimmed = l.trim_end_matches(['\n', '\r']);
        if trimmed.as_bytes().contains(&b'\r') {
            text.push_str(&trimmed.replace('\r', " "));
        } else {
            text.push_str(trimmed);
        }
        text.push('\n');
    }
    Some((text, n))
}

/// Compile a path glob where `*` and `?` never cross `/`, and `**/` matches
/// zero or more whole directories: `**/dist/**` matches `dist/a` and `web/dist/a`,
/// not `redist/a`.
pub fn compile_glob(pattern: &str) -> Result<globset::Glob, globset::Error> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
}

fn glob_match_cached(
    cache: &mut HashMap<String, Option<globset::GlobMatcher>>,
    pattern: &str,
    subject: &str,
) -> (bool, bool) {
    if let Some(matcher) = cache.get(pattern) {
        return (matcher.as_ref().is_some_and(|m| m.is_match(subject)), true);
    }
    if cache.len() >= 1024 {
        cache.clear();
    }
    let matcher = compile_glob(pattern).ok().map(|g| g.compile_matcher());
    let matched = matcher.as_ref().is_some_and(|m| m.is_match(subject));
    cache.insert(pattern.to_owned(), matcher);
    (matched, false)
}

/// Match a path glob against `subject`. Returns `false` if `pattern` is invalid.
pub fn glob_match(pattern: &str, subject: &str) -> bool {
    static CACHE: LazyLock<Mutex<HashMap<String, Option<globset::GlobMatcher>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    glob_match_cached(&mut cache, pattern, subject).0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The builtin set only: no user config.
    fn builtin() -> Registry {
        let hl = giallo::Registry::builtin().unwrap();
        let mut r = Registry {
            hl,
            theme_name: DEFAULT_THEME.to_owned(),
            themes: Vec::new(),
            user_names: Vec::new(),
            shadowed_builtins: HashSet::new(),
            canonical: HashMap::new(),
            user_exts: HashMap::new(),
            user_filenames: HashMap::new(),
            user_scopes: HashMap::new(),
            user_first_lines: Vec::new(),
            assoc: Vec::new(),
            warnings: Vec::new(),
        };
        for n in r.hl.get_grammar_names() {
            for key in std::iter::once(n.name).chain(n.aliases.iter().map(String::as_str)) {
                r.canonical
                    .entry(key.to_lowercase())
                    .or_insert_with(|| n.name.to_owned());
            }
        }
        r
    }

    fn lines(src: &[&str]) -> Vec<String> {
        src.iter().map(std::string::ToString::to_string).collect()
    }

    #[test]
    fn detects_languages() {
        let mut r = builtin();
        let l = |r: &Registry, p: &str, f: Option<&str>| r.lang_for(p, f);
        assert_eq!(l(&r, "src/main.rs", None).as_deref(), Some("rust"));
        assert_eq!(l(&r, "a/b.d.ts", None).as_deref(), Some("typescript"));
        assert_eq!(l(&r, "x.hpp", None).as_deref(), Some("cpp"));
        assert_eq!(l(&r, "Dockerfile", None).as_deref(), Some("docker"));
        assert_eq!(
            l(&r, "run", Some("#!/usr/bin/env python3\n")).as_deref(),
            Some("python")
        );
        assert_eq!(l(&r, "notes.unknownext", None), None);
        r.assoc = vec![(
            compile_glob("*.mdx").unwrap().compile_matcher(),
            false,
            "md".to_owned(),
        )];
        assert_eq!(l(&r, "a.mdx", None).as_deref(), Some("markdown"));
    }

    #[test]
    fn spans_reproduce_lines() {
        let r = builtin();
        let src = lines(&[
            "fn main() {\n",
            "    let x = 1;\r\n",
            "\tlet y = \"a\rb\";\n",
            "}\n",
        ]);
        let hl = r.highlight("rust", &src, src.len());
        assert_eq!(hl.len(), src.len());
        for (spans, line) in hl.iter().zip(&src) {
            let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(joined, line.trim_end_matches(['\n', '\r']));
        }
        assert!(hl[0].len() > 1, "fn main should get more than one color");
    }

    /// PHP 8 attributes aren't comments, and the code after one on its line isn't
    /// either; a `#` comment still is.
    #[test]
    fn php_attributes() {
        let r = builtin();
        let src = lines(&[
            "<?php\n",
            "#[Route('/a', methods: ['GET'])] public function bar() {}\n",
            "# a comment\n",
        ]);
        let hl = r.highlight("php", &src, src.len());
        let color = |line: usize, text: &str| {
            hl[line]
                .iter()
                .find(|s| s.text.contains(text))
                .unwrap_or_else(|| panic!("{text:?} not in {:?}", hl[line]))
                .rgb
        };
        let comment = color(2, "a comment");
        for t in ["'/a'", "public", "function", "bar"] {
            assert_ne!(color(1, t), comment, "{t} is comment-colored");
        }
    }

    #[test]
    fn user_grammars_and_themes() {
        let dir = crate::testutil::temp_dir("hl-user");
        let w = |p: &str, s: &str| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        w(
            "grammars/verd.tmLanguage.json",
            r#"{ "name": "Verd", "scopeName": "source.verd", "fileTypes": ["verd"],
                 "patterns": [{"match": "\\bapprove\\b", "name": "keyword.control.verd"},
                              {"begin": "```js", "end": "```", "patterns": [{"include": "source.js"}]}] }"#,
        );
        w(
            "themes/base.json",
            r##"{ "colors": {"editor.foreground": "#aaaaaa"},
                  "tokenColors": [{"scope": "keyword", "settings": {"foreground": "#ff0000"}}] }"##,
        );
        w(
            "themes/mine-color-theme.json",
            "{ // jsonc, with an include\n \"include\": \"./base.json\", \"tokenColors\": [], }",
        );
        w("grammars/old.sublime-syntax", "");
        w(
            "config.toml",
            "[highlight]\ntheme = \"mine\"\n[languages]\n\"*.vd\" = \"source.verd\"\n\"*.x\" = \"nope\"\n",
        );
        let r = Registry::load_from(&dir);
        assert_eq!(r.theme_name, "mine");
        assert!(r.themes.contains(&("mine".to_owned(), true)));
        assert_eq!(r.user_names, vec!["Verd"]);
        assert_eq!(r.lang_for("t.verd", None).as_deref(), Some("Verd"));
        assert_eq!(r.lang_for("t.vd", None).as_deref(), Some("Verd"));
        let w = r.warnings.join("\n");
        assert!(w.contains("old.sublime-syntax"), "{w}");
        assert!(w.contains("\"nope\""), "{w}");

        let hl = r.highlight(
            "Verd",
            &lines(&["approve\n", "```js\n", "if (x) {}\n", "```\n"]),
            4,
        );
        assert_eq!(
            hl[0][0].rgb,
            [0xff, 0, 0],
            "keyword color from the included theme"
        );
        assert_eq!(hl[2][0].text, "if", "embedded JavaScript is tokenized");
        assert_eq!(hl[2][0].rgb, [0xff, 0, 0]);
    }

    #[test]
    fn a_path_association_beats_a_file_name_one() {
        let dir = crate::testutil::temp_dir("hl-assoc");
        std::fs::write(
            dir.join("config.toml"),
            "[languages]\n\"docker/**/*.env\" = \"shellscript\"\n\"*.env\" = \"ini\"\n",
        )
        .unwrap();
        let r = Registry::load_from(&dir);
        assert_eq!(
            r.lang_for("docker/a/x.env", None).as_deref(),
            Some("shellscript")
        );
        assert_eq!(r.lang_for("x.env", None).as_deref(), Some("ini"));
    }

    #[test]
    fn editor_colors_come_from_the_theme() {
        let r = builtin();
        let dark = r.editor_colors(None).unwrap();
        assert_eq!(dark.background, [0x1e, 0x1e, 0x1e]);
        assert_eq!(dark.foreground, [0xd4, 0xd4, 0xd4]);
        let light = r.editor_colors(Some("light-plus")).unwrap();
        assert_eq!(light.background, [0xff, 0xff, 0xff]);
        assert_eq!(r.editor_colors(Some("no-such-theme")), Some(dark));
    }

    #[test]
    fn an_uppercase_json_theme_is_named_without_its_extension() {
        let dir = crate::testutil::temp_dir("hl-upper-json");
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes/Mine.JSON"),
            r##"{ "colors": {"editor.foreground": "#aaaaaa"}, "tokenColors": [] }"##,
        )
        .unwrap();
        std::fs::write(dir.join("config.toml"), "[highlight]\ntheme = \"Mine\"\n").unwrap();
        let r = Registry::load_from(&dir);
        assert!(
            r.themes.contains(&("Mine".to_owned(), true)),
            "{:?}",
            r.themes
        );
        assert_eq!(r.theme_name, "Mine");
    }

    #[test]
    fn globs() {
        let g = glob_match;
        assert!(g("*.mdx", "a.mdx"));
        assert!(!g("*.mdx", "dir/a.mdx"));
        assert!(g("Justfile", "Justfile"));
        assert!(g("docker/**/*.env", "docker/a/b/x.env"));
        assert!(g("docker/**/*.env", "docker/x.env"));
        assert!(g("src/?.rs", "src/a.rs"));
        assert!(!g("src/*.rs", "src/a/b.rs"));
        // `**/` is whole directories, never part of a name.
        assert!(g("**/dist/**", "dist/a.js") && g("**/dist/**", "web/dist/a.js"));
        assert!(!g("**/dist/**", "src/redist/a.js"));
        assert!(g("**/.env*", ".env") && g("**/.env*", "api/.env.local"));
        assert!(!g("**/.env*", "src/app.env.ts"));
        assert!(!g("**/Cargo.lock", "src/MyCargo.lock"));
        assert!(g("**", "a/b/c"));
    }

    /// Comments and strings, told apart by each language's own grammar.
    #[test]
    fn classifies_code_comments_and_strings() {
        let dir = crate::testutil::temp_dir("classify");
        let reg = Registry::load_from(&dir);
        // (kind, text) pieces of each line, joined by kind.
        let parts = |lang: &str, src: &str| -> Vec<(String, String, String)> {
            let lines: Vec<String> = src.split_inclusive('\n').map(String::from).collect();
            reg.classify(lang, &lines, lines.len())
                .into_iter()
                .map(|toks| {
                    let pick = |k: TokKind| -> String {
                        toks.iter()
                            .filter(|t| t.0 == k)
                            .map(|t| t.1.as_str())
                            .collect()
                    };
                    (
                        pick(TokKind::Code),
                        pick(TokKind::Comment),
                        pick(TokKind::Str),
                    )
                })
                .collect()
        };
        let rs = parts(
            "rust",
            "/// see #[ignore]\nlet re = r#\"\\.unwrap\\(\\)\"#; // TODO: x\nx.unwrap();\n",
        );
        assert_eq!(rs[0].0.trim(), "");
        assert!(rs[0].1.contains("#[ignore]"), "{rs:?}");
        assert!(
            rs[1].2.contains("unwrap") && !rs[1].0.contains("unwrap"),
            "{rs:?}"
        );
        assert!(rs[1].1.contains("TODO"), "{rs:?}");
        assert!(rs[2].0.contains(".unwrap()"), "{rs:?}");

        let ts = parts("typescript", "const m = `log ${console.log(x)} done`;\n");
        assert!(ts[0].0.contains("console.log"), "{ts:?}");
        assert!(
            ts[0].2.contains("log ") && !ts[0].2.contains("console"),
            "{ts:?}"
        );

        let py = parts("python", "x = 'pass'  # noqa\n");
        assert!(
            py[0].1.contains("noqa") && py[0].2.contains("pass"),
            "{py:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn walk_breaks_symlink_cycles() {
        let dir = crate::testutil::temp_dir("hl-symlink-cycle");
        let sub = dir.join("grammars/sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("verd.tmLanguage.json"),
            r#"{ "name": "Verd", "scopeName": "source.verd", "patterns": [] }"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(dir.join("grammars"), sub.join("loop")).unwrap();

        let r = Registry::load_from(&dir);
        assert!(r.user_names.contains(&"Verd".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extension_registers_language_id_and_all_aliases() {
        let dir = crate::testutil::temp_dir("hl-ext-aliases");
        let ext = dir.join("extensions/myext");
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(
            ext.join("package.json"),
            r#"{
                "contributes": {
                    "languages": [{
                        "id": "mytsx",
                        "aliases": ["My TSX", "mtsx", "my-tsx"],
                        "extensions": [".mtsx"]
                    }],
                    "grammars": [{
                        "language": "mytsx",
                        "scopeName": "source.mytsx",
                        "path": "./mytsx.tmLanguage.json"
                    }]
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            ext.join("mytsx.tmLanguage.json"),
            r#"{ "scopeName": "source.mytsx", "patterns": [{"match": "\\bfn\\b", "name": "keyword.mytsx"}] }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[languages]\n\"*.foo\" = \"mytsx\"\n\"*.bar\" = \"mtsx\"\n",
        )
        .unwrap();

        let r = Registry::load_from(&dir);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        for alias in ["My TSX", "mytsx", "mtsx", "my-tsx"] {
            assert_eq!(r.resolve(alias).as_deref(), Some("My TSX"), "{alias}");
        }
        assert_eq!(r.lang_for("a.foo", None).as_deref(), Some("My TSX"));
        assert_eq!(r.lang_for("a.bar", None).as_deref(), Some("My TSX"));
        assert!(r.highlight_snippet("mytsx", "fn x", None).is_some());
        assert!(r.highlight_snippet("mtsx", "fn x", None).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_object_extension_grammar_warns_instead_of_panicking() {
        let dir = crate::testutil::temp_dir("hl-non-obj-grammar");
        let ext = dir.join("extensions/bad");
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(
            ext.join("package.json"),
            r#"{
                "contributes": {
                    "languages": [{"id": "badjson"}, {"id": "badplist"}],
                    "grammars": [
                        {"language": "badjson", "path": "./arr.json"},
                        {"language": "badplist", "path": "./arr.tmLanguage"}
                    ]
                }
            }"#,
        )
        .unwrap();
        std::fs::write(ext.join("arr.json"), "[1, 2, 3]").unwrap();
        std::fs::write(
            ext.join("arr.tmLanguage"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><array><string>nope</string></array></plist>"#,
        )
        .unwrap();

        let r = Registry::load_from(&dir);
        let joined = r.warnings.join("\n");
        assert!(
            joined.contains("arr.json") && joined.contains("JSON object"),
            "{joined}"
        );
        assert!(
            joined.contains("arr.tmLanguage") && joined.contains("JSON object"),
            "{joined}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_grammar_and_theme_overrides_deduplicate_and_keep_builtin_aliases() {
        let dir = crate::testutil::temp_dir("hl-overrides");
        std::fs::create_dir_all(dir.join("grammars")).unwrap();
        std::fs::create_dir_all(dir.join("themes/sub")).unwrap();
        std::fs::write(
            dir.join("grammars/rust.tmLanguage.json"),
            r#"{ "name": "Rust", "scopeName": "source.rust.custom", "patterns": [] }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("themes/dark-plus.json"),
            r##"{ "colors": {"editor.foreground": "#111111"}, "tokenColors": [] }"##,
        )
        .unwrap();
        std::fs::write(
            dir.join("themes/dup.json"),
            r##"{ "colors": {"editor.foreground": "#222222"}, "tokenColors": [] }"##,
        )
        .unwrap();
        std::fs::write(
            dir.join("themes/sub/dup.json"),
            r##"{ "colors": {"editor.foreground": "#333333"}, "tokenColors": [] }"##,
        )
        .unwrap();

        let r = Registry::load_from(&dir);
        assert_eq!(r.resolve("rs").as_deref(), Some("Rust"));
        assert_eq!(r.lang_for("foo.rs", None).as_deref(), Some("Rust"));
        let rust_entries: Vec<_> = r
            .grammars()
            .into_iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("rust"))
            .collect();
        assert_eq!(rust_entries.len(), 1, "{rust_entries:?}");
        assert_eq!(rust_entries[0].0, "Rust");
        assert!(
            rust_entries[0].1.iter().any(|a| a == "rs"),
            "{rust_entries:?}"
        );

        let dark_plus: Vec<_> = r
            .themes
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("dark-plus"))
            .collect();
        assert_eq!(dark_plus, vec![&("dark-plus".to_owned(), true)]);
        let dups: Vec<_> = r
            .themes
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("dup"))
            .collect();
        assert_eq!(dups.len(), 1, "{dups:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lang_for_handles_windows_backslash_paths() {
        let dir = crate::testutil::temp_dir("hl-win-paths");
        std::fs::write(
            dir.join("config.toml"),
            "[languages]\n\"docker/**/*.env\" = \"shellscript\"\n",
        )
        .unwrap();
        let r = Registry::load_from(&dir);
        assert_eq!(
            r.lang_for(r"dir\Dockerfile", None).as_deref(),
            Some("docker")
        );
        assert_eq!(
            r.lang_for(r"dir.py\Makefile", None).as_deref(),
            Some("make")
        );
        assert_eq!(r.lang_for(r"src\main.rs", None).as_deref(), Some("rust"));
        assert_eq!(
            r.lang_for(r"docker\a\x.env", None).as_deref(),
            Some("shellscript")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_alias_does_not_shadow_later_builtin() {
        let mut r = builtin();
        r.canonical.clear();
        r.shadowed_builtins.clear();
        r.resolve_builtins(vec![
            ("alpha".to_owned(), vec!["beta".to_owned()]),
            ("beta".to_owned(), vec!["b".to_owned()]),
        ]);
        assert!(
            r.shadowed_builtins.is_empty(),
            "built-in alias must not shadow later built-in: {:?}",
            r.shadowed_builtins
        );
        assert_eq!(r.canonical.get("beta").map(String::as_str), Some("beta"));
        assert_eq!(r.canonical.get("b").map(String::as_str), Some("beta"));

        let dir = crate::testutil::temp_dir("hl-no-shadow");
        let full = Registry::load_from(&dir);
        assert!(
            full.shadowed_builtins.is_empty(),
            "no user grammars -> no shadowed builtins: {:?}",
            full.shadowed_builtins
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_user_grammar_labels_do_not_duplicate_grammars_list() {
        let dir = crate::testutil::temp_dir("hl-dup-grammar");
        std::fs::create_dir_all(dir.join("grammars/sub")).unwrap();
        let g = r#"{ "name": "DupLang", "scopeName": "source.duplang", "patterns": [] }"#;
        std::fs::write(dir.join("grammars/a.tmLanguage.json"), g).unwrap();
        std::fs::write(dir.join("grammars/sub/b.tmLanguage.json"), g).unwrap();
        let r = Registry::load_from(&dir);
        let entries: Vec<_> = r
            .grammars()
            .into_iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("DupLang"))
            .collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(r.user_names, vec!["DupLang"]);
        assert!(
            r.warnings.iter().any(|w| w.contains("duplicate grammar")),
            "{:?}",
            r.warnings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_theme_not_selectable_and_theme_name_is_canonical() {
        let dir = crate::testutil::temp_dir("hl-theme-canon");
        std::fs::write(
            dir.join("config.toml"),
            "[highlight]\ntheme = \"approbo-probe\"\n",
        )
        .unwrap();
        let r = Registry::load_from(&dir);
        assert_eq!(r.theme_name, DEFAULT_THEME);
        assert!(
            r.warnings.iter().any(|w| w.contains("approbo-probe")),
            "{:?}",
            r.warnings
        );

        std::fs::write(
            dir.join("config.toml"),
            "[highlight]\ntheme = \"DARK-PLUS\"\n",
        )
        .unwrap();
        let r = Registry::load_from(&dir);
        assert_eq!(r.theme_name, "dark-plus");

        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes/Mine.JSON"),
            r##"{ "colors": {"editor.foreground": "#aaaaaa"}, "tokenColors": [] }"##,
        )
        .unwrap();
        std::fs::write(dir.join("config.toml"), "[highlight]\ntheme = \"mine\"\n").unwrap();
        let r = Registry::load_from(&dir);
        assert_eq!(r.theme_name, "Mine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_match_caches_compiled_patterns() {
        let mut cache = HashMap::new();
        assert_eq!(
            glob_match_cached(&mut cache, "*.rs", "main.rs"),
            (true, false)
        );
        assert_eq!(
            glob_match_cached(&mut cache, "*.rs", "lib.rs"),
            (true, true)
        );
        assert_eq!(
            glob_match_cached(&mut cache, "*.rs", "src/lib.rs"),
            (false, true)
        );
        assert_eq!(glob_match_cached(&mut cache, "[bad", "a"), (false, false));
        assert_eq!(glob_match_cached(&mut cache, "[bad", "a"), (false, true));
        assert!(glob_match("*.rs", "main.rs"));
    }
}
