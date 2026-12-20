// SPDX-License-Identifier: GPL-3.0-or-later
//! Painting diff rows: airy line numbers, subtle diff tints, syntax
//! highlighting, optional soft-wrap, and text selection in unified and
//! side-by-side layouts.

use super::hunk::HunkCtx;
use super::theme::{Palette, mono_light, tint};
use crate::diff::{self, DLine, Kind};
use crate::highlight::Span;
use crate::ui::keys::{self, Command};
use eframe::egui::{
    self, Color32, FontId, PointerButton, Rect, Sense, Stroke, TextFormat, pos2,
    text::{CCursor, LayoutJob},
    vec2,
};
use lru::LruCache;
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

/// Bounded cache of shaped diff-line galleys, stored in `egui::Context` temp data
/// and cleared on reload, theme toggle, full-file toggle, or highlight arrival.
#[derive(Clone)]
struct GalleyCache(Arc<Mutex<LruCache<GalleyKey, Arc<egui::Galley>>>>);

impl Default for GalleyCache {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(LruCache::new(GALLEY_CACHE_MAX))))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GalleyKey {
    /// Address of the `DLine` in the active `Review` (invalidated whenever `files`
    /// or `full` gaps are replaced), paired with a content hash to protect against
    /// heap address reuse.
    line_ptr: usize,
    content_hash: u64,
    kind: u8,
    has_hl: bool,
    theme_tag: u8,
    font_bits: u32,
    /// Wrap width in whole pixels (`0` = unwrapped).
    wrap_px: u32,
}

fn line_content_hash(l: &DLine) -> u64 {
    let mut h = DefaultHasher::new();
    l.text.hash(&mut h);
    l.emph.hash(&mut h);
    l.old_no.hash(&mut h);
    l.new_no.hash(&mut h);
    h.finish()
}

const GALLEY_CACHE_MAX: NonZeroUsize = NonZeroUsize::new(4096).unwrap();

fn galley_cache_id() -> egui::Id {
    egui::Id::unique("approbo_galley_cache")
}

fn cache_gen_id() -> egui::Id {
    egui::Id::unique("approbo_cache_gen")
}

/// Monotonic generation bumped by [`clear_galley_cache`], used by width caches
/// (`split_widest`, `cached_widest`) so reloads, splits, and session switches
/// never reuse stale measurements.
pub(super) fn cache_gen(ctx: &egui::Context) -> u64 {
    ctx.data(|d| d.get_temp::<u64>(cache_gen_id())).unwrap_or(0)
}

fn layout_gen_id() -> egui::Id {
    egui::Id::unique("approbo_layout_gen")
}

/// Monotonic generation bumped by [`clear_galley_cache`] but not by
/// [`recolor_galley_cache`]: a change that can move rows, so the diff view's
/// cached file heights (see `FileLayouts` in `diff.rs`) are stale.
pub(super) fn layout_gen(ctx: &egui::Context) -> u64 {
    ctx.data(|d| d.get_temp::<u64>(layout_gen_id()))
        .unwrap_or(0)
}

/// Clear all cached diff-line galleys (call when files, gaps, or theme change).
pub(super) fn clear_galley_cache(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        let next = d
            .get_temp::<u64>(layout_gen_id())
            .unwrap_or(0)
            .wrapping_add(1);
        d.insert_temp(layout_gen_id(), next);
    });
    recolor_galley_cache(ctx);
}

/// Clear the cached galleys after highlighting changed a file's colors only:
/// its text and fonts, and so its rows' sizes, are the same.
pub(super) fn recolor_galley_cache(ctx: &egui::Context) {
    let cache = ctx.data_mut(|d| {
        let next_gen = d
            .get_temp::<u64>(cache_gen_id())
            .unwrap_or(0)
            .wrapping_add(1);
        d.insert_temp(cache_gen_id(), next_gen);
        d.get_temp::<GalleyCache>(galley_cache_id())
    });
    if let Some(GalleyCache(m)) = cache
        && let Ok(mut map) = m.lock()
    {
        map.clear();
    }
}

fn galley_cache(ctx: &egui::Context) -> GalleyCache {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<GalleyCache>(galley_cache_id())
            .clone()
    })
}

/// Active text selection inside a single code pane (unified, split left, or split right).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct CodeSelection {
    block_id: egui::Id,
    /// `0` = unified, `1` = split left, `2` = split right.
    pane: u8,
    /// `(row_index, char_index_in_galley)` where selection started and currently ends.
    anchor: (usize, usize),
    head: (usize, usize),
}

impl CodeSelection {
    fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

fn code_sel_id() -> egui::Id {
    egui::Id::unique("approbo_code_selection")
}

fn get_code_sel(ctx: &egui::Context) -> Option<CodeSelection> {
    ctx.data(|d| d.get_temp::<Option<CodeSelection>>(code_sel_id()).flatten())
}

fn set_code_sel(ctx: &egui::Context, sel: Option<CodeSelection>) {
    ctx.data_mut(|d| d.insert_temp(code_sel_id(), sel));
}

/// Code navigation action triggered from a code row (click, Ctrl+Click, selection, or context menu).
#[derive(Clone, Debug)]
pub(super) enum CodeNavAction {
    /// Highlight occurrences of an identifier in file `fi` (`None` clears highlight).
    HighlightIdent(usize, Option<String>),
    /// Peek definition for `symbol`.
    PeekDef(String),
    /// Find references for `symbol`.
    PeekRefs(String),
    /// Open file `fi` at 1-based `line` in external editor.
    OpenEditor(usize, usize),
}

fn code_nav_id() -> egui::Id {
    egui::Id::unique("approbo_code_nav_action")
}

fn push_code_nav(ctx: &egui::Context, action: CodeNavAction) {
    ctx.data_mut(|d| d.insert_temp(code_nav_id(), Some(action)));
}

pub(super) fn take_code_nav(ctx: &egui::Context) -> Option<CodeNavAction> {
    ctx.data_mut(|d| {
        let cur = d.get_temp::<Option<CodeNavAction>>(code_nav_id()).flatten();
        if cur.is_some() {
            d.insert_temp::<Option<CodeNavAction>>(code_nav_id(), None);
        }
        cur
    })
}

/// Remembered right-click target for the code context menu.
#[derive(Clone, Debug)]
struct ContextTarget {
    fi: usize,
    line: Option<usize>,
    ident: Option<String>,
}

fn context_target_id(block_id: egui::Id, pane: u8) -> egui::Id {
    block_id.with(("ctx_target", pane))
}

/// Active gutter drag for multi-line comment selection within a single hunk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct GutterDrag {
    hunk: (usize, usize),
    /// In split view, which gutter started the drag (`false` = left, `true` = right).
    prefer_right: bool,
}

fn gutter_drag_id() -> egui::Id {
    egui::Id::unique("approbo_gutter_drag")
}

fn get_gutter_drag(ctx: &egui::Context) -> Option<GutterDrag> {
    if !ctx.input(|i| i.pointer.primary_down()) {
        ctx.data_mut(|d| d.remove::<GutterDrag>(gutter_drag_id()));
        return None;
    }
    ctx.data(|d| d.get_temp::<GutterDrag>(gutter_drag_id()))
}

fn set_gutter_drag(ctx: &egui::Context, drag: Option<GutterDrag>) {
    ctx.data_mut(|d| match drag {
        Some(val) => {
            d.insert_temp(gutter_drag_id(), val);
        }
        None => d.remove::<GutterDrag>(gutter_drag_id()),
    });
}

/// Resolve `pos_y` against a segment's vertical span during an active gutter drag.
/// Returns `None` when `pos_y` falls outside this segment (e.g., inside another
/// segment of the same hunk or over an inline comment box between segments).
fn drag_row_in_segment(
    pos_y: f32,
    top: f32,
    bottom: f32,
    layout: &RowLayout,
    row_count: usize,
    (is_first, is_last): (bool, bool),
) -> Option<usize> {
    if row_count == 0 {
        return None;
    }
    if pos_y < top {
        is_first.then_some(0)
    } else if pos_y > bottom {
        is_last.then_some(row_count - 1)
    } else {
        Some(layout.row_at_y(pos_y - top, row_count))
    }
}

/// Vertical layout of rows in a diff block: uniform height when unwrapped, or
/// per-row cumulative offsets when soft-wrapped.
#[derive(Clone)]
enum RowLayout {
    Uniform(f32),
    Variable(Arc<Vec<f32>>),
}

impl RowLayout {
    fn total_h(&self, n: usize) -> f32 {
        match self {
            RowLayout::Uniform(h) => *h * n as f32,
            RowLayout::Variable(tops) => tops.last().copied().unwrap_or(0.0),
        }
    }

    fn row_top(&self, i: usize) -> f32 {
        match self {
            RowLayout::Uniform(h) => i as f32 * *h,
            RowLayout::Variable(tops) => tops.get(i).copied().unwrap_or(0.0),
        }
    }

    fn row_height(&self, i: usize) -> f32 {
        match self {
            RowLayout::Uniform(h) => *h,
            RowLayout::Variable(tops) => {
                let a = tops.get(i).copied().unwrap_or(0.0);
                let b = tops.get(i + 1).copied().unwrap_or(a);
                (b - a).max(1.0)
            }
        }
    }

    fn row_at_y(&self, rel_y: f32, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        match self {
            RowLayout::Uniform(h) => ((rel_y / *h).floor().max(0.0) as usize).min(n - 1),
            RowLayout::Variable(tops) => {
                let idx = tops.partition_point(|&t| t <= rel_y);
                idx.saturating_sub(1).min(n - 1)
            }
        }
    }

    fn visible_range(&self, rel_top: f32, rel_bottom: f32, n: usize) -> (usize, usize) {
        if n == 0 {
            return (0, 0);
        }
        match self {
            RowLayout::Uniform(h) => {
                let first = (rel_top / *h).floor().max(0.0) as usize;
                let last = ((rel_bottom / *h).ceil().max(0.0) as usize).min(n);
                (first.min(last), last)
            }
            RowLayout::Variable(tops) => {
                let first = tops
                    .partition_point(|&t| t <= rel_top)
                    .saturating_sub(1)
                    .min(n);
                let last = tops.partition_point(|&t| t < rel_bottom).min(n);
                (first.min(last), last)
            }
        }
    }
}

/// Default, minimum, and maximum fraction of the code surface width given to the
/// left pane in split view.
pub(super) const SPLIT_RATIO_DEFAULT: f32 = 0.5;
pub(super) const SPLIT_RATIO_MIN: f32 = 0.15;
pub(super) const SPLIT_RATIO_MAX: f32 = 0.85;
/// Half-width of the pointer hit target centered on the split divider line.
const DIVIDER_GRAB_HALF: f32 = 4.0;

/// One-shot keyboard horizontal scroll command (`h`/`l`/`←`/`→`/`0`) for the selected hunk.
#[derive(Clone, Copy)]
pub(super) enum HScrollCmd {
    Delta(f32),
    Home,
}

/// Paint subtle edge shadows inside a horizontal `ScrollArea` viewport when
/// clipped code extends past the left or right edge.
pub(super) fn paint_hscroll_fades(
    p: &egui::Painter,
    viewport: Rect,
    cur_x: f32,
    max_x: f32,
    pal: &Palette,
) {
    if max_x <= 1.0 || viewport.width() < 24.0 || viewport.height() < 4.0 {
        return;
    }
    let base = if pal.is_light {
        (0x1c, 0x1b, 0x18)
    } else {
        (0x05, 0x06, 0x09)
    };
    if cur_x < max_x - 1.0 {
        // Right-edge fade showing more code continues to the right.
        let steps = [(12.0, 14), (8.0, 26), (4.0, 42), (1.5, 65)];
        for (w, a) in steps {
            let r = Rect::from_min_max(
                pos2((viewport.right() - w).max(viewport.left()), viewport.top()),
                viewport.max,
            );
            p.rect_filled(
                r,
                0,
                Color32::from_rgba_unmultiplied(base.0, base.1, base.2, a),
            );
        }
    }
    if cur_x > 1.0 {
        // Left-edge fade showing scrolled-past code to the left.
        let steps = [(10.0, 14), (6.0, 26), (3.0, 44)];
        for (w, a) in steps {
            let r = Rect::from_min_max(
                viewport.min,
                pos2(
                    (viewport.left() + w).min(viewport.right()),
                    viewport.bottom(),
                ),
            );
            p.rect_filled(
                r,
                0,
                Color32::from_rgba_unmultiplied(base.0, base.1, base.2, a),
            );
        }
    }
}

/// Kind of tick painted on the vertical diff overview ruler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MarkKind {
    Del,
    Add,
    /// Commented lines or in-diff search matches.
    Accent,
}

/// Exact vertical span (in screen coordinates during the scroll pass) of a diff
/// change or accent mark, collected during layout so the overview ruler aligns
/// with the rendered diff.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RulerMark {
    pub y0: f32,
    pub y1: f32,
    pub kind: MarkKind,
}

