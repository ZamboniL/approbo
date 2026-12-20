// SPDX-License-Identifier: GPL-3.0-or-later
//! A Markdown file's rendered view (`P`): the document as it reads, above its
//! hunks, with a bar beside each block a hunk changes in that hunk's decision
//! colour, and a mark where lines were only removed. Clicking a marked block
//! selects its hunk, and selecting a hunk scrolls the view to its block.
//!
//! The split view shows the original beside the new version. Raw HTML shows as
//! its source, and images as their alt text: nothing is loaded from elsewhere.
//!
//! A Jupyter notebook draws the same way, cell by cell: code highlighted, a
//! changed code cell as a diff of its source, Markdown cells rendered, and each
//! cell's text and PNG outputs.

use super::theme::{Palette, mono_light, sans_semibold};
use crate::diff::Hunk;
use eframe::egui::{
    self, Color32, CursorIcon, FontId, Rect, Sense, Shape, Stroke, TextFormat, pos2,
    text::LayoutJob, vec2,
};
use lru::LruCache;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::rc::Rc;

/// The view scrolls on its own past most of the window's height, or this.
const MAX_H: f32 = 520.0;
/// Size of body text.
const BODY: f32 = 13.5;
/// Room on the left for the change bars.
const GUTTER: f32 = 14.0;

/// A Markdown file's two versions and its hunks, for the view.
pub(super) struct Input<'a> {
    pub fi: usize,
    pub old: &'a [u8],
    pub new: &'a [u8],
    pub hunks: &'a [Hunk],
    /// The selected hunk, when it's in this file.
    pub sel: Option<usize>,
    /// The original beside the new version.
    pub split: bool,
    pub syntax_theme: Option<&'a str>,
    /// A Jupyter notebook rather than Markdown.
    pub notebook: bool,
}

/// One block of the document, and the lines of the file it came from.
#[derive(Debug, PartialEq)]
struct Block {
    lines: Range<usize>,
    /// How deep in lists it is.
    depth: u8,
    /// How deep in quotes it is.
    quote: u8,
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Heading(u8, Vec<Span>),
    /// A paragraph, or a list item's text with its bullet.
    Text {
        bullet: Option<String>,
        spans: Vec<Span>,
    },
    /// Fenced or indented code, front matter, or raw HTML, as source.
    Code {
        lang: String,
        text: String,
    },
    /// Rows of cells; the first is the header.
    Table(Vec<Row>),
    Rule,
    /// A notebook cell's heading: `In [3]`, `Markdown`, and whether it's new or
    /// changed.
    Cell {
        label: String,
        change: Option<CellChange>,
    },
    /// A changed code cell's source: each line with `+`, `-` or ` `.
    CodeDiff(Vec<(char, String)>),
    /// A cell's text output.
    Output(String),
    /// A cell's PNG output.
    Picture(std::sync::Arc<Vec<u8>>),
    /// A cell's PNG output that changed: before and after, either empty when
    /// the output was added or removed.
    PictureChange(std::sync::Arc<Vec<u8>>, std::sync::Arc<Vec<u8>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellChange {
    Added,
    Changed,
    Removed,
}

/// A table row's cells.
type Row = Vec<Vec<Span>>;

#[derive(Clone, Debug, PartialEq)]
struct Span {
    text: String,
    style: Style,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
    /// Words added or removed since the other version.
    mark: Mark,
}

/// Where each line of `text` starts.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// The blocks of a Markdown document.
fn parse(text: &str) -> Vec<Block> {
    let starts = line_starts(text);
    let line_of = |off: usize| starts.partition_point(|&s| s <= off).saturating_sub(1);
    let lines = |r: Range<usize>| line_of(r.start)..line_of(r.end.max(r.start + 1) - 1) + 1;

    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_GFM;
    let mut out = Vec::new();
    // Inline text being gathered, and the bytes it covers.
    let mut cur: Option<(Range<usize>, Vec<Span>)> = None;
    let mut heading: Option<u8> = None;
    let mut bullet: Option<String> = None;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut quote = 0u8;
    let mut code: Option<(usize, String, String)> = None;
    // Where the table starts, its rows so far, and the row being read.
    let mut table: Option<(usize, Vec<Row>, Row)> = None;
    let mut cell: Option<Vec<Span>> = None;
    let mut style = (0u8, 0u8, 0u8, 0u8);

    // Close the text gathered so far as a block.
    let flush = |cur: &mut Option<(Range<usize>, Vec<Span>)>,
                 bullet: &mut Option<String>,
                 heading: Option<u8>,
                 out: &mut Vec<Block>,
                 depth: usize,
                 quote: u8| {
        let Some((r, spans)) = cur.take() else {
            return;
        };
        let kind = match heading {
            Some(l) => Kind::Heading(l, spans),
            None => Kind::Text {
                bullet: bullet.take(),
                spans,
            },
        };
        out.push(Block {
            lines: lines(r),
            depth: depth as u8,
            quote,
            kind,
        });
    };

    for (ev, r) in Parser::new_ext(text, opts).into_offset_iter() {
        let st = Style {
            bold: style.0 > 0,
            italic: style.1 > 0,
            strike: style.2 > 0,
            code: false,
            link: style.3 > 0,
            mark: Mark::None,
        };
        let mut span = |t: &str, style: Style| {
            if let Some((_, _, buf)) = &mut code {
                buf.push_str(t);
                return;
            }
            let spans = match (&mut cell, &mut cur) {
                (Some(c), _) => c,
                (None, Some((range, spans))) => {
                    range.end = range.end.max(r.end);
                    spans
                }
                (None, cur) => &mut cur.insert((r.clone(), Vec::new())).1,
            };
            match spans.last_mut() {
                Some(last) if last.style == style => last.text.push_str(t),
                _ => spans.push(Span {
                    text: t.to_owned(),
                    style,
                }),
            }
        };
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    cur = Some((r, Vec::new()));
                }
                Tag::Heading { level, .. } => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    heading = Some(level as u8);
                    cur = Some((r, Vec::new()));
                }
                Tag::BlockQuote(_) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    quote = quote.saturating_add(1);
                }
                Tag::List(n) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    lists.push(n);
                }
                Tag::Item => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    bullet = Some(match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        _ => "•".into(),
                    });
                }
                Tag::FootnoteDefinition(label) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    bullet = Some(format!("[{label}]"));
                }
                Tag::CodeBlock(kind) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().unwrap_or("").to_owned()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((r.start, lang, String::new()));
                }
                Tag::MetadataBlock(_) => code = Some((r.start, "yaml".into(), String::new())),
                Tag::HtmlBlock => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    code = Some((r.start, "html".into(), String::new()));
                }
                Tag::Table(_) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    table = Some((r.start, Vec::new(), Vec::new()));
                }
                Tag::TableHead | Tag::TableRow => {
                    if let Some((_, _, row)) = &mut table {
                        row.clear();
                    }
                }
                Tag::TableCell => cell = Some(Vec::new()),
                Tag::Emphasis => style.1 += 1,
                Tag::Strong => style.0 += 1,
                Tag::Strikethrough => style.2 += 1,
                Tag::Link { .. } => style.3 += 1,
                Tag::Image { .. } => span("[image: ", Style { italic: true, ..st }),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::Heading(_) => {
                    if let Some((range, _)) = &mut cur {
                        range.end = range.end.max(r.end);
                    }
                    flush(&mut cur, &mut bullet, heading, &mut out, lists.len(), quote);
                    heading = None;
                }
                TagEnd::BlockQuote(_) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    quote = quote.saturating_sub(1);
                }
                TagEnd::List(_) => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    lists.pop();
                }
                TagEnd::Item | TagEnd::FootnoteDefinition => {
                    flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                    bullet = None;
                }
                TagEnd::CodeBlock | TagEnd::MetadataBlock(_) | TagEnd::HtmlBlock => {
                    if let Some((start, lang, text)) = code.take() {
                        out.push(Block {
                            lines: lines(start..r.end),
                            depth: lists.len() as u8,
                            quote,
                            kind: Kind::Code {
                                lang,
                                text: text.trim_end_matches('\n').to_owned(),
                            },
                        });
                        bullet = None;
                    }
                }
                TagEnd::TableCell => {
                    if let (Some((_, _, row)), Some(c)) = (&mut table, cell.take()) {
                        row.push(c);
                    }
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    if let Some((_, rows, row)) = &mut table {
                        rows.push(std::mem::take(row));
                    }
                }
                TagEnd::Table => {
                    if let Some((start, rows, _)) = table.take() {
                        out.push(Block {
                            lines: lines(start..r.end),
                            depth: lists.len() as u8,
                            quote,
                            kind: Kind::Table(rows),
                        });
                    }
                }
                TagEnd::Emphasis => style.1 = style.1.saturating_sub(1),
                TagEnd::Strong => style.0 = style.0.saturating_sub(1),
                TagEnd::Strikethrough => style.2 = style.2.saturating_sub(1),
                TagEnd::Link => style.3 = style.3.saturating_sub(1),
                TagEnd::Image => span("]", Style { italic: true, ..st }),
                _ => {}
            },
            Event::Text(t) => span(&t, st),
            Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                span(&t, Style { code: true, ..st });
            }
            Event::Html(t) => span(&t, st),
            Event::InlineHtml(t) => span(&t, Style { code: true, ..st }),
            Event::FootnoteReference(l) => span(&format!("[{l}]"), st),
            Event::SoftBreak => span(" ", st),
            Event::HardBreak => span("\n", st),
            Event::TaskListMarker(done) => {
                span(
                    if done { "[x] " } else { "[ ] " },
                    Style { code: true, ..st },
                );
            }
            Event::Rule => {
                flush(&mut cur, &mut bullet, None, &mut out, lists.len(), quote);
                out.push(Block {
                    lines: lines(r),
                    depth: lists.len() as u8,
                    quote,
                    kind: Kind::Rule,
                });
            }
        }
    }
    flush(&mut cur, &mut bullet, heading, &mut out, lists.len(), quote);
    out
}

