// SPDX-License-Identifier: GPL-3.0-or-later
//! The questions `approbo setup` asks in a terminal: the reviewer's preferences,
//! written to config.toml, then which agent to connect and where to add its hooks.
//!
//! It edits the config in place: keys it doesn't ask about, comments and layout
//! stay as they are, and a key is written only when its answer differs from what
//! the config already says.

use crate::config::{set_toml_value as set, toml_array as array};
use std::io::{BufRead, Write};
use toml_edit::{DocumentMut, Item};

/// The preferences the wizard asks about, as config.toml spells them.
#[derive(Clone, Debug, PartialEq)]
struct Prefs {
    mode: String,
    layout: String,
    tmux: String,
    terminal: Vec<String>,
    theme: String,
    order: String,
    checks: Vec<String>,
    rules_file: String,
    commit_when_approved: bool,
}

/// What the questions depend on besides the config.
struct Ctx {
    /// Every theme `approbo themes` lists.
    themes: Vec<String>,
    /// Running inside tmux, where the hook's terminal interface opens in a popup,
    /// pane or window.
    in_tmux: bool,
}

/// The preferences `text` (a whole config.toml) sets, with defaults for the rest.
/// `theme` is the theme in use, which is the default when the config's is unknown.
fn current(text: &str, theme: &str) -> Prefs {
    let review = crate::config::parse(text);
    let table = text.parse::<toml::Table>().unwrap_or_default();
    let ui = table.get("ui").and_then(|u| u.as_table());
    let ui_str = |key: &str, ok: &[&str], default: &str| {
        let v = ui
            .and_then(|u| u.get(key))
            .and_then(|v| v.as_str())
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
        Some(toml::Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        _ => Vec::new(),
    };
    Prefs {
        mode: ui_str("mode", &["auto", "gui", "tui"], "auto"),
        layout: ui_str("layout", &["unified", "split", "auto"], "unified"),
        tmux: ui_str("tmux", &["popup", "split", "window"], "popup"),
        terminal,
        theme: theme.to_owned(),
        order: if review.risk_order { "risk" } else { "path" }.to_owned(),
        checks: review.checks,
        rules_file: review.rules_file,
        commit_when_approved: review.commit_when_approved,
    }
}

/// Reads answers from `input` and writes the questions to `output`.
struct Prompt<R, W> {
    input: R,
    output: W,
}

/// The reader ran out (Ctrl+D) before the wizard was done.
struct Eof;

type Answer<T> = Result<T, Eof>;

impl<R: BufRead, W: Write> Prompt<R, W> {
    fn say(&mut self, text: &str) {
        let _ = writeln!(self.output, "{text}");
    }

    /// One line of input, trimmed.
    fn line(&mut self, prompt: &str) -> Answer<String> {
        let _ = write!(self.output, "{prompt}");
        let _ = self.output.flush();
        let mut s = String::new();
        match self.input.read_line(&mut s) {
            Ok(0) | Err(_) => Err(Eof),
            Ok(_) => Ok(s.trim().to_owned()),
        }
    }

    /// Pick one of `options` (value, explanation) by number or by value.
    fn choose(&mut self, question: &str, options: &[(&str, &str)], cur: &str) -> Answer<String> {
        self.say(&format!("\n{question}"));
        for (i, (v, what)) in options.iter().enumerate() {
            self.say(&format!("  {}) {v:<8} {what}", i + 1));
        }
        loop {
            let a = self.line(&format!("> [{cur}] "))?;
            if a.is_empty() {
                return Ok(cur.to_owned());
            }
            if let Some((v, _)) = a
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| options.get(i))
                .or_else(|| options.iter().find(|(v, _)| v.eq_ignore_ascii_case(&a)))
            {
                return Ok((*v).to_owned());
            }
            self.say(&format!("  Type a number from 1 to {}.", options.len()));
        }
    }

    fn yes_no(&mut self, question: &str, cur: bool) -> Answer<bool> {
        self.say(&format!("\n{question}"));
        loop {
            let a = self.line(if cur { "> [Y/n] " } else { "> [y/N] " })?;
            match a.to_ascii_lowercase().as_str() {
                "" => return Ok(cur),
                "y" | "yes" => return Ok(true),
                "n" | "no" => return Ok(false),
                _ => self.say("  Type y or n."),
            }
        }
    }

    /// A free answer. Enter keeps `cur`, and `none` clears it when `clearable`.
    fn text(&mut self, question: &str, cur: &str, clearable: bool) -> Answer<String> {
        self.say(&format!("\n{question}"));
        let a = self.line(&format!(
            "> [{}] ",
            if cur.is_empty() { "none" } else { cur }
        ))?;
        Ok(match a.as_str() {
            "" => cur.to_owned(),
            "none" if clearable => String::new(),
            _ => a,
        })
    }

    /// A list, one item per line, ended by an empty line. An empty first line
    /// keeps `cur`, and `none` clears it.
    fn list(&mut self, question: &str, cur: &[String]) -> Answer<Vec<String>> {
        self.say(&format!("\n{question}"));
        if cur.is_empty() {
            self.say("  Now: none");
        } else {
            self.say("  Now:");
            for c in cur {
                self.say(&format!("    {c}"));
            }
        }
        self.say("  One per line, then an empty line. Enter alone keeps them; none clears them.");
        let mut out = Vec::new();
        loop {
            let a = self.line("> ")?;
            match a.as_str() {
                "" if out.is_empty() => return Ok(cur.to_vec()),
                "" => return Ok(out),
                "none" if out.is_empty() => return Ok(Vec::new()),
                _ => out.push(a),
            }
        }
    }

    /// The theme, by name. `?` lists them.
    fn theme(&mut self, cur: &str, themes: &[String]) -> Answer<String> {
        self.say("\nWhich syntax theme? Type its name, or ? to list them.");
        loop {
            let a = self.line(&format!("> [{cur}] "))?;
            if a.is_empty() {
                return Ok(cur.to_owned());
            }
            if a == "?" {
                for chunk in themes.chunks(4) {
                    let row: Vec<String> = chunk.iter().map(|t| format!("{t:<26}")).collect();
                    self.say(&format!("  {}", row.join("").trim_end()));
                }
                continue;
            }
            if let Some(t) = themes.iter().find(|t| t.eq_ignore_ascii_case(&a)) {
                return Ok(t.clone());
            }
            self.say(&format!("  No theme called \"{a}\". Type ? to list them."));
        }
    }

    /// Every question, in order, starting from `cur`.
    fn ask(&mut self, cur: &Prefs, ctx: &Ctx) -> Answer<Prefs> {
        let mut p = cur.clone();
        let mut modes = vec![(
            "auto",
            "the window when there's a display, else the terminal",
        )];
        if cfg!(feature = "gui") {
            modes.push(("gui", "the native window"));
        }
        if cfg!(feature = "tui") {
            modes.push(("tui", "the terminal"));
        }
        p.mode = self.choose("Which interface should reviews open in?", &modes, &p.mode)?;
        p.layout = self.choose(
            "How should hunks be drawn when a review opens? (s switches while you review)",
            &[
                ("unified", "one column, removed and added lines interleaved"),
                ("split", "the old and new versions side by side"),
                ("auto", "split when there's room, unified otherwise"),
            ],
            &p.layout,
        )?;
        if p.mode != "gui" {
            if ctx.in_tmux {
                p.tmux = self.choose(
                    "Inside tmux, where should the hook open the terminal interface?",
                    &[
                        ("popup", "over the agent's pane (tmux 3.2 or newer)"),
                        ("split", "a pane next to the agent's"),
                        ("window", "a new tmux window"),
                    ],
                    &p.tmux,
                )?;
            }
            let shown = p.terminal.join(" ");
            let terminal = self.text(
                "Outside tmux, which command opens a terminal emulator for the hook's terminal\n\
                 interface? It gets the program to run appended, e.g. wezterm start --\n\
                 (none: only the window opens from the hook outside tmux)",
                &shown,
                true,
            )?;
            // Keeping the default keeps the stored list as it is: splitting the
            // space-joined form would break an argument with spaces in it.
            if terminal != shown {
                p.terminal = terminal.split_whitespace().map(String::from).collect();
            }
        }
        p.theme = self.theme(&p.theme, &ctx.themes)?;
        p.order = self.choose(
            "In which order should files be shown?",
            &[
                ("risk", "files with risk flags first, the most severe first"),
                ("path", "git's order"),
            ],
            &p.order,
        )?;
        p.checks = self.list(
            "Which commands should run when a review of your working tree opens?\n\
             Failures show in the turn panel and go in the feedback (e.g. cargo test).",
            &p.checks,
        )?;
        p.rules_file = self.text(
            "Which file should the agent add the project rules you make with ! to?",
            &p.rules_file,
            false,
        )?;
        p.commit_when_approved = self.yes_no(
            "Ask the agent to commit when you approve every hunk and have nothing else to say?",
            p.commit_when_approved,
        )?;
        Ok(p)
    }
}

