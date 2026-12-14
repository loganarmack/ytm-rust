//! All rendering for the main window. Logic (playback, loading, auth) lives
//! in `app.rs`; this file only draws state and calls those methods.

use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Layout, Rect, Response, RichText, Sense, Stroke,
    UiBuilder, Vec2, pos2, vec2,
};

use super::*;
use crate::ui::theme::*;
use crate::ui::widgets::*;

const PAGE_PAD: f32 = 32.0;
const CARD_W: f32 = 176.0;

/// Ask googleusercontent for artwork near the size we draw it, so cards
/// aren't upscaled 60px thumbnails. Other hosts are returned unchanged.
/// YouTube-style explicit tag: a small rounded square with an "E".
/// `top_left` is its top-left corner; returns its width.
fn paint_explicit_badge(painter: &egui::Painter, top_left: egui::Pos2) -> f32 {
    let size = 14.0;
    let r = Rect::from_min_size(top_left, Vec2::splat(size));
    painter.rect_filled(r, CornerRadius::same(3), TEXT_SECONDARY);
    painter.text(r.center() + vec2(0.0, 0.5), Align2::CENTER_CENTER, "E", semibold(10.0), BG_CANVAS);
    size
}

fn sized_art(url: &str, px: u32) -> String {
    if !url.contains("googleusercontent.com") && !url.contains("ggpht.com") {
        return url.to_string();
    }
    match url.rfind('=') {
        Some(i) if url[i + 1..].starts_with('w') || url[i + 1..].starts_with('s') => {
            format!("{}=w{px}-h{px}-l90-rj", &url[..i])
        }
        _ => url.to_string(),
    }
}

fn duration_label(t: &Track) -> String {
    t.duration_text
        .clone()
        .or_else(|| t.duration_secs.map(format_duration))
        .unwrap_or_default()
}

enum CardAction {
    None,
    Play(Track),
    Open(String, String),
}

impl YtmApp {
    // ── Primitives ─────────────────────────────────────────────────────

