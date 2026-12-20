// SPDX-License-Identifier: GPL-3.0-or-later
//! The airy All-Files diff canvas: centered reading measure in unified view
//! (expanding cleanly to full width in split view), editorial file chapter
//! headings with generous vertical separation, and flat hunks with zero double
//! card framing.

use super::code::{HScrollCmd, MarkKind, RulerMark, gap_ui, max_chars};
use super::hunk::{CardNote, HunkCtx, fold_arrow, hunk_ui, pinned_hunk_header, pinned_ui};
use super::icons::{self, Icon};
use super::theme::{Palette, mono_light, mono_medium, sans_light, sans_semibold};
use super::widgets::{
    fit_end, fit_start, line_stats, measure_width, note_box_id, pill, reason_chips, split_path,
    text_link, text_width, toggle_button,
};
use super::{App, ExpandDir, ExpandedGap, Focus, SuggestEditState};
use crate::diff::{DLine, Decision, FileDiff};
use crate::followup::{Asked, Linked};
use crate::notes::{Note, Placed};
use crate::review::{LineSel, Review};
use crate::risk::{Flag, Insight};
use crate::ui::keys::{self, Command};
use eframe::egui::{
    self, Align, FontId, Rect, RichText, Sense, Stroke, TextFormat, TextStyle, pos2,
    text::LayoutJob, vec2,
};
use std::collections::{HashMap, HashSet};

/// What was clicked in the diff, applied to the review once it's drawn.
#[derive(Default)]
struct Clicks {
    select: Option<(usize, usize)>,
    decision: Option<Decision>,
    clear: Option<(usize, usize)>,
    file_action: Option<(usize, Decision)>,
    fold: Option<usize>,
    fold_hunk: Option<(usize, usize)>,
    full: Option<usize>,
    rendered: Option<usize>,
    toggle_notes: Option<(usize, usize)>,
    toggle_hunk_note_hide: Option<(usize, usize)>,
    toggle_file_note_hide: Option<usize>,
    /// File, hunk, line, and whether to extend the current range (Shift+click or drag).
    line: Option<(usize, usize, usize, bool)>,
    remove_comment: Option<(usize, usize, usize)>,
    split: Option<(usize, usize)>,
    suggest_open: Option<(usize, usize, Option<usize>)>,
    suggest_commit: bool,
    suggest_discard: bool,
    suggest_remove: Option<(usize, usize, usize)>,
    split_ratio: Option<f32>,
    expand_gap: Option<(usize, usize, ExpandDir)>,
    ruler_scroll: Option<f32>,
}

impl Clicks {
    /// What the reviewer did in hunk `hi` of file `fi`, as `hunk_ui` reported it.
    fn record_hunk(&mut self, fi: usize, hi: usize, out: &super::hunk::HunkOut) {
        if out.clicked {
            self.select = Some((fi, hi));
        }
        if out.toggle_notes {
            self.toggle_notes = Some((fi, hi));
        }
        if out.toggle_note_hide {
            self.toggle_hunk_note_hide = Some((fi, hi));
        }
        if out.toggle_fold {
            self.fold_hunk = Some((fi, hi));
        }
        if let Some((li, extend)) = out.line_click {
            self.line = Some((fi, hi, li, extend));
        }
        if let Some(ci) = out.remove_comment {
            self.remove_comment = Some((fi, hi, ci));
        }
        if out.split {
            self.split = Some((fi, hi));
        }
        if let Some(si_opt) = out.suggest_open {
            self.suggest_open = Some((fi, hi, si_opt));
        }
        if out.suggest_commit {
            self.suggest_commit = true;
        }
        if out.suggest_discard {
            self.suggest_discard = true;
        }
        if let Some(si) = out.suggest_remove {
            self.suggest_remove = Some((fi, hi, si));
        }
        if let Some(ratio) = out.split_ratio {
            self.split_ratio = Some(ratio);
        }
        if out.clear {
            self.clear = Some((fi, hi));
        }
        if let Some(d) = out.action {
            self.select = Some((fi, hi));
            self.decision = Some(d);
        }
    }
}

struct DiffMut<'a> {
    focus: &'a mut Focus,
    suggest: Option<&'a mut SuggestEditState>,
    clicks: &'a mut Clicks,
    /// Each hunk's last layout (see [`FileLayouts`]).
    hunks: &'a mut HashMap<(usize, usize), Block>,
}

/// Measurements and review state shared by every file section.
struct View<'a> {
    pal: &'a Palette,
    mono: FontId,
    row_h: f32,
    char_w: f32,
    content_w: f32,
    split: bool,
    split_ratio: f32,
    wrap: bool,
    sync_scroll: bool,
    hscroll_cmd: Option<HScrollCmd>,
    sel: Option<(usize, usize)>,
    lines: Option<LineSel>,
    search: Option<&'a crate::search::CompiledSearch>,
    search_by_hunk: &'a HashMap<(usize, usize), Vec<usize>>,
    /// The line to mark and scroll to (file, hunk, line), and which of its search
    /// matches is the current one.
    active_match: Option<((usize, usize, usize), Option<usize>)>,
    scroll_to_match: bool,
    highlighted_ident: Option<(usize, &'a str)>,
    /// What's laid out however far off screen it is.
    must_draw: &'a MustDraw,
    /// Where things have to be to get laid out: the viewport and a margin.
    near: egui::Rangef,
    /// For code blocks in a rendered Markdown file.
    syntax_theme: Option<&'a str>,
}

/// One file's context in the review.
struct FileSection<'a> {
    fi: usize,
    collapsed: bool,
    collapsed_hunks: &'a HashSet<(usize, usize)>,
    selected: bool,
    gaps: Option<&'a Vec<Vec<DLine>>>,
    /// Its rendered view is open.
    rendered: bool,
    expanded_gaps: &'a HashMap<(usize, usize), ExpandedGap>,
    insight: Option<&'a Insight>,
    prior: &'a [Asked],
    linked: &'a Linked,
    notes: &'a Placed,
    reasons: &'a [String],
    expanded_notes: &'a HashSet<(usize, usize)>,
    hidden_hunk_notes: &'a HashSet<(usize, usize)>,
    file_note_hidden: bool,
}

fn flag_note(f: &Flag, pal: &Palette) -> CardNote {
    let more = f.detail.lines().nth(1).is_some();
    CardNote {
        icon: Icon::Warning,
        color: pal.severity_color(f.severity()),
        text: f.head(),
        tip: more.then(|| f.detail.clone()),
        keep: false,
    }
}

