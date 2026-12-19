// SPDX-License-Identifier: GPL-3.0-or-later
//! Bench mode, for the performance suite in `benches/perf.rs`.
//!
//! `APPROBO_BENCH=out.json` makes a review time itself: how long the diff takes to
//! load, the first frame to draw and highlighting to finish, then how long each
//! frame of a fixed key script takes ([`SCENARIO`]). Both interfaces press the same
//! keys, write what they measured to `out.json` and close without submitting, so
//! nothing in git or `.git/approbo` changes.
//!
//! Outside bench mode every function here is a cheap no-op.

use serde_json::{Map, Value, json};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The key script both interfaces run once the review is ready: each phase presses
/// its keys, in order, `repeat` times. Keys are named as `APPROBO_KEYS` names them
/// (a character, or a key name like `PageDown`), plus three that aren't keys:
/// [`WHEEL_DOWN`] and [`WHEEL_UP`] turn the mouse wheel one notch over the diff,
/// and [`IDLE`] is a frame with no input, which the window spends finishing a
/// smoothed scroll and the terminal skips. Changing it changes what every saved
/// baseline measured, so bump [`SCENARIO_VERSION`] with it.
pub const SCENARIO: &[Phase] = &[
    // First, so the view is back at the top when the key phases start. A notch
    // every third frame keeps the window's smoothed scroll moving on every frame.
    Phase {
        name: "wheel_down",
        keys: &[WHEEL_DOWN, IDLE, IDLE],
        repeat: 150,
    },
    Phase {
        name: "wheel_up",
        keys: &[WHEEL_UP, IDLE, IDLE],
        repeat: 150,
    },
    Phase {
        name: "next_hunk",
        keys: &["j"],
        repeat: 150,
    },
    Phase {
        name: "page_down",
        keys: &["PageDown"],
        repeat: 150,
    },
    Phase {
        name: "next_file",
        keys: &["]"],
        repeat: 80,
    },
    Phase {
        name: "jump_ends",
        keys: &["G", "g"],
        repeat: 10,
    },
    Phase {
        name: "toggle_split",
        keys: &["s"],
        repeat: 6,
    },
    Phase {
        name: "approve",
        keys: &["a"],
        repeat: 100,
    },
];

/// Bumped whenever [`SCENARIO`] changes, so results from different scripts aren't
/// compared.
pub const SCENARIO_VERSION: u32 = 2;

/// A script step that turns the mouse wheel one notch down, over the diff.
pub const WHEEL_DOWN: &str = "WheelDown";
/// A script step that turns the mouse wheel one notch up, over the diff.
pub const WHEEL_UP: &str = "WheelUp";
/// A script step with no input: one more frame of the phase.
pub const IDLE: &str = "Idle";

/// How long to wait for highlighting and the risk checks before running the
/// script anyway.
pub const READY_TIMEOUT: Duration = Duration::from_secs(300);

/// The terminal size the terminal interface draws at in bench mode.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub const TUI_SIZE: (u16, u16) = (200, 50);

pub struct Phase {
    pub name: &'static str,
    pub keys: &'static [&'static str],
    pub repeat: usize,
}

/// Every key of [`SCENARIO`] in the order pressed, with the index of its phase.
#[cfg_attr(not(any(feature = "gui", feature = "tui")), allow(dead_code))]
pub fn steps() -> Vec<(usize, &'static str)> {
    let mut out = Vec::new();
    for (i, p) in SCENARIO.iter().enumerate() {
        for _ in 0..p.repeat {
            out.extend(p.keys.iter().map(|k| (i, *k)));
        }
    }
    out
}

struct Perf {
    out: std::path::PathBuf,
    t0: Instant,
    marks: Map<String, Value>,
    phases: Map<String, Value>,
    info: Map<String, Value>,
}

static PERF: OnceLock<Option<Mutex<Perf>>> = OnceLock::new();

