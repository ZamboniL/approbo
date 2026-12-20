// SPDX-License-Identifier: GPL-3.0-or-later
//! One hunk in the Ledger layout: a quiet header on the canvas, an optional
//! single-line collapsible context strip, and a single crisp code surface with
//! an integrated left decision edge and attached note composer.

use super::code::{HScrollCmd, RulerMark, paint_hscroll_fades, rows_ui};
use super::icons::{self, Icon};
use super::theme::{Palette, mono_light, mono_medium, sans_semibold};
use super::widgets::{
    decision_bar, icon_button, measure_width, note_box_id, reason_chips, text_link,
};
use crate::diff::{self, Decision, FileHl, Hunk};
use crate::ui::keys::{self, Command};
use eframe::egui::{self, Align, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};

#[derive(Clone)]
pub(super) struct HunkCtx<'a> {
    pub pal: &'a Palette,
    pub hl: Option<&'a FileHl>,
    pub selected: bool,
    pub row_h: f32,
    pub char_w: f32,
    /// Line-number width, fixed per file so gutters line up.
    pub digits: usize,
    /// Longest line in the hunk/file, in characters.
    pub widest: f32,
    /// Content column width.
    pub content_w: f32,
    pub mono: &'a FontId,
    /// "2/3", when the file has more than one hunk.
    pub label: Option<String>,
    /// The file is rejected as a whole, so its reason covers this hunk.
    pub file_reason: bool,
    pub focus_note: bool,
    /// Side-by-side: old on the left, new on the right.
    pub split: bool,
    /// Fraction of the code surface width given to the left pane in split view.
    pub split_ratio: f32,
    /// Soft-wrap long code lines to fit the pane width instead of scrolling horizontally.
    pub wrap: bool,
    /// Synchronize horizontal scroll across split panes and hunks of the same file.
    pub sync_scroll: bool,
    /// One-shot keyboard horizontal scroll command for this hunk, if selected.
    pub hscroll_cmd: Option<HScrollCmd>,
    /// Unchanged code between hunks (full-file view): drawn quieter.
    pub gap: bool,
    /// Lines picked for a comment in this hunk (first, last), and the line cursor.
    pub picked: Option<(usize, usize)>,
    pub cursor: Option<usize>,
    /// Scroll the line cursor into view.
    pub scroll_to_cursor: bool,
    /// Focus this line comment's text box.
    pub focus_comment: Option<usize>,
    /// How much of the view's top pinned headers cover, so line-mode scrolls
    /// stay visible beneath them.
    pub pinned_h: f32,
    /// Viewport y where the sticky hunk header pins (just below the sticky file header).
    pub pin_y: f32,
    /// Whether the user hid this hunk's note composer to gain reading room.
    pub note_hidden: bool,
    /// Flags, agent notes, and earlier feedback about this hunk.
    pub notes: Vec<CardNote>,
    /// Whether the hunk's context strip is expanded.
    pub notes_expanded: bool,
    /// Saved reasons to pick from for an empty note.
    pub reasons: &'a [String],
    /// Unique salt for horizontal scroll area per hunk.
    pub id_salt: (usize, usize),
    /// Active compiled in-diff search query, if any.
    pub search: Option<&'a crate::search::CompiledSearch>,
    /// Sorted line indices within this hunk that match `search`.
    pub search_lines: &'a [usize],
    /// Line index in this hunk of the currently focused search match, if any.
    pub active_match: Option<usize>,
    /// Which of `active_match`'s search matches is the current one.
    pub active_nth: Option<usize>,
    /// Scroll `active_match` into view on this frame.
    pub scroll_to_match: bool,
    /// Identifier softly highlighted across this file (click or select).
    pub highlight_ident: Option<&'a str>,
    /// Whether this hunk's code body is folded (e.g. pure moved/mechanical hunk).
    pub collapsed: bool,
    /// Optional mechanical/move banner label (`↔ moved from ...`, `≈ formatting only`).
    pub mechanical_banner: Option<String>,
    /// Whether this multi-change hunk can be split at internal context lines (`p`).
    pub can_split: bool,
    /// Scope label while the inline suggested-edit buffer is open on this hunk.
    pub suggest_label: Option<String>,
    /// Index in `h.suggestions` currently open inside the inline editor.
    pub suggest_editing: Option<usize>,
    /// Focus the inline suggested-edit box on this frame.
    pub focus_suggest: bool,
    /// The file's bytes, for the image preview under a binary file's hunk.
    pub preview: Option<super::preview::Input<'a>>,
}

/// A piece of context attached to a hunk or file (agent note, flag, prior feedback).
#[derive(Clone)]
pub(super) struct CardNote {
    pub icon: Icon,
    pub color: egui::Color32,
    pub text: String,
    pub tip: Option<String>,
    /// Shown in full even while the strip is folded: an item of your last review
    /// and the agent's reply to it read as one thread, and folding the reply away
    /// would hide the answer you came back for.
    pub keep: bool,
}

impl HunkCtx<'_> {
    pub fn is_picked(&self, li: usize) -> bool {
        self.picked.is_some_and(|(a, b)| (a..=b).contains(&li))
    }
}

pub(super) struct HunkOut {
    pub rect: Rect,
    /// The hunk's header row rect, used to pin it while scrolling.
    pub head: Rect,
    pub clicked: bool,
    pub action: Option<Decision>,
    pub clear: bool,
    pub toggle_notes: bool,
    pub toggle_note_hide: bool,
    /// Clicked the expand/collapse banner of a moved or mechanical hunk.
    pub toggle_fold: bool,
    /// A line number was clicked or dragged: `(line, extend)`.
    pub line_click: Option<(usize, bool)>,
    /// A line comment's Delete button was clicked.
    pub remove_comment: Option<usize>,
    /// Clicked `Split` in the hunk header.
    pub split: bool,
    /// Open the inline suggested-edit buffer (`None` = new/hunk-level, `Some(si)` = edit `si`).
    pub suggest_open: Option<Option<usize>>,
    /// Apply/commit the active suggested edit on this hunk.
    pub suggest_commit: bool,
    /// Discard edits in the active suggested-edit buffer without saving.
    pub suggest_discard: bool,
    /// Delete saved suggestion `si`.
    pub suggest_remove: Option<usize>,
    /// Dragged or double-clicked the split-view divider to a new left-pane ratio.
    pub split_ratio: Option<f32>,
    /// Exact vertical spans of changed/accented rows for the overview ruler.
    pub ruler_marks: Vec<RulerMark>,
    /// Target row rect to scroll into view in the outer vertical diff ScrollArea.
    pub scroll_target: Option<(Rect, Option<Align>)>,
}

