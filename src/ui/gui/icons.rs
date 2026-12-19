// SPDX-License-Identifier: GPL-3.0-or-later
//! Small monochrome icons rendered from the bundled Lucide icon font, so they
//! look crisp and consistent on every system and DPI.

use eframe::egui::{self, Align2, Color32, Pos2, vec2};

/// Default Lucide glyph size in points.
const SIZE: f32 = 14.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Icon {
    /// A speech bubble: a line comment.
    Bubble,
    /// A speech bubble with dots: what the agent said.
    Message,
    Trash,
    /// Read-only: you look, nothing changes.
    Eye,
    /// Linked to a sub-agent.
    Link,
    Warning,
    /// An arrow pointing left: where a renamed file came from.
    From,
    /// Lines with a bar beside them: picked lines.
    Lines,
    /// A circular arrow: what you said last time.
    Again,
    /// A checkmark: approve.
    Check,
    /// A gear: settings.
    Settings,
    /// A magnifying glass: search.
    Search,
    /// A cross: close modal or remove item.
    Close,
    /// Stacked rows: unified layout.
    Rows,
    /// Two side-by-side columns: split layout.
    Columns,
    /// Responsive frame: auto layout.
    AutoLayout,
    /// Downward chevron: closed dropdown.
    ChevronDown,
    /// Upward chevron: open dropdown.
    ChevronUp,
    /// Stacked sheets: files explorer sidebar.
    Files,
    /// Tray: multi-session inbox sidebar.
    Inbox,
    /// Branching paths: Git history sidebar.
    GitBranch,
}

impl Icon {
    /// Codepoint in `fonts/lucide.ttf` (from `lucide-static/font/info.json`).
    const fn glyph(self) -> char {
        match self {
            Self::Bubble => '\u{e117}',      // message-square
            Self::Message => '\u{e570}',     // message-square-more
            Self::Trash => '\u{e18e}',       // trash-2
            Self::Eye => '\u{e0ba}',         // eye
            Self::Link => '\u{e103}',        // link-2
            Self::Warning => '\u{e193}',     // triangle-alert
            Self::From => '\u{e048}',        // arrow-left
            Self::Lines => '\u{e49e}',       // text-quote
            Self::Again => '\u{e149}',       // rotate-cw
            Self::Check => '\u{e06c}',       // check
            Self::Settings => '\u{e154}',    // settings
            Self::Search => '\u{e151}',      // search
            Self::Close => '\u{e1b2}',       // x
            Self::Rows => '\u{e58a}',        // rows-3
            Self::Columns => '\u{e098}',     // columns-2
            Self::AutoLayout => '\u{e692}',  // panel-left-right-dashed
            Self::ChevronDown => '\u{e06d}', // chevron-down
            Self::ChevronUp => '\u{e070}',   // chevron-up
            Self::Files => '\u{e0cf}',       // files
            Self::Inbox => '\u{e0f7}',       // inbox
            Self::GitBranch => '\u{e0e5}',   // git-branch
        }
    }
}

/// Draw `icon` centered at `c`, in `color`.
pub(super) fn paint(p: &egui::Painter, c: Pos2, icon: Icon, color: Color32) {
    let mut buf = [0u8; 4];
    let s = icon.glyph().encode_utf8(&mut buf);
    p.text(c, Align2::CENTER_CENTER, s, super::theme::icon(SIZE), color);
}

/// Allocate room for `icon` in the layout and draw it, a little smaller than a
/// button's. The response carries hover, for a tooltip.
pub(super) fn label(ui: &mut egui::Ui, icon: Icon, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint(ui.painter(), rect.center(), icon, color);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ICONS: [Icon; 21] = [
        Icon::Bubble,
        Icon::Message,
        Icon::Trash,
        Icon::Eye,
        Icon::Link,
        Icon::Warning,
        Icon::From,
        Icon::Lines,
        Icon::Again,
        Icon::Check,
        Icon::Settings,
        Icon::Search,
        Icon::Close,
        Icon::Rows,
        Icon::Columns,
        Icon::AutoLayout,
        Icon::ChevronDown,
        Icon::ChevronUp,
        Icon::Files,
        Icon::Inbox,
        Icon::GitBranch,
    ];

    #[test]
    fn every_icon_exists_in_bundled_lucide_font() {
        let ctx = egui::Context::default();
        super::super::theme::setup_fonts(&ctx);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let font = super::super::theme::icon(SIZE);
            ui.fonts_mut(|fonts| {
                for icon in ALL_ICONS {
                    let ch = icon.glyph();
                    assert!(
                        fonts.has_glyph(&font, ch),
                        "Icon::{icon:?} (U+{:04X}) is missing from fonts/lucide.ttf",
                        ch as u32
                    );
                }
            });
        });
        out.textures_delta.clear();
    }
}