fn tour_note(step: &crate::notes::PlacedTourStep, total: usize, pal: &Palette) -> CardNote {
    let mut text = format!("Tour {}/{total}: {}", step.number, step.title);
    if !step.description.is_empty() {
        text.push_str(" — ");
        text.push_str(
            &step
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    CardNote {
        icon: Icon::Message,
        color: pal.blue,
        text,
        keep: false,
        tip: Some(
            match keys::hint_keys(&[
                Command::NextTourStep { forward: true },
                Command::NextTourStep { forward: false },
            ]) {
                Some(k) => format!("Guided tour step (press {k} to step through the tour)"),
                None => "Guided tour step".to_owned(),
            },
        ),
    }
}

fn agent_note(n: &Note, reply: bool, pal: &Palette) -> CardNote {
    let mut text = format!("{}{}", if reply { "↳ " } else { "" }, n.headline());
    if !n.rationale.trim().is_empty() {
        text.push_str(" — ");
        text.push_str(&n.rationale.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let place = n.place();
    CardNote {
        icon: Icon::Message,
        color: pal.muted,
        text,
        keep: false,
        tip: Some(if place.is_empty() {
            "What the agent wrote about this change (approbo note)".to_owned()
        } else {
            format!("What the agent wrote about {place} (approbo note)")
        }),
    }
}

/// What you said last time, and the agent's reply to it if it recorded one.
/// With a reply, the two stay in view when the card's notes are folded.
fn prior_notes(a: &Asked, pal: &Palette) -> impl Iterator<Item = CardNote> {
    let thread = a.reply().is_some();
    let said = CardNote {
        icon: Icon::Again,
        color: pal.violet,
        text: a.text(),
        tip: Some("What you said in your last review of this session".into()),
        keep: thread,
    };
    let reply = a.reply().map(|(label, text)| CardNote {
        icon: Icon::Message,
        color: pal.muted,
        text: format!("↳ {label}: {text}"),
        tip: Some("What the agent says it did about it (approbo resolve)".into()),
        keep: true,
    });
    std::iter::once(said).chain(reply)
}

impl FileSection<'_> {
    fn hunk_notes(&self, hi: usize, pal: &Palette) -> Vec<CardNote> {
        let mut v: Vec<CardNote> = self
            .notes
            .tour_on_hunk(self.fi, hi)
            .map(|s| tour_note(s, self.notes.tour.len(), pal))
            .collect();
        v.extend(
            self.linked
                .on_hunk(self.fi, hi)
                .flat_map(|i| prior_notes(&self.prior[i], pal)),
        );
        let reply = v.iter().any(|n| n.color == pal.violet);
        v.extend(
            self.notes
                .on_hunk(self.fi, hi)
                .map(|n| agent_note(n, reply, pal)),
        );
        if let Some(ins) = self.insight {
            v.extend(ins.hunk_flags(hi).map(|f| flag_note(f, pal)));
        }
        v
    }

    fn file_notes(&self, pal: &Palette) -> Vec<CardNote> {
        let mut v = Vec::new();
        if let Some(s) = self.notes.summary_of(self.fi) {
            v.push(CardNote {
                icon: Icon::Message,
                color: pal.muted,
                text: s.to_owned(),
                tip: Some("What the agent says it changed in this file, and why".into()),
                keep: false,
            });
        }
        if let Some(ins) = self.insight {
            if let Some(a) = &ins.author {
                v.push(CardNote {
                    icon: Icon::Link,
                    color: pal.muted,
                    text: format!("Written by sub-agent: {a}"),
                    tip: None,
                    keep: false,
                });
            }
            v.extend(ins.file_flags().map(|f| flag_note(f, pal)));
        }
        let before = v.len();
        v.extend(
            self.linked
                .on_file(self.fi)
                .flat_map(|i| prior_notes(&self.prior[i], pal)),
        );
        let reply = v.len() > before;
        v.extend(
            self.notes
                .tour_on_file(self.fi)
                .map(|s| tour_note(s, self.notes.tour.len(), pal)),
        );
        v.extend(
            self.notes
                .on_file(self.fi)
                .map(|n| agent_note(n, reply, pal)),
        );
        v
    }
}

impl App {
    fn tour_bar(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let total = self.r.notes.tour.len();
        if total == 0 {
            return;
        }
        let sel = self.r.sel_pair();
        let active = sel
            .and_then(|(fi, hi)| {
                self.r
                    .notes
                    .tour
                    .iter()
                    .find(|s| s.file == fi && s.hunk == Some(hi))
                    .or_else(|| {
                        self.r
                            .notes
                            .tour
                            .iter()
                            .find(|s| s.file == fi && s.hunk.is_none())
                    })
                    .or_else(|| self.r.notes.tour.iter().find(|s| s.file == fi))
            })
            .cloned();

        let mut step_dir: Option<bool> = None;
        egui::Frame::new()
            .fill(pal.subtle)
            .stroke(Stroke::new(1.0, pal.border_soft))
            .inner_margin(egui::Margin::symmetric(14, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let badge = match &active {
                        Some(s) => format!("Guided tour · {}/{total}", s.number),
                        None => format!("Guided tour · {total} steps"),
                    };
                    ui.label(
                        RichText::new(badge)
                            .font(sans_semibold(10.5))
                            .color(pal.blue),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if text_link(ui, "Next ›", pal.blue, pal.text)
                            .on_hover_text(keys::with_key(
                                "Next tour step",
                                Command::NextTourStep { forward: true },
                            ))
                            .clicked()
                        {
                            step_dir = Some(true);
                        }
                        ui.add_space(8.0);
                        if text_link(ui, "‹ Prev", pal.muted, pal.text)
                            .on_hover_text(keys::with_key(
                                "Previous tour step",
                                Command::NextTourStep { forward: false },
                            ))
                            .clicked()
                        {
                            step_dir = Some(false);
                        }
                        if let Some(s) = &active {
                            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&s.title)
                                            .font(sans_semibold(12.5))
                                            .color(pal.text),
                                    )
                                    .truncate(),
                                );
                            });
                        }
                    });
                });
                if let Some(s) = &active
                    && !s.description.is_empty()
                {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(&s.description)
                            .font(sans_light(12.0))
                            .color(pal.muted),
                    );
                }
            });
        if let Some(forward) = step_dir
            && let Some((n, t, title)) = self.r.next_tour_step(forward)
        {
            self.focus.scroll_to_sel = true;
            self.notice = Some(format!("Tour {n}/{t}: {title}"));
        }
    }

    pub(super) fn diff_view(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        self.r.fit_layout(ui.available_width() >= 1360.0);
        if self.r.files.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("No changes to review.")
                        .font(sans_light(15.0))
                        .color(pal.muted),
                )
            });
            return;
        }
        let mono = TextStyle::Monospace.resolve(ui.style());
        let char_w = ui
            .painter()
            .layout_no_wrap("0".into(), mono.clone(), pal.text)
            .size()
            .x;
        let row_h = ui.text_style_height(&TextStyle::Monospace) + 7.5;
        let mut clicks = Clicks::default();

        // The search bar, when open, then its matches as they stand after any edit there.
        if self.search.is_active() {
            self.search_bar(ui, pal);
        }
        // Pinned guided tour bar so the current chapter stays visible while reviewing hunks.
        if !self.r.notes.tour.is_empty() {
            self.tour_bar(ui, pal);
        }
        // Owned, so the view can hold it while the review's files are drawn.
        let compiled_search = self.search.compiled().cloned();
        let current = self.search.current_match();
        // Owned, so the view can borrow it while the review's files are drawn.
        let highlight = self.r.highlight.clone();
        // Frames a line jump may wait for its row to be laid out before it's dropped.
        const LINE_JUMP_FRAMES: u8 = 30;
        let scroll_line_jump = self.focus.scroll_to_line;
        if scroll_line_jump.is_some() {
            self.focus.scroll_to_line_age += 1;
            if self.focus.scroll_to_line_age > LINE_JUMP_FRAMES {
                self.focus.scroll_to_line = None;
            } else {
                ui.ctx().request_repaint();
            }
        } else {
            self.focus.scroll_to_line_age = 0;
        }
        // The line to mark and scroll to: a pending jump's, else the current match's,
        // with which of the line's matches is the current one.
        let current_line = current.map(|m| ((m.fi, m.hi, m.li), m.nth));
        let active_match = match scroll_line_jump {
            Some(line) => Some((line, current_line.filter(|c| c.0 == line).map(|c| c.1))),
            None => current_line.map(|(line, nth)| (line, Some(nth))),
        };
        let scroll_to_match = scroll_line_jump.is_some();
        let mut search_by_hunk: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for m in self.search.matches() {
            let lines = search_by_hunk.entry((m.fi, m.hi)).or_default();
            // One entry per line, though a line can hold several matches.
            if lines.last() != Some(&m.li) {
                lines.push(m.li);
            }
        }

        let sel_pair = self.r.sel_pair();
        let layout_key = self.layout_key(ui.ctx(), row_h, char_w);
        let must_draw = self.must_draw(sel_pair, active_match);
        let split_on = self.r.split;
        let split_ratio = self.split_ratio;
        let wrap = self.wrap;
        let sync_scroll = self.sync_scroll;
        let hscroll_cmd = self.hscroll_cmd.take();
        let line_sel = self.r.lines;

        let show_ruler = ui.available_width() >= 520.0;
        let ruler_w = if show_ruler { 14.0 } else { 0.0 };
        let full_area = ui.available_rect_before_wrap();
        let scroll_rect = Rect::from_min_max(
            full_area.min,
            pos2(
                (full_area.right() - ruler_w).max(full_area.left() + 1.0),
                full_area.bottom(),
            ),
        );
        let mut scroll_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(scroll_rect)
                .layout(egui::Layout::top_down(Align::Min)),
        );

        let mut area = egui::ScrollArea::vertical()
            .id_salt("diff_main_scroll")
            .auto_shrink(false);
        if let Some(y) = self.ruler_scroll_y.take() {
            self.glide.stop();
            area = area.vertical_scroll_offset(y);
        } else {
            let dt = ui.input(|i| i.stable_dt);
            if let Some(y) = self.glide.step(self.diff_scroll.offset, dt) {
                area = area.vertical_scroll_offset(y);
            }
            if self.glide.moving() {
                ui.ctx().request_repaint();
            }
        }

        let scroll_out = area.show(&mut scroll_ui, |ui| {
            let content_top = ui.cursor().top();
            let mut ruler_marks = Vec::new();
            let avail = ui.available_width();
            let gutter_pad = if avail >= 900.0 { 44.0 } else { 20.0 };
            let max_col = if split_on {
                (avail - gutter_pad * 2.0).max(360.0)
            } else {
                (avail - gutter_pad * 2.0).clamp(360.0, 1020.0)
            };
            let left_pad = ((avail - max_col) / 2.0).max(16.0);

            // What's this far outside the viewport takes its cached height instead
            // of being laid out; the margin keeps a scroll's next frame drawn.
            let clip = ui.clip_rect();
            let near = egui::Rangef::new(clip.top() - clip.height(), clip.bottom() + clip.height());
            let syntax_theme = self.effective_syntax_theme();
            let view = View {
                syntax_theme: syntax_theme.as_deref(),
                pal,
                mono,
                row_h,
                char_w,
                content_w: max_col,
                split: split_on,
                split_ratio,
                wrap,
                sync_scroll,
                hscroll_cmd,
                sel: sel_pair,
                lines: line_sel,
                search: compiled_search.as_ref(),
                search_by_hunk: &search_by_hunk,
                active_match,
                scroll_to_match,
                highlighted_ident: highlight.as_ref().map(|(fi, s)| (*fi, s.as_str())),
                must_draw: &must_draw,
                near,
            };

            let Review {
                files,
                collapsed,
                collapsed_hunks,
                full,
                rendered,
                insight,
                prior,
                linked,
                cfg,
                notes,
                ..
            } = &mut self.r;
            let focus = &mut self.focus;
            let expanded_notes = &self.expanded_notes;
            let hidden_hunk_notes = &self.hidden_hunk_notes;
            let hidden_file_notes = &self.hidden_file_notes;
            let expanded_gaps = &self.expanded_gaps;
            let suggest_edit = &mut self.suggest_edit;
            let layouts = &mut self.diff_scroll.layouts;
            layouts.validate(layout_key ^ max_col.to_bits() as u64, files.len());
            let mut file_tops = Vec::with_capacity(files.len());

            ui.add_space(28.0);
            ui.horizontal(|ui| {
                ui.add_space(left_pad);
                ui.allocate_ui_with_layout(
                    vec2(max_col, 0.0),
                    egui::Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (fi, f) in files.iter_mut().enumerate() {
                            if fi > 0 {
                                ui.add_space(42.0);
                            }
                            let top = ui.cursor().top();
                            file_tops.push(top - content_top);
                            // Each file gets its own id scope, so skipping one doesn't
                            // change the ids of the widgets in the files after it.
                            let scope = ("diff_file", fi);
                            let fp = file_fp(f);
                            if let Some(b) = Block::skippable(layouts.get(fi), fp, top, near)
                                && !must_draw.file(fi)
                            {
                                b.place(ui, scope, max_col, &mut ruler_marks);
                                continue;
                            }
                            let first_mark = ruler_marks.len();
                            let sec = FileSection {
                                fi,
                                collapsed: collapsed.contains(&fi),
                                collapsed_hunks,
                                selected: view.sel.map(|p| p.0) == Some(fi),
                                gaps: full.get(&fi),
                                rendered: rendered.contains(&fi),
                                expanded_gaps,
                                insight: insight.get(fi),
                                prior,
                                linked,
                                notes,
                                reasons: &cfg.reasons,
                                expanded_notes,
                                hidden_hunk_notes,
                                file_note_hidden: hidden_file_notes.contains(&fi),
                            };
                            let mut dm = DiffMut {
                                focus,
                                suggest: suggest_edit.as_mut().filter(|s| s.target.fi == fi),
                                clicks: &mut clicks,
                                hunks: &mut layouts.hunks,
                            };
                            ui.push_id(scope, |ui| {
                                file_section(ui, f, &sec, &view, &mut dm, &mut ruler_marks);
                            });
                            let b = Block::measured(ui, top, &ruler_marks, first_mark, fp);
                            layouts.set(fi, b);
                        }
                        ui.add_space(56.0);
                    },
                );
            });
            (content_top, ruler_marks, file_tops)
        });

        let (content_top, ruler_marks, file_tops) = scroll_out.inner;
        let offset = scroll_out.state.clamped_offset().y;
        if let Some(c) = &mut self.capture {
            c.saw_scroll(offset, scroll_out.content_size.y);
        }
        self.glide.shown(
            scroll_ui.layer_id(),
            scroll_out.inner_rect,
            scroll_out.content_size.y - scroll_out.inner_rect.height(),
        );
        // After a reload, scroll back to the file the reader was in, since files
        // added or dropped above it moved it.
        if let Some((path, into)) = self.diff_scroll.anchor.take()
            && let Some(fi) = self.r.files.iter().position(|f| f.path == path)
            && let Some(&top) = file_tops.get(fi)
            && (top + into - offset).abs() > 0.5
        {
            self.ruler_scroll_y = Some(top + into);
            ui.ctx().request_repaint();
        }
        self.diff_scroll.offset = offset;
        self.diff_scroll.file_tops = file_tops;

        if show_ruler {
            let ruler_rect = Rect::from_min_max(
                pos2(scroll_rect.right(), scroll_out.inner_rect.top()),
                pos2(full_area.right(), scroll_out.inner_rect.bottom()),
            );
            let scroll = DiffScroll {
                content_top,
                content_h: scroll_out.content_size.y.max(1.0),
                viewport_h: scroll_out.inner_rect.height().max(1.0),
                scroll_y: scroll_out.state.clamped_offset().y,
            };
            if let Some(target_y) = diff_overview_ruler(ui, ruler_rect, scroll, &ruler_marks, pal) {
                clicks.ruler_scroll = Some(target_y);
            }
        }

        self.apply(ui.ctx(), clicks);
    }

    /// Slim top bar for in-diff search (`Ctrl+F`).
    fn search_bar(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let match_count = self.search.matches().len();
        let err = self.search.error().map(str::to_owned);
        let mut close = false;
        let mut step: isize = 0;
        let mut edited = false;
        egui::Frame::new()
            .fill(pal.sidebar)
            .inner_margin(egui::Margin::symmetric(18, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        RichText::new("Find")
                            .font(sans_semibold(12.0))
                            .color(pal.muted),
                    );
                    let id = egui::Id::unique("diff_search_input");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search.query)
                            .id(id)
                            .hint_text("Search in diff…")
                            .desired_width(240.0)
                            .font(FontId::monospace(12.0))
                            // Enter steps to the next match below. By default a
                            // one-line box drops focus on Enter, before that check.
                            .return_key(None),
                    );
                    if std::mem::take(&mut self.focus.search) {
                        resp.request_focus();
                    }
                    if resp.changed() {
                        edited = true;
                    }
                    if resp.has_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            close = true;
                        } else if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let back = ui.input(|i| i.modifiers.shift);
                            step = if back { -1 } else { 1 };
                        } else if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::C)) {
                            self.search.opts.case_sensitive = !self.search.opts.case_sensitive;
                            edited = true;
                        } else if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::W)) {
                            self.search.opts.whole_word = !self.search.opts.whole_word;
                            edited = true;
                        } else if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::R)) {
                            self.search.opts.regex = !self.search.opts.regex;
                            edited = true;
                        }
                    }

                    if toggle_button(ui, "Aa", None, self.search.opts.case_sensitive, true, pal)
                        .on_hover_text("Match case  (Alt+C)")
                        .clicked()
                    {
                        self.search.opts.case_sensitive = !self.search.opts.case_sensitive;
                        edited = true;
                    }
                    if toggle_button(ui, "\\b", None, self.search.opts.whole_word, true, pal)
                        .on_hover_text("Match whole word  (Alt+W)")
                        .clicked()
                    {
                        self.search.opts.whole_word = !self.search.opts.whole_word;
                        edited = true;
                    }
                    if toggle_button(ui, ".*", None, self.search.opts.regex, true, pal)
                        .on_hover_text("Use regular expression  (Alt+R)")
                        .clicked()
                    {
                        self.search.opts.regex = !self.search.opts.regex;
                        edited = true;
                    }

                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if text_link(ui, "Close (Esc)", pal.faint, pal.text).clicked() {
                            close = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            if let Some(e) = &err {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("Regex error: {e}"))
                                            .font(mono_light(11.0))
                                            .color(pal.red),
                                    )
                                    .truncate(),
                                );
                            } else {
                                let count_text = if self.search.query.is_empty() {
                                    String::new()
                                } else if match_count == 0 {
                                    "No matches".into()
                                } else {
                                    format!("{} / {match_count}", self.search.current() + 1)
                                };
                                if !count_text.is_empty() {
                                    let col = if match_count == 0 { pal.red } else { pal.muted };
                                    ui.label(
                                        RichText::new(count_text).font(mono_light(11.5)).color(col),
                                    );
                                }
                                if match_count > 0 {
                                    if text_link(ui, "Prev", pal.muted, pal.text)
                                        .on_hover_text("Previous match  (Shift+Enter)")
                                        .clicked()
                                    {
                                        step = -1;
                                    }
                                    if text_link(ui, "Next", pal.muted, pal.text)
                                        .on_hover_text("Next match  (Enter)")
                                        .clicked()
                                    {
                                        step = 1;
                                    }
                                }
                            }
                        });
                    });
                });
            });
        let y = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pal.border));

        if close {
            self.search.close();
        } else if edited {
            self.search.edited(&self.r.files);
            self.go_to_search_match();
        } else if step != 0 && self.search.step(step) {
            self.go_to_search_match();
        }
    }

    fn apply(&mut self, ctx: &egui::Context, c: Clicks) {
        if let Some(fi) = c.rendered {
            let e = self.r.toggle_rendered(fi);
            self.effect(e);
        }
        if let Some(fi) = c.full {
            let e = self.r.toggle_full(fi);
            self.expanded_gaps.retain(|&(f2, _), _| f2 != fi);
            self.effect(e);
            super::code::clear_galley_cache(ctx);
        }
        if let Some((fi, gap_idx, dir)) = c.expand_gap
            && let Some(f) = self.r.files.get(fi)
        {
            const STEP: usize = 20;
            let total = f.gap_span(gap_idx).2;
            let entry = self.expanded_gaps.entry((fi, gap_idx)).or_default();
            let mut top_n = entry.top.len();
            let mut bot_n = entry.bottom.len();
            match dir {
                ExpandDir::Down => {
                    top_n = (top_n + STEP).min(total.saturating_sub(bot_n));
                }
                ExpandDir::Up => {
                    bot_n = (bot_n + STEP).min(total.saturating_sub(top_n));
                }
                ExpandDir::All => {
                    top_n = total;
                    bot_n = 0;
                }
            }
            if top_n + bot_n >= total {
                entry.top = f.gap_lines(gap_idx, 0, total);
                entry.bottom.clear();
            } else {
                entry.top = f.gap_lines(gap_idx, 0, top_n);
                entry.bottom = f.gap_lines(gap_idx, total - bot_n, bot_n);
            }
            super::code::clear_galley_cache(ctx);
        }
        if let Some(y) = c.ruler_scroll {
            self.ruler_scroll_y = Some(y);
            ctx.request_repaint();
        }
        if let Some(fi) = c.fold {
            self.r.toggle_fold(fi);
        }
        if let Some((fi, hi)) = c.fold_hunk {
            self.r.toggle_hunk_fold(fi, hi);
        }
        if let Some(key) = c.toggle_notes
            && !self.expanded_notes.remove(&key)
        {
            self.expanded_notes.insert(key);
        }
        if let Some(key) = c.toggle_hunk_note_hide
            && !self.hidden_hunk_notes.remove(&key)
        {
            self.hidden_hunk_notes.insert(key);
        }
        if let Some(fi) = c.toggle_file_note_hide
            && !self.hidden_file_notes.remove(&fi)
        {
            self.hidden_file_notes.insert(fi);
        }
        if let Some((fi, d)) = c.file_action {
            if self.r.cur_file() != Some(fi) {
                self.r.select_quietly(fi, 0);
            }
            self.file_action(fi, d);
        }
        if let Some((fi, hi)) = c.select {
            self.r.select_quietly(fi, hi);
        }
        if let Some((fi, hi)) = c.clear {
            self.r.select_quietly(fi, hi);
            self.r.clear();
        }
        if let Some((fi, hi, li, extend)) = c.line {
            self.r.click_line(fi, hi, li, extend);
        }
        if let Some((fi, hi, ci)) = c.remove_comment {
            self.r.remove_comment(fi, hi, ci);
        }
        if let Some((fi, hi)) = c.split {
            self.r.select_quietly(fi, hi);
            self.split_selected_hunk(ctx);
        }
        if c.suggest_discard {
            self.suggest_edit = None;
        } else if c.suggest_commit {
            self.commit_suggest_edit();
        }
        if let Some((fi, hi, si)) = c.suggest_remove {
            if self
                .suggest_edit
                .as_ref()
                .is_some_and(|s| (s.target.fi, s.target.hi) == (fi, hi))
            {
                self.suggest_edit = None;
            }
            self.r.remove_suggestion(fi, hi, si);
        }
        if let Some((fi, hi, si_opt)) = c.suggest_open {
            self.r.select_quietly(fi, hi);
            match si_opt {
                Some(si) => self.open_existing_suggestion(fi, hi, si),
                None => self.open_suggest_edit(),
            }
        }
        if let Some(d) = c.decision {
            self.set_decision(d);
        }
        if let Some(ratio) = c.split_ratio {
            self.split_ratio = ratio;
            self.split_ratio_dirty = true;
            ctx.request_repaint();
        }
        if self.split_ratio_dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.split_ratio_dirty = false;
            if !self.scripted() {
                super::theme::save_split_ratio(self.split_ratio);
            }
        }
    }
}

