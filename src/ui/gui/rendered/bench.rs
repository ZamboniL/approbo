// SPDX-License-Identifier: GPL-3.0-or-later
//! A benchmark of the rendered view (`P`), headless: it draws the view into an
//! egui context with no window, frame after frame, and times each stage of a
//! frame on generated Markdown documents and notebooks of a few sizes.
//!
//! ```sh
//! cargo test --release --bin approbo rendered_view_bench -- --ignored --nocapture
//! ```
//!
//! `APPROBO_RENDER_BENCH=big` runs only the fixtures whose name contains `big`,
//! and `APPROBO_RENDER_FRAMES=N` sets how many frames each measurement takes
//! (default 40). The numbers are medians in milliseconds, comparable only on the
//! same machine.

use super::super::headless::{self, context, median, time};
use super::*;
use crate::diff::{Decision, Hunk};
use std::fmt::Write as _;
use std::time::Instant;

/// Width the view is given, as the diff column gives it.
const WIDTH: f32 = 1200.0;

struct Fixture {
    name: &'static str,
    old: String,
    new: String,
    hunks: Vec<Hunk>,
    notebook: bool,
}

/// Deterministic word salad: the `n`th word of a sentence seeded with `seed`.
fn word(seed: usize, n: usize) -> &'static str {
    const WORDS: &[&str] = &[
        "review", "hunk", "agent", "window", "change", "diff", "file", "render", "block", "table",
        "approve", "reject", "comment", "scroll", "layout", "galley", "cache", "frame", "paint",
        "marker", "notebook", "cell", "output", "theme", "syntax",
    ];
    WORDS[(seed.wrapping_mul(31) + n.wrapping_mul(17) + n * n) % WORDS.len()]
}

fn sentence(seed: usize, words: usize) -> String {
    let mut s = String::new();
    for n in 0..words {
        if n > 0 {
            s.push(' ');
        }
        let w = word(seed, n);
        match (seed + n) % 23 {
            3 => write!(s, "**{w}**").unwrap(),
            7 => write!(s, "`{w}()`").unwrap(),
            11 => write!(s, "[{w}](https://example.com/{w})").unwrap(),
            17 => write!(s, "*{w}*").unwrap(),
            _ => s.push_str(w),
        }
    }
    s.push('.');
    s
}

/// A Markdown document of `sections` sections. `edited` makes the new version:
/// some paragraphs reworded, some added, list items dropped and code changed.
fn markdown(sections: usize, edited: bool) -> String {
    let mut s = String::from("# Generated document\n\nAn intro paragraph.\n\n");
    for i in 0..sections {
        writeln!(s, "## Section {i}\n").unwrap();
        for p in 0..3 {
            let seed = i * 7 + p;
            let mut text = sentence(seed, 40 + (seed % 30));
            if edited && p == 1 && i % 7 == 0 {
                text = text.replacen(word(seed, 2), "reworded", 1) + " An added clause.";
            }
            writeln!(s, "{text}\n").unwrap();
        }
        if edited && i % 11 == 0 {
            writeln!(s, "{}\n", sentence(i * 1000, 30)).unwrap();
        }
        for item in 0..5 {
            if edited && i % 13 == 0 && item == 2 {
                continue;
            }
            writeln!(s, "- {}", sentence(i * 5 + item, 12)).unwrap();
        }
        s.push('\n');
        if i % 3 == 0 {
            s.push_str("```rust\n");
            for l in 0..15 {
                let changed = edited && i % 9 == 0 && l == 4;
                let v = if changed { "new_value" } else { "value" };
                writeln!(s, "    let {v}_{i}_{l} = compute({l}, \"{}\");", word(i, l)).unwrap();
            }
            s.push_str("```\n\n");
        }
        if i % 5 == 0 {
            s.push_str("| Name | Kind | Count | Notes |\n|---|---|---|---|\n");
            for r in 0..6 {
                let n = if edited && i % 10 == 0 && r == 3 {
                    99
                } else {
                    r * i
                };
                writeln!(
                    s,
                    "| {} | {} | {n} | {} |",
                    word(i, r),
                    word(r, i),
                    sentence(r + i, 5)
                )
                .unwrap();
            }
            s.push('\n');
        }
    }
    s
}

/// A notebook of `cells` cells, alternating Markdown and code with outputs.
fn notebook(cells: usize, edited: bool) -> String {
    let cells: Vec<serde_json::Value> = (0..cells)
        .map(|i| {
            if i % 2 == 0 {
                let mut src = format!("## Step {i}\n\n{}", sentence(i, 50));
                if edited && i % 10 == 0 {
                    src.push_str(" Reworded.");
                }
                serde_json::json!({
                    "cell_type": "markdown", "metadata": {}, "id": format!("c{i}"),
                    "source": src,
                })
            } else {
                let src: Vec<String> = (0..12)
                    .map(|l| {
                        let v = if edited && i % 7 == 1 && l == 3 { "y" } else { "x" };
                        format!("{v}_{l} = compute({i}, {l})  # {}\n", word(i, l))
                    })
                    .collect();
                serde_json::json!({
                    "cell_type": "code", "metadata": {}, "id": format!("c{i}"),
                    "execution_count": i, "source": src,
                    "outputs": [{"output_type": "stream", "name": "stdout",
                        "text": (0..6).map(|l| format!("line {l} of cell {i}\n")).collect::<Vec<_>>()}],
                })
            }
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "cells": cells, "metadata": {}, "nbformat": 4, "nbformat_minor": 5
    }))
    .unwrap()
}

