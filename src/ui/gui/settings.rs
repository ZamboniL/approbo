// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings modal (`Ctrl+,` / `,` or the top-bar gear icon): a two-pane
//! floating modal with sidebar navigation, live search, visual layout/theme
//! cards, grouped setting rows, and automatic in-place saving to `config.toml`.

use super::icons::{self, Icon};
use super::theme::{Palette, ThemePref, mono_light, mono_medium, sans_medium, sans_semibold, tint};
use super::widgets::{primary_button, text_link};
use super::{App, UpdatePhase};
use crate::settings::{self, Settings};
use crate::ui::REG;
use crate::ui::keys::{ACTIONS, Action, Binding, Command, Keymap, PALETTE, Where, action_named};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Key, Rect, RichText, Sense, Stroke, TextFormat,
    pos2, text::LayoutJob, vec2,
};
use std::collections::HashMap;

/// Sidebar sections of the Settings modal.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Section {
    General,
    Appearance,
    Review,
    ChecksAndReasons,
    Languages,
    Shortcuts,
}

impl Section {
    const ALL: &'static [Section] = &[
        Section::General,
        Section::Appearance,
        Section::Review,
        Section::ChecksAndReasons,
        Section::Languages,
        Section::Shortcuts,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Appearance => "Appearance",
            Section::Review => "Review",
            Section::ChecksAndReasons => "Checks & Reasons",
            Section::Languages => "Languages",
            Section::Shortcuts => "Shortcuts",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Section::General => {
                "Configure default diff layout, interface mode, and external tools."
            }
            Section::Appearance => {
                "Choose the window palette, syntax theme, and session view options."
            }
            Section::Review => {
                "Control file ordering, commit prompts, project rules, and noise filters."
            }
            Section::ChecksAndReasons => {
                "Manage automatic review checks and quick-pick feedback reasons."
            }
            Section::Languages => "Map file path globs to syntax highlighting languages.",
            Section::Shortcuts => "Rebind the review's keyboard shortcuts.",
        }
    }
}

/// Which syntax-theme picker dropdown (if any) is currently expanded.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ThemePicker {
    Dark,
    Light,
}

/// Live state for the open Settings modal.
pub(super) struct SettingsModal {
    section: Section,
    search: String,
    /// Last persisted snapshot of `config.toml`, used for minimal diffed writes.
    saved: Settings,
    /// Current draft being edited in the modal.
    draft: Settings,
    /// Space-joined editing buffer for `[ui] terminal` so untouched entries with
    /// spaces in arguments are never mangled.
    terminal_buf: String,
    /// Available syntax themes from the highlight registry.
    themes: Vec<String>,
    /// Which inline syntax-theme picker dropdown is expanded, if any.
    theme_picker: Option<ThemePicker>,
    theme_search: String,
    /// Theme currently hovered in an open picker dropdown, for live preview.
    hovered_theme: Option<(ThemePicker, String)>,
    /// Cached syntax-highlighted preview lines per theme name.
    preview_cache: HashMap<String, Vec<crate::highlight::Line>>,
    /// Inline "add item" buffers for list settings.
    new_noise: String,
    new_check: String,
    new_reason: String,
    new_lang_glob: String,
    new_lang_name: String,
    /// Error from loading or saving `config.toml` (refuses to overwrite broken TOML).
    error: Option<String>,
    /// Short status line shown in the sidebar footer after saving.
    status: Option<String>,
    /// Focus the sidebar search input on the next frame.
    focus_search: bool,
    /// Last draft snapshot whose save failed, so we don't retry disk I/O every frame.
    last_failed: Option<settings::Settings>,
    /// The `[keys]` action waiting for its new key, if any.
    capturing: Option<&'static str>,
}

impl SettingsModal {
    fn open(current_syntax_theme: Option<&str>) -> Self {
        let reg_theme = REG
            .get()
            .map(|r| r.theme_name.as_str())
            .unwrap_or(crate::highlight::DEFAULT_THEME);
        let fallback = current_syntax_theme.unwrap_or(reg_theme);
        let (loaded, error) = settings::load(fallback);
        let mut themes: Vec<String> = REG
            .get()
            .map(|r| r.themes.iter().map(|(name, _)| name.clone()).collect())
            .unwrap_or_else(|| vec![crate::highlight::DEFAULT_THEME.to_owned()]);
        if !themes.iter().any(|t| t == &loaded.syntax_theme) {
            themes.push(loaded.syntax_theme.clone());
        }
        if !themes.iter().any(|t| t == &loaded.light_syntax_theme) {
            themes.push(loaded.light_syntax_theme.clone());
        }
        themes.sort();
        let terminal_buf = loaded.terminal.join(" ");
        Self {
            section: Section::General,
            search: String::new(),
            saved: loaded.clone(),
            draft: loaded,
            terminal_buf,
            themes,
            theme_picker: None,
            theme_search: String::new(),
            hovered_theme: None,
            preview_cache: HashMap::new(),
            new_noise: String::new(),
            new_check: String::new(),
            new_reason: String::new(),
            new_lang_glob: String::new(),
            new_lang_name: String::new(),
            error,
            status: None,
            focus_search: true,
            last_failed: None,
            capturing: None,
        }
    }

    /// Persist any changes in `self.draft` to `config.toml`. Returns `true` if
    /// something was written.
    fn persist(&mut self) -> bool {
        self.persist_with(settings::save)
    }

    fn persist_with(
        &mut self,
        save_fn: impl FnOnce(&settings::Settings, &settings::Settings) -> Result<(), String>,
    ) -> bool {
        if self.draft == self.saved {
            self.last_failed = None;
            return false;
        }
        if self.last_failed.as_ref() == Some(&self.draft) {
            return false;
        }
        match save_fn(&self.saved, &self.draft) {
            Ok(()) => {
                self.saved = self.draft.clone();
                self.last_failed = None;
                self.error = None;
                self.status = Some("Saved to config.toml".into());
                true
            }
            Err(e) => {
                self.last_failed = Some(self.draft.clone());
                self.error = Some(e);
                false
            }
        }
    }
}

/// Live Diff Layout choice from Settings cards.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LayoutChoice {
    Unified,
    Split,
    Auto,
}

/// Immediate side-effects requested by widgets inside the Settings modal.
#[derive(Default)]
struct LiveChanges {
    set_theme: Option<ThemePref>,
    set_syntax_theme: Option<String>,
    set_light_syntax_theme: Option<String>,
    set_layout: Option<LayoutChoice>,
    toggle_wrap: bool,
    toggle_sync_scroll: bool,
    toggle_whitespace: bool,
    toggle_tree: bool,
    open_config_in_editor: bool,
    check_updates: bool,
    install_update: bool,
}

impl App {
    /// Open the Settings modal, closing any other floating overlay.
    pub(super) fn open_settings(&mut self) {
        self.quick_open = None;
        self.cmd_palette = None;
        self.peek.popup = None;
        self.settings = Some(SettingsModal::open(self.syntax_theme_override.as_deref()));
    }

    /// Render the Antigravity-inspired Settings modal when open.
    pub(super) fn settings_overlay(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(mut modal) = self.settings.take() else {
            return;
        };
        let mut close = false;
        let screen = ctx.content_rect();
        modal.capture_key(ctx);

        // Escape closes the theme picker first before the modal consumes it.
        if modal.theme_picker.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            modal.theme_picker = None;
            modal.hovered_theme = None;
        }

        let scrim_alpha = if pal.is_light { 95 } else { 150 };
        let modal_w = (screen.width() - 80.0).clamp(640.0, 920.0);
        let modal_h = (screen.height() - 64.0).clamp(460.0, 680.0);
        let sidebar_w = 216.0_f32.min(modal_w * 0.30);

        let mut changes = LiveChanges::default();
        let cur_theme_pref = self.theme_pref;
        let cur_wrap = self.wrap;
        let cur_sync = self.sync_scroll;
        let cur_ws = self.r.ignore_ws;
        let cur_tree = self.rail.tree;
        let update_phase = self.update.phase.clone();

