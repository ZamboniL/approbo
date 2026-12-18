// SPDX-License-Identifier: GPL-3.0-or-later
//! Bench mode for the window (`VERDICT_BENCH`, see `crate::perf`).
//!
//! The window repaints continuously with vsync off, so the time between two frames
//! is what the frame cost: the app's update, tessellation and painting. One key of
//! the bench script goes in per frame, and each frame's time counts toward the
//! phase of the key it handled.

use crate::perf;
use eframe::egui::{self, Event, Key, Modifiers};
use std::collections::VecDeque;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    /// A frame drawn while highlighting and the risk checks finish.
    Waiting,
    /// A frame that handled a key of this phase.
    Phase(usize),
    /// Not measured: the first frame, and frames after the script.
    None,
}

pub(super) struct Bench {
    steps: VecDeque<(usize, Key, Modifiers)>,
    started: bool,
    done: bool,
    frames_seen: usize,
    last: Option<Instant>,
    /// What the frame that's now ending was spent on.
    slot: Slot,
    /// What the frame that just ended was spent on, for [`Bench::cpu`].
    ended: Slot,
    waiting: Vec<f64>,
    frames: Vec<Vec<f64>>,
    /// eframe's CPU time of each frame of a phase: the frame without waiting on the
    /// display, which is all the wall time measures on platforms that pace frames.
    cpu: Vec<Vec<f64>>,
    deadline: Instant,
}

/// A script key as the window takes it.
fn key(name: &str) -> Result<(Key, Modifiers), String> {
    let upper = name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase());
    let (name, mods) = if upper {
        (name.to_ascii_lowercase(), Modifiers::SHIFT)
    } else {
        (name.to_owned(), Modifiers::NONE)
    };
    Key::from_name(&name)
        .map(|k| (k, mods))
        .ok_or_else(|| format!("bench: unknown key `{name}`"))
}

impl Bench {
    pub(super) fn from_env() -> Option<Bench> {
        if !perf::on() {
            return None;
        }
        let steps = perf::steps()
            .into_iter()
            .map(|(phase, name)| key(name).map(|(k, m)| (phase, k, m)))
            .collect::<Result<_, _>>()
            .unwrap_or_else(|e| {
                eprintln!("verdict: {e}");
                std::process::exit(2);
            });
        Some(Bench {
            steps,
            started: false,
            done: false,
            frames_seen: 0,
            last: None,
            slot: Slot::None,
            ended: Slot::None,
            waiting: Vec::new(),
            frames: vec![Vec::new(); perf::SCENARIO.len()],
            cpu: vec![Vec::new(); perf::SCENARIO.len()],
            deadline: Instant::now() + perf::READY_TIMEOUT,
        })
    }

    /// At the start of each frame: time the frame that just ended, then feed the
    /// next key once the review is `ready`.
    pub(super) fn feed(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, ready: bool) {
        let now = Instant::now();
        if let Some(t) = self.last {
            let dt = perf::ms(now - t);
            match self.slot {
                Slot::Waiting => self.waiting.push(dt),
                Slot::Phase(i) => self.frames[i].push(dt),
                Slot::None => {}
            }
        }
        self.last = Some(now);
        self.ended = self.slot;
        self.frames_seen += 1;
        // This frame starts once the first one is on screen.
        if self.frames_seen == 2 {
            perf::mark("first_frame");
        }
        if self.done {
            self.slot = Slot::None;
            return;
        }
        ctx.request_repaint();
        if !self.started {
            if !ready && now < self.deadline {
                self.slot = Slot::Waiting;
                return;
            }
            if !ready {
                perf::info("ready_timed_out", true);
            }
            perf::mark("ready");
            perf::phase("ready_redraws", &self.waiting);
            self.started = true;
        }
        match self.steps.pop_front() {
            Some((phase, key, modifiers)) => {
                for pressed in [true, false] {
                    raw.events.push(Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    });
                }
                self.slot = Slot::Phase(phase);
            }
            None => {
                perf::mark("script_done");
                for (i, p) in perf::SCENARIO.iter().enumerate() {
                    perf::phase(p.name, &self.frames[i]);
                    perf::phase(&format!("{}.cpu", p.name), &self.cpu[i]);
                }
                self.done = true;
                self.slot = Slot::None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

impl Bench {
    /// In the frame's update: what eframe says the frame that just ended cost.
    pub(super) fn cpu(&mut self, secs: Option<f32>) {
        if let (Slot::Phase(i), Some(s)) = (self.ended, secs) {
            self.cpu[i].push(f64::from(s) * 1000.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scenario_key_is_known() {
        for (_, k) in perf::steps() {
            key(k).unwrap();
        }
        assert_eq!(key("G").unwrap(), (Key::G, Modifiers::SHIFT));
        assert_eq!(key("]").unwrap(), (Key::CloseBracket, Modifiers::NONE));
    }
}
