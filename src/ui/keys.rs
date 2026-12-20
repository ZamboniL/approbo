// SPDX-License-Identifier: GPL-3.0-or-later
//! The review's keyboard shortcuts, shared by both interfaces: each one turns its
//! own key events into a [`Key`], looks up the [`Command`] here, and carries it out.
//! The help each interface shows comes from [`HELP`], next to the bindings, so the
//! two can't drift apart.

use crate::diff::Decision;

/// A key press, whatever interface it came from. Letters keep their case: Shift+a
/// is `Char('A')`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

/// What a shortcut does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Next,
    Prev,
    First,
    Last,
    NextFile,
    PrevFile,
    NextPending,
    /// The next / previous hunk the agent wrote a note on.
    NextNote {
        forward: bool,
    },
    /// The next / previous step in the agent's guided tour.
    NextTourStep {
        forward: bool,
    },
    /// Decide the selected hunk.
    Decide(Decision),
    /// Act on the whole file.
    File(Decision),
    Clear,
    /// Split a multi-change hunk at internal context boundaries (`p`).
    SplitHunk,
    /// Suggest an inline edit for the selected hunk or picked lines (`E`).
    SuggestEdit,
    ApproveAllPending,
    /// Approve the lockfiles and generated files.
    ApproveNoise,
    /// Approve every pure moved, formatting-only, or import-reorder hunk.
    ApproveMechanical,
    /// Fold or unfold the selected mechanical/moved hunk.
    ToggleHunkFold,
    /// Make the selected note a project rule.
    AddRule,
    ToggleFull,
    ToggleSplit,
    ToggleWrap,
    ToggleSyncScroll,
    ToggleWhitespace,
    /// Resize the split divider left or right (`<` / `>`).
    ResizeSplit {
        wider_left: bool,
    },
    ToggleFold,
    /// Enter or leave line mode.
    ToggleLines,
    /// In line mode: move the picked line, or extend the pick.
    MoveLine {
        down: bool,
        extend: bool,
    },
    /// In split-view line mode: switch between old (left) and new (right) sides.
    SwitchLineSide {
        right: bool,
    },
    /// In line mode: comment on the picked lines.
    CommentLines,
    LeaveLines,
    /// Stop highlighting the identifier picked in the code.
    ClearHighlight,
    AgentMessage,
    /// Write or change the note for the selected hunk or its file.
    Note,
    /// The general message to the agent.
    GeneralNote,
    /// Ask the agent to commit the work, or stop asking.
    ToggleCommit,
    ScrollPage {
        down: bool,
    },
    ScrollSideways {
        right: bool,
    },
    ScrollHome,
    Help,
    /// In-diff search (`Ctrl+F` / `/`).
    Search,
    /// Jump to next / previous search match.
    SearchMatch {
        forward: bool,
    },
    /// Quick-open fuzzy file & symbol jump (`Ctrl+P`).
    QuickOpen,
    /// Searchable command palette (`Ctrl+Shift+P`).
    Palette,
    /// Open the Settings modal (`Ctrl+,` / `,`).
    Settings,
    /// Toggle flat vs collapsible directory tree in the file rail (`T`).
    ToggleFileTree,
    /// Toggle the multi-session inbox sidebar/switcher (`I`).
    ToggleInbox,
    /// Toggle "undecided only" filter in the file rail (`U`).
    FilterUndecided,
    /// Toggle "flagged only" filter in the file rail (`F`).
    FilterFlagged,
    /// Focus/open path or glob filter in the file rail (`\`).
    FilterPath,
    /// Clear all active file rail filters.
    ClearFilters,
    /// Peek definition & find references (`d`).
    PeekSymbol,
    /// Open the selected file & line in an external editor (`e` / `Ctrl+O`).
    OpenEditor,
    /// Open the selected file in the system's default app (`O`): its new version,
    /// or the `original` one.
    OpenExternal {
        original: bool,
    },
    /// Show or hide the selected file's rendered view (`P`): Markdown, SVG or a notebook.
    ToggleRendered,
    /// Read the diff again (watch mode does it by itself).
    Reload,
    /// Submit, asking first.
    AskSubmit,
    /// Submit at once.
    Submit,
    /// Close without applying anything and discard the saved draft (GUI).
    SkipReview,
    Quit,
}

/// A key, with or without Ctrl (Cmd on macOS).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Binding {
    pub key: Key,
    pub ctrl: bool,
}

const fn k(key: Key) -> Binding {
    Binding { key, ctrl: false }
}

const fn ch(c: char) -> Binding {
    k(Key::Char(c))
}

const fn ctrl(c: char) -> Binding {
    Binding {
        key: Key::Char(c),
        ctrl: true,
    }
}

impl Binding {
    /// Read a key as written in `[keys]`: `a`, `A` (Shift+a), `Shift+a`, `Ctrl+s`
    /// (or `Ctrl+S`: after Ctrl, only `Shift+` means Shift), `Ctrl+Shift+P`, `Enter`, `Esc`, `Tab`, `Shift+Tab`, `Space`, `Up`, `Down`,
    /// `Left`, `Right`, `Home`, `End`, `PageUp`, `PageDown`, or a punctuation key.
    pub fn parse(spec: &str) -> Result<Binding, String> {
        let mut rest = spec.trim();
        let (mut ctrl, mut shift) = (false, false);
        loop {
            let lower = rest.to_ascii_lowercase();
            if rest.len() > 1 && (lower.starts_with("ctrl+") || lower.starts_with("cmd+")) {
                ctrl = true;
                rest = &rest[rest.find('+').unwrap() + 1..];
            } else if rest.len() > 1 && lower.starts_with("shift+") {
                shift = true;
                rest = &rest["shift+".len()..];
            } else {
                break;
            }
        }
        let bad = || format!("unknown key `{spec}`");
        let named = match rest.to_ascii_lowercase().as_str() {
            "enter" | "return" => Some(Key::Enter),
            "esc" | "escape" => Some(Key::Esc),
            "tab" if shift => Some(Key::BackTab),
            "tab" => Some(Key::Tab),
            "backtab" => Some(Key::BackTab),
            "space" => Some(Key::Char(' ')),
            "up" | "↑" => Some(Key::Up),
            "down" | "↓" => Some(Key::Down),
            "left" | "←" => Some(Key::Left),
            "right" | "→" => Some(Key::Right),
            "home" => Some(Key::Home),
            "end" => Some(Key::End),
            "pageup" => Some(Key::PageUp),
            "pagedown" => Some(Key::PageDown),
            _ => None,
        };
        let key = match named {
            Some(Key::BackTab) => Key::BackTab,
            Some(_) if shift => {
                return Err(format!("`{spec}`: Shift only goes with a letter or Tab"));
            }
            Some(key) => key,
            None => {
                let mut chars = rest.chars();
                let (Some(c), None) = (chars.next(), chars.next()) else {
                    return Err(bad());
                };
                if c.is_whitespace() || c.is_control() {
                    return Err(bad());
                }
                if shift && !c.is_ascii_alphabetic() {
                    return Err(format!(
                        "`{spec}`: Shift only goes with a letter or Tab; write the shifted key itself"
                    ));
                }
                Key::Char(if shift {
                    c.to_ascii_uppercase()
                } else if ctrl {
                    c.to_ascii_lowercase()
                } else {
                    c
                })
            }
        };
        Ok(Binding { key, ctrl })
    }
}