/// Actions from a pinned sticky hunk header (and its sticky note composer).
#[derive(Default)]
pub(super) struct PinnedOut {
    pub clicked: bool,
    pub action: Option<Decision>,
    pub clear: bool,
    pub toggle_note_hide: bool,
    pub split: bool,
    pub suggest_open: bool,
}

#[derive(Default)]
struct HeaderOut {
    action: Option<Decision>,
    toggle_note_hide: bool,
    split: bool,
    suggest_open: bool,
}

fn note_height_id(salt: (usize, usize)) -> egui::Id {
    egui::Id::unique(("hunk_note_h", salt.0, salt.1))
}

fn has_hunk_note(d: Decision) -> bool {
    !matches!(d, Decision::Pending | Decision::Approve)
}

pub(super) fn hunk_ui(
    ui: &mut egui::Ui,
    h: &mut Hunk,
    suggest_buf: Option<&mut String>,
    c: HunkCtx,
) -> HunkOut {
    let pal = c.pal;
    let mut out = HunkOut {
        rect: Rect::NOTHING,
        head: Rect::NOTHING,
        clicked: false,
        action: None,
        clear: false,
        toggle_notes: false,
        toggle_note_hide: false,
        toggle_fold: false,
        line_click: None,
        remove_comment: None,
        split: false,
        suggest_open: None,
        suggest_commit: false,
        suggest_discard: false,
        suggest_remove: None,
        split_ratio: None,
        ruler_marks: Vec::new(),
        scroll_target: None,
    };

    let inner = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;

        let mut hdr = HeaderOut::default();
        let head = hunk_header(ui, h, &c, &mut hdr);
        out.action = hdr.action;
        out.toggle_note_hide = hdr.toggle_note_hide;
        out.split = hdr.split;
        if hdr.suggest_open {
            out.suggest_open = Some(None);
        }

        let show_note = has_hunk_note(h.decision) && !c.note_hidden;
        let will_pin = head.top() < c.pin_y + 8.0;
        let h_id = note_height_id(c.id_salt);
        let cached_note_h = ui.ctx().data(|d| d.get_temp::<f32>(h_id)).unwrap_or(114.0);

        // Hunk note composer right beneath the header (so clicking Reject/Comment/Ask
        // opens the text box immediately without scrolling). When the header is
        // pinned, reserve its exact height in-flow so the code never jumps while the
        // real TextEdit renders inside the sticky overlay with the same Id.
        if show_note {
            if will_pin {
                ui.allocate_space(vec2(c.content_w, cached_note_h));
            } else {
                let nr = hunk_note(ui, h, &c, &mut out.clear, &mut out.toggle_note_hide);
                ui.ctx().data_mut(|d| d.insert_temp(h_id, nr.height()));
            }
        }

        let sticky_note_h = if show_note { cached_note_h + 14.0 } else { 0.0 };
        let c_rows = HunkCtx {
            pinned_h: c.pinned_h + head.height() + 16.0 + sticky_note_h,
            ..c.clone()
        };

        if !c.notes.is_empty() && context_strip(ui, &c.notes, c.notes_expanded, c.content_w, pal) {
            out.toggle_notes = true;
        }

        let border_col = if c.selected { pal.faint } else { pal.border };
        egui::Frame::new()
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, border_col))
            .corner_radius(7)
            .inner_margin(egui::Margin::same(1))
            .show(ui, |ui| {
                ui.set_width(c.content_w - 2.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if let Some(banner) = &c.mechanical_banner {
                    let verb = if c.collapsed { "expand" } else { "collapse" };
                    let action_text = match keys::key(Command::ToggleHunkFold) {
                        Some(k) => format!("Click or press {k} to {verb}"),
                        None => format!("Click to {verb}"),
                    };
                    let resp = egui::Frame::new()
                        .fill(pal.subtle)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_width(c.content_w - 26.0);
                            ui.horizontal(|ui| {
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(action_text)
                                            .font(FontId::proportional(11.0))
                                            .color(pal.faint),
                                    );
                                    ui.with_layout(
                                        egui::Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(banner)
                                                        .font(FontId::proportional(12.0))
                                                        .color(pal.muted),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                });
                            });
                        })
                        .response
                        .interact(Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.clicked() {
                        out.toggle_fold = true;
                        out.clicked = true;
                    }
                    if c.collapsed {
                        return;
                    }
                }
                ui.add_space(5.0);
                if !h.lines.iter().any(diff::DLine::is_code) {
                    // A binary file's summary, a mode change: one line of prose
                    // with no line numbers, so no gutter, and one copy in split view.
                    if placeholder_rows(ui, h, &c) {
                        out.clicked = true;
                    }
                } else if c_rows.split || c_rows.wrap {
                    hunk_rows(ui, h, &c_rows, &mut out);
                } else {
                    let prev_id = unified_hscroll_prev_id(c.id_salt);
                    let prev = ui.ctx().data(|d| d.get_temp::<f32>(prev_id)).unwrap_or(0.0);
                    let mut area = egui::ScrollArea::horizontal()
                        .id_salt(("hunk_x", c.id_salt.0, c.id_salt.1))
                        .auto_shrink([false, true]);
                    if let Some(cmd) = c_rows.hscroll_cmd {
                        let target = match cmd {
                            HScrollCmd::Delta(dx) => (prev + dx).max(0.0),
                            HScrollCmd::Home => 0.0,
                        };
                        area = area.horizontal_scroll_offset(target);
                    }
                    let scroll_out = area.show(ui, |ui| {
                        hunk_rows(ui, h, &c_rows, &mut out);
                    });
                    let cur = scroll_out.state.clamped_offset().x;
                    let max_scroll =
                        (scroll_out.content_size.x - scroll_out.inner_rect.width()).max(0.0);
                    paint_hscroll_fades(ui.painter(), scroll_out.inner_rect, cur, max_scroll, pal);
                    ui.ctx().data_mut(|d| d.insert_temp(prev_id, cur));
                }
                ui.add_space(5.0);
                if let Some(p) = c.preview
                    && super::preview::show(ui, p, pal, c.content_w - 2.0)
                {
                    out.clicked = true;
                }
            });

        for (si, sug) in h.suggestions.iter().enumerate() {
            if c.suggest_editing == Some(si) {
                continue;
            }
            let diff_text = diff::format_suggested_diff(h, sug);
            if diff_text.is_empty() {
                continue;
            }
            let scope = h.suggest_scope(sug.range);
            suggested_card_ui(ui, &scope, &diff_text, si, c.content_w, pal, &mut out);
        }
        if let (Some(label), Some(buf)) = (&c.suggest_label, suggest_buf) {
            suggest_editor_ui(ui, buf, label, &c, &mut out);
        }
        head
    });

    out.rect = inner.response.rect;
    out.head = inner.inner;
    out
}

