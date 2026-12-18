// SPDX-License-Identifier: GPL-3.0-or-later
//! Bench mode for the terminal interface (`VERDICT_BENCH`, see `crate::perf`).
//!
//! The review draws into an off-screen terminal of a fixed size, through the same
//! crossterm backend as a real one, so a frame's time includes encoding its escape
//! sequences. Keys come from the bench script instead of the terminal.

use super::{App, Outcome};
use crate::perf;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::cell::Cell;
use std::io::Write;
use std::rc::Rc;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

/// Swallows what the terminal would show, counting the bytes.
#[derive(Default)]
struct Sink(Rc<Cell<u64>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.set(self.0.get() + buf.len() as u64);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A script step as the terminal sends it, or `None` for [`perf::IDLE`]: a
/// terminal draws only when something happens, so it has no idle frames.
fn step_event(name: &str) -> Result<Option<Event>, String> {
    let wheel = |kind| {
        // Over the middle of the terminal, where the diff is.
        let (w, h) = perf::TUI_SIZE;
        Event::Mouse(MouseEvent {
            kind,
            column: w / 2,
            row: h / 2,
            modifiers: KeyModifiers::NONE,
        })
    };
    Ok(match name {
        perf::WHEEL_DOWN => Some(wheel(MouseEventKind::ScrollDown)),
        perf::WHEEL_UP => Some(wheel(MouseEventKind::ScrollUp)),
        perf::IDLE => None,
        _ => Some(key_event(name)?),
    })
}

/// A script key as the terminal sends it.
fn key_event(name: &str) -> Result<Event, String> {
    let mut chars = name.chars();
    let code = match (chars.next(), chars.next()) {
        (Some(c), None) => KeyCode::Char(c),
        _ => match name {
            "PageDown" => KeyCode::PageDown,
            "PageUp" => KeyCode::PageUp,
            "Down" => KeyCode::Down,
            "Up" => KeyCode::Up,
            "Home" => KeyCode::Home,
            "End" => KeyCode::End,
            "Tab" => KeyCode::Tab,
            "Enter" => KeyCode::Enter,
            "Escape" => KeyCode::Esc,
            "Space" => KeyCode::Char(' '),
            _ => return Err(format!("bench: unknown key `{name}`")),
        },
    };
    let mods = match code {
        KeyCode::Char(c) if c.is_ascii_uppercase() => KeyModifiers::SHIFT,
        _ => KeyModifiers::NONE,
    };
    Ok(Event::Key(KeyEvent::new(code, mods)))
}

impl App {
    /// Take in finished highlighting. Returns whether any came in, and whether the
    /// highlighter is done.
    fn bench_poll(&mut self) -> (bool, bool) {
        let mut got = false;
        loop {
            match self.hl_rx.try_recv() {
                Ok((i, hl)) => {
                    if let Some(f) = self.r.files.get_mut(i) {
                        f.hl = Some(hl);
                        got = true;
                    }
                }
                Err(TryRecvError::Empty) => break (got, false),
                Err(TryRecvError::Disconnected) => break (got, true),
            }
        }
    }
}

/// Run the bench script on `app` and write what it measured.
pub(super) fn bench(mut app: App) -> Result<Option<Outcome>, String> {
    perf::mark("ui_started");
    let (w, h) = perf::TUI_SIZE;
    let sink = Sink::default();
    let bytes = Rc::clone(&sink.0);
    let mut term = Terminal::with_options(
        CrosstermBackend::new(sink),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, w, h)),
        },
    )
    .map_err(|e| e.to_string())?;
    let mut draw = |app: &mut App| -> Result<f64, String> {
        let t = Instant::now();
        term.draw(|f| app.draw(f)).map_err(|e| e.to_string())?;
        Ok(perf::ms(t.elapsed()))
    };

    app.bench_poll();
    app.r.poll();
    perf::info("first_draw_ms", draw(&mut app)?);
    perf::mark("first_frame");

    // Highlighting and the risk checks run in the background; a real terminal would
    // redraw as their results come in, so this does too.
    let deadline = Instant::now() + perf::READY_TIMEOUT;
    let mut redraws = Vec::new();
    loop {
        let (got, hl_done) = app.bench_poll();
        let changed = app.r.poll() || got;
        if hl_done && !app.r.risk_pending() {
            break;
        }
        if Instant::now() > deadline {
            perf::info("ready_timed_out", true);
            break;
        }
        if changed {
            redraws.push(draw(&mut app)?);
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    redraws.push(draw(&mut app)?);
    perf::mark("ready");
    perf::phase("ready_redraws", &redraws);

    let steps = perf::steps();
    let mut frames = vec![Vec::new(); perf::SCENARIO.len()];
    // The furthest down the wheel phases scrolled the diff, in rows.
    let mut scrolled = 0;
    for (phase, name) in steps {
        let Some(ev) = step_event(name)? else {
            continue;
        };
        let t = Instant::now();
        // The script's keys never open $EDITOR, so the action is always None.
        let _ = app.handle(ev);
        app.bench_poll();
        app.r.poll();
        app.poll_peek();
        draw(&mut app)?;
        frames[phase].push(perf::ms(t.elapsed()));
        if perf::SCENARIO[phase].name.starts_with("wheel_") {
            scrolled = scrolled.max(app.scroll);
        }
    }
    perf::mark("script_done");
    for (p, f) in perf::SCENARIO.iter().zip(&frames) {
        perf::phase(p.name, f);
    }
    perf::info("files", app.r.files.len());
    perf::info("wheel_scrolled", scrolled);
    perf::info("bytes_drawn", bytes.get());
    perf::finish("tui")?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scenario_key_is_known() {
        for (_, k) in perf::steps() {
            step_event(k).unwrap();
        }
        assert_eq!(step_event(perf::IDLE).unwrap(), None);
        assert!(matches!(
            step_event(perf::WHEEL_DOWN).unwrap(),
            Some(Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollDown,
                ..
            }))
        ));
        assert_eq!(
            key_event("G").unwrap(),
            Event::Key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT))
        );
    }
}
