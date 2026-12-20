// SPDX-License-Identifier: GPL-3.0-or-later
//! Reusable Ledger UI widgets: crisp bordered buttons, monochrome primary
//! buttons, quiet text links, decision pills, segmented decision bars, progress
//! hairlines, and text inputs.

use super::icons::{self, Icon};
use super::theme::{Palette, mono_light, mono_medium, sans_medium};
use crate::diff::{self, Decision};
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, TextEdit, pos2, vec2,
};

/// High-contrast primary button (`Send review` / `Submit` / `Done`).
pub(super) fn primary_button(ui: &mut egui::Ui, label: &str, pal: &Palette) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), sans_medium(12.5), pal.ink_fg);
    let w = galley.size().x + 24.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() {
            pal.ink_bg.gamma_multiply(0.88)
        } else {
            pal.ink_bg
        };
        ui.painter().rect_filled(rect, 6, fill);
        let pos = pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, pal.ink_fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Bordered utility / toggle button with an optional faint monospace key hint.
pub(super) fn toggle_button(
    ui: &mut egui::Ui,
    label: &str,
    key: Option<&str>,
    active: bool,
    enabled: bool,
    pal: &Palette,
) -> egui::Response {
    let fg = if !enabled {
        pal.faint
    } else if active {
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
        .layout_no_wrap(label.to_owned(), label_font, Color32::PLACEHOLDER);
    let g_key = key.map(|k| {
        ui.painter()
            .layout_no_wrap(k.to_owned(), mono_light(10.5), pal.faint)
    });
    let key_w = g_key.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let w = g_label.size().x + key_w + 18.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), sense);
    if ui.is_rect_visible(rect) {
        let fill = if active {
            pal.hover
        } else if enabled && resp.hovered() {
            pal.subtle
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if enabled && resp.hovered() {
            pal.faint
        } else {
            pal.border
        };
        ui.painter().rect(
            rect,
            6,
            fill,
            Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        let x = rect.left() + 9.0;
        let ly = rect.center().y - g_label.size().y / 2.0;
        let text_col = if enabled && resp.hovered() {
            pal.text
        } else {
            fg
        };
        ui.painter().galley(pos2(x, ly), g_label, text_col);
        if let Some(gk) = g_key {
            let ky = rect.center().y - gk.size().y / 2.0;
            ui.painter()
                .galley(pos2(rect.right() - 9.0 - gk.size().x, ky), gk, pal.faint);
        }
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Square bordered icon button (for theme toggle, skip, delete, dismiss).
pub(super) fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    tip: &str,
    active: bool,
    pal: &Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if active {
            pal.hover
        } else if resp.hovered() {
            pal.subtle
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if resp.hovered() || active {
            pal.faint
        } else {
            pal.border
        };
        ui.painter().rect(
            rect,
            6,
            fill,
            Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        let col = if active || resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        icons::paint(ui.painter(), rect.center(), icon, col);
    }
    resp.on_hover_text(tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Quiet inline link button (`Approve file`, `Reject`, `Comment`, `Clear`).
pub(super) fn text_link(
    ui: &mut egui::Ui,
    label: &str,
    color: Color32,
    hover_color: Color32,
) -> egui::Response {
    let g = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::proportional(12.0),
        Color32::PLACEHOLDER,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + vec2(4.0, 4.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let c = if resp.hovered() { hover_color } else { color };
        ui.painter().galley(rect.min + vec2(2.0, 2.0), g, c);
        if resp.hovered() {
            ui.painter().hline(
                rect.left() + 2.0..=rect.right() - 2.0,
                rect.bottom() - 1.0,
                Stroke::new(1.0, c),
            );
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Restrained tinted pill with optional leading dot or icon (`Approved`, `generated`, warnings).
/// Text too long for the room left in the row ends in `…`.
pub(super) fn pill(
    ui: &mut egui::Ui,
    icon: Option<Icon>,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) -> egui::Response {
    let icon_w = match (icon, text.is_empty()) {
        (None, _) => 0.0,
        (Some(_), true) => 14.0,
        (Some(_), false) => 16.0,
    };
    let pad = if text.is_empty() { 4.0 } else { 8.0 };
    let font = FontId::proportional(11.0);
    let room = ui.available_width() - icon_w - pad * 2.0;
    let text = fit_end(text, room, text_width(ui.painter(), font.clone()));
    let g = ui.painter().layout_no_wrap(text, font, fg);
    let w = g.size().x + icon_w + pad * 2.0;
    let h = g.size().y.max(16.0) + 4.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same((h / 2.0) as u8),
            bg,
            Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        if let Some(ic) = icon {
            let c = pos2(rect.left() + pad + 6.0, rect.center().y);
            icons::paint(ui.painter(), c, ic, fg);
        }
        let gy = rect.center().y - g.size().y / 2.0;
        ui.painter()
            .galley(pos2(rect.left() + pad + icon_w, gy), g, fg);
    }
    resp
}

/// Always-visible quiet segmented decision bar (`Approve` | `Reject` | `Comment` | `Ask`).
/// Returns the clicked decision, if any.
pub(super) fn decision_bar(
    ui: &mut egui::Ui,
    current: Decision,
    pal: &Palette,
) -> Option<Decision> {
    let mut clicked = None;
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(6)
        .inner_margin(egui::Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // Parent hunk header lays out right-to-left, so emit in reverse to
                // keep the segmented pill tight on the right edge while reading
                // Approve | Reject | Comment | Ask left-to-right.
                for (d, label, tip) in [
                    (
                        Decision::Ask,
                        "Ask",
                        "Ask the agent about this hunk: it answers, the code stays",
                    ),
                    (Decision::Comment, "Comment", "Comment on this hunk"),
                    (Decision::Reject, "Reject", "Reject this hunk"),
                    (Decision::Approve, "Approve", "Approve this hunk"),
                ] {
                    let tip = crate::ui::keys::with_key(tip, crate::ui::keys::Command::Decide(d));
                    let resp = segment(ui, label, current == d, pal.decision_color(d), 0.0, pal);
                    if resp
                        .on_hover_text(tip)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        clicked = Some(d);
                    }
                }
            });
        });
    clicked
}

/// One button of a segmented bar: muted text that lights up on hover, filled
/// with `on_fill` while `on`.
fn segment(
    ui: &mut egui::Ui,
    label: &str,
    on: bool,
    on_fill: Color32,
    min_w: f32,
    pal: &Palette,
) -> egui::Response {
    let font = if on {
        sans_medium(11.5)
    } else {
        FontId::proportional(11.5)
    };
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let w = (g.size().x + 18.0).max(min_w);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if on {
            on_fill
        } else if resp.hovered() {
            pal.hover
        } else {
            Color32::TRANSPARENT
        };
        let text_col = if on {
            pal.on_accent
        } else if resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        ui.painter().rect_filled(rect, 4, fill);
        let pos = pos2(
            rect.center().x - g.size().x / 2.0,
            rect.center().y - g.size().y / 2.0,
        );
        ui.painter().galley(pos, g, text_col);
    }
    resp
}

/// Text centred the way [`segment`] centres its label, in a box as tall as an
/// [`action_bar`] (a 22px row inside its 3px frame), so it lines up beside one.
pub(super) fn bar_label(
    ui: &mut egui::Ui,
    text: &str,
    font: FontId,
    color: Color32,
) -> egui::Response {
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x, 28.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let pos = pos2(rect.left(), rect.center().y - g.size().y / 2.0);
        ui.painter().galley(pos, g, color);
    }
    resp
}

/// A lone [`segment`] padded to an [`action_bar`]'s height, so the two line up.
pub(super) fn bar_button(ui: &mut egui::Ui, label: &str, pal: &Palette) -> egui::Response {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(0, 3))
        .show(ui, |ui| segment(ui, label, false, pal.hover, 0.0, pal))
        .inner
}