/// A file section, or a hunk with the unchanged lines above it, as last laid
/// out: its height, and its overview ruler marks relative to its top.
#[derive(Clone)]
struct Block {
    h: f32,
    marks: Vec<RulerMark>,
    /// Its [`file_fp`] or [`hunk_fp`] when it was laid out.
    fp: u64,
}

impl Block {
    /// The cached block to put at `top` instead of laying it out, if it's still
    /// `fp` and well away from what's `near` the viewport.
    fn skippable(b: Option<&Block>, fp: u64, top: f32, near: egui::Rangef) -> Option<&Block> {
        b.filter(|b| b.fp == fp && !near.intersects(egui::Rangef::new(top, top + b.h)))
    }

    /// Reserve this block's space at the cursor, as `scope` would have, and put its
    /// ruler marks where it now is.
    fn place(
        &self,
        ui: &mut egui::Ui,
        scope: impl std::hash::Hash + std::fmt::Debug,
        w: f32,
        marks: &mut Vec<RulerMark>,
    ) {
        let top = ui.cursor().top();
        ui.push_id(scope, |ui| ui.allocate_space(vec2(w, self.h)));
        marks.extend(self.marks.iter().map(|m| m.shifted(top)));
    }

    /// What was laid out since `top`, whose ruler marks start at `first`.
    fn measured(ui: &egui::Ui, top: f32, marks: &[RulerMark], first: usize, fp: u64) -> Block {
        Block {
            h: ui.cursor().top() - top,
            marks: marks[first..].iter().map(|m| m.shifted(-top)).collect(),
            fp,
        }
    }
}

/// Every file's and hunk's last layout, so the view can skip laying out what's
/// far off screen, which on a large diff is most of a frame's time. They're only
/// good for the [`App::layout_key`] they were laid out under: anything that can
/// change a height off screen has to change that key or the block's fingerprint.
#[derive(Default)]
pub(super) struct FileLayouts {
    key: u64,
    files: Vec<Option<Block>>,
    hunks: HashMap<(usize, usize), Block>,
}

impl FileLayouts {
    /// Forget every layout unless they were made under `key`, for `n` files.
    fn validate(&mut self, key: u64, n: usize) {
        if self.key != key || self.files.len() != n {
            self.key = key;
            self.files = vec![None; n];
            self.hunks.clear();
        }
    }

    fn get(&self, fi: usize) -> Option<&Block> {
        self.files.get(fi)?.as_ref()
    }

    fn set(&mut self, fi: usize, l: Block) {
        if let Some(slot) = self.files.get_mut(fi) {
            *slot = Some(l);
        }
    }
}

impl RulerMark {
    fn shifted(&self, dy: f32) -> RulerMark {
        RulerMark {
            y0: self.y0 + dy,
            y1: self.y1 + dy,
            kind: self.kind,
        }
    }
}

/// What a file's height depends on that deciding, commenting or suggesting an
/// edit changes: those bump the review's `rev`, which [`App::layout_key`] leaves
/// out so that one decision doesn't send every file back to be laid out.
fn file_fp(f: &FileDiff) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default()
        .hash_one(f.hunks.iter().map(hunk_fp).collect::<Vec<_>>())
}

/// [`file_fp`] for one hunk.
fn hunk_fp(h: &crate::diff::Hunk) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hash, Hasher};
    let mut s = BuildHasherDefault::<DefaultHasher>::default().build_hasher();
    std::mem::discriminant(&h.decision).hash(&mut s);
    h.note.len().hash(&mut s);
    for c in &h.comments {
        (c.first, c.last, c.text.len()).hash(&mut s);
    }
    for e in &h.suggestions {
        (e.range, e.edited.len()).hash(&mut s);
    }
    for (li, l) in h.lines.iter().enumerate() {
        if let Some(d) = &l.decision {
            (li, std::mem::discriminant(d)).hash(&mut s);
        }
    }
    s.finish()
}

/// Order-independent fingerprint of a set, cheap enough to take every frame.
fn set_hash<T: std::hash::Hash>(items: impl IntoIterator<Item = T>) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let b = BuildHasherDefault::<DefaultHasher>::default();
    items
        .into_iter()
        .fold(0u64, |acc, x| acc.wrapping_add(b.hash_one(x)))
}