        let modal_resp = egui::Modal::new(egui::Id::unique("settings_modal"))
            .backdrop_color(Color32::from_black_alpha(scrim_alpha))
            .frame(
                egui::Frame::new()
                    .fill(pal.canvas)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: Color32::from_black_alpha(if pal.is_light { 36 } else { 140 }),
                    }),
            )
            .show(ctx, |ui| {
                let inner_rect = Rect::from_min_size(ui.cursor().min, vec2(modal_w, modal_h));
                ui.allocate_rect(inner_rect, Sense::hover());

                let sidebar_rect =
                    Rect::from_min_size(inner_rect.min, vec2(sidebar_w, inner_rect.height()));
                let content_rect = Rect::from_min_max(
                    pos2(sidebar_rect.right(), inner_rect.top()),
                    inner_rect.max,
                );

                // Paint left sidebar background with matching left rounded corners.
                ui.painter().rect_filled(
                    sidebar_rect,
                    CornerRadius {
                        nw: 12,
                        sw: 12,
                        ne: 0,
                        se: 0,
                    },
                    pal.sidebar,
                );
                ui.painter().vline(
                    sidebar_rect.right(),
                    inner_rect.y_range(),
                    Stroke::new(1.0, pal.border),
                );

                // ── Left Sidebar ──
                let mut side_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sidebar_rect.shrink2(vec2(12.0, 14.0)))
                        .layout(egui::Layout::top_down(Align::Min)),
                );
                draw_sidebar(&mut side_ui, &mut modal, pal, &mut changes);

                // ── Right Content Pane ──
                let mut body_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(content_rect.shrink2(vec2(28.0, 22.0)))
                        .layout(egui::Layout::top_down(Align::Min)),
                );
                if draw_content(
                    &mut body_ui,
                    &mut modal,
                    pal,
                    cur_theme_pref,
                    cur_wrap,
                    cur_sync,
                    cur_ws,
                    cur_tree,
                    &update_phase,
                    &mut changes,
                ) {
                    close = true;
                }
            });

        if modal_resp.should_close() {
            close = true;
        }

        // Persist any changes to config.toml and apply live updates to the open review.
        let saved_now = modal.persist();
        if saved_now {
            self.apply_review_settings(ctx, &modal.draft);
            crate::ui::keys::set_keymap(Keymap::from_entries(&modal.draft.keys).0);
        }
        if let Some(pref) = changes.set_theme {
            self.set_theme_pref(ctx, pref);
        }
        if modal.error.is_none() {
            if let Some(st) = changes.set_syntax_theme {
                self.set_syntax_theme(ctx, st);
            }
            if let Some(lt) = changes.set_light_syntax_theme {
                self.set_light_syntax_theme(ctx, lt);
            }
            if let Some(layout) = changes.set_layout {
                self.apply_layout_choice(layout);
            }
        }
        if changes.toggle_wrap {
            self.wrap = !self.wrap;
        }
        if changes.toggle_sync_scroll {
            self.sync_scroll = !self.sync_scroll;
        }
        if changes.toggle_whitespace {
            self.commit_suggest_edit();
            self.r.toggle_ignore_ws();
            self.expanded_gaps.clear();
            self.search.recompute(&self.r.files);
            super::code::clear_galley_cache(ctx);
        }
        if changes.toggle_tree {
            self.rail.tree = !self.rail.tree;
        }
        if changes.open_config_in_editor {
            let path = settings::config_path();
            self.open_editor_target(crate::nav::EditorTarget { path, line: 1 });
        }
        if changes.check_updates {
            self.update.start_check(ctx);
        }
        if changes.install_update {
            self.update.start_install(ctx);
        }
        if saved_now
            && !modal.draft.update_check
            && matches!(self.update.phase, UpdatePhase::Available(_))
        {
            self.update.show_banner = false;
        }

        if !close {
            self.settings = Some(modal);
        }
    }

    /// Apply a Diff Layout card selection from Settings immediately to the open review.
    fn apply_layout_choice(&mut self, choice: LayoutChoice) {
        match choice {
            LayoutChoice::Unified => {
                if self.r.split {
                    self.r.toggle_split();
                } else {
                    self.r.auto_split = false;
                }
            }
            LayoutChoice::Split => {
                if !self.r.split {
                    self.r.toggle_split();
                } else {
                    self.r.auto_split = false;
                }
            }
            LayoutChoice::Auto => {
                self.r.auto_split = true;
            }
        }
    }

    /// Sync live `ReviewConfig` fields from updated `Settings` into the open review.
    fn apply_review_settings(&mut self, ctx: &egui::Context, s: &Settings) {
        self.r.cfg.risk_order = s.order != "path";
        let alg = crate::config::DiffAlgorithm::parse(&s.diff_algorithm).unwrap_or_default();
        self.r.cfg.diff_algorithm = alg;
        if self.r.set_diff_algorithm(alg) {
            self.expanded_gaps.clear();
            self.search.recompute(&self.r.files);
            super::code::clear_galley_cache(ctx);
        }
        self.r.cfg.rules_file = if s.rules_file.trim().is_empty() {
            "CLAUDE.md".into()
        } else {
            s.rules_file.clone()
        };
        self.r.cfg.commit_when_approved = s.commit_when_approved;
        self.r.cfg.gate = match s.gate.as_str() {
            "high" => crate::config::GateLevel::High,
            "medium" => crate::config::GateLevel::Medium,
            _ => crate::config::GateLevel::Off,
        };
        self.r.cfg.gate_max_bounces = s.gate_max_bounces;
        self.r.cfg.noise_defaults = s.noise_defaults;
        self.r.cfg.noise = s.noise.clone();
        self.r.cfg.checks = s.checks.clone();
        self.r.cfg.reasons = s.reasons.clone();
    }
}

fn draw_sidebar(
    ui: &mut egui::Ui,
    modal: &mut SettingsModal,
    pal: &Palette,
    changes: &mut LiveChanges,
) {
    let full = ui.max_rect();
    let footer_h = 56.0;
    let nav_rect = Rect::from_min_max(full.min, pos2(full.right(), full.bottom() - footer_h));
    let footer_rect = Rect::from_min_max(pos2(full.left(), full.bottom() - footer_h), full.max);

    // Top search + nav list
    let mut nav_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(nav_rect)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    nav_ui.spacing_mut().item_spacing.y = 4.0;

    // Rounded pill search box with leading magnifying glass icon
    egui::Frame::new()
        .fill(pal.subtle)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(&mut nav_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::label(ui, Icon::Search, pal.faint);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut modal.search)
                        .id(egui::Id::unique("settings_search_input"))
                        .frame(egui::Frame::NONE)
                        .hint_text(
                            RichText::new("Search settings")
                                .font(FontId::proportional(12.5))
                                .color(pal.faint),
                        )
                        .desired_width(f32::INFINITY)
                        .font(FontId::proportional(12.5)),
                );
                if std::mem::take(&mut modal.focus_search) {
                    resp.request_focus();
                }
            });
        });

    nav_ui.add_space(10.0);
    nav_ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new("Settings")
                .font(sans_medium(11.0))
                .color(pal.faint),
        );
    });
    nav_ui.add_space(2.0);

    let searching = !modal.search.trim().is_empty();
    for &sec in Section::ALL {
        let active = !searching && modal.section == sec;
        let w = nav_ui.available_width();
        let (rect, resp) = nav_ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if nav_ui.is_rect_visible(rect) {
            let fill = if active {
                pal.hover
            } else if resp.hovered() {
                pal.subtle
            } else {
                Color32::TRANSPARENT
            };
            if fill != Color32::TRANSPARENT {
                nav_ui
                    .painter()
                    .rect_filled(rect, CornerRadius::same(7), fill);
            }
            let (font, col) = if active {
                (sans_medium(13.0), pal.text)
            } else if resp.hovered() {
                (FontId::proportional(13.0), pal.text)
            } else {
                (FontId::proportional(13.0), pal.muted)
            };
            let galley = nav_ui
                .painter()
                .layout_no_wrap(sec.label().to_owned(), font, col);
            let pos = pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0);
            nav_ui.painter().galley(pos, galley, col);
        }
        if resp.clicked() {
            modal.section = sec;
            modal.search.clear();
            modal.theme_picker = None;
            modal.hovered_theme = None;
        }
    }

    // Bottom footer: save status + config.toml link
    let mut foot_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(footer_rect)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    foot_ui.painter().hline(
        footer_rect.x_range(),
        footer_rect.top(),
        Stroke::new(1.0, pal.border_soft),
    );
    foot_ui.add_space(8.0);
    if let Some(err) = &modal.error {
        foot_ui
            .label(
                RichText::new("TOML error")
                    .font(sans_medium(11.0))
                    .color(pal.red),
            )
            .on_hover_text(err);
    } else if let Some(status) = &modal.status {
        foot_ui.label(
            RichText::new(status)
                .font(FontId::proportional(11.0))
                .color(pal.green),
        );
    } else {
        foot_ui.label(
            RichText::new("Changes save automatically")
                .font(FontId::proportional(11.0))
                .color(pal.faint),
        );
    }
    foot_ui.add_space(2.0);
    let cfg_path = settings::config_path();
    let short_path = short_config_path(&cfg_path);
    if text_link(&mut foot_ui, &short_path, pal.muted, pal.text)
        .on_hover_text(format!("Open {} in external editor", cfg_path.display()))
        .clicked()
    {
        changes.open_config_in_editor = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_content(
    ui: &mut egui::Ui,
    modal: &mut SettingsModal,
    pal: &Palette,
    cur_theme_pref: ThemePref,
    cur_wrap: bool,
    cur_sync: bool,
    cur_ws: bool,
    cur_tree: bool,
    update_phase: &UpdatePhase,
    changes: &mut LiveChanges,
) -> bool {
    let mut close = false;
    let query = modal.search.trim().to_ascii_lowercase();
    let searching = !query.is_empty();

    // Header row: Title + subtitle on left, × close button on right
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let title = if searching {
                "Search results"
            } else {
                modal.section.label()
            };
            ui.label(
                RichText::new(title)
                    .font(sans_semibold(18.5))
                    .color(pal.text),
            );
            let sub = if searching {
                format!("Settings matching \"{}\"", modal.search.trim())
            } else {
                modal.section.subtitle().to_owned()
            };
            ui.label(
                RichText::new(sub)
                    .font(FontId::proportional(12.5))
                    .color(pal.muted),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Min), |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
            let resp = resp
                .on_hover_text("Close settings  (Esc)")
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(6), pal.hover);
            }
            let col = if resp.hovered() { pal.text } else { pal.muted };
            icons::paint(ui.painter(), rect.center(), Icon::Close, col);
            if resp.clicked() {
                close = true;
            }
        });
    });

    if let Some(err) = &modal.error {
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(pal.red_bg)
            .stroke(Stroke::new(1.0, pal.red_bd))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(err)
                        .font(FontId::proportional(12.0))
                        .color(pal.red),
                );
            });
    }

    ui.add_space(16.0);

    egui::ScrollArea::vertical()
        .id_salt(("settings_scroll", modal.section, searching))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 18.0;
            if searching {
                draw_search_results(
                    ui,
                    modal,
                    pal,
                    &query,
                    cur_theme_pref,
                    cur_wrap,
                    cur_sync,
                    cur_ws,
                    cur_tree,
                    update_phase,
                    changes,
                );
            } else {
                match modal.section {
                    Section::General => draw_general(ui, modal, pal, update_phase, changes),
                    Section::Appearance => draw_appearance(
                        ui,
                        modal,
                        pal,
                        cur_theme_pref,
                        cur_wrap,
                        cur_sync,
                        cur_ws,
                        cur_tree,
                        changes,
                    ),
                    Section::Review => draw_review(ui, modal, pal),
                    Section::ChecksAndReasons => draw_checks_and_reasons(ui, modal, pal),
                    Section::Languages => draw_languages(ui, modal, pal),
                    Section::Shortcuts => draw_shortcuts(ui, modal, pal, ""),
                }
            }
            ui.add_space(12.0);
        });

    close
}