/// `text` with every preference that differs between `old` and `new` written.
fn apply(text: &str, old: &Prefs, new: &Prefs) -> Result<String, String> {
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("config.toml isn't valid TOML ({e}); fix it first"))?;
    let strs = [
        ("ui", "mode", &old.mode, &new.mode),
        ("ui", "layout", &old.layout, &new.layout),
        ("ui", "tmux", &old.tmux, &new.tmux),
        ("review", "order", &old.order, &new.order),
        ("review", "rules_file", &old.rules_file, &new.rules_file),
    ];
    for (table, key, o, n) in strs {
        if o != n {
            set(&mut doc, table, key, n.as_str().into())?;
        }
    }
    // `old.theme` holds the fallback theme when `[highlight].theme` is invalid, so
    // compare against the raw TOML value to repair an invalid entry back to `dark-plus`.
    let raw_theme = doc
        .get("highlight")
        .and_then(Item::as_table_like)
        .and_then(|t| t.get("theme"));
    let write_theme = match raw_theme {
        Some(item) => item.as_str() != Some(new.theme.as_str()),
        None => old.theme != new.theme,
    };
    if write_theme {
        set(&mut doc, "highlight", "theme", new.theme.as_str().into())?;
    }
    if old.terminal != new.terminal {
        if new.terminal.is_empty() {
            if let Some(t) = doc.get_mut("ui").and_then(Item::as_table_like_mut) {
                t.remove("terminal");
            }
        } else {
            set(&mut doc, "ui", "terminal", array(&new.terminal))?;
        }
    }
    if old.checks != new.checks {
        set(&mut doc, "review", "checks", array(&new.checks))?;
        // `check` is the other spelling; `checks` would win anyway, but two keys
        // that disagree are confusing.
        if let Some(t) = doc.get_mut("review").and_then(Item::as_table_like_mut) {
            t.remove("check");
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
    Ok(doc.to_string())
}

/// Read `config.toml` if present, propagating non-`NotFound` I/O and UTF-8
/// errors instead of silently falling back to `EXAMPLE_CONFIG`, and verify the
/// resulting text is valid TOML before prompting.
fn load_config_text(file: &std::path::Path) -> Result<(Option<String>, String), String> {
    let existing = match std::fs::read_to_string(file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let text = existing
        .clone()
        .unwrap_or_else(|| crate::highlight::EXAMPLE_CONFIG.to_owned());
    // Refuse a broken config before asking anything, rather than after.
    let doc = text.parse::<DocumentMut>().map_err(|e| {
        format!(
            "{} isn't valid TOML ({e}); fix it first, approbo won't overwrite it",
            file.display()
        )
    })?;
    for section in ["ui", "highlight", "review"] {
        if let Some(item) = doc.get(section)
            && !item.is_table_like()
        {
            return Err(format!(
                "[{section}] in {} isn't a table; fix it first, approbo won't overwrite it",
                file.display()
            ));
        }
    }
    Ok((existing, text))
}

/// Ask for the preferences and write them, then ask where to add the hooks and
/// add them. `dry` prints what it would write instead.
pub fn run(dry: bool) -> Result<(), String> {
    let dir = crate::highlight::config_dir();
    let file = dir.join("config.toml");
    let (existing, text) = load_config_text(&file)?;
    let reg = crate::highlight::Registry::load();
    let ctx = Ctx {
        themes: reg.themes.iter().map(|(t, _)| t.clone()).collect(),
        in_tmux: std::env::var_os("TMUX").is_some_and(|v| !v.is_empty()),
    };
    let old = current(&text, &reg.theme_name);
    let stdin = std::io::stdin();
    let mut p = Prompt {
        input: stdin.lock(),
        output: std::io::stdout(),
    };
    p.say("approbo setup: a few questions about how you like to review.");
    p.say("Enter keeps the value in [brackets]. Ctrl+D stops without saving.");
    p.say(&format!("Your answers go in {}.", file.display()));
    let Ok(new) = p.ask(&old, &ctx) else {
        p.say("\nStopped; nothing was written.");
        return Ok(());
    };
    let out = apply(&text, &old, &new)?;
    if dry {
        p.say(&format!("\n--dry-run: would write {}:\n", file.display()));
        let _ = write!(p.output, "{out}");
    } else if existing.as_deref() == Some(out.as_str()) {
        p.say(&format!("\nNothing changed in {}.", file.display()));
    } else {
        for sub in ["grammars", "themes", "extensions", "plugins"] {
            std::fs::create_dir_all(dir.join(sub))
                .map_err(|e| format!("{}: {e}", dir.join(sub).display()))?;
        }
        crate::store::write_atomic(&file, &out).map_err(|e| format!("{}: {e}", file.display()))?;
        p.say(&format!("\nWrote {}.", file.display()));
    }
    let in_repo = std::env::current_dir()
        .ok()
        .and_then(|d| crate::git::toplevel(&d))
        .is_some();
    let agents = crate::agents::all();
    let mut used: Vec<&str> = agents
        .iter()
        .filter(|a| super::setup::agent_dir(a, false).is_ok_and(|d| d.is_dir()))
        .map(|a| a.name.as_str())
        .collect();
    if used.is_empty() {
        used.push(&crate::agents::default().name);
    }
    let Ok(Some((chosen, project))) = p.connect(agents, &used, in_repo) else {
        return Ok(());
    };
    let Ok(allow_commands) = p.allow_commands(&chosen) else {
        return Ok(());
    };
    drop(p);
    // Set up every agent picked, even when one fails, and report all errors once.
    setup_chosen_agents(&chosen, project, dry, |agent, project, dry| {
        let opts = super::setup::Opts {
            project,
            dry,
            allow_commands,
            ..Default::default()
        };
        super::setup::run_setup(agent, opts)
    })
}

fn setup_chosen_agents<'a>(
    chosen: &[&'a crate::agents::Agent],
    project: bool,
    dry: bool,
    mut run_one: impl FnMut(&'a crate::agents::Agent, bool, bool) -> Result<(), String>,
) -> Result<(), String> {
    let mut errs = Vec::new();
    for agent in chosen {
        println!();
        if let Err(e) = run_one(agent, project, dry) {
            errs.push(format!("{}: {e}", agent.name));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("\napprobo setup: "))
    }
}

impl<R: BufRead, W: Write> Prompt<R, W> {
    /// Pick any number of `options` (value, explanation) by number or by value,
    /// separated by commas or spaces. Enter keeps `cur`.
    fn choose_many(
        &mut self,
        question: &str,
        options: &[(&str, &str)],
        cur: &[&str],
    ) -> Answer<Vec<String>> {
        self.say(&format!("\n{question}"));
        for (i, (v, what)) in options.iter().enumerate() {
            self.say(&format!("  {}) {v:<8} {what}", i + 1));
        }
        'ask: loop {
            let a = self.line(&format!("> [{}] ", cur.join(", ")))?;
            if a.is_empty() {
                return Ok(cur.iter().map(|s| s.to_string()).collect());
            }
            let mut picked: Vec<String> = Vec::new();
            for word in a
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|w| !w.is_empty())
            {
                let Some((v, _)) = word
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|i| options.get(i))
                    .or_else(|| options.iter().find(|(v, _)| v.eq_ignore_ascii_case(word)))
                else {
                    self.say(&format!(
                        "  Type numbers from 1 to {}, separated by commas.",
                        options.len()
                    ));
                    continue 'ask;
                };
                if !picked.iter().any(|p| p == v) {
                    picked.push((*v).to_owned());
                }
            }
            if picked.is_empty() {
                self.say("  Pick at least one.");
                continue;
            }
            return Ok(picked);
        }
    }

    /// Which of `agents` to connect (`used` are the defaults) and where to add
    /// their hooks: `Some((agents, project))`, or `None` for not now.
    fn connect<'a>(
        &mut self,
        agents: &'a [crate::agents::Agent],
        used: &[&str],
        in_repo: bool,
    ) -> Answer<Option<(Vec<&'a crate::agents::Agent>, bool)>> {
        let chosen: Vec<&crate::agents::Agent> = if agents.len() > 1 {
            let options: Vec<(&str, &str)> = agents
                .iter()
                .map(|a| (a.name.as_str(), a.display.as_str()))
                .collect();
            let names = self.choose_many(
                "Which coding agents do you use? Pick one or more, like 1,3.",
                &options,
                used,
            )?;
            // In the order the options list them.
            agents.iter().filter(|a| names.contains(&a.name)).collect()
        } else {
            agents.iter().collect()
        };
        let files = |dir: fn(&crate::agents::Install) -> &str| {
            chosen
                .iter()
                .map(|a| format!("{}/{}", dir(&a.install), a.install.settings))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let user_label = format!("for every project ({})", files(|i| &i.user_dir));
        let project_label = format!("for this repository only ({})", files(|i| &i.project_dir));
        let mut where_ = vec![("user", user_label.as_str()), ("no", "not now")];
        if in_repo {
            where_.insert(1, ("project", project_label.as_str()));
        }
        let question = format!(
            "Connect approbo to {}, so a review opens when the agent finishes a turn?",
            and_list(
                &chosen
                    .iter()
                    .map(|a| a.display.as_str())
                    .collect::<Vec<_>>()
            )
        );
        match self.choose(&question, &where_, "user")?.as_str() {
            "no" => {
                let flag = |a: &crate::agents::Agent| {
                    if a.name == crate::agents::default().name {
                        String::new()
                    } else {
                        format!(" --agent {}", a.name)
                    }
                };
                let cmds: Vec<String> = chosen
                    .iter()
                    .map(|a| format!("`approbo setup --hooks{}`", flag(a)))
                    .collect();
                self.say(&format!("Run {} when you want them.", and_list(&cmds)));
                Ok(None)
            }
            h => Ok(Some((chosen, h == "project"))),
        }
    }
}