/// Where a version's bytes are, how many, their hash, and the hash of the
/// version a notebook's code cells are compared with.
type DocKey = (usize, usize, u64, u64);

thread_local! {
    static DOCS: RefCell<LruCache<DocKey, Rc<Vec<Block>>>> =
        RefCell::new(LruCache::new(NonZeroUsize::new(16).unwrap()));
}

/// The blocks of `b`, parsed once while it's being shown. A notebook's code
/// cells are compared with `before`, when it's given.
fn doc(b: &[u8], notebook: bool, before: Option<&[u8]>) -> Rc<Vec<Block>> {
    // egui's hasher: several times faster than the standard one on a large file,
    // which is hashed on every frame it's shown.
    let hash = |b: &[u8]| egui::epaint::util::hash(b);
    let key = (
        b.as_ptr() as usize,
        b.len(),
        hash(b) ^ u64::from(notebook),
        before.map_or(0, hash),
    );
    DOCS.with(|c| {
        c.borrow_mut()
            .get_or_insert(key, || {
                let text = String::from_utf8_lossy(b);
                Rc::new(if notebook {
                    let before = before.map(String::from_utf8_lossy);
                    notebook_blocks(&text, before.as_deref())
                } else {
                    parse(&text)
                })
            })
            .clone()
    })
}

/// A notebook's cells as blocks, each on the cell's lines of the JSON. With
/// `before`, new cells are labelled, changed code cells show a diff, outputs
/// that changed show what they were, and removed cells show where they were.
fn notebook_blocks(text: &str, before: Option<&str>) -> Vec<Block> {
    use crate::preview::notebook::{self, Cell};
    let Some(nb) = notebook::read(text) else {
        return vec![Block {
            lines: 0..0,
            depth: 0,
            quote: 0,
            kind: Kind::Output("This isn't a notebook that can be read.".into()),
        }];
    };
    let old = before.and_then(notebook::read);
    let pairs = old.as_ref().map(|o| pair(&o.cells, &nb.cells));
    // Old cells no new cell continues, in order.
    let mut gone: Vec<usize> = match (&old, &pairs) {
        (Some(o), Some(p)) => (0..o.cells.len())
            .filter(|i| !p.contains(&Some(*i)))
            .collect(),
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for (ci, c) in nb.cells.iter().enumerate() {
        let was = pairs
            .as_ref()
            .map(|p| p[ci].map(|oi| &old.as_ref().expect("paired").cells[oi]));
        // Removed cells that came before this one's original go first.
        if let (Some(Some(oi)), Some(o)) = (pairs.as_ref().map(|p| p[ci]), &old) {
            while gone.first().is_some_and(|&g| g < oi) {
                let g = gone.remove(0);
                removed_cell(&o.cells[g], c.lines.start..c.lines.start, &mut out);
            }
        }
        let change = match was {
            Some(None) => Some(CellChange::Added),
            Some(Some(o)) if o.source != c.source || o.kind != c.kind => Some(CellChange::Changed),
            _ => None,
        };
        let block = |kind| Block {
            lines: c.lines.clone(),
            depth: 0,
            quote: 0,
            kind,
        };
        out.push(block(Kind::Cell {
            label: cell_label(c),
            change,
        }));
        match c.kind.as_str() {
            "markdown" => out.extend(parse(&c.source).into_iter().map(|b| Block {
                lines: c.lines.clone(),
                ..b
            })),
            "code" => {
                if let (Some(CellChange::Changed), Some(Some(o))) = (change, was) {
                    out.push(block(Kind::CodeDiff(line_diff(&o.source, &c.source))));
                } else {
                    out.push(block(Kind::Code {
                        lang: nb.language.clone(),
                        text: c.source.clone(),
                    }));
                }
            }
            _ => out.push(block(Kind::Code {
                lang: String::new(),
                text: c.source.clone(),
            })),
        }
        let before_outputs = was.flatten().map(|o: &Cell| &o.outputs[..]);
        out.extend(outputs(&c.outputs, before_outputs).into_iter().map(block));
    }
    if let Some(o) = &old {
        let end = nb.cells.last().map_or(0, |c| c.lines.end);
        for g in gone {
            removed_cell(&o.cells[g], end..end, &mut out);
        }
    }
    out
}

/// `In [3]`, `In [ ]`, `Markdown`.
fn cell_label(c: &crate::preview::notebook::Cell) -> String {
    match c.kind.as_str() {
        "code" => match c.execution_count {
            Some(n) => format!("In [{n}]"),
            None => "In [ ]".into(),
        },
        "markdown" => "Markdown".into(),
        k => k.to_owned(),
    }
}

/// A cell the new version no longer has: its heading and its source, removed.
fn removed_cell(c: &crate::preview::notebook::Cell, lines: Range<usize>, out: &mut Vec<Block>) {
    let block = |kind| Block {
        lines: lines.clone(),
        depth: 0,
        quote: 0,
        kind,
    };
    out.push(block(Kind::Cell {
        label: cell_label(c),
        change: Some(CellChange::Removed),
    }));
    out.push(block(Kind::CodeDiff(
        c.source.lines().map(|l| ('-', l.to_owned())).collect(),
    )));
}

/// How many lines of a cell's text output show.
const OUTPUT_LINES: usize = 30;

/// A cell's outputs as blocks. With the outputs it had before, one that changed
/// shows what it was: a text output as a diff, a picture before and after.
fn outputs(
    now: &[crate::preview::notebook::Output],
    before: Option<&[crate::preview::notebook::Output]>,
) -> Vec<Kind> {
    use crate::preview::notebook::Output;
    use std::sync::Arc;
    let clip = |t: &str| {
        let lines: Vec<&str> = t.trim_end().lines().collect();
        let mut s = lines[..lines.len().min(OUTPUT_LINES)].join("\n");
        if lines.len() > OUTPUT_LINES {
            s.push_str(&format!("\n… {} more lines", lines.len() - OUTPUT_LINES));
        }
        s
    };
    let texts = |o: &[Output]| -> Vec<String> {
        o.iter()
            .filter_map(|o| match o {
                Output::Text(t) => Some(clip(t)),
                _ => None,
            })
            .collect()
    };
    let pngs = |o: &[Output]| -> Vec<Vec<u8>> {
        o.iter()
            .filter_map(|o| match o {
                Output::Png(b) => Some(b.clone()),
                _ => None,
            })
            .collect()
    };
    let changed = before.filter(|b| *b != now);
    let (old_texts, old_pngs) = changed.map_or((Vec::new(), Vec::new()), |b| (texts(b), pngs(b)));
    let (mut ti, mut pi) = (0, 0);
    let mut out = Vec::new();
    for o in now {
        out.push(match o {
            Output::Text(t) => {
                let t = clip(t);
                let was = changed.and(old_texts.get(ti));
                ti += 1;
                match was {
                    Some(w) if *w != t => Kind::CodeDiff(line_diff(w, &t)),
                    _ => Kind::Output(t),
                }
            }
            Output::Png(b) => {
                let was = changed.and(old_pngs.get(pi));
                pi += 1;
                match was {
                    Some(w) if w != b => {
                        Kind::PictureChange(Arc::new(w.clone()), Arc::new(b.clone()))
                    }
                    None if changed.is_some() => {
                        Kind::PictureChange(Arc::new(Vec::new()), Arc::new(b.clone()))
                    }
                    _ => Kind::Picture(Arc::new(b.clone())),
                }
            }
            Output::Other(mime) => Kind::Output(format!("[{mime} output]")),
        });
    }
    // Outputs the cell no longer prints.
    for t in old_texts.iter().skip(ti) {
        out.push(Kind::CodeDiff(
            t.lines().map(|l| ('-', l.to_owned())).collect(),
        ));
    }
    for p in old_pngs.iter().skip(pi) {
        out.push(Kind::PictureChange(
            Arc::new(p.clone()),
            Arc::new(Vec::new()),
        ));
    }
    out
}

/// For each new cell, the old cell it continues: by `id` when every cell has
/// one, else by lining up their sources, where a replaced run pairs in order.
fn pair(
    old: &[crate::preview::notebook::Cell],
    new: &[crate::preview::notebook::Cell],
) -> Vec<Option<usize>> {
    if old.iter().chain(new).all(|c| c.id.is_some()) {
        return new
            .iter()
            .map(|c| old.iter().position(|o| o.id == c.id))
            .collect();
    }
    let a: Vec<&str> = old.iter().map(|c| c.source.as_str()).collect();
    let b: Vec<&str> = new.iter().map(|c| c.source.as_str()).collect();
    let mut out = vec![None; new.len()];
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        let (tag, o, n) = op.as_tag_tuple();
        if matches!(tag, similar::DiffTag::Equal | similar::DiffTag::Replace) {
            for (oi, ni) in o.zip(n) {
                out[ni] = Some(oi);
            }
        }
    }
    out
}

