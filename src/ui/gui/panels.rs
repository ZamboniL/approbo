// SPDX-License-Identifier: GPL-3.0-or-later
//! The chrome around the diff: the top bar with its centered Review | Turn
//! switcher and 2px progress hairline, the spacious Turn tab, the quiet file
//! rail, and the slim expandable footer ledger.

use super::icons::{self, Icon};
use super::theme::{
    Palette, mono_light, mono_medium, sans_light, sans_medium, sans_semibold, serif_family,
};
use super::widgets::{
    fit_end, fit_start, icon_button, line_stats, note_box, note_box_id, paint_progress_segments,
    pill, primary_button, progress_bar, split_path, text_link, text_width, toggle_button,
};
use super::{App, FooterDrawer, GitCommitsFilter, SidebarPane, Tab, UpdatePhase, chrome};
use crate::brief::{self, Section, Tone};
use crate::diff::{Decision, FileDiff};
use crate::ui::keys::{self, Command, HELP, Where};
use crate::ui::{Mode, REG};
use eframe::egui::{
    self, Align, Color32, FontId, Rect, RichText, Sense, Stroke, TextFormat, pos2, text::LayoutJob,
    vec2,
};

/// Width of the top bar's centered Review | Turn switcher.
const SWITCH_W: f32 = 196.0;

/// Stable monotonic IDs for lasting rules so deleting an earlier rule never shifts
/// `TextEditState` onto the following rule.
#[derive(Default)]
pub(super) struct RuleIdPool {
    ids: Vec<u64>,
    next: u64,
}

impl RuleIdPool {
    pub(super) fn sync(&mut self, len: usize) {
        self.ids.truncate(len);
        while self.ids.len() < len {
            self.next += 1;
            self.ids.push(self.next);
        }
    }

    pub(super) fn id(&self, index: usize) -> egui::Id {
        egui::Id::unique(("rule_note_edit", self.ids[index]))
    }

    pub(super) fn remove(&mut self, index: usize) {
        if index < self.ids.len() {
            self.ids.remove(index);
        }
    }

    pub(super) fn reset(&mut self) {
        self.ids.clear();
    }
}

impl App {
    /// Slim far-left activity bar (VS Code style) for switching or collapsing
    /// the single shared sidebar pane, with Settings pinned to the bottom.
    pub(super) fn activity_bar(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.spacing_mut().item_spacing.y = 4.0;

        // Top group: Files + (in inbox mode) Sessions
        let files_active = self.sidebar == Some(SidebarPane::Files) && self.tab == Tab::Review;
        let files_tip = if files_active {
            "Files  (click to collapse)"
        } else {
            "Files"
        };
        if activity_bar_button(ui, Icon::Files, files_active, None, files_tip, pal).clicked() {
            if files_active {
                self.sidebar = None;
            } else {
                self.tab = Tab::Review;
                self.sidebar = Some(SidebarPane::Files);
            }
        }

        if let Some(inbox) = &self.inbox {
            let count = inbox.items.len();
            let has_live = inbox.items.iter().any(|i| i.waiting_hook);
            let has_high = inbox.items.iter().any(|i| i.high_flags > 0);
            let sessions_active = self.sidebar == Some(SidebarPane::Sessions);
            let badge = (count > 0).then(|| {
                let text = if count > 99 {
                    "99+".to_owned()
                } else {
                    count.to_string()
                };
                let bg = if has_live {
                    pal.green
                } else if has_high {
                    pal.red
                } else {
                    pal.blue
                };
                (text, bg)
            });
            let inbox_key = keys::key(Command::ToggleInbox);
            let tip = if has_live {
                keys::with_key(
                    &format!("Sessions ({count}) — live agent waiting"),
                    Command::ToggleInbox,
                )
            } else if sessions_active {
                match &inbox_key {
                    Some(k) => format!("Sessions ({count})  ({k}, click to collapse)"),
                    None => format!("Sessions ({count})  (click to collapse)"),
                }
            } else {
                keys::with_key(&format!("Sessions ({count})"), Command::ToggleInbox)
            };
            if activity_bar_button(
                ui,
                Icon::Inbox,
                sessions_active,
                badge.as_ref().map(|(t, c)| (t.as_str(), *c)),
                &tip,
                pal,
            )
            .clicked()
            {
                self.sidebar = if sessions_active {
                    None
                } else {
                    Some(SidebarPane::Sessions)
                };
            }
        }

        // Git history tab (branch commits, file history, branches, worktrees)
        let git_active = self.sidebar == Some(SidebarPane::Git);
        let git_tip = if git_active {
            "Git history  (click to collapse)"
        } else {
            "Git history"
        };
        if activity_bar_button(ui, Icon::GitBranch, git_active, None, git_tip, pal).clicked() {
            self.sidebar = if git_active {
                None
            } else {
                Some(SidebarPane::Git)
            };
        }

        // Bottom group: Settings gear pinned to the bottom edge
        ui.with_layout(egui::Layout::bottom_up(Align::Center), |ui| {
            let settings_open = self.settings.is_some();
            if activity_bar_button(
                ui,
                Icon::Settings,
                settings_open,
                None,
                &keys::with_key("Settings", Command::Settings),
                pal,
            )
            .clicked()
            {
                if settings_open {
                    self.settings = None;
                } else {
                    self.open_settings();
                }
            }
        });
    }