fn draw_general(
    ui: &mut egui::Ui,
    modal: &mut SettingsModal,
    pal: &Palette,
    update_phase: &UpdatePhase,
    changes: &mut LiveChanges,
) {
    // 1. Visual Interface Layout cards (inspired by Antigravity's layout cards)
    group_heading(
        ui,
        "Diff Layout",
        Some(&match crate::ui::keys::key(Command::ToggleSplit) {
            Some(k) => format!("How hunks open by default. Press {k} to toggle while reviewing."),
            None => "How hunks open by default.".to_owned(),
        }),
        pal,
    );
    ui.columns(3, |cols| {
        let cards = [
            (
                "unified",
                Icon::Rows,
                "Unified",
                "Single column with removed and added lines interleaved.",
            ),
            (
                "split",
                Icon::Columns,
                "Split",
                "Old and new versions shown side by side.",
            ),
            (
                "auto",
                Icon::AutoLayout,
                "Auto",
                "Side by side when the window is wide enough, unified otherwise.",
            ),
        ];
        for (i, (val, icon, title, desc)) in cards.into_iter().enumerate() {
            let selected = modal.draft.layout == val;
            if choice_card(&mut cols[i], icon, title, desc, selected, pal).clicked() {
                modal.draft.layout = val.to_owned();
                changes.set_layout = Some(match val {
                    "unified" => LayoutChoice::Unified,
                    "split" => LayoutChoice::Split,
                    _ => LayoutChoice::Auto,
                });
            }
        }
    });

    // 2. Application & External Tools card
    group_heading(
        ui,
        "Interface & Tools",
        Some("Choose how approbo launches and which external tools it calls."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        setting_row(
            ui,
            "Default interface",
            "Window when a display is available, or always force window or terminal.",
            pal,
            false,
            |ui| {
                segmented_control(
                    ui,
                    &mut modal.draft.mode,
                    &[("auto", "Auto"), ("gui", "Window"), ("tui", "Terminal")],
                    pal,
                );
            },
        );
        let open_keys = crate::ui::keys::keymap().label(Command::OpenEditor);
        let editor_desc = if open_keys.is_empty() {
            "Opens files from the review (e.g. code, nvim, zed, or template with {file} {line})."
                .to_owned()
        } else {
            format!(
                "Opened on {open_keys} (e.g. code, nvim, zed, or template with {{file}} {{line}})."
            )
        };
        setting_row(ui, "External editor", &editor_desc, pal, true, |ui| {
            text_input(ui, &mut modal.draft.editor, "code, nvim, zed…", 220.0, pal);
        });
        setting_row(
            ui,
            "tmux placement",
            "Where the Claude Code hook opens the terminal interface inside tmux.",
            pal,
            true,
            |ui| {
                segmented_control(
                    ui,
                    &mut modal.draft.tmux,
                    &[("popup", "Popup"), ("split", "Split"), ("window", "Window")],
                    pal,
                );
            },
        );
        setting_row(
            ui,
            "Terminal emulator",
            "Command prefix for launching terminal reviews or terminal editors outside tmux.",
            pal,
            true,
            |ui| {
                let resp = text_input(ui, &mut modal.terminal_buf, "wezterm start --", 220.0, pal);
                if resp.changed() {
                    modal.draft.terminal = modal
                        .terminal_buf
                        .split_whitespace()
                        .map(String::from)
                        .collect();
                }
            },
        );
        setting_row(
            ui,
            "Route hooks to inbox",
            "Open agent Stop hooks in a single shared `approbo inbox` window (turn off to open a separate window per turn).",
            pal,
            true,
            |ui| {
                if bool_segmented(ui, modal.draft.inbox, pal) {
                    modal.draft.inbox = !modal.draft.inbox;
                }
            },
        );
    });

    // 3. Updates card
    group_heading(
        ui,
        "Updates",
        Some(&format!(
            "Current version: v{}. Checks {} for newer builds.",
            crate::update::CURRENT_VERSION,
            crate::update::source_name()
        )),
        pal,
    );
    setting_card(ui, pal, |ui| {
        setting_row(
            ui,
            "Automatic update checks",
            "Check for new releases in the background and show update notifications in the CLI and window.",
            pal,
            false,
            |ui| {
                if bool_segmented(ui, modal.draft.update_check, pal) {
                    modal.draft.update_check = !modal.draft.update_check;
                }
            },
        );
        let status_text = match update_phase {
            UpdatePhase::Idle => {
                format!("Installed version: v{}.", crate::update::CURRENT_VERSION)
            }
            UpdatePhase::Checking => format!("Checking {}…", crate::update::source_name()),
            UpdatePhase::UpToDate => {
                format!("approbo v{} is up to date.", crate::update::CURRENT_VERSION)
            }
            UpdatePhase::Available(info) => format!(
                "Update available: v{} → v{}.",
                crate::update::CURRENT_VERSION,
                info.version
            ),
            UpdatePhase::Updating { info, step } => {
                format!("Updating to v{}: {step}", info.version)
            }
            UpdatePhase::Updated { version } => {
                format!("Updated to v{version}. Restart approbo to use the new version.")
            }
            UpdatePhase::Failed { error, .. } => format!("Update failed: {error}"),
        };
        let busy = matches!(
            update_phase,
            UpdatePhase::Checking | UpdatePhase::Updating { .. }
        );
        let can_update = matches!(
            update_phase,
            UpdatePhase::Available(_) | UpdatePhase::Failed { info: Some(_), .. }
        );
        setting_row(ui, "Software update", &status_text, pal, true, |ui| {
            ui.with_layout(
                egui::Layout::right_to_left(Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    let check_label = if matches!(update_phase, UpdatePhase::Checking) {
                        "Checking…"
                    } else {
                        "Check for updates"
                    };
                    if small_action_button(ui, check_label, !busy, pal).clicked() {
                        changes.check_updates = true;
                    }
                    if can_update && primary_button(ui, "Update now", pal).clicked() {
                        changes.install_update = true;
                    }
                },
            );
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_appearance(
    ui: &mut egui::Ui,
    modal: &mut SettingsModal,
    pal: &Palette,
    cur_theme_pref: ThemePref,
    cur_wrap: bool,
    cur_sync: bool,
    cur_ws: bool,
    cur_tree: bool,
    changes: &mut LiveChanges,
) {
    // 1. Window Theme visual cards
    group_heading(
        ui,
        "Window Theme",
        Some("Switch the window palette immediately. Remembered in window.json."),
        pal,
    );
    ui.columns(3, |cols| {
        if choice_card(
            &mut cols[0],
            Icon::Monitor,
            "System",
            "Follow your operating system's light or dark appearance.",
            cur_theme_pref == ThemePref::System,
            pal,
        )
        .clicked()
        {
            changes.set_theme = Some(ThemePref::System);
        }
        if choice_card(
            &mut cols[1],
            Icon::Moon,
            "Graphite",
            "Dark surface palette paired with your dark syntax theme.",
            cur_theme_pref == ThemePref::Graphite,
            pal,
        )
        .clicked()
        {
            changes.set_theme = Some(ThemePref::Graphite);
        }
        if choice_card(
            &mut cols[2],
            Icon::Sun,
            "Stone Light",
            "Warm light palette paired with your light syntax theme.",
            cur_theme_pref == ThemePref::StoneLight,
            pal,
        )
        .clicked()
        {
            changes.set_theme = Some(ThemePref::StoneLight);
        }
    });

    // 2. Syntax Highlighting card
    group_heading(
        ui,
        "Syntax Highlighting",
        Some("Any built-in theme or custom VS Code theme in ~/.config/approbo/themes/."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        setting_row(
            ui,
            "Dark syntax theme",
            "Used in Graphite dark mode and the terminal interface.",
            pal,
            false,
            |ui| {
                let open = modal.theme_picker == Some(ThemePicker::Dark);
                if dropdown_button(ui, &modal.draft.syntax_theme, open, pal).clicked() {
                    modal.theme_picker = (!open).then_some(ThemePicker::Dark);
                    modal.theme_search.clear();
                    modal.hovered_theme = None;
                }
            },
        );
        let dark_preview_name = modal
            .hovered_theme
            .as_ref()
            .filter(|(p, _)| *p == ThemePicker::Dark)
            .map(|(_, name)| name.as_str())
            .unwrap_or(&modal.draft.syntax_theme)
            .to_owned();
        syntax_preview(
            ui,
            &dark_preview_name,
            &Palette::GRAPHITE,
            &mut modal.preview_cache,
        );
        if modal.theme_picker == Some(ThemePicker::Dark) {
            let (picked, hovered) = theme_picker_drawer(
                ui,
                ThemePicker::Dark,
                &modal.themes,
                &mut modal.theme_search,
                &modal.draft.syntax_theme,
                pal,
            );
            modal.hovered_theme = hovered.map(|n| (ThemePicker::Dark, n));
            if let Some(picked) = picked {
                modal.draft.syntax_theme = picked.clone();
                modal.theme_picker = None;
                modal.hovered_theme = None;
                changes.set_syntax_theme = Some(picked);
            }
        }

        setting_row(
            ui,
            "Light syntax theme",
            "Used in Stone Light mode.",
            pal,
            true,
            |ui| {
                let open = modal.theme_picker == Some(ThemePicker::Light);
                if dropdown_button(ui, &modal.draft.light_syntax_theme, open, pal).clicked() {
                    modal.theme_picker = (!open).then_some(ThemePicker::Light);
                    modal.theme_search.clear();
                    modal.hovered_theme = None;
                }
            },
        );
        let light_preview_name = modal
            .hovered_theme
            .as_ref()
            .filter(|(p, _)| *p == ThemePicker::Light)
            .map(|(_, name)| name.as_str())
            .unwrap_or(&modal.draft.light_syntax_theme)
            .to_owned();
        syntax_preview(
            ui,
            &light_preview_name,
            &Palette::STONE_LIGHT,
            &mut modal.preview_cache,
        );
        if modal.theme_picker == Some(ThemePicker::Light) {
            let (picked, hovered) = theme_picker_drawer(
                ui,
                ThemePicker::Light,
                &modal.themes,
                &mut modal.theme_search,
                &modal.draft.light_syntax_theme,
                pal,
            );
            modal.hovered_theme = hovered.map(|n| (ThemePicker::Light, n));
            if let Some(picked) = picked {
                modal.draft.light_syntax_theme = picked.clone();
                modal.theme_picker = None;
                modal.hovered_theme = None;
                changes.set_light_syntax_theme = Some(picked);
            }
        }
    });

    // 3. Current Session View toggles
    group_heading(
        ui,
        "Current Session View",
        Some("Live toggles for the open review window."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        setting_row(
            ui,
            "Word wrap",
            "Soft-wrap long code lines instead of scrolling horizontally (W).",
            pal,
            false,
            |ui| {
                if bool_segmented(ui, cur_wrap, pal) {
                    changes.toggle_wrap = true;
                }
            },
        );
        setting_row(
            ui,
            "Sync horizontal scroll",
            "Keep old and new split panes aligned when scrolling sideways.",
            pal,
            true,
            |ui| {
                if bool_segmented(ui, cur_sync, pal) {
                    changes.toggle_sync_scroll = true;
                }
            },
        );
        setting_row(
            ui,
            "Ignore whitespace",
            "Hide whitespace-only line changes (b).",
            pal,
            true,
            |ui| {
                if bool_segmented(ui, cur_ws, pal) {
                    changes.toggle_whitespace = true;
                }
            },
        );
        setting_row(
            ui,
            "Directory tree rail",
            "Group files into collapsible folders in the left rail (T).",
            pal,
            true,
            |ui| {
                if bool_segmented(ui, cur_tree, pal) {
                    changes.toggle_tree = true;
                }
            },
        );
    });
}

fn draw_review(ui: &mut egui::Ui, modal: &mut SettingsModal, pal: &Palette) {
    group_heading(
        ui,
        "Workflow",
        Some("Configure how files are ordered and what happens on submit."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        setting_row(
            ui,
            "File order",
            "Show files with risk flags first, or keep git's path order.",
            pal,
            false,
            |ui| {
                segmented_control(
                    ui,
                    &mut modal.draft.order,
                    &[("risk", "Risk first"), ("path", "Git path")],
                    pal,
                );
            },
        );
        setting_row(
            ui,
            "Diff algorithm",
            "Line-diffing strategy used to cut files into hunks.",
            pal,
            true,
            |ui| {
                segmented_control(
                    ui,
                    &mut modal.draft.diff_algorithm,
                    &[
                        ("histogram", "Histogram"),
                        ("patience", "Patience"),
                        ("myers", "Myers"),
                    ],
                    pal,
                );
            },
        );
        setting_row(
            ui,
            "Commit when approved",
            "Ask the agent to commit automatically when every hunk is approved with no feedback.",
            pal,
            true,
            |ui| {
                if bool_segmented(ui, modal.draft.commit_when_approved, pal) {
                    modal.draft.commit_when_approved = !modal.draft.commit_when_approved;
                }
            },
        );
        setting_row(
            ui,
            "Project rules file",
            "Repo-relative file where the agent adds lasting rules created with !.",
            pal,
            true,
            |ui| {
                text_input(ui, &mut modal.draft.rules_file, "CLAUDE.md", 200.0, pal);
            },
        );
        setting_row(
            ui,
            "Pre-stop gate",
            "Bounce the agent back before opening a hook review when unexplained risk flags appear.",
            pal,
            true,
            |ui| {
                segmented_control(
                    ui,
                    &mut modal.draft.gate,
                    &[("off", "Off"), ("high", "High"), ("medium", "Medium")],
                    pal,
                );
            },
        );
        if modal.draft.gate != "off" {
            setting_row(
                ui,
                "Max gate bounces",
                "How many times the pre-stop gate can bounce a turn before opening the review anyway.",
                pal,
                true,
                |ui| {
                    let prev = modal.draft.gate_max_bounces.clamp(1, 3).to_string();
                    let mut val = prev.clone();
                    segmented_control(ui, &mut val, &[("1", "1"), ("2", "2"), ("3", "3")], pal);
                    if val != prev
                        && let Ok(n) = val.parse::<u8>()
                    {
                        modal.draft.gate_max_bounces = n;
                    }
                },
            );
        }
    });

    group_heading(
        ui,
        "Noise Filtering",
        Some("Noise files start folded, sort last, and can be approved together with z."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        setting_row(
            ui,
            "Built-in noise globs",
            "Treat lockfiles, minified, and generated files from language packs as noise.",
            pal,
            false,
            |ui| {
                if bool_segmented(ui, modal.draft.noise_defaults, pal) {
                    modal.draft.noise_defaults = !modal.draft.noise_defaults;
                }
            },
        );
        row_divider(ui, pal);
        list_editor(
            ui,
            "Extra noise globs",
            "Repo-relative globs like docs/api/** or **/*.snap.",
            &mut modal.draft.noise,
            &mut modal.new_noise,
            "Add glob pattern…",
            true,
            pal,
        );
    });
}

fn draw_checks_and_reasons(ui: &mut egui::Ui, modal: &mut SettingsModal, pal: &Palette) {
    group_heading(
        ui,
        "Review Checks",
        Some("Shell commands run in the background when a working-tree review opens."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        list_editor(
            ui,
            "Check commands",
            "Failures appear in the Turn tab and are included in review feedback.",
            &mut modal.draft.checks,
            &mut modal.new_check,
            "Add command (e.g. cargo test)…",
            true,
            pal,
        );
    });

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Quick-Pick Reasons")
                .font(sans_medium(13.0))
                .color(pal.text),
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if text_link(ui, "Reset defaults", pal.muted, pal.text).clicked() {
                modal.draft.reasons = crate::config::DEFAULT_REASONS
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
            }
        });
    });
    setting_card(ui, pal, |ui| {
        list_editor(
            ui,
            "Saved reason chips",
            "Clickable chips shown inside reject and comment composers.",
            &mut modal.draft.reasons,
            &mut modal.new_reason,
            "Add a saved reason…",
            false,
            pal,
        );
    });
}

fn draw_languages(ui: &mut egui::Ui, modal: &mut SettingsModal, pal: &Palette) {
    group_heading(
        ui,
        "File Associations",
        Some("Map file names or repo-relative globs to a grammar from `approbo langs`."),
        pal,
    );
    setting_card(ui, pal, |ui| {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if modal.draft.languages.is_empty() {
                    ui.label(
                        RichText::new("No custom file associations configured.")
                            .font(FontId::proportional(12.0))
                            .color(pal.faint),
                    );
                } else {
                    let mut remove_idx = None;
                    for (idx, (glob, lang)) in modal.draft.languages.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if small_remove_button(ui, pal).clicked() {
                                    remove_idx = Some(idx);
                                }
                                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                    let avail = ui.available_width();
                                    ui.scope(|ui| {
                                        ui.set_max_width((avail * 0.55).max(50.0));
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(glob)
                                                    .font(FontId::monospace(12.0))
                                                    .color(pal.text),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    ui.label(
                                        RichText::new("→")
                                            .font(FontId::proportional(12.0))
                                            .color(pal.faint),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(lang)
                                                .font(mono_medium(12.0))
                                                .color(pal.blue),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                    }
                    if let Some(i) = remove_idx {
                        modal.draft.languages.remove(i);
                    }
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let r1 = text_input(ui, &mut modal.new_lang_glob, "*.mdx", 160.0, pal);
                    let r2 = text_input(ui, &mut modal.new_lang_name, "markdown", 140.0, pal);
                    let submit = (r1.lost_focus() || r2.lost_focus())
                        && ui.input(|i| i.key_pressed(Key::Enter));
                    let can_add = !modal.new_lang_glob.trim().is_empty()
                        && !modal.new_lang_name.trim().is_empty();
                    if (small_action_button(ui, "Add", can_add, pal).clicked() || submit) && can_add
                    {
                        let g = modal.new_lang_glob.trim().to_owned();
                        let l = modal.new_lang_name.trim().to_owned();
                        if let Some(existing) =
                            modal.draft.languages.iter_mut().find(|(k, _)| *k == g)
                        {
                            existing.1 = l;
                        } else {
                            modal.draft.languages.push((g, l));
                            modal.draft.languages.sort_by(|a, b| a.0.cmp(&b.0));
                        }
                        modal.new_lang_glob.clear();
                        modal.new_lang_name.clear();
                    }
                });
            });
    });
}

