// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing everything around the diff: the top and bottom bars, the file list,
//! and the help and agent-message boxes over the review.

use super::theme::{fg, pal, severity_color, status_color, tone_color};
use super::{App, CommandPalette, Input, QuickOpen, State, SuggestEditor, Target, cells};
use crate::brief;
use crate::diff::Decision;
use crate::nav::{Peek, PeekHit, PeekPicker, PeekResult, PeekTab};
use crate::ui::keys::{self, Command, HELP, Where};
use crate::ui::{Mode, REG};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Padding, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

impl App {
    pub(super) fn draw(&mut self, f: &mut Frame) {
        // Room for two columns of code next to the file list.
        self.r.fit_layout(f.area().width >= 170);
        let area = f.area();
        let asked = brief::prompt_line(&self.r, area.width.saturating_sub(12) as usize);
        let [top, mid, bottom] = Layout::vertical([
            Constraint::Length(if asked.is_some() { 2 } else { 1 }),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .areas(area);
        let [top, ask_row] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(top);
        self.top_bar(f, top);
        if let Some(p) = asked {
            f.buffer_mut()
                .set_style(ask_row, Style::new().bg(pal::PANEL));
            f.render_widget(
                Line::from(vec![
                    Span::styled(" Asked: ", fg(pal::ACCENT)),
                    Span::styled(p, fg(pal::TEXT)),
                ]),
                ask_row,
            );
        }
        let longest = self
            .r
            .files
            .iter()
            .map(|f| f.path.width())
            .max()
            .unwrap_or(0);
        let list_w = cells(longest)
            .saturating_add(10)
            .min(area.width / 3)
            .min(48);
        if area.width >= 90
            && (self.r.files.len() > 1 || self.rail.filter.is_active() || self.rail.tree)
        {
            let [list, main] =
                Layout::horizontal([Constraint::Length(list_w), Constraint::Min(1)]).areas(mid);
            self.file_list(f, list);
            self.list_area = list;
            self.diff_view(f, main);
        } else {
            self.list_area = Rect::default();
            self.list_inner = Rect::default();
            self.diff_view(f, mid);
        }
        self.bottom_bar(f, bottom);
        if matches!(self.state, State::Help) {
            help(f, area);
        }
        if let State::Agent(scroll) = &mut self.state {
            let sections = brief::sections(&self.r);
            turn_box(f, area, &brief::glance(&self.r), &sections, scroll);
        }
        if let State::QuickOpen(qo) = &self.state {
            quick_open_box(f, area, qo);
        }
        if let State::CommandPalette(cp) = &self.state {
            command_palette_box(f, area, cp);
        }
        if let State::Peek(peek) = &self.state {
            peek_box(f, area, peek);
        }
        if let State::SuggestEdit(ed) = &mut self.state {
            suggest_box(f, area, ed);
        }
        if let State::Inbox(sel) = self.state
            && let Some(inbox) = &self.inbox
        {
            inbox_box(f, area, inbox, sel);
        }
    }

    fn top_bar(&self, f: &mut Frame, area: Rect) {
        let c = self.r.counts();
        let name = self.repo.file_name().unwrap_or_default().to_string_lossy();
        let mut spans = Vec::new();
        if let Some(inbox) = &self.inbox {
            spans.push(Span::styled(
                format!(" Inbox ({}) [I] ", inbox.items.len()),
                Style::new()
                    .fg(Color::Black)
                    .bg(pal::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        spans.extend([
            Span::styled(
                format!(" {name} "),
                Style::new().fg(pal::TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if self.r.source.read_only() {
                    format!("{} · feedback only ", self.r.source.describe())
                } else {
                    String::new()
                },
                fg(pal::ACCENT),
            ),
            Span::styled(format!(" {} hunks", c.total), fg(pal::DIM)),
        ]);
        spans.extend(super::render::stat_spans(self.r.line_stats()));
        for (n, label, col) in [
            (c.approve, "approved", pal::GREEN),
            (c.reject, "rejected", pal::RED),
            (c.comment, "commented", pal::AMBER),
            (c.ask, "asked", pal::VIOLET),
            (c.pending, "pending", pal::DIM),
        ] {
            if n > 0 {
                spans.push(Span::styled(format!(" · {n} {label}"), fg(col)));
            }
        }
        if let Some(reg) = REG.get().filter(|r| !r.warnings.is_empty()) {
            spans.push(Span::styled(
                format!(
                    " · {} highlight warning(s), see `approbo langs`",
                    reg.warnings.len()
                ),
                fg(pal::AMBER),
            ));
        }
        if let Some((tone, h)) = brief::headline(&self.r) {
            spans.push(Span::styled(format!(" · {h}"), fg(tone_color(tone))));
        }
        let unaddressed = self.r.linked.unaddressed.len();
        if unaddressed > 0 {
            spans.push(Span::styled(
                format!(" · {unaddressed} of your notes not addressed"),
                fg(pal::AMBER),
            ));
        }
        if let Some(s) = &self.r.session {
            spans.push(Span::styled(format!(" · session {s}"), fg(pal::ACCENT)));
        }
        if self.r.wants_commit() {
            spans.push(Span::styled(
                format!(
                    " · {}",
                    keys::with_key("commit on submit", Command::ToggleCommit).replace("  (", " (")
                ),
                fg(pal::GREEN),
            ));
        }
        if brief::has_sections(&self.r) {
            let turn = match keys::key(Command::AgentMessage) {
                Some(k) => format!(" · {k}: the turn"),
                None => " · the turn: open it from the palette".to_owned(),
            };
            spans.push(Span::styled(turn, fg(pal::ACCENT)));
        }
        let what = match (self.mode, self.r.will_send()) {
            (Mode::Hook, true) => "send feedback",
            (Mode::Hook, false) => "let agent finish",
            (Mode::Session, true) => "send to agent",
            (Mode::Session, false) | (Mode::Manual, _) => "submit",
        };
        let submit = match keys::key(Command::AskSubmit).or_else(|| keys::key(Command::Submit)) {
            Some(k) => format!(" {k} {what} "),
            None => format!(" {what} "),
        };
        f.buffer_mut().set_style(area, Style::new().bg(pal::PANEL));
        f.render_widget(Line::from(spans), area);
        f.render_widget(
            Line::from(Span::styled(
                submit,
                Style::new().fg(Color::Black).bg(pal::ACCENT),
            ))
            .right_aligned(),
            area,
        );
    }

    fn file_list(&mut self, f: &mut Frame, area: Rect) {
        let block = Block::new()
            .borders(Borders::RIGHT)
            .border_style(fg(pal::SEL));
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height == 0 {
            self.list_inner = Rect::default();
            return;
        }
        let [header_area, list_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        self.list_inner = list_area;

        let (rows, shown) = self.rail.rows(&self.r);

        // Header line: count, tree badge, and active filter badges
        let mut hdr = vec![Span::styled(
            if self.rail.filter.is_active() {
                format!(" Files {shown}/{}", self.r.files.len())
            } else {
                format!(" Files ({})", self.r.files.len())
            },
            Style::new().fg(pal::TEXT).add_modifier(Modifier::BOLD),
        )];
        if self.rail.tree {
            hdr.push(Span::styled(" [Tree]", fg(pal::ACCENT)));
        }
        if self.rail.filter.undecided_only {
            hdr.push(Span::styled(" [U]", fg(pal::AMBER)));
        }
        if self.rail.filter.flagged_only {
            hdr.push(Span::styled(" [F]", fg(pal::RED)));
        }
        if !self.rail.filter.path_query.trim().is_empty() {
            hdr.push(Span::styled(
                format!(" [{}]", self.rail.filter.path_query.trim()),
                fg(pal::TEAL),
            ));
        }
        f.buffer_mut()
            .set_style(header_area, Style::new().bg(pal::PANEL));
        f.render_widget(Line::from(hdr), header_area);

        let cur = self.r.cur_file();
        let cur_row = cur.and_then(|c| {
            rows.iter()
                .position(|r| matches!(r, crate::rail::RailRow::File { fi, .. } if *fi == c))
        });
        let h = list_area.height as usize;
        if let Some(cr) = cur_row {
            if cr < self.list_top {
                self.list_top = cr;
            } else if h > 0 && cr >= self.list_top + h {
                self.list_top = cr + 1 - h;
            }
        }
        if self.list_top >= rows.len() {
            self.list_top = 0;
        }
        if rows.is_empty() && h > 0 {
            f.render_widget(
                Line::from(Span::styled(" (no matching files)", fg(pal::DIM))),
                list_area,
            );
            self.rail_rows = rows;
            return;
        }

        for (row, entry) in rows.iter().skip(self.list_top).take(h).enumerate() {
            let rect = Rect {
                y: list_area.y.saturating_add(cells(row)),
                height: 1,
                ..list_area
            };
            match entry {
                crate::rail::RailRow::Dir {
                    label,
                    depth,
                    collapsed,
                    decided,
                    total,
                    has_reject,
                    has_risk,
                    ..
                } => {
                    let indent = "  ".repeat(*depth);
                    let chev = if *collapsed { "▸ " } else { "▾ " };
                    let prog = format!(" {decided}/{total}");
                    let prog_col = if *has_reject {
                        pal::RED
                    } else if *decided == *total && *total > 0 {
                        pal::GREEN
                    } else {
                        pal::DIM
                    };
                    let lead_w = indent.width() + 2 + usize::from(*has_risk) * 2;
                    let room = (list_area.width as usize).saturating_sub(lead_w + prog.width() + 1);
                    let mut spans = vec![Span::raw(indent)];
                    if *has_risk {
                        spans.push(Span::styled(
                            "! ",
                            fg(pal::AMBER).add_modifier(Modifier::BOLD),
                        ));
                    }
                    spans.push(Span::styled(chev, fg(pal::DIM)));
                    spans.push(Span::styled(
                        format!("{}/", truncate_left(label, room)),
                        Style::new().fg(pal::ACCENT),
                    ));
                    f.render_widget(Line::from(spans), rect);
                    f.render_widget(
                        Line::from(Span::styled(prog, fg(prog_col))).right_aligned(),
                        rect,
                    );
                }
                crate::rail::RailRow::File { fi, depth } => {
                    let fi = *fi;
                    let file = &self.r.files[fi];
                    let decided = file
                        .hunks
                        .iter()
                        .filter(|h| h.decision != Decision::Pending)
                        .count();
                    let total = file.hunks.len();
                    let prog_col = if file.hunks.iter().any(|h| h.decision == Decision::Reject) {
                        pal::RED
                    } else if decided == total {
                        pal::GREEN
                    } else {
                        pal::DIM
                    };
                    let prog = format!(" {decided}/{total}");
                    let ins = self.r.insight.get(fi);
                    let (mark, mark_col) = match ins.and_then(|i| i.max()) {
                        Some(s) => ("!", severity_color(s)),
                        None => (" ", pal::DIM),
                    };
                    let path_col = if ins.is_some_and(|i| i.noise) {
                        pal::DIM
                    } else {
                        pal::TEXT
                    };
                    if cur == Some(fi) {
                        f.buffer_mut().set_style(rect, Style::new().bg(pal::SEL));
                    }
                    let indent = if self.rail.tree {
                        "  ".repeat(*depth)
                    } else {
                        String::new()
                    };
                    let display_name = if self.rail.tree {
                        file.path.rsplit('/').next().unwrap_or(&file.path)
                    } else {
                        &file.path
                    };
                    let room = (list_area.width as usize)
                        .saturating_sub(4 + indent.width() + prog.width());
                    f.render_widget(
                        Line::from(vec![
                            Span::raw(indent),
                            Span::styled(mark, fg(mark_col).add_modifier(Modifier::BOLD)),
                            Span::styled(
                                format!("{} ", file.status.letter()),
                                fg(status_color(file.status)),
                            ),
                            Span::styled(truncate_left(display_name, room), fg(path_col)),
                        ]),
                        rect,
                    );
                    f.render_widget(
                        Line::from(Span::styled(prog, fg(prog_col))).right_aligned(),
                        rect,
                    );
                }
            }
        }
        self.rail_rows = rows;
    }

    fn bottom_bar(&self, f: &mut Frame, area: Rect) {
        let [status, keys] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
        f.buffer_mut().set_style(area, Style::new().bg(pal::PANEL));
        match &self.state {
            State::Input(inp) => {
                self.text_box(f, status, inp);
                let reasons = if inp.target.takes_reason() && !self.r.cfg.reasons.is_empty() {
                    " · Ctrl+R saved reasons"
                } else {
                    ""
                };
                f.render_widget(
                    hint(&format!(
                        " Enter save · Esc cancel · Alt+Enter newline · Ctrl+O open in $EDITOR{reasons}"
                    )),
                    keys,
                );
            }
            State::Search => {
                self.search_bar(f, status);
                f.render_widget(
                    hint(" Enter jump · ↑↓/Ctrl+N/P next/prev · Alt+C case · Alt+W word · Alt+R regex · Esc close"),
                    keys,
                );
            }
            State::FilterPath => {
                query_row(
                    f,
                    status,
                    " Filter path/glob: ",
                    &self.rail.filter.path_query,
                );
                f.render_widget(
                    hint(" Enter apply · Esc clear · supports substrings and globs (e.g. *.rs, src/**)"),
                    keys,
                );
            }
            State::ConfirmQuit => {
                let what = if self.mode == Mode::Hook {
                    "let the agent finish"
                } else {
                    "quit"
                };
                let q = format!(" Discard your review and {what}? Nothing will be applied. (y/N)");
                f.render_widget(question(q, pal::AMBER), status);
            }
            State::ConfirmSubmit => {
                f.render_widget(question(self.submit_question(), pal::ACCENT), status);
            }
            State::SuggestEdit(_) => {
                f.render_widget(self.status_line(), status);
                f.render_widget(
                    hint(" Ctrl+D / F2 save diff · Ctrl+O $EDITOR · Ctrl+R reset · Esc cancel"),
                    keys,
                );
            }
            State::Normal
            | State::Help
            | State::Agent(_)
            | State::QuickOpen(_)
            | State::CommandPalette(_)
            | State::Peek(_)
            | State::Inbox(_) => {
                f.render_widget(self.status_line(), status);
                f.render_widget(self.key_line(), keys);
            }
        }
    }

    /// The text box being typed in, after its prompt, with the cursor in it.
    fn text_box(&self, f: &mut Frame, area: Rect, inp: &Input) {
        let prompt = self.prompt(inp.target);
        let pw = cells(prompt.width()).saturating_add(1);
        // Newlines show as ↵; scroll sideways to keep the cursor in view. All of
        // it is measured in terminal cells, as wide characters take two.
        let shown: Vec<char> = inp
            .buf
            .iter()
            .map(|&c| if c == '\n' { '↵' } else { c })
            .collect();
        let cw = |c: &char| c.width().unwrap_or(0);
        let room = area.width.saturating_sub(pw.saturating_add(1)).max(1) as usize;
        let mut start = inp.cur;
        let mut before = 0;
        while start > 0 && before + cw(&shown[start - 1]) <= room {
            start -= 1;
            before += cw(&shown[start]);
        }
        let mut used = 0;
        let text: String = shown[start..]
            .iter()
            .take_while(|c| {
                used += cw(c);
                used <= room
            })
            .collect();
        f.render_widget(
            Line::from(vec![
                Span::styled(
                    format!(" {prompt}"),
                    Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(text, fg(pal::TEXT)),
            ]),
            area,
        );
        if area.width > 0 {
            f.set_cursor_position(Position {
                x: area
                    .x
                    .saturating_add(pw)
                    .saturating_add(cells(before))
                    .min(area.right().saturating_sub(1)),
                y: area.y,
            });
        }
    }

    fn submit_question(&self) -> String {
        let what = match (self.mode, self.r.will_send()) {
            (Mode::Hook, true) => "apply it and send the feedback to the agent",
            (Mode::Hook, false) => "apply it and let the agent finish",
            (Mode::Session, true) => "apply it and send the feedback to the agent's session",
            (Mode::Session, false) | (Mode::Manual, _) => "apply it",
        };
        let what = if self.r.wants_commit() {
            format!("{what}, asking it to commit the work")
        } else {
            what.to_string()
        };
        let pending = self.r.counts().pending;
        let pending = if pending > 0 {
            format!(" ({pending} hunks still pending stay as they are)")
        } else {
            String::new()
        };
        format!(" Submit your review: {what}?{pending} (y/N)")
    }

    /// The in-diff search bar (`/` or `Ctrl+F`) with Aa / \b / .* mode badges and match count.
    fn search_bar(&self, f: &mut Frame, area: Rect) {
        let badge = |label: &'static str, on: bool| {
            if on {
                Span::styled(
                    format!(" {label} "),
                    Style::new().fg(Color::Black).bg(pal::ACCENT),
                )
            } else {
                Span::styled(format!(" {label} "), fg(pal::DIM))
            }
        };
        let mut right = vec![
            badge("Aa", self.search.opts.case_sensitive),
            Span::raw(" "),
            badge("\\b", self.search.opts.whole_word),
            Span::raw(" "),
            badge(".*", self.search.opts.regex),
            Span::raw("  "),
        ];
        if let Some(err) = self.search.error() {
            right.push(Span::styled(format!("regex error: {err} "), fg(pal::RED)));
        } else if !self.search.query.is_empty() {
            let n = self.search.matches().len();
            if n == 0 {
                right.push(Span::styled("no matches ", fg(pal::RED)));
            } else {
                right.push(Span::styled(
                    format!("{}/{n} ", self.search.current() + 1),
                    fg(pal::ACCENT),
                ));
            }
        }
        let right_line = Line::from(right);
        let right_w = cells(right_line.width());
        let query_area = if area.width > right_w.saturating_add(8) {
            Rect {
                width: area.width - right_w,
                ..area
            }
        } else {
            area
        };
        query_row(f, query_area, " / ", &self.search.query);
        f.render_widget(right_line.right_aligned(), area);
    }

    /// A message, else active search summary, else the general message to the agent.
    fn status_line(&self) -> Line<'static> {
        if let Some((msg, col)) = &self.flash {
            Line::from(Span::styled(format!(" {msg}"), fg(*col)))
        } else if self.search.is_active() && !self.search.query.is_empty() {
            let n = self.search.matches().len();
            let count = if let Some(err) = self.search.error() {
                format!("regex error: {err}")
            } else if n == 0 {
                "no matches".into()
            } else {
                let edit = keys::key(Command::Search)
                    .map(|k| format!(" · {k} edit"))
                    .unwrap_or_default();
                format!(
                    "{}/{n} (N next{edit} · Esc clear)",
                    self.search.current() + 1,
                )
            };
            Line::from(vec![
                Span::styled(" Search: ", fg(pal::ACCENT)),
                Span::styled(self.search.query.clone(), fg(pal::TEXT)),
                Span::styled(format!("  · {count}"), fg(pal::DIM)),
            ])
        } else if self.r.rules.iter().any(|r| !r.trim().is_empty()) {
            let rules: Vec<&str> = self
                .r
                .rules
                .iter()
                .map(|r| r.trim())
                .filter(|r| !r.is_empty())
                .collect();
            Line::from(vec![
                Span::styled(
                    format!(" Rules for {} (! edits): ", self.r.cfg.rules_file),
                    fg(pal::VIOLET),
                ),
                Span::styled(rules.join(" · "), fg(pal::TEXT)),
            ])
        } else if !self.r.general.is_empty() {
            Line::from(vec![
                Span::styled(" Message to agent: ", fg(pal::ACCENT)),
                Span::styled(self.r.general.replace('\n', " ↵ "), fg(pal::TEXT)),
            ])
        } else {
            match keys::key(Command::GeneralNote) {
                Some(k) => hint(&format!(
                    " {k}: write a general message to the agent (optional)"
                )),
                None => Line::default(),
            }
        }
    }

    /// The keys that work now: line mode's, or the usual ones.
    fn key_line(&self) -> Line<'static> {
        let Some(l) = self.r.lines else {
            return hint(&normal_hint());
        };
        let (a, b) = l.range();
        let Some(what) = self
            .r
            .files
            .get(l.fi)
            .and_then(|f| f.hunks.get(l.hi))
            .map(|h| h.lines_label(a, b))
        else {
            return hint(&normal_hint());
        };
        Line::from(vec![
            Span::styled(
                format!(" Lines {what} "),
                Style::new().fg(Color::Black).bg(pal::ACCENT),
            ),
            Span::styled(line_mode_hint(), fg(pal::DIM)),
        ])
    }

    pub(super) fn prompt(&self, t: Target) -> String {
        match t {
            Target::General => "Message to the agent: ".into(),
            Target::Rules => format!("Rules for {}, one per line: ", self.r.cfg.rules_file),
            Target::File(fi) => match self.r.files.get(fi).and_then(|f| f.file_mode) {
                Some(Decision::Reject) => "Why reject the whole file? ".into(),
                _ => "Comment on the file: ".into(),
            },
            Target::Line(fi, hi, ci) => {
                if let Some(h) = self.r.files.get(fi).and_then(|f| f.hunks.get(hi))
                    && let Some(c) = h.comments.get(ci)
                {
                    format!("Comment on {}: ", h.lines_label(c.first, c.last))
                } else {
                    "Comment on lines: ".into()
                }
            }
            Target::Hunk(fi, hi) => {
                let Some(f) = self.r.files.get(fi) else {
                    return "Comment on hunk: ".into();
                };
                let Some(h) = f.hunks.get(hi) else {
                    return "Comment on hunk: ".into();
                };
                let n = if f.hunks.len() > 1 {
                    format!(" {}/{}", hi + 1, f.hunks.len())
                } else {
                    String::new()
                };
                match h.decision {
                    Decision::Reject if f.file_mode == Some(Decision::Reject) => {
                        format!("Extra detail for hunk{n} (optional): ")
                    }
                    Decision::Reject => format!("Why reject hunk{n}? "),
                    Decision::Ask => format!("Question about hunk{n}: "),
                    _ => format!("Comment on hunk{n}: "),
                }
            }
        }
    }
}

/// `" keys what"` items joined with `·`, each with the keys `[keys]` gives its
/// commands now. An item none of whose commands has a key is left out.
fn hint_items(items: &[(&[Command], &str)]) -> String {
    let parts: Vec<String> = items
        .iter()
        .filter_map(|(cmds, what)| Some(format!("{} {what}", keys::hint_keys(cmds)?)))
        .collect();
    format!(" {}", parts.join(" · "))
}

/// The hint bar outside line mode.
fn normal_hint() -> String {
    use Command as C;
    hint_items(&[
        (&[C::Next, C::Prev], "move"),
        (&[C::Search], "find"),
        (&[C::QuickOpen], "jump"),
        (
            &[
                C::Decide(Decision::Approve),
                C::Decide(Decision::Reject),
                C::Decide(Decision::Comment),
                C::Decide(Decision::Ask),
            ],
            "decide",
        ),
        (&[C::SplitHunk], "split"),
        (&[C::SuggestEdit], "suggest"),
        (&[C::Help], "help"),
        (&[C::AskSubmit], "submit"),
    ])
}

/// The hint bar in line mode. Line mode's own keys can't be rebound; deciding and
/// suggesting use the usual keys.
fn line_mode_hint() -> String {
    use Command as C;
    let decide = keys::hint_keys(&[
        C::Decide(Decision::Approve),
        C::Decide(Decision::Reject),
        C::Clear,
    ]);
    let suggest = keys::hint_keys(&[C::SuggestEdit]);
    let mut parts = vec!["j/k move".to_owned(), "J/K extend".to_owned()];
    parts.extend(decide.map(|k| format!("{k} lines")));
    parts.push("c/Enter comment".to_owned());
    parts.extend(suggest.map(|k| format!("{k} suggest")));
    parts.push("Esc done".to_owned());
    format!(" {}", parts.join(" · "))
}

fn hint(s: &str) -> Line<'static> {
    Line::from(Span::styled(s.to_owned(), fg(pal::DIM)))
}

fn question(q: String, col: Color) -> Line<'static> {
    Line::from(Span::styled(
        q,
        Style::new().fg(col).add_modifier(Modifier::BOLD),
    ))
}

/// `s` cut to its last `room` terminal cells, behind an ellipsis.
fn truncate_left(s: &str, room: usize) -> String {
    use unicode_truncate::UnicodeTruncateStr;
    if s.width() <= room {
        return s.to_owned();
    }
    let (tail, _) = s.unicode_truncate_start(room.saturating_sub(1));
    format!("…{tail}")
}

/// The turn summary in a scrollable box over the review.
fn turn_box(
    f: &mut Frame,
    area: Rect,
    glance: &[(brief::Tone, String)],
    sections: &[brief::Section],
    scroll: &mut u16,
) {
    let w = (area.width * 9 / 10).clamp(20.min(area.width), 110);
    let h = area.height.saturating_sub(4).max(3).min(area.height);
    let rect = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    let mut lines: Vec<Line> = Vec::new();
    // The state of the turn first, worst first.
    if !glance.is_empty() && !sections.is_empty() {
        let mut spans = Vec::new();
        for (i, (tone, text)) in glance.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" · ", fg(pal::DIM)));
            }
            spans.push(Span::styled(text.clone(), fg(tone_color(*tone))));
        }
        lines.push(Line::from(spans));
        lines.push(Line::from(""));
    }
    for (i, s) in sections.iter().enumerate() {
        if i > 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            s.title,
            Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD),
        )));
        for l in s.text.iter().flat_map(|t| t.lines()) {
            lines.push(Line::from(Span::styled(l.to_owned(), fg(pal::TEXT))));
        }
        for l in &s.lines {
            let mut spans = vec![Span::styled(l.text.clone(), fg(tone_color(l.tone)))];
            if let Some(m) = &l.meta {
                spans.push(Span::styled(format!("  {m}"), fg(pal::DIM)));
            }
            lines.push(Line::from(spans));
            // A failure's output, as much as fits a glance.
            if l.open
                && let Some(d) = &l.detail
            {
                let tail: Vec<_> = d.lines().rev().take(12).collect();
                for o in tail.into_iter().rev() {
                    lines.push(Line::from(Span::styled(format!("  {o}"), fg(pal::DIM))));
                }
            }
        }
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "Nothing is known about this turn.",
            fg(pal::DIM),
        )));
    }
    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    // Keep the last screenful reachable, and no further. (Borders and padding take 4
    // columns and 2 rows.)
    let wrapped = para.line_count(w.saturating_sub(4).max(1));
    let max = cells(wrapped.saturating_sub(usize::from(h.saturating_sub(2))));
    *scroll = (*scroll).min(max);
    let more = if max > 0 { " · j/k scroll" } else { "" };
    f.render_widget(Clear, rect);
    f.render_widget(
        para.scroll((*scroll, 0)).block(
            Block::bordered()
                .title(format!(" The turn (t closes{more}) "))
                .border_style(fg(pal::ACCENT))
                .padding(Padding::horizontal(1))
                .style(Style::new().bg(pal::PANEL)),
        ),
        rect,
    );
}

