// SPDX-License-Identifier: GPL-3.0-or-later
//! Terminal review interface (ratatui).
//!
//! It draws on /dev/tty rather than stdout, so the feedback printed on stdout at the
//! end can still be piped. Long text (multi-line notes, hunk edits) goes to $EDITOR.

mod bench;
mod draw;
mod input;
mod render;
mod rows;
mod theme;
mod tty;

use crate::diff::{self, Decision};
use crate::draft::Drafts;
use crate::review::{Effect, Review};
use crate::ui::{HlReceiver, Mode, Outcome, hl_jobs, spawn_highlighter};
use bench::bench;
use crossterm::event;
use ratatui::layout::Rect;
use ratatui::style::Color;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;
use theme::pal;
use tty::{Tty, install_panic_hook, run_editor, run_editor_plan};

/// `n` as a terminal coordinate, held at `u16::MAX` instead of wrapping around.
fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Hunk(usize, usize),
    /// A line comment: file, hunk, comment.
    Line(usize, usize, usize),
    File(usize),
    General,
    /// Every project rule, one per line.
    Rules,
}

impl Target {
    /// A note a saved reason can fill.
    fn takes_reason(self) -> bool {
        matches!(self, Target::Hunk(..) | Target::Line(..) | Target::File(_))
    }
}

/// A one-line text box in the bottom bar.
struct Input {
    target: Target,
    buf: Vec<char>,
    cur: usize,
    /// The saved reason last put in with Ctrl+R.
    reason: Option<usize>,
}

use crate::nav::{Peek, QuickOpen};
use crate::ui::keys::CommandPalette;

/// Multi-line inline buffer for drafting a suggested edit (`E`).
pub(super) struct SuggestEditor {
    pub target: crate::review::SuggestTarget,
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize,
    pub scroll: usize,
}

impl SuggestEditor {
    pub(super) fn new(target: crate::review::SuggestTarget) -> Self {
        let mut lines: Vec<String> = target.prefill.split('\n').map(str::to_owned).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len().saturating_sub(1);
        let col = lines[row].chars().count();
        Self {
            target,
            lines,
            row,
            col,
            scroll: 0,
        }
    }

    pub(super) fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub(super) fn reset(&mut self) {
        let mut lines: Vec<String> = self
            .target
            .original
            .split('\n')
            .map(str::to_owned)
            .collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        self.lines = lines;
        self.row = 0;
        self.col = 0;
        self.scroll = 0;
    }

    fn clamp_col(&mut self) {
        self.col = self.col.min(self.lines[self.row].chars().count());
    }

    pub(super) fn insert_char(&mut self, c: char) {
        let bi = char_byte(&self.lines[self.row], self.col);
        self.lines[self.row].insert(bi, c);
        self.col += 1;
    }

    pub(super) fn newline(&mut self) {
        let bi = char_byte(&self.lines[self.row], self.col);
        let rest = self.lines[self.row].split_off(bi);
        self.row += 1;
        self.lines.insert(self.row, rest);
        self.col = 0;
    }

    pub(super) fn backspace(&mut self) {
        if self.col > 0 {
            let start = char_byte(&self.lines[self.row], self.col - 1);
            let end = char_byte(&self.lines[self.row], self.col);
            self.lines[self.row].replace_range(start..end, "");
            self.col -= 1;
        } else if self.row > 0 {
            let cur = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.lines[self.row].chars().count();
            self.lines[self.row].push_str(&cur);
        }
    }

    pub(super) fn delete(&mut self) {
        let len = self.lines[self.row].chars().count();
        if self.col < len {
            let start = char_byte(&self.lines[self.row], self.col);
            let end = char_byte(&self.lines[self.row], self.col + 1);
            self.lines[self.row].replace_range(start..end, "");
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
        }
    }