/// Whether `a` matches the Settings search `query` (already lowercase).
fn action_matches(a: &Action, map: &Keymap, query: &str) -> bool {
    query.is_empty()
        || a.name.contains(query)
        || a.title.to_ascii_lowercase().contains(query)
        || map.label(a.command).to_ascii_lowercase().contains(query)
}

/// Where an action works, when that isn't both interfaces.
fn action_scope(cmd: Command) -> Option<&'static str> {
    match PALETTE.iter().find(|e| e.command == cmd)?.on {
        Where::Tui => Some("terminal only"),
        Where::Gui => Some("window only"),
        Where::Both => None,
    }
}

/// Give the action `name` the keys `specs` in the draft (`None`: its defaults).
fn set_action_keys(draft: &mut Settings, name: &str, specs: Option<Vec<String>>) {
    draft.keys.retain(|(n, _)| n != name);
    let Some(specs) = specs else {
        return;
    };
    if let Some(a) = action_named(name) {
        let defaults: Vec<String> = Keymap::default()
            .bindings(a.command)
            .iter()
            .map(Binding::to_string)
            .collect();
        if defaults == specs {
            return;
        }
    }
    draft.keys.push((name.to_owned(), specs));
    draft.keys.sort_by(|a, b| a.0.cmp(&b.0));
}