fn help(f: &mut Frame, area: Rect) {
    // The shortcuts, then the text box's own keys.
    const TEXT_BOX: &[(&str, &str)] = &[
        ("", ""),
        ("In a text box:", ""),
        ("Enter / Esc", "save / cancel"),
        ("Alt+Enter, Ctrl+J", "new line"),
        ("Ctrl+O", "write it in $EDITOR instead"),
        ("In suggest edit:", ""),
        ("Ctrl+D, F2 / Esc", "save diff / cancel"),
        ("Ctrl+O / Ctrl+R", "open in $EDITOR / reset to original"),
    ];
    let keys = HELP
        .iter()
        .filter(|r| r.on != Where::Gui)
        .map(|r| (crate::ui::keys::help_keys(r), r.what))
        .chain(TEXT_BOX.iter().map(|&(k, d)| (k.into(), d)));
    let lines: Vec<Line> = keys
        .map(|(k, d)| {
            Line::from(vec![
                Span::styled(
                    format!(" {k:<20}"),
                    Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(d, fg(pal::TEXT)),
            ])
        })
        .collect();
    let w = 72.min(area.width);
    let h = cells(lines.len()).saturating_add(2).min(area.height);
    let rect = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::bordered()
                .title(" approbo keys (any key closes) ")
                .border_style(fg(pal::ACCENT))
                .style(Style::new().bg(pal::PANEL)),
        ),
        rect,
    );
}