impl std::fmt::Display for Binding {
    /// The key as help shows it, and as `[keys]` reads it back.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        match self.key {
            Key::Char(' ') => f.write_str("Space"),
            Key::Char(c) if self.ctrl && c.is_ascii_uppercase() => write!(f, "Shift+{c}"),
            Key::Char(c) if self.ctrl => write!(f, "{}", c.to_ascii_uppercase()),
            Key::Char(c) => write!(f, "{c}"),
            Key::Enter => f.write_str("Enter"),
            Key::Esc => f.write_str("Esc"),
            Key::Tab => f.write_str("Tab"),
            Key::BackTab => f.write_str("Shift+Tab"),
            Key::Up => f.write_str("Up"),
            Key::Down => f.write_str("Down"),
            Key::Left => f.write_str("Left"),
            Key::Right => f.write_str("Right"),
            Key::Home => f.write_str("Home"),
            Key::End => f.write_str("End"),
            Key::PageUp => f.write_str("PageUp"),
            Key::PageDown => f.write_str("PageDown"),
        }
    }
}

/// The default keys of each command, outside line mode. A key is listed once.
const DEFAULTS: &[(Binding, Command)] = {
    use Command as C;
    use Key as K;
    &[
        (ctrl('s'), C::Submit),
        (
            Binding {
                key: K::Enter,
                ctrl: true,
            },
            C::Submit,
        ),
        (ctrl('a'), C::ApproveAllPending),
        (ctrl('d'), C::ScrollPage { down: true }),
        (ctrl('u'), C::ScrollPage { down: false }),
        (ctrl('c'), C::Quit),
        (ctrl('f'), C::Search),
        (ctrl('p'), C::QuickOpen),
        (ctrl('P'), C::Palette),
        (ctrl('o'), C::OpenEditor),
        (ctrl('r'), C::Reload),
        (ctrl(','), C::Settings),
        (ch('j'), C::Next),
        (k(K::Down), C::Next),
        (ch('k'), C::Prev),
        (k(K::Up), C::Prev),
        (ch('g'), C::First),
        (k(K::Home), C::First),
        (ch('G'), C::Last),
        (k(K::End), C::Last),
        (ch(']'), C::NextFile),
        (k(K::Tab), C::NextFile),
        (ch('['), C::PrevFile),
        (k(K::BackTab), C::PrevFile),
        (ch('n'), C::NextPending),
        (ch('}'), C::NextNote { forward: true }),
        (ch('{'), C::NextNote { forward: false }),
        (ch(')'), C::NextTourStep { forward: true }),
        (ch('('), C::NextTourStep { forward: false }),
        (ch('a'), C::Decide(Decision::Approve)),
        (ch('r'), C::Decide(Decision::Reject)),
        (ch('c'), C::Decide(Decision::Comment)),
        (ch('w'), C::Decide(Decision::Ask)),
        (ch('!'), C::AddRule),
        (ch('z'), C::ApproveNoise),
        (ch('Z'), C::ApproveMechanical),
        (ch('M'), C::ToggleHunkFold),
        (ch('A'), C::File(Decision::Approve)),
        (ch('R'), C::File(Decision::Reject)),
        (ch('C'), C::File(Decision::Comment)),
        (ch('x'), C::Clear),
        (ch('p'), C::SplitHunk),
        (ch('E'), C::SuggestEdit),
        (ch('v'), C::ToggleLines),
        (ch('f'), C::ToggleFull),
        (ch('s'), C::ToggleSplit),
        (ch('W'), C::ToggleWrap),
        (ch('b'), C::ToggleWhitespace),
        (ch('<'), C::ResizeSplit { wider_left: false }),
        (ch('>'), C::ResizeSplit { wider_left: true }),
        (ch(' '), C::ToggleFold),
        (ch('t'), C::AgentMessage),
        (k(K::Enter), C::Note),
        (ch('i'), C::Note),
        (ch('m'), C::GeneralNote),
        (ch('o'), C::ToggleCommit),
        (ch('e'), C::OpenEditor),
        (ch('O'), C::OpenExternal { original: false }),
        (ch('P'), C::ToggleRendered),
        (ch('d'), C::PeekSymbol),
        (ch('h'), C::ScrollSideways { right: false }),
        (k(K::Left), C::ScrollSideways { right: false }),
        (ch('l'), C::ScrollSideways { right: true }),
        (k(K::Right), C::ScrollSideways { right: true }),
        (ch('0'), C::ScrollHome),
        (k(K::PageDown), C::ScrollPage { down: true }),
        (k(K::PageUp), C::ScrollPage { down: false }),
        (ch('?'), C::Help),
        (ch(','), C::Settings),
        (ch('/'), C::Search),
        (ch('T'), C::ToggleFileTree),
        (ch('I'), C::ToggleInbox),
        (ch('U'), C::FilterUndecided),
        (ch('F'), C::FilterFlagged),
        (ch('\\'), C::FilterPath),
        // Next to A (approve file), so it asks first. Ctrl+S submits at once.
        (ch('S'), C::AskSubmit),
        (ch('q'), C::Quit),
        (k(K::Esc), C::ClearHighlight),
    ]
};

/// An action that `[keys]` in config.toml can rebind.
pub struct Action {
    /// Its name in `[keys]`.
    pub name: &'static str,
    pub title: &'static str,
    pub command: Command,
}

const fn action(name: &'static str, title: &'static str, command: Command) -> Action {
    Action {
        name,
        title,
        command,
    }
}