    pub(super) fn left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.lines[self.row].chars().count();
        }
    }

    pub(super) fn right(&mut self) {
        let len = self.lines[self.row].chars().count();
        if self.col < len {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    pub(super) fn up(&mut self) {
        if self.row > 0 {
            self.row -= 1;
            self.clamp_col();
        }
    }

    pub(super) fn down(&mut self) {
        if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.clamp_col();
        }
    }

    pub(super) fn home(&mut self) {
        self.col = 0;
    }

    pub(super) fn end(&mut self) {
        self.col = self.lines[self.row].chars().count();
    }
}

fn char_byte(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

enum State {
    Normal,
    Input(Input),
    SuggestEdit(SuggestEditor),
    Search,
    FilterPath,
    ConfirmQuit,
    ConfirmSubmit,
    Help,
    /// The agent's last message, scrolled down this many lines.
    Agent(u16),
    QuickOpen(QuickOpen),
    CommandPalette(CommandPalette),
    Peek(Peek),
    /// Multi-session inbox switcher (`I`): selected row index.
    Inbox(usize),
}

enum Action {
    None,
    EditInput,
    EditSuggest,
    OpenEditor(crate::nav::EditorPlan),
}

struct App {
    repo: PathBuf,
    r: Review,
    mode: Mode,
    state: State,
    /// Top row of the diff view, and how far each side is scrolled sideways.
    scroll: usize,
    hscroll_left: usize,
    hscroll_right: usize,
    /// Fraction of the inner diff width given to the left pane in split view.
    split_ratio: f32,
    flash: Option<(String, Color)>,
    hl_rx: HlReceiver,
    update_rx: Option<mpsc::Receiver<crate::update::ReleaseInfo>>,
    result: Option<Outcome>,
    quit: bool,
    // Layout from the last draw, for the mouse and paging.
    main_area: Rect,
    list_area: Rect,
    list_inner: Rect,
    /// File, hunk and hunk lines (see `Row::lines`) of each visible row.
    visible: Vec<(usize, Option<usize>, diff::Pair)>,
    list_top: usize,
    drafts: Drafts,
    /// Cached flattened rows for the diff view, keyed by `(r.view_rev, width)`.
    rows_cache: Vec<rows::Row>,
    rows_key: Option<(u64, usize)>,
    /// Active gutter drag for multi-line selection: `(fi, hi, prefer_right)`.
    line_drag: Option<(usize, usize, bool)>,
    /// In-diff search (`/` or `Ctrl+F`).
    search: crate::search::Search,
    /// File rail organization: tree view, collapsed dirs, quick filters, cached rows.
    rail: crate::rail::Rail,
    /// The file rail's rows as last drawn, for the mouse.
    rail_rows: std::sync::Arc<[crate::rail::RailRow]>,
    /// Multi-session inbox controller (`approbo inbox`).
    inbox: Option<crate::inbox::Inbox>,
    /// Deferred inbox active-session reload detected while a modal/input was open.
    pending_inbox_reload: bool,
    /// Deferred switch to `Mode::Hook` for a pending inbox reload.
    pending_inbox_hook: bool,
}

impl App {
    fn new(
        repo: PathBuf,
        mut review: Review,
        mode: Mode,
        inbox: Option<crate::inbox::Inbox>,
        bench: bool,
    ) -> App {
        let jobs = hl_jobs(&review.files);
        // A bench run times the review alone: no drafts, checks or update check.
        let (drafts, restored) = if bench {
            (Drafts::off(), 0)
        } else {
            Drafts::open(&repo, &mut review)
        };
        if !bench {
            review.start_checks(&repo, || {});
        }
        review.start_risk(&repo, || {});
        let rx = spawn_highlighter(jobs, || {});
        let update_rx = if bench {
            None
        } else {
            crate::update::maybe_check_background(|| {})
        };
        let mut app = App {
            repo,
            r: review,
            mode,
            state: State::Normal,
            scroll: 0,
            hscroll_left: 0,
            hscroll_right: 0,
            split_ratio: 0.5,
            flash: None,
            hl_rx: rx,
            update_rx,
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
            inbox,
            pending_inbox_reload: false,
            pending_inbox_hook: false,
        };
        if restored > 0 {
            let clear = crate::ui::keys::key(crate::ui::keys::Command::Clear)
                .map(|k| format!(". {k} clears a hunk"))
                .unwrap_or_default();
            app.info(format!(
                "restored your unsubmitted review of {restored} file(s){clear}"
            ));
        }
        app
    }
}

/// Show `review` in the terminal until it's submitted (`Some`) or quit (`None`).
pub fn run(repo: PathBuf, review: Review, mode: Mode) -> Result<Option<Outcome>, String> {
    run_with_inbox(repo, review, mode, None)
}

/// Show the multi-session inbox in the terminal until quit.
pub fn run_inbox(mut inbox: crate::inbox::Inbox, cfg: &crate::ui::UiConfig) -> Result<(), String> {
    let (repo, review, mode) = match inbox.first_id() {
        Some(id) => inbox
            .load_session(&id, cfg)
            .unwrap_or_else(|_| crate::inbox::Inbox::empty_review(cfg)),
        None => crate::inbox::Inbox::empty_review(cfg),
    };
    let _ = run_with_inbox(repo, review, mode, Some(inbox))?;
    Ok(())
}

fn run_with_inbox(
    repo: PathBuf,
    review: Review,
    mode: Mode,
    inbox: Option<crate::inbox::Inbox>,
) -> Result<Option<Outcome>, String> {
    if crate::perf::on() {
        return bench(App::new(repo, review, mode, inbox, true));
    }
    let mut app = App::new(repo, review, mode, inbox, false);
    install_panic_hook();
    let mut tty = Tty::open()?;
    let io = |e: std::io::Error| e.to_string();
    let mut needs_draw = true;
    while !app.quit {
        while let Ok((i, hl)) = app.hl_rx.try_recv() {
            if let Some(f) = app.r.files.get_mut(i) {
                f.hl = Some(hl);
                needs_draw = true;
            }
        }
        if app.r.poll() {
            needs_draw = true;
        }
        if app.poll_peek() {
            needs_draw = true;
        }
        if let Some(rx) = &app.update_rx {
            match rx.try_recv() {
                Ok(info) => {
                    if app.flash.is_none() {
                        app.info(format!(
                            "update available: v{} → v{} · run `approbo update` (or set [update] check = false)",
                            crate::update::CURRENT_VERSION,
                            info.version
                        ));
                        needs_draw = true;
                    }
                    app.update_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => app.update_rx = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if matches!(app.state, State::Normal) && app.reload(false) {
            needs_draw = true;
        }
        if app.poll_inbox() {
            needs_draw = true;
        }
        app.drafts.tick(&app.r);
        if needs_draw {
            tty.term.draw(|f| app.draw(f)).map_err(io)?;
            needs_draw = false;
        }
        if !event::poll(Duration::from_millis(100)).map_err(io)? {
            continue;
        }
        needs_draw = true;
        let tty_res = match app.handle(event::read().map_err(io)?) {
            Action::None => Ok(()),
            Action::EditInput => app.edit_input(&mut tty),
            Action::EditSuggest => app.edit_suggest(&mut tty),
            Action::OpenEditor(plan) => app.launch_editor(&mut tty, &plan),
        };
        if let Err(e) = tty_res {
            app.drafts.save(&app.r);
            drop(tty);
            return Err(e);
        }
    }
    app.drafts.save(&app.r);
    drop(tty);
    Ok(app.result)
}

impl App {
    /// Move the open text box's text to $EDITOR, and save what comes back.
    fn edit_input(&mut self, tty: &mut Tty) -> Result<(), String> {
        let State::Input(inp) = std::mem::replace(&mut self.state, State::Normal) else {
            return Ok(());
        };
        let text: String = inp.buf.iter().collect();
        let run = run_editor(tty, &text, "md");
        match run.result {
            Ok(t) => self.set_text(inp.target, t.trim_end().to_owned()),
            Err(e) => {
                self.error(e);
                self.state = State::Input(inp);
            }
        }
        match run.tty_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Move the open suggested-edit buffer to $EDITOR, and save what comes back as a diff.
    fn edit_suggest(&mut self, tty: &mut Tty) -> Result<(), String> {
        let State::SuggestEdit(ed) = std::mem::replace(&mut self.state, State::Normal) else {
            return Ok(());
        };
        let ext = self
            .r
            .files
            .get(ed.target.fi)
            .map(|f| f.ext())
            .filter(|e| !e.is_empty())
            .unwrap_or("txt");
        let text = ed.text();
        let run = run_editor(tty, &text, ext);
        match run.result {
            Ok(t) => {
                let normalized = t.replace("\r\n", "\n");
                let cleaned = if !ed.target.original.ends_with('\n') && normalized.ends_with('\n') {
                    normalized
                        .strip_suffix('\n')
                        .unwrap_or(&normalized)
                        .to_owned()
                } else {
                    normalized
                };
                if self.r.apply_suggest_edit(&ed.target, cleaned).is_some() {
                    self.info("saved suggested edit (diff only; files unchanged)");
                } else {
                    self.info("suggested edit unchanged");
                }
            }
            Err(e) => {
                self.error(e);
                self.state = State::SuggestEdit(ed);
            }
        }
        match run.tty_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Launch an external editor for a source file at `file:line`.
    fn launch_editor(
        &mut self,
        tty: &mut Tty,
        plan: &crate::nav::EditorPlan,
    ) -> Result<(), String> {
        let (res, tty_err) = if plan.is_terminal {
            let run = run_editor_plan(tty, plan);
            (run.result, run.tty_err)
        } else {
            (crate::nav::spawn_editor_detached(plan, &[]), None)
        };
        match res {
            Ok(()) => {
                if !plan.is_terminal {
                    self.info(format!("opened in {}", plan.name));
                }
            }
            Err(e) => self.error(e),
        }
        match tty_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn editor_action_for(&mut self, target: crate::nav::EditorTarget) -> Action {
        let cfg = crate::ui::ui_config();
        let Some(spec) = crate::nav::resolve_editor_spec(cfg.editor.as_deref()) else {
            self.error("set [ui] editor in config.toml or $EDITOR to open files".into());
            return Action::None;
        };
        match crate::nav::build_editor_plan(&spec, &target) {
            Some(plan) => Action::OpenEditor(plan),
            None => {
                self.error("configured editor command is empty".into());
                Action::None
            }
        }
    }

    fn error(&mut self, e: String) {
        self.flash = Some((e, pal::RED));
    }

    /// Read the diff again if it changed (watch mode), or now when asked.
    /// Returns whether the screen needs redrawing.
    fn reload(&mut self, now: bool) -> bool {
        let res = crate::ui::reload(&self.repo, &mut self.r, &mut self.drafts, now);
        self.apply_reload(res)
    }

    fn apply_reload(&mut self, res: Result<Option<crate::ui::Reloaded>, String>) -> bool {
        match res {
            Ok(Some((jobs, msg))) => {
                let rx = spawn_highlighter(jobs, || {});
                self.r.start_risk(&self.repo, || {});
                self.hl_rx = rx;
                self.rows_cache.clear();
                self.rows_key = None;
                self.visible.clear();
                self.line_drag = None;
                self.pending_inbox_reload = false;
                self.pending_inbox_hook = false;
                self.search.recompute(&self.r.files);
                if let Some(msg) = msg {
                    self.info(msg);
                }
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.error(e);
                true
            }
        }
    }

    fn poll_inbox(&mut self) -> bool {
        let Some(inbox) = self.inbox.as_mut() else {
            return false;
        };
        let prev_active = inbox
            .active_item()
            .map(|i| (i.pending_hunks, i.high_flags, i.waiting_hook, i.updated_at));
        let changed = inbox.poll();
        let next_active = inbox
            .active_item()
            .map(|i| (i.pending_hunks, i.high_flags, i.waiting_hook, i.updated_at));
        let active_changed = prev_active.is_some() && next_active != prev_active;
        let became_waiting = next_active.is_some_and(|(_, _, w, _)| w);
        self.apply_inbox_poll(changed, active_changed, became_waiting)
    }

    fn apply_inbox_poll(
        &mut self,
        changed: bool,
        active_changed: bool,
        became_waiting: bool,
    ) -> bool {
        let Some(inbox) = self.inbox.as_ref() else {
            return false;
        };
        let item_len = inbox.items.len();
        if let State::Inbox(sel) = &mut self.state {
            *sel = (*sel).min(item_len.saturating_sub(1));
        }
        let auto_load = if inbox.active_id.is_none() {
            inbox.first_id()
        } else {
            None
        };
        if !matches!(self.state, State::Normal) {
            if active_changed {
                self.pending_inbox_reload = true;
                if became_waiting {
                    self.pending_inbox_hook = true;
                }
            }
            return changed;
        }
        if let Some(next_id) = auto_load {
            self.pending_inbox_reload = false;
            self.pending_inbox_hook = false;
            self.switch_inbox_session(&next_id);
            return true;
        }
        if active_changed || self.pending_inbox_reload {
            let hook = became_waiting || self.pending_inbox_hook;
            self.pending_inbox_reload = false;
            self.pending_inbox_hook = false;
            if hook {
                self.mode = Mode::Hook;
            }
            return self.reload(true) || changed;
        }
        changed
    }

    fn info(&mut self, s: impl Into<String>) {
        self.flash = Some((s.into(), pal::DIM));
    }

    fn text_of(&self, t: Target) -> String {
        match t {
            Target::Hunk(fi, hi) => self
                .r
                .files
                .get(fi)
                .and_then(|f| f.hunks.get(hi))
                .map(|h| h.note.clone())
                .unwrap_or_default(),
            Target::Line(fi, hi, ci) => self
                .r
                .files
                .get(fi)
                .and_then(|f| f.hunks.get(hi))
                .and_then(|h| h.comments.get(ci))
                .map(|c| c.text.clone())
                .unwrap_or_default(),
            Target::File(fi) => self
                .r
                .files
                .get(fi)
                .map(|f| f.note.clone())
                .unwrap_or_default(),
            Target::General => self.r.general.clone(),
            Target::Rules => self.r.rules.join("\n"),
        }
    }

    fn set_text(&mut self, t: Target, s: String) {
        let updated = match t {
            Target::Hunk(fi, hi) => {
                if let Some(h) = self.r.files.get_mut(fi).and_then(|f| f.hunks.get_mut(hi)) {
                    h.note = s;
                    true
                } else {
                    false
                }
            }
            Target::Line(fi, hi, ci) => {
                if let Some(c) = self
                    .r
                    .files
                    .get_mut(fi)
                    .and_then(|f| f.hunks.get_mut(hi))
                    .and_then(|h| h.comments.get_mut(ci))
                {
                    c.text = s;
                    self.r.drop_if_empty(fi, hi, ci);
                    true
                } else {
                    false
                }
            }
            Target::File(fi) => {
                if let Some(f) = self.r.files.get_mut(fi) {
                    f.note = s;
                    true
                } else {
                    false
                }
            }
            Target::General => {
                self.r.general = s;
                true
            }
            Target::Rules => {
                self.r.rules = s.lines().map(|l| l.trim().to_owned()).collect();
                self.r.tidy_rules();
                true
            }
        };
        if updated {
            self.r.dirty = true;
            self.r.touch();
        }
    }

    /// Leave a text box without saving. A new line comment left empty goes away,
    /// and so does an empty rule.
    fn cancel_input(&mut self) {
        match std::mem::replace(&mut self.state, State::Normal) {
            State::Input(Input {
                target: Target::Line(fi, hi, ci),
                ..
            }) => self.r.drop_if_empty(fi, hi, ci),
            State::Input(Input {
                target: Target::Rules,
                ..
            }) => self.r.tidy_rules(),
            _ => {}
        }
    }

    fn open_input(&mut self, target: Target) {
        let buf: Vec<char> = self.text_of(target).chars().collect();
        let cur = buf.len();
        self.state = State::Input(Input {
            target,
            buf,
            cur,
            reason: None,
        });
    }

    /// Ctrl+R in a note: put the next saved reason in place of the text.
    fn next_reason(&mut self) {
        let n = self.r.cfg.reasons.len();
        let State::Input(inp) = &mut self.state else {
            return;
        };
        if n == 0 || !inp.target.takes_reason() {
            return;
        }
        let i = inp.reason.map_or(0, |i| (i + 1) % n);
        inp.reason = Some(i);
        inp.buf = self.r.cfg.reasons[i].chars().collect();
        inp.cur = inp.buf.len();
    }

    /// `!`: a new rule from the selected note, then every rule to edit.
    fn add_rule(&mut self) {
        self.r.add_rule();
        self.open_input(Target::Rules);
    }

    /// Turn what the review asks for next into a text box or a message.
    fn effect(&mut self, e: Effect) -> Action {
        match e {
            Effect::None => {}
            Effect::HunkNote(fi, hi) => self.open_input(Target::Hunk(fi, hi)),
            Effect::FileNote(fi) => self.open_input(Target::File(fi)),
            Effect::LineNote(fi, hi, ci) => self.open_input(Target::Line(fi, hi, ci)),
            Effect::NoLines => self.info("this hunk has no lines to comment on"),
            Effect::Binary => self.info("binary file: it can't be shown in full"),
            #[cfg(any(feature = "gui", test))]
            Effect::NotRenderable => {
                self.info("only Markdown, SVG and notebook files have a rendered view")
            }
            Effect::ReadOnly => {
                self.info("this review is feedback only: there's nothing to commit")
            }
        }
        Action::None
    }

    fn set_decision(&mut self, d: Decision) -> Action {
        let e = self.r.set_decision(d);
        self.effect(e)
    }

    fn file_action(&mut self, d: Decision) -> Action {
        let Some(fi) = self.r.cur_file() else {
            return Action::None;
        };
        let e = self.r.file_action(fi, d);
        self.effect(e)
    }

    /// Enter: write the note that fits the selection.
    fn edit_note(&mut self) {
        let Some((fi, hi)) = self.r.sel_pair() else {
            return;
        };
        let Some(f) = self.r.files.get(fi) else {
            return;
        };
        let Some(h) = f.hunks.get(hi) else {
            return;
        };
        match h.decision {
            Decision::Reject | Decision::Comment | Decision::Ask => {
                self.open_input(Target::Hunk(fi, hi));
            }
            _ if f.file_mode.is_some() => self.open_input(Target::File(fi)),
            _ => self.info(decide_first_hint()),
        }
    }

    fn switch_inbox_session(&mut self, id: &str) -> bool {
        self.drafts.save(&self.r);
        let ui_cfg = crate::ui::ui_config();
        let Some(inbox) = self.inbox.as_mut() else {
            return false;
        };
        match inbox.load_session(id, &ui_cfg) {
            Ok((repo, mut review, mode)) => {
                let (drafts, _) = Drafts::open(&repo, &mut review);
                review.start_checks(&repo, || {});
                review.start_risk(&repo, || {});
                let rx = spawn_highlighter(hl_jobs(&review.files), || {});
                self.repo = repo;
                self.r = review;
                self.mode = mode;
                self.drafts = drafts;
                self.hl_rx = rx;
                self.scroll = 0;
                self.hscroll_left = 0;
                self.hscroll_right = 0;
                self.rows_cache.clear();
                self.rows_key = None;
                self.visible.clear();
                self.line_drag = None;
                self.pending_inbox_reload = false;
                self.pending_inbox_hook = false;
                self.search.recompute(&self.r.files);
                self.state = State::Normal;
                true
            }
            Err(e) => {
                self.error(e);
                false
            }
        }
    }

    fn load_empty_inbox(&mut self) {
        let ui_cfg = crate::ui::ui_config();
        let (repo, review, mode) = crate::inbox::Inbox::empty_review(&ui_cfg);
        self.repo = repo;
        self.r = review;
        self.mode = mode;
        self.drafts = Drafts::off();
        self.scroll = 0;
        self.hscroll_left = 0;
        self.hscroll_right = 0;
        self.rows_cache.clear();
        self.rows_key = None;
        self.visible.clear();
        self.line_drag = None;
        self.pending_inbox_reload = false;
        self.pending_inbox_hook = false;
        self.search.recompute(&self.r.files);
    }

    fn finish_inbox_submit(&mut self, notice: Option<String>, next: Option<String>) {
        let switched = if let Some(next_id) = next {
            if self.switch_inbox_session(&next_id) {
                true
            } else {
                self.load_empty_inbox();
                false
            }
        } else {
            self.load_empty_inbox();
            true
        };
        if switched && let Some(notice) = notice {
            self.info(notice);
        }
    }

    fn submit(&mut self) {
        if self.inbox.is_some() {
            if self
                .inbox
                .as_ref()
                .and_then(|i| i.active_id.as_ref())
                .is_none()
            {
                self.info("inbox is clear — waiting for pending sessions");
                return;
            }
            match self.r.submit(&self.repo) {
                Ok(s) => {
                    self.drafts.discard();
                    let ui_cfg = crate::ui::ui_config();
                    let (notice, next) = self
                        .inbox
                        .as_mut()
                        .unwrap()
                        .complete_submit(&s, self.mode, &ui_cfg);
                    self.finish_inbox_submit(notice, next);
                }
                Err(e) => self.error(format!("could not apply: {e}")),
            }
            return;
        }
        match self.r.submit(&self.repo) {
            Ok(s) => {
                self.drafts.discard();
                self.result = Some(Outcome::from(s));
                self.quit = true;
            }
            Err(e) => self.error(format!("could not apply: {e}")),
        }
    }
}

/// What to press to give a hunk a reason, comment or question, following `[keys]`.
fn decide_first_hint() -> String {
    use crate::ui::keys::{Command, key};
    let parts: Vec<String> = [
        (Decision::Reject, "reject"),
        (Decision::Comment, "comment"),
        (Decision::Ask, "ask"),
    ]
    .into_iter()
    .filter_map(|(d, what)| Some(format!("{} to {what}", key(Command::Decide(d))?)))
    .collect();
    match parts.as_slice() {
        [] => "reject, comment on or ask about the hunk first".to_owned(),
        [one] => format!("press {one} first"),
        [rest @ .., last] => format!("press {} or {last} first", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_item(id: &str) -> crate::inbox::InboxItem {
        crate::inbox::InboxItem {
            id: id.into(),
            short_id: id.into(),
            repo_name: format!("repo-{id}"),
            repo_root: PathBuf::from("."),
            repos: vec![PathBuf::from(".")],
            agent: "claude".into(),
            summary: String::new(),
            files: 1,
            pending_hunks: 1,
            high_flags: 0,
            waiting_hook: false,
            updated_at: 0,
        }
    }

    #[test]
    fn inbox_poll_defers_reload_and_autoload_while_modal_open() {
        let mut app = input::tests::test_app();
        let mut inbox = crate::inbox::Inbox::open(false);
        inbox.items = vec![fake_item("s1")];
        inbox.active_id = Some("s1".into());
        app.inbox = Some(inbox);

        // Open State::Input on hunk 0: active_changed must be deferred, not run immediately.
        app.open_input(Target::Hunk(0, 0));
        assert!(matches!(app.state, State::Input(_)));
        app.apply_inbox_poll(true, true, true);
        assert!(matches!(app.state, State::Input(_)));
        assert!(app.pending_inbox_reload);
        assert!(app.pending_inbox_hook);
        assert!(app.mode == Mode::Manual);

        // Returning to State::Normal flushes the deferred reload and hook mode.
        app.state = State::Normal;
        app.apply_inbox_poll(false, false, false);
        assert!(!app.pending_inbox_reload);
        assert!(!app.pending_inbox_hook);
        assert!(app.mode == Mode::Hook);

        // State::Inbox(sel) is clamped when items shrink during poll.
        app.inbox.as_mut().unwrap().items = vec![fake_item("s1"), fake_item("s2")];
        app.state = State::Inbox(5);
        app.apply_inbox_poll(true, false, false);
        assert!(matches!(app.state, State::Inbox(1)));
    }

    #[test]
    fn stale_target_indices_do_not_panic_in_text_of_set_text_and_prompt() {
        let mut app = input::tests::test_app();
        app.r.files.clear();
        for t in [Target::File(0), Target::Hunk(0, 0), Target::Line(0, 0, 0)] {
            assert_eq!(app.text_of(t), "");
            app.set_text(t, "hello".into());
            assert!(!app.r.dirty);
            assert!(!app.prompt(t).is_empty());
        }
    }

    #[test]
    fn failed_switch_inbox_session_after_submit_loads_empty_and_keeps_error_flash() {
        let mut app = input::tests::test_app();
        let inbox = crate::inbox::Inbox::open(false);
        app.inbox = Some(inbox);

        app.finish_inbox_submit(
            Some("sent feedback".into()),
            Some("nonexistent-session-id".into()),
        );
        assert!(
            app.r.files.is_empty(),
            "stale submitted review should be cleared when next session fails to load"
        );
        let (msg, col) = app.flash.as_ref().expect("expected error flash");
        assert_eq!(*col, pal::RED, "error flash was overwritten: {msg:?}");
        assert!(
            msg.contains("nonexistent-session-id"),
            "unexpected error flash: {msg:?}"
        );
    }

    #[test]
    fn switch_inbox_session_and_load_empty_inbox_clear_pending_flags() {
        struct SessionCleanup {
            id: String,
            repo: PathBuf,
        }
        impl Drop for SessionCleanup {
            fn drop(&mut self) {
                crate::hook_session::remove(&self.id);
                let _ = std::fs::remove_dir_all(&self.repo);
            }
        }

        let id = format!("tui-switch-clear-{}", std::process::id());
        let repo = crate::testutil::repo("tui-switch-clear");
        let _cleanup = SessionCleanup {
            id: id.clone(),
            repo: repo.to_path_buf(),
        };
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        crate::testutil::git(&repo, &["add", "."]);
        crate::testutil::git(&repo, &["commit", "-qm", "init"]);
        crate::hook_session::prompt_submit(&id, "claude", &repo, None, "edit a");
        let a_path = repo.join("a.txt");
        crate::hook_session::pre_edit(&id, &repo, &a_path.to_string_lossy());
        std::fs::write(&a_path, "two\n").unwrap();

        let mut app = input::tests::test_app();
        app.inbox = Some(crate::inbox::Inbox::open(false));
        app.pending_inbox_reload = true;
        app.pending_inbox_hook = true;
        assert!(app.switch_inbox_session(&id));
        assert!(!app.pending_inbox_reload);
        assert!(!app.pending_inbox_hook);

        app.pending_inbox_reload = true;
        app.pending_inbox_hook = true;
        app.load_empty_inbox();
        assert!(!app.pending_inbox_reload);
        assert!(!app.pending_inbox_hook);
    }
}