fn command_palette_box(f: &mut Frame, area: Rect, cp: &CommandPalette) {
    let w = 74.min(area.width.saturating_sub(2)).max(24).min(area.width);
    let h = 18
        .min(area.height.saturating_sub(2))
        .max(8)
        .min(area.height);
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 4,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(" Command Palette (↑↓ move · Enter run · Esc close) ")
        .border_style(fg(pal::ACCENT))
        .style(Style::new().bg(pal::PANEL));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let [input_row, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    query_row(f, input_row, " > ", &cp.query);

    let filtered = cp.matches();
    if filtered.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " No matching commands.",
                fg(pal::DIM),
            ))),
            list_area,
        );
        return;
    }
    let visible_rows = list_area.height as usize;
    let sel = cp.selected().min(filtered.len() - 1);
    let start = sel.saturating_sub(visible_rows.saturating_sub(1));
    for (row, (entry, _pos)) in filtered.iter().skip(start).take(visible_rows).enumerate() {
        let idx = start + row;
        let row_rect = Rect {
            y: list_area.y.saturating_add(cells(row)),
            height: 1,
            ..list_area
        };
        if idx == sel {
            f.buffer_mut()
                .set_style(row_rect, Style::new().bg(pal::SEL));
        }
        let shortcut = crate::ui::keys::palette_keys(entry);
        let (cat, title_room) = palette_cat_and_room(row_rect.width, entry.category, &shortcut);
        let title = truncate_left(entry.title, title_room);
        f.render_widget(
            Line::from(vec![
                Span::styled(cat, fg(pal::DIM)),
                Span::styled(title, fg(pal::TEXT)),
            ]),
            row_rect,
        );
        if !shortcut.is_empty() {
            f.render_widget(
                Line::from(Span::styled(format!("{shortcut} "), fg(pal::ACCENT))).right_aligned(),
                row_rect,
            );
        }
    }
}