/// Child UI positioned at `at` for a sticky header, drawn after what it covers so
/// both its paint and pointer interactions sit on top.
pub(super) fn pinned_ui(
    ui: &mut egui::Ui,
    at: Rect,
    salt: impl std::hash::Hash + std::fmt::Debug,
) -> egui::Ui {
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(at)
            .id_salt(salt)
            .layout(egui::Layout::top_down(Align::Min)),
    )
}

/// Draw the hunk's sticky header (and its note composer when open) pinned at
/// `pin_y` while its code scrolls underneath.
pub(super) fn pinned_hunk_header(
    ui: &mut egui::Ui,
    h: &mut Hunk,
    c: &HunkCtx,
    head_rect: Rect,
    hunk_bottom: f32,
    backdrop_x: egui::Rangef,
) -> PinnedOut {
    let pal = c.pal;
    let show_note = has_hunk_note(h.decision) && !c.note_hidden;
    let h_id = note_height_id(c.id_salt);
    let cached_note_h = ui.ctx().data(|d| d.get_temp::<f32>(h_id)).unwrap_or(114.0);
    let total_h = head_rect.height() + 16.0 + if show_note { cached_note_h + 12.0 } else { 0.0 };
    let y = c.pin_y.min(hunk_bottom - total_h);
    let at = Rect::from_x_y_ranges(head_rect.x_range(), y..=y + total_h);
    let backdrop = Rect::from_x_y_ranges(backdrop_x, at.y_range());

    let mut out = PinnedOut::default();
    let mut pui = pinned_ui(ui, at, ("pinned_hunk", c.id_salt.0, c.id_salt.1));
    out.clicked = pui
        .interact(backdrop, pui.scope_id().with("bg"), Sense::click())
        .clicked();
    let p = pui.painter().clone();
    p.rect_filled(backdrop, 0, pal.canvas);
    p.hline(at.x_range(), at.bottom(), Stroke::new(1.0, pal.border_soft));

    pui.spacing_mut().item_spacing.y = 8.0;
    pui.add_space(8.0);
    let mut hdr = HeaderOut::default();
    hunk_header(&mut pui, h, c, &mut hdr);
    out.action = hdr.action;
    out.toggle_note_hide = hdr.toggle_note_hide;
    out.split = hdr.split;
    out.suggest_open = hdr.suggest_open;
    if show_note {
        let nr = hunk_note(&mut pui, h, c, &mut out.clear, &mut out.toggle_note_hide);
        ui.ctx().data_mut(|d| d.insert_temp(h_id, nr.height()));
    }
    out
}

/// Quiet single-line header on the canvas: hunk counter (and function context, if
/// any) on the left; always-visible `Approve | Reject | Comment | Ask` bar on right.
fn hunk_header(ui: &mut egui::Ui, h: &Hunk, c: &HunkCtx, hdr: &mut HeaderOut) -> Rect {
    let pal = c.pal;
    let has_code = h.lines.iter().any(diff::DLine::is_code);
    ui.allocate_ui_with_layout(
        vec2(c.content_w, 28.0),
        egui::Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            // The decision bar goes in first, from the right, so the hunk's
            // context gets only the room it leaves.
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if let Some(d) = decision_bar(ui, h.decision, pal) {
                    hdr.action = Some(d);
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(l) = &c.label {
                        let col = if c.selected { pal.text } else { pal.muted };
                        ui.label(RichText::new(l).font(mono_medium(11.5)).color(col));
                    }

                    let note_link = |ui: &mut egui::Ui| {
                        if !(has_hunk_note(h.decision) && c.note_hidden) {
                            return false;
                        }
                        let col = pal.decision_color(h.decision);
                        let label = if h.note.trim().is_empty() {
                            "Add note"
                        } else {
                            "Show note"
                        };
                        text_link(ui, label, col, pal.text)
                            .on_hover_text("Expand the note box for this hunk")
                            .clicked()
                    };

                    let action_links = |ui: &mut egui::Ui| -> (bool, bool, bool) {
                        let mut note_clicked = false;
                        let mut split_clicked = false;
                        let mut suggest_clicked = false;
                        if h.has_line_decisions() {
                            ui.label(
                                RichText::new("partial")
                                    .font(mono_medium(11.0))
                                    .color(pal.amber),
                            )
                            .on_hover_text(
                                "Some lines decided individually (a/r in line mode, x clears)",
                            );
                        }
                        if c.can_split
                            && text_link(ui, "Split", pal.faint, pal.text)
                                .on_hover_text(keys::with_key(
                                    "Split multi-change hunk at internal context",
                                    Command::SplitHunk,
                                ))
                                .clicked()
                        {
                            split_clicked = true;
                        }
                        if has_code
                            && text_link(ui, "Suggest", pal.faint, pal.text)
                                .on_hover_text(keys::with_key(
                                    "Suggest an inline edit without touching disk",
                                    Command::SuggestEdit,
                                ))
                                .clicked()
                        {
                            suggest_clicked = true;
                        }
                        if note_link(ui) {
                            note_clicked = true;
                        }
                        (note_clicked, split_clicked, suggest_clicked)
                    };

                    let ctx_tail = hunk_context(&h.header);
                    if !ctx_tail.is_empty() {
                        // Leave room for trailing action links and badges.
                        let link_w = measure_width(ui, |ui| {
                            let _ = action_links(ui);
                        });
                        let gap = if link_w > 0.0 { 8.0 } else { 0.0 };
                        let room = ui.available_width() - link_w - gap;
                        ui.scope(|ui| {
                            ui.set_max_width(room.max(0.0));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(ctx_tail)
                                        .font(mono_light(11.5))
                                        .color(pal.muted),
                                )
                                .truncate(),
                            );
                        });
                    }

                    let (note_clicked, split_clicked, suggest_clicked) = action_links(ui);
                    if note_clicked {
                        hdr.toggle_note_hide = true;
                    }
                    if split_clicked {
                        hdr.split = true;
                    }
                    if suggest_clicked {
                        hdr.suggest_open = true;
                    }
                });
            });
        },
    )
    .response
    .rect
}