/// Every action `[keys]` can rebind, in the order Settings lists them.
pub const ACTIONS: &[Action] = {
    use Command as C;
    &[
        action("next", "Next hunk", C::Next),
        action("prev", "Previous hunk", C::Prev),
        action("first", "First hunk", C::First),
        action("last", "Last hunk", C::Last),
        action("next-file", "Next file", C::NextFile),
        action("prev-file", "Previous file", C::PrevFile),
        action("next-pending", "Next undecided hunk", C::NextPending),
        action(
            "next-note",
            "Next agent note",
            C::NextNote { forward: true },
        ),
        action(
            "prev-note",
            "Previous agent note",
            C::NextNote { forward: false },
        ),
        action(
            "next-tour-step",
            "Next guided tour step",
            C::NextTourStep { forward: true },
        ),
        action(
            "prev-tour-step",
            "Previous guided tour step",
            C::NextTourStep { forward: false },
        ),
        action("approve", "Approve hunk", C::Decide(Decision::Approve)),
        action("reject", "Reject hunk", C::Decide(Decision::Reject)),
        action("comment", "Comment on hunk", C::Decide(Decision::Comment)),
        action("ask", "Ask about hunk", C::Decide(Decision::Ask)),
        action("clear", "Clear hunk decision", C::Clear),
        action(
            "approve-file",
            "Approve whole file",
            C::File(Decision::Approve),
        ),
        action(
            "reject-file",
            "Reject whole file",
            C::File(Decision::Reject),
        ),
        action(
            "comment-file",
            "Comment on whole file",
            C::File(Decision::Comment),
        ),
        action(
            "approve-all",
            "Approve all pending hunks",
            C::ApproveAllPending,
        ),
        action(
            "approve-noise",
            "Approve lockfiles & generated files",
            C::ApproveNoise,
        ),
        action(
            "approve-mechanical",
            "Approve moved & mechanical hunks",
            C::ApproveMechanical,
        ),
        action("split-hunk", "Split hunk", C::SplitHunk),
        action("suggest-edit", "Suggest an edit", C::SuggestEdit),
        action("line-mode", "Line mode", C::ToggleLines),
        action("note", "Note on hunk or file", C::Note),
        action("message", "General message to the agent", C::GeneralNote),
        action("turn", "Turn overview", C::AgentMessage),
        action("add-rule", "Make the note a project rule", C::AddRule),
        action("toggle-commit", "Ask the agent to commit", C::ToggleCommit),
        action(
            "toggle-hunk-fold",
            "Expand or collapse mechanical hunk",
            C::ToggleHunkFold,
        ),
        action("toggle-fold", "Fold or unfold the file", C::ToggleFold),
        action("full-file", "Full file context", C::ToggleFull),
        action(
            "rendered-view",
            "Rendered Markdown, SVG or notebook",
            C::ToggleRendered,
        ),
        action("split-view", "Split view", C::ToggleSplit),
        action("wrap", "Wrap long lines", C::ToggleWrap),
        action(
            "whitespace",
            "Ignore whitespace changes",
            C::ToggleWhitespace,
        ),
        action("sync-scroll", "Sync split scrolling", C::ToggleSyncScroll),
        action(
            "split-narrower",
            "Resize split pane narrower",
            C::ResizeSplit { wider_left: false },
        ),
        action(
            "split-wider",
            "Resize split pane wider",
            C::ResizeSplit { wider_left: true },
        ),
        action(
            "scroll-left",
            "Scroll left",
            C::ScrollSideways { right: false },
        ),
        action(
            "scroll-right",
            "Scroll right",
            C::ScrollSideways { right: true },
        ),
        action("scroll-home", "Scroll back to the start", C::ScrollHome),
        action(
            "page-down",
            "Scroll half a page down",
            C::ScrollPage { down: true },
        ),
        action(
            "page-up",
            "Scroll half a page up",
            C::ScrollPage { down: false },
        ),
        action("search", "Find in diff", C::Search),
        action(
            "next-match",
            "Next search match",
            C::SearchMatch { forward: true },
        ),
        action(
            "prev-match",
            "Previous search match",
            C::SearchMatch { forward: false },
        ),
        action("quick-open", "Quick-open file or @symbol", C::QuickOpen),
        action("palette", "Command palette", C::Palette),
        action("peek", "Peek definition & references", C::PeekSymbol),
        action("open-editor", "Open in external editor", C::OpenEditor),
        action(
            "open-external",
            "Open file in its default app",
            C::OpenExternal { original: false },
        ),
        action(
            "open-original-external",
            "Open original file in its default app",
            C::OpenExternal { original: true },
        ),
        action(
            "clear-highlight",
            "Stop highlighting the identifier",
            C::ClearHighlight,
        ),
        action("file-tree", "File tree / flat list", C::ToggleFileTree),
        action("inbox", "Multi-session inbox", C::ToggleInbox),
        action(
            "filter-undecided",
            "Filter: undecided files",
            C::FilterUndecided,
        ),
        action("filter-flagged", "Filter: flagged files", C::FilterFlagged),
        action("filter-path", "Filter files by path", C::FilterPath),
        action("clear-filters", "Clear file filters", C::ClearFilters),
        action("help", "Keyboard help", C::Help),
        action("settings", "Settings", C::Settings),
        action("reload", "Reload the diff", C::Reload),
        action("ask-submit", "Submit (asks first)", C::AskSubmit),
        action("submit", "Submit at once", C::Submit),
        action("skip", "Skip & discard review", C::SkipReview),
        action("quit", "Quit without applying", C::Quit),
    ]
};

/// The [`ACTIONS`] entry named `name`.
pub fn action_named(name: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|a| a.name == name)
}

/// The keys in use: the defaults, with the actions `[keys]` rebinds replaced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    /// Rebound commands and their keys, in config order. A rebound command loses
    /// its default keys, and a key given here no longer does its default command.
    custom: Vec<(Command, Vec<Binding>)>,
}

impl Keymap {
    /// The keymap for `[keys]` entries (`action name -> key specs`), and a message
    /// for each entry it had to skip.
    pub fn from_entries(entries: &[(String, Vec<String>)]) -> (Keymap, Vec<String>) {
        let mut map = Keymap::default();
        let mut warnings = Vec::new();
        for (name, specs) in entries {
            let Some(a) = action_named(name.trim()) else {
                warnings.push(format!("[keys] `{name}` isn't an action approbo knows"));
                continue;
            };
            let mut keys = Vec::new();
            for spec in specs {
                match Binding::parse(spec) {
                    Ok(b) if !keys.contains(&b) => keys.push(b),
                    Ok(_) => {}
                    Err(e) => warnings.push(format!("[keys] {name}: {e}")),
                }
            }
            map.custom.retain(|(c, _)| *c != a.command);
            map.custom.push((a.command, keys));
        }
        (map, warnings)
    }

    /// The keymap `config.toml`'s `[keys]` table describes, and what it skipped.
    pub fn parse(text: &str) -> (Keymap, Vec<String>) {
        Keymap::from_entries(&entries(text))
    }

    /// Whether `[keys]` rebinds `cmd`.
    pub fn is_custom(&self, cmd: Command) -> bool {
        self.custom.iter().any(|(c, _)| *c == cmd)
    }

    fn custom_command(&self, b: Binding) -> Option<Command> {
        self.custom
            .iter()
            .find(|(_, keys)| keys.contains(&b))
            .map(|(c, _)| *c)
    }

    /// The keys that do `cmd` outside line mode.
    pub fn bindings(&self, cmd: Command) -> Vec<Binding> {
        if let Some((_, keys)) = self.custom.iter().find(|(c, _)| *c == cmd) {
            return keys.clone();
        }
        DEFAULTS
            .iter()
            .filter(|(b, c)| *c == cmd && self.custom_command(*b).is_none())
            .map(|(b, _)| *b)
            .collect()
    }

    /// The keys that do `cmd`, as help shows them (`""` when nothing does).
    pub fn label(&self, cmd: Command) -> String {
        let keys: Vec<String> = self.bindings(cmd).iter().map(Binding::to_string).collect();
        keys.join(", ")
    }