    /// Multi-session inbox pane rendered inside the shared collapsible sidebar.
    pub(super) fn inbox_panel(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let mut pick: Option<String> = None;
        let mut remove: Option<String> = None;
        let mut refresh = false;

        {
            let Some(inbox) = self.inbox.as_ref() else {
                return;
            };
            let items = &inbox.items;
            let active_id = inbox.active_id.as_deref();

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Sessions")
                        .font(sans_semibold(10.5))
                        .color(pal.faint),
                );
                ui.label(
                    RichText::new(format!("{}", items.len()))
                        .font(mono_light(10.5))
                        .color(pal.muted),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if text_link(ui, "Refresh", pal.faint, pal.text)
                        .on_hover_text("Re-scan pending agent sessions now")
                        .clicked()
                    {
                        refresh = true;
                    }
                });
            });
            ui.add_space(8.0);

            if items.is_empty() {
                ui.label(
                    RichText::new("All caught up.\nWaiting for pending agent turns…")
                        .font(sans_light(12.0))
                        .color(pal.muted),
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("inbox_sessions_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for item in items {
                            let selected = active_id == Some(item.id.as_str());
                            match inbox_card(ui, item, selected, pal).0 {
                                InboxCardAction::Remove => remove = Some(item.id.clone()),
                                InboxCardAction::Pick => pick = Some(item.id.clone()),
                                InboxCardAction::None => {}
                            }
                        }
                    });
            }
        }

        if refresh {
            self.poll_inbox_changes(ui.ctx(), true);
        }
        if let Some(id) = remove {
            self.remove_inbox_session(ui.ctx(), &id);
        } else if let Some(id) = pick {
            self.switch_inbox_session(ui.ctx(), &id);
        }
    }

    /// Read-only GitLens-style repository history pane rendered inside the shared
    /// collapsible sidebar: branch/recent commits, file history, branches, worktrees.
    pub(super) fn git_panel(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let (available_repos, target_repo, _) = self.active_git_context();
        let mut force_refresh = false;
        let mut pick_repo: Option<std::path::PathBuf> = None;
        let mut inspect_commit: Option<(std::path::PathBuf, crate::git_history::CommitEntry)> =
            None;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Git")
                    .font(sans_semibold(10.5))
                    .color(pal.faint),
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if text_link(ui, "Refresh", pal.faint, pal.text)
                    .on_hover_text("Reload commits, file history, branches, and worktrees")
                    .clicked()
                {
                    force_refresh = true;
                }
            });
        });
        ui.add_space(6.0);

        // Multi-repo switcher when the active session spans 2+ git repositories.
        if available_repos.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for repo in &available_repos {
                    let name = repo.file_name().and_then(|n| n.to_str()).unwrap_or(".");
                    let active = target_repo.as_ref() == Some(repo);
                    if toggle_button(ui, name, None, active, true, pal)
                        .on_hover_text(repo.display().to_string())
                        .clicked()
                    {
                        pick_repo = Some(repo.clone());
                    }
                }
            });
            ui.add_space(6.0);
        }

        if let Some(repo) = pick_repo {
            self.git_panel.selected_repo = Some(repo);
            self.git_panel.loaded_key = None;
            self.git_panel.snapshot = None;
            self.refresh_git_panel(ui.ctx(), true);
            return;
        }

        if target_repo.is_none() {
            let msg = if self.inbox.is_some() {
                "No active session."
            } else {
                "No active git repository."
            };
            ui.label(RichText::new(msg).font(sans_light(12.0)).color(pal.muted));
            return;
        }

        let Some(snap) = self.git_panel.snapshot.as_ref() else {
            ui.label(
                RichText::new(if self.git_panel.loading {
                    "Loading git history…"
                } else {
                    "No git history loaded."
                })
                .font(sans_light(12.0))
                .color(pal.muted),
            );
            if force_refresh {
                self.refresh_git_panel(ui.ctx(), true);
            }
            return;
        };

        // Active repo + branch header badge
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            icons::label(ui, Icon::GitBranch, pal.blue);
            let branch_label = if snap.head_short.is_empty() {
                snap.branch.clone()
            } else {
                format!("{} · {}", snap.branch, snap.head_short)
            };
            ui.label(
                RichText::new(branch_label)
                    .font(mono_medium(11.0))
                    .color(pal.text),
            );
        });
        ui.add_space(8.0);

        let inspected_short = self
            .git_panel
            .inspect_backup
            .as_ref()
            .map(|b| b.commit_short.as_str());

        egui::ScrollArea::vertical()
            .id_salt("git_history_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;

                // ── Commits ──
                if self.git_panel.commits_filter == GitCommitsFilter::Branch
                    && snap.base_ref.is_none()
                {
                    self.git_panel.commits_filter = GitCommitsFilter::Recent;
                }
                let commits = match self.git_panel.commits_filter {
                    GitCommitsFilter::Branch => &snap.branch_commits,
                    GitCommitsFilter::Recent => &snap.recent_commits,
                };
                if git_section_header(
                    ui,
                    "Commits",
                    commits.len(),
                    &mut self.git_panel.show_commits,
                    pal,
                ) {
                    if snap.base_ref.is_some() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let base_lbl = snap
                                .base_ref
                                .as_deref()
                                .map(|b| format!("Branch ({b})"))
                                .unwrap_or_else(|| "Branch".into());
                            if toggle_button(
                                ui,
                                &base_lbl,
                                None,
                                self.git_panel.commits_filter == GitCommitsFilter::Branch,
                                true,
                                pal,
                            )
                            .clicked()
                            {
                                self.git_panel.commits_filter = GitCommitsFilter::Branch;
                            }
                            if toggle_button(
                                ui,
                                "Recent",
                                None,
                                self.git_panel.commits_filter == GitCommitsFilter::Recent,
                                true,
                                pal,
                            )
                            .clicked()
                            {
                                self.git_panel.commits_filter = GitCommitsFilter::Recent;
                            }
                        });
                        ui.add_space(2.0);
                    }
                    if commits.is_empty() {
                        ui.label(
                            RichText::new("No commits in range.")
                                .font(sans_light(11.5))
                                .color(pal.muted),
                        );
                    } else {
                        for c in commits {
                            let active = inspected_short == Some(c.short_hash.as_str());
                            if git_commit_row(ui, "commits", c, active, pal).clicked() {
                                inspect_commit = Some((snap.repo_root.clone(), c.clone()));
                            }
                        }
                    }
                }

                ui.add_space(8.0);

                // ── File History ──
                let file_title = match snap.file_path.as_deref() {
                    Some(p) => {
                        let base = p.rsplit('/').next().unwrap_or(p);
                        format!("File history · {base}")
                    }
                    None => "File history".to_owned(),
                };
                if git_section_header(
                    ui,
                    &file_title,
                    snap.file_commits.len(),
                    &mut self.git_panel.show_file_history,
                    pal,
                ) {
                    if snap.file_commits.is_empty() {
                        ui.label(
                            RichText::new(if snap.file_path.is_some() {
                                "No prior commits for this file."
                            } else {
                                "Select a file to see its history."
                            })
                            .font(sans_light(11.5))
                            .color(pal.muted),
                        );
                    } else {
                        for c in &snap.file_commits {
                            let active = inspected_short == Some(c.short_hash.as_str());
                            if git_commit_row(ui, "file_history", c, active, pal).clicked() {
                                inspect_commit = Some((snap.repo_root.clone(), c.clone()));
                            }
                        }
                    }
                }

                ui.add_space(8.0);

                // ── Branches ──
                if git_section_header(
                    ui,
                    "Branches",
                    snap.branches.len(),
                    &mut self.git_panel.show_branches,
                    pal,
                ) {
                    for b in &snap.branches {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let dot_col = if b.current { pal.green } else { pal.faint };
                            ui.label(
                                RichText::new(if b.current { "●" } else { "○" })
                                    .font(sans_light(10.0))
                                    .color(dot_col),
                            );
                            let font = if b.current {
                                mono_medium(11.0)
                            } else {
                                mono_light(11.0)
                            };
                            let col = if b.current { pal.text } else { pal.muted };
                            let track_w = if b.track.is_empty() {
                                0.0
                            } else {
                                text_width(ui.painter(), mono_light(10.0))(&b.track) + 5.0
                            };
                            let fit = fit_end(
                                &b.name,
                                (ui.available_width() - track_w - 8.0).max(40.0),
                                text_width(ui.painter(), font.clone()),
                            );
                            ui.label(RichText::new(fit).font(font).color(col))
                                .on_hover_text(&b.name);
                            if !b.track.is_empty() {
                                ui.label(
                                    RichText::new(&b.track)
                                        .font(mono_light(10.0))
                                        .color(pal.faint),
                                );
                            }
                        });
                    }
                }

                ui.add_space(8.0);

                // ── Worktrees ──
                if snap.worktrees.len() > 1
                    && git_section_header(
                        ui,
                        "Worktrees",
                        snap.worktrees.len(),
                        &mut self.git_panel.show_worktrees,
                        pal,
                    )
                {
                    for wt in &snap.worktrees {
                        let folder = wt.path.file_name().and_then(|n| n.to_str()).unwrap_or(".");
                        let label = match &wt.branch {
                            Some(br) => format!("{folder} ({br})"),
                            None => format!("{folder} ({})", wt.head_short),
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                RichText::new(if wt.is_current { "●" } else { "○" })
                                    .font(sans_light(10.0))
                                    .color(if wt.is_current { pal.blue } else { pal.faint }),
                            );
                            let font = if wt.is_current {
                                sans_medium(11.5)
                            } else {
                                sans_light(11.5)
                            };
                            let fit = fit_end(
                                &label,
                                (ui.available_width() - 10.0).max(40.0),
                                text_width(ui.painter(), font.clone()),
                            );
                            ui.label(RichText::new(fit).font(font).color(if wt.is_current {
                                pal.text
                            } else {
                                pal.muted
                            }))
                            .on_hover_text(wt.path.display().to_string());
                        });
                    }
                }
            });

        if force_refresh {
            self.refresh_git_panel(ui.ctx(), true);
        }
        if let Some((repo, commit)) = inspect_commit {
            self.inspect_git_commit(ui.ctx(), &repo, &commit);
        }
    }

    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui, pal: &Palette, has_turn: bool) {
        let c = self.r.counts();
        let decided = c.total - c.pending;
        let will_send = self.r.will_send();
        let headline = brief::headline(&self.r);
        let unaddressed = self.r.linked.unaddressed.len();

        let full_rect = ui.max_rect();
        let switcher = has_turn && full_rect.width() >= 680.0;
        ui.horizontal(|ui| {
            ui.set_min_height(34.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            if self.frame.left_inset() > 0.0 {
                ui.add_space(self.frame.left_inset());
            }

            // Right zone first: primary Send + window chrome. The left zone gets
            // what they and the centered switcher leave.
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                if self.frame == chrome::Frame::Own {
                    ui.scope(|ui| chrome::window_buttons(ui, pal));
                    ui.add_space(6.0);
                }

                let (label, tip) = match (self.mode, will_send) {
                    (Mode::Hook, true) => ("Send review", "Send your feedback to the agent"),
                    (Mode::Hook, false) => {
                        ("Done", "Nothing to send: let the agent finish its turn")
                    }
                    (Mode::Session, true) => ("Send review", "Send your feedback to the agent"),
                    (Mode::Session, false) | (Mode::Manual, _) => {
                        ("Submit", "Apply your decisions")
                    }
                };
                let commit = if self.r.wants_commit() {
                    "\nThe agent will be asked to commit the work"
                } else {
                    ""
                };
                if primary_button(ui, label, pal)
                    .on_hover_text(format!(
                        "{}{commit}",
                        keys::with_key(tip, Command::Submit)
                    ))
                    .clicked()
                {
                    self.submit(ui.ctx());
                }

                // Left zone: Serif "Approbo" / repo (+ subtle read-only or warning pills)
                let mut left_w = ui.available_width();
                if switcher {
                    left_w = left_w.min(full_rect.center().x - SWITCH_W / 2.0 - 12.0 - ui.max_rect().left());
                }
                let left_rect = Rect::from_min_size(
                    ui.max_rect().left_top(),
                    vec2(left_w.max(0.0), ui.max_rect().height()),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(left_rect)
                        .layout(egui::Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                                ui.label(
                            RichText::new("Approbo")
                                .font(FontId::new(17.5, serif_family()))
                                .italics()
                                .color(pal.text),
                        );
                        ui.label(RichText::new("/").font(sans_light(14.0)).color(pal.border));
                        let (name, hover_full) = if let Some(inbox) = &self.inbox {
                            match inbox.active_item() {
                                Some(item) => (
                                    item.repo_name.clone(),
                                    item.repo_root.display().to_string(),
                                ),
                                None => ("Inbox".to_owned(), String::new()),
                            }
                        } else {
                            (
                                self.repo
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned(),
                                self.repo.display().to_string(),
                            )
                        };
                        let font = sans_medium(13.5);
                        // Leave the source pill at least a little room after the name.
                        let pill_min = if self.r.source.read_only() { 80.0 } else { 0.0 };
                        let room = ui.available_width() - pill_min;
                        let fit = fit_end(&name, room, text_width(ui.painter(), font.clone()));
                        let cut = fit != name;
                        let resp = ui.label(RichText::new(fit).font(font).color(pal.muted));
                        if cut && !hover_full.is_empty() {
                            resp.on_hover_text(hover_full);
                        }

                        if self.r.source.read_only() {
                            pill(
                                ui,
                                Some(Icon::Eye),
                                &self.r.source.describe(),
                                pal.muted,
                                pal.subtle,
                                pal.border,
                            )
                            .on_hover_text(format!(
                                "{}\nFeedback only: submitting builds the message and records no approvals",
                                self.r.source.describe()
                            ));
                        }
                        if let Some(reg) = REG.get()
                            && !reg.warnings.is_empty()
                        {
                            pill(
                                ui,
                                Some(Icon::Warning),
                                &reg.warnings.len().to_string(),
                                pal.amber,
                                pal.amber_bg,
                                pal.amber_bd,
                            )
                            .on_hover_text(format!(
                                "Syntax highlighting warnings:\n{}",
                                reg.warnings.join("\n")
                            ));
                        }

                    },
                );
            });
        });

        // Centered segmented switcher (`Review 2/5` | `Turn ●`) drawn cleanly in the
        // middle of the top bar when there is room.
        if switcher {
            let dot_col = if unaddressed > 0 {
                Some(pal.amber)
            } else {
                headline.as_ref().map(|(tone, _)| pal.tone_color(*tone))
            };
            let turn_tip = keys::with_key(
                &match (&headline, unaddressed) {
                    (Some((_, h)), 0) => format!("Turn overview: {h}"),
                    (Some((_, h)), n) => format!("Turn overview: {h} · {n} not addressed"),
                    (None, n) if n > 0 => format!("Turn overview: {n} not addressed"),
                    _ => "Turn overview: prompt, checks, and agent summary".into(),
                },
                Command::AgentMessage,
            );
            let sw_w = SWITCH_W;
            let sw_h = 28.0;
            let cx = full_rect.center().x;
            let cy = full_rect.center().y;
            let sw_rect = Rect::from_center_size(pos2(cx, cy), vec2(sw_w, sw_h));
            let mut sw_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(sw_rect)
                    .id_salt("review_turn_switch")
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            egui::Frame::new()
                .fill(pal.canvas)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(7)
                .inner_margin(egui::Margin::same(2))
                .show(&mut sw_ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let half = (sw_w - 6.0) / 2.0;
                    if segmented_tab(
                        ui,
                        half,
                        "Review",
                        Some(&format!("{decided}/{}", c.total)),
                        None,
                        self.tab == Tab::Review,
                        pal,
                    )
                    .on_hover_text(keys::with_key("Code diff review", Command::AgentMessage))
                    .clicked()
                    {
                        self.tab = Tab::Review;
                    }
                    if segmented_tab(ui, half, "Turn", None, dot_col, self.tab == Tab::Turn, pal)
                        .on_hover_text(turn_tip)
                        .clicked()
                    {
                        self.tab = Tab::Turn;
                    }
                });
        }
    }

    /// Paint the 2px review progress hairline across the bottom edge of the top bar.
    pub(super) fn paint_header_progress(&self, ui: &egui::Ui, bar_rect: Rect, pal: &Palette) {
        let c = self.r.counts();
        let line = Rect::from_min_max(pos2(bar_rect.left(), bar_rect.bottom() - 2.0), bar_rect.max);
        paint_progress_segments(ui.painter(), line, &c, 0.0, pal);
    }

    pub(super) fn bottom_bar(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        // 1. Optional transient error / notice banners
        if let Some(e) = &self.error {
            egui::Frame::new()
                .fill(pal.red_bg)
                .inner_margin(egui::Margin::symmetric(16, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("Error: {e}"))
                            .size(12.0)
                            .color(pal.red),
                    );
                });
            ui.painter().hline(
                ui.max_rect().x_range(),
                ui.cursor().top(),
                Stroke::new(1.0, pal.red_bd),
            );
        }

        if let Some(n) = self.notice.clone() {
            let mut dismiss = false;
            egui::Frame::new()
                .fill(pal.amber_bg)
                .inner_margin(egui::Margin::symmetric(16, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Dismiss first, from the right, so a long notice wraps
                        // before it instead of running under it.
                        ui.with_layout(egui::Layout::right_to_left(Align::Min), |ui| {
                            if text_link(ui, "Dismiss", pal.amber, pal.text).clicked() {
                                dismiss = true;
                            }
                            ui.add_space(8.0);
                            ui.with_layout(egui::Layout::left_to_right(Align::Min), |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&n).size(12.0).color(pal.amber))
                                        .wrap(),
                                );
                            });
                        });
                    });
                });
            if dismiss {
                self.notice = None;
            }
        }

        self.update_banner(ui, pal);
        self.setup_banner(ui, pal);

        // 2. Active line-selection bar (when picking lines with `v` or line clicks)
        if let Some(l) = self.r.lines {
            let (a, b) = l.range();
            let what = self.r.files[l.fi].hunks[l.hi].lines_label(a, b);
            let (mut approve, mut reject, mut clear_lines, mut comment, mut suggest, mut done) =
                (false, false, false, false, false, false);
            egui::Frame::new()
                .fill(pal.sidebar)
                .inner_margin(egui::Margin::symmetric(16, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        pill(
                            ui,
                            Some(Icon::Lines),
                            &what,
                            pal.amber,
                            pal.amber_bg,
                            pal.amber_bd,
                        )
                        .on_hover_text("Picked lines: j k move, J K, drag, or Shift+click extend");
                        if toggle_button(ui, "Approve lines", Some("a"), false, true, pal).clicked()
                        {
                            approve = true;
                        }
                        if toggle_button(ui, "Reject lines", Some("r"), false, true, pal).clicked()
                        {
                            reject = true;
                        }
                        if toggle_button(ui, "Clear", Some("x"), false, true, pal).clicked() {
                            clear_lines = true;
                        }
                        if toggle_button(ui, "Comment lines", Some("c"), false, true, pal).clicked()
                        {
                            comment = true;
                        }
                        if toggle_button(ui, "Suggest edit", Some("E"), false, true, pal).clicked()
                        {
                            suggest = true;
                        }
                        if text_link(ui, "Cancel (Esc)", pal.muted, pal.text).clicked() {
                            done = true;
                        }
                    });
                });
            if approve {
                self.set_decision(Decision::Approve);
            } else if reject {
                self.set_decision(Decision::Reject);
            } else if clear_lines {
                self.r.clear();
            } else if comment {
                let e = self.r.comment_lines();
                self.effect(e);
            } else if suggest {
                self.open_suggest_edit();
            } else if done {
                self.r.lines = None;
            }
        }

        // 3. Expandable drawer (General feedback & rules, OR Keyboard shortcuts)
        match self.drawer {
            Some(FooterDrawer::Feedback) => self.feedback_drawer(ui, pal),
            Some(FooterDrawer::Keys) => self.keys_drawer(ui, pal),
            None => {}
        }

        // 4. Slim 36px footer ledger bar
        let sep_y = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), sep_y, Stroke::new(1.0, pal.border));
        egui::Frame::new()
            .fill(pal.surface)
            .inner_margin(egui::Margin::symmetric(18, 6))
            .show(ui, |ui| {
                let c = self.r.counts();
                let decided = c.total - c.pending;
                let rule_count = self.r.rules.iter().filter(|r| !r.trim().is_empty()).count();
                let note_count = usize::from(!self.r.general.trim().is_empty()) + rule_count;

                ui.horizontal(|ui| {
                    ui.set_min_height(24.0);
                    ui.spacing_mut().item_spacing.x = 10.0;

                    // Left: progress + stats + session
                    ui.label(
                        RichText::new(format!("{decided}/{} decided", c.total))
                            .font(FontId::monospace(11.5))
                            .color(pal.muted),
                    )
                    .on_hover_text(format!(
                        "{} approved · {} rejected · {} commented · {} pending",
                        c.approve, c.reject, c.comment, c.pending
                    ));
                    progress_bar(ui, &c, 76.0, pal);
                    line_stats(ui, self.r.line_stats(), 11.5, pal);
                    if let Some(s) = &self.r.session {
                        let short: String = s.chars().take(8).collect();
                        ui.label(
                            RichText::new(format!("session {short}"))
                                .font(mono_light(11.0))
                                .color(pal.faint),
                        )
                        .on_hover_text(format!("Your feedback goes back to agent session {s}"));
                    }

                    // Right: General note & rules, Commit after
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;

                        if !self.r.source.read_only() {
                            let mut commit = self.r.wants_commit();
                            let resp = ui
                                .horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let cb = ui.checkbox(&mut commit, "");
                                    let lbl = ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new("Commit after").size(12.0).color(
                                                    if commit { pal.text } else { pal.muted },
                                                ),
                                            )
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    cb.changed() || lbl.clicked()
                                })
                                .inner;
                            if resp {
                                self.r.toggle_commit();
                            }
                        }

                        let fb_open = self.drawer == Some(FooterDrawer::Feedback);
                        let fb_label = if note_count > 0 {
                            format!("General note & rules ({note_count})")
                        } else {
                            "General note & rules".into()
                        };
                        let fb_col = if fb_open || note_count > 0 {
                            pal.text
                        } else {
                            pal.muted
                        };
                        if text_link(ui, &fb_label, fb_col, pal.text)
                            .on_hover_text({
                                let text = format!(
                                    "General feedback and lasting rules for {}",
                                    self.r.cfg.rules_file
                                );
                                match keys::hint_keys(&[Command::GeneralNote, Command::AddRule]) {
                                    Some(k) => format!("{text}  ({k})"),
                                    None => text,
                                }
                            })
                            .clicked()
                        {
                            self.drawer = (!fb_open).then_some(FooterDrawer::Feedback);
                            if self.drawer == Some(FooterDrawer::Feedback) {
                                self.focus.general = true;
                            }
                        }
                    });
                });
            });
    }

    fn update_banner(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        if !self.update.show_banner {
            return;
        }
        let phase = self.update.phase.clone();
        let (fill, border, fg) = match &phase {
            UpdatePhase::Available(_) | UpdatePhase::Updating { .. } => {
                (pal.amber_bg, pal.amber_bd, pal.amber)
            }
            UpdatePhase::Updated { .. } => (pal.green_bg, pal.green_bd, pal.green),
            UpdatePhase::Failed { .. } => (pal.red_bg, pal.red_bd, pal.red),
            _ => return,
        };

        let mut do_update = false;
        let mut do_later = false;
        let mut do_stop = false;
        let mut do_dismiss = false;

        egui::Frame::new()
            .fill(fill)
            .inner_margin(egui::Margin::symmetric(16, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        match &phase {
                            UpdatePhase::Available(info) => {
                                if text_link(ui, "Stop seeing this", pal.muted, pal.text)
                                    .on_hover_text("Sets [update] check = false in config.toml")
                                    .clicked()
                                {
                                    do_stop = true;
                                }
                                if text_link(ui, "Later", fg, pal.text)
                                    .on_hover_text("Hide this banner for 24 hours")
                                    .clicked()
                                {
                                    do_later = true;
                                }
                                if text_link(ui, "Update Now", pal.text, fg)
                                    .on_hover_text(format!("Download and install v{}", info.version))
                                    .clicked()
                                {
                                    do_update = true;
                                }
                                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "Update available: v{} → v{}",
                                                crate::update::CURRENT_VERSION,
                                                info.version
                                            ))
                                            .size(12.0)
                                            .color(fg),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                            UpdatePhase::Updating { info, step } => {
                                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "Updating approbo to v{}: {step}",
                                                info.version
                                            ))
                                            .size(12.0)
                                            .color(fg),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                            UpdatePhase::Updated { version } => {
                                if text_link(ui, "Dismiss", fg, pal.text).clicked() {
                                    do_dismiss = true;
                                }
                                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "Updated approbo to v{version} — restart approbo to use the new version."
                                            ))
                                            .size(12.0)
                                            .color(fg),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                            UpdatePhase::Failed { info, error } => {
                                if text_link(ui, "Dismiss", fg, pal.text).clicked() {
                                    do_dismiss = true;
                                }
                                if info.is_some()
                                    && text_link(ui, "Retry", pal.text, fg).clicked()
                                {
                                    do_update = true;
                                }
                                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Update failed: {error}"))
                                                .size(12.0)
                                                .color(fg),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                            _ => {}
                        }
                    });
                });
            });
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, border),
        );

        if do_update {
            self.update.start_install(ui.ctx());
        } else if do_later {
            self.update.snooze();
        } else if do_stop {
            if let Err(e) = self.update.stop_seeing() {
                self.error = Some(e);
            } else {
                self.notice = Some(
                    "Update notifications silenced ([update] check = false). Re-enable in Settings or config.toml."
                        .into(),
                );
            }
        } else if do_dismiss {
            self.update.show_banner = false;
        }
    }

    /// The offer to bring an older Claude Code setup up to date, after an update
    /// replaced approbo without running `setup` again.
    fn setup_banner(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        if self.setup_offer.is_empty() {
            return;
        }
        let text = crate::commands::setup::describe(&self.setup_offer);
        let (mut update, mut not_now) = (false, false);
        egui::Frame::new()
            .fill(pal.amber_bg)
            .inner_margin(egui::Margin::symmetric(16, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        if text_link(ui, "Not now", pal.muted, pal.text)
                            .on_hover_text("Ask again after the next update")
                            .clicked()
                        {
                            not_now = true;
                        }
                        if text_link(ui, "Update setup", pal.text, pal.amber)
                            .on_hover_text("Run `approbo setup --hooks` on these files")
                            .clicked()
                        {
                            update = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{text}."))
                                        .size(12.0)
                                        .color(pal.amber),
                                )
                                .wrap(),
                            );
                        });
                    });
                });
            });
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, pal.amber_bd),
        );
        if update {
            match crate::commands::setup::refresh(&self.setup_offer) {
                Ok(()) => {
                    self.notice = Some(
                        "Updated approbo's Claude Code setup. New Claude Code sessions use it."
                            .into(),
                    );
                }
                Err(e) => self.error = Some(format!("approbo setup: {e}")),
            }
            self.setup_offer.clear();
        } else if not_now {
            crate::commands::setup::decline();
            self.setup_offer.clear();
        }
    }

    fn feedback_drawer(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let sep_y = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), sep_y, Stroke::new(1.0, pal.border));
        egui::Frame::new()
            .fill(pal.sidebar)
            .inner_margin(egui::Margin::symmetric(20, 14))
            .show(ui, |ui| {
                let avail = ui.available_width();
                ui.set_min_width(avail);
                let max_w = avail.min(1040.0);
                let pad = ((avail - max_w) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    if pad > 0.0 {
                        ui.add_space(pad);
                    }
                    ui.allocate_ui_with_layout(
                        vec2(max_w, 0.0),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            let rules_file = self.r.cfg.rules_file.clone();
                            let two_col = max_w >= 640.0;
                            if two_col {
                                ui.columns(2, |cols| {
                                    cols[0].spacing_mut().item_spacing.y = 6.0;
                                    self.general_note_col(&mut cols[0], pal);
                                    cols[1].spacing_mut().item_spacing.y = 6.0;
                                    self.rules_col(&mut cols[1], &rules_file, pal);
                                });
                            } else {
                                self.general_note_col(ui, pal);
                                ui.add_space(10.0);
                                self.rules_col(ui, &rules_file, pal);
                            }
                        },
                    );
                });
            });
    }

    fn general_note_col(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("General feedback")
                    .font(sans_semibold(11.5))
                    .color(pal.muted),
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("Sent with your hunk decisions")
                        .font(sans_light(11.0))
                        .color(pal.faint),
                );
            });
        });
        let r = note_box(
            ui,
            &mut self.r.general,
            "Optional overall direction across all files…",
            pal.border,
            pal,
            3,
        );
        if std::mem::take(&mut self.focus.general) {
            r.request_focus();
        }
    }

    fn rules_col(&mut self, ui: &mut egui::Ui, rules_file: &str, pal: &Palette) {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if text_link(ui, "+ Add rule", pal.text, pal.muted)
                    .on_hover_text(keys::with_key(
                        &format!("Add a rule to {rules_file}"),
                        Command::AddRule,
                    ))
                    .clicked()
                {
                    let i = self.r.add_rule();
                    self.focus.rule = Some(i);
                }
                // The rules file's path, shortened from the left to fit before the link.
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    let font = sans_semibold(11.5);
                    let room = ui.available_width()
                        - 8.0
                        - text_width(ui.painter(), font.clone())("Lasting rules ()");
                    let file = fit_start(rules_file, room, text_width(ui.painter(), font.clone()));
                    ui.label(
                        RichText::new(format!("Lasting rules ({file})"))
                            .font(font)
                            .color(pal.muted),
                    );
                });
            });
        });
        if self.r.rules.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "No rules queued. Add one to have the agent record a convention in {rules_file}."
                ))
                .font(sans_light(12.0))
                .color(pal.faint),
            );
            return;
        }
        self.rule_ids.sync(self.r.rules.len());
        let mut remove = None;
        let focus = self.focus.rule.take();
        egui::ScrollArea::vertical()
            .id_salt("rules_drawer_scroll")
            .max_height(96.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                for (i, rule) in self.r.rules.iter_mut().enumerate() {
                    let rule_id = self.rule_ids.id(i);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(ui, Icon::Trash, "Drop this rule", false, pal).clicked()
                            {
                                remove = Some(i);
                            }
                            let r = note_box_id(
                                ui,
                                rule_id,
                                rule,
                                &format!("A rule for {rules_file}, e.g. \"Never swallow errors\""),
                                pal.border,
                                pal,
                                1,
                            );
                            if focus == Some(i) {
                                r.request_focus();
                            }
                        });
                    });
                }
            });
        if let Some(i) = remove {
            self.r.remove_rule(i);
            self.rule_ids.remove(i);
        }
    }

    fn keys_drawer(&self, ui: &mut egui::Ui, pal: &Palette) {
        let sep_y = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), sep_y, Stroke::new(1.0, pal.border));
        let has_turn = !brief::sections(&self.r).is_empty();
        let rows: Vec<_> = HELP
            .iter()
            .filter(|r| r.on != Where::Tui && (r.keys != "t" || has_turn))
            .collect();
        egui::Frame::new()
            .fill(pal.sidebar)
            .inner_margin(egui::Margin::symmetric(20, 12))
            .show(ui, |ui| {
                let avail = ui.available_width();
                ui.set_min_width(avail);
                let max_w = avail.min(1040.0);
                let pad = ((avail - max_w) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    if pad > 0.0 {
                        ui.add_space(pad);
                    }
                    ui.allocate_ui_with_layout(
                        vec2(max_w, 0.0),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            let cols_n = if max_w >= 840.0 { 3 } else { 2 };
                            let per_col = rows.len().div_ceil(cols_n);
                            ui.columns(cols_n, |cols| {
                                for (ci, col) in cols.iter_mut().enumerate() {
                                    col.spacing_mut().item_spacing.y = 3.0;
                                    let start = ci * per_col;
                                    let end = (start + per_col).min(rows.len());
                                    for r in &rows[start..end] {
                                        col.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            ui.add_sized(
                                                vec2(88.0, 16.0),
                                                egui::Label::new(
                                                    RichText::new(
                                                        crate::ui::keys::help_keys(r).trim(),
                                                    )
                                                    .font(mono_medium(11.0))
                                                    .color(pal.text),
                                                ),
                                            );
                                            ui.label(
                                                RichText::new(r.what.trim())
                                                    .size(11.5)
                                                    .color(pal.muted),
                                            );
                                        });
                                    }
                                }
                            });
                        },
                    );
                });
            });
    }

    /// Quiet left file rail with flat/tree view, quick filters, and bottom triage actions.
    pub(super) fn file_list(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let c = self.r.counts();
        let decided = c.total - c.pending;
        let (rows, shown) = self.rail.rows(&self.r);
        let filtered = self.rail.filter.is_active();

        // Top heading: Files count + Tree toggle + decided/total
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let title = if filtered {
                format!("Files ({shown}/{})", self.r.files.len())
            } else {
                format!("Files ({})", self.r.files.len())
            };
            ui.label(
                RichText::new(title)
                    .font(sans_semibold(11.5))
                    .color(pal.muted),
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                if toggle_button(ui, "Tree", None, self.rail.tree, true, pal)
                    .on_hover_text(keys::with_key(
                        "Toggle flat list / collapsible directory tree",
                        Command::ToggleFileTree,
                    ))
                    .clicked()
                {
                    self.rail.tree = !self.rail.tree;
                }
                ui.label(
                    RichText::new(format!("{decided}/{}", c.total))
                        .font(mono_light(10.5))
                        .color(pal.faint),
                );
            });
        });
        ui.add_space(5.0);

        // Quick filters: Undecided, Flagged, Clear
        ui.horizontal(|ui| {
            ui.add_space(2.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            if toggle_button(
                ui,
                "Undecided",
                None,
                self.rail.filter.undecided_only,
                true,
                pal,
            )
            .on_hover_text(keys::with_key(
                "Show only files with pending hunks",
                Command::FilterUndecided,
            ))
            .clicked()
            {
                self.rail.filter.undecided_only = !self.rail.filter.undecided_only;
            }
            if toggle_button(
                ui,
                "Flagged",
                None,
                self.rail.filter.flagged_only,
                true,
                pal,
            )
            .on_hover_text(keys::with_key(
                "Show only files with risk flags",
                Command::FilterFlagged,
            ))
            .clicked()
            {
                self.rail.filter.flagged_only = !self.rail.filter.flagged_only;
            }
            if filtered {
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(4.0);
                    if text_link(ui, "Clear", pal.faint, pal.text)
                        .on_hover_text("Clear all file rail filters")
                        .clicked()
                    {
                        self.rail.filter.clear();
                    }
                });
            }
        });
        ui.add_space(4.0);

        // Path / glob filter input
        let filter_id = egui::Id::unique("rail_path_filter");
        let filter_resp = ui.add(
            egui::TextEdit::singleline(&mut self.rail.filter.path_query)
                .id(filter_id)
                .hint_text("Filter path or glob (e.g. *.rs)…")
                .desired_width(ui.available_width())
                .font(mono_light(11.0)),
        );
        if std::mem::take(&mut self.focus.rail_filter) {
            filter_resp.request_focus();
        }
        if filter_resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if !self.rail.filter.path_query.is_empty() {
                self.rail.filter.path_query.clear();
            } else {
                filter_resp.surrender_focus();
            }
        }
        ui.add_space(6.0);

        // Reserve bottom space for rail actions
        let bottom_h = 42.0;
        let list_h = (ui.available_height() - bottom_h).max(80.0);

        let mut jump = None;
        let mut jump_tour: Option<(usize, usize)> = None;
        let mut toggle_dir: Option<String> = None;
        let mut fold_dir: Option<(String, Vec<usize>)> = None;
        let mut approve_dir: Option<(String, Vec<usize>)> = None;
        let tree_mode = self.rail.tree;

        egui::ScrollArea::vertical()
            .id_salt("file_rail_scroll")
            .max_height(list_h)
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = if tree_mode { 2.0 } else { 3.0 };
                if rows.is_empty() {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("No files match the current filter.")
                            .font(sans_light(11.5))
                            .color(pal.faint),
                    );
                    return;
                }
                let cur_file = self.r.cur_file();
                let cur_sel = self.r.sel_pair();
                if !self.r.notes.tour.is_empty() {
                    rail_section_header(
                        ui,
                        "Guided tour",
                        &format!("{}", self.r.notes.tour.len()),
                        pal.blue,
                        pal,
                    );
                    for step in &self.r.notes.tour {
                        let target_hunk = step.hunk.unwrap_or(0);
                        let is_cur = match step.hunk {
                            Some(hi) => cur_sel == Some((step.file, hi)),
                            None => cur_file == Some(step.file),
                        };
                        let (rect, resp) = ui
                            .allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let hover_tip = if step.description.is_empty() {
                            format!(
                                "{}. {} ({})",
                                step.number,
                                step.title,
                                self.r.files.get(step.file).map_or("", |f| f.path.as_str())
                            )
                        } else {
                            format!("{}. {}\n{}", step.number, step.title, step.description)
                        };
                        let resp = resp.on_hover_text(hover_tip);
                        if resp.clicked() {
                            jump_tour = Some((step.file, target_hunk));
                        }
                        let p = ui.painter().with_clip_rect(rect);
                        if is_cur {
                            p.rect_filled(rect, 5, pal.subtle);
                            let bar = Rect::from_min_max(
                                pos2(rect.left() + 1.0, rect.top() + 5.0),
                                pos2(rect.left() + 3.5, rect.bottom() - 5.0),
                            );
                            p.rect_filled(bar, 2, pal.blue);
                        } else if resp.hovered() {
                            p.rect_filled(rect, 5, pal.subtle);
                        }
                        let num = format!("{}.", step.number);
                        let num_galley = p.layout_no_wrap(
                            num,
                            sans_semibold(11.0),
                            if is_cur { pal.blue } else { pal.muted },
                        );
                        let num_x = rect.left() + 8.0;
                        let num_y = rect.center().y - num_galley.size().y / 2.0;
                        let text_x = num_x + num_galley.size().x + 5.0;
                        p.galley(pos2(num_x, num_y), num_galley, pal.blue);
                        let max_w = (rect.right() - text_x - 8.0).max(0.0);
                        let title_font = if is_cur {
                            sans_semibold(11.5)
                        } else {
                            sans_light(11.5)
                        };
                        let fitted = fit_end(&step.title, max_w, |s| {
                            p.layout_no_wrap(s.to_owned(), title_font.clone(), pal.text)
                                .size()
                                .x
                        });
                        let title_galley = p.layout_no_wrap(
                            fitted,
                            title_font,
                            if is_cur { pal.text } else { pal.muted },
                        );
                        let title_y = rect.center().y - title_galley.size().y / 2.0;
                        p.galley(pos2(text_x, title_y), title_galley, pal.text);
                    }
                    ui.add_space(6.0);
                    rail_section_header(
                        ui,
                        "Files",
                        &format!("{}", self.r.files.len()),
                        pal.faint,
                        pal,
                    );
                }
                for row in rows.iter() {
                    match row {
                        crate::rail::RailRow::Dir {
                            path,
                            label,
                            depth,
                            collapsed,
                            file_indices,
                            decided,
                            total,
                            has_reject,
                            has_risk,
                            all_folded,
                        } => {
                            let indent = (*depth as f32) * 12.0;
                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 26.0),
                                Sense::hover(),
                            );
                            if !ui.is_rect_visible(rect) {
                                continue;
                            }
                            let hovered = resp.hovered() || ui.rect_contains_pointer(rect);
                            if hovered {
                                ui.painter().rect_filled(rect, 5, pal.subtle);
                            }

                            // Folder action buttons on the right when hovered (fold & approve)
                            let mut right_edge = rect.right() - 6.0;
                            if hovered {
                                let has_pending = *decided < *total;
                                // Approve folder button
                                if has_pending {
                                    let btn = Rect::from_min_max(
                                        pos2(right_edge - 20.0, rect.top() + 3.0),
                                        pos2(right_edge, rect.bottom() - 3.0),
                                    );
                                    let bresp = ui
                                        .interact(
                                            btn,
                                            ui.scope_id().with(("dir_approve", path)),
                                            Sense::click(),
                                        )
                                        .on_hover_text(format!("Approve pending hunks in {path}/"))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if bresp.hovered() {
                                        ui.painter().rect_filled(btn, 4, pal.green_bg);
                                    }
                                    icons::paint(
                                        ui.painter(),
                                        btn.center(),
                                        Icon::Check,
                                        if bresp.hovered() {
                                            pal.green
                                        } else {
                                            pal.muted
                                        },
                                    );
                                    if bresp.clicked() {
                                        approve_dir = Some((path.clone(), file_indices.clone()));
                                    }
                                    right_edge -= 22.0;
                                }
                                // Fold/unfold folder files button
                                let btn = Rect::from_min_max(
                                    pos2(right_edge - 20.0, rect.top() + 3.0),
                                    pos2(right_edge, rect.bottom() - 3.0),
                                );
                                let bresp = ui
                                    .interact(
                                        btn,
                                        ui.scope_id().with(("dir_fold", path)),
                                        Sense::click(),
                                    )
                                    .on_hover_text(if *all_folded {
                                        format!("Unfold all files in {path}/")
                                    } else {
                                        format!("Fold all files in {path}/")
                                    })
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if bresp.hovered() {
                                    ui.painter().rect_filled(btn, 4, pal.hover);
                                }
                                ui.painter().text(
                                    btn.center(),
                                    egui::Align2::CENTER_CENTER,
                                    if *all_folded { "+" } else { "−" },
                                    mono_medium(11.5),
                                    if bresp.hovered() { pal.text } else { pal.muted },
                                );
                                if bresp.clicked() {
                                    fold_dir = Some((path.clone(), file_indices.clone()));
                                }
                                right_edge -= 24.0;
                            } else {
                                // Show decided/total count on right when not hovering actions
                                let prog = format!("{decided}/{total}");
                                let prog_col = if *has_reject {
                                    pal.red
                                } else if *decided == *total && *total > 0 {
                                    pal.green
                                } else {
                                    pal.faint
                                };
                                let g =
                                    ui.painter()
                                        .layout_no_wrap(prog, mono_light(10.0), prog_col);
                                let w = g.size().x;
                                ui.painter().galley(
                                    pos2(right_edge - w, rect.center().y - g.size().y / 2.0),
                                    g,
                                    prog_col,
                                );
                                right_edge -= w + 6.0;
                                if *has_risk {
                                    let c = pos2(right_edge - 5.0, rect.center().y);
                                    icons::paint(ui.painter(), c, Icon::Warning, pal.amber);
                                    right_edge -= 14.0;
                                }
                            }

                            // Clickable folder label area to collapse/expand tree node
                            let main_rect = Rect::from_min_max(
                                rect.min,
                                pos2(right_edge.max(rect.left() + 16.0), rect.bottom()),
                            );
                            let main_resp = ui
                                .interact(
                                    main_rect,
                                    ui.scope_id().with(("dir_toggle", path)),
                                    Sense::click(),
                                )
                                .on_hover_text(format!(
                                    "{path}/ ({} file{})\nClick to {}",
                                    file_indices.len(),
                                    if file_indices.len() == 1 { "" } else { "s" },
                                    if *collapsed { "expand" } else { "collapse" }
                                ))
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if main_resp.clicked() {
                                toggle_dir = Some(path.clone());
                            }

                            let left_x = rect.left() + 6.0 + indent;
                            let chev = if *collapsed { "▸" } else { "▾" };
                            ui.painter().text(
                                pos2(left_x + 4.0, rect.center().y),
                                egui::Align2::CENTER_CENTER,
                                chev,
                                mono_light(10.5),
                                pal.faint,
                            );
                            let name_x = left_x + 14.0;
                            let room = (right_edge - name_x - 4.0).max(12.0);
                            let dir_text = format!("{label}/");
                            let dir_font = sans_medium(11.5);
                            let fit = fit_end(
                                &dir_text,
                                room,
                                text_width(ui.painter(), dir_font.clone()),
                            );
                            let g = ui.painter().layout_no_wrap(fit, dir_font, pal.muted);
                            ui.painter().galley(
                                pos2(name_x, rect.center().y - g.size().y / 2.0),
                                g,
                                pal.muted,
                            );
                        }
                        crate::rail::RailRow::File { fi, depth } => {
                            let fi = *fi;
                            let f = &self.r.files[fi];
                            let row_h = if tree_mode { 28.0 } else { 42.0 };
                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), row_h),
                                Sense::click(),
                            );
                            if resp.clicked() {
                                jump = Some(fi);
                            }
                            if !ui.is_rect_visible(rect) {
                                continue;
                            }
                            let hover = match &f.old_path {
                                Some(from) => format!("{}\nrenamed from {from}", f.path),
                                None => f.path.clone(),
                            };
                            let resp = resp
                                .on_hover_text(hover)
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            let ins = self.r.insight.get(fi);
                            let state = (cur_file == Some(fi), resp.hovered());
                            if tree_mode {
                                tree_file_row(ui.painter(), rect, f, *depth, state, ins, pal);
                            } else {
                                file_row(ui.painter(), rect, f, state, ins, pal);
                            }
                        }
                    }
                }
            });

        if let Some(dir) = toggle_dir {
            self.rail.toggle_dir(&dir);
        }
        if let Some((path, indices)) = fold_dir {
            let folded = self.r.toggle_fold_files(&indices);
            self.notice = Some(format!(
                "{} {} file(s) in {path}/.",
                if folded { "Folded" } else { "Unfolded" },
                indices.len()
            ));
        }
        if let Some((path, indices)) = approve_dir {
            let n = self.r.approve_files(&indices);
            self.notice = Some(if n > 0 {
                format!("Approved {n} pending hunk(s) in {path}/.")
            } else {
                format!("No pending hunks left in {path}/.")
            });
        }
        if let Some(fi) = jump {
            self.r.select_file(fi);
            self.focus.scroll_to_sel = true;
            self.tab = Tab::Review;
        }
        if let Some((fi, hi)) = jump_tour {
            self.r.jump_to(fi, hi, None, None);
            self.focus.scroll_to_sel = true;
            self.tab = Tab::Review;
        }

        // Bottom rail actions
        ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            if rail_action_button(
                ui,
                "Approve pending",
                &c.pending.to_string(),
                c.pending > 0,
                true,
                pal,
            )
            .on_hover_text(keys::with_key(
                "Approve every undecided hunk",
                Command::ApproveAllPending,
            ))
            .clicked()
            {
                self.r.approve_all_pending();
            }
            let y = ui.cursor().bottom() - 4.0;
            ui.painter()
                .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pal.border));
            ui.add_space(6.0);
        });
    }

    /// The Turn tab: the turn's state at a glance, then what was asked, what the
    /// agent did and said, and the files, each line leading into the review.
    pub(super) fn turn_view(&mut self, ui: &mut egui::Ui, sections: &[Section], pal: &Palette) {
        let glance = brief::glance(&self.r);
        let syntax_theme = self.effective_syntax_theme();
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .id_salt(("turn_tab_scroll", self.r.session.as_deref()))
            .auto_shrink(false)
            .show(ui, |ui| {
                let avail = ui.available_width();
                // Beside the reading column, a narrow one for the files, when it fits.
                let wide = avail >= TURN_WIDE && sections.iter().any(|s| s.aside);
                let main_w = if wide {
                    (avail - 64.0 - TURN_ASIDE - TURN_GAP).min(760.0)
                } else {
                    (avail - 64.0).clamp(320.0, 760.0)
                };
                let total = main_w + if wide { TURN_GAP + TURN_ASIDE } else { 0.0 };
                let side_pad = ((avail - total) / 2.0).max(16.0);

                ui.add_space(28.0);
                ui.horizontal(|ui| {
                    ui.add_space(side_pad);
                    ui.allocate_ui_with_layout(
                        vec2(total, 0.0),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            self.turn_header(ui, &glance, total, pal);
                            if wide {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (w, aside) in [(main_w, false), (TURN_ASIDE, true)] {
                                        if aside {
                                            ui.add_space(TURN_GAP);
                                        }
                                        ui.allocate_ui_with_layout(
                                            vec2(w, 0.0),
                                            egui::Layout::top_down(Align::Min),
                                            |ui| {
                                                ui.set_width(w);
                                                let col = sections
                                                    .iter()
                                                    .enumerate()
                                                    .filter(|(_, s)| s.aside == aside);
                                                for (n, (si, s)) in col.enumerate() {
                                                    if n > 0 {
                                                        ui.add_space(24.0);
                                                    }
                                                    if let Some(t) = turn_section(
                                                        ui,
                                                        si,
                                                        s,
                                                        w,
                                                        pal,
                                                        syntax_theme.as_deref(),
                                                    ) {
                                                        clicked = Some(t);
                                                    }
                                                }
                                            },
                                        );
                                    }
                                });
                            } else {
                                for (si, s) in sections.iter().enumerate() {
                                    if si > 0 {
                                        ui.add_space(24.0);
                                    }
                                    if let Some(t) = turn_section(
                                        ui,
                                        si,
                                        s,
                                        main_w,
                                        pal,
                                        syntax_theme.as_deref(),
                                    ) {
                                        clicked = Some(t);
                                    }
                                }
                            }
                            ui.add_space(48.0);
                        },
                    );
                });
            });
        if let Some(t) = clicked {
            self.tab = Tab::Review;
            match t {
                brief::Target::File(fi) => self.r.select_file(fi),
                brief::Target::Hunk(fi, hi) => self.r.select_hunk(fi, hi),
            }
        }
    }

    /// The title, the session, and the turn's state as a row of pills.
    fn turn_header(&self, ui: &mut egui::Ui, glance: &[(Tone, String)], width: f32, pal: &Palette) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Turn overview")
                    .font(sans_semibold(17.0))
                    .color(pal.text),
            );
            if let Some(s) = &self.r.session {
                let short: String = s.chars().take(8).collect();
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("session {short}"))
                        .font(mono_light(11.5))
                        .color(pal.faint),
                );
            }
        });
        if !glance.is_empty() {
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                vec2(width, 0.0),
                egui::Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for (tone, text) in glance {
                        let (fg, bg, bd) = pal.tone_pill(*tone);
                        pill(ui, None, text, fg, bg, bd);
                    }
                },
            );
        }
        ui.add_space(16.0);
        let y = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pal.border));
        ui.add_space(24.0);
    }
}

