// SPDX-License-Identifier: GPL-3.0-or-later
//! Review state shared by both interfaces: the files and their decisions, which hunk
//! is selected, folded files, full-file views and the general message. Interfaces
//! only draw it and turn input into these calls; an `Effect` tells them what to
//! focus or open next.

use crate::checks::Checks;
use crate::config::ReviewConfig;
use crate::diff::{self, DLine, Decision, FileDiff, Hunk, LineComment, SuggestedEdit};
use crate::followup::{self, Asked, Linked};
use crate::git::Source;
use crate::notes;
use crate::risk::{self, Insight};
use crate::turn::TurnInfo;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc;

/// What submitting produced.
pub struct Submitted {
    /// The feedback for the agent, if there's anything to act on.
    pub message: Option<String>,
    /// What the review asked for, to show again in the next review of the session.
    pub asked: Vec<Asked>,
    /// The review to post to the pull request, when it goes to one.
    pub github: Option<serde_json::Value>,
}

/// What the interface should do after an action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    None,
    /// Ask for the hunk's note (a reason, a comment).
    HunkNote(usize, usize),
    /// Ask for the whole-file note.
    FileNote(usize),
    /// Binary files can't be shown in full.
    Binary,
    /// Only Markdown, SVG and notebook files have a rendered view (the window's alone).
    #[cfg(any(feature = "gui", test))]
    NotRenderable,
    /// Asking for a commit needs the working tree; this review is feedback only.
    ReadOnly,
    /// Ask for the text of a line comment: file, hunk, comment index.
    LineNote(usize, usize, usize),
    /// The hunk has no lines to point at (a binary file, a rename alone).
    NoLines,
}

/// Lines picked for a comment: `anchor` to `cursor`, in either order, as indices into
/// one hunk's `lines`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LineSel {
    pub fi: usize,
    pub hi: usize,
    pub anchor: usize,
    pub cursor: usize,
    /// Preferred side in split view (`false` = old/left, `true` = new/right).
    pub right: bool,
}

/// Context for editing a [`SuggestedEdit`] in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuggestTarget {
    pub fi: usize,
    pub hi: usize,
    /// `None` for the whole hunk, or `Some((first, last))` for a line selection.
    pub range: Option<(usize, usize)>,
    /// Text the suggestion replaces (new-side code, empty for deleted-only lines).
    pub original: String,
    /// Buffer initial contents.
    pub prefill: String,
    /// Index in `h.suggestions` if updating an existing suggestion.
    pub existing: Option<usize>,
}

impl LineSel {
    /// First and last line, in order.
    pub fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    /// Whether line `li` of hunk `hi` of file `fi` is picked.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn contains(&self, fi: usize, hi: usize, li: usize) -> bool {
        let (a, b) = self.range();
        (fi, hi) == (self.fi, self.hi) && (a..=b).contains(&li)
    }
}

type RiskResult = Vec<(String, Vec<risk::Flag>)>;

/// The state of one review, shared by both interfaces: the files and decisions,
/// the selection, folds, views and line mode.
pub struct Review {
    pub files: Vec<FileDiff>,
    /// What's being reviewed. Read-only sources only produce feedback.
    pub source: Source,
    /// (file index, hunk index) for every hunk, in display order.
    flat: Vec<(usize, usize)>,
    sel: usize,
    pub collapsed: HashSet<usize>,
    /// `(file_index, hunk_index)` pairs folded in the view (e.g. pure moved or mechanical hunks).
    pub collapsed_hunks: HashSet<(usize, usize)>,
    /// Files shown in full: their unchanged blocks between hunks.
    pub full: HashMap<usize, Vec<Vec<DLine>>>,
    /// Files whose rendered view is open (`P`): Markdown, SVG and notebooks.
    pub rendered: HashSet<usize>,
    pub general: String,
    /// Side-by-side view instead of unified.
    pub split: bool,
    /// Ignore whitespace-only changes when computing hunks (`b`).
    pub ignore_ws: bool,
    /// Line-diffing algorithm currently used for `self.files`.
    diff_algorithm: crate::config::DiffAlgorithm,
    /// What the agent said at the end of its turn, when known (hook reviews).
    pub agent_message: Option<String>,
    /// Which agent session made these changes, when the feedback goes back to one.
    pub session: Option<String>,
    /// Something was decided or written since the review opened.
    pub dirty: bool,
    /// The selection moved (or its file unfolded) and should be scrolled into view.
    moved: bool,
    /// Line mode: lines picked for a comment, in the selected hunk.
    pub lines: Option<LineSel>,
    /// The identifier highlighted wherever it appears in one file's code, as
    /// `(fi, identifier)`. See [`Review::highlight_in`].
    pub highlight: Option<(usize, String)>,
    /// A line a jump asked to bring into view, as `(fi, hi, li)`. The interface
    /// scrolls to it once the line is laid out, and then clears it.
    pub jump_line: Option<(usize, usize, usize)>,
    /// What the agent's transcript says about the turn, when known.
    pub turn: Option<TurnInfo>,
    /// Flags, noise and authorship, one per file.
    pub insight: Vec<Insight>,
    /// What the reviewer asked for in the session's previous review.
    pub prior: Vec<Asked>,
    /// Where each of `prior` lands in this review.
    pub linked: Linked,
    /// Rules to add to the project's rules file on submit.
    pub rules: Vec<String>,
    /// Whether the reviewer pressed `o` to ask for a commit, or to take the ask
    /// back. `None` leaves it to `commit_when_approved`: see [`Review::wants_commit`].
    pub commit: Option<bool>,
    pub cfg: ReviewConfig,
    /// The configured checks, running or done.
    pub checks: Checks,
    /// The agent's notes about its changes, placed on their hunks.
    pub notes: notes::Placed,
    /// Notes given with `--agent-context`: set before `prepare`.
    pub extra_notes: notes::NoteFile,
    /// Picks up notes the agent writes while the review is open.
    live: Option<notes::Live>,
    /// Follows the diff while the review is open (`--watch`).
    pub watch: Option<crate::watch::Watch>,
    /// Reload when the diff changes; without it a reload only happens on request.
    pub auto_reload: bool,
    /// The pull request this review is posted to on submit (`approbo pr --post`).
    pub github: Option<crate::github::Target>,
    /// Pick split or unified by the view's width (`layout = "auto"`).
    pub auto_split: bool,
    /// Monotonic counter bumped when draftable state (decisions, notes, comments,
    /// general message, rules) changes.
    pub rev: u64,
    /// Monotonic counter bumped when anything affecting row layout changes (folds,
    /// full-file mode, split toggle, notes, risk insights, or `rev`).
    pub view_rev: u64,
    /// Background full risk analysis (grammar lexing + `git grep` caller checks),
    /// paired with the `hunk_gen` snapshot it was computed against.
    risk_rx: Option<(u64, mpsc::Receiver<RiskResult>)>,
    /// Monotonic counter bumped whenever any file's hunk layout changes (split,
    /// recompute, draft replay, prepare). Used to discard stale `risk_rx` results.
    hunk_gen: u64,
}

impl Review {
    /// A review of `files`, starting in the split view when `split`.
    pub fn new(files: Vec<FileDiff>, split: bool, source: Source) -> Review {
        let flat = flat_of(&files);
        let insight = vec![Insight::default(); files.len()];
        let linked = Linked {
            by_file: vec![Vec::new(); files.len()],
            ..Linked::default()
        };
        // The last review of this session asked for a commit along with changes:
        // approving those changes grants it, unless the reviewer takes it back.
        let commit = match &source {
            Source::Session { id } if crate::hook_session::commit_next(id) => Some(true),
            _ => None,
        };
        Review {
            insight,
            linked,
            turn: None,
            prior: Vec::new(),
            rules: Vec::new(),
            commit,
            cfg: ReviewConfig::default(),
            checks: Checks::default(),
            notes: notes::Placed::default(),
            extra_notes: notes::NoteFile::default(),
            live: None,
            watch: None,
            auto_reload: false,
            github: None,
            auto_split: false,
            rev: 0,
            view_rev: 0,
            risk_rx: None,
            hunk_gen: 0,
            files,
            source,
            flat,
            sel: 0,
            collapsed: HashSet::new(),
            collapsed_hunks: HashSet::new(),
            full: HashMap::new(),
            rendered: HashSet::new(),
            general: String::new(),
            split,
            ignore_ws: false,
            diff_algorithm: crate::config::DiffAlgorithm::default(),
            agent_message: None,
            session: None,
            dirty: false,
            moved: true,
            lines: None,
            highlight: None,
            jump_line: None,
        }
    }

    // ---- analysis ---------------------------------------------------------

    /// Look the diff over before it's shown: flag what deserves attention, note who
    /// wrote each file, put the riskiest files first and the noise last (folded),
    /// and place the previous review's feedback over the hunks that answer it.
    /// Set `turn`, `prior` and `cfg` first.
    #[cfg(test)]
    pub fn prepare(&mut self, repo: &Path) {
        self.prepare_inner(repo, false, true);
    }

    /// Fast startup variant of [`Review::prepare`]: skips `giallo` grammar loading
    /// and `git grep` caller searches so the UI can open immediately, then pair with
    /// [`Review::start_risk`] to refine flags in the background.
    pub fn prepare_fast(&mut self, repo: &Path) {
        self.prepare_inner(repo, true, true);
    }

    fn prepare_inner(&mut self, repo: &Path, fast: bool, apply_cfg_alg: bool) {
        if apply_cfg_alg && self.diff_algorithm != self.cfg.diff_algorithm {
            self.diff_algorithm = self.cfg.diff_algorithm;
            self.recompute_file_hunks();
        }
        let insight = if fast {
            risk::analyze_fast(&self.files, &self.cfg)
        } else {
            let search = self.source.is_live().then_some(repo);
            risk::analyze(search, &self.files, &self.cfg)
        };
        self.finish_prepare(repo, insight);
    }

    fn finish_prepare(&mut self, repo: &Path, insight: Vec<Insight>) {
        self.insight = insight;
        if let Some(t) = &self.turn {
            for (f, ins) in self.files.iter().zip(&mut self.insight) {
                ins.author = t.subagent_authors(&f.path);
            }
        }
        let live = match self.live.take() {
            Some(l) => l,
            None => notes::Live::new(repo, std::mem::take(&mut self.extra_notes))
                .for_session(self.source.session_id()),
        };
        let raw_notes = live.read();
        let mut order: Vec<usize> = (0..self.files.len()).collect();
        if !raw_notes.tour.is_empty() {
            let tour_rank = |i: usize| {
                let f = &self.files[i];
                raw_notes
                    .tour
                    .iter()
                    .position(|s| s.path == f.path || f.old_path.as_deref() == Some(&s.path))
            };
            order.sort_by_key(|&i| {
                let ins = &self.insight[i];
                let rank = tour_rank(i);
                (
                    rank.is_none(),
                    rank.unwrap_or(usize::MAX),
                    ins.noise,
                    if self.cfg.risk_order {
                        std::cmp::Reverse(ins.max())
                    } else {
                        std::cmp::Reverse(None)
                    },
                )
            });
        } else if self.cfg.risk_order {
            order.sort_by_key(|&i| {
                let ins = &self.insight[i];
                (ins.noise, std::cmp::Reverse(ins.max()))
            });
        }
        let mut files: Vec<Option<FileDiff>> = std::mem::take(&mut self.files)
            .into_iter()
            .map(Some)
            .collect();
        let mut insight: Vec<Option<Insight>> = std::mem::take(&mut self.insight)
            .into_iter()
            .map(Some)
            .collect();
        for &i in &order {
            self.files.push(files[i].take().expect("each index once"));
            self.insight
                .push(insight[i].take().expect("each index once"));
        }
        self.flat = flat_of(&self.files);
        self.sel = 0;
        self.moved = true;
        diff::moves::annotate(&mut self.files);
        self.collapsed = (0..self.files.len())
            .filter(|&i| self.insight[i].noise)
            .collect();
        self.collapsed_hunks = pure_mechanical_hunks(&self.files);
        self.full.clear();
        self.rendered.clear();
        self.linked = followup::link(&self.prior, &self.files);
        // Noise sorts last, so the first file is noise only when all of them are:
        // keep that one open.
        self.collapsed.remove(&0);
        self.notes = notes::place(&raw_notes, &self.files);
        self.live = Some(live);
        self.hunk_gen = self.hunk_gen.wrapping_add(1);
        self.risk_rx = None;
        self.touch_view();
    }

    /// Recompute synchronous risk flags after hunk layout changes, preserving
    /// file authorship and invalidating any in-flight background risk pass.
    fn refresh_fast_risk(&mut self) {
        self.hunk_gen = self.hunk_gen.wrapping_add(1);
        self.risk_rx = None;
        let fresh = risk::analyze_fast(&self.files, &self.cfg);
        if self.insight.len() == fresh.len() {
            for (ins, new_ins) in self.insight.iter_mut().zip(fresh) {
                ins.flags = new_ins.flags;
                ins.noise = new_ins.noise;
            }
        } else {
            self.insight = fresh;
        }
    }