/// Collect contiguous vertical spans of deleted, added, and accented (commented
/// or search-matched) rows for the diff overview ruler.
fn collect_row_marks(
    block_top: f32,
    lines: &[DLine],
    rows: &[diff::Pair],
    layout: &RowLayout,
    split: bool,
    commented: &[bool],
    search_lines: &[usize],
) -> Vec<RulerMark> {
    let mut out = Vec::new();
    let mut del_run: Option<(f32, f32)> = None;
    let mut add_run: Option<(f32, f32)> = None;
    let mut acc_run: Option<(f32, f32)> = None;

    let push_run = |run: &mut Option<(f32, f32)>, kind: MarkKind, out: &mut Vec<RulerMark>| {
        if let Some((y0, y1)) = run.take() {
            out.push(RulerMark { y0, y1, kind });
        }
    };
    let extend_or_push = |run: &mut Option<(f32, f32)>,
                          active: bool,
                          y0: f32,
                          y1: f32,
                          kind: MarkKind,
                          out: &mut Vec<RulerMark>| {
        if active {
            match run {
                Some((_, end)) if (y0 - *end).abs() < 0.5 => *end = y1,
                _ => {
                    push_run(run, kind, out);
                    *run = Some((y0, y1));
                }
            }
        } else {
            push_run(run, kind, out);
        }
    };

    for (r, &(left, right)) in rows.iter().enumerate() {
        let y0 = block_top + layout.row_top(r);
        let y1 = y0 + layout.row_height(r);
        let (has_del, has_add) = if split {
            (
                left.is_some_and(|i| lines[i].kind == Kind::Del),
                right.is_some_and(|i| lines[i].kind == Kind::Add),
            )
        } else {
            (
                left.is_some_and(|i| lines[i].kind == Kind::Del),
                left.is_some_and(|i| lines[i].kind == Kind::Add),
            )
        };
        let has_acc = [left, right].into_iter().flatten().any(|i| {
            commented.get(i).copied().unwrap_or(false) || search_lines.binary_search(&i).is_ok()
        });

        extend_or_push(&mut del_run, has_del, y0, y1, MarkKind::Del, &mut out);
        extend_or_push(&mut add_run, has_add, y0, y1, MarkKind::Add, &mut out);
        extend_or_push(&mut acc_run, has_acc, y0, y1, MarkKind::Accent, &mut out);
    }

    push_run(&mut del_run, MarkKind::Del, &mut out);
    push_run(&mut add_run, MarkKind::Add, &mut out);
    push_run(&mut acc_run, MarkKind::Accent, &mut out);
    out
}

/// What a block of rows reports back.
#[derive(Default)]
pub(super) struct RowsOut {
    /// Clicked outside the line numbers (without dragging a text selection).
    pub clicked: bool,
    /// Clicked or dragged a line number: `(hunk_line, extend_range)`.
    pub line: Option<(usize, bool)>,
    /// Dragged or double-clicked the split-view divider to a new left-pane ratio.
    pub split_ratio: Option<f32>,
    /// Exact vertical spans of changed/accented rows for the overview ruler.
    pub ruler_marks: Vec<RulerMark>,
    /// Target row rect to scroll into view in the outer vertical diff ScrollArea.
    pub scroll_target: Option<(Rect, Option<egui::Align>)>,
}

/// Some rows of a hunk: `rows` index into `lines`, the same line twice in the unified
/// view, old and new side in the split view. `commented` flags lines with a comment.
/// `seg_edges` is `(is_first_segment, is_last_segment)` of the hunk, used to clamp
/// vertical gutter drags at the hunk's top/bottom across comment-split segments.
pub(super) fn rows_ui(
    ui: &mut egui::Ui,
    lines: &[DLine],
    rows: &[diff::Pair],
    c: &HunkCtx,
    commented: &[bool],
    seg_edges: (bool, bool),
) -> RowsOut {
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) && !ui.ctx().text_edit_focused() {
        set_code_sel(ui.ctx(), None);
        set_gutter_drag(ui.ctx(), None);
    }
    if c.split {
        return split_lines(ui, lines, rows, c, commented, seg_edges);
    }
    diff_lines(ui, lines, rows, c, commented, seg_edges)
}

/// Unchanged lines shown between hunks in the full-file view.
pub(super) fn gap_ui(ui: &mut egui::Ui, lines: &[DLine], c: &HunkCtx) -> Option<f32> {
    if lines.is_empty() {
        return None;
    }
    let pal = c.pal;
    let mut split_ratio = None;
    egui::Frame::new()
        .fill(pal.gap)
        .stroke(Stroke::new(1.0, pal.border_soft))
        .corner_radius(7)
        .inner_margin(egui::Margin::same(1))
        .show(ui, |ui| {
            ui.set_width(c.content_w - 2.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(4.0);
            let rows: Vec<_> = (0..lines.len()).map(|i| (Some(i), Some(i))).collect();
            if c.split || c.wrap {
                split_ratio = rows_ui(ui, lines, &rows, c, &[], (true, true)).split_ratio;
            } else {
                egui::ScrollArea::horizontal()
                    .id_salt(("gap_x", c.id_salt.0, c.id_salt.1))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        split_ratio = rows_ui(ui, lines, &rows, c, &[], (true, true)).split_ratio;
                    });
            }
            ui.add_space(4.0);
        });
    split_ratio
}

/// The widest line, in characters, counting a tab as four.
pub(super) fn max_chars<'a>(lines: impl Iterator<Item = &'a DLine>) -> f32 {
    lines
        .map(|l| l.text.chars().count() + l.text.matches('\t').count() * 3)
        .max()
        .unwrap_or(0) as f32
}

/// Baseline y-offset for the first line of code in a row of top `row_top`.
fn first_line_code_y(row_top: f32, c: &HunkCtx) -> f32 {
    row_top + c.row_h * 0.5 - c.mono.size * 0.62
}

/// Baseline center y for line numbers / comment dots on the first visual line of a row.
fn first_line_center_y(row_top: f32, c: &HunkCtx) -> f32 {
    row_top + c.row_h * 0.5
}

/// Unified rows: line-number gutters + code area (supporting wrap and text selection).
/// One block of code rows as it's drawn: the hunk's lines and context, how its rows
/// are laid out, and how their text is shaped. The unified view draws one; the split
/// view draws one per side, each with its own wrap width.
#[derive(Clone, Copy)]
struct CodeBlock<'a> {
    lines: &'a [DLine],
    c: &'a HunkCtx<'a>,
    cache: &'a GalleyCache,
    layout: &'a RowLayout,
    /// Tells this block's text selection apart from other blocks'.
    id: egui::Id,
    /// Which pane of the block: 0 in the unified view, 1 the old side, 2 the new side.
    pane: u8,
    wrap_w: Option<f32>,
}

impl CodeBlock<'_> {
    fn shape(&self, p: &egui::Painter, li: usize) -> Arc<egui::Galley> {
        shape_line(p, &self.lines[li], self.c, self.cache, self.wrap_w)
    }

    /// The text selection in this pane of this block, unless it's empty.
    fn active_selection(&self, ctx: &egui::Context) -> Option<CodeSelection> {
        get_code_sel(ctx).filter(|s| s.block_id == self.id && s.pane == self.pane && !s.is_empty())
    }
}

/// Where a block's code is drawn, and where its text starts.
#[derive(Clone, Copy)]
struct CodeArea {
    rect: Rect,
    text_left: f32,
}

/// A row being painted: its index in the block, its line, and its top edge.
#[derive(Clone, Copy)]
struct RowAt {
    row: usize,
    li: usize,
    top: f32,
}

/// Row tops for `n` wrapped rows, each as tall as `content_h(row, vpad)` says and at
/// least one plain row tall.
fn wrapped_layout(
    c: &HunkCtx,
    n: usize,
    mut content_h: impl FnMut(usize, f32) -> f32,
) -> RowLayout {
    let vpad = (c.row_h - c.mono.size).max(4.0);
    let mut tops = Vec::with_capacity(n + 1);
    let mut y = 0.0;
    tops.push(0.0);
    for row in 0..n {
        y += content_h(row, vpad).max(c.row_h);
        tops.push(y);
    }
    RowLayout::Variable(Arc::new(tops))
}

/// Where to scroll for the line cursor, or else for the active search match, which is
/// centered. `row_of` finds the row showing a line, and `row_rect` gives its rect; the
/// target leaves room for the pinned headers above it.
fn scroll_target(
    c: &HunkCtx,
    row_of: impl Fn(usize) -> Option<usize>,
    row_rect: impl Fn(usize) -> Rect,
) -> Option<(Rect, Option<egui::Align>)> {
    let cursor = c.cursor.filter(|_| c.scroll_to_cursor).and_then(&row_of);
    let (row, align) = match cursor {
        Some(row) => (row, None),
        None => {
            let row = c
                .active_match
                .filter(|_| c.scroll_to_match)
                .and_then(&row_of)?;
            (row, Some(egui::Align::Center))
        }
    };
    let r = row_rect(row);
    Some((r.with_min_y(r.top() - c.pinned_h), align))
}

/// Paint row `at`'s code: what's drawn behind the text (the highlighted identifier,
/// search matches, the text selection), then the +/- sign and the text, faded in a gap.
fn paint_code_row(
    p: &mut egui::Painter,
    b: &CodeBlock,
    at: RowAt,
    text_left: f32,
    sign_x: f32,
    sel: Option<CodeSelection>,
) {
    let c = b.c;
    let pal = c.pal;
    let galley = b.shape(p, at.li);
    let code_y = first_line_code_y(at.top, c);
    let origin = pos2(text_left, code_y);
    if let Some(ident) = c.highlight_ident {
        paint_ident_occurrences(p, origin, &galley, ident, pal);
    }
    if let Some(search) = c.search {
        paint_search_matches(
            p,
            origin,
            &galley,
            &b.lines[at.li].text,
            search,
            c.active_nth.filter(|_| c.active_match == Some(at.li)),
            pal,
        );
    }
    if let Some(sel) = sel {
        paint_row_selection(p, origin, &galley, at.row, sel, pal);
    }
    if c.gap {
        p.set_opacity(0.55);
    }
    let kind = b.lines[at.li].kind;
    paint_sign_and_galley(p, pos2(sign_x, code_y), c.char_w * 2.2, kind, galley, c);
    p.set_opacity(1.0);
}

/// While a line-number drag that started in this hunk goes on: the line under the
/// pointer, as `pick(row, prefer_right)` picks it, extending the picked lines. `None`
/// when no such drag is going on, and `Some(None)` when the pointer is on no line.
fn continue_gutter_drag(
    ui: &egui::Ui,
    c: &HunkCtx,
    rect: Rect,
    layout: &RowLayout,
    rows: usize,
    seg_edges: (bool, bool),
    pick: impl Fn(usize, bool) -> Option<usize>,
) -> Option<Option<(usize, bool)>> {
    if c.gap {
        return None;
    }
    let drag = get_gutter_drag(ui.ctx()).filter(|d| d.hunk == c.id_salt)?;
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    let line = ui
        .ctx()
        .pointer_latest_pos()
        .and_then(|pos| {
            drag_row_in_segment(pos.y, rect.top(), rect.bottom(), layout, rows, seg_edges)
        })
        .and_then(|row| pick(row, drag.prefer_right))
        .map(|li| (li, true));
    Some(line)
}