/// Window width from which the Turn tab puts its files beside the rest.
const TURN_WIDE: f32 = 1120.0;
/// Width of that side column, and the gap before it.
const TURN_ASIDE: f32 = 330.0;
const TURN_GAP: f32 = 28.0;

/// One section of the Turn tab as a titled card. Returns where a clicked line leads.
fn turn_section(
    ui: &mut egui::Ui,
    si: usize,
    s: &Section,
    width: f32,
    pal: &Palette,
    syntax_theme: Option<&str>,
) -> Option<brief::Target> {
    let mut clicked = None;
    ui.label(
        RichText::new(s.title)
            .font(sans_semibold(11.5))
            .color(pal.muted),
    );
    ui.add_space(8.0);
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(width - 36.0);
            ui.spacing_mut().item_spacing.y = 5.0;
            if let Some(t) = &s.text {
                super::markdown::show(ui, t, pal, syntax_theme);
                if !s.lines.is_empty() {
                    ui.add_space(8.0);
                }
            }
            // Background lines stay hidden until the reader asks for them.
            let id = ui.make_persistent_id(("turn_all", si));
            let all = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
            let hidden = s.lines.iter().filter(|l| l.minor).count();
            for (li, l) in s.lines.iter().enumerate() {
                if l.minor && !all {
                    continue;
                }
                if let Some(t) = turn_line(ui, (si, li), l, pal) {
                    clicked = Some(t);
                }
            }
            if hidden > 0 {
                ui.add_space(4.0);
                let label = if all {
                    "Show less".to_owned()
                } else {
                    format!("Show everything ({hidden} more)")
                };
                if text_link(ui, &label, pal.muted, pal.text).clicked() {
                    ui.data_mut(|d| d.insert_temp(id, !all));
                }
            }
        });
    clicked
}