impl App {
    /// What every cached file height depends on besides the width and
    /// [`file_fp`]: the review's view changes (`touch_view`: folds, full-file
    /// view, notes and risk results arriving), its files, the window's own folds and note toggles, the
    /// search (its matches are overview marks), and the layout generation
    /// (`code::layout_gen`, bumped by reloads, theme and font changes).
    fn layout_key(&self, ctx: &egui::Context, row_h: f32, char_w: f32) -> u64 {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let s = &self.search;
        BuildHasherDefault::<DefaultHasher>::default().hash_one((
            // `touch` bumps both revisions, `touch_view` only `view_rev`.
            self.r.view_rev.wrapping_sub(self.r.rev),
            (self.r.files.len(), self.r.files.as_ptr() as usize),
            super::code::layout_gen(ctx),
            (self.r.split, self.wrap, self.split_ratio.to_bits()),
            (row_h.to_bits(), char_w.to_bits()),
            set_hash(&self.expanded_notes),
            set_hash(&self.hidden_hunk_notes),
            set_hash(&self.hidden_file_notes),
            set_hash(
                self.expanded_gaps
                    .iter()
                    .map(|(k, v)| (k, v.top.len(), v.bottom.len())),
            ),
            (
                s.is_active(),
                &s.query,
                s.opts.case_sensitive,
                s.opts.whole_word,
            ),
            (s.opts.regex, s.matches().len()),
        ))
    }

    /// What's laid out even off screen, as `(file, hunk)` (`None` for just the
    /// file's own part): what a scroll or a text box is about to need.
    fn must_draw(
        &self,
        sel: Option<(usize, usize)>,
        active_match: Option<((usize, usize, usize), Option<usize>)>,
    ) -> MustDraw {
        let f = &self.focus;
        let hunk = |p: Option<(usize, usize)>| p.map(|(fi, hi)| (fi, Some(hi)));
        MustDraw(
            [
                hunk(sel),
                hunk(active_match.map(|((fi, hi, _), _)| (fi, hi))),
                hunk(f.scroll_to_line.map(|(fi, hi, _)| (fi, hi))),
                f.file_note.map(|fi| (fi, None)),
                hunk(f.line.map(|(fi, hi, _)| (fi, hi))),
                hunk(f.suggest_box),
                hunk(
                    self.suggest_edit
                        .as_ref()
                        .map(|s| (s.target.fi, s.target.hi)),
                ),
            ]
            .into_iter()
            .flatten()
            .collect(),
        )
    }
}

/// See [`App::must_draw`].
struct MustDraw(Vec<(usize, Option<usize>)>);

impl MustDraw {
    fn file(&self, fi: usize) -> bool {
        self.0.iter().any(|&(f, _)| f == fi)
    }

    fn hunk(&self, fi: usize, hi: usize) -> bool {
        self.0.contains(&(fi, Some(hi)))
    }
}

/// One file chapter: editorial heading + bottom hairline, optional file note, and
/// generously spaced hunks underneath. Both the file header and each hunk header
/// pin cleanly to the top while scrolling so actions stay one click away.
fn file_section(
    ui: &mut egui::Ui,
    f: &mut FileDiff,
    sec: &FileSection,
    view: &View,
    dm: &mut DiffMut,
    ruler_marks: &mut Vec<RulerMark>,
) {
    let pal = view.pal;
    let fi = sec.fi;
    let mut head_row = Rect::NOTHING;

    let head_resp = ui
        .vertical(|ui| {
            ui.set_width(view.content_w);
            ui.spacing_mut().item_spacing.y = 4.0;

            head_row = file_header_row(ui, f, sec, view, dm.clicks);

            let notes = sec.file_notes(pal);
            for n in &notes {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if n.icon != Icon::Message {
                        icons::label(ui, n.icon, n.color);
                    }
                    let r = ui.add(
                        egui::Label::new(RichText::new(&n.text).size(12.0).color(n.color))
                            .wrap()
                            .selectable(true),
                    );
                    if let Some(t) = &n.tip {
                        r.on_hover_text(RichText::new(t).monospace().size(11.5));
                    }
                });
            }

            ui.add_space(6.0);
            let y = ui.cursor().top();
            ui.painter()
                .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, pal.border));
        })
        .response;

    if sec.selected && sec.collapsed && dm.focus.scroll_to_sel {
        ui.scroll_to_rect(head_resp.rect, Some(Align::Min));
        dm.focus.scroll_to_sel = false;
    }

    // A lockfile's dependency changes, shown even while its hunks are folded.
    if let Some(d) = sec.insight.and_then(|i| i.lock.as_deref()) {
        ui.add_space(12.0);
        lock_card(ui, fi, d, view);
    }

    let top = ui.clip_rect().top();
    let will_pin_file = !sec.collapsed && head_row.top() < top + 14.0;
    let show_file_note = f.file_mode.is_some() && !sec.file_note_hidden;
    let fn_h_id = file_note_height_id(fi, &f.path);
    let cached_fn_h = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(fn_h_id))
        .unwrap_or(114.0);

    if f.file_mode.is_some() && !sec.file_note_hidden {
        ui.add_space(12.0);
        if will_pin_file {
            ui.allocate_space(vec2(view.content_w, cached_fn_h));
        } else {
            let nr = file_note(ui, f, sec, dm.focus.take_file_note(fi), view, dm.clicks);
            ui.ctx().data_mut(|d| d.insert_temp(fn_h_id, nr.height()));
        }
    }

    if sec.collapsed {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(
                RichText::new(format!(
                    "{} hunk{} folded — click filename{} to expand.",
                    f.hunks.len(),
                    if f.hunks.len() == 1 { "" } else { "s" },
                    keys::key(Command::ToggleFold)
                        .map(|k| format!(" or press {k}"))
                        .unwrap_or_default()
                ))
                .font(sans_light(12.0))
                .color(pal.faint),
            );
        });
        let y0 = head_resp.rect.top();
        let y1 = ui.cursor().top().max(head_resp.rect.bottom());
        let stats = f.line_stats();
        if stats.removed > 0 {
            ruler_marks.push(RulerMark {
                y0,
                y1,
                kind: MarkKind::Del,
            });
        }
        if stats.added > 0 {
            ruler_marks.push(RulerMark {
                y0,
                y1,
                kind: MarkKind::Add,
            });
        }
        let has_acc =
            f.hunks.iter().enumerate().any(|(hi, h)| {
                !h.comments.is_empty() || view.search_by_hunk.contains_key(&(fi, hi))
            });
        if has_acc {
            ruler_marks.push(RulerMark {
                y0,
                y1,
                kind: MarkKind::Accent,
            });
        }
        return;
    }

    let pinned_file_h = head_row.height()
        + 24.0
        + if show_file_note {
            cached_fn_h + 12.0
        } else {
            0.0
        };
    ui.add_space(16.0);
    ruler_marks.extend(file_hunks(ui, f, sec, view, pinned_file_h, dm));
    let sec_bottom = ui.cursor().top();

    // Pin the file heading (and its whole-file note composer when active) cleanly
    // at the top while this file's hunks scroll underneath.
    if will_pin_file && sec_bottom > top {
        let y = top.min(sec_bottom - pinned_file_h);
        let backdrop = Rect::from_x_y_ranges(ui.clip_rect().x_range(), y..=y + pinned_file_h);
        let at = Rect::from_x_y_ranges(head_row.x_range(), y..=y + pinned_file_h);
        let mut pui = pinned_ui(ui, at, ("pinned_file", fi));
        pui.interact(backdrop, pui.scope_id().with("bg"), Sense::click());
        let p = pui.painter().clone();
        p.rect_filled(backdrop, 0, pal.canvas);
        p.hline(at.x_range(), at.bottom(), Stroke::new(1.0, pal.border));
        pui.add_space(14.0);
        file_header_row(&mut pui, f, sec, view, dm.clicks);
        if f.file_mode.is_some() && !sec.file_note_hidden {
            pui.add_space(8.0);
            let nr = file_note(
                &mut pui,
                f,
                sec,
                dm.focus.take_file_note(fi),
                view,
                dm.clicks,
            );
            ui.ctx().data_mut(|d| d.insert_temp(fn_h_id, nr.height()));
        }
    }
}

/// The single-line file heading row (fold arrow, path, badges, stats, quiet file actions).
fn file_header_row(
    ui: &mut egui::Ui,
    f: &FileDiff,
    sec: &FileSection,
    view: &View,
    clicks: &mut Clicks,
) -> Rect {
    let pal = view.pal;
    let fi = sec.fi;
    ui.horizontal(|ui| {
        ui.set_width(view.content_w);
        ui.spacing_mut().item_spacing.x = 8.0;

        let arrow = fold_arrow(ui, sec.collapsed, pal);
        let mut path_clicked = false;
        // The quiet whole-file links go in first, from the right, so the path
        // and its badges get only the room they leave.
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            for (d, label, on, col, tip) in [
                (
                    Decision::Comment,
                    "Comment",
                    f.file_mode == Some(Decision::Comment),
                    pal.amber,
                    "Comment on the whole file",
                ),
                (
                    Decision::Reject,
                    "Reject",
                    f.all(Decision::Reject),
                    pal.red,
                    "Reject the whole file, with one reason",
                ),
                (
                    Decision::Approve,
                    "Approve file",
                    f.all(Decision::Approve),
                    pal.green,
                    "Approve the whole file",
                ),
            ] {
                let fg = if on { col } else { pal.faint };
                let tip = keys::with_key(tip, Command::File(d));
                if text_link(ui, label, fg, col).on_hover_text(tip).clicked() {
                    clicks.file_action = Some((fi, d));
                }
            }
            if !f.binary {
                ui.label(RichText::new("·").size(12.0).color(pal.border));
                let is_full = sec.gaps.is_some();
                let label = if is_full { "Diff only" } else { "Full file" };
                let col = if is_full { pal.text } else { pal.faint };
                if text_link(ui, label, col, pal.text)
                    .on_hover_text(keys::with_key(
                        "Show or hide unchanged code around the hunks",
                        Command::ToggleFull,
                    ))
                    .clicked()
                {
                    clicks.full = Some(fi);
                }
            }
            if !f.binary && crate::preview::render::kind(&f.path).is_some() {
                let label = if sec.rendered {
                    "Hide rendered"
                } else {
                    "Rendered"
                };
                let col = if sec.rendered { pal.text } else { pal.faint };
                if text_link(ui, label, col, pal.text)
                    .on_hover_text(keys::with_key(
                        "Show the file as it renders, above its hunks",
                        Command::ToggleRendered,
                    ))
                    .clicked()
                {
                    clicks.rendered = Some(fi);
                }
            }
            if let Some(mode) = f.file_mode
                && sec.file_note_hidden
            {
                let col = pal.decision_color(mode);
                let label = if f.note.trim().is_empty() {
                    "Add note"
                } else {
                    "Show note"
                };
                if text_link(ui, label, col, pal.text)
                    .on_hover_text("Expand the whole-file note box")
                    .clicked()
                {
                    clicks.toggle_file_note_hide = Some(fi);
                }
            }
            ui.add_space(8.0);

            // Left of the links: the path, shortened to leave room for its badges.
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let badges = |ui: &mut egui::Ui| {
                    if let Some(from) = &f.old_path {
                        let font = mono_light(11.5);
                        let from_fit =
                            fit_start(from, FROM_MAX_W, text_width(ui.painter(), font.clone()));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            icons::label(ui, Icon::From, pal.faint);
                            ui.label(RichText::new(from_fit).font(font).color(pal.faint));
                        })
                        .response
                        .on_hover_text(format!("Renamed from {from}"));
                    }

                    if let Some(ins) = sec.insight
                        && ins.noise
                    {
                        pill(ui, None, "generated", pal.faint, pal.subtle, pal.border)
                            .on_hover_text("Lockfile or generated file: z approves them all");
                    }

                    line_stats(ui, f.line_stats(), 12.0, pal);

                    if let Some(hl) = &f.hl {
                        ui.label(
                            RichText::new(&hl.lang)
                                .font(mono_light(11.0))
                                .color(pal.faint),
                        );
                    }

                    if let Some(ins) = sec.insight {
                        for (sev, n) in ins.tally() {
                            let tip: Vec<String> = ins
                                .flags
                                .iter()
                                .filter(|fl| fl.severity() == sev)
                                .map(|fl| fl.head())
                                .collect();
                            let col = pal.severity_color(sev);
                            let (bg, bd) = match sev {
                                crate::risk::Severity::High => (pal.red_bg, pal.red_bd),
                                crate::risk::Severity::Medium => (pal.amber_bg, pal.amber_bd),
                                crate::risk::Severity::Low => (pal.subtle, pal.border),
                            };
                            pill(ui, Some(Icon::Warning), &n.to_string(), col, bg, bd)
                                .on_hover_text(format!(
                                    "{} risk:\n{}",
                                    sev.label(),
                                    tip.join("\n")
                                ));
                        }
                    }
                };
                let room = ui.available_width() - measure_width(ui, badges) - 8.0;
                let (job, cut) = path_job(ui.painter(), &f.path, room, pal);
                let mut path = ui
                    .add(egui::Label::new(job).sense(Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if cut {
                    path = path.on_hover_text(&f.path);
                }
                path_clicked = path.clicked();
                badges(ui);
            });
        });
        if arrow.clicked() || path_clicked {
            clicks.fold = Some(fi);
        }
    })
    .response
    .rect
}

