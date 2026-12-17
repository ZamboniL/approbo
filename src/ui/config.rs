// SPDX-License-Identifier: GPL-3.0-or-later
//! Choosing the interface: the `--gui` / `--tui` flags, `VERDICT_UI`, and the
//! `[ui]` table of config.toml.

/// Which interface to review in.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Choice {
    Auto,
    #[value(alias = "window")]
    Gui,
    #[value(alias = "terminal")]
    Tui,
}

impl Choice {
    fn parse(s: &str) -> Option<Choice> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Choice::Auto),
            "gui" | "window" => Some(Choice::Gui),
            "tui" | "terminal" => Some(Choice::Tui),
            _ => None,
        }
    }
}

/// The `[ui]` table of config.toml.
pub struct UiConfig {
    pub mode: Option<Choice>,
    /// Command that opens a terminal emulator running the program given after it,
    /// e.g. `["wezterm", "start", "--"]`. Used by the hook when not inside tmux.
    pub terminal: Vec<String>,
    /// Start in the side-by-side view (`layout = "split"`).
    pub split: bool,
    /// Side by side when there's room, unified otherwise (`layout = "auto"`).
    pub auto_split: bool,
    /// Where the hook opens the terminal interface inside tmux.
    pub tmux: TmuxPlace,
    /// External editor command for opening a file at `file:line`, e.g. `"code"` or `"nvim"`.
    pub editor: Option<String>,
    /// Open `verdict hook` reviews in a single shared `verdict inbox` window (default: `true`).
    pub inbox: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            mode: None,
            terminal: Vec::new(),
            split: false,
            auto_split: false,
            tmux: TmuxPlace::default(),
            editor: None,
            inbox: true,
        }
    }
}

/// `[ui] tmux = "popup" | "split" | "window"`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum TmuxPlace {
    /// Over the agent's pane; closes when the review ends.
    #[default]
    Popup,
    /// A pane next to the agent's, so both stay visible.
    Split,
    /// A new tmux window.
    Window,
}

/// The `[ui]` table of the user's config.toml, or the defaults.
pub fn ui_config() -> UiConfig {
    let path = crate::highlight::config_dir().join("config.toml");
    let Ok(text) = std::fs::read_to_string(path) else {
        return UiConfig::default();
    };
    parse_ui_config(&text)
}

fn parse_ui_config(text: &str) -> UiConfig {
    let Ok(v) = text.parse::<toml::Table>() else {
        return UiConfig::default();
    };
    let Some(ui) = v.get("ui").and_then(|u| u.as_table()) else {
        return UiConfig::default();
    };
    let mut terminal = match ui.get("terminal") {
        Some(toml::Value::String(s)) => split_terminal_command(s),
        Some(toml::Value::Array(a)) => a
            .iter()
            .map(|x| x.as_str().map(String::from))
            .collect::<Option<Vec<String>>>()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if let Some(cmd) = terminal.first_mut() {
        let trimmed = cmd.trim().to_owned();
        if trimmed.is_empty() {
            terminal.clear();
        } else {
            *cmd = trimmed;
        }
    }
    let layout = ui
        .get("layout")
        .and_then(|m| m.as_str())
        .map(|s| s.trim().to_ascii_lowercase());
    let tmux = match ui
        .get("tmux")
        .and_then(|m| m.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("split") => TmuxPlace::Split,
        Some("window") => TmuxPlace::Window,
        _ => TmuxPlace::Popup,
    };
    UiConfig {
        mode: ui
            .get("mode")
            .and_then(|m| m.as_str())
            .and_then(Choice::parse),
        terminal,
        split: layout.as_deref() == Some("split"),
        auto_split: layout.as_deref() == Some("auto"),
        tmux,
        editor: ui
            .get("editor")
            .and_then(|e| e.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        inbox: ui
            .get("inbox")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
    }
}

fn split_terminal_command(s: &str) -> Vec<String> {
    let backslash_escapes = !cfg!(windows);
    let mut out = Vec::new();
    let mut cur = String::new();
    // Track whether a word has started so `""` stays an explicit argument.
    let mut word = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"')
                if c == '\\'
                    && backslash_escapes
                    && chars
                        .peek()
                        .is_some_and(|n| matches!(n, '"' | '\\' | '$' | '`')) =>
            {
                cur.extend(chars.next());
            }
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word = true;
            }
            None if c == '\\' && backslash_escapes => {
                cur.push(chars.next().unwrap_or('\\'));
                word = true;
            }
            None if c.is_whitespace() => {
                if word {
                    out.push(std::mem::take(&mut cur));
                    word = false;
                }
            }
            None => {
                cur.push(c);
                word = true;
            }
        }
    }
    if word {
        out.push(cur);
    }
    out
}

