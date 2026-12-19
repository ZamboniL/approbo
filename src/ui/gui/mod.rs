// SPDX-License-Identifier: GPL-3.0-or-later
//! egui review window.

mod backend;
mod badge;
mod bench;
mod capture;
mod chrome;
mod code;
mod diff;
mod glide;
mod hunk;
mod icons;
mod markdown;
mod overlays;
mod panels;
mod settings;
mod theme;
mod widgets;

use crate::diff::{DLine, Decision};
use crate::draft::Drafts;
use crate::review::{Effect, Review};
use crate::ui::keys::{self, Command};
use crate::ui::{HlReceiver, Mode, Outcome, hl_jobs, spawn_highlighter_with_theme};
use backend::event_loop_hook;
use bench::Bench;
use capture::Capture;
use eframe::egui::{self, Event, Key, Stroke};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use theme::{Palette, ThemeKind, ThemePref, setup_fonts, setup_style, syntax_palette};

/// Active top-level page in the window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Review,
    Turn,
}

/// Incrementally revealed unchanged lines for one gap around/between hunks.
#[derive(Default)]
pub(super) struct ExpandedGap {
    pub top: Vec<DLine>,
    pub bottom: Vec<DLine>,
}

/// Direction to expand unchanged context in a gap.
#[derive(Clone, Copy)]
pub(super) enum ExpandDir {
    Down,
    Up,
    All,
}

/// Optional drawer docked directly above the slim 36px footer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FooterDrawer {
    Feedback,
    Keys,
}

/// Progress messages sent by the background self-update installer thread.
pub(super) enum UpdateInstallMsg {
    Progress(String),
    Done(String),
    Err(String),
}

/// Current state of update checking / installation shared by the bottom banner
/// and the Settings modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available(crate::update::ReleaseInfo),
    Updating {
        info: crate::update::ReleaseInfo,
        step: String,
    },
    Updated {
        version: String,
    },
    Failed {
        info: Option<crate::update::ReleaseInfo>,
        error: String,
    },
}

/// Live update check and self-update state owned by [`App`].
pub(super) struct UpdateState {
    bg_rx: Option<mpsc::Receiver<crate::update::ReleaseInfo>>,
    check_rx: Option<mpsc::Receiver<Result<crate::update::CheckOutcome, String>>>,
    install_rx: Option<mpsc::Receiver<UpdateInstallMsg>>,
    pub(super) phase: UpdatePhase,
    pub(super) show_banner: bool,
}

impl UpdateState {
    pub(super) fn idle() -> Self {
        Self {
            bg_rx: None,
            check_rx: None,
            install_rx: None,
            phase: UpdatePhase::Idle,
            show_banner: false,
        }
    }

    pub(super) fn start(wake: impl Fn() + Send + 'static) -> Self {
        let mut s = Self::idle();
        s.bg_rx = crate::update::maybe_check_background(wake);
        s.poll();
        s
    }

