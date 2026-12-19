// SPDX-License-Identifier: GPL-3.0-or-later
//! The window's frame. By default approbo draws its own, so the window looks the
//! same everywhere (WSLg's frame around X11 windows looks especially out of place):
//! the top bar moves the window, buttons minimize, maximize and close it, its edges
//! resize it, and a thin border outlines it. On macOS the system's traffic lights
//! stay, inside the top bar.

use super::theme::Palette;
use eframe::egui::{
    self, Color32, CursorIcon, Rect, ResizeDirection, Sense, Stroke, ViewportCommand, vec2,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Frame {
    /// The system's title bar and border.
    System,
    /// No system frame: approbo draws the buttons, edges and border.
    Own,
    /// macOS: the system's buttons over the top bar, which moves the window.
    Inline,
}

impl Frame {
    /// `APPROBO_TITLE_BAR=system|own` overrides the default.
    pub(super) fn pick() -> Frame {
        match std::env::var("APPROBO_TITLE_BAR").as_deref() {
            Ok("system") => Frame::System,
            Ok("own") if !cfg!(target_os = "macos") => Frame::Own,
            _ if cfg!(target_os = "macos") => Frame::Inline,
            _ => Frame::Own,
        }
    }

    pub(super) fn viewport(self, v: egui::ViewportBuilder) -> egui::ViewportBuilder {
        match self {
            Frame::System => v,
            Frame::Own => v.with_decorations(false),
            Frame::Inline => v
                .with_fullsize_content_view(true)
                .with_titlebar_shown(false)
                .with_title_shown(false),
        }
    }

    /// The top bar stands in for the title bar.
    pub(super) fn is_drawn(self) -> bool {
        self != Frame::System
    }

    /// Room at the top bar's left for the system's buttons.
    pub(super) fn left_inset(self) -> f32 {
        if self == Frame::Inline { 64.0 } else { 0.0 }
    }
}

/// Whether the window fills the screen: maximized, or standing in for it on WSLg.
fn maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false)) || wslg(ctx).restore.is_some()
}

/// Maximize or restore the window.
fn set_maximized(ctx: &egui::Context, on: bool) {
    let mut w = wslg(ctx);
    if !on && (w.restore.is_some() || w.stage != Stage::Idle) {
        let restore = w.cancel();
        ctx.data_mut(|d| d.insert_temp(wslg_id(), w));
        if let Some(r) = restore {
            place(ctx, r);
            return;
        }
    }
    ctx.send_viewport_cmd(ViewportCommand::Maximized(on));
}

/// WSLg shows a maximized X11 window without its own frame (approbo's) shifted by
/// the 32px margin of the frame WSLg's window manager puts around it, so its right
/// and bottom edges, with the close button, end up off the screen. A normal window
/// of the same size in the same place shows correctly. So on WSLg, once the
/// window manager maximizes the window, approbo notes where it put it, restores it
/// and moves the normal window there; restoring goes back to the size it had.
///
/// The window manager's changes arrive over several frames, the position after
/// the size, so each step waits until the window's place stops changing.
#[derive(Clone, Copy, Default)]
struct Wslg {
    /// Where the window was before it filled the screen, while it does.
    restore: Option<Rect>,
    /// Where the window manager maximized it.
    target: Option<Rect>,
    /// The window's place on the last frame, to tell when it has settled.
    last: Option<Rect>,
    /// The window's place the last time it was a normal window.
    normal: Option<Rect>,
    stage: Stage,
}