/// Where the hunks touch one version of the document.
#[derive(Debug, Default, PartialEq)]
struct Marks {
    /// The hunk that changes each block.
    blocks: Vec<Option<usize>>,
    /// Hunks whose changes fall between blocks (lines only removed, or blank
    /// lines), and the block they come before (`blocks.len()` for the end).
    gaps: Vec<(usize, usize)>,
}

/// Which blocks the hunks change, on the old side (`old`) or the new one.
fn marks(blocks: &[Block], hunks: &[Hunk], old: bool) -> Marks {
    let mut m = Marks {
        blocks: vec![None; blocks.len()],
        gaps: Vec::new(),
    };
    for (hi, h) in hunks.iter().enumerate() {
        // Placeholder hunks (a mode change) don't touch any line.
        if h.old.is_empty() && h.new.is_empty() {
            continue;
        }
        let r = if old { &h.old } else { &h.new };
        let mut hit = false;
        for (bi, b) in blocks.iter().enumerate() {
            if r.start < b.lines.end && b.lines.start < r.end {
                hit = true;
                m.blocks[bi].get_or_insert(hi);
            }
        }
        if !hit {
            let before = blocks
                .iter()
                .position(|b| b.lines.start >= r.start)
                .unwrap_or(blocks.len());
            m.gaps.push((before, hi));
        }
    }
    m
}

/// What the view remembers between frames.
#[derive(Clone, Default)]
struct State {
    /// The selected hunk it last scrolled to.
    shown: Option<usize>,
    /// The hunk it scrolled to and where it thought that was, while the blocks
    /// above it may still be measured: it scrolls again if that moves.
    settling: Option<(usize, f32, u8)>,
    /// Where each hunk's first mark is, below the top of the content.
    tops: Vec<(usize, f32)>,
    /// How tall each item (or split row) was when last drawn.
    heights: Heights,
}

/// The heights of a plan's items (or rows) at one width, so the ones out of
/// sight take their room without being laid out.
#[derive(Clone, Default)]
struct Heights {
    key: (usize, u32),
    /// `NaN` where an item hasn't been drawn yet.
    h: Vec<f32>,
}

impl Heights {
    /// The heights for `plan` at `width`, forgetting any for another.
    fn reset_for(&mut self, plan: &Rc<Plan>, width: f32, len: usize) {
        let key = (Rc::as_ptr(plan) as usize, width.to_bits());
        if self.key != key || self.h.len() != len {
            self.key = key;
            self.h = vec![f32::NAN; len];
        }
    }
}

/// How long a frame may spend drawing items out of sight to learn their
/// heights, so the scroll bar and the jumps to hunks settle on true positions.
const MEASURE_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

/// Draws what's in sight, and measures items out of sight within the frame's
/// budget.
struct Cull {
    clip: Rect,
    until: std::time::Instant,
    /// Items still unmeasured after this frame.
    left: bool,
}

impl Cull {
    fn new(ui: &egui::Ui) -> Self {
        Cull {
            clip: ui.clip_rect(),
            until: std::time::Instant::now() + MEASURE_BUDGET,
            left: false,
        }
    }

    /// Whether an item at `top`, `h` tall, is drawn. `h` is `NaN` when it's
    /// never been drawn, and then `guess` stands for it. When it isn't drawn,
    /// it takes `h` or the guess.
    fn draws(&mut self, top: f32, h: f32, guess: impl FnOnce() -> f32) -> bool {
        let h = if h.is_nan() {
            if std::time::Instant::now() < self.until {
                return true;
            }
            self.left = true;
            guess()
        } else {
            h
        };
        top < self.clip.bottom() && top + h > self.clip.top()
    }
}

/// A rough height for an item never drawn, so the scroll bar has a size.
fn guess(kind: &Kind, w: f32) -> f32 {
    let lines = |chars: usize, size: f32| {
        let per = (w / (size * 0.52)).max(1.0);
        (chars as f32 / per).ceil().max(1.0) * size * 1.4
    };
    match kind {
        Kind::Heading(l, s) => lines(plain(s).len(), if *l <= 2 { 19.0 } else { 15.0 }) + 6.0,
        Kind::Text { spans, .. } => lines(plain(spans).len(), BODY),
        Kind::Code { text, .. } => text.lines().count() as f32 * 16.5 + 20.0,
        Kind::Table(rows) => rows.len() as f32 * 22.0,
        Kind::Rule => 9.0,
        Kind::Cell { .. } => 18.0,
        Kind::CodeDiff(rows) => rows.len() as f32 * 17.0 + 16.0,
        Kind::Output(t) => t.lines().count() as f32 * 15.0,
        Kind::Picture(_) | Kind::PictureChange(..) => 240.0,
    }
}

/// What the view draws for a file's two versions and its hunks, worked out
/// once: the blocks lined up and the changed ones' words diffed.
struct Plan {
    old: Option<Rc<Vec<Block>>>,
    new: Option<Rc<Vec<Block>>>,
    layout: Layout,
}

enum Layout {
    /// One column, of the new version's blocks unless `old`.
    Column {
        items: Vec<Item>,
        old: bool,
    },
    Split(Vec<[Vec<Item>; 2]>),
}

/// The docs a plan was made from, how it was drawn, and the hunks' lines.
type PlanKey = (usize, usize, bool, bool, u64);

thread_local! {
    static PLANS: RefCell<LruCache<PlanKey, Rc<Plan>>> =
        RefCell::new(LruCache::new(NonZeroUsize::new(16).unwrap()));
}

/// The plan for `inp`, made once while its docs and hunks stay the same.
fn plan(inp: &Input, split: bool) -> Rc<Plan> {
    let (has_old, has_new) = (!inp.old.is_empty(), !inp.new.is_empty());
    // A notebook compares code cells with the original itself.
    let before = (inp.notebook && !split && has_old).then_some(inp.old);
    let new = has_new.then(|| doc(inp.new, inp.notebook, before));
    let old = has_old.then(|| doc(inp.old, inp.notebook, None));
    let ptr = |d: &Option<Rc<Vec<Block>>>| d.as_ref().map_or(0, |d| Rc::as_ptr(d) as usize);
    let lines = egui::epaint::util::hash(
        inp.hunks
            .iter()
            .map(|h| (h.old.clone(), h.new.clone()))
            .collect::<Vec<_>>(),
    );
    let key = (ptr(&old), ptr(&new), split, inp.notebook, lines);
    PLANS.with(|c| {
        c.borrow_mut()
            .get_or_insert(key, || {
                let mo = old.as_ref().map(|d| marks(d, inp.hunks, true));
                let mn = new.as_ref().map(|d| marks(d, inp.hunks, false));
                let layout = match (&old, &new, &mo, &mn) {
                    (Some(od), Some(nd), Some(mo), Some(mn)) if split => {
                        Layout::Split(split_rows(od, nd, mo, mn))
                    }
                    (Some(od), Some(nd), Some(mo), Some(mn)) => Layout::Column {
                        items: if inp.notebook {
                            plain_items(nd, mn)
                        } else {
                            one_column(od, nd, mo, mn)
                        },
                        old: false,
                    },
                    (_, Some(d), _, Some(m)) => Layout::Column {
                        items: plain_items(d, m),
                        old: false,
                    },
                    (Some(d), _, Some(m), _) => Layout::Column {
                        items: plain_items(d, m),
                        old: true,
                    },
                    _ => Layout::Column {
                        items: Vec::new(),
                        old: false,
                    },
                };
                // Keeping the docs keeps their addresses, and so the key, unique.
                Rc::new(Plan { old, new, layout })
            })
            .clone()
    })
}

/// Which version a block is drawn for: on its own, where a changed block shows
/// both what was removed and what was added, or as one column of the split view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Col {
    One,
    Old,
    New,
}

/// One thing the view draws. Blocks are named by their index, in the version
/// the column shows; removed blocks are always the original's.
#[derive(Debug)]
enum Item {
    /// A block, the hunk that changes it, and what to draw in place of its own
    /// content when it changed from a block of the other version: its words
    /// marked, or a code block's lines as a diff.
    Block {
        bi: usize,
        hi: Option<usize>,
        shown: Option<Kind>,
    },
    /// Block `bi` of the original, which hunk `hi` removed, shown where it was.
    Removed { bi: usize, hi: usize },
    /// A hunk whose changes fall between blocks: blank lines only.
    Gap { hi: usize },
}

/// A block's text, for lining up two versions: its kind, and what it says.
fn block_key(b: &Block) -> String {
    let spans = |s: &[Span]| plain(s);
    match &b.kind {
        Kind::Heading(l, s) => format!("h{l}\u{1f}{}", spans(s)),
        Kind::Text { bullet, spans: s } => {
            format!("t{}\u{1f}{}", bullet.as_deref().unwrap_or(""), spans(s))
        }
        Kind::Code { lang, text } => format!("c{lang}\u{1f}{text}"),
        Kind::Table(rows) => format!(
            "tb\u{1f}{}",
            rows.iter().map(row_key).collect::<Vec<_>>().join("\n")
        ),
        Kind::Rule => "r".into(),
        Kind::Cell { label, change } => format!("cell\u{1f}{label}{change:?}"),
        Kind::CodeDiff(rows) => format!("cd\u{1f}{rows:?}"),
        Kind::Output(t) => format!("o\u{1f}{t}"),
        Kind::Picture(p) => format!("p\u{1f}{}", p.len()),
        Kind::PictureChange(a, b) => format!("pc\u{1f}{}\u{1f}{}", a.len(), b.len()),
    }
}

