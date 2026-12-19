// SPDX-License-Identifier: GPL-3.0-or-later
//! The window's palettes (Graphite dark and Stone Light, recolored from the
//! active syntax theme), bundled Geist / Geist Mono font weights, serif wordmark
//! setup, and egui style.

use crate::diff::Decision;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    vec2,
};

/// The user's window theme preference, persisted in `window.json`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum ThemePref {
    /// Follow the operating system's dark/light preference.
    #[default]
    System,
    Graphite,
    StoneLight,
}

impl ThemePref {
    /// Resolve this preference against the OS theme reported by egui/winit.
    pub(super) fn resolve(self, system: Option<egui::Theme>) -> ThemeKind {
        match self {
            Self::Graphite => ThemeKind::Graphite,
            Self::StoneLight => ThemeKind::StoneLight,
            Self::System => match system {
                Some(egui::Theme::Light) => ThemeKind::StoneLight,
                _ => ThemeKind::Graphite,
            },
        }
    }

    /// The preference picked last time, from `window.json` in the config dir.
    pub(super) fn load() -> Self {
        load_theme(&window_state_path())
    }

    /// Remember this preference for the next window. Failing to write only means
    /// the next window opens in the default theme, so errors are ignored.
    pub(super) fn save(self) {
        let _ = save_theme(&window_state_path(), self);
    }

    fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Graphite => "dark",
            Self::StoneLight => "light",
        }
    }
}

/// The built-in window themes: Graphite (dark) and Stone Light (light).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum ThemeKind {
    #[default]
    Graphite,
    StoneLight,
}

impl ThemeKind {
    pub(super) fn palette(self) -> Palette {
        match self {
            Self::Graphite => Palette::GRAPHITE,
            Self::StoneLight => Palette::STONE_LIGHT,
        }
    }
}

/// `window.json` in the config dir: what the window remembers between reviews.
fn window_state_path() -> std::path::PathBuf {
    crate::highlight::config_dir().join("window.json")
}

fn load_theme(path: &std::path::Path) -> ThemePref {
    let theme = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("theme")?.as_str().map(str::to_owned));
    match theme.as_deref() {
        Some("dark") => ThemePref::Graphite,
        Some("light") => ThemePref::StoneLight,
        _ => ThemePref::System,
    }
}

/// Set `theme` in `path`, keeping any other keys the file has.
fn save_theme(path: &std::path::Path, theme: ThemePref) -> std::io::Result<()> {
    let mut state = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default();
    state.insert("theme".into(), theme.name().into());
    let text = serde_json::to_string_pretty(&state).map_err(std::io::Error::other)?;
    crate::store::write_atomic(path, text + "\n")
}

/// The split-view left-pane ratio saved in `window.json`, or `default` when absent.
pub(super) fn load_split_ratio(default: f32, min: f32, max: f32) -> f32 {
    load_split_ratio_from(&window_state_path(), default, min, max)
}

/// Persist `ratio` into `window.json`, keeping any other keys.
pub(super) fn save_split_ratio(ratio: f32) {
    let _ = save_split_ratio_to(&window_state_path(), ratio);
}

fn load_split_ratio_from(path: &std::path::Path, default: f32, min: f32, max: f32) -> f32 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("split_ratio")?.as_f64())
        .map(|r| (r as f32).clamp(min, max))
        .unwrap_or(default)
}

fn save_split_ratio_to(path: &std::path::Path, ratio: f32) -> std::io::Result<()> {
    let mut state = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default();
    state.insert("split_ratio".into(), serde_json::json!(ratio));
    let text = serde_json::to_string_pretty(&state).map_err(std::io::Error::other)?;
    crate::store::write_atomic(path, text + "\n")
}

