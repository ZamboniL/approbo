// SPDX-License-Identifier: GPL-3.0-or-later
//! Keys and the mouse.

use super::{Action, App, CommandPalette, Input, QuickOpen, State, SuggestEditor, Target};
use crate::diff;
use crate::nav::{Peek, PeekGo, PeekTab};
use crate::ui::keys::{self, Command, Key};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

impl App {
    pub(super) fn handle(&mut self, ev: Event) -> Action {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Event::Mouse(m) => {
                let shift = m.modifiers.contains(KeyModifiers::SHIFT);
                self.mouse(m.kind, m.column, m.row, shift);
                Action::None
            }
            _ => Action::None,
        }
    }

    fn key(&mut self, mut k: KeyEvent) -> Action {
        self.line_drag = None;
        // Some terminals report Shift+s as 's' plus SHIFT rather than 'S'.
        if let KeyCode::Char(c) = k.code
            && k.modifiers.contains(KeyModifiers::SHIFT)
            && c.is_ascii_lowercase()
        {
            k.code = KeyCode::Char(c.to_ascii_uppercase());
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let cmd = key_of(k.code).and_then(|key| keys::command(key, ctrl, self.r.lines.is_some()));
        // Submitting works from anywhere, a text box included.
        if cmd == Some(Command::Submit) {
            match std::mem::replace(&mut self.state, State::Normal) {
                State::Input(inp) => {
                    let text: String = inp.buf.iter().collect();
                    self.set_text(inp.target, text.trim_end().to_owned());
                }
                State::SuggestEdit(ed) => {
                    self.r.apply_suggest_edit(&ed.target, ed.text());
                }
                _ => {}
            }
            self.submit();
            return Action::None;
        }
        self.flash = None;
        if !matches!(self.state, State::Normal) {
            return self.modal_key(k);
        }
        if k.code == KeyCode::Esc && self.search.is_active() && self.r.lines.is_none() {
            self.search.close();
            return Action::None;
        }
        if k.code == KeyCode::Char('N') && !ctrl && self.search.is_active() {
            self.step_search(1);
            return Action::None;
        }
        match cmd {
            Some(c) => self.run(c),
            None => Action::None,
        }
    }

    /// A key while a text box, a question or a box over the review is open.
    fn modal_key(&mut self, k: KeyEvent) -> Action {
        match &mut self.state {
            State::Input(_) => return self.input_key(k),
            State::SuggestEdit(_) => return self.suggest_key(k),
            State::Search => return self.search_key(k),
            State::FilterPath => return self.filter_path_key(k),
            State::ConfirmQuit => {
                if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                    self.drafts.discard();
                    self.quit = true;
                } else {
                    self.state = State::Normal;
                }
            }
            State::ConfirmSubmit => {
                self.state = State::Normal;
                if matches!(k.code, KeyCode::Char('y' | 'Y' | 'S') | KeyCode::Enter) {
                    self.submit();
                }
            }
            State::Help => self.state = State::Normal,
            State::Agent(scroll) => match k.code {
                KeyCode::Char('j') | KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown | KeyCode::Char(' ') => *scroll = scroll.saturating_add(10),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::Char('g') | KeyCode::Home => *scroll = 0,
                KeyCode::Char('t' | 'q') | KeyCode::Esc | KeyCode::Enter => {
                    self.state = State::Normal;
                }
                _ => {}
            },
            State::QuickOpen(_) => return self.quick_open_key(k),
            State::CommandPalette(_) => return self.command_palette_key(k),
            State::Peek(_) => return self.peek_key(k),
            State::Inbox(_) => return self.inbox_key(k),
            State::Normal => {}
        }
        Action::None
    }

    /// Carry out a shortcut.
    pub(super) fn run(&mut self, c: Command) -> Action {
        let page = (self.main_area.height as isize / 2).max(1);
        match c {
            Command::Next => self.r.next(),
            Command::Prev => self.r.prev(),
            Command::First => self.r.first(),
            Command::Last => self.r.last(),
            Command::NextFile => self.r.next_file(),
            Command::PrevFile => self.r.prev_file(),
            Command::NextPending => self.r.next_pending(),
            Command::NextNote { forward } => {
                if !self.r.next_noted(forward) {
                    self.info("the agent hasn't written a note on any hunk");
                }
            }
            Command::NextTourStep { forward } => match self.r.next_tour_step(forward) {
                Some((n, total, title)) => self.info(format!("tour {n}/{total}: {title}")),
                None => self.info("no guided tour in this review"),
            },
            Command::Decide(d) => return self.set_decision(d),
            Command::File(d) => return self.file_action(d),
            Command::Clear => self.r.clear(),
            Command::SplitHunk => match self.r.split_hunk() {
                Some((_, _, n)) => {
                    self.search.recompute(&self.r.files);
                    self.info(format!("split hunk into {n} parts"));
                }
                None => self.info(self.r.split_refusal()),
            },
            Command::SuggestEdit => match self.r.prepare_suggest_edit() {
                Some(target) => self.state = State::SuggestEdit(SuggestEditor::new(target)),
                None => self.info("this hunk has no code lines to suggest an edit for"),
            },
            Command::ApproveAllPending => self.r.approve_all_pending(),
            Command::ToggleFull => {
                if let Some(fi) = self.r.cur_file() {
                    let e = self.r.toggle_full(fi);
                    return self.effect(e);
                }
            }
            Command::ToggleRendered => {
                let path = self.r.cur_file().map(|fi| self.r.files[fi].path.as_str());
                if path.and_then(crate::preview::render::kind).is_some() {
                    self.info("the rendered view is in the window only (approbo --gui)");
                } else {
                    self.info("only Markdown, SVG and notebook files have a rendered view");
                }
            }
            Command::ToggleSplit => self.r.toggle_split(),
            Command::ToggleWrap
            | Command::ToggleSyncScroll
            | Command::Settings
            | Command::SkipReview => {}
            Command::ToggleWhitespace => {
                self.r.toggle_ignore_ws();
                self.search.recompute(&self.r.files);
            }
            Command::ResizeSplit { wider_left } => {
                if self.r.split {
                    let delta = if wider_left { 0.05 } else { -0.05 };
                    self.split_ratio = (self.split_ratio + delta).clamp(0.15, 0.85);
                }
            }
            Command::ToggleFold => {
                if let Some(fi) = self.r.cur_file() {
                    self.r.toggle_fold(fi);
                }
            }
            Command::ToggleLines => {
                let e = self.r.toggle_lines();
                return self.effect(e);
            }
            Command::MoveLine { down, extend } => self.r.move_line(down, extend),
            Command::SwitchLineSide { right } => self.r.switch_line_side(right),
            Command::CommentLines => {
                let e = self.r.comment_lines();
                return self.effect(e);
            }
            Command::LeaveLines => self.r.lines = None,
            Command::ClearHighlight => {
                self.r.clear_highlight();
            }
            Command::Reload => {
                self.reload(true);
            }
            Command::AgentMessage => {
                if !crate::brief::has_sections(&self.r) {
                    self.info("nothing is known about the turn behind this review");
                } else {
                    self.state = State::Agent(0);
                }
            }
            Command::AddRule => self.add_rule(),
            Command::ApproveNoise => match self.r.approve_noise() {
                0 if self.r.noise_files() == 0 => self.info("no lockfiles or generated files here"),
                0 => self.info("the generated files are already decided"),
                n => self.info(format!(
                    "approved {n} hunk(s) of lockfiles and generated files"
                )),
            },
            Command::ApproveMechanical => match self.r.approve_mechanical() {
                0 if self.r.mechanical_hunks() == 0 => {
                    self.info("no unchanged moved or mechanical hunks here")
                }
                0 => self.info("all mechanical hunks are already decided"),
                n => self.info(format!("approved {n} moved/mechanical hunk(s)")),
            },
            Command::ToggleHunkFold => {
                if let Some((fi, hi)) = self.r.sel_pair() {
                    self.r.toggle_hunk_fold(fi, hi);
                }
            }
            Command::Note => self.edit_note(),
            Command::GeneralNote => self.open_input(Target::General),
            Command::ToggleCommit => match self.r.toggle_commit() {
                crate::review::Effect::ReadOnly => {
                    self.info("this review is feedback only: nothing to commit")
                }
                _ if self.r.wants_commit() => {
                    self.info("the agent will be asked to commit the work")
                }
                _ => self.info("the agent won't be asked to commit"),
            },
            Command::ScrollPage { down } => self.scroll_by(if down { page } else { -page }),
            Command::ScrollSideways { right: true } => {
                self.hscroll_left += 8;
                self.hscroll_right += 8;
            }
            Command::ScrollSideways { right: false } => {
                self.hscroll_left = self.hscroll_left.saturating_sub(8);
                self.hscroll_right = self.hscroll_right.saturating_sub(8);
            }
            Command::ScrollHome => {
                self.hscroll_left = 0;
                self.hscroll_right = 0;
            }
            Command::Help => self.state = State::Help,
            Command::Search => {
                self.search.open(&self.r.files);
                self.state = State::Search;
            }
            Command::SearchMatch { forward } => {
                if !self.step_search(if forward { 1 } else { -1 }) {
                    self.search.open(&self.r.files);
                    self.state = State::Search;
                }
            }
            Command::QuickOpen => self.state = State::QuickOpen(QuickOpen::new(&self.r.files)),
            Command::Palette => self.state = State::CommandPalette(CommandPalette::new(false, "")),
            Command::ToggleFileTree => {
                self.rail.tree = !self.rail.tree;
                self.info(if self.rail.tree {
                    "file rail: directory tree (click dir to collapse · Shift+click fold · right-click approve)"
                } else {
                    "file rail: flat list"
                });
            }
            Command::ToggleInbox => {
                if let Some(inbox) = self.inbox.as_mut() {
                    inbox.refresh();
                    let cur = inbox
                        .active_id
                        .as_deref()
                        .and_then(|id| inbox.items.iter().position(|i| i.id == id))
                        .unwrap_or(0);
                    self.state = State::Inbox(cur);
                } else {
                    self.info("run `approbo inbox` to switch across sessions");
                }
            }
            Command::FilterUndecided => {
                self.rail.filter.undecided_only = !self.rail.filter.undecided_only;
                self.info(if self.rail.filter.undecided_only {
                    "file rail filter: undecided files only"
                } else {
                    "file rail filter: showing all decision states"
                });
            }
            Command::FilterFlagged => {
                self.rail.filter.flagged_only = !self.rail.filter.flagged_only;
                self.info(if self.rail.filter.flagged_only {
                    "file rail filter: flagged files only"
                } else {
                    "file rail filter: showing flagged and unflagged files"
                });
            }
            Command::FilterPath => {
                self.state = State::FilterPath;
            }
            Command::ClearFilters => {
                self.rail.filter.clear();
                self.info("cleared all file rail filters");
            }
            Command::PeekSymbol => self.open_peek(),
            Command::OpenEditor => match crate::nav::current_editor_target(&self.repo, &self.r) {
                Ok(target) => return self.editor_action_for(target),
                Err(e) => self.error(e),
            },
            Command::OpenExternal { original } => {
                match crate::preview::open::open_selected(&self.repo, &self.r, original) {
                    Ok(msg) => self.info(msg),
                    Err(e) => self.error(e),
                }
            }
            Command::AskSubmit => self.state = State::ConfirmSubmit,
            Command::Submit => self.submit(),
            Command::Quit => self.ask_quit(),
        }
        Action::None
    }

    fn ask_quit(&mut self) {
        if self.r.dirty {
            self.state = State::ConfirmQuit;
        } else {
            self.quit = true;
        }
    }

    /// A key in the text box: Esc cancels, Enter saves, Ctrl+O opens $EDITOR, and
    /// the rest edit the text.
    fn input_key(&mut self, k: KeyEvent) -> Action {
        let State::Input(inp) = &mut self.state else {
            return Action::None;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let newline = k
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        match k.code {
            KeyCode::Esc => self.cancel_input(),
            KeyCode::Enter if !newline => {
                let State::Input(inp) = std::mem::replace(&mut self.state, State::Normal) else {
                    unreachable!()
                };
                let text: String = inp.buf.iter().collect();
                self.set_text(inp.target, text.trim_end().to_owned());
            }
            KeyCode::Char('o') if ctrl => return Action::EditInput,
            KeyCode::Char('r') if ctrl => self.next_reason(),
            _ => inp.edit(k),
        }
        Action::None
    }

    /// A key in the multi-line suggested-edit modal: Esc cancels, Ctrl+D / F2 saves,
    /// Ctrl+O opens $EDITOR, Ctrl+R resets to original code, and the rest edit code.
    fn suggest_key(&mut self, k: KeyEvent) -> Action {
        let State::SuggestEdit(ed) = &mut self.state else {
            return Action::None;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => {
                self.state = State::Normal;
            }
            KeyCode::F(2) => self.commit_suggest_edit(),
            KeyCode::Char('d') if ctrl => self.commit_suggest_edit(),
            KeyCode::Char('o') if ctrl => return Action::EditSuggest,
            KeyCode::Char('r') if ctrl => ed.reset(),
            KeyCode::Enter => ed.newline(),
            KeyCode::Tab => {
                for _ in 0..4 {
                    ed.insert_char(' ');
                }
            }
            KeyCode::Backspace => ed.backspace(),
            KeyCode::Delete => ed.delete(),
            KeyCode::Left => ed.left(),
            KeyCode::Right => ed.right(),
            KeyCode::Up => ed.up(),
            KeyCode::Down => ed.down(),
            KeyCode::Home => ed.home(),
            KeyCode::End => ed.end(),
            KeyCode::Char(c) if !ctrl && !alt => ed.insert_char(c),
            _ => {}
        }
        Action::None
    }

    fn commit_suggest_edit(&mut self) {
        let State::SuggestEdit(ed) = std::mem::replace(&mut self.state, State::Normal) else {
            return;
        };
        if self.r.apply_suggest_edit(&ed.target, ed.text()).is_some() {
            self.info("saved suggested edit (diff only; files unchanged)");
        } else {
            self.info("suggested edit unchanged");
        }
    }

    fn scroll_by(&mut self, d: isize) {
        self.scroll = self.scroll.saturating_add_signed(d);
    }

    fn mouse(&mut self, kind: MouseEventKind, x: u16, y: u16, shift: bool) {
        let inside = |r: Rect| r.contains(Position { x, y });
        match kind {
            MouseEventKind::ScrollDown => {
                if let State::Agent(scroll) = &mut self.state {
                    *scroll = scroll.saturating_add(3);
                } else if matches!(self.state, State::Normal) && inside(self.main_area) {
                    self.scroll_by(3);
                }
            }
            MouseEventKind::ScrollUp => {
                if let State::Agent(scroll) = &mut self.state {
                    *scroll = scroll.saturating_sub(3);
                } else if matches!(self.state, State::Normal) && inside(self.main_area) {
                    self.scroll_by(-3);
                }
            }
            MouseEventKind::ScrollRight | MouseEventKind::ScrollLeft
                if matches!(self.state, State::Normal) =>
            {
                let right = matches!(kind, MouseEventKind::ScrollRight);
                let step = |v: &mut usize| {
                    if right {
                        *v += 4;
                    } else {
                        *v = v.saturating_sub(4);
                    }
                };
                let hovered_split = if inside(self.main_area) {
                    let row = (y - self.main_area.y) as usize;
                    self.visible
                        .get(row)
                        .map(|(fi, _, _)| self.r.is_file_split(*fi))
                        .unwrap_or_else(|| {
                            self.r
                                .cur_file()
                                .map_or(self.r.split, |fi| self.r.is_file_split(fi))
                        })
                } else {
                    false
                };
                if hovered_split {
                    let col = x - self.main_area.x;
                    let lw = self.split_left_width(self.main_area.width.saturating_sub(2));
                    if col <= lw + 1 {
                        step(&mut self.hscroll_left);
                    } else {
                        step(&mut self.hscroll_right);
                    }
                } else {
                    step(&mut self.hscroll_left);
                    step(&mut self.hscroll_right);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if matches!(self.state, State::Normal) => {
                self.line_drag = None;
                if inside(self.main_area) {
                    self.click_diff(x - self.main_area.x, y - self.main_area.y, shift);
                } else if inside(self.list_inner) {
                    let row = self.list_top + (y - self.list_inner.y) as usize;
                    if let Some(entry) = self.rail_rows.get(row).cloned() {
                        match entry {
                            crate::rail::RailRow::File { fi, .. } => {
                                if fi < self.r.files.len() {
                                    self.r.select_file(fi);
                                }
                            }
                            crate::rail::RailRow::Dir {
                                path, file_indices, ..
                            } => {
                                if shift {
                                    let folded = self.r.toggle_fold_files(&file_indices);
                                    self.info(format!(
                                        "{} {} file(s) in {path}/",
                                        if folded { "folded" } else { "unfolded" },
                                        file_indices.len()
                                    ));
                                } else {
                                    self.rail.toggle_dir(&path);
                                }
                            }
                        }
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Right) if matches!(self.state, State::Normal) => {
                if inside(self.list_inner) {
                    let row = self.list_top + (y - self.list_inner.y) as usize;
                    if let Some(crate::rail::RailRow::Dir {
                        path, file_indices, ..
                    }) = self.rail_rows.get(row).cloned()
                    {
                        let n = self.r.approve_files(&file_indices);
                        self.info(if n > 0 {
                            format!("approved {n} pending hunk(s) in {path}/")
                        } else {
                            format!("no pending hunks left in {path}/")
                        });
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if matches!(self.state, State::Normal) => {
                self.drag_diff(y);
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.line_drag = None;
            }
            _ => {}
        }
    }

    /// A click at column `col` of visible row `row` of the diff view.
    fn click_diff(&mut self, col: u16, row: u16, shift: bool) {
        match self.visible.get(row as usize).copied() {
            Some((fi, Some(hi), sides)) => match self.gutter_hit(fi, col, sides) {
                // A line number: pick that line for a comment (Shift extends; dragging extends).
                Some((li, prefer_right)) => {
                    self.r.click_line(fi, hi, li, shift);
                    if self.r.lines.is_some_and(|l| (l.fi, l.hi) == (fi, hi)) {
                        self.line_drag = Some((fi, hi, prefer_right));
                    }
                }
                // The code: select the hunk, and highlight the identifier clicked, or
                // stop highlighting when the click missed one.
                None => {
                    if fi < self.r.files.len() {
                        self.r.select_quietly(fi, hi);
                        if let Some((li, ch)) = self.code_hit(fi, hi, col, sides)
                            && let Some(text) = self
                                .r
                                .files
                                .get(fi)
                                .and_then(|f| f.hunks.get(hi))
                                .and_then(|h| h.lines.get(li))
                                .map(|l| l.text.as_str())
                        {
                            let ident = crate::nav::ident_at_char(text, ch);
                            self.r.set_highlight(fi, ident);
                        }
                    }
                }
            },
            Some((fi, None, _)) if fi < self.r.files.len() => self.r.select_quietly(fi, 0),
            Some((_, None, _)) | None => {}
        }
    }

    /// Extend an active gutter drag to the visible row at terminal row `y`.
    fn drag_diff(&mut self, y: u16) {
        let Some((drag_fi, drag_hi, prefer_right)) = self.line_drag else {
            return;
        };
        if self.visible.is_empty() || self.main_area.height == 0 {
            return;
        }
        let max_row = self.visible.len() - 1;
        let row = if y < self.main_area.y {
            0
        } else {
            ((y - self.main_area.y) as usize).min(max_row)
        };
        let Some((fi, Some(hi), (left, right))) = self.visible.get(row).copied() else {
            return;
        };
        if (fi, hi) != (drag_fi, drag_hi) {
            return;
        }
        let li = if prefer_right {
            right.or(left)
        } else {
            left.or(right)
        };
        if let Some(li) = li {
            self.r.click_line(fi, hi, li, true);
        }
    }

    /// The hunk line whose line number is at column `col` of a diff row, if any,
    /// along with whether it was hit on the right gutter in split view.
    fn gutter_hit(&self, fi: usize, col: u16, (left, right): diff::Pair) -> Option<(usize, bool)> {
        let digits = super::render::digits(self.r.files.get(fi)?) as u16;
        if !self.r.is_file_split(fi) {
            // Bar, then " old new ".
            return (col < 2 * digits + 4)
                .then_some(left)
                .flatten()
                .map(|li| (li, false));
        }
        let lw = self.split_left_width(self.main_area.width.saturating_sub(2));
        if col < digits + 3 {
            left.or(right).map(|li| (li, false))
        } else if col >= lw + 2 && col < lw + digits + 4 {
            right.or(left).map(|li| (li, true))
        } else {
            None
        }
    }

    /// The hunk line and the character in it at column `col` of a diff row, when the
    /// column is on the code. The layout is `render`'s: the bar, the line numbers, the
    /// +/- sign, then the code scrolled sideways, with a tab four columns wide. Past
    /// the end of the line, the character is `usize::MAX`: on no identifier.
    fn code_hit(
        &self,
        fi: usize,
        hi: usize,
        col: u16,
        (left, right): diff::Pair,
    ) -> Option<(usize, usize)> {
        let f = self.r.files.get(fi)?;
        let digits = super::render::digits(f) as u16;
        let (li, start, hscroll) = if !self.r.is_file_split(fi) {
            // Bar, " old new ", sign.
            (left, 2 * digits + 6, self.hscroll_left)
        } else {
            let lw = self.split_left_width(self.main_area.width.saturating_sub(2));
            if col < lw + 1 {
                // Bar, " num ", sign.
                (left, digits + 5, self.hscroll_left)
            } else {
                // Bar, the left side, the divider, " num ", sign.
                (right, lw + digits + 6, self.hscroll_right)
            }
        };
        let li = li?;
        let cell = (col.checked_sub(start)? as usize) + hscroll;
        let text = &f.hunks.get(hi)?.lines.get(li)?.text;
        let mut at = 0;
        for (ci, c) in text.chars().enumerate() {
            let cw = if c == '\t' {
                4
            } else {
                unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
            };
            at += cw;
            if cw > 0 && cell < at {
                return Some((li, ci));
            }
        }
        Some((li, usize::MAX))
    }
}

impl Input {
    fn insert(&mut self, c: char) {
        self.buf.insert(self.cur, c);
        self.cur += 1;
    }

    /// Readline-style editing: typing, newlines, moving, deleting.
    fn edit(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Enter => self.insert('\n'),
            KeyCode::Char('j') if ctrl => self.insert('\n'),
            KeyCode::Char('a') if ctrl => self.cur = 0,
            KeyCode::Char('e') if ctrl => self.cur = self.buf.len(),
            KeyCode::Char('u') if ctrl => {
                self.buf.drain(..self.cur);
                self.cur = 0;
            }
            KeyCode::Char('k') if ctrl => self.buf.truncate(self.cur),
            KeyCode::Char('w') if ctrl => {
                let mut i = self.cur;
                while i > 0 && self.buf[i - 1].is_whitespace() {
                    i -= 1;
                }
                while i > 0 && !self.buf[i - 1].is_whitespace() {
                    i -= 1;
                }
                self.buf.drain(i..self.cur);
                self.cur = i;
            }
            KeyCode::Char(c) if !ctrl && !alt => self.insert(c),
            KeyCode::Backspace if self.cur > 0 => {
                self.cur -= 1;
                self.buf.remove(self.cur);
            }
            KeyCode::Delete if self.cur < self.buf.len() => {
                self.buf.remove(self.cur);
            }
            KeyCode::Left => self.cur = self.cur.saturating_sub(1),
            KeyCode::Right => self.cur = (self.cur + 1).min(self.buf.len()),
            KeyCode::Home => self.cur = 0,
            KeyCode::End => self.cur = self.buf.len(),
            _ => {}
        }
    }
}

impl App {
    fn quick_open_key(&mut self, k: KeyEvent) -> Action {
        let State::QuickOpen(qo) = &mut self.state else {
            return Action::None;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => self.state = State::Normal,
            KeyCode::Up => qo.move_by(-1),
            KeyCode::Down => qo.move_by(1),
            KeyCode::Char('p') if ctrl => qo.move_by(-1),
            KeyCode::Char('n') if ctrl => qo.move_by(1),
            KeyCode::Enter => {
                qo.go(&mut self.r);
                self.state = State::Normal;
            }
            KeyCode::Backspace => {
                qo.query.pop();
                qo.edited();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                qo.query.push(c);
                qo.edited();
                if let Some(q) = qo.palette_query() {
                    self.state = State::CommandPalette(CommandPalette::new(false, q));
                }
            }
            _ => {}
        }
        Action::None
    }

    fn command_palette_key(&mut self, k: KeyEvent) -> Action {
        let State::CommandPalette(cp) = &mut self.state else {
            return Action::None;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => self.state = State::Normal,
            KeyCode::Up => cp.move_by(-1),
            KeyCode::Down => cp.move_by(1),
            KeyCode::Char('p') if ctrl => cp.move_by(-1),
            KeyCode::Char('n') if ctrl => cp.move_by(1),
            KeyCode::Enter => {
                let cmd = cp.picked();
                self.state = State::Normal;
                if let Some(cmd) = cmd {
                    return self.run(cmd);
                }
            }
            KeyCode::Char('u') if ctrl => {
                cp.query.clear();
                cp.edited();
            }
            KeyCode::Backspace => {
                cp.query.pop();
                cp.edited();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                cp.query.push(c);
                cp.edited();
            }
            _ => {}
        }
        Action::None
    }

    fn search_key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let opts = &mut self.search.opts;
        match k.code {
            KeyCode::Esc => {
                self.search.close();
                self.state = State::Normal;
                return Action::None;
            }
            KeyCode::Enter => {
                if shift {
                    self.step_search(-1);
                } else {
                    self.search.go(&mut self.r);
                    self.state = State::Normal;
                }
                return Action::None;
            }
            KeyCode::Down => {
                self.step_search(1);
                return Action::None;
            }
            KeyCode::Up => {
                self.step_search(-1);
                return Action::None;
            }
            KeyCode::Char('n') if ctrl => {
                self.step_search(1);
                return Action::None;
            }
            KeyCode::Char('p') if ctrl => {
                self.step_search(-1);
                return Action::None;
            }
            KeyCode::Char('c' | 'C') if alt => opts.case_sensitive = !opts.case_sensitive,
            KeyCode::Char('w' | 'W') if alt => opts.whole_word = !opts.whole_word,
            KeyCode::Char('r' | 'R') if alt => opts.regex = !opts.regex,
            KeyCode::Char('u') if ctrl => self.search.query.clear(),
            KeyCode::Backspace => {
                self.search.query.pop();
            }
            KeyCode::Char(c) if !ctrl && !alt => self.search.query.push(c),
            _ => return Action::None,
        }
        // The query or its options changed: search again and show the first match.
        self.search.edited(&self.r.files);
        self.search.go(&mut self.r);
        Action::None
    }

    /// Move `delta` search matches on and show it. False when nothing matches.
    fn step_search(&mut self, delta: isize) -> bool {
        self.search.step(delta) && self.search.go(&mut self.r)
    }

    fn filter_path_key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => {
                self.rail.filter.path_query.clear();
                self.state = State::Normal;
            }
            KeyCode::Enter => {
                self.state = State::Normal;
            }
            KeyCode::Char('u') if ctrl => {
                self.rail.filter.path_query.clear();
            }
            KeyCode::Backspace => {
                self.rail.filter.path_query.pop();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.rail.filter.path_query.push(c);
            }
            _ => {}
        }
        Action::None
    }

    /// Show the background Peek search's result once it arrives. True when the screen changed.
    pub(super) fn poll_peek(&mut self) -> bool {
        let State::Peek(peek) = &mut self.state else {
            return false;
        };
        match peek.poll(&self.r.files) {
            Ok(changed) => changed,
            Err(e) => {
                self.state = State::Normal;
                self.error(e);
                true
            }
        }
    }

    fn open_peek(&mut self) {
        match Peek::start(&self.repo, &self.r) {
            Ok(peek) => self.state = State::Peek(peek),
            Err(e) => self.info(&e),
        }
    }

    fn peek_key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let State::Peek(peek) = &mut self.state else {
            return Action::None;
        };
        let mut open_symbol: Option<String> = None;
        let mut go: Option<PeekGo> = None;
        let mut close = false;
        match peek {
            Peek::Pick(picker) => match k.code {
                KeyCode::Esc => close = true,
                KeyCode::Up => picker.move_by(-1),
                KeyCode::Down => picker.move_by(1),
                KeyCode::Enter => open_symbol = picker.picked(),
                KeyCode::Backspace => {
                    picker.query.pop();
                    picker.edited();
                }
                KeyCode::Char(c) if !ctrl && !alt => {
                    picker.query.push(c);
                    picker.edited();
                }
                _ => {}
            },
            Peek::Searching { .. } | Peek::View { .. } => match k.code {
                KeyCode::Esc | KeyCode::Char('q') => close = true,
                KeyCode::Tab => peek.switch_tab(),
                KeyCode::Up | KeyCode::Char('k') => peek.move_by(-1),
                KeyCode::Down | KeyCode::Char('j') => peek.move_by(1),
                KeyCode::Char('e') => go = peek.enter(&mut self.r, true),
                KeyCode::Enter => go = peek.enter(&mut self.r, false),
                _ => {}
            },
        }

        if close {
            self.state = State::Normal;
        }
        if let Some(sym) = open_symbol {
            self.state = State::Peek(Peek::search(&self.repo, &self.r, sym, PeekTab::Definitions));
        }
        match go {
            Some(PeekGo::Jump { .. }) => self.state = State::Normal,
            Some(PeekGo::Editor { path, line }) => {
                let abs = self.repo.join(&path);
                if abs.exists() {
                    return self.editor_action_for(crate::nav::EditorTarget { path: abs, line });
                }
                self.error(format!("{path} is not in the working tree"));
            }
            None => {}
        }
        Action::None
    }

    fn inbox_key(&mut self, k: KeyEvent) -> Action {
        let State::Inbox(sel) = &mut self.state else {
            return Action::None;
        };
        let len = self.inbox.as_ref().map_or(0, |i| i.items.len());
        *sel = (*sel).min(len.saturating_sub(1));
        match k.code {
            KeyCode::Esc | KeyCode::Char('q' | 'I') => {
                self.state = State::Normal;
            }
            KeyCode::Char('j') | KeyCode::Down if len > 0 => {
                *sel = (*sel + 1) % len;
            }
            KeyCode::Char('k') | KeyCode::Up if len > 0 => {
                *sel = (*sel + len - 1) % len;
            }
            KeyCode::Char('r') => {
                if let Some(inbox) = self.inbox.as_mut() {
                    inbox.refresh();
                    if !inbox.items.is_empty() {
                        *sel = (*sel).min(inbox.items.len() - 1);
                    } else {
                        *sel = 0;
                    }
                }
            }
            KeyCode::Enter if len > 0 => {
                let idx = *sel;
                let id = self
                    .inbox
                    .as_ref()
                    .and_then(|i| i.items.get(idx))
                    .map(|i| i.id.clone());
                self.state = State::Normal;
                if let Some(id) = id {
                    self.switch_inbox_session(&id);
                }
            }
            _ => {}
        }
        Action::None
    }
}

/// The shortcut key for a terminal key code, if it can be one.
fn key_of(code: KeyCode) -> Option<Key> {
    Some(match code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        _ => return None,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::diff::{FileDiff, compute_hunks, split_lines};
    use crate::draft::Drafts;
    use crate::git::{Source, Status};
    use crate::review::Review;
    use crate::ui::Mode;
    use std::path::PathBuf;

    /// One file, a.rs, with one hunk: "a", "-b", "+c", "d", shown unified with
    /// three-digit line numbers, so the code starts at column 12.
    pub(in crate::ui::tui) fn test_app() -> App {
        let old = "a\nb\nd\n";
        let new = "a\nc\nd\n";
        let o = split_lines(old);
        let n = split_lines(new);
        let f = FileDiff {
            path: "a.rs".into(),
            old_path: None,
            status: Status::Modified,
            mode: crate::git::Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        };
        let r = Review::new(vec![f], false, Source::Worktree);
        App {
            repo: PathBuf::new(),
            r,
            mode: Mode::Manual,
            state: State::Normal,
            scroll: 0,
            hscroll_left: 0,
            hscroll_right: 0,
            split_ratio: 0.5,
            flash: None,
            hl_rx: crate::ui::HlReceiver::empty(),
            update_rx: None,
            result: None,
            quit: false,
            main_area: Rect::new(0, 2, 80, 10),
            list_area: Rect::default(),
            list_inner: Rect::default(),
            visible: vec![
                (0, Some(0), (Some(0), Some(0))),
                (0, Some(0), (Some(1), Some(1))),
                (0, Some(0), (Some(2), Some(2))),
                (0, Some(0), (Some(3), Some(3))),
            ],
            list_top: 0,
            drafts: Drafts::off(),
            rows_cache: Vec::new(),
            rows_key: None,
            line_drag: None,
            search: crate::search::Search::default(),
            rail: crate::rail::Rail::default(),
            rail_rows: std::sync::Arc::default(),
            inbox: None,
            pending_inbox_reload: false,
            pending_inbox_hook: false,
        }
    }

    #[test]
    fn clicking_code_highlights_the_identifier_and_missing_it_stops() {
        let mut app = test_app();
        // Row 2 is "+c"; its code starts at column 12.
        app.mouse(MouseEventKind::Down(MouseButton::Left), 12, 4, false);
        assert_eq!(app.r.highlight_in(0), Some("c"));
        // Row 0 is "a".
        app.mouse(MouseEventKind::Down(MouseButton::Left), 12, 2, false);
        assert_eq!(app.r.highlight_in(0), Some("a"));
        // Past the end of the line: no identifier, so no highlight.
        app.mouse(MouseEventKind::Down(MouseButton::Left), 40, 2, false);
        assert_eq!(app.r.highlight, None);
        // Clicking the line numbers picks a line and leaves the highlight alone.
        app.r.set_highlight(0, Some("a".into()));
        app.mouse(MouseEventKind::Down(MouseButton::Left), 2, 2, false);
        assert_eq!(app.r.highlight_in(0), Some("a"));
    }

    #[test]
    fn esc_stops_highlighting() {
        let mut app = test_app();
        app.r.set_highlight(0, Some("a".into()));
        app.run(Command::ClearHighlight);
        assert_eq!(app.r.highlight, None);
        assert_eq!(
            crate::ui::keys::command(Key::Esc, false, false),
            Some(Command::ClearHighlight)
        );
    }

    #[test]
    fn tui_gutter_drag_selects_down_and_up() {
        let mut app = test_app();
        // Press on line 1 (row 1 of main_area -> y = 3) in the gutter (x = 2).
        app.mouse(MouseEventKind::Down(MouseButton::Left), 2, 3, false);
        assert_eq!(app.r.lines.map(|l| l.range()), Some((1, 1)));
        assert!(app.line_drag.is_some());

        // Drag down to line 3 (y = 5), even after drifting right into code (x = 25).
        app.mouse(MouseEventKind::Drag(MouseButton::Left), 25, 5, false);
        assert_eq!(app.r.lines.map(|l| l.range()), Some((1, 3)));

        // Drag back up past the anchor to line 0 (y = 2).
        app.mouse(MouseEventKind::Drag(MouseButton::Left), 25, 2, false);
        assert_eq!(app.r.lines.map(|l| l.range()), Some((0, 1)));

        // Release ends the drag; subsequent drags do not change selection.
        app.mouse(MouseEventKind::Up(MouseButton::Left), 25, 2, false);
        assert!(app.line_drag.is_none());
        app.mouse(MouseEventKind::Drag(MouseButton::Left), 25, 5, false);
        assert_eq!(app.r.lines.map(|l| l.range()), Some((0, 1)));
    }

    #[test]
    fn tui_suggest_edit_saves_on_ctrl_d_and_discards_on_esc() {
        let mut app = test_app();
        // Open suggest edit on hunk 0: prefilled with "a\nc\nd".
        let k = |code, modifiers| KeyEvent::new(code, modifiers);
        app.handle(Event::Key(k(KeyCode::Char('E'), KeyModifiers::NONE)));
        assert!(matches!(app.state, State::SuggestEdit(_)));

        // Typing then pressing Esc cancels without storing a suggestion.
        app.handle(Event::Key(k(KeyCode::Char('X'), KeyModifiers::NONE)));
        app.handle(Event::Key(k(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(matches!(app.state, State::Normal));
        assert!(app.r.files[0].hunks[0].suggestions.is_empty());

        // Reopen, edit last line, and save with Ctrl+D.
        app.handle(Event::Key(k(KeyCode::Char('E'), KeyModifiers::NONE)));
        app.handle(Event::Key(k(KeyCode::Char('!'), KeyModifiers::NONE)));
        app.handle(Event::Key(k(KeyCode::Char('d'), KeyModifiers::CONTROL)));
        assert!(matches!(app.state, State::Normal));
        assert_eq!(app.r.files[0].hunks[0].suggestions.len(), 1);
        let diff = crate::diff::format_suggested_diff(
            &app.r.files[0].hunks[0],
            &app.r.files[0].hunks[0].suggestions[0],
        );
        assert!(diff.contains("+d!"), "{diff}");
    }

    #[test]
    fn click_after_empty_diff_and_stale_visible_does_not_panic() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = test_app();
        let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
        term.draw(|f| app.diff_view(f, Rect::new(0, 2, 80, 10)))
            .unwrap();
        assert!(!app.visible.is_empty());

        // Transitioning to an empty file list clears `visible`.
        app.r.files.clear();
        term.draw(|f| app.diff_view(f, Rect::new(0, 2, 80, 10)))
            .unwrap();
        assert!(app.visible.is_empty());

        // Even if `visible` somehow retains stale out-of-bounds indices, clicking
        // the gutter or code pane must not panic.
        app.visible.push((0, Some(0), (Some(0), Some(0))));
        app.mouse(MouseEventKind::Down(MouseButton::Left), 2, 2, false);
        app.mouse(MouseEventKind::Down(MouseButton::Left), 12, 2, false);

        // `load_empty_inbox` also clears stale `visible` and `line_drag`.
        let mut app2 = test_app();
        app2.line_drag = Some((0, 0, false));
        app2.load_empty_inbox();
        assert!(app2.visible.is_empty());
        assert!(app2.line_drag.is_none());
    }

    #[test]
    fn mouse_wheel_does_not_scroll_diff_while_modal_open() {
        let mut app = test_app();
        app.scroll = 5;
        app.hscroll_left = 4;
        app.hscroll_right = 4;

        app.state = State::Help;
        app.mouse(MouseEventKind::ScrollDown, 10, 3, false);
        app.mouse(MouseEventKind::ScrollUp, 10, 3, false);
        app.mouse(MouseEventKind::ScrollRight, 10, 3, false);
        app.mouse(MouseEventKind::ScrollLeft, 10, 3, false);
        assert_eq!(app.scroll, 5);
        assert_eq!(app.hscroll_left, 4);
        assert_eq!(app.hscroll_right, 4);

        // State::Agent routes vertical wheel events to the modal, not the diff.
        app.state = State::Agent(0);
        app.mouse(MouseEventKind::ScrollDown, 10, 3, false);
        assert!(matches!(app.state, State::Agent(3)));
        assert_eq!(app.scroll, 5);
        app.mouse(MouseEventKind::ScrollUp, 10, 3, false);
        assert!(matches!(app.state, State::Agent(0)));
        assert_eq!(app.scroll, 5);
    }

    #[test]
    fn code_hit_accounts_for_wide_and_combining_unicode_chars() {
        let old = "a\n";
        let new = "あいう foo\ne\u{0301} bar\n";
        let o = split_lines(old);
        let n = split_lines(new);
        let f = FileDiff {
            path: "u.rs".into(),
            old_path: None,
            status: Status::Modified,
            mode: crate::git::Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: old.into(),
            new_bytes: new.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        };
        let mut app = test_app();
        app.r = Review::new(vec![f], false, Source::Worktree);
        // Line 1 is "+あいう foo" (del "a" is 0, add "あいう foo" is 1, add "é bar" is 2).
        app.visible = vec![
            (0, Some(0), (Some(0), Some(0))),
            (0, Some(0), (Some(1), Some(1))),
            (0, Some(0), (Some(2), Some(2))),
        ];
        // Unified 3-digit gutter: code starts at col 12.
        // "あいう " takes 2+2+2+1 = 7 display cells, so "foo" starts at col 12 + 7 = 19.
        app.mouse(MouseEventKind::Down(MouseButton::Left), 19, 3, false);
        assert_eq!(app.r.highlight_in(0), Some("foo"));

        // "e\u{0301} " takes 1+0+1 = 2 display cells, so "bar" starts at col 12 + 2 = 14.
        app.mouse(MouseEventKind::Down(MouseButton::Left), 14, 4, false);
        assert_eq!(app.r.highlight_in(0), Some("bar"));
    }

    #[test]
    fn inbox_key_clamps_out_of_bounds_selection() {
        let mut app = test_app();
        let mut inbox = crate::inbox::Inbox::open(false);
        inbox.items = (0..3)
            .map(|i| crate::inbox::InboxItem {
                id: format!("s{i}"),
                short_id: format!("s{i}"),
                repo_name: format!("repo-{i}"),
                repo_root: PathBuf::from("."),
                repos: vec![PathBuf::from(".")],
                agent: "claude".into(),
                summary: String::new(),
                files: 1,
                pending_hunks: 1,
                high_flags: 0,
                waiting_hook: false,
                updated_at: 0,
            })
            .collect();
        app.inbox = Some(inbox);
        // Out-of-bounds selection (4 >= 3): clamping puts it at 2, then k/Up moves to 1.
        app.state = State::Inbox(4);
        app.handle(Event::Key(KeyEvent::new(
            KeyCode::Char('k'),
            KeyModifiers::NONE,
        )));
        assert!(matches!(app.state, State::Inbox(1)));
    }

    #[test]
    fn horizontal_mouse_scroll_in_split_mode_checks_one_sided_files() {
        let mut app = test_app();
        // File 0: two-sided split file; File 1: purely added one-sided file.
        let added = "line1\nline2\n";
        let o = Vec::new();
        let n = split_lines(added);
        app.r.files.push(FileDiff {
            path: "new.rs".into(),
            old_path: None,
            status: Status::Untracked,
            mode: crate::git::Mode::Regular,
            binary: false,
            new_exists: true,
            old_bytes: Vec::new(),
            new_bytes: added.into(),
            hunks: compute_hunks(&o, &n),
            hl: None,
            file_mode: None,
            old_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
            old: o,
            new: n,
        });
        app.r.split = true;
        app.main_area = Rect::new(0, 0, 80, 10);
        // Row 0 belongs to split file 0, row 1 belongs to one-sided file 1.
        app.visible = vec![
            (0, Some(0), (Some(0), Some(0))),
            (1, Some(0), (None, Some(0))),
        ];

        // Scrolling on the right half over the split file updates only `hscroll_right`.
        app.mouse(MouseEventKind::ScrollRight, 60, 0, false);
        assert_eq!(app.hscroll_left, 0);
        assert_eq!(app.hscroll_right, 4);

        // Scrolling on the right half over the one-sided file updates both `hscroll_left`
        // (used by `render_dline`) and `hscroll_right`.
        app.mouse(MouseEventKind::ScrollRight, 60, 1, false);
        assert_eq!(app.hscroll_left, 4);
        assert_eq!(app.hscroll_right, 8);
    }

    #[test]
    fn ctrl_s_submit_trims_trailing_whitespace_on_input() {
        let mut app = test_app();
        app.open_input(Target::General);
        let State::Input(inp) = &mut app.state else {
            panic!("expected State::Input");
        };
        inp.buf = "needs fix  \n ".chars().collect();
        inp.cur = inp.buf.len();

        app.handle(Event::Key(KeyEvent::new(
            KeyCode::Char('s'),
            KeyModifiers::CONTROL,
        )));
        assert!(matches!(app.state, State::Normal));
        assert_eq!(app.r.general, "needs fix");
    }

    #[test]
    fn modal_text_inputs_ignore_alt_char() {
        use crate::nav::PeekPicker;
        use crate::review::SuggestTarget;

        let mut app = test_app();
        let alt_x = Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT));

        app.open_input(Target::General);
        app.handle(alt_x.clone());
        let State::Input(inp) = &app.state else {
            panic!("expected State::Input");
        };
        assert!(inp.buf.is_empty(), "Input accepted Alt+x: {:?}", inp.buf);

        app.state = State::SuggestEdit(SuggestEditor::new(SuggestTarget {
            fi: 0,
            hi: 0,
            range: Some((0, 0)),
            original: "a".into(),
            prefill: "a".into(),
            existing: None,
        }));
        app.handle(alt_x.clone());
        let State::SuggestEdit(ed) = &app.state else {
            panic!("expected State::SuggestEdit");
        };
        assert_eq!(ed.text(), "a", "SuggestEdit accepted Alt+x");

        app.state = State::QuickOpen(QuickOpen::new(&app.r.files));
        app.handle(alt_x.clone());
        let State::QuickOpen(qo) = &app.state else {
            panic!("expected State::QuickOpen");
        };
        assert!(qo.query.is_empty(), "QuickOpen accepted Alt+x");

        app.state = State::CommandPalette(CommandPalette::new(false, ""));
        app.handle(alt_x.clone());
        let State::CommandPalette(cp) = &app.state else {
            panic!("expected State::CommandPalette");
        };
        assert!(cp.query.is_empty(), "CommandPalette accepted Alt+x");

        app.state = State::FilterPath;
        app.handle(alt_x.clone());
        assert!(
            app.rail.filter.path_query.is_empty(),
            "FilterPath accepted Alt+x"
        );

        app.state = State::Search;
        app.handle(alt_x.clone());
        assert!(app.search.query.is_empty(), "Search accepted Alt+x");

        app.state = State::Peek(Peek::Pick(PeekPicker {
            candidates: vec!["alpha".into()],
            ..Default::default()
        }));
        app.handle(alt_x);
        let State::Peek(Peek::Pick(picker)) = &app.state else {
            panic!("expected State::Peek(Pick)");
        };
        assert!(picker.query.is_empty(), "PeekPicker accepted Alt+x");
    }
}