fn palette_cat_and_room(row_width: u16, category: &str, shortcut: &str) -> (String, usize) {
    let max_w = row_width.saturating_sub(2) as usize;
    let key_w = shortcut.width();
    let cat = format!(" {category:<9}");
    let room = max_w.saturating_sub(cat.width() + key_w + 2);
    (cat, room)
}

fn quick_open_box(f: &mut Frame, area: Rect, qo: &QuickOpen) {
    use crate::nav::QuickItem;
    let w = 74.min(area.width.saturating_sub(2)).max(24).min(area.width);
    let h = 18
        .min(area.height.saturating_sub(2))
        .max(8)
        .min(area.height);
    let rect = placed_box(area, w, h, 4);
    f.render_widget(Clear, rect);
    let title = if qo.symbols() {
        " Quick Open: @symbol (↑↓ move · Enter jump · Esc close) "
    } else {
        " Quick Open: file or @symbol (↑↓ move · Enter jump · Esc close) "
    };
    let block = Block::bordered()
        .title(title)
        .border_style(fg(pal::ACCENT))
        .style(Style::new().bg(pal::PANEL));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let [input_row, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    query_row(f, input_row, " > ", &qo.query);

    let filtered = qo.matches();
    if filtered.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " No matching files or symbols in this diff.",
                fg(pal::DIM),
            ))),
            list_area,
        );
        return;
    }
    let sel = qo.selected().min(filtered.len() - 1);
    let max_w = list_area.width.saturating_sub(2) as usize;
    selectable_rows(f, list_area, &filtered, sel, |(item, _)| match item {
        QuickItem::File {
            path,
            added,
            removed,
            ..
        } => {
            let stats = format!(" +{added} -{removed}");
            let room = max_w.saturating_sub(stats.width());
            Line::from(vec![
                Span::styled(format!(" {}", truncate_left(path, room)), fg(pal::TEXT)),
                Span::styled(format!(" +{added}"), fg(pal::GREEN)),
                Span::styled(format!(" -{removed}"), fg(pal::RED)),
            ])
        }
        QuickItem::Symbol {
            name,
            kind,
            path,
            line_no,
            ..
        } => {
            let loc = match line_no {
                Some(n) => format!(" {path}:{n}"),
                None => format!(" {path}"),
            };
            let kind_col = format!(" {kind:<6} ");
            let used = kind_col.width() + name.width() + 1;
            Line::from(vec![
                Span::styled(kind_col, fg(pal::ACCENT)),
                Span::styled(
                    name.as_str(),
                    Style::new().fg(pal::TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_left(&loc, max_w.saturating_sub(used)),
                    fg(pal::DIM),
                ),
            ])
        }
    });
}