/// A segmented bar of actions laid out left to right, in the same style as
/// [`decision_bar`], stretched so its buttons share all the width left in the
/// row. Each item is a label and its tooltip; returns the index of the clicked
/// one.
pub(super) fn action_bar(
    ui: &mut egui::Ui,
    items: &[(&str, String)],
    pal: &Palette,
) -> Option<usize> {
    let mut clicked = None;
    // The frame's margin and stroke take 3px a side, and the buttons 2px between.
    let n = items.len().max(1) as f32;
    let seg_w = (ui.available_width() - 6.0 - 2.0 * (n - 1.0)) / n;
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(6)
        .inner_margin(egui::Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, (label, tip)) in items.iter().enumerate() {
                    if segment(ui, label, false, pal.hover, seg_w, pal)
                        .on_hover_text(tip)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked
}

/// A text input framed cleanly in the Ledger palette, on the surface color.
pub(super) fn note_box(
    ui: &mut egui::Ui,
    buf: &mut String,
    hint: &str,
    border: Color32,
    pal: &Palette,
    rows: usize,
) -> egui::Response {
    note_box_inner(ui, None, buf, hint, border, pal, rows)
}

/// Like [`note_box`], pinned to an explicit [`egui::Id`] so focus and cursor
/// state survive seamless transitions between in-flow and sticky rendering.
pub(super) fn note_box_id(
    ui: &mut egui::Ui,
    id: egui::Id,
    buf: &mut String,
    hint: &str,
    border: Color32,
    pal: &Palette,
    rows: usize,
) -> egui::Response {
    note_box_inner(ui, Some(id), buf, hint, border, pal, rows)
}

/// Temp flag set on `egui::Context` when any note box or reason chip mutates a
/// review buffer in this frame, so `App` can bump `Review::rev` in one place.
pub(super) fn mark_text_edited(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("approbo_text_edited"), true));
}