impl SettingsModal {
    /// While waiting for a new key, take this frame's first key press for it. Esc
    /// cancels. Every key event is swallowed so nothing else acts on it.
    fn capture_key(&mut self, ctx: &egui::Context) {
        let Some(name) = self.capturing else {
            return;
        };
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.alt => Some((*key, *modifiers)),
                _ => None,
            })
        });
        ctx.input_mut(|i| {
            i.events
                .retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
        });
        let Some((key, mods)) = pressed else {
            return;
        };
        if key == Key::Escape && !mods.command {
            self.capturing = None;
            return;
        }
        let Some(k) = super::key_of(key, mods.shift) else {
            return;
        };
        let b = Binding {
            key: k,
            ctrl: mods.command,
        };
        set_action_keys(&mut self.draft, name, Some(vec![b.to_string()]));
        self.capturing = None;
    }
}

fn draw_shortcuts(ui: &mut egui::Ui, modal: &mut SettingsModal, pal: &Palette, query: &str) {
    let (map, warnings) = Keymap::from_entries(&modal.draft.keys);
    let actions: Vec<&Action> = ACTIONS
        .iter()
        .filter(|a| action_matches(a, &map, query))
        .collect();
    if query.is_empty() {
        group_heading(
            ui,
            "Key bindings",
            Some(
                "Click a key and press the new one; Esc cancels. Saved under [keys] in \
                 config.toml. Line mode's keys can't be changed.",
            ),
            pal,
        );
        for w in &warnings {
            ui.label(
                RichText::new(w)
                    .font(FontId::proportional(12.0))
                    .color(pal.red),
            );
        }
    }
    if actions.is_empty() {
        return;
    }
    let mut change: Option<(&'static str, Option<Vec<String>>)> = None;
    setting_card(ui, pal, |ui| {
        for (i, a) in actions.iter().enumerate() {
            if i > 0 {
                row_divider(ui, pal);
            }
            let keys = map.bindings(a.command);
            let custom = map.is_custom(a.command);
            let capturing = modal.capturing == Some(a.name);
            // A key another action took through [keys] does that one instead.
            let clash: Vec<&str> = keys
                .iter()
                .filter_map(|b| map.command(b.key, b.ctrl, false))
                .filter(|c| *c != a.command)
                .filter_map(|c| ACTIONS.iter().find(|x| x.command == c))
                .map(|x| x.title)
                .collect();
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new(a.title)
                                    .font(FontId::proportional(12.5))
                                    .color(pal.text),
                            );
                            let mut sub = a.name.to_owned();
                            if let Some(scope) = action_scope(a.command) {
                                sub = format!("{sub} · {scope}");
                            }
                            ui.label(RichText::new(sub).font(mono_light(10.5)).color(pal.faint));
                            if !clash.is_empty() {
                                ui.label(
                                    RichText::new(format!("Also bound to {}", clash.join(", ")))
                                        .font(FontId::proportional(11.0))
                                        .color(pal.red),
                                );
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if custom
                                && text_link(ui, "Reset", pal.muted, pal.text)
                                    .on_hover_text("Back to the default keys")
                                    .clicked()
                            {
                                change = Some((a.name, None));
                            }
                            let label = if capturing {
                                "Press a key…".to_owned()
                            } else if keys.is_empty() {
                                "Unbound".to_owned()
                            } else {
                                keys.iter()
                                    .map(Binding::to_string)
                                    .collect::<Vec<_>>()
                                    .join("  ")
                            };
                            let (fill, stroke, color) = if capturing {
                                (pal.subtle, pal.blue, pal.blue)
                            } else if custom {
                                (pal.subtle, pal.border, pal.blue)
                            } else {
                                (pal.subtle, pal.border, pal.muted)
                            };
                            let resp = egui::Frame::new()
                                .fill(fill)
                                .stroke(Stroke::new(1.0, stroke))
                                .corner_radius(CornerRadius::same(5))
                                .inner_margin(egui::Margin::symmetric(7, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(label).font(mono_light(11.0)).color(color),
                                    );
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Click, then press the new key");
                            if resp.clicked() {
                                modal.capturing = if capturing { None } else { Some(a.name) };
                                ui.ctx().memory_mut(|m| m.stop_text_input());
                            }
                        });
                    });
                });
        }
    });
    if let Some((name, specs)) = change {
        set_action_keys(&mut modal.draft, name, specs);
        if modal.capturing == Some(name) {
            modal.capturing = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_search_results(
    ui: &mut egui::Ui,
    modal: &mut SettingsModal,
    pal: &Palette,
    q: &str,
    cur_theme_pref: ThemePref,
    cur_wrap: bool,
    cur_sync: bool,
    cur_ws: bool,
    cur_tree: bool,
    update_phase: &UpdatePhase,
    changes: &mut LiveChanges,
) {
    let matches_any = |haystack: &[&str]| haystack.iter().any(|s| s.contains(q));
    let mut shown = false;

    if matches_any(&[
        "diff",
        "layout",
        "unified",
        "split",
        "auto",
        "automatic",
        "default",
        "interface",
        "mode",
        "gui",
        "tui",
        "window",
        "terminal",
        "external",
        "editor",
        "tools",
        "tmux",
        "popup",
        "inbox",
        "hook",
        "hooks",
        "route",
        "software",
        "update",
        "updates",
        "upgrade",
        "release",
        "version",
        "check",
        "checks",
    ]) {
        shown = true;
        draw_general(ui, modal, pal, update_phase, changes);
    }
    if matches_any(&[
        "theme",
        "system",
        "graphite",
        "stone",
        "light",
        "dark",
        "syntax",
        "highlight",
        "appearance",
        "word",
        "wrap",
        "sync",
        "horizontal",
        "scroll",
        "ignore",
        "whitespace",
        "directory",
        "tree",
        "rail",
        "session",
    ]) {
        shown = true;
        draw_appearance(
            ui,
            modal,
            pal,
            cur_theme_pref,
            cur_wrap,
            cur_sync,
            cur_ws,
            cur_tree,
            changes,
        );
    }
    if matches_any(&[
        "workflow",
        "file",
        "order",
        "risk",
        "path",
        "diff",
        "algorithm",
        "histogram",
        "patience",
        "myers",
        "commit",
        "approved",
        "project",
        "rules",
        "claude.md",
        "gate",
        "bounce",
        "flag",
        "stop",
        "noise",
        "built-in",
        "extra",
        "lockfile",
        "glob",
        "review",
    ]) {
        shown = true;
        draw_review(ui, modal, pal);
    }
    if matches_any(&[
        "check", "command", "test", "reason", "chip", "quick", "saved", "review",
    ]) {
        shown = true;
        draw_checks_and_reasons(ui, modal, pal);
    }
    if matches_any(&[
        "file",
        "language",
        "grammar",
        "association",
        "extension",
        "glob",
    ]) {
        shown = true;
        draw_languages(ui, modal, pal);
    }
    let map = Keymap::from_entries(&modal.draft.keys).0;
    if ACTIONS.iter().any(|a| action_matches(a, &map, q)) {
        shown = true;
        group_heading(ui, "Shortcuts", None, pal);
        draw_shortcuts(ui, modal, pal, q);
    }

    if !shown {
        ui.add_space(24.0);
        ui.label(
            RichText::new(format!("No settings match \"{}\".", modal.search.trim()))
                .font(FontId::proportional(13.0))
                .color(pal.muted),
        );
    }
}

// ── Reusable Antigravity-style Settings Widgets ─────────────────────────────

fn group_heading(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>, pal: &Palette) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(title).font(sans_medium(13.0)).color(pal.text));
        if let Some(sub) = subtitle {
            ui.label(
                RichText::new(sub)
                    .font(FontId::proportional(12.0))
                    .color(pal.muted),
            );
        }
    });
}