fn diff_lines(
    ui: &mut egui::Ui,
    lines: &[DLine],
    rows: &[diff::Pair],
    c: &HunkCtx,
    commented: &[bool],
    seg_edges: (bool, bool),
) -> RowsOut {
    let num_w = c.digits as f32 * c.char_w + 18.0;
    let gutter_w = num_w * 2.0;
    let code_dx = c.char_w * 2.2;
    let view_w = (c.content_w - 2.0).max(ui.available_width()).max(1.0);
    let width = if c.wrap {
        view_w
    } else {
        (gutter_w + 10.0 + code_dx + c.widest * c.char_w + 24.0).max(view_w)
    };
    let wrap_w = c
        .wrap
        .then(|| (width - gutter_w - 10.0 - code_dx - 12.0).max(40.0));
    let cache = galley_cache(ui.ctx());
    let layout = if let Some(ww) = wrap_w {
        let wrap_px = ww.max(1.0).round() as u32;
        let layout_id = egui::Id::unique((
            "approbo_wrap_layout_u",
            c.id_salt.0,
            c.id_salt.1,
            rows.first().copied(),
        ));
        let key = (
            cache_gen(ui.ctx()),
            lines.as_ptr() as usize,
            lines.len(),
            rows.len(),
            c.row_h.to_bits(),
            c.mono.size.to_bits(),
            wrap_px,
        );
        if let Some((k, cached)) = ui.ctx().data(|d| {
            d.get_temp::<((u64, usize, usize, usize, u32, u32, u32), RowLayout)>(layout_id)
        }) && k == key
        {
            cached
        } else {
            let painter = ui.painter();
            let computed = wrapped_layout(c, rows.len(), |row, vpad| {
                rows[row].0.map_or(0.0, |li| {
                    shape_line(painter, &lines[li], c, &cache, Some(ww))
                        .size()
                        .y
                        + vpad
                })
            });
            ui.ctx()
                .data_mut(|d| d.insert_temp(layout_id, (key, computed.clone())));
            computed
        }
    } else {
        RowLayout::Uniform(c.row_h)
    };
    let total_h = layout.total_h(rows.len());
    let (rect, resp) = ui.allocate_exact_size(vec2(width, total_h), Sense::click_and_drag());
    let gutter_range = egui::Rangef::new(rect.left(), rect.left() + gutter_w);
    let block_id = ui.make_persistent_id((
        "unified_block",
        c.id_salt.0,
        c.id_salt.1,
        rows.first().copied(),
    ));
    let text_left = rect.left() + gutter_w + 10.0 + code_dx;
    let block = CodeBlock {
        lines,
        c,
        cache: &cache,
        layout: &layout,
        id: block_id,
        pane: 0,
        wrap_w,
    };

    // Handle drag / double-click / triple-click text selection when pointer is in the code area.
    let in_code = |pos: egui::Pos2| pos.x >= rect.left() + gutter_w;
    let row_line = |row: usize| rows.get(row).and_then(|&(li, _)| li);
    let sel_active = handle_code_selection(
        ui,
        &resp,
        &block,
        CodeArea { rect, text_left },
        rows.len(),
        row_line,
        in_code,
    );

    let gutter_dragging = get_gutter_drag(ui.ctx()).is_some();
    let hover_over_gutter = resp
        .hover_pos()
        .is_some_and(|p| !c.gap && gutter_range.contains(p.x));
    let hover_over_code = !gutter_dragging && resp.hover_pos().is_some_and(in_code);
    let resp = if hover_over_gutter {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Click or drag to select lines, Shift+click to extend")
    } else if hover_over_code {
        resp.on_hover_cursor(egui::CursorIcon::Text)
    } else {
        resp.on_hover_cursor(egui::CursorIcon::Default)
    };

    let scroll_target = scroll_target(
        c,
        |li| rows.iter().position(|&(l, _)| l == Some(li)),
        |i| {
            let top = rect.top() + layout.row_top(i);
            Rect::from_min_size(pos2(rect.left(), top), vec2(width, layout.row_height(i)))
        },
    );

    if ui.is_rect_visible(rect) {
        let area = CodeArea { rect, text_left };
        paint_unified_rows(ui, &block, rows, area, gutter_w, commented);
    }

    let row_pick = |row: usize| -> Option<usize> {
        let (left, right) = rows.get(row).copied().unwrap_or_default();
        left.or(right).filter(|&li| lines[li].is_code() && !c.gap)
    };

    let mut out = RowsOut {
        scroll_target,
        ..RowsOut::default()
    };
    let mut gutter_active = false;
    let gutter_drag_started = resp.drag_started_by(PointerButton::Primary);
    let gutter_clicked = resp.clicked();
    if !c.gap
        && (gutter_drag_started || gutter_clicked)
        && let Some(pos) = resp.interact_pointer_pos()
        && gutter_range.contains(pos.x)
    {
        let row = layout.row_at_y(pos.y - rect.top(), rows.len());
        if let Some(li) = row_pick(row) {
            set_code_sel(ui.ctx(), None);
            if gutter_drag_started {
                set_gutter_drag(
                    ui.ctx(),
                    Some(GutterDrag {
                        hunk: c.id_salt,
                        prefer_right: false,
                    }),
                );
            }
            out.line = Some((li, ui.input(|i| i.modifiers.shift)));
            gutter_active = true;
        }
    } else if let Some(line) =
        continue_gutter_drag(ui, c, rect, &layout, rows.len(), seg_edges, |row, _| {
            row_pick(row)
        })
    {
        gutter_active = true;
        out.line = line;
    }

    if !gutter_active
        && !sel_active
        && resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && !gutter_range.contains(pos.x)
    {
        out.clicked = true;
    }
    if !c.gap {
        out.ruler_marks = collect_row_marks(
            rect.top(),
            lines,
            rows,
            &layout,
            false,
            commented,
            c.search_lines,
        );
    }
    out
}

/// Paint the unified view's visible rows: each row's two line numbers in the
/// `gutter_w` wide gutter, its code, its comment dot and whether it's picked.
fn paint_unified_rows(
    ui: &egui::Ui,
    block: &CodeBlock,
    rows: &[diff::Pair],
    area: CodeArea,
    gutter_w: f32,
    commented: &[bool],
) {
    let CodeBlock {
        lines, c, layout, ..
    } = *block;
    let CodeArea { rect, text_left } = area;
    let pal = c.pal;
    let width = rect.width();
    let num_w = gutter_w / 2.0;
    let mut painter = ui.painter().clone();
    let clip = ui.clip_rect();
    let (first, last) = layout.visible_range(
        clip.top() - rect.top(),
        clip.bottom() - rect.top(),
        rows.len(),
    );
    let active_sel = block.active_selection(ui.ctx());
    let num_font = mono_light(c.mono.size - 1.5);
    for (i, &(li, _)) in rows.iter().enumerate().take(last).skip(first) {
        let Some(li) = li else { continue };
        let l = &lines[li];
        let top = rect.top() + layout.row_top(i);
        let rh = layout.row_height(i);
        let row_rect = Rect::from_min_size(pos2(rect.left(), top), vec2(width, rh));
        let (gutter_bg, code_bg, num_col) = row_colors(l.kind, c.gap, pal);
        painter.rect_filled(
            Rect::from_min_size(row_rect.min, vec2(gutter_w, rh)),
            0,
            gutter_bg,
        );
        if let Some(bg) = code_bg {
            painter.rect_filled(
                Rect::from_min_max(pos2(row_rect.left() + gutter_w, top), row_rect.max),
                0,
                bg,
            );
        }
        let num_y = first_line_center_y(top, c);
        for (x, no) in [(num_w, l.old_no), (gutter_w, l.new_no)] {
            if let Some(n) = no {
                painter.text(
                    pos2(row_rect.left() + x - 10.0, num_y),
                    egui::Align2::RIGHT_CENTER,
                    n.to_string(),
                    num_font.clone(),
                    num_col,
                );
            }
        }
        paint_code_row(
            &mut painter,
            block,
            RowAt { row: i, li, top },
            text_left,
            row_rect.left() + gutter_w + 10.0,
            active_sel,
        );
        if commented.get(li).copied().unwrap_or(false) {
            painter.circle_filled(pos2(row_rect.left() + 8.0, num_y), 3.0, pal.amber);
        }
        if let Some(ld) = l.decision {
            let edge = match ld {
                diff::Decision::Approve => Some(pal.green),
                diff::Decision::Reject => Some(pal.red),
                _ => None,
            };
            if let Some(col) = edge {
                painter.rect_filled(Rect::from_min_size(row_rect.min, vec2(3.0, rh)), 0, col);
            }
        }
        paint_pick(
            &painter,
            row_rect,
            c.is_picked(li),
            c.cursor == Some(li),
            pal,
        );
    }
}