/// One line: a link into the review, a command whose output opens under it, or
/// plain text.
fn turn_line(
    ui: &mut egui::Ui,
    key: (usize, usize),
    l: &brief::Line,
    pal: &Palette,
) -> Option<brief::Target> {
    let id = ui.make_persistent_id(("turn_line", key));
    let open = l.detail.is_some() && ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(l.open);
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    let mark = |job: &mut LayoutJob, s: &str, c: Color32| {
        job.append(s, 0.0, TextFormat::simple(FontId::proportional(11.0), c));
    };
    if l.detail.is_some() {
        // Room for the arrow painted below.
        job.append(
            "",
            14.0,
            TextFormat::simple(FontId::proportional(13.0), pal.faint),
        );
    }
    job.append(
        &l.text,
        0.0,
        TextFormat::simple(FontId::proportional(13.0), pal.tone_color(l.tone)),
    );
    if let Some(m) = &l.meta {
        job.append(
            m,
            10.0,
            TextFormat::simple(FontId::proportional(11.5), pal.faint),
        );
    }
    if l.target.is_some() {
        mark(&mut job, "  →", pal.faint);
    }
    let label = egui::Label::new(job).wrap();
    let r = if l.target.is_some() || l.detail.is_some() {
        ui.add(label.sense(Sense::click()))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        ui.add(label.selectable(true))
    };
    if r.hovered() && (l.target.is_some() || l.detail.is_some()) {
        ui.painter().hline(
            r.rect.x_range(),
            r.rect.bottom(),
            Stroke::new(1.0, pal.border),
        );
    }
    if let Some(d) = &l.detail {
        let c = pos2(r.rect.left() + 4.0, r.rect.top() + 8.5);
        let pts = if open {
            vec![
                c + vec2(-3.5, -2.0),
                c + vec2(3.5, -2.0),
                c + vec2(0.0, 2.5),
            ]
        } else {
            vec![
                c + vec2(-2.0, -3.5),
                c + vec2(2.5, 0.0),
                c + vec2(-2.0, 3.5),
            ]
        };
        let col = if r.hovered() { pal.muted } else { pal.faint };
        ui.painter()
            .add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        let mut navigated = None;
        if r.clicked() {
            let hit_chevron = r
                .interact_pointer_pos()
                .is_some_and(|p| p.x < r.rect.left() + 14.0 && p.y <= r.rect.top() + 18.0);
            if l.target.is_some() && !hit_chevron {
                navigated = l.target;
            } else {
                ui.data_mut(|m| m.insert_temp(id, !open));
            }
        }
        if open {
            let lines: Vec<&str> = d.lines().collect();
            ui.add_space(2.0);
            super::markdown::code_block(ui, &lines, pal);
            ui.horizontal(|ui| {
                if text_link(ui, "Copy output", pal.muted, pal.text).clicked() {
                    ui.ctx().copy_text(d.clone());
                }
            });
            ui.add_space(4.0);
        }
        return navigated;
    }
    r.clicked().then_some(l.target).flatten()
}