fn row_key(r: &Row) -> String {
    r.iter()
        .map(|c| plain(c))
        .collect::<Vec<_>>()
        .join("\u{1f}")
}

fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// The two versions' blocks lined up: a block in both, changed or not, sits
/// beside its counterpart; a block only in one has `None` on the other side.
/// A replaced run pairs blocks of the same kind in order.
fn align(old: &[Block], new: &[Block]) -> Vec<(Option<usize>, Option<usize>)> {
    let a: Vec<String> = old.iter().map(block_key).collect();
    let b: Vec<String> = new.iter().map(block_key).collect();
    let mut out = Vec::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        let (tag, o, n) = op.as_tag_tuple();
        match tag {
            similar::DiffTag::Equal => out.extend(o.zip(n).map(|(o, n)| (Some(o), Some(n)))),
            similar::DiffTag::Delete => out.extend(o.map(|o| (Some(o), None))),
            similar::DiffTag::Insert => out.extend(n.map(|n| (None, Some(n)))),
            similar::DiffTag::Replace => {
                // Within a replaced run, blocks of the same kind pair up in
                // order, lined up by their kinds; the rest stand alone.
                let (o, n): (Vec<usize>, Vec<usize>) = (o.collect(), n.collect());
                let ka: Vec<&str> = o.iter().map(|&i| kind_tag(&old[i].kind)).collect();
                let kb: Vec<&str> = n.iter().map(|&i| kind_tag(&new[i].kind)).collect();
                for op in similar::capture_diff_slices(similar::Algorithm::Myers, &ka, &kb) {
                    let (tag, ro, rn) = op.as_tag_tuple();
                    match tag {
                        similar::DiffTag::Equal => {
                            out.extend(ro.zip(rn).map(|(i, j)| (Some(o[i]), Some(n[j]))));
                        }
                        _ => {
                            out.extend(ro.map(|i| (Some(o[i]), None)));
                            out.extend(rn.map(|j| (None, Some(n[j]))));
                        }
                    }
                }
            }
        }
    }
    out
}

/// What kind of block it is, for pairing changed blocks: a list item pairs
/// with a list item, not with a paragraph.
fn kind_tag(k: &Kind) -> &'static str {
    match k {
        Kind::Heading(..) => "heading",
        Kind::Text {
            bullet: Some(_), ..
        } => "item",
        Kind::Text { .. } => "text",
        Kind::Code { .. } => "code",
        Kind::Table(_) => "table",
        Kind::Rule => "rule",
        Kind::Cell { .. } => "cell",
        Kind::CodeDiff(_) => "codediff",
        Kind::Output(_) => "output",
        Kind::Picture(_) | Kind::PictureChange(..) => "picture",
    }
}

/// Paragraphs that share less than this much of their words are shown as one
/// removed and one added, rather than one with its words marked.
const SIMILAR: f32 = 0.4;

/// `new`'s text with the words that changed from `old` marked, for `col`: added
/// words on the new side, removed ones on the old, both where it stands alone.
/// `None` when nothing changed, or too much did.
fn word_diff(old: &[Span], new: &[Span], col: Col) -> Option<Vec<Span>> {
    let (a, b) = (plain(old), plain(new));
    if a == b {
        return None;
    }
    let d = similar::TextDiff::from_words(a.as_str(), b.as_str());
    if d.ratio() < SIMILAR {
        return None;
    }
    let mut out = Vec::new();
    let (mut ia, mut ib) = (0, 0);
    for ch in d.iter_all_changes() {
        let n = ch.value().len();
        match ch.tag() {
            similar::ChangeTag::Equal => {
                if col == Col::Old {
                    take(old, ia, n, Mark::None, &mut out);
                } else {
                    take(new, ib, n, Mark::None, &mut out);
                }
                ia += n;
                ib += n;
            }
            similar::ChangeTag::Delete => {
                if col != Col::New {
                    take(old, ia, n, Mark::Del, &mut out);
                }
                ia += n;
            }
            similar::ChangeTag::Insert => {
                if col != Col::Old {
                    take(new, ib, n, Mark::Ins, &mut out);
                }
                ib += n;
            }
        }
    }
    Some(out)
}

/// How a span's words changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mark {
    #[default]
    None,
    Ins,
    Del,
    /// In a removed block: struck through, without the highlight.
    Gone,
}

/// The `len` bytes of `spans`' text from `start`, keeping each span's style,
/// marked with `mark`, appended to `out`.
fn take(spans: &[Span], start: usize, len: usize, mark: Mark, out: &mut Vec<Span>) {
    let end = start + len;
    let mut at = 0;
    for s in spans {
        let (s0, s1) = (at, at + s.text.len());
        at = s1;
        let (from, to) = (start.max(s0), end.min(s1));
        if from >= to {
            continue;
        }
        let style = Style { mark, ..s.style };
        let text = &s.text[from - s0..to - s0];
        match out.last_mut() {
            Some(last) if last.style == style => last.text.push_str(text),
            _ => out.push(Span {
                text: text.to_owned(),
                style,
            }),
        }
    }
}

fn marked(spans: &[Span], mark: Mark) -> Vec<Span> {
    spans
        .iter()
        .map(|s| Span {
            text: s.text.clone(),
            style: Style { mark, ..s.style },
        })
        .collect()
}