/// The text typed into a box, after `prompt`, scrolled horizontally in display
/// cells so the tail stays visible and the cursor sits right after it.
fn query_row(f: &mut Frame, row: Rect, prompt: &'static str, query: &str) {
    if row.width == 0 {
        return;
    }
    let pw = prompt.width();
    let room = usize::from(row.width).saturating_sub(pw + 1);
    let mut start = query.len();
    let mut used = 0usize;
    for (idx, ch) in query.char_indices().rev() {
        let cw = ch.width().unwrap_or(0);
        if cw == 0 {
            continue;
        }
        if used + cw > room {
            break;
        }
        used += cw;
        start = idx;
    }
    let visible = &query[start..];
    f.render_widget(
        Line::from(vec![
            Span::styled(
                prompt,
                Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(visible, fg(pal::TEXT)),
        ]),
        row,
    );
    f.set_cursor_position(Position {
        x: row
            .x
            .saturating_add(cells(pw))
            .saturating_add(cells(used))
            .min(row.right().saturating_sub(1)),
        y: row.y,
    });
}

fn peek_box(f: &mut Frame, area: Rect, peek: &Peek) {
    match peek {
        Peek::Searching { symbol, .. } => peek_searching(f, area, symbol),
        Peek::Pick(picker) => peek_picker(f, area, picker),
        Peek::View { result, .. } => peek_view(f, area, peek, result),
    }
}

/// A box `w` wide and `h` tall, centered across `area` and placed `1/down` of the way
/// down it (`down` = 2 centers it).
fn placed_box(area: Rect, w: u16, h: u16, down: u16) -> Rect {
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / down,
        width: w,
        height: h,
    }
}