/// The lines of a hunk with nothing but placeholders, as text. Returns whether
/// they were clicked.
fn placeholder_rows(ui: &mut egui::Ui, h: &Hunk, c: &HunkCtx) -> bool {
    let pal = c.pal;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 4))
        .show(ui, |ui| {
            ui.set_width(c.content_w - 30.0);
            for l in &h.lines {
                ui.add(
                    egui::Label::new(
                        RichText::new(&l.text)
                            .font(FontId::proportional(13.0))
                            .color(pal.text),
                    )
                    .wrap()
                    .selectable(false),
                );
            }
        })
        .response
        .interact(Sense::click())
        .clicked()
}

/// Function/heading context git places after the closing `@@`, or the plain
/// label of a placeholder hunk (`"mode changed"`). A binary file's hunk has
/// none: its summary line says what it is.
fn hunk_context(header: &str) -> &str {
    if header == diff::BINARY {
        return "";
    }
    if let Some(rest) = header.strip_prefix("@@") {
        if let Some(end) = rest.find("@@") {
            return header[2 + end + 2..].trim();
        }
        return "";
    }
    header.trim()
}

/// Single-line collapsible strip for agent notes, risk flags, and prior feedback.
/// Returns true if clicked to toggle expansion.
fn context_strip(
    ui: &mut egui::Ui,
    notes: &[CardNote],
    expanded: bool,
    width: f32,
    pal: &Palette,
) -> bool {
    let mut toggled = false;
    let resp = ui
        .scope_builder(
            egui::UiBuilder::new().sense(if expanded {
                Sense::hover()
            } else {
                Sense::click()
            }),
            |ui| {
                egui::Frame::new()
                    .fill(pal.subtle)
                    .stroke(Stroke::new(1.0, pal.border_soft))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.set_width(width - 24.0);
                        let kept = notes.iter().skip(1).filter(|n| n.keep).count();
                        let threaded = notes[0].keep || kept > 0;
                        if expanded {
                            let all: Vec<&CardNote> = notes.iter().collect();
                            toggled |= wrapped_notes(ui, &all, "less", true, pal);
                        } else if threaded {
                            // The thread shows in full; only the rest folds.
                            let shown: Vec<&CardNote> = notes
                                .iter()
                                .enumerate()
                                .filter(|(i, n)| *i == 0 || n.keep)
                                .map(|(_, n)| n)
                                .collect();
                            let more_count = notes.len() - shown.len();
                            let link = if more_count > 0 {
                                format!("+{more_count} more")
                            } else {
                                String::new()
                            };
                            toggled |= wrapped_notes(ui, &shown, &link, false, pal);
                        } else {
                            let first = &notes[0];
                            let more_count = notes.len().saturating_sub(1);
                            let toggle_label = if more_count > 0 {
                                format!("+{more_count} more")
                            } else {
                                "more".into()
                            };
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                icons::label(ui, first.icon, first.color);
                                let text_room = (ui.available_width() - 56.0).max(80.0);
                                ui.scope(|ui| {
                                    ui.set_max_width(text_room);
                                    let lbl = ui.add(
                                        egui::Label::new(
                                            RichText::new(&first.text)
                                                .size(12.0)
                                                .color(first.color),
                                        )
                                        .truncate()
                                        .selectable(false)
                                        .sense(Sense::hover()),
                                    );
                                    if let Some(t) = &first.tip {
                                        lbl.on_hover_text(RichText::new(t).monospace().size(11.5));
                                    }
                                });
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    if text_link(ui, &toggle_label, pal.faint, pal.text).clicked() {
                                        toggled = true;
                                    }
                                });
                            });
                        }
                    });
            },
        )
        .response;

    if !expanded && resp.clicked() {
        toggled = true;
    }
    toggled
}

/// `notes` one under another, wrapped in full, with `link` (if any) at the right
/// of the first. True when the link was clicked.
fn wrapped_notes(
    ui: &mut egui::Ui,
    notes: &[&CardNote],
    link: &str,
    selectable: bool,
    pal: &Palette,
) -> bool {
    let mut clicked = false;
    ui.spacing_mut().item_spacing.y = 5.0;
    for (i, n) in notes.iter().enumerate() {
        let note = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            icons::label(ui, n.icon, n.color);
            let lbl = ui.add(
                egui::Label::new(RichText::new(&n.text).size(12.0).color(n.color))
                    .wrap()
                    .selectable(selectable),
            );
            if let Some(t) = &n.tip {
                lbl.on_hover_text(RichText::new(t).monospace().size(11.5));
            }
        };
        if i > 0 || link.is_empty() {
            ui.horizontal(note);
            continue;
        }
        // The link goes in first, from the right, so the first note wraps before
        // it instead of running under it.
        ui.with_layout(egui::Layout::right_to_left(Align::Min), |ui| {
            if text_link(ui, link, pal.faint, pal.text).clicked() {
                clicked = true;
            }
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::left_to_right(Align::Min), note);
        });
    }
    clicked
}

