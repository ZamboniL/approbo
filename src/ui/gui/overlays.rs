// SPDX-License-Identifier: GPL-3.0-or-later
//! Floating overlays for the review window:
//! - Quick-Open fuzzy file & `@symbol` jump (`Ctrl+P`).
//! - Peek Definition & Find References popup (`d` / `Ctrl+Click` / right-click).

use super::App;
use super::theme::{Palette, mono_light, mono_medium, sans_semibold};
use crate::nav::{Peek, PeekGo, PeekHit, PeekTab, QuickItem, QuickOpen};
use crate::ui::keys::CommandPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Key, Rect, RichText, Sense, Stroke, TextFormat,
    pos2, text::LayoutJob, vec2,
};

/// Cached Command Palette state so `CommandPalette::matches()` only recomputes when
/// the query changes, instead of up to 3x per frame.
pub(super) struct CachedPalette {
    inner: CommandPalette,
    selected: usize,
    cached_query: Option<String>,
    cached_matches: Vec<(&'static crate::ui::keys::PaletteEntry, Vec<usize>)>,
    #[cfg(test)]
    recompute_count: usize,
}

impl CachedPalette {
    pub(super) fn new(gui: bool, query: &str) -> Self {
        Self {
            inner: CommandPalette::new(gui, query),
            selected: 0,
            cached_query: None,
            cached_matches: Vec::new(),
            #[cfg(test)]
            recompute_count: 0,
        }
    }

    fn ensure_cache(&mut self) {
        if self.cached_query.as_deref() != Some(self.inner.query.as_str()) {
            self.cached_matches = self.inner.matches();
            self.cached_query = Some(self.inner.query.clone());
            #[cfg(test)]
            {
                self.recompute_count += 1;
            }
        }
    }

    fn matches(&mut self) -> &[(&'static crate::ui::keys::PaletteEntry, Vec<usize>)] {
        self.ensure_cache();
        &self.cached_matches
    }

    fn move_by(&mut self, delta: isize) {
        self.ensure_cache();
        self.selected = crate::nav::wrap_move(self.selected, delta, self.cached_matches.len());
    }

    fn edited(&mut self) {
        self.inner.edited();
        self.selected = 0;
    }

    fn picked(&mut self) -> Option<crate::ui::keys::Command> {
        self.ensure_cache();
        self.cached_matches
            .get(
                self.selected
                    .min(self.cached_matches.len().saturating_sub(1)),
            )
            .map(|(e, _)| e.command)
    }

    fn selected(&self) -> usize {
        self.selected
    }
}

/// The Peek Definition & Find References popup, when it's open.
#[derive(Default)]
pub(super) struct PeekState {
    pub popup: Option<Peek>,
    /// Give the picker's text box the keyboard on the next frame.
    pub focus_picker: bool,
    picker_cache_query: Option<String>,
    picker_cache: Vec<(String, Vec<usize>)>,
    #[cfg(test)]
    picker_recompute_count: usize,
}

impl PeekState {
    fn ensure_picker_cache(&mut self, picker: &crate::nav::PeekPicker) {
        if self.picker_cache_query.as_deref() != Some(picker.query.as_str()) {
            self.picker_cache = picker
                .matches()
                .into_iter()
                .map(|(s, pos)| (s.to_owned(), pos))
                .collect();
            self.picker_cache_query = Some(picker.query.clone());
            #[cfg(test)]
            {
                self.picker_recompute_count += 1;
            }
        }
    }
}

impl App {
    /// Open the Quick-Open (`Ctrl+P`) palette, indexing the current diff's files and symbols.
    pub(super) fn open_quick_open(&mut self) {
        self.peek.popup = None;
        self.cmd_palette = None;
        self.settings = None;
        self.quick_open = Some(QuickOpen::new(&self.r.files));
        self.focus.picker = true;
    }

    /// Open the Command Palette (`Ctrl+Shift+P`), starting from `query`.
    pub(super) fn open_command_palette(&mut self, query: &str) {
        self.peek.popup = None;
        self.quick_open = None;
        self.settings = None;
        self.cmd_palette = Some(CachedPalette::new(true, query));
        self.focus.picker = true;
    }

    /// Render the Command Palette (`Ctrl+Shift+P`) floating modal when open.
    pub(super) fn command_palette_overlay(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(mut cp) = self.cmd_palette.take() else {
            return;
        };
        let screen = ctx.content_rect();
        let w = (screen.width() - 64.0).clamp(380.0, 640.0);
        let x = screen.center().x - w / 2.0;
        let y = (screen.top() + 72.0).min(screen.bottom() - 260.0).max(24.0);

        let (up, down, enter) = ctx.input(|i| {
            let up = i.key_pressed(Key::ArrowUp) || (i.modifiers.ctrl && i.key_pressed(Key::P));
            let down = i.key_pressed(Key::ArrowDown) || (i.modifiers.ctrl && i.key_pressed(Key::N));
            let enter = i.key_pressed(Key::Enter);
            (up, down, enter)
        });

        let mut run_cmd = None;
        let mut close = false;
        let mut scroll_to_sel = false;

        let modal_id = egui::Id::unique("cmd_palette_modal");
        let modal_resp = egui::Modal::new(modal_id)
            .backdrop_color(Color32::from_black_alpha(110))
            .area(egui::Modal::default_area(modal_id).fixed_pos(pos2(x, y)))
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                ui.set_width(w - 24.0);
                ui.spacing_mut().item_spacing.y = 8.0;

                let input_id = egui::Id::unique("cmd_palette_input");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut cp.inner.query)
                        .id(input_id)
                        .return_key(None)
                        .hint_text("Type a command…")
                        .desired_width(f32::INFINITY)
                        .font(FontId::monospace(13.0)),
                );
                if std::mem::take(&mut self.focus.picker) {
                    resp.request_focus();
                }
                if resp.changed() {
                    cp.edited();
                }
                if up {
                    cp.move_by(-1);
                    scroll_to_sel = true;
                }
                if down {
                    cp.move_by(1);
                    scroll_to_sel = true;
                }