/// A table's rows with what changed marked for `col`: rows added or removed,
/// and the words of changed cells.
fn table_diff(a: &[Row], b: &[Row], col: Col) -> Option<Vec<Row>> {
    if a == b {
        return None;
    }
    let ka: Vec<String> = a.iter().map(row_key).collect();
    let kb: Vec<String> = b.iter().map(row_key).collect();
    let mark_row = |r: &Row, m: Mark| -> Row { r.iter().map(|c| marked(c, m)).collect() };
    let mut out = Vec::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &ka, &kb) {
        let (tag, o, n) = op.as_tag_tuple();
        match tag {
            similar::DiffTag::Equal => {
                for (i, j) in o.zip(n) {
                    out.push(if col == Col::Old {
                        a[i].clone()
                    } else {
                        b[j].clone()
                    });
                }
            }
            similar::DiffTag::Delete if col != Col::New => {
                out.extend(o.map(|i| mark_row(&a[i], Mark::Del)));
            }
            similar::DiffTag::Insert if col != Col::Old => {
                out.extend(n.map(|j| mark_row(&b[j], Mark::Ins)));
            }
            similar::DiffTag::Replace => {
                let (o, n): (Vec<usize>, Vec<usize>) = (o.collect(), n.collect());
                for k in 0..o.len().max(n.len()) {
                    match (o.get(k), n.get(k)) {
                        (Some(&i), Some(&j)) => out.push(row_diff(&a[i], &b[j], col)),
                        (Some(&i), None) if col != Col::New => out.push(mark_row(&a[i], Mark::Del)),
                        (None, Some(&j)) if col != Col::Old => out.push(mark_row(&b[j], Mark::Ins)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// A changed row, cell by cell.
fn row_diff(a: &Row, b: &Row, col: Col) -> Row {
    let empty = Vec::new();
    (0..a.len().max(b.len()))
        .map(|c| {
            let (x, y) = (a.get(c).unwrap_or(&empty), b.get(c).unwrap_or(&empty));
            if plain(x) == plain(y) {
                return if col == Col::Old {
                    x.clone()
                } else {
                    y.clone()
                };
            }
            word_diff(x, y, col).unwrap_or_else(|| match col {
                Col::Old => marked(x, Mark::Del),
                Col::New => marked(y, Mark::Ins),
                Col::One => {
                    let mut v = marked(x, Mark::Del);
                    if !v.is_empty() && !y.is_empty() {
                        v.push(Span {
                            text: " ".into(),
                            style: Style::default(),
                        });
                    }
                    v.extend(marked(y, Mark::Ins));
                    v
                }
            })
        })
        .collect()
}

/// What to draw for block `b` of one version, changed from `other` of the other
/// version, in `col`; `None` to draw it as it is.
fn rewrite(other: &Block, b: &Block, col: Col) -> Option<Kind> {
    // The old version's block is `b` in its own column, `other` otherwise.
    let (old, new) = if col == Col::Old {
        (b, other)
    } else {
        (other, b)
    };
    match (&old.kind, &new.kind) {
        (Kind::Heading(_, x), Kind::Heading(l, y)) => {
            let level = if let Kind::Heading(lb, _) = b.kind {
                lb
            } else {
                *l
            };
            word_diff(x, y, col).map(|s| Kind::Heading(level, s))
        }
        (Kind::Text { spans: x, .. }, Kind::Text { spans: y, .. }) => {
            let bullet = match &b.kind {
                Kind::Text { bullet, .. } => bullet.clone(),
                _ => None,
            };
            word_diff(x, y, col).map(|spans| Kind::Text { bullet, spans })
        }
        (Kind::Table(x), Kind::Table(y)) => table_diff(x, y, col).map(Kind::Table),
        (Kind::Code { text: x, .. }, Kind::Code { text: y, .. }) if col == Col::One && x != y => {
            Some(Kind::CodeDiff(line_diff(x, y)))
        }
        _ => None,
    }
}

/// `old` to `new`, line by line, each with `+`, `-` or ` `.
fn line_diff(old: &str, new: &str) -> Vec<(char, String)> {
    similar::TextDiff::from_lines(old, new)
        .iter_all_changes()
        .map(|ch| {
            let sign = match ch.tag() {
                similar::ChangeTag::Delete => '-',
                similar::ChangeTag::Insert => '+',
                similar::ChangeTag::Equal => ' ',
            };
            (sign, ch.value().trim_end_matches('\n').to_owned())
        })
        .collect()
}

/// A removed block's content, struck through.
fn gone(k: &Kind) -> Kind {
    match k {
        Kind::Heading(l, s) => Kind::Heading(*l, marked(s, Mark::Gone)),
        Kind::Text { bullet, spans } => Kind::Text {
            bullet: bullet.clone(),
            spans: marked(spans, Mark::Gone),
        },
        Kind::Code { text, .. } => {
            Kind::CodeDiff(text.lines().map(|l| ('-', l.to_owned())).collect())
        }
        Kind::Table(rows) => Kind::Table(
            rows.iter()
                .map(|r| r.iter().map(|c| marked(c, Mark::Gone)).collect())
                .collect(),
        ),
        k => k.clone(),
    }
}

/// The new version on its own, with each block the hunks removed shown where it
/// was, and each changed block's words marked.
fn one_column(old: &[Block], new: &[Block], mo: &Marks, mn: &Marks) -> Vec<Item> {
    let mut out = Vec::new();
    let mut removed: Vec<usize> = Vec::new();
    let mut body = Vec::new();
    for (o, n) in align(old, new) {
        match (o, n) {
            (o, Some(n)) => {
                let hi = mn.blocks[n];
                let mut shown = None;
                if let (Some(o), Some(_)) = (o, hi) {
                    shown = rewrite(&old[o], &new[n], Col::One);
                    // Too different to mark word by word: the old one, removed,
                    // then the new one.
                    if shown.is_none()
                        && block_key(&old[o]) != block_key(&new[n])
                        && let Some(ohi) = mo.blocks[o]
                    {
                        removed.push(ohi);
                        body.push(Item::Removed { bi: o, hi: ohi });
                    }
                }
                body.push(Item::Block { bi: n, hi, shown });
            }
            (Some(o), None) => {
                if let Some(hi) = mo.blocks[o] {
                    removed.push(hi);
                    body.push(Item::Removed { bi: o, hi });
                }
            }
            (None, None) => {}
        }
    }
    // A hunk that removed blocks shows them; the rest of the gaps get a mark.
    let gaps = |bi: usize, out: &mut Vec<Item>| {
        for &(_, hi) in mn.gaps.iter().filter(|g| g.0 == bi) {
            if !removed.contains(&hi) {
                out.push(Item::Gap { hi });
            }
        }
    };
    for item in body {
        if let Item::Block { bi, .. } = item {
            gaps(bi, &mut out);
        }
        out.push(item);
    }
    gaps(new.len(), &mut out);
    out
}

/// One version's blocks as they are, with their marks.
fn plain_items(blocks: &[Block], m: &Marks) -> Vec<Item> {
    let mut out = Vec::new();
    for bi in 0..=blocks.len() {
        out.extend(
            m.gaps
                .iter()
                .filter(|g| g.0 == bi)
                .map(|&(_, hi)| Item::Gap { hi }),
        );
        if bi < blocks.len() {
            out.push(Item::Block {
                bi,
                hi: m.blocks[bi],
                shown: None,
            });
        }
    }
    out
}

/// Rows of the split view: each block beside its counterpart, so the two
/// columns stay level.
fn split_rows(old: &[Block], new: &[Block], mo: &Marks, mn: &Marks) -> Vec<[Vec<Item>; 2]> {
    let side = |blocks: &[Block], m: &Marks, bi: Option<usize>, other: Option<&Block>, col: Col| {
        let mut items = Vec::new();
        if let Some(bi) = bi {
            items.extend(
                m.gaps
                    .iter()
                    .filter(|g| g.0 == bi)
                    .map(|&(_, hi)| Item::Gap { hi }),
            );
            let hi = m.blocks[bi];
            let shown = other
                .filter(|_| hi.is_some())
                .and_then(|o| rewrite(o, &blocks[bi], col));
            items.push(Item::Block { bi, hi, shown });
        }
        items
    };
    let mut rows: Vec<[Vec<Item>; 2]> = align(old, new)
        .into_iter()
        .map(|(o, n)| {
            [
                side(old, mo, o, n.map(|n| &new[n]), Col::Old),
                side(new, mn, n, o.map(|o| &old[o]), Col::New),
            ]
        })
        .collect();
    let end = |m: &Marks, len: usize| -> Vec<Item> {
        m.gaps
            .iter()
            .filter(|g| g.0 == len)
            .map(|&(_, hi)| Item::Gap { hi })
            .collect()
    };
    rows.push([end(mo, old.len()), end(mn, new.len())]);
    rows
}

/// The view's tallest, before it scrolls on its own: most of the window.
fn max_height(ctx: &egui::Context) -> f32 {
    (ctx.content_rect().height() * 0.7).max(MAX_H)
}

/// Draw the view. Returns the hunk whose block was clicked.
pub(super) fn show(ui: &mut egui::Ui, inp: &Input, pal: &Palette, width: f32) -> Option<usize> {
    let (has_old, has_new) = (!inp.old.is_empty(), !inp.new.is_empty());
    if !has_old && !has_new {
        return None;
    }
    let split = inp.split && has_old && has_new;
    let id = egui::Id::unique(("rendered_markdown", inp.fi));
    let mut state: State = ui.ctx().data(|d| d.get_temp(id)).unwrap_or_default();
    let mut clicked = None;
    let pad = 16.0;
    let max_h = max_height(ui.ctx());
    egui::Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border_soft))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(pad as i8, 12))
        .show(ui, |ui| {
            let inner = width - pad * 2.0;
            ui.set_width(inner);
            legend(ui, inp, pal);
            ui.add_space(8.0);
            let mut area = egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(max_h)
                // The diff column grows as it's laid out, so there's no room
                // "available" below: ask for the cap, and shrink to a short doc.
                .min_scrolled_height(max_h)
                .auto_shrink([false, true]);
            if inp.sel != state.shown
                && let Some(hi) = inp.sel
                && let Some(&(_, y)) = state.tops.iter().find(|t| t.0 == hi)
            {
                area = area.vertical_scroll_offset((y - 24.0).max(0.0));
                state.shown = inp.sel;
                state.settling = Some((hi, y, 0));
            } else if let Some((hi, y, n)) = state.settling
                && let Some(&(_, now)) = state.tops.iter().find(|t| t.0 == hi)
            {
                // Blocks above it were measured since: follow where it went.
                state.settling = None;
                if (now - y).abs() > 1.0 && n < 8 && inp.sel == Some(hi) {
                    area = area.vertical_scroll_offset((now - 24.0).max(0.0));
                    state.settling = Some((hi, now, n + 1));
                }
            }
            let plan = plan(inp, split);
            let out = area.show(ui, |ui| {
                let origin = ui.cursor().top();
                let mut tops = Vec::new();
                let mut cull = Cull::new(ui);
                let none: &[Block] = &[];
                let (od, nd) = (
                    plan.old.as_deref().map_or(none, |d| d.as_slice()),
                    plan.new.as_deref().map_or(none, |d| d.as_slice()),
                );
                let sides = Sides { old: od, new: nd };
                match &plan.layout {
                    Layout::Split(rows) => {
                        state.heights.reset_for(&plan, inner, rows.len());
                        let hs = &mut state.heights.h;
                        clicked = split_view(
                            ui,
                            rows,
                            sides,
                            inp,
                            pal,
                            inner,
                            &mut tops,
                            (hs, &mut cull),
                        );
                    }
                    Layout::Column { items, old } => {
                        state.heights.reset_for(&plan, inner, items.len());
                        let blocks = if *old { od } else { nd };
                        let hs = Some((&mut state.heights.h, &mut cull));
                        clicked =
                            blocks_ui(ui, items, blocks, od, inp, pal, inner, &mut tops, true, hs);
                    }
                }
                if cull.left {
                    ui.ctx().request_repaint();
                }
                state.tops = tops.into_iter().map(|(hi, y)| (hi, y - origin)).collect();
            });
            fade_if_more(ui, &out, pal);
        });
    if state.shown.is_none() || inp.sel.is_none() {
        state.shown = inp.sel;
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, state));
    clicked
}

/// The view's heading, and what its marks mean.
fn legend(ui: &mut egui::Ui, inp: &Input, pal: &Palette) {
    use crate::diff::Decision;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Rendered")
                .font(sans_semibold(12.0))
                .color(pal.muted),
        );
        ui.add_space(6.0);
        let swatch = |ui: &mut egui::Ui, col: Color32, text: &str| {
            let (r, _) = ui.allocate_exact_size(vec2(3.0, 12.0), Sense::hover());
            ui.painter().rect_filled(r, 1.5, col);
            ui.label(egui::RichText::new(text).size(11.5).color(pal.faint));
            ui.add_space(4.0);
        };
        // The decisions this file's hunks have, undecided first.
        let mut seen: Vec<Decision> = Vec::new();
        for d in [
            Decision::Pending,
            Decision::Approve,
            Decision::Reject,
            Decision::Comment,
            Decision::Ask,
        ] {
            if inp.hunks.iter().any(|h| h.decision == d) {
                seen.push(d);
            }
        }
        for d in seen {
            let (col, text) = match d {
                Decision::Pending => (pal.blue, "undecided"),
                Decision::Approve => (pal.decision_color(d), "approved"),
                Decision::Reject => (pal.decision_color(d), "rejected"),
                Decision::Comment => (pal.decision_color(d), "commented"),
                Decision::Ask => (pal.decision_color(d), "asked"),
            };
            swatch(ui, col, text);
        }
        if !inp.notebook {
            let (r, _) = ui.allocate_exact_size(vec2(26.0, 14.0), Sense::hover());
            ui.painter().rect_filled(r, 2.0, pal.del_emph);
            ui.painter()
                .rect_filled(r.translate(vec2(30.0, 0.0)), 2.0, pal.add_emph);
            ui.add_space(30.0);
            ui.label(
                egui::RichText::new("removed / added words")
                    .size(11.5)
                    .color(pal.faint),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new("Click a marked block to select its hunk")
                    .size(11.5)
                    .color(pal.faint),
            );
        });
    });
}