    /// Paint artwork into `rect` (center-cropped to fill) or a placeholder.
    /// Round profile picture, or a coloured initial until it loads / if none.
    fn paint_avatar(&mut self, ui: &egui::Ui, rect: Rect, authed: bool) {
        let photo = if authed { self.config.account_photo.clone() } else { None };
        if let Some(url) = photo {
            let px = (rect.width() * ui.ctx().pixels_per_point()).ceil() as u32;
            if let Some(tex) = self.images.get_or_fetch(ui.ctx(), &sized_art(&url, px.max(48))) {
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex))
                    .corner_radius(CornerRadius::same((rect.width() / 2.0).min(255.0) as u8))
                    .paint_at(ui, rect);
                return;
            }
        }
        let name = self.config.account_name.clone().unwrap_or_else(|| "Guest".into());
        let bg = if authed { Color32::from_rgb(92, 72, 190) } else { BG_ACTIVE };
        ui.painter().circle_filled(rect.center(), rect.width() / 2.0, bg);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            name.chars().next().unwrap_or('?').to_uppercase().to_string(),
            semibold(rect.width() * 0.42),
            Color32::WHITE,
        );
    }

    fn paint_art(&mut self, ui: &egui::Ui, url: Option<&str>, rect: Rect, radius: u8) {
        let px = (rect.width() * ui.ctx().pixels_per_point()).clamp(60.0, 226.0) as u32;
        if let Some(u) = url {
            let u = sized_art(u, px);
            if let Some(tex) = self.images.get_or_fetch(ui.ctx(), &u) {
                let [tw, th] = tex.size();
                let (tw, th) = (tw as f32, th as f32);
                let ta = tw / th;
                let ra = rect.width() / rect.height();
                let uv = if ta > ra {
                    let w = ra / ta;
                    Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
                } else {
                    let h = ta / ra;
                    Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
                };
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(&tex))
                    .uv(uv)
                    .corner_radius(CornerRadius::same(radius))
                    .paint_at(ui, rect);
                return;
            }
        }
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius), BG_HOVER);
        let s = rect.width().min(rect.height()) * 0.36;
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(s)),
            Icon::Note,
            TEXT_MUTED,
        );
    }

    fn icon_at(&self, ui: &mut egui::Ui, rect: Rect, id: Id, icon: Icon, color: Color32) -> Response {
        let resp = ui.interact(rect, id, Sense::click());
        if resp.hovered() {
            ui.painter().circle_filled(rect.center(), rect.width() * 0.5, BG_ACTIVE);
        }
        let c = if resp.hovered() { TEXT_PRIMARY } else { color };
        paint_icon(ui.painter(), rect.shrink(rect.width() * 0.24), icon, c);
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    fn section_title(ui: &mut egui::Ui, text: &str) {
        ui.label(RichText::new(text).font(bold(21.0)).color(TEXT_PRIMARY));
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, icon: Icon, title: &str, body: &str) -> bool {
        let mut clicked = false;
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 28.0, BG_ELEVATED);
            paint_icon(ui.painter(), r.shrink(16.0), icon, TEXT_SECONDARY);
            ui.add_space(12.0);
            ui.label(RichText::new(title).font(semibold(17.0)).color(TEXT_PRIMARY));
            ui.add_space(2.0);
            ui.label(RichText::new(body).font(regular(13.5)).color(TEXT_SECONDARY));
            if !self.client.is_authenticated() && title.contains("Sign in") {
                ui.add_space(14.0);
                clicked = pill_button(ui, None, "Sign in", PillStyle::Primary).clicked();
            }
        });
        clicked
    }

    fn loading_block(ui: &mut egui::Ui) {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.add(egui::Spinner::new().size(28.0).color(TEXT_SECONDARY));
        });
    }

    // ── Track menu (context menu + "more" popup) ───────────────────────

    fn menu_item(ui: &mut egui::Ui, icon: Icon, text: &str) -> Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(210.0), 34.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_HOVER);
        }
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(17.0)),
            icon,
            TEXT_SECONDARY,
        );
        ui.painter().text(
            pos2(rect.left() + 38.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            regular(13.5),
            TEXT_PRIMARY,
        );
        resp
    }

    fn track_menu(&mut self, ui: &mut egui::Ui, track: &Track) {
        ui.set_min_width(220.0);
        let mut close = false;
        if Self::menu_item(ui, Icon::Play, "Play now").clicked() {
            self.play_track_now(track.clone(), true);
            close = true;
        }
        if Self::menu_item(ui, Icon::Radio, "Start mix").clicked() {
            self.start_mix(track.clone());
            close = true;
        }
        if Self::menu_item(ui, Icon::PlayNext, "Play next").clicked() {
            self.enqueue_track(track.clone(), true);
            close = true;
        }
        if Self::menu_item(ui, Icon::Queue, "Add to queue").clicked() {
            self.enqueue_track(track.clone(), false);
            close = true;
        }
        if let Some(alb) = track.album.as_ref() {
            if let Some(bid) = alb.browse_id.clone() {
                if Self::menu_item(ui, Icon::Album, "Go to album").clicked() {
                    self.navigate_to(NavPage::Detail { title: alb.title.clone(), browse_id: bid });
                    close = true;
                }
            }
        }
        if let Some(ar) = track.artists.iter().find(|a| a.browse_id.is_some()) {
            if Self::menu_item(ui, Icon::Artist, "Go to artist").clicked() {
                self.navigate_to(NavPage::Detail {
                    title: ar.name.clone(),
                    browse_id: ar.browse_id.clone().unwrap_or_default(),
                });
                close = true;
            }
        }
        if self.client.is_authenticated() {
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            if self.playlists_page.is_none() && !self.loading_library {
                self.load_library_tab(LibraryTab::Playlists);
            }
            ui.label(RichText::new("ADD TO PLAYLIST").font(semibold(11.0)).color(TEXT_MUTED));
            if let Some(ref pl_page) = self.playlists_page.clone() {
                let playlists: Vec<PlaylistSummary> = pl_page
                    .shelves
                    .iter()
                    .flat_map(|s| s.items.iter())
                    .filter_map(|i| match i {
                        BrowseItem::Playlist(p) if p.playlist_id != "LM" => Some(p.clone()),
                        _ => None,
                    })
                    .collect();
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    for p in playlists {
                        if Self::menu_item(ui, Icon::Plus, &p.title).clicked() {
                            let client = self.client.clone();
                            let tx = self.tx.clone();
                            let (pid, pname, vid) =
                                (p.playlist_id.clone(), p.title.clone(), track.video_id.clone());
                            self.rt.spawn(async move {
                                let res = client
                                    .add_to_playlist(&pid, &vid)
                                    .await
                                    .map(|_| pname)
                                    .map_err(|e| e.to_string());
                                let _ = tx.send(AppTaskMsg::AddedToPlaylist(res));
                            });
                            close = true;
                        }
                    }
                });
            } else {
                ui.add(egui::Spinner::new().size(16.0));
            }
        }
        if close {
            ui.close_menu();
            ui.memory_mut(|m| m.close_popup());
        }
    }

    fn more_button(&mut self, ui: &mut egui::Ui, rect: Rect, id: Id, track: &Track) {
        let resp = self.icon_at(ui, rect, id, Icon::More, TEXT_SECONDARY);
        let popup_id = id.with("popup");
        if resp.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup_id));
        }
        egui::popup_below_widget(
            ui,
            popup_id,
            &resp,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| self.track_menu(ui, track),
        );
    }

    // ── Track rows ─────────────────────────────────────────────────────

    fn is_current(&self, t: &Track) -> bool {
        self.current_track().is_some_and(|c| c.video_id == t.video_id)
    }

    /// Full-width list row: # · art · title/artist · album · duration · actions.
    fn track_row(&mut self, ui: &mut egui::Ui, t: &Track, idx: usize, list: &[Track], playing: bool) {
        self.track_row_ex(ui, t, idx, list, playing, true);
    }

    /// `numbered`: show the position column (off for History, where the
    /// order is just recency).
    fn track_row_ex(&mut self, ui: &mut egui::Ui, t: &Track, idx: usize, list: &[Track], playing: bool, numbered: bool) {
        let h = 58.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let id = ui.id().with(("row", &t.video_id, idx));
        let hovered = resp.contains_pointer();
        let current = self.is_current(t);
        if hovered || current {
            let bg = if hovered { BG_HOVER } else { BG_ELEVATED };
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
        }

        // Index / play affordance
        let idx_rect = Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), Vec2::splat(18.0));
        if current {
            paint_equalizer(ui, idx_rect.shrink(2.0), ACCENT, playing);
        } else if hovered {
            paint_icon(ui.painter(), idx_rect, Icon::Play, TEXT_PRIMARY);
        } else if numbered {
            ui.painter().text(
                idx_rect.center(),
                Align2::CENTER_CENTER,
                (idx + 1).to_string(),
                regular(13.5),
                TEXT_MUTED,
            );
        }

        let art = Rect::from_min_size(pos2(rect.left() + 44.0, rect.center().y - 21.0), Vec2::splat(42.0));
        self.paint_art(ui, t.thumbnail_url.as_deref(), art, 4);

        let right_w = if hovered { 150.0 } else { 70.0 };
        let text_x = art.right() + 14.0;
        let show_album = rect.width() > 760.0;
        let title_w = if show_album {
            (rect.width() * 0.48 - text_x + rect.left()).max(120.0)
        } else {
            rect.right() - right_w - text_x - 10.0
        };
        let title_color = if current { ACCENT_HOVER } else { TEXT_PRIMARY };
        paint_truncated(ui, pos2(text_x, rect.top() + 10.0), &t.title, semibold(14.5), title_color, title_w);
        let mut sub_x = text_x;
        if t.is_explicit {
            sub_x += paint_explicit_badge(ui.painter(), pos2(text_x, rect.top() + 32.0)) + 6.0;
        }
        paint_truncated(
            ui,
            pos2(sub_x, rect.top() + 31.0),
            &t.artists_display(),
            regular(13.0),
            TEXT_SECONDARY,
            title_w - (sub_x - text_x),
        );

        if show_album {
            if let Some(alb) = &t.album {
                let ax = rect.left() + rect.width() * 0.52;
                paint_truncated(
                    ui,
                    pos2(ax, rect.center().y - 9.0),
                    &alb.title,
                    regular(13.5),
                    TEXT_SECONDARY,
                    rect.right() - right_w - ax - 16.0,
                );
            }
        }

        ui.painter().text(
            pos2(rect.right() - 16.0, rect.center().y),
            Align2::RIGHT_CENTER,
            duration_label(t),
            regular(13.0),
            TEXT_SECONDARY,
        );

        let mut action_clicked = false;
        if hovered {
            let mut x = rect.right() - 70.0;
            let more = Rect::from_center_size(pos2(x, rect.center().y), Vec2::splat(32.0));
            self.more_button(ui, more, id.with("more"), t);
            x -= 36.0;
            let add = Rect::from_center_size(pos2(x, rect.center().y), Vec2::splat(32.0));
            if self.icon_at(ui, add, id.with("add"), Icon::Plus, TEXT_SECONDARY).on_hover_text("Add to queue").clicked() {
                self.enqueue_track(t.clone(), false);
                action_clicked = true;
            }
        }

        if resp.clicked() && !action_clicked {
            self.play_track_list(list.to_vec(), idx, false);
        }
        let track = t.clone();
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .context_menu(|ui| self.track_menu(ui, &track));
    }

    /// Compact grid cell used for "Quick picks"-style shelves.
    fn track_tile(&mut self, ui: &mut egui::Ui, t: &Track, idx: usize, list: &[Track], width: f32, playing: bool) {
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 62.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let id = ui.id().with(("tile", &t.video_id, idx));
        let hovered = resp.contains_pointer();
        let current = self.is_current(t);
        if hovered {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), BG_HOVER);
        }
        let art = Rect::from_min_size(pos2(rect.left() + 6.0, rect.top() + 7.0), Vec2::splat(48.0));
        self.paint_art(ui, t.thumbnail_url.as_deref(), art, 4);
        if hovered || current {
            ui.painter().rect_filled(art, CornerRadius::same(4), Color32::from_black_alpha(130));
            if current {
                paint_equalizer(ui, art.shrink(14.0), Color32::WHITE, playing);
            } else {
                paint_icon(ui.painter(), art.shrink(14.0), Icon::Play, Color32::WHITE);
            }
        }
        let tx = art.right() + 12.0;
        let tw = rect.right() - tx - if hovered { 44.0 } else { 8.0 };
        let tc = if current { ACCENT_HOVER } else { TEXT_PRIMARY };
        paint_truncated(ui, pos2(tx, rect.top() + 12.0), &t.title, semibold(14.0), tc, tw);
        paint_truncated(ui, pos2(tx, rect.top() + 33.0), &t.artists_display(), regular(12.5), TEXT_SECONDARY, tw);

        if hovered {
            let more = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), Vec2::splat(32.0));
            self.more_button(ui, more, id.with("more"), t);
        }
        if resp.clicked() {
            self.play_track_list(list.to_vec(), idx, false);
        }
        let track = t.clone();
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .context_menu(|ui| self.track_menu(ui, &track));
    }

    // ── Cards & shelves ────────────────────────────────────────────────

    fn card(&mut self, ui: &mut egui::Ui, item: &BrowseItem) -> CardAction {
        let (title, subtitle, thumb, round, track) = match item {
            BrowseItem::Track(t) => (t.title.clone(), t.artists_display(), t.thumbnail_url.clone(), false, Some(t)),
            BrowseItem::Album(a) => (
                a.title.clone(),
                [a.artist.clone(), a.year.clone()].into_iter().flatten().collect::<Vec<_>>().join(" • "),
                a.thumbnail_url.clone(),
                false,
                None,
            ),
            BrowseItem::Playlist(p) => (
                p.title.clone(),
                p.subtitle.clone().unwrap_or_else(|| "Playlist".into()),
                p.thumbnail_url.clone(),
                false,
                None,
            ),
            BrowseItem::Artist(a) => (
                a.name.clone(),
                a.subtitle.clone().unwrap_or_else(|| "Artist".into()),
                a.thumbnail_url.clone(),
                true,
                None,
            ),
        };

        let (rect, resp) = ui.allocate_exact_size(vec2(CARD_W, CARD_W + 56.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            return CardAction::None;
        }
        let art = Rect::from_min_size(rect.min, Vec2::splat(CARD_W));
        let radius = if round { (CARD_W / 2.0) as u8 } else { 8 };
        self.paint_art(ui, thumb.as_deref(), art, radius);
        let hovered = resp.hovered();
        if hovered {
            ui.painter()
                .rect_filled(art, CornerRadius::same(radius), Color32::from_black_alpha(70));
            if track.is_some() {
                let c = pos2(art.right() - 30.0, art.bottom() - 30.0);
                ui.painter().circle_filled(c, 20.0, Color32::from_black_alpha(190));
                paint_icon(ui.painter(), Rect::from_center_size(c + vec2(1.0, 0.0), Vec2::splat(18.0)), Icon::Play, Color32::WHITE);
            }
        }
        let align_x = if round { art.center().x } else { art.left() };
        let place = |ui: &egui::Ui, y: f32, text: &str, font, color| {
            if round {
                let g = ui.painter().layout_no_wrap(text.to_owned(), font, color);
                let w = g.size().x.min(CARD_W);
                paint_truncated(ui, pos2(align_x - w / 2.0, y), text, g.job.sections[0].format.font_id.clone(), color, CARD_W);
            } else {
                paint_truncated(ui, pos2(align_x, y), text, font, color, CARD_W);
            }
        };
        place(ui, art.bottom() + 10.0, &title, semibold(14.0), TEXT_PRIMARY);
        place(ui, art.bottom() + 31.0, &subtitle, regular(12.5), TEXT_SECONDARY);

        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if let Some(t) = track {
            let tc = t.clone();
            resp.context_menu(|ui| self.track_menu(ui, &tc));
        }
        if !resp.clicked() {
            return CardAction::None;
        }
        match item {
            BrowseItem::Track(t) => CardAction::Play(t.clone()),
            BrowseItem::Album(a) => CardAction::Open(a.title.clone(), a.browse_id.clone()),
            BrowseItem::Playlist(p) => CardAction::Open(p.title.clone(), p.browse_id.clone()),
            BrowseItem::Artist(a) => CardAction::Open(a.name.clone(), a.browse_id.clone()),
        }
    }

    fn shelf_header(ui: &mut egui::Ui, title: &str, scroll_id: Option<Id>) -> Option<f32> {
        let mut delta = None;
        ui.horizontal(|ui| {
            Self::section_title(ui, title);
            if let Some(_id) = scroll_id {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, Icon::Next, 32.0, TEXT_SECONDARY).clicked() {
                        delta = Some(CARD_W * 3.0);
                    }
                    if icon_button(ui, Icon::Prev, 32.0, TEXT_SECONDARY).clicked() {
                        delta = Some(-CARD_W * 3.0);
                    }
                });
            }
        });
        ui.add_space(10.0);
        delta
    }

    /// `list_tracks`: render all-track shelves as full rows (search, detail)
    /// instead of the compact multi-column grid (home, explore).
    fn browse_page(&mut self, ui: &mut egui::Ui, page: &BrowsePage, list_tracks: bool, playing: bool) {
        for (si, shelf) in page.shelves.iter().enumerate() {
            let tracks: Vec<Track> = shelf
                .items
                .iter()
                .filter_map(|i| match i {
                    BrowseItem::Track(t) => Some(t.clone()),
                    _ => None,
                })
                .collect();
            let all_tracks = !tracks.is_empty() && tracks.len() == shelf.items.len();
            ui.add_space(if si == 0 { 4.0 } else { 30.0 });

            if all_tracks && list_tracks {
                Self::shelf_header(ui, &shelf.title, None);
                for (i, t) in tracks.iter().enumerate() {
                    self.track_row(ui, t, i, &tracks, playing);
                }
            } else if all_tracks {
                Self::shelf_header(ui, &shelf.title, None);
                let avail = ui.available_width();
                let cols = ((avail / 300.0).floor() as usize).clamp(1, 3);
                let gap = 12.0;
                let w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                for (r, row) in tracks.chunks(cols).enumerate() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for (c, t) in row.iter().enumerate() {
                            self.track_tile(ui, t, r * cols + c, &tracks, w, playing);
                        }
                    });
                }
            } else {
                let salt = ("shelf", si, &shelf.title);
                let sa_id = ui.make_persistent_id(salt);
                let overflows = shelf.items.len() as f32 * (CARD_W + 18.0) > ui.available_width();
                let delta = Self::shelf_header(ui, &shelf.title, overflows.then_some(sa_id));
                let mut sa = egui::ScrollArea::horizontal()
                    .id_salt(salt)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
                if let Some(d) = delta {
                    let cur = egui::scroll_area::State::load(ui.ctx(), sa_id)
                        .map(|s| s.offset.x)
                        .unwrap_or(0.0);
                    sa = sa.horizontal_scroll_offset((cur + d).max(0.0));
                }
                let mut action = CardAction::None;
                sa.show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 18.0;
                        for item in &shelf.items {
                            match self.card(ui, item) {
                                CardAction::None => {}
                                a => action = a,
                            }
                        }
                    });
                });
                match action {
                    CardAction::Play(t) => self.play_track_now(t, true),
                    CardAction::Open(title, browse_id) => {
                        self.navigate_to(NavPage::Detail { title, browse_id })
                    }
                    CardAction::None => {}
                }
            }
        }
    }

    /// Albums, playlists or artists as a wrapping grid of cards (library tabs).
    fn card_grid(&mut self, ui: &mut egui::Ui, items: &[BrowseItem]) {
        let gap = 18.0;
        let cols = (((ui.available_width() + gap) / (CARD_W + gap)).floor() as usize).max(1);
        let mut action = CardAction::None;
        for row in items.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for item in row {
                    match self.card(ui, item) {
                        CardAction::None => {}
                        a => action = a,
                    }
                }
            });
            ui.add_space(14.0);
        }
        match action {
            CardAction::Play(t) => self.play_track_now(t, true),
            CardAction::Open(title, browse_id) => self.navigate_to(NavPage::Detail { title, browse_id }),
            CardAction::None => {}
        }
    }

    // ── Chrome: sidebar, top bar ───────────────────────────────────────

    fn sidebar(&mut self, ctx: &egui::Context, snap: &AudioSnapshotCopy) {
        egui::SidePanel::left("nav_rail")
            .resizable(false)
            .exact_width(232.0)
            .frame(egui::Frame::NONE.fill(BG_SIDEBAR).inner_margin(egui::Margin { left: 14, right: 14, top: 20, bottom: 16 }))
            .show(ctx, |ui| {
                let header = Rect::from_min_max(ctx.screen_rect().min, egui::pos2(ui.max_rect().right() + 14.0, 70.0));
                super::chrome::drag_region(ui, header, "sidebar_header");
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                    paint_logo(ui.painter(), r);
                    ui.add_space(4.0);
                    ui.label(RichText::new("YTM").font(bold(19.0)).color(TEXT_PRIMARY));
                    ui.label(RichText::new("Rust").font(regular(19.0)).color(TEXT_SECONDARY));
                });
                ui.add_space(26.0);

                ui.spacing_mut().item_spacing.y = 2.0;
                for (icon, label, target) in [
                    (Icon::Home, "Home", NavPage::Home),
                    (Icon::Explore, "Explore", NavPage::Explore),
                    (Icon::Library, "Library", NavPage::Library),
                ] {
                    let selected = self.page == target;
                    if nav_item(ui, icon, label, selected).clicked() {
                        self.navigate_to(target);
                    }
                }

                ui.add_space(18.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(r, 0.0, BORDER);
                ui.add_space(18.0);

                if self.client.is_authenticated() {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(RichText::new("YOUR LIBRARY").font(semibold(11.0)).color(TEXT_MUTED));
                    });
                    ui.add_space(6.0);
                    for (icon, label, tab) in [
                        (Icon::HeartFilled, "Liked music", LibraryTab::Liked),
                        (Icon::Playlist, "Playlists", LibraryTab::Playlists),
                        (Icon::Album, "Albums", LibraryTab::Albums),
                        (Icon::Artist, "Artists", LibraryTab::Artists),
                        (Icon::History, "History", LibraryTab::History),
                    ] {
                        let selected = self.page == NavPage::Library && self.library_tab == tab;
                        if nav_item(ui, icon, label, selected).clicked() {
                            self.library_tab = tab;
                            self.navigate_to(NavPage::Library);
                            self.ensure_library_loaded();
                        }
                    }
                } else {
                    egui::Frame::NONE
                        .fill(BG_ELEVATED)
                        .corner_radius(CornerRadius::same(RADIUS_LG))
                        .inner_margin(egui::Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new("Sign in to sync").font(semibold(14.0)).color(TEXT_PRIMARY));
                            ui.add_space(2.0);
                            ui.label(RichText::new("Liked songs, playlists and history from your account.").font(regular(12.5)).color(TEXT_SECONDARY));
                            ui.add_space(10.0);
                            if pill_button(ui, None, "Sign in", PillStyle::Primary).clicked() {
                                self.show_signin_modal = true;
                            }
                        });
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    if nav_item(ui, Icon::Settings, "Settings", self.page == NavPage::Settings).clicked() {
                        self.navigate_to(NavPage::Settings);
                    }
                    if let Some(ref codec) = snap.codec_label {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.label(RichText::new(codec).font(regular(11.5)).color(TEXT_MUTED));
                        });
                    }
                });
            });
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let bar = Rect::from_min_size(ui.max_rect().min, Vec2::new(ui.max_rect().width(), 64.0));
        super::chrome::drag_region(ui, bar, "top_bar");
        let reserve_controls = !self.drawer_visible();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(PAGE_PAD - 8.0);
            let can_back = !self.nav_history.is_empty();
            let back = icon_button(ui, Icon::Back, 36.0, if can_back { TEXT_PRIMARY } else { TEXT_MUTED });
            if back.clicked() && can_back {
                self.navigate_back();
            }
            ui.add_space(8.0);

            // Search field
            let focused_id = Id::new("global_search");
            let has_focus = ui.memory(|m| m.has_focus(focused_id));
            let frame = egui::Frame::NONE
                .fill(if has_focus { BG_HOVER } else { BG_ELEVATED })
                .stroke(Stroke::new(1.0_f32, if has_focus { Color32::from_gray(70) } else { Color32::TRANSPARENT }))
                .corner_radius(CornerRadius::same(20))
                .inner_margin(egui::Margin { left: 14, right: 8, top: 4, bottom: 4 });
            let field = frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::Search, TEXT_SECONDARY);
                    ui.add_space(4.0);
                    let w = (ui.available_width() - 260.0).clamp(220.0, 460.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_input)
                            .id(focused_id)
                            .frame(false)
                            .font(regular(14.5))
                            .text_color(TEXT_PRIMARY)
                            .margin(egui::Margin::symmetric(0, 6))
                            .hint_text(RichText::new("Search songs, albums, artists").color(TEXT_MUTED))
                            .desired_width(w),
                    );
                    if self.focus_search {
                        resp.request_focus();
                        self.focus_search = false;
                    }
                    let clear_vis = !self.search_input.is_empty();
                    let (cr, cresp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                    if clear_vis {
                        if cresp.hovered() {
                            ui.painter().circle_filled(cr.center(), 13.0, BG_ACTIVE);
                        }
                        paint_icon(ui.painter(), cr.shrink(7.0), Icon::Close, TEXT_SECONDARY);
                        if cresp.clicked() {
                            self.search_input.clear();
                            self.search_suggestions.clear();
                        }
                    }
                    resp
                })
                .inner
            });
            let resp = field.inner;
            if resp.changed() {
                self.maybe_fetch_suggestions();
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let q = self.search_input.clone();
                if !q.trim().is_empty() {
                    self.run_search(&q);
                    self.navigate_to(NavPage::Search);
                }
            }

            // Suggestions dropdown
            let show_drop = (resp.has_focus() || self.search_popup_hovered)
                && (!self.search_suggestions.is_empty()
                    || (self.search_input.is_empty() && !self.config.recent_searches.is_empty()));
            self.search_popup_hovered = false;
            if show_drop {
                let anchor = field.response.rect;
                let (items, label) = if self.search_input.trim().is_empty() {
                    (self.config.recent_searches.clone(), "Recent")
                } else {
                    (self.search_suggestions.clone(), "")
                };
                let area = egui::Area::new(Id::new("search_dropdown"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(anchor.left_bottom() + vec2(0.0, 6.0))
                    .show(ui.ctx(), |ui| {
                        egui::Frame::popup(ui.style())
                            .fill(BG_ELEVATED)
                            .corner_radius(CornerRadius::same(RADIUS_LG))
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                ui.set_width(anchor.width() - 12.0);
                                if !label.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.add_space(10.0);
                                        ui.label(RichText::new(label).font(semibold(11.5)).color(TEXT_MUTED));
                                    });
                                }
                                for s in items.iter().take(8) {
                                    let icon = if label.is_empty() { Icon::Search } else { Icon::Refresh };
                                    if Self::menu_item(ui, icon, s).clicked() {
                                        self.search_input = s.clone();
                                        self.run_search(s);
                                        self.navigate_to(NavPage::Search);
                                        ui.memory_mut(|m| m.surrender_focus(focused_id));
                                    }
                                }
                            });
                    });
                self.search_popup_hovered = area.response.contains_pointer();
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(PAGE_PAD - 8.0);
                if reserve_controls {
                    ui.add_space(super::chrome::CONTROLS_WIDTH);
                }
                // Account lives in Settings; only offer sign-in up here.
                if !self.client.is_authenticated() && pill_button(ui, None, "Sign in", PillStyle::Secondary).clicked() {
                    self.show_signin_modal = true;
                }
            });
        });
        ui.add_space(10.0);
    }

    fn page_header(ui: &mut egui::Ui, title: &str) -> bool {
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(bold(30.0)).color(TEXT_PRIMARY));
            ui.add_space(4.0);
            refresh = icon_button(ui, Icon::Refresh, 32.0, TEXT_MUTED)
                .on_hover_text("Refresh")
                .clicked();
        });
        ui.add_space(8.0);
        refresh
    }

    // ── Pages ──────────────────────────────────────────────────────────

    fn page_home(&mut self, ui: &mut egui::Ui, playing: bool) {
        let greeting = if self.client.is_authenticated() {
            match self.config.account_name.as_deref().and_then(|n| n.split_whitespace().next()) {
                Some(first) => format!("Welcome back, {first}"),
                None => "Welcome back".into(),
            }
        } else {
            "Home".into()
        };
        if Self::page_header(ui, &greeting) {
            self.load_home();
        }
        if self.loading_home && self.home_page.is_none() {
            Self::loading_block(ui);
        } else if let Some(page) = self.home_page.clone() {
            self.browse_page(ui, &page, false, playing);
        }
    }

    fn page_explore(&mut self, ui: &mut egui::Ui, playing: bool) {
        if Self::page_header(ui, "Explore") {
            self.load_explore();
        }
        if self.loading_explore && self.explore_page.is_none() {
            Self::loading_block(ui);
        } else if let Some(page) = self.explore_page.clone() {
            self.browse_page(ui, &page, false, playing);
        }
    }

    fn page_search(&mut self, ui: &mut egui::Ui, playing: bool) {
        let title = if self.search_results.is_some() && !self.search_input.trim().is_empty() {
            format!("Results for \u{201C}{}\u{201D}", self.search_input.trim())
        } else {
            "Search".into()
        };
        ui.label(RichText::new(title).font(bold(30.0)).color(TEXT_PRIMARY));
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            for f in SearchFilter::ALL {
                if chip(ui, f.label(), self.search_filter == f).clicked() && self.search_filter != f {
                    self.search_filter = f;
                    let q = self.search_input.clone();
                    if !q.trim().is_empty() {
                        self.run_search(&q);
                    }
                }
            }
        });
        ui.add_space(8.0);

        if self.loading_search {
            Self::loading_block(ui);
        } else if let Some(page) = self.search_results.clone() {
            if page.shelves.is_empty() && page.tracks.is_empty() {
                self.empty_state(ui, Icon::Search, "No results", "Try different keywords or another filter.");
            }
            self.browse_page(ui, &page, true, playing);
        } else {
            self.empty_state(ui, Icon::Search, "Find something to play", "Search for songs, albums, artists and playlists. Press / to jump here.");
            if !self.config.recent_searches.is_empty() {
                ui.add_space(24.0);
                Self::section_title(ui, "Recent searches");
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for r in self.config.recent_searches.clone() {
                        if chip(ui, &r, false).clicked() {
                            self.run_search(&r);
                        }
                    }
                });
            }
        }
    }

    fn page_library(&mut self, ui: &mut egui::Ui, playing: bool) {
        if Self::page_header(ui, "Library") {
            self.load_library_tab(self.library_tab);
        }
        if !self.client.is_authenticated() {
            if self.empty_state(ui, Icon::Library, "Sign in to see your library", "Your liked songs, playlists and listening history live here.") {
                self.show_signin_modal = true;
            }
            return;
        }
        ui.horizontal(|ui| {
            for (tab, label) in [
                (LibraryTab::Liked, "Liked music"),
                (LibraryTab::Playlists, "Playlists"),
                (LibraryTab::Albums, "Albums"),
                (LibraryTab::Artists, "Artists"),
                (LibraryTab::History, "History"),
            ] {
                if chip(ui, label, self.library_tab == tab).clicked() {
                    if self.library_tab != tab {
                        self.library_filter.clear();
                    }
                    self.library_tab = tab;
                    self.ensure_library_loaded();
                }
            }
        });
        ui.add_space(14.0);

        let grid_tab = matches!(self.library_tab, LibraryTab::Playlists | LibraryTab::Albums | LibraryTab::Artists);
        if grid_tab {
            ui.horizontal(|ui| {
                let hint = match self.library_tab {
                    LibraryTab::Playlists => "Filter playlists",
                    LibraryTab::Albums => "Filter albums",
                    _ => "Filter artists",
                };
                egui::Frame::NONE
                    .fill(BG_ELEVATED)
                    .corner_radius(CornerRadius::same(RADIUS_MD))
                    .inner_margin(egui::Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            paint_icon(ui.painter(), ir, Icon::Search, TEXT_MUTED);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.library_filter)
                                    .id(Id::new("library_filter"))
                                    .frame(false)
                                    .margin(egui::Margin::symmetric(0, 6))
                                    .hint_text(RichText::new(hint).color(TEXT_MUTED))
                                    .desired_width(220.0),
                            );
                            if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                self.library_filter.clear();
                            }
                            if !self.library_filter.is_empty() {
                                let cr = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                                paint_icon(ui.painter(), cr.0.shrink(3.0), Icon::Close, TEXT_SECONDARY);
                                if cr.1.on_hover_text("Clear").clicked() {
                                    self.library_filter.clear();
                                }
                            }
                        });
                    });
                if self.library_tab != LibraryTab::Playlists {
                    return;
                }
                ui.add_space(12.0);
                egui::Frame::NONE
                    .fill(BG_ELEVATED)
                    .corner_radius(CornerRadius::same(RADIUS_MD))
                    .inner_margin(egui::Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_playlist_title)
                                .frame(false)
                                .margin(egui::Margin::symmetric(0, 6))
                                .hint_text(RichText::new("New playlist name").color(TEXT_MUTED))
                                .desired_width(260.0),
                        );
                    });
                if pill_button(ui, Some(Icon::Plus), "Create", PillStyle::Secondary).clicked()
                    && !self.new_playlist_title.trim().is_empty()
                {
                    let title = self.new_playlist_title.trim().to_string();
                    let client = self.client.clone();
                    let tx = self.tx.clone();
                    self.rt.spawn(async move {
                        let res = client.create_playlist(&title, "").await.map_err(|e| e.to_string());
                        let _ = tx.send(AppTaskMsg::PlaylistCreated(res));
                    });
                }
            });
            ui.add_space(8.0);
        }

        let page_opt = match self.library_tab {
            LibraryTab::Liked => self.liked_page.clone(),
            LibraryTab::Playlists => self.playlists_page.clone(),
            LibraryTab::Albums => self.albums_page.clone(),
            LibraryTab::Artists => self.artists_page.clone(),
            LibraryTab::History => self.history_page.clone(),
        };
        let empty_msg = match self.library_tab {
            LibraryTab::Albums => Some(("No saved albums", "Albums you save on YouTube Music show up here.")),
            LibraryTab::Artists => Some(("No followed artists", "Artists you subscribe to on YouTube Music show up here.")),
            _ => None,
        };
        if let (Some((title, body)), Some(page)) = (empty_msg, page_opt.as_ref()) {
            if page.shelves.iter().all(|s| s.items.is_empty()) && page.tracks.is_empty() {
                let icon = if self.library_tab == LibraryTab::Albums { Icon::Album } else { Icon::Artist };
                self.empty_state(ui, icon, title, body);
                return;
            }
        }
        if self.loading_library && page_opt.is_none() {
            Self::loading_block(ui);
        } else if let Some(page) = page_opt {
            if self.library_tab == LibraryTab::History && !page.shelves.is_empty() {
                // Grouped by day like YouTube Music ("Today", "Yesterday", …).
                // Clicking a song plays on from there through the history.
                let all = page.tracks.clone();
                let mut offset = 0;
                for (n, shelf) in page.shelves.iter().enumerate() {
                    let tracks: Vec<Track> = shelf
                        .items
                        .iter()
                        .filter_map(|i| match i {
                            BrowseItem::Track(t) => Some(t.clone()),
                            _ => None,
                        })
                        .collect();
                    if tracks.is_empty() {
                        continue;
                    }
                    if n > 0 {
                        ui.add_space(22.0);
                    }
                    Self::section_title(ui, &shelf.title);
                    ui.add_space(8.0);
                    for (i, t) in tracks.iter().enumerate() {
                        let idx = (offset + i).min(all.len().saturating_sub(1));
                        self.track_row_ex(ui, t, idx, &all, playing, false);
                    }
                    offset += tracks.len();
                }
            } else if !page.tracks.is_empty() {
                ui.horizontal(|ui| {
                    if pill_button(ui, Some(Icon::Play), "Play", PillStyle::Primary).clicked() {
                        self.play_track_list(page.tracks.clone(), 0, false);
                    }
                    if pill_button(ui, Some(Icon::Shuffle), "Shuffle", PillStyle::Secondary).clicked() {
                        self.play_track_list(page.tracks.clone(), 0, true);
                    }
                    ui.label(RichText::new(format!("{} songs", page.tracks.len())).font(regular(13.0)).color(TEXT_SECONDARY));
                });
                ui.add_space(12.0);
                for (i, t) in page.tracks.iter().enumerate() {
                    self.track_row(ui, t, i, &page.tracks, playing);
                }
            } else if matches!(self.library_tab, LibraryTab::Playlists | LibraryTab::Albums | LibraryTab::Artists) {
                let needle = self.library_filter.trim().to_lowercase();
                let matches = |text: &str| text.to_lowercase().contains(&needle);
                let items: Vec<BrowseItem> = page
                    .shelves
                    .iter()
                    .flat_map(|s| s.items.iter().cloned())
                    .filter(|item| {
                        needle.is_empty()
                            || match item {
                                BrowseItem::Playlist(p) => matches(&p.title),
                                BrowseItem::Album(a) => matches(&a.title) || a.artist.as_deref().is_some_and(matches),
                                BrowseItem::Artist(a) => matches(&a.name),
                                BrowseItem::Track(t) => matches(&t.title) || matches(&t.artists_display()),
                            }
                    })
                    .collect();
                ui.add_space(4.0);
                if items.is_empty() && !needle.is_empty() {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(format!("Nothing matches \u{201c}{}\u{201d}", self.library_filter.trim()))
                            .font(regular(14.0))
                            .color(TEXT_SECONDARY),
                    );
                } else {
                    self.card_grid(ui, &items);
                }
            } else {
                self.browse_page(ui, &page, true, playing);
            }
        }
    }

    fn page_detail(&mut self, ui: &mut egui::Ui, title: &str, browse_id: &str, playing: bool) {
        let Some(detail) = self.detail_cache.get(browse_id).cloned() else {
            if self.loading_detail {
                Self::loading_block(ui);
            }
            return;
        };
        let is_artist = browse_id.starts_with("UC");
        ui.add_space(4.0);
        ui.horizontal_top(|ui| {
            let size = 208.0;
            let (r, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            let radius = if is_artist { (size / 2.0) as u8 } else { 12 };
            self.paint_art(ui, detail.thumbnail_url.as_deref(), r, radius);
            ui.add_space(24.0);
            ui.vertical(|ui| {
                ui.add_space(12.0);
                let kind = if is_artist {
                    "ARTIST"
                } else if browse_id.starts_with("MPRE") {
                    "ALBUM"
                } else {
                    "PLAYLIST"
                };
                ui.label(RichText::new(kind).font(semibold(11.5)).color(TEXT_SECONDARY));
                ui.add_space(2.0);
                let heading = detail.title.as_deref().unwrap_or(title);
                ensure_script_fonts(ui.ctx(), heading);
                ui.add(egui::Label::new(RichText::new(heading).font(bold(34.0)).color(TEXT_PRIMARY)).wrap());
                if let Some(ref sub) = detail.subtitle {
                    ui.label(RichText::new(sub).font(regular(14.0)).color(TEXT_SECONDARY));
                }
                if let Some(ref desc) = detail.description {
                    ui.add_space(6.0);
                    let mut job = egui::text::LayoutJob::simple(
                        desc.clone(),
                        regular(13.0),
                        TEXT_MUTED,
                        ui.available_width().min(640.0),
                    );
                    job.wrap.max_rows = 3;
                    ui.label(job);
                }
                ui.add_space(14.0);
                if !detail.tracks.is_empty() {
                    ui.horizontal(|ui| {
                        if pill_button(ui, Some(Icon::Play), "Play", PillStyle::Primary).clicked() {
                            self.play_track_list(detail.tracks.clone(), 0, false);
                        }
                        if pill_button(ui, Some(Icon::Shuffle), "Shuffle", PillStyle::Secondary).clicked() {
                            self.play_track_list(detail.tracks.clone(), 0, true);
                        }
                    });
                }
            });
        });
        ui.add_space(26.0);

        if !detail.tracks.is_empty() {
            for (i, t) in detail.tracks.iter().enumerate() {
                self.track_row(ui, t, i, &detail.tracks, playing);
            }
        }
        // Song shelves that only repeat the list above (an album's "Tracks")
        // are skipped; other shelves (other versions, related) stay.
        let mut rest = detail.clone();
        rest.shelves.retain(|s| {
            !s.items.iter().all(|i| match i {
                BrowseItem::Track(t) => detail.tracks.iter().any(|d| d.video_id == t.video_id),
                _ => false,
            })
        });
        if !rest.shelves.is_empty() {
            self.browse_page(ui, &rest, true, playing);
        }
        if let Some(cont) = detail.continuation {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                if self.loading_detail {
                    ui.add(egui::Spinner::new().size(22.0));
                } else if pill_button(ui, None, "Load more", PillStyle::Ghost).clicked() {
                    self.load_detail(browse_id, Some(cont));
                }
            });
        }
    }

    /// Label + description on the left, control on the right; the control
    /// drops below the text when the card is too narrow for both.
    fn settings_row(ui: &mut egui::Ui, title: &str, desc: &str, control_w: f32, control: impl FnOnce(&mut egui::Ui)) {
        let text = |ui: &mut egui::Ui| {
            ui.label(RichText::new(title).font(regular(14.5)).color(TEXT_PRIMARY));
            if !desc.is_empty() {
                ui.add(egui::Label::new(RichText::new(desc).font(regular(12.5)).color(TEXT_SECONDARY)).wrap());
            }
        };
        if ui.available_width() < control_w + 260.0 {
            text(ui);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), control);
            });
        } else {
            ui.horizontal(|ui| {
                let text_w = ui.available_width() - control_w - 16.0;
                ui.vertical(|ui| {
                    ui.set_width(text_w);
                    text(ui);
                });
                ui.with_layout(Layout::right_to_left(Align::Center), control);
            });
        }
        ui.add_space(14.0);
    }

    fn settings_card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
        egui::Frame::NONE
            .fill(BG_ELEVATED)
            .corner_radius(CornerRadius::same(RADIUS_LG))
            .inner_margin(egui::Margin { left: 22, right: 22, top: 18, bottom: 6 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(title).font(semibold(16.0)).color(TEXT_PRIMARY));
                ui.add_space(14.0);
                body(ui);
            });
        ui.add_space(16.0);
    }

    fn page_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Settings").font(bold(30.0)).color(TEXT_PRIMARY));
        ui.add_space(16.0);
        ui.set_max_width(ui.available_width().min(820.0));

        // Account
        let mut sign_out = false;
        let mut open_signin = false;
        Self::settings_card(ui, "Account", |ui| {
            ui.horizontal(|ui| {
                let authed = self.client.is_authenticated();
                let name = self.config.account_name.clone().unwrap_or_else(|| "Guest".into());
                let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                self.paint_avatar(ui, r, authed);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(if authed { name.as_str() } else { "Not signed in" }).font(semibold(15.0)).color(TEXT_PRIMARY));
                    let (txt, col) = if authed {
                        ("Connected with browser cookie", SUCCESS)
                    } else {
                        ("Sign in to sync your library and likes", TEXT_SECONDARY)
                    };
                    ui.label(RichText::new(txt).font(regular(12.5)).color(col));
                });
                let narrow = ui.available_width() < 300.0;
                let layout = if narrow { Layout::top_down(Align::RIGHT) } else { Layout::right_to_left(Align::Center) };
                ui.with_layout(layout, |ui| {
                    if authed {
                        sign_out = pill_button(ui, Some(Icon::Logout), "Sign out", PillStyle::Ghost).clicked();
                        open_signin = pill_button(ui, None, "Update cookie", PillStyle::Secondary).clicked();
                    } else {
                        open_signin = pill_button(ui, None, "Sign in", PillStyle::Primary).clicked();
                    }
                });
            });
            ui.add_space(14.0);
        });
        if open_signin {
            self.show_signin_modal = true;
        }
        if sign_out {
            self.config.cookie_header = None;
            self.config.account_name = None;
            self.config.account_photo = None;
            self.client.set_cookie_header(None);
            self.save_config();
            self.liked_page = None;
            self.playlists_page = None;
            self.albums_page = None;
            self.artists_page = None;
            self.history_page = None;
            self.set_toast("Signed out");
        }

        // Playback
        let mut changed = false;
        let mut volume_changed = false;
        let cfg = &mut self.config;
        Self::settings_card(ui, "Playback", |ui| {
            Self::settings_row(ui, "Audio quality", "High plays the best stream: 256 kbps Opus with YouTube Music Premium (signed in), ~140 kbps otherwise. Low saves data (~50 kbps).", 230.0, |ui| {
                // Right-to-left layout: add High first so it reads Low · Medium · High.
                for q in [AudioQuality::High, AudioQuality::Medium, AudioQuality::Low] {
                    if chip(ui, q.label(), cfg.audio_quality == q).clicked() {
                        cfg.audio_quality = q;
                        changed = true;
                    }
                }
            });
            Self::settings_row(ui, "Loudness normalization", "Even out volume differences between songs.", 44.0, |ui| {
                if toggle(ui, &mut cfg.loudness_normalization).changed() {
                    changed = true;
                    volume_changed = true;
                }
            });
            Self::settings_row(ui, "Smooth volume curve", "Finer control at low volume levels.", 44.0, |ui| {
                if toggle(ui, &mut cfg.exponential_volume).changed() {
                    changed = true;
                    volume_changed = true;
                }
            });
            Self::settings_row(ui, "Skip non-music segments", "Uses SponsorBlock to skip intros, outros and talking.", 44.0, |ui| {
                changed |= toggle(ui, &mut cfg.sponsorblock_enabled).changed();
            });
            Self::settings_row(ui, "Autoplay radio", "Keep playing similar songs when the queue ends.", 44.0, |ui| {
                changed |= toggle(ui, &mut cfg.autoplay_radio).changed();
            });
        });

        Self::settings_card(ui, "Desktop", |ui| {
            Self::settings_row(ui, "Close to tray", "Closing the window keeps music playing in the system tray.", 44.0, |ui| {
                changed |= toggle(ui, &mut cfg.close_to_tray).changed();
            });
            Self::settings_row(ui, "Minimize to tray", "Hide the window when minimized.", 44.0, |ui| {
                changed |= toggle(ui, &mut cfg.minimize_to_tray).changed();
            });
        });

        if volume_changed {
            self.audio.set_volume(
                self.config.volume,
                self.config.muted,
                self.config.exponential_volume,
                self.config.loudness_normalization,
            );
        }
        if changed {
            self.save_config();
        }

        ui.add_space(4.0);
        ui.label(
            RichText::new("Shortcuts: Space play/pause · ←/→ seek 5s · Ctrl+←/→ previous/next · M mute · / search")
                .font(regular(12.5))
                .color(TEXT_MUTED),
        );
    }

    // ── Player bar ─────────────────────────────────────────────────────

    fn player_bar(&mut self, ctx: &egui::Context, snap: &AudioSnapshotCopy) {
        egui::TopBottomPanel::bottom("player_bar")
            .resizable(false)
            .exact_height(100.0)
            .frame(egui::Frame::NONE.fill(BG_PLAYER).stroke(Stroke::new(1.0_f32, BORDER)))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                let side_w = (full.width() * 0.3).clamp(220.0, 380.0);
                let left = Rect::from_min_max(full.min + vec2(16.0, 0.0), pos2(full.left() + side_w, full.bottom()));
                let right = Rect::from_min_max(pos2(full.right() - side_w, full.top()), full.max - vec2(16.0, 0.0));
                let center = Rect::from_min_max(pos2(left.right() + 16.0, full.top()), pos2(right.left() - 16.0, full.bottom()));

                // Left: now playing
                if let Some(track) = self.current_track().cloned() {
                    let art = Rect::from_min_size(pos2(left.left(), left.center().y - 28.0), Vec2::splat(56.0));
                    self.paint_art(ui, track.thumbnail_url.as_deref(), art, 6);
                    let tx = art.right() + 14.0;
                    let tw = left.right() - tx - 78.0;
                    paint_truncated(ui, pos2(tx, left.center().y - 20.0), &track.title, semibold(14.5), TEXT_PRIMARY, tw);
                    // Cover → album page; artist line → (first linked) artist page.
                    if let Some(alb) = track.album.as_ref().filter(|a| a.browse_id.is_some()) {
                        let r = ui.interact(art, Id::new("pb_art"), Sense::click());
                        if r.on_hover_text(format!("Go to {}", alb.title)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.navigate_to(NavPage::Detail { title: alb.title.clone(), browse_id: alb.browse_id.clone().unwrap_or_default() });
                        }
                    }
                    let artist_rect = Rect::from_min_size(pos2(tx, left.center().y + 2.0), vec2(tw, 18.0));
                    let artist_link = track.artists.iter().find(|a| a.browse_id.is_some()).cloned();
                    let artist_resp = artist_link
                        .as_ref()
                        .map(|_| ui.interact(artist_rect, Id::new("pb_artist"), Sense::click()));
                    let hovered = artist_resp.as_ref().is_some_and(|r| r.hovered());
                    paint_truncated(
                        ui,
                        pos2(tx, left.center().y + 2.0),
                        &track.artists_display(),
                        regular(13.0),
                        if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
                        tw,
                    );
                    if let (Some(ar), Some(resp)) = (artist_link, artist_resp) {
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            self.navigate_to(NavPage::Detail { title: ar.name.clone(), browse_id: ar.browse_id.unwrap_or_default() });
                        }
                    }

                    let liked = track.like_status == LikeStatus::Like;
                    let disliked = track.like_status == LikeStatus::Dislike;
                    let hr = Rect::from_center_size(pos2(left.right() - 56.0, left.center().y), Vec2::splat(34.0));
                    let heart = self.icon_at(
                        ui,
                        hr,
                        Id::new("pb_like"),
                        if liked { Icon::HeartFilled } else { Icon::Heart },
                        if liked { ACCENT } else { TEXT_SECONDARY },
                    );
                    if heart.on_hover_text(if liked { "Remove like" } else { "Like" }).clicked() {
                        let next = if liked { LikeStatus::Indifferent } else { LikeStatus::Like };
                        self.toggle_like(track.video_id.clone(), next);
                    }
                    let dr = Rect::from_center_size(pos2(left.right() - 20.0, left.center().y), Vec2::splat(34.0));
                    let dis = self.icon_at(ui, dr, Id::new("pb_dislike"), Icon::ThumbDown, if disliked { TEXT_PRIMARY } else { TEXT_SECONDARY });
                    if dis.on_hover_text("Dislike").clicked() {
                        let next = if disliked { LikeStatus::Indifferent } else { LikeStatus::Dislike };
                        self.toggle_like(track.video_id.clone(), next);
                    }
                } else {
                    let art = Rect::from_min_size(pos2(left.left(), left.center().y - 28.0), Vec2::splat(56.0));
                    ui.painter().rect_filled(art, CornerRadius::same(6), BG_ELEVATED);
                    paint_icon(ui.painter(), art.shrink(18.0), Icon::Note, TEXT_MUTED);
                    ui.painter().text(
                        pos2(art.right() + 14.0, left.center().y),
                        Align2::LEFT_CENTER,
                        "Nothing playing",
                        regular(13.5),
                        TEXT_MUTED,
                    );
                }

                // Center: transport + seek. Every control gets a fixed slot so
                // mixed button sizes share one centre line.
                let cx = center.center().x;
                let row_y = full.top() + 40.0;
                let seek_y = full.top() + 74.0;
                let slot = |dx: f32, size: f32| Rect::from_center_size(pos2(cx + dx, row_y), Vec2::splat(size));
                let put = |ui: &mut egui::Ui, rect: Rect, add: &mut dyn FnMut(&mut egui::Ui) -> egui::Response| {
                    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| add(ui)).inner
                };

                let shuf_col = if self.config.shuffle { ACCENT } else { TEXT_SECONDARY };
                if put(ui, slot(-110.0, 36.0), &mut |ui| icon_button(ui, Icon::Shuffle, 36.0, shuf_col))
                    .on_hover_text("Shuffle")
                    .clicked()
                {
                    self.config.shuffle = !self.config.shuffle;
                    self.save_config();
                }
                if put(ui, slot(-58.0, 40.0), &mut |ui| icon_button(ui, Icon::Prev, 40.0, TEXT_PRIMARY))
                    .on_hover_text("Previous")
                    .clicked()
                {
                    self.play_previous(snap.position_secs);
                }
                let loading = snap.status == PlaybackStatus::Loading;
                let icon = if snap.status == PlaybackStatus::Playing || loading { Icon::Pause } else { Icon::Play };
                let play_rect = slot(0.0, 44.0);
                let resp = put(ui, play_rect, &mut |ui| primary_round_button(ui, icon, 44.0));
                if loading {
                    ui.painter().circle_filled(play_rect.center(), 22.0, Color32::WHITE);
                    egui::Spinner::new()
                        .size(20.0)
                        .color(Color32::BLACK)
                        .paint_at(ui, Rect::from_center_size(play_rect.center(), Vec2::splat(20.0)));
                }
                if resp.clicked() {
                    self.toggle_play_pause(snap.status);
                }
                if put(ui, slot(58.0, 40.0), &mut |ui| icon_button(ui, Icon::Next, 40.0, TEXT_PRIMARY))
                    .on_hover_text("Next")
                    .clicked()
                {
                    self.play_next(false);
                }
                let (rep_icon, rep_col) = match self.config.repeat_mode {
                    RepeatMode::Off => (Icon::Repeat, TEXT_SECONDARY),
                    RepeatMode::All => (Icon::Repeat, ACCENT),
                    RepeatMode::One => (Icon::RepeatOne, ACCENT),
                };
                if put(ui, slot(110.0, 36.0), &mut |ui| icon_button(ui, rep_icon, 36.0, rep_col))
                    .on_hover_text("Repeat")
                    .clicked()
                {
                    self.config.repeat_mode = match self.config.repeat_mode {
                        RepeatMode::Off => RepeatMode::All,
                        RepeatMode::All => RepeatMode::One,
                        RepeatMode::One => RepeatMode::Off,
                    };
                    self.save_config();
                }

                // Seek bar with times centred on its track.
                let dur = snap.duration_secs.max(0.0);
                let pos = self.seeking_value.unwrap_or(snap.position_secs).min(dur.max(1.0));
                let bar_w = (center.width() - 110.0).clamp(160.0, 560.0);
                let bar = Rect::from_center_size(pos2(cx, seek_y), vec2(bar_w, 16.0));
                let frac = if dur > 0.0 { (pos / dur) as f32 } else { 0.0 };
                let buffered = (snap.buffered_fraction > 0.0).then_some(snap.buffered_fraction);
                let (sresp, new) = ui
                    .scope_builder(UiBuilder::new().max_rect(bar), |ui| slim_slider(ui, bar_w, frac, buffered, ACCENT))
                    .inner;
                if let Some(v) = new {
                    let target = v as f64 * dur;
                    if sresp.dragged() {
                        self.seeking_value = Some(target);
                    } else {
                        self.audio.seek(Duration::from_secs_f64(target));
                        self.seeking_value = None;
                    }
                }
                if sresp.drag_stopped() {
                    if let Some(t) = self.seeking_value.take() {
                        self.audio.seek(Duration::from_secs_f64(t));
                    }
                }
                let time_font = regular(11.5);
                ui.painter().text(
                    pos2(bar.left() - 12.0, seek_y),
                    Align2::RIGHT_CENTER,
                    format_duration(pos as u64),
                    time_font.clone(),
                    TEXT_SECONDARY,
                );
                ui.painter().text(
                    pos2(bar.right() + 12.0, seek_y),
                    Align2::LEFT_CENTER,
                    format_duration(dur as u64),
                    time_font,
                    TEXT_SECONDARY,
                );

                // Right: volume + drawer toggles
                ui.scope_builder(UiBuilder::new().max_rect(right).layout(Layout::right_to_left(Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let lyr_on = self.drawer_open && self.drawer_tab == RightDrawerTab::Lyrics;
                    if icon_button(ui, Icon::Lyrics, 36.0, if lyr_on { ACCENT } else { TEXT_SECONDARY }).on_hover_text("Lyrics").clicked() {
                        if lyr_on {
                            self.drawer_open = false;
                        } else {
                            self.drawer_open = true;
                            self.drawer_tab = RightDrawerTab::Lyrics;
                            if self.lyrics_data.is_none() && !self.loading_lyrics {
                                self.fetch_lyrics_for_current();
                            }
                        }
                    }
                    let has_video = self.current_video_source().is_some();
                    let v_color = if self.video.open {
                        ACCENT
                    } else if has_video {
                        TEXT_SECONDARY
                    } else {
                        TEXT_MUTED
                    };
                    let v_tip = if has_video || self.video.open { "Video" } else { "Video (none for this song)" };
                    if icon_button(ui, Icon::Video, 36.0, v_color).on_hover_text(v_tip).clicked() {
                        self.toggle_video(ui.ctx());
                    }
                    let q_on = self.drawer_open && self.drawer_tab == RightDrawerTab::Queue;
                    if icon_button(ui, Icon::Queue, 36.0, if q_on { ACCENT } else { TEXT_SECONDARY }).on_hover_text("Queue").clicked() {
                        if q_on {
                            self.drawer_open = false;
                        } else {
                            self.drawer_open = true;
                            self.drawer_tab = RightDrawerTab::Queue;
                        }
                    }
                    ui.add_space(10.0);
                    let vol = if self.config.muted { 0.0 } else { self.config.volume };
                    let (_, new) = slim_slider(ui, 96.0, vol, None, TEXT_PRIMARY);
                    if let Some(v) = new {
                        self.config.volume = v;
                        self.config.muted = false;
                        self.audio.set_volume(v, false, self.config.exponential_volume, self.config.loudness_normalization);
                        self.save_config();
                    }
                    let vicon = if self.config.muted || self.config.volume <= 0.01 {
                        Icon::VolumeMute
                    } else if self.config.volume < 0.5 {
                        Icon::VolumeLow
                    } else {
                        Icon::Volume
                    };
                    if icon_button(ui, vicon, 34.0, TEXT_SECONDARY).on_hover_text("Mute (M)").clicked() {
                        self.config.muted = !self.config.muted;
                        self.audio.set_volume(self.config.volume, self.config.muted, self.config.exponential_volume, self.config.loudness_normalization);
                        self.save_config();
                    }
                });
            });
    }

    // ── Right drawer ───────────────────────────────────────────────────

    fn drawer(&mut self, ctx: &egui::Context, playing: bool) {
        if !self.drawer_open {
            return;
        }
        egui::SidePanel::right("right_drawer")
            .resizable(false)
            .exact_width(340.0)
            .frame(egui::Frame::NONE.fill(BG_SIDEBAR).inner_margin(egui::Margin { left: 16, right: 16, top: 40, bottom: 12 }))
            .show(ctx, |ui| {
                let strip = Rect::from_min_max(
                    egui::pos2(ui.max_rect().left() - 16.0, 0.0),
                    egui::pos2(ui.max_rect().right() + 16.0 - super::chrome::CONTROLS_WIDTH, super::chrome::CONTROLS_HEIGHT),
                );
                super::chrome::drag_region(ui, strip, "drawer_strip");
                ui.horizontal(|ui| {
                    if chip(ui, "Up next", self.drawer_tab == RightDrawerTab::Queue).clicked() {
                        self.drawer_tab = RightDrawerTab::Queue;
                    }
                    if chip(ui, "Lyrics", self.drawer_tab == RightDrawerTab::Lyrics).clicked() {
                        self.drawer_tab = RightDrawerTab::Lyrics;
                        if self.lyrics_data.is_none() && !self.loading_lyrics {
                            self.fetch_lyrics_for_current();
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, Icon::Close, 32.0, TEXT_SECONDARY).clicked() {
                            self.drawer_open = false;
                        }
                        if self.drawer_tab == RightDrawerTab::Queue && self.queue.len() > 1 {
                            if ui
                                .add(egui::Button::new(RichText::new("Clear").font(regular(13.0)).color(TEXT_SECONDARY)).frame(false))
                                .clicked()
                            {
                                if let Some(cur) = self.current_track().cloned() {
                                    self.queue = vec![cur];
                                    self.current_index = Some(0);
                                }
                            }
                        }
                    });
                });
                ui.add_space(12.0);

                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.drawer_tab {
                    RightDrawerTab::Queue => self.queue_list(ui, playing),
                    RightDrawerTab::Lyrics => self.lyrics_view(ui),
                });
            });
    }

    fn queue_list(&mut self, ui: &mut egui::Ui, playing: bool) {
        if self.queue.is_empty() {
            self.empty_state(ui, Icon::Queue, "Queue is empty", "Play a song to start a queue.");
            return;
        }
        let queue = self.queue.clone();
        let mut jump_to = None;
        let mut remove_at = None;
        for (i, t) in queue.iter().enumerate() {
            let is_cur = self.current_index == Some(i);
            if Some(i) == self.current_index.map(|c| c + 1) {
                ui.add_space(10.0);
                ui.label(RichText::new("NEXT UP").font(semibold(11.0)).color(TEXT_MUTED));
                ui.add_space(4.0);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
            let hovered = resp.contains_pointer();
            if hovered || is_cur {
                ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_MD), if hovered { BG_HOVER } else { BG_ELEVATED });
            }
            let art = Rect::from_min_size(pos2(rect.left() + 6.0, rect.top() + 6.0), Vec2::splat(44.0));
            self.paint_art(ui, t.thumbnail_url.as_deref(), art, 4);
            if is_cur {
                ui.painter().rect_filled(art, CornerRadius::same(4), Color32::from_black_alpha(130));
                paint_equalizer(ui, art.shrink(13.0), Color32::WHITE, playing);
            }
            let tx = art.right() + 12.0;
            let tw = rect.right() - tx - if hovered { 40.0 } else { 52.0 };
            let col = if is_cur { ACCENT_HOVER } else { TEXT_PRIMARY };
            paint_truncated(ui, pos2(tx, rect.top() + 9.0), &t.title, semibold(13.5), col, tw);
            paint_truncated(ui, pos2(tx, rect.top() + 29.0), &t.artists_display(), regular(12.5), TEXT_SECONDARY, tw);
            if hovered && !is_cur {
                let xr = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), Vec2::splat(30.0));
                if self.icon_at(ui, xr, ui.id().with(("q_rm", i)), Icon::Close, TEXT_SECONDARY).on_hover_text("Remove").clicked() {
                    remove_at = Some(i);
                }
            } else {
                ui.painter().text(
                    pos2(rect.right() - 10.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    duration_label(t),
                    regular(12.0),
                    TEXT_MUTED,
                );
            }
            if resp.clicked() && remove_at.is_none() && !is_cur {
                jump_to = Some(i);
            }
            if i == 0 && is_cur && queue.len() == 1 {
                ui.add_space(16.0);
                ui.label(RichText::new("Finding similar songs…").font(regular(12.5)).color(TEXT_MUTED));
            }
        }
        if let Some(idx) = jump_to {
            self.current_index = Some(idx);
            self.start_current_track();
        }
        if let Some(idx) = remove_at {
            self.queue.remove(idx);
            if let Some(cur) = self.current_index {
                if idx < cur {
                    self.current_index = Some(cur - 1);
                }
            }
        }
    }

    fn lyrics_view(&mut self, ui: &mut egui::Ui) {
        if self.loading_lyrics {
            Self::loading_block(ui);
        } else if let Some(lyr) = self.lyrics_data.clone().filter(|l| l.times_ms.is_some()) {
            self.synced_lyrics(ui, &lyr);
        } else if let Some(ref lyr) = self.lyrics_data {
            ensure_script_fonts(ui.ctx(), &lyr.lines.join(""));
            ui.add_space(4.0);
            for line in &lyr.lines {
                if line.trim().is_empty() {
                    ui.add_space(10.0);
                } else {
                    ui.add(egui::Label::new(RichText::new(line).font(semibold(17.0)).color(TEXT_PRIMARY)).wrap());
                    ui.add_space(3.0);
                }
            }
            if let Some(ref src) = lyr.source {
                ui.add_space(18.0);
                ui.label(RichText::new(src).font(regular(11.5)).color(TEXT_MUTED));
            }
        } else if self.current_track().is_none() {
            self.empty_state(ui, Icon::Lyrics, "No song playing", "Lyrics show up here while you listen.");
        } else {
            self.empty_state(ui, Icon::Lyrics, "No lyrics", "Lyrics aren't available for this song.");
        }
    }

    /// The video (letterboxed by mpv into exactly this area), or a message
    /// over the cover art while there is no picture.
    fn video_surface(&mut self, ui: &mut egui::Ui, fullscreen: bool) {
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click());
        let ppp = ui.ctx().pixels_per_point();
        if let Some(p) = self.video.player.as_mut() {
            p.set_size((rect.width() * ppp) as u32, (rect.height() * ppp) as u32);
        }
        let painter = ui.painter_at(rect);
        let radius = if fullscreen { 0 } else { 12 };
        painter.rect_filled(rect, CornerRadius::same(radius), Color32::BLACK);
        if let (Some(tex), None) = (&self.video.texture, &self.video.message) {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(tex.id(), rect, uv, Color32::WHITE);
        } else {
            let thumb = self.current_track().and_then(|t| t.thumbnail_url.clone());
            let side = (rect.height() * 0.45).min(rect.width() * 0.6).min(320.0);
            let art = Rect::from_center_size(rect.center() - vec2(0.0, 24.0), Vec2::splat(side));
            self.paint_art(ui, thumb.as_deref(), art, 10);
            let msg = self.video.message.clone().unwrap_or_else(|| "Loading video…".to_string());
            painter.text(
                pos2(rect.center().x, art.bottom() + 28.0),
                Align2::CENTER_CENTER,
                msg,
                regular(14.0),
                TEXT_SECONDARY,
            );
        }
        // Full-screen button (bottom right), and double-click toggles it.
        let br = Rect::from_center_size(rect.right_bottom() - vec2(30.0, 30.0), Vec2::splat(36.0));
        let hovered = ui.rect_contains_pointer(rect);
        if hovered || !fullscreen {
            let fs = self.icon_at(ui, br, Id::new("video_fs"), Icon::Fullscreen, Color32::from_white_alpha(220));
            if fs.on_hover_text(if fullscreen { "Exit full screen (Esc)" } else { "Full screen" }).clicked() {
                let ctx = ui.ctx().clone();
                self.set_video_fullscreen(&ctx, !fullscreen);
            }
        }
        if resp.double_clicked() {
            let ctx = ui.ctx().clone();
            self.set_video_fullscreen(&ctx, !fullscreen);
        }
    }

    /// Time-synced lyrics: past lines dim, the current line bright, upcoming
    /// lines in between; follows the song, and a click seeks to that line.
    fn synced_lyrics(&mut self, ui: &mut egui::Ui, lyr: &LyricsData) {
        let times = lyr.times_ms.as_deref().unwrap_or_default();
        let snap = self.audio.snapshot();
        // A little ahead, so a line lights up as it's sung, not after.
        let pos_ms = (snap.position_secs * 1000.0) as u64 + 150;
        let current = times.iter().rposition(|&t| t <= pos_ms);
        ensure_script_fonts(ui.ctx(), &lyr.lines.join(""));
        ui.add_space(8.0);
        let mut seek_to = None;
        for (i, line) in lyr.lines.iter().enumerate() {
            let text = if line.trim().is_empty() { "♪" } else { line.as_str() };
            let (color, font) = match current {
                Some(c) if c == i => (TEXT_PRIMARY, bold(19.0)),
                Some(c) if i < c => (TEXT_MUTED, semibold(17.0)),
                _ => (TEXT_SECONDARY, semibold(17.0)),
            };
            let resp = ui.add(egui::Label::new(RichText::new(text).font(font).color(color)).wrap().sense(Sense::click()));
            if Some(i) == current && self.lyrics_follow_line != Some(i) {
                self.lyrics_follow_line = Some(i);
                resp.scroll_to_me(Some(Align::Center));
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                seek_to = times.get(i).copied();
            }
            ui.add_space(8.0);
        }
        if let Some(ref src) = lyr.source {
            ui.add_space(12.0);
            ui.label(RichText::new(src).font(regular(11.5)).color(TEXT_MUTED));
        }
        ui.add_space(ui.available_height().max(120.0));
        if let Some(ms) = seek_to {
            self.audio.seek(Duration::from_millis(ms));
            self.lyrics_follow_line = None;
        }
        if snap.status == PlaybackStatus::Playing {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    // ── Overlays ───────────────────────────────────────────────────────

    fn toast(&mut self, ctx: &egui::Context, snap: &AudioSnapshotCopy) {
        let msg = match (&self.toast_message, &snap.skipped_segment_notice) {
            (Some((m, ts)), _) if ts.elapsed() < Duration::from_millis(3500) => {
                let a = 1.0 - ((ts.elapsed().as_secs_f32() - 3.0) / 0.5).clamp(0.0, 1.0);
                ctx.request_repaint_after(Duration::from_millis(50));
                Some((m.clone(), a))
            }
            (_, Some(n)) => Some((n.clone(), 1.0)),
            _ => None,
        };
        let Some((msg, alpha)) = msg else { return };
        egui::Area::new(Id::new("toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -104.0))
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(46, 46, 54))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(egui::Margin::symmetric(18, 10))
                    .shadow(egui::epaint::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(120) })
                    .show(ui, |ui| {
                        ui.label(RichText::new(msg).font(regular(13.5)).color(TEXT_PRIMARY));
                    });
            });
    }

    /// Shown when YouTube stops accepting the saved cookie.
    fn session_banner(&mut self, ui: &mut egui::Ui) {
        if !self.session_expired {
            return;
        }
        let mut update = false;
        egui::Frame::NONE
            .fill(DANGER_BG)
            .corner_radius(CornerRadius::same(RADIUS_MD))
            .inner_margin(egui::Margin { left: 16, right: 12, top: 10, bottom: 10 })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Your YouTube Music sign-in has expired").font(semibold(14.0)).color(TEXT_PRIMARY));
                        ui.label(
                            RichText::new("Likes, history and Premium audio are paused until you paste a fresh cookie.")
                                .font(regular(12.5))
                                .color(Color32::from_rgb(230, 170, 180)),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        update = pill_button(ui, None, "Update cookie", PillStyle::Primary).clicked();
                    });
                });
            });
        ui.add_space(12.0);
        if update {
            self.show_signin_modal = true;
        }
    }

    fn error_banner(&mut self, ui: &mut egui::Ui, snap: &AudioSnapshotCopy) {
        let Some(ref err) = snap.last_error else { return };
        if self.dismissed_error.as_deref() == Some(err.as_str()) {
            return;
        }
        let mut dismiss = false;
        egui::Frame::NONE
            .fill(DANGER_BG)
            .corner_radius(CornerRadius::same(RADIUS_MD))
            .inner_margin(egui::Margin { left: 16, right: 8, top: 10, bottom: 10 })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 48.0);
                        ui.label(RichText::new("Couldn't play this song").font(semibold(14.0)).color(TEXT_PRIMARY));
                        let short: String = err.chars().take(280).collect();
                        ui.add(egui::Label::new(RichText::new(short).font(regular(12.0)).color(Color32::from_rgb(230, 170, 180))).wrap());
                    });
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        dismiss = icon_button(ui, Icon::Close, 30.0, TEXT_SECONDARY).clicked();
                    });
                });
            });
        ui.add_space(12.0);
        if dismiss {
            self.dismissed_error = Some(err.clone());
        }
    }

    fn signin_modal(&mut self, ctx: &egui::Context) {
        if !self.show_signin_modal {
            return;
        }
        let modal = egui::Modal::new(Id::new("signin_modal"))
            .frame(
                egui::Frame::NONE
                    .fill(BG_ELEVATED)
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(egui::Margin::same(24))
                    .shadow(egui::epaint::Shadow { offset: [0, 16], blur: 48, spread: 0, color: Color32::from_black_alpha(170) }),
            )
            .show(ctx, |ui| {
                ui.set_width(500.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Sign in").font(bold(22.0)).color(TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, Icon::Close, 32.0, TEXT_SECONDARY).clicked() {
                            self.show_signin_modal = false;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Sign in with your Google account in a separate Edge window. It closes by itself when you're done.")
                        .font(regular(13.5))
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if self.browser_signin.is_some() {
                        ui.add(egui::Spinner::new().size(18.0));
                        ui.label(RichText::new("Waiting for you to sign in…").font(regular(13.5)).color(TEXT_PRIMARY));
                        if pill_button(ui, None, "Cancel", PillStyle::Ghost).clicked() {
                            self.cancel_browser_signin();
                        }
                    } else if pill_button(ui, Some(Icon::Artist), "Sign in with Google", PillStyle::Primary).clicked() {
                        self.start_browser_signin();
                    }
                });
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(RichText::new("Or paste a cookie").font(semibold(14.0)).color(TEXT_PRIMARY));
                ui.add_space(8.0);
                for (n, step) in [
                    "Open music.youtube.com in your browser and sign in",
                    "Press F12 → Network, then click any request to music.youtube.com",
                    "Copy the value of the cookie request header and paste it below",
                ]
                .iter()
                .enumerate()
                {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 11.0, BG_ACTIVE);
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, (n + 1).to_string(), semibold(12.0), TEXT_PRIMARY);
                        ui.label(RichText::new(*step).font(regular(13.5)).color(TEXT_PRIMARY));
                    });
                    ui.add_space(4.0);
                }
                ui.add_space(10.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(14, 14, 17))
                    .corner_radius(CornerRadius::same(RADIUS_MD))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        // A real cookie is thousands of characters: keep the
                        // box a fixed size and scroll inside it, so the buttons
                        // below never get pushed off screen.
                        egui::ScrollArea::vertical()
                            .id_salt("cookie_paste")
                            .max_height(72.0)
                            .min_scrolled_height(72.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.cookie_draft)
                                        .frame(false)
                                        .desired_rows(4)
                                        .desired_width(f32::INFINITY)
                                        .font(egui::FontId::monospace(12.0))
                                        .hint_text(RichText::new("SAPISID=…; __Secure-3PAPISID=…; …").color(TEXT_MUTED)),
                                );
                            });
                    });
                if let Some(ref status) = self.auth_status_msg {
                    ui.add_space(8.0);
                    ui.label(RichText::new(status).font(regular(12.5)).color(Color32::from_rgb(240, 200, 120)));
                }
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if pill_button(ui, None, "Verify & save", PillStyle::Secondary).clicked() && !self.verifying_auth {
                        if self.client.set_cookie_header(Some(&self.cookie_draft)) {
                            self.config.cookie_header = self.client.auth_snapshot().map(|c| c.cookie_header);
                            self.save_config();
                            self.auth_status_msg = Some("Verifying account…".to_string());
                            self.verify_saved_account();
                        } else {
                            self.auth_status_msg =
                                Some("Couldn't find SAPISID or __Secure-3PAPISID in what you pasted.".to_string());
                        }
                    }
                    if pill_button(ui, None, "Cancel", PillStyle::Ghost).clicked() {
                        self.show_signin_modal = false;
                    }
                    if self.verifying_auth {
                        ui.add(egui::Spinner::new().size(18.0));
                    }
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Your cookie is stored only on this computer.").font(regular(11.5)).color(TEXT_MUTED));
            });
        if modal.should_close() {
            self.show_signin_modal = false;
        }
    }

    // ── Frame ──────────────────────────────────────────────────────────

    /// Whether the right drawer is on screen (an empty queue keeps it hidden).
    fn drawer_visible(&self) -> bool {
        self.drawer_open && !(self.queue.is_empty() && self.drawer_tab == RightDrawerTab::Queue)
    }

    pub(super) fn render(&mut self, ctx: &egui::Context, snap: &AudioSnapshotCopy) {
        let playing = snap.status == PlaybackStatus::Playing;
        if self.video.fullscreen {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(Color32::BLACK))
                .show(ctx, |ui| self.video_surface(ui, true));
            self.toast(ctx, snap);
            return;
        }
        self.window_resize_edges(ctx);
        self.sidebar(ctx, snap);
        self.player_bar(ctx, snap);
        if self.drawer_visible() {
            self.drawer(ctx, playing);
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG_CANVAS))
            .show(ctx, |ui| {
                self.top_bar(ui);
                if self.video.open {
                    egui::Frame::NONE
                        .inner_margin(egui::Margin { left: PAGE_PAD as i8, right: PAGE_PAD as i8, top: 8, bottom: 24 })
                        .show(ui, |ui| {
                            ui.set_min_size(ui.available_size());
                            self.video_surface(ui, false);
                        });
                    return;
                }
                let page = self.page.clone();
                let salt = format!("page_scroll_{page:?}");
                egui::ScrollArea::vertical()
                    .id_salt(salt)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .inner_margin(egui::Margin { left: PAGE_PAD as i8, right: PAGE_PAD as i8, top: 8, bottom: 40 })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                self.session_banner(ui);
                                self.error_banner(ui, snap);
                                match page {
                                    NavPage::Home => self.page_home(ui, playing),
                                    NavPage::Explore => self.page_explore(ui, playing),
                                    NavPage::Search => self.page_search(ui, playing),
                                    NavPage::Library => self.page_library(ui, playing),
                                    NavPage::Detail { title, browse_id } => {
                                        self.page_detail(ui, &title, &browse_id, playing)
                                    }
                                    NavPage::Settings => self.page_settings(ui),
                                }
                            });
                    });
            });

        self.toast(ctx, snap);
        self.signin_modal(ctx);
        self.window_controls(ctx);
    }
}