/// Widest a rename's old path gets in a file heading before it's shortened.
const FROM_MAX_W: f32 = 240.0;

/// The heading's path in `room` points wide: whole if it fits, else with the
/// directory cut from the left (`…/nested/main.rs`), else the file name alone,
/// cut at the end. Also says whether anything was cut.
fn path_job(p: &egui::Painter, path: &str, room: f32, pal: &Palette) -> (LayoutJob, bool) {
    let dir_font = mono_light(14.0);
    let name_font = mono_medium(14.5);
    let (dir, name) = split_path(path);
    let dir_w = text_width(p, dir_font.clone());
    let name_w = text_width(p, name_font.clone());
    let name_room = room - dir_w(if dir.is_empty() { "" } else { "…/" });
    let (fit_dir, fit_name) = if dir_w(dir) + name_w(name) <= room {
        (dir.to_owned(), name.to_owned())
    } else if name_w(name) <= name_room {
        (fit_start(dir, room - name_w(name), &dir_w), name.to_owned())
    } else {
        (String::new(), fit_end(name, room, &name_w))
    };
    let cut = fit_dir != dir || fit_name != name;
    let (dir, name) = (fit_dir, fit_name);
    let mut job = LayoutJob::default();
    job.append(
        &dir,
        0.0,
        TextFormat {
            font_id: dir_font,
            color: pal.faint,
            ..Default::default()
        },
    );
    job.append(
        &name,
        0.0,
        TextFormat {
            font_id: name_font,
            color: pal.text,
            ..Default::default()
        },
    );
    (job, cut)
}

// Keyed by path so a reload that reorders files can't hand one file's note state to
// another. Not by `cache_gen`: that changes whenever a file finishes highlighting,
// which would drop the note box's focus and undo history while the reviewer types.
fn file_note_height_id(fi: usize, path: &str) -> egui::Id {
    egui::Id::unique(("file_note_h", fi, path))
}

fn file_note_edit_id(fi: usize, path: &str) -> egui::Id {
    egui::Id::unique(("file_note_edit", fi, path))
}

/// The whole-file note box, for a file rejected or commented on as a whole.
fn file_note(
    ui: &mut egui::Ui,
    f: &mut FileDiff,
    sec: &FileSection,
    focus: bool,
    view: &View,
    clicks: &mut Clicks,
) -> Rect {
    let (fi, reasons) = (sec.fi, sec.reasons);
    let pal = view.pal;
    let (heading, hint, col, bd) = if f.file_mode == Some(Decision::Reject) {
        (
            "Whole-file rejection reason (covers all hunks)",
            "Why is the whole file rejected? Sent to the agent once, for all its hunks",
            pal.red,
            pal.red_bd,
        )
    } else {
        (
            "Comment on the whole file",
            "A comment on the whole file, sent to the agent",
            pal.amber,
            pal.amber_bd,
        )
    };
    egui::Frame::new()
        .fill(pal.subtle)
        .stroke(Stroke::new(1.0, bd))
        .corner_radius(7)
        .inner_margin(egui::Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(view.content_w - 30.0);
            ui.spacing_mut().item_spacing.y = 7.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new(heading).font(sans_semibold(12.0)).color(col));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if text_link(ui, "Hide", pal.faint, pal.text)
                        .on_hover_text("Collapse this note box while reading")
                        .clicked()
                    {
                        clicks.toggle_file_note_hide = Some(fi);
                    }
                });
            });
            let id = file_note_edit_id(fi, &f.path);
            let r = note_box_id(ui, id, &mut f.note, hint, pal.border, pal, 2);
            if focus {
                r.request_focus();
            }
            reason_chips(ui, reasons, &mut f.note, pal);
        })
        .response
        .rect
}

/// The file's hunks, and the gaps between them in full-file mode. Returns the marks
/// they put on the overview ruler.
fn file_hunks(
    ui: &mut egui::Ui,
    f: &mut FileDiff,
    sec: &FileSection,
    view: &View,
    file_head_h: f32,
    dm: &mut DiffMut,
) -> Vec<RulerMark> {
    let mut ruler_marks = Vec::new();
    let fi = sec.fi;
    // Hunk headers stick directly below the pinned file header.
    let pin = ui.clip_rect().top() + file_head_h;
    let backdrop_x = ui.clip_rect().x_range();
    let total = f.hunks.len();
    let total_hunks = total;
    let digits = f.old.len().max(f.new.len()).to_string().len().max(3);
    let file_reason = f.file_mode == Some(Decision::Reject);
    let gaps = sec.gaps;
    let widest = cached_widest(ui.ctx(), fi, f, gaps, sec.expanded_gaps);
    let one_sided = f.is_one_sided();
    let gap_totals: Vec<usize> = if gaps.is_none() && !f.binary {
        (0..=f.hunks.len()).map(|i| f.gap_span(i).2).collect()
    } else {
        Vec::new()
    };
    let old_label = match &f.old_path {
        Some(from) => format!("Original · {from}"),
        None => "Original".into(),
    };
    let new_label = if f.old_path.is_some() {
        format!("Modified · {}", f.path)
    } else {
        "Modified".into()
    };
    let show_split_header = view.split && !one_sided && !f.binary && !f.hunks.is_empty();
    let f_binary = f.binary;
    let gap_at = |idx: usize| gap_spec(fi, idx, total_hunks, gaps, &gap_totals);
    let FileDiff {
        hunks,
        hl,
        path,
        old_bytes,
        new_bytes,
        ..
    } = f;

    if sec.rendered && !f_binary {
        let sides = (&old_bytes[..], &new_bytes[..]);
        rendered_view(ui, (fi, path), sides, hunks, view, one_sided, dm);
    }

    if show_split_header {
        // Under the rendered view, which has its own columns, say these are the source's.
        let (old_label, new_label) = if sec.rendered {
            (format!("{old_label} source"), format!("{new_label} source"))
        } else {
            (old_label, new_label)
        };
        super::code::split_pane_header(
            ui,
            view.content_w,
            digits,
            view.char_w,
            view.split_ratio,
            (&old_label, &new_label),
            view.pal,
        );
        ui.add_space(10.0);
    }

    let base_ctx = HunkCtx {
        pal: view.pal,
        hl: hl.as_ref(),
        selected: false,
        row_h: view.row_h,
        char_w: view.char_w,
        digits,
        widest,
        content_w: view.content_w,
        mono: &view.mono,
        label: None,
        file_reason,
        focus_note: false,
        split: view.split && !one_sided,
        split_ratio: view.split_ratio,
        wrap: view.wrap,
        sync_scroll: view.sync_scroll,
        hscroll_cmd: None,
        gap: true,
        picked: None,
        cursor: None,
        scroll_to_cursor: false,
        focus_comment: None,
        pinned_h: file_head_h,
        pin_y: pin,
        note_hidden: false,
        notes: Vec::new(),
        notes_expanded: false,
        reasons: sec.reasons,
        id_salt: (fi, 0),
        search: view.search,
        search_lines: &[],
        active_match: None,
        active_nth: None,
        scroll_to_match: false,
        highlight_ident: view
            .highlighted_ident
            .and_then(|(hfi, s)| (hfi == fi).then_some(s)),
        collapsed: false,
        mechanical_banner: None,
        can_split: false,
        suggest_label: None,
        suggest_editing: None,
        focus_suggest: false,
        preview: None,
    };

    for (hi, h) in hunks.iter_mut().enumerate() {
        if hi > 0 {
            ui.add_space(24.0);
        }
        // Like the files, each hunk (with the unchanged lines above it) has its own
        // id scope and is only laid out near the viewport, so a file with hundreds
        // of hunks doesn't cost them all on every frame.
        let top = ui.cursor().top();
        let scope = ("diff_hunk", hi);
        let fp = hunk_fp(h);
        if let Some(b) = Block::skippable(dm.hunks.get(&(fi, hi)), fp, top, view.near)
            && !view.must_draw.hunk(fi, hi)
        {
            b.place(ui, scope, view.content_w, &mut ruler_marks);
            continue;
        }
        let first_mark = ruler_marks.len();
        ui.push_id(scope, |ui| {
            if let Some(gap) = gap_at(hi) {
                file_gap(ui, sec, gap, &base_ctx, dm.clicks);
                ui.add_space(12.0);
            }
            let selected = view.sel == Some((fi, hi));
            let here = view.lines.filter(|l| (l.fi, l.hi) == (fi, hi));
            let hunk_active = view
                .active_match
                .filter(|&((mf, mh, _), _)| (mf, mh) == (fi, hi));
            let hunk_active_match = hunk_active.map(|((_, _, ml), _)| ml);
            let scroll_to_match = view.scroll_to_match && hunk_active_match.is_some();
            let scroll_to_cursor =
                here.is_some() && selected && dm.focus.scroll_to_sel && !scroll_to_match;
            let focus_comment = match dm.focus.line {
                Some((f2, h2, ci)) if (f2, h2) == (fi, hi) => {
                    dm.focus.line = None;
                    Some(ci)
                }
                _ => None,
            };
            let label = if total > 1 {
                Some(format!("{}/{total}", hi + 1))
            } else {
                None
            };
            let search_lines = view
                .search_by_hunk
                .get(&(fi, hi))
                .map_or(&[][..], Vec::as_slice);
            let active_suggest = dm.suggest.as_deref_mut().filter(|s| s.target.hi == hi);
            let suggest_label = active_suggest
                .as_ref()
                .map(|s| h.suggest_scope(s.target.range));
            let suggest_editing = active_suggest.as_ref().and_then(|s| s.target.existing);
            let focus_suggest = if dm.focus.suggest_box == Some((fi, hi)) {
                dm.focus.suggest_box = None;
                true
            } else {
                false
            };
            let suggest_buf = active_suggest.map(|s| &mut s.buffer);
            let ctx = HunkCtx {
                notes: sec.hunk_notes(hi, view.pal),
                notes_expanded: sec.expanded_notes.contains(&(fi, hi)),
                note_hidden: sec.hidden_hunk_notes.contains(&(fi, hi)),
                selected,
                label,
                focus_note: selected && std::mem::take(&mut dm.focus.hunk_note),
                gap: false,
                picked: here.map(|l| l.range()),
                cursor: here.map(|l| l.cursor),
                scroll_to_cursor,
                focus_comment,
                id_salt: (fi, hi),
                hscroll_cmd: selected.then_some(view.hscroll_cmd).flatten(),
                search_lines,
                active_match: hunk_active_match,
                active_nth: hunk_active.and_then(|(_, nth)| nth),
                scroll_to_match,
                collapsed: sec.collapsed_hunks.contains(&(fi, hi)),
                mechanical_banner: h.mechanical.as_ref().map(|m| m.banner(path)),
                can_split: crate::diff::can_split_hunk(h),
                suggest_label,
                suggest_editing,
                focus_suggest,
                preview: (h.header == crate::diff::BINARY).then_some(super::preview::Input {
                    fi,
                    old: old_bytes,
                    new: new_bytes,
                    svg: false,
                }),
                ..base_ctx.clone()
            };
            let mut out = hunk_ui(ui, h, suggest_buf, ctx.clone());
            ruler_marks.extend(std::mem::take(&mut out.ruler_marks));
            // Pin the hunk header (and its note composer when open) right below the
            // sticky file header while its code scrolls under it.
            if out.head.top() < pin + 8.0 && out.rect.bottom() > pin {
                let pinned =
                    pinned_hunk_header(ui, h, &ctx, out.head, out.rect.bottom(), backdrop_x);
                if pinned.clicked || pinned.action.is_some() {
                    dm.clicks.select = Some((fi, hi));
                }
                if pinned.action.is_some() {
                    dm.clicks.decision = pinned.action;
                }
                if pinned.clear {
                    dm.clicks.clear = Some((fi, hi));
                }
                if pinned.toggle_note_hide {
                    dm.clicks.toggle_hunk_note_hide = Some((fi, hi));
                }
                if pinned.split {
                    dm.clicks.split = Some((fi, hi));
                }
                if pinned.suggest_open {
                    dm.clicks.suggest_open = Some((fi, hi, None));
                }
            }
            if let Some((target, align)) = out.scroll_target {
                ui.scroll_to_rect(target, align);
                dm.focus.scroll_to_sel = false;
                // The line jump has reached its row; stop asking for it.
                if dm
                    .focus
                    .scroll_to_line
                    .is_some_and(|(lf, lh, _)| (lf, lh) == (fi, hi))
                {
                    dm.focus.scroll_to_line = None;
                }
            }
            if scroll_to_cursor {
                dm.focus.scroll_to_sel = false;
            }
            dm.clicks.record_hunk(fi, hi, &out);
            if selected && dm.focus.scroll_to_sel {
                let under_file = out.rect.with_min_y(out.rect.top() - file_head_h - 12.0);
                ui.scroll_to_rect(under_file, Some(Align::Min));
                dm.focus.scroll_to_sel = false;
            }
        });
        let b = Block::measured(ui, top, &ruler_marks, first_mark, fp);
        dm.hunks.insert((fi, hi), b);
    }
    if let Some(gap) = gap_at(total) {
        ui.add_space(12.0);
        file_gap(ui, sec, gap, &base_ctx, dm.clicks);
    }
    ruler_marks
}

