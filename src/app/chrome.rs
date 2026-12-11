//! Borderless window chrome: our own minimize / maximize / close buttons,
//! drag-to-move regions, edge resizing, and Windows 11 rounded corners.

use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Stroke, Vec2};
use egui::viewport::ResizeDirection;

use crate::ui::theme::{TEXT_PRIMARY, TEXT_SECONDARY};

use super::YtmApp;

/// Width reserved at the top-right for the window buttons.
pub(super) const CONTROLS_WIDTH: f32 = 3.0 * BUTTON_W;
/// Height of the window-button strip.
pub(super) const CONTROLS_HEIGHT: f32 = 32.0;
const BUTTON_W: f32 = 46.0;
/// Grab band along the window edges for resizing.
const RESIZE_BAND: f32 = 5.0;
const CLOSE_RED: Color32 = Color32::from_rgb(196, 43, 28);

fn is_maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

/// Make `rect` move the window when dragged and toggle maximize on
/// double-click. Call before adding the widgets that sit on top of it.
pub(super) fn drag_region(ui: &egui::Ui, rect: Rect, id: &str) {
    let resp = ui.interact(rect, Id::new(("window_drag", id)), Sense::click_and_drag());
    if resp.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if resp.double_clicked() {
        let max = is_maximized(ui.ctx());
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
    }
}

enum Btn {
    Minimize,
    Maximize { restore: bool },
    Close,
}

fn paint_glyph(p: &egui::Painter, c: Pos2, btn: &Btn, color: Color32) {
    let s = Stroke::new(1.0_f32, color);
    let h = 5.0;
    match btn {
        Btn::Minimize => {
            p.line_segment([c + Vec2::new(-h, 0.5), c + Vec2::new(h, 0.5)], s);
        }
        Btn::Maximize { restore: false } => {
            p.rect_stroke(Rect::from_center_size(c, Vec2::splat(2.0 * h)), 1.0, s, egui::StrokeKind::Inside);
        }
        Btn::Maximize { restore: true } => {
            let back = Rect::from_center_size(c + Vec2::new(2.0, -2.0), Vec2::splat(2.0 * h - 2.0));
            let front = Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::splat(2.0 * h - 2.0));
            p.line_segment([back.left_top(), back.right_top()], s);
            p.line_segment([back.right_top(), back.right_bottom()], s);
            p.rect_stroke(front, 1.0, s, egui::StrokeKind::Inside);
        }
        Btn::Close => {
            p.line_segment([c + Vec2::new(-h, -h), c + Vec2::new(h, h)], s);
            p.line_segment([c + Vec2::new(-h, h), c + Vec2::new(h, -h)], s);
        }
    }
}

impl YtmApp {
    /// Minimize / maximize / close, pinned to the window's top-right corner.
    pub(super) fn window_controls(&mut self, ctx: &egui::Context) {
        let maximized = is_maximized(ctx);
        egui::Area::new(Id::new("window_controls"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_TOP, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.horizontal(|ui| {
                    for btn in [Btn::Minimize, Btn::Maximize { restore: maximized }, Btn::Close] {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(BUTTON_W, CONTROLS_HEIGHT), Sense::click());
                        let close = matches!(btn, Btn::Close);
                        // Square off the top-right corner hover only when maximized.
                        let radius = if close && !maximized {
                            egui::CornerRadius { ne: 8, ..Default::default() }
                        } else {
                            egui::CornerRadius::ZERO
                        };
                        let (fill, fg) = match (resp.is_pointer_button_down_on(), resp.hovered(), close) {
                            (true, _, true) => (CLOSE_RED.gamma_multiply(0.85), Color32::WHITE),
                            (_, true, true) => (CLOSE_RED, Color32::WHITE),
                            (true, _, false) => (Color32::from_white_alpha(14), TEXT_PRIMARY),
                            (_, true, false) => (Color32::from_white_alpha(22), TEXT_PRIMARY),
                            _ => (Color32::TRANSPARENT, TEXT_SECONDARY),
                        };
                        ui.painter().rect_filled(rect, radius, fill);
                        paint_glyph(ui.painter(), rect.center(), &btn, fg);
                        if resp.clicked() {
                            let cmd = match btn {
                                Btn::Minimize => egui::ViewportCommand::Minimized(true),
                                Btn::Maximize { .. } => egui::ViewportCommand::Maximized(!maximized),
                                Btn::Close => egui::ViewportCommand::Close,
                            };
                            ctx.send_viewport_cmd(cmd);
                        }
                    }
                });
            });
    }

    /// Resize from the window edges (the OS frame is gone). Must run before
    /// the panels so it sees presses first.
    pub(super) fn window_resize_edges(&mut self, ctx: &egui::Context) {
        if is_maximized(ctx) {
            return;
        }
        let screen = ctx.screen_rect();
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
        let left = pos.x - screen.left() <= RESIZE_BAND;
        let right = screen.right() - pos.x <= RESIZE_BAND;
        let top = pos.y - screen.top() <= RESIZE_BAND;
        let bottom = screen.bottom() - pos.y <= RESIZE_BAND;
        let (dir, cursor) = match (left, right, top, bottom) {
            (true, _, true, _) => (ResizeDirection::NorthWest, egui::CursorIcon::ResizeNorthWest),
            (_, true, true, _) => (ResizeDirection::NorthEast, egui::CursorIcon::ResizeNorthEast),
            (true, _, _, true) => (ResizeDirection::SouthWest, egui::CursorIcon::ResizeSouthWest),
            (_, true, _, true) => (ResizeDirection::SouthEast, egui::CursorIcon::ResizeSouthEast),
            (true, ..) => (ResizeDirection::West, egui::CursorIcon::ResizeWest),
            (_, true, ..) => (ResizeDirection::East, egui::CursorIcon::ResizeEast),
            (_, _, true, _) => (ResizeDirection::North, egui::CursorIcon::ResizeNorth),
            (.., true) => (ResizeDirection::South, egui::CursorIcon::ResizeSouth),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

/// Ask Windows 11 to round the borderless window's corners (no-op elsewhere).
pub(super) fn round_window_corners(cc: &eframe::CreationContext<'_>) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
        };
        let Ok(handle) = cc.window_handle() else { return };
        if let RawWindowHandle::Win32(h) = handle.as_raw() {
            let pref = DWMWCP_ROUND;
            // SAFETY: valid HWND from eframe; attribute takes a DWORD-sized enum.
            unsafe {
                DwmSetWindowAttribute(
                    h.hwnd.get() as _,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    &pref as *const _ as *const _,
                    std::mem::size_of_val(&pref) as u32,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = cc;
}