/// Whether `verdict hook` should route into the single-instance `verdict inbox`.
/// `VERDICT_INBOX=0|false|off|no` opts out; `VERDICT_INBOX=1|true|on|yes` opts in;
/// otherwise follows `[ui] inbox` (default `true`).
pub fn inbox_enabled(cfg: &UiConfig) -> bool {
    match std::env::var("VERDICT_INBOX") {
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "off" | "no" => false,
            "1" | "true" | "on" | "yes" => true,
            _ => cfg.inbox,
        },
        Err(_) => cfg.inbox,
    }
}

/// `--gui` / `--tui` flag, then `VERDICT_UI`, then config.toml, then auto.
pub fn choice(flag: Option<Choice>, cfg: &UiConfig) -> Choice {
    let env = std::env::var("VERDICT_UI").ok();
    choice_with_env(flag, env.as_deref(), cfg)
}

fn choice_with_env(flag: Option<Choice>, env: Option<&str>, cfg: &UiConfig) -> Choice {
    flag.or_else(|| env.and_then(Choice::parse))
        .or(cfg.mode)
        .unwrap_or(Choice::Auto)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_verdict_ui_env_falls_back_to_config_mode() {
        let cfg = UiConfig {
            mode: Some(Choice::Tui),
            ..UiConfig::default()
        };
        assert_eq!(Choice::parse(""), None);
        assert_eq!(Choice::parse("   "), None);
        assert_eq!(choice_with_env(None, Some(""), &cfg), Choice::Tui);
        assert_eq!(choice_with_env(None, Some("   "), &cfg), Choice::Tui);
        assert_eq!(choice_with_env(None, Some("auto"), &cfg), Choice::Auto);
        assert_eq!(
            choice_with_env(None, Some(""), &UiConfig::default()),
            Choice::Auto
        );
    }

    #[test]
    fn terminal_array_discards_empty_command_and_trims_program() {
        assert!(
            parse_ui_config("[ui]\nterminal = [\"\"]\n")
                .terminal
                .is_empty()
        );
        assert!(
            parse_ui_config("[ui]\nterminal = [\"   \"]\n")
                .terminal
                .is_empty()
        );
        assert!(
            parse_ui_config("[ui]\nterminal = [\"\", \"--flag\"]\n")
                .terminal
                .is_empty()
        );
        assert_eq!(
            parse_ui_config("[ui]\nterminal = [\"  wezterm  \", \"start\", \"--\"]\n").terminal,
            vec!["wezterm", "start", "--"]
        );
        // Preserves an intentional empty argument after a valid executable.
        assert_eq!(
            parse_ui_config("[ui]\nterminal = [\"kitty\", \"--title\", \"\"]\n").terminal,
            vec!["kitty", "--title", ""]
        );
    }

    #[test]
    fn terminal_string_respects_quotes_and_rejects_empty_command() {
        assert_eq!(
            parse_ui_config("[ui]\nterminal = '\"/Applications/My Term/wezterm\" start --'\n")
                .terminal,
            vec!["/Applications/My Term/wezterm", "start", "--"]
        );
        assert_eq!(
            parse_ui_config("[ui]\nterminal = \"'/opt/my term/term' -e\"\n").terminal,
            vec!["/opt/my term/term", "-e"]
        );
        assert_eq!(
            parse_ui_config("[ui]\nterminal = 'kitty --title \"\"'\n").terminal,
            vec!["kitty", "--title", ""]
        );
        assert!(
            parse_ui_config("[ui]\nterminal = '\"\" --flag'\n")
                .terminal
                .is_empty()
        );
    }

    #[test]
    fn terminal_array_rejects_non_string_elements() {
        assert!(
            parse_ui_config("[ui]\nterminal = [\"wezterm\", 123, \"start\"]\n")
                .terminal
                .is_empty()
        );
        assert!(
            parse_ui_config("[ui]\nterminal = [true]\n")
                .terminal
                .is_empty()
        );
    }

    #[test]
    fn layout_and_tmux_matching_is_case_insensitive_and_trimmed() {
        let split_cfg = parse_ui_config("[ui]\nlayout = \"  SPLIT \"\ntmux = \"  WiNdOw \"\n");
        assert!(split_cfg.split);
        assert!(!split_cfg.auto_split);
        assert_eq!(split_cfg.tmux, TmuxPlace::Window);

        let auto_cfg = parse_ui_config("[ui]\nlayout = \" Auto \"\ntmux = \" Split \"\n");
        assert!(!auto_cfg.split);
        assert!(auto_cfg.auto_split);
        assert_eq!(auto_cfg.tmux, TmuxPlace::Split);
    }
}