fn setting_card(ui: &mut egui::Ui, pal: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add_contents(ui);
        });
}

fn row_divider(ui: &mut egui::Ui, pal: &Palette) {
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(
        r.x_range(),
        ui.cursor().top(),
        Stroke::new(1.0, pal.border_soft),
    );
}

fn setting_row(
    ui: &mut egui::Ui,
    title: &str,
    desc: &str,
    pal: &Palette,
    divider: bool,
    control: impl FnOnce(&mut egui::Ui),
) {
    if divider {
        row_divider(ui, pal);
    }
    ui.push_id(title, |ui| {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                let full_w = ui.available_width();
                let start = ui.cursor().min;
                // Measure the right-hand control first inside a bounded right region
                // so wide controls never overflow leftward onto title/description text.
                let max_right_w = (full_w - 140.0).max(120.0).min(full_w);
                let pad_id = ui.scope_id().with("ctrl_top_pad");
                let top_pad = ui.ctx().data(|d| d.get_temp::<f32>(pad_id)).unwrap_or(0.0);

                let right_bounds = Rect::from_min_max(
                    pos2(
                        (start.x + full_w - max_right_w).max(start.x),
                        start.y + top_pad,
                    ),
                    pos2(start.x + full_w, start.y + top_pad + 400.0),
                );
                let mut right_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(right_bounds)
                        .layout(egui::Layout::right_to_left(Align::Min)),
                );
                control(&mut right_ui);
                let ctrl_rect = right_ui.min_rect();
                let ctrl_h = ctrl_rect.height().max(28.0);
                let left_w = (ctrl_rect.left() - start.x - 12.0).max(120.0);

                let left_resp = ui.allocate_ui_with_layout(
                    vec2(left_w, 0.0),
                    egui::Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(left_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new(title).font(sans_medium(13.0)).color(pal.text));
                        ui.add(
                            egui::Label::new(
                                RichText::new(desc)
                                    .font(FontId::proportional(11.5))
                                    .color(pal.muted),
                            )
                            .wrap(),
                        );
                    },
                );
                let left_h = left_resp.response.rect.height();
                let row_h = left_h.max(ctrl_h).max(30.0);
                let next_pad = ((left_h - ctrl_h) / 2.0).max(0.0);
                ui.ctx().data_mut(|d| d.insert_temp(pad_id, next_pad));
                if row_h > left_h {
                    ui.add_space(row_h - left_h);
                }
            });
    });
}

/// Visual selection card with icon, title, and description (like Antigravity's
/// Interface Layout cards).
fn choice_card(
    ui: &mut egui::Ui,
    icon: Icon,
    title: &str,
    desc: &str,
    selected: bool,
    pal: &Palette,
) -> egui::Response {
    let w = ui.available_width();
    let h = 104.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            tint(
                pal.surface,
                pal.blue,
                if pal.is_light { 0.08 } else { 0.11 },
            )
        } else if resp.hovered() {
            pal.subtle
        } else {
            pal.surface
        };
        let stroke = if selected {
            tint(pal.border, pal.blue, 0.55)
        } else if resp.hovered() {
            pal.faint
        } else {
            pal.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(10),
            fill,
            Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );

        let inner = rect.shrink2(vec2(14.0, 13.0));
        let icon_center = pos2(inner.left() + 7.0, inner.top() + 8.0);
        let icon_col = if selected { pal.text } else { pal.muted };
        icons::paint(ui.painter(), icon_center, icon, icon_col);

        let mut card_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(inner.left(), inner.top() + 24.0),
                    inner.max,
                ))
                .layout(egui::Layout::top_down(Align::Min)),
        );
        card_ui.style_mut().interaction.selectable_labels = false;
        card_ui.spacing_mut().item_spacing.y = 4.0;
        card_ui.label(RichText::new(title).font(sans_medium(13.0)).color(pal.text));
        card_ui.add(
            egui::Label::new(
                RichText::new(desc)
                    .font(FontId::proportional(11.5))
                    .color(pal.muted),
            )
            .wrap(),
        );
    }
    resp
}