impl<R: BufRead, W: Write> Prompt<R, W> {
    /// Whether to let the agents run approbo's own commands without asking. Only
    /// asked when one of `chosen` has a permission list; no by default.
    fn allow_commands(&mut self, chosen: &[&crate::agents::Agent]) -> Answer<bool> {
        let with_list: Vec<&str> = chosen
            .iter()
            .filter(|a| a.install.command_permission.is_some())
            .map(|a| a.display.as_str())
            .collect();
        if with_list.is_empty() {
            return Ok(false);
        }
        self.yes_no(
            &format!(
                "Let {} run approbo's own commands (approbo {}) without asking you each \
                 time? They only read or write approbo's notes and review state. This also \
                 lets it commit when a review asks for a commit (approbo hook --commit), \
                 and only then.",
                and_list(&with_list),
                super::setup::AGENT_COMMANDS.join(", ")
            ),
            false,
        )
    }
}

/// `a`, `a and b`, `a, b and c`.
fn and_list<S: AsRef<str>>(items: &[S]) -> String {
    match items {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [rest @ .., last] => format!(
            "{} and {}",
            rest.iter()
                .map(|s| s.as_ref())
                .collect::<Vec<_>>()
                .join(", "),
            last.as_ref()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx {
            themes: vec!["dark-plus".into(), "github-light".into(), "nord".into()],
            in_tmux: false,
        }
    }

    /// The wizard's answers to `input`, starting from `text`.
    fn answers(text: &str, input: &str, ctx: &Ctx) -> (Option<Prefs>, String) {
        let mut out = Vec::new();
        let mut p = Prompt {
            input: input.as_bytes(),
            output: &mut out,
        };
        let a = p.ask(&current(text, "dark-plus"), ctx).ok();
        (a, String::from_utf8(out).unwrap())
    }

    /// What the agent questions make of `input`: the agents' names and whether
    /// they go in the project, and what they printed.
    fn connect(input: &str, used: &[&str], in_repo: bool) -> (Option<(Vec<String>, bool)>, String) {
        let mut out = Vec::new();
        let mut p = Prompt {
            input: input.as_bytes(),
            output: &mut out,
        };
        let got = p
            .connect(crate::agents::all(), used, in_repo)
            .ok()
            .flatten()
            .map(|(a, project)| (a.iter().map(|a| a.name.clone()).collect(), project));
        (got, String::from_utf8(out).unwrap())
    }

    /// What the commands question makes of `input` for the agents `chosen`.
    fn allow_commands(chosen: &[&str], input: &str) -> (Option<bool>, String) {
        let mut out = Vec::new();
        let mut p = Prompt {
            input: input.as_bytes(),
            output: &mut out,
        };
        let agents: Vec<&crate::agents::Agent> = chosen
            .iter()
            .map(|n| crate::agents::get(n).unwrap())
            .collect();
        let got = p.allow_commands(&agents).ok();
        (got, String::from_utf8(out).unwrap())
    }

    #[test]
    fn allowing_approbos_commands_is_asked_and_off_by_default() {
        let (got, said) = allow_commands(&["claude"], "\n");
        assert_eq!(got, Some(false));
        assert!(
            said.contains("Let Claude Code run approbo's own commands"),
            "{said}"
        );
        assert!(said.contains("[y/N]"), "{said}");
        assert_eq!(allow_commands(&["claude", "codex"], "y\n").0, Some(true));
        // Agents without a permission list aren't asked.
        let (got, said) = allow_commands(&["codex"], "");
        assert_eq!(got, Some(false));
        assert!(said.is_empty(), "{said}");
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn asks_which_agents_and_where_their_hooks_go() {
        // Enter twice: the agents in use, for every project.
        let (got, out) = connect("\n\n", &["claude", "codex"], true);
        assert_eq!(got, Some((names(&["claude", "codex"]), false)));
        assert!(out.contains("Which coding agents do you use?"), "{out}");
        assert!(out.contains("> [claude, codex]"), "{out}");
        assert!(
            out.contains("Connect approbo to Claude Code and Codex"),
            "{out}"
        );
        assert!(
            out.contains("(~/.claude/settings.json, ~/.codex/hooks.json)"),
            "{out}"
        );
        assert!(
            out.contains("(.claude/settings.json, .codex/hooks.json)"),
            "{out}"
        );
        // Numbers and names, in any order and with repeats: listed in option order.
        let (got, out) = connect("codex 2, 3\n2\n", &["claude"], true);
        assert_eq!(got, Some((names(&["antigravity", "codex"]), true)));
        assert!(
            out.contains("(~/.gemini/config/hooks.json, ~/.codex/hooks.json)"),
            "{out}"
        );
        // A bad pick, or none, asks again.
        let (got, out) = connect("9\n,\nclaude\n\n", &["codex"], true);
        assert_eq!(got, Some((names(&["claude"]), false)));
        assert!(out.contains("Type numbers from 1 to 3"), "{out}");
        assert!(out.contains("Pick at least one."), "{out}");
        // Outside a repository there's no project choice, so 2 is "no".
        let (got, out) = connect("claude\n2\n", &["claude"], false);
        assert_eq!(got, None);
        assert!(!out.contains("this repository"), "{out}");
        assert!(out.contains("Run `approbo setup --hooks` when"), "{out}");
        let (_, out) = connect("1,3\nno\n", &["claude"], true);
        assert!(
            out.contains(
                "Run `approbo setup --hooks` and `approbo setup --hooks --agent codex` when"
            ),
            "{out}"
        );
    }

    #[test]
    fn lists_with_and() {
        assert_eq!(and_list(&["a"]), "a");
        assert_eq!(and_list(&["a", "b"]), "a and b");
        assert_eq!(and_list(&["a", "b", "c"]), "a, b and c");
    }

    #[test]
    fn reads_the_current_preferences() {
        let p = current(
            "[ui]\nmode = \"Terminal\"\nlayout = \"bogus\"\nterminal = \"kitty --single\"\n\
             [review]\norder = \"path\"\ncheck = \"make\"\ncommit_when_approved = true\n",
            "nord",
        );
        assert_eq!(p.mode, "tui");
        assert_eq!(p.layout, "unified");
        assert_eq!(p.tmux, "popup");
        assert_eq!(p.terminal, ["kitty", "--single"]);
        assert_eq!(p.theme, "nord");
        assert_eq!(p.order, "path");
        assert_eq!(p.checks, ["make"]);
        assert_eq!(p.rules_file, "CLAUDE.md");
        assert!(p.commit_when_approved);
    }

    #[test]
    fn enter_keeps_everything() {
        let text = "[review]\nchecks = [\"cargo test\"]\n";
        let (a, _) = answers(text, "\n\n\n\n\n\n\n\n", &ctx());
        let a = a.unwrap();
        assert_eq!(a, current(text, "dark-plus"));
        assert_eq!(apply(text, &a, &a).unwrap(), text);
    }

    #[cfg(feature = "tui")]
    #[test]
    fn takes_numbers_names_and_lists_and_retries_bad_answers() {
        let input = "9\ntui\n2\nwezterm start --\n?\nsolarized\nNORD\npath\n\
                     cargo test\ncargo clippy\n\nAGENTS.md\nmaybe\ny\n";
        let (a, out) = answers("", input, &ctx());
        let a = a.unwrap();
        assert_eq!(a.mode, "tui");
        assert_eq!(a.layout, "split");
        assert_eq!(a.terminal, ["wezterm", "start", "--"]);
        assert_eq!(a.theme, "nord");
        assert_eq!(a.order, "path");
        assert_eq!(a.checks, ["cargo test", "cargo clippy"]);
        assert_eq!(a.rules_file, "AGENTS.md");
        assert!(a.commit_when_approved);
        assert!(out.contains("Type a number from 1 to"));
        assert!(out.contains("github-light"), "? lists the themes");
        assert!(out.contains("No theme called \"solarized\""));
        assert!(out.contains("Type y or n."));
        // Not in tmux: no tmux question.
        assert!(!out.contains("Inside tmux"));
    }

    #[cfg(feature = "tui")]
    #[test]
    fn asks_about_tmux_only_inside_it_and_not_for_the_window() {
        let tmux = Ctx {
            in_tmux: true,
            ..ctx()
        };
        let (a, _) = answers("", "tui\n\nwindow\n\n\n\n\n\n\n", &tmux);
        assert_eq!(a.unwrap().tmux, "window");
        if cfg!(feature = "gui") {
            let (a, out) = answers("", "gui\n\n\n\n\n\n\n", &tmux);
            assert!(a.is_some());
            assert!(!out.contains("tmux") && !out.contains("terminal emulator"));
        }
    }

    #[cfg(feature = "tui")]
    #[test]
    fn enter_keeps_a_terminal_argument_with_spaces() {
        let text =
            "[ui]\nmode = \"tui\"\nterminal = [\"/opt/My Apps/wezterm\", \"start\", \"--\"]\n";
        let (a, _) = answers(text, "\n\n\n\n\n\n\n\n", &ctx());
        let a = a.unwrap();
        assert_eq!(a.terminal, ["/opt/My Apps/wezterm", "start", "--"]);
        assert_eq!(apply(text, &a, &a).unwrap(), text);
    }

    #[cfg(feature = "tui")]
    #[test]
    fn stops_on_end_of_input() {
        let (a, _) = answers("", "tui\n", &ctx());
        assert!(a.is_none());
    }

    #[test]
    fn writes_only_what_changed_and_keeps_the_rest() {
        let text = "# mine\n[ui]\nmode = \"auto\" # the default\nlayout = \"unified\"\n\
                    terminal = [\"kitty\"]\n\n[review]\ncheck = \"make\"\nreasons = [\"x\"]\n\n\
                    [languages]\n\"*.mdx\" = \"markdown\"\n";
        let old = current(text, "dark-plus");
        let new = Prefs {
            mode: "tui".into(),
            terminal: Vec::new(),
            checks: vec!["cargo test".into()],
            theme: "nord".into(),
            commit_when_approved: true,
            ..old.clone()
        };
        let out = apply(text, &old, &new).unwrap();
        assert!(out.contains("# mine"));
        assert!(out.contains("mode = \"tui\" # the default"), "{out}");
        assert!(out.contains("layout = \"unified\""));
        assert!(!out.contains("terminal"));
        assert!(!out.contains("check ="), "the old spelling goes: {out}");
        assert!(out.contains("checks = [\"cargo test\"]"));
        assert!(out.contains("reasons = [\"x\"]"));
        assert!(out.contains("\"*.mdx\" = \"markdown\""));
        assert!(out.contains("[highlight]\ntheme = \"nord\""), "{out}");
        assert_eq!(current(&out, "nord"), new);
        let review = crate::config::parse(&out);
        assert!(review.commit_when_approved);
        assert_eq!(review.reasons, ["x"]);
    }

    #[test]
    fn edits_inline_tables_and_refuses_broken_configs() {
        let text = "ui = { mode = \"gui\" }\n";
        let old = current(text, "dark-plus");
        let new = Prefs {
            mode: "tui".into(),
            ..old.clone()
        };
        let out = apply(text, &old, &new).unwrap();
        assert_eq!(current(&out, "dark-plus").mode, "tui");
        assert!(apply("ui = 3\n", &old, &new).is_err());
        assert!(apply("[ui\n", &old, &new).is_err());
    }

    #[test]
    fn the_example_config_round_trips() {
        let text = crate::highlight::EXAMPLE_CONFIG;
        let old = current(text, "dark-plus");
        assert_eq!(apply(text, &old, &old).unwrap(), text);
        let new = Prefs {
            order: "path".into(),
            ..old.clone()
        };
        let out = apply(text, &old, &new).unwrap();
        assert!(!crate::config::parse(&out).risk_order);
        // The example's comments are all still there.
        for line in text.lines().filter(|l| l.starts_with('#')) {
            assert!(out.contains(line), "lost {line}");
        }
    }

    #[test]
    fn load_config_text_errors_on_non_utf8_instead_of_falling_back() {
        let dir = crate::testutil::temp_dir("wizard-non-utf8");
        let missing = dir.join("missing.toml");
        let (existing, text) = load_config_text(&missing).unwrap();
        assert!(existing.is_none());
        assert_eq!(text, crate::highlight::EXAMPLE_CONFIG);

        let bad = dir.join("config.toml");
        let raw = b"# caf\xe9\n[review]\norder = \"risk\"\n";
        std::fs::write(&bad, raw).unwrap();
        let err = load_config_text(&bad).unwrap_err();
        assert!(err.contains(&bad.display().to_string()), "{err}");
        assert_eq!(std::fs::read(&bad).unwrap(), raw);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_repairs_invalid_highlight_theme_to_dark_plus() {
        let text = "[highlight]\ntheme = \"nonexistent-theme\"\n";
        let old = current(text, "dark-plus");
        let new = old.clone();
        let out = apply(text, &old, &new).unwrap();
        assert!(out.contains("theme = \"dark-plus\""), "{out}");
        assert!(!out.contains("nonexistent-theme"), "{out}");

        // Non-string theme value is also repaired.
        let bad_type = "[highlight]\ntheme = 123\n";
        let old = current(bad_type, "dark-plus");
        let out = apply(bad_type, &old, &old).unwrap();
        assert!(out.contains("theme = \"dark-plus\""), "{out}");

        // Absent `[highlight].theme` stays absent when keeping `dark-plus`.
        let empty = "[ui]\nmode = \"auto\"\n";
        let old = current(empty, "dark-plus");
        assert_eq!(apply(empty, &old, &old).unwrap(), empty);
    }

    #[test]
    fn load_config_text_rejects_non_table_sections_before_prompting() {
        let dir = crate::testutil::temp_dir("wizard-non-table");
        for (section, body) in [
            ("ui", "ui = 3\n"),
            ("highlight", "highlight = \"dark-plus\"\n"),
            ("review", "review = []\n"),
        ] {
            let file = dir.join(format!("{section}.toml"));
            std::fs::write(&file, body).unwrap();
            let err = load_config_text(&file).unwrap_err();
            assert!(err.contains(&format!("[{section}]")), "{err}");
            assert!(err.contains("isn't a table"), "{err}");
        }

        let inline = dir.join("inline.toml");
        std::fs::write(
            &inline,
            "ui = { mode = \"tui\" }\nhighlight = { theme = \"nord\" }\nreview = { order = \"path\" }\n",
        )
        .unwrap();
        assert!(load_config_text(&inline).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn choose_and_choose_many_match_uppercase_option_names() {
        let opts = [("MyAgent", "Custom agent"), ("UpperTwo", "Second agent")];

        let mut out = Vec::new();
        let mut p = Prompt {
            input: b"myagent\nMyAgent\n".as_slice(),
            output: &mut out,
        };
        assert_eq!(
            p.choose("Which?", &opts, "MyAgent").ok().unwrap(),
            "MyAgent"
        );
        assert_eq!(
            p.choose("Which?", &opts, "MyAgent").ok().unwrap(),
            "MyAgent"
        );

        let mut out = Vec::new();
        let mut p = Prompt {
            input: b"myagent, UPPERTWO\n".as_slice(),
            output: &mut out,
        };
        assert_eq!(
            p.choose_many("Which?", &opts, &["MyAgent"]).ok().unwrap(),
            vec!["MyAgent".to_owned(), "UpperTwo".to_owned()]
        );
    }

    #[test]
    fn setup_chosen_agents_reports_each_failure_once() {
        let claude = crate::agents::get("claude").unwrap();
        let codex = crate::agents::get("codex").unwrap();

        let err = setup_chosen_agents(&[claude, codex], false, false, |agent, _, _| {
            if agent.name == "claude" {
                Err("permission denied".into())
            } else {
                Err("disk full".into())
            }
        })
        .unwrap_err();
        assert_eq!(
            err,
            "claude: permission denied\napprobo setup: codex: disk full"
        );
        assert_eq!(err.matches("permission denied").count(), 1);
        assert_eq!(err.matches("disk full").count(), 1);

        let one_err =
            setup_chosen_agents(&[claude], false, false, |_, _, _| Err("boom".into())).unwrap_err();
        assert_eq!(one_err, "claude: boom");
        assert!(setup_chosen_agents(&[claude, codex], false, false, |_, _, _| Ok(())).is_ok());
    }
}
