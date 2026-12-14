//! Small, hand-painted widget kit: vector icons (no emoji / icon fonts),
//! icon buttons, pills, chips, toggles and slim sliders.

use std::f32::consts::{PI, TAU};

use egui::{
    Align2, Color32, CornerRadius, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2,
    vec2,
};

use super::theme::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Home,
    Explore,
    Search,
    Library,
    Settings,
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartFilled,
    ThumbDown,
    Volume,
    VolumeLow,
    VolumeMute,
    Queue,
    Lyrics,
    Plus,
    PlayNext,
    More,
    Back,
    Close,
    Refresh,
    History,
    Playlist,
    Album,
    Artist,
    Radio,
    Note,
    Logout,
    Video,
    Fullscreen,
}

/// Paint `icon` into `rect`, drawing in a 0..1 unit square scaled to the rect.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let o = rect.center() - vec2(s, s) * 0.5;
    let p = |x: f32, y: f32| -> Pos2 { o + vec2(x * s, y * s) };
    let w = (s * 0.085).clamp(1.3, 2.4);
    let st = Stroke::new(w, color);
    let line = |pts: &[(f32, f32)]| {
        painter.add(Shape::line(pts.iter().map(|&(x, y)| p(x, y)).collect(), st));
    };
    let fill = |pts: &[(f32, f32)]| {
        painter.add(Shape::convex_polygon(
            pts.iter().map(|&(x, y)| p(x, y)).collect(),
            color,
            Stroke::NONE,
        ));
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<Pos2> {
        let n = 20;
        (0..=n)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / n as f32;
                p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };

    match icon {
        Icon::Play => fill(&[(0.3, 0.18), (0.3, 0.82), (0.84, 0.5)]),
        Icon::Pause => {
            let r = CornerRadius::same((s * 0.04) as u8);
            painter.rect_filled(Rect::from_min_max(p(0.25, 0.2), p(0.41, 0.8)), r, color);
            painter.rect_filled(Rect::from_min_max(p(0.59, 0.2), p(0.75, 0.8)), r, color);
        }
        Icon::Prev => {
            painter.rect_filled(Rect::from_min_max(p(0.2, 0.24), p(0.29, 0.76)), 1.0, color);
            fill(&[(0.8, 0.22), (0.8, 0.78), (0.31, 0.5)]);
        }
        Icon::Next => {
            painter.rect_filled(Rect::from_min_max(p(0.71, 0.24), p(0.8, 0.76)), 1.0, color);
            fill(&[(0.2, 0.22), (0.69, 0.5), (0.2, 0.78)]);
        }
        Icon::Shuffle => {
            line(&[(0.16, 0.3), (0.36, 0.3), (0.62, 0.7), (0.84, 0.7)]);
            line(&[(0.16, 0.7), (0.36, 0.7), (0.62, 0.3), (0.84, 0.3)]);
            line(&[(0.74, 0.2), (0.84, 0.3), (0.74, 0.4)]);
            line(&[(0.74, 0.6), (0.84, 0.7), (0.74, 0.8)]);
        }
        Icon::Repeat | Icon::RepeatOne => {
            // A loop with rounded corners: top run heads right, bottom run
            // heads left, each ending in a solid arrowhead.
            let rc = 0.1;
            let mut top = vec![p(0.12, 0.54), p(0.12, 0.27 + rc)];
            top.extend(arc(0.12 + rc, 0.27 + rc, rc, PI, PI * 1.5));
            top.push(p(0.68, 0.27));
            painter.add(Shape::line(top, st));
            fill(&[(0.66, 0.13), (0.88, 0.27), (0.66, 0.41)]);
            let mut bottom = vec![p(0.88, 0.46), p(0.88, 0.73 - rc)];
            bottom.extend(arc(0.88 - rc, 0.73 - rc, rc, 0.0, PI * 0.5));
            bottom.push(p(0.32, 0.73));
            painter.add(Shape::line(bottom, st));
            fill(&[(0.34, 0.59), (0.12, 0.73), (0.34, 0.87)]);
            if icon == Icon::RepeatOne {
                painter.text(p(0.5, 0.5), Align2::CENTER_CENTER, "1", semibold(s * 0.3), color);
            }
        }
        Icon::Heart | Icon::HeartFilled => {
            // Classic heart: two round lobes, straight sides tangent to them,
            // meeting in a point at the bottom.
            let (lx, cy, r) = (0.325_f32, 0.38_f32, 0.185_f32);
            let tip = (0.5_f32, 0.84_f32);
            // Tangent from the tip to the left lobe's outer side (y grows down).
            let (dx, dy) = (tip.0 - lx, tip.1 - cy);
            let d = (dx * dx + dy * dy).sqrt();
            let a_tan = dy.atan2(dx) + (r / d).acos();
            // Where the two lobes meet at the top centre.
            let a_dip = (-((r * r - (0.5 - lx).powi(2)).max(0.0).sqrt())).atan2(0.5 - lx) + TAU;
            let left = arc(lx, cy, r, a_tan, a_dip);
            // Mirror image for the right lobe.
            let right: Vec<Pos2> = left.iter().rev().map(|q| p(1.0 - (q.x - o.x) / s, (q.y - o.y) / s)).collect();
            if icon == Icon::HeartFilled {
                // The halves are each convex, so fill them separately.
                let mut lh = vec![p(tip.0, tip.1)];
                lh.extend(left.iter().copied());
                let mut rh = right.clone();
                rh.push(p(tip.0, tip.1));
                painter.add(Shape::convex_polygon(lh, color, Stroke::NONE));
                painter.add(Shape::convex_polygon(rh, color, Stroke::NONE));
            }
            let mut outline = vec![p(tip.0, tip.1)];
            outline.extend(left);
            outline.extend(right.into_iter().skip(1));
            painter.add(Shape::closed_line(outline, st));
        }
        Icon::ThumbDown => {
            line(&[(0.2, 0.2), (0.2, 0.58)]);
            line(&[
                (0.32, 0.2),
                (0.72, 0.2),
                (0.8, 0.28),
                (0.84, 0.54),
                (0.78, 0.6),
                (0.56, 0.6),
                (0.6, 0.78),
                (0.52, 0.84),
                (0.32, 0.58),
                (0.32, 0.2),
            ]);
        }
        Icon::Volume | Icon::VolumeLow | Icon::VolumeMute => {
            painter.rect_filled(Rect::from_min_max(p(0.14, 0.39), p(0.3, 0.61)), 1.0, color);
            fill(&[(0.27, 0.39), (0.48, 0.2), (0.48, 0.8), (0.27, 0.61)]);
            match icon {
                Icon::VolumeMute => {
                    line(&[(0.6, 0.38), (0.84, 0.62)]);
                    line(&[(0.84, 0.38), (0.6, 0.62)]);
                }
                _ => {
                    painter.add(Shape::line(arc(0.48, 0.5, 0.14, -PI / 4.0, PI / 4.0), st));
                    if icon == Icon::Volume {
                        painter.add(Shape::line(arc(0.48, 0.5, 0.3, -PI / 3.5, PI / 3.5), st));
                    }
                }
            }
        }
        Icon::Queue => {
            line(&[(0.16, 0.28), (0.84, 0.28)]);
            line(&[(0.16, 0.5), (0.84, 0.5)]);
            line(&[(0.16, 0.72), (0.5, 0.72)]);
            fill(&[(0.62, 0.62), (0.86, 0.75), (0.62, 0.88)]);
        }
        Icon::Lyrics => {
            painter.rect_stroke(
                Rect::from_min_max(p(0.16, 0.2), p(0.84, 0.7)),
                CornerRadius::same((s * 0.1) as u8),
                st,
                egui::StrokeKind::Middle,
            );
            fill(&[(0.3, 0.68), (0.44, 0.68), (0.3, 0.84)]);
            line(&[(0.3, 0.38), (0.7, 0.38)]);
            line(&[(0.3, 0.52), (0.58, 0.52)]);
        }
        Icon::Video => {
            painter.rect_stroke(
                Rect::from_min_max(p(0.12, 0.24), p(0.88, 0.76)),
                CornerRadius::same((s * 0.1) as u8),
                st,
                egui::StrokeKind::Middle,
            );
            fill(&[(0.43, 0.37), (0.43, 0.63), (0.64, 0.5)]);
        }
        Icon::Fullscreen => {
            line(&[(0.2, 0.4), (0.2, 0.2), (0.4, 0.2)]);
            line(&[(0.6, 0.2), (0.8, 0.2), (0.8, 0.4)]);
            line(&[(0.8, 0.6), (0.8, 0.8), (0.6, 0.8)]);
            line(&[(0.4, 0.8), (0.2, 0.8), (0.2, 0.6)]);
        }
        Icon::Plus => {
            line(&[(0.5, 0.2), (0.5, 0.8)]);
            line(&[(0.2, 0.5), (0.8, 0.5)]);
        }
        Icon::PlayNext => {
            line(&[(0.14, 0.3), (0.62, 0.3)]);
            line(&[(0.14, 0.5), (0.5, 0.5)]);
            line(&[(0.14, 0.7), (0.5, 0.7)]);
            fill(&[(0.62, 0.46), (0.9, 0.62), (0.62, 0.78)]);
        }
        Icon::More => {
            for y in [0.25, 0.5, 0.75] {
                painter.circle_filled(p(0.5, y), s * 0.07, color);
            }
        }
        Icon::Back => line(&[(0.62, 0.2), (0.32, 0.5), (0.62, 0.8)]),
        Icon::Close => {
            line(&[(0.26, 0.26), (0.74, 0.74)]);
            line(&[(0.74, 0.26), (0.26, 0.74)]);
        }
        Icon::Refresh => {
            painter.add(Shape::line(arc(0.5, 0.5, 0.3, -PI * 0.35, PI * 1.45), st));
            let tip = (0.5 + 0.3 * (-PI * 0.35).cos(), 0.5 + 0.3 * (-PI * 0.35).sin());
            line(&[(tip.0 - 0.17, tip.1 - 0.02), tip, (tip.0 + 0.01, tip.1 + 0.17)]);
        }
        Icon::History => {
            // Clock face whose rim runs counter-clockwise into an arrowhead.
            let (cx, cy, r) = (0.54, 0.52, 0.32);
            let a0 = PI * 1.12; // start, upper-left
            painter.add(Shape::line(arc(cx, cy, r, a0, PI * 2.92), st));
            // Arrowhead at the start, pointing back along the rim (downwards).
            let (sx, sy) = (cx + r * a0.cos(), cy + r * a0.sin());
            let (tx, ty) = (a0.sin(), -a0.cos()); // reverse tangent
            let (nx, ny) = (-ty, tx);
            let (ah, aw) = (0.13, 0.09);
            fill(&[
                (sx + tx * ah, sy + ty * ah),
                (sx + nx * aw, sy + ny * aw),
                (sx - nx * aw, sy - ny * aw),
            ]);
            line(&[(cx, cy - 0.17), (cx, cy), (cx + 0.12, cy + 0.08)]);
        }
        Icon::Search => {
            painter.circle_stroke(p(0.44, 0.44), s * 0.24, st);
            line(&[(0.62, 0.62), (0.82, 0.82)]);
        }
        Icon::Home => {
            line(&[(0.14, 0.48), (0.5, 0.16), (0.86, 0.48)]);
            line(&[(0.26, 0.38), (0.26, 0.84), (0.74, 0.84), (0.74, 0.38)]);
            line(&[(0.43, 0.84), (0.43, 0.62), (0.57, 0.62), (0.57, 0.84)]);
        }
        Icon::Explore => {
            painter.circle_stroke(p(0.5, 0.5), s * 0.34, st);
            fill(&[(0.66, 0.34), (0.56, 0.56), (0.34, 0.66), (0.44, 0.44)]);
        }
        Icon::Library => {
            line(&[(0.22, 0.18), (0.22, 0.82)]);
            line(&[(0.4, 0.18), (0.4, 0.82)]);
            line(&[(0.54, 0.24), (0.68, 0.18), (0.86, 0.78), (0.72, 0.84), (0.54, 0.24)]);
        }
        Icon::Radio => {
            // Broadcast: a dot with two pairs of arcs radiating out.
            painter.circle_filled(p(0.5, 0.5), s * 0.07, color);
            for (r, span) in [(0.2, 0.22), (0.34, 0.2)] {
                painter.add(Shape::line(arc(0.5, 0.5, r, -PI * span, PI * span), st));
                painter.add(Shape::line(arc(0.5, 0.5, r, PI * (1.0 - span), PI * (1.0 + span)), st));
            }
        }
        Icon::Album => {
            // A record: outer disc, label ring, spindle hole.
            painter.circle_stroke(p(0.5, 0.5), s * 0.34, st);
            painter.circle_stroke(p(0.5, 0.5), s * 0.12, st);
            painter.circle_filled(p(0.5, 0.5), s * 0.035, color);
        }
        Icon::Artist => {
            // Head and shoulders.
            painter.circle_stroke(p(0.5, 0.34), s * 0.15, st);
            painter.add(Shape::line(arc(0.5, 0.86, 0.3, PI * 1.08, PI * 1.92), st));
        }
        Icon::Playlist => {
            // A list with a music note: three lines, the last one shorter.
            line(&[(0.14, 0.26), (0.66, 0.26)]);
            line(&[(0.14, 0.44), (0.66, 0.44)]);
            line(&[(0.14, 0.62), (0.44, 0.62)]);
            painter.circle_filled(p(0.66, 0.76), s * 0.095, color);
            line(&[(0.75, 0.76), (0.75, 0.42), (0.88, 0.5)]);
        }
        Icon::Settings => {
            painter.circle_stroke(p(0.5, 0.5), s * 0.13, st);
            painter.circle_stroke(p(0.5, 0.5), s * 0.27, st);
            for i in 0..8 {
                let a = i as f32 * TAU / 8.0;
                line(&[
                    (0.5 + 0.27 * a.cos(), 0.5 + 0.27 * a.sin()),
                    (0.5 + 0.38 * a.cos(), 0.5 + 0.38 * a.sin()),
                ]);
            }
        }
        Icon::Note => {
            painter.circle_filled(p(0.36, 0.72), s * 0.12, color);
            line(&[(0.47, 0.72), (0.47, 0.2), (0.74, 0.3)]);
        }
        Icon::Logout => {
            line(&[(0.5, 0.18), (0.2, 0.18), (0.2, 0.82), (0.5, 0.82)]);
            line(&[(0.38, 0.5), (0.84, 0.5)]);
            line(&[(0.7, 0.36), (0.84, 0.5), (0.7, 0.64)]);
        }
    }
}