pub(super) fn take_text_edited(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique("approbo_text_edited")))
        .unwrap_or(false)
}

fn note_box_inner(
    ui: &mut egui::Ui,
    id: Option<egui::Id>,
    buf: &mut String,
    hint: &str,
    border: Color32,
    pal: &Palette,
    rows: usize,
) -> egui::Response {
    let frame = egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(10, 7));
    let mut edit = if rows <= 1 {
        TextEdit::singleline(buf)
    } else {
        TextEdit::multiline(buf).desired_rows(rows)
    };
    if let Some(id) = id {
        edit = edit.id(id);
    }
    let resp = ui.add(
        edit.hint_text(RichText::new(hint).color(pal.faint))
            .desired_width(f32::INFINITY)
            .frame(frame),
    );
    if resp.changed() {
        mark_text_edited(ui.ctx());
    }
    resp
}

/// Saved reasons as quiet pill chips under an empty note box.
pub(super) fn reason_chips(ui: &mut egui::Ui, reasons: &[String], buf: &mut String, pal: &Palette) {
    if reasons.is_empty() || !buf.trim().is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
        // A chip wider than a whole line ends in `…`; the full reason is still used.
        let room = ui.max_rect().width() - 18.0;
        let font = FontId::proportional(11.0);
        for r in reasons {
            let text = fit_end(r, room, text_width(ui.painter(), font.clone()));
            let tip = if text == *r {
                "Use this saved reason".to_owned()
            } else {
                format!("Use this saved reason: {r}")
            };
            let g = ui
                .painter()
                .layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER);
            let (rect, resp) =
                ui.allocate_exact_size(vec2(g.size().x + 18.0, 22.0), Sense::click());
            if ui.is_rect_visible(rect) {
                let fill = if resp.hovered() {
                    pal.hover
                } else {
                    pal.surface
                };
                ui.painter().rect(
                    rect,
                    11,
                    fill,
                    Stroke::new(1.0, pal.border),
                    egui::StrokeKind::Inside,
                );
                let pos = pos2(
                    rect.center().x - g.size().x / 2.0,
                    rect.center().y - g.size().y / 2.0,
                );
                ui.painter()
                    .galley(pos, g, if resp.hovered() { pal.text } else { pal.muted });
            }
            if resp
                .on_hover_text(tip)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                buf.clone_from(r);
                mark_text_edited(ui.ctx());
            }
        }
    });
}