    /// The command for `key` (`ctrl` when Ctrl, or Cmd on macOS, is held). In line
    /// mode some keys move between lines instead; the rest keep their usual meaning.
    /// Line mode's own keys can't be rebound.
    pub fn command(&self, key: Key, ctrl: bool, line_mode: bool) -> Option<Command> {
        if line_mode
            && !ctrl
            && let Some(c) = line_command(key)
        {
            return Some(c);
        }
        let b = Binding { key, ctrl };
        if let Some(c) = self.custom_command(b) {
            return Some(c);
        }
        DEFAULTS
            .iter()
            .find(|(d, _)| *d == b)
            .map(|(_, c)| *c)
            .filter(|c| !self.is_custom(*c))
    }
}

/// The `[keys]` table of `config.toml` as `action name -> key specs`, in name order.
/// A key can be one string or an array of them.
pub fn entries(text: &str) -> Vec<(String, Vec<String>)> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(keys) = table.get("keys").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    let mut out: Vec<(String, Vec<String>)> = keys
        .iter()
        .map(|(name, v)| {
            let specs = match v {
                toml::Value::String(s) => vec![s.clone()],
                toml::Value::Array(a) => a
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect(),
                _ => Vec::new(),
            };
            (name.clone(), specs)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

static KEYMAP: std::sync::RwLock<Keymap> = std::sync::RwLock::new(Keymap { custom: Vec::new() });

/// The keymap in use.
pub fn keymap() -> Keymap {
    KEYMAP.read().map(|m| m.clone()).unwrap_or_default()
}

/// Use `map` from now on.
pub fn set_keymap(map: Keymap) {
    if let Ok(mut m) = KEYMAP.write() {
        *m = map;
    }
}

/// Read `[keys]` from `config.toml` and use it. Returns what it had to skip.
pub fn load_keymap() -> Vec<String> {
    let text = std::fs::read_to_string(crate::highlight::config_dir().join("config.toml"))
        .unwrap_or_default();
    let (map, warnings) = Keymap::parse(&text);
    set_keymap(map);
    warnings
}

/// Line mode's own keys.
fn line_command(key: Key) -> Option<Command> {
    use Command as C;
    use Key as K;
    Some(match key {
        K::Char('j') | K::Down => C::MoveLine {
            down: true,
            extend: false,
        },
        K::Char('k') | K::Up => C::MoveLine {
            down: false,
            extend: false,
        },
        K::Char('J') => C::MoveLine {
            down: true,
            extend: true,
        },
        K::Char('K') => C::MoveLine {
            down: false,
            extend: true,
        },
        K::Char('h') | K::Left => C::SwitchLineSide { right: false },
        K::Char('l') | K::Right => C::SwitchLineSide { right: true },
        K::Char('c' | 'i') | K::Enter => C::CommentLines,
        K::Esc => C::LeaveLines,
        _ => return None,
    })
}

/// The command for `key` in the keymap in use (see [`Keymap::command`]).
pub fn command(key: Key, ctrl: bool, line_mode: bool) -> Option<Command> {
    KEYMAP.read().ok()?.command(key, ctrl, line_mode)
}

/// Which interface a row of [`HELP`] applies to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Where {
    Both,
    Tui,
    Gui,
}

/// One row of the help: the keys, what they do, and where.
pub struct HelpRow {
    pub keys: &'static str,
    pub what: &'static str,
    pub on: Where,
}

const fn row(keys: &'static str, what: &'static str, on: Where) -> HelpRow {
    HelpRow { keys, what, on }
}

/// Every shortcut, for the help. Rows whose keys start with two spaces belong to
/// the row above them (line mode).
pub const HELP: &[HelpRow] = {
    use Where::*;
    &[
        row("j / k, ↓ / ↑", "next / previous hunk", Both),
        row("] / [, Tab", "next / previous file", Both),
        row("g / G", "first / last hunk", Both),
        row("n", "next undecided hunk", Both),
        row("} / {", "next / previous hunk with an agent note", Both),
        row(") / (", "next / previous step in the guided tour", Both),
        row("a", "approve hunk", Both),
        row("r", "reject hunk and give a reason", Both),
        row("c", "comment on the hunk", Both),
        row(
            "w",
            "ask about the hunk: the agent answers, the code stays",
            Both,
        ),
        row(
            "v",
            "line mode: pick lines to comment on (or click/drag lines)",
            Both,
        ),
        row("  j / k", "  move to the next / previous line", Both),
        row("  J / K", "  extend the picked lines down / up", Both),
        row("  h / l", "  switch old / new side in split view", Both),
        row(
            "  a / r / x",
            "  approve / reject / clear picked lines",
            Both,
        ),
        row("  c, Enter", "  comment on the picked lines", Both),
        row("  E", "  suggest an edit for the picked lines", Both),
        row("  Esc", "  leave line mode", Both),
        row("x", "clear the hunk's decision", Both),
        row(
            "p",
            "split a multi-change hunk into smaller sub-hunks",
            Both,
        ),
        row(
            "E",
            "suggest an inline edit (emits a Suggested edit diff)",
            Both,
        ),
        row(
            "A / R / C",
            "approve / reject / comment on the whole file",
            Both,
        ),
        row(
            "Enter, i",
            "write or change the note for the hunk or file",
            Tui,
        ),
        row("m", "general message to the agent", Both),
        row(
            "t",
            "the turn: what you asked, what the agent ran and said",
            Both,
        ),
        row(
            "!",
            "make the note a project rule (added to CLAUDE.md)",
            Both,
        ),
        row("z", "approve the lockfiles and generated files", Both),
        row(
            "Z",
            "approve unchanged moved, formatting, and import-reorder hunks",
            Both,
        ),
        row("M", "expand or collapse a moved or mechanical hunk", Both),
        row(
            "o",
            "ask the agent to commit the work when you submit",
            Both,
        ),
        row("Ctrl+A", "approve every pending hunk", Both),
        row(
            "Ctrl+R",
            "reload the diff, keeping decisions on unchanged hunks",
            Both,
        ),
        row("f", "full file: show unchanged code between hunks", Both),
        row("s", "split view: old and new side by side", Both),
        row("W", "wrap long lines instead of scrolling", Gui),
        row("b", "ignore whitespace-only changes", Both),
        row("< / >", "resize split view panes", Both),
        row(
            "Ctrl+F, /",
            "find text in the diff (case, word, regex)",
            Both,
        ),
        row("Ctrl+P", "quick-open file or @symbol in the diff", Both),
        row("Ctrl+Shift+P", "command palette: search all actions", Both),
        row("Ctrl+,, ,", "open settings", Gui),
        row("T", "toggle flat list / directory tree in file rail", Both),
        row("I", "toggle multi-session inbox sidebar / switcher", Both),
        row(
            "U / F / \\",
            "filter rail: undecided / flagged / path glob",
            Both,
        ),
        row("d", "peek definition & find references", Both),
        row("Esc", "stop highlighting the identifier", Both),
        row("e, Ctrl+O", "open file at line in external editor", Both),
        row(
            "O",
            "open file in its default app (image viewer, PDF reader…)",
            Both,
        ),
        row("Space", "fold / unfold the file", Both),
        row("h / l, ← / →, 0", "scroll sideways / back", Both),
        row("Ctrl+D / Ctrl+U", "scroll half a page", Tui),
        row("S", "submit: apply and send the review (asks first)", Tui),
        row("Ctrl+S, Ctrl+Enter", "submit without asking", Both),
        row("q, Ctrl+C", "quit without applying anything", Tui),
        row("Esc", "leave a text box, close a drawer or Turn tab", Gui),
    ]
};

/// Whether `map` gives `cmd` other keys than the defaults.
fn moved(map: &Keymap, cmd: Command) -> bool {
    map.bindings(cmd) != Keymap::default().bindings(cmd)
}

/// The commands a help row's keys do by default, in order.
fn row_commands(keys: &str) -> Vec<Command> {
    let mut out = Vec::new();
    for token in keys.split(", ").flat_map(|t| t.split(" / ")) {
        let Ok(b) = Binding::parse(token) else {
            continue;
        };
        if let Some((_, c)) = DEFAULTS.iter().find(|(d, _)| *d == b)
            && !out.contains(c)
        {
            out.push(*c);
        }
    }
    out
}

/// The keys a help row shows: as written, unless `[keys]` moved one of its
/// commands, and then the keys each of its commands has now.
pub fn help_keys(r: &HelpRow) -> std::borrow::Cow<'static, str> {
    help_keys_in(&keymap(), r)
}