/// `items`, one per row of `area`, scrolled to keep item `sel` in sight and marked.
fn selectable_rows<'a, T>(
    f: &mut Frame,
    area: Rect,
    items: &'a [T],
    sel: usize,
    line: impl Fn(&'a T) -> Line<'a>,
) {
    let visible_rows = area.height as usize;
    let start = sel.saturating_sub(visible_rows.saturating_sub(1));
    for (row, item) in items.iter().skip(start).take(visible_rows).enumerate() {
        let row_rect = Rect {
            y: area.y.saturating_add(cells(row)),
            height: 1,
            ..area
        };
        if start + row == sel {
            f.buffer_mut()
                .set_style(row_rect, Style::new().bg(pal::SEL));
        }
        f.render_widget(line(item), row_rect);
    }
}

/// Peek while its search runs.
fn peek_searching(f: &mut Frame, area: Rect, symbol: &str) {
    let w = 52.min(area.width.saturating_sub(2)).max(24).min(area.width);
    let rect = placed_box(area, w, 3.min(area.height), 4);
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" searching for `{symbol}`…"),
            fg(pal::DIM),
        )))
        .block(
            Block::bordered()
                .title(" Peek (Esc cancel) ")
                .border_style(fg(pal::ACCENT))
                .style(Style::new().bg(pal::PANEL)),
        ),
        rect,
    );
}

/// Peek's symbol picker: what's typed, and the hunk's identifiers that match it.
fn peek_picker(f: &mut Frame, area: Rect, picker: &PeekPicker) {
    let query = &picker.query;
    let w = 52.min(area.width.saturating_sub(2)).max(24).min(area.width);
    let h = 16
        .min(area.height.saturating_sub(2))
        .max(7)
        .min(area.height);
    let rect = placed_box(area, w, h, 4);
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(" Peek symbol (Enter lookup · Esc close) ")
        .border_style(fg(pal::ACCENT))
        .style(Style::new().bg(pal::PANEL));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let [input_row, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    query_row(f, input_row, " ? ", query);
    let matches: Vec<&str> = picker.matches().into_iter().map(|(c, _)| c).collect();
    let sel = picker.selected.min(matches.len().saturating_sub(1));
    selectable_rows(f, list_area, &matches, sel, |sym| {
        Line::from(Span::styled(format!(" {sym}"), fg(pal::TEXT)))
    });
}

/// Peek's result: the active tab's hits, and the selected one's code around it.
fn peek_view(f: &mut Frame, area: Rect, peek: &Peek, result: &PeekResult) {
    let w = (area.width * 9 / 10).clamp(40, 110).min(area.width);
    let h = (area.height * 4 / 5).clamp(10, 28).min(area.height);
    let rect = placed_box(area, w, h, 2);
    f.render_widget(Clear, rect);
    let (defs, refs) = (result.defs.len(), result.refs.len());
    let active = match peek.tab() {
        PeekTab::Definitions => format!(" [Defs: {defs}]  Refs: {refs} "),
        PeekTab::References => format!(" Defs: {defs}  [Refs: {refs}] "),
    };
    let title = format!(
        " Peek `{}`{active}(Tab switch · e editor · Enter open · Esc close) ",
        result.symbol
    );
    let block = Block::bordered()
        .title(title)
        .border_style(fg(pal::ACCENT))
        .style(Style::new().bg(pal::PANEL));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let hits = peek.hits();
    if hits.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" No matches for `{}` in this tab.", result.symbol),
                fg(pal::DIM),
            ))),
            inner,
        );
        return;
    }
    let sel = peek.selected();
    let [list_area, preview_area] =
        Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(inner);
    selectable_rows(f, list_area, hits, sel, |hit| {
        let tag = if hit.diff_loc.is_some() {
            "[diff] "
        } else {
            ""
        };
        Line::from(vec![
            Span::styled(format!(" {}:{} ", hit.path, hit.line), fg(pal::ACCENT)),
            Span::styled(tag, fg(pal::GREEN)),
            Span::styled(hit.text.trim(), fg(pal::TEXT)),
        ])
    });
    if let Some(hit) = hits.get(sel) {
        peek_preview(f, preview_area, hit);
    }
}

/// The code around a Peek hit, with its line marked.
fn peek_preview(f: &mut Frame, area: Rect, hit: &PeekHit) {
    let lines: Vec<Line> = hit
        .snippet
        .iter()
        .map(|(lno, text)| {
            let is_target = *lno == hit.line;
            let style = if is_target {
                Style::new()
                    .fg(pal::TEXT)
                    .bg(pal::SEL)
                    .add_modifier(Modifier::BOLD)
            } else {
                fg(pal::DIM)
            };
            Line::from(vec![
                Span::styled(
                    format!("{lno:>5} │ "),
                    fg(if is_target { pal::ACCENT } else { pal::DIM }),
                ),
                Span::styled(text.as_str(), style),
            ])
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(format!(" {}:{} ", hit.path, hit.line))
                .border_style(fg(pal::DIM)),
        ),
        area,
    );
}