/// Every surface, hairline, text and signal color for one theme.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub is_light: bool,
    /// Main scrolling canvas behind the files and hunks.
    pub canvas: Color32,
    /// Code surfaces, top bar, footer bar, active sidebar row.
    pub surface: Color32,
    /// Left file rail and expandable footer drawer.
    pub sidebar: Color32,
    /// Context strips, inline composers, hovered hints.
    pub subtle: Color32,
    /// Hover / active neutral controls.
    pub hover: Color32,
    /// Primary 1px structural hairlines.
    pub border: Color32,
    /// Softer internal dividers.
    pub border_soft: Color32,
    /// Line-number gutter background.
    pub gutter: Color32,
    /// Unchanged lines between hunks in full-file view.
    pub gap: Color32,
    /// Empty half of a split diff row.
    pub empty: Color32,
    /// Primary text.
    pub text: Color32,
    /// Secondary text.
    pub muted: Color32,
    /// Faint metadata, line numbers, placeholders.
    pub faint: Color32,
    /// Primary monochrome button fill (high-contrast Send / Submit).
    pub ink_bg: Color32,
    /// Text on `ink_bg`.
    pub ink_fg: Color32,
    /// Diff line & word backgrounds.
    pub add_bg: Color32,
    pub add_gutter: Color32,
    pub add_emph: Color32,
    pub del_bg: Color32,
    pub del_gutter: Color32,
    pub del_emph: Color32,
    /// Semantic signals (restrained ink in light mode, clean luminous tones in dark).
    pub green: Color32,
    pub green_bg: Color32,
    pub green_bd: Color32,
    pub red: Color32,
    pub red_bg: Color32,
    pub red_bd: Color32,
    pub amber: Color32,
    pub amber_bg: Color32,
    pub amber_bd: Color32,
    pub violet: Color32,
    pub blue: Color32,
    /// Text on a filled semantic decision button.
    pub on_accent: Color32,
    /// Behind selected text.
    pub selection: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl Palette {
    pub const GRAPHITE: Palette = Palette {
        is_light: false,
        canvas: hex(0x0f1116),
        surface: hex(0x14171e),
        sidebar: hex(0x111319),
        subtle: hex(0x181b23),
        hover: hex(0x20242f),
        border: hex(0x242936),
        border_soft: hex(0x1c202a),
        gutter: hex(0x12151b),
        gap: hex(0x101319),
        empty: hex(0x0e1015),
        text: hex(0xe5e8ef),
        muted: hex(0x8f97a8),
        faint: hex(0x5c6475),
        ink_bg: hex(0xe8ebf2),
        ink_fg: hex(0x0f1116),
        add_bg: hex(0x142621),
        add_gutter: hex(0x173128),
        add_emph: hex(0x1f4c3a),
        del_bg: hex(0x2a181e),
        del_gutter: hex(0x371d24),
        del_emph: hex(0x5d2632),
        green: hex(0x4fc88d),
        green_bg: hex(0x162922),
        green_bd: hex(0x24503d),
        red: hex(0xeb6e7a),
        red_bg: hex(0x2c191f),
        red_bd: hex(0x592b35),
        amber: hex(0xe2b354),
        amber_bg: hex(0x282115),
        amber_bd: hex(0x524222),
        violet: hex(0xb894eb),
        blue: hex(0x6cb4f5),
        on_accent: hex(0x0f1116),
        selection: hex(0x28334d),
    };

    pub const STONE_LIGHT: Palette = Palette {
        is_light: true,
        canvas: hex(0xf7f6f2),
        surface: hex(0xffffff),
        sidebar: hex(0xf2f0ea),
        subtle: hex(0xf9f8f4),
        hover: hex(0xece9e0),
        border: hex(0xe4e1d7),
        border_soft: hex(0xefece4),
        gutter: hex(0xfaf9f6),
        gap: hex(0xf6f5f0),
        empty: hex(0xf4f2ec),
        text: hex(0x1c1b18),
        muted: hex(0x5c574f),
        faint: hex(0x969085),
        ink_bg: hex(0x1c1b18),
        ink_fg: hex(0xffffff),
        add_bg: hex(0xeef9f2),
        add_gutter: hex(0xddf3e5),
        add_emph: hex(0xbce8cc),
        del_bg: hex(0xfdf1f0),
        del_gutter: hex(0xfae1df),
        del_emph: hex(0xf4c2be),
        green: hex(0x1f7a4c),
        green_bg: hex(0xe8f6ee),
        green_bd: hex(0xb6dec8),
        red: hex(0xc93b2b),
        red_bg: hex(0xfcecea),
        red_bd: hex(0xf2bcb6),
        amber: hex(0x9a5b13),
        amber_bg: hex(0xfdf4e3),
        amber_bd: hex(0xebd0a0),
        violet: hex(0x6d28d9),
        blue: hex(0x1d4ed8),
        on_accent: hex(0xffffff),
        selection: hex(0xd8e4f8),
    };

    /// The palette for a syntax theme with these editor colors: surfaces, borders
    /// and text follow the theme's background and foreground, so the whole window
    /// matches the code, and the signal colors come from Graphite or Stone Light,
    /// whichever suits the background.
    pub fn from_editor(c: &crate::highlight::EditorColors) -> Palette {
        let rgb = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
        let bg = rgb(c.background);
        let fg = rgb(c.foreground);
        let is_light = luminance(bg) > 0.5;
        let base = if is_light {
            Palette::STONE_LIGHT
        } else {
            Palette::GRAPHITE
        };
        // Recessed surfaces sit darker than the code; raised ones lean toward the text.
        let recess = |t: f32| {
            if is_light {
                tint(bg, fg, t * 0.5)
            } else {
                tint(bg, Color32::BLACK, t)
            }
        };
        let raise = |t: f32| tint(bg, fg, t);
        let wash = |c: Color32, t: f32| tint(bg, c, t);
        let (soft, mid, strong) = if is_light {
            (0.07, 0.13, 0.27)
        } else {
            (0.10, 0.15, 0.30)
        };
        Palette {
            is_light,
            canvas: recess(0.12),
            surface: bg,
            sidebar: recess(0.08),
            subtle: raise(0.025),
            hover: raise(0.07),
            border: raise(0.10),
            border_soft: raise(0.055),
            gutter: recess(0.04),
            gap: recess(0.10),
            empty: recess(0.14),
            text: fg,
            muted: tint(fg, bg, 0.38),
            faint: c.line_number.map(rgb).unwrap_or(tint(fg, bg, 0.6)),
            ink_bg: fg,
            ink_fg: bg,
            add_bg: wash(base.green, soft),
            add_gutter: wash(base.green, mid),
            add_emph: wash(base.green, strong),
            del_bg: wash(base.red, soft),
            del_gutter: wash(base.red, mid),
            del_emph: wash(base.red, strong),
            green_bg: wash(base.green, soft),
            green_bd: wash(base.green, strong),
            red_bg: wash(base.red, soft),
            red_bd: wash(base.red, strong),
            amber_bg: wash(base.amber, soft),
            amber_bd: wash(base.amber, strong),
            on_accent: if is_light { Color32::WHITE } else { bg },
            selection: wash(base.blue, if is_light { 0.15 } else { 0.2 }),
            ..base
        }
    }

    pub fn decision_color(&self, d: Decision) -> Color32 {
        match d {
            Decision::Pending => self.faint,
            Decision::Approve => self.green,
            Decision::Reject => self.red,
            Decision::Comment => self.amber,
            Decision::Ask => self.violet,
        }
    }

    pub fn severity_color(&self, s: crate::risk::Severity) -> Color32 {
        match s {
            crate::risk::Severity::High => self.red,
            crate::risk::Severity::Medium => self.amber,
            crate::risk::Severity::Low => self.muted,
        }
    }

    pub fn tone_color(&self, t: crate::brief::Tone) -> Color32 {
        use crate::brief::Tone;
        match t {
            Tone::Text => self.text,
            Tone::Dim => self.muted,
            Tone::Good => self.green,
            Tone::Warn => self.amber,
            Tone::Bad => self.red,
        }
    }

    pub fn tone_pill(&self, t: crate::brief::Tone) -> (Color32, Color32, Color32) {
        use crate::brief::Tone;
        match t {
            Tone::Good => (self.green, self.green_bg, self.green_bd),
            Tone::Warn => (self.amber, self.amber_bg, self.amber_bd),
            Tone::Bad => (self.red, self.red_bg, self.red_bd),
            Tone::Text | Tone::Dim => (self.muted, self.subtle, self.border),
        }
    }
}