fn help_keys_in(map: &Keymap, r: &HelpRow) -> std::borrow::Cow<'static, str> {
    // Line mode's keys can't be rebound, and Esc closing things isn't a command.
    if r.keys.starts_with("  ") || (r.keys == "Esc" && r.on == Where::Gui) {
        return r.keys.into();
    }
    let cmds = row_commands(r.keys);
    if !cmds.iter().any(|c| moved(map, *c)) {
        return r.keys.into();
    }
    let parts: Vec<String> = cmds
        .iter()
        .map(|c| match map.label(*c) {
            l if l.is_empty() => "—".to_owned(),
            l => l,
        })
        .collect();
    parts.join(" / ").into()
}

/// The first key that does `cmd` now, as help shows it, or `None` when nothing does.
pub fn key(cmd: Command) -> Option<String> {
    keymap().bindings(cmd).first().map(Binding::to_string)
}

/// `text` followed by the key that does `cmd` in parentheses, the way tooltips show
/// it (`"Approve this hunk  (a)"`), or just `text` when nothing does `cmd`. An
/// uppercase letter is spelled out with Shift: `"Approve the whole file  (Shift+A)"`.
pub fn with_key(text: &str, cmd: Command) -> String {
    with_key_in(&keymap(), text, cmd)
}

fn with_key_in(map: &Keymap, text: &str, cmd: Command) -> String {
    match map.bindings(cmd).first() {
        Some(Binding {
            key: Key::Char(c),
            ctrl: false,
        }) if c.is_ascii_uppercase() => format!("{text}  (Shift+{c})"),
        Some(b) => format!("{text}  ({b})"),
        None => text.to_owned(),
    }
}

/// The first key of each of `cmds`, joined with `/` the way the terminal's hint
/// bar shows them (`a/r/c/w`), following `[keys]`. A command with no key shows as
/// `—`, and `None` means none of them has a key.
pub fn hint_keys(cmds: &[Command]) -> Option<String> {
    hint_keys_in(&keymap(), cmds)
}

fn hint_keys_in(map: &Keymap, cmds: &[Command]) -> Option<String> {
    let keys: Vec<Option<String>> = cmds
        .iter()
        .map(|c| map.bindings(*c).first().map(Binding::to_string))
        .collect();
    if keys.iter().all(Option::is_none) {
        return None;
    }
    let keys: Vec<String> = keys
        .into_iter()
        .map(|k| k.unwrap_or_else(|| "—".to_owned()))
        .collect();
    Some(keys.join("/"))
}

/// The keys a palette entry shows, following `[keys]`.
pub fn palette_keys(e: &PaletteEntry) -> std::borrow::Cow<'static, str> {
    palette_keys_in(&keymap(), e)
}

fn palette_keys_in(map: &Keymap, e: &PaletteEntry) -> std::borrow::Cow<'static, str> {
    if moved(map, e.command) {
        map.label(e.command).into()
    } else {
        e.shortcut.into()
    }
}

/// One discoverable action in the Command Palette (`Ctrl+Shift+P`).
pub struct PaletteEntry {
    pub category: &'static str,
    pub title: &'static str,
    pub shortcut: &'static str,
    pub on: Where,
    pub command: Command,
}

const fn entry(
    category: &'static str,
    title: &'static str,
    shortcut: &'static str,
    on: Where,
    command: Command,
) -> PaletteEntry {
    PaletteEntry {
        category,
        title,
        shortcut,
        on,
        command,
    }
}