/// The rows, cut after each line that ends a comment so the comment sits under it.
fn hunk_rows(ui: &mut egui::Ui, h: &mut Hunk, c: &HunkCtx, out: &mut HunkOut) {
    let rows: Vec<diff::Pair> = if c.split {
        diff::split_pairs(&h.lines)
    } else {
        (0..h.lines.len()).map(|i| (Some(i), Some(i))).collect()
    };
    let mut commented = vec![false; h.lines.len()];
    for cm in &h.comments {
        for flag in commented.iter_mut().take(cm.last + 1).skip(cm.first) {
            *flag = true;
        }
    }
    let mut start = 0;
    for r in 0..rows.len() {
        let (a, b) = rows[r];
        let ends: Vec<usize> = (0..h.comments.len())
            .filter(|&ci| [a, b].contains(&Some(h.comments[ci].last)))
            .collect();
        if ends.is_empty() && r + 1 < rows.len() {
            continue;
        }
        let rows_out = rows_ui(
            ui,
            &h.lines,
            &rows[start..=r],
            c,
            &commented,
            (start == 0, r + 1 == rows.len()),
        );
        out.clicked |= rows_out.clicked;
        out.line_click = out.line_click.or(rows_out.line);
        out.split_ratio = out.split_ratio.or(rows_out.split_ratio);
        out.ruler_marks.extend(rows_out.ruler_marks);
        out.scroll_target = out.scroll_target.or(rows_out.scroll_target);
        start = r + 1;
        for ci in ends {
            if comment_ui(ui, h, ci, c) {
                out.remove_comment = Some(ci);
            }
        }
    }
}

/// Inline feedback composer sitting directly beneath the hunk header (and sticky
/// alongside it when scrolling through a long hunk).
fn hunk_note(
    ui: &mut egui::Ui,
    h: &mut Hunk,
    c: &HunkCtx,
    clear: &mut bool,
    hide: &mut bool,
) -> Rect {
    let pal = c.pal;
    let col = pal.decision_color(h.decision);
    let border = match h.decision {
        Decision::Reject => pal.red_bd,
        Decision::Comment => pal.amber_bd,
        _ => pal.border,
    };

    egui::Frame::new()
        .fill(pal.subtle)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(7)
        .inner_margin(egui::Margin {
            left: 14,
            right: 14,
            top: 10,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_width(c.content_w - 30.0);
            ui.spacing_mut().item_spacing.y = 7.0;

            let has_lines = !h.comments.is_empty();
            let (heading, hint, rows) = match h.decision {
                Decision::Reject if c.file_reason => (
                    "Rejected with the whole file",
                    "Covered by the file's reason. Optional: extra detail",
                    1,
                ),
                Decision::Reject => (
                    "Why this hunk is rejected",
                    if has_lines {
                        "Optional with line comments: a reason for the whole hunk"
                    } else {
                        "Why is it rejected? What should it do instead?"
                    },
                    2,
                ),
                Decision::Ask => (
                    "Question for the agent (code stays unchanged)",
                    if has_lines {
                        "Optional: a question about the whole hunk"
                    } else {
                        "What do you want to know?"
                    },
                    2,
                ),
                Decision::Comment => (
                    "Comment on this hunk",
                    if has_lines {
                        "Optional: about the whole hunk"
                    } else {
                        "A comment, sent to the agent"
                    },
                    2,
                ),
                Decision::Pending | Decision::Approve => return,
            };

            ui.horizontal(|ui| {
                ui.label(RichText::new(heading).font(sans_semibold(12.0)).color(col));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if text_link(ui, "Clear", pal.faint, pal.text)
                        .on_hover_text(keys::with_key("Clear this hunk's decision", Command::Clear))
                        .clicked()
                    {
                        *clear = true;
                    }
                    if text_link(ui, "Hide", pal.faint, pal.text)
                        .on_hover_text("Collapse this note box while reading")
                        .clicked()
                    {
                        *hide = true;
                    }
                });
            });

            let id = egui::Id::unique(("hunk_note_edit", c.id_salt.0, c.id_salt.1));
            let r = note_box_id(ui, id, &mut h.note, hint, pal.border, pal, rows);
            if c.focus_note {
                r.request_focus();
            }
            if h.decision != Decision::Ask && !(h.decision == Decision::Reject && c.file_reason) {
                reason_chips(ui, c.reasons, &mut h.note, pal);
            }
        })
        .response
        .rect
}

/// A saved suggested-edit diff card attached under a hunk.
fn suggested_card_ui(
    ui: &mut egui::Ui,
    scope: &str,
    diff_text: &str,
    si: usize,
    content_w: f32,
    pal: &Palette,
    out: &mut HunkOut,
) {
    egui::Frame::new()
        .fill(pal.green_bg)
        .stroke(Stroke::new(1.0, pal.green_bd))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width((content_w - 26.0).max(0.0));
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if icon_button(ui, Icon::Trash, "Delete this suggested edit", false, pal).clicked()
                {
                    out.suggest_remove = Some(si);
                }
                if text_link(ui, "Edit", pal.muted, pal.text)
                    .on_hover_text(keys::with_key("Edit this suggestion", Command::SuggestEdit))
                    .clicked()
                {
                    out.suggest_open = Some(Some(si));
                }
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Suggested edit · {scope}"))
                                .font(sans_semibold(11.5))
                                .color(pal.green),
                        )
                        .truncate(),
                    );
                });
            });
            for line in diff_text.lines() {
                let col = if line.starts_with('+') {
                    pal.green
                } else if line.starts_with('-') {
                    pal.red
                } else {
                    pal.muted
                };
                ui.label(RichText::new(line).font(mono_light(11.5)).color(col));
            }
        });
}

