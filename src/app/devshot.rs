//! Dev-only scripted screenshots, for checking the UI without driving the
//! window by hand. Inactive unless `YTM_SHOT_DIR` is set.
//!
//! `YTM_SHOT_SCRIPT` is a `;`-separated list of steps, e.g.
//! `wait:6;shot:home;search:daft punk;wait:4;shot:search;quit`
//! Steps: wait:<secs> · shot:<name> · home · explore · library · settings ·
//! search:<query> · open[:n] (nth album/playlist on the page, default first) · play (first
//! track on the page, muted) · drawer:queue|lyrics|close · signin · quit.
//! While active, config is never saved and audio is muted. Set
//! `YTM_SHOT_SIGNED_OUT=1` to ignore the saved sign-in (shareable images).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

pub struct DevShot {
    dir: PathBuf,
    steps: VecDeque<String>,
    next_at: Instant,
    pending: Option<String>,
}

impl DevShot {
    pub fn from_env() -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os("YTM_SHOT_DIR")?);
        let script = std::env::var("YTM_SHOT_SCRIPT").unwrap_or_else(|_| "wait:6;shot:home;quit".into());
        Some(Self {
            dir,
            steps: script.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            next_at: Instant::now(),
            pending: None,
        })
    }
}

fn first_track(page: &BrowsePage) -> Option<Track> {
    page.tracks.first().cloned().or_else(|| {
        page.shelves.iter().flat_map(|s| s.items.iter()).find_map(|i| match i {
            BrowseItem::Track(t) => Some(t.clone()),
            _ => None,
        })
    })
}

/// The `n`th album or playlist on the page (0-based).
fn nth_collection(page: &BrowsePage, n: usize) -> Option<(String, String)> {
    page.shelves
        .iter()
        .flat_map(|s| s.items.iter())
        .filter_map(|i| match i {
            BrowseItem::Album(a) => Some((a.title.clone(), a.browse_id.clone())),
            BrowseItem::Playlist(p) => Some((p.title.clone(), p.browse_id.clone())),
            _ => None,
        })
        .nth(n)
}

impl YtmApp {
    fn dev_current_page(&self) -> Option<BrowsePage> {
        match &self.page {
            NavPage::Home => self.home_page.clone(),
            NavPage::Explore => self.explore_page.clone(),
            NavPage::Search => self.search_results.clone(),
            NavPage::Library => match self.library_tab {
                LibraryTab::Liked => self.liked_page.clone(),
                LibraryTab::Playlists => self.playlists_page.clone(),
                LibraryTab::Albums => self.albums_page.clone(),
                LibraryTab::Artists => self.artists_page.clone(),
                LibraryTab::History => self.history_page.clone(),
            },
            NavPage::Detail { browse_id, .. } => self.detail_cache.get(browse_id).cloned(),
            NavPage::Settings => None,
        }
    }

    pub(super) fn dev_shot_tick(&mut self, ctx: &egui::Context) {
        let Some(mut ds) = self.dev_shot.take() else { return };

        let shots: Vec<_> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
                .collect()
        });
        for img in shots {
            if let Some(name) = ds.pending.take() {
                let buf: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
                let path = ds.dir.join(format!("{name}.png"));
                if let Err(e) = image::save_buffer(&path, &buf, img.size[0] as u32, img.size[1] as u32, image::ExtendedColorType::Rgba8) {
                    tracing::warn!("devshot: failed to save {path:?}: {e}");
                }
            }
        }

        if ds.pending.is_none() && Instant::now() >= ds.next_at {
            if let Some(step) = ds.steps.pop_front() {
                let (cmd, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
                ds.next_at = Instant::now() + Duration::from_millis(400);
                match cmd {
                    "wait" => ds.next_at = Instant::now() + Duration::from_secs_f32(arg.parse().unwrap_or(1.0)),
                    "shot" => {
                        ds.pending = Some(arg.to_string());
                        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                    }
                    "home" => self.navigate_to(NavPage::Home),
                    "explore" => self.navigate_to(NavPage::Explore),
                    "library" => self.navigate_to(NavPage::Library),
                    "albums" | "artists" => {
                        self.library_tab =
                            if cmd == "albums" { super::LibraryTab::Albums } else { super::LibraryTab::Artists };
                        self.navigate_to(NavPage::Library);
                        self.ensure_library_loaded();
                    }
                    "playlists" => {
                        self.library_tab = super::LibraryTab::Playlists;
                        self.navigate_to(NavPage::Library);
                        self.ensure_library_loaded();
                    }
                    "history" => {
                        self.library_tab = super::LibraryTab::History;
                        self.navigate_to(NavPage::Library);
                        self.ensure_library_loaded();
                    }
                    "settings" => self.navigate_to(NavPage::Settings),
                    "goto" => self.navigate_to(NavPage::Detail { title: String::new(), browse_id: arg.to_string() }),
                    "search" => {
                        self.search_input = arg.to_string();
                        self.run_search(arg);
                        self.navigate_to(NavPage::Search);
                    }
                    "open" => {
                        if let Some((title, browse_id)) = self.dev_current_page().as_ref().and_then(|p| nth_collection(p, arg.parse().unwrap_or(0))) {
                            self.navigate_to(NavPage::Detail { title, browse_id });
                        }
                    }
                    "play" => {
                        if let Some(t) = self.dev_current_page().as_ref().and_then(first_track) {
                            self.audio.set_volume(0.0, true, false, false);
                            self.play_track_now(t, true);
                        }
                    }
                    "playid" => {
                        let t = crate::ytm::types::Track {
                            video_id: arg.to_string(),
                            title: arg.to_string(),
                            artists: Vec::new(),
                            album: None,
                            duration_secs: None,
                            duration_text: None,
                            thumbnail_url: None,
                            playlist_id: None,
                            set_video_id: None,
                            like_status: crate::ytm::types::LikeStatus::Indifferent,
                            is_explicit: false,
                        };
                        self.audio.set_volume(0.0, true, false, false);
                        self.play_track_now(t, false);
                    }
                    "filter" => self.library_filter = arg.to_string(),
                    "video" => self.toggle_video(ctx),
                    "fullscreen" => {
                        let on = !self.video.fullscreen;
                        self.set_video_fullscreen(ctx, on);
                    }
                    "mix" => {
                        if let Some(t) = self.dev_current_page().as_ref().and_then(first_track) {
                            self.audio.set_volume(0.0, true, false, false);
                            self.start_mix(t);
                        }
                    }
                    "drawer" => match arg {
                        "lyrics" => {
                            self.drawer_open = true;
                            self.drawer_tab = RightDrawerTab::Lyrics;
                            self.fetch_lyrics_for_current();
                        }
                        "close" => self.drawer_open = false,
                        _ => {
                            self.drawer_open = true;
                            self.drawer_tab = RightDrawerTab::Queue;
                        }
                    },
                    "signin" => self.show_signin_modal = !self.show_signin_modal,
                    // A fake cookie of realistic length (layout testing only).
                    "fakecookie" => self.cookie_draft = "NAME=".to_string() + &"x".repeat(3000),
                    "size" => {
                        if let Some((w, h)) = arg.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))) {
                            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                        }
                    }
                    "quit" => {
                        self.quitting = true;
                        self.audio.stop();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    other => tracing::warn!("devshot: unknown step {other}"),
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        self.dev_shot = Some(ds);
    }
}