/// Pill-style segmented control (like Antigravity's `Queue | Send Immediately`
/// and `Enter | Ctrl+Enter` controls).
fn segmented_control(
    ui: &mut egui::Ui,
    value: &mut String,
    options: &[(&str, &str)],
    pal: &Palette,
) {
    let items: Vec<_> = options
        .iter()
        .map(|&(opt_val, label)| {
            let active = value == opt_val;
            let font = if active {
                sans_medium(12.0)
            } else {
                FontId::proportional(12.0)
            };
            let col = if active { pal.text } else { pal.muted };
            let g = ui.painter().layout_no_wrap(label.to_owned(), font, col);
            let w = g.size().x + 18.0;
            (opt_val, active, g, w)
        })
        .collect();
    let gap = 2.0;
    let inner_w: f32 = items.iter().map(|(_, _, _, w)| *w).sum::<f32>()
        + gap * (items.len().saturating_sub(1) as f32);
    let pad = 2.0;
    let total_size = vec2(inner_w + pad * 2.0, 24.0 + pad * 2.0);
    let (outer_rect, _) = ui.allocate_exact_size(total_size, Sense::hover());
    if ui.is_rect_visible(outer_rect) {
        ui.painter().rect(
            outer_rect,
            CornerRadius::same(7),
            pal.canvas,
            Stroke::new(1.0, pal.border),
            egui::StrokeKind::Inside,
        );
    }
    let mut x = outer_rect.left() + pad;
    let y = outer_rect.top() + pad;
    for (opt_val, active, g, w) in items {
        let seg_rect = Rect::from_min_size(pos2(x, y), vec2(w, 24.0));
        let resp = ui
            .interact(
                seg_rect,
                ui.scope_id().with(("seg", opt_val)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if ui.is_rect_visible(seg_rect) {
            if active {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(5), pal.hover);
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(seg_rect, CornerRadius::same(5), pal.subtle);
            }
            let fg = if active || resp.hovered() {
                pal.text
            } else {
                pal.muted
            };
            ui.painter().galley(
                pos2(
                    seg_rect.center().x - g.size().x / 2.0,
                    seg_rect.center().y - g.size().y / 2.0,
                ),
                g,
                fg,
            );
        }
        if resp.clicked() {
            *value = opt_val.to_owned();
        }
        x += w + gap;
    }
}

fn bool_segmented(ui: &mut egui::Ui, value: bool, pal: &Palette) -> bool {
    let mut s = if value { "on" } else { "off" }.to_owned();
    segmented_control(ui, &mut s, &[("off", "Off"), ("on", "On")], pal);
    (s == "on") != value
}

const PREVIEW_LINES: &[&str] = &[
    "// Review summary",
    "fn status(n: usize) -> &'static str {",
    "    if n == 0 { \"approved\" } else { \"pending\" }",
    "}",
];

fn syntax_preview(
    ui: &mut egui::Ui,
    theme_name: &str,
    preview_pal: &Palette,
    cache: &mut HashMap<String, Vec<crate::highlight::Line>>,
) {
    let lines: &[crate::highlight::Line] = if let Some(cached) = cache.get(theme_name) {
        cached
    } else if let Some(reg) = REG.get() {
        let computed = reg
            .lang_for("preview.rs", None)
            .map(|lang| {
                let src: Vec<String> = PREVIEW_LINES.iter().map(|s| (*s).to_owned()).collect();
                reg.highlight_with_theme(&lang, &src, src.len(), Some(theme_name))
            })
            .unwrap_or_default();
        cache.entry(theme_name.to_owned()).or_insert(computed)
    } else {
        &[]
    };

    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 14,
            right: 14,
            top: 0,
            bottom: 12,
        })
        .show(ui, |ui| {
            egui::Frame::new()
                .fill(preview_pal.surface)
                .stroke(Stroke::new(1.0, preview_pal.border))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (idx, raw) in PREVIEW_LINES.iter().enumerate() {
                        let mut job = LayoutJob::default();
                        job.append(
                            &format!("{:>2}  ", idx + 1),
                            0.0,
                            TextFormat {
                                font_id: mono_light(11.5),
                                color: preview_pal.faint,
                                ..Default::default()
                            },
                        );
                        if let Some(spans) = lines.get(idx)
                            && !spans.is_empty()
                        {
                            for sp in spans {
                                let [r, g, b] = sp.rgb;
                                let col = Color32::from_rgb(r, g, b);
                                job.append(
                                    &sp.text,
                                    0.0,
                                    TextFormat {
                                        font_id: FontId::monospace(12.0),
                                        color: col,
                                        italics: sp.italic,
                                        underline: if sp.underline {
                                            Stroke::new(1.0, col)
                                        } else {
                                            Stroke::NONE
                                        },
                                        ..Default::default()
                                    },
                                );
                            }
                        } else {
                            job.append(
                                raw,
                                0.0,
                                TextFormat {
                                    font_id: FontId::monospace(12.0),
                                    color: preview_pal.text,
                                    ..Default::default()
                                },
                            );
                        }
                        ui.label(job);
                    }
                });
        });
}

fn theme_picker_drawer(
    ui: &mut egui::Ui,
    which: ThemePicker,
    themes: &[String],
    search: &mut String,
    current: &str,
    pal: &Palette,
) -> (Option<String>, Option<String>) {
    let mut picked = None;
    let mut hovered = None;
    row_divider(ui, pal);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            text_input(ui, search, "Filter themes…", ui.available_width(), pal);
            let q = search.trim().to_ascii_lowercase();
            let filtered: Vec<&String> = themes
                .iter()
                .filter(|t| q.is_empty() || t.to_ascii_lowercase().contains(&q))
                .collect();
            let list_h = 168.0_f32.min((filtered.len().max(1) as f32) * 28.0);
            egui::ScrollArea::vertical()
                .id_salt(("settings_theme_picker", which))
                .min_scrolled_height(list_h)
                .max_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for name in filtered {
                        let is_cur = current == *name;
                        let w = ui.available_width();
                        let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.hovered() {
                            hovered = Some(name.clone());
                        }
                        if is_cur {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(5),
                                tint(pal.surface, pal.blue, 0.14),
                            );
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(5), pal.hover);
                        }
                        let g = ui.painter().layout_no_wrap(
                            name.clone(),
                            if is_cur {
                                mono_medium(12.0)
                            } else {
                                FontId::monospace(12.0)
                            },
                            if is_cur { pal.blue } else { pal.text },
                        );
                        ui.painter().galley(
                            pos2(rect.left() + 8.0, rect.center().y - g.size().y / 2.0),
                            g,
                            if is_cur { pal.blue } else { pal.text },
                        );
                        if resp.clicked() {
                            picked = Some(name.clone());
                        }
                    }
                });
        });
    (picked, hovered)
}

fn dropdown_button(ui: &mut egui::Ui, label: &str, open: bool, pal: &Palette) -> egui::Response {
    let max_w = ui.available_width().max(80.0);
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(12.0), pal.text);
    let w = (g.size().x + 34.0).clamp(136.0_f32.min(max_w), max_w);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let fill = if open || resp.hovered() {
            pal.hover
        } else {
            pal.subtle
        };
        let stroke = if open || resp.hovered() {
            pal.faint
        } else {
            pal.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(7),
            fill,
            Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        let text_clip = Rect::from_min_max(
            pos2(rect.left() + 10.0, rect.top()),
            pos2((rect.right() - 22.0).max(rect.left() + 10.0), rect.bottom()),
        );
        ui.painter().with_clip_rect(text_clip).galley(
            pos2(rect.left() + 10.0, rect.center().y - g.size().y / 2.0),
            g,
            pal.text,
        );
        let chev = if open {
            Icon::ChevronUp
        } else {
            Icon::ChevronDown
        };
        icons::paint(
            ui.painter(),
            pos2(rect.right() - 13.0, rect.center().y),
            chev,
            pal.muted,
        );
    }
    resp
}

fn text_input(
    ui: &mut egui::Ui,
    value: &mut String,
    hint: &str,
    width: f32,
    pal: &Palette,
) -> egui::Response {
    let width = width.min(ui.available_width().max(60.0));
    let (rect, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(7),
            pal.canvas,
            Stroke::new(1.0, pal.border),
            egui::StrokeKind::Inside,
        );
    }
    let mut inner_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(9.0, 0.0)))
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    inner_ui.add(
        egui::TextEdit::singleline(value)
            .frame(egui::Frame::NONE)
            .hint_text(
                RichText::new(hint)
                    .font(FontId::monospace(12.0))
                    .color(pal.faint),
            )
            .desired_width((width - 18.0).max(60.0))
            .font(FontId::monospace(12.0)),
    )
}

#[allow(clippy::too_many_arguments)]
fn list_editor(
    ui: &mut egui::Ui,
    title: &str,
    desc: &str,
    items: &mut Vec<String>,
    draft_new: &mut String,
    hint: &str,
    mono: bool,
    pal: &Palette,
) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).font(sans_medium(13.0)).color(pal.text));
                ui.label(
                    RichText::new(desc)
                        .font(FontId::proportional(11.5))
                        .color(pal.muted),
                );
            });

            if items.is_empty() {
                ui.label(
                    RichText::new("None configured.")
                        .font(FontId::proportional(12.0))
                        .color(pal.faint),
                );
            } else {
                let mut remove_idx = None;
                for (i, item) in items.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if small_remove_button(ui, pal).clicked() {
                                remove_idx = Some(i);
                            }
                            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                let font = if mono {
                                    FontId::monospace(12.0)
                                } else {
                                    FontId::proportional(12.5)
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(item).font(font).color(pal.text),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    });
                }
                if let Some(i) = remove_idx {
                    items.remove(i);
                }
            }

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let avail = (ui.available_width() - 62.0).max(120.0);
                let resp = text_input(ui, draft_new, hint, avail, pal);
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let can_add = !draft_new.trim().is_empty();
                if (small_action_button(ui, "Add", can_add, pal).clicked() || enter) && can_add {
                    items.push(draft_new.trim().to_owned());
                    draft_new.clear();
                }
            });
        });
}

fn small_remove_button(ui: &mut egui::Ui, pal: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    let resp = resp
        .on_hover_text("Remove")
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), pal.hover);
    }
    let col = if resp.hovered() { pal.red } else { pal.faint };
    icons::paint(ui.painter(), rect.center(), Icon::Close, col);
    resp
}

