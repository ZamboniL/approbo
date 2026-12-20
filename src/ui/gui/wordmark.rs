// SPDX-License-Identifier: GPL-3.0-or-later
//! The *Approbo* wordmark in the top bar, drawn from the same outline as the
//! site's (`site/src/assets/wordmark.svg`, "Approbo" in Georgia Bold Italic), so
//! it looks the same on every system whatever fonts are installed.
//!
//! Like egui's own glyphs, the outline is rasterized with vello_cpu at the
//! window's exact pixel size and drawn one texel per pixel, so it's as sharp as
//! the text next to it. A scaled-down bitmap would look soft.

use eframe::egui::{
    self, Color32, ColorImage, Rect, Sense, TextureHandle, TextureOptions, emath::GuiRounding,
    pos2, vec2,
};
use vello_cpu::kurbo::{Affine, BezPath};

/// A copy of `site/src/assets/wordmark.svg`: one path, in Georgia's font units.
const SVG: &str = include_str!("wordmark.svg");
const UNITS_PER_EM: f64 = 2048.0;

/// Draws the wordmark as large as "Approbo" set at `size` points, in `color`.
pub(super) fn show(ui: &mut egui::Ui, size: f32, color: Color32) -> egui::Response {
    let ppp = ui.ctx().pixels_per_point();
    let tex = texture(ui.ctx(), size, ppp);
    let [w, h] = tex.size();
    let points = vec2(w as f32, h as f32) / ppp;
    let (rect, response) = ui.allocate_exact_size(points, Sense::hover());
    if ui.is_rect_visible(rect) {
        // On a whole pixel, so each texel lands on exactly one pixel.
        let rect = Rect::from_min_size(rect.min.round_to_pixels(ppp), points);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(tex.id(), rect, uv, color);
    }
    response.on_hover_text("Approbo")
}

/// The wordmark rasterized for `size` at `ppp`, redone when either changes.
fn texture(ctx: &egui::Context, size: f32, ppp: f32) -> TextureHandle {
    let id = egui::Id::unique("approbo_wordmark");
    let key = (size.to_bits(), ppp.to_bits());
    if let Some((k, tex)) = ctx.data(|d| d.get_temp::<((u32, u32), TextureHandle)>(id))
        && k == key
    {
        return tex;
    }
    let tex = ctx.load_texture(
        "approbo_wordmark",
        rasterize(size, ppp),
        TextureOptions::NEAREST,
    );
    ctx.data_mut(|d| d.insert_temp(id, (key, tex.clone())));
    tex
}

/// White coverage of the outline, `size * ppp` pixels to the em, cropped to the
/// SVG's viewBox.
fn rasterize(size: f32, ppp: f32) -> ColorImage {
    let (path, [x, y, w, h]) = outline();
    let scale = f64::from(size) * f64::from(ppp) / UNITS_PER_EM;
    let (pw, ph) = ((w * scale).ceil() as u16, (h * scale).ceil() as u16);
    let mut ctx = vello_cpu::RenderContext::new(pw, ph);
    ctx.set_transform(Affine::scale(scale) * Affine::translate((-x, -y)));
    ctx.set_paint(vello_cpu::color::OpaqueColor::<vello_cpu::color::Srgb>::WHITE);
    ctx.fill_path(&path);
    let mut pixmap = vello_cpu::Pixmap::new(pw, ph);
    ctx.render(&mut pixmap, &mut vello_cpu::Resources::new());
    let pixels = pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[r, g, b, a]| Color32::from_rgba_premultiplied(r, g, b, a))
        .collect();
    ColorImage::new([usize::from(pw), usize::from(ph)], pixels)
}

/// The SVG's path and viewBox. It's part of the binary, so a parse failure is a
/// build bug.
fn outline() -> (BezPath, [f64; 4]) {
    let attr = |name: &str| {
        let start = SVG
            .find(&format!(" {name}=\""))
            .expect("wordmark.svg attribute")
            + name.len()
            + 3;
        &SVG[start..start + SVG[start..].find('"').expect("closing quote")]
    };
    let vb: Vec<f64> = attr("viewBox")
        .split_whitespace()
        .map(|n| n.parse().expect("viewBox number"))
        .collect();
    let path = BezPath::from_svg(attr("d")).expect("wordmark.svg path");
    (path, [vb[0], vb[1], vb[2], vb[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_at_the_exact_pixel_size() {
        // 9294 x 2008 font units at 17.5 points to the em, at 1x and 2x.
        let img = rasterize(17.5, 1.0);
        assert_eq!(img.size, [80, 18]);
        assert!(img.pixels.iter().any(|p| p.a() == 255));
        assert_eq!(rasterize(17.5, 2.0).size, [159, 35]);
    }

    #[test]
    fn matches_the_sites_wordmark() {
        let site = concat!(env!("CARGO_MANIFEST_DIR"), "/site/src/assets/wordmark.svg");
        // The published crate leaves the site out.
        if let Ok(site) = std::fs::read_to_string(site) {
            assert_eq!(
                site, SVG,
                "copy site/src/assets/wordmark.svg to src/ui/gui/"
            );
        }
    }
}