/// The hunks between two texts, as the diff loader makes them: one per group of
/// changed lines, with no context.
fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let d = similar::TextDiff::from_lines(old, new);
    d.grouped_ops(0)
        .into_iter()
        .enumerate()
        .map(|(i, g)| {
            let (first, last) = (g.first().unwrap(), g.last().unwrap());
            let mut h = Hunk::placeholder("", String::new());
            h.old = first.old_range().start..last.old_range().end;
            h.new = first.new_range().start..last.new_range().end;
            h.decision = [Decision::Pending, Decision::Approve, Decision::Reject][i % 3];
            h
        })
        .collect()
}

fn fixture(name: &'static str, size: usize, notebook_doc: bool) -> Fixture {
    let (old, new) = if notebook_doc {
        (notebook(size, false), notebook(size, true))
    } else {
        (markdown(size, false), markdown(size, true))
    };
    let hunks = hunks(&old, &new);
    Fixture {
        name,
        old,
        new,
        hunks,
        notebook: notebook_doc,
    }
}

fn fixtures() -> Vec<Fixture> {
    vec![
        fixture("readme", 15, false),
        fixture("guide", 120, false),
        fixture("big", 600, false),
        fixture("notebook", 200, true),
        fixture("big-notebook", 1000, true),
    ]
}

/// One frame of the view: (update, tessellate, triangles, asked for another).
fn frame(ctx: &egui::Context, inp: &Input, t: f64) -> (f64, f64, usize, bool) {
    let pal = super::super::theme::Palette::GRAPHITE;
    let f = headless::frame(ctx, t, |ui| {
        show(ui, inp, &pal, WIDTH);
    });
    (f.update, f.tess, f.triangles, f.again)
}