/// Animated "now playing" bars.
pub fn paint_equalizer(ui: &Ui, rect: Rect, color: Color32, animate: bool) {
    let t = ui.input(|i| i.time) as f32;
    let bw = rect.width() / 5.0;
    for i in 0..3 {
        let phase = [0.0, 1.7, 3.1][i];
        let h = if animate {
            0.35 + 0.65 * (0.5 + 0.5 * (t * 6.5 + phase).sin())
        } else {
            [0.5, 0.85, 0.65][i]
        };
        let x = rect.left() + bw * (i as f32 * 2.0);
        let r = Rect::from_min_max(
            pos2(x, rect.bottom() - rect.height() * h),
            pos2(x + bw, rect.bottom()),
        );
        ui.painter().rect_filled(r, 1.0, color);
    }
    if animate {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
    }
}

/// Circular icon button with a soft hover disc.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        if hovered {
            let bg = if resp.is_pointer_button_down_on() { BG_ACTIVE } else { BG_HOVER };
            ui.painter().circle_filled(rect.center(), size * 0.5, bg);
        }
        let c = if hovered && color == TEXT_SECONDARY { TEXT_PRIMARY } else { color };
        paint_icon(ui.painter(), rect.shrink(size * 0.22), icon, c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Big round play/pause button.
pub fn primary_round_button(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let scale = if resp.is_pointer_button_down_on() {
        0.94
    } else if resp.hovered() {
        1.04
    } else {
        1.0
    };
    ui.painter()
        .circle_filled(rect.center(), size * 0.5 * scale, Color32::WHITE);
    let inner = rect.shrink(size * 0.29);
    let inner = if icon == Icon::Play { inner.translate(vec2(size * 0.03, 0.0)) } else { inner };
    paint_icon(ui.painter(), inner, icon, Color32::BLACK);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub enum PillStyle {
    Primary,
    Secondary,
    Ghost,
}

/// Rounded "pill" button with optional leading icon.
pub fn pill_button(ui: &mut Ui, icon: Option<Icon>, text: &str, style: PillStyle) -> Response {
    let font = semibold(14.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = vec2(galley.size().x + icon_w + 36.0, 38.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let (bg, fg, stroke) = match style {
            PillStyle::Primary => (
                if hovered { Color32::from_gray(225) } else { Color32::WHITE },
                Color32::BLACK,
                Stroke::NONE,
            ),
            PillStyle::Secondary => (
                if hovered { BG_ACTIVE } else { BG_HOVER },
                TEXT_PRIMARY,
                Stroke::NONE,
            ),
            PillStyle::Ghost => (
                if hovered { BG_HOVER } else { Color32::TRANSPARENT },
                TEXT_PRIMARY,
                Stroke::new(1.0_f32, BORDER),
            ),
        };
        let r = CornerRadius::same(19);
        ui.painter().rect_filled(rect, r, bg);
        if stroke != Stroke::NONE {
            ui.painter()
                .rect_stroke(rect, r, stroke, egui::StrokeKind::Inside);
        }
        let mut x = rect.left() + 18.0;
        if let Some(ic) = icon {
            let ir = Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0));
            paint_icon(ui.painter(), ir, ic, fg);
            x += icon_w;
        }
        ui.painter().galley(
            pos2(x, rect.center().y - galley.size().y * 0.5),
            galley,
            fg,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Filter chip / segmented option.
pub fn chip(ui: &mut Ui, text: &str, selected: bool) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), regular(13.5), Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 28.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (bg, fg) = if selected {
            (Color32::WHITE, Color32::BLACK)
        } else if resp.hovered() {
            (BG_ACTIVE, TEXT_PRIMARY)
        } else {
            (BG_HOVER, TEXT_PRIMARY)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        ui.painter().galley(
            rect.center() - galley.size() * 0.5,
            galley,
            fg,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// iOS-style toggle switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let size = vec2(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.12);
    let bg = lerp_color(BG_ACTIVE, ACCENT, t);
    ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
    let cx = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    ui.painter()
        .circle_filled(pos2(cx, rect.center().y), 8.0, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// Slim horizontal bar slider. Returns the response and, while the user is
/// interacting, the new 0..1 value. `buffered` paints a secondary fill.
pub fn slim_slider(
    ui: &mut Ui,
    width: f32,
    value: f32,
    buffered: Option<f32>,
    fill: Color32,
) -> (Response, Option<f32>) {
    let height = 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
    let active = resp.hovered() || resp.dragged();
    let track_h = if active { 5.0 } else { 3.0 };
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), track_h));
    let r = CornerRadius::same(3);
    let painter = ui.painter();
    painter.rect_filled(track, r, Color32::from_gray(62));
    if let Some(b) = buffered {
        let mut br = track;
        br.set_right(track.left() + track.width() * b.clamp(0.0, 1.0));
        painter.rect_filled(br, r, Color32::from_gray(95));
    }

    let mut new_val = None;
    let mut shown = value.clamp(0.0, 1.0);
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let v = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
            new_val = Some(v);
            shown = v;
        }
    }
    let mut fr = track;
    fr.set_right(track.left() + track.width() * shown);
    painter.rect_filled(fr, r, if active { fill } else { Color32::from_gray(230) });
    if active {
        painter.circle_filled(pos2(fr.right(), track.center().y), 6.5, Color32::WHITE);
    }
    (resp.on_hover_cursor(egui::CursorIcon::PointingHand), new_val)
}

/// Sidebar navigation entry.
pub fn nav_item(ui: &mut Ui, icon: Icon, label: &str, selected: bool) -> Response {
    let size = vec2(ui.available_width(), 42.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        if selected || hovered {
            let bg = if selected { BG_HOVER } else { Color32::from_rgb(22, 22, 26) };
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
        }
        let fg = if selected || hovered { TEXT_PRIMARY } else { TEXT_SECONDARY };
        let ir = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), Vec2::splat(20.0));
        paint_icon(ui.painter(), ir, icon, if selected { ACCENT } else { fg });
        ui.painter().text(
            pos2(rect.left() + 48.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if selected { semibold(14.5) } else { regular(14.5) },
            fg,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Single-line text truncated with an ellipsis to `max_w`, painted at `pos`.
pub fn paint_truncated(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> Rect {
    ensure_script_fonts(ui.ctx(), text);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(10.0));
    let galley = ui.painter().layout_job(job);
    let rect = Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, color);
    rect
}

/// Logo mark: accent disc with a white fast-forward glyph (matches the app icon).
pub fn paint_logo(painter: &egui::Painter, rect: Rect) {
    let s = rect.width();
    let c = rect.center();
    painter.circle_filled(c, s * 0.5, ACCENT);
    let h = s * 0.38;
    let w = h * 0.78;
    let x0 = c.x - w + s * 0.025;
    for k in 0..2 {
        let left = x0 + k as f32 * w;
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(left, c.y - h / 2.0),
                egui::pos2(left + w, c.y),
                egui::pos2(left, c.y + h / 2.0),
            ],
            Color32::WHITE,
            Stroke::NONE,
        ));
    }
}