/// Subtle "Original" / "Modified" column header aligned with the split divider.
pub(super) fn split_pane_header(
    ui: &mut egui::Ui,
    view_w: f32,
    digits: usize,
    char_w: f32,
    ratio: f32,
    (old_label, new_label): (&str, &str),
    pal: &Palette,
) {
    let num_w = digits as f32 * char_w + 16.0;
    let inner_w = (view_w - 2.0).max(1.0);
    let (left_w, _right_w) = split_widths(inner_w, num_w, ratio);
    let (rect, _) = ui.allocate_exact_size(vec2(view_w, 22.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    p.rect_filled(rect, 5.0, pal.subtle);
    p.rect_stroke(
        rect,
        5.0,
        Stroke::new(1.0, pal.border_soft),
        egui::StrokeKind::Inside,
    );
    let mid = rect.left() + 1.0 + left_w;
    p.vline(mid, rect.y_range(), Stroke::new(1.0, pal.border));

    let font = mono_light(11.0);
    let cy = rect.center().y;
    let left_clip = Rect::from_min_max(rect.min, pos2((mid - 6.0).max(rect.left()), rect.bottom()));
    p.with_clip_rect(left_clip).text(
        pos2(rect.left() + 12.0, cy),
        egui::Align2::LEFT_CENTER,
        old_label,
        font.clone(),
        pal.faint,
    );
    let right_clip = Rect::from_min_max(pos2(mid + 1.0, rect.top()), rect.max);
    p.with_clip_rect(right_clip).text(
        pos2(mid + 12.0, cy),
        egui::Align2::LEFT_CENTER,
        new_label,
        font,
        pal.faint,
    );
}

/// Fill an empty alignment filler cell in split view with `pal.empty` and subtle
/// diagonal hatching so it reads unmistakably as padding rather than a blank line.
fn paint_empty_cell(p: &egui::Painter, cell: Rect, pal: &Palette) {
    p.rect_filled(cell, 0, pal.empty);
    let hatch_col = if pal.is_light {
        Color32::from_rgba_unmultiplied(0x1c, 0x1b, 0x18, 16)
    } else {
        Color32::from_rgba_unmultiplied(0xe5, 0xe8, 0xef, 14)
    };
    let step = 10.0;
    let h = cell.height();
    let stroke = Stroke::new(1.0, hatch_col);
    let start_k = ((cell.left() - cell.bottom()) / step).floor() as i32;
    let end_k = ((cell.right() - cell.top()) / step).ceil() as i32;
    for k in start_k..=end_k {
        let x_top = k as f32 * step + cell.top();
        p.line_segment(
            [pos2(x_top, cell.top()), pos2(x_top + h, cell.bottom())],
            stroke,
        );
    }
}

/// Compute `(left_w, right_w)` viewport widths for a split diff block inside a
/// `view_w`-wide code surface, keeping both gutters visible. Each pane scrolls
/// its own code horizontally within its viewport width (or wraps when wrap is on).
fn split_widths(view_w: f32, num_w: f32, ratio: f32) -> (f32, f32) {
    let view_w = view_w.max(1.0);
    let min_side = (num_w + 24.0).min(view_w * 0.45);
    let max_left = (view_w - min_side).max(min_side);
    let clamped = ratio.clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX);
    let left_w = (view_w * clamped).clamp(min_side, max_left).round();
    let right_w = (view_w - left_w).max(1.0);
    (left_w, right_w)
}

/// Content width needed for one split pane's code scroll area (excluding the
/// fixed line-number gutter), never narrower than its viewport `code_view_w`.
fn split_code_width(widest: f32, char_w: f32, code_view_w: f32) -> f32 {
    (10.0 + char_w * 2.2 + widest * char_w + 20.0).max(code_view_w)
}

/// Longest line (in expanded characters) on the left and right sides of `lines`,
/// cached per hunk/gap so we don't rescan on every frame.
fn split_widest(ctx: &egui::Context, lines: &[DLine], salt: (usize, usize)) -> (f32, f32) {
    let cache_id = egui::Id::unique(("approbo_split_widest", salt.0, salt.1));
    let key = (lines.as_ptr() as usize, lines.len(), cache_gen(ctx));
    if let Some((k, widths)) =
        ctx.data(|d| d.get_temp::<((usize, usize, u64), (f32, f32))>(cache_id))
        && k == key
    {
        return widths;
    }
    let left = max_chars(lines.iter().filter(|l| l.kind != Kind::Add));
    let right = max_chars(lines.iter().filter(|l| l.kind != Kind::Del));
    ctx.data_mut(|d| d.insert_temp(cache_id, (key, (left, right))));
    (left, right)
}

/// One side of a split view, and how wide it and its line numbers are.
#[derive(Clone, Copy)]
struct PaneSide {
    is_right: bool,
    pane_w: f32,
    num_w: f32,
    /// The widest line on this side, in characters.
    widest: f32,
}

/// One side's gutter and code responses from `split_pane`.
struct PaneOut {
    gutter_resp: egui::Response,
    gutter_rect: Rect,
    code_resp: egui::Response,
    sel_active: bool,
}

impl PaneOut {
    /// With the cursors this side shows on hover: a pointing hand and a tip on the line
    /// numbers (outside a gap), and a text cursor on the code unless line numbers are
    /// being dragged.
    fn with_hover(self, gap: bool, gutter_dragging: bool) -> PaneOut {
        let gutter_resp = if gap {
            self.gutter_resp
        } else {
            self.gutter_resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Click or drag to select lines, Shift+click to extend")
        };
        let code_resp = if gutter_dragging {
            self.code_resp
        } else {
            self.code_resp.on_hover_cursor(egui::CursorIcon::Text)
        };
        PaneOut {
            gutter_resp,
            code_resp,
            ..self
        }
    }
}

/// Draw one side (old or new) of a split diff block: a fixed line-number gutter
/// followed by an independent horizontal `ScrollArea` (or wrapped column) for the code.
fn split_pane(
    ui: &mut egui::Ui,
    b: CodeBlock,
    pairs: &[diff::Pair],
    commented: &[bool],
    side: PaneSide,
) -> PaneOut {
    let c = b.c;
    let code_view_w = (side.pane_w - side.num_w).max(1.0);
    let code_w = if b.wrap_w.is_some() {
        code_view_w
    } else {
        split_code_width(side.widest, c.char_w, code_view_w)
    };

    // Fixed line-number gutter (stays visible while code scrolls horizontally).
    let (gutter_rect, gutter_resp) = split_gutter(ui, &b, pairs, commented, side);

    // Code column: wrapped directly when wrap is on, or independent horizontal
    // ScrollArea (synced across segments of the same hunk) when unwrapped.
    let code = |ui: &mut egui::Ui| split_code(ui, &b, pairs, side.is_right, code_w);
    let salt = (
        c.id_salt.0,
        c.id_salt.1,
        pairs.first().copied(),
        side.is_right,
    );
    let seg_id = ui.make_persistent_id(("split_hscroll_seg", salt));
    let column = |ui: &mut egui::Ui| {
        ui.set_width(code_view_w);
        ui.spacing_mut().item_spacing.y = 0.0;
        if b.wrap_w.is_some() {
            code(ui)
        } else {
            let widths = (code_view_w, code_w - code_view_w);
            synced_hscroll(ui, c, seg_id, salt, widths, code)
        }
    };
    let (code_resp, sel_active) = ui
        .allocate_ui_with_layout(
            vec2(code_view_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            column,
        )
        .inner;

    PaneOut {
        gutter_resp,
        gutter_rect,
        code_resp,
        sel_active,
    }
}

/// One split side's line numbers, with the comment dots and the picked lines.
fn split_gutter(
    ui: &mut egui::Ui,
    b: &CodeBlock,
    pairs: &[diff::Pair],
    commented: &[bool],
    side: PaneSide,
) -> (Rect, egui::Response) {
    let CodeBlock {
        lines, c, layout, ..
    } = *b;
    let PaneSide {
        is_right, num_w, ..
    } = side;
    let pal = c.pal;
    let num_font = mono_light(c.mono.size - 1.5);
    let total_h = layout.total_h(pairs.len());
    let (gutter_rect, gutter_resp) =
        ui.allocate_exact_size(vec2(num_w, total_h), Sense::click_and_drag());
    if !ui.is_rect_visible(gutter_rect) {
        return (gutter_rect, gutter_resp);
    }
    let clip = ui.clip_rect();
    let p = ui.painter().with_clip_rect(gutter_rect.intersect(clip));
    let (first, last) = layout.visible_range(
        clip.top() - gutter_rect.top(),
        clip.bottom() - gutter_rect.top(),
        pairs.len(),
    );
    for (i, &(left, right)) in pairs.iter().enumerate().take(last).skip(first) {
        let idx = if is_right { right } else { left };
        let top = gutter_rect.top() + layout.row_top(i);
        let rh = layout.row_height(i);
        let cell = Rect::from_min_size(pos2(gutter_rect.left(), top), vec2(num_w, rh));
        let Some(li) = idx else {
            paint_empty_cell(&p, cell, pal);
            continue;
        };
        let l = &lines[li];
        let no = if is_right { l.new_no } else { l.old_no };
        let (gutter_bg, _, num_col) = row_colors(l.kind, c.gap, pal);
        p.rect_filled(cell, 0, gutter_bg);
        let num_y = first_line_center_y(top, c);
        if let Some(n) = no {
            p.text(
                pos2(cell.left() + num_w - 10.0, num_y),
                egui::Align2::RIGHT_CENTER,
                n.to_string(),
                num_font.clone(),
                num_col,
            );
        }
        if commented.get(li).copied().unwrap_or(false) {
            p.circle_filled(pos2(cell.left() + 8.0, num_y), 3.0, pal.amber);
        }
        if let Some(ld) = l.decision {
            let edge = match ld {
                diff::Decision::Approve => Some(pal.green),
                diff::Decision::Reject => Some(pal.red),
                _ => None,
            };
            if let Some(col) = edge {
                p.rect_filled(Rect::from_min_size(cell.min, vec2(3.0, rh)), 0, col);
            }
        }
        paint_pick(&p, cell, c.is_picked(li), c.cursor == Some(li), pal);
    }
    (gutter_rect, gutter_resp)
}

/// One split side's code, `code_w` wide, with its text selection. The code's response,
/// and whether a text selection took the interaction.
fn split_code(
    ui: &mut egui::Ui,
    b: &CodeBlock,
    pairs: &[diff::Pair],
    is_right: bool,
    code_w: f32,
) -> (egui::Response, bool) {
    let CodeBlock {
        lines, c, layout, ..
    } = *b;
    let pal = c.pal;
    let total_h = layout.total_h(pairs.len());
    let (code_rect, code_resp) =
        ui.allocate_exact_size(vec2(code_w, total_h), Sense::click_and_drag());
    let text_left = code_rect.left() + 10.0 + c.char_w * 2.2;
    let side_of = |(l, r): diff::Pair| if is_right { r } else { l };
    let row_line = |row: usize| pairs.get(row).and_then(|&pair| side_of(pair));
    let area = CodeArea {
        rect: code_rect,
        text_left,
    };
    let sel_active =
        handle_code_selection(ui, &code_resp, b, area, pairs.len(), row_line, |_| true);
    if !ui.is_rect_visible(code_rect) {
        return (code_resp, sel_active);
    }
    let clip = ui.clip_rect();
    let mut p = ui.painter().with_clip_rect(code_rect.intersect(clip));
    let (first, last) = layout.visible_range(
        clip.top() - code_rect.top(),
        clip.bottom() - code_rect.top(),
        pairs.len(),
    );
    let active_sel = b.active_selection(ui.ctx());
    for (i, &pair) in pairs.iter().enumerate().take(last).skip(first) {
        let top = code_rect.top() + layout.row_top(i);
        let rh = layout.row_height(i);
        let cell = Rect::from_min_size(pos2(code_rect.left(), top), vec2(code_w, rh));
        let Some(li) = side_of(pair) else {
            p.rect_filled(cell, 0, pal.empty);
            continue;
        };
        let (_, code_bg, _) = row_colors(lines[li].kind, c.gap, pal);
        if let Some(bg) = code_bg {
            p.rect_filled(cell, 0, bg);
        }
        paint_code_row(
            &mut p,
            b,
            RowAt { row: i, li, top },
            text_left,
            cell.left() + 10.0,
            active_sel,
        );
        paint_pick(&p, cell, c.is_picked(li), false, pal);
    }
    (code_resp, sel_active)
}

#[derive(Clone, Copy, Default)]
struct SharedHScroll {
    offset: f32,
    cmd_frame: u64,
    cmd_base: f32,
    /// A pane has already taken this frame's left move into `offset`.
    cmd_left_seen: bool,
}

/// Show `add` in a horizontal scroll area `widths.0` wide that scrolls `widths.1` at
/// most. It keeps in step with the other segments of the same side, or of the whole
/// file when the hunk's `sync_scroll` is on, and `h` / `l` / `0` move it. `seg_id`
/// keeps this segment's offset between frames.
fn synced_hscroll<R>(
    ui: &mut egui::Ui,
    c: &HunkCtx,
    seg_id: egui::Id,
    salt: (usize, usize, Option<diff::Pair>, bool),
    widths: (f32, f32),
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let (fi, hi, _, is_right) = salt;
    let (view_w, max_scroll) = (widths.0, widths.1.max(0.0));
    let shared_id = if c.sync_scroll {
        egui::Id::unique(("split_hscroll_file", fi))
    } else {
        egui::Id::unique(("split_hscroll_shared", fi, hi, is_right))
    };
    let mut state = ui
        .ctx()
        .data(|d| d.get_temp::<SharedHScroll>(shared_id))
        .unwrap_or_default();
    let frame = ui.ctx().cumulative_frame_nr();
    let cmd_target = c.hscroll_cmd.map(|cmd| {
        if state.cmd_frame != frame {
            state.cmd_frame = frame;
            state.cmd_base = state.offset;
            state.cmd_left_seen = false;
        }
        let desired = match cmd {
            HScrollCmd::Delta(dx) => (state.cmd_base + dx).max(0.0),
            HScrollCmd::Home => 0.0,
        };
        desired.clamp(0.0, max_scroll)
    });
    if c.hscroll_cmd.is_some() {
        ui.ctx().data_mut(|d| d.insert_temp(shared_id, state));
    }
    let prev = ui.ctx().data(|d| d.get_temp::<f32>(seg_id)).unwrap_or(0.0);
    let synced_target = state.offset.clamp(0.0, max_scroll);
    let mut area = egui::ScrollArea::horizontal()
        .id_salt(("split_x", salt))
        .max_width(view_w)
        .auto_shrink([false, true]);
    if let Some(target) = cmd_target {
        area = area.horizontal_scroll_offset(target);
    } else if (synced_target - prev).abs() > 0.5 {
        area = area.horizontal_scroll_offset(synced_target);
    }
    let scroll_out = area.show(ui, add);
    let cur = scroll_out.state.clamped_offset().x;
    paint_hscroll_fades(ui.painter(), scroll_out.inner_rect, cur, max_scroll, c.pal);
    ui.ctx().data_mut(|d| d.insert_temp(seg_id, cur));
    let changed = update_shared_hscroll(&mut state, cur, prev, synced_target, c.hscroll_cmd);
    if changed || c.hscroll_cmd.is_some() {
        ui.ctx().data_mut(|d| d.insert_temp(shared_id, state));
    }
    if changed {
        ui.ctx().request_repaint();
    }
    scroll_out.inner
}

/// Update `state.offset` after rendering a synced pane; returns `true` when `state` changed.
fn update_shared_hscroll(
    state: &mut SharedHScroll,
    cur: f32,
    prev: f32,
    synced_target: f32,
    cmd: Option<HScrollCmd>,
) -> bool {
    let before = state.offset;
    match cmd {
        Some(HScrollCmd::Home) => {
            state.offset = 0.0;
        }
        Some(HScrollCmd::Delta(dx)) if dx > 0.0 => {
            if cur > state.offset + 0.5 {
                state.offset = cur;
            }
        }
        // Each pane clamps the move to its own width, so the shared offset becomes the
        // furthest any pane reached this frame. A wider hunk off screen can't hold it
        // above what the visible panes can show, which would make `h` do nothing.
        Some(HScrollCmd::Delta(dx)) if dx < 0.0 => {
            state.offset = if state.cmd_left_seen {
                state.offset.max(cur)
            } else {
                cur
            };
            state.cmd_left_seen = true;
        }
        Some(HScrollCmd::Delta(_)) => {}
        None => {
            if (cur - prev).abs() > 0.5 && (cur - synced_target).abs() > 0.5 {
                state.offset = cur;
            }
        }
    }
    (state.offset - before).abs() > 0.5
}

/// Side-by-side rows: each half has its own fixed line-number gutter, independent
/// horizontal scroll (or aligned soft-wrap), text selection, and a draggable divider.
fn split_lines(
    ui: &mut egui::Ui,
    lines: &[DLine],
    pairs: &[diff::Pair],
    c: &HunkCtx,
    commented: &[bool],
    seg_edges: (bool, bool),
) -> RowsOut {
    let num_w = c.digits as f32 * c.char_w + 16.0;
    let code_dx = c.char_w * 2.2;
    let view_w = (c.content_w - 2.0).max(ui.available_width()).max(1.0);
    let (left_w, right_w) = split_widths(view_w, num_w, c.split_ratio);
    let (left_widest, right_widest) = split_widest(ui.ctx(), lines, c.id_salt);
    let cache = galley_cache(ui.ctx());

    let left_wrap_w = c
        .wrap
        .then(|| (left_w - num_w - 10.0 - code_dx - 12.0).max(40.0));
    let right_wrap_w = c
        .wrap
        .then(|| (right_w - num_w - 10.0 - code_dx - 12.0).max(40.0));

    let layout = if let (Some(lw), Some(rw)) = (left_wrap_w, right_wrap_w) {
        let lw_px = lw.max(1.0).round() as u32;
        let rw_px = rw.max(1.0).round() as u32;
        let layout_id = egui::Id::unique((
            "approbo_wrap_layout_s",
            c.id_salt.0,
            c.id_salt.1,
            pairs.first().copied(),
        ));
        let key = (
            cache_gen(ui.ctx()),
            lines.as_ptr() as usize,
            lines.len(),
            pairs.len(),
            c.row_h.to_bits(),
            c.mono.size.to_bits(),
            (lw_px, rw_px),
        );
        if let Some((k, cached)) = ui.ctx().data(|d| {
            d.get_temp::<((u64, usize, usize, usize, u32, u32, (u32, u32)), RowLayout)>(layout_id)
        }) && k == key
        {
            cached
        } else {
            let painter = ui.painter();
            let h = |li: Option<usize>, ww: f32, vpad: f32| {
                li.map_or(0.0, |li| {
                    shape_line(painter, &lines[li], c, &cache, Some(ww))
                        .size()
                        .y
                        + vpad
                })
            };
            let computed = wrapped_layout(c, pairs.len(), |row, vpad| {
                let (left, right) = pairs[row];
                h(left, lw, vpad).max(h(right, rw, vpad))
            });
            ui.ctx()
                .data_mut(|d| d.insert_temp(layout_id, (key, computed.clone())));
            computed
        }
    } else {
        RowLayout::Uniform(c.row_h)
    };

    let block_id = ui.make_persistent_id((
        "split_block",
        c.id_salt.0,
        c.id_salt.1,
        pairs.first().copied(),
    ));

    let block = |pane, wrap_w| CodeBlock {
        lines,
        c,
        cache: &cache,
        layout: &layout,
        id: block_id,
        pane,
        wrap_w,
    };
    let side = |is_right, pane_w, widest| PaneSide {
        is_right,
        pane_w,
        num_w,
        widest,
    };
    let row_group = ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let left_out = split_pane(
            ui,
            block(1, left_wrap_w),
            pairs,
            commented,
            side(false, left_w, left_widest),
        );
        let right_out = split_pane(
            ui,
            block(2, right_wrap_w),
            pairs,
            commented,
            side(true, right_w, right_widest),
        );
        (left_out, right_out)
    });
    let block_rect = row_group.response.rect;
    let (left_out, right_out) = row_group.inner;

    let scroll_target = scroll_target(
        c,
        |li| {
            pairs
                .iter()
                .position(|&(left, right)| left == Some(li) || right == Some(li))
        },
        |i| {
            let top = block_rect.top() + layout.row_top(i);
            Rect::from_min_size(
                pos2(block_rect.left(), top),
                vec2(view_w, layout.row_height(i)),
            )
        },
    );

    let divider_salt = (c.id_salt.0, c.id_salt.1, pairs.first().copied());
    let (divider_active, split_ratio) =
        split_divider(ui, c, block_rect, left_w, view_w, divider_salt);
    let gutter_dragging = get_gutter_drag(ui.ctx()).is_some();
    // On the divider, the sides show its cursor, not theirs.
    let (left_out, right_out) = if divider_active {
        (left_out, right_out)
    } else {
        (
            left_out.with_hover(c.gap, gutter_dragging),
            right_out.with_hover(c.gap, gutter_dragging),
        )
    };

    let mut out = RowsOut {
        split_ratio,
        scroll_target,
        ruler_marks: if !c.gap {
            collect_row_marks(
                block_rect.top(),
                lines,
                pairs,
                &layout,
                true,
                commented,
                c.search_lines,
            )
        } else {
            Vec::new()
        },
        ..Default::default()
    };
    if divider_active {
        return out;
    }
    let pick_line_at_row = |row: usize, prefer_right: bool| -> Option<usize> {
        let (left, right) = pairs.get(row).copied().unwrap_or_default();
        let chosen = if prefer_right {
            right.or(left)
        } else {
            left.or(right)
        };
        chosen.filter(|&li| lines[li].is_code() && !c.gap)
    };
    let interact_gutter =
        |resp: &egui::Response, rect: Rect, prefer_right: bool| -> Option<(usize, bool)> {
            if c.gap {
                return None;
            }
            let drag_started = resp.drag_started_by(PointerButton::Primary);
            let clicked = resp.clicked();
            if !drag_started && !clicked {
                return None;
            }
            let pos = resp.interact_pointer_pos()?;
            let row = layout.row_at_y(pos.y - rect.top(), pairs.len());
            let li = pick_line_at_row(row, prefer_right)?;
            set_code_sel(ui.ctx(), None);
            if drag_started {
                set_gutter_drag(
                    ui.ctx(),
                    Some(GutterDrag {
                        hunk: c.id_salt,
                        prefer_right,
                    }),
                );
            }
            Some((li, ui.input(|i| i.modifiers.shift)))
        };

    let mut gutter_active = false;
    if let Some(pick) = interact_gutter(&left_out.gutter_resp, left_out.gutter_rect, false)
        .or_else(|| interact_gutter(&right_out.gutter_resp, right_out.gutter_rect, true))
    {
        out.line = Some(pick);
        gutter_active = true;
    } else if let Some(line) = continue_gutter_drag(
        ui,
        c,
        block_rect,
        &layout,
        pairs.len(),
        seg_edges,
        pick_line_at_row,
    ) {
        gutter_active = true;
        out.line = line;
    }

    let any_sel = left_out.sel_active || right_out.sel_active;
    out.clicked = !gutter_active
        && out.line.is_none()
        && !any_sel
        && (left_out.code_resp.clicked() || right_out.code_resp.clicked());
    out
}