/// Every action surfaced in the Command Palette (`Ctrl+Shift+P`).
pub const PALETTE: &[PaletteEntry] = {
    use Command as C;
    use Where::*;
    &[
        entry("Navigate", "Next hunk", "j / ↓", Both, C::Next),
        entry("Navigate", "Previous hunk", "k / ↑", Both, C::Prev),
        entry("Navigate", "Next file", "] / Tab", Both, C::NextFile),
        entry(
            "Navigate",
            "Previous file",
            "[ / Shift+Tab",
            Both,
            C::PrevFile,
        ),
        entry("Navigate", "First hunk", "g / Home", Both, C::First),
        entry("Navigate", "Last hunk", "G / End", Both, C::Last),
        entry("Navigate", "Next undecided hunk", "n", Both, C::NextPending),
        entry(
            "Navigate",
            "Next agent note",
            "}",
            Both,
            C::NextNote { forward: true },
        ),
        entry(
            "Navigate",
            "Previous agent note",
            "{",
            Both,
            C::NextNote { forward: false },
        ),
        entry(
            "Navigate",
            "Quick-open file or @symbol",
            "Ctrl+P",
            Both,
            C::QuickOpen,
        ),
        entry(
            "Navigate",
            "Peek definition & find references",
            "d",
            Both,
            C::PeekSymbol,
        ),
        entry(
            "Navigate",
            "Open file at line in external editor",
            "e / Ctrl+O",
            Both,
            C::OpenEditor,
        ),
        entry(
            "Navigate",
            "Open file in its default app",
            "O",
            Both,
            C::OpenExternal { original: false },
        ),
        entry(
            "Navigate",
            "Open original file in its default app",
            "",
            Both,
            C::OpenExternal { original: true },
        ),
        entry(
            "Decision",
            "Approve hunk",
            "a",
            Both,
            C::Decide(Decision::Approve),
        ),
        entry(
            "Decision",
            "Reject hunk with reason",
            "r",
            Both,
            C::Decide(Decision::Reject),
        ),
        entry(
            "Decision",
            "Comment on hunk",
            "c",
            Both,
            C::Decide(Decision::Comment),
        ),
        entry(
            "Decision",
            "Ask agent about hunk",
            "w",
            Both,
            C::Decide(Decision::Ask),
        ),
        entry("Decision", "Clear hunk decision", "x", Both, C::Clear),
        entry(
            "Decision",
            "Approve whole file",
            "A",
            Both,
            C::File(Decision::Approve),
        ),
        entry(
            "Decision",
            "Reject whole file",
            "R",
            Both,
            C::File(Decision::Reject),
        ),
        entry(
            "Decision",
            "Comment on whole file",
            "C",
            Both,
            C::File(Decision::Comment),
        ),
        entry(
            "Decision",
            "Approve all pending hunks",
            "Ctrl+A",
            Both,
            C::ApproveAllPending,
        ),
        entry(
            "Decision",
            "Approve lockfiles & generated files",
            "z",
            Both,
            C::ApproveNoise,
        ),
        entry(
            "Decision",
            "Approve moved & mechanical hunks",
            "Z",
            Both,
            C::ApproveMechanical,
        ),
        entry(
            "Decision",
            "Split selected hunk at internal context",
            "p",
            Both,
            C::SplitHunk,
        ),
        entry(
            "Notes",
            "Suggest inline code edit",
            "E",
            Both,
            C::SuggestEdit,
        ),
        entry(
            "View",
            "Expand or collapse moved/mechanical hunk",
            "M",
            Both,
            C::ToggleHunkFold,
        ),
        entry(
            "Notes",
            "Toggle line selection mode",
            "v",
            Both,
            C::ToggleLines,
        ),
        entry(
            "Notes",
            "Edit note for selected hunk or file",
            "Enter / i",
            Tui,
            C::Note,
        ),
        entry(
            "Notes",
            "Open general message to agent",
            "m",
            Both,
            C::GeneralNote,
        ),
        entry("Notes", "Add lasting project rule", "!", Both, C::AddRule),
        entry("Notes", "Toggle Turn overview", "t", Both, C::AgentMessage),
        entry(
            "Navigate",
            "Next guided tour step",
            ")",
            Both,
            C::NextTourStep { forward: true },
        ),
        entry(
            "Navigate",
            "Previous guided tour step",
            "(",
            Both,
            C::NextTourStep { forward: false },
        ),
        entry("Search", "Find in diff", "Ctrl+F / /", Both, C::Search),
        entry(
            "Search",
            "Next search match",
            "Enter",
            Both,
            C::SearchMatch { forward: true },
        ),
        entry(
            "Search",
            "Previous search match",
            "Shift+Enter",
            Both,
            C::SearchMatch { forward: false },
        ),
        entry(
            "Files",
            "Toggle directory tree view",
            "T",
            Both,
            C::ToggleFileTree,
        ),
        entry(
            "Session",
            "Toggle multi-session inbox switcher",
            "I",
            Both,
            C::ToggleInbox,
        ),
        entry(
            "Files",
            "Filter: undecided files only",
            "U",
            Both,
            C::FilterUndecided,
        ),
        entry(
            "Files",
            "Filter: flagged files only",
            "F",
            Both,
            C::FilterFlagged,
        ),
        entry(
            "Files",
            "Filter files by path or glob",
            "\\",
            Both,
            C::FilterPath,
        ),
        entry(
            "Files",
            "Clear all file rail filters",
            "",
            Both,
            C::ClearFilters,
        ),
        entry("View", "Toggle full file context", "f", Both, C::ToggleFull),
        entry(
            "View",
            "Toggle rendered Markdown, SVG or notebook",
            "P",
            Gui,
            C::ToggleRendered,
        ),
        entry(
            "View",
            "Toggle side-by-side split view",
            "s",
            Both,
            C::ToggleSplit,
        ),
        entry("View", "Toggle line wrapping", "W", Gui, C::ToggleWrap),
        entry(
            "View",
            "Toggle sync horizontal scroll",
            "",
            Gui,
            C::ToggleSyncScroll,
        ),
        entry(
            "View",
            "Toggle ignore whitespace changes",
            "b",
            Both,
            C::ToggleWhitespace,
        ),
        entry(
            "View",
            "Fold / unfold current file",
            "Space",
            Both,
            C::ToggleFold,
        ),
        entry(
            "View",
            "Resize split pane narrower",
            "<",
            Both,
            C::ResizeSplit { wider_left: false },
        ),
        entry(
            "View",
            "Resize split pane wider",
            ">",
            Both,
            C::ResizeSplit { wider_left: true },
        ),
        entry(
            "View",
            "Scroll sideways left",
            "h / ←",
            Both,
            C::ScrollSideways { right: false },
        ),
        entry(
            "View",
            "Scroll sideways right",
            "l / →",
            Both,
            C::ScrollSideways { right: true },
        ),
        entry("View", "Reset horizontal scroll", "0", Both, C::ScrollHome),
        entry("View", "Show keyboard shortcuts help", "?", Both, C::Help),
        entry("View", "Open settings", "Ctrl+, / ,", Gui, C::Settings),
        entry("Review", "Reload diff from git", "Ctrl+R", Both, C::Reload),
        entry(
            "Review",
            "Toggle commit after submit",
            "o",
            Both,
            C::ToggleCommit,
        ),
        entry(
            "Review",
            "Submit review (ask first)",
            "S",
            Tui,
            C::AskSubmit,
        ),
        entry(
            "Review",
            "Submit review immediately",
            "Ctrl+S",
            Both,
            C::Submit,
        ),
        entry("Review", "Skip & discard review", "", Gui, C::SkipReview),
        entry(
            "Review",
            "Quit without applying",
            "q / Ctrl+C",
            Tui,
            C::Quit,
        ),
    ]
};

/// The Command Palette (`Ctrl+Shift+P`) as both interfaces show it: the query typed
/// so far and the selected entry.
pub struct CommandPalette {
    pub query: String,
    /// Index into [`CommandPalette::matches`].
    selected: usize,
    /// List the window's entries (`true`) or the terminal's.
    gui: bool,
}

impl CommandPalette {
    /// The palette for the window (`gui`) or the terminal, starting from `query`.
    pub fn new(gui: bool, query: &str) -> CommandPalette {
        CommandPalette {
            query: query.to_owned(),
            selected: 0,
            gui,
        }
    }