impl Wslg {
    /// Cancel any in-progress WSLg maximize/restore transition and take the saved restore rect.
    fn cancel(&mut self) -> Option<Rect> {
        self.stage = Stage::Idle;
        self.target = None;
        self.restore.take()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Stage {
    #[default]
    Idle,
    /// Maximized: waiting for its place to settle.
    Maximized,
    /// Asked the window manager to restore it; counts frames waited so far.
    Restoring(u8),
    /// Moved to `target`, this many times so far.
    Placing(u8),
}

/// Times to move the window before giving up on it landing on `target`.
const PLACE_TRIES: u8 = 5;
/// Frames to wait for the WM to clear `maximized` before giving up.
const RESTORE_TRIES: u8 = 20;

fn wslg_id() -> egui::Id {
    egui::Id::unique("approbo wslg maximize")
}

fn wslg(ctx: &egui::Context) -> Wslg {
    ctx.data(|d| d.get_temp(wslg_id())).unwrap_or_default()
}

/// Pure state transition for [`wslg_maximize`]; returns viewport commands to emit.
fn step_wslg(w: &mut Wslg, max: bool, inner: Rect) -> Vec<ViewportCommand> {
    let mut cmds = Vec::new();
    let settled = w.last == Some(inner);
    w.last = Some(inner);
    match w.stage {
        Stage::Idle if max => w.stage = Stage::Maximized,
        Stage::Idle => {
            if w.restore.is_none() {
                w.normal = Some(inner);
            }
        }
        Stage::Maximized if !max => {
            w.stage = Stage::Idle;
        }
        Stage::Maximized if settled => {
            w.target = Some(inner);
            w.restore = w.normal.or(Some(inner));
            w.stage = Stage::Restoring(0);
            cmds.push(ViewportCommand::Maximized(false));
        }
        Stage::Restoring(_) if !max && settled => {
            if let Some(t) = w.target {
                cmds.push(ViewportCommand::OuterPosition(t.min));
                cmds.push(ViewportCommand::InnerSize(t.size()));
            }
            w.stage = Stage::Placing(1);
        }
        Stage::Restoring(n) if n >= RESTORE_TRIES => {
            w.stage = Stage::Idle;
            w.target = None;
            w.restore = None;
        }
        Stage::Restoring(n) => {
            w.stage = Stage::Restoring(n + 1);
        }
        Stage::Placing(n) if settled => {
            if Some(inner) == w.target || n >= PLACE_TRIES {
                w.stage = Stage::Idle;
            } else if let Some(t) = w.target {
                cmds.push(ViewportCommand::OuterPosition(t.min));
                cmds.push(ViewportCommand::InnerSize(t.size()));
                w.stage = Stage::Placing(n + 1);
            }
        }
        _ => {}
    }
    cmds
}

/// Turns the window manager's maximize into a normal window of the same size, on
/// WSLg. Call it every frame there. See [`Wslg`].
pub(super) fn wslg_maximize(ctx: &egui::Context) {
    let (max, inner) = ctx.input(|i| (i.viewport().maximized, i.viewport().inner_rect));
    let (Some(max), Some(inner)) = (max, inner) else {
        return;
    };
    let mut w = wslg(ctx);
    for cmd in step_wslg(&mut w, max, inner) {
        ctx.send_viewport_cmd(cmd);
    }
    if w.stage != Stage::Idle {
        ctx.request_repaint_after(std::time::Duration::from_millis(80));
    }
    ctx.data_mut(|d| d.insert_temp(wslg_id(), w));
}

/// Move and size the window so its inside covers `r`. WSLg's window manager
/// reports a frame around the window that it doesn't draw, and moves the window
/// itself to the position asked for, so `r`'s corner goes in unchanged.
fn place(ctx: &egui::Context, r: Rect) {
    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(r.min));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(r.size()));
}

/// Makes `rect`'s empty space move the window, and double-clicking it maximize.
/// Call it before drawing the widgets in `rect`, so they stay on top of it.
pub(super) fn drag_area(ui: &mut egui::Ui, rect: Rect) {
    let r = ui.interact(rect, ui.scope_id().with("drag"), Sense::click_and_drag());
    if r.double_clicked() {
        let max = maximized(ui.ctx());
        set_maximized(ui.ctx(), !max);
    } else if r.drag_started() {
        // Dragged away, a window standing in for a maximized one is a normal one.
        let mut w = wslg(ui.ctx());
        if w.restore.is_some() || w.stage != Stage::Idle {
            w.cancel();
            ui.ctx().data_mut(|d| d.insert_temp(wslg_id(), w));
        }
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// Close, maximize and minimize, for a right-to-left layout.
pub(super) fn window_buttons(ui: &mut egui::Ui, pal: &Palette) {
    let ctx = ui.ctx().clone();
    let max = maximized(&ctx);
    ui.spacing_mut().item_spacing.x = 2.0;
    if window_button(ui, Icon::Close, "Close", pal).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
    let tip = if max { "Restore" } else { "Maximize" };
    if window_button(ui, Icon::Maximize(max), tip, pal).clicked() {
        set_maximized(&ctx, !max);
    }
    if window_button(ui, Icon::Minimize, "Minimize", pal).clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Close,
    /// Whether the window is maximized now, so the button restores it.
    Maximize(bool),
    Minimize,
}

fn window_button(ui: &mut egui::Ui, icon: Icon, tip: &str, pal: &Palette) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(32.0, 26.0), Sense::click());
    let p = ui.painter();
    let close = matches!(icon, Icon::Close);
    if r.hovered() {
        let fill = if close {
            Color32::from_rgb(0xc4, 0x2b, 0x1c)
        } else {
            pal.hover
        };
        p.rect_filled(rect, 5, fill);
    }
    let col = if r.hovered() && close {
        Color32::WHITE
    } else if r.hovered() {
        pal.text
    } else {
        pal.muted
    };
    let s = Stroke::new(1.2, col);
    let c = rect.center();
    match icon {
        Icon::Close => {
            let d = 4.5;
            p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], s);
            p.line_segment([c + vec2(-d, d), c + vec2(d, -d)], s);
        }
        Icon::Maximize(false) => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(9.0, 9.0)),
                1,
                s,
                egui::StrokeKind::Middle,
            );
        }
        Icon::Maximize(true) => {
            let back = Rect::from_center_size(c + vec2(1.5, -1.5), vec2(7.5, 7.5));
            let front = Rect::from_center_size(c + vec2(-1.5, 1.5), vec2(7.5, 7.5));
            p.rect_stroke(back, 1, s, egui::StrokeKind::Middle);
            p.rect_filled(front, 1, restore_icon_fill(r.hovered(), pal));
            p.rect_stroke(front, 1, s, egui::StrokeKind::Middle);
        }
        Icon::Minimize => {
            p.hline(c.x - 4.5..=c.x + 4.5, c.y, s);
        }
    }
    r.on_hover_text(tip)
}

