// SPDX-License-Identifier: GPL-3.0-or-later
//! The background highlighter both interfaces use: loads the language registry
//! and highlights files one by one, so the review appears before highlighting ends.

use crate::diff::{FileDiff, FileHl};
pub use crate::highlight::REG;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// Files longer than this are only partly highlighted.
pub const MAX_HL_LINES: usize = 50_000;

/// Lines packed into a single contiguous allocation to avoid cloning up to
/// `MAX_HL_LINES` separate `String`s on the UI thread.
struct PackedLines {
    buf: String,
    ends: Vec<usize>,
}

impl PackedLines {
    fn from_slice(lines: &[String]) -> Self {
        let upto = hl_limit(lines);
        if upto == 0 {
            return Self {
                buf: String::new(),
                ends: Vec::new(),
            };
        }
        let slice = &lines[..upto];
        let total_bytes: usize = slice.iter().map(String::len).sum();
        let mut buf = String::with_capacity(total_bytes);
        let mut ends = Vec::with_capacity(slice.len());
        for line in slice {
            buf.push_str(line);
            ends.push(buf.len());
        }
        Self { buf, ends }
    }

    fn first(&self) -> Option<&str> {
        let end = *self.ends.first()?;
        Some(&self.buf[..end])
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.ends.len()
    }

    fn into_lines(self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.ends.len());
        let mut start = 0;
        for end in self.ends {
            out.push(self.buf[start..end].to_owned());
            start = end;
        }
        out
    }
}

fn hl_limit(lines: &[String]) -> usize {
    let n = lines.len().min(MAX_HL_LINES);
    lines[..n].iter().position(|l| l.len() > 5000).unwrap_or(n)
}

/// A file to highlight in the background.
pub struct HlJob {
    file: usize,
    path: String,
    old: PackedLines,
    new: PackedLines,
}

/// Receiver for background highlight results. Dropping it cancels the worker
/// thread before it starts highlighting the next file.
pub struct HlReceiver {
    rx: mpsc::Receiver<(usize, FileHl)>,
    cancel: Arc<AtomicBool>,
}