/// How many of a lockfile's changes show before "Show all".
const LOCK_LINES: usize = 12;

/// A lockfile's dependency changes: a summary line, then each change.
fn lock_card(ui: &mut egui::Ui, fi: usize, d: &crate::preview::lock::Diff, view: &View) {
    use crate::preview::lock::Mark;
    let pal = view.pal;
    let open_id = egui::Id::unique(("lock_card_all", fi));
    let mut all = ui
        .ctx()
        .data(|m| m.get_temp::<bool>(open_id))
        .unwrap_or(false);
    let lines = d.lines();
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border_soft))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_width(view.content_w - 32.0);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Dependencies")
                        .font(sans_semibold(12.0))
                        .color(pal.muted),
                );
                ui.label(RichText::new(d.summary()).size(12.0).color(pal.text));
            });
            if lines.is_empty() {
                return;
            }
            ui.add_space(4.0);
            let shown = if all { lines.len() } else { LOCK_LINES };
            for l in lines.iter().take(shown) {
                let col = match l.mark {
                    Mark::Source | Mark::Removed => pal.red,
                    Mark::Major => pal.amber,
                    Mark::Bump => pal.blue,
                    Mark::Added => pal.green,
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_sized(
                        [18.0, 16.0],
                        egui::Label::new(
                            RichText::new(l.mark.sign())
                                .font(view.mono.clone())
                                .color(col),
                        ),
                    );
                    ui.label(RichText::new(&l.text).font(view.mono.clone()).color(
                        if matches!(l.mark, Mark::Source | Mark::Major) {
                            col
                        } else {
                            pal.text
                        },
                    ));
                });
            }
            if lines.len() > LOCK_LINES {
                let label = if all {
                    "Show fewer".to_owned()
                } else {
                    format!("Show all {}", lines.len())
                };
                if text_link(ui, &label, pal.faint, pal.text).clicked() {
                    all = !all;
                }
            }
        });
    ui.ctx().data_mut(|m| m.insert_temp(open_id, all));
}

/// File `fi`'s rendered view above its hunks: an SVG through the image preview,
/// or a Markdown document with the blocks its hunks change marked.
fn rendered_view(
    ui: &mut egui::Ui,
    (fi, path): (usize, &str),
    (old, new): (&[u8], &[u8]),
    hunks: &[crate::diff::Hunk],
    view: &View,
    one_sided: bool,
    dm: &mut DiffMut,
) {
    use crate::preview::render::Rendered;
    let Some(kind) = crate::preview::render::kind(path) else {
        return;
    };
    let pal = view.pal;
    match kind {
        Rendered::Svg => {
            egui::Frame::new()
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pal.border_soft))
                .corner_radius(8)
                .show(ui, |ui| {
                    let input = super::preview::Input {
                        fi,
                        old,
                        new,
                        svg: true,
                    };
                    let svg = |b: &[u8]| crate::preview::render::svg_size(b).is_some();
                    if svg(old) || svg(new) {
                        super::preview::show(ui, input, pal, view.content_w - 2.0);
                    } else {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add_space(14.0);
                            ui.label(
                                RichText::new("Neither version is an SVG with an <svg> tag.")
                                    .font(sans_light(12.0))
                                    .color(pal.faint),
                            );
                        });
                        ui.add_space(10.0);
                    }
                });
        }
        Rendered::Markdown | Rendered::Notebook => {
            let input = super::rendered::Input {
                notebook: kind == Rendered::Notebook,
                fi,
                old,
                new,
                hunks,
                sel: view.sel.filter(|s| s.0 == fi).map(|s| s.1),
                split: view.split && !one_sided,
                syntax_theme: view.syntax_theme,
            };
            if let Some(hi) = super::rendered::show(ui, &input, pal, view.content_w) {
                dm.clicks.select = Some((fi, hi));
            }
        }
    }
    ui.add_space(20.0);
}

/// The widest line of file `fi` in characters, among its hunks, full-file gaps,
/// and incrementally expanded gaps. Kept between frames, so unfolded files aren't
/// scanned character by character on every frame.
fn cached_widest(
    ctx: &egui::Context,
    fi: usize,
    f: &FileDiff,
    gaps: Option<&Vec<Vec<DLine>>>,
    expanded_gaps: &HashMap<(usize, usize), ExpandedGap>,
) -> f32 {
    let id = egui::Id::unique(("approbo_widest", fi));
    let (exp_top, exp_bot) = expanded_gaps
        .iter()
        .filter(|&((efi, _), _)| *efi == fi)
        .fold((0usize, 0usize), |(t, b), (_, g)| {
            (t + g.top.len(), b + g.bottom.len())
        });
    let key = (
        super::code::cache_gen(ctx),
        f.hunks.len(),
        gaps.is_some(),
        f.old.len(),
        f.new.len(),
        exp_top,
        exp_bot,
    );
    if let Some((_, w)) = ctx
        .data(|d| d.get_temp::<((u64, usize, bool, usize, usize, usize, usize), f32)>(id))
        .filter(|(k, _)| *k == key)
    {
        return w;
    }
    let w = f
        .hunks
        .iter()
        .map(|h| max_chars(h.lines.iter()))
        .chain(gaps.into_iter().flatten().map(|g| max_chars(g.iter())))
        .chain(
            expanded_gaps
                .iter()
                .filter(|&((efi, _), _)| *efi == fi)
                .flat_map(|(_, g)| [max_chars(g.top.iter()), max_chars(g.bottom.iter())]),
        )
        .fold(0.0, f32::max);
    ctx.data_mut(|d| d.insert_temp(id, (key, w)));
    w
}

/// A gap between hunks: its unchanged lines in full-file mode, or else a bar that
/// reveals them a few at a time.
fn file_gap(
    ui: &mut egui::Ui,
    sec: &FileSection,
    gap: Gap,
    base_ctx: &HunkCtx,
    clicks: &mut Clicks,
) {
    if let Some(lines) = sec.gaps.and_then(|g| g.get(gap.idx)) {
        let gap_ctx = HunkCtx {
            id_salt: (gap.fi, 10_000 + gap.idx),
            ..base_ctx.clone()
        };
        if let Some(ratio) = gap_ui(ui, lines, &gap_ctx) {
            clicks.split_ratio = Some(ratio);
        }
    } else {
        let expanded = sec.expanded_gaps.get(&(gap.fi, gap.idx));
        expandable_gap_ui(ui, gap, expanded, base_ctx, clicks);
    }
}

/// Descriptor for the gap before hunk `idx` (or after the last one), unless it's empty.
fn gap_spec(
    fi: usize,
    idx: usize,
    total_hunks: usize,
    gaps: Option<&Vec<Vec<DLine>>>,
    gap_totals: &[usize],
) -> Option<Gap> {
    let full = gaps.and_then(|g| g.get(idx)).is_some_and(|g| !g.is_empty());
    let total = gap_totals.get(idx).copied().unwrap_or(0);
    (full || total > 0).then_some(Gap {
        fi,
        idx,
        total,
        has_above: idx > 0,
        has_below: idx < total_hunks,
    })
}

/// The unchanged lines between two hunks, or before the first or after the last:
/// gap `idx` of file `fi`, `total` lines long, with a hunk above and below it or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gap {
    fi: usize,
    idx: usize,
    total: usize,
    has_above: bool,
    has_below: bool,
}

/// Render incrementally revealed unchanged lines and an expansion fold bar for
/// any remaining hidden lines in gap `gap_idx`.
fn expandable_gap_ui(
    ui: &mut egui::Ui,
    gap: Gap,
    expanded: Option<&ExpandedGap>,
    base_ctx: &HunkCtx,
    clicks: &mut Clicks,
) {
    let Gap {
        fi,
        idx: gap_idx,
        total: gap_total,
        has_above,
        has_below,
    } = gap;
    let top_lines = expanded.map_or(&[][..], |e| e.top.as_slice());
    let bot_lines = expanded.map_or(&[][..], |e| e.bottom.as_slice());
    let remaining = gap_total.saturating_sub(top_lines.len() + bot_lines.len());

    if !top_lines.is_empty() {
        let gap_ctx = HunkCtx {
            id_salt: (fi, 20_000 + gap_idx * 2),
            ..base_ctx.clone()
        };
        if let Some(ratio) = gap_ui(ui, top_lines, &gap_ctx) {
            clicks.split_ratio = Some(ratio);
        }
        if remaining > 0 {
            ui.add_space(6.0);
        }
    }

    if remaining > 0 {
        let pal = base_ctx.pal;
        egui::Frame::new()
            .fill(pal.subtle)
            .stroke(Stroke::new(1.0, pal.border_soft))
            .corner_radius(5)
            .inner_margin(egui::Margin::symmetric(12, 4))
            .show(ui, |ui| {
                ui.set_width(base_ctx.content_w - 24.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.label(
                        RichText::new(format!(
                            "{remaining} unchanged line{}",
                            if remaining == 1 { "" } else { "s" }
                        ))
                        .font(mono_light(11.0))
                        .color(pal.faint),
                    );
                    if remaining <= 20 {
                        if text_link(ui, &format!("Expand {remaining}"), pal.muted, pal.text)
                            .clicked()
                        {
                            clicks.expand_gap = Some((fi, gap_idx, ExpandDir::All));
                        }
                    } else {
                        if has_above
                            && text_link(ui, "↓ 20 down", pal.muted, pal.text)
                                .on_hover_text("Reveal 20 unchanged lines below the hunk above")
                                .clicked()
                        {
                            clicks.expand_gap = Some((fi, gap_idx, ExpandDir::Down));
                        }
                        if has_below
                            && text_link(ui, "↑ 20 up", pal.muted, pal.text)
                                .on_hover_text("Reveal 20 unchanged lines above the hunk below")
                                .clicked()
                        {
                            clicks.expand_gap = Some((fi, gap_idx, ExpandDir::Up));
                        }
                        if text_link(ui, &format!("Show all {remaining}"), pal.faint, pal.text)
                            .clicked()
                        {
                            clicks.expand_gap = Some((fi, gap_idx, ExpandDir::All));
                        }
                    }
                });
            });
        if !bot_lines.is_empty() {
            ui.add_space(6.0);
        }
    }

    if remaining > 0 && !bot_lines.is_empty() {
        let gap_ctx = HunkCtx {
            id_salt: (fi, 20_000 + gap_idx * 2 + 1),
            ..base_ctx.clone()
        };
        if let Some(ratio) = gap_ui(ui, bot_lines, &gap_ctx) {
            clicks.split_ratio = Some(ratio);
        }
    }
}

