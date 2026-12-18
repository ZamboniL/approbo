// SPDX-License-Identifier: GPL-3.0-or-later
//! Smooth mouse-wheel scrolling for the diff.
//!
//! egui eases each wheel notch over about 0.1s, short enough that a notched wheel
//! still scrolls in visible steps. The diff takes its vertical notches out of the
//! raw input instead, before egui sees them, and glides its own scroll offset
//! toward where they point. A trackpad's scrolling is already smooth and is left
//! to egui, as are other scroll areas, sideways and zoom scrolling.

use eframe::egui::{
    self, Context, Event, LayerId, MouseWheelSource, MouseWheelUnit, RawInput, Rect,
};

/// How long a glide takes: it covers 95% of the way in this many seconds.
const GLIDE_SECS: f32 = 0.15;

/// A glide this close to where it's headed is done, in points.
const SETTLE: f32 = 0.5;

/// Moving the view further than this, in points, from where the glide put it means
/// something else scrolled it (a key, the scrollbar, the ruler), and the glide
/// gives way.
const MOVED_ELSEWHERE: f32 = 1.0;

/// The longest frame a glide step counts, in seconds, so a frame after a stall
/// doesn't jump straight to the end.
const MAX_DT: f32 = 1.0 / 30.0;

#[derive(Default)]
pub(super) struct Glide {
    /// Last frame's diff viewport and the layer it's drawn on, to tell which wheel
    /// events are aimed at it. Cleared each frame, so it's only set while the diff
    /// is on screen.
    area: Option<(LayerId, Rect)>,
    /// Last frame's furthest scroll offset.
    max: f32,
    /// Wheel turned since the last frame, in points the content moves (down is
    /// positive, as egui counts it).
    pending: f32,
    /// Where the glide is headed, while one is under way.
    target: Option<f32>,
    /// The offset the glide set last frame.
    set: Option<f32>,
}

impl Glide {
    /// In the raw input hook: take the vertical wheel notches aimed at the diff out
    /// of `raw`, so egui doesn't scroll them too.
    pub(super) fn take_wheel(&mut self, ctx: &Context, raw: &mut RawInput) {
        let Some((layer, rect)) = self.area.take() else {
            return;
        };
        if ctx.dragged_id().is_some() {
            return;
        }
        let line = ctx.options(|o| o.input_options.line_scroll_speed);
        let mut pos = ctx.input(|i| i.pointer.latest_pos());
        let over = |p: egui::Pos2| {
            rect.contains(p) && ctx.layer_id_at(p).unwrap_or_else(LayerId::background) == layer
        };
        raw.events.retain(|e| match *e {
            Event::PointerMoved(p) => {
                pos = Some(p);
                true
            }
            Event::PointerGone => {
                pos = None;
                true
            }
            Event::MouseWheel {
                unit,
                delta,
                source,
                modifiers,
                ..
            } => {
                let points = match unit {
                    MouseWheelUnit::Line => line,
                    MouseWheelUnit::Page => rect.height(),
                    MouseWheelUnit::Point => return true,
                };
                let notched = !matches!(
                    source,
                    MouseWheelSource::Trackpad | MouseWheelSource::Momentum
                );
                if notched
                    && modifiers.is_none()
                    && delta.x == 0.0
                    && delta.y != 0.0
                    && pos.is_some_and(over)
                {
                    self.pending += delta.y * points;
                    false
                } else {
                    true
                }
            }
            _ => true,
        });
    }

    /// Before the diff's scroll area is shown: the offset to give it this frame,
    /// while a glide is under way. `offset` is where last frame left it.
    pub(super) fn step(&mut self, offset: f32, dt: f32) -> Option<f32> {
        if self
            .set
            .take()
            .is_some_and(|s| (s - offset).abs() > MOVED_ELSEWHERE)
        {
            self.target = None;
        }
        if self.pending != 0.0 {
            // Notches during a glide add to where it's headed, so a fast spin
            // goes further rather than restarting from where the view is.
            let from = self.target.unwrap_or(offset);
            self.target = Some((from - self.pending).clamp(0.0, self.max.max(0.0)));
            self.pending = 0.0;
        }
        let target = self.target?;
        let t = egui::emath::exponential_smooth_factor(0.95, GLIDE_SECS, dt.clamp(0.0, MAX_DT));
        let mut y = offset + (target - offset) * t;
        if (target - y).abs() < SETTLE {
            y = target;
            self.target = None;
        }
        self.set = Some(y);
        Some(y)
    }

    /// Stop gliding: something else is scrolling the diff this frame.
    pub(super) fn stop(&mut self) {
        self.target = None;
        self.pending = 0.0;
        self.set = None;
    }

