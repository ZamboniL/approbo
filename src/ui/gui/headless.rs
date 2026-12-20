// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing the window's views into an egui context with no window, for the
//! benchmarks of the rendered view (`rendered/bench.rs`) and of the image
//! previews (`preview/bench.rs`).

use eframe::egui::{self, Pos2, RawInput, Rect, vec2};
use std::time::Instant;

/// Window size views are drawn into, in points.
pub(super) const SCREEN: (f32, f32) = (1400.0, 1000.0);

/// One frame's cost.
pub(super) struct Frame {
    /// The update: laying out and painting, in milliseconds.
    pub update: f64,
    /// Turning the shapes into triangles, in milliseconds.
    pub tess: f64,
    pub triangles: usize,
    /// Whether something asked for the next frame right away.
    pub again: bool,
    /// When something asked for a later frame instead (an animation).
    pub after: Option<std::time::Duration>,
}

pub(super) fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Median time of `f` over `n` runs, in milliseconds.
pub(super) fn time(n: usize, mut f: impl FnMut()) -> f64 {
    median(
        (0..n)
            .map(|_| {
                let t = Instant::now();
                f();
                ms(t)
            })
            .collect(),
    )
}

/// Milliseconds since `t`.
pub(super) fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// A context with the window's fonts.
pub(super) fn context() -> egui::Context {
    let ctx = egui::Context::default();
    super::theme::setup_fonts(&ctx);
    ctx
}

/// Draw one frame at time `t` (seconds) with `ui`, and tessellate it.
pub(super) fn frame(ctx: &egui::Context, t: f64, ui: impl FnMut(&mut egui::Ui)) -> Frame {
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(SCREEN.0, SCREEN.1))),
        time: Some(t),
        ..Default::default()
    };
    let start = Instant::now();
    let mut out = ctx.run_ui(raw, ui);
    // No renderer takes the textures.
    out.textures_delta.clear();
    let update = ms(start);
    let start = Instant::now();
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let tess = ms(start);
    let triangles = prims
        .iter()
        .map(|p| match &p.primitive {
            egui::epaint::Primitive::Mesh(m) => m.indices.len() / 3,
            egui::epaint::Primitive::Callback(_) => 0,
        })
        .sum();
    let delays = out.viewport_output.values().map(|v| v.repaint_delay);
    let again = delays.clone().any(|d| d.is_zero());
    let after = delays
        .filter(|d| *d < std::time::Duration::from_secs(60))
        .min();
    Frame {
        update,
        tess,
        triangles,
        again,
        after,
    }
}