/// A fade over the bottom of the view while there's more below.
fn fade_if_more<R>(ui: &egui::Ui, out: &egui::scroll_area::ScrollAreaOutput<R>, pal: &Palette) {
    let r = out.inner_rect;
    let left = out.content_size.y - r.height() - out.state.clamped_offset().y;
    if left <= 1.0 {
        return;
    }
    let h = 36.0_f32.min(left);
    let mut mesh = egui::Mesh::default();
    let top = r.bottom() - h;
    let clear = pal.surface.gamma_multiply(0.0);
    mesh.colored_vertex(pos2(r.left(), top), clear);
    mesh.colored_vertex(pos2(r.right(), top), clear);
    mesh.colored_vertex(pos2(r.left(), r.bottom()), pal.surface);
    mesh.colored_vertex(pos2(r.right(), r.bottom()), pal.surface);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(Shape::mesh(mesh));
}

/// The split view: the original beside the new version, a row per block.
#[allow(clippy::too_many_arguments)]
fn split_view(
    ui: &mut egui::Ui,
    rows: &[[Vec<Item>; 2]],
    sides: Sides,
    inp: &Input,
    pal: &Palette,
    inner: f32,
    tops: &mut Vec<(usize, f32)>,
    (heights, cull): (&mut [f32], &mut Cull),
) -> Option<usize> {
    let gap = 20.0;
    let col_w = (inner - gap) / 2.0;
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (n, label) in ["Original", "Modified"].into_iter().enumerate() {
            let (r, _) = ui.allocate_exact_size(
                vec2(col_w + if n == 0 { gap } else { 0.0 }, 16.0),
                Sense::hover(),
            );
            ui.painter().text(
                r.left_center(),
                egui::Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.5),
                pal.faint,
            );
        }
    });
    ui.add_space(6.0);
    let mut old_tops = Vec::new();
    for (ri, [left, right]) in rows.iter().enumerate() {
        if left.is_empty() && right.is_empty() {
            continue;
        }
        let top = ui.cursor().top();
        let row_guess = || {
            let col = |items: &[Item], blocks: &[Block]| -> f32 {
                items
                    .iter()
                    .map(|i| match i {
                        Item::Block { bi, .. } => guess(&blocks[*bi].kind, col_w) + 10.0,
                        Item::Removed { bi, .. } => guess(&sides.old[*bi].kind, col_w) + 10.0,
                        Item::Gap { .. } => 10.0,
                    })
                    .sum()
            };
            col(left, sides.old).max(col(right, sides.new))
        };
        if !cull.draws(top, heights[ri], row_guess) {
            // Out of sight: its room, and where its hunks are.
            let h = if heights[ri].is_nan() {
                row_guess()
            } else {
                heights[ri]
            };
            ui.allocate_exact_size(vec2(inner, h), Sense::hover());
            for (items, t) in [(left, &mut old_tops), (right, &mut *tops)] {
                for hi in items.iter().filter_map(Item::hunk) {
                    if !t.iter().any(|x| x.0 == hi) {
                        t.push((hi, top));
                    }
                }
            }
            continue;
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (n, items) in [left, right].into_iter().enumerate() {
                if n > 0 {
                    ui.add_space(gap);
                }
                // Each version has its own ids: they share a row.
                ui.push_id((ri, n), |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        let t = if n == 0 { &mut old_tops } else { &mut *tops };
                        // The first row has no space above it.
                        let blocks = if n == 0 { sides.old } else { sides.new };
                        let hit = blocks_ui(
                            ui,
                            items,
                            blocks,
                            sides.old,
                            inp,
                            pal,
                            col_w,
                            t,
                            ri == 0,
                            None,
                        );
                        clicked = clicked.or(hit);
                    });
                });
            }
        });
        heights[ri] = ui.cursor().top() - top;
    }
    // A hunk with nothing on the new side scrolls to the original's mark.
    for t in old_tops {
        if !tops.iter().any(|x| x.0 == t.0) {
            tops.push(t);
        }
    }
    clicked
}

/// The two versions' blocks, which items name by index.
#[derive(Clone, Copy)]
struct Sides<'a> {
    old: &'a [Block],
    new: &'a [Block],
}

impl Item {
    /// The hunk it's marked with.
    fn hunk(&self) -> Option<usize> {
        match self {
            Item::Block { hi, .. } => *hi,
            Item::Removed { hi, .. } | Item::Gap { hi } => Some(*hi),
        }
    }
}

/// The items of one column, of `blocks` (and of `old` for removed ones).
/// Records where each hunk's first mark is in `tops`, and returns the hunk
/// whose mark was clicked. With `cull`, items out of sight only take the room
/// they took when last drawn (`heights`).
#[allow(clippy::too_many_arguments)]
fn blocks_ui(
    ui: &mut egui::Ui,
    items: &[Item],
    blocks: &[Block],
    old: &[Block],
    inp: &Input,
    pal: &Palette,
    w: f32,
    tops: &mut Vec<(usize, f32)>,
    first: bool,
    mut cull: Option<(&mut Vec<f32>, &mut Cull)>,
) -> Option<usize> {
    let mut clicked = None;
    let note = |hi: usize, y: f32, tops: &mut Vec<(usize, f32)>| {
        if !tops.iter().any(|t| t.0 == hi) {
            tops.push((hi, y));
        }
    };
    let bar_color = |hi: usize| match inp.hunks[hi].decision {
        crate::diff::Decision::Pending => pal.blue,
        d => pal.decision_color(d),
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut first = first;
    for (n, item) in items.iter().enumerate() {
        let (b, hi, removed, bi) = match item {
            Item::Gap { hi } => {
                let hi = *hi;
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 10.0), Sense::click());
                let y = rect.center().y;
                let thick = if inp.sel == Some(hi) { 3.0 } else { 2.0 };
                ui.painter().line_segment(
                    [pos2(rect.left(), y), pos2(rect.left() + 40.0, y)],
                    Stroke::new(thick, bar_color(hi)),
                );
                note(hi, rect.top(), tops);
                if hover(resp, inp, hi, "Lines removed here").clicked() {
                    clicked = Some(hi);
                }
                continue;
            }
            Item::Block { hi, bi, .. } => (&blocks[*bi], *hi, false, *bi),
            Item::Removed { bi, hi } => (&old[*bi], Some(*hi), true, usize::MAX - n),
        };
        if !first {
            ui.add_space(match b.kind {
                Kind::Heading(1 | 2, _) => 18.0,
                Kind::Heading(..) => 14.0,
                Kind::Text {
                    bullet: Some(_), ..
                } => 4.0,
                _ => 10.0,
            });
        }
        first = false;
        let top = ui.cursor().top();
        if let Some((heights, cull)) = cull.as_mut()
            && !cull.draws(top, heights[n], || guess(&b.kind, w))
        {
            // Out of sight: its room, and where its hunk is.
            let h = if heights[n].is_nan() {
                guess(&b.kind, w)
            } else {
                heights[n]
            };
            ui.allocate_exact_size(vec2(w, h), Sense::hover());
            if let Some(hi) = hi {
                note(hi, top, tops);
            }
            continue;
        }
        let bg = ui.painter().add(Shape::Noop);
        let gone_kind;
        let kind = match item {
            Item::Block { shown: Some(k), .. } => k,
            Item::Removed { .. } => {
                gone_kind = gone(&b.kind);
                &gone_kind
            }
            _ => &b.kind,
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let indent = GUTTER + f32::from(b.depth) * 18.0 + f32::from(b.quote) * 14.0;
            ui.add_space(indent);
            ui.vertical(|ui| {
                ui.set_width((w - indent).max(40.0));
                draw(ui, b, kind, pal, inp.syntax_theme);
            });
        });
        let rect = Rect::from_min_max(
            pos2(ui.min_rect().left(), top),
            pos2(ui.min_rect().left() + w, ui.cursor().top()),
        );
        if let Some((heights, _)) = cull.as_mut() {
            heights[n] = rect.height();
        }
        for q in 0..b.quote {
            let x = rect.left() + GUTTER + f32::from(b.depth) * 18.0 + f32::from(q) * 14.0 + 3.0;
            ui.painter()
                .vline(x, rect.y_range(), Stroke::new(2.0, pal.border));
        }
        let Some(hi) = hi else {
            continue;
        };
        let selected = inp.sel == Some(hi);
        let fill = match (removed, selected) {
            (true, _) => Some(pal.del_bg),
            (false, true) => Some(pal.subtle),
            _ => None,
        };
        if let Some(fill) = fill {
            ui.painter().set(
                bg,
                Shape::rect_filled(rect.expand2(vec2(0.0, 3.0)), 4.0, fill),
            );
        }
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(rect.left() + 2.0, rect.top()),
                vec2(if selected { 4.0 } else { 3.0 }, rect.height()),
            ),
            1.5,
            bar_color(hi),
        );
        note(hi, rect.top(), tops);
        let resp = ui.interact(
            rect,
            ui.scope_id().with(("rendered_block", bi)),
            Sense::click(),
        );
        let what = if removed {
            "Removed here"
        } else {
            "Changed here"
        };
        if hover(resp, inp, hi, what).clicked() {
            clicked = Some(hi);
        }
    }
    clicked
}

