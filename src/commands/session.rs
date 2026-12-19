// SPDX-License-Identifier: GPL-3.0-or-later
//! `approbo session [ID | --list]`: list captured Claude Code sessions in an
//! interactive filterable table, or open a session's review by id.

use crate::commands::manual::{self, Opts, SessionArg};
use crate::hook_session::{self, SessionEntry};
use std::io::IsTerminal;

/// Run `approbo session`.
pub fn run(id: Option<String>, list: bool, mut opts: Opts) -> Result<(), String> {
    let chosen = match id {
        Some(id) if !list => id,
        _ => {
            let entries = hook_session::list();
            if entries.is_empty() {
                eprintln!("approbo: no sessions found");
                return Ok(());
            }
            if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                match pick_interactive(&entries)? {
                    Some(id) => id,
                    None => return Ok(()),
                }
            } else {
                print!("{}", format_table(&entries));
                return Ok(());
            }
        }
    };
    opts.sess = SessionArg::Id(chosen);
    manual::run(opts)
}

/// Run `approbo inbox [--list]`: watch and review pending agent sessions across all repos.
pub fn run_inbox(list: bool, flag: Option<crate::ui::Choice>) -> Result<(), String> {
    if list {
        let inbox = crate::inbox::Inbox::open(false);
        print!("{}", crate::inbox::Inbox::format_table(&inbox.items));
        return Ok(());
    }
    let cfg = crate::ui::ui_config();
    let choice = crate::ui::choice(flag, &cfg);
    let inbox = crate::inbox::Inbox::open(true);
    crate::ui::run_inbox(inbox, choice, &cfg)
}

/// Format `entries` as a plain-text `ID  SUMMARY` table.
pub fn format_table(entries: &[SessionEntry]) -> String {
    let id_w = entries
        .iter()
        .map(|e| e.short_id.len())
        .max()
        .unwrap_or(2)
        .max(2);
    let mut out = format!("{:<id_w$}  SUMMARY\n", "ID");
    for e in entries {
        out.push_str(&format!("{:<id_w$}  {}\n", e.short_id, e.display_summary()));
    }
    out
}

/// Indices into `entries` matching `query` (case-insensitive multi-token substring
/// match against `id`, `short_id`, and `display_summary()`).
#[cfg(any(feature = "tui", test))]
pub fn filter_entries(entries: &[SessionEntry], query: &str) -> Vec<usize> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if tokens.is_empty() {
        return (0..entries.len()).collect();
    }
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let hay = format!(
                "{} {} {}",
                e.id.to_ascii_lowercase(),
                e.short_id.to_ascii_lowercase(),
                e.display_summary().to_ascii_lowercase()
            );
            tokens.iter().all(|t| hay.contains(t.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

#[cfg(any(feature = "tui", test))]
struct TerminalGuard<D: FnMut(), L: FnMut()> {
    disable_raw: D,
    leave_alt: L,
    in_alt_screen: bool,
}

#[cfg(any(feature = "tui", test))]
impl<D: FnMut(), L: FnMut()> TerminalGuard<D, L> {
    fn enter<E>(
        enable_raw: impl FnOnce() -> Result<(), E>,
        enter_alt: impl FnOnce() -> Result<(), E>,
        disable_raw: D,
        leave_alt: L,
    ) -> Result<Self, (&'static str, E)> {
        enable_raw().map_err(|e| ("terminal raw mode", e))?;
        let mut guard = Self {
            disable_raw,
            leave_alt,
            in_alt_screen: false,
        };
        enter_alt().map_err(|e| ("alternate screen", e))?;
        guard.in_alt_screen = true;
        Ok(guard)
    }
}

#[cfg(any(feature = "tui", test))]
impl<D: FnMut(), L: FnMut()> Drop for TerminalGuard<D, L> {
    fn drop(&mut self) {
        (self.disable_raw)();
        if self.in_alt_screen {
            (self.leave_alt)();
        }
    }
}

#[cfg(feature = "tui")]
fn pick_interactive(entries: &[SessionEntry]) -> Result<Option<String>, String> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    use crossterm::terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    };
    use ratatui::layout::{Constraint, Layout};
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    use ratatui::widgets::{Cell, Paragraph, Row, Table, TableState};
    use std::io;

    let mut stdout = io::stdout();
    let _guard = TerminalGuard::enter(
        enable_raw_mode,
        || crossterm::execute!(stdout, EnterAlternateScreen),
        || {
            let _ = disable_raw_mode();
        },
        || {
            let _ = crossterm::execute!(io::stdout(), LeaveAlternateScreen);
        },
    )
    .map_err(|(what, e)| format!("{what}: {e}"))?;

    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend).map_err(|e| format!("terminal: {e}"))?;

    let mut query = String::new();
    let mut filtered = filter_entries(entries, &query);
    let mut selected: usize = 0;
    let mut table_state = TableState::default();
    if !filtered.is_empty() {
        table_state.select(Some(0));
    }

    let id_w = entries
        .iter()
        .map(|e| e.short_id.len())
        .max()
        .unwrap_or(8)
        .clamp(8, 16) as u16;

    loop {
        terminal
            .draw(|frame| {
                let area = frame.area();
                let chunks = Layout::vertical([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                ])
                .split(area);

                let header = Line::from(vec![
                    Span::styled(
                        format!(" Sessions ({}/{}) ", filtered.len(), entries.len()),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        " ↑/↓ move · type to filter · Enter open · Esc quit",
                        Style::default().fg(Color::DarkGray),
                    ),
                ]);
                frame.render_widget(Paragraph::new(header), chunks[0]);

                let prompt = Line::from(vec![
                    Span::styled(
                        " > ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(&query),
                    Span::styled("▏", Style::default().fg(Color::Cyan)),
                ]);
                frame.render_widget(Paragraph::new(prompt), chunks[1]);

                let header_row = Row::new(vec![Cell::from("ID"), Cell::from("SUMMARY")]).style(
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::BOLD),
                );

                let rows: Vec<Row> = filtered
                    .iter()
                    .map(|&idx| {
                        let e = &entries[idx];
                        let id_style = if e.files > 0 {
                            Style::default().fg(Color::Yellow)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        let sum_style = if e.files > 0 {
                            Style::default()
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        Row::new(vec![
                            Cell::from(e.short_id.as_str()).style(id_style),
                            Cell::from(e.display_summary()).style(sum_style),
                        ])
                    })
                    .collect();

                let table = Table::new(rows, [Constraint::Length(id_w + 2), Constraint::Fill(1)])
                    .header(header_row)
                    .row_highlight_style(
                        Style::default()
                            .bg(Color::DarkGray)
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    )
                    .highlight_symbol("▸ ");

                frame.render_stateful_widget(table, chunks[2], &mut table_state);
            })
            .map_err(|e| format!("draw: {e}"))?;

        let Event::Key(key) = event::read().map_err(|e| format!("read event: {e}"))? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        match key.code {
            KeyCode::Esc => return Ok(None),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(None),
            KeyCode::Enter => {
                if let Some(&idx) = filtered.get(selected) {
                    return Ok(Some(entries[idx].id.clone()));
                }
                return Ok(None);
            }
            KeyCode::Up => {
                if !filtered.is_empty() {
                    selected = selected.saturating_sub(1);
                    table_state.select(Some(selected));
                }
            }
            KeyCode::Down => {
                if !filtered.is_empty() {
                    selected = (selected + 1).min(filtered.len() - 1);
                    table_state.select(Some(selected));
                }
            }
            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if !filtered.is_empty() {
                    selected = selected.saturating_sub(1);
                    table_state.select(Some(selected));
                }
            }
            KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if !filtered.is_empty() {
                    selected = (selected + 1).min(filtered.len() - 1);
                    table_state.select(Some(selected));
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.clear();
                filtered = filter_entries(entries, &query);
                selected = 0;
                table_state.select((!filtered.is_empty()).then_some(0));
            }
            KeyCode::Backspace => {
                query.pop();
                filtered = filter_entries(entries, &query);
                selected = 0;
                table_state.select((!filtered.is_empty()).then_some(0));
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.push(c);
                filtered = filter_entries(entries, &query);
                selected = 0;
                table_state.select((!filtered.is_empty()).then_some(0));
            }
            _ => {}
        }
    }
}