    /// Run full grammar-backed risk analysis and `git grep` caller checks on a
    /// background thread, waking the UI when refined flags arrive.
    pub fn start_risk(&mut self, repo: &Path, wake: impl Fn() + Send + 'static) {
        if self.files.is_empty() {
            return;
        }
        let search = self.source.is_live().then(|| repo.to_path_buf());
        let files: Vec<FileDiff> = self.files.iter().map(FileDiff::clone_for_risk).collect();
        let cfg = self.cfg.clone();
        let (tx, rx) = mpsc::channel();
        self.risk_rx = Some((self.hunk_gen, rx));
        let _ = std::thread::Builder::new()
            .name("approbo-risk".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let insights = risk::analyze(search.as_deref(), &files, &cfg);
                let out: Vec<(String, Vec<risk::Flag>)> = files
                    .into_iter()
                    .zip(insights)
                    .map(|(f, ins)| (f.path, ins.flags))
                    .collect();
                let _ = tx.send(out);
                wake();
            });
    }

    /// Whether background risk refinement is still running.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn risk_pending(&self) -> bool {
        self.risk_rx.is_some()
    }

    /// Run the configured checks in the background, for a live review.
    pub fn start_checks(&mut self, repo: &Path, wake: impl Fn() + Send + 'static) {
        if self.source.is_live() && self.checks.list.is_empty() {
            self.checks = Checks::start(repo, &self.cfg.checks, wake);
        }
    }

    /// Record a change to draftable state (decisions, notes, comments, general, rules).
    pub fn touch(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    /// Record a change to view layout only (folds, full-file, split, notes, insights).
    pub fn touch_view(&mut self) {
        self.view_rev = self.view_rev.wrapping_add(1);
    }

    /// Whether live notes polling is active (working-tree or session reviews).
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn live_active(&self) -> bool {
        self.source.is_live() && self.live.is_some()
    }

    /// Take in check results, live notes, and background risk analysis that arrived.
    /// Returns whether any did.
    pub fn poll(&mut self) -> bool {
        let mut any = self.checks.poll();
        if let Some((snap_gen, rx)) = &self.risk_rx {
            let snap_gen = *snap_gen;
            match rx.try_recv() {
                Ok(refined) => {
                    self.risk_rx = None;
                    if snap_gen == self.hunk_gen {
                        let mut by_path: HashMap<String, Vec<risk::Flag>> =
                            refined.into_iter().collect();
                        for (f, ins) in self.files.iter().zip(&mut self.insight) {
                            if let Some(flags) = by_path.remove(&f.path) {
                                ins.flags = flags;
                            }
                        }
                        self.touch_view();
                        any = true;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.risk_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.source.is_live()
            && let Some(n) = self.live.as_mut().and_then(notes::Live::changed)
        {
            self.notes = notes::place(&n, &self.files);
            self.touch_view();
            any = true;
        }
        any
    }

    /// Select the next (or previous) hunk the agent wrote a note on. False when
    /// there's none.
    pub fn next_noted(&mut self, forward: bool) -> bool {
        let noted = self.notes.noted_hunks();
        let pos: Vec<usize> = noted
            .iter()
            .filter_map(|p| self.flat.iter().position(|q| q == p))
            .collect();
        let pick = if forward {
            pos.iter().find(|&&i| i > self.sel).or(pos.first())
        } else {
            pos.iter().rev().find(|&&i| i < self.sel).or(pos.last())
        };
        match pick {
            Some(&i) => {
                self.select(i);
                true
            }
            None => false,
        }
    }

    /// Files that are noise (lockfiles, generated code).
    pub fn noise_files(&self) -> usize {
        self.insight.iter().filter(|i| i.noise).count()
    }

    /// Pure mechanical hunks (unchanged moves, formatting-only, reordered imports).
    pub fn mechanical_hunks(&self) -> usize {
        self.files
            .iter()
            .flat_map(|f| &f.hunks)
            .filter(|h| h.mechanical.as_ref().is_some_and(diff::Mechanical::is_pure))
            .count()
    }

    /// Approve every undecided pure mechanical hunk and collapse it.
    pub fn approve_mechanical(&mut self) -> usize {
        let mut n = 0;
        let mut folded = false;
        for (fi, f) in self.files.iter_mut().enumerate() {
            for (hi, h) in f.hunks.iter_mut().enumerate() {
                if h.mechanical.as_ref().is_some_and(diff::Mechanical::is_pure) {
                    if approve_pending_hunk(h) {
                        n += 1;
                    }
                    if self.collapsed_hunks.insert((fi, hi)) {
                        folded = true;
                    }
                }
            }
        }
        if self
            .lines
            .is_some_and(|l| self.collapsed_hunks.contains(&(l.fi, l.hi)))
        {
            self.lines = None;
        }
        if n > 0 {
            self.dirty = true;
            self.touch();
            if self
                .sel_pair()
                .is_some_and(|(fi, hi)| self.files[fi].hunks[hi].decision != Decision::Pending)
            {
                self.next_pending();
            }
        } else if folded {
            self.touch_view();
        }
        n
    }

    /// Jump to the next (or previous) step in the agent's guided tour.
    /// Returns `(step_number, total_steps, title)` when a tour is present.
    pub fn next_tour_step(&mut self, forward: bool) -> Option<(usize, usize, String)> {
        let len = self.notes.tour.len();
        if len == 0 {
            return None;
        }
        let cur = self.sel_pair();
        let cur_idx = cur.and_then(|(fi, hi)| {
            self.notes
                .tour
                .iter()
                .position(|s| s.file == fi && s.hunk.unwrap_or(0) == hi)
        });
        let next_idx = match (cur_idx, forward) {
            (Some(i), true) => (i + 1) % len,
            (Some(i), false) => (i + len - 1) % len,
            (None, true) => 0,
            (None, false) => len - 1,
        };
        let step = self.notes.tour[next_idx].clone();
        self.jump_to(step.file, step.hunk.unwrap_or(0), None, None);
        Some((step.number, len, step.title))
    }

    /// Fold or unfold hunk `hi` in file `fi`.
    pub fn toggle_hunk_fold(&mut self, fi: usize, hi: usize) {
        if !self.collapsed_hunks.remove(&(fi, hi)) {
            self.collapsed_hunks.insert((fi, hi));
        }
        self.moved = true;
        self.touch_view();
    }

    /// Approve every undecided hunk of the noise files and fold them.
    pub fn approve_noise(&mut self) -> usize {
        let mut n = 0;
        let mut folded = false;
        for (fi, f) in self.files.iter_mut().enumerate() {
            if !self.insight.get(fi).is_some_and(|i| i.noise) {
                continue;
            }
            for h in &mut f.hunks {
                if approve_pending_hunk(h) {
                    n += 1;
                }
            }
            if self.collapsed.insert(fi) {
                folded = true;
            }
        }
        if self.lines.is_some_and(|l| self.collapsed.contains(&l.fi)) {
            self.lines = None;
        }
        if n > 0 {
            self.dirty = true;
            self.touch();
            if self
                .sel_pair()
                .is_some_and(|(fi, hi)| self.files[fi].hunks[hi].decision != Decision::Pending)
            {
                self.next_pending();
            }
        } else if folded {
            self.touch_view();
        }
        n
    }

    // ---- rules ------------------------------------------------------------

    /// Start a project rule from the selected hunk's note, else its last line
    /// comment, else its file's note (empty when there's none). Returns its index.
    pub fn add_rule(&mut self) -> usize {
        let text = self
            .sel_pair()
            .map(|(fi, hi)| {
                let f = &self.files[fi];
                let h = &f.hunks[hi];
                let note = h.note.trim();
                if !note.is_empty() {
                    return note.to_owned();
                }
                if let Some(c) = h.written_comments().last() {
                    return c.text.trim().to_owned();
                }
                f.file_note().unwrap_or("").to_owned()
            })
            .unwrap_or_default();
        self.rules.push(text);
        self.dirty = true;
        self.touch();
        self.rules.len() - 1
    }

    /// Drop project rule `i` from the ones to add on submit.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn remove_rule(&mut self, i: usize) {
        if i < self.rules.len() {
            self.rules.remove(i);
            self.dirty = true;
            self.touch();
        }
    }

    /// Drop rules left empty.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn tidy_rules(&mut self) {
        let before = self.rules.len();
        self.rules.retain(|r| !r.trim().is_empty());
        if self.rules.len() != before {
            self.touch();
        }
    }

    // ---- watch mode -------------------------------------------------------

    /// A review of `files`, the diff as it is now, that keeps everything about this
    /// one that still applies: the turn, settings, general message and rules, and
    /// each decision, note and comment on a hunk that's still exactly the same.
    /// The selection stays on the same file. Notes are re-placed.
    #[cfg(test)]
    pub fn reloaded(&mut self, repo: &Path, files: Vec<FileDiff>) -> Review {
        self.reloaded_inner(repo, files, false)
    }

    /// Like [`Review::reloaded`], using [`Review::prepare_fast`] so interactive
    /// reloads don't block the UI thread on grammar loading or `git grep`.
    pub fn reloaded_fast(&mut self, repo: &Path, files: Vec<FileDiff>) -> Review {
        self.reloaded_inner(repo, files, true)
    }

    fn reloaded_inner(&mut self, repo: &Path, files: Vec<FileDiff>, fast: bool) -> Review {
        let mut new = Review::new(files, self.split, self.source.clone());
        new.cfg = self.cfg.clone();
        new.ignore_ws = self.ignore_ws;
        new.diff_algorithm = self.diff_algorithm;
        if new.ignore_ws || new.diff_algorithm != crate::config::DiffAlgorithm::default() {
            new.recompute_file_hunks();
        }
        new.carry_from(self);
        new.turn = self.turn.take();
        new.prior = std::mem::take(&mut self.prior);
        new.session = self.session.take();
        new.agent_message = self.agent_message.take();
        new.checks = std::mem::take(&mut self.checks);
        new.live = self.live.take();
        if new.live.is_none() {
            new.extra_notes = std::mem::take(&mut self.extra_notes);
        }
        new.github = self.github.take();
        new.prepare_inner(repo, fast, false);
        new.general = std::mem::take(&mut self.general);
        new.rules = std::mem::take(&mut self.rules);
        new.commit = self.commit;
        new.dirty = self.dirty;
        new.watch = self.watch.take();
        new.auto_reload = self.auto_reload;
        new.auto_split = self.auto_split;
        // Same folds and selection, by path.
        let path_of = |r: &Review, fi: usize| r.files.get(fi).map(|f| f.path.clone());
        let folded: HashSet<String> = self
            .collapsed
            .iter()
            .filter_map(|&fi| path_of(self, fi))
            .collect();
        for (fi, f) in new.files.iter().enumerate() {
            if folded.contains(&f.path) {
                new.collapsed.insert(fi);
            } else if self.files.iter().any(|o| o.path == f.path) {
                new.collapsed.remove(&fi);
            }
        }
        if let Some((fi, hi)) = self.sel_pair() {
            let path = path_of(self, fi);
            if let Some(nfi) = new
                .files
                .iter()
                .position(|f| Some(&f.path) == path.as_ref())
            {
                let nhi = hi.min(new.files[nfi].hunks.len().saturating_sub(1));
                new.select_quietly(nfi, nhi);
            }
        }
        // The highlight stays on its file, by path.
        if let Some((fi, ident)) = self.highlight.take()
            && let Some(path) = path_of(self, fi)
            && let Some(nfi) = new.files.iter().position(|f| f.path == path)
        {
            new.highlight = Some((nfi, ident));
        }
        new
    }

    /// Take over decisions from `old` for hunks of the same file whose lines are
    /// exactly the same, and whole-file notes of files that are still here.
    /// Must run before `prepare` (or be followed by `sync_after_draft_restore`)
    /// so derived indices stay aligned with any replayed splits.
    fn carry_from(&mut self, old: &Review) {
        let same = |a: &Hunk, b: &Hunk| {
            a.lines.len() == b.lines.len()
                && a.lines
                    .iter()
                    .zip(&b.lines)
                    .all(|(x, y)| x.kind == y.kind && x.text == y.text)
        };
        for f in &mut self.files {
            let Some(of) = old.files.iter().find(|o| o.path == f.path) else {
                continue;
            };
            if !of.split_ops.is_empty()
                && f.old_bytes == of.old_bytes
                && f.new_bytes == of.new_bytes
            {
                let mut hunks = f.hunks.clone();
                let mut ok = true;
                for &shi in &of.split_ops {
                    if let Some(parts) = hunks.get(shi).and_then(diff::split_hunk) {
                        hunks.splice(shi..=shi, parts);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    f.hunks = hunks;
                    f.split_ops.clone_from(&of.split_ops);
                }
            }
            if f.file_mode.is_none() && of.file_mode.is_some() {
                f.file_mode = of.file_mode;
                f.note.clone_from(&of.note);
            }
            let mut used = vec![false; of.hunks.len()];
            for h in &mut f.hunks {
                if h.decision != Decision::Pending
                    || !h.comments.is_empty()
                    || h.has_line_decisions()
                    || !h.suggestions.is_empty()
                {
                    continue;
                }
                let Some(i) = of
                    .hunks
                    .iter()
                    .enumerate()
                    .position(|(i, oh)| !used[i] && same(oh, h))
                else {
                    continue;
                };
                used[i] = true;
                let oh = &of.hunks[i];
                h.decision = oh.decision;
                h.note.clone_from(&oh.note);
                h.comments.clone_from(&oh.comments);
                h.suggestions.clone_from(&oh.suggestions);
                for (dl, ol) in h.lines.iter_mut().zip(&oh.lines) {
                    dl.decision = ol.decision;
                }
            }
        }
    }

    /// Re-sync cached indices, links, notes, risk flags and gaps after restoring
    /// a draft or carrying splits.
    pub fn sync_after_draft_restore(&mut self) {
        diff::moves::annotate(&mut self.files);
        self.flat = flat_of(&self.files);
        self.linked = followup::link(&self.prior, &self.files);
        for (&fi, gaps) in &mut self.full {
            if let Some(f) = self.files.get(fi) {
                *gaps = f.gaps();
            }
        }
        self.collapsed_hunks = pure_mechanical_hunks(&self.files);
        if let Some(live) = &self.live {
            self.notes = notes::place(&live.read(), &self.files);
        }
        self.refresh_fast_risk();
        self.sel = self.sel.min(self.flat.len().saturating_sub(1));
        self.touch_view();
    }

    // ---- selection --------------------------------------------------------

    /// The selected hunk, as (file index, hunk index).
    pub fn sel_pair(&self) -> Option<(usize, usize)> {
        self.flat.get(self.sel).copied()
    }

    /// The index of the selected hunk's file.
    pub fn cur_file(&self) -> Option<usize> {
        self.sel_pair().map(|p| p.0)
    }

    /// Whether the selection moved since the last call; the interface scrolls to it.
    pub fn take_moved(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }

    /// Select by position in display order (clamped), unfolding its file.
    pub fn select(&mut self, i: usize) {
        if self.flat.is_empty() {
            return;
        }
        self.sel = i.min(self.flat.len() - 1);
        self.moved = true;
        if let Some(fi) = self.cur_file()
            && self.collapsed.remove(&fi)
        {
            self.touch_view();
        }
        self.keep_lines();
    }

    /// Select without scrolling or unfolding, e.g. for a click on a visible hunk.
    pub fn select_quietly(&mut self, fi: usize, hi: usize) {
        if let Some(i) = self.flat.iter().position(|&p| p == (fi, hi)) {
            self.sel = i;
        }
        self.keep_lines();
    }

    /// Line mode only lasts while its hunk is selected.
    fn keep_lines(&mut self) {
        if self
            .lines
            .is_some_and(|l| Some((l.fi, l.hi)) != self.sel_pair())
        {
            self.lines = None;
        }
    }

    /// Select the first hunk of file `fi`.
    pub fn select_file(&mut self, fi: usize) {
        if let Some(i) = self.flat.iter().position(|p| p.0 == fi) {
            self.select(i);
        }
    }

    /// Select hunk `(fi, hi)`, unfolding its file and scrolling it into view.
    pub fn select_hunk(&mut self, fi: usize, hi: usize) {
        if let Some(i) = self.flat.iter().position(|&p| p == (fi, hi)) {
            self.select(i);
        } else {
            self.select_file(fi);
        }
    }

    /// Select the next hunk.
    pub fn next(&mut self) {
        self.select(self.sel + 1);
    }

    /// Select the previous hunk.
    pub fn prev(&mut self) {
        self.select(self.sel.saturating_sub(1));
    }

    /// Select the first hunk.
    pub fn first(&mut self) {
        self.select(0);
    }

    /// Select the last hunk.
    pub fn last(&mut self) {
        self.select(usize::MAX);
    }

    /// Select the first hunk of the next file.
    pub fn next_file(&mut self) {
        if let Some(fi) = self.cur_file() {
            self.select_file((fi + 1).min(self.files.len() - 1));
        }
    }

    /// Select the first hunk of the previous file.
    pub fn prev_file(&mut self) {
        if let Some(fi) = self.cur_file() {
            self.select_file(fi.saturating_sub(1));
        }
    }

    /// The next undecided hunk after the selection, wrapping around.
    pub fn next_pending(&mut self) {
        let n = self.flat.len();
        for k in 1..=n {
            let i = (self.sel + k) % n;
            let (fi, hi) = self.flat[i];
            if self.files[fi].hunks[hi].decision == Decision::Pending {
                self.select(i);
                return;
            }
        }
    }

    // ---- decisions --------------------------------------------------------

    /// Decide the selected hunk (or the picked lines when line mode is active);
    /// deciding the same again clears it. Approving a whole hunk moves on to the
    /// next undecided hunk.
    pub fn set_decision(&mut self, d: Decision) -> Effect {
        if self.lines.is_some() && matches!(d, Decision::Approve | Decision::Reject) {
            return self.set_line_decision(d);
        }
        let Some((fi, hi)) = self.sel_pair() else {
            return Effect::None;
        };
        self.lines = None;
        let h = &mut self.files[fi].hunks[hi];
        let had_line_dec = h.has_line_decisions();
        h.decision = if h.decision == d && !had_line_dec {
            Decision::Pending
        } else {
            d
        };
        for l in &mut h.lines {
            l.decision = None;
        }
        let dec = h.decision;
        self.dirty = true;
        self.touch();
        match dec {
            Decision::Reject | Decision::Comment | Decision::Ask => Effect::HunkNote(fi, hi),
            Decision::Approve => {
                self.next_pending();
                Effect::None
            }
            Decision::Pending => Effect::None,
        }
    }

    /// Apply `d` (`Approve` or `Reject`) to the active line selection.
    fn set_line_decision(&mut self, d: Decision) -> Effect {
        let Some(l) = self.lines else {
            return Effect::None;
        };
        let split = self.is_file_split(l.fi);
        let targets = line_targets(&self.files[l.fi].hunks[l.hi], l.range(), split);
        if targets.is_empty() {
            return Effect::None;
        }
        let (first, last) = l.range();
        let h = &mut self.files[l.fi].hunks[l.hi];
        materialize_hunk_decision(h);
        let all_same = targets.iter().all(|&i| h.lines[i].decision == Some(d));
        let new_dec = if all_same { None } else { Some(d) };
        for &i in &targets {
            h.lines[i].decision = new_dec;
        }
        h.sync_decision_from_lines();
        let hunk_approved = h.decision == Decision::Approve;
        let note_ci = if new_dec == Some(Decision::Reject) {
            let ci = ensure_line_comment(h, first, last);
            Some(ci)
        } else {
            None
        };
        self.lines = None;
        self.dirty = true;
        self.touch();
        if let Some(ci) = note_ci {
            Effect::LineNote(l.fi, l.hi, ci)
        } else if hunk_approved {
            self.next_pending();
            Effect::None
        } else {
            Effect::None
        }
    }

    /// Back to undecided (or clear line decisions on the picked lines in line mode).
    pub fn clear(&mut self) {
        if let Some(l) = self.lines {
            let split = self.is_file_split(l.fi);
            let targets = line_targets(&self.files[l.fi].hunks[l.hi], l.range(), split);
            if targets.is_empty() {
                return;
            }
            let h = &mut self.files[l.fi].hunks[l.hi];
            materialize_hunk_decision(h);
            for &i in &targets {
                h.lines[i].decision = None;
            }
            h.sync_decision_from_lines();
            self.lines = None;
            self.dirty = true;
            self.touch();
            return;
        }
        let Some((fi, hi)) = self.sel_pair() else {
            return;
        };
        let h = &mut self.files[fi].hunks[hi];
        if h.decision != Decision::Pending || h.has_line_decisions() {
            h.decision = Decision::Pending;
            for l in &mut h.lines {
                l.decision = None;
            }
            self.touch();
        }
    }

    /// Whole-file actions. Approve/Reject set every hunk (doing it again clears them);
    /// Comment toggles a note about the file without touching hunk decisions.
    /// Approving a file folds it and moves on to the next undecided hunk.
    pub fn file_action(&mut self, fi: usize, d: Decision) -> Effect {
        if fi >= self.files.len() {
            return Effect::None;
        }
        self.dirty = true;
        self.touch();
        let f = &mut self.files[fi];
        match d {
            Decision::Approve | Decision::Reject => {
                let undo = f
                    .hunks
                    .iter()
                    .all(|h| h.decision == d && !h.has_line_decisions());
                let new = if undo { Decision::Pending } else { d };
                for h in &mut f.hunks {
                    h.decision = new;
                    for l in &mut h.lines {
                        l.decision = None;
                    }
                }
                if d == Decision::Reject {
                    f.file_mode = (!undo).then_some(Decision::Reject);
                    self.lines = None;
                    if !undo {
                        return Effect::FileNote(fi);
                    }
                } else if f.file_mode == Some(Decision::Reject) {
                    f.file_mode = None;
                }
                self.lines = None;
                if d == Decision::Approve && !undo {
                    if let Some(last) = self.flat.iter().rposition(|p| p.0 == fi)
                        && self.sel != last
                    {
                        self.sel = last;
                        self.moved = true;
                    }
                    self.next_pending();
                    // Fold it, unless nothing else is left and it's still selected.
                    if self.cur_file() != Some(fi) {
                        self.collapsed.insert(fi);
                    }
                }
                Effect::None
            }
            Decision::Comment => {
                if f.file_mode == Some(Decision::Comment) {
                    f.file_mode = None;
                    Effect::None
                } else {
                    f.file_mode = Some(Decision::Comment);
                    Effect::FileNote(fi)
                }
            }
            _ => Effect::None,
        }
    }

    /// Approve every hunk that has no decision yet (`Ctrl+A`).
    pub fn approve_all_pending(&mut self) {
        let mut any = false;
        for h in self.files.iter_mut().flat_map(|f| &mut f.hunks) {
            if approve_pending_hunk(h) {
                any = true;
            }
        }
        if any {
            self.dirty = true;
            self.touch();
        }
    }

    /// Split the selected hunk into smaller sub-hunks at internal context boundaries.
    /// Returns `Some((fi, hi, part_count))` on success.
    pub fn split_hunk(&mut self) -> Option<(usize, usize, usize)> {
        let (fi, hi) = self.sel_pair()?;
        let parts = diff::split_hunk(&self.files[fi].hunks[hi])?;
        let count = parts.len();
        let added = count.saturating_sub(1);
        let old_hunk = self.files[fi].hunks[hi].clone();
        self.files[fi].hunks.splice(hi..=hi, parts);
        self.files[fi].split_ops.push(hi);
        self.shift_after_split(fi, hi, added, &old_hunk);
        self.hunk_gen = self.hunk_gen.wrapping_add(1);
        self.risk_rx = None;
        self.flat = flat_of(&self.files);
        self.select_quietly(fi, hi);
        self.moved = true;
        self.dirty = true;
        self.touch();
        Some((fi, hi, count))
    }

    /// Why [`Review::split_hunk`] just refused to split the selected hunk.
    pub fn split_refusal(&self) -> &'static str {
        match self.sel_pair() {
            Some((fi, hi)) if diff::can_split_hunk(&self.files[fi].hunks[hi]) => {
                "this hunk's suggested edit changes lines between its parts, so splitting \
                 would lose it"
            }
            _ => "this hunk has a single change and cannot be split",
        }
    }

    /// Keep cached indices in sync when hunk `(fi, hi)` was replaced by `1 + added` hunks.
    fn shift_after_split(&mut self, fi: usize, hi: usize, added: usize, old_hunk: &Hunk) {
        if self.full.contains_key(&fi) {
            self.full.insert(fi, self.files[fi].gaps());
        }
        shift_hunk_set(&mut self.collapsed_hunks, fi, hi, added);
        if let Some(ins) = self.insight.get_mut(fi) {
            let hunks = &self.files[fi].hunks;
            for flag in &mut ins.flags {
                match flag.hunk {
                    Some(h) if h > hi => flag.hunk = Some(h + added),
                    Some(h) if h == hi => {
                        let remapped =
                            flag.line
                                .and_then(|li| old_hunk.lines.get(li))
                                .and_then(|ol| {
                                    (hi..=hi + added).find_map(|sub| {
                                        hunks[sub]
                                            .lines
                                            .iter()
                                            .position(|nl| {
                                                nl.kind == ol.kind
                                                    && nl.old_no == ol.old_no
                                                    && nl.new_no == ol.new_no
                                            })
                                            .map(|new_li| (sub, new_li))
                                    })
                                });
                        match remapped {
                            Some((sub, new_li)) => {
                                flag.hunk = Some(sub);
                                flag.line = Some(new_li);
                            }
                            None => {
                                flag.hunk = None;
                                flag.line = None;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.linked = followup::link(&self.prior, &self.files);
        if let Some(notes) = self.notes.by_file.get_mut(fi) {
            let hunks = &self.files[fi].hunks;
            for (nh, note) in notes.iter_mut() {
                if *nh == Some(hi) {
                    if let Some([a, _]) = note.new_range {
                        let at = a.saturating_sub(1);
                        *nh =
                            (hi..=hi + added).min_by_key(|&sub| span_dist(&hunks[sub].ctx_new, at));
                    } else if let Some([a, _]) = note.old_range {
                        let at = a.saturating_sub(1);
                        *nh =
                            (hi..=hi + added).min_by_key(|&sub| span_dist(&hunks[sub].ctx_old, at));
                    }
                } else if let Some(h) = nh
                    && *h > hi
                {
                    *h += added;
                }
            }
        }
        if let Some(live) = &self.live {
            self.notes.tour = notes::place(&live.read(), &self.files).tour;
        } else {
            for step in &mut self.notes.tour {
                if step.file == fi
                    && let Some(h) = &mut step.hunk
                    && *h > hi
                {
                    *h += added;
                }
            }
        }
        if let Some(l) = self.lines
            && l.fi == fi
        {
            if l.hi == hi {
                self.lines = None;
            } else if l.hi > hi {
                self.lines = Some(LineSel {
                    hi: l.hi + added,
                    ..l
                });
            }
        }
        if let Some((jfi, jhi, jli)) = self.jump_line
            && jfi == fi
        {
            if jhi == hi {
                self.jump_line = None;
            } else if jhi > hi {
                self.jump_line = Some((jfi, jhi + added, jli));
            }
        }
    }

    /// Build a [`SuggestTarget`] for opening the inline suggested-edit buffer on the
    /// active line selection or selected hunk.
    pub fn prepare_suggest_edit(&mut self) -> Option<SuggestTarget> {
        let (fi, hi) = self.sel_pair()?;
        let range = if let Some(l) = self.lines.filter(|l| (l.fi, l.hi) == (fi, hi)) {
            let r = l.range();
            if self.is_file_split(fi) {
                Some(expand_split_range(&self.files[fi].hunks[hi], r))
            } else {
                Some(r)
            }
        } else {
            None
        };
        let h = &self.files[fi].hunks[hi];
        let existing = h.suggestions.iter().position(|s| s.range == range);
        if let Some(idx) = existing {
            let s = &h.suggestions[idx];
            return Some(SuggestTarget {
                fi,
                hi,
                range,
                original: s.original.clone(),
                prefill: s.edited.clone(),
                existing: Some(idx),
            });
        }
        let (original, prefill) = h.suggest_prefill(range)?;
        Some(SuggestTarget {
            fi,
            hi,
            range,
            original,
            prefill,
            existing: None,
        })
    }

    /// Build a [`SuggestTarget`] for editing an existing suggested edit `si`.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn prepare_existing_suggest_edit(
        &self,
        fi: usize,
        hi: usize,
        si: usize,
    ) -> Option<SuggestTarget> {
        let s = self.files.get(fi)?.hunks.get(hi)?.suggestions.get(si)?;
        Some(SuggestTarget {
            fi,
            hi,
            range: s.range,
            original: s.original.clone(),
            prefill: s.edited.clone(),
            existing: Some(si),
        })
    }

    /// Save (or remove, if unchanged) a suggested edit produced by the inline editor.
    /// Returns the index of the stored suggestion if one was kept.
    pub fn apply_suggest_edit(&mut self, target: &SuggestTarget, edited: String) -> Option<usize> {
        let h = self.files.get_mut(target.fi)?.hunks.get_mut(target.hi)?;
        let edited = edited.replace("\r\n", "\n");
        let sug = SuggestedEdit {
            range: target.range,
            original: target.original.clone(),
            edited,
        };
        let empty = sug.edited == sug.original || diff::format_suggested_diff(h, &sug).is_empty();
        if empty {
            if let Some(idx) = target.existing
                && idx < h.suggestions.len()
            {
                h.suggestions.remove(idx);
                self.dirty = true;
                self.touch();
            }
            self.lines = None;
            return None;
        }
        let idx = if let Some(idx) = target.existing
            && idx < h.suggestions.len()
        {
            h.suggestions[idx] = sug;
            idx
        } else {
            h.suggestions.push(sug);
            h.suggestions.len() - 1
        };
        if self
            .lines
            .is_some_and(|l| (l.fi, l.hi) == (target.fi, target.hi))
        {
            self.lines = None;
        }
        self.dirty = true;
        self.touch();
        Some(idx)
    }

    /// Delete suggested edit `si` from hunk `(fi, hi)`.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn remove_suggestion(&mut self, fi: usize, hi: usize, si: usize) {
        let Some(h) = self.files.get_mut(fi).and_then(|f| f.hunks.get_mut(hi)) else {
            return;
        };
        if si >= h.suggestions.len() {
            return;
        }
        h.suggestions.remove(si);
        self.dirty = true;
        self.touch();
    }

    // ---- line comments ----------------------------------------------------

    /// Lines of hunk (fi, hi) a comment can point at.
    fn code_lines(&self, fi: usize, hi: usize) -> Vec<usize> {
        let h = &self.files[fi].hunks[hi];
        (0..h.lines.len())
            .filter(|&i| h.lines[i].is_code())
            .collect()
    }

    /// Enter line mode on the selected hunk, at its first changed line; leave it if
    /// it's on.
    pub fn toggle_lines(&mut self) -> Effect {
        if self.lines.take().is_some() {
            return Effect::None;
        }
        let Some((fi, hi)) = self.sel_pair() else {
            return Effect::None;
        };
        if self.files[fi].binary {
            return Effect::Binary;
        }
        let h = &self.files[fi].hunks[hi];
        let code = self.code_lines(fi, hi);
        let start = code
            .iter()
            .copied()
            .find(|&i| h.lines[i].kind != diff::Kind::Ctx)
            .or(code.first().copied());
        let Some(li) = start else {
            return Effect::NoLines;
        };
        self.lines = Some(LineSel {
            fi,
            hi,
            anchor: li,
            cursor: li,
            right: h.lines[li].kind != diff::Kind::Del,
        });
        if self.collapsed_hunks.remove(&(fi, hi)) {
            self.touch_view();
        }
        self.moved = true;
        Effect::None
    }

    /// Go to line `li` of hunk `(fi, hi)`, highlighting `ident` in that file when
    /// given. The hunk is selected and the line is scrolled into view (see
    /// [`Review::jump_line`]); without a line, or past the hunk's end, the hunk alone
    /// is. Peek and Quick-Open jump here.
    pub fn jump_to(&mut self, fi: usize, hi: usize, li: Option<usize>, ident: Option<String>) {
        self.select_hunk(fi, hi);
        if self.sel_pair() != Some((fi, hi)) {
            return;
        }
        if self.collapsed_hunks.remove(&(fi, hi)) {
            self.touch_view();
        }
        if ident.is_some() {
            self.set_highlight(fi, ident);
        }
        self.jump_line = li
            .filter(|&li| li < self.files[fi].hunks[hi].lines.len())
            .map(|li| (fi, hi, li));
    }

    /// Highlight `ident` wherever it appears in file `fi`'s code, or with `None`,
    /// stop highlighting. Anything that isn't an identifier also stops it.
    pub fn set_highlight(&mut self, fi: usize, ident: Option<String>) {
        self.highlight = ident.filter(|s| crate::nav::is_ident(s)).map(|s| (fi, s));
    }

    /// Stop highlighting. Whether anything was highlighted.
    pub fn clear_highlight(&mut self) -> bool {
        self.highlight.take().is_some()
    }

    /// The identifier highlighted in file `fi`, if any. A highlight belongs to one
    /// file: the same name elsewhere may mean something else.
    pub fn highlight_in(&self, fi: usize) -> Option<&str> {
        self.highlight
            .as_ref()
            .filter(|(hfi, _)| *hfi == fi)
            .map(|(_, s)| s.as_str())
    }

    /// Move the line cursor. Extending grows the selection within the hunk; otherwise
    /// one line is picked, and moving past the hunk's edge goes on into the next or
    /// previous hunk. In split view, moves visually down/up the active side.
    pub fn move_line(&mut self, down: bool, extend: bool) {
        let Some(mut l) = self.lines else {
            return;
        };
        let next = if self.is_file_split(l.fi) {
            self.next_split_line(&l, down)
        } else {
            let code = self.code_lines(l.fi, l.hi);
            let pos = code.iter().position(|&i| i == l.cursor).unwrap_or(0);
            if down {
                code.get(pos + 1).copied()
            } else {
                pos.checked_sub(1).map(|p| code[p])
            }
        };
        match next {
            Some(li) => {
                l.cursor = li;
                if !extend {
                    l.anchor = li;
                }
                self.lines = Some(l);
            }
            None if extend => {}
            None => {
                // Into the neighboring hunk, if it has lines.
                let before = self.sel;
                if down {
                    self.next();
                } else {
                    self.prev();
                }
                let Some((fi, hi)) = self.sel_pair().filter(|_| self.sel != before) else {
                    self.lines = Some(l);
                    return;
                };
                let li = if self.is_file_split(fi) {
                    self.edge_split_line(fi, hi, down, l.right)
                } else {
                    let code = self.code_lines(fi, hi);
                    if down {
                        code.first().copied()
                    } else {
                        code.last().copied()
                    }
                };
                self.lines = li.map(|li| {
                    let right = match self.files[fi].hunks[hi].lines[li].kind {
                        diff::Kind::Del => false,
                        diff::Kind::Add => true,
                        diff::Kind::Ctx => l.right,
                    };
                    LineSel {
                        fi,
                        hi,
                        anchor: li,
                        cursor: li,
                        right,
                    }
                });
            }
        }
        self.moved = true;
    }

    /// Switch between the old (left) and new (right) side in split-view line mode.
    pub fn switch_line_side(&mut self, right: bool) {
        let Some(mut l) = self.lines else {
            return;
        };
        if !self.is_file_split(l.fi) {
            return;
        }
        let h = &self.files[l.fi].hunks[l.hi];
        let pairs = diff::split_pairs(&h.lines);
        let cur_row = pairs
            .iter()
            .position(|&(left, r)| left == Some(l.cursor) || r == Some(l.cursor))
            .unwrap_or(0);
        let pick = |row: usize| -> Option<usize> {
            let (left, r) = pairs[row];
            let cand = if right { r } else { left };
            cand.filter(|&li| h.lines[li].is_code())
        };
        // Prefer the opposite side on the same visual row, then expand outward.
        let found = (0..pairs.len()).find_map(|dist| {
            let after = cur_row.checked_add(dist).filter(|&r| r < pairs.len());
            let before = dist.gt(&0).then(|| cur_row.checked_sub(dist)).flatten();
            after.and_then(pick).or_else(|| before.and_then(pick))
        });
        l.right = right;
        if let Some(li) = found {
            l.cursor = li;
            l.anchor = li;
        }
        self.lines = Some(l);
        self.moved = true;
    }

    /// Next code line visually down/up on `l.right`'s side in split view.
    fn next_split_line(&self, l: &LineSel, down: bool) -> Option<usize> {
        let h = &self.files[l.fi].hunks[l.hi];
        let pairs = diff::split_pairs(&h.lines);
        let cur_row = pairs
            .iter()
            .position(|&(left, right)| left == Some(l.cursor) || right == Some(l.cursor))?;
        let pick = |row: usize| -> Option<usize> {
            let (left, right) = pairs[row];
            let cand = if l.right { right } else { left };
            cand.filter(|&li| h.lines[li].is_code())
        };
        if down {
            (cur_row + 1..pairs.len()).find_map(pick)
        } else {
            (0..cur_row).rev().find_map(pick)
        }
    }

    /// First (when `from_top`) or last code line on `right`'s side in split view,
    /// falling back to any code line on the opposite side.
    fn edge_split_line(&self, fi: usize, hi: usize, from_top: bool, right: bool) -> Option<usize> {
        let h = &self.files[fi].hunks[hi];
        let pairs = diff::split_pairs(&h.lines);
        let side = |p: diff::Pair| -> Option<usize> {
            let cand = if right { p.1 } else { p.0 };
            cand.filter(|&li| h.lines[li].is_code())
        };
        let either = |p: diff::Pair| -> Option<usize> {
            side(p).or_else(|| {
                let cand = if right { p.0 } else { p.1 };
                cand.filter(|&li| h.lines[li].is_code())
            })
        };
        if from_top {
            pairs
                .iter()
                .copied()
                .find_map(side)
                .or_else(|| pairs.iter().copied().find_map(either))
        } else {
            pairs
                .iter()
                .rev()
                .copied()
                .find_map(side)
                .or_else(|| pairs.iter().rev().copied().find_map(either))
        }
    }

    /// A click on line `li` of hunk (fi, hi): pick it, or extend the selection to it.
    pub fn click_line(&mut self, fi: usize, hi: usize, li: usize, extend: bool) {
        let Some(line) = self
            .files
            .get(fi)
            .and_then(|f| f.hunks.get(hi)?.lines.get(li))
        else {
            return;
        };
        let code = line.is_code();
        let right = line.kind != diff::Kind::Del;
        self.select_quietly(fi, hi);
        if !code {
            return;
        }
        self.lines = match self.lines {
            Some(l) if extend && (l.fi, l.hi) == (fi, hi) => Some(LineSel {
                cursor: li,
                right,
                ..l
            }),
            _ => Some(LineSel {
                fi,
                hi,
                anchor: li,
                cursor: li,
                right,
            }),
        };
    }

    /// Comment on the picked lines: a new comment, or the one already on exactly those
    /// lines. An undecided hunk becomes commented, so its change stays under review.
    pub fn comment_lines(&mut self) -> Effect {
        let Some(l) = self.lines.take() else {
            return Effect::None;
        };
        let (first, last) = l.range();
        let h = &mut self.files[l.fi].hunks[l.hi];
        let ci = ensure_line_comment(h, first, last);
        if h.decision == Decision::Pending && !h.has_line_decisions() {
            h.decision = Decision::Comment;
        }
        self.dirty = true;
        self.touch();
        Effect::LineNote(l.fi, l.hi, ci)
    }

    /// Delete a line comment. A hunk that was commented only through it goes back to
    /// undecided.
    pub fn remove_comment(&mut self, fi: usize, hi: usize, ci: usize) {
        let Some(h) = self.files.get_mut(fi).and_then(|f| f.hunks.get_mut(hi)) else {
            return;
        };
        if ci >= h.comments.len() {
            return;
        }
        h.comments.remove(ci);
        if h.decision == Decision::Comment
            && h.comments.is_empty()
            && h.note.trim().is_empty()
            && !h.has_suggestions()
        {
            h.decision = Decision::Pending;
        }
        self.dirty = true;
        self.touch();
    }

    /// Drop a line comment left empty, e.g. when its text box is cancelled.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn drop_if_empty(&mut self, fi: usize, hi: usize, ci: usize) {
        let empty = self
            .files
            .get(fi)
            .and_then(|f| f.hunks.get(hi)?.comments.get(ci))
            .is_some_and(|c| c.text.trim().is_empty());
        if empty {
            self.remove_comment(fi, hi, ci);
        }
    }

    // ---- view -------------------------------------------------------------

    /// Fold or unfold file `fi`.
    pub fn toggle_fold(&mut self, fi: usize) {
        if !self.collapsed.remove(&fi) {
            self.collapsed.insert(fi);
        }
        self.moved = true;
        self.touch_view();
    }

    /// Fold all files in `indices` if any is currently unfolded; otherwise unfold all of them.
    /// Returns `true` if the files are now folded, `false` if unfolded.
    pub fn toggle_fold_files(&mut self, indices: &[usize]) -> bool {
        let any_open = indices
            .iter()
            .any(|&fi| fi < self.files.len() && !self.collapsed.contains(&fi));
        for &fi in indices {
            if fi < self.files.len() {
                if any_open {
                    self.collapsed.insert(fi);
                } else {
                    self.collapsed.remove(&fi);
                }
            }
        }
        self.touch_view();
        any_open
    }

    /// Approve every pending hunk across `indices` (folder-level approve).
    /// Returns how many hunks were approved.
    pub fn approve_files(&mut self, indices: &[usize]) -> usize {
        let mut n = 0;
        for &fi in indices {
            let Some(f) = self.files.get_mut(fi) else {
                continue;
            };
            for h in &mut f.hunks {
                if approve_pending_hunk(h) {
                    n += 1;
                }
            }
        }
        if n > 0 {
            if self.lines.is_some_and(|l| indices.contains(&l.fi)) {
                self.lines = None;
            }
            self.dirty = true;
            self.touch();
            if self
                .sel_pair()
                .is_some_and(|(fi, hi)| self.files[fi].hunks[hi].decision != Decision::Pending)
            {
                self.next_pending();
            }
        }
        n
    }

    /// Show or hide the whole of file `fi` around its hunks (`f`).
    pub fn toggle_full(&mut self, fi: usize) -> Effect {
        if self.full.remove(&fi).is_none() {
            match self.files.get(fi) {
                Some(f) if !f.binary => {
                    self.full.insert(fi, f.gaps());
                }
                Some(_) => return Effect::Binary,
                None => return Effect::None,
            }
        }
        self.collapsed.remove(&fi);
        self.moved = true;
        self.touch_view();
        Effect::None
    }

    /// Open or close file `fi`'s rendered view (`P`): a Markdown document or an
    /// SVG drawing above its hunks. Only the window draws it.
    #[cfg(any(feature = "gui", test))]
    pub fn toggle_rendered(&mut self, fi: usize) -> Effect {
        let Some(f) = self.files.get(fi) else {
            return Effect::None;
        };
        if f.binary || crate::preview::render::kind(&f.path).is_none() {
            return Effect::NotRenderable;
        }
        if !self.rendered.remove(&fi) {
            self.rendered.insert(fi);
        }
        // Unlike `f`, this leaves the view where it is: the rendered view opens at
        // the top of the file, above the hunks.
        self.collapsed.remove(&fi);
        self.touch_view();
        Effect::None
    }

    /// Switch between the unified and the split view (`s`).
    pub fn toggle_split(&mut self) {
        self.split = !self.split;
        self.auto_split = false;
        self.moved = true;
        self.touch_view();
    }

    /// Whether file `fi` should be drawn side-by-side: split mode is on and the
    /// file has content on both sides (purely added or deleted files use full width).
    pub fn is_file_split(&self, fi: usize) -> bool {
        self.split && self.files.get(fi).is_some_and(|f| !f.is_one_sided())
    }

    /// Toggle ignoring whitespace-only changes (`b`), recomputing hunks while
    /// keeping existing decisions and notes on matching hunks.
    pub fn toggle_ignore_ws(&mut self) {
        self.ignore_ws = !self.ignore_ws;
        self.recompute_hunks();
    }

    /// Switch the line-diffing algorithm used for all files, recomputing hunks
    /// while preserving decisions and notes on matching hunks. Returns `true`
    /// if the algorithm changed.
    #[cfg(any(feature = "gui", test))]
    pub fn set_diff_algorithm(&mut self, alg: crate::config::DiffAlgorithm) -> bool {
        if self.diff_algorithm == alg {
            return false;
        }
        self.diff_algorithm = alg;
        self.recompute_hunks();
        true
    }

    /// Recompute hunks for every non-binary two-sided file using `self.ignore_ws`
    /// and `self.diff_algorithm`, preserving decisions/notes on matching hunks.
    /// Returns whether any draftable state (`split_ops` or unmatched hunk decisions,
    /// notes, comments, or suggestions) was discarded.
    fn recompute_file_hunks(&mut self) -> bool {
        let mut draft_changed = false;
        let same_hunk = |a: &Hunk, b: &Hunk| {
            a.lines.len() == b.lines.len()
                && a.lines
                    .iter()
                    .zip(&b.lines)
                    .all(|(x, y)| x.kind == y.kind && x.text == y.text)
        };
        for (fi, f) in self.files.iter_mut().enumerate() {
            if f.binary || f.old.is_empty() || f.new.is_empty() {
                continue;
            }
            let old_hunks = std::mem::take(&mut f.hunks);
            let mut mode_hunk = None;
            let old_content: Vec<Hunk> = old_hunks
                .into_iter()
                .filter(|h| {
                    if h.header == diff::MODE_CHANGED {
                        mode_hunk = Some(h.clone());
                        false
                    } else {
                        true
                    }
                })
                .collect();
            let mut new_hunks = if self.ignore_ws {
                diff::compute_hunks_ignore_ws_with(&f.old, &f.new, self.diff_algorithm)
            } else {
                diff::compute_hunks_with(&f.old, &f.new, self.diff_algorithm)
            };
            if new_hunks.is_empty() && mode_hunk.is_none() {
                if let Some(from) = &f.old_path
                    && f.old_bytes == f.new_bytes
                {
                    new_hunks.push(Hunk::placeholder(
                        "renamed, content unchanged",
                        format!("{from} -> {}", f.path),
                    ));
                } else {
                    new_hunks.push(Hunk::placeholder(
                        "whitespace changes hidden",
                        match crate::ui::keys::key(crate::ui::keys::Command::ToggleWhitespace) {
                            Some(k) => {
                                format!("Only whitespace changed in this file (press {k} to show)")
                            }
                            None => "Only whitespace changed in this file".to_owned(),
                        },
                    ));
                }
            }
            let mut used = vec![false; old_content.len()];
            for h in &mut new_hunks {
                if let Some(i) = old_content
                    .iter()
                    .enumerate()
                    .position(|(i, oh)| !used[i] && same_hunk(oh, h))
                {
                    used[i] = true;
                    h.decision = old_content[i].decision;
                    h.note.clone_from(&old_content[i].note);
                    h.comments.clone_from(&old_content[i].comments);
                    h.suggestions.clone_from(&old_content[i].suggestions);
                    for (dl, ol) in h.lines.iter_mut().zip(&old_content[i].lines) {
                        dl.decision = ol.decision;
                    }
                }
            }
            if old_content.iter().enumerate().any(|(i, oh)| {
                !used[i]
                    && (oh.decision != Decision::Pending
                        || !oh.note.is_empty()
                        || !oh.comments.is_empty()
                        || !oh.suggestions.is_empty()
                        || oh.has_line_decisions())
            }) {
                draft_changed = true;
            }
            if let Some(mh) = mode_hunk {
                new_hunks.insert(0, mh);
            }
            f.hunks = new_hunks;
            if !f.split_ops.is_empty() {
                f.split_ops.clear();
                draft_changed = true;
            }
            if self.full.contains_key(&fi) {
                self.full.insert(fi, f.gaps());
            }
        }
        draft_changed
    }

    fn recompute_hunks(&mut self) {
        let prev_sel = self.sel_pair();
        let draft_changed = self.recompute_file_hunks();
        diff::moves::annotate(&mut self.files);
        self.collapsed_hunks = pure_mechanical_hunks(&self.files);
        self.linked = followup::link(&self.prior, &self.files);
        if let Some(live) = &self.live {
            self.notes = notes::place(&live.read(), &self.files);
        } else {
            for (fi, notes) in self.notes.by_file.iter_mut().enumerate() {
                let Some(f) = self.files.get(fi) else {
                    continue;
                };
                for (nh, note) in notes.iter_mut() {
                    if let Some([a, _]) = note.new_range {
                        let at = a.saturating_sub(1);
                        *nh = (0..f.hunks.len())
                            .min_by_key(|&hi| span_dist(&f.hunks[hi].ctx_new, at));
                    } else if let Some([a, _]) = note.old_range {
                        let at = a.saturating_sub(1);
                        *nh = (0..f.hunks.len())
                            .min_by_key(|&hi| span_dist(&f.hunks[hi].ctx_old, at));
                    } else if nh.is_some_and(|h| h >= f.hunks.len()) {
                        *nh = None;
                    }
                }
            }
            for step in &mut self.notes.tour {
                if let Some(f) = self.files.get(step.file)
                    && step.hunk.is_some_and(|h| h >= f.hunks.len())
                {
                    step.hunk = None;
                }
            }
        }
        self.refresh_fast_risk();
        self.flat = flat_of(&self.files);
        if let Some((fi, hi)) = prev_sel {
            let max_hi = self
                .files
                .get(fi)
                .map_or(0, |f| f.hunks.len().saturating_sub(1));
            self.select_quietly(fi, hi.min(max_hi));
        } else {
            self.sel = self.sel.min(self.flat.len().saturating_sub(1));
        }
        self.lines = None;
        self.jump_line = None;
        self.moved = true;
        if draft_changed {
            self.touch();
        } else {
            self.touch_view();
        }
    }

    /// With `layout = "auto"`, use the split view when the view is `wide` enough,
    /// until the reviewer picks a view with `s`.
    pub fn fit_layout(&mut self, wide: bool) {
        if self.auto_split && self.split != wide {
            self.split = wide;
            self.moved = true;
            self.touch_view();
        }
    }

    // ---- outcome ----------------------------------------------------------

    /// How many hunks have each decision.
    pub fn counts(&self) -> diff::Counts {
        diff::counts(&self.files)
    }

    /// How many files still have at least one undecided hunk: what is left to review.
    #[cfg(any(feature = "gui", test))]
    pub fn files_pending(&self) -> usize {
        self.files
            .iter()
            .filter(|f| f.hunks.iter().any(|h| h.decision == Decision::Pending))
            .count()
    }

    /// How many lines were added and removed.
    pub fn line_stats(&self) -> diff::LineStats {
        diff::line_stats(&self.files)
    }

    /// Ask the agent to commit the work, or stop asking. `ReadOnly` for a review
    /// of staged changes or a commit range: there's no agent work to commit.
    pub fn toggle_commit(&mut self) -> Effect {
        if self.source.read_only() {
            return Effect::ReadOnly;
        }
        self.commit = Some(!self.wants_commit());
        self.dirty = true;
        self.touch();
        Effect::None
    }

    /// Submitting asks the agent to commit: the reviewer asked with `o`, or
    /// `commit_when_approved` is on and every hunk is approved with nothing else to
    /// say. Never for a read-only review.
    pub fn wants_commit(&self) -> bool {
        if self.source.read_only() {
            return false;
        }
        self.commit.unwrap_or_else(|| {
            self.cfg.commit_when_approved && self.counts().pending == 0 && !self.has_feedback()
        })
    }

    /// Submitting would send the agent something to act on.
    pub fn will_send(&self) -> bool {
        self.wants_commit() || self.has_feedback()
    }

    /// The review asks the agent to change, answer or remember something.
    fn has_feedback(&self) -> bool {
        let c = self.counts();
        c.reject + c.comment + c.ask > 0
            || !self.general.trim().is_empty()
            || self.rules.iter().any(|r| !r.trim().is_empty())
            || self.files.iter().any(|f| f.file_note().is_some())
            || diff::has_line_comments(&self.files)
            || diff::has_line_rejections(&self.files)
            || diff::has_suggestions(&self.files)
    }

    /// Record the approvals in approbo's base (unless the review is read
    /// only), and return the feedback. Project rules go in it too, for the agent to
    /// add to the rules file.
    pub fn submit(&self, repo: &Path) -> Result<Submitted, String> {
        let rules: Vec<String> = self
            .rules
            .iter()
            .filter(|r| !r.trim().is_empty())
            .cloned()
            .collect();
        match &self.source {
            Source::Worktree => {
                diff::apply(repo, &self.files)?;
            }
            Source::Session { id } => {
                crate::hook_session::apply_approvals(id, &self.files)?;
                crate::hook_session::record_commit(
                    id,
                    &self.files,
                    self.wants_commit(),
                    self.has_feedback(),
                );
            }
            _ => {}
        }
        if self.source.is_live() {
            // The notes were about this version of these files: they've been read.
            let paths: Vec<&str> = self
                .files
                .iter()
                .flat_map(|f| std::iter::once(f.path.as_str()).chain(f.old_path.as_deref()))
                .collect();
            // Notes on files outside the review were listed in the Turn panel, so
            // they've been read too.
            let mut paths = paths;
            paths.extend(self.notes.other_paths());
            let session = self.source.session_id();
            let _ = notes::update(repo, |n| n.forget_for(&paths, session));
        }
        let failed_checks = self
            .checks
            .failed()
            .map(|c| match &c.state {
                crate::checks::State::Done { output, .. } => (c.command.clone(), output.clone()),
                crate::checks::State::Running => (c.command.clone(), String::new()),
            })
            .collect();
        // In a session each item gets an id the agent can resolve it by.
        let mut asked = followup::collect(&self.files, &self.general);
        if let Source::Session { id } = &self.source {
            let after_prior = self.prior.iter().map(|a| a.id + 1).max().unwrap_or(1);
            let next = crate::hook_session::load(id).map_or(1, |s| s.next_ask.max(1));
            followup::number(&mut asked, next.max(after_prior));
        }
        let extra = diff::Extra {
            rules: &rules,
            rules_file: &self.cfg.rules_file,
            failed_checks,
            commit: self.wants_commit(),
            asked: &asked,
        };
        // Failed checks alone don't send the agent back to work (the reviewer saw
        // them and approved): they only ride along with feedback that does.
        Ok(Submitted {
            message: diff::feedback_with(&self.files, &self.general, &self.source, &extra),
            asked,
            github: self
                .github
                .as_ref()
                .and_then(|t| crate::github::review(&self.files, &self.general, t)),
        })
    }
}

/// Shift `(file, hunk)` indices in `set` after hunk `(fi, hi)` is replaced by
/// `1 + added` sub-hunks, dropping `(fi, hi)` itself.
pub fn shift_hunk_set(set: &mut HashSet<(usize, usize)>, fi: usize, hi: usize, added: usize) {
    *set = set
        .iter()
        .copied()
        .filter_map(|(f, h)| {
            if f != fi {
                Some((f, h))
            } else if h == hi {
                None
            } else if h > hi {
                Some((f, h + added))
            } else {
                Some((f, h))
            }
        })
        .collect();
}

/// Distance from line index `at` to `r` (0 when inside `r`).
fn span_dist(r: &std::ops::Range<usize>, at: usize) -> usize {
    if r.contains(&at) || r.start == at {
        0
    } else if at < r.start {
        r.start - at
    } else {
        at + 1 - r.end
    }
}

/// Changed code line indices within `range` (expanding paired rows in split view).
fn line_targets(h: &Hunk, range: (usize, usize), split: bool) -> Vec<usize> {
    let (a, b) = range;
    let is_changed = |i: usize| {
        h.lines
            .get(i)
            .is_some_and(|l| l.kind != diff::Kind::Ctx && l.is_code())
    };
    if !split {
        return (a..=b).filter(|&i| is_changed(i)).collect();
    }
    let mut out = Vec::new();
    for (left, right) in diff::split_pairs(&h.lines) {
        let hits = left.is_some_and(|i| (a..=b).contains(&i))
            || right.is_some_and(|i| (a..=b).contains(&i));
        if !hits {
            continue;
        }
        if let Some(i) = left
            && is_changed(i)
            && !out.contains(&i)
        {
            out.push(i);
        }
        if let Some(i) = right
            && is_changed(i)
            && !out.contains(&i)
        {
            out.push(i);
        }
    }
    out
}

/// Approve an undecided hunk, or only its undecided changed code lines if it
/// already has line-level decisions. Returns `true` if anything changed.
fn approve_pending_hunk(h: &mut Hunk) -> bool {
    if h.has_line_decisions() {
        let mut changed = false;
        for l in &mut h.lines {
            if l.kind != diff::Kind::Ctx && l.is_code() && l.decision.is_none() {
                l.decision = Some(Decision::Approve);
                changed = true;
            }
        }
        if changed {
            h.sync_decision_from_lines();
        }
        changed
    } else if h.decision == Decision::Pending {
        h.decision = Decision::Approve;
        true
    } else {
        false
    }
}

/// Expand a split-view selection range to cover paired old/new lines on the same rows.
fn expand_split_range(h: &Hunk, range: (usize, usize)) -> (usize, usize) {
    let has_new = h.lines.get(range.0..=range.1).is_some_and(|span| {
        span.iter()
            .any(|l| l.kind != diff::Kind::Del && l.is_code())
    });
    let pairs = diff::split_pairs(&h.lines);
    if !has_new {
        let mut add_span: Option<(usize, usize)> = None;
        for (left, right) in pairs {
            if left.is_some_and(|i| (range.0..=range.1).contains(&i))
                && let Some(r) = right
            {
                add_span = Some(match add_span {
                    Some((a, b)) => (a.min(r), b.max(r)),
                    None => (r, r),
                });
            }
        }
        return add_span.unwrap_or(range);
    }
    let (first, mut last) = range;
    for (left, right) in pairs {
        let hits = left.is_some_and(|i| (range.0..=range.1).contains(&i))
            || right.is_some_and(|i| (range.0..=range.1).contains(&i));
        if hits && let Some(r) = right {
            last = last.max(r);
        }
    }
    (first, last)
}

/// Before mutating individual lines, push whole-hunk `Approve`/`Reject` onto every
/// changed code line so untouched lines keep their existing decision.
fn materialize_hunk_decision(h: &mut Hunk) {
    if matches!(h.decision, Decision::Approve | Decision::Reject) {
        for l in &mut h.lines {
            if l.kind != diff::Kind::Ctx && l.is_code() && l.decision.is_none() {
                l.decision = Some(h.decision);
            }
        }
        h.decision = Decision::Pending;
    }
}

/// Find the comment on `(first, last)` (or wrapping a single line), or append an empty one.
fn ensure_line_comment(h: &mut Hunk, first: usize, last: usize) -> usize {
    h.comments
        .iter()
        .position(|c| (c.first, c.last) == (first, last))
        .or_else(|| {
            let single = first == last;
            h.comments
                .iter()
                .position(|c| single && (c.first..=c.last).contains(&first))
        })
        .unwrap_or_else(|| {
            h.comments.push(LineComment {
                first,
                last,
                text: String::new(),
            });
            h.comments.len() - 1
        })
}

/// (file index, hunk index) for every hunk, in display order.
fn flat_of(files: &[FileDiff]) -> Vec<(usize, usize)> {
    files
        .iter()
        .enumerate()
        .flat_map(|(fi, f)| (0..f.hunks.len()).map(move |hi| (fi, hi)))
        .collect()
}

/// `(file_index, hunk_index)` pairs for every pure mechanical hunk.
fn pure_mechanical_hunks(files: &[FileDiff]) -> HashSet<(usize, usize)> {
    files
        .iter()
        .enumerate()
        .flat_map(|(fi, f)| {
            f.hunks.iter().enumerate().filter_map(move |(hi, h)| {
                h.mechanical
                    .as_ref()
                    .is_some_and(diff::Mechanical::is_pure)
                    .then_some((fi, hi))
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::diff::{compute_hunks, split_lines};
    use crate::git::Status;

    fn file(path: &str, old: &str, new: &str) -> FileDiff {
        let o = split_lines(old);
        let n = split_lines(new);
        FileDiff {
            path: path.into(),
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
        }
    }

    const OLD: &str = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\n";
    const NEW: &str = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nL\nm\n";

    /// Two files: a.txt with two hunks, b.txt with one.
    pub(crate) fn review() -> Review {
        Review::new(
            vec![file("a.txt", OLD, NEW), file("b.txt", "x\n", "y\n")],
            false,
            Source::Worktree,
        )
    }

    fn decisions(r: &Review) -> Vec<Decision> {
        r.files
            .iter()
            .flat_map(|f| f.hunks.iter().map(|h| h.decision))
            .collect()
    }

    use Decision::*;

    #[test]
    fn approve_moves_to_next_pending_and_wraps() {
        let mut r = review();
        assert_eq!(r.set_decision(Approve), Effect::None);
        assert_eq!(r.sel_pair(), Some((0, 1)));
        r.last();
        r.set_decision(Approve);
        // wraps back to the only undecided hunk
        assert_eq!(r.sel_pair(), Some((0, 1)));
        assert_eq!(decisions(&r), [Approve, Pending, Approve]);
    }

    #[test]
    fn same_decision_again_clears_it() {
        let mut r = review();
        assert_eq!(r.set_decision(Reject), Effect::HunkNote(0, 0));
        assert_eq!(r.set_decision(Reject), Effect::None);
        assert_eq!(decisions(&r)[0], Pending);
        assert!(r.dirty);
    }

    #[test]
    fn binary_files_have_no_full_view() {
        let mut r = review();
        r.files[1].binary = true;
        assert_eq!(r.toggle_full(1), Effect::Binary);
    }

    #[test]
    fn only_markdown_and_svg_files_have_a_rendered_view() {
        let mut r = review();
        r.files[0].path = "README.md".into();
        assert_eq!(r.toggle_rendered(0), Effect::None);
        assert!(r.rendered.contains(&0));
        assert_eq!(r.toggle_rendered(0), Effect::None);
        assert!(r.rendered.is_empty());
        r.files[1].path = "src/lib.rs".into();
        assert_eq!(r.toggle_rendered(1), Effect::NotRenderable);
        assert!(r.rendered.is_empty());
    }

    #[test]
    fn files_pending_counts_files_with_an_undecided_hunk() {
        let mut r = review();
        assert_eq!(r.files_pending(), 2);
        // a.txt has two hunks: deciding one leaves the file pending.
        r.set_decision(Approve);
        assert_eq!(r.files_pending(), 2);
        r.file_action(0, Approve);
        assert_eq!(r.files_pending(), 1);
        r.file_action(1, Approve);
        assert_eq!(r.files_pending(), 0);
    }

    #[test]
    fn clear_goes_back_to_pending() {
        let mut r = review();
        r.set_decision(Approve);
        r.select(0);
        r.clear();
        assert_eq!(r.files[0].hunks[0].decision, Pending);
    }

    #[test]
    fn approve_file_folds_it_and_moves_on() {
        let mut r = review();
        r.file_action(0, Approve);
        assert_eq!(decisions(&r), [Approve, Approve, Pending]);
        assert_eq!(r.sel_pair(), Some((1, 0)));
        assert!(r.collapsed.contains(&0));
        // again: undo
        r.file_action(0, Approve);
        assert_eq!(decisions(&r), [Pending, Pending, Pending]);
    }

    #[test]
    fn approving_the_last_file_keeps_it_open() {
        let mut r = review();
        r.file_action(0, Approve);
        r.file_action(1, Approve);
        assert_eq!(r.cur_file(), Some(1));
        assert!(!r.collapsed.contains(&1));
    }

    #[test]
    fn reject_file_asks_for_a_reason_and_undoes() {
        let mut r = review();
        assert_eq!(r.file_action(0, Reject), Effect::FileNote(0));
        assert_eq!(r.files[0].file_mode, Some(Reject));
        assert_eq!(decisions(&r), [Reject, Reject, Pending]);
        assert_eq!(r.file_action(0, Reject), Effect::None);
        assert_eq!(r.files[0].file_mode, None);
        // approving a rejected file drops the file reason
        r.file_action(0, Reject);
        r.file_action(0, Approve);
        assert_eq!(r.files[0].file_mode, None);
    }

    #[test]
    fn file_comment_toggles_without_touching_hunks() {
        let mut r = review();
        assert_eq!(r.file_action(0, Comment), Effect::FileNote(0));
        assert_eq!(r.files[0].file_mode, Some(Comment));
        assert_eq!(r.file_action(0, Comment), Effect::None);
        assert_eq!(r.files[0].file_mode, None);
        assert_eq!(decisions(&r), [Pending, Pending, Pending]);
    }

    #[test]
    fn selecting_unfolds_and_reports_movement() {
        let mut r = review();
        assert!(r.take_moved());
        assert!(!r.take_moved());
        r.toggle_fold(1);
        assert!(r.collapsed.contains(&1));
        r.take_moved();
        r.next_file();
        assert_eq!(r.sel_pair(), Some((1, 0)));
        assert!(!r.collapsed.contains(&1));
        assert!(r.take_moved());
        r.select_quietly(0, 1);
        assert!(!r.take_moved());
        assert_eq!(r.sel_pair(), Some((0, 1)));
    }

    #[test]
    fn read_only_reviews_say_so() {
        let mut r = review();
        r.source = Source::Staged;
        r.set_decision(Reject);
        r.files[0].hunks[0].note = "no".into();
        // Submitting doesn't touch git (this path isn't a repo at all).
        let m = r
            .submit(Path::new("/nonexistent"))
            .unwrap()
            .message
            .unwrap();
        assert!(m.starts_with("# Code review of staged changes"), "{m}");
        assert!(m.contains("Nothing was changed in git"));
        assert!(!m.contains("reverted"));
    }

    #[test]
    fn will_send_tracks_feedback() {
        let mut r = review();
        r.approve_all_pending();
        assert!(!r.will_send());
        r.general = "thanks".into();
        assert!(r.will_send());
    }

    #[test]
    fn commit_is_sent_on_its_own() {
        let mut r = review();
        r.approve_all_pending();
        assert_eq!(r.toggle_commit(), Effect::None);
        assert!(r.will_send());
        r.toggle_commit();
        assert!(!r.will_send());
        r.source = Source::Staged;
        assert_eq!(r.toggle_commit(), Effect::ReadOnly);
        assert!(!r.wants_commit());
    }

    #[test]
    fn commit_when_approved() {
        let mut r = review();
        r.cfg.commit_when_approved = true;
        // Not while hunks are undecided.
        assert!(!r.wants_commit());
        r.approve_all_pending();
        assert!(r.wants_commit() && r.will_send());
        // Not when there's a change to make.
        r.general = "rename it".into();
        assert!(!r.wants_commit());
        // `o` wins over the config, either way.
        r.toggle_commit();
        assert!(r.wants_commit());
        r.general.clear();
        r.toggle_commit();
        assert!(!r.wants_commit() && !r.will_send());
    }

    #[test]
    fn line_mode_moves_extends_and_crosses_hunks() {
        let mut r = review();
        assert_eq!(r.toggle_lines(), Effect::None);
        // Starts on the first changed line of the hunk: "-b" at index 1.
        let l = r.lines.unwrap();
        assert_eq!((l.fi, l.hi, l.anchor, l.cursor), (0, 0, 1, 1));
        r.move_line(true, true);
        assert_eq!(r.lines.unwrap().range(), (1, 2));
        r.move_line(true, false);
        assert_eq!(r.lines.unwrap().range(), (3, 3));
        // Past the hunk's last line: into the next hunk, at its first line.
        let last = r.files[0].hunks[0].lines.len() - 1;
        for _ in 3..=last {
            r.move_line(true, false);
        }
        let l = r.lines.unwrap();
        assert_eq!((l.fi, l.hi, l.cursor), (0, 1, 0));
        assert_eq!(r.sel_pair(), Some((0, 1)));
        // Extending stops at the hunk's edge.
        r.move_line(false, true);
        assert_eq!(r.lines.unwrap().range(), (0, 0));
        // Selecting another hunk leaves line mode.
        r.next_file();
        assert!(r.lines.is_none());
    }

    #[test]
    fn jump_to_selects_the_hunk_asks_for_the_line_and_highlights_the_symbol() {
        let mut r = review();
        // a.txt's second hunk: lines i, j, k as context, then -l, +L, then m.
        r.jump_to(0, 1, Some(4), Some("L".into()));
        assert_eq!(r.sel_pair(), Some((0, 1)));
        assert_eq!(r.jump_line, Some((0, 1, 4)));
        assert_eq!(r.highlight_in(0), Some("L"));
        assert_eq!(r.highlight_in(1), None);
        assert!(r.take_moved());
        // Line mode is left alone: a jump doesn't start it.
        assert!(r.lines.is_none());
        // Without a symbol the highlight stays; no line, or one past the hunk, asks for none.
        r.jump_to(1, 0, None, None);
        assert_eq!(r.sel_pair(), Some((1, 0)));
        assert_eq!(r.jump_line, None);
        assert_eq!(r.highlight_in(0), Some("L"));
        r.jump_to(0, 0, Some(99), None);
        assert_eq!(r.jump_line, None);
    }

    #[test]
    fn highlight_takes_only_identifiers_and_follows_its_file_on_reload() {
        let mut r = review();
        r.set_highlight(1, Some("not one".into()));
        assert_eq!(r.highlight, None);
        r.set_highlight(1, Some("y".into()));
        assert_eq!(r.highlight_in(1), Some("y"));
        // b.txt is now the first file.
        let repo = crate::testutil::temp_dir("highlight-reload");
        let new = r.reloaded(&repo, vec![file("b.txt", "x\n", "y\n")]);
        assert_eq!(new.highlight_in(0), Some("y"));
        let mut new = new;
        assert!(new.clear_highlight());
        assert!(!new.clear_highlight());
    }

    #[test]
    fn commenting_lines() {
        let mut r = review();
        r.click_line(0, 0, 1, false);
        r.click_line(0, 0, 3, true);
        assert_eq!(r.comment_lines(), Effect::LineNote(0, 0, 0));
        assert!(r.lines.is_none());
        let h = &r.files[0].hunks[0];
        assert_eq!((h.comments[0].first, h.comments[0].last), (1, 3));
        // An undecided hunk becomes commented.
        assert_eq!(h.decision, Comment);
        r.files[0].hunks[0].comments[0].text = "why".into();
        // Picking one line inside it opens the same comment.
        r.click_line(0, 0, 2, false);
        assert_eq!(r.comment_lines(), Effect::LineNote(0, 0, 0));
        // Deleting the only reason for the comment decision undoes it.
        r.remove_comment(0, 0, 0);
        assert_eq!(r.files[0].hunks[0].decision, Pending);
        // An empty one is dropped; an approved hunk stays approved.
        r.select(0);
        r.set_decision(Approve);
        r.click_line(0, 0, 1, false);
        let Effect::LineNote(fi, hi, ci) = r.comment_lines() else {
            panic!()
        };
        assert_eq!(r.files[0].hunks[0].decision, Approve);
        r.drop_if_empty(fi, hi, ci);
        assert!(r.files[0].hunks[0].comments.is_empty());
    }

    #[test]
    fn binary_hunks_have_no_lines() {
        let mut r = review();
        r.files[1].binary = true;
        r.last();
        assert_eq!(r.toggle_lines(), Effect::Binary);
        r.files[1].binary = false;
        r.files[1].hunks[0].lines = vec![DLine::new(diff::Kind::Ctx, None, None, "x".into())];
        assert_eq!(r.toggle_lines(), Effect::NoLines);
    }

    #[test]
    fn prepare_puts_risk_first_and_folds_noise() {
        let mut r = Review::new(
            vec![
                file("Cargo.lock", "a\n", "b\n"),
                file("plain.txt", "x\n", "y\n"),
                file("t.rs", "x\n", "x\n#[ignore]\n"),
            ],
            false,
            Source::Staged,
        );
        r.prepare(Path::new("/nonexistent"));
        let paths: Vec<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["t.rs", "plain.txt", "Cargo.lock"]);
        assert!(r.insight[2].noise && r.collapsed.contains(&2));
        assert_eq!(r.sel_pair(), Some((0, 0)));
        // z approves only the noise, and leaves the selection where work is.
        assert_eq!(r.approve_noise(), 1);
        assert_eq!(decisions(&r), [Pending, Pending, Approve]);
        assert_eq!(r.sel_pair(), Some((0, 0)));
    }

    #[test]
    fn rules_from_notes_go_to_the_agent() {
        let dir = crate::testutil::repo("rules");
        let mut r = Review::new(vec![file("a.txt", "x\n", "y\n")], false, Source::Staged);
        r.set_decision(Reject);
        r.files[0].hunks[0].note = "never use y".into();
        assert_eq!(r.add_rule(), 0);
        assert_eq!(r.rules, ["never use y"]);
        r.cfg.rules_file = "AGENTS.md".into();
        let s = r.submit(&dir).unwrap();
        let m = s.message.unwrap();
        assert!(m.contains("## New project rules"), "{m}");
        assert!(m.contains("Add these to `AGENTS.md`"), "{m}");
        assert!(m.contains("- never use y\n"), "{m}");
        // approbo doesn't write the file: the agent does.
        assert!(!dir.join("AGENTS.md").exists());
        assert_eq!(s.asked[0].kind, crate::followup::AskKind::Reject);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn questions_go_to_the_agent() {
        let mut r = review();
        r.source = Source::Staged;
        assert_eq!(r.set_decision(Ask), Effect::HunkNote(0, 0));
        r.files[0].hunks[0].note = "why capital B?".into();
        assert!(r.will_send());
        let m = r
            .submit(Path::new("/nonexistent"))
            .unwrap()
            .message
            .unwrap();
        assert!(m.contains("## Questions (answer them"), "{m}");
        assert!(m.contains("**Question:** why capital B?"), "{m}");
        assert!(m.contains("1 asked about"), "{m}");
    }

    #[test]
    fn reload_keeps_decisions_on_unchanged_hunks() {
        let dir = std::env::temp_dir();
        let mut r = Review::new(
            vec![file("a.txt", OLD, NEW), file("b.txt", "x\n", "y\n")],
            false,
            Source::Worktree,
        );
        r.files[0].hunks[0].decision = Decision::Approve;
        r.files[0].hunks[1].decision = Decision::Reject;
        r.files[0].hunks[1].note = "keep l".into();
        r.files[1].hunks[0].decision = Decision::Approve;
        r.general = "thanks".into();
        r.collapsed.insert(1);
        r.select_quietly(0, 1);
        // The agent changed a.txt's second hunk again and left the first alone;
        // b.txt is gone, c.txt is new.
        let again = NEW.replace("L\n", "LL\n");
        let mut n = r.reloaded(
            &dir,
            vec![file("a.txt", OLD, &again), file("c.txt", "", "new\n")],
        );
        let a = n.files.iter().position(|f| f.path == "a.txt").unwrap();
        assert_eq!(n.files[a].hunks[0].decision, Decision::Approve);
        assert_eq!(n.files[a].hunks[1].decision, Decision::Pending);
        assert_eq!(n.general, "thanks");
        assert_eq!(n.sel_pair(), Some((a, 1)));
        let c = n.files.iter().position(|f| f.path == "c.txt").unwrap();
        assert!(n.files[c].all(Decision::Pending));
        // Reloading the same diff keeps everything.
        let same: Vec<FileDiff> = vec![file("a.txt", OLD, &again)];
        n.files[a].hunks[1].decision = Decision::Comment;
        let m = n.reloaded(&dir, same);
        assert_eq!(m.files[0].hunks[1].decision, Decision::Comment);
    }

    #[test]
    fn one_sided_files_are_not_split() {
        let modified = file("mod.rs", "a\n", "b\n");
        let added = file("new.rs", "", "hello\n");
        let deleted = file("old.rs", "bye\n", "");
        let r = Review::new(vec![modified, added, deleted], true, Source::Worktree);
        assert!(r.is_file_split(0));
        assert!(!r.is_file_split(1));
        assert!(!r.is_file_split(2));
    }

    #[test]
    fn split_line_mode_moves_visually_and_switches_sides() {
        let mut r = Review::new(
            vec![file(
                "a.rs",
                "ctx1\nold1\nold2\nctx2\n",
                "ctx1\nnew1\nnew2\nctx2\n",
            )],
            true,
            Source::Worktree,
        );
        r.toggle_lines();
        // Starts on first changed line (`old1`, left side).
        fn text(r: &Review) -> &str {
            let l = r.lines.unwrap();
            r.files[l.fi].hunks[l.hi].lines[l.cursor].text.as_str()
        }
        assert_eq!(text(&r), "old1");
        // Moving down stays on the left side: old1 -> old2 -> ctx2 (never jumps back up to new1).
        r.move_line(true, false);
        assert_eq!(text(&r), "old2");
        r.move_line(true, false);
        assert_eq!(text(&r), "ctx2");
        // Moving up returns to old2, then switching right jumps across to new2.
        r.move_line(false, false);
        assert_eq!(text(&r), "old2");
        r.switch_line_side(true);
        assert_eq!(text(&r), "new2");
        r.move_line(false, false);
        assert_eq!(text(&r), "new1");
    }

    #[test]
    fn toggle_ignore_ws_hides_whitespace_only_files_and_restores_them() {
        let mut r = Review::new(
            vec![file("a.rs", "let x = 1;\n", "    let x = 1;\n")],
            false,
            Source::Worktree,
        );
        assert!(!r.ignore_ws);
        assert_eq!(r.files[0].hunks[0].lines.len(), 2);
        r.toggle_ignore_ws();
        assert!(r.ignore_ws);
        assert_eq!(r.files[0].hunks[0].header, "whitespace changes hidden");
        r.toggle_ignore_ws();
        assert!(!r.ignore_ws);
        assert_eq!(r.files[0].hunks[0].lines.len(), 2);
    }

    #[test]
    fn set_diff_algorithm_recomputes_and_preserves_matching_decisions() {
        let mut r = Review::new(
            vec![file("a.rs", "a\nb\nc\n", "a\nB\nc\n")],
            false,
            Source::Worktree,
        );
        r.files[0].hunks[0].decision = Decision::Approve;
        r.files[0].hunks[0].note = "looks good".into();

        assert!(!r.set_diff_algorithm(crate::config::DiffAlgorithm::Histogram));
        assert!(r.set_diff_algorithm(crate::config::DiffAlgorithm::Patience));
        assert_eq!(r.files[0].hunks[0].decision, Decision::Approve);
        assert_eq!(r.files[0].hunks[0].note, "looks good");
        assert!(r.set_diff_algorithm(crate::config::DiffAlgorithm::Myers));
        assert_eq!(r.files[0].hunks[0].decision, Decision::Approve);
    }

    #[test]
    fn pure_mechanical_hunks_start_collapsed_and_approve_together() {
        let body =
            "fn helper(x: i32) -> i32 {\n    let y = x * 2;\n    let z = y + 1;\n    z * 3\n}\n";
        let repo = crate::testutil::temp_dir("mech-review");
        let mut r = Review::new(
            vec![
                file(
                    "a.rs",
                    &format!("fn keep() {{}}\n\n{body}"),
                    "fn keep() {}\n",
                ),
                file(
                    "b.rs",
                    "fn other() {}\n",
                    &format!("fn other() {{}}\n\n{body}"),
                ),
                file("c.rs", "let x = 1;\n", "let x = 2;\n"),
            ],
            false,
            Source::Worktree,
        );
        r.prepare_fast(&repo);
        assert_eq!(r.mechanical_hunks(), 2);
        assert!(r.collapsed_hunks.contains(&(0, 0)));
        assert!(r.collapsed_hunks.contains(&(1, 0)));
        assert!(!r.collapsed_hunks.contains(&(2, 0)));

        // Toggle expand/collapse on the first moved hunk.
        r.toggle_hunk_fold(0, 0);
        assert!(!r.collapsed_hunks.contains(&(0, 0)));

        // Approving mechanical hunks approves only the 2 pure ones and leaves c.rs pending.
        assert_eq!(r.approve_mechanical(), 2);
        assert_eq!(r.files[0].hunks[0].decision, Approve);
        assert_eq!(r.files[1].hunks[0].decision, Approve);
        assert_eq!(r.files[2].hunks[0].decision, Pending);
        assert!(r.collapsed_hunks.contains(&(0, 0)));
    }

    #[test]
    fn guided_tour_orders_files_and_steps_through_hunks() {
        let repo = crate::testutil::temp_dir("tour-review");
        let mut r = Review::new(
            vec![
                file("a.rs", "fn a() {}\n", "fn a() { 1 }\n"),
                file("z.rs", "fn z() {}\n", "fn z() { 2 }\n"),
            ],
            false,
            Source::Worktree,
        );
        r.extra_notes.add_tour(notes::TourStep {
            title: "Start with z".into(),
            description: "z defines the core type".into(),
            path: "z.rs".into(),
            new_range: Some([1, 1]),
            hunk: None,
            ..Default::default()
        });
        r.extra_notes.add_tour(notes::TourStep {
            title: "Then check a".into(),
            description: String::new(),
            path: "a.rs".into(),
            new_range: None,
            hunk: Some(1),
            ..Default::default()
        });
        r.prepare_fast(&repo);

        // Tour order puts z.rs before a.rs.
        assert_eq!(r.files[0].path, "z.rs");
        assert_eq!(r.files[1].path, "a.rs");
        assert_eq!(r.notes.tour.len(), 2);

        // Stepping forward advances from step 1 (currently selected) to step 2, then wraps.
        assert_eq!(r.next_tour_step(true), Some((2, 2, "Then check a".into())));
        assert_eq!(r.sel_pair(), Some((1, 0)));
        assert_eq!(r.next_tour_step(false), Some((1, 2, "Start with z".into())));
        assert_eq!(r.sel_pair(), Some((0, 0)));

        // The Turn overview includes a Guided tour section.
        let secs = crate::brief::sections(&r);
        assert!(secs.iter().any(|s| s.title == "Guided tour"));
    }

    #[test]
    fn split_hunk_breaks_multi_change_hunk_and_shifts_indices() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nH\ni\nj\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        assert_eq!(r.files[0].hunks.len(), 1);
        assert!(diff::can_split_hunk(&r.files[0].hunks[0]));
        let res = r.split_hunk().unwrap();
        assert_eq!(res, (0, 0, 2));
        assert_eq!(r.files[0].hunks.len(), 2);
        assert_eq!(r.files[0].split_ops, vec![0]);
        assert!(!diff::can_split_hunk(&r.files[0].hunks[0]));
        // Approving the first sub-hunk leaves the second pending and folds only B into apply.
        r.set_decision(Approve);
        assert_eq!(r.files[0].hunks[0].decision, Approve);
        assert_eq!(r.files[0].hunks[1].decision, Pending);
    }

    #[test]
    fn line_level_approve_and_reject_in_unified_and_split() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nF\ng\nh\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        // Pick B (hunk line 2) and approve it; F stays pending.
        let b_idx = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "B")
            .unwrap();
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: b_idx,
            cursor: b_idx,
            right: true,
        });
        assert_eq!(r.set_decision(Approve), Effect::None);
        assert_eq!(r.files[0].hunks[0].decision, Pending);
        assert!(r.files[0].hunks[0].has_line_decisions());

        // Pick F in split view on its Del row and reject -> rejects paired Add too & opens note.
        r.split = true;
        let f_del = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "f")
            .unwrap();
        let f_add = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "F")
            .unwrap();
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: f_del,
            cursor: f_del,
            right: false,
        });
        assert!(matches!(r.set_decision(Reject), Effect::LineNote(0, 0, 0)));
        assert_eq!(r.files[0].hunks[0].lines[f_del].decision, Some(Reject));
        assert_eq!(r.files[0].hunks[0].lines[f_add].decision, Some(Reject));
        // Whole hunk was pending only because neither b/B was decided -> b is still pending!
        assert_eq!(r.files[0].hunks[0].decision, Pending);
        assert!(r.has_feedback());

        // Approve old `b` + new `B` completely, leaving f/F rejected -> hunk decision becomes Reject,
        // while keeping line-level partial approvals for apply/feedback!
        let b_del = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "b")
            .unwrap();
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: b_del,
            cursor: b_idx,
            right: true,
        });
        assert_eq!(r.set_decision(Approve), Effect::None);
        assert_eq!(r.files[0].hunks[0].decision, Reject);
        assert!(r.files[0].hunks[0].any_line_approved());
    }

    #[test]
    fn suggest_edit_attaches_and_removes_when_reverted() {
        let mut r = Review::new(
            vec![file("a.rs", "fn a() {}\n", "fn a() { 1 }\n")],
            false,
            Source::Worktree,
        );
        let t = r.prepare_suggest_edit().unwrap();
        assert_eq!(t.original, "fn a() { 1 }");
        let si = r.apply_suggest_edit(&t, "fn a() { 2 }".into()).unwrap();
        assert_eq!(si, 0);
        assert!(r.has_feedback());

        // Opening again edits the existing suggestion.
        let t2 = r.prepare_suggest_edit().unwrap();
        assert_eq!(t2.existing, Some(0));
        assert_eq!(t2.prefill, "fn a() { 2 }");
        // Reverting back to original drops the suggestion.
        assert!(r.apply_suggest_edit(&t2, t2.original.clone()).is_none());
        assert!(r.files[0].hunks[0].suggestions.is_empty());
    }

    #[test]
    fn recompute_hunks_syncs_derived_state_preserves_renames_and_bumps_rev() {
        let dir = crate::testutil::temp_dir("recompute-sync");
        // File 0: unchanged-content rename (old_bytes == new_bytes).
        let mut renamed = file("new_name.rs", "fn same() {}\n", "fn same() {}\n");
        renamed.old_path = Some("old_name.rs".into());
        renamed.status = Status::Renamed;
        renamed.hunks = vec![Hunk::placeholder(
            "renamed, content unchanged",
            "old_name.rs -> new_name.rs".into(),
        )];
        renamed.hunks[0].decision = Approve;

        // File 1: hunk 0 is whitespace-only, hunk 1 has a TODO risk flag + note.
        let old1 = "fn a() {}\n1\n2\n3\n4\n5\n6\n7\n8\nfn b() {}\n";
        let new1 = "fn a() {}  \n1\n2\n3\n4\n5\n6\n7\n8\nfn b() {} // TODO: fix\n";
        let f1 = file("code.rs", old1, new1);
        assert_eq!(f1.hunks.len(), 2);

        let mut r = Review::new(vec![renamed, f1], false, Source::Worktree);
        r.extra_notes = notes::NoteFile {
            files: vec![notes::FileNotes {
                path: "code.rs".into(),
                summary: String::new(),
                annotations: vec![notes::Note {
                    new_range: Some([10, 10]),
                    summary: "added todo".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..notes::NoteFile::default()
        };
        r.prepare_fast(&dir);

        let rename_fi = r
            .files
            .iter()
            .position(|f| f.path == "new_name.rs")
            .unwrap();
        let code_fi = r.files.iter().position(|f| f.path == "code.rs").unwrap();
        assert_eq!(r.files[code_fi].hunks.len(), 2);
        assert!(
            r.insight[code_fi]
                .hunk_flags(1)
                .any(|f| f.kind == risk::FlagKind::Todo)
        );
        assert_eq!(r.notes.on_hunk(code_fi, 1).count(), 1);

        // Decide on hunk 0 (the whitespace-only hunk) and set jump_line.
        r.select_hunk(code_fi, 0);
        r.set_decision(Approve);
        r.jump_line = Some((code_fi, 1, 0));
        let rev_before = r.rev;

        // Toggle ignore_ws: hunk 0 disappears, hunk 1 becomes hunk 0, unmatched
        // decision is dropped so rev must bump, and renamed file keeps its header.
        r.toggle_ignore_ws();
        assert!(
            r.rev > rev_before,
            "dropping unmatched decision must bump rev"
        );
        assert_eq!(r.jump_line, None);
        assert_eq!(
            r.files[rename_fi].hunks[0].header,
            "renamed, content unchanged"
        );
        assert_eq!(r.files[rename_fi].hunks[0].decision, Approve);
        assert_eq!(r.files[code_fi].hunks.len(), 1);
        assert!(
            r.insight[code_fi]
                .hunk_flags(0)
                .any(|f| f.kind == risk::FlagKind::Todo),
            "risk flag must re-anchor to hunk 0"
        );
        assert_eq!(
            r.notes.on_hunk(code_fi, 0).count(),
            1,
            "agent note must re-anchor to hunk 0"
        );
        assert!(
            r.collapsed_hunks
                .iter()
                .all(|&(fi, hi)| hi < r.files[fi].hunks.len()),
            "collapsed_hunks must not retain out-of-bounds indices"
        );

        // Toggling back with no decisions lost should NOT bump rev.
        let rev_stable = r.rev;
        r.toggle_ignore_ws();
        assert_eq!(r.rev, rev_stable);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_hunk_remaps_risk_flags_clears_jump_line_and_discards_stale_risk_rx() {
        let dir = crate::testutil::temp_dir("split-risk");
        // Hunk 0 has two changes separated by context (splittable): second change has TODO.
        // Hunk 1 (farther down) also has a TODO.
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn\no\np\nq\nr\ns\nt\n";
        let new = "a\nB\nc\nd\ne\nf\ng\n// TODO: second part\ni\nj\nk\nl\nm\nn\no\np\nq\nr\n// TODO: later hunk\nt\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        r.prepare_fast(&dir);
        assert_eq!(r.files[0].hunks.len(), 2);
        assert!(
            r.insight[0]
                .hunk_flags(0)
                .any(|f| f.kind == risk::FlagKind::Todo)
        );
        assert!(
            r.insight[0]
                .hunk_flags(1)
                .any(|f| f.kind == risk::FlagKind::Todo)
        );

        // Simulate a background risk pass started before the split.
        let (tx, rx) = mpsc::channel();
        let pre_split_gen = r.hunk_gen;
        r.risk_rx = Some((pre_split_gen, rx));
        r.jump_line = Some((0, 0, 2));

        // Split hunk 0 into 2 sub-hunks -> total 3 hunks.
        assert_eq!(r.split_hunk(), Some((0, 0, 2)));
        assert_eq!(r.jump_line, None, "jump_line on split hunk must be cleared");
        assert!(!r.risk_pending(), "split must invalidate in-flight risk_rx");
        // The TODO from the second half of hunk 0 now lives on sub-hunk 1,
        // and the TODO from old hunk 1 shifted to hunk 2.
        assert_eq!(r.insight[0].hunk_flags(0).count(), 0);
        assert!(
            r.insight[0]
                .hunk_flags(1)
                .any(|f| f.kind == risk::FlagKind::Todo)
        );
        assert!(
            r.insight[0]
                .hunk_flags(2)
                .any(|f| f.kind == risk::FlagKind::Todo)
        );

        // Even if a stale channel result were polled with an older generation,
        // poll() must discard it rather than clobbering remapped flags.
        let stale_flag = risk::Flag {
            kind: risk::FlagKind::Todo,
            hunk: Some(0),
            line: Some(0),
            detail: "stale".into(),
        };
        let (tx2, rx2) = mpsc::channel();
        r.risk_rx = Some((pre_split_gen, rx2));
        tx2.send(vec![("a.rs".into(), vec![stale_flag])]).unwrap();
        drop(tx);
        assert!(!r.poll());
        assert_eq!(r.insight[0].hunk_flags(0).count(), 0);
        assert!(
            r.insight[0]
                .hunk_flags(1)
                .any(|f| f.kind == risk::FlagKind::Todo)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reloaded_preserves_ignore_ws_and_diff_algorithm_before_carry_from() {
        let dir = crate::testutil::temp_dir("reload-ws");
        let old = "fn a() {}\n1\n2\n3\n4\n5\n6\n7\n8\nfn b() {}\n";
        let new = "fn a() {}  \n1\n2\n3\n4\n5\n6\n7\n8\nfn b() { 1 }\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        r.prepare_fast(&dir);
        r.toggle_ignore_ws();
        r.set_diff_algorithm(crate::config::DiffAlgorithm::Patience);
        assert_eq!(r.files[0].hunks.len(), 1);
        r.set_decision(Approve);

        // Reload with fresh files (computed with default algorithm and ignore_ws = false).
        let reloaded = r.reloaded_fast(&dir, vec![file("a.rs", old, new)]);
        assert!(reloaded.ignore_ws, "reload must preserve ignore_ws");
        assert_eq!(
            reloaded.diff_algorithm,
            crate::config::DiffAlgorithm::Patience,
            "reload must preserve diff_algorithm"
        );
        assert_eq!(reloaded.files[0].hunks.len(), 1);
        assert_eq!(
            reloaded.files[0].hunks[0].decision, Approve,
            "decision on ws-ignored hunk must carry across reload"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reloaded_resyncs_notes_linked_and_risk_flags_after_split_replay() {
        let dir = crate::testutil::temp_dir("reload-split-sync");
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn\no\np\nq\nr\ns\nt\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nH\ni\nj\nk\nl\nm\nn\no\np\nq\nr\n// TODO: later\nt\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        r.extra_notes = notes::NoteFile {
            files: vec![notes::FileNotes {
                path: "a.rs".into(),
                summary: String::new(),
                annotations: vec![notes::Note {
                    new_range: Some([19, 19]),
                    summary: "later note".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            tour: vec![notes::TourStep {
                title: "Step 1".into(),
                path: "a.rs".into(),
                new_range: Some([19, 19]),
                hunk: None,
                description: String::new(),
                session: String::new(),
            }],
            ..notes::NoteFile::default()
        };
        r.prior = vec![Asked {
            id: 0,
            resolution: None,
            seen: None,
            changed: None,
            origin: None,
            kind: followup::AskKind::Comment,
            path: "a.rs".into(),
            line: Some(19),
            note: "check this".into(),
        }];
        r.prepare_fast(&dir);
        assert_eq!(r.files[0].hunks.len(), 2);
        assert_eq!(r.split_hunk(), Some((0, 0, 2)));
        assert_eq!(r.files[0].hunks.len(), 3);

        // Reload with fresh unsplit files: carry_from replays split_ops, and all
        // derived indices must reflect the 3-hunk layout.
        let reloaded = r.reloaded_fast(&dir, vec![file("a.rs", old, new)]);
        assert_eq!(reloaded.files[0].hunks.len(), 3);
        assert_eq!(reloaded.files[0].split_ops, vec![0]);
        assert!(
            reloaded.insight[0]
                .hunk_flags(2)
                .any(|f| f.kind == risk::FlagKind::Todo),
            "risk flag must point to hunk 2 after split replay"
        );
        assert_eq!(
            reloaded.notes.on_hunk(0, 2).count(),
            1,
            "note must point to hunk 2 after split replay"
        );
        assert_eq!(
            reloaded.notes.tour[0].hunk,
            Some(2),
            "tour step must point to hunk 2 after split replay"
        );
        assert!(
            reloaded.linked.by_file[0]
                .iter()
                .any(|(h, _)| *h == Some(2)),
            "prior link must point to hunk 2 after split replay"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_line_updates_side_when_entering_one_sided_hunk_in_split_view() {
        // Hunk 0: Del-only line; Hunk 1: Add-only lines with no context.
        let mut f = file("a.rs", "x\n", "x\n");
        f.hunks = vec![
            Hunk {
                header: "@@ -1,1 +1,0 @@".into(),
                ctx_old: 0..1,
                ctx_new: 0..0,
                old: 0..1,
                new: 0..0,
                lines: vec![DLine {
                    kind: diff::Kind::Del,
                    old_no: Some(1),
                    new_no: None,
                    text: "removed".into(),
                    emph: Vec::new(),
                    decision: None,
                }],
                decision: Pending,
                note: String::new(),
                comments: Vec::new(),
                suggestions: Vec::new(),
                mechanical: None,
            },
            Hunk {
                header: "@@ -10,0 +10,2 @@".into(),
                ctx_old: 10..10,
                ctx_new: 10..12,
                old: 10..10,
                new: 10..12,
                lines: vec![
                    DLine {
                        kind: diff::Kind::Add,
                        old_no: None,
                        new_no: Some(10),
                        text: "added_one".into(),
                        emph: Vec::new(),
                        decision: None,
                    },
                    DLine {
                        kind: diff::Kind::Add,
                        old_no: None,
                        new_no: Some(11),
                        text: "added_two".into(),
                        emph: Vec::new(),
                        decision: None,
                    },
                ],
                decision: Pending,
                note: String::new(),
                comments: Vec::new(),
                suggestions: Vec::new(),
                mechanical: None,
            },
        ];
        let mut r = Review::new(vec![f], true, Source::Worktree);
        r.toggle_lines();
        assert!(!r.lines.unwrap().right);

        // Stepping down enters Add-only hunk 1 and switches `right` to true.
        r.move_line(true, false);
        let l1 = r.lines.unwrap();
        assert_eq!((l1.fi, l1.hi, l1.cursor, l1.right), (0, 1, 0, true));

        // Next step stays in hunk 1 and advances to its second added line.
        r.move_line(true, false);
        let l2 = r.lines.unwrap();
        assert_eq!((l2.fi, l2.hi, l2.cursor, l2.right), (0, 1, 1, true));
    }

    #[test]
    fn file_action_clears_line_selection_and_marks_moved() {
        let old = "a\n1\n2\n3\n4\n5\n6\n7\n8\nb\n";
        let new = "A\n1\n2\n3\n4\n5\n6\n7\n8\nB\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        assert_eq!(r.files[0].hunks.len(), 2);
        r.toggle_lines();
        assert!(r.lines.is_some());
        r.take_moved();

        // Approving the only file moves sel to last hunk, clears lines, and sets moved.
        r.file_action(0, Approve);
        assert_eq!(r.lines, None);
        assert_eq!(r.sel_pair(), Some((0, 1)));
        assert!(r.take_moved());

        // Rejecting also clears active line selection.
        r.toggle_lines();
        assert!(r.lines.is_some());
        r.file_action(0, Reject);
        assert_eq!(r.lines, None);
    }

    #[test]
    fn bulk_approve_respects_partial_line_decisions_clears_lines_and_bumps_view_rev_on_fold() {
        // 1. approve_mechanical: partial line rejection is preserved, undecided line approved,
        // active line selection cleared, and view_rev bumped when folding with n == 0.
        let body =
            "fn helper(x: i32) -> i32 {\n    let y = x * 2;\n    let z = y + 1;\n    z * 3\n}\n";
        let repo = crate::testutil::temp_dir("mech-partial");
        let mut r = Review::new(
            vec![
                file(
                    "a.rs",
                    &format!("fn keep() {{}}\n\n{body}"),
                    "fn keep() {}\n",
                ),
                file(
                    "b.rs",
                    "fn other() {}\n",
                    &format!("fn other() {{}}\n\n{body}"),
                ),
            ],
            false,
            Source::Worktree,
        );
        r.prepare_fast(&repo);
        r.toggle_hunk_fold(0, 0);
        let first_del = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == diff::Kind::Del && l.is_code())
            .unwrap();
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: first_del,
            cursor: first_del,
            right: false,
        });
        assert!(matches!(r.set_decision(Reject), Effect::LineNote(0, 0, 0)));
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: first_del,
            cursor: first_del,
            right: false,
        });
        assert_eq!(r.approve_mechanical(), 2);
        assert_eq!(r.lines, None);
        assert_eq!(r.files[0].hunks[0].decision, Reject);
        assert_eq!(r.files[0].hunks[0].lines[first_del].decision, Some(Reject));
        assert!(r.files[0].hunks[0].any_line_approved());
        assert_eq!(r.files[1].hunks[0].decision, Approve);

        // Unfolding and re-running approve_mechanical with n == 0 still bumps view_rev.
        r.toggle_hunk_fold(0, 0);
        let view_rev = r.view_rev;
        assert_eq!(r.approve_mechanical(), 0);
        assert!(r.collapsed_hunks.contains(&(0, 0)));
        assert!(r.view_rev > view_rev);
        let _ = std::fs::remove_dir_all(&repo);

        // 2. approve_noise: partial line rejection preserved, lines cleared, and view_rev bumped on fold.
        let mut rn = Review::new(
            vec![
                file("plain.txt", "x\n", "y\n"),
                file("Cargo.lock", "a1\na2\n", "b1\nb2\n"),
            ],
            false,
            Source::Staged,
        );
        rn.prepare(Path::new("/nonexistent"));
        let noise_fi = rn
            .files
            .iter()
            .position(|f| f.path == "Cargo.lock")
            .unwrap();
        rn.toggle_fold(noise_fi);
        rn.select_hunk(noise_fi, 0);
        let rej_li = rn.files[noise_fi].hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == diff::Kind::Del && l.is_code())
            .unwrap();
        rn.lines = Some(LineSel {
            fi: noise_fi,
            hi: 0,
            anchor: rej_li,
            cursor: rej_li,
            right: false,
        });
        assert!(matches!(rn.set_decision(Reject), Effect::LineNote(_, _, _)));
        rn.lines = Some(LineSel {
            fi: noise_fi,
            hi: 0,
            anchor: rej_li,
            cursor: rej_li,
            right: false,
        });
        assert_eq!(rn.approve_noise(), 1);
        assert_eq!(rn.lines, None);
        assert_eq!(rn.files[noise_fi].hunks[0].decision, Reject);
        assert_eq!(
            rn.files[noise_fi].hunks[0].lines[rej_li].decision,
            Some(Reject)
        );
        assert!(rn.files[noise_fi].hunks[0].any_line_approved());
        rn.toggle_fold(noise_fi);
        let view_rev_noise = rn.view_rev;
        assert_eq!(rn.approve_noise(), 0);
        assert!(rn.collapsed.contains(&noise_fi));
        assert!(rn.view_rev > view_rev_noise);

        // 3. approve_files: partial line rejection preserved and lines cleared.
        let mut rf = Review::new(
            vec![file("src/a.rs", "a\nb\n", "A\nB\n")],
            false,
            Source::Worktree,
        );
        let li = rf.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "a")
            .unwrap();
        rf.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: li,
            cursor: li,
            right: false,
        });
        assert!(matches!(rf.set_decision(Reject), Effect::LineNote(0, 0, 0)));
        rf.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: li,
            cursor: li,
            right: false,
        });
        assert_eq!(rf.approve_files(&[0]), 1);
        assert_eq!(rf.lines, None);
        assert_eq!(rf.files[0].hunks[0].decision, Reject);
        assert_eq!(rf.files[0].hunks[0].lines[li].decision, Some(Reject));
        assert!(rf.files[0].hunks[0].any_line_approved());
    }

    #[test]
    fn expand_split_range_does_not_span_across_unselected_add_lines() {
        let mut r = Review::new(
            vec![file("a.rs", "a\nb\nc\nd\n", "a\nB\nC\nd\n")],
            true,
            Source::Worktree,
        );
        let c_del = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == diff::Kind::Del && l.text == "c")
            .unwrap();
        let c_add = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.kind == diff::Kind::Add && l.text == "C")
            .unwrap();

        // Selecting only the second Add line `C` must not pull `first` back to `Del c` (or include `Add B`).
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: c_add,
            cursor: c_add,
            right: true,
        });
        let target_add = r.prepare_suggest_edit().unwrap();
        assert_eq!(target_add.range, Some((c_add, c_add)));
        assert_eq!(target_add.original, "C");

        // Selecting only `Del c` maps to its paired `Add C` only, not `Add B..=Add C`.
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: c_del,
            cursor: c_del,
            right: false,
        });
        let target_del = r.prepare_suggest_edit().unwrap();
        assert_eq!(target_del.range, Some((c_add, c_add)));
        assert_eq!(target_del.original, "C");
    }

    #[test]
    fn file_action_reject_does_not_undo_mixed_line_decision_file_to_pending() {
        let mut r = Review::new(
            vec![file("a.rs", "a\nb\n", "A\nB\n")],
            false,
            Source::Worktree,
        );
        let a_del = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "a")
            .unwrap();
        let a_add = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "A")
            .unwrap();
        let b_del = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "b")
            .unwrap();
        let b_add = r.files[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "B")
            .unwrap();

        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: a_del,
            cursor: a_add,
            right: true,
        });
        assert_eq!(r.set_decision(Approve), Effect::None);
        r.lines = Some(LineSel {
            fi: 0,
            hi: 0,
            anchor: b_del,
            cursor: b_add,
            right: true,
        });
        assert!(matches!(r.set_decision(Reject), Effect::LineNote(0, 0, 0)));
        assert_eq!(r.files[0].hunks[0].decision, Reject);
        assert!(r.files[0].hunks[0].has_line_decisions());

        // Rejecting the file must reject the whole file instead of toggling back to Pending.
        assert_eq!(r.file_action(0, Reject), Effect::FileNote(0));
        assert_eq!(r.files[0].hunks[0].decision, Reject);
        assert!(!r.files[0].hunks[0].has_line_decisions());
        assert_eq!(r.files[0].file_mode, Some(Reject));

        // Pressing file Reject again (now uniform without line decisions) toggles back to Pending.
        assert_eq!(r.file_action(0, Reject), Effect::None);
        assert_eq!(r.files[0].hunks[0].decision, Pending);
        assert_eq!(r.files[0].file_mode, None);
    }

    #[test]
    fn reloaded_preserves_github_and_unprepared_extra_notes() {
        let dir = crate::testutil::temp_dir("reload-github-extra");
        let mut r = Review::new(vec![file("a.rs", "x\n", "y\n")], false, Source::Worktree);
        r.github = Some(crate::github::Target {
            slug: "org/repo".into(),
            number: 42,
            commit: "deadbeef".into(),
            host: None,
        });
        r.extra_notes = notes::NoteFile {
            summary: "carried summary".into(),
            files: vec![notes::FileNotes {
                path: "a.rs".into(),
                summary: String::new(),
                annotations: vec![notes::Note {
                    new_range: Some([1, 1]),
                    summary: "carried annotation".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..notes::NoteFile::default()
        };

        let reloaded = r.reloaded(&dir, vec![file("a.rs", "x\n", "y\n")]);
        let gh = reloaded.github.expect("github target must be preserved");
        assert_eq!(gh.slug, "org/repo");
        assert_eq!(gh.number, 42);
        assert_eq!(gh.commit, "deadbeef");
        assert_eq!(reloaded.notes.summary, "carried summary");
        assert_eq!(reloaded.notes.on_hunk(0, 0).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shift_after_split_remaps_linked_and_tour_step_on_split_hunk() {
        let dir = crate::testutil::temp_dir("split-linked-tour");
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn\no\np\nq\nr\ns\nt\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nH\ni\nj\nk\nl\nm\nn\no\np\nq\nr\nS\nt\n";
        let mut r = Review::new(vec![file("a.rs", old, new)], false, Source::Worktree);
        r.prior = vec![
            Asked {
                id: 0,
                resolution: None,
                seen: None,
                changed: None,
                origin: None,
                kind: followup::AskKind::Comment,
                path: "a.rs".into(),
                line: Some(8),
                note: "in second half of hunk 0".into(),
            },
            Asked {
                id: 0,
                resolution: None,
                seen: None,
                changed: None,
                origin: None,
                kind: followup::AskKind::Comment,
                path: "a.rs".into(),
                line: Some(19),
                note: "in hunk 1".into(),
            },
        ];
        r.extra_notes = notes::NoteFile {
            tour: vec![
                notes::TourStep {
                    title: "Second half".into(),
                    path: "a.rs".into(),
                    new_range: Some([8, 8]),
                    ..Default::default()
                },
                notes::TourStep {
                    title: "Later hunk".into(),
                    path: "a.rs".into(),
                    new_range: Some([19, 19]),
                    ..Default::default()
                },
            ],
            ..notes::NoteFile::default()
        };
        r.prepare_fast(&dir);
        assert_eq!(r.files[0].hunks.len(), 2);
        assert_eq!(r.linked.by_file[0], vec![(Some(0), 0), (Some(1), 1)]);
        assert_eq!(r.notes.tour[0].hunk, Some(0));
        assert_eq!(r.notes.tour[1].hunk, Some(1));

        assert_eq!(r.split_hunk(), Some((0, 0, 2)));
        assert_eq!(r.files[0].hunks.len(), 3);
        assert_eq!(r.linked.by_file[0], vec![(Some(1), 0), (Some(2), 1)]);
        assert_eq!(r.notes.tour[0].hunk, Some(1));
        assert_eq!(r.notes.tour[1].hunk, Some(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggle_lines_and_jump_to_unfold_collapsed_mechanical_hunks() {
        let body =
            "fn helper(x: i32) -> i32 {\n    let y = x * 2;\n    let z = y + 1;\n    z * 3\n}\n";
        let repo = crate::testutil::temp_dir("unfold-mech");
        let mut r = Review::new(
            vec![
                file(
                    "a.rs",
                    &format!("fn keep() {{}}\n\n{body}"),
                    "fn keep() {}\n",
                ),
                file(
                    "b.rs",
                    "fn other() {}\n",
                    &format!("fn other() {{}}\n\n{body}"),
                ),
            ],
            false,
            Source::Worktree,
        );
        r.prepare_fast(&repo);
        assert!(r.collapsed_hunks.contains(&(0, 0)));

        let rev1 = r.view_rev;
        assert_eq!(r.toggle_lines(), Effect::None);
        assert!(r.lines.is_some());
        assert!(!r.collapsed_hunks.contains(&(0, 0)));
        assert!(r.view_rev > rev1);

        // Exit line mode, collapse the hunk again, then jump_to it.
        assert_eq!(r.toggle_lines(), Effect::None);
        r.toggle_hunk_fold(0, 0);
        assert!(r.collapsed_hunks.contains(&(0, 0)));

        let rev2 = r.view_rev;
        r.jump_to(0, 0, Some(0), None);
        assert!(!r.collapsed_hunks.contains(&(0, 0)));
        assert_eq!(r.jump_line, Some((0, 0, 0)));
        assert!(r.view_rev > rev2);
        let _ = std::fs::remove_dir_all(&repo);
    }
}