/// Frames until the view stops asking for more: how many, and their time.
fn settle(ctx: &egui::Context, inp: &Input, t: &mut f64) -> (usize, f64) {
    let start = Instant::now();
    for i in 1..=5000 {
        *t += 1.0 / 60.0;
        if !frame(ctx, inp, *t).3 {
            return (i, start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    (5000, start.elapsed().as_secs_f64() * 1000.0)
}

/// Warm frames of `inp`: (update, tessellate, triangles).
fn frames(ctx: &egui::Context, inp: &Input, n: usize, t: &mut f64) -> (f64, f64, usize) {
    let (mut up, mut te, mut tris) = (Vec::new(), Vec::new(), 0);
    for _ in 0..n {
        *t += 1.0 / 60.0;
        let (u, s, k, _) = frame(ctx, inp, *t);
        up.push(u);
        te.push(s);
        tris = k;
    }
    (median(up), median(te), tris)
}

#[test]
#[ignore = "a benchmark: run with --release --ignored --nocapture"]
fn rendered_view_bench() {
    let only = std::env::var("APPROBO_RENDER_BENCH").unwrap_or_default();
    let n: usize = std::env::var("APPROBO_RENDER_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40);
    // The grammars load the first time anything is highlighted, once per run:
    // not a cost of the view, and the diff has usually paid it already.
    crate::highlight::registry().highlight_snippet("rust", "let x = 1;", None);
    let mut report = String::new();
    for fx in fixtures().iter().filter(|f| f.name.contains(&only)) {
        let (old, new) = (fx.old.as_bytes(), fx.new.as_bytes());
        let blocks = if fx.notebook {
            notebook_blocks(&fx.new, Some(&fx.old)).len()
        } else {
            parse(&fx.new).len()
        };
        writeln!(
            report,
            "\n{} — {} KB, {} blocks, {} hunks",
            fx.name,
            new.len() / 1024,
            blocks,
            fx.hunks.len()
        )
        .unwrap();

        // The stages of a frame, apart.
        let stage = |report: &mut String, label: &str, ms: f64| {
            writeln!(report, "  {label:<28} {ms:>9.3} ms").unwrap();
        };
        let parse_ms = time(5.min(n), || {
            let t = String::from_utf8_lossy(new);
            std::hint::black_box(if fx.notebook {
                notebook_blocks(&t, Some(&fx.old))
            } else {
                parse(&t)
            });
        });
        stage(&mut report, "parse (cold, once)", parse_ms);
        let before = fx.notebook.then_some(old);
        let nd = doc(new, fx.notebook, before);
        let od = doc(old, fx.notebook, None);
        stage(
            &mut report,
            "doc lookup x2",
            time(n, || {
                std::hint::black_box(doc(new, fx.notebook, before));
                std::hint::black_box(doc(old, fx.notebook, None));
            }),
        );
        stage(
            &mut report,
            "marks x2 (uncached)",
            time(n, || {
                std::hint::black_box(marks(&od, &fx.hunks, true));
                std::hint::black_box(marks(&nd, &fx.hunks, false));
            }),
        );
        let (mo, mn) = (marks(&od, &fx.hunks, true), marks(&nd, &fx.hunks, false));
        stage(
            &mut report,
            "align (uncached)",
            time(n, || {
                std::hint::black_box(align(&od, &nd));
            }),
        );
        if fx.notebook {
            stage(
                &mut report,
                "plain_items (uncached)",
                time(n, || {
                    std::hint::black_box(plain_items(&nd, &mn));
                }),
            );
        } else {
            stage(
                &mut report,
                "one_column (uncached)",
                time(n, || {
                    std::hint::black_box(one_column(&od, &nd, &mo, &mn));
                }),
            );
        }
        stage(
            &mut report,
            "split_rows (uncached)",
            time(n, || {
                std::hint::black_box(split_rows(&od, &nd, &mo, &mn));
            }),
        );
        let inp = Input {
            fi: 0,
            old,
            new,
            hunks: &fx.hunks,
            sel: None,
            split: false,
            syntax_theme: None,
            notebook: fx.notebook,
        };
        plan(&inp, false);
        stage(
            &mut report,
            "plan lookup (every frame)",
            time(n, || {
                std::hint::black_box(plan(&inp, false));
            }),
        );

        // Whole frames, in a context of their own so caches start cold.
        for (label, split) in [("one column", false), ("split", true)] {
            let ctx = context();
            let mut inp = Input {
                fi: 0,
                old,
                new,
                hunks: &fx.hunks,
                sel: None,
                split,
                syntax_theme: None,
                notebook: fx.notebook,
            };
            // Jumping to the last hunk right away, before the view has measured
            // the blocks above it, in a context of its own.
            if let Some(last) = fx.hunks.len().checked_sub(1) {
                let cold = context();
                let mut t = 0.0;
                frame(&cold, &inp, t);
                let jump = Input {
                    sel: Some(last),
                    ..inp
                };
                let mut worst: f64 = 0.0;
                for _ in 0..5 {
                    t += 1.0 / 60.0;
                    let start = Instant::now();
                    frame(&cold, &jump, t);
                    worst = worst.max(start.elapsed().as_secs_f64() * 1000.0);
                }
                stage(
                    &mut report,
                    &format!("{label}: cold jump to end (worst)"),
                    worst,
                );
            }
            let mut t = 0.0;
            let start = Instant::now();
            frame(&ctx, &inp, t);
            let first = start.elapsed().as_secs_f64() * 1000.0;
            let (settled_in, settle_ms) = settle(&ctx, &inp, &mut t);
            let (up, te, tris) = frames(&ctx, &inp, n, &mut t);
            stage(&mut report, &format!("{label}: first frame"), first);
            writeln!(
                report,
                "  {:<28} {settled_in:>9} frames, {settle_ms:.1} ms",
                format!("{label}: measuring")
            )
            .unwrap();
            stage(&mut report, &format!("{label}: warm update"), up);
            stage(&mut report, &format!("{label}: warm tessellate"), te);
            writeln!(report, "  {:<28} {tris:>9}", format!("{label}: triangles")).unwrap();
            // Selecting hunks one after another, as `j` does: the view scrolls
            // to each one's block.
            let mut sel = Vec::new();
            for hi in (0..fx.hunks.len())
                .step_by((fx.hunks.len() / n).max(1))
                .take(n)
            {
                inp.sel = Some(hi);
                t += 1.0 / 60.0;
                let start = Instant::now();
                frame(&ctx, &inp, t);
                sel.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            if !sel.is_empty() {
                stage(
                    &mut report,
                    &format!("{label}: select next hunk"),
                    median(sel),
                );
            }
        }
    }
    println!("{report}");
}

/// Selecting a hunk far down, before the blocks above it were measured, still
/// brings its block into sight, where it's drawn.
#[test]
fn jumping_before_measuring_lands_on_the_hunk() {
    let fx = fixture("guide", 120, false);
    let ctx = context();
    let mut inp = Input {
        fi: 0,
        old: fx.old.as_bytes(),
        new: fx.new.as_bytes(),
        hunks: &fx.hunks,
        sel: None,
        split: false,
        syntax_theme: None,
        notebook: false,
    };
    let mut t = 0.0;
    frame(&ctx, &inp, t);
    let last = fx.hunks.len() - 1;
    inp.sel = Some(last);
    for _ in 0..4 {
        t += 1.0 / 60.0;
        frame(&ctx, &inp, t);
    }
    let id = egui::Id::unique(("rendered_markdown", 0));
    let state: State = ctx.data(|d| d.get_temp(id)).unwrap();
    let Layout::Column { items, .. } = &plan(&inp, false).layout else {
        panic!("one column");
    };
    let (measured, unmeasured): (Vec<_>, Vec<_>) = items
        .iter()
        .zip(&state.heights.h)
        .partition(|(_, h)| !h.is_nan());
    assert!(
        !unmeasured.is_empty(),
        "the view measured everything already"
    );
    assert!(
        measured.iter().any(|(i, _)| i.hunk() == Some(last)),
        "the selected hunk's block wasn't drawn"
    );
}
