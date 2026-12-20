// SPDX-License-Identifier: GPL-3.0-or-later
//! Which text files have a rendered view (`P` in the window), and the size an SVG
//! draws at, read from its root tag. Both interfaces use this: the window to draw
//! the view, the terminal to say it's window-only.

/// What a file's rendered view shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rendered {
    /// The drawing, through the image preview and its compare modes.
    Svg,
    /// The document, with the blocks the hunks change marked.
    Markdown,
    /// A Jupyter notebook's cells and outputs, marked the same way.
    Notebook,
}

/// The rendered view `path` has, from its extension.
pub fn kind(path: &str) -> Option<Rendered> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "svg" => Some(Rendered::Svg),
        "md" | "markdown" | "mdown" | "mkd" | "mdx" => Some(Rendered::Markdown),
        "ipynb" => Some(Rendered::Notebook),
        _ => None,
    }
}

#[cfg(any(feature = "gui", test))]
/// Where to look for the root tag: past an XML declaration, comments and a
/// doctype, but not through a whole large file.
const HEAD: usize = 64 * 1024;

#[cfg(any(feature = "gui", test))]
/// Sizes beyond this are treated as this, so a typo can't ask for a giant canvas.
const MAX_DIM: f64 = 16_384.0;

#[cfg(any(feature = "gui", test))]
/// The size `b` draws at when it's an SVG: `width` and `height` on the root
/// `<svg>`, the `viewBox` for what they leave out, and 100x100 (as browsers and
/// resvg do) when there's neither. `None` when `b` has no `<svg` tag.
pub fn svg_size(b: &[u8]) -> Option<(u32, u32)> {
    let head = &b[..b.len().min(HEAD)];
    let text = String::from_utf8_lossy(head);
    let mut from = 0;
    let tag = loop {
        let at = from + text[from..].find("<svg")?;
        // A tag inside a comment before the root doesn't count.
        if let Some(c) = text[from..at].find("<!--") {
            from += c + 4;
            from += text[from..].find("-->")? + 3;
            continue;
        }
        let rest = &text[at + 4..];
        if rest.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
            break rest;
        }
        from = at + 4;
    };
    let attrs = attributes(tag);
    let get = |name: &str| attrs.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
    let vb = get("viewBox").and_then(view_box);
    let (w, h) = (
        get("width").and_then(length),
        get("height").and_then(length),
    );
    let (w, h) = match (w, h, vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (None, None, Some(d)) => d,
        (w, h, None) => (w.unwrap_or(100.0), h.unwrap_or(100.0)),
    };
    let px = |v: f64| v.round().clamp(1.0, MAX_DIM) as u32;
    Some((px(w), px(h)))
}

#[cfg(any(feature = "gui", test))]
/// The attributes of a tag whose name has been read, up to its `>`.
fn attributes(tag: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut s = tag;
    loop {
        s = s.trim_start();
        if s.is_empty() || s.starts_with('>') || s.starts_with("/>") {
            return out;
        }
        let end = s
            .find(|c: char| c == '=' || c == '>' || c.is_whitespace())
            .unwrap_or(s.len());
        let name = &s[..end];
        s = s[end..].trim_start();
        let Some(after) = s.strip_prefix('=') else {
            // An attribute without a value, or something that isn't one.
            if end == 0 {
                return out;
            }
            continue;
        };
        s = after.trim_start();
        let Some(q) = s.chars().next().filter(|&c| c == '"' || c == '\'') else {
            return out;
        };
        let Some(close) = s[1..].find(q) else {
            return out;
        };
        out.push((name, &s[1..1 + close]));
        s = &s[close + 2..];
    }
}

#[cfg(any(feature = "gui", test))]
/// A width or height in pixels: a number with an absolute unit, or none.
/// Percentages and font-relative units depend on what embeds the SVG, so they
/// count as missing.
fn length(v: &str) -> Option<f64> {
    let v = v.trim();
    let num_end = v
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .unwrap_or(v.len());
    // `e` only belongs to the number when digits follow, not in `em` or `ex`.
    let num_end = match v[..num_end].rfind(['e', 'E']) {
        Some(i) if !v[i + 1..num_end].starts_with(|c: char| c.is_ascii_digit() || c == '-') => i,
        _ => num_end,
    };
    let n: f64 = v[..num_end].parse().ok()?;
    let scale = match v[num_end..].trim() {
        "" | "px" => 1.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        _ => return None,
    };
    let px = n * scale;
    (px.is_finite() && px > 0.0).then_some(px)
}

#[cfg(any(feature = "gui", test))]
/// The width and height of a `viewBox="minx miny width height"`.
fn view_box(v: &str) -> Option<(f64, f64)> {
    let n: Vec<f64> = v
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match n[..] {
        [_, _, w, h] if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() => Some((w, h)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_come_from_the_extension() {
        assert_eq!(kind("docs/README.md"), Some(Rendered::Markdown));
        assert_eq!(kind("a/b/Notes.MARKDOWN"), Some(Rendered::Markdown));
        assert_eq!(kind("icons/logo.svg"), Some(Rendered::Svg));
        assert_eq!(kind("nb/Analysis.ipynb"), Some(Rendered::Notebook));
        assert_eq!(kind("src/main.rs"), None);
        assert_eq!(kind("Makefile"), None);
        assert_eq!(kind("dir.md/file"), None);
    }

    #[test]
    fn svg_size_reads_width_height_and_view_box() {
        let s = |t: &str| svg_size(t.as_bytes());
        assert_eq!(s(r#"<svg width="24" height="16"/>"#), Some((24, 16)));
        assert_eq!(
            s(
                r#"<?xml version="1.0"?><!-- <svg width="1"> --><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 480">"#
            ),
            Some((640, 480))
        );
        assert_eq!(s(r#"<svg viewBox="0,0,640,480">"#), Some((640, 480)));
        assert_eq!(
            s(r#"<svg width="320" viewBox="0 0 640 480">"#),
            Some((320, 240))
        );
        assert_eq!(
            s(r#"<svg height="1in" viewBox="0 0 2 1">"#),
            Some((192, 96))
        );
        assert_eq!(
            s(r#"<svg width="100%" height="100%" viewBox="0 0 50 20">"#),
            Some((50, 20))
        );
        assert_eq!(
            s(r#"<svg stroke-width="9" width='3e1' height="2em">"#),
            Some((30, 100))
        );
        assert_eq!(s("<svg>"), Some((100, 100)));
        assert_eq!(s(r#"<svg width="99999999" height="1">"#), Some((16_384, 1)));
        assert_eq!(s("<svgx>"), None);
        assert_eq!(s("plain text"), None);
    }
}