/// Inline multi-line buffer for drafting a suggested edit (`E`).
fn suggest_editor_ui(
    ui: &mut egui::Ui,
    buf: &mut String,
    label: &str,
    c: &HunkCtx,
    out: &mut HunkOut,
) {
    let pal = c.pal;
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.blue))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width((c.content_w - 26.0).max(0.0));
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if super::widgets::toggle_button(ui, "Apply", None, true, true, pal)
                    .on_hover_text("Save this suggested edit to feedback")
                    .clicked()
                {
                    out.suggest_commit = true;
                }
                if text_link(ui, "Discard", pal.muted, pal.red)
                    .on_hover_text("Discard edits in this buffer")
                    .clicked()
                {
                    out.suggest_discard = true;
                }
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "Suggest edit · {label}  (sent as diff; files on disk unchanged)"
                            ))
                            .font(sans_semibold(11.5))
                            .color(pal.blue),
                        )
                        .truncate(),
                    );
                });
            });
            let id = egui::Id::unique(("suggest_edit_box", c.id_salt.0, c.id_salt.1));
            let rows = buf.lines().count().max(1).clamp(3, 14);
            let resp = ui.add(
                egui::TextEdit::multiline(buf)
                    .id(id)
                    .code_editor()
                    .font(c.mono.clone())
                    .desired_width(f32::INFINITY)
                    .desired_rows(rows),
            );
            if c.focus_suggest {
                resp.request_focus();
            }
            if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                out.suggest_commit = true;
            }
        });
}

/// A line comment rendered inline beneath the line it ends on.
fn comment_ui(ui: &mut egui::Ui, h: &mut Hunk, ci: usize, c: &HunkCtx) -> bool {
    let pal = c.pal;
    let label = h.lines_label(h.comments[ci].first, h.comments[ci].last);
    let mut delete = false;
    let rect_before = ui.cursor().top();
    egui::Frame::new()
        .fill(pal.amber_bg)
        .inner_margin(egui::Margin {
            left: 16,
            right: 14,
            top: 8,
            bottom: 10,
        })
        .show(ui, |ui| {
            ui.set_max_width(c.content_w - 32.0);
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::label(ui, Icon::Bubble, pal.amber);
                ui.label(
                    RichText::new(&label)
                        .font(mono_medium(11.5))
                        .color(pal.amber),
                )
                .on_hover_text(format!("Comment on {label}"));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    delete =
                        icon_button(ui, Icon::Trash, "Delete this comment", false, pal).clicked();
                });
            });
            let cm = &h.comments[ci];
            let dup = h.comments[..ci]
                .iter()
                .filter(|x| (x.first, x.last) == (cm.first, cm.last))
                .count();
            let id = comment_edit_id(c.id_salt, cm.first, cm.last, dup);
            let r = note_box_id(
                ui,
                id,
                &mut h.comments[ci].text,
                "Sent to the agent with these lines",
                pal.amber_bd,
                pal,
                2,
            );
            if c.focus_comment == Some(ci) {
                r.request_focus();
            }
        });
    let rect_after = ui.cursor().top();
    let x = ui.max_rect().x_range();
    ui.painter()
        .hline(x, rect_before, Stroke::new(1.0, pal.amber_bd));
    ui.painter()
        .hline(x, rect_after, Stroke::new(1.0, pal.amber_bd));
    delete
}

/// Stable ID for a line-comment editor so deleting an earlier comment does not
/// shift `TextEditState` onto the following comment.
fn comment_edit_id(id_salt: (usize, usize), first: usize, last: usize, dup: usize) -> egui::Id {
    egui::Id::unique(("comment_edit", id_salt.0, id_salt.1, first, last, dup))
}

/// Not keyed by `cache_gen`: highlighting finishing would scroll every hunk back to
/// the left edge.
fn unified_hscroll_prev_id(id_salt: (usize, usize)) -> egui::Id {
    egui::Id::unique(("unified_hscroll_prev", id_salt.0, id_salt.1))
}