/// One half of the centered `Review | Turn` segmented tab switcher.
fn segmented_tab(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    badge: Option<&str>,
    dot: Option<Color32>,
    active: bool,
    pal: &Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if active {
            if pal.is_light { pal.surface } else { pal.hover }
        } else if resp.hovered() {
            pal.subtle
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 5, fill);
        let fg = if active || resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        let label_font = if active {
            sans_medium(12.0)
        } else {
            FontId::proportional(12.0)
        };
        let g_label = ui
            .painter()
            .layout_no_wrap(label.to_owned(), label_font, fg);
        let g_badge = badge.map(|b| {
            ui.painter()
                .layout_no_wrap(b.to_owned(), mono_light(10.5), pal.faint)
        });
        let extra = match (&g_badge, dot) {
            (Some(gb), _) => gb.size().x + 6.0,
            (None, Some(_)) => 12.0,
            (None, None) => 0.0,
        };
        let total_w = g_label.size().x + extra;
        let x0 = rect.center().x - total_w / 2.0;
        let ly = rect.center().y - g_label.size().y / 2.0;
        ui.painter().galley(pos2(x0, ly), g_label.clone(), fg);
        if let Some(gb) = g_badge {
            let by = rect.center().y - gb.size().y / 2.0;
            ui.painter()
                .galley(pos2(x0 + g_label.size().x + 6.0, by), gb, pal.faint);
        } else if let Some(dc) = dot {
            ui.painter()
                .circle_filled(pos2(x0 + g_label.size().x + 8.0, rect.center().y), 3.0, dc);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Section divider header inside the file rail with title, horizontal rule, and count.
fn rail_section_header(
    ui: &mut egui::Ui,
    title: &str,
    count: &str,
    accent: Color32,
    pal: &Palette,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter().with_clip_rect(rect);
    let label_galley = p.layout_no_wrap(title.to_owned(), sans_semibold(10.0), accent);
    let count_galley = p.layout_no_wrap(count.to_owned(), sans_light(10.0), pal.faint);
    let lx = rect.left() + 6.0;
    let ly = rect.center().y - label_galley.size().y / 2.0;
    let cx = (rect.right() - count_galley.size().x - 6.0).max(lx + label_galley.size().x + 8.0);
    let cy = rect.center().y - count_galley.size().y / 2.0;
    let rule_x0 = lx + label_galley.size().x + 8.0;
    let rule_x1 = cx - 8.0;
    p.galley(pos2(lx, ly), label_galley, accent);
    if rule_x1 > rule_x0 + 4.0 {
        p.line_segment(
            [
                pos2(rule_x0, rect.center().y),
                pos2(rule_x1, rect.center().y),
            ],
            Stroke::new(1.0, pal.border_soft),
        );
    }
    p.galley(pos2(cx, cy), count_galley, pal.faint);
}

/// Full-width subtle action button at the bottom of the file rail.
fn rail_action_button(
    ui: &mut egui::Ui,
    label: &str,
    right: &str,
    enabled: bool,
    bordered: bool,
    pal: &Palette,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), sense);
    if ui.is_rect_visible(rect) {
        let fill = if !enabled {
            Color32::TRANSPARENT
        } else if resp.hovered() {
            pal.hover
        } else if bordered {
            Color32::TRANSPARENT
        } else {
            pal.subtle
        };
        let stroke = if bordered {
            Stroke::new(1.0, pal.border)
        } else {
            Stroke::NONE
        };
        ui.painter()
            .rect(rect, 6, fill, stroke, egui::StrokeKind::Inside);
        let fg = if !enabled {
            pal.faint
        } else if resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        let gl = ui
            .painter()
            .layout_no_wrap(label.to_owned(), FontId::proportional(11.5), fg);
        let gr = ui
            .painter()
            .layout_no_wrap(right.to_owned(), mono_light(11.0), pal.faint);
        ui.painter().galley(
            pos2(rect.left() + 10.0, rect.center().y - gl.size().y / 2.0),
            gl,
            fg,
        );
        ui.painter().galley(
            pos2(
                rect.right() - 10.0 - gr.size().x,
                rect.center().y - gr.size().y / 2.0,
            ),
            gr,
            pal.faint,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Quiet 2-line file rail row: name + pips/risk on top; dir/generated + line stats below.
/// `insight` gives the risk icon and whether the file is noise.
fn file_row(
    p: &egui::Painter,
    rect: Rect,
    f: &FileDiff,
    (selected, hovered): (bool, bool),
    insight: Option<&crate::risk::Insight>,
    pal: &Palette,
) {
    let risk = insight.and_then(|i| i.max());
    let noise = insight.is_some_and(|i| i.noise);
    if selected {
        p.rect_filled(rect, 6, pal.surface);
        p.rect_stroke(
            rect,
            6,
            Stroke::new(1.0, pal.border_soft),
            egui::StrokeKind::Inside,
        );
    } else if hovered {
        p.rect_filled(rect, 6, pal.subtle);
    }

    let pad_x = 10.0;
    let right = rect.right() - pad_x;
    let row1_y = rect.top() + 13.0;
    let row2_y = rect.top() + 30.0;

    // Row 1 right: decision pips + optional risk icon
    let mut pips_w = paint_pips(p, f, right, row1_y, pal);
    if let Some(s) = risk {
        let c = pos2(right - pips_w - 8.0, row1_y);
        icons::paint(p, c, Icon::Warning, pal.severity_color(s));
        pips_w += 18.0;
    }

    // Row 1 left: filename
    let (dir, name) = split_path(&f.path);
    let (name_col, name_font) = if noise {
        (pal.faint, sans_light(12.5))
    } else if selected {
        (pal.text, sans_medium(12.5))
    } else {
        (pal.muted, FontId::proportional(12.5))
    };
    let name_room = right - pips_w - 6.0 - (rect.left() + pad_x);
    let name = fit_end(name, name_room, text_width(p, name_font.clone()));
    let g_name = p.layout_no_wrap(name, name_font, name_col);
    p.galley(
        pos2(rect.left() + pad_x, row1_y - g_name.size().y / 2.0),
        g_name,
        name_col,
    );

    // Row 2 right: compact +added -removed
    let stats = f.line_stats();
    let mut stats_job = LayoutJob::default();
    let mono_fmt = |c: Color32| TextFormat {
        font_id: mono_light(10.5),
        color: c,
        ..Default::default()
    };
    if stats.added > 0 {
        stats_job.append(&format!("+{}", stats.added), 0.0, mono_fmt(pal.faint));
    }
    if stats.removed > 0 {
        let gap = if stats.added > 0 { 4.0 } else { 0.0 };
        stats_job.append(&format!("−{}", stats.removed), gap, mono_fmt(pal.faint));
    }
    let g_stats = p.layout_job(stats_job);
    let stats_w = g_stats.size().x;
    p.galley(
        pos2(right - stats_w, row2_y - g_stats.size().y / 2.0),
        g_stats,
        pal.faint,
    );

    // Row 2 left: directory or "generated"
    let sub = if noise {
        "generated"
    } else if dir.is_empty() {
        "./"
    } else {
        dir.trim_end_matches('/')
    };
    let sub_room = right - stats_w - 6.0 - (rect.left() + pad_x);
    let sub = fit_start(sub, sub_room, text_width(p, mono_light(10.5)));
    let g_sub = p.layout_no_wrap(sub, mono_light(10.5), pal.faint);
    p.galley(
        pos2(rect.left() + pad_x, row2_y - g_sub.size().y / 2.0),
        g_sub,
        pal.faint,
    );
}

/// Compact single-line file row indented under its parent directory in tree mode.
fn tree_file_row(
    p: &egui::Painter,
    rect: Rect,
    f: &FileDiff,
    depth: usize,
    (selected, hovered): (bool, bool),
    insight: Option<&crate::risk::Insight>,
    pal: &Palette,
) {
    let risk = insight.and_then(|i| i.max());
    let noise = insight.is_some_and(|i| i.noise);
    if selected {
        p.rect_filled(rect, 5, pal.surface);
        p.rect_stroke(
            rect,
            5,
            Stroke::new(1.0, pal.border_soft),
            egui::StrokeKind::Inside,
        );
    } else if hovered {
        p.rect_filled(rect, 5, pal.subtle);
    }

    let left_x = rect.left() + 8.0 + (depth as f32) * 12.0;
    let right = rect.right() - 8.0;
    let cy = rect.center().y;

    let mut pips_w = paint_pips(p, f, right, cy, pal);
    if let Some(s) = risk {
        let c = pos2(right - pips_w - 8.0, cy);
        icons::paint(p, c, Icon::Warning, pal.severity_color(s));
        pips_w += 18.0;
    }

    let (_, name) = split_path(&f.path);
    let (name_col, name_font) = if noise {
        (pal.faint, sans_light(12.0))
    } else if selected {
        (pal.text, sans_medium(12.0))
    } else {
        (pal.muted, FontId::proportional(12.0))
    };
    let name_room = (right - pips_w - 6.0 - left_x).max(16.0);
    let name = fit_end(name, name_room, text_width(p, name_font.clone()));
    let g_name = p.layout_no_wrap(name, name_font, name_col);
    p.galley(pos2(left_x, cy - g_name.size().y / 2.0), g_name, name_col);
}

/// One pip per hunk in its decision's color, or "decided/total" when > 8.
fn paint_pips(p: &egui::Painter, f: &FileDiff, right: f32, y: f32, pal: &Palette) -> f32 {
    let n = f.hunks.len();
    if n <= 8 {
        let pips_w = n as f32 * 8.0;
        for (i, h) in f.hunks.iter().enumerate() {
            let c = pos2(right - pips_w + 3.5 + i as f32 * 8.0, y);
            let col = match h.decision {
                Decision::Pending => pal.border,
                d => pal.decision_color(d),
            };
            p.circle_filled(c, 3.0, col);
        }
        pips_w
    } else {
        let decided = f
            .hunks
            .iter()
            .filter(|h| h.decision != Decision::Pending)
            .count();
        let g = p.layout_no_wrap(format!("{decided}/{n}"), FontId::monospace(10.5), pal.muted);
        let pips_w = g.size().x.max(36.0);
        p.galley(pos2(right - g.size().x, y - g.size().y / 2.0), g, pal.muted);
        pips_w
    }
}

/// One full-width icon button inside the slim far-left activity bar, with a 2px
/// left active indicator bar and an optional compact bottom-right count badge.
fn activity_bar_button(
    ui: &mut egui::Ui,
    icon: Icon,
    active: bool,
    badge: Option<(&str, Color32)>,
    tip: &str,
    pal: &Palette,
) -> egui::Response {
    let w = ui.available_width().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let pill_rect = rect.shrink2(vec2(5.0, 2.0));
        if resp.hovered() {
            p.rect_filled(pill_rect, 6.0, pal.hover);
        }
        if active {
            let bar = Rect::from_min_max(
                pos2(rect.left(), rect.top() + 7.0),
                pos2(rect.left() + 2.5, rect.bottom() - 7.0),
            );
            p.rect_filled(bar, 1.2, pal.text);
        }
        let icon_col = if active || resp.hovered() {
            pal.text
        } else {
            pal.faint
        };
        icons::paint(p, rect.center(), icon, icon_col);

        if let Some((text, bg)) = badge {
            let font = mono_medium(9.0);
            let galley = p.layout_no_wrap(text.to_owned(), font, Color32::WHITE);
            let bw = (galley.size().x + 7.0).max(14.5);
            let bh = 14.0;
            let br = Rect::from_min_size(
                pos2(rect.right() - bw - 4.0, rect.bottom() - bh - 3.0),
                vec2(bw, bh),
            );
            p.rect_filled(br, bh / 2.0, bg);
            p.galley(
                pos2(
                    br.center().x - galley.size().x / 2.0,
                    br.center().y - galley.size().y / 2.0,
                ),
                galley,
                Color32::WHITE,
            );
        }
    }
    resp
}

#[derive(Debug, PartialEq, Eq)]
enum InboxCardAction {
    None,
    Pick,
    Remove,
}

fn inbox_card(
    ui: &mut egui::Ui,
    item: &crate::inbox::InboxItem,
    selected: bool,
    pal: &Palette,
) -> (InboxCardAction, Rect, Rect) {
    let fill = if selected { pal.hover } else { pal.surface };
    let border = if selected { pal.faint } else { pal.border };
    let mut remove = false;
    let mut close_rect = Rect::NOTHING;

    // Register the card's click sense on a parent scope before the inner close
    // button; calling `.interact(Sense::click())` on `Frame::show`'s response
    // registers on top of children and steals clicks from the X button.
    let resp = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt(("inbox_card", &item.id))
                .sense(Sense::click()),
            |ui| {
                egui::Frame::new()
                    .fill(fill)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(9, 7))
                    .show(ui, |ui| {
                        ui.set_width((ui.available_width() - 2.0).max(0.0));
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let dot_col = if item.waiting_hook {
                                pal.green
                            } else if item.high_flags > 0 {
                                pal.red
                            } else {
                                pal.faint
                            };
                            let (dot_r, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.2, dot_col);
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let (xr, xresp) =
                                    ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                                close_rect = xr;
                                let xresp = xresp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text("Remove session from inbox");
                                if ui.is_rect_visible(xr) {
                                    if xresp.hovered() {
                                        ui.painter().rect_filled(xr, 3.0, pal.red_bg);
                                    }
                                    let col = if xresp.hovered() { pal.red } else { pal.faint };
                                    icons::paint(ui.painter(), xr.center(), Icon::Close, col);
                                }
                                if xresp.clicked() {
                                    remove = true;
                                }
                                ui.label(
                                    RichText::new(item.age_label())
                                        .font(mono_light(10.5))
                                        .color(pal.faint),
                                );
                                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&item.repo_name)
                                                .font(sans_semibold(12.0))
                                                .color(pal.text),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                        ui.add(
                            egui::Label::new(
                                RichText::new(&item.summary)
                                    .font(FontId::proportional(11.5))
                                    .color(pal.muted),
                            )
                            .truncate(),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new(&item.agent)
                                    .font(mono_light(10.5))
                                    .color(pal.blue),
                            );
                            let h_label = if item.pending_hunks == 1 {
                                "1 hunk".to_owned()
                            } else {
                                format!("{} hunks", item.pending_hunks)
                            };
                            ui.label(
                                RichText::new(h_label)
                                    .font(mono_light(10.5))
                                    .color(pal.faint),
                            );
                            if item.high_flags > 0 {
                                ui.label(
                                    RichText::new(format!("{} high", item.high_flags))
                                        .font(mono_medium(10.5))
                                        .color(pal.red),
                                );
                            }
                            if item.waiting_hook {
                                ui.label(
                                    RichText::new("live")
                                        .font(mono_medium(10.5))
                                        .color(pal.green),
                                );
                            }
                        });
                    });
            },
        )
        .response
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.context_menu(|ui| {
        if ui.button("Remove from inbox").clicked() {
            remove = true;
            ui.close();
        }
    });
    let action = if remove {
        InboxCardAction::Remove
    } else if resp.clicked() && !selected {
        InboxCardAction::Pick
    } else {
        InboxCardAction::None
    };
    (action, resp.rect, close_rect)
}