    pub(super) fn poll(&mut self) {
        if let Some(rx) = &self.bg_rx {
            match rx.try_recv() {
                Ok(info) => {
                    if matches!(self.phase, UpdatePhase::Idle) {
                        self.phase = UpdatePhase::Available(info);
                        self.show_banner = true;
                    }
                    self.bg_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.bg_rx = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.check_rx {
            match rx.try_recv() {
                Ok(Ok(crate::update::CheckOutcome::UpToDate)) => {
                    self.phase = UpdatePhase::UpToDate;
                    self.show_banner = false;
                    self.check_rx = None;
                }
                Ok(Ok(crate::update::CheckOutcome::UpdateAvailable(info))) => {
                    self.phase = UpdatePhase::Available(info);
                    self.show_banner = true;
                    self.check_rx = None;
                }
                Ok(Err(error)) => {
                    self.phase = UpdatePhase::Failed { info: None, error };
                    self.check_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if matches!(self.phase, UpdatePhase::Checking) {
                        self.phase = UpdatePhase::Failed {
                            info: None,
                            error: "Update check worker exited unexpectedly.".into(),
                        };
                    }
                    self.check_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let mut clear_install = false;
        if let Some(rx) = &self.install_rx {
            loop {
                match rx.try_recv() {
                    Ok(UpdateInstallMsg::Progress(step)) => {
                        if let UpdatePhase::Updating { step: cur, .. } = &mut self.phase {
                            *cur = step;
                        }
                    }
                    Ok(UpdateInstallMsg::Done(version)) => {
                        self.phase = UpdatePhase::Updated { version };
                        self.show_banner = true;
                        clear_install = true;
                        break;
                    }
                    Ok(UpdateInstallMsg::Err(error)) => {
                        let prev = match &self.phase {
                            UpdatePhase::Updating { info, .. } => Some(info.clone()),
                            _ => None,
                        };
                        self.phase = UpdatePhase::Failed { info: prev, error };
                        self.show_banner = true;
                        clear_install = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if let UpdatePhase::Updating { info, .. } = &self.phase {
                            self.phase = UpdatePhase::Failed {
                                info: Some(info.clone()),
                                error: "Update install worker exited unexpectedly.".into(),
                            };
                            self.show_banner = true;
                        }
                        clear_install = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        if clear_install {
            self.install_rx = None;
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Checking | UpdatePhase::Updating { .. }
        )
    }

    pub(super) fn available_release(&self) -> Option<&crate::update::ReleaseInfo> {
        match &self.phase {
            UpdatePhase::Available(info) => Some(info),
            UpdatePhase::Failed { info, .. } => info.as_ref(),
            _ => None,
        }
    }

    pub(super) fn start_check(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.check_rx = Some(rx);
        self.phase = UpdatePhase::Checking;
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let res = crate::update::check_latest();
            let _ = tx.send(res);
            wake.request_repaint();
        });
    }

    pub(super) fn start_install(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        let Some(info) = self.available_release().cloned() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.install_rx = Some(rx);
        self.phase = UpdatePhase::Updating {
            info: info.clone(),
            step: "Starting update…".into(),
        };
        self.show_banner = true;
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let tx_prog = tx.clone();
            let wake_prog = wake.clone();
            let res = crate::update::install_release(&info, move |step| {
                let _ = tx_prog.send(UpdateInstallMsg::Progress(step.to_owned()));
                wake_prog.request_repaint();
            });
            match res {
                Ok(_) => {
                    let _ = tx.send(UpdateInstallMsg::Done(info.version));
                }
                Err(e) => {
                    let _ = tx.send(UpdateInstallMsg::Err(e));
                }
            }
            wake.request_repaint();
        });
    }

    pub(super) fn snooze(&mut self) {
        crate::update::snooze_banner();
        self.show_banner = false;
    }

    pub(super) fn stop_seeing(&mut self) -> Result<(), String> {
        crate::update::set_check_enabled(false)?;
        self.show_banner = false;
        Ok(())
    }
}

/// Show `review` in the window until it's submitted (`Some`) or closed (`None`).
pub fn run(repo: PathBuf, review: Review, mode: Mode) -> Result<Option<Outcome>, String> {
    run_with_inbox(repo, review, mode, None)
}

/// Show the multi-session inbox in the window until closed.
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
    mut review: Review,
    mode: Mode,
    inbox: Option<crate::inbox::Inbox>,
) -> Result<Option<Outcome>, String> {
    let result: Rc<RefCell<Option<Outcome>>> = Rc::default();
    let capture = Capture::from_env();
    let bench = Bench::from_env();
    if bench.is_some() {
        crate::perf::mark("ui_started");
        crate::perf::info("files", review.files.len());
    }
    // A scripted window (a screenshot or a bench run) looks the same everywhere and
    // leaves the user's settings, drafts and checks alone.
    let scripted = capture.is_some() || bench.is_some();
    let (drafts, restored) = if scripted {
        (Drafts::off(), 0)
    } else {
        Drafts::open(&repo, &mut review)
    };
    let notice = (restored > 0).then(|| {
        let clear = keys::key(Command::Clear)
            .map(|k| format!(" Press {k} on a hunk to clear it."))
            .unwrap_or_default();
        format!("Restored your unsubmitted review of {restored} file(s).{clear}")
    });
    let name = repo
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let frame = chrome::Frame::pick();
    // Scripted screenshots always use Graphite dark, so they look the same everywhere.
    let theme_pref = if scripted {
        ThemePref::Graphite
    } else {
        ThemePref::load()
    };
    let split_ratio = if scripted {
        code::SPLIT_RATIO_DEFAULT
    } else {
        theme::load_split_ratio(
            code::SPLIT_RATIO_DEFAULT,
            code::SPLIT_RATIO_MIN,
            code::SPLIT_RATIO_MAX,
        )
    };
    let title = if inbox.is_some() {
        "approbo: Inbox".to_owned()
    } else {
        format!("approbo: {name}")
    };
    let opts = eframe::NativeOptions {
        viewport: frame.viewport(
            egui::ViewportBuilder::default()
                .with_title(title)
                .with_app_id("approbo")
                .with_inner_size([1320.0, 880.0])
                .with_min_inner_size([680.0, 440.0]),
        ),
        event_loop_builder: event_loop_hook(),
        // A bench run times frames back to back, not at the display's refresh rate.
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: bench.is_none(),
            ..Default::default()
        },
        ..Default::default()
    };
    // A scripted window leaves the probe to whoever runs it (the perf suite runs it
    // first), so its runs all draw the same way.
    #[cfg(target_os = "linux")]
    if !scripted {
        crate::gpu::probe_in_background();
    }
    let res = result.clone();
    let capture_err = capture.as_ref().map(Capture::error_handle);
    eframe::run_native(
        "approbo",
        opts,
        Box::new(move |cc| {
            let theme = theme_pref.resolve(cc.egui_ctx.system_theme());
            setup_fonts(&cc.egui_ctx);
            let mut review = review;
            let wake = cc.egui_ctx.clone();
            if !scripted {
                review.start_checks(&repo, move || wake.request_repaint());
            }
            let wake_risk = cc.egui_ctx.clone();
            review.start_risk(&repo, move || wake_risk.request_repaint());
            let light_syntax_theme = if scripted {
                crate::settings::DEFAULT_LIGHT_THEME.to_owned()
            } else {
                crate::settings::load_light_theme()
            };
            let initial_syntax_theme = match theme {
                ThemeKind::Graphite => None,
                ThemeKind::StoneLight => Some(light_syntax_theme.clone()),
            };
            let pal = syntax_palette(theme, initial_syntax_theme.as_deref());
            setup_style(&cc.egui_ctx, pal);
            let ctx = cc.egui_ctx.clone();
            let jobs = hl_jobs(&review.files);
            let hl_left = jobs.len();
            let rx = spawn_highlighter_with_theme(jobs, initial_syntax_theme, move || {
                ctx.request_repaint();
            });
            let update = if scripted {
                UpdateState::idle()
            } else {
                let wake_upd = cc.egui_ctx.clone();
                UpdateState::start(move || wake_upd.request_repaint())
            };
            let setup_offer = if scripted {
                Vec::new()
            } else {
                crate::commands::setup::offer()
            };
            let sidebar = if inbox.is_some() {
                Some(SidebarPane::Sessions)
            } else {
                Some(SidebarPane::Files)
            };
            Ok(Box::new(App {
                repo,
                r: review,
                mode,
                focus: Focus::default(),
                error: None,
                result: res,
                done: false,
                hl_rx: rx,
                tab: Tab::Review,
                sidebar,
                drawer: None,
                theme_pref,
                theme,
                pal,
                expanded_notes: HashSet::new(),
                hidden_hunk_notes: HashSet::new(),
                hidden_file_notes: HashSet::new(),
                hl_left,
                capture,
                bench,
                drafts,
                notice,
                setup_offer,
                frame,
                wslg: backend::wslg_x11(),
                split_ratio,
                split_ratio_dirty: false,
                wrap: false,
                sync_scroll: false,
                hscroll_cmd: None,
                expanded_gaps: HashMap::new(),
                search: crate::search::Search::default(),
                quick_open: None,
                cmd_palette: None,
                settings: None,
                syntax_theme_override: None,
                light_syntax_theme,
                peek: overlays::PeekState::default(),
                rail: crate::rail::Rail::default(),
                ruler_scroll_y: None,
                glide: glide::Glide::default(),
                diff_scroll: DiffScrollMemo::default(),
                suggest_edit: None,
                inbox,
                update,
                git_panel: GitPanelState::default(),
                badge: badge::Badge::default(),
                pending_inbox_reload: false,
                failed_inbox_loads: HashSet::new(),
                rule_ids: panels::RuleIdPool::default(),
            }))
        }),
    )
    .map_err(|e| format!("could not open the window: {e}"))?;
    if crate::perf::on() {
        crate::perf::finish("gui")?;
    }
    if let Some(err) = capture_err.and_then(|e| e.lock().ok().and_then(|mut g| g.take())) {
        return Err(err);
    }
    Ok(result.take())
}

/// Which panel is expanded inside the collapsible left sidebar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SidebarPane {
    Files,
    Sessions,
    Git,
}

/// Which commit list is active in the Git sidebar tab.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) enum GitCommitsFilter {
    #[default]
    Branch,
    Recent,
}

/// Saved active review state while inspecting a historical commit diff read-only.
pub(super) struct CommitInspectBackup {
    pub(super) repo: PathBuf,
    pub(super) review: Review,
    pub(super) mode: Mode,
    pub(super) drafts: Drafts,
    pub(super) expanded_gaps: HashMap<(usize, usize), ExpandedGap>,
    pub(super) commit_short: String,
    pub(super) commit_subject: String,
}

/// What the Git tab's context depends on: `(active_session_id, cur_file, repo,
/// selected_repo, inspecting_commit)`.
type GitCtxKey = (
    Option<String>,
    Option<String>,
    PathBuf,
    Option<PathBuf>,
    bool,
);

/// Which repo and file a Git tab snapshot was loaded for.
type GitSnapshotKey = (PathBuf, Option<String>);

/// State for the read-only GitLens-style Git sidebar tab.
pub(super) struct GitPanelState {
    pub(super) selected_repo: Option<PathBuf>,
    pub(super) commits_filter: GitCommitsFilter,
    pub(super) show_commits: bool,
    pub(super) show_file_history: bool,
    pub(super) show_branches: bool,
    pub(super) show_worktrees: bool,
    /// Cached resolution of `(active_session_id, cur_file, repo, selected_repo)` so
    /// the UI thread never spawns `git` or reads `state.json` every frame.
    ctx_cache_key: Option<GitCtxKey>,
    ctx_cache_val: (Vec<PathBuf>, Option<PathBuf>, Option<String>),
    pub(super) loaded_key: Option<GitSnapshotKey>,
    pub(super) snapshot: Option<crate::git_history::RepoSnapshot>,
    pub(super) loading: bool,
    rx: Option<mpsc::Receiver<(GitSnapshotKey, crate::git_history::RepoSnapshot)>>,
    pub(super) inspect_backup: Option<CommitInspectBackup>,
}

impl Default for GitPanelState {
    fn default() -> Self {
        Self {
            selected_repo: None,
            commits_filter: GitCommitsFilter::Branch,
            show_commits: true,
            show_file_history: true,
            show_branches: false,
            show_worktrees: true,
            ctx_cache_key: None,
            ctx_cache_val: (Vec::new(), None, None),
            loaded_key: None,
            snapshot: None,
            loading: false,
            rx: None,
            inspect_backup: None,
        }
    }
}

/// State for an open inline suggested-edit buffer (never writes to disk or git).
#[derive(Clone, Debug)]
pub(super) struct SuggestEditState {
    pub target: crate::review::SuggestTarget,
    pub buffer: String,
}

struct App {
    repo: PathBuf,
    r: Review,
    mode: Mode,
    /// Where focus and scrolling go on the next frame.
    focus: Focus,
    error: Option<String>,
    result: Rc<RefCell<Option<Outcome>>>,
    done: bool,
    hl_rx: HlReceiver,
    /// Active top-level tab: diff review or Turn overview.
    tab: Tab,
    /// Currently expanded left sidebar pane (`None` collapses the sidebar).
    sidebar: Option<SidebarPane>,
    /// Optional drawer expanded above the footer bar.
    drawer: Option<FooterDrawer>,
    /// User's theme preference (System default, Graphite, or Stone Light).
    theme_pref: ThemePref,
    /// Resolved active mode: Graphite (dark) or Stone Light (light).
    theme: ThemeKind,
    /// The window's colors, drawn from the syntax theme `theme` uses.
    pal: Palette,
    /// Hunks whose single-line context strip is expanded (`(fi, hi)`).
    expanded_notes: HashSet<(usize, usize)>,
    /// Hunks whose inline/sticky note composer the user collapsed (`(fi, hi)`).
    hidden_hunk_notes: HashSet<(usize, usize)>,
    /// Files whose whole-file note composer the user collapsed (`fi`).
    hidden_file_notes: HashSet<usize>,
    /// Files still waiting for the background highlighter.
    hl_left: usize,
    /// Scripted screenshot run (`APPROBO_SCREENSHOT`), for development and docs.
    capture: Option<Capture>,
    bench: Option<Bench>,
    /// The review saved as you go, until it's submitted or skipped.
    drafts: Drafts,
    /// Something to tell the reviewer, shown above the footer until dismissed.
    notice: Option<String>,
    /// Settings files whose approbo setup is older than this version, offered to
    /// update in a banner until the reviewer answers.
    setup_offer: Vec<crate::commands::setup::Stale>,
    /// Who draws the window's frame.
    frame: chrome::Frame,
    /// Running on WSLg through X11, where maximizing needs [`chrome::wslg_maximize`].
    wslg: bool,
    /// Fraction of the code surface width given to the left pane in split view.
    split_ratio: f32,
    /// Pending `split_ratio` change to persist once pointer drag ends.
    split_ratio_dirty: bool,
    /// Soft-wrap long code lines to fit the pane width instead of scrolling horizontally.
    wrap: bool,
    /// Synchronize horizontal scroll across split panes and hunks of a file.
    sync_scroll: bool,
    /// One-shot keyboard horizontal scroll command (`h`/`l`/`←`/`→`/`0`).
    hscroll_cmd: Option<code::HScrollCmd>,
    /// Incrementally expanded unchanged lines per `(fi, gap_idx)`.
    expanded_gaps: HashMap<(usize, usize), ExpandedGap>,
    /// In-diff search (`Ctrl+F` / `/`).
    search: crate::search::Search,
    /// Quick-open fuzzy file & `@symbol` jump (`Ctrl+P`).
    quick_open: Option<crate::nav::QuickOpen>,
    /// Searchable command palette (`Ctrl+Shift+P`).
    cmd_palette: Option<overlays::CachedPalette>,
    /// Settings modal (`Ctrl+,` / `,`).
    settings: Option<settings::SettingsModal>,
    /// Syntax theme picked live in the Settings modal (overrides startup theme in dark mode).
    syntax_theme_override: Option<String>,
    /// Syntax theme used in Stone Light mode (`[highlight] light_theme`).
    light_syntax_theme: String,
    /// Unified Peek Definition & Find References popup (`d` / `Ctrl+Click`).
    peek: overlays::PeekState,
    /// The file rail's tree mode and filters.
    rail: crate::rail::Rail,
    /// One-shot vertical scroll offset requested by clicking/dragging the overview ruler.
    ruler_scroll_y: Option<f32>,
    /// The diff's smooth mouse-wheel scrolling.
    glide: glide::Glide,
    /// Where the diff view is scrolled, by file, so a reload keeps the reader's place.
    diff_scroll: DiffScrollMemo,
    /// Active inline suggested-edit buffer (`E`).
    suggest_edit: Option<SuggestEditState>,
    /// Deferred `active_changed` inbox reload while the reviewer is typing or editing a suggestion.
    pending_inbox_reload: bool,
    /// `(session_id, updated_at)` pairs whose automatic inbox load already failed, so we
    /// don't retry them every frame until the session updates or is clicked explicitly.
    failed_inbox_loads: HashSet<(String, u64)>,
    /// Stable monotonic widget IDs for lasting rules.
    rule_ids: panels::RuleIdPool,
    /// Multi-session inbox controller (`approbo inbox`).
    inbox: Option<crate::inbox::Inbox>,
    /// Background update check and self-update state.
    update: UpdateState,
    /// Read-only Git history sidebar tab state.
    git_panel: GitPanelState,
    /// The count of files left to review, shown on the window's icon.
    badge: badge::Badge,
}

/// Where the diff view was scrolled, by file. The scroll offset is in pixels, so a
/// reload that adds or drops files above the reader would otherwise shift what
/// they were looking at.
#[derive(Default)]
struct DiffScrollMemo {
    /// Last frame's scroll offset.
    offset: f32,
    /// Last frame's top of each file section, relative to the content's top.
    file_tops: Vec<f32>,
    /// Set by a reload: the file the view was in and how far into it, to scroll
    /// back to once the new layout is known.
    anchor: Option<(String, f32)>,
    /// Each file's and hunk's height and overview marks as last laid out, so what's
    /// off screen can be skipped.
    layouts: diff::FileLayouts,
}

/// Text boxes to focus and scrolling to do on the next frame, asked for by a key or
/// a click on the frame before.
#[derive(Default)]
struct Focus {
    /// Scroll the selection into view.
    scroll_to_sel: bool,
    /// Scroll a specific hunk line `(fi, hi, li)` into view (takes priority over `scroll_to_sel`).
    /// Kept until the row is laid out and scrolled to, which can take a few frames when
    /// the jump just unfolded its file; `scroll_to_sel` brings the hunk close meanwhile.
    scroll_to_line: Option<(usize, usize, usize)>,
    /// Frames `scroll_to_line` has waited, so a row that never appears can't pin the view.
    scroll_to_line_age: u8,
    /// The selected hunk's note.
    hunk_note: bool,
    /// This file's note.
    file_note: Option<usize>,
    /// This line comment's text box: file, hunk, comment.
    line: Option<(usize, usize, usize)>,
    /// This project rule's text box.
    rule: Option<usize>,
    /// General feedback box inside the footer drawer.
    general: bool,
    /// The in-diff search box.
    search: bool,
    /// The file rail's path filter box.
    rail_filter: bool,
    /// The open Quick-Open or Command Palette's text box.
    picker: bool,
    /// Inline suggested-edit buffer: file, hunk.
    suggest_box: Option<(usize, usize)>,
}

impl Focus {
    /// Whether file `fi`'s note should take focus now. Asks only once.
    fn take_file_note(&mut self, fi: usize) -> bool {
        let now = self.file_note == Some(fi);
        if now {
            self.file_note = None;
        }
        now
    }
}

impl App {
    /// Show where [`Review::jump_to`] went: the Review tab, scrolled to the hunk now
    /// and to the line once its row is laid out.
    pub(super) fn follow_jump(&mut self) {
        self.tab = Tab::Review;
        self.focus.scroll_to_sel = true;
        self.focus.scroll_to_line = self.r.jump_line.take();
        self.focus.scroll_to_line_age = 0;
    }

    /// Show the search bar with its text box focused.
    fn open_search(&mut self) {
        self.tab = Tab::Review;
        self.search.open(&self.r.files);
        self.focus.search = true;
    }

    /// Select the search's current match and scroll to its line.
    pub(super) fn go_to_search_match(&mut self) {
        if self.search.go(&mut self.r) {
            self.follow_jump();
        }
    }

    /// Open `target` in the user's configured external editor (`[ui] editor`, `$VISUAL`, `$EDITOR`).
    pub(super) fn open_editor_target(&mut self, target: crate::nav::EditorTarget) {
        let cfg = crate::ui::ui_config();
        let Some(spec) = crate::nav::resolve_editor_spec(cfg.editor.as_deref()) else {
            self.notice = Some("Set [ui] editor in config.toml or $EDITOR to open files.".into());
            return;
        };
        let Some(plan) = crate::nav::build_editor_plan(&spec, &target) else {
            self.notice = Some("Configured editor command is empty.".into());
            return;
        };
        match crate::nav::spawn_editor_detached(&plan, &cfg.terminal) {
            Ok(()) => {
                let rel = target
                    .path
                    .strip_prefix(&self.repo)
                    .unwrap_or(&target.path)
                    .display();
                self.notice = Some(format!("Opened {rel}:{} in {}.", target.line, plan.name));
            }
            Err(e) => self.notice = Some(e),
        }
    }

    /// Open repo-relative `path` at 1-based `line` in the external editor.
    pub(super) fn open_file_in_editor(&mut self, path: &str, line: usize) {
        let abs = self.repo.join(path);
        if !abs.exists() {
            self.notice = Some(format!("{path} is not in the working tree."));
            return;
        }
        self.open_editor_target(crate::nav::EditorTarget { path: abs, line });
    }

    /// The syntax theme to use for highlighting: Graphite uses any live override
    /// from Settings (or the startup `[highlight] theme`), while Stone Light uses
    /// `[highlight] light_theme` (default `light-plus`).
    pub(super) fn effective_syntax_theme(&self) -> Option<String> {
        match self.theme {
            ThemeKind::Graphite => self.syntax_theme_override.clone(),
            ThemeKind::StoneLight => Some(self.light_syntax_theme.clone()),
        }
    }

    /// Re-highlight every open file with the current effective syntax theme.
    fn rehighlight(&mut self, ctx: &egui::Context) {
        code::clear_galley_cache(ctx);
        for f in &mut self.r.files {
            f.hl = None;
        }
        let jobs = hl_jobs(&self.r.files);
        self.hl_left = jobs.len();
        let wake = ctx.clone();
        self.hl_rx = spawn_highlighter_with_theme(jobs, self.effective_syntax_theme(), move || {
            wake.request_repaint();
        });
    }

    /// Switch to `pref` (System, Graphite, or Stone Light), saving it in
    /// `window.json` and updating visuals + syntax highlighting when the
    /// resolved palette changes.
    pub(super) fn set_theme_pref(&mut self, ctx: &egui::Context, pref: ThemePref) {
        self.theme_pref = pref;
        if !self.scripted() {
            pref.save();
        }
        let resolved = pref.resolve(ctx.system_theme());
        self.apply_resolved_theme(ctx, resolved);
    }

    /// Apply a newly resolved palette if it differs from the current one.
    fn apply_resolved_theme(&mut self, ctx: &egui::Context, theme: ThemeKind) {
        if self.theme == theme {
            return;
        }
        self.theme = theme;
        self.refresh_palette(ctx);
        self.rehighlight(ctx);
    }

    /// Recolor the window from the syntax theme now in effect.
    fn refresh_palette(&mut self, ctx: &egui::Context) {
        self.pal = syntax_palette(self.theme, self.effective_syntax_theme().as_deref());
        setup_style(ctx, self.pal);
    }

    /// Switch between Graphite (dark) and Stone Light (light).
    pub(super) fn toggle_theme(&mut self, ctx: &egui::Context) {
        let next = match self.theme {
            ThemeKind::Graphite => ThemePref::StoneLight,
            ThemeKind::StoneLight => ThemePref::Graphite,
        };
        self.set_theme_pref(ctx, next);
    }

    /// Apply a newly chosen dark-mode syntax theme immediately.
    pub(super) fn set_syntax_theme(&mut self, ctx: &egui::Context, theme: String) {
        self.syntax_theme_override = Some(theme);
        if self.theme == ThemeKind::Graphite {
            self.refresh_palette(ctx);
            self.rehighlight(ctx);
        }
    }

    /// Apply a newly chosen light-mode syntax theme immediately.
    pub(super) fn set_light_syntax_theme(&mut self, ctx: &egui::Context, theme: String) {
        self.light_syntax_theme = theme;
        if self.theme == ThemeKind::StoneLight {
            self.refresh_palette(ctx);
            self.rehighlight(ctx);
        }
    }

    /// Read the diff again if it changed (watch mode), or now when asked.
    fn reload(&mut self, ctx: &egui::Context, now: bool) {
        if let Some(backup) = self.git_panel.inspect_backup.as_mut() {
            if !now {
                return;
            }
            if let Some(inbox) = self.inbox.as_ref() {
                inbox.refresh_active_turn_meta(&backup.repo, &mut backup.review);
            }
            match crate::ui::reload(&backup.repo, &mut backup.review, &mut backup.drafts, true) {
                Ok(Some((_, msg))) => {
                    backup.expanded_gaps.clear();
                    self.notice = msg.or_else(|| Some("Reloaded active review.".into()));
                }
                Ok(None) => {}
                Err(e) => self.notice = Some(e),
            }
            return;
        }
        if now {
            self.commit_suggest_edit();
            if let Some(inbox) = self.inbox.as_ref() {
                inbox.refresh_active_turn_meta(&self.repo, &mut self.r);
            }
        }
        let anchor = self.scroll_anchor();
        let res = crate::ui::reload(&self.repo, &mut self.r, &mut self.drafts, now);
        if matches!(res, Ok(Some(_))) {
            self.diff_scroll.anchor = anchor;
        }
        self.apply_reload(ctx, res);
    }

    /// The file at the top of the diff view and how far into it the view is.
    fn scroll_anchor(&self) -> Option<(String, f32)> {
        let m = &self.diff_scroll;
        let fi = m.file_tops.iter().rposition(|&top| top <= m.offset)?;
        Some((
            self.r.files.get(fi)?.path.clone(),
            m.offset - m.file_tops[fi],
        ))
    }

    fn apply_reload(
        &mut self,
        ctx: &egui::Context,
        res: Result<Option<crate::ui::Reloaded>, String>,
    ) {
        match res {
            Ok(Some((jobs, msg))) => {
                self.hl_left = jobs.len();
                let wake = ctx.clone();
                let rx =
                    spawn_highlighter_with_theme(jobs, self.effective_syntax_theme(), move || {
                        wake.request_repaint();
                    });
                let wake_risk = ctx.clone();
                self.r
                    .start_risk(&self.repo, move || wake_risk.request_repaint());
                self.hl_rx = rx;
                code::clear_galley_cache(ctx);
                self.focus = Focus::default();
                self.expanded_notes.clear();
                self.hidden_hunk_notes.clear();
                self.hidden_file_notes.clear();
                self.expanded_gaps.clear();
                self.suggest_edit = None;
                self.rule_ids.reset();
                self.search.recompute(&self.r.files);
                self.notice = msg;
            }
            Ok(None) => {}
            Err(e) => self.notice = Some(e),
        }
    }

    /// Focus the text box the review asks for next.
    fn effect(&mut self, e: Effect) {
        match e {
            Effect::HunkNote(..) => self.focus.hunk_note = true,
            Effect::FileNote(fi) => self.focus.file_note = Some(fi),
            Effect::LineNote(fi, hi, ci) => self.focus.line = Some((fi, hi, ci)),
            Effect::NoLines => self.notice = Some("This hunk has no lines to comment on.".into()),
            Effect::Binary => {
                self.notice =
                    Some("Binary file: it can't be shown in full or commented on by line.".into());
            }
            Effect::None | Effect::ReadOnly => {}
        }
    }

    pub(super) fn set_decision(&mut self, d: Decision) {
        if let Some(pair) = self.r.sel_pair() {
            self.hidden_hunk_notes.remove(&pair);
        }
        let e = self.r.set_decision(d);
        self.effect(e);
    }

    pub(super) fn split_selected_hunk(&mut self, ctx: &egui::Context) {
        self.commit_suggest_edit();
        if let Some((fi, hi, count)) = self.r.split_hunk() {
            self.shift_ui_after_split(fi, hi, count.saturating_sub(1));
            self.search.recompute(&self.r.files);
            code::clear_galley_cache(ctx);
            self.focus.scroll_to_sel = true;
            self.notice = Some(format!("Split hunk into {count} parts."));
        } else {
            let why = self.r.split_refusal();
            let mut why = why[..1].to_uppercase() + &why[1..];
            why.push('.');
            self.notice = Some(why);
        }
    }

    fn shift_ui_after_split(&mut self, fi: usize, hi: usize, added: usize) {
        crate::review::shift_hunk_set(&mut self.expanded_notes, fi, hi, added);
        crate::review::shift_hunk_set(&mut self.hidden_hunk_notes, fi, hi, added);
        self.expanded_gaps.retain(|&(f2, _), _| f2 != fi);
    }

    pub(super) fn open_suggest_edit(&mut self) {
        if self.git_panel.inspect_backup.is_some() {
            return;
        }
        self.commit_suggest_edit();
        if let Some(target) = self.r.prepare_suggest_edit() {
            let pair = (target.fi, target.hi);
            self.suggest_edit = Some(SuggestEditState {
                buffer: target.prefill.clone(),
                target,
            });
            self.focus.suggest_box = Some(pair);
            self.focus.scroll_to_sel = true;
        } else {
            self.notice = Some("This hunk has no code lines to suggest an edit for.".into());
        }
    }

    pub(super) fn open_existing_suggestion(&mut self, fi: usize, hi: usize, si: usize) {
        if self.git_panel.inspect_backup.is_some() {
            return;
        }
        self.commit_suggest_edit();
        let Some(target) = self.r.prepare_existing_suggest_edit(fi, hi, si) else {
            return;
        };
        self.suggest_edit = Some(SuggestEditState {
            buffer: target.prefill.clone(),
            target,
        });
        self.focus.suggest_box = Some((fi, hi));
    }

    pub(super) fn commit_suggest_edit(&mut self) {
        if let Some(st) = self.suggest_edit.take() {
            self.r.apply_suggest_edit(&st.target, st.buffer);
        }
    }

    fn file_action(&mut self, fi: usize, d: Decision) {
        self.hidden_file_notes.remove(&fi);
        let e = self.r.file_action(fi, d);
        self.effect(e);
    }

    pub(super) fn switch_inbox_session(&mut self, ctx: &egui::Context, id: &str) {
        let ui_cfg = crate::ui::ui_config();
        let (loaded, updated_at, prev_active) = {
            let Some(inbox) = self.inbox.as_mut() else {
                return;
            };
            let prev_active = inbox.active_id.is_some();
            let updated_at = inbox
                .items
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.updated_at);
            (inbox.load_session(id, &ui_cfg), updated_at, prev_active)
        };
        match loaded {
            Ok((repo, mut review, mode)) => {
                if let Some(mut backup) = self.git_panel.inspect_backup.take() {
                    backup.drafts.save(&backup.review);
                } else if prev_active {
                    self.commit_suggest_edit();
                    self.drafts.save(&self.r);
                }
                self.failed_inbox_loads.retain(|(fid, _)| fid != id);
                let (drafts, _) = Drafts::open(&repo, &mut review);
                let wake_checks = ctx.clone();
                review.start_checks(&repo, move || wake_checks.request_repaint());
                let wake_risk = ctx.clone();
                review.start_risk(&repo, move || wake_risk.request_repaint());
                self.repo = repo;
                self.r = review;
                self.mode = mode;
                self.drafts = drafts;
                self.tab = Tab::Review;
                self.focus = Focus::default();
                self.error = None;
                self.pending_inbox_reload = false;
                self.expanded_notes.clear();
                self.hidden_hunk_notes.clear();
                self.hidden_file_notes.clear();
                self.expanded_gaps.clear();
                self.suggest_edit = None;
                self.rule_ids.reset();
                self.git_panel.selected_repo = None;
                self.git_panel.ctx_cache_key = None;
                self.git_panel.loaded_key = None;
                self.search.recompute(&self.r.files);
                self.rehighlight(ctx);
            }
            Err(e) => {
                if let Some(ts) = updated_at {
                    self.failed_inbox_loads.insert((id.to_owned(), ts));
                }
                if self.inbox.as_ref().is_some_and(|i| i.active_id.is_none()) {
                    self.load_empty_inbox(ctx);
                }
                self.notice = Some(e);
            }
        }
    }

    pub(super) fn remove_inbox_session(&mut self, ctx: &egui::Context, id: &str) {
        let was_active = self
            .inbox
            .as_ref()
            .is_some_and(|i| i.active_id.as_deref() == Some(id));
        if was_active {
            if let Some(backup) = &mut self.git_panel.inspect_backup {
                backup.drafts.discard();
            }
            self.drafts.discard();
        }
        let Some(inbox) = self.inbox.as_mut() else {
            return;
        };
        let (notice, switch) = inbox.remove_session(id);
        self.notice = Some(notice);
        match switch {
            Some(Some(next_id)) => {
                if was_active {
                    self.git_panel.inspect_backup = None;
                    self.drafts = Drafts::off();
                }
                self.switch_inbox_session(ctx, &next_id);
            }
            Some(None) => self.load_empty_inbox(ctx),
            None => {}
        }
    }

    fn load_empty_inbox(&mut self, ctx: &egui::Context) {
        self.git_panel.inspect_backup = None;
        self.git_panel.selected_repo = None;
        self.git_panel.ctx_cache_key = None;
        self.git_panel.loaded_key = None;
        self.git_panel.snapshot = None;
        let ui_cfg = crate::ui::ui_config();
        let (repo, review, mode) = crate::inbox::Inbox::empty_review(&ui_cfg);
        self.repo = repo;
        self.r = review;
        self.mode = mode;
        self.drafts = Drafts::off();
        self.tab = Tab::Review;
        self.focus = Focus::default();
        self.error = None;
        self.pending_inbox_reload = false;
        self.hl_left = 0;
        self.hl_rx = spawn_highlighter_with_theme(Vec::new(), None, || {});
        self.expanded_notes.clear();
        self.hidden_hunk_notes.clear();
        self.hidden_file_notes.clear();
        self.expanded_gaps.clear();
        self.suggest_edit = None;
        self.rule_ids.reset();
        self.search.recompute(&self.r.files);
        code::clear_galley_cache(ctx);
    }

    /// Resolve `(available_repos, target_repo, active_file_rel)` for the Git sidebar tab,
    /// cached so the UI thread never spawns `git` or reads disk on every frame.
    pub(super) fn active_git_context(&mut self) -> (Vec<PathBuf>, Option<PathBuf>, Option<String>) {
        let active_id = self.inbox.as_ref().and_then(|i| i.active_id.clone());
        let inspecting = self.git_panel.inspect_backup.is_some();
        let cur_path = self
            .r
            .cur_file()
            .and_then(|fi| self.r.files.get(fi))
            .or_else(|| self.r.files.first())
            .map(|f| f.path.clone());
        let cache_key = (
            active_id,
            cur_path.clone(),
            self.repo.clone(),
            self.git_panel.selected_repo.clone(),
            inspecting,
        );
        if self.git_panel.ctx_cache_key.as_ref() == Some(&cache_key) {
            return self.git_panel.ctx_cache_val.clone();
        }

        let val = if let Some(inbox) = &self.inbox {
            if let Some(item) = inbox.active_item() {
                let repos = if item.repos.is_empty() {
                    crate::git::toplevel(&item.repo_root)
                        .map(|p| vec![crate::hook_session::normalize_path(&p)])
                        .unwrap_or_default()
                } else {
                    item.repos.clone()
                };
                let explicit = self
                    .git_panel
                    .selected_repo
                    .as_ref()
                    .filter(|r| repos.contains(*r))
                    .cloned();
                if inspecting {
                    let inspected_root = crate::git::toplevel(&self.repo)
                        .map(|p| crate::hook_session::normalize_path(&p))
                        .unwrap_or_else(|| crate::hook_session::normalize_path(&self.repo));
                    let target = explicit.unwrap_or_else(|| inspected_root.clone());
                    let file_rel = if target == inspected_root {
                        cur_path
                    } else {
                        None
                    };
                    (repos, Some(target), file_rel)
                } else {
                    let file_ctx = cur_path
                        .as_deref()
                        .and_then(|p| crate::hook_session::repo_and_rel_for_display(&item.id, p));
                    let target = explicit
                        .or_else(|| file_ctx.as_ref().map(|(r, _)| r.clone()))
                        .or_else(|| repos.first().cloned());
                    let file_rel = match (&target, &file_ctx) {
                        (Some(t), Some((fr, rel))) if fr == t => Some(rel.clone()),
                        _ => None,
                    };
                    (repos, target, file_rel)
                }
            } else {
                (Vec::new(), None, None)
            }
        } else if let Some(root) =
            crate::git::toplevel(&self.repo).map(|p| crate::hook_session::normalize_path(&p))
        {
            (vec![root.clone()], Some(root), cur_path)
        } else {
            (Vec::new(), None, None)
        };

        self.git_panel.ctx_cache_key = Some(cache_key);
        self.git_panel.ctx_cache_val = val.clone();
        val
    }

    pub(super) fn refresh_git_panel(&mut self, ctx: &egui::Context, force: bool) {
        if let Some(rx) = &self.git_panel.rx {
            match rx.try_recv() {
                Ok((key, snap)) => {
                    let repo_changed = self
                        .git_panel
                        .loaded_key
                        .as_ref()
                        .is_none_or(|prev| prev.0 != key.0);
                    if snap.base_ref.is_none()
                        || (repo_changed
                            && self.git_panel.commits_filter == GitCommitsFilter::Branch
                            && snap.branch_commits.is_empty())
                    {
                        self.git_panel.commits_filter = GitCommitsFilter::Recent;
                    }
                    self.git_panel.loaded_key = Some(key);
                    self.git_panel.snapshot = Some(snap);
                    self.git_panel.loading = false;
                    self.git_panel.rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.git_panel.loading = false;
                    self.git_panel.rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.sidebar != Some(SidebarPane::Git) {
            return;
        }
        let (_, target, file_rel) = self.active_git_context();
        let Some(repo) = target else {
            self.git_panel.snapshot = None;
            self.git_panel.loaded_key = None;
            return;
        };
        let key = (repo.clone(), file_rel.clone());
        if !force && (self.git_panel.loading || self.git_panel.loaded_key.as_ref() == Some(&key)) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.git_panel.rx = Some(rx);
        self.git_panel.loading = true;
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let snap = crate::git_history::load_snapshot(&repo, file_rel.as_deref());
            let _ = tx.send(((repo, file_rel), snap));
            wake.request_repaint();
        });
    }

    /// Load a historical commit diff read-only in the main pane, preserving the active review.
    pub(super) fn inspect_git_commit(
        &mut self,
        ctx: &egui::Context,
        repo: &std::path::Path,
        commit: &crate::git_history::CommitEntry,
    ) {
        let (source, files) =
            match crate::git_history::load_commit_diff(repo, &commit.hash, &commit.short_hash) {
                Ok(v) => v,
                Err(e) => {
                    self.notice = Some(format!("Could not load commit {}: {e}", commit.short_hash));
                    return;
                }
            };
        if files.is_empty() {
            self.notice = Some(format!("Commit {} has no diff changes.", commit.short_hash));
            return;
        }
        let ui_cfg = crate::ui::ui_config();
        let mut review = Review::new(files, ui_cfg.split, source);
        review.auto_split = ui_cfg.auto_split;
        review.cfg = crate::config::load_for(repo);
        review.prepare_fast(repo);

        if let Some(backup) = &mut self.git_panel.inspect_backup {
            backup.commit_short = commit.short_hash.clone();
            backup.commit_subject = commit.subject.clone();
            self.repo = repo.to_path_buf();
            self.r = review;
            self.expanded_gaps.clear();
            self.suggest_edit = None;
        } else {
            self.commit_suggest_edit();
            self.drafts.save(&self.r);
            let old_repo = std::mem::replace(&mut self.repo, repo.to_path_buf());
            let old_review = std::mem::replace(&mut self.r, review);
            let old_mode = std::mem::replace(&mut self.mode, Mode::Manual);
            let old_drafts = std::mem::replace(&mut self.drafts, Drafts::off());
            let old_gaps = std::mem::take(&mut self.expanded_gaps);
            self.git_panel.inspect_backup = Some(CommitInspectBackup {
                repo: old_repo,
                review: old_review,
                mode: old_mode,
                drafts: old_drafts,
                expanded_gaps: old_gaps,
                commit_short: commit.short_hash.clone(),
                commit_subject: commit.subject.clone(),
            });
        }
        self.tab = Tab::Review;
        self.focus = Focus::default();
        self.search.recompute(&self.r.files);
        self.rehighlight(ctx);
    }

    /// Return from read-only commit inspection to the saved active review.
    pub(super) fn exit_commit_inspect(&mut self, ctx: &egui::Context) {
        let Some(backup) = self.git_panel.inspect_backup.take() else {
            return;
        };
        self.repo = backup.repo;
        self.r = backup.review;
        self.mode = backup.mode;
        self.drafts = backup.drafts;
        self.expanded_gaps = backup.expanded_gaps;
        self.suggest_edit = None;
        self.rule_ids.reset();
        self.tab = Tab::Review;
        self.focus = Focus::default();
        if std::mem::take(&mut self.pending_inbox_reload) {
            self.reload(ctx, true);
        } else {
            self.search.recompute(&self.r.files);
            self.rehighlight(ctx);
        }
    }

    fn submit(&mut self, ctx: &egui::Context) {
        if self.done {
            return;
        }
        if self.git_panel.inspect_backup.is_some() {
            self.notice = Some("Click 'Back to review' before submitting your review.".into());
            return;
        }
        self.error = None;
        self.commit_suggest_edit();
        if self.inbox.is_some() {
            if self
                .inbox
                .as_ref()
                .and_then(|i| i.active_id.as_ref())
                .is_none()
            {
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
                    self.notice = notice;
                    if let Some(next_id) = next {
                        self.switch_inbox_session(ctx, &next_id);
                    } else {
                        self.load_empty_inbox(ctx);
                    }
                }
                Err(e) => self.error = Some(e),
            }
            return;
        }
        match self.r.submit(&self.repo) {
            Ok(s) => {
                self.drafts.discard();
                *self.result.borrow_mut() = Some(Outcome::from(s));
                self.done = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// The first key press this frame that's a shortcut, carried out. While a text
    /// box has focus only submitting counts: every other key is typing.
    fn keyboard(&mut self, ctx: &egui::Context) {
        if self.quick_open.is_some()
            || self.cmd_palette.is_some()
            || self.settings.is_some()
            || self.peek.popup.is_some()
        {
            return;
        }
        let typing = ctx.text_edit_focused();
        let line_mode = self.r.lines.is_some();

        // Esc outside a text box closes search, closes an open footer drawer, or returns from
        // the Turn tab. Otherwise it's a shortcut: it stops highlighting the identifier.
        if !typing && !line_mode {
            let esc = ctx.input(|i| i.key_pressed(Key::Escape));
            if esc {
                if self.search.is_active() {
                    self.search.close();
                    return;
                }
                if self.drawer.is_some() {
                    self.drawer = None;
                    return;
                }
                if self.tab == Tab::Turn {
                    self.tab = Tab::Review;
                    return;
                }
            }
        }

        let found = ctx.input(|i| {
            i.events.iter().enumerate().find_map(|(n, e)| {
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = e
                else {
                    return None;
                };
                if modifiers.alt {
                    return None;
                }
                let k = key_of(*key, modifiers.shift)?;
                let cmd = keys::command(k, modifiers.command, line_mode)?;
                (!typing
                    || (modifiers.command
                        && matches!(
                            cmd,
                            Command::Submit
                                | Command::Search
                                | Command::QuickOpen
                                | Command::Palette
                                | Command::Settings
                        )))
                .then_some((n, cmd))
            })
        });
        let Some((n, cmd)) = found else {
            return;
        };
        // These work with nothing selected, as in an emptied review.
        if !allowed_without_selection(cmd) && self.r.sel_pair().is_none() {
            return;
        }
        if self.run(cmd, ctx) {
            ctx.input_mut(|i| {
                i.events.remove(n);
                // Don't let the shortcut letter leak into a text box it just focused.
                i.events.retain(|e| !matches!(e, Event::Text(_)));
            });
        }
    }

    /// Carry out a shortcut.
    fn run(&mut self, c: Command, ctx: &egui::Context) -> bool {
        let cur = self.r.cur_file();
        match c {
            Command::Next => {
                self.tab = Tab::Review;
                self.r.next();
            }
            Command::Prev => {
                self.tab = Tab::Review;
                self.r.prev();
            }
            Command::First => {
                self.tab = Tab::Review;
                self.r.first();
            }
            Command::Last => {
                self.tab = Tab::Review;
                self.r.last();
            }
            Command::NextFile => {
                self.tab = Tab::Review;
                self.r.next_file();
            }
            Command::PrevFile => {
                self.tab = Tab::Review;
                self.r.prev_file();
            }
            Command::NextPending => {
                self.tab = Tab::Review;
                self.r.next_pending();
            }
            Command::NextNote { forward } => {
                self.tab = Tab::Review;
                if !self.r.next_noted(forward) {
                    self.notice = Some("The agent hasn't written a note on any hunk.".into());
                }
            }
            Command::NextTourStep { forward } => {
                self.tab = Tab::Review;
                match self.r.next_tour_step(forward) {
                    Some((n, total, title)) => {
                        self.focus.scroll_to_sel = true;
                        self.notice = Some(format!("Tour {n}/{total}: {title}"));
                    }
                    None => {
                        self.notice = Some("No guided tour in this review.".into());
                    }
                }
            }
            Command::Decide(d) => {
                self.tab = Tab::Review;
                self.set_decision(d);
            }
            Command::File(d) => match cur {
                Some(fi) => {
                    self.tab = Tab::Review;
                    self.file_action(fi, d);
                }
                None => return false,
            },
            Command::Clear => self.r.clear(),
            Command::SplitHunk => {
                self.tab = Tab::Review;
                self.split_selected_hunk(ctx);
            }
            Command::SuggestEdit => {
                self.tab = Tab::Review;
                self.open_suggest_edit();
            }
            Command::ApproveAllPending => self.r.approve_all_pending(),
            Command::ToggleFull => match cur {
                Some(fi) => {
                    let e = self.r.toggle_full(fi);
                    self.effect(e);
                    code::clear_galley_cache(ctx);
                }
                None => return false,
            },
            Command::ToggleSplit => self.r.toggle_split(),
            Command::ToggleWrap => self.wrap = !self.wrap,
            Command::ToggleSyncScroll => {
                self.sync_scroll = !self.sync_scroll;
                self.notice = Some(if self.sync_scroll {
                    "Horizontal scroll sync enabled for split view.".into()
                } else {
                    "Horizontal scroll sync disabled.".into()
                });
            }
            Command::ToggleTheme => self.toggle_theme(ctx),
            Command::ToggleWhitespace => {
                self.commit_suggest_edit();
                self.r.toggle_ignore_ws();
                self.expanded_gaps.clear();
                self.search.recompute(&self.r.files);
                code::clear_galley_cache(ctx);
            }
            Command::ResizeSplit { wider_left } => {
                if self.r.split {
                    let delta = if wider_left { 0.05 } else { -0.05 };
                    self.split_ratio = (self.split_ratio + delta)
                        .clamp(code::SPLIT_RATIO_MIN, code::SPLIT_RATIO_MAX);
                    if !self.scripted() {
                        theme::save_split_ratio(self.split_ratio);
                    }
                }
            }
            Command::ScrollSideways { right } => {
                let dx = if right { 64.0 } else { -64.0 };
                self.hscroll_cmd = Some(code::HScrollCmd::Delta(dx));
            }
            Command::ScrollHome => {
                self.hscroll_cmd = Some(code::HScrollCmd::Home);
            }
            Command::ToggleFold => match cur {
                Some(fi) => self.r.toggle_fold(fi),
                None => return false,
            },
            Command::ToggleLines => {
                self.tab = Tab::Review;
                let e = self.r.toggle_lines();
                self.effect(e);
            }
            Command::MoveLine { down, extend } => self.r.move_line(down, extend),
            Command::SwitchLineSide { right } => self.r.switch_line_side(right),
            Command::CommentLines => {
                let e = self.r.comment_lines();
                self.effect(e);
            }
            Command::LeaveLines => self.r.lines = None,
            Command::ClearHighlight => {
                self.r.clear_highlight();
            }
            Command::Reload => self.reload(ctx, true),
            Command::AgentMessage => {
                if !crate::brief::sections(&self.r).is_empty() {
                    self.tab = match self.tab {
                        Tab::Review => Tab::Turn,
                        Tab::Turn => Tab::Review,
                    };
                }
            }
            Command::GeneralNote => {
                let open = self.drawer == Some(FooterDrawer::Feedback);
                self.drawer = (!open).then_some(FooterDrawer::Feedback);
                if self.drawer == Some(FooterDrawer::Feedback) {
                    self.focus.general = true;
                }
            }
            Command::Help => {
                let open = self.drawer == Some(FooterDrawer::Keys);
                self.drawer = (!open).then_some(FooterDrawer::Keys);
            }
            Command::Search => self.open_search(),
            Command::SearchMatch { forward } => {
                if self.search.is_active() && self.search.step(if forward { 1 } else { -1 }) {
                    self.go_to_search_match();
                } else {
                    self.open_search();
                }
            }
            Command::QuickOpen => self.open_quick_open(),
            Command::Palette => self.open_command_palette(""),
            Command::Settings => self.open_settings(),
            Command::ToggleFileTree => {
                self.tab = Tab::Review;
                self.sidebar = Some(SidebarPane::Files);
                self.rail.tree = !self.rail.tree;
            }
            Command::ToggleInbox => {
                if self.inbox.is_some() {
                    self.sidebar = match self.sidebar {
                        Some(SidebarPane::Sessions) => {
                            (self.tab == Tab::Review).then_some(SidebarPane::Files)
                        }
                        _ => Some(SidebarPane::Sessions),
                    };
                } else {
                    self.notice = Some("Open `approbo inbox` to switch across sessions.".into());
                }
            }
            Command::FilterUndecided => {
                self.tab = Tab::Review;
                self.sidebar = Some(SidebarPane::Files);
                self.rail.filter.undecided_only = !self.rail.filter.undecided_only;
            }
            Command::FilterFlagged => {
                self.tab = Tab::Review;
                self.sidebar = Some(SidebarPane::Files);
                self.rail.filter.flagged_only = !self.rail.filter.flagged_only;
            }
            Command::FilterPath => {
                self.tab = Tab::Review;
                self.sidebar = Some(SidebarPane::Files);
                self.focus.rail_filter = true;
            }
            Command::ClearFilters => {
                self.rail.filter.clear();
            }
            Command::PeekSymbol => self.trigger_peek_key(),
            Command::OpenEditor => match crate::nav::current_editor_target(&self.repo, &self.r) {
                Ok(target) => self.open_editor_target(target),
                Err(e) => self.notice = Some(e),
            },
            Command::AddRule => {
                self.drawer = Some(FooterDrawer::Feedback);
                let i = self.r.add_rule();
                self.focus.rule = Some(i);
            }
            Command::ApproveNoise => {
                self.notice = Some(match self.r.approve_noise() {
                    0 if self.r.noise_files() == 0 => {
                        "No lockfiles or generated files here.".into()
                    }
                    0 => "The generated files are already decided.".into(),
                    n => format!("Approved {n} hunk(s) of lockfiles and generated files."),
                });
            }
            Command::ApproveMechanical => {
                self.notice = Some(match self.r.approve_mechanical() {
                    0 if self.r.mechanical_hunks() == 0 => {
                        "No unchanged moved or mechanical hunks here.".into()
                    }
                    0 => "All mechanical hunks are already decided.".into(),
                    n => format!("Approved {n} moved/mechanical hunk(s)."),
                });
            }
            Command::ToggleHunkFold => {
                if let Some((fi, hi)) = self.r.sel_pair() {
                    self.r.toggle_hunk_fold(fi, hi);
                }
            }
            Command::Submit => self.submit(ctx),
            Command::SkipReview => {
                if let Some(backup) = &mut self.git_panel.inspect_backup {
                    backup.drafts.discard();
                }
                self.drafts.discard();
                self.done = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Command::ToggleCommit => {
                if self.r.toggle_commit() == crate::review::Effect::ReadOnly {
                    self.notice =
                        Some("This review is feedback only: there's nothing to commit.".into());
                }
            }
            Command::Note | Command::ScrollPage { .. } | Command::AskSubmit | Command::Quit => {
                return false;
            }
        }
        true
    }
}

/// Commands that work even when no hunk is selected (e.g. an emptied review).
fn allowed_without_selection(cmd: Command) -> bool {
    matches!(
        cmd,
        Command::Submit
            | Command::AgentMessage
            | Command::GeneralNote
            | Command::Help
            | Command::Reload
            | Command::Palette
            | Command::Settings
            | Command::ToggleFileTree
            | Command::ToggleInbox
            | Command::FilterUndecided
            | Command::FilterFlagged
            | Command::FilterPath
            | Command::ClearFilters
            | Command::AddRule
            | Command::ToggleCommit
            | Command::QuickOpen
            | Command::Search
            | Command::SkipReview
    )
}

impl App {
    #[cfg(test)]
    pub(super) fn new_test(repo: PathBuf, r: Review) -> Self {
        App {
            repo,
            r,
            mode: Mode::Manual,
            focus: Focus::default(),
            error: None,
            result: Rc::default(),
            done: false,
            hl_rx: HlReceiver::empty(),
            tab: Tab::Review,
            sidebar: Some(SidebarPane::Files),
            drawer: None,
            theme_pref: ThemePref::default(),
            theme: ThemeKind::default(),
            pal: Palette::GRAPHITE,
            expanded_notes: HashSet::new(),
            hidden_hunk_notes: HashSet::new(),
            hidden_file_notes: HashSet::new(),
            hl_left: 0,
            capture: None,
            bench: None,
            drafts: Drafts::off(),
            notice: None,
            setup_offer: Vec::new(),
            frame: chrome::Frame::System,
            wslg: false,
            split_ratio: code::SPLIT_RATIO_DEFAULT,
            split_ratio_dirty: false,
            wrap: false,
            sync_scroll: false,
            hscroll_cmd: None,
            expanded_gaps: HashMap::new(),
            search: crate::search::Search::default(),
            quick_open: None,
            cmd_palette: None,
            settings: None,
            syntax_theme_override: None,
            light_syntax_theme: crate::settings::DEFAULT_LIGHT_THEME.to_owned(),
            peek: overlays::PeekState::default(),
            rail: crate::rail::Rail::default(),
            ruler_scroll_y: None,
            glide: glide::Glide::default(),
            diff_scroll: DiffScrollMemo::default(),
            suggest_edit: None,
            inbox: None,
            update: UpdateState::idle(),
            git_panel: GitPanelState::default(),
            badge: badge::Badge::default(),
            pending_inbox_reload: false,
            failed_inbox_loads: HashSet::new(),
            rule_ids: panels::RuleIdPool::default(),
        }
    }
    /// Whether the window drives itself: a scripted screenshot or a bench run.
    fn scripted(&self) -> bool {
        self.capture.is_some() || self.bench.is_some()
    }

    /// Drain completed background syntax-highlighting results, resetting `hl_left`
    /// once the worker channel disconnects (e.g. when remaining files have no grammar).
    fn poll_highlighter(&mut self, ctx: &egui::Context) {
        loop {
            match self.hl_rx.try_recv() {
                Ok((i, hl)) => {
                    if let Some(f) = self.r.files.get_mut(i) {
                        f.hl = Some(hl);
                        code::recolor_galley_cache(ctx);
                    }
                    self.hl_left = self.hl_left.saturating_sub(1);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.hl_left = 0;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }

    /// Poll or force-refresh the multi-session inbox, handling auto-load, active-session
    /// updates, `Mode::Hook` promotion, and background waiting-turn notices.
    pub(super) fn poll_inbox_changes(&mut self, ctx: &egui::Context, force_refresh: bool) {
        let Some(inbox) = self.inbox.as_mut() else {
            return;
        };
        let prev_waiting: HashSet<String> = inbox
            .items
            .iter()
            .filter(|i| i.waiting_hook)
            .map(|i| i.id.clone())
            .collect();
        let prev_active = inbox
            .active_item()
            .map(|i| (i.pending_hunks, i.high_flags, i.waiting_hook, i.updated_at));
        let changed = if force_refresh {
            inbox.refresh();
            true
        } else {
            inbox.poll()
        };
        let next_active = inbox
            .active_item()
            .map(|i| (i.pending_hunks, i.high_flags, i.waiting_hook, i.updated_at));
        let active_id = inbox.active_id.clone();
        let newly_waiting_other = inbox
            .items
            .iter()
            .find(|i| {
                i.waiting_hook
                    && !prev_waiting.contains(&i.id)
                    && active_id.as_deref() != Some(i.id.as_str())
            })
            .map(|i| i.repo_name.clone());
        let auto_load = if inbox.active_id.is_none() {
            inbox
                .items
                .iter()
                .find(|i| {
                    !self
                        .failed_inbox_loads
                        .contains(&(i.id.clone(), i.updated_at))
                })
                .map(|i| i.id.clone())
        } else {
            None
        };
        if let Some(next_id) = auto_load {
            self.switch_inbox_session(ctx, &next_id);
        } else if self.handle_inbox_active_transition(ctx, prev_active, next_active) {
        } else if changed {
            if let Some(repo_name) = newly_waiting_other {
                let key = keys::key(Command::ToggleInbox)
                    .map(|k| format!(" ({k})"))
                    .unwrap_or_default();
                self.notice = Some(format!(
                    "New agent turn waiting in {repo_name} — open Sessions{key} to switch."
                ));
            }
            ctx.request_repaint();
        }
    }

    /// Handle an update to the active inbox item (`Hook` promotion and reload/deferral).
    pub(super) fn handle_inbox_active_transition(
        &mut self,
        ctx: &egui::Context,
        prev_active: Option<(usize, usize, bool, u64)>,
        next_active: Option<(usize, usize, bool, u64)>,
    ) -> bool {
        let active_changed = prev_active.is_some() && next_active != prev_active;
        if !active_changed {
            return false;
        }
        let became_waiting = next_active.is_some_and(|(_, _, w, _)| w);
        if let Some(backup) = self.git_panel.inspect_backup.as_mut() {
            if became_waiting {
                backup.mode = Mode::Hook;
            }
            self.pending_inbox_reload = true;
        } else {
            if became_waiting {
                self.mode = Mode::Hook;
            }
            if ctx.text_edit_focused() || self.suggest_edit.is_some() {
                self.pending_inbox_reload = true;
            } else {
                self.pending_inbox_reload = false;
                self.reload(ctx, true);
            }
        }
        true
    }
}

/// The shortcut key for a window key press, if it can be one.
pub(super) fn key_of(key: Key, shift: bool) -> Option<keys::Key> {
    use keys::Key as K;
    Some(match key {
        Key::Enter => K::Enter,
        Key::Escape => K::Esc,
        Key::Tab if shift => K::BackTab,
        Key::Tab => K::Tab,
        Key::ArrowUp => K::Up,
        Key::ArrowDown => K::Down,
        Key::ArrowLeft => K::Left,
        Key::ArrowRight => K::Right,
        Key::Home => K::Home,
        Key::End => K::End,
        Key::PageUp => K::PageUp,
        Key::PageDown => K::PageDown,
        Key::Space => K::Char(' '),
        Key::Questionmark => K::Char('?'),
        Key::Slash if shift => K::Char('?'),
        Key::Comma if shift => K::Char('<'),
        Key::Period if shift => K::Char('>'),
        _ => {
            let mut chars = key.symbol_or_name().chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            let c = c.to_ascii_lowercase();
            K::Char(if shift { c.to_ascii_uppercase() } else { c })
        }
    })
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(b) = &mut self.bench {
            b.cpu(frame.info().cpu_usage);
            b.scrolled(self.diff_scroll.offset);
        }
        let ctx = ui.ctx().clone();
        if self.theme_pref == ThemePref::System {
            let resolved = self.theme_pref.resolve(ctx.system_theme());
            self.apply_resolved_theme(&ctx, resolved);
        }
        let pal = self.pal;

        self.poll_highlighter(&ctx);
        self.r.poll();
        self.update.poll();
        if !self.scripted() {
            self.badge.sync(&ctx, self.r.files_pending());
        }
        if self.r.auto_reload
            || self.r.live_active()
            || self.update.is_busy()
            || self.inbox.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        self.poll_inbox_changes(&ctx, false);
        self.refresh_git_panel(&ctx, false);
        if !ctx.text_edit_focused() && self.suggest_edit.is_none() {
            if self.pending_inbox_reload && self.git_panel.inspect_backup.is_none() {
                self.pending_inbox_reload = false;
                self.reload(&ctx, true);
            } else if !self.scripted() {
                self.reload(&ctx, false);
            }
        }
        self.keyboard(&ctx);
        if self.r.take_moved() {
            self.focus.scroll_to_sel = true;
        }

        let sections = crate::brief::sections(&self.r);
        let has_turn = !sections.is_empty();

        let top_resp = egui::Panel::top("top")
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .inner_margin(egui::Margin {
                        left: 18,
                        right: 14,
                        top: 7,
                        bottom: 9,
                    }),
            )
            .show(ui, |ui| {
                if self.frame.is_drawn() {
                    chrome::drag_area(ui, ui.max_rect().expand2(egui::vec2(18.0, 8.0)));
                }
                self.top_bar(ui, &pal, has_turn);
            });
        let top_rect = top_resp.response.rect;
        ui.painter().hline(
            top_rect.x_range(),
            top_rect.bottom(),
            Stroke::new(1.0, pal.border),
        );
        self.paint_header_progress(ui, top_rect, &pal);

        egui::Panel::bottom("bottom")
            .frame(egui::Frame::new().fill(pal.surface))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.bottom_bar(ui, &pal);
            });

        let pal = self.pal;
        if self.tab == Tab::Turn && !has_turn {
            self.tab = Tab::Review;
        }

        let activity = egui::Panel::left("activity_bar")
            .resizable(false)
            .exact_size(44.0)
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .inner_margin(egui::Margin {
                        left: 0,
                        right: 0,
                        top: 8,
                        bottom: 8,
                    }),
            )
            .show(ui, |ui| self.activity_bar(ui, &pal));
        let act_rect = activity.response.rect;
        ui.painter().vline(
            act_rect.right(),
            act_rect.y_range(),
            Stroke::new(1.0, pal.border),
        );

        let active_pane = match self.sidebar {
            Some(SidebarPane::Sessions) if self.inbox.is_some() => Some(SidebarPane::Sessions),
            Some(SidebarPane::Git) => Some(SidebarPane::Git),
            Some(SidebarPane::Files) if self.tab == Tab::Review => Some(SidebarPane::Files),
            _ => None,
        };
        if let Some(pane) = active_pane {
            let rail = egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(244.0)
                .min_size(184.0)
                .max_size(360.0)
                .frame(
                    egui::Frame::new()
                        .fill(pal.sidebar)
                        .inner_margin(egui::Margin::symmetric(10, 12)),
                )
                .show(ui, |ui| match pane {
                    SidebarPane::Files => self.file_list(ui, &pal),
                    SidebarPane::Sessions => self.inbox_panel(ui, &pal),
                    SidebarPane::Git => self.git_panel(ui, &pal),
                });
            let rail_rect = rail.response.rect;
            ui.painter().vline(
                rail_rect.right(),
                rail_rect.y_range(),
                Stroke::new(1.0, pal.border),
            );
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.canvas))
            .show(ui, |ui| {
                if let Some((short, subject)) = self
                    .git_panel
                    .inspect_backup
                    .as_ref()
                    .map(|b| (b.commit_short.clone(), b.commit_subject.clone()))
                {
                    let mut exit = false;
                    egui::Frame::new()
                        .fill(pal.subtle)
                        .inner_margin(egui::Margin::symmetric(14, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                icons::label(ui, icons::Icon::GitBranch, pal.blue);
                                ui.label(
                                    egui::RichText::new(format!("Inspecting {short}"))
                                        .font(theme::mono_medium(11.5))
                                        .color(pal.blue),
                                );
                                ui.label(
                                    egui::RichText::new("·")
                                        .font(theme::sans_light(12.0))
                                        .color(pal.faint),
                                );
                                ui.label(
                                    egui::RichText::new(subject)
                                        .font(theme::sans_medium(12.0))
                                        .color(pal.text),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if widgets::toggle_button(
                                            ui,
                                            "Back to review",
                                            None,
                                            true,
                                            true,
                                            &pal,
                                        )
                                        .clicked()
                                        {
                                            exit = true;
                                        }
                                    },
                                );
                            });
                        });
                    let sep_y = ui.cursor().top();
                    ui.painter().hline(
                        ui.max_rect().x_range(),
                        sep_y,
                        Stroke::new(1.0, pal.border),
                    );
                    if exit {
                        self.exit_commit_inspect(ui.ctx());
                    }
                }
                match self.tab {
                    Tab::Review => self.diff_view(ui, &pal),
                    Tab::Turn => self.turn_view(ui, &sections, &pal),
                }
            });

