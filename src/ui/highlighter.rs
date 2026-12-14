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

/// A file to highlight in the background.
pub struct HlJob {
    file: usize,
    path: String,
    old: Vec<String>,
    new: Vec<String>,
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
        .map(|(i, f)| {
            let old_upto = f.old.len().min(MAX_HL_LINES);
            let new_upto = f.new.len().min(MAX_HL_LINES);
            HlJob {
                file: i,
                path: f.path.clone(),
                old: f.old[..old_upto].to_vec(),
                new: f.new[..new_upto].to_vec(),
            }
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
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    std::thread::Builder::new()
        .name("highlighter".into())
        .stack_size(8 << 20)
        .spawn(move || run_highlighter(jobs, theme.as_deref(), tx, &worker_cancel, wake))
        .expect("start the highlighter thread");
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
        let first = j.new.first().or(j.old.first()).map(String::as_str);
        let Some(lang) = reg.lang_for(&j.path, first) else {
            continue;
        };
        let old = reg.highlight_with_theme(&lang, &j.old, j.old.len(), theme);
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let new = reg.highlight_with_theme(&lang, &j.new, j.new.len(), theme);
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
                old: vec!["plain".into()],
                new: vec!["plain".into()],
            },
            HlJob {
                file: 1,
                path: "a.rs".into(),
                old: vec!["fn a() {}".into()],
                new: vec!["fn a() {}".into()],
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