    /// Whether the glide still has a way to go, so another frame is needed.
    pub(super) fn moving(&self) -> bool {
        self.target.is_some()
    }

    /// After the diff's scroll area is shown: where it is and how far it scrolls,
    /// for the next frame's wheel events and glide.
    pub(super) fn shown(&mut self, layer: LayerId, viewport: Rect, max: f32) {
        self.area = Some((layer, viewport));
        self.max = max;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, TouchPhase, pos2, vec2};

    const DT: f32 = 1.0 / 60.0;

    fn glide(max: f32) -> Glide {
        Glide {
            max,
            ..Glide::default()
        }
    }

    /// Run the glide until it settles, feeding back what it set.
    fn settle(g: &mut Glide, mut offset: f32) -> (f32, usize) {
        let mut frames = 0;
        while let Some(y) = g.step(offset, DT) {
            offset = y;
            frames += 1;
            assert!(frames < 200, "glide never settled");
        }
        (offset, frames)
    }

    #[test]
    fn a_notch_glides_over_several_frames() {
        let mut g = glide(1000.0);
        g.pending = -40.0;
        let first = g.step(0.0, DT).unwrap();
        assert!(first > 0.0 && first < 40.0, "first step {first}");
        let (end, frames) = settle(&mut g, first);
        assert_eq!(end, 40.0);
        assert!(frames > 5, "settled in {frames} frames");
        assert!(!g.moving());
    }

    #[test]
    fn notches_during_a_glide_add_up() {
        let mut g = glide(1000.0);
        g.pending = -40.0;
        let y = g.step(0.0, DT).unwrap();
        g.pending = -40.0;
        let y = g.step(y, DT).unwrap();
        assert_eq!(settle(&mut g, y).0, 80.0);
    }

    #[test]
    fn the_glide_stops_at_the_ends() {
        let mut g = glide(100.0);
        g.pending = -400.0;
        assert_eq!(settle(&mut g, 90.0).0, 100.0);
        g.pending = 400.0;
        assert_eq!(settle(&mut g, 10.0).0, 0.0);
    }

    #[test]
    fn scrolling_elsewhere_ends_the_glide() {
        let mut g = glide(1000.0);
        g.pending = -200.0;
        let y = g.step(0.0, DT).unwrap();
        // A key jumped the view somewhere else before the next frame.
        assert_eq!(g.step(y + 300.0, DT), None);
        assert!(!g.moving());
    }

    #[test]
    fn a_long_frame_doesnt_jump_to_the_end() {
        let mut g = glide(1000.0);
        g.pending = -100.0;
        let y = g.step(0.0, 1.0).unwrap();
        assert!(y < 100.0, "jumped to {y}");
    }

    fn wheel(unit: MouseWheelUnit, delta: egui::Vec2, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit,
            delta,
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers,
        }
    }

    #[test]
    fn takes_only_plain_vertical_notches_over_the_diff() {
        let ctx = Context::default();
        let mut out = ctx.run_ui(RawInput::default(), |_| {});
        out.textures_delta.clear();
        let mut g = glide(1000.0);
        let diff = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        let line = ctx.options(|o| o.input_options.line_scroll_speed);

        g.shown(LayerId::background(), diff, 1000.0);
        let mut raw = RawInput {
            events: vec![
                Event::PointerMoved(pos2(100.0, 100.0)),
                wheel(MouseWheelUnit::Line, vec2(0.0, -1.0), Modifiers::NONE),
                // Zoom and sideways scrolling stay egui's.
                wheel(MouseWheelUnit::Line, vec2(0.0, -1.0), Modifiers::CTRL),
                wheel(MouseWheelUnit::Line, vec2(0.0, -1.0), Modifiers::SHIFT),
                wheel(MouseWheelUnit::Line, vec2(-1.0, 0.0), Modifiers::NONE),
                // A trackpad's points are already smooth.
                wheel(MouseWheelUnit::Point, vec2(0.0, -3.0), Modifiers::NONE),
                // Off the diff.
                Event::PointerMoved(pos2(600.0, 100.0)),
                wheel(MouseWheelUnit::Line, vec2(0.0, -1.0), Modifiers::NONE),
            ],
            ..RawInput::default()
        };
        g.take_wheel(&ctx, &mut raw);
        assert_eq!(raw.events.len(), 7);
        assert_eq!(g.pending, -line);

        // Not shown last frame (another tab, say): nothing is taken.
        let mut raw = RawInput {
            events: vec![
                Event::PointerMoved(pos2(100.0, 100.0)),
                wheel(MouseWheelUnit::Line, vec2(0.0, -1.0), Modifiers::NONE),
            ],
            ..RawInput::default()
        };
        g.take_wheel(&ctx, &mut raw);
        assert_eq!(raw.events.len(), 2);
    }
}