        if let Some(action) = code::take_code_nav(&ctx) {
            match action {
                code::CodeNavAction::HighlightIdent(fi, ident) => {
                    self.r.set_highlight(fi, ident);
                }
                code::CodeNavAction::PeekDef(sym) => {
                    self.open_peek(&sym, crate::nav::PeekTab::Definitions);
                }
                code::CodeNavAction::PeekRefs(sym) => {
                    self.open_peek(&sym, crate::nav::PeekTab::References);
                }
                code::CodeNavAction::OpenEditor(fi, line) => {
                    if let Some(f) = self.r.files.get(fi) {
                        let path = f.path.clone();
                        self.open_file_in_editor(&path, line);
                    }
                }
            }
        }

        self.quick_open_overlay(&ctx, &pal);
        self.command_palette_overlay(&ctx, &pal);
        self.settings_overlay(&ctx, &pal);
        self.peek_overlay(&ctx, &pal);

        if self.frame == chrome::Frame::Own {
            chrome::edges(&ctx, &pal);
            if self.wslg {
                chrome::wslg_maximize(&ctx);
            }
        }
        if widgets::take_text_edited(&ctx) {
            self.r.dirty = true;
            self.r.touch();
        }
        if !self.done
            && let Some(wait) = self.drafts.tick(&self.r)
        {
            ctx.request_repaint_after(wait);
        }
        let ready = self.hl_left == 0 && !self.r.risk_pending();
        if let Some(c) = &mut self.capture {
            c.after_frame(&ctx, ready);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.done {
            self.commit_suggest_edit();
            self.drafts.save(&self.r);
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let ready = self.hl_left == 0 && !self.r.risk_pending();
        if let Some(c) = &mut self.capture {
            c.feed(ctx, raw, ready);
        }
        if let Some(b) = &mut self.bench {
            b.feed(ctx, raw, ready);
        }
        // After the bench, so its wheel notches glide like a real wheel's.
        self.glide.take_wheel(ctx, raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Source;
    use crate::testutil::{git, repo};

    /// Ctrl+R still reloads once a reload left nothing to review.
    #[test]
    fn ctrl_r_reloads_an_empty_review() {
        let dir = repo("gui-reload-empty");
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "a"]);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();
        let files = crate::diff::load(&dir, &Source::Worktree, None).unwrap();
        let mut r = Review::new(files, false, Source::Worktree);
        r.watch = Some(crate::watch::Watch::new(
            &dir,
            &Source::Worktree,
            None,
            Vec::new(),
        ));
        let mut app = App {
            repo: dir.to_path_buf(),
            r,
            mode: Mode::Manual,
            focus: Focus::default(),
            error: None,
            result: Rc::default(),
            done: false,
            hl_rx: HlReceiver::empty(),
            tab: Tab::Review,
            sidebar: Some(SidebarPane::Files),
            drawer: None,
            theme_pref: ThemePref::default(),
            theme: ThemeKind::default(),
            pal: Palette::GRAPHITE,
            expanded_notes: HashSet::new(),
            hidden_hunk_notes: HashSet::new(),
            hidden_file_notes: HashSet::new(),
            hl_left: 0,
            capture: None,
            bench: None,
            drafts: Drafts::off(),
            notice: None,
            setup_offer: Vec::new(),
            frame: chrome::Frame::System,
            wslg: false,
            split_ratio: code::SPLIT_RATIO_DEFAULT,
            split_ratio_dirty: false,
            wrap: false,
            sync_scroll: false,
            hscroll_cmd: None,
            expanded_gaps: HashMap::new(),
            search: crate::search::Search::default(),
            quick_open: None,
            cmd_palette: None,
            settings: None,
            syntax_theme_override: None,
            light_syntax_theme: crate::settings::DEFAULT_LIGHT_THEME.to_owned(),
            peek: overlays::PeekState::default(),
            rail: crate::rail::Rail::default(),
            ruler_scroll_y: None,
            glide: glide::Glide::default(),
            diff_scroll: DiffScrollMemo::default(),
            suggest_edit: None,
            inbox: None,
            update: UpdateState::idle(),
            git_panel: GitPanelState::default(),
            badge: badge::Badge::default(),
            pending_inbox_reload: false,
            failed_inbox_loads: HashSet::new(),
            rule_ids: panels::RuleIdPool::default(),
        };
        let ctx = egui::Context::default();
        let press = |app: &mut App| {
            let input = egui::RawInput {
                events: vec![Event::Key {
                    key: Key::R,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.keyboard(ui.ctx()));
            out.textures_delta.clear();
        };
        // Revert the change and reload: nothing left.
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        press(&mut app);
        assert!(app.r.files.is_empty());
        // Change it again: Ctrl+R brings it back.
        std::fs::write(dir.join("a.txt"), "c\n").unwrap();
        press(&mut app);
        assert_eq!(
            app.r.files.len(),
            1,
            "Ctrl+R did nothing on an empty review"
        );
    }

    fn dummy_app(repo: PathBuf, r: Review) -> App {
        App {
            repo,
            r,
            mode: Mode::Manual,
            focus: Focus::default(),
            error: None,
            result: Rc::default(),
            done: false,
            hl_rx: HlReceiver::empty(),
            tab: Tab::Review,
            sidebar: Some(SidebarPane::Files),
            drawer: None,
            theme_pref: ThemePref::default(),
            theme: ThemeKind::default(),
            pal: Palette::GRAPHITE,
            expanded_notes: HashSet::new(),
            hidden_hunk_notes: HashSet::new(),
            hidden_file_notes: HashSet::new(),
            hl_left: 0,
            capture: None,
            bench: None,
            drafts: Drafts::off(),
            notice: None,
            setup_offer: Vec::new(),
            frame: chrome::Frame::System,
            wslg: false,
            split_ratio: code::SPLIT_RATIO_DEFAULT,
            split_ratio_dirty: false,
            wrap: false,
            sync_scroll: false,
            hscroll_cmd: None,
            expanded_gaps: HashMap::new(),
            search: crate::search::Search::default(),
            quick_open: None,
            cmd_palette: None,
            settings: None,
            syntax_theme_override: None,
            light_syntax_theme: crate::settings::DEFAULT_LIGHT_THEME.to_owned(),
            peek: overlays::PeekState::default(),
            rail: crate::rail::Rail::default(),
            ruler_scroll_y: None,
            glide: glide::Glide::default(),
            diff_scroll: DiffScrollMemo::default(),
            suggest_edit: None,
            inbox: None,
            update: UpdateState::idle(),
            git_panel: GitPanelState::default(),
            badge: badge::Badge::default(),
            pending_inbox_reload: false,
            failed_inbox_loads: HashSet::new(),
            rule_ids: panels::RuleIdPool::default(),
        }
    }

    #[test]
    fn update_state_poll_recovers_from_disconnected_workers() {
        let (tx_check, rx_check) = mpsc::channel();
        drop(tx_check);
        let mut st = UpdateState {
            phase: UpdatePhase::Checking,
            show_banner: false,
            check_rx: Some(rx_check),
            bg_rx: None,
            install_rx: None,
        };
        assert!(st.is_busy());
        st.poll();
        assert!(!st.is_busy());
        assert!(matches!(st.phase, UpdatePhase::Failed { .. }));

        let (tx_inst, rx_inst) = mpsc::channel();
        drop(tx_inst);
        let info = crate::update::ReleaseInfo {
            version: "0.7.0".into(),
            tag: "v0.7.0".into(),
            release_url: "https://example.com".into(),
            asset_url: None,
            sha256_url: None,
        };
        let mut st2 = UpdateState {
            phase: UpdatePhase::Updating {
                info,
                step: "downloading".into(),
            },
            show_banner: false,
            check_rx: None,
            bg_rx: None,
            install_rx: Some(rx_inst),
        };
        assert!(st2.is_busy());
        st2.poll();
        assert!(!st2.is_busy());
        assert!(matches!(
            st2.phase,
            UpdatePhase::Failed { info: Some(_), .. }
        ));
    }

    #[test]
    fn commit_inspect_clears_suggest_edit_and_load_empty_inbox_clears_error() {
        let ctx = egui::Context::default();
        let file = crate::diff::build_file(crate::diff::Versions {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"old\n".to_vec(),
            new: Some(b"new\n".to_vec()),
        })
        .unwrap();
        let mut app = dummy_app(
            PathBuf::from("/tmp/repo"),
            Review::new(vec![file], false, Source::Worktree),
        );
        app.open_suggest_edit();
        assert!(app.suggest_edit.is_some());

        // Simulate being in commit inspection with stale suggest_edit.
        app.git_panel.inspect_backup = Some(CommitInspectBackup {
            repo: PathBuf::from("/tmp/repo"),
            review: Review::new(Vec::new(), false, Source::Worktree),
            mode: Mode::Manual,
            drafts: Drafts::off(),
            expanded_gaps: HashMap::new(),
            commit_short: "abc1234".into(),
            commit_subject: "test".into(),
        });
        app.exit_commit_inspect(&ctx);
        assert!(
            app.suggest_edit.is_none(),
            "exit_commit_inspect must clear suggest_edit"
        );

        app.error = Some("previous failure".into());
        app.load_empty_inbox(&ctx);
        assert!(app.error.is_none(), "load_empty_inbox must clear error");
    }

    #[test]
    fn active_git_context_uses_inspected_repo_and_rel_path_in_inbox_mode() {
        let repo_a = PathBuf::from("/tmp/multi-a");
        let repo_b = PathBuf::from("/tmp/multi-b");
        let file = crate::diff::build_file(crate::diff::Versions {
            path: "src/lib.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"a\n".to_vec(),
            new: Some(b"b\n".to_vec()),
        })
        .unwrap();
        let mut app = dummy_app(
            repo_b.clone(),
            Review::new(vec![file], false, Source::Worktree),
        );
        app.inbox = Some(crate::inbox::Inbox::for_test(
            vec![crate::inbox::InboxItem {
                id: "sess-1".into(),
                short_id: "sess".into(),
                repo_root: repo_a.clone(),
                repo_name: "multi-a".into(),
                repos: vec![repo_a.clone(), repo_b.clone()],
                agent: String::new(),
                summary: String::new(),
                files: 1,
                pending_hunks: 1,
                high_flags: 0,
                waiting_hook: false,
                updated_at: 0,
            }],
            Some("sess-1".into()),
        ));
        app.git_panel.inspect_backup = Some(CommitInspectBackup {
            repo: repo_a.clone(),
            review: Review::new(Vec::new(), false, Source::Worktree),
            mode: Mode::Hook,
            drafts: Drafts::off(),
            expanded_gaps: HashMap::new(),
            commit_short: "deadbee".into(),
            commit_subject: "commit in b".into(),
        });
        let (repos, target, file_rel) = app.active_git_context();
        assert_eq!(repos, vec![repo_a, repo_b.clone()]);
        assert_eq!(target, Some(crate::hook_session::normalize_path(&repo_b)));
        assert_eq!(file_rel.as_deref(), Some("src/lib.rs"));
    }

    #[test]
    fn remove_inbox_session_discards_backed_up_draft_during_commit_inspect() {
        let ctx = egui::Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();

        let files = crate::diff::load(dir, &Source::Worktree, None).unwrap();
        let mut backed_review = Review::new(files, false, Source::Worktree);
        let (mut backed_drafts, _) = Drafts::open(dir, &mut backed_review);
        backed_review.set_decision(Decision::Comment);
        backed_review.files[0].hunks[0].note = "draft note".into();
        backed_drafts.save(&backed_review);
        let draft_file = dir.join(".git").join("approbo").join("draft.json");
        assert!(draft_file.exists(), "draft should be saved on disk");

        let mut app = dummy_app(
            dir.to_path_buf(),
            Review::new(Vec::new(), false, Source::Worktree),
        );
        app.inbox = Some(crate::inbox::Inbox::for_test(
            vec![crate::inbox::InboxItem {
                id: "sess-1".into(),
                short_id: "sess".into(),
                repo_root: dir.to_path_buf(),
                repo_name: "tmp".into(),
                repos: vec![dir.to_path_buf()],
                agent: String::new(),
                summary: String::new(),
                files: 1,
                pending_hunks: 1,
                high_flags: 0,
                waiting_hook: false,
                updated_at: 0,
            }],
            Some("sess-1".into()),
        ));
        app.git_panel.inspect_backup = Some(CommitInspectBackup {
            repo: dir.to_path_buf(),
            review: backed_review,
            mode: Mode::Hook,
            drafts: backed_drafts,
            expanded_gaps: HashMap::new(),
            commit_short: "abc".into(),
            commit_subject: "init".into(),
        });

        app.remove_inbox_session(&ctx, "sess-1");
        assert!(
            !draft_file.exists(),
            "removing active session during commit inspect must discard backed-up draft"
        );
    }

    #[test]
    fn failed_switch_inbox_session_after_remove_clears_stale_session_and_does_not_retry() {
        let ctx = egui::Context::default();
        let file = crate::diff::build_file(crate::diff::Versions {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"old\n".to_vec(),
            new: Some(b"new\n".to_vec()),
        })
        .unwrap();
        let mut app = dummy_app(
            PathBuf::from("/tmp/repo"),
            Review::new(vec![file], false, Source::Worktree),
        );
        app.inbox = Some(crate::inbox::Inbox::for_test(
            vec![crate::inbox::InboxItem {
                id: "missing-sess-b".into(),
                short_id: "b".into(),
                repo_root: PathBuf::from("/tmp/repo"),
                repo_name: "repo".into(),
                repos: vec![PathBuf::from("/tmp/repo")],
                agent: String::new(),
                summary: String::new(),
                files: 1,
                pending_hunks: 1,
                high_flags: 0,
                waiting_hook: false,
                updated_at: 42,
            }],
            // active_id == None simulates state immediately after submit/remove.
            None,
        ));

        app.switch_inbox_session(&ctx, "missing-sess-b");
        assert!(
            app.r.files.is_empty(),
            "stale session must be cleared when switching to next_id fails"
        );
        assert!(app.notice.is_some());

        // Subsequent poll frames must NOT retry the failed session every frame.
        app.notice = None;
        app.poll_inbox_changes(&ctx, false);
        assert!(
            app.notice.is_none(),
            "auto_load must not retry failed inbox session every frame"
        );
    }

    #[test]
    fn hl_left_reaches_zero_when_highlighter_exits_after_grammarless_files() {
        let ctx = egui::Context::default();
        let file = crate::diff::build_file(crate::diff::Versions {
            path: "notes.txt".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"hello\n".to_vec(),
            new: Some(b"world\n".to_vec()),
        })
        .unwrap();
        let mut app = dummy_app(
            PathBuf::from("/tmp/repo"),
            Review::new(vec![file], false, Source::Worktree),
        );
        let jobs = hl_jobs(&app.r.files);
        app.hl_left = jobs.len();
        assert_eq!(app.hl_left, 1);
        app.hl_rx = spawn_highlighter_with_theme(jobs, None, || {});
        for _ in 0..200 {
            app.poll_highlighter(&ctx);
            if app.hl_left == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.hl_left, 0);
    }

    #[test]
    fn toggle_whitespace_and_split_hunk_refresh_search_and_commit_suggest_edit() {
        let ctx = egui::Context::default();
        let dir = repo("gui-ws-split-search");
        let old = "a\nb\nc\nd\ne\nf\n";
        let new = "a1\nb\nc\nd\ne\nf2\n";
        let f = crate::diff::build_file(crate::diff::Versions {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: old.as_bytes().to_vec(),
            new: Some(new.as_bytes().to_vec()),
        })
        .unwrap();
        let mut app = dummy_app(
            dir.to_path_buf(),
            Review::new(vec![f], false, Source::Worktree),
        );
        app.search.open(&app.r.files);
        app.search.query = "f2".into();
        app.search.recompute(&app.r.files);
        assert_eq!(app.search.matches().len(), 1);
        assert_eq!(app.search.matches()[0].hi, 0);

        // Splitting hunk 0 moves "f2" into hunk 1; search matches must recompute.
        app.split_selected_hunk(&ctx);
        assert_eq!(app.r.files[0].hunks.len(), 2);
        assert_eq!(app.search.matches()[0].hi, 1);

        // ToggleWhitespace must commit suggest_edit and recompute search matches.
        let f_ws = crate::diff::build_file(crate::diff::Versions {
            path: "ws.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"  foo\n".to_vec(),
            new: Some(b"    foo\n".to_vec()),
        })
        .unwrap();
        let mut app2 = dummy_app(
            dir.to_path_buf(),
            Review::new(vec![f_ws], false, Source::Worktree),
        );
        app2.open_suggest_edit();
        assert!(app2.suggest_edit.is_some());
        app2.search.open(&app2.r.files);
        app2.search.query = "foo".into();
        app2.search.recompute(&app2.r.files);
        assert!(!app2.search.matches().is_empty());

        app2.run(Command::ToggleWhitespace, &ctx);
        assert!(
            app2.suggest_edit.is_none(),
            "ToggleWhitespace must commit/clear open suggest_edit"
        );
        assert!(
            app2.search.matches().is_empty(),
            "ToggleWhitespace hiding whitespace-only hunks must recompute search matches"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn on_exit_commits_open_suggest_edit_before_saving_draft() {
        let dir = repo("gui-onexit-suggest");
        std::fs::write(dir.join("a.txt"), "old\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.txt"), "new\n").unwrap();

        let files = crate::diff::load(&dir, &Source::Worktree, None).unwrap();
        let mut r = Review::new(files, false, Source::Worktree);
        let (drafts, _) = Drafts::open(&dir, &mut r);
        let mut app = dummy_app(dir.to_path_buf(), r);
        app.drafts = drafts;

        app.open_suggest_edit();
        app.suggest_edit.as_mut().unwrap().buffer = "edited_on_exit".into();
        <App as eframe::App>::on_exit(&mut app, None);

        let files2 = crate::diff::load(&dir, &Source::Worktree, None).unwrap();
        let mut r2 = Review::new(files2, false, Source::Worktree);
        let (_, restored) = Drafts::open(&dir, &mut r2);
        assert_eq!(restored, 1);
        assert_eq!(r2.files[0].hunks[0].suggestions[0].edited, "edited_on_exit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_inspection_syncs_with_ctrl_r_reload_and_background_inbox_updates() {
        let ctx = egui::Context::default();
        let dir = repo("gui-commit-inspect-sync");
        std::fs::write(dir.join("a.txt"), "v1\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.txt"), "v2\n").unwrap();

        let files = crate::diff::load(&dir, &Source::Worktree, None).unwrap();
        let mut active_review = Review::new(files, false, Source::Worktree);
        active_review.watch = Some(crate::watch::Watch::new(
            &dir,
            &Source::Worktree,
            None,
            Vec::new(),
        ));

        let commit_review = Review::new(
            Vec::new(),
            false,
            Source::Range {
                old: "HEAD~1".into(),
                new: "HEAD".into(),
                label: "HEAD".into(),
            },
        );
        let mut app = dummy_app(dir.to_path_buf(), commit_review);
        app.git_panel.inspect_backup = Some(CommitInspectBackup {
            repo: dir.to_path_buf(),
            review: active_review,
            mode: Mode::Session,
            drafts: Drafts::off(),
            expanded_gaps: HashMap::new(),
            commit_short: "HEAD".into(),
            commit_subject: "init".into(),
        });

        // Modify worktree on disk and press Ctrl+R while inspecting commit.
        std::fs::write(dir.join("a.txt"), "v3\n").unwrap();
        app.reload(&ctx, true);
        let backup = app.git_panel.inspect_backup.as_ref().unwrap();
        assert!(
            backup.review.files[0].hunks[0]
                .lines
                .iter()
                .any(|l| l.text == "v3"),
            "Ctrl+R during commit inspect must reload backed-up active review"
        );

        // Background inbox transition with waiting_hook=true must update backup.mode and pending_inbox_reload.
        assert!(app.handle_inbox_active_transition(
            &ctx,
            Some((1, 0, false, 1)),
            Some((1, 0, true, 2))
        ));
        assert!(matches!(
            app.git_panel.inspect_backup.as_ref().unwrap().mode,
            Mode::Hook
        ));
        assert!(app.pending_inbox_reload);

        app.exit_commit_inspect(&ctx);
        assert!(matches!(app.mode, Mode::Hook));
        assert!(!app.pending_inbox_reload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skip_review_discards_backed_up_draft_during_commit_inspect() {
        let ctx = egui::Context::default();
        let dir = repo("gui-skip-commit-inspect");
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();

        let files = crate::diff::load(&dir, &Source::Worktree, None).unwrap();
        let mut backed_review = Review::new(files, false, Source::Worktree);
        let (mut backed_drafts, _) = Drafts::open(&dir, &mut backed_review);
        backed_review.set_decision(Decision::Comment);
        backed_review.files[0].hunks[0].note = "draft note".into();
        backed_drafts.save(&backed_review);
        let draft_file = dir.join(".git").join("approbo").join("draft.json");
        assert!(draft_file.exists());

        let mut app = dummy_app(
            dir.to_path_buf(),
            Review::new(Vec::new(), false, Source::Worktree),
        );
        app.git_panel.inspect_backup = Some(CommitInspectBackup {
            repo: dir.to_path_buf(),
            review: backed_review,
            mode: Mode::Hook,
            drafts: backed_drafts,
            expanded_gaps: HashMap::new(),
            commit_short: "abc".into(),
            commit_subject: "init".into(),
        });
        assert!(app.run(Command::SkipReview, &ctx));
        assert!(app.done);
        assert!(
            !draft_file.exists(),
            "SkipReview during commit inspect must discard backed-up draft"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_selection_allows_add_rule_toggle_commit_quick_open_search_and_skip_review() {
        for cmd in [
            Command::AddRule,
            Command::ToggleCommit,
            Command::QuickOpen,
            Command::Search,
            Command::SkipReview,
        ] {
            assert!(
                allowed_without_selection(cmd),
                "{cmd:?} must be allowed when nothing is selected"
            );
        }

        let ctx = egui::Context::default();
        let mut app = dummy_app(
            PathBuf::from("/tmp/empty"),
            Review::new(Vec::new(), false, Source::Worktree),
        );
        assert!(app.r.sel_pair().is_none());
        let press_key = |app: &mut App, key: Key, modifiers: egui::Modifiers| {
            let input = egui::RawInput {
                events: vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.keyboard(ui.ctx()));
            out.textures_delta.clear();
        };

        press_key(&mut app, Key::Slash, egui::Modifiers::NONE);
        assert!(
            app.search.is_active(),
            "Search must open on empty selection"
        );
        app.search.close();

        press_key(&mut app, Key::P, egui::Modifiers::COMMAND);
        assert!(
            app.quick_open.is_some(),
            "QuickOpen must open on empty selection"
        );
        app.quick_open = None;

        press_key(&mut app, Key::O, egui::Modifiers::NONE);
        assert!(
            app.r.commit == Some(true),
            "ToggleCommit must work on empty selection"
        );

        press_key(&mut app, Key::Exclamationmark, egui::Modifiers::NONE);
        assert_eq!(app.r.rules.len(), 1, "AddRule must work on empty selection");
    }
}
