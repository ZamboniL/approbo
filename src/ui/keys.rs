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
    ToggleTheme,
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

/// The command for `key` (`ctrl` when Ctrl, or Cmd on macOS, is held). In line mode
/// some keys move between lines instead; the rest keep their usual meaning.
pub fn command(key: Key, ctrl: bool, line_mode: bool) -> Option<Command> {
    use Command as C;
    use Key as K;
    if ctrl {
        return match key {
            K::Enter | K::Char('s') => Some(C::Submit),
            K::Char('a') => Some(C::ApproveAllPending),
            K::Char('d') => Some(C::ScrollPage { down: true }),
            K::Char('u') => Some(C::ScrollPage { down: false }),
            K::Char('c') => Some(C::Quit),
            K::Char('f') => Some(C::Search),
            K::Char('p') => Some(C::QuickOpen),
            K::Char('P') => Some(C::Palette),
            K::Char('o') => Some(C::OpenEditor),
            K::Char('r') => Some(C::Reload),
            K::Char(',') => Some(C::Settings),
            _ => None,
        };
    }
    if line_mode {
        let line = match key {
            K::Char('j') | K::Down => Some(C::MoveLine {
                down: true,
                extend: false,
            }),
            K::Char('k') | K::Up => Some(C::MoveLine {
                down: false,
                extend: false,
            }),
            K::Char('J') => Some(C::MoveLine {
                down: true,
                extend: true,
            }),
            K::Char('K') => Some(C::MoveLine {
                down: false,
                extend: true,
            }),
            K::Char('h') | K::Left => Some(C::SwitchLineSide { right: false }),
            K::Char('l') | K::Right => Some(C::SwitchLineSide { right: true }),
            K::Char('c' | 'i') | K::Enter => Some(C::CommentLines),
            K::Esc => Some(C::LeaveLines),
            _ => None,
        };
        if line.is_some() {
            return line;
        }
    }
    Some(match key {
        K::Char('j') | K::Down => C::Next,
        K::Char('k') | K::Up => C::Prev,
        K::Char('g') | K::Home => C::First,
        K::Char('G') | K::End => C::Last,
        K::Char(']') | K::Tab => C::NextFile,
        K::Char('[') | K::BackTab => C::PrevFile,
        K::Char('n') => C::NextPending,
        K::Char('}') => C::NextNote { forward: true },
        K::Char('{') => C::NextNote { forward: false },
        K::Char(')') => C::NextTourStep { forward: true },
        K::Char('(') => C::NextTourStep { forward: false },
        K::Char('a') => C::Decide(Decision::Approve),
        K::Char('r') => C::Decide(Decision::Reject),
        K::Char('c') => C::Decide(Decision::Comment),
        K::Char('w') => C::Decide(Decision::Ask),
        K::Char('!') => C::AddRule,
        K::Char('z') => C::ApproveNoise,
        K::Char('Z') => C::ApproveMechanical,
        K::Char('M') => C::ToggleHunkFold,
        K::Char('A') => C::File(Decision::Approve),
        K::Char('R') => C::File(Decision::Reject),
        K::Char('C') => C::File(Decision::Comment),
        K::Char('x') => C::Clear,
        K::Char('p') => C::SplitHunk,
        K::Char('E') => C::SuggestEdit,
        K::Char('v') => C::ToggleLines,
        K::Char('f') => C::ToggleFull,
        K::Char('s') => C::ToggleSplit,
        K::Char('W') => C::ToggleWrap,
        K::Char('b') => C::ToggleWhitespace,
        K::Char('<') => C::ResizeSplit { wider_left: false },
        K::Char('>') => C::ResizeSplit { wider_left: true },
        K::Char(' ') => C::ToggleFold,
        K::Char('t') => C::AgentMessage,
        K::Enter | K::Char('i') => C::Note,
        K::Char('m') => C::GeneralNote,
        K::Char('o') => C::ToggleCommit,
        K::Char('e') => C::OpenEditor,
        K::Char('d') => C::PeekSymbol,
        K::Char('h') | K::Left => C::ScrollSideways { right: false },
        K::Char('l') | K::Right => C::ScrollSideways { right: true },
        K::Char('0') => C::ScrollHome,
        K::PageDown => C::ScrollPage { down: true },
        K::PageUp => C::ScrollPage { down: false },
        K::Char('?') => C::Help,
        K::Char(',') => C::Settings,
        K::Char('/') => C::Search,
        K::Char('T') => C::ToggleFileTree,
        K::Char('I') => C::ToggleInbox,
        K::Char('U') => C::FilterUndecided,
        K::Char('F') => C::FilterFlagged,
        K::Char('\\') => C::FilterPath,
        // Next to A (approve file), so it asks first. Ctrl+S submits at once.
        K::Char('S') => C::AskSubmit,
        K::Char('q') => C::Quit,
        K::Esc => C::ClearHighlight,
        _ => return None,
    })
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
        row("Space", "fold / unfold the file", Both),
        row("h / l, ← / →, 0", "scroll sideways / back", Both),
        row("Ctrl+D / Ctrl+U", "scroll half a page", Tui),
        row("S", "submit: apply and send the review (asks first)", Tui),
        row("Ctrl+S, Ctrl+Enter", "submit without asking", Both),
        row("q, Ctrl+C", "quit without applying anything", Tui),
        row("Esc", "leave a text box, close a drawer or Turn tab", Gui),
    ]
};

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
        // Navigation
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
        // Decisions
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
        // Notes & Rules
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
        // Search & Filter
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
        // View
        entry("View", "Toggle full file context", "f", Both, C::ToggleFull),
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
        entry("View", "Toggle light / dark theme", "", Gui, C::ToggleTheme),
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
        // Session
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
            filter_palette("theme", true)[0].0.command,
            Command::ToggleTheme
        );
        assert!(filter_palette("theme", false).is_empty());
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
}