/// Map a content-space vertical span `[y0, y1]` (screen coords relative to
/// `content_top`) onto the overview ruler's `[ruler_top, ruler_top + ruler_h]`,
/// enforcing a minimum visible tick height `min_h`.
fn map_mark_to_ruler(
    y0: f32,
    y1: f32,
    content_top: f32,
    scale_h: f32,
    ruler_top: f32,
    ruler_h: f32,
    min_h: f32,
) -> (f32, f32) {
    let scale_h = scale_h.max(1.0);
    let rel0 = (y0 - content_top).clamp(0.0, scale_h);
    let rel1 = (y1 - content_top).clamp(rel0, scale_h);
    let mut top = ruler_top + (rel0 / scale_h) * ruler_h;
    let mut bot = ruler_top + (rel1 / scale_h) * ruler_h;
    let min_h = min_h.min(ruler_h);
    if bot - top < min_h {
        let mid = (top + bot) * 0.5;
        top = (mid - min_h * 0.5).max(ruler_top);
        bot = (top + min_h).min(ruler_top + ruler_h);
        top = (bot - min_h).max(ruler_top);
    }
    (top, bot)
}

/// Target vertical scroll offset when clicking or dragging the overview ruler at
/// `pointer_y`. Returns `None` when the diff already fits inside the viewport.
fn ruler_click_scroll_y(
    pointer_y: f32,
    ruler_top: f32,
    ruler_h: f32,
    content_h: f32,
    viewport_h: f32,
) -> Option<f32> {
    let max_scroll = content_h - viewport_h;
    if max_scroll <= 1.0 || ruler_h <= 0.0 {
        return None;
    }
    let frac = ((pointer_y - ruler_top) / ruler_h).clamp(0.0, 1.0);
    let doc_y = frac * content_h;
    Some((doc_y - viewport_h * 0.5).clamp(0.0, max_scroll))
}

/// Where the diff's scroll area is: where its content starts on screen, how tall the
/// content and the view are, and how far down it's scrolled.
#[derive(Clone, Copy)]
struct DiffScroll {
    content_top: f32,
    content_h: f32,
    viewport_h: f32,
    scroll_y: f32,
}