/// A marked spot's pointer and tooltip.
fn hover(resp: egui::Response, inp: &Input, hi: usize, what: &str) -> egui::Response {
    let total = inp.hunks.len();
    let state = match inp.hunks[hi].decision {
        crate::diff::Decision::Pending => "undecided",
        crate::diff::Decision::Approve => "approved",
        crate::diff::Decision::Reject => "rejected",
        crate::diff::Decision::Comment => "commented",
        crate::diff::Decision::Ask => "asked about",
    };
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{what}: hunk {}/{total}, {state}. Click to select it.",
            hi + 1
        ))
}

/// One block's content.
/// Block `b`'s content, drawn as `kind`: its own, or a changed or removed
/// version of it.
fn draw(ui: &mut egui::Ui, b: &Block, kind: &Kind, pal: &Palette, theme: Option<&str>) {
    let w = ui.available_width();
    match kind {
        Kind::Heading(level, spans) => {
            let size = match level {
                1 => 21.0,
                2 => 17.5,
                3 => 15.0,
                _ => BODY,
            };
            let job = layout(spans, size, true, pal.text, pal, w);
            ui.add(egui::Label::new(job).wrap().selectable(false));
            if *level <= 2 {
                ui.add_space(5.0);
                let (r, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
                ui.painter()
                    .hline(r.x_range(), r.center().y, Stroke::new(1.0, pal.border_soft));
            }
        }
        Kind::Text { bullet, spans } => {
            let color = if b.quote > 0 { pal.muted } else { pal.text };
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if let Some(mark) = bullet {
                    ui.add_sized(
                        [22.0, 18.0],
                        egui::Label::new(egui::RichText::new(mark).size(BODY).color(pal.faint))
                            .selectable(false),
                    );
                }
                let job = layout(spans, BODY, false, color, pal, ui.available_width());
                ui.add(egui::Label::new(job).wrap().selectable(false));
            });
        }
        Kind::Code { lang, text } => {
            let lines: Vec<&str> = text.lines().collect();
            super::markdown::code_block_lang(ui, &lines, lang, pal, theme);
        }
        Kind::Table(rows) => {
            egui::Grid::new(ui.scope_id().with("table"))
                .striped(true)
                .spacing(vec2(18.0, 6.0))
                .show(ui, |ui| {
                    for (ri, row) in rows.iter().enumerate() {
                        for c in row {
                            // A cell keeps to one line, and its column grows to fit.
                            let job = layout(c, BODY - 0.5, ri == 0, pal.text, pal, f32::INFINITY);
                            ui.add(
                                egui::Label::new(job)
                                    .wrap_mode(egui::TextWrapMode::Extend)
                                    .selectable(false),
                            );
                        }
                        ui.end_row();
                    }
                });
        }
        Kind::Cell { label, change } => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    egui::RichText::new(label)
                        .font(mono_light(11.5))
                        .color(pal.faint),
                );
                match change {
                    Some(CellChange::Added) => {
                        ui.label(egui::RichText::new("new cell").size(11.5).color(pal.green));
                    }
                    Some(CellChange::Changed) => {
                        ui.label(egui::RichText::new("changed").size(11.5).color(pal.amber));
                    }
                    Some(CellChange::Removed) => {
                        ui.label(
                            egui::RichText::new("removed cell")
                                .size(11.5)
                                .color(pal.red),
                        );
                    }
                    None => {}
                }
            });
        }
        Kind::CodeDiff(rows) => {
            egui::Frame::new()
                .fill(pal.canvas)
                .stroke(Stroke::new(1.0, pal.border_soft))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(0, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (sign, line) in rows {
                        let (bg, fg) = match sign {
                            '+' => (pal.add_bg, pal.text),
                            '-' => (pal.del_bg, pal.text),
                            _ => (Color32::TRANSPARENT, pal.muted),
                        };
                        egui::Frame::new()
                            .fill(bg)
                            .inner_margin(egui::Margin::symmetric(12, 1))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("{sign} {line}"))
                                            .font(FontId::monospace(11.5))
                                            .color(fg),
                                    )
                                    .wrap()
                                    .selectable(false),
                                );
                            });
                    }
                });
        }
        Kind::Output(text) => {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(FontId::monospace(11.5))
                        .color(pal.muted),
                )
                .wrap()
                .selectable(false),
            );
        }
        Kind::Picture(bytes) => super::preview::picture(ui, bytes, w.min(640.0), pal),
        Kind::PictureChange(old, new) => {
            let half = ((w - 16.0) / 2.0).min(480.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                for (label, bytes) in [("Before", old), ("After", new)] {
                    ui.vertical(|ui| {
                        ui.set_width(half);
                        ui.label(egui::RichText::new(label).size(11.5).color(pal.faint));
                        ui.add_space(4.0);
                        if bytes.is_empty() {
                            ui.label(
                                egui::RichText::new("no picture")
                                    .size(12.0)
                                    .color(pal.faint),
                            );
                        } else {
                            super::preview::picture(ui, bytes, half, pal);
                        }
                    });
                }
            });
        }
        Kind::Rule => {
            let (r, _) = ui.allocate_exact_size(vec2(w, 9.0), Sense::hover());
            ui.painter()
                .hline(r.x_range(), r.center().y, Stroke::new(1.0, pal.border));
        }
    }
}