                if enter {
                    run_cmd = cp.picked();
                    close = run_cmd.is_some();
                }
                let sel_idx = cp.selected();
                let filtered = cp.matches();
                let count = filtered.len();

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Commands ({count})"))
                            .font(mono_light(11.0))
                            .color(pal.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("↑↓ move · Enter run · Esc close")
                                .font(mono_light(10.5))
                                .color(pal.faint),
                        );
                    });
                });

                ui.painter().hline(
                    ui.available_rect_before_wrap().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0, pal.border),
                );
                ui.add_space(2.0);

                let max_list_h = (screen.height() * 0.5).clamp(180.0, 420.0);
                let list_h = if filtered.is_empty() {
                    40.0
                } else {
                    (filtered.len() as f32 * 28.0).min(max_list_h)
                };
                egui::ScrollArea::vertical()
                    .id_salt("cmd_palette_list")
                    .min_scrolled_height(list_h)
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if filtered.is_empty() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("No matching commands.")
                                    .font(mono_light(12.0))
                                    .color(pal.muted),
                            );
                            ui.add_space(8.0);
                            return;
                        }
                        for (idx, (entry, positions)) in filtered.iter().enumerate() {
                            let is_sel = idx == sel_idx;
                            let row_w = ui.available_width();
                            let (rect, row_resp) =
                                ui.allocate_exact_size(vec2(row_w, 26.0), Sense::click());
                            let row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if is_sel {
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(4), pal.hover);
                                if scroll_to_sel {
                                    row_resp.scroll_to_me(None);
                                }
                            } else if row_resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(4),
                                    if pal.is_light {
                                        pal.sidebar
                                    } else {
                                        pal.subtle
                                    },
                                );
                            }

                            let mut rui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                                    .layout(egui::Layout::left_to_right(Align::Center)),
                            );
                            rui.style_mut().interaction.selectable_labels = false;
                            rui.label(
                                RichText::new(format!("{:<9}", entry.category))
                                    .font(mono_medium(10.5))
                                    .color(pal.faint),
                            );
                            let job = highlighted_job(
                                entry.title,
                                positions,
                                FontId::proportional(12.5),
                                sans_semibold(12.5),
                                pal.text,
                                pal.blue,
                            );
                            rui.label(job);
                            let shortcut = crate::ui::keys::palette_keys(entry);
                            if !shortcut.is_empty() {
                                rui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(shortcut)
                                            .font(mono_light(11.0))
                                            .color(pal.muted),
                                    );
                                });
                            }
                            if row_resp.clicked() {
                                run_cmd = Some(entry.command);
                                close = true;
                            }
                        }
                    });
            });

        if modal_resp.should_close() {
            close = true;
        }
        if !close {
            self.cmd_palette = Some(cp);
        }
        if let Some(cmd) = run_cmd {
            if enter {
                ctx.input_mut(|i| {
                    i.events.retain(|e| {
                        !matches!(
                            e,
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                ..
                            }
                        )
                    });
                });
            }
            self.run(cmd, ctx);
            ctx.request_repaint();
        }
    }

    /// Render the Quick-Open (`Ctrl+P`) floating modal when open.
    pub(super) fn quick_open_overlay(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(mut qo) = self.quick_open.take() else {
            return;
        };
        let screen = ctx.content_rect();
        let w = (screen.width() - 64.0).clamp(360.0, 620.0);
        let x = screen.center().x - w / 2.0;
        let y = (screen.top() + 72.0).min(screen.bottom() - 260.0).max(24.0);

        // The match to go to: picked with Enter or a click.
        let mut pick: Option<usize> = None;
        // The palette's query, when one typed here asks for it with `>`.
        let mut to_palette: Option<String> = None;

        // Keyboard navigation while open.
        let (up, down, enter) = ctx.input(|i| {
            let up = i.key_pressed(Key::ArrowUp) || (i.modifiers.ctrl && i.key_pressed(Key::P));
            let down = i.key_pressed(Key::ArrowDown) || (i.modifiers.ctrl && i.key_pressed(Key::N));
            let enter = i.key_pressed(Key::Enter);
            (up, down, enter)
        });

        if up {
            qo.move_by(-1);
        }
        if down {
            qo.move_by(1);
        }
        let modal_id = egui::Id::unique("quick_open_modal");
        let modal_resp = egui::Modal::new(modal_id)
            .backdrop_color(Color32::from_black_alpha(110))
            .area(egui::Modal::default_area(modal_id).fixed_pos(pos2(x, y)))
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                ui.set_width(w - 24.0);
                ui.spacing_mut().item_spacing.y = 8.0;

                // Input row
                let input_id = egui::Id::unique("quick_open_input");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut qo.query)
                        .id(input_id)
                        .return_key(None)
                        .hint_text("Jump to changed file, or type @symbol…")
                        .desired_width(f32::INFINITY)
                        .font(FontId::monospace(13.0)),
                );
                if std::mem::take(&mut self.focus.picker) {
                    resp.request_focus();
                }
                if resp.changed() {
                    qo.edited();
                    if let Some(q) = qo.palette_query() {
                        to_palette = Some(q.to_owned());
                        return;
                    }
                }

                let filtered = qo.matches();
                let count = filtered.len();
                if enter && count > 0 {
                    pick = Some(qo.selected());
                }

                // Mode hint strip
                ui.horizontal(|ui| {
                    let mode = if qo.symbols() {
                        format!("Symbols in diff ({count})")
                    } else {
                        format!("Changed files ({count})  ·  type @ for symbols")
                    };
                    ui.label(RichText::new(mode).font(mono_light(11.0)).color(pal.muted));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("↑↓ move · Enter jump · Esc close")
                                .font(mono_light(10.5))
                                .color(pal.faint),
                        );
                    });
                });

                ui.painter().hline(
                    ui.available_rect_before_wrap().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0, pal.border),
                );
                ui.add_space(2.0);

                // Results list: size explicitly from the current row count so egui's
                // cached Area rect doesn't stay stuck at a previous narrowed search height.
                let max_list_h = (screen.height() * 0.5).clamp(180.0, 420.0);
                let list_h = if filtered.is_empty() {
                    40.0
                } else {
                    (filtered.len() as f32 * 28.0).min(max_list_h)
                };
                egui::ScrollArea::vertical()
                    .id_salt("quick_open_list")
                    .min_scrolled_height(list_h)
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if filtered.is_empty() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("No matching files or symbols in this diff.")
                                    .font(mono_light(12.0))
                                    .color(pal.muted),
                            );
                            ui.add_space(8.0);
                            return;
                        }
                        for (idx, (item, positions)) in filtered.iter().enumerate() {
                            let is_sel = idx == qo.selected();
                            let row_w = ui.available_width();
                            let (rect, row_resp) =
                                ui.allocate_exact_size(vec2(row_w, 26.0), Sense::click());
                            let row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if is_sel {
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(4), pal.hover);
                                if up || down {
                                    row_resp.scroll_to_me(None);
                                }
                            } else if row_resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(4),
                                    if pal.is_light {
                                        pal.sidebar
                                    } else {
                                        pal.subtle
                                    },
                                );
                            }

                            let mut rui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                                    .layout(egui::Layout::left_to_right(Align::Center)),
                            );
                            rui.style_mut().interaction.selectable_labels = false;
                            match item {
                                QuickItem::File {
                                    path,
                                    added,
                                    removed,
                                    ..
                                } => {
                                    rui.with_layout(
                                        egui::Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if *removed > 0 {
                                                ui.label(
                                                    RichText::new(format!("-{removed}"))
                                                        .font(mono_light(11.0))
                                                        .color(pal.red),
                                                );
                                            }
                                            if *added > 0 {
                                                ui.label(
                                                    RichText::new(format!("+{added}"))
                                                        .font(mono_light(11.0))
                                                        .color(pal.green),
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    let job = highlighted_job(
                                                        path,
                                                        positions,
                                                        mono_light(12.5),
                                                        mono_medium(12.5),
                                                        pal.text,
                                                        pal.blue,
                                                    );
                                                    ui.add(egui::Label::new(job).truncate());
                                                },
                                            );
                                        },
                                    );
                                }
                                QuickItem::Symbol {
                                    name,
                                    kind,
                                    path,
                                    line_no,
                                    ..
                                } => {
                                    rui.label(
                                        RichText::new(format!("{kind:<6}"))
                                            .font(mono_medium(11.0))
                                            .color(pal.blue),
                                    );
                                    rui.with_layout(
                                        egui::Layout::right_to_left(Align::Center),
                                        |ui| {
                                            let loc = match line_no {
                                                Some(n) => format!("{path}:{n}"),
                                                None => path.clone(),
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(loc)
                                                        .font(mono_light(11.0))
                                                        .color(pal.faint),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    let job = highlighted_job(
                                                        name,
                                                        positions,
                                                        mono_medium(12.5),
                                                        mono_medium(12.5),
                                                        pal.text,
                                                        pal.blue,
                                                    );
                                                    ui.add(egui::Label::new(job).truncate());
                                                },
                                            );
                                        },
                                    );
                                }
                            }
                            if row_resp.clicked() {
                                pick = Some(idx);
                            }
                        }
                    });
            });

        if let Some(q) = to_palette {
            self.open_command_palette(&q);
        } else if let Some(idx) = pick {
            qo.select(idx);
            if qo.go(&mut self.r) {
                self.follow_jump();
            }
            ctx.request_repaint();
        } else if !modal_resp.should_close() {
            self.quick_open = Some(qo);
        }
    }

    /// Open the Peek Definition & Find References popup for `symbol`.
    pub(super) fn open_peek(&mut self, symbol: &str, tab: PeekTab) {
        self.quick_open = None;
        self.cmd_palette = None;
        self.peek.popup = Some(Peek::search(&self.repo, &self.r, symbol.to_owned(), tab));
    }

    /// Take the background search's result once it arrives; until then keep repainting.
    fn poll_peek(&mut self, ctx: &egui::Context) {
        let Some(peek) = self.peek.popup.as_mut() else {
            return;
        };
        match peek.poll(&self.r.files) {
            Ok(_) if matches!(peek, Peek::Searching { .. }) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Ok(_) => {}
            Err(e) => {
                self.peek.popup = None;
                self.notice = Some(format!("Peek: {e}."));
            }
        }
    }

    /// Trigger Peek from keyboard (`d`): uses the highlighted identifier if one is active,
    /// otherwise opens a quick symbol picker pre-populated from the current line/hunk.
    pub(super) fn trigger_peek_key(&mut self) {
        match Peek::start(&self.repo, &self.r) {
            Ok(peek) => {
                self.quick_open = None;
                self.peek = PeekState {
                    focus_picker: matches!(peek, Peek::Pick(_)),
                    popup: Some(peek),
                    ..Default::default()
                };
            }
            Err(e) => self.notice = Some(format!("Peek: {e}.")),
        }
    }

    /// Render the Peek Definition & Find References floating modal when open.
    pub(super) fn peek_overlay(&mut self, ctx: &egui::Context, pal: &Palette) {
        if self.peek.popup.is_none() {
            return;
        }
        let screen = ctx.content_rect();
        if matches!(self.peek.popup, Some(Peek::Pick(_))) {
            self.peek_picker_modal(ctx, screen, pal);
            return;
        }
        self.poll_peek(ctx);
        let Some(peek) = self.peek.popup.as_mut() else {
            return;
        };
        let searching = matches!(peek, Peek::Searching { .. });

        let (up, down, tab_key, enter, q_close, open_ed) = ctx.input(|i| {
            let up = i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::K);
            let down = i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::J);
            let tab_key = i.key_pressed(Key::Tab);
            let enter = i.key_pressed(Key::Enter);
            let q_close = i.key_pressed(Key::Q);
            let open_ed = i.key_pressed(Key::E);
            (up, down, tab_key, enter, q_close, open_ed)
        });
        if q_close {
            self.peek.popup = None;
            return;
        }
        if tab_key {
            peek.switch_tab();
        }
        if up {
            peek.move_by(-1);
        }
        if down {
            peek.move_by(1);
        }

        // `Enter` on the selected hit; `Some(true)` asks for the editor, as `e` does.
        let mut enter_req: Option<bool> = if open_ed {
            Some(true)
        } else {
            enter.then_some(false)
        };
        let mut switch_tab: Option<PeekTab> = None;
        let mut select_idx: Option<usize> = None;
        let mut close = false;
        let hits: &[PeekHit] = peek.hits();

        let w = (screen.width() - 72.0).clamp(520.0, 900.0);
        let h = (screen.height() - 120.0).clamp(320.0, 560.0);

        let symbol = peek.symbol().unwrap_or_default().to_owned();
        let (defs_len, refs_len, truncated) = peek
            .result()
            .map_or((0, 0, false), |r| (r.defs.len(), r.refs.len(), r.truncated));
        let active_tab = peek.tab();
        let sel_idx = peek.selected();

        let modal_resp = egui::Modal::new(egui::Id::unique("peek_modal"))
            .backdrop_color(Color32::from_black_alpha(110))
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.set_width(w - 28.0);
                ui.set_height(h - 28.0);
                ui.spacing_mut().item_spacing.y = 10.0;

                // Header bar: symbol name + tabs + close
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        if ui
                            .add(
                                egui::Label::new(
                                    RichText::new("Esc close")
                                        .font(mono_light(11.0))
                                        .color(pal.faint),
                                )
                                .sense(Sense::click()),
                            )
                            .clicked()
                        {
                            close = true;
                        }
                        ui.label(
                            RichText::new("Tab switch · e editor · Enter open")
                                .font(mono_light(10.5))
                                .color(pal.faint),
                        );
                        if truncated {
                            ui.label(
                                RichText::new("(capped)")
                                    .font(mono_light(10.5))
                                    .color(pal.faint),
                            );
                        }
                        for (t, label) in [
                            (PeekTab::References, format!("References ({refs_len})")),
                            (PeekTab::Definitions, format!("Definitions ({defs_len})")),
                        ] {
                            let active = active_tab == t;
                            let col = if active { pal.blue } else { pal.muted };
                            let resp = ui.add(
                                egui::Label::new(
                                    RichText::new(label).font(sans_semibold(12.0)).color(col),
                                )
                                .sense(Sense::click()),
                            );
                            if active {
                                ui.painter().hline(
                                    resp.rect.x_range(),
                                    resp.rect.bottom() + 2.0,
                                    Stroke::new(2.0, pal.blue),
                                );
                            }
                            if resp.clicked() {
                                switch_tab = Some(t);
                            }
                        }
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&symbol)
                                        .font(mono_medium(14.0))
                                        .color(pal.text),
                                )
                                .truncate(),
                            );
                        });
                    });
                });

                ui.painter().hline(
                    ui.available_rect_before_wrap().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0, pal.border),
                );

                if hits.is_empty() {
                    ui.add_space(16.0);
                    let msg = match active_tab {
                        _ if searching => format!("Searching for `{symbol}`…"),
                        PeekTab::Definitions => {
                            format!("No definitions found for `{symbol}` in this repository.")
                        }
                        PeekTab::References => {
                            format!("No references found for `{symbol}` in this repository.")
                        }
                    };
                    ui.label(RichText::new(msg).font(mono_light(12.5)).color(pal.muted));
                    return;
                }

                // Split body: left list of locations, right code snippet preview.
                let body_h = ui.available_height().max(160.0);
                let list_w = ((w - 28.0) * 0.42).clamp(200.0, 340.0);
                let preview_w = (w - 28.0 - list_w - 14.0).max(200.0);

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    // Left: locations list
                    ui.allocate_ui_with_layout(
                        vec2(list_w, body_h),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("peek_hits_list")
                                .max_height(body_h)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    for (idx, hit) in hits.iter().enumerate() {
                                        let is_sel = idx == sel_idx;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            vec2(ui.available_width(), 38.0),
                                            Sense::click(),
                                        );
                                        let resp =
                                            resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                        if is_sel {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(4),
                                                pal.hover,
                                            );
                                            if up || down {
                                                resp.scroll_to_me(None);
                                            }
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(4),
                                                if pal.is_light {
                                                    pal.sidebar
                                                } else {
                                                    pal.subtle
                                                },
                                            );
                                        }
                                        let mut rui = ui.new_child(
                                            egui::UiBuilder::new()
                                                .max_rect(rect.shrink2(vec2(6.0, 3.0)))
                                                .layout(egui::Layout::top_down(Align::Min)),
                                        );
                                        rui.style_mut().interaction.selectable_labels = false;
                                        rui.spacing_mut().item_spacing.y = 1.0;
                                        rui.horizontal(|ui| {
                                            ui.set_width(ui.available_width());
                                            ui.with_layout(
                                                egui::Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if hit.diff_loc.is_some() {
                                                        ui.label(
                                                            RichText::new("in diff")
                                                                .font(mono_light(10.0))
                                                                .color(pal.blue),
                                                        );
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::left_to_right(Align::Center),
                                                        |ui| {
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(format!(
                                                                        "{}:{}",
                                                                        hit.path, hit.line
                                                                    ))
                                                                    .font(mono_medium(11.0))
                                                                    .color(if is_sel {
                                                                        pal.text
                                                                    } else {
                                                                        pal.muted
                                                                    }),
                                                                )
                                                                .truncate(),
                                                            );
                                                        },
                                                    );
                                                },
                                            );
                                        });
                                        rui.add(
                                            egui::Label::new(
                                                RichText::new(hit.text.trim())
                                                    .font(mono_light(11.0))
                                                    .color(pal.faint),
                                            )
                                            .truncate(),
                                        );
                                        if resp.clicked() {
                                            select_idx = Some(idx);
                                        }
                                        if resp.double_clicked() {
                                            select_idx = Some(idx);
                                            enter_req = Some(false);
                                        }
                                    }
                                });
                        },
                    );

                    // Right: code snippet preview
                    ui.allocate_ui_with_layout(
                        vec2(preview_w, body_h),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            if let Some(hit) = hits.get(sel_idx) {
                                ui.horizontal(|ui| {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if ui
                                                .add(
                                                    egui::Label::new(
                                                        RichText::new("Open in editor (e)")
                                                            .font(mono_medium(11.0))
                                                            .color(pal.blue),
                                                    )
                                                    .sense(Sense::click()),
                                                )
                                                .clicked()
                                            {
                                                enter_req = Some(true);
                                            }
                                            if hit.diff_loc.is_some()
                                                && ui
                                                    .add(
                                                        egui::Label::new(
                                                            RichText::new("Jump to diff (Enter)")
                                                                .font(mono_medium(11.0))
                                                                .color(pal.green),
                                                        )
                                                        .sense(Sense::click()),
                                                    )
                                                    .clicked()
                                            {
                                                enter_req = Some(false);
                                            }
                                            ui.with_layout(
                                                egui::Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(format!(
                                                                "{}:{}",
                                                                hit.path, hit.line
                                                            ))
                                                            .font(mono_medium(12.0))
                                                            .color(pal.text),
                                                        )
                                                        .truncate(),
                                                    );
                                                },
                                            );
                                        },
                                    );
                                });
                                ui.add_space(6.0);
                                egui::Frame::new()
                                    .fill(pal.canvas)
                                    .stroke(Stroke::new(1.0, pal.border))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(egui::Margin::same(8))
                                    .show(ui, |ui| {
                                        egui::ScrollArea::both()
                                            .id_salt("peek_snippet")
                                            .max_height((body_h - 44.0).max(120.0))
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                ui.style_mut().wrap_mode =
                                                    Some(egui::TextWrapMode::Extend);
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                let min_w = ui.available_width().max(400.0);
                                                for (lno, ltext) in &hit.snippet {
                                                    let is_target = *lno == hit.line;
                                                    let bg = if is_target {
                                                        pal.hover
                                                    } else {
                                                        Color32::TRANSPARENT
                                                    };
                                                    egui::Frame::new()
                                                        .fill(bg)
                                                        .corner_radius(2)
                                                        .show(ui, |ui| {
                                                            ui.set_min_width(min_w);
                                                            ui.set_min_height(18.0);
                                                            ui.horizontal(|ui| {
                                                                ui.spacing_mut().item_spacing.x =
                                                                    0.0;
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(format!(
                                                                            "{lno:>5}  "
                                                                        ))
                                                                        .font(mono_light(11.5))
                                                                        .color(if is_target {
                                                                            pal.blue
                                                                        } else {
                                                                            pal.faint
                                                                        }),
                                                                    )
                                                                    .extend(),
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(ltext)
                                                                            .font(if is_target {
                                                                                mono_medium(12.0)
                                                                            } else {
                                                                                mono_light(12.0)
                                                                            })
                                                                            .color(pal.text),
                                                                    )
                                                                    .extend(),
                                                                );
                                                            });
                                                        });
                                                }
                                            });
                                    });
                            }
                        },
                    );
                });
            });

        let mut go = None;
        if let Some(peek) = self.peek.popup.as_mut() {
            if let Some(t) = switch_tab {
                peek.set_tab(t);
            }
            if let Some(idx) = select_idx {
                peek.select(idx);
            }
            if let Some(editor) = enter_req {
                go = peek.enter(&mut self.r, editor);
            }
        }
        match go {
            Some(PeekGo::Jump { .. }) => {
                self.follow_jump();
                close = true;
                ctx.request_repaint();
            }
            Some(PeekGo::Editor { path, line }) => self.open_file_in_editor(&path, line),
            None => {}
        }
        if close || modal_resp.should_close() {
            self.peek.popup = None;
        }
    }

    /// Small symbol picker shown when `d` is pressed without a highlighted identifier.
    fn peek_picker_modal(&mut self, ctx: &egui::Context, screen: Rect, pal: &Palette) {
        let (up, down, enter) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Enter),
            )
        });
        let Some(mut popup) = self.peek.popup.take() else {
            return;
        };
        let Peek::Pick(ref mut picker) = popup else {
            self.peek.popup = Some(popup);
            return;
        };
        let mut picked: Option<String> = None;
        let focus_picker = std::mem::take(&mut self.peek.focus_picker);

        let w = 420.0f32.min(screen.width() - 48.0);
        let x = screen.center().x - w / 2.0;
        let y = (screen.top() + 90.0).min(screen.bottom() - 240.0).max(24.0);

        let modal_id = egui::Id::unique("peek_picker_modal");
        let modal_resp = egui::Modal::new(modal_id)
            .backdrop_color(Color32::from_black_alpha(110))
            .area(egui::Modal::default_area(modal_id).fixed_pos(pos2(x, y)))
            .frame(
                egui::Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                ui.set_width(w - 24.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut picker.query)
                        .id(egui::Id::unique("peek_picker_input"))
                        .return_key(None)
                        .hint_text("Peek definition / references for symbol…")
                        .desired_width(f32::INFINITY)
                        .font(FontId::monospace(13.0)),
                );
                if focus_picker {
                    resp.request_focus();
                }
                if resp.changed() {
                    picker.edited();
                }
                self.peek.ensure_picker_cache(picker);
                let filtered = &self.peek.picker_cache;
                if up {
                    picker.selected = crate::nav::wrap_move(picker.selected, -1, filtered.len());
                }
                if down {
                    picker.selected = crate::nav::wrap_move(picker.selected, 1, filtered.len());
                }
                if enter && !focus_picker {
                    picked =
                        match filtered.get(picker.selected.min(filtered.len().saturating_sub(1))) {
                            Some((sym, _)) => Some(sym.clone()),
                            None => picker.picked(),
                        };
                }
                let picker_sel = picker.selected;
                let picker_h = if filtered.is_empty() {
                    32.0
                } else {
                    (filtered.len() as f32 * 26.0).min(260.0)
                };
                egui::ScrollArea::vertical()
                    .id_salt("peek_picker_list")
                    .min_scrolled_height(picker_h)
                    .max_height(picker_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (idx, (sym, pos)) in filtered.iter().enumerate() {
                            let is_sel = idx == picker_sel;
                            let (rect, r) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 24.0),
                                Sense::click(),
                            );
                            let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if is_sel {
                                ui.painter()
                                    .rect_filled(rect, CornerRadius::same(4), pal.hover);
                                if up || down {
                                    r.scroll_to_me(None);
                                }
                            } else if r.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(4),
                                    if pal.is_light {
                                        pal.sidebar
                                    } else {
                                        pal.subtle
                                    },
                                );
                            }
                            let mut rui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(vec2(8.0, 0.0)))
                                    .layout(egui::Layout::left_to_right(Align::Center)),
                            );
                            rui.style_mut().interaction.selectable_labels = false;
                            rui.label(highlighted_job(
                                sym,
                                pos,
                                mono_light(12.5),
                                mono_medium(12.5),
                                pal.text,
                                pal.blue,
                            ));
                            if r.clicked() {
                                picked = Some((*sym).to_owned());
                            }
                        }
                    });
            });

        if let Some(sym) = picked {
            self.open_peek(&sym, PeekTab::Definitions);
            ctx.request_repaint();
        } else if !modal_resp.should_close() {
            self.peek.popup = Some(popup);
        }
    }
}