/// Slim vertical diff overview ruler on the right edge of the diff canvas:
/// red/green ticks aligned 1:1 with the rendered deleted/added lines, amber ticks
/// for comments and search matches, and a viewport frame when scrollable.
fn diff_overview_ruler(
    ui: &mut egui::Ui,
    rect: Rect,
    scroll: DiffScroll,
    marks: &[RulerMark],
    pal: &Palette,
) -> Option<f32> {
    let DiffScroll {
        content_top,
        content_h,
        viewport_h,
        scroll_y,
    } = scroll;
    if rect.height() < 24.0 {
        return None;
    }
    let scrollable = content_h > viewport_h + 1.0;
    let mut resp = ui.interact(
        rect,
        ui.make_persistent_id("diff_overview_ruler"),
        if scrollable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    if scrollable {
        resp = resp
            .on_hover_text("Diff overview · Click or drag to scroll")
            .on_hover_cursor(egui::CursorIcon::PointingHand);
    } else {
        resp = resp.on_hover_text("Diff overview");
    }

    let p = ui.painter();
    p.vline(
        rect.left(),
        rect.y_range(),
        Stroke::new(1.0, pal.border_soft),
    );

    // When the diff fits inside the viewport, scale against viewport_h so every
    // tick lines up horizontally with its exact line on the canvas.
    let scale_h = content_h.max(viewport_h).max(1.0);
    let h = rect.height();

    if scrollable {
        let (vy0, vy1) = map_mark_to_ruler(
            content_top + scroll_y,
            content_top + scroll_y + viewport_h,
            content_top,
            scale_h,
            rect.top(),
            h,
            12.0,
        );
        let view_rect = Rect::from_min_max(pos2(rect.left() + 1.0, vy0), pos2(rect.right(), vy1));
        p.rect_filled(view_rect, 2.0, pal.text.gamma_multiply(0.08));
        p.rect_stroke(
            view_rect,
            2.0,
            Stroke::new(1.0, pal.faint.gamma_multiply(0.35)),
            egui::StrokeKind::Inside,
        );
    }

    // Paint deletions (left lane) and additions (right lane) first, then accents
    // on top so comments and search matches stay visible over change ticks.
    for mark in marks {
        match mark.kind {
            MarkKind::Del => {
                let (y0, y1) =
                    map_mark_to_ruler(mark.y0, mark.y1, content_top, scale_h, rect.top(), h, 2.0);
                let r =
                    Rect::from_min_max(pos2(rect.left() + 2.0, y0), pos2(rect.left() + 6.5, y1));
                p.rect_filled(r, 1.0, pal.red);
            }
            MarkKind::Add => {
                let (y0, y1) =
                    map_mark_to_ruler(mark.y0, mark.y1, content_top, scale_h, rect.top(), h, 2.0);
                let r =
                    Rect::from_min_max(pos2(rect.left() + 7.5, y0), pos2(rect.left() + 12.0, y1));
                p.rect_filled(r, 1.0, pal.green);
            }
            MarkKind::Accent => {}
        }
    }
    for mark in marks {
        if mark.kind == MarkKind::Accent {
            let (y0, y1) =
                map_mark_to_ruler(mark.y0, mark.y1, content_top, scale_h, rect.top(), h, 2.5);
            let r = Rect::from_min_max(pos2(rect.left() + 2.0, y0), pos2(rect.right() - 2.0, y1));
            p.rect_filled(r, 1.0, pal.amber);
        }
    }

    if scrollable
        && (resp.clicked() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        return ruler_click_scroll_y(pos.y, rect.top(), h, content_h, viewport_h);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{map_mark_to_ruler, ruler_click_scroll_y};

    #[test]
    fn small_diff_maps_one_to_one_with_canvas() {
        // Content fits inside an 800px viewport starting at y = 50:
        // scale_h = max(300, 800) = 800, so a line at screen y = 200..220
        // lands at ruler y = 200..220 without being stretched.
        let (y0, y1) = map_mark_to_ruler(200.0, 220.0, 50.0, 800.0, 50.0, 800.0, 2.0);
        assert!((y0 - 200.0).abs() < 1e-3);
        assert!((y1 - 220.0).abs() < 1e-3);
    }

    #[test]
    fn tall_diff_maps_proportionally_and_enforces_min_height() {
        // 4000px content in an 800px ruler (top = 100); a 2px-tall mark at the middle
        // scales to 0.4px, which is expanded to min_h = 2.0 centered around 500.
        let (y0, y1) = map_mark_to_ruler(2000.0, 2002.0, 0.0, 4000.0, 100.0, 800.0, 2.0);
        assert!((y1 - y0 - 2.0).abs() < 1e-3);
        assert!((y0 - 499.2).abs() < 0.2);

        // A mark at the very bottom stays clamped inside the ruler.
        let (b0, b1) = map_mark_to_ruler(3999.0, 4000.0, 0.0, 4000.0, 100.0, 800.0, 2.0);
        assert!((b1 - 900.0).abs() < 1e-3);
        assert!((b0 - 898.0).abs() < 1e-3);
    }

    #[test]
    fn ruler_click_centers_clicked_position_and_clamps() {
        // Not scrollable -> None.
        assert_eq!(ruler_click_scroll_y(250.0, 50.0, 800.0, 400.0, 800.0), None);
        // Middle of ruler on a 2000px doc in an 800px viewport -> doc_y = 1000, scroll = 600.
        let mid = ruler_click_scroll_y(450.0, 50.0, 800.0, 2000.0, 800.0).unwrap();
        assert!((mid - 600.0).abs() < 1e-3);
        // Top clamps to 0, bottom clamps to max_scroll (1200).
        assert_eq!(
            ruler_click_scroll_y(50.0, 50.0, 800.0, 2000.0, 800.0),
            Some(0.0)
        );
        assert_eq!(
            ruler_click_scroll_y(850.0, 50.0, 800.0, 2000.0, 800.0),
            Some(1200.0)
        );
    }

    #[test]
    fn cached_widest_invalidates_on_cache_clear_and_includes_expanded_gaps() {
        use super::{ExpandedGap, cached_widest};
        use crate::diff::{DLine, Kind};
        use std::collections::HashMap;

        let ctx = eframe::egui::Context::default();
        let mut f = crate::diff::build_file(crate::diff::Versions {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: b"short\n".to_vec(),
            new: Some(b"short2\n".to_vec()),
        })
        .unwrap();
        let mut expanded = HashMap::new();
        assert_eq!(cached_widest(&ctx, 0, &f, None, &expanded), 6.0);

        // In-place line edit with identical line/hunk counts must refresh after clear_galley_cache.
        f.hunks[0].lines[1].text = "a_much_wider_line_after_reload".into();
        super::super::code::clear_galley_cache(&ctx);
        assert_eq!(cached_widest(&ctx, 0, &f, None, &expanded), 30.0);

        // Incrementally expanding a gap with an even wider line must update cached_widest.
        expanded.insert(
            (0, 0),
            ExpandedGap {
                top: vec![DLine::new(
                    Kind::Ctx,
                    Some(1),
                    Some(1),
                    "0123456789012345678901234567890123456789".into(),
                )],
                bottom: Vec::new(),
            },
        );
        assert_eq!(cached_widest(&ctx, 0, &f, None, &expanded), 40.0);
    }

    #[test]
    fn empty_full_file_gaps_are_omitted_and_gap0_with_zero_hunks_has_no_above() {
        let gaps = vec![vec![], vec![]];
        assert_eq!(super::gap_spec(0, 0, 1, Some(&gaps), &[]), None);
        assert_eq!(super::gap_spec(0, 1, 1, Some(&gaps), &[]), None);

        // When total_hunks == 0 and gap 0 has lines, neither has_above nor has_below is true.
        let g = super::gap_spec(0, 0, 0, None, &[5]).unwrap();
        assert!(!g.has_above);
        assert!(!g.has_below);
    }

    #[test]
    fn file_note_ids_are_per_path_and_survive_cache_clears() {
        let ctx = eframe::egui::Context::default();
        let a0 = super::file_note_height_id(0, "a.rs");
        assert_ne!(a0, super::file_note_height_id(0, "b.rs"));
        let ea0 = super::file_note_edit_id(0, "a.rs");
        assert_ne!(ea0, super::file_note_edit_id(0, "b.rs"));

        // Highlighting finishing clears the galley cache; a note being typed keeps its Id.
        super::super::code::clear_galley_cache(&ctx);
        assert_eq!(a0, super::file_note_height_id(0, "a.rs"));
        assert_eq!(ea0, super::file_note_edit_id(0, "a.rs"));
    }

    #[test]
    fn tour_banner_and_search_bar_truncate_long_text_without_pushing_controls_off_row() {
        let dir = crate::testutil::repo("gui-diff-truncate");
        let ctx = eframe::egui::Context::default();
        ctx.global_style_mut(|s| s.animation_time = 0.0);
        let pal = super::Palette::GRAPHITE;
        let mut r = crate::review::Review::new(vec![], false, crate::git::Source::Worktree);
        r.notes.tour = vec![crate::notes::PlacedTourStep {
            number: 1,
            title: "Very long guided tour step title ".repeat(6),
            description: String::new(),
            file: 0,
            hunk: Some(0),
        }];
        let mut app = super::super::App::new_test(dir.to_path_buf(), r);
        app.search.open(&[]);
        app.search.opts.regex = true;
        app.search.query = "[".repeat(40);
        app.search.recompute(&[]);

        let raw = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::pos2(0.0, 0.0),
                eframe::egui::vec2(520.0, 400.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            app.tour_bar(ui, &pal);
            app.search_bar(ui, &pal);
        });
        out.textures_delta.clear();

        let mut saw_next = false;
        let mut saw_close = false;
        fn walk(shape: &eframe::egui::Shape, saw_next: &mut bool, saw_close: &mut bool) {
            match shape {
                eframe::egui::Shape::Text(t) => {
                    let s = t.galley.text();
                    let r = t.visual_bounding_rect();
                    if s.contains("Next") {
                        *saw_next = true;
                        assert!(r.right() <= 520.0, "tour Next pushed off-row: {r:?}");
                    }
                    if s.contains("Close (Esc)") {
                        *saw_close = true;
                        assert!(r.right() <= 520.0, "search Close pushed off-row: {r:?}");
                    }
                }
                eframe::egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, saw_next, saw_close);
                    }
                }
                _ => {}
            }
        }
        for cs in &out.shapes {
            walk(&cs.shape, &mut saw_next, &mut saw_close);
        }
        assert!(saw_next && saw_close);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_mode_scroll_to_cursor_does_not_override_same_hunk_line_jump() {
        let dir = crate::testutil::repo("gui-line-jump-priority");
        let old = (1..=40).map(|i| format!("old {i}\n")).collect::<String>();
        let mut new_lines: Vec<String> = (1..=40).map(|i| format!("new {i}\n")).collect();
        new_lines[35] = "needle line 36\n".into();
        let new = new_lines.concat();
        let f = crate::diff::build_file(crate::diff::Versions {
            path: "a.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: old.into_bytes(),
            new: Some(new.into_bytes()),
        })
        .unwrap();
        let mut r = crate::review::Review::new(vec![f], false, crate::git::Source::Worktree);
        r.select_hunk(0, 0);
        // Enable line mode with cursor near top of hunk (0, 0).
        let _ = r.toggle_lines();
        assert!(r.lines.unwrap().cursor < 10);

        // Search for "needle" on line 35 of the same hunk (0, 0) and jump to it.
        let mut app = super::super::App::new_test(dir.to_path_buf(), r);
        app.search.open(&app.r.files);
        app.search.query = "needle".into();
        app.search.recompute(&app.r.files);
        assert!(app.search.go(&mut app.r));
        app.follow_jump();
        let jump_line = app.focus.scroll_to_line.expect("jump_line should be set");
        assert!(jump_line.2 > 10);

        let ctx = eframe::egui::Context::default();
        ctx.global_style_mut(|s| {
            s.animation_time = 0.0;
            s.scroll_animation = eframe::egui::style::ScrollAnimation::none();
        });
        let pal = super::Palette::GRAPHITE;
        let raw1 = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::pos2(0.0, 0.0),
                eframe::egui::vec2(800.0, 240.0),
            )),
            time: Some(0.0),
            ..Default::default()
        };
        let raw2 = eframe::egui::RawInput {
            time: Some(2.0),
            ..raw1.clone()
        };
        let mut out = ctx.run_ui(raw1, |ui| {
            app.diff_view(ui, &pal);
        });
        out.textures_delta.clear();
        let mut out2 = ctx.run_ui(raw2, |ui| {
            app.diff_view(ui, &pal);
        });
        out2.textures_delta.clear();

        // Scroll offset must have scrolled down toward line 35 (far past line 0 cursor).
        assert!(
            app.diff_scroll.offset > 150.0,
            "diff_view must scroll to search jump line rather than line-mode cursor 0 (offset={})",
            app.diff_scroll.offset
        );
        assert!(
            app.focus.scroll_to_line.is_none(),
            "line jump should clear once it reached its row"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Builds a review of `n` files whose every other line changed, tall enough
    /// that most are far off an 800×400 window.
    fn tall_review(n: usize) -> crate::review::Review {
        let files = (0..n)
            .map(|i| {
                let old: String = (0..60).map(|l| format!("old {i} {l}\n")).collect();
                let new: String = (0..60)
                    .map(|l| {
                        if l % 2 == 0 {
                            format!("new {i} {l}\n")
                        } else {
                            format!("old {i} {l}\n")
                        }
                    })
                    .collect();
                crate::diff::build_file(crate::diff::Versions {
                    path: format!("f{i:02}.rs"),
                    old_path: None,
                    status: crate::git::Status::Modified,
                    mode: crate::git::Mode::Regular,
                    old_mode: None,
                    old: old.into_bytes(),
                    new: Some(new.into_bytes()),
                })
                .unwrap()
            })
            .collect();
        crate::review::Review::new(files, false, crate::git::Source::Worktree)
    }

    #[test]
    fn files_far_off_screen_reuse_their_cached_layout() {
        let dir = crate::testutil::repo("gui-file-layout-cache");
        let mut app = super::super::App::new_test(dir.to_path_buf(), tall_review(30));
        let ctx = eframe::egui::Context::default();
        ctx.global_style_mut(|s| {
            s.animation_time = 0.0;
            s.scroll_animation = eframe::egui::style::ScrollAnimation::none();
        });
        let pal = super::Palette::GRAPHITE;
        let mut t = 0.0;
        let mut frame = |app: &mut super::super::App| {
            t += 1.0;
            let raw = eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::pos2(0.0, 0.0),
                    eframe::egui::vec2(800.0, 400.0),
                )),
                time: Some(t),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| app.diff_view(ui, &pal));
            out.textures_delta.clear();
            app.diff_scroll.file_tops.clone()
        };
        let last = 29;
        let h = |app: &super::super::App, fi: usize| app.diff_scroll.layouts.get(fi).unwrap().h;

        // The first frame lays out every file; the next skips the far ones but
        // puts every file exactly where laying it out did.
        let laid_out = frame(&mut app);
        assert!(app.diff_scroll.layouts.files.iter().all(Option::is_some));
        assert_eq!(frame(&mut app), laid_out);

        // A far file takes its cached height without being laid out again.
        let real = h(&app, last - 1);
        app.diff_scroll.layouts.files[last - 1].as_mut().unwrap().h = real + 1000.0;
        let tops = frame(&mut app);
        assert_eq!(tops[last] - laid_out[last], 1000.0);
        assert_eq!(h(&app, last - 1), real + 1000.0);

        // A decision there changes its fingerprint, so it's laid out again.
        app.r.files[last - 1].hunks[0].decision = crate::diff::Decision::Reject;
        app.r.touch();
        frame(&mut app);
        assert!(
            h(&app, last - 1) > real,
            "a rejected hunk shows its note box"
        );
        app.r.files[last - 1].hunks[0].decision = crate::diff::Decision::Pending;
        app.r.touch();
        frame(&mut app);
        assert_eq!(h(&app, last - 1), real);

        // A change to the whole view (here split view) drops every cached layout.
        app.diff_scroll.layouts.files[last - 1].as_mut().unwrap().h = real + 1000.0;
        app.r.split = true;
        frame(&mut app);
        assert_ne!(h(&app, last - 1), real + 1000.0);
        app.r.split = false;
        frame(&mut app);
        assert_eq!(frame(&mut app), laid_out);

        // Selecting a far file lays it out and scrolls to it.
        app.r.select_hunk(last, 0);
        app.focus.scroll_to_sel = true;
        frame(&mut app);
        let tops = frame(&mut app);
        assert_eq!(tops, laid_out);
        assert!(app.diff_scroll.offset > laid_out[last - 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hunks_far_off_screen_reuse_their_cached_layout() {
        let dir = crate::testutil::repo("gui-hunk-layout-cache");
        // One file of 150 hunks (a change every 10 lines), then a small one.
        let mut r = tall_review(2);
        let old: String = (0..1500).map(|l| format!("line {l}\n")).collect();
        let new: String = (0..1500)
            .map(|l| {
                if l % 10 == 0 {
                    format!("changed {l}\n")
                } else {
                    format!("line {l}\n")
                }
            })
            .collect();
        r.files[0] = crate::diff::build_file(crate::diff::Versions {
            path: "big.rs".into(),
            old_path: None,
            status: crate::git::Status::Modified,
            mode: crate::git::Mode::Regular,
            old_mode: None,
            old: old.into_bytes(),
            new: Some(new.into_bytes()),
        })
        .unwrap();
        let r = crate::review::Review::new(std::mem::take(&mut r.files), false, r.source);
        let hunks = r.files[0].hunks.len();
        assert!(hunks > 100, "{hunks} hunks");
        let mut app = super::super::App::new_test(dir.to_path_buf(), r);
        let ctx = eframe::egui::Context::default();
        ctx.global_style_mut(|s| {
            s.animation_time = 0.0;
            s.scroll_animation = eframe::egui::style::ScrollAnimation::none();
        });
        let pal = super::Palette::GRAPHITE;
        let mut t = 0.0;
        let mut frame = |app: &mut super::super::App| {
            t += 1.0;
            let raw = eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::pos2(0.0, 0.0),
                    eframe::egui::vec2(800.0, 400.0),
                )),
                time: Some(t),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| app.diff_view(ui, &pal));
            out.textures_delta.clear();
            app.diff_scroll.file_tops[1]
        };
        let far = hunks - 2;
        fn block(app: &mut super::super::App, at: (usize, usize)) -> &mut super::Block {
            app.diff_scroll.layouts.hunks.get_mut(&at).unwrap()
        }

        // The big file is selected, so it's laid out, but its far hunks come from
        // the cache and land exactly where laying them out put them.
        let laid_out = frame(&mut app);
        let cached = app.diff_scroll.layouts.hunks.keys();
        assert_eq!(cached.filter(|k| k.0 == 0).count(), hunks);
        assert_eq!(frame(&mut app), laid_out);
        let real = block(&mut app, (0, far)).h;
        block(&mut app, (0, far)).h = real + 1000.0;
        assert_eq!(frame(&mut app), laid_out + 1000.0);

        // A decision on that hunk lays out just that hunk again.
        app.r.files[0].hunks[far].decision = crate::diff::Decision::Reject;
        app.r.touch();
        frame(&mut app);
        assert!(
            block(&mut app, (0, far)).h > real,
            "a rejected hunk shows its note box"
        );
        app.r.files[0].hunks[far].decision = crate::diff::Decision::Pending;
        app.r.touch();
        assert_eq!(frame(&mut app), laid_out);

        // Selecting it scrolls there with the hunks above it still in place.
        app.r.select_hunk(0, far);
        app.focus.scroll_to_sel = true;
        frame(&mut app);
        assert_eq!(frame(&mut app), laid_out);
        assert!(app.diff_scroll.offset > laid_out - 2000.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