fn perf() -> Option<&'static Mutex<Perf>> {
    PERF.get_or_init(|| {
        let out = std::env::var_os("APPROBO_BENCH").filter(|p| !p.is_empty())?;
        Some(Mutex::new(Perf {
            out: out.into(),
            t0: Instant::now(),
            marks: Map::new(),
            phases: Map::new(),
            info: Map::new(),
        }))
    })
    .as_ref()
}

/// Start the clock. Call first thing in `main`, so marks count from there.
pub fn start() {
    let _ = perf();
}

/// Whether this run is a bench run (`APPROBO_BENCH` is set).
pub fn on() -> bool {
    perf().is_some()
}

fn with(f: impl FnOnce(&mut Perf)) {
    if let Some(m) = perf()
        && let Ok(mut p) = m.lock()
    {
        f(&mut p);
    }
}

/// Record that `name` happened now, in milliseconds since [`start`]. Only the
/// first mark of a name counts.
pub fn mark(name: &str) {
    with(|p| {
        let ms = ms(p.t0.elapsed());
        p.marks.entry(name).or_insert_with(|| json!(ms));
    });
}

/// Record a value that isn't a time: a count, a size.
pub fn info(name: &str, v: impl Into<Value>) {
    with(|p| {
        p.info.insert(name.to_owned(), v.into());
    });
}

/// Record a phase of the script: how long each of its frames took, in ms.
pub fn phase(name: &str, frames: &[f64]) {
    with(|p| {
        p.phases.insert(name.to_owned(), summarize(frames));
    });
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn summarize(frames: &[f64]) -> Value {
    let mut v = frames.to_vec();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let pct = |q: f64| {
        if n == 0 {
            0.0
        } else {
            v[((n as f64 - 1.0) * q).round() as usize]
        }
    };
    let total: f64 = v.iter().sum();
    json!({
        "frames": n,
        "total": total,
        "mean": if n == 0 { 0.0 } else { total / n as f64 },
        "p50": pct(0.5),
        "p95": pct(0.95),
        "max": pct(1.0),
    })
}

/// The process's peak resident memory in MiB, where the OS tells us cheaply.
fn peak_rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: f64 = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kb / 1024.0)
}

/// Write everything recorded to the `APPROBO_BENCH` file, saying which interface
/// ran.
pub fn finish(ui: &str) -> Result<(), String> {
    let Some(m) = perf() else {
        return Ok(());
    };
    let p = m.lock().map_err(|e| e.to_string())?;
    let mut doc = json!({
        "ui": ui,
        "scenario_version": SCENARIO_VERSION,
        "total_ms": ms(p.t0.elapsed()),
        "marks": p.marks,
        "phases": p.phases,
        "info": p.info,
    });
    if let Some(rss) = peak_rss_mb() {
        doc["peak_rss_mb"] = json!(rss);
    }
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    std::fs::write(&p.out, text).map_err(|e| format!("{}: {e}", p.out.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_frames() {
        let s = summarize(&[4.0, 1.0, 3.0, 2.0, 10.0]);
        assert_eq!(s["frames"], 5);
        assert_eq!(s["total"], 20.0);
        assert_eq!(s["mean"], 4.0);
        assert_eq!(s["p50"], 3.0);
        assert_eq!(s["max"], 10.0);
        assert_eq!(summarize(&[])["p95"], 0.0);
    }

    #[test]
    fn steps_follow_the_scenario() {
        let s = steps();
        let want: usize = SCENARIO.iter().map(|p| p.keys.len() * p.repeat).sum();
        assert_eq!(s.len(), want);
        assert_eq!(&s[..3], &[(0, WHEEL_DOWN), (0, IDLE), (0, IDLE)]);
        let hunk = SCENARIO.iter().position(|p| p.name == "next_hunk").unwrap();
        assert!(s.contains(&(hunk, "j")));
        let jump = SCENARIO.iter().position(|p| p.name == "jump_ends").unwrap();
        let first = s.iter().position(|(i, _)| *i == jump).unwrap();
        assert_eq!(
            &s[first..first + 3],
            &[(jump, "G"), (jump, "g"), (jump, "G")]
        );
    }
}