impl HlReceiver {
    /// An already-disconnected receiver that never yields results (for tests).
    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            rx: mpsc::channel().1,
            cancel: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn try_recv(&self) -> Result<(usize, FileHl), mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for HlReceiver {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// One job per file of the review.
pub fn hl_jobs(files: &[FileDiff]) -> Vec<HlJob> {
    files
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.binary)
        .map(|(i, f)| HlJob {
            file: i,
            path: f.path.clone(),
            old: PackedLines::from_slice(&f.old),
            new: PackedLines::from_slice(&f.new),
        })
        .collect()
}

/// Run [`run_highlighter`] on a thread of its own, with the 8 MiB of stack the main
/// thread gets (see `build.rs`). A spawned thread's default is 2 MiB, and some
/// grammars come close to that in a debug build.
#[cfg(feature = "tui")]
pub fn spawn_highlighter(jobs: Vec<HlJob>, wake: impl Fn() + Send + 'static) -> HlReceiver {
    spawn_highlighter_with_theme(jobs, None, wake)
}

/// Like [`spawn_highlighter`], optionally overriding the syntax theme (e.g. `"light-plus"`
/// for the light GUI palette).
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn spawn_highlighter_with_theme(
    jobs: Vec<HlJob>,
    theme: Option<String>,
    wake: impl Fn() + Send + 'static,
) -> HlReceiver {
    let builder = std::thread::Builder::new()
        .name("highlighter".into())
        .stack_size(8 << 20);
    spawn_with_builder(builder, jobs, theme, wake)
}

fn spawn_with_builder(
    builder: std::thread::Builder,
    jobs: Vec<HlJob>,
    theme: Option<String>,
    wake: impl Fn() + Send + 'static,
) -> HlReceiver {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    if builder
        .spawn(move || run_highlighter(jobs, theme.as_deref(), tx, &worker_cancel, wake))
        .is_err()
    {
        cancel.store(true, Ordering::Relaxed);
    }
    HlReceiver { rx, cancel }
}

/// Highlight every job, sending results as they finish. `wake` is called after the
/// registry loads and after each file, so the interface can redraw.
fn run_highlighter(
    jobs: Vec<HlJob>,
    theme: Option<&str>,
    tx: mpsc::Sender<(usize, FileHl)>,
    cancel: &AtomicBool,
    wake: impl Fn(),
) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let reg = crate::highlight::registry();
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    wake();
    for j in jobs {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let first = j.new.first().or(j.old.first());
        let Some(lang) = reg.lang_for(&j.path, first) else {
            continue;
        };
        let old_lines = j.old.into_lines();
        let old = reg.highlight_with_theme(&lang, &old_lines, old_lines.len(), theme);
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let new_lines = j.new.into_lines();
        let new = reg.highlight_with_theme(&lang, &new_lines, new_lines.len(), theme);
        let hl = FileHl { old, new, lang };
        if tx.send((j.file, hl)).is_err() {
            return;
        }
        wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn hl_jobs_caps_cloned_lines_at_max_hl_lines() {
        let mut f = crate::diff::build_file(crate::diff::Versions {
            path: "big.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"x\n".to_vec(),
            new: Some(b"y\n".to_vec()),
        })
        .unwrap();
        f.old = vec!["x".to_owned(); MAX_HL_LINES + 123];
        f.new = vec!["y".to_owned(); MAX_HL_LINES + 456];
        let jobs = hl_jobs(&[f]);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].old.len(), MAX_HL_LINES);
        assert_eq!(jobs[0].new.len(), MAX_HL_LINES);
    }

    #[test]
    fn run_highlighter_stops_immediately_when_cancelled() {
        let jobs = vec![
            HlJob {
                file: 0,
                path: "unknown.totallyunknownext".into(),
                old: PackedLines::from_slice(&["plain".into()]),
                new: PackedLines::from_slice(&["plain".into()]),
            },
            HlJob {
                file: 1,
                path: "a.rs".into(),
                old: PackedLines::from_slice(&["fn a() {}".into()]),
                new: PackedLines::from_slice(&["fn a() {}".into()]),
            },
        ];
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(true);
        let wakes = AtomicUsize::new(0);
        run_highlighter(jobs, None, tx, &cancel, || {
            wakes.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn hl_jobs_stops_before_oversized_lines_and_packs_losslessly() {
        let mut f = crate::diff::build_file(crate::diff::Versions {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"x\n".to_vec(),
            new: Some(b"y\n".to_vec()),
        })
        .unwrap();
        let orig_old = vec![
            "fn a() {}\n".to_owned(),
            String::new(),
            "let x = 1;\r\n".to_owned(),
            "no eol".to_owned(),
        ];
        f.old = orig_old.clone();
        f.new = vec![
            "ok\n".to_owned(),
            "z".repeat(5001),
            "after minified\n".to_owned(),
        ];
        let mut jobs = hl_jobs(&[f]);
        assert_eq!(jobs.len(), 1);
        let job = jobs.pop().unwrap();
        assert_eq!(job.old.into_lines(), orig_old);
        assert_eq!(job.new.into_lines(), vec!["ok\n".to_owned()]);
    }

    #[test]
    fn spawn_highlighter_handles_thread_spawn_failure_without_panic() {
        let builder = std::thread::Builder::new().stack_size(usize::MAX);
        let rx = spawn_with_builder(builder, Vec::new(), None, || {});
        assert!(rx.cancel.load(Ordering::Relaxed));
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn dropping_hl_receiver_sets_cancel_flag() {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let handle = HlReceiver {
            rx,
            cancel: Arc::clone(&cancel),
        };
        assert!(!cancel.load(Ordering::Relaxed));
        drop(handle);
        assert!(cancel.load(Ordering::Relaxed));
        drop(tx);
    }
}