#[cfg(not(feature = "tui"))]
fn pick_interactive(entries: &[SessionEntry]) -> Result<Option<String>, String> {
    print!("{}", format_table(entries));
    eprintln!("approbo: built without the `tui` feature; run `approbo session ID` to open one");
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, summary: &str, files: usize) -> SessionEntry {
        SessionEntry {
            short_id: id.chars().take(8).collect(),
            id: id.to_owned(),
            summary: summary.to_owned(),
            files,
        }
    }

    #[test]
    fn table_aligns_id_and_summary() {
        let rows = vec![
            entry("4f2a9c1e0001", "Refill bucket by elapsed time", 2),
            entry("s2", "Quick fix", 0),
        ];
        let text = format_table(&rows);
        assert!(text.starts_with("ID        SUMMARY\n"), "{text}");
        assert!(text.contains("4f2a9c1e  Refill bucket by elapsed time (2 files)\n"));
        assert!(text.contains("s2        Quick fix (no pending changes)\n"));
    }

    #[test]
    fn filter_matches_id_and_summary_tokens() {
        let rows = vec![
            entry("4f2a9c1e0001", "Refill bucket by elapsed time", 2),
            entry("9c10ab340002", "Fix panic on empty diff", 1),
        ];
        assert_eq!(filter_entries(&rows, ""), vec![0, 1]);
        assert_eq!(filter_entries(&rows, "4f2a"), vec![0]);
        assert_eq!(filter_entries(&rows, "panic diff"), vec![1]);
        assert_eq!(filter_entries(&rows, "missing"), Vec::<usize>::new());
    }

    #[test]
    fn terminal_guard_restores_raw_mode_if_alt_screen_fails() {
        use std::cell::Cell;

        let raw_disabled = Cell::new(false);
        let alt_left = Cell::new(false);
        let err = TerminalGuard::enter(
            || Ok::<(), &str>(()),
            || Err("alt screen failed"),
            || raw_disabled.set(true),
            || alt_left.set(true),
        )
        .err()
        .unwrap();
        assert_eq!(err, ("alternate screen", "alt screen failed"));
        assert!(raw_disabled.get(), "raw mode must be disabled on error");
        assert!(
            !alt_left.get(),
            "should not leave alt screen if never entered"
        );

        // When both succeed, dropping restores both.
        raw_disabled.set(false);
        alt_left.set(false);
        {
            let _g = TerminalGuard::enter(
                || Ok::<(), &str>(()),
                || Ok(()),
                || raw_disabled.set(true),
                || alt_left.set(true),
            )
            .unwrap();
            assert!(!raw_disabled.get());
            assert!(!alt_left.get());
        }
        assert!(raw_disabled.get());
        assert!(alt_left.get());
    }
}
