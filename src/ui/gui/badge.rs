// SPDX-License-Identifier: GPL-3.0-or-later
//! The count of files left to review, drawn on the window's icon so it shows in
//! the taskbar or dock while the window is in the background.
//!
//! The window icon is the one thing every platform's taskbar reads from the
//! window itself, so the badge is painted into the icon's pixels instead of going
//! through a platform API (Unity launcher, dock tile, taskbar overlay).

use eframe::egui::{self, IconData};
use std::sync::Arc;

/// Side of the generated icon, in pixels.
const SIZE: usize = 64;
// The colors of the logo (`site/src/assets/logo.svg`).
const BASE: [u8; 4] = [0x14, 0x17, 0x1e, 0xff];
const BORDER: [u8; 4] = [0x24, 0x29, 0x36, 0xff];
const LETTER: [u8; 4] = [0xe5, 0xe8, 0xef, 0xff];
const BARS: [[u8; 4]; 3] = [
    [0x4f, 0xc8, 0x8d, 0xff],
    [0xeb, 0x6e, 0x7a, 0xff],
    [0xe2, 0xb3, 0x54, 0xff],
];
/// The badge's fill.
const RED: [u8; 4] = [0xe5, 0x48, 0x4d, 0xff];
const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
/// The most the badge can show; above it, the digit is followed by a plus.
const MAX: usize = 99;

/// Digits as 3x5 bitmaps, one row per `u8`, the low three bits being the columns.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const PLUS: [u8; 5] = [0b000, 0b010, 0b111, 0b010, 0b000];

/// Remembers the count last put on the icon, so the window is only told when it changes.
#[derive(Default)]
pub(super) struct Badge {
    shown: Option<usize>,
}

impl Badge {
    /// Puts `pending` on the window's icon; at zero the icon has no badge.
    ///
    /// The icon is replaced, never removed: some taskbars (WSLg's) keep showing the
    /// last icon they were given when the window drops its own.
    pub(super) fn sync(&mut self, ctx: &egui::Context, pending: usize) {
        if self.shown == Some(pending) {
            return;
        }
        self.shown = Some(pending);
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon(pending)))));
    }
}

/// The app's icon with `count` on a red badge in its corner, or bare when it's zero.
fn icon(count: usize) -> IconData {
    let mut px = vec![0u8; SIZE * SIZE * 4];
    // The logo: a rounded square with an A and three colored bars.
    fill(&mut px, |x, y| rounded(x, y, 0.0, 14.0), BORDER);
    fill(&mut px, |x, y| rounded(x, y, 1.0, 13.0), BASE);
    logo(&mut px);
    if count == 0 {
        return IconData {
            rgba: px,
            width: SIZE as u32,
            height: SIZE as u32,
        };
    }
    // The badge fills the top right, big enough to read at taskbar size.
    let (cx, cy, r) = (45.0, 19.0, 18.0);
    fill(&mut px, |x, y| (x - cx).hypot(y - cy) <= r, RED);
    let glyphs = glyphs(count);
    let scale = if glyphs.len() > 1 { 4 } else { 6 };
    let w = glyphs.len() * 3 * scale + (glyphs.len() - 1) * scale;
    let (x0, y0) = (cx as usize - w / 2, cy as usize - 5 * scale / 2);
    for (i, g) in glyphs.iter().enumerate() {
        let gx = x0 + i * 4 * scale;
        for (row, bits) in g.iter().enumerate() {
            for col in 0..3 {
                if bits >> (2 - col) & 1 == 1 {
                    block(&mut px, gx + col * scale, y0 + row * scale, scale);
                }
            }
        }
    }
    IconData {
        rgba: px,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

/// The bitmaps that spell `count`: two digits at most, or one digit and a plus.
fn glyphs(count: usize) -> Vec<[u8; 5]> {
    if count > MAX {
        return vec![DIGITS[9], PLUS];
    }
    let digits = count.to_string();
    digits
        .bytes()
        .map(|b| DIGITS[(b - b'0') as usize])
        .collect()
}

/// Whether the point is inside the icon's square, `inset` in from the edge, whose
/// corners have radius `r`.
fn rounded(x: f32, y: f32, inset: f32, r: f32) -> bool {
    let size = SIZE as f32 - 2.0 * inset;
    let (x, y) = (x - inset, y - inset);
    if x < 0.0 || y < 0.0 || x > size || y > size {
        return false;
    }
    // How far the point is past the straight part of the nearest corner, if it is in one.
    let dx = (r - x).max(x - (size - r)).max(0.0);
    let dy = (r - y).max(y - (size - r)).max(0.0);
    dx.hypot(dy) <= r
}

fn fill(px: &mut [u8], inside: impl Fn(f32, f32) -> bool, color: [u8; 4]) {
    for y in 0..SIZE {
        for x in 0..SIZE {
            if inside(x as f32 + 0.5, y as f32 + 0.5) {
                put(px, x, y, color);
            }
        }
    }
}

fn put(px: &mut [u8], x: usize, y: usize, color: [u8; 4]) {
    let i = (y * SIZE + x) * 4;
    px[i..i + 4].copy_from_slice(&color);
}

fn block(px: &mut [u8], x: usize, y: usize, size: usize) {
    for dy in 0..size {
        for dx in 0..size {
            put(px, x + dx, y + dy, WHITE);
        }
    }
}

/// The logo's A, a Roman inscriptional capital: a hairline left leg, a thick
/// right leg, a thin crossbar and bracketed serifs, as polygons in icon pixels.
/// It's the logo's A (`site/src/assets/logo.svg`) shifted left, so the badge in
/// the top right corner doesn't cover its apex.
const LETTER_SHAPES: [&[(f32, f32)]; 5] = [
    &[(19.6, 11.6), (23.6, 11.6), (35.4, 43.0), (29.0, 43.0)],
    &[(19.6, 11.6), (22.6, 13.2), (13.2, 43.0), (10.2, 43.0)],
    &[(15.0, 31.0), (28.2, 31.0), (28.2, 33.4), (15.0, 33.4)],
    &[
        (5.8, 44.4),
        (17.4, 44.4),
        (15.6, 42.4),
        (13.2, 41.2),
        (10.0, 41.2),
        (7.6, 42.4),
    ],
    &[
        (25.4, 44.4),
        (39.2, 44.4),
        (37.4, 42.4),
        (34.4, 41.2),
        (30.6, 41.2),
        (27.4, 42.4),
    ],
];

/// Samples per pixel side when drawing the letter, so its thin strokes and
/// slanted edges are smoothed instead of stair-stepped.
const SAMPLES: usize = 4;

/// The A, and under it the three bars, as in the logo.
fn logo(px: &mut [u8]) {
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut hits = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let fx = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let fy = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    if LETTER_SHAPES.iter().any(|s| in_polygon(fx, fy, s)) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                blend(px, x, y, LETTER, hits as f32 / (SAMPLES * SAMPLES) as f32);
            }
        }
    }
    // Each bar is a segment with round ends: (start, end) along the row at y = 56.
    let bars = [(11.0, 31.0), (35.0, 45.0), (49.0, 53.0)];
    for (&(a, b), color) in bars.iter().zip(BARS) {
        fill(
            px,
            |x, y| distance(x, y, (a, 56.0), (b, 56.0)) <= 2.0,
            color,
        );
    }
}