/// The path split into its directory (with the trailing slash) and file name.
pub(super) fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    }
}

/// The longest tail of `text` that fits in `max_w` after a leading `…`, or all of
/// it when it fits. Cuts at a `/` where it can, so a directory reads `…/on/forever/`
/// rather than `…ver/on/forever/`. `width` measures a string as it will be drawn.
pub(super) fn fit_start(text: &str, max_w: f32, width: impl Fn(&str) -> f32) -> String {
    if text.is_empty() || width(text) <= max_w {
        return text.to_owned();
    }
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).skip(1).collect();
    // The first start whose tail fits: tails only get shorter, so search for it.
    let i = starts.partition_point(|&i| width(&format!("…{}", &text[i..])) > max_w);
    let Some(&cut) = starts.get(i) else {
        return "…".to_owned();
    };
    let tail = &text[cut..];
    // Cut mid-name: drop the rest of that name, unless it's the last one.
    let tail = match tail.find('/') {
        Some(slash) if !text[..cut].ends_with('/') && slash + 1 < tail.len() => &tail[slash..],
        _ => tail,
    };
    format!("…{tail}")
}

/// The longest head of `text` that fits in `max_w` before a trailing `…`, or all of
/// it when it fits.
pub(super) fn fit_end(text: &str, max_w: f32, width: impl Fn(&str) -> f32) -> String {
    if text.is_empty() || width(text) <= max_w {
        return text.to_owned();
    }
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    // Heads only get longer, so find the first end that no longer fits.
    let n = ends.partition_point(|&i| width(&format!("{}…", &text[..i])) <= max_w);
    match n.checked_sub(1).map(|k| ends[k]) {
        Some(end) if end > 0 => format!("{}…", &text[..end]),
        _ => "…".to_owned(),
    }
}

/// `width` for [`fit_start`] and [`fit_end`]: how wide `font` draws a string.
pub(super) fn text_width(p: &egui::Painter, font: FontId) -> impl Fn(&str) -> f32 + use<> {
    let p = p.clone();
    move |s| {
        p.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    }
}

/// How wide `add` draws, without drawing it or reacting to the mouse. For laying
/// out a row whose earlier item must shrink to leave room for later ones.
pub(super) fn measure_width(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> f32 {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("measure_width")
            .layout(*ui.layout())
            .invisible()
            .sizing_pass(),
    );
    add(&mut child);
    child.min_rect().width()
}

/// Slim horizontal progress bar in the footer.
pub(super) fn progress_bar(ui: &mut egui::Ui, c: &diff::Counts, width: f32, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 5.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3, pal.border);
    paint_progress_segments(p, rect, c, 3.0, pal);
}

/// Paint proportional decision segments inside `rect` (used for both the 2px
/// header hairline and the footer progress bar).
pub(super) fn paint_progress_segments(
    p: &egui::Painter,
    rect: Rect,
    c: &diff::Counts,
    radius: f32,
    pal: &Palette,
) {
    if c.total == 0 {
        return;
    }
    let mut x = rect.left();
    for (n, col) in [
        (c.approve, pal.green),
        (c.comment, pal.amber),
        (c.ask, pal.violet),
        (c.reject, pal.red),
    ] {
        if n == 0 {
            continue;
        }
        let w = rect.width() * n as f32 / c.total as f32;
        p.rect_filled(
            Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height())),
            radius,
            col,
        );
        x += w;
    }
}