    /// The entries the query matches, best first, with the matched title characters.
    pub fn matches(&self) -> Vec<(&'static PaletteEntry, Vec<usize>)> {
        filter_palette(&self.query, self.gui)
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn selected(&self) -> usize {
        self.selected
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn move_by(&mut self, delta: isize) {
        self.selected = crate::nav::wrap_move(self.selected, delta, self.matches().len());
    }

    /// Call after changing `query`: the selection goes back to the first match.
    pub fn edited(&mut self) {
        self.selected = 0;
    }

    /// The command of the selected entry, if anything matches.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn picked(&self) -> Option<Command> {
        let matches = self.matches();
        matches
            .get(self.selected.min(matches.len().saturating_sub(1)))
            .map(|(e, _)| e.command)
    }
}

/// Filter and rank [`PALETTE`] entries for `query`, preferring contiguous substring
/// matches on the title before falling back to fuzzy subsequence matching.
/// Returns `(entry, matched_char_indices_in_title)`.
pub fn filter_palette(query: &str, is_gui: bool) -> Vec<(&'static PaletteEntry, Vec<usize>)> {
    let q = query.trim();
    let q_lower = q.to_ascii_lowercase();
    let q_chars = q_lower.chars().count();
    let pattern = (!q.is_empty()).then(|| crate::nav::parse_fuzzy_pattern(q));
    let mut scored: Vec<(u8, i32, usize, &'static PaletteEntry, Vec<usize>)> = Vec::new();
    crate::nav::with_fuzzy(false, |matcher, hay_buf, indices| {
        for (idx, e) in PALETTE.iter().enumerate() {
            if is_gui && e.on == Where::Tui {
                continue;
            }
            if !is_gui && e.on == Where::Gui {
                continue;
            }
            let Some(pattern) = pattern.as_ref() else {
                scored.push((0, 0, idx, e, Vec::new()));
                continue;
            };
            // 1. Contiguous substring match in title (highest priority).
            let title_lower = e.title.to_ascii_lowercase();
            if let Some(byte_start) = title_lower.find(&q_lower) {
                let char_start = title_lower[..byte_start].chars().count();
                let pos: Vec<usize> = (char_start..char_start + q_chars).collect();
                let boundary = char_start == 0
                    || e.title
                        .chars()
                        .nth(char_start - 1)
                        .is_some_and(|c| !c.is_alphanumeric());
                let mut score = 200 - (e.title.len() as i32);
                if boundary {
                    score += 40;
                }
                if char_start == 0 {
                    score += 20;
                }
                scored.push((2, score, idx, e, pos));
                continue;
            }
            // 2. Fuzzy subsequence / multi-term match in title.
            if let Some((score, pos)) =
                crate::nav::match_pattern(matcher, hay_buf, indices, e.title, pattern)
            {
                scored.push((1, score, idx, e, pos));
                continue;
            }
            // 3. Fallback: match "Category: Title Shortcut".
            let full = format!("{}: {} {}", e.category, e.title, e.shortcut);
            if let Some((score, _)) =
                crate::nav::match_pattern(matcher, hay_buf, indices, &full, pattern)
            {
                scored.push((0, score, idx, e, Vec::new()));
            }
        }
    });
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored
        .into_iter()
        .map(|(_, _, _, e, pos)| (e, pos))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_mode_takes_over_only_its_own_keys() {
        let down = Command::MoveLine {
            down: true,
            extend: false,
        };
        assert_eq!(command(Key::Char('j'), false, true), Some(down));
        assert_eq!(command(Key::Char('j'), false, false), Some(Command::Next));
        assert_eq!(
            command(Key::Enter, false, true),
            Some(Command::CommentLines)
        );
        assert_eq!(command(Key::Enter, false, false), Some(Command::Note));
        // Not a line-mode key: same as outside it.
        assert_eq!(
            command(Key::Char('a'), false, true),
            Some(Command::Decide(Decision::Approve))
        );
    }

    #[test]
    fn ctrl_keys_have_their_own_meaning() {
        assert_eq!(command(Key::Char('s'), true, false), Some(Command::Submit));
        assert_eq!(
            command(Key::Char('s'), false, false),
            Some(Command::ToggleSplit)
        );
        assert_eq!(command(Key::Char('j'), true, true), None);
        assert_eq!(
            command(Key::Char('p'), true, false),
            Some(Command::QuickOpen)
        );
        assert_eq!(command(Key::Char('P'), true, false), Some(Command::Palette));
        assert_eq!(command(Key::Char('/'), false, false), Some(Command::Search));
        assert_eq!(
            command(Key::Char('p'), false, false),
            Some(Command::SplitHunk)
        );
        assert_eq!(
            command(Key::Char('E'), false, false),
            Some(Command::SuggestEdit)
        );
        assert_eq!(
            command(Key::Char('E'), false, true),
            Some(Command::SuggestEdit)
        );
    }

    #[test]
    fn command_palette_picks_the_selected_match() {
        let mut cp = CommandPalette::new(false, "");
        let n = cp.matches().len();
        cp.move_by(-1);
        assert_eq!(cp.selected(), n - 1);
        assert_eq!(cp.picked(), Some(cp.matches()[n - 1].0.command));

        cp.query = "quit".into();
        cp.edited();
        assert_eq!(cp.selected(), 0);
        assert!(cp.matches()[0].0.title.contains("Quit"));
        assert_eq!(cp.picked(), Some(cp.matches()[0].0.command));

        cp.query = "zzzzqqqq".into();
        cp.edited();
        assert_eq!(cp.picked(), None);
    }

    #[test]
    fn palette_filters_by_title_and_category() {
        let all_gui = filter_palette("", true);
        assert!(all_gui.len() >= 35);
        let hits = filter_palette("whitespace", true);
        assert_eq!(hits[0].0.command, Command::ToggleWhitespace);
        let tree = filter_palette("tree", false);
        assert_eq!(tree[0].0.command, Command::ToggleFileTree);
        assert_eq!(
            filter_palette("sync", true)[0].0.command,
            Command::ToggleSyncScroll
        );
        assert_eq!(
            filter_palette("skip", true)[0].0.command,
            Command::SkipReview
        );
    }

    #[test]
    fn every_help_key_is_bound() {
        // The first key of each row, as typed.
        for r in HELP {
            if r.keys.starts_with("Ctrl+,") {
                assert_eq!(
                    command(Key::Char(','), true, false),
                    Some(Command::Settings)
                );
                assert_eq!(
                    command(Key::Char(','), false, false),
                    Some(Command::Settings)
                );
                continue;
            }
            let first = r.keys.trim().split([',', ' ']).next().unwrap();
            let key = match first {
                "Enter" => Key::Enter,
                "Esc" | "Space" | "Tab" => continue,
                k if k.starts_with("Ctrl+Shift+") => {
                    let c = k["Ctrl+Shift+".len()..].chars().next().unwrap();
                    assert!(
                        command(Key::Char(c.to_ascii_uppercase()), true, false).is_some(),
                        "{k}"
                    );
                    continue;
                }
                k if k.starts_with("Ctrl+") => {
                    let c = k["Ctrl+".len()..].chars().next().unwrap();
                    assert!(
                        command(Key::Char(c.to_ascii_lowercase()), true, false).is_some(),
                        "{k}"
                    );
                    continue;
                }
                k => Key::Char(k.chars().next().unwrap()),
            };
            let line = r.keys.starts_with("  ");
            assert!(command(key, false, line).is_some(), "{}", r.keys);
        }
    }

    fn map(entries: &[(&str, &[&str])]) -> Keymap {
        let entries: Vec<(String, Vec<String>)> = entries
            .iter()
            .map(|(n, k)| (n.to_string(), k.iter().map(|s| s.to_string()).collect()))
            .collect();
        let (m, warnings) = Keymap::from_entries(&entries);
        assert!(warnings.is_empty(), "{warnings:?}");
        m
    }

    #[test]
    fn key_specs_parse_and_print_back() {
        for (spec, key, ctrl) in [
            ("a", Key::Char('a'), false),
            ("A", Key::Char('A'), false),
            ("Shift+a", Key::Char('A'), false),
            ("Ctrl+s", Key::Char('s'), true),
            ("Ctrl+S", Key::Char('s'), true),
            ("cmd+s", Key::Char('s'), true),
            ("Ctrl+Shift+p", Key::Char('P'), true),
            ("Ctrl++", Key::Char('+'), true),
            ("+", Key::Char('+'), false),
            ("Space", Key::Char(' '), false),
            ("Shift+Tab", Key::BackTab, false),
            ("Ctrl+Enter", Key::Enter, true),
            ("pagedown", Key::PageDown, false),
            ("↑", Key::Up, false),
        ] {
            let b = Binding::parse(spec).unwrap();
            assert_eq!(b, Binding { key, ctrl }, "{spec}");
            assert_eq!(Binding::parse(&b.to_string()).unwrap(), b, "{spec}");
        }
        assert_eq!(
            Binding::parse("Ctrl+Shift+p").unwrap().to_string(),
            "Ctrl+Shift+P"
        );
        for bad in ["", "ab", "Shift+1", "Shift+Enter", "F13", "Ctrl+"] {
            assert!(Binding::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn defaults_match_the_old_bindings() {
        let m = Keymap::default();
        assert_eq!(m.command(Key::Enter, true, false), Some(Command::Submit));
        assert_eq!(m.command(Key::Char('s'), true, true), Some(Command::Submit));
        assert_eq!(m.command(Key::Char('z'), true, false), None);
        assert_eq!(m.label(Command::Next), "j, Down");
        // Every action has a unique name, and every default key's command is an action.
        for (i, a) in ACTIONS.iter().enumerate() {
            assert!(ACTIONS[..i].iter().all(|b| b.name != a.name), "{}", a.name);
            assert!(
                ACTIONS[..i].iter().all(|b| b.command != a.command),
                "{}",
                a.name
            );
        }
        for (b, c) in DEFAULTS {
            assert!(ACTIONS.iter().any(|a| a.command == *c), "{b}");
            assert_eq!(DEFAULTS.iter().filter(|(d, _)| d == b).count(), 1, "{b}");
        }
    }

    #[test]
    fn rebinding_replaces_the_defaults_both_ways() {
        let m = map(&[("approve", &["y"]), ("next", &["s", "Down"])]);
        let approve = Command::Decide(Decision::Approve);
        assert_eq!(m.command(Key::Char('y'), false, false), Some(approve));
        // The old key no longer approves.
        assert_eq!(m.command(Key::Char('a'), false, false), None);
        // `s` moved to next, so split view has no key left.
        assert_eq!(m.command(Key::Char('s'), false, false), Some(Command::Next));
        assert!(m.bindings(Command::ToggleSplit).is_empty());
        assert_eq!(m.command(Key::Char('j'), false, false), None);
        assert_eq!(m.command(Key::Down, false, false), Some(Command::Next));
        // Line mode keeps its own keys.
        assert_eq!(
            m.command(Key::Down, false, true),
            Some(Command::MoveLine {
                down: true,
                extend: false
            })
        );
        // An empty list unbinds.
        let m = map(&[("quit", &[])]);
        assert_eq!(m.command(Key::Char('q'), false, false), None);
        assert_eq!(m.command(Key::Char('c'), true, false), None);
    }

    #[test]
    fn bad_entries_are_skipped_with_a_warning() {
        let (m, warnings) =
            Keymap::parse("[keys]\napprove = [\"y\", \"Shift+1\"]\nfly = \"f\"\nreject = \"R\"\n");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("fly")));
        assert_eq!(
            m.bindings(Command::Decide(Decision::Approve)),
            [Binding::parse("y").unwrap()]
        );
        assert_eq!(
            m.command(Key::Char('R'), false, false),
            Some(Command::Decide(Decision::Reject))
        );
    }

    #[test]
    fn help_and_palette_follow_rebinding() {
        let m = map(&[("approve", &["y"]), ("next", &["Ctrl+n"])]);
        let row = |k: &str| HELP.iter().find(|r| r.keys == k).unwrap();
        assert_eq!(help_keys_in(&m, row("a")), "y");
        assert_eq!(help_keys_in(&m, row("j / k, ↓ / ↑")), "Ctrl+N / k, Up");
        // Untouched rows keep their hand-written keys.
        assert_eq!(
            help_keys_in(&m, row("Ctrl+S, Ctrl+Enter")),
            "Ctrl+S, Ctrl+Enter"
        );
        assert_eq!(help_keys_in(&m, row("  j / k")), "  j / k");
        let e = |c: Command| PALETTE.iter().find(|e| e.command == c).unwrap();
        assert_eq!(palette_keys_in(&m, e(Command::Next)), "Ctrl+N");
        assert_eq!(palette_keys_in(&m, e(Command::Prev)), "k / ↑");
    }

    #[test]
    fn hint_keys_follow_rebinding() {
        let decide = [
            Command::Decide(Decision::Approve),
            Command::Decide(Decision::Reject),
            Command::Decide(Decision::Comment),
            Command::Decide(Decision::Ask),
        ];
        let d = Keymap::default();
        assert_eq!(hint_keys_in(&d, &decide).unwrap(), "a/r/c/w");
        assert_eq!(hint_keys_in(&d, &[Command::QuickOpen]).unwrap(), "Ctrl+P");
        let m = map(&[("approve", &["y", "Y"]), ("reject", &[]), ("help", &[])]);
        assert_eq!(hint_keys_in(&m, &decide).unwrap(), "y/—/c/w");
        assert_eq!(hint_keys_in(&m, &[Command::Help]), None);
    }

    #[test]
    fn with_key_shows_the_current_key_or_nothing() {
        let approve = Command::Decide(Decision::Approve);
        assert_eq!(
            with_key_in(&Keymap::default(), "Approve", approve),
            "Approve  (a)"
        );
        assert_eq!(
            with_key_in(&Keymap::default(), "Submit", Command::Submit),
            "Submit  (Ctrl+S)"
        );
        let file = Command::File(Decision::Approve);
        assert_eq!(
            with_key_in(&Keymap::default(), "Approve file", file),
            "Approve file  (Shift+A)"
        );
        assert_eq!(
            with_key_in(&Keymap::default(), "Suggest", Command::SuggestEdit),
            "Suggest  (Shift+E)"
        );
        let m = map(&[
            ("approve", &["y"]),
            ("reject", &[]),
            ("approve-file", &["Ctrl+Y"]),
        ]);
        assert_eq!(
            with_key_in(&m, "Approve file", file),
            "Approve file  (Ctrl+Y)"
        );
        assert_eq!(with_key_in(&m, "Approve", approve), "Approve  (y)");
        assert_eq!(
            with_key_in(&m, "Reject", Command::Decide(Decision::Reject)),
            "Reject"
        );
    }
}