/// Whether the point is inside the polygon (even-odd rule).
fn in_polygon(x: f32, y: f32, points: &[(f32, f32)]) -> bool {
    let mut inside = false;
    for (i, &(x1, y1)) in points.iter().enumerate() {
        let (x2, y2) = points[(i + 1) % points.len()];
        if (y1 > y) != (y2 > y) && x < x1 + (y - y1) * (x2 - x1) / (y2 - y1) {
            inside = !inside;
        }
    }
    inside
}

/// Mixes `color` into the pixel by `amount` (0 leaves it, 1 replaces it).
fn blend(px: &mut [u8], x: usize, y: usize, color: [u8; 4], amount: f32) {
    let i = (y * SIZE + x) * 4;
    for (c, &target) in px[i..i + 3].iter_mut().zip(&color) {
        *c = (*c as f32 + (target as f32 - *c as f32) * amount).round() as u8;
    }
}

/// How far the point is from the segment `a`-`b`.
fn distance(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let t = (((x - a.0) * vx + (y - a.1) * vy) / (vx * vx + vy * vy)).clamp(0.0, 1.0);
    (x - (a.0 + t * vx)).hypot(y - (a.1 + t * vy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spells_the_count_with_at_most_two_glyphs() {
        assert_eq!(glyphs(7), vec![DIGITS[7]]);
        assert_eq!(glyphs(42), vec![DIGITS[4], DIGITS[2]]);
        assert_eq!(glyphs(99), vec![DIGITS[9], DIGITS[9]]);
        assert_eq!(glyphs(100), vec![DIGITS[9], PLUS]);
    }

    #[test]
    fn the_letter_has_a_solid_thick_leg_and_an_open_counter() {
        let px = icon(0).rgba;
        let at = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * SIZE + x) * 4;
            px[i..i + 4].try_into().unwrap()
        };
        // Inside the thick right leg.
        assert_eq!(at(27, 30), LETTER);
        // The counter, between the legs above the crossbar.
        assert_eq!(at(21, 25), BASE);
        // The crossbar, between the legs.
        assert_eq!(at(21, 32), LETTER);
    }

    #[test]
    fn the_icon_is_square_rgba_and_changes_with_the_count() {
        let one = icon(1);
        let two = icon(2);
        assert_eq!(one.rgba.len(), SIZE * SIZE * 4);
        assert_eq!((one.width, one.height), (SIZE as u32, SIZE as u32));
        assert_ne!(one.rgba, two.rgba);
        // The badge is drawn: its center is red or white, never the base.
        let center = (19 * SIZE + 45) * 4;
        assert_ne!(one.rgba[center..center + 4], BASE);
        // At zero the badge is gone, but there's still an icon to replace the last one.
        let none = icon(0);
        assert_eq!(none.rgba[center..center + 4], BASE);
        assert_ne!(none.rgba, one.rgba);
    }

    #[test]
    fn sync_emits_initial_icon_when_pending_is_zero_and_dedups_repeats() {
        let ctx = egui::Context::default();
        let mut badge = Badge::default();

        let count_icon_cmds = |out: &egui::FullOutput| -> usize {
            out.viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(0, |v| {
                    v.commands
                        .iter()
                        .filter(|c| matches!(c, egui::ViewportCommand::Icon(Some(_))))
                        .count()
                })
        };

        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            badge.sync(ui.ctx(), 0);
        });
        out1.textures_delta.clear();
        assert_eq!(
            count_icon_cmds(&out1),
            1,
            "first sync with 0 pending files must still set the initial icon"
        );

        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            badge.sync(ui.ctx(), 0);
        });
        out2.textures_delta.clear();
        assert_eq!(
            count_icon_cmds(&out2),
            0,
            "repeated sync with 0 pending files must not re-send the icon"
        );

        let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
            badge.sync(ui.ctx(), 2);
        });
        out3.textures_delta.clear();
        assert_eq!(
            count_icon_cmds(&out3),
            1,
            "changing pending count from 0 to 2 must emit a new icon"
        );
    }
}