/// Build a `LayoutJob` highlighting matched character indices `positions` in `accent`.
fn highlighted_job(
    text: &str,
    positions: &[usize],
    normal_font: FontId,
    bold_font: FontId,
    normal_color: Color32,
    accent: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut pi = 0;
    let mut buf = String::new();
    let mut cur_hi = false;
    for (ci, ch) in text.chars().enumerate() {
        let hi = positions.get(pi) == Some(&ci);
        if hi {
            pi += 1;
        }
        if !buf.is_empty() && hi != cur_hi {
            job.append(
                &buf,
                0.0,
                TextFormat {
                    font_id: if cur_hi {
                        bold_font.clone()
                    } else {
                        normal_font.clone()
                    },
                    color: if cur_hi { accent } else { normal_color },
                    ..Default::default()
                },
            );
            buf.clear();
        }
        cur_hi = hi;
        buf.push(ch);
    }
    if !buf.is_empty() {
        job.append(
            &buf,
            0.0,
            TextFormat {
                font_id: if cur_hi { bold_font } else { normal_font },
                color: if cur_hi { accent } else { normal_color },
                ..Default::default()
            },
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_palette_evaluates_text_edit_before_enter_in_same_frame() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut cp = CachedPalette::new(true, "");
        let mut run_cmd = None;
        let mut focus_picker = true;

        // Frame 1: focus the TextEdit.
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut cp.inner.query)
                    .id(egui::Id::unique("test_cp_input"))
                    .return_key(None),
            );
            if std::mem::take(&mut focus_picker) {
                resp.request_focus();
            }
        });
        out1.textures_delta.clear();

        // Frame 2: type "toggle split" and press Enter in the exact same frame.
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Text("toggle split".into()));
        raw.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out2 = ctx.run_ui(raw, |ui| {
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            let resp = ui.add(
                egui::TextEdit::singleline(&mut cp.inner.query)
                    .id(egui::Id::unique("test_cp_input"))
                    .return_key(None),
            );
            if resp.changed() {
                cp.edited();
            }
            if enter {
                run_cmd = cp.picked();
            }
        });
        out2.textures_delta.clear();
        assert_eq!(run_cmd, Some(crate::ui::keys::Command::ToggleSplit));
        let _ = pal;
    }

    #[test]
    fn command_palette_enter_does_not_bleed_into_peek_picker_same_frame() {
        let dir = crate::testutil::repo("gui-enter-bleed");
        std::fs::write(dir.join("a.rs"), "fn alpha() {}\n").unwrap();
        crate::testutil::git(&dir, &["add", "a.rs"]);
        crate::testutil::git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.rs"), "fn alpha() { let beta = 1; }\n").unwrap();
        let files = crate::diff::load(&dir, &crate::git::Source::Worktree, None).unwrap();
        let mut r = crate::review::Review::new(files, false, crate::git::Source::Worktree);
        r.prepare_fast(&dir);

        let mut app = App::new_test(dir.to_path_buf(), r);
        app.open_command_palette("Peek definition");
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;

        // Frame 1: render palette so input gets focused and cache populates.
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.command_palette_overlay(ui.ctx(), &pal);
        });
        out1.textures_delta.clear();

        // Frame 2: press Enter to execute "Peek symbol" -> opens Peek::Pick, then run peek_overlay same frame.
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out2 = ctx.run_ui(raw, |ui| {
            app.command_palette_overlay(ui.ctx(), &pal);
            app.peek_overlay(ui.ctx(), &pal);
        });
        out2.textures_delta.clear();

        assert!(
            matches!(app.peek.popup, Some(Peek::Pick(_))),
            "Enter from Command Palette must open Peek::Pick without auto-picking a symbol on the same frame"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn modal_inputs_keep_focus_on_enter_with_no_matches() {
        let dir = crate::testutil::repo("gui-modal-focus");
        std::fs::write(dir.join("a.rs"), "fn alpha() {}\n").unwrap();
        crate::testutil::git(&dir, &["add", "a.rs"]);
        crate::testutil::git(&dir, &["commit", "-qm", "init"]);
        std::fs::write(dir.join("a.rs"), "fn alpha() { let beta = 1; }\n").unwrap();
        let files = crate::diff::load(&dir, &crate::git::Source::Worktree, None).unwrap();
        let mut r = crate::review::Review::new(files, false, crate::git::Source::Worktree);
        r.prepare_fast(&dir);

        let mut files = crate::diff::load(&dir, &crate::git::Source::Worktree, None).unwrap();
        let pal = Palette::GRAPHITE;
        for kind in [0u8, 1, 2] {
            let ctx = egui::Context::default();
            let r = crate::review::Review::new(
                std::mem::take(&mut files),
                false,
                crate::git::Source::Worktree,
            );
            let mut app = App::new_test(dir.to_path_buf(), r);
            if kind == 2 {
                app.r.prepare_fast(&dir);
            }
            let expected_id = match kind {
                0 => {
                    app.open_command_palette("zzzz_no_match");
                    egui::Id::unique("cmd_palette_input")
                }
                1 => {
                    app.open_quick_open();
                    app.quick_open.as_mut().unwrap().query = "zzzz_no_match".into();
                    egui::Id::unique("quick_open_input")
                }
                _ => {
                    app.trigger_peek_key();
                    if let Some(Peek::Pick(p)) = app.peek.popup.as_mut() {
                        p.query = "zzzz no match".into();
                    }
                    egui::Id::unique("peek_picker_input")
                }
            };
            let run_one = |app: &mut App, raw: egui::RawInput| {
                let mut out = ctx.run_ui(raw, |ui| match kind {
                    0 => app.command_palette_overlay(ui.ctx(), &pal),
                    1 => app.quick_open_overlay(ui.ctx(), &pal),
                    _ => app.peek_overlay(ui.ctx(), &pal),
                });
                out.textures_delta.clear();
            };
            run_one(&mut app, egui::RawInput::default());
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            run_one(&mut app, raw);
            assert!(
                ctx.memory(|m| m.has_focus(expected_id)),
                "modal {kind} TextEdit must retain focus after Enter with no matches"
            );
            files = app.r.files;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peek_overlay_truncates_long_paths_and_keeps_right_links_in_row() {
        let dir = crate::testutil::repo("gui-peek-truncate");
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        let long_sym = "very_long_symbol_name_".repeat(6);
        let long_path = "deep/nested/directory/structure/".repeat(4) + "file.rs";
        let hit = PeekHit {
            path: long_path.clone(),
            line: 42,
            text: "fn test() {}".into(),
            snippet: vec![(42, "fn test() {}".into())],
            is_def: true,
            diff_loc: Some((0, 0, Some(0))),
        };
        app.peek.popup = Some(Peek::View {
            tab: PeekTab::Definitions,
            selected: 0,
            result: crate::nav::PeekResult {
                symbol: long_sym,
                defs: vec![hit],
                refs: vec![],
                truncated: true,
            },
        });
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(720.0, 500.0))),
            ..Default::default()
        };
        let mut out1 = ctx.run_ui(raw.clone(), |ui| {
            app.peek_overlay(ui.ctx(), &pal);
        });
        out1.textures_delta.clear();
        let mut out = ctx.run_ui(raw, |ui| {
            app.peek_overlay(ui.ctx(), &pal);
        });
        out.textures_delta.clear();

        // Check that Esc close, Open in editor (e), Jump to diff (Enter), and in diff all remain within screen bounds [0, 720].
        let mut found_esc = false;
        let mut found_editor = false;
        let mut found_in_diff = false;
        fn walk(
            shape: &egui::Shape,
            found_esc: &mut bool,
            found_editor: &mut bool,
            found_in_diff: &mut bool,
        ) {
            match shape {
                egui::Shape::Text(t) => {
                    let s = t.galley.text();
                    let r = t.visual_bounding_rect();
                    if s.contains("Esc close") {
                        *found_esc = true;
                        assert!(r.right() <= 720.0, "Esc close pushed off-row: {r:?}");
                    }
                    if s.contains("Open in editor") {
                        *found_editor = true;
                        assert!(r.right() <= 720.0, "Open in editor pushed off-row: {r:?}");
                    }
                    if s == "in diff" {
                        *found_in_diff = true;
                        assert!(r.right() <= 720.0, "in diff badge pushed off-row: {r:?}");
                    }
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, found_esc, found_editor, found_in_diff);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.shapes {
            walk(
                &cs.shape,
                &mut found_esc,
                &mut found_editor,
                &mut found_in_diff,
            );
        }
        assert!(found_esc && found_editor && found_in_diff);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_palette_and_peek_picker_cache_matches_per_query() {
        let dir = crate::testutil::repo("gui-overlay-cache");
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let mut app = App::new_test(
            dir.to_path_buf(),
            crate::review::Review::new(vec![], false, crate::git::Source::Worktree),
        );
        app.open_command_palette("");
        for i in 0..3 {
            let mut raw = egui::RawInput::default();
            if i > 0 {
                raw.events.push(egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(raw, |ui| {
                app.command_palette_overlay(ui.ctx(), &pal);
            });
            out.textures_delta.clear();
        }
        assert_eq!(app.cmd_palette.as_ref().unwrap().recompute_count, 1);

        app.cmd_palette = None;
        app.peek.popup = Some(Peek::Pick(crate::nav::PeekPicker {
            query: String::new(),
            selected: 0,
            candidates: vec!["alpha".into(), "beta".into(), "gamma".into()],
        }));
        for i in 0..3 {
            let mut raw = egui::RawInput::default();
            if i > 0 {
                raw.events.push(egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(raw, |ui| {
                app.peek_overlay(ui.ctx(), &pal);
            });
            out.textures_delta.clear();
        }
        assert_eq!(app.peek.picker_recompute_count, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peek_snippet_long_line_extends_horizontally_without_wrapping() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let long_line = "x".repeat(200);
        let mut content_w = 0.0_f32;
        let mut content_h = 0.0_f32;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let sa = egui::ScrollArea::both()
                    .id_salt("test_peek_snippet")
                    .max_height(150.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        egui::Frame::new().show(ui, |ui| {
                            ui.set_min_width(400.0);
                            ui.set_min_height(18.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&long_line)
                                            .font(mono_light(12.0))
                                            .color(pal.text),
                                    )
                                    .extend(),
                                );
                            });
                        });
                    });
                content_w = sa.content_size.x;
                content_h = sa.content_size.y;
            });
        });
        out.textures_delta.clear();
        assert!(
            content_w > 600.0,
            "long snippet line should extend horizontally beyond 400px, got {content_w}"
        );
        assert!(
            content_h < 30.0,
            "single snippet line must not wrap vertically, got height {content_h}"
        );
    }
}