/// "+5 −2" in green and red.
pub(super) fn line_stats(ui: &mut egui::Ui, s: diff::LineStats, size: f32, pal: &Palette) {
    if s.added == 0 && s.removed == 0 {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        if s.added > 0 {
            ui.label(
                RichText::new(format!("+{}", s.added))
                    .font(mono_medium(size))
                    .color(pal.green),
            );
        }
        if s.removed > 0 {
            ui.label(
                RichText::new(format!("−{}", s.removed))
                    .font(mono_medium(size))
                    .color(pal.red),
            );
        }
    })
    .response
    .on_hover_text(format!(
        "{} line{} added, {} removed",
        s.added,
        if s.added == 1 { "" } else { "s" },
        s.removed
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One unit per character, like a monospace font.
    fn chars(s: &str) -> f32 {
        s.chars().count() as f32
    }

    #[test]
    fn text_that_fits_is_left_alone() {
        assert_eq!(fit_start("src/ui/", 7.0, chars), "src/ui/");
        assert_eq!(fit_end("main.rs", 7.0, chars), "main.rs");
    }

    #[test]
    fn fit_start_keeps_the_end_and_cuts_at_a_slash() {
        let dir = "src/components/really/deeply/nested/";
        assert_eq!(fit_start(dir, 16.0, chars), "…/deeply/nested/");
        assert_eq!(fit_start(dir, 15.0, chars), "…deeply/nested/");
        assert_eq!(fit_start(dir, 13.0, chars), "…/nested/");
        // No slash to cut at in what's left: cut mid-word.
        assert_eq!(fit_start("abcdefghij", 5.0, chars), "…ghij");
        assert_eq!(fit_start("abcdefghij", 0.5, chars), "…");
    }

    #[test]
    fn fit_end_keeps_the_start() {
        assert_eq!(fit_end("abcdefghij", 5.0, chars), "abcd…");
        assert_eq!(fit_end("abcdefghij", 1.0, chars), "…");
    }

    #[test]
    fn fitted_text_never_overflows() {
        let texts = [
            "",
            "a",
            "src/ui/gui/",
            "an_extraordinarily_long_file_name.rs",
            "日本語/ファイル.rs",
        ];
        for t in texts {
            for w in 0..45 {
                let w = w as f32;
                for fit in [fit_start(t, w, chars), fit_end(t, w, chars)] {
                    assert!(chars(&fit) <= w.max(1.0), "{t:?} in {w}: {fit:?}");
                }
            }
        }
    }

    #[test]
    fn fit_start_and_fit_end_keep_empty_string_when_max_w_negative() {
        assert_eq!(fit_start("", -10.0, chars), "");
        assert_eq!(fit_end("", -10.0, chars), "");
        assert_eq!(fit_start("", -0.1, chars), "");
        assert_eq!(fit_end("", -0.1, chars), "");
    }

    #[test]
    fn paint_progress_segments_draws_ask_segment_in_violet() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        let counts = diff::Counts {
            total: 4,
            pending: 0,
            approve: 1,
            reject: 1,
            comment: 1,
            ask: 1,
        };
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 4.0));
                paint_progress_segments(ui.painter(), rect, &counts, 0.0, &pal);
            });
        });
        out.textures_delta.clear();
        let has_violet = out.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Rect(r) if r.fill == pal.violet && (r.rect.width() - 25.0).abs() < 0.5)
        });
        assert!(
            has_violet,
            "Decision::Ask segment must be painted in pal.violet"
        );
    }

    #[test]
    fn text_link_hover_applies_hover_color_via_placeholder_galley() {
        let ctx = egui::Context::default();
        let normal = Color32::from_rgb(10, 20, 30);
        let hover = Color32::from_rgb(200, 50, 60);
        let mut link_center = pos2(0.0, 0.0);
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let r = text_link(ui, "Edit", normal, hover);
                link_center = r.rect.center();
            });
        });
        out1.textures_delta.clear();

        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(link_center));
        let mut out2 = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = text_link(ui, "Edit", normal, hover);
            });
        });
        out2.textures_delta.clear();
        let painted_with_hover = out2.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.fallback_color == hover
                && t.galley.job.sections.iter().all(|sec| sec.format.color == Color32::PLACEHOLDER))
        });
        assert!(
            painted_with_hover,
            "hovered text_link must use Color32::PLACEHOLDER in galley with hover fallback_color"
        );
    }
}