/// The divider between a split view's sides, `left_w` into `block_rect`: dragged to
/// resize the sides and double-clicked to reset them. Whether the pointer is on it,
/// and the new split ratio when it changed. Inactive while line numbers are dragged.
fn split_divider(
    ui: &mut egui::Ui,
    c: &HunkCtx,
    block_rect: Rect,
    left_w: f32,
    view_w: f32,
    salt: (usize, usize, Option<diff::Pair>),
) -> (bool, Option<f32>) {
    let pal = c.pal;
    let mid = block_rect.left() + left_w;
    let rect = Rect::from_x_y_ranges(
        (mid - DIVIDER_GRAB_HALF)..=(mid + DIVIDER_GRAB_HALF),
        block_rect.y_range(),
    );
    let id = ui.make_persistent_id(("split_divider", salt));
    let resp = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_text("Drag to resize · Double-click to reset");
    let gutter_dragging = get_gutter_drag(ui.ctx()).is_some();
    let active = !gutter_dragging && (resp.hovered() || resp.dragged());
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let ratio = if gutter_dragging {
        None
    } else if resp.double_clicked() {
        Some(SPLIT_RATIO_DEFAULT)
    } else if resp.dragged() {
        resp.interact_pointer_pos().map(|pos| {
            ((pos.x - block_rect.left()) / view_w).clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX)
        })
    } else {
        None
    };
    let stroke = if !gutter_dragging && resp.dragged() {
        Stroke::new(2.0, pal.blue)
    } else if !gutter_dragging && resp.hovered() {
        Stroke::new(2.0, pal.muted)
    } else {
        Stroke::new(1.0, pal.border)
    };
    ui.painter().vline(mid, block_rect.y_range(), stroke);
    (active, ratio)
}

/// Handle mouse drag, double-click, triple-click, and `Ctrl+C` copy on a code pane.
/// Returns `true` when this interaction was consumed by a non-empty text selection.
fn handle_code_selection(
    ui: &egui::Ui,
    resp: &egui::Response,
    b: &CodeBlock,
    area: CodeArea,
    row_count: usize,
    row_line: impl Fn(usize) -> Option<usize>,
    in_code: impl Fn(egui::Pos2) -> bool,
) -> bool {
    let CodeBlock {
        lines,
        c,
        cache,
        layout,
        id: block_id,
        pane,
        wrap_w,
    } = *b;
    let CodeArea { rect, text_left } = area;
    let ctx = ui.ctx();
    let hit = |pos: egui::Pos2| -> (usize, usize) {
        let row = layout.row_at_y(pos.y - rect.top(), row_count);
        let Some(li) = row_line(row) else {
            return (row, 0);
        };
        let galley = shape_line(ui.painter(), &lines[li], c, cache, wrap_w);
        let top = rect.top() + layout.row_top(row);
        let rel = pos - pos2(text_left, first_line_code_y(top, c));
        (row, galley.cursor_from_pos(rel).index.into())
    };

    let mut consumed = false;
    if resp.triple_clicked()
        && let Some(pos) = resp.interact_pointer_pos().filter(|&p| in_code(p))
    {
        let row = layout.row_at_y(pos.y - rect.top(), row_count);
        if let Some(li) = row_line(row) {
            let galley = shape_line(ui.painter(), &lines[li], c, cache, wrap_w);
            let len = galley.text().chars().count();
            set_code_sel(
                ctx,
                Some(CodeSelection {
                    block_id,
                    pane,
                    anchor: (row, 0),
                    head: (row, len),
                }),
            );
            consumed = true;
        }
    } else if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos().filter(|&p| in_code(p))
    {
        let (row, ch) = hit(pos);
        if let Some(li) = row_line(row) {
            let galley = shape_line(ui.painter(), &lines[li], c, cache, wrap_w);
            let (a, b) = word_bounds(galley.text(), ch);
            set_code_sel(
                ctx,
                Some(CodeSelection {
                    block_id,
                    pane,
                    anchor: (row, a),
                    head: (row, b),
                }),
            );
            let word: String = galley.text().chars().skip(a).take(b - a).collect();
            if crate::nav::is_ident(&word) {
                push_code_nav(ctx, CodeNavAction::HighlightIdent(c.id_salt.0, Some(word)));
            }
            consumed = true;
        }
    } else if resp.drag_started_by(PointerButton::Primary)
        && let Some(pos) = resp.interact_pointer_pos().filter(|&p| in_code(p))
    {
        let pt = hit(pos);
        set_code_sel(
            ctx,
            Some(CodeSelection {
                block_id,
                pane,
                anchor: pt,
                head: pt,
            }),
        );
        consumed = true;
    } else if resp.dragged_by(PointerButton::Primary)
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(mut sel) = get_code_sel(ctx)
        && sel.block_id == block_id
        && sel.pane == pane
    {
        sel.head = hit(pos);
        set_code_sel(ctx, Some(sel));
        consumed = true;
    } else if resp.drag_stopped_by(PointerButton::Primary)
        && let Some(sel) = get_code_sel(ctx)
        && sel.block_id == block_id
        && sel.pane == pane
        && !sel.is_empty()
    {
        let ((r0, _), (r1, _)) = sel.ordered();
        if r0 == r1 {
            let text = extract_selected_text(lines, row_count, &row_line, sel, |l| {
                shape_line(ui.painter(), l, c, cache, wrap_w)
                    .text()
                    .to_owned()
            });
            let trimmed = text.trim();
            if crate::nav::is_ident(trimmed) {
                push_code_nav(
                    ctx,
                    CodeNavAction::HighlightIdent(c.id_salt.0, Some(trimmed.to_owned())),
                );
            }
        }
    } else if resp.clicked() {
        if get_code_sel(ctx).is_some() {
            set_code_sel(ctx, None);
        }
        if let Some(pos) = resp.interact_pointer_pos().filter(|&p| in_code(p)) {
            let (row, ch) = hit(pos);
            if let Some(li) = row_line(row) {
                let galley = shape_line(ui.painter(), &lines[li], c, cache, wrap_w);
                let ident = crate::nav::ident_at_char(galley.text(), ch);
                let cmd_held = ui.input(|i| i.modifiers.command);
                if cmd_held && let Some(sym) = ident {
                    push_code_nav(ctx, CodeNavAction::PeekDef(sym));
                    consumed = true;
                } else {
                    push_code_nav(ctx, CodeNavAction::HighlightIdent(c.id_salt.0, ident));
                }
            }
        }
    }

    // Record right-click target for the context menu, replacing the last one even when
    // this click missed the code, so the menu never offers a stale identifier or line.
    let target_id = context_target_id(block_id, pane);
    if resp.secondary_clicked() {
        let (line, ident) = match resp
            .interact_pointer_pos()
            .filter(|&p| in_code(p))
            .map(hit)
            .and_then(|(row, ch)| Some((row_line(row)?, ch)))
        {
            Some((li, ch)) => {
                let galley = shape_line(ui.painter(), &lines[li], c, cache, wrap_w);
                (
                    crate::nav::working_line(lines, li),
                    crate::nav::ident_at_char(galley.text(), ch),
                )
            }
            None => (None, None),
        };
        ctx.data_mut(|d| {
            if ident.is_some() || line.is_some() {
                d.insert_temp(
                    target_id,
                    ContextTarget {
                        fi: c.id_salt.0,
                        line,
                        ident,
                    },
                );
            } else {
                d.remove::<ContextTarget>(target_id);
            }
        });
    }

    if ctx
        .data(|d| d.get_temp::<ContextTarget>(target_id))
        .is_some_and(|t| t.ident.is_some() || t.line.is_some())
    {
        code_context_menu(resp, target_id);
    }
    copy_selection(ui, b, row_count, &row_line);
    consumed
}

/// The right-click menu on code, for the identifier and line under the pointer that
/// the click recorded under `target_id`.
fn code_context_menu(resp: &egui::Response, target_id: egui::Id) {
    let ctx = &resp.ctx;
    resp.context_menu(|ui| {
        let Some(t) = ctx.data(|d| d.get_temp::<ContextTarget>(target_id)) else {
            return;
        };
        if let Some(sym) = t.ident {
            if ui
                .button(match keys::key(Command::PeekSymbol) {
                    Some(k) => format!("Peek Definition `{sym}`  (Ctrl+Click / {k})"),
                    None => format!("Peek Definition `{sym}`  (Ctrl+Click)"),
                })
                .clicked()
            {
                push_code_nav(ctx, CodeNavAction::PeekDef(sym.clone()));
                ui.close();
            }
            if ui.button(format!("Find References `{sym}`")).clicked() {
                push_code_nav(ctx, CodeNavAction::PeekRefs(sym.clone()));
                ui.close();
            }
            if ui.button(format!("Highlight `{sym}` in file")).clicked() {
                push_code_nav(ctx, CodeNavAction::HighlightIdent(t.fi, Some(sym)));
                ui.close();
            }
            ui.separator();
        }
        if let Some(lno) = t.line
            && ui
                .button(keys::with_key(
                    &format!("Open in external editor (:{lno})"),
                    Command::OpenEditor,
                ))
                .clicked()
        {
            push_code_nav(ctx, CodeNavAction::OpenEditor(t.fi, lno));
            ui.close();
        }
    });
}

