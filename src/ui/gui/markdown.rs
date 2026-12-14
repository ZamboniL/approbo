// SPDX-License-Identifier: GPL-3.0-or-later
//! Just enough Markdown for what people and agents write in a turn: headings,
//! lists, quotes, fenced code, tables, and `code`, **bold** and [links](..) inside
//! a line. Line breaks are kept, as chat shows them.

use super::theme::{Palette, mono_light, sans_semibold};
use eframe::egui::{self, Color32, FontId, Stroke, TextFormat, text::LayoutJob};
use lru::LruCache;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::Arc;

/// Size of body text.
const BODY: f32 = 13.0;

/// Draw `text` as Markdown, filling the width.
pub(super) fn show(ui: &mut egui::Ui, text: &str, pal: &Palette) {
    let mut lines = text.lines().peekable();
    let mut gap = false;
    let mut first = true;
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if t.is_empty() {
            gap = true;
            continue;
        }
        if !first && gap {
            ui.add_space(6.0);
        }
        first = false;
        gap = false;
        if let Some((fence, lang)) = open_code_fence(t) {
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if is_closing_code_fence(l, fence) {
                    break;
                }
                code.push(l);
            }
            code_block_lang(ui, &code, lang, pal);
            continue;
        }
        if t.starts_with('|') {
            let mut rows = vec![t];
            while let Some(l) = lines.next_if(|l| l.trim_start().starts_with('|')) {
                rows.push(l.trim_start());
            }
            let rows: Vec<_> = rows.into_iter().filter(|r| !is_rule_row(r)).collect();
            code_block(ui, &rows, pal);
            continue;
        }
        let hashes = t.len() - t.trim_start_matches('#').len();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            let size = match hashes {
                1 => 16.0,
                2 => 14.5,
                _ => 13.5,
            };
            ui.add_space(2.0);
            let mut job = LayoutJob::default();
            inline(
                &mut job,
                t[hashes..].trim(),
                sans_semibold(size),
                pal.text,
                pal,
            );
            ui.add(egui::Label::new(job).wrap().selectable(true));
            continue;
        }
        if let Some(q) = t.strip_prefix('>') {
            let mut job = LayoutJob::default();
            inline(
                &mut job,
                q.trim(),
                FontId::proportional(BODY),
                pal.muted,
                pal,
            );
            let r = ui
                .horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.add(egui::Label::new(job).wrap().selectable(true));
                })
                .response;
            ui.painter().vline(
                r.rect.left() + 2.0,
                r.rect.y_range(),
                Stroke::new(2.0, pal.border),
            );
            continue;
        }
        let indent = (line.len() - t.len()) as f32 * 4.0;
        if let Some((mark, rest)) = list_item(t) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(indent + 4.0);
                ui.add_sized(
                    [18.0, 16.0],
                    egui::Label::new(egui::RichText::new(mark).size(BODY).color(pal.faint)),
                );
                let mut job = LayoutJob::default();
                inline(&mut job, rest, FontId::proportional(BODY), pal.text, pal);
                ui.add(egui::Label::new(job).wrap().selectable(true));
            });
            continue;
        }
        let mut job = LayoutJob::default();
        inline(&mut job, t, FontId::proportional(BODY), pal.text, pal);
        ui.add(egui::Label::new(job).wrap().selectable(true));
    }
}

/// A recessed monospace block (plain text).
pub(super) fn code_block<S: AsRef<str>>(ui: &mut egui::Ui, lines: &[S], pal: &Palette) {
    code_block_lang(ui, lines, "", pal);
}

/// A recessed monospace block, syntax-highlighted with giallo when `lang` is a
/// recognized language tag.
fn code_block_lang<S: AsRef<str>>(ui: &mut egui::Ui, lines: &[S], lang: &str, pal: &Palette) {
    egui::Frame::new()
        .fill(pal.canvas)
        .stroke(Stroke::new(1.0, pal.border_soft))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            let text = lines
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(job) = highlighted_code_job(lang, &text, pal) {
                ui.add(egui::Label::new(job).wrap().selectable(true));
            } else {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(text)
                            .font(FontId::monospace(11.5))
                            .color(pal.muted),
                    )
                    .wrap()
                    .selectable(true),
                );
            }
        });
}

thread_local! {
    static SNIPPET_CACHE: RefCell<LruCache<u64, Option<Arc<LayoutJob>>>> =
        RefCell::new(LruCache::new(NonZeroUsize::new(128).unwrap()));
}

fn highlighted_code_job(lang: &str, code: &str, pal: &Palette) -> Option<Arc<LayoutJob>> {
    let lang = lang.trim();
    if lang.is_empty() || code.is_empty() {
        return None;
    }
    let mut h = DefaultHasher::new();
    lang.hash(&mut h);
    pal.is_light.hash(&mut h);
    code.hash(&mut h);
    let key = h.finish();

    SNIPPET_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let theme = if pal.is_light {
            Some(crate::settings::DEFAULT_LIGHT_THEME)
        } else {
            None
        };
        let job = crate::highlight::registry()
            .highlight_snippet(lang, code, theme)
            .map(|hl_lines| {
                let mut job = LayoutJob::default();
                let font = FontId::monospace(11.5);
                for (i, line) in hl_lines.iter().enumerate() {
                    if i > 0 {
                        job.append(
                            "\n",
                            0.0,
                            TextFormat {
                                font_id: font.clone(),
                                color: pal.muted,
                                ..Default::default()
                            },
                        );
                    }
                    for sp in line {
                        let [r, g, b] = sp.rgb;
                        job.append(
                            &sp.text,
                            0.0,
                            TextFormat {
                                font_id: font.clone(),
                                color: Color32::from_rgb(r, g, b),
                                italics: sp.italic,
                                underline: if sp.underline {
                                    Stroke::new(1.0, Color32::from_rgb(r, g, b))
                                } else {
                                    Stroke::NONE
                                },
                                ..Default::default()
                            },
                        );
                    }
                }
                Arc::new(job)
            });
        cache.put(key, job.clone());
        job
    })
}