/// Relative luminance of `c`, 0 (black) to 1 (white).
fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// The window palette for `kind` drawn with the syntax theme `syntax` (the
/// configured one when `None`), or the plain `kind` palette if the theme has no
/// colors to give.
pub(super) fn syntax_palette(kind: ThemeKind, syntax: Option<&str>) -> Palette {
    crate::highlight::registry()
        .editor_colors(syntax)
        .map(|c| Palette::from_editor(&c))
        .unwrap_or_else(|| kind.palette())
}

/// `c` mixed into `base`, opaque.
pub(super) fn tint(base: Color32, c: Color32, t: f32) -> Color32 {
    base.lerp_to_gamma(c, t)
}

use std::sync::LazyLock;

static SERIF: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("serif".into()));
static SANS_LIGHT: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("sans_light".into()));
static SANS_MEDIUM: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("sans_medium".into()));
static SANS_SEMIBOLD: LazyLock<FontFamily> =
    LazyLock::new(|| FontFamily::Name("sans_semibold".into()));
static MONO_LIGHT: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("mono_light".into()));
static MONO_MEDIUM: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("mono_medium".into()));
static ICONS: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("icons".into()));

/// Font family name for the editorial serif wordmark (`Approbo`).
pub(super) fn serif_family() -> FontFamily {
    SERIF.clone()
}