/// Copy this pane's text selection on Ctrl+C / Cmd+C, outside a text box.
fn copy_selection(
    ui: &egui::Ui,
    b: &CodeBlock,
    row_count: usize,
    row_line: &impl Fn(usize) -> Option<usize>,
) {
    let ctx = ui.ctx();
    if ctx.text_edit_focused()
        || !ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
    {
        return;
    }
    let Some(sel) = b.active_selection(ctx) else {
        return;
    };
    let text = extract_selected_text(b.lines, row_count, row_line, sel, |l| {
        shape_line(ui.painter(), l, b.c, b.cache, b.wrap_w)
            .text()
            .to_owned()
    });
    if !text.is_empty() {
        ctx.copy_text(text);
    }
}

/// Softly highlight every whole-word occurrence of `ident` in `galley`.
fn paint_ident_occurrences(
    p: &egui::Painter,
    text_origin: egui::Pos2,
    galley: &egui::Galley,
    ident: &str,
    pal: &Palette,
) {
    if ident.is_empty() {
        return;
    }
    let text = galley.text();
    let byte_ranges = crate::nav::find_occurrences(text, ident);
    if byte_ranges.is_empty() {
        return;
    }
    let fill = if pal.is_light {
        Color32::from_rgba_unmultiplied(0x25, 0x63, 0xeb, 28)
    } else {
        Color32::from_rgba_unmultiplied(0x60, 0xa5, 0xfa, 34)
    };
    let border = Stroke::new(
        1.0,
        if pal.is_light {
            Color32::from_rgba_unmultiplied(0x25, 0x63, 0xeb, 85)
        } else {
            Color32::from_rgba_unmultiplied(0x60, 0xa5, 0xfa, 90)
        },
    );
    for br in byte_ranges {
        let c0 = text[..br.start].chars().count();
        let c1 = c0 + text[br].chars().count();
        for hl in galley_range_rects(text_origin, galley, c0, c1) {
            p.rect(hl, 2.0, fill, border, egui::StrokeKind::Inside);
        }
    }
}

/// Visual highlight rectangles for character range `c0..c1` across all rows of a
/// (possibly soft-wrapped) galley. Uses `placed.rect().left()` at row starts and
/// `prefer_next_row: true` so soft-wrapped continuation rows never anchor at the
/// previous row's right edge.
fn galley_range_rects(
    text_origin: egui::Pos2,
    galley: &egui::Galley,
    c0: usize,
    c1: usize,
) -> Vec<Rect> {
    let mut rects = Vec::new();
    let mut row_start = 0usize;
    for placed in &galley.rows {
        let row_end = row_start + placed.row.glyphs.len();
        let s0 = c0.max(row_start);
        let s1 = c1.min(row_end);
        if s0 < s1 {
            let x0 = if s0 == row_start {
                placed.rect().left()
            } else {
                let mut cur = CCursor::new(s0);
                cur.prefer_next_row = true;
                galley.pos_from_cursor(cur).left()
            };
            let x1 = if s1 == row_end {
                placed.rect().right()
            } else {
                let mut cur = CCursor::new(s1);
                cur.prefer_next_row = true;
                galley.pos_from_cursor(cur).left()
            };
            rects.push(Rect::from_min_max(
                text_origin + vec2(x0, placed.rect().top()),
                text_origin + vec2(x1, placed.rect().bottom()),
            ));
        }
        row_start = row_end;
    }
    rects
}

/// Map raw line character ranges (from [`crate::search::CompiledSearch`]) to
/// tab-expanded galley character indices (`'\t'` expands to 4 spaces in [`shape_line`]).
fn search_ranges_in_galley(
    raw_text: &str,
    search: &crate::search::CompiledSearch,
) -> Vec<(usize, usize)> {
    let raw_ranges = search.find_char_ranges(raw_text);
    if raw_ranges.is_empty() || !raw_text.as_bytes().contains(&b'\t') {
        return raw_ranges;
    }
    let mut map = Vec::with_capacity(raw_text.chars().count() + 1);
    let mut exp = 0usize;
    map.push(0);
    for ch in raw_text.chars() {
        exp += if ch == '\t' { 4 } else { 1 };
        map.push(exp);
    }
    raw_ranges
        .into_iter()
        .map(|(c0, c1)| {
            (
                map.get(c0).copied().unwrap_or(exp),
                map.get(c1).copied().unwrap_or(exp),
            )
        })
        .collect()
}

/// Paint amber highlights over every match of `search` in `galley`, the `current`th
/// one stronger and outlined.
fn paint_search_matches(
    p: &egui::Painter,
    text_origin: egui::Pos2,
    galley: &egui::Galley,
    raw_text: &str,
    search: &crate::search::CompiledSearch,
    current: Option<usize>,
    pal: &Palette,
) {
    for (i, (c0, c1)) in search_ranges_in_galley(raw_text, search)
        .into_iter()
        .enumerate()
    {
        let is_current = current == Some(i);
        let fill = match (is_current, pal.is_light) {
            (true, true) => Color32::from_rgba_unmultiplied(0xd9, 0x77, 0x06, 95),
            (true, false) => Color32::from_rgba_unmultiplied(0xe2, 0xb3, 0x54, 115),
            (false, true) => Color32::from_rgba_unmultiplied(0xd9, 0x77, 0x06, 45),
            (false, false) => Color32::from_rgba_unmultiplied(0xe2, 0xb3, 0x54, 52),
        };
        let border = if is_current {
            Stroke::new(1.0, pal.amber)
        } else {
            Stroke::NONE
        };
        for hl in galley_range_rects(text_origin, galley, c0, c1) {
            p.rect(hl, 2.0, fill, border, egui::StrokeKind::Inside);
        }
    }
}

/// Non-overlapping case-insensitive character index ranges of `query` in `haystack`.
#[cfg(test)]
pub(super) fn find_char_matches(haystack: &str, query: &str) -> Vec<(usize, usize)> {
    let Ok(Some(re)) =
        crate::search::CompiledSearch::compile(query, crate::search::SearchOpts::default())
    else {
        return Vec::new();
    };
    re.find_char_ranges(haystack)
}

/// Paint the selection highlight for one row's galley (handling both single-line
/// and soft-wrapped multi-line galleys).
fn paint_row_selection(
    p: &egui::Painter,
    text_origin: egui::Pos2,
    galley: &egui::Galley,
    row: usize,
    sel: CodeSelection,
    pal: &Palette,
) {
    let (start, end) = sel.ordered();
    if row < start.0 || row > end.0 {
        return;
    }
    let total_chars = galley.text().chars().count();
    let c0 = if row == start.0 {
        start.1.min(total_chars)
    } else {
        0
    };
    let c1 = if row == end.0 {
        end.1.min(total_chars)
    } else {
        total_chars
    };
    if c0 >= c1 {
        return;
    }
    let sel_col = if pal.is_light {
        Color32::from_rgba_unmultiplied(0x1d, 0x4e, 0xd8, 55)
    } else {
        Color32::from_rgba_unmultiplied(0x6c, 0xb4, 0xf5, 72)
    };
    for hl in galley_range_rects(text_origin, galley, c0, c1) {
        p.rect_filled(hl, 2.0, sel_col);
    }
}

/// Extract selected text across `start..=end` rows of one pane.
fn extract_selected_text(
    lines: &[DLine],
    row_count: usize,
    row_line: &impl Fn(usize) -> Option<usize>,
    sel: CodeSelection,
    mut line_text: impl FnMut(&DLine) -> String,
) -> String {
    let (start, end) = sel.ordered();
    let last_row = end.0.min(row_count.saturating_sub(1));
    let mut out = Vec::new();
    for r in start.0..=last_row {
        let Some(li) = row_line(r) else {
            continue;
        };
        let text = line_text(&lines[li]);
        let chars: Vec<char> = text.chars().collect();
        let c0 = if r == start.0 {
            start.1.min(chars.len())
        } else {
            0
        };
        let c1 = if r == end.0 {
            end.1.min(chars.len())
        } else {
            chars.len()
        };
        if c0 <= c1 {
            out.push(chars[c0..c1].iter().collect::<String>());
        }
    }
    out.join("\n")
}

/// Start and end character indices of the word/token containing `char_idx`.
fn word_bounds(text: &str, char_idx: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let i = char_idx.min(chars.len() - 1);
    let class = |c: char| -> u8 {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let k = class(chars[i]);
    let mut start = i;
    while start > 0 && class(chars[start - 1]) == k {
        start -= 1;
    }
    let mut end = i + 1;
    while end < chars.len() && class(chars[end]) == k {
        end += 1;
    }
    (start, end)
}

/// Gutter background, code background and line-number color for a row.
fn row_colors(k: Kind, gap: bool, pal: &Palette) -> (Color32, Option<Color32>, Color32) {
    if gap {
        return (pal.gap, Some(pal.gap), pal.faint);
    }
    match k {
        Kind::Ctx => (pal.gutter, None, pal.faint),
        Kind::Add => (
            pal.add_gutter,
            Some(pal.add_bg),
            tint(pal.add_gutter, pal.green, 0.58),
        ),
        Kind::Del => (
            pal.del_gutter,
            Some(pal.del_bg),
            tint(pal.del_gutter, pal.red, 0.58),
        ),
    }
}

/// Subtle shading over a picked line, and the line cursor's bar at its left edge.
fn paint_pick(p: &egui::Painter, row: Rect, picked: bool, cursor: bool, pal: &Palette) {
    if picked {
        let tint_col = if pal.is_light {
            Color32::from_rgba_unmultiplied(0x1d, 0x4e, 0xd8, 22)
        } else {
            Color32::from_rgba_unmultiplied(0x6c, 0xb4, 0xf5, 28)
        };
        p.rect_filled(row, 0, tint_col);
    }
    if cursor {
        p.rect_filled(
            Rect::from_min_size(row.min, vec2(3.0, row.height())),
            0,
            pal.blue,
        );
    }
}

/// How a highlighted span is drawn.
fn span_format(sp: &Span, font: &FontId, background: Color32) -> TextFormat {
    let color = Color32::from_rgb(sp.rgb[0], sp.rgb[1], sp.rgb[2]);
    TextFormat {
        font_id: font.clone(),
        color,
        background,
        italics: sp.italic,
        underline: if sp.underline {
            Stroke::new(1.0, color)
        } else {
            Stroke::NONE
        },
        ..Default::default()
    }
}

/// Shape (or fetch from cache) the syntax-highlighted `Galley` for `l`, optionally
/// soft-wrapped to `wrap_w` logical pixels.
fn shape_line(
    painter: &egui::Painter,
    l: &DLine,
    c: &HunkCtx,
    cache: &GalleyCache,
    wrap_w: Option<f32>,
) -> Arc<egui::Galley> {
    let pal = c.pal;
    let wrap_px = wrap_w.map_or(0, |w| w.max(1.0).round() as u32);
    let key = GalleyKey {
        line_ptr: std::ptr::from_ref(l) as usize,
        content_hash: line_content_hash(l),
        kind: l.kind as u8,
        has_hl: c.hl.is_some(),
        theme_tag: pal.canvas.r(),
        font_bits: c.mono.size.to_bits(),
        wrap_px,
    };
    if let Ok(mut map) = cache.0.lock()
        && let Some(galley) = map.get(&key)
    {
        return galley.clone();
    }
    let spans = c.hl.and_then(|hl| match l.kind {
        Kind::Del => hl.old.get(l.old_no? - 1),
        _ => hl.new.get(l.new_no? - 1),
    });
    let [r, g, b, _] = pal.text.to_array();
    let plain;
    let segs: Vec<(&str, &Span)> = match spans {
        Some(spans) if !spans.is_empty() => spans.iter().map(|s| (s.text.as_str(), s)).collect(),
        _ => {
            plain = Span {
                rgb: [r, g, b],
                italic: false,
                underline: false,
                text: String::new(),
            };
            vec![(l.text.as_str(), &plain)]
        }
    };
    let emph = match l.kind {
        Kind::Add => pal.add_emph,
        _ => pal.del_emph,
    };
    let mut job = LayoutJob::default();
    if wrap_px > 0 {
        job.wrap.max_width = wrap_px as f32;
    }
    for (text, sp, inside) in diff::cut_emph(segs, &l.emph) {
        let bg = if inside { emph } else { Color32::TRANSPARENT };
        let expanded: Cow<'_, str> = if text.as_bytes().contains(&b'\t') {
            Cow::Owned(text.replace('\t', "    "))
        } else {
            Cow::Borrowed(text)
        };
        job.append(&expanded, 0.0, span_format(sp, c.mono, bg));
    }
    let galley = painter.layout_job(job);
    if let Ok(mut map) = cache.0.lock() {
        map.put(key, galley.clone());
    }
    galley
}