/// The separator under a table's header: `|---|:--:|`.
fn is_rule_row(r: &str) -> bool {
    r.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// A bullet or numbered item: its mark and the rest of the line.
fn list_item(t: &str) -> Option<(String, &str)> {
    for b in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(b) {
            return Some(("•".into(), rest));
        }
    }
    let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && digits <= 3 {
        let rest = &t[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{}.", &t[..digits]), rest));
        }
    }
    None
}

/// One line of prose with its `code`, **bold** and [links](url), into `job`.
fn inline(job: &mut LayoutJob, text: &str, font: FontId, color: Color32, pal: &Palette) {
    job.wrap.max_width = f32::INFINITY;
    let plain = TextFormat::simple(font.clone(), color);
    let bold = TextFormat::simple(
        sans_semibold(font.size),
        if color == pal.text { pal.text } else { color },
    );
    let code = TextFormat {
        background: pal.subtle,
        ..TextFormat::simple(mono_light(font.size - 1.0), pal.text)
    };
    let mut rest = text;
    let mut buf = String::new();
    let flush = |job: &mut LayoutJob, buf: &mut String| {
        if !buf.is_empty() {
            job.append(buf, 0.0, plain.clone());
            buf.clear();
        }
    };
    while let Some(c) = rest.chars().next() {
        if c == '`'
            && let Some(end) = rest[1..].find('`')
        {
            flush(job, &mut buf);
            job.append(&rest[1..=end], 0.0, code.clone());
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with("**")
            && let Some(end) = rest[2..].find("**")
            && end > 0
        {
            flush(job, &mut buf);
            job.append(&rest[2..2 + end], 0.0, bold.clone());
            rest = &rest[end + 4..];
            continue;
        }
        if c == '['
            && let Some(close) = rest[1..].find(']')
            && !rest[1..1 + close].contains('[')
            && rest[1 + close + 1..].starts_with('(')
            && let Some(end) = rest[1 + close + 2..].find(')')
        {
            buf.push_str(&rest[1..1 + close]);
            rest = &rest[1 + close + 2 + end + 1..];
            continue;
        }
        buf.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(job, &mut buf);
}

/// If `trimmed` opens a backtick code fence (3+ backticks with no backticks in the
/// info string), returns `(fence_len, lang)`.
fn open_code_fence(trimmed: &str) -> Option<(usize, &str)> {
    let fence = trimmed.bytes().take_while(|&b| b == b'`').count();
    if fence < 3 {
        return None;
    }
    let info = &trimmed[fence..];
    if info.contains('`') {
        return None;
    }
    let lang = info.split_whitespace().next().unwrap_or("");
    Some((fence, lang))
}

/// Whether `line` closes a backtick code fence of length `fence`: at least `fence`
/// leading backticks followed only by optional whitespace.
fn is_closing_code_fence(line: &str, fence: usize) -> bool {
    let trimmed = line.trim_start();
    let n = trimmed.bytes().take_while(|&b| b == b'`').count();
    n >= fence && trimmed[n..].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_link_does_not_span_unrelated_brackets() {
        let pal = Palette::GRAPHITE;
        let mut job = LayoutJob::default();
        inline(
            &mut job,
            "See [1] and arr[0] in [docs](https://example.com) now",
            FontId::proportional(BODY),
            pal.text,
            &pal,
        );
        assert_eq!(job.text, "See [1] and arr[0] in docs now");
    }

    #[test]
    fn code_fence_rejects_inline_triple_backticks_and_nonempty_close() {
        assert_eq!(open_code_fence("```foo```"), None);
        assert_eq!(open_code_fence("```rust"), Some((3, "rust")));
        assert_eq!(open_code_fence("````"), Some((4, "")));
        assert!(!is_closing_code_fence("```x", 3));
        assert!(!is_closing_code_fence("``", 3));
        assert!(is_closing_code_fence("```", 3));
        assert!(is_closing_code_fence("  ````  ", 3));
    }

    #[test]
    fn reads_list_items() {
        assert_eq!(list_item("- a"), Some(("•".into(), "a")));
        assert_eq!(list_item("12. b"), Some(("12.".into(), "b")));
        assert_eq!(list_item("2024 was"), None);
        assert_eq!(list_item("-x"), None);
    }

    #[test]
    fn styles_inline_spans() {
        let pal = Palette::GRAPHITE;
        let mut job = LayoutJob::default();
        inline(
            &mut job,
            "run `cargo test` on **all** [docs](http://x) now",
            FontId::proportional(BODY),
            pal.text,
            &pal,
        );
        assert_eq!(job.text, "run cargo test on all docs now");
        assert_eq!(job.sections.len(), 5);
        assert!(is_rule_row("|---|:-:|"));
        assert!(!is_rule_row("| a |"));
    }
}