/// Geist Light (300) for quiet helper copy, subtle subtitles, and receding labels.
pub(super) fn sans_light(size: f32) -> FontId {
    FontId::new(size, SANS_LIGHT.clone())
}

/// Geist Medium (500) for primary buttons, active tabs/decisions, and selected filenames.
pub(super) fn sans_medium(size: f32) -> FontId {
    FontId::new(size, SANS_MEDIUM.clone())
}

/// Geist SemiBold (600) for page titles, uppercase micro-headings, and composer titles.
pub(super) fn sans_semibold(size: f32) -> FontId {
    FontId::new(size, SANS_SEMIBOLD.clone())
}

/// Geist Mono Light (300) for receding gutter line numbers, path prefixes, and key hints.
pub(super) fn mono_light(size: f32) -> FontId {
    FontId::new(size, MONO_LIGHT.clone())
}

/// Geist Mono Medium (500) for file heading basenames, hunk counters, stats, and shortcuts.
pub(super) fn mono_medium(size: f32) -> FontId {
    FontId::new(size, MONO_MEDIUM.clone())
}

/// Bundled Lucide icon font at `size` points.
pub(super) fn icon(size: f32) -> FontId {
    FontId::new(size, ICONS.clone())
}

/// Register the bundled Geist + Geist Mono weights as the default UI and code
/// fonts, plus a system serif font (if available) for the editorial *Approbo*
/// wordmark. Keeps egui's built-in fonts as fallbacks for symbols and emoji, and
/// a system font (if one is installed) for Chinese, Japanese and Korean.
pub(super) fn setup_fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();

    for (name, bytes) in [
        (
            "geist_light",
            include_bytes!("fonts/Geist-Light.ttf").as_slice(),
        ),
        (
            "geist_regular",
            include_bytes!("fonts/Geist-Regular.ttf").as_slice(),
        ),
        (
            "geist_medium",
            include_bytes!("fonts/Geist-Medium.ttf").as_slice(),
        ),
        (
            "geist_semibold",
            include_bytes!("fonts/Geist-SemiBold.ttf").as_slice(),
        ),
        (
            "geist_mono_light",
            include_bytes!("fonts/GeistMono-Light.ttf").as_slice(),
        ),
        (
            "geist_mono_regular",
            include_bytes!("fonts/GeistMono-Regular.ttf").as_slice(),
        ),
        (
            "geist_mono_medium",
            include_bytes!("fonts/GeistMono-Medium.ttf").as_slice(),
        ),
        ("lucide", include_bytes!("fonts/lucide.ttf").as_slice()),
    ] {
        defs.font_data
            .insert(name.into(), FontData::from_static(bytes).into());
    }

    let prop_fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallback = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let with_fallback = |primary: &str, secondary: &str, tail: &[String]| {
        let mut list = Vec::with_capacity(tail.len() + 2);
        list.push(primary.into());
        if secondary != primary {
            list.push(secondary.into());
        }
        list.extend(tail.iter().cloned());
        list
    };

    defs.families.insert(
        FontFamily::Proportional,
        with_fallback("geist_regular", "geist_regular", &prop_fallback),
    );
    defs.families.insert(
        FontFamily::Monospace,
        with_fallback("geist_mono_regular", "geist_mono_regular", &mono_fallback),
    );
    defs.families.insert(
        FontFamily::Name("sans_light".into()),
        with_fallback("geist_light", "geist_regular", &prop_fallback),
    );
    defs.families.insert(
        FontFamily::Name("sans_medium".into()),
        with_fallback("geist_medium", "geist_regular", &prop_fallback),
    );
    defs.families.insert(
        FontFamily::Name("sans_semibold".into()),
        with_fallback("geist_semibold", "geist_regular", &prop_fallback),
    );
    defs.families.insert(
        FontFamily::Name("mono_light".into()),
        with_fallback("geist_mono_light", "geist_mono_regular", &mono_fallback),
    );
    defs.families.insert(
        FontFamily::Name("mono_medium".into()),
        with_fallback("geist_mono_medium", "geist_mono_regular", &mono_fallback),
    );
    defs.families
        .insert(FontFamily::Name("icons".into()), vec!["lucide".into()]);

    let candidates = [
        "/usr/share/fonts/truetype/liberation/LiberationSerif-BoldItalic.ttf",
        "/usr/share/fonts/truetype/liberation2/LiberationSerif-BoldItalic.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif-BoldItalic.ttf",
        "/usr/share/fonts/truetype/noto/NotoSerif-BoldItalic.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSerif-Italic.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
        "/System/Library/Fonts/Supplemental/Georgia Bold Italic.ttf",
        "/System/Library/Fonts/Supplemental/Georgia Italic.ttf",
        "/System/Library/Fonts/NewYorkItalic.ttf",
        r"C:\Windows\Fonts\georgiaz.ttf",
        r"C:\Windows\Fonts\georgiai.ttf",
        r"C:\Windows\Fonts\timesbi.ttf",
    ];
    let mut serif_list = Vec::new();
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            defs.font_data
                .insert("approbo_serif".into(), FontData::from_owned(bytes).into());
            serif_list.push("approbo_serif".into());
            break;
        }
    }
    if let Some(prop) = defs.families.get(&FontFamily::Proportional) {
        serif_list.extend(prop.iter().cloned());
    }
    defs.families.insert(serif_family(), serif_list);
    ctx.set_fonts(defs);
}