fn small_action_button(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    pal: &Palette,
) -> egui::Response {
    let fg = if enabled { pal.text } else { pal.faint };
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), sans_medium(12.0), fg);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 20.0, 26.0), sense);
    if ui.is_rect_visible(rect) {
        let fill = if enabled && resp.hovered() {
            pal.hover
        } else {
            pal.subtle
        };
        let stroke = if enabled && resp.hovered() {
            pal.faint
        } else {
            pal.border
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            fill,
            Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            pos2(
                rect.center().x - g.size().x / 2.0,
                rect.center().y - g.size().y / 2.0,
            ),
            g,
            fg,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn short_config_path(path: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from)
        && let Ok(rel) = path.strip_prefix(&home)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn persist_does_not_retry_same_failed_draft_every_frame() {
        let mut modal = SettingsModal::open(None);
        modal.draft.editor = "hx".into();
        let calls = Cell::new(0usize);
        let fail_save = |_: &settings::Settings, _: &settings::Settings| {
            calls.set(calls.get() + 1);
            Err("read-only filesystem".into())
        };
        // First attempt calls save and records error.
        assert!(!modal.persist_with(fail_save));
        assert_eq!(calls.get(), 1);
        assert!(modal.error.is_some());
        // Subsequent frames with the same draft must NOT retry disk I/O.
        assert!(!modal.persist_with(fail_save));
        assert!(!modal.persist_with(fail_save));
        assert_eq!(calls.get(), 1);
        // Editing the draft again retries once.
        modal.draft.editor = "nvim".into();
        assert!(!modal.persist_with(fail_save));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn text_input_clamps_to_available_width_in_narrow_setting_row() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut val = "wezterm start --".to_owned();
        let mut input_rect = Rect::NOTHING;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 400.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                // Simulate the 364px inner card width at minimum 640px modal width.
                ui.set_max_width(364.0);
                setting_row(
                    ui,
                    "Terminal emulator",
                    "Command prefix for launching terminal reviews.",
                    &pal,
                    false,
                    |right_ui| {
                        let before = right_ui.max_rect();
                        let resp = text_input(right_ui, &mut val, "wezterm start --", 220.0, &pal);
                        input_rect = resp.rect;
                        assert!(
                            resp.rect.left() >= before.left() - 1.0,
                            "text_input overflowed right_rect leftward: input={:?}, right_rect={:?}",
                            resp.rect,
                            before
                        );
                    },
                );
            });
        });
        out.textures_delta.clear();
        assert!(input_rect.is_positive());
    }

    #[test]
    fn settings_search_matches_inbox_and_hook_in_general() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        for query in ["inbox", "hook", "route"] {
            let mut modal = SettingsModal::open(None);
            let mut changes = LiveChanges::default();
            let mut rendered_inbox = false;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let before = ui.cursor().top();
                    draw_search_results(
                        ui,
                        &mut modal,
                        &pal,
                        query,
                        ThemePref::System,
                        false,
                        false,
                        false,
                        false,
                        &UpdatePhase::Idle,
                        &mut changes,
                    );
                    rendered_inbox = ui.cursor().top() > before + 80.0;
                });
            });
            out.textures_delta.clear();
            assert!(
                rendered_inbox,
                "settings search for {query:?} should render General section"
            );
        }
    }

    #[test]
    fn window_theme_cards_remain_active_when_config_toml_has_error() {
        let dir = crate::testutil::repo("gui-theme-on-config-err");
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        app.theme_pref = ThemePref::Graphite;
        app.theme = super::super::ThemeKind::Graphite;
        let mut modal = SettingsModal::open(None);
        modal.error = Some("config.toml parse error".into());
        app.settings = Some(modal);

        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        // Find the "Stone Light" choice card and click it even while modal.error is Some.
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.settings_overlay(ui.ctx(), &pal);
        });
        out1.textures_delta.clear();

        // Simulate clicking "Appearance" nav item so Window Theme cards are rendered.
        app.settings.as_mut().unwrap().section = Section::Appearance;
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.settings_overlay(ui.ctx(), &pal);
        });
        out2.textures_delta.clear();

        let mut stone_pos = egui::Pos2::ZERO;
        fn find_stone(s: &egui::Shape, pos: &mut egui::Pos2) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == "Stone Light" => {
                    *pos = t.visual_bounding_rect().center();
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        find_stone(x, pos);
                    }
                }
                _ => {}
            }
        }
        for cs in &out2.shapes {
            find_stone(&cs.shape, &mut stone_pos);
        }
        assert_ne!(stone_pos, egui::Pos2::ZERO);

        for pressed in [true, false] {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(stone_pos));
            raw.events.push(egui::Event::PointerButton {
                pos: stone_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(raw, |ui| {
                app.settings_overlay(ui.ctx(), &pal);
            });
            out.textures_delta.clear();
        }
        assert_eq!(app.theme_pref, ThemePref::StoneLight);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_layout_cards_update_auto_split_even_when_split_already_matches() {
        let dir = crate::testutil::repo("gui-layout-auto-split");
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        app.r.split = false;
        app.r.auto_split = false;

        app.apply_layout_choice(LayoutChoice::Auto);
        assert!(app.r.auto_split, "Auto card must enable auto_split");

        // Fixed Unified card must clear auto_split even though split is already false.
        app.apply_layout_choice(LayoutChoice::Unified);
        assert!(!app.r.auto_split, "Unified card must clear auto_split");
        assert!(!app.r.split);

        // Switch to Split + auto_split = true, then apply Split -> must clear auto_split.
        app.r.split = true;
        app.r.auto_split = true;
        app.apply_layout_choice(LayoutChoice::Split);
        assert!(!app.r.auto_split, "Split card must clear auto_split");
        assert!(app.r.split);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn narrow_setting_row_controls_do_not_overlap_title_or_desc() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut title_right = 0.0_f32;
        let mut ctrl_left = f32::INFINITY;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(420.0, 300.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(364.0);
                setting_row(
                    ui,
                    "Software update",
                    "New version v9.9.9 available to install.",
                    &pal,
                    false,
                    |ui| {
                        ui.with_layout(
                            egui::Layout::right_to_left(Align::Center).with_main_wrap(true),
                            |ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                                let _ = small_action_button(ui, "Check for updates", true, &pal);
                                let _ = primary_button(ui, "Update now", &pal);
                            },
                        );
                    },
                );
            });
        });
        out.textures_delta.clear();
        fn walk(s: &egui::Shape, title_right: &mut f32, ctrl_left: &mut f32) {
            match s {
                egui::Shape::Text(t) => {
                    let txt = t.galley.text();
                    let r = t.visual_bounding_rect();
                    if txt.contains("Software update") || txt.contains("New version") {
                        *title_right = title_right.max(r.right());
                    } else if txt.contains("Update now") || txt.contains("Check for updates") {
                        *ctrl_left = ctrl_left.min(r.left());
                    }
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        walk(x, title_right, ctrl_left);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.shapes {
            walk(&cs.shape, &mut title_right, &mut ctrl_left);
        }
        assert!(
            title_right < ctrl_left,
            "control overflowed leftward onto title/desc: title_right={title_right}, ctrl_left={ctrl_left}"
        );
    }

    #[test]
    fn list_editor_and_languages_keep_remove_button_inside_row_for_long_items() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut items = vec!["long/glob/pattern/".repeat(5)];
        let mut draft = String::new();
        let mut modal = SettingsModal::open(None);
        modal.draft.languages = vec![(
            "very_long_glob_pattern_".repeat(4),
            "very_long_language_name_".repeat(3),
        )];
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 500.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(360.0);
                list_editor(
                    ui, "Items", "Desc", &mut items, &mut draft, "hint", true, &pal,
                );
                draw_languages(ui, &mut modal, &pal);
            });
        });
        out.textures_delta.clear();

        let mut remove_buttons = 0;
        fn walk_x(s: &egui::Shape, count: &mut usize) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == "\u{e1b2}" => {
                    *count += 1;
                    assert!(
                        t.visual_bounding_rect().right() <= 400.0,
                        "remove button pushed off-screen: {:?}",
                        t.visual_bounding_rect()
                    );
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        walk_x(x, count);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.shapes {
            walk_x(&cs.shape, &mut remove_buttons);
        }
        assert_eq!(remove_buttons, 2);
    }

    #[test]
    fn settings_search_matches_visible_title_words() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        for query in ["diff", "automatic", "file", "directory", "word"] {
            let mut modal = SettingsModal::open(None);
            let mut changes = LiveChanges::default();
            let mut rendered = false;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let before = ui.cursor().top();
                    draw_search_results(
                        ui,
                        &mut modal,
                        &pal,
                        query,
                        ThemePref::System,
                        false,
                        false,
                        false,
                        false,
                        &UpdatePhase::Idle,
                        &mut changes,
                    );
                    rendered = ui.cursor().top() > before + 80.0;
                });
            });
            out.textures_delta.clear();
            assert!(
                rendered,
                "settings search for visible title word {query:?} must render matching section"
            );
        }
    }
}