fn inbox_box(f: &mut Frame, area: Rect, inbox: &crate::inbox::Inbox, sel: usize) {
    let w = area.width.saturating_sub(4).clamp(48, 96).min(area.width);
    let h = area.height.saturating_sub(4).clamp(8, 24).min(area.height);
    if w < 20 || h < 5 {
        return;
    }
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(format!(
            " Sessions Inbox ({}) · ↑↓ move · Enter switch · r refresh · Esc close ",
            inbox.items.len()
        ))
        .border_style(fg(pal::ACCENT))
        .style(Style::new().bg(pal::PANEL));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    if inbox.items.is_empty() {
        f.render_widget(
            Paragraph::new(" All caught up — waiting for pending agent turns…").style(fg(pal::DIM)),
            inner,
        );
        return;
    }
    let visible = usize::from(inner.height);
    if visible == 0 {
        return;
    }
    let sel = sel.min(inbox.items.len() - 1);
    let start = sel.saturating_sub(visible.saturating_sub(1));
    let rows: Vec<Line> = inbox
        .items
        .iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .map(|(i, item)| {
            let is_sel = i == sel;
            let is_active = inbox.active_id.as_deref() == Some(item.id.as_str());
            let bg = if is_sel { pal::SEL } else { pal::PANEL };
            let dot = if item.waiting_hook {
                Span::styled("● ", Style::new().fg(pal::GREEN).bg(bg))
            } else if item.high_flags > 0 {
                Span::styled("● ", Style::new().fg(pal::RED).bg(bg))
            } else {
                Span::styled("○ ", Style::new().fg(pal::DIM).bg(bg))
            };
            let active_mark = if is_active { "* " } else { "  " };
            let high = if item.high_flags > 0 {
                format!(" {} high", item.high_flags)
            } else {
                String::new()
            };
            Line::from(vec![
                Span::styled(active_mark, Style::new().fg(pal::ACCENT).bg(bg)),
                dot,
                Span::styled(
                    format!("{} ", item.repo_name),
                    Style::new()
                        .fg(pal::TEXT)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("[{}] ", item.agent),
                    Style::new().fg(pal::BLUE).bg(bg),
                ),
                Span::styled(
                    format!("{}h ", item.pending_hunks),
                    Style::new().fg(pal::DIM).bg(bg),
                ),
                Span::styled(high, Style::new().fg(pal::RED).bg(bg)),
                Span::styled(
                    format!(" {} · {}", item.age_label(), item.summary),
                    Style::new().fg(pal::DIM).bg(bg),
                ),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(rows), inner);
}

fn suggest_box(f: &mut Frame, area: Rect, ed: &mut SuggestEditor) {
    let w = area.width.saturating_sub(4).clamp(40, 100).min(area.width);
    let h = area.height.saturating_sub(4).clamp(8, 28).min(area.height);
    if w < 10 || h < 4 {
        return;
    }
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .title(" Suggest edit (Ctrl+D/F2 save · Ctrl+O $EDITOR · Ctrl+R reset · Esc cancel) ")
        .border_style(fg(pal::ACCENT))
        .style(Style::new().bg(pal::PANEL));
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let body_h = inner.height.saturating_sub(1) as usize;
    if body_h == 0 {
        return;
    }
    if ed.row < ed.scroll {
        ed.scroll = ed.row;
    } else if ed.row >= ed.scroll + body_h {
        ed.scroll = ed.row + 1 - body_h;
    }
    let [code_area, foot_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);

    let num_w = ed.lines.len().to_string().len().max(3);
    let gutter_w = num_w + 2; // "<num>  "
    let text_w = usize::from(code_area.width).saturating_sub(gutter_w).max(1);
    let cur_prefix: String = ed.lines[ed.row].chars().take(ed.col).collect();
    let cur_disp_x = cur_prefix.width();
    let h_off = cur_disp_x.saturating_sub(text_w.saturating_sub(1));

    let rows: Vec<Line> = ed
        .lines
        .iter()
        .enumerate()
        .skip(ed.scroll)
        .take(body_h)
        .map(|(idx, line)| {
            let sliced = slice_cols(line, h_off, text_w);
            let num_col = if idx == ed.row { pal::ACCENT } else { pal::DIM };
            Line::from(vec![
                Span::styled(format!("{:>num_w$}  ", idx + 1), fg(num_col)),
                Span::styled(sliced, fg(pal::TEXT)),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(rows), code_area);
    f.render_widget(
        Line::from(Span::styled(
            " Does not edit files on disk — emits a Suggested edit diff block in feedback.",
            fg(pal::DIM),
        )),
        foot_area,
    );

    let cy = ed.row - ed.scroll;
    let cx = cur_disp_x - h_off;
    f.set_cursor_position(Position {
        x: code_area.x + cells(gutter_w + cx).min(code_area.width.saturating_sub(1)),
        y: code_area.y + cells(cy).min(code_area.height.saturating_sub(1)),
    });
}

/// Extract display columns `[skip .. skip + width]` from `s`.
fn slice_cols(s: &str, skip: usize, width: usize) -> String {
    let mut out = String::new();
    let mut col = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if col + cw <= skip {
            col += cw;
            continue;
        }
        if col >= skip + width {
            break;
        }
        if col < skip {
            // A wide character straddles the left boundary: pad the remaining
            // visible cell(s) with spaces so subsequent columns stay aligned.
            let pad = (col + cw - skip).min(width);
            for _ in 0..pad {
                out.push(' ');
            }
        } else if col + cw <= skip + width {
            out.push(ch);
        }
        col += cw;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_the_tail() {
        assert_eq!(truncate_left("src/deep/file.rs", 8), "…file.rs");
        assert_eq!(truncate_left("a.rs", 8), "a.rs");
        // Wide (2-cell) characters are measured by cell width, not char count.
        assert_eq!(truncate_left("あいうえお", 7), "…うえお");
    }

    /// Wide characters: the end of the text, where you type, stays in view and the
    /// cursor sits right after the last character.
    #[test]
    fn text_box_keeps_wide_text_in_view() {
        use crate::git::Source;
        use crate::review::Review;
        use ratatui::Terminal;
        use ratatui::backend::{Backend, TestBackend};
        let dir = crate::testutil::temp_dir("tui-textbox");
        let mut r = Review::new(Vec::new(), false, Source::Worktree);
        let (drafts, _) = crate::draft::Drafts::open(&dir, &mut r);
        let buf: Vec<char> = format!("{}終", "あ".repeat(61)).chars().collect();
        let inp = Input {
            target: Target::General,
            cur: buf.len(),
            buf,
            reason: None,
        };
        let app = App {
            repo: dir.to_path_buf(),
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
            main_area: Rect::default(),
            list_area: Rect::default(),
            list_inner: Rect::default(),
            visible: Vec::new(),
            list_top: 0,
            drafts,
            rows_cache: Vec::new(),
            rows_key: None,
            line_drag: None,
            search: crate::search::Search::default(),
            rail: crate::rail::Rail::default(),
            rail_rows: std::sync::Arc::default(),
            inbox: None,
            pending_inbox_reload: false,
            pending_inbox_hook: false,
        };
        let mut term = Terminal::new(TestBackend::new(60, 1)).unwrap();
        term.draw(|f| app.text_box(f, Rect::new(0, 0, 60, 1), &inp))
            .unwrap();
        let shown = term.backend().buffer().clone();
        let end = (0..60u16).find(|&x| shown[(x, 0)].symbol() == "終");
        let cursor = term.backend_mut().get_cursor_position().unwrap();
        assert!(end.is_some(), "last character not shown: {shown:?}");
        assert_eq!(cursor.x, end.unwrap() + 2);
    }

    #[test]
    fn text_box_clamps_cursor_on_narrow_terminal() {
        use ratatui::Terminal;
        use ratatui::backend::{Backend, TestBackend};

        let app = super::super::input::tests::test_app();
        let inp = Input {
            target: Target::General,
            buf: "hello".chars().collect(),
            cur: 5,
            reason: None,
        };
        let mut term = Terminal::new(TestBackend::new(8, 1)).unwrap();
        term.draw(|f| app.text_box(f, Rect::new(0, 0, 8, 1), &inp))
            .unwrap();
        let cursor = term.backend_mut().get_cursor_position().unwrap();
        assert!(cursor.x < 8, "cursor {} escaped narrow area", cursor.x);
    }

    #[test]
    fn slice_cols_pads_split_wide_char_and_suggest_box_aligns_wide_and_large_gutter() {
        use crate::review::SuggestTarget;
        use ratatui::Terminal;
        use ratatui::backend::{Backend, TestBackend};

        // Splitting a 2-cell char at skip=1 emits a space for its remaining cell.
        assert_eq!(slice_cols("あabc", 1, 4), " abc");
        assert_eq!(slice_cols("あいう", 1, 4), " い");

        // Suggest box with 1005 lines uses a 4-digit gutter ("1004  " = 6 cols).
        let mut ed = SuggestEditor::new(SuggestTarget {
            fi: 0,
            hi: 0,
            range: Some((0, 0)),
            original: String::new(),
            prefill: (0..1005).map(|_| "abcd").collect::<Vec<_>>().join("\n"),
            existing: None,
        });
        ed.row = 1003;
        ed.col = 2;
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| suggest_box(f, Rect::new(0, 0, 80, 20), &mut ed))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let cursor = term.backend_mut().get_cursor_position().unwrap();
        let row_text: String = (0..80).map(|x| buf[(x, cursor.y)].symbol()).collect();
        assert!(row_text.contains("1004  abcd"), "row was: {row_text:?}");
        // The cell under the cursor should be 'c' (col 2 of "abcd").
        assert_eq!(buf[(cursor.x, cursor.y)].symbol(), "c");
    }

    #[test]
    fn inbox_box_scrolls_selected_item_into_view_and_clamps_oob_sel() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use std::path::PathBuf;

        let mut inbox = crate::inbox::Inbox::open(false);
        inbox.items = (0..12)
            .map(|i| crate::inbox::InboxItem {
                id: format!("id-{i}"),
                short_id: format!("id-{i}"),
                repo_name: format!("repo-{i:02}"),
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

        // Height 12 -> modal height 8 -> inner height 6 (< 12 items).
        let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
        term.draw(|f| inbox_box(f, Rect::new(0, 0, 80, 12), &inbox, 10))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let all: String = (0..12)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("repo-10"), "selected row clipped: {all}");

        // Out-of-bounds sel (99) clamps to the last item ("repo-11").
        term.draw(|f| inbox_box(f, Rect::new(0, 0, 80, 12), &inbox, 99))
            .unwrap();
        let buf2 = term.backend().buffer().clone();
        let all2: String = (0..12)
            .map(|y| (0..80).map(|x| buf2[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all2.contains("repo-11"), "clamped row missing: {all2}");
    }

    #[test]
    fn width_budgets_use_cell_width_not_byte_or_char_len() {
        use crate::diff::{FileDiff, compute_hunks, split_lines};
        use crate::git::Status;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        // 1. Wide file path: 12 chars ("あ" * 9 + ".rs") = 21 cells, so list_w = 21 + 10 = 31,
        // whereas char count would have given 12 + 10 = 22.
        let mut app = super::super::input::tests::test_app();
        app.r.files[0].path = format!("{}.rs", "あ".repeat(9));
        app.rail.tree = true; // show rail even with 1 file
        let mut term = Terminal::new(TestBackend::new(120, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.list_area.width, 31);

        // 2. QuickOpen symbol with multi-byte accented name (10 bytes, 5 cells):
        // location budget should reflect 5 cells, not 10 bytes.
        let sym_name = "é".repeat(5);
        let old = "a\n";
        let new = format!("fn {sym_name}() {{}}\n");
        let o = split_lines(old);
        let n = split_lines(&new);
        let fdiff = FileDiff {
            path: "src/module_long_name.rs".into(),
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
        let files = vec![fdiff];
        let mut qo = QuickOpen::new(&files);
        qo.query = format!("@{sym_name}");
        qo.edited();
        // Modal width on 38-col screen is 36 -> list_area width 34 -> max_w = 32.
        // kind_col (" fn     ") = 8, sym_name = 5, +1 = 14 -> room = 18 (" src/module_long_name.rs:1" truncated to 18).
        // Using byte len (10) would give room = 13, cutting off "module_" too early.
        let mut term_qo = Terminal::new(TestBackend::new(38, 12)).unwrap();
        term_qo
            .draw(|f| quick_open_box(f, Rect::new(0, 0, 38, 12), &qo))
            .unwrap();
        let buf = term_qo.backend().buffer();
        let rendered: String = (0..12)
            .map(|y| (0..38).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains("…le_long_name.rs:1"),
            "symbol loc over-truncated by byte len: {rendered}"
        );

        // 3. Command palette width budget uses cell width for category and shortcut.
        // "あ" * 9 is 9 chars (18 cells) + 1 leading space = 19 cells (vs 28 bytes);
        // shortcut "全" is 1 char (2 cells).
        let (cat, room) = palette_cat_and_room(40, &"あ".repeat(9), "全");
        assert_eq!(cat.width(), 19);
        assert_eq!(room, 38 - (19 + 2 + 2));
    }

    #[test]
    fn single_line_modal_query_inputs_scroll_horizontally() {
        use ratatui::Terminal;
        use ratatui::backend::{Backend, TestBackend};

        // Direct query_row: ASCII tail and wide-char tail keep end in view and cursor after last char.
        let mut term = Terminal::new(TestBackend::new(24, 1)).unwrap();
        term.draw(|f| {
            query_row(
                f,
                Rect::new(0, 0, 24, 1),
                " Filter path/glob: ",
                "src/very/long/path/target_end",
            )
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row_s: String = (0..24).map(|x| buf[(x, 0)].symbol()).collect();
        let cursor = term.backend_mut().get_cursor_position().unwrap();
        assert!(row_s.ends_with("end "), "tail clipped: {row_s:?}");
        assert_eq!(cursor.x, 23);

        // Wide characters in query_row: cursor lands right after final wide char.
        let wide_q = format!("{}終", "あ".repeat(20));
        term.draw(|f| query_row(f, Rect::new(0, 0, 24, 1), " > ", &wide_q))
            .unwrap();
        let buf_w = term.backend().buffer().clone();
        let end_x = (0..24u16).find(|&x| buf_w[(x, 0)].symbol() == "終");
        let cursor_w = term.backend_mut().get_cursor_position().unwrap();
        assert!(end_x.is_some(), "wide tail missing");
        assert_eq!(cursor_w.x, end_x.unwrap() + 2);

        // State::FilterPath, CommandPalette, and Search all scroll long queries via bottom_bar / boxes.
        let mut app = super::super::input::tests::test_app();
        app.state = State::FilterPath;
        app.rail.filter.path_query = "src/deep/nested/directory/final_glob.rs".into();
        let mut term_bb = Terminal::new(TestBackend::new(40, 2)).unwrap();
        term_bb
            .draw(|f| app.bottom_bar(f, Rect::new(0, 0, 40, 2)))
            .unwrap();
        let bb_buf = term_bb.backend().buffer().clone();
        let bb_row: String = (0..40).map(|x| bb_buf[(x, 0)].symbol()).collect();
        assert!(
            bb_row.contains("final_glob.rs"),
            "FilterPath clipped: {bb_row:?}"
        );

        let mut cp = CommandPalette::new(false, "");
        cp.query = "very_long_command_query_suffix".into();
        let mut term_cp = Terminal::new(TestBackend::new(30, 12)).unwrap();
        term_cp
            .draw(|f| command_palette_box(f, Rect::new(0, 0, 30, 12), &cp))
            .unwrap();
        let cp_buf = term_cp.backend().buffer().clone();
        let cp_all: String = (0..12)
            .map(|y| (0..30).map(|x| cp_buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            cp_all.contains("query_suffix"),
            "CommandPalette clipped: {cp_all}"
        );
    }
}