/// Apply `pal` to `ctx`'s visuals and typography.
pub(super) fn setup_style(ctx: &egui::Context, pal: Palette) {
    ctx.set_theme(if pal.is_light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    let mut v = if pal.is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.panel_fill = pal.surface;
    v.window_fill = pal.surface;
    v.extreme_bg_color = pal.canvas;
    v.faint_bg_color = pal.subtle;
    v.override_text_color = Some(pal.text);
    v.selection.bg_fill = pal.selection;
    v.selection.stroke = Stroke::new(1.0, pal.muted);
    v.hyperlink_color = pal.blue;
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
    v.widgets.noninteractive.bg_fill = pal.surface;
    for (w, fill) in [
        (&mut v.widgets.inactive, pal.subtle),
        (&mut v.widgets.hovered, pal.hover),
        (&mut v.widgets.active, pal.hover),
    ] {
        w.corner_radius = CornerRadius::same(6);
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, pal.border);
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.faint);
    v.widgets.active.bg_stroke = Stroke::new(1.0, pal.muted);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(13.5));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(12.5));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(12.5));
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.scroll.floating = true;
        s.spacing.scroll.bar_width = 7.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;

    /// The code font must not join characters: Geist Mono 1.700 drew `->`, `=>`,
    /// `!==` and friends as ligatures one cell wide, which lost columns and drew
    /// over the character before them.
    #[test]
    fn code_font_draws_every_character_in_its_own_cell() {
        let ctx = egui::Context::default();
        setup_fonts(&ctx);
        let codes = [
            "$this->baz",
            "fn($y) => $y",
            "$x !== null",
            "a <= b",
            "--debug",
            "[...id]",
        ];
        let mut widths = Vec::new();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let width = |s: &str| {
                ui.painter()
                    .layout_no_wrap(s.into(), FontId::monospace(13.0), Color32::WHITE)
                    .size()
                    .x
            };
            widths = std::iter::once("s").chain(codes).map(width).collect();
        });
        out.textures_delta.clear();
        let cell = widths[0];
        for (code, w) in codes.iter().zip(&widths[1..]) {
            let cells = code.chars().count() as f32;
            assert!(
                (w - cells * cell).abs() < 0.5,
                "{code:?} is {w} wide, not {cells} cells of {cell}"
            );
        }
    }

    #[test]
    fn the_palette_follows_the_syntax_theme() {
        use crate::highlight::EditorColors;
        let dark = Palette::from_editor(&EditorColors {
            background: [0x28, 0x2a, 0x36],
            foreground: [0xf8, 0xf8, 0xf2],
            line_number: Some([0x62, 0x72, 0xa4]),
        });
        assert!(!dark.is_light);
        assert_eq!(dark.surface, hex(0x282a36));
        assert_eq!(dark.text, hex(0xf8f8f2));
        assert_eq!(dark.faint, hex(0x6272a4));
        assert_eq!(dark.green, Palette::GRAPHITE.green);
        assert!(luminance(dark.canvas) < luminance(dark.surface));
        assert!(luminance(dark.border) > luminance(dark.surface));

        let light = Palette::from_editor(&EditorColors {
            background: [0xfd, 0xf6, 0xe3],
            foreground: [0x65, 0x7b, 0x83],
            line_number: None,
        });
        assert!(light.is_light);
        assert_eq!(light.surface, hex(0xfdf6e3));
        assert_eq!(light.red, Palette::STONE_LIGHT.red);
        assert!(luminance(light.canvas) < luminance(light.surface));
    }

    #[test]
    fn remembers_the_theme_and_keeps_other_keys() {
        let dir = testutil::temp_dir("window-theme");
        let p = dir.join("window.json");
        assert_eq!(load_theme(&p), ThemePref::System);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, r#"{"other": 1}"#).unwrap();
        save_theme(&p, ThemePref::StoneLight).unwrap();
        assert_eq!(load_theme(&p), ThemePref::StoneLight);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["other"], 1);
        save_theme(&p, ThemePref::Graphite).unwrap();
        assert_eq!(load_theme(&p), ThemePref::Graphite);
        save_theme(&p, ThemePref::System).unwrap();
        assert_eq!(load_theme(&p), ThemePref::System);
        assert_eq!(
            ThemePref::System.resolve(Some(egui::Theme::Light)),
            ThemeKind::StoneLight
        );
        assert_eq!(
            ThemePref::System.resolve(Some(egui::Theme::Dark)),
            ThemeKind::Graphite
        );
        assert_eq!(ThemePref::System.resolve(None), ThemeKind::Graphite);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_state_falls_back_to_system() {
        let dir = testutil::temp_dir("window-theme-bad");
        let p = dir.join("window.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(load_theme(&p), ThemePref::System);
        std::fs::write(&p, r#"{"theme": "sepia"}"#).unwrap();
        assert_eq!(load_theme(&p), ThemePref::System);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembers_split_ratio_and_clamps_bounds() {
        let dir = testutil::temp_dir("window-split-ratio");
        let p = dir.join("window.json");
        assert_eq!(load_split_ratio_from(&p, 0.5, 0.15, 0.85), 0.5);
        std::fs::create_dir_all(&dir).unwrap();
        save_theme(&p, ThemePref::StoneLight).unwrap();
        save_split_ratio_to(&p, 0.35).unwrap();
        assert!((load_split_ratio_from(&p, 0.5, 0.15, 0.85) - 0.35).abs() < 1e-5);
        // Keeps the saved theme untouched.
        assert_eq!(load_theme(&p), ThemePref::StoneLight);
        // Out-of-range ratios clamp cleanly.
        save_split_ratio_to(&p, 0.99).unwrap();
        assert_eq!(load_split_ratio_from(&p, 0.5, 0.15, 0.85), 0.85);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