/// Small fold triangle for a file heading (`▸` / `▾`).
pub(super) fn fold_arrow(ui: &mut egui::Ui, collapsed: bool, pal: &Palette) -> egui::Response {
    let (r, arrow) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::click());
    let c = r.center();
    let pts = if collapsed {
        vec![
            pos2(c.x - 2.5, c.y - 4.0),
            pos2(c.x + 3.5, c.y),
            pos2(c.x - 2.5, c.y + 4.0),
        ]
    } else {
        vec![
            pos2(c.x - 4.0, c.y - 2.5),
            pos2(c.x + 4.0, c.y - 2.5),
            pos2(c.x, c.y + 3.5),
        ]
    };
    let col = if arrow.hovered() { pal.text } else { pal.faint };
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
    let tip = keys::with_key(
        if collapsed { "Unfold" } else { "Fold" },
        Command::ToggleFold,
    );
    arrow
        .on_hover_text(tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn hunk_context_extracts_tail_and_preserves_placeholders() {
        assert_eq!(hunk_context("@@ -10,5 +10,6 @@ fn refill()"), "fn refill()");
        assert_eq!(hunk_context("@@ -10,5 +10,6 @@"), "");
        assert_eq!(hunk_context("mode changed"), "mode changed");
        assert_eq!(hunk_context("binary file"), "");
    }

    #[test]
    fn suggest_editor_keeps_apply_and_discard_within_narrow_viewport() {
        use super::super::theme::Palette;
        use super::{HunkCtx, HunkOut, suggest_editor_ui};
        use eframe::egui;

        let ctx = egui::Context::default();
        let mono = egui::FontId::monospace(12.0);
        let reasons: Vec<String> = Vec::new();
        let narrow_w = 240.0;
        let c = HunkCtx {
            pal: &Palette::GRAPHITE,
            hl: None,
            selected: true,
            row_h: 20.0,
            char_w: 7.0,
            digits: 3,
            widest: 20.0,
            content_w: narrow_w,
            mono: &mono,
            label: None,
            file_reason: false,
            focus_note: false,
            split: false,
            split_ratio: 0.5,
            wrap: false,
            sync_scroll: false,
            hscroll_cmd: None,
            gap: false,
            picked: None,
            cursor: None,
            scroll_to_cursor: false,
            focus_comment: None,
            pinned_h: 0.0,
            pin_y: 0.0,
            note_hidden: false,
            notes: Vec::new(),
            notes_expanded: false,
            reasons: &reasons,
            id_salt: (0, 0),
            search: None,
            search_lines: &[],
            active_match: None,
            active_nth: None,
            scroll_to_match: false,
            highlight_ident: None,
            collapsed: false,
            mechanical_banner: None,
            can_split: false,
            suggest_label: Some("very long hunk scope label".into()),
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };
        let mut buf = "let x = 1;".to_owned();
        let mut out = HunkOut {
            rect: egui::Rect::NOTHING,
            head: egui::Rect::NOTHING,
            clicked: false,
            action: None,
            clear: false,
            toggle_notes: false,
            toggle_note_hide: false,
            toggle_fold: false,
            line_click: None,
            remove_comment: None,
            split: false,
            suggest_open: None,
            suggest_commit: false,
            suggest_discard: false,
            suggest_remove: None,
            split_ratio: None,
            scroll_target: None,
            ruler_marks: Vec::new(),
        };
        let mut frame_rect = egui::Rect::NOTHING;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(narrow_w, 300.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_max_width(narrow_w);
                let resp = ui.scope(|ui| {
                    suggest_editor_ui(
                        ui,
                        &mut buf,
                        "lines 10-42 of src/very/long/path.rs",
                        &c,
                        &mut out,
                    );
                });
                frame_rect = resp.response.rect;
            });
        });
        full.textures_delta.clear();
        assert!(
            frame_rect.width() <= narrow_w + 1.0,
            "suggest editor must not overflow narrow layout: got width {}",
            frame_rect.width()
        );
    }

    #[test]
    fn folded_context_strip_keeps_a_feedback_thread_in_full() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let note = |text: &str, keep: bool| CardNote {
            icon: Icon::Message,
            color: pal.muted,
            text: text.into(),
            tip: None,
            keep,
        };
        let drawn = |notes: &[CardNote]| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    context_strip(ui, notes, false, 400.0, &pal);
                });
            });
            out.textures_delta.clear();
            fn texts(shape: &egui::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                    _ => {}
                }
            }
            let mut v = Vec::new();
            for cs in &out.shapes {
                texts(&cs.shape, &mut v);
            }
            v
        };
        let thread = [
            note("F1 You asked: why?", true),
            note("↳ Agent answered: because", true),
            note("a risk flag", false),
        ];
        let v = drawn(&thread);
        assert!(
            v.iter().any(|t| t.contains("Agent answered: because")),
            "{v:?}"
        );
        assert!(v.iter().any(|t| t == "+1 more"), "{v:?}");
        assert!(!v.iter().any(|t| t.contains("risk flag")), "{v:?}");
        // Without a thread, only the first note shows.
        let v = drawn(&[note("first", false), note("second", false)]);
        assert!(!v.iter().any(|t| t.contains("second")), "{v:?}");
        assert!(v.iter().any(|t| t == "+1 more"), "{v:?}");
    }

    #[test]
    fn collapsed_context_strip_does_not_steal_hover_or_tooltip_from_inner_widgets() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        let pal = Palette::GRAPHITE;
        let notes = vec![CardNote {
            icon: Icon::Message,
            color: pal.muted,
            text: "This is a context note with a tooltip".into(),
            tip: Some("Full tooltip details".into()),
            keep: false,
        }];

        let mut lbl_pos = egui::Pos2::ZERO;
        let mut link_pos = egui::Pos2::ZERO;
        let run_strip = |raw: egui::RawInput,
                         lbl_pos: &mut egui::Pos2,
                         link_pos: &mut egui::Pos2|
         -> (bool, egui::FullOutput) {
            let mut toggled = false;
            let mut out = ctx.run_ui(raw, |ui| {
                ui.style_mut().interaction.tooltip_delay = 0.0;
                egui::CentralPanel::default().show(ui, |ui| {
                    toggled = context_strip(ui, &notes, false, 400.0, &pal);
                });
            });
            out.textures_delta.clear();
            fn find_texts(
                shape: &egui::Shape,
                lbl_pos: &mut egui::Pos2,
                link_pos: &mut egui::Pos2,
            ) {
                match shape {
                    egui::Shape::Text(t) => {
                        let s = t.galley.text();
                        if s.contains("context note") {
                            *lbl_pos = t.visual_bounding_rect().center();
                        } else if s == "more" {
                            *link_pos = t.visual_bounding_rect().center();
                        }
                    }
                    egui::Shape::Vec(v) => {
                        for s in v {
                            find_texts(s, lbl_pos, link_pos);
                        }
                    }
                    _ => {}
                }
            }
            for cs in &out.shapes {
                find_texts(&cs.shape, lbl_pos, link_pos);
            }
            (toggled, out)
        };

        let _ = run_strip(egui::RawInput::default(), &mut lbl_pos, &mut link_pos);

        // Hover over the inner label: tooltip must render ("Full tooltip details") and cursor shouldn't block it.
        let mut raw_hover_lbl = egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        raw_hover_lbl
            .events
            .push(egui::Event::PointerMoved(lbl_pos));
        let _ = run_strip(raw_hover_lbl.clone(), &mut lbl_pos, &mut link_pos);
        raw_hover_lbl.time = Some(2.0);
        let (_, out_lbl) = run_strip(raw_hover_lbl, &mut lbl_pos, &mut link_pos);
        let has_tooltip = out_lbl.shapes.iter().any(|cs| {
            fn has_tip(s: &egui::Shape) -> bool {
                match s {
                    egui::Shape::Text(t) => t.galley.text().contains("Full tooltip details"),
                    egui::Shape::Vec(v) => v.iter().any(has_tip),
                    _ => false,
                }
            }
            has_tip(&cs.shape)
        });
        assert!(
            has_tooltip,
            "hovering collapsed context strip label must show tooltip"
        );

        // Hover over the "more" link: cursor icon must become PointingHand.
        let mut raw_hover_link = egui::RawInput::default();
        raw_hover_link
            .events
            .push(egui::Event::PointerMoved(link_pos));
        let (_, out_link) = run_strip(raw_hover_link, &mut lbl_pos, &mut link_pos);
        assert_eq!(
            out_link.platform_output.cursor_icon,
            egui::CursorIcon::PointingHand,
            "hovering 'more' link in collapsed context strip must show PointingHand"
        );
    }

    #[test]
    fn mechanical_banner_truncates_and_uses_pointing_hand() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        let pal = Palette::GRAPHITE;
        let mono = egui::FontId::monospace(13.0);
        let mut h = crate::diff::Hunk {
            old: 0..1,
            new: 0..1,
            ctx_old: 0..1,
            ctx_new: 0..1,
            header: "@@ -1 +1 @@".into(),
            lines: vec![crate::diff::DLine::new(
                crate::diff::Kind::Ctx,
                Some(1),
                Some(1),
                "x".into(),
            )],
            decision: crate::diff::Decision::Pending,
            note: String::new(),
            comments: Vec::new(),
            suggestions: Vec::new(),
            mechanical: None,
        };
        let c = HunkCtx {
            pal: &pal,
            hl: None,
            selected: false,
            row_h: 20.0,
            char_w: 8.0,
            digits: 3,
            widest: 10.0,
            content_w: 320.0,
            mono: &mono,
            label: None,
            file_reason: false,
            focus_note: false,
            split: false,
            split_ratio: 0.5,
            wrap: false,
            sync_scroll: false,
            hscroll_cmd: None,
            gap: false,
            picked: None,
            cursor: None,
            scroll_to_cursor: false,
            focus_comment: None,
            pinned_h: 0.0,
            pin_y: 0.0,
            note_hidden: false,
            notes: Vec::new(),
            notes_expanded: false,
            reasons: &[],
            id_salt: (0, 0),
            search: None,
            search_lines: &[],
            active_match: None,
            active_nth: None,
            scroll_to_match: false,
            highlight_ident: None,
            collapsed: true,
            mechanical_banner: Some("Very long mechanical banner text ".repeat(5)),
            can_split: false,
            suggest_label: None,
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(360.0, 200.0),
            )),
            ..Default::default()
        };
        let mut banner_center = egui::Pos2::ZERO;
        let mut out1 = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let ho = hunk_ui(ui, &mut h, None, c.clone());
                banner_center = egui::pos2(ho.rect.center().x, ho.head.bottom() + 12.0);
            });
        });
        out1.textures_delta.clear();

        let mut raw_hover = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(360.0, 200.0),
            )),
            ..Default::default()
        };
        raw_hover
            .events
            .push(egui::Event::PointerMoved(banner_center));
        let mut out2 = ctx.run_ui(raw_hover, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = hunk_ui(ui, &mut h, None, c.clone());
            });
        });
        out2.textures_delta.clear();
        assert_eq!(
            out2.platform_output.cursor_icon,
            egui::CursorIcon::PointingHand
        );

        let mut saw_action = false;
        fn walk(s: &egui::Shape, saw_action: &mut bool) {
            match s {
                egui::Shape::Text(t) => {
                    if t.galley.text().contains("Click or press M") {
                        *saw_action = true;
                        assert!(
                            t.visual_bounding_rect().right() <= 360.0,
                            "mechanical action text pushed off-row: {:?}",
                            t.visual_bounding_rect()
                        );
                    }
                }
                egui::Shape::Vec(v) => {
                    for x in v {
                        walk(x, saw_action);
                    }
                }
                _ => {}
            }
        }
        for cs in &out2.shapes {
            walk(&cs.shape, &mut saw_action);
        }
        assert!(saw_action);
    }

    #[test]
    fn comment_ui_keeps_stable_text_edit_state_when_earlier_comment_is_deleted() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|s| s.interaction.tooltip_delay = 0.0);
        let pal = Palette::GRAPHITE;
        let mono = egui::FontId::monospace(13.0);
        let mut h = crate::diff::Hunk {
            old: 0..4,
            new: 0..4,
            ctx_old: 0..4,
            ctx_new: 0..4,
            header: "@@ -1,4 +1,4 @@".into(),
            lines: (0..4)
                .map(|i| {
                    crate::diff::DLine::new(
                        crate::diff::Kind::Ctx,
                        Some(i + 1),
                        Some(i + 1),
                        format!("l{i}"),
                    )
                })
                .collect(),
            decision: crate::diff::Decision::Pending,
            note: String::new(),
            comments: vec![
                crate::diff::LineComment {
                    first: 0,
                    last: 0,
                    text: "first".into(),
                },
                crate::diff::LineComment {
                    first: 2,
                    last: 2,
                    text: "second".into(),
                },
            ],
            suggestions: Vec::new(),
            mechanical: None,
        };
        let c = HunkCtx {
            pal: &pal,
            hl: None,
            selected: false,
            row_h: 20.0,
            char_w: 8.0,
            digits: 3,
            widest: 10.0,
            content_w: 500.0,
            mono: &mono,
            label: None,
            file_reason: false,
            focus_note: false,
            split: false,
            split_ratio: 0.5,
            wrap: false,
            sync_scroll: false,
            hscroll_cmd: None,
            gap: false,
            picked: None,
            cursor: None,
            scroll_to_cursor: false,
            focus_comment: Some(1),
            pinned_h: 0.0,
            pin_y: 0.0,
            note_hidden: false,
            notes: Vec::new(),
            notes_expanded: false,
            reasons: &[],
            id_salt: (0, 0),
            search: None,
            search_lines: &[],
            active_match: None,
            active_nth: None,
            scroll_to_match: false,
            highlight_ident: None,
            collapsed: false,
            mechanical_banner: None,
            can_split: false,
            suggest_label: None,
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = comment_ui(ui, &mut h, 0, &c);
            let _ = comment_ui(ui, &mut h, 1, &c);
        });
        out1.textures_delta.clear();
        let second_id = comment_edit_id(c.id_salt, 2, 2, 0);
        assert!(ctx.memory(|m| m.has_focus(second_id)));

        // Delete the first comment: the second comment shifts to ci = 0 and must keep focus.
        h.comments.remove(0);
        let c2 = HunkCtx {
            focus_comment: None,
            ..c
        };
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = comment_ui(ui, &mut h, 0, &c2);
        });
        out2.textures_delta.clear();
        assert!(
            ctx.memory(|m| m.has_focus(second_id)),
            "deleting comment 0 must preserve comment 1's TextEditState/focus"
        );
    }

    #[test]
    fn unified_hscroll_prev_id_survives_cache_clears() {
        let ctx = egui::Context::default();
        let id1 = unified_hscroll_prev_id((0, 0));
        super::super::code::clear_galley_cache(&ctx);
        assert_eq!(id1, unified_hscroll_prev_id((0, 0)));
        assert_ne!(id1, unified_hscroll_prev_id((0, 1)));
    }
}