/// Paint the +/- sign at `at` and the shaped code galley `code_dx` further right.
fn paint_sign_and_galley(
    painter: &egui::Painter,
    at: egui::Pos2,
    code_dx: f32,
    kind: Kind,
    galley: Arc<egui::Galley>,
    c: &HunkCtx,
) {
    let pal = c.pal;
    let (sign, sign_col) = match kind {
        Kind::Ctx => (" ", pal.muted),
        Kind::Add => ("+", pal.green),
        Kind::Del => ("−", pal.red),
    };
    painter.text(at, egui::Align2::LEFT_TOP, sign, c.mono.clone(), sign_col);
    painter.galley(at + vec2(code_dx, 0.0), galley, pal.text);
}

#[cfg(test)]
mod tests {
    use super::{
        CodeSelection, RowLayout, SPLIT_RATIO_DEFAULT, SPLIT_RATIO_MAX, SPLIT_RATIO_MIN,
        extract_selected_text, split_code_width, split_widest, split_widths, word_bounds,
    };
    use crate::diff::{DLine, Kind};
    use eframe::egui;

    #[test]
    fn split_widths_centers_at_default_ratio() {
        assert_eq!(
            split_widths(1000.0, 40.0, SPLIT_RATIO_DEFAULT),
            (500.0, 500.0)
        );
    }

    #[test]
    fn split_widths_partitions_view_across_ratios() {
        assert_eq!(split_widths(1000.0, 40.0, 0.5), (500.0, 500.0));
        assert_eq!(split_widths(1000.0, 40.0, 0.25), (250.0, 750.0));
        assert_eq!(split_widths(1000.0, 40.0, 0.8), (800.0, 200.0));
    }

    #[test]
    fn split_widths_clamps_ratio_and_keeps_gutters_visible() {
        let (left_lo, right_lo) = split_widths(1000.0, 40.0, 0.0);
        assert_eq!(left_lo, (1000.0 * SPLIT_RATIO_MIN).round());
        assert_eq!(right_lo, 1000.0 - left_lo);

        let (left_hi, right_hi) = split_widths(1000.0, 40.0, 1.0);
        assert_eq!(left_hi, (1000.0 * SPLIT_RATIO_MAX).round());
        assert_eq!(right_hi, 1000.0 - left_hi);

        let (left_narrow, right_narrow) = split_widths(100.0, 40.0, 0.0);
        assert!(left_narrow >= 45.0);
        assert_eq!(left_narrow + right_narrow, 100.0);
    }

    #[test]
    fn split_code_width_grows_only_when_line_exceeds_viewport() {
        let fits = split_code_width(20.0, 8.0, 400.0);
        assert_eq!(fits, 400.0);

        let overflows = split_code_width(120.0, 8.0, 400.0);
        assert!(overflows > 960.0);
    }

    #[test]
    fn split_widest_measures_each_side_independently() {
        let ctx = egui::Context::default();
        let lines = vec![
            DLine::new(Kind::Ctx, Some(1), Some(1), "short".into()),
            DLine::new(Kind::Del, Some(2), None, "x".repeat(120)),
            DLine::new(Kind::Add, None, Some(2), "y".repeat(30)),
        ];
        assert_eq!(split_widest(&ctx, &lines, (0, 0)), (120.0, 30.0));
    }

    #[test]
    fn variable_row_layout_maps_y_and_visible_range() {
        let layout = RowLayout::Variable(std::sync::Arc::new(vec![0.0, 20.0, 60.0, 80.0]));
        assert_eq!(layout.total_h(3), 80.0);
        assert_eq!(layout.row_at_y(0.0, 3), 0);
        assert_eq!(layout.row_at_y(19.9, 3), 0);
        assert_eq!(layout.row_at_y(20.0, 3), 1);
        assert_eq!(layout.row_at_y(59.9, 3), 1);
        assert_eq!(layout.row_at_y(75.0, 3), 2);
        assert_eq!(layout.visible_range(25.0, 65.0, 3), (1, 3));
    }

    #[test]
    fn word_bounds_selects_identifiers_and_punctuation() {
        assert_eq!(word_bounds("let foo_bar = 1;", 6), (4, 11));
        assert_eq!(word_bounds("let foo_bar = 1;", 12), (12, 13));
        assert_eq!(word_bounds("", 0), (0, 0));
    }

    #[test]
    fn extract_selected_text_skips_empty_split_rows_and_slices_edges() {
        let lines = vec![
            DLine::new(Kind::Ctx, Some(1), Some(1), "alpha beta".into()),
            DLine::new(Kind::Add, None, Some(2), "gamma delta".into()),
        ];
        let pairs = [(Some(0), Some(0)), (None, Some(1))];
        let sel = CodeSelection {
            block_id: egui::Id::unique("t"),
            pane: 2,
            anchor: (0, 6),
            head: (1, 5),
        };
        let got = extract_selected_text(&lines, pairs.len(), &|r| pairs[r].1, sel, |l| {
            l.text.clone()
        });
        assert_eq!(got, "beta\ngamma");
    }

    #[test]
    fn find_char_matches_is_case_insensitive_and_non_overlapping() {
        assert_eq!(
            super::find_char_matches("Foo bar FOO", "foo"),
            [(0, 3), (8, 11)]
        );
        assert_eq!(super::find_char_matches("aaaa", "aa"), [(0, 2), (2, 4)]);
        assert!(super::find_char_matches("hello", "").is_empty());
    }

    #[test]
    fn drag_row_in_segment_maps_inside_and_clamps_hunk_edges() {
        let layout = RowLayout::Uniform(20.0);
        // Single segment (first and last): clamps above top and below bottom.
        assert_eq!(
            super::drag_row_in_segment(50.0, 100.0, 160.0, &layout, 3, (true, true)),
            Some(0)
        );
        assert_eq!(
            super::drag_row_in_segment(125.0, 100.0, 160.0, &layout, 3, (true, true)),
            Some(1)
        );
        assert_eq!(
            super::drag_row_in_segment(200.0, 100.0, 160.0, &layout, 3, (true, true)),
            Some(2)
        );

        // First of multiple segments: clamps above top, ignores below bottom.
        assert_eq!(
            super::drag_row_in_segment(50.0, 100.0, 160.0, &layout, 3, (true, false)),
            Some(0)
        );
        assert_eq!(
            super::drag_row_in_segment(200.0, 100.0, 160.0, &layout, 3, (true, false)),
            None
        );

        // Last of multiple segments: ignores above top, clamps below bottom.
        assert_eq!(
            super::drag_row_in_segment(50.0, 200.0, 260.0, &layout, 3, (false, true)),
            None
        );
        assert_eq!(
            super::drag_row_in_segment(300.0, 200.0, 260.0, &layout, 3, (false, true)),
            Some(2)
        );
    }

    #[test]
    fn collect_row_marks_merges_runs_and_skips_context() {
        let lines = vec![
            DLine::new(Kind::Ctx, Some(1), Some(1), "ctx".into()),
            DLine::new(Kind::Del, Some(2), None, "old1".into()),
            DLine::new(Kind::Del, Some(3), None, "old2".into()),
            DLine::new(Kind::Add, None, Some(2), "new1".into()),
            DLine::new(Kind::Ctx, Some(4), Some(3), "ctx2".into()),
        ];
        let layout = RowLayout::Uniform(20.0);

        // Unified: rows 1..3 are Del (y = 120..160), row 3 is Add (y = 160..180),
        // context rows 0 and 4 emit nothing; line 3 has a search match -> Accent.
        let unified_rows: Vec<_> = (0..lines.len()).map(|i| (Some(i), Some(i))).collect();
        let marks = super::collect_row_marks(
            100.0,
            &lines,
            &unified_rows,
            &layout,
            false,
            &[false; 5],
            &[3],
        );
        assert_eq!(
            marks,
            vec![
                super::RulerMark {
                    y0: 120.0,
                    y1: 160.0,
                    kind: super::MarkKind::Del,
                },
                super::RulerMark {
                    y0: 160.0,
                    y1: 180.0,
                    kind: super::MarkKind::Add,
                },
                super::RulerMark {
                    y0: 160.0,
                    y1: 180.0,
                    kind: super::MarkKind::Accent,
                },
            ]
        );

        // Split: row 0 = ctx, row 1 = (Del 1, Add 3), row 2 = (Del 2, None), row 3 = ctx.
        // Del spans rows 1..3 (120..160), Add spans row 1..2 (120..140).
        let split_rows = vec![
            (Some(0), Some(0)),
            (Some(1), Some(3)),
            (Some(2), None),
            (Some(4), Some(4)),
        ];
        let marks =
            super::collect_row_marks(100.0, &lines, &split_rows, &layout, true, &[false; 5], &[]);
        assert_eq!(
            marks,
            vec![
                super::RulerMark {
                    y0: 120.0,
                    y1: 140.0,
                    kind: super::MarkKind::Add,
                },
                super::RulerMark {
                    y0: 120.0,
                    y1: 160.0,
                    kind: super::MarkKind::Del,
                },
            ]
        );
    }

    #[test]
    fn synced_hscroll_narrow_sibling_clamping_does_not_overwrite_shared() {
        let mut state = super::SharedHScroll {
            offset: 100.0,
            cmd_frame: 1,
            cmd_base: 100.0,
            cmd_left_seen: false,
        };
        // Shared jumped to 300, narrow sibling clamped to max_scroll = 100 (from prev = 0).
        assert!(!super::update_shared_hscroll(
            &mut state, 100.0, 0.0, 100.0, None
        ));
        // User scrolls narrow sibling left to 40 -> updates shared offset.
        assert!(super::update_shared_hscroll(
            &mut state, 40.0, 100.0, 100.0, None
        ));
        assert_eq!(state.offset, 40.0);
        // Explicit keyboard Delta(+64) moving to 104 -> updates shared offset.
        assert!(super::update_shared_hscroll(
            &mut state,
            104.0,
            40.0,
            40.0,
            Some(super::HScrollCmd::Delta(64.0)),
        ));
        assert_eq!(state.offset, 104.0);
    }

    #[test]
    fn synced_hscroll_left_move_is_not_held_by_an_offscreen_wider_hunk() {
        // A wide hunk, now off screen, left the shared offset at 500; the visible
        // panes can scroll to 300 at most.
        let mut state = super::SharedHScroll {
            offset: 500.0,
            cmd_frame: 1,
            cmd_base: 500.0,
            cmd_left_seen: false,
        };
        let left = Some(super::HScrollCmd::Delta(-40.0));
        // Both visible panes clamp the target of 460 to 300.
        super::update_shared_hscroll(&mut state, 300.0, 300.0, 300.0, left);
        super::update_shared_hscroll(&mut state, 300.0, 300.0, 300.0, left);
        assert_eq!(
            state.offset, 300.0,
            "the next `h` must start from what is shown"
        );

        // Next press moves both panes on to 260 instead of stalling at 300.
        state.cmd_base = state.offset;
        state.cmd_left_seen = false;
        super::update_shared_hscroll(&mut state, 260.0, 300.0, 300.0, left);
        super::update_shared_hscroll(&mut state, 260.0, 300.0, 300.0, left);
        assert_eq!(state.offset, 260.0);
    }

    fn run_frame(ctx: &egui::Context, input: egui::RawInput, f: impl FnMut(&mut egui::Ui)) {
        ctx.run_ui(input, f).textures_delta.clear();
    }

    #[test]
    fn galley_range_rects_anchors_wrapped_continuation_rows_at_left_edge() {
        let ctx = egui::Context::default();
        run_frame(&ctx, egui::RawInput::default(), |ui| {
            let text = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
            let mut job = egui::text::LayoutJob::simple(
                text.to_owned(),
                egui::FontId::monospace(12.0),
                egui::Color32::WHITE,
                80.0,
            );
            job.wrap.break_anywhere = true;
            let galley = ui.painter().layout_job(job);
            assert!(
                galley.rows.len() >= 2,
                "expected soft-wrapped galley with >=2 rows"
            );
            let origin = egui::pos2(10.0, 20.0);
            let rects = super::galley_range_rects(origin, &galley, 0, text.len());
            assert_eq!(rects.len(), galley.rows.len());
            for (idx, r) in rects.iter().enumerate() {
                assert!(
                    r.width() > 0.0,
                    "row {idx} rect must have positive width, got {r:?}"
                );
                assert!(
                    (r.left() - origin.x).abs() < 1.0,
                    "row {idx} rect should start at text_origin.x, got {r:?}"
                );
            }
        });
    }

    #[test]
    fn split_widest_and_galley_key_invalidate_on_cache_clear_and_content_change() {
        let ctx = egui::Context::default();
        let l1 = DLine::new(Kind::Ctx, Some(1), Some(1), "short".into());
        let l2 = DLine::new(Kind::Ctx, Some(1), Some(1), "much_longer_line_here".into());
        assert_ne!(super::line_content_hash(&l1), super::line_content_hash(&l2));

        let mut lines = vec![l1];
        let (w_left, _) = super::split_widest(&ctx, &lines, (0, 0));
        assert_eq!(w_left, 5.0);

        // Mutating in place at the exact same pointer & length without cache clear would hit old entry,
        // so clearing the galley cache bumps cache_gen and forces recomputation.
        lines[0].text = "much_longer_line_here".into();
        super::clear_galley_cache(&ctx);
        let (w_left2, _) = super::split_widest(&ctx, &lines, (0, 0));
        assert_eq!(w_left2, 21.0);
    }