/// Styled text for spans, wrapping at `w`.
fn layout(
    spans: &[Span],
    size: f32,
    bold: bool,
    color: Color32,
    pal: &Palette,
    w: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = w;
    for s in spans {
        let st = s.style;
        let font = if st.code {
            mono_light(size - 1.0)
        } else if bold || st.bold {
            sans_semibold(size)
        } else {
            FontId::proportional(size)
        };
        let fg = match st.mark {
            Mark::Gone => pal.muted,
            _ if st.link => pal.blue,
            _ => color,
        };
        let background = match st.mark {
            Mark::Ins => pal.add_emph,
            Mark::Del => pal.del_emph,
            _ if st.code => pal.subtle,
            _ => Color32::TRANSPARENT,
        };
        let struck = st.strike || matches!(st.mark, Mark::Del | Mark::Gone);
        job.append(
            &s.text,
            0.0,
            TextFormat {
                font_id: font,
                color: fg,
                italics: st.italic,
                background,
                strikethrough: if struck {
                    Stroke::new(1.0, fg)
                } else {
                    Stroke::NONE
                },
                ..Default::default()
            },
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{Decision, Hunk};

    fn text(b: &Block) -> String {
        match &b.kind {
            Kind::Heading(_, s) | Kind::Text { spans: s, .. } => {
                s.iter().map(|s| s.text.as_str()).collect()
            }
            Kind::Code { text, .. } => text.clone(),
            Kind::Table(rows) => format!("{} rows", rows.len()),
            Kind::Rule => "---".into(),
            Kind::Cell { label, change } => format!("{label} {change:?}"),
            Kind::CodeDiff(rows) => rows.iter().map(|(s, l)| format!("{s}{l}\n")).collect(),
            Kind::Output(t) => t.clone(),
            Kind::Picture(b) => format!("{} bytes", b.len()),
            Kind::PictureChange(a, b) => format!("{} -> {} bytes", a.len(), b.len()),
        }
    }

    const DOC: &str = "---\ntitle: Notes\n---\n\n# Title\n\nOne **bold** line\nwrapped here.\n\n- first\n- second\n  - nested\n\n1. one\n2. two\n\n> quoted\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n";

    #[test]
    fn blocks_keep_their_lines_and_nesting() {
        let blocks = parse(DOC);
        let got: Vec<_> = blocks
            .iter()
            .map(|b| (b.lines.clone(), b.depth, b.quote, text(b)))
            .collect();
        assert_eq!(
            got,
            [
                (0..3, 0, 0, "title: Notes".to_owned()),
                (4..5, 0, 0, "Title".into()),
                (6..8, 0, 0, "One bold line wrapped here.".into()),
                (9..10, 1, 0, "first".into()),
                (10..11, 1, 0, "second".into()),
                (11..12, 2, 0, "nested".into()),
                (13..14, 1, 0, "one".into()),
                (14..15, 1, 0, "two".into()),
                (16..17, 0, 1, "quoted".into()),
                (18..21, 0, 0, "fn main() {}".into()),
                (22..25, 0, 0, "2 rows".into()),
                (26..27, 0, 0, "---".into()),
            ]
        );
        let bullets: Vec<_> = blocks
            .iter()
            .filter_map(|b| match &b.kind {
                Kind::Text {
                    bullet: Some(m), ..
                } => Some(m.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(bullets, ["•", "•", "•", "1.", "2."]);
        let Kind::Text { spans, .. } = &blocks[2].kind else {
            panic!("not text");
        };
        assert!(spans[1].style.bold && spans[1].text == "bold");
    }

    /// A notebook with one cell per `(type, id, source)`.
    fn nb(cells: &[(&str, Option<&str>, &str)]) -> String {
        let cells: Vec<serde_json::Value> = cells
            .iter()
            .map(|(t, id, src)| {
                let mut c = serde_json::json!({
                    "cell_type": t, "metadata": {}, "source": src,
                });
                if let Some(id) = id {
                    c["id"] = (*id).into();
                }
                if *t == "code" {
                    c["execution_count"] = 1.into();
                    c["outputs"] = serde_json::json!([
                        {"output_type": "stream", "name": "stdout", "text": ["ok\n"]}
                    ]);
                }
                c
            })
            .collect();
        serde_json::to_string_pretty(&serde_json::json!({
            "cells": cells, "metadata": {}, "nbformat": 4, "nbformat_minor": 5
        }))
        .unwrap()
    }

    #[test]
    fn notebook_cells_show_what_changed() {
        let old = nb(&[
            ("markdown", None, "# Load"),
            ("code", None, "x = 1\nprint(x)"),
        ]);
        let new = nb(&[
            ("markdown", None, "# Load"),
            ("code", None, "x = 2\nprint(x)"),
            ("code", None, "y = x * 2"),
        ]);
        let blocks = notebook_blocks(&new, Some(&old));
        let got: Vec<String> = blocks.iter().map(text).collect();
        assert_eq!(
            got,
            [
                "Markdown None",
                "Load",
                "In [1] Some(Changed)",
                "-x = 1\n+x = 2\n print(x)\n",
                "ok",
                "In [1] Some(Added)",
                "y = x * 2",
                "ok",
            ]
        );
        // Every block of a cell sits on that cell's lines of the JSON.
        assert_eq!(blocks[2].lines, blocks[4].lines);
        assert!(blocks[1].lines.end <= blocks[2].lines.start);
        // Without the original, nothing is labelled as changed.
        assert!(notebook_blocks(&new, None).iter().all(|b| !matches!(
            b.kind,
            Kind::Cell {
                change: Some(_),
                ..
            }
        )));
    }

    /// What a span list says, with `[+added]` and `[-removed]` words.
    fn shown(spans: &[Span]) -> String {
        spans
            .iter()
            .map(|s| match s.style.mark {
                Mark::Ins => format!("[+{}]", s.text),
                Mark::Del => format!("[-{}]", s.text),
                Mark::Gone => format!("[~{}]", s.text),
                Mark::None => s.text.clone(),
            })
            .collect()
    }

    fn spans(blocks: &[Block], i: usize) -> &[Span] {
        match &blocks[i].kind {
            Kind::Heading(_, s) | Kind::Text { spans: s, .. } => s,
            k => panic!("not text: {k:?}"),
        }
    }

    #[test]
    fn changed_words_are_marked_for_each_column() {
        let old = parse("It hands out **tokens** at a fixed rate.\n");
        let new = parse("It hands out **tokens** at a steady rate, one each.\n");
        let (a, b) = (spans(&old, 0), spans(&new, 0));
        assert_eq!(
            shown(&word_diff(a, b, Col::One).unwrap()),
            "It hands out tokens at a [-fixed][+steady rate, one] [-rate.][+each.]"
        );
        assert_eq!(
            shown(&word_diff(a, b, Col::New).unwrap()),
            "It hands out tokens at a [+steady rate, one] [+each.]"
        );
        assert_eq!(
            shown(&word_diff(a, b, Col::Old).unwrap()),
            "It hands out tokens at a [-fixed] [-rate.]"
        );
        // The bold word keeps its style.
        let w = word_diff(a, b, Col::New).unwrap();
        assert!(w.iter().any(|s| s.text == "tokens" && s.style.bold));
        // Nothing changed, or everything did: no marks.
        assert_eq!(word_diff(a, a, Col::One), None);
        let other = parse("Something else entirely.\n");
        assert_eq!(word_diff(a, spans(&other, 0), Col::One), None);
    }

    #[test]
    fn one_column_shows_removed_blocks_where_they_were() {
        let old = "# T\n\nKeep.\n\n## Gone\n\nAll of this.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let new = "# T\n\nKeep.\n\n- added\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n";
        let (ob, nb) = (parse(old), parse(new));
        // One hunk over everything after "Keep.".
        let hunks = [hunk(4..11, 4..10, Decision::Pending)];
        let (mo, mn) = (marks(&ob, &hunks, true), marks(&nb, &hunks, false));
        let items = one_column(&ob, &nb, &mo, &mn);
        let got: Vec<String> = items
            .iter()
            .map(|i| match i {
                Item::Block {
                    bi,
                    shown: Some(Kind::Table(rows)),
                    ..
                } => {
                    let last = rows.last().unwrap();
                    format!("table {}: {}", text(&nb[*bi]), shown(&last[0]))
                }
                Item::Block { bi, .. } => text(&nb[*bi]),
                Item::Removed { bi, .. } => format!("removed {}", text(&ob[*bi])),
                Item::Gap { hi } => format!("gap {hi}"),
            })
            .collect();
        assert_eq!(
            got,
            [
                "T",
                "Keep.",
                "removed Gone",
                "removed All of this.",
                "added",
                // The table is the same table with a row more, not a new one.
                "table 3 rows: [+3]",
            ]
        );
    }

    #[test]
    fn split_rows_keep_counterparts_level() {
        let old = parse("# A\n\nOne.\n\nTwo.\n");
        let new = parse("# A\n\nTwo.\n\nThree.\n");
        let rows: Vec<(Option<usize>, Option<usize>)> = align(&old, &new);
        assert_eq!(
            rows,
            [
                (Some(0), Some(0)),
                (Some(1), None),
                (Some(2), Some(1)),
                (None, Some(2))
            ]
        );
    }

    #[test]
    fn notebooks_show_removed_cells_and_changed_outputs() {
        use crate::preview::notebook::Output;
        let old = nb(&[
            ("markdown", Some("a"), "# Load"),
            ("code", Some("b"), "x = 1"),
            ("code", Some("c"), "y = 2"),
        ]);
        let new = nb(&[
            ("markdown", Some("a"), "# Load"),
            ("code", Some("c"), "y = 2"),
        ]);
        let got: Vec<String> = notebook_blocks(&new, Some(&old)).iter().map(text).collect();
        assert_eq!(
            got,
            [
                "Markdown None",
                "Load",
                "In [1] Some(Removed)",
                "-x = 1\n",
                "In [1] None",
                "y = 2",
                "ok",
            ]
        );
        // A text output that changed shows as a diff; a picture, before and after.
        let o = |t: &str, png: &[u8]| vec![Output::Text(t.into()), Output::Png(png.to_vec())];
        let got: Vec<String> = outputs(&o("2\n", b"B"), Some(&o("1\n", b"A")))
            .iter()
            .map(|k| {
                text(&Block {
                    lines: 0..0,
                    depth: 0,
                    quote: 0,
                    kind: k.clone(),
                })
            })
            .collect();
        assert_eq!(got, ["-1\n+2\n", "1 -> 1 bytes"]);
        // Unchanged outputs show as they are.
        assert_eq!(
            outputs(&o("1\n", b"A"), Some(&o("1\n", b"A")))[1],
            Kind::Picture(std::sync::Arc::new(b"A".to_vec()))
        );
    }

    #[test]
    fn cells_pair_by_id_when_all_have_one() {
        use crate::preview::notebook::read;
        let old = read(&nb(&[("code", Some("a"), "1"), ("code", Some("b"), "2")])).unwrap();
        let new = read(&nb(&[("code", Some("b"), "2"), ("code", Some("c"), "1")])).unwrap();
        assert_eq!(pair(&old.cells, &new.cells), [Some(1), None]);
    }

    fn hunk(old: Range<usize>, new: Range<usize>, d: Decision) -> Hunk {
        let mut h = Hunk::placeholder("", String::new());
        (h.old, h.new, h.decision) = (old, new, d);
        h
    }

    #[test]
    fn hunks_mark_the_blocks_they_touch_and_gaps_where_lines_went() {
        let blocks = parse(DOC);
        let hunks = [
            hunk(6..7, 6..8, Decision::Approve),
            // Lines removed just before the quote.
            hunk(15..17, 16..16, Decision::Pending),
            // A placeholder (mode change) marks nothing.
            hunk(0..0, 0..0, Decision::Pending),
        ];
        let m = marks(&blocks, &hunks, false);
        assert_eq!(m.blocks[2], Some(0));
        assert_eq!(m.blocks.iter().flatten().count(), 1);
        assert_eq!(m.gaps, [(8, 1)]);
        // On the old side the removed lines include the quote.
        let m = marks(&blocks, &hunks, true);
        assert_eq!(m.blocks[7..9], [None, Some(1)]);
    }
}

#[cfg(test)]
mod bench;