fn restore_icon_fill(hovered: bool, pal: &Palette) -> Color32 {
    if hovered { pal.hover } else { pal.surface }
}

/// Resizing from the window's edges, and the border around it. Call it after
/// everything else, so the border is on top.
pub(super) fn edges(ctx: &egui::Context, pal: &Palette) {
    let screen = ctx.content_rect();
    let max = maximized(ctx);
    if !max {
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("window border"));
        ctx.layer_painter(layer).rect_stroke(
            screen,
            0,
            Stroke::new(1.0, pal.border),
            egui::StrokeKind::Inside,
        );
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    if max {
        return;
    }
    let Some(dir) = resize_dir(screen, pos, 5.0) else {
        return;
    };
    ctx.set_cursor_icon(cursor(dir));
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

/// Which edge or corner `pos` is within `grip` of, corners reaching further.
fn resize_dir(screen: Rect, pos: egui::Pos2, grip: f32) -> Option<ResizeDirection> {
    let near = |d: f32, g: f32| d >= 0.0 && d < g;
    let corner = grip * 3.0;
    let (l, r) = (pos.x - screen.left(), screen.right() - pos.x);
    let (t, b) = (pos.y - screen.top(), screen.bottom() - pos.y);
    let west = near(l, grip) || (near(l, corner) && (near(t, grip) || near(b, grip)));
    let east = near(r, grip) || (near(r, corner) && (near(t, grip) || near(b, grip)));
    let north = near(t, grip) || (near(t, corner) && (near(l, grip) || near(r, grip)));
    let south = near(b, grip) || (near(b, corner) && (near(l, grip) || near(r, grip)));
    use ResizeDirection::*;
    Some(match (north, south, west, east) {
        (true, _, true, _) => NorthWest,
        (true, _, _, true) => NorthEast,
        (_, true, true, _) => SouthWest,
        (_, true, _, true) => SouthEast,
        (true, ..) => North,
        (_, true, ..) => South,
        (_, _, true, _) => West,
        (_, _, _, true) => East,
        _ => return None,
    })
}

fn cursor(dir: ResizeDirection) -> CursorIcon {
    use ResizeDirection::*;
    match dir {
        North => CursorIcon::ResizeNorth,
        South => CursorIcon::ResizeSouth,
        East => CursorIcon::ResizeEast,
        West => CursorIcon::ResizeWest,
        NorthEast => CursorIcon::ResizeNorthEast,
        NorthWest => CursorIcon::ResizeNorthWest,
        SouthEast => CursorIcon::ResizeSouthEast,
        SouthWest => CursorIcon::ResizeSouthWest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn resize_edges_and_corners() {
        let s = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0));
        assert!(resize_dir(s, pos2(50.0, 50.0), 5.0).is_none());
        assert!(matches!(
            resize_dir(s, pos2(2.0, 50.0), 5.0),
            Some(ResizeDirection::West)
        ));
        assert!(matches!(
            resize_dir(s, pos2(50.0, 98.0), 5.0),
            Some(ResizeDirection::South)
        ));
        // Near a corner along an edge counts as the corner.
        assert!(matches!(
            resize_dir(s, pos2(12.0, 1.0), 5.0),
            Some(ResizeDirection::NorthWest)
        ));
        assert!(matches!(
            resize_dir(s, pos2(98.0, 98.0), 5.0),
            Some(ResizeDirection::SouthEast)
        ));
    }

    #[test]
    fn wslg_maximize_resets_when_unmaximized_before_settling() {
        let normal = Rect::from_min_max(pos2(10.0, 10.0), pos2(810.0, 610.0));
        let mid = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 800.0));
        let mut w = Wslg::default();
        // Normal frame records w.normal.
        assert!(step_wslg(&mut w, false, normal).is_empty());
        // WM maximizes: enters Stage::Maximized.
        assert!(step_wslg(&mut w, true, mid).is_empty());
        assert_eq!(w.stage, Stage::Maximized);
        // WM unmaximizes before settling: must reset to Idle without capturing restore/target.
        assert!(step_wslg(&mut w, false, mid).is_empty());
        assert_eq!(w.stage, Stage::Idle);
        assert!(w.restore.is_none());
        assert!(w.target.is_none());
    }

    #[test]
    fn wslg_restoring_times_out_and_clears_restore_when_wm_ignores_unmaximize() {
        let max_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0));
        let mut w = Wslg {
            restore: Some(Rect::from_min_max(pos2(10.0, 10.0), pos2(810.0, 610.0))),
            target: Some(max_rect),
            last: Some(max_rect),
            normal: None,
            stage: Stage::Restoring(0),
        };
        for _ in 0..=RESTORE_TRIES {
            let _ = step_wslg(&mut w, true, max_rect);
        }
        assert_eq!(w.stage, Stage::Idle);
        assert!(w.target.is_none());
        assert!(w.restore.is_none());
    }

    #[test]
    fn wslg_cancel_resets_stage_and_target_so_restore_is_not_re_maximized() {
        let normal = Rect::from_min_max(pos2(10.0, 10.0), pos2(810.0, 610.0));
        let max_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0));
        let mut w = Wslg {
            restore: Some(normal),
            target: Some(max_rect),
            last: Some(max_rect),
            normal: Some(normal),
            stage: Stage::Placing(2),
        };
        assert_eq!(w.cancel(), Some(normal));
        assert_eq!(w.stage, Stage::Idle);
        assert!(w.target.is_none());
        assert!(w.restore.is_none());
        // Subsequent step does not emit placement commands back to max_rect.
        assert!(step_wslg(&mut w, false, normal).is_empty());
    }

    #[test]
    fn wslg_restoring_times_out_and_clears_restore_even_when_unmaximized_before_settling() {
        let max_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0));
        let mut w = Wslg {
            restore: Some(Rect::from_min_max(pos2(10.0, 10.0), pos2(810.0, 610.0))),
            target: Some(max_rect),
            last: Some(max_rect),
            normal: None,
            stage: Stage::Restoring(0),
        };
        for i in 0..=RESTORE_TRIES {
            // Keep changing inner rect while max == false so !settled holds until timeout.
            let changing =
                Rect::from_min_max(pos2(0.0, 0.0), pos2(800.0 + i as f32, 600.0 + i as f32));
            let _ = step_wslg(&mut w, false, changing);
        }
        assert_eq!(w.stage, Stage::Idle);
        assert!(w.target.is_none());
        assert!(
            w.restore.is_none(),
            "Restoring timeout must clear w.restore even when max == false"
        );
    }

    #[test]
    fn hovered_restore_icon_fills_inner_rect_with_hover_color() {
        let ctx = egui::Context::default();
        let pal = Palette::GRAPHITE;
        assert_ne!(pal.hover, pal.surface);

        let mut btn_rect = Rect::NOTHING;
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            btn_rect = window_button(ui, Icon::Maximize(true), "Restore", &pal).rect;
        });
        out1.textures_delta.clear();

        let mut raw = egui::RawInput::default();
        raw.events
            .push(egui::Event::PointerMoved(btn_rect.center()));
        let mut out2 = ctx.run_ui(raw, |ui| {
            let _ = window_button(ui, Icon::Maximize(true), "Restore", &pal);
        });
        out2.textures_delta.clear();

        let has_hover_front_rect = out2.shapes.iter().any(|cs| {
            fn check(shape: &egui::Shape, pal: &Palette) -> bool {
                match shape {
                    egui::Shape::Rect(r) => {
                        (r.rect.width() - 7.5).abs() < 0.1
                            && (r.rect.height() - 7.5).abs() < 0.1
                            && r.fill == pal.hover
                    }
                    egui::Shape::Vec(v) => v.iter().any(|s| check(s, pal)),
                    _ => false,
                }
            }
            check(&cs.shape, &pal)
        });
        assert!(
            has_hover_front_rect,
            "hovered restore icon front rect should fill with pal.hover"
        );
    }
}