    #[test]
    fn gutter_click_and_shift_click_select_lines_in_unified_and_split() {
        use super::super::hunk::HunkCtx;
        use super::super::theme::Palette;

        let lines = vec![
            DLine::new(Kind::Ctx, Some(1), Some(1), "let a = 1;".into()),
            DLine::new(Kind::Add, None, Some(2), "let b = 2;".into()),
        ];
        let unified_rows = vec![(Some(0), Some(0)), (None, Some(1))];
        let pairs = vec![(Some(0), Some(0)), (None, Some(1))];
        let commented = vec![false, false];
        let mono = egui::FontId::monospace(12.0);
        let reasons: Vec<String> = Vec::new();

        // Unified: click on row 1's gutter (x near left edge, y on second row).
        let ctx = egui::Context::default();
        let make_ctx = |split: bool| HunkCtx {
            pal: &Palette::GRAPHITE,
            hl: None,
            selected: true,
            row_h: 20.0,
            char_w: 7.0,
            digits: 3,
            widest: 20.0,
            content_w: 600.0,
            mono: &mono,
            label: None,
            file_reason: false,
            focus_note: false,
            split,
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
            suggest_label: None,
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };
        let mut gutter_pos = egui::pos2(20.0, 25.0);
        // Frame 1: lay out and record row 1 gutter position.
        run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let top = ui.cursor().min;
                gutter_pos = egui::pos2(top.x + 16.0, top.y + 30.0);
                let _ = super::diff_lines(
                    ui,
                    &lines,
                    &unified_rows,
                    &make_ctx(false),
                    &commented,
                    (true, true),
                );
            });
        });
        // Frame 2: pointer down on gutter with Shift held.
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(gutter_pos));
        raw.events.push(egui::Event::PointerButton {
            pos: gutter_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::SHIFT,
        });
        run_frame(&ctx, raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::diff_lines(
                    ui,
                    &lines,
                    &unified_rows,
                    &make_ctx(false),
                    &commented,
                    (true, true),
                );
            });
        });
        // Frame 3: pointer up at the exact same position (plain Shift+click, no drag).
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerButton {
            pos: gutter_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::SHIFT,
        });
        let mut unified_out = None;
        run_frame(&ctx, raw, |ui| {
            ui.ctx().input_mut(|i| i.modifiers.shift = true);
            egui::CentralPanel::default().show(ui, |ui| {
                unified_out = super::diff_lines(
                    ui,
                    &lines,
                    &unified_rows,
                    &make_ctx(false),
                    &commented,
                    (true, true),
                )
                .line;
            });
        });
        assert_eq!(unified_out, Some((1, true)));

        // Split: plain click on left gutter of row 0.
        let ctx_split = egui::Context::default();
        let mut split_gutter_pos = egui::pos2(20.0, 10.0);
        run_frame(&ctx_split, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let top = ui.cursor().min;
                split_gutter_pos = egui::pos2(top.x + 12.0, top.y + 10.0);
                let _ = super::split_lines(
                    ui,
                    &lines,
                    &pairs,
                    &make_ctx(true),
                    &commented,
                    (true, true),
                );
            });
        });
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(split_gutter_pos));
        raw.events.push(egui::Event::PointerButton {
            pos: split_gutter_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        run_frame(&ctx_split, raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::split_lines(
                    ui,
                    &lines,
                    &pairs,
                    &make_ctx(true),
                    &commented,
                    (true, true),
                );
            });
        });
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerButton {
            pos: split_gutter_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut split_out = None;
        run_frame(&ctx_split, raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                split_out = super::split_lines(
                    ui,
                    &lines,
                    &pairs,
                    &make_ctx(true),
                    &commented,
                    (true, true),
                )
                .line;
            });
        });
        assert_eq!(split_out, Some((0, false)));
    }

    #[test]
    fn synced_hscroll_does_not_snap_wider_pane_back_to_narrower_max_scroll() {
        let ctx = egui::Context::default();
        let pal = crate::ui::gui::theme::Palette::GRAPHITE;
        let mut c = super::HunkCtx {
            pal: &pal,
            hl: None,
            selected: true,
            row_h: 20.0,
            char_w: 8.0,
            digits: 3,
            widest: 100.0,
            content_w: 600.0,
            mono: &egui::FontId::monospace(13.0),
            label: None,
            file_reason: false,
            focus_note: false,
            split: true,
            split_ratio: 0.5,
            wrap: false,
            sync_scroll: true,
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
            collapsed: false,
            mechanical_banner: None,
            can_split: false,
            suggest_label: None,
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };

        let seg_wide = egui::Id::unique("test_seg_wide");
        let seg_narrow = egui::Id::unique("test_seg_narrow");
        let shared_id = egui::Id::unique(("split_hscroll_file", 0usize));

        let mut run_step = |cmd: Option<super::HScrollCmd>| {
            c.hscroll_cmd = cmd;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    super::synced_hscroll(
                        ui,
                        &c,
                        seg_wide,
                        (0, 0, None, false),
                        (200.0, 500.0),
                        |ui| {
                            ui.allocate_exact_size(egui::vec2(700.0, 20.0), egui::Sense::hover());
                        },
                    );
                    super::synced_hscroll(
                        ui,
                        &c,
                        seg_narrow,
                        (0, 0, None, true),
                        (200.0, 100.0),
                        |ui| {
                            ui.allocate_exact_size(egui::vec2(300.0, 20.0), egui::Sense::hover());
                        },
                    );
                });
            });
            out.textures_delta.clear();
        };

        // Step 1 & 2: two Delta(+64) commands -> wider reaches 128, narrower clamps at 100.
        run_step(Some(super::HScrollCmd::Delta(64.0)));
        run_step(Some(super::HScrollCmd::Delta(64.0)));
        // Step 3: idle frame must NOT snap wider pane back to 100.
        run_step(None);
        let wide_off = ctx.data(|d| d.get_temp::<f32>(seg_wide)).unwrap_or(0.0);
        let narrow_off = ctx.data(|d| d.get_temp::<f32>(seg_narrow)).unwrap_or(0.0);
        let shared = ctx
            .data(|d| d.get_temp::<super::SharedHScroll>(shared_id))
            .unwrap();
        assert!((wide_off - 128.0).abs() < 1.0, "wide_off={wide_off}");
        assert!((narrow_off - 100.0).abs() < 1.0, "narrow_off={narrow_off}");
        assert!(
            (shared.offset - 128.0).abs() < 1.0,
            "shared={}",
            shared.offset
        );

        // Step 4: scroll right once more to 192, then scroll left by 64 -> wider goes to 128 (not 36).
        run_step(Some(super::HScrollCmd::Delta(64.0)));
        run_step(Some(super::HScrollCmd::Delta(-64.0)));
        run_step(None);
        let wide_after_left = ctx.data(|d| d.get_temp::<f32>(seg_wide)).unwrap_or(0.0);
        assert!(
            (wide_after_left - 128.0).abs() < 1.0,
            "scrolling left from 192 must land wider pane at 128, got {wide_after_left}"
        );
    }

    #[test]
    fn wrapped_large_file_caches_layout_without_thrashing_galley_cache() {
        let ctx = egui::Context::default();
        let pal = crate::ui::gui::theme::Palette::GRAPHITE;
        let lines: Vec<DLine> = (0..4500)
            .map(|i| DLine::new(Kind::Ctx, Some(i + 1), Some(i + 1), format!("line {i}")))
            .collect();
        let rows: Vec<crate::diff::Pair> = (0..lines.len()).map(|i| (Some(i), Some(i))).collect();
        let commented = vec![false; lines.len()];
        let mono = egui::FontId::monospace(13.0);
        let c = super::HunkCtx {
            pal: &pal,
            hl: None,
            selected: false,
            row_h: 20.0,
            char_w: 8.0,
            digits: 4,
            widest: 20.0,
            content_w: 400.0,
            mono: &mono,
            label: None,
            file_reason: false,
            focus_note: false,
            split: false,
            split_ratio: 0.5,
            wrap: true,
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
            collapsed: false,
            mechanical_banner: None,
            can_split: false,
            suggest_label: None,
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(500.0, 200.0),
            )),
            ..Default::default()
        };
        // Frame 1: builds layout and populates visible rows.
        let mut out1 = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::diff_lines(ui, &lines, &rows, &c, &commented, (true, true));
            });
        });
        out1.textures_delta.clear();

        // Clear galley cache, then insert one sentinel entry to verify Frame 2 doesn't evict it.
        let cache = super::galley_cache(&ctx);
        {
            let mut map = cache.0.lock().unwrap();
            map.clear();
        }
        // Frame 2: layout is cached, so only visible rows (~10) are shaped, never 4500.
        let mut out2 = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::diff_lines(ui, &lines, &rows, &c, &commented, (true, true));
            });
        });
        out2.textures_delta.clear();
        let entries = cache.0.lock().unwrap().len();
        assert!(
            entries < 200,
            "Frame 2 must only shape visible wrapped rows (got {entries} cached galleys)"
        );

        // Also verify split_lines with >2048 wrapped split rows caches RowLayout and avoids thrashing.
        let split_lines_vec: Vec<DLine> = (0..2200)
            .flat_map(|i| {
                [
                    DLine::new(Kind::Del, Some(i + 1), None, format!("old {i}")),
                    DLine::new(Kind::Add, None, Some(i + 1), format!("new {i}")),
                ]
            })
            .collect();
        let split_pairs: Vec<crate::diff::Pair> =
            (0..2200).map(|i| (Some(i * 2), Some(i * 2 + 1))).collect();
        let split_commented = vec![false; split_lines_vec.len()];
        let c_split = super::HunkCtx { split: true, ..c };
        let mut out_s1 = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::split_lines(
                    ui,
                    &split_lines_vec,
                    &split_pairs,
                    &c_split,
                    &split_commented,
                    (true, true),
                );
            });
        });
        out_s1.textures_delta.clear();
        cache.0.lock().unwrap().clear();
        let mut out_s2 = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::split_lines(
                    ui,
                    &split_lines_vec,
                    &split_pairs,
                    &c_split,
                    &split_commented,
                    (true, true),
                );
            });
        });
        out_s2.textures_delta.clear();
        let split_entries = cache.0.lock().unwrap().len();
        assert!(
            split_entries < 200,
            "Frame 2 split_lines must only shape visible wrapped rows (got {split_entries} cached galleys)"
        );
    }

    #[test]
    fn tab_expansion_does_not_diverge_search_matches_from_recompute() {
        let opts = crate::search::SearchOpts::default();
        let raw = "\tfoo\tbar";
        // Searching for 4 spaces must NOT match a literal tab, matching Search::recompute.
        let spaces = crate::search::CompiledSearch::compile("    ", opts)
            .unwrap()
            .unwrap();
        assert!(super::search_ranges_in_galley(raw, &spaces).is_empty());

        // Searching for "\tbar" matches raw range 4..8 -> expanded galley range 7..14.
        let tab_bar = crate::search::CompiledSearch::compile("\tbar", opts)
            .unwrap()
            .unwrap();
        assert_eq!(super::search_ranges_in_galley(raw, &tab_bar), vec![(7, 14)]);
    }

    #[test]
    fn right_click_on_gutter_or_empty_filler_does_not_open_empty_context_menu() {
        let ctx = egui::Context::default();
        let pal = crate::ui::gui::theme::Palette::GRAPHITE;
        let mono = egui::FontId::monospace(13.0);
        let lines = vec![DLine::new(Kind::Add, None, Some(1), "added".into())];
        let pairs = vec![(None, Some(0))];
        let commented = vec![false];
        let c = super::HunkCtx {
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
            split: true,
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
            collapsed: false,
            mechanical_banner: None,
            can_split: false,
            suggest_label: None,
            suggest_editing: None,
            focus_suggest: false,
            preview: None,
        };
        let mut left_filler_pos = egui::pos2(120.0, 10.0);
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let top = ui.cursor().min;
                left_filler_pos = egui::pos2(top.x + 120.0, top.y + 10.0);
                let _ = super::split_lines(ui, &lines, &pairs, &c, &commented, (true, true));
            });
        });
        out1.textures_delta.clear();

        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::PointerMoved(left_filler_pos));
        raw.events.push(egui::Event::PointerButton {
            pos: left_filler_pos,
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::PointerButton {
            pos: left_filler_pos,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out2 = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::split_lines(ui, &lines, &pairs, &c, &commented, (true, true));
            });
        });
        out2.textures_delta.clear();
        assert!(
            !egui::Popup::is_any_open(&ctx),
            "right-clicking empty split filler must not open an empty context menu"
        );
    }
}