/// Collapsible section header inside the Git sidebar pane. Returns whether the
/// section is currently expanded (`*open`).
fn git_section_header(
    ui: &mut egui::Ui,
    title: &str,
    count: usize,
    open: &mut bool,
    pal: &Palette,
) -> bool {
    let arrow = if *open { "▾" } else { "▸" };
    let resp = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt(("git_section_header", title))
                .sense(Sense::click()),
            |ui| {
                ui.style_mut().interaction.selectable_labels = false;
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(count.to_string())
                                .font(mono_light(10.0))
                                .color(pal.faint),
                        );
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{arrow} {title}"))
                                        .font(sans_semibold(10.0))
                                        .color(pal.faint),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
            },
        )
        .response
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *open = !*open;
    }
    *open
}

/// Clickable commit card inside the Git sidebar pane.
fn git_commit_row(
    ui: &mut egui::Ui,
    section: &str,
    c: &crate::git_history::CommitEntry,
    active: bool,
    pal: &Palette,
) -> egui::Response {
    let w = ui.available_width();
    let (bg, border) = if active {
        (pal.surface, pal.blue)
    } else {
        (Color32::TRANSPARENT, Color32::TRANSPARENT)
    };
    let resp = egui::Frame::new()
        .fill(bg)
        .corner_radius(6.0)
        .stroke(Stroke::new(1.0, border))
        .inner_margin(egui::Margin::symmetric(7, 5))
        .show(ui, |ui| {
            // Subtract inner margin (14) + stroke (2) so the frame never exceeds `w`
            // and never causes the resizable sidebar panel to creep wider.
            let inner_w = (w - 16.0).max(60.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 2.0;
            let subj_font = sans_medium(11.5);
            let fit = fit_end(
                &c.subject,
                inner_w,
                text_width(ui.painter(), subj_font.clone()),
            );
            ui.label(RichText::new(fit).font(subj_font).color(pal.text));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(
                    RichText::new(&c.short_hash)
                        .font(mono_light(10.0))
                        .color(pal.blue),
                );
                let meta = format!("{} · {}", c.author, c.relative_date);
                let meta_font = sans_light(10.0);
                let meta_fit = fit_end(
                    &meta,
                    (inner_w - 62.0).max(24.0),
                    text_width(ui.painter(), meta_font.clone()),
                );
                ui.label(RichText::new(meta_fit).font(meta_font).color(pal.faint));
            });
        })
        .response;
    let resp = ui
        .interact(
            resp.rect,
            ui.scope_id().with(("git_commit", section, &c.hash)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{} — {}\n{} · {}\nClick to inspect commit diff",
            c.short_hash, c.subject, c.author, c.relative_date
        ));
    if resp.hovered() && !active {
        ui.painter().rect_stroke(
            resp.rect,
            6.0,
            Stroke::new(1.0, pal.border),
            egui::StrokeKind::Inside,
        );
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::InboxItem;
    use std::path::PathBuf;

    fn sample_item() -> InboxItem {
        InboxItem {
            id: "sess-1".into(),
            short_id: "sess-1".into(),
            repo_name: "approbo-shim-test".into(),
            repo_root: PathBuf::from("/tmp/approbo-shim-test"),
            repos: vec![PathBuf::from("/tmp/approbo-shim-test")],
            agent: "antigravity".into(),
            summary: "1.".into(),
            files: 1,
            pending_hunks: 1,
            high_flags: 0,
            waiting_hook: false,
            updated_at: 0,
        }
    }

    fn run_card(
        ctx: &egui::Context,
        input: egui::RawInput,
        item: &InboxItem,
        selected: bool,
    ) -> (InboxCardAction, Rect, Rect) {
        let pal = Palette::STONE_LIGHT;
        let mut out = (InboxCardAction::None, Rect::NOTHING, Rect::NOTHING);
        let mut full = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(240.0);
                out = inbox_card(ui, item, selected, &pal);
            });
        });
        full.textures_delta.clear();
        out
    }

    fn click_at(
        ctx: &egui::Context,
        pos: egui::Pos2,
        item: &InboxItem,
        selected: bool,
    ) -> InboxCardAction {
        let mut press = egui::RawInput::default();
        press.events.push(egui::Event::PointerMoved(pos));
        press.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = run_card(ctx, press, item, selected);

        let mut release = egui::RawInput::default();
        release.events.push(egui::Event::PointerMoved(pos));
        release.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        run_card(ctx, release, item, selected).0
    }

    #[test]
    fn inbox_card_close_button_removes_session() {
        let ctx = egui::Context::default();
        let item = sample_item();
        // Warm up layout so egui knows the card and close-button rects.
        let (_, _, close_rect) = run_card(&ctx, egui::RawInput::default(), &item, true);
        assert!(
            close_rect.is_positive(),
            "close button rect should be laid out"
        );

        let action = click_at(&ctx, close_rect.center(), &item, true);
        assert_eq!(action, InboxCardAction::Remove);
    }

    #[test]
    fn inbox_card_body_picks_unselected_session() {
        let ctx = egui::Context::default();
        let item = sample_item();
        let (_, card_rect, _) = run_card(&ctx, egui::RawInput::default(), &item, false);
        assert!(card_rect.is_positive(), "card rect should be laid out");

        let body_pos = pos2(card_rect.left() + 20.0, card_rect.bottom() - 10.0);
        let action = click_at(&ctx, body_pos, &item, false);
        assert_eq!(action, InboxCardAction::Pick);
    }

    #[test]
    fn turn_line_with_target_and_detail_navigates_on_text_click() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let line = brief::Line {
            text: "Step 1: update auth".into(),
            meta: None,
            tone: brief::Tone::Text,
            target: Some(brief::Target::Hunk(0, 1)),
            detail: Some("Explains why auth changed".into()),
            open: true,
            minor: false,
        };
        let mut row_rect = Rect::NOTHING;
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let top = ui.cursor().min;
                let _ = turn_line(ui, (0, 0), &line, &pal);
                row_rect = Rect::from_min_size(top, vec2(200.0, 18.0));
            });
        });
        out1.textures_delta.clear();

        // Click on the text area (x > left + 14.0): must navigate to Target::Hunk(0, 1).
        let text_pos = pos2(row_rect.left() + 50.0, row_rect.top() + 8.0);
        let mut press = egui::RawInput::default();
        press.events.push(egui::Event::PointerMoved(text_pos));
        press.events.push(egui::Event::PointerButton {
            pos: text_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out2 = ctx.run_ui(press, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = turn_line(ui, (0, 0), &line, &pal);
            });
        });
        out2.textures_delta.clear();

        let mut release = egui::RawInput::default();
        release.events.push(egui::Event::PointerMoved(text_pos));
        release.events.push(egui::Event::PointerButton {
            pos: text_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut navigated = None;
        let mut out3 = ctx.run_ui(release, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                navigated = turn_line(ui, (0, 0), &line, &pal);
            });
        });
        out3.textures_delta.clear();
        assert_eq!(navigated, Some(brief::Target::Hunk(0, 1)));
    }

    #[test]
    fn git_panel_multi_repo_switcher_works_when_snapshot_is_none_and_clears_stale_snapshot() {
        let dir = crate::testutil::repo("gui-git-switch");
        let repo_a = dir.to_path_buf().join("a");
        let repo_b = dir.to_path_buf().join("b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        let mut app = App::new_test(
            repo_a.clone(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        app.sidebar = Some(SidebarPane::Git);
        app.inbox = Some(crate::inbox::Inbox::for_test(
            vec![crate::inbox::InboxItem {
                id: "s1".into(),
                short_id: "s1".into(),
                repo_root: repo_a.clone(),
                repo_name: "a".into(),
                repos: vec![repo_a.clone(), repo_b.clone()],
                agent: String::new(),
                summary: String::new(),
                files: 0,
                pending_hunks: 0,
                high_flags: 0,
                waiting_hook: false,
                updated_at: 0,
            }],
            Some("s1".into()),
        ));
        app.git_panel.selected_repo = Some(repo_a.clone());
        app.git_panel.snapshot = None;

        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        // Frame 1: find repo_b toggle button rect while snapshot is None.
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.git_panel(ui, &pal);
            });
        });
        out1.textures_delta.clear();
        let mut b_pos = egui::Pos2::ZERO;
        fn find_b(s: &egui::Shape, pos: &mut egui::Pos2) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == "b" => {
                    *pos = t.visual_bounding_rect().center();
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        find_b(x, pos);
                    }
                }
                _ => {}
            }
        }
        for cs in &out1.shapes {
            find_b(&cs.shape, &mut b_pos);
        }
        assert_ne!(b_pos, egui::Pos2::ZERO);

        // Give git_panel a stale snapshot for repo_a, then click repo_b; must switch & clear snapshot.
        app.git_panel.snapshot = Some(crate::git_history::RepoSnapshot {
            repo_root: repo_a.clone(),
            repo_name: "a".into(),
            branch: "main".into(),
            head_short: "1234".into(),
            base_ref: None,
            branch_commits: vec![],
            recent_commits: vec![],
            file_path: None,
            file_commits: vec![],
            branches: vec![],
            worktrees: vec![],
        });
        for pressed in [true, false] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(b_pos));
            raw.events.push(egui::Event::PointerButton {
                pos: b_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    app.git_panel(ui, &pal);
                });
            });
            out.textures_delta.clear();
        }
        assert_eq!(app.git_panel.selected_repo.as_ref(), Some(&repo_b));
        assert!(
            app.git_panel.snapshot.is_none(),
            "switching repos must clear stale snapshot"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_inbox_refresh_promotes_mode_and_reloads_when_active_session_changes() {
        let dir = crate::testutil::repo("gui-inbox-refresh");
        let item_before = crate::inbox::InboxItem {
            id: "sess-refresh".into(),
            short_id: "sess".into(),
            repo_root: dir.to_path_buf(),
            repo_name: "tmp".into(),
            repos: vec![dir.to_path_buf()],
            agent: "claude".into(),
            summary: "s".into(),
            files: 1,
            pending_hunks: 1,
            high_flags: 0,
            waiting_hook: false,
            updated_at: 10,
        };
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        app.mode = Mode::Session;
        app.inbox = Some(crate::inbox::Inbox::for_test(
            vec![item_before],
            Some("sess-refresh".into()),
        ));
        if let Some(inbox) = app.inbox.as_mut() {
            let mut after = inbox.items[0].clone();
            after.waiting_hook = true;
            after.updated_at = 20;
            app.suggest_edit = Some(super::super::SuggestEditState {
                target: crate::review::SuggestTarget {
                    fi: 0,
                    hi: 0,
                    range: None,
                    original: String::new(),
                    prefill: String::new(),
                    existing: None,
                },
                buffer: String::new(),
            });
            inbox.items[0] = after;
        }
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut refresh_pos = egui::Pos2::ZERO;
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.inbox_panel(ui, &pal);
            });
        });
        out1.textures_delta.clear();
        fn find_refresh(s: &egui::Shape, pos: &mut egui::Pos2) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == "Refresh" => {
                    *pos = t.visual_bounding_rect().center();
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        find_refresh(x, pos);
                    }
                }
                _ => {}
            }
        }
        for cs in &out1.shapes {
            find_refresh(&cs.shape, &mut refresh_pos);
        }
        assert_ne!(refresh_pos, egui::Pos2::ZERO);
        for pressed in [true, false] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(refresh_pos));
            raw.events.push(egui::Event::PointerButton {
                pos: refresh_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    app.inbox_panel(ui, &pal);
                });
            });
            out.textures_delta.clear();
        }
        let prev = Some((1, 0, false, 10));
        let next = Some((1, 0, true, 20));
        app.handle_inbox_active_transition(&ctx, prev, next);
        assert!(matches!(app.mode, Mode::Hook));
        assert!(app.pending_inbox_reload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_card_truncates_long_repo_name_and_keeps_close_button_inside() {
        let ctx = egui::Context::default();
        let mut item = sample_item();
        item.repo_name = "very-long-repository-directory-name-that-would-overflow".into();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(220.0, 200.0))),
            ..Default::default()
        };
        let (_, card_rect, close_rect) = run_card(&ctx, raw, &item, false);
        assert!(
            close_rect.right() <= card_rect.right(),
            "close button ({close_rect:?}) must stay inside card ({card_rect:?})"
        );
    }

    #[test]
    fn rules_col_keeps_stable_text_edit_state_when_earlier_rule_is_removed() {
        let dir = crate::testutil::repo("gui-rules-id");
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        app.r.rules = vec!["first rule".into(), "second rule".into()];
        app.focus.rule = Some(1);

        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.rules_col(ui, "CLAUDE.md", &pal);
            });
        });
        out1.textures_delta.clear();
        let second_id = app.rule_ids.id(1);
        assert!(ctx.memory(|m| m.has_focus(second_id)));

        app.r.remove_rule(0);
        app.rule_ids.remove(0);
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.rules_col(ui, "CLAUDE.md", &pal);
            });
        });
        out2.textures_delta.clear();
        assert!(
            ctx.memory(|m| m.has_focus(second_id)),
            "removing rule 0 must preserve rule 1's TextEditState/focus"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn branches_row_reserves_track_width_and_paint_pips_measures_100_plus_hunks() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let hunks = (0..120)
            .map(|i| crate::diff::Hunk {
                old: 0..0,
                new: 0..0,
                ctx_old: 0..0,
                ctx_new: 0..0,
                header: "@@ -1 +1 @@".into(),
                lines: vec![],
                decision: if i < 100 {
                    crate::diff::Decision::Approve
                } else {
                    crate::diff::Decision::Pending
                },
                note: String::new(),
                comments: vec![],
                suggestions: vec![],
                mechanical: None,
            })
            .collect();
        let f = crate::diff::FileDiff {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            binary: false,
            new_exists: true,
            old_bytes: vec![],
            new_bytes: vec![],
            old: vec![],
            new: vec![],
            hunks,
            hl: None,
            file_mode: None,
            note: String::new(),
            split_ops: Vec::new(),
        };
        let mut pips_w = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            pips_w = paint_pips(ui.painter(), &f, 200.0, 20.0, &pal);
        });
        out.textures_delta.clear();
        assert!(
            pips_w > 36.0,
            "paint_pips for 120 hunks must exceed hardcoded 36px, got {pips_w}"
        );

        let b = crate::git_history::BranchEntry {
            name: "feature/very-long-branch-name-that-needs-truncation".into(),
            current: false,
            upstream: Some("origin/main".into()),
            track: "origin/main".into(),
        };
        let mut out_b = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(210.0, 100.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_max_width(190.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let font = mono_light(11.0);
                        let track_w = text_width(ui.painter(), mono_light(10.0))(&b.track) + 5.0;
                        let fit = fit_end(
                            &b.name,
                            (ui.available_width() - track_w - 8.0).max(40.0),
                            text_width(ui.painter(), font.clone()),
                        );
                        ui.label(RichText::new(fit).font(font).color(pal.muted));
                        ui.label(
                            RichText::new(&b.track)
                                .font(mono_light(10.0))
                                .color(pal.faint),
                        );
                    });
                });
            },
        );
        out_b.textures_delta.clear();
        let mut saw_track = false;
        fn find_track(s: &egui::Shape, saw: &mut bool) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == "origin/main" => {
                    *saw = true;
                    assert!(
                        t.visual_bounding_rect().right() <= 210.0,
                        "track pushed off row: {:?}",
                        t.visual_bounding_rect()
                    );
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        find_track(x, saw);
                    }
                }
                _ => {}
            }
        }
        for cs in &out_b.shapes {
            find_track(&cs.shape, &mut saw_track);
        }
        assert!(saw_track);
    }

    #[test]
    fn clicking_file_row_sets_scroll_to_sel_same_frame() {
        let dir = crate::testutil::repo("gui-file-click-scroll");
        std::fs::write(dir.join("a.rs"), "a\n").unwrap();
        std::fs::write(dir.join("b.rs"), "b\n").unwrap();
        crate::testutil::git(&dir, &["add", "a.rs", "b.rs"]);
        crate::testutil::git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.rs"), "a2\n").unwrap();
        std::fs::write(dir.join("b.rs"), "b2\n").unwrap();
        let files = crate::diff::load(&dir, &crate::git::Source::Worktree, None).unwrap();
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(files, false, crate::git::Source::Worktree),
        );
        app.r.select_file(0);
        app.focus.scroll_to_sel = false;
        app.tab = Tab::Turn;

        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.file_list(ui, &pal);
            });
        });
        out1.textures_delta.clear();
        let mut file_pos = egui::Pos2::ZERO;
        fn find_file(s: &egui::Shape, pos: &mut egui::Pos2) {
            match s {
                egui::Shape::Text(t) if t.galley.text().contains("b.rs") => {
                    *pos = t.visual_bounding_rect().center();
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        find_file(x, pos);
                    }
                }
                _ => {}
            }
        }
        for cs in &out1.shapes {
            find_file(&cs.shape, &mut file_pos);
        }
        assert_ne!(file_pos, egui::Pos2::ZERO);

        for pressed in [true, false] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(file_pos));
            raw.events.push(egui::Event::PointerButton {
                pos: file_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    app.file_list(ui, &pal);
                });
            });
            out.textures_delta.clear();
        }
        assert!(app.focus.scroll_to_sel);
        assert!(matches!(app.tab, Tab::Review));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turn_line_wrapped_second_line_left_click_navigates_instead_of_toggling_chevron() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let line = brief::Line {
            text: "Very long wrapped turn line description that wraps onto multiple visual lines for sure".into(),
            meta: None,
            tone: brief::Tone::Text,
            target: Some(brief::Target::Hunk(0, 2)),
            detail: Some("detail".into()),
            open: false,
            minor: false,
        };
        let mut row_rect = Rect::NOTHING;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 200.0))),
            ..Default::default()
        };
        let mut out1 = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(180.0);
                let before = ui.cursor().min;
                let _ = turn_line(ui, (1, 0), &line, &pal);
                row_rect = Rect::from_min_max(before, pos2(before.x + 180.0, ui.cursor().top()));
            });
        });
        out1.textures_delta.clear();
        assert!(
            row_rect.height() > 26.0,
            "expected wrapped multi-line turn_line"
        );

        let click_pos = pos2(row_rect.left() + 4.0, row_rect.bottom() - 6.0);
        let mut navigated = None;
        for pressed in [true, false] {
            let mut r = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 200.0))),
                ..Default::default()
            };
            r.events.push(egui::Event::PointerMoved(click_pos));
            r.events.push(egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(r, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_max_width(180.0);
                    navigated = turn_line(ui, (1, 0), &line, &pal);
                });
            });
            out.textures_delta.clear();
        }
        assert_eq!(navigated, Some(brief::Target::Hunk(0, 2)));
    }

    #[test]
    fn git_section_header_returns_open_state_and_toggles_across_full_row() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut open = false;
        let mut returned = true;
        let mut out1 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(220.0, 100.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_max_width(200.0);
                    returned = git_section_header(
                        ui,
                        "File history · very_long_filename_here.rs",
                        42,
                        &mut open,
                        &pal,
                    );
                });
            },
        );
        out1.textures_delta.clear();
        assert!(!returned, "git_section_header must return *open (false)");

        let mut right_pos = egui::Pos2::ZERO;
        fn find_count(s: &egui::Shape, pos: &mut egui::Pos2) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == "42" => {
                    *pos = t.visual_bounding_rect().center();
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        find_count(x, pos);
                    }
                }
                _ => {}
            }
        }
        for cs in &out1.shapes {
            find_count(&cs.shape, &mut right_pos);
        }
        assert_ne!(right_pos, egui::Pos2::ZERO);
        for pressed in [true, false] {
            let mut r = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(220.0, 100.0))),
                ..Default::default()
            };
            r.events.push(egui::Event::PointerMoved(right_pos));
            r.events.push(egui::Event::PointerButton {
                pos: right_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(r, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_max_width(200.0);
                    returned = git_section_header(
                        ui,
                        "File history · very_long_filename_here.rs",
                        42,
                        &mut open,
                        &pal,
                    );
                });
            });
            out.textures_delta.clear();
        }
        assert!(open);
        assert!(returned);
    }
}
