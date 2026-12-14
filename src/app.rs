use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui;
use rand::seq::SliceRandom;
use tokio::runtime::Runtime;

use crate::audio::engine::{AudioEngine, AudioEvent, PlaybackStatus};
use crate::config::{AppConfig, AudioQuality, RepeatMode};
use crate::desktop::media_controls::{MediaKeyAction, MediaSession};
use crate::desktop::tray::{TrayAction, TrayManager};
use crate::ui::images::ImageCache;
use crate::ui::theme::apply_theme;
use crate::ytm::client::YtmClient;
use crate::ytm::parser::format_duration;
use crate::ytm::stream::StreamResolver;
const SESSION_REFRESH_EVERY: Duration = Duration::from_secs(6 * 3600);
const YTDLP_UPDATE_EVERY_SECS: u64 = 7 * 24 * 3600;
/// Open the next track this long before the current one ends.
const PRELOAD_BEFORE_END_SECS: f64 = 25.0;
/// Safety cap on liked-songs pages (~50 songs each).
const LIKED_MAX_PAGES: usize = 200;

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

mod chrome;
mod devshot;
mod view;

use crate::ytm::types::{
    AccountProfile, BrowseItem, BrowsePage, LikeStatus, LyricsData, PlaylistSummary, SearchFilter,
    Track,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum NavPage {
    Home,
    Explore,
    Search,
    Library,
    Detail { title: String, browse_id: String },
    Settings,
}

/// The music-video view and the mpv player behind it.
#[derive(Default)]
struct VideoState {
    player: Option<crate::video::VideoPlayer>,
    /// The video fills the main area (in place of the page).
    open: bool,
    fullscreen: bool,
    exit_fullscreen_pending: bool,
    /// Song whose video is loaded (or being looked up).
    loaded_for: Option<String>,
    segments: Vec<crate::ytm::types::VideoSegment>,
    texture: Option<egui::TextureHandle>,
    /// Shown instead of a picture ("Loading video…", "no music video").
    message: Option<String>,
    paused: Option<bool>,
    last_seek: Option<Instant>,
    last_sync: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibraryTab {
    Liked,
    Playlists,
    Albums,
    Artists,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightDrawerTab {
    Queue,
    Lyrics,
}

enum AppTaskMsg {
    HomeLoaded(Result<BrowsePage, String>),
    ExploreLoaded(Result<BrowsePage, String>),
    SearchLoaded {
        query: String,
        filter: SearchFilter,
        result: Result<BrowsePage, String>,
    },
    SuggestionsLoaded(String, Vec<String>),
    LibraryLoaded(LibraryTab, Result<BrowsePage, String>),
    /// A further page of liked songs, for load number `seq`.
    LikedMore { seq: u64, page: BrowsePage },
    /// A play was reported to YouTube Music history.
    PlayRecorded,
    /// Result of "Sign in with Google" (a cookie header, or why it stopped).
    BrowserSignIn(Result<String, String>),
    SessionRefreshed(Result<Option<crate::ytm::client::SessionStatus>, String>),
    YtDlpUpdated(Result<String, String>),
    DetailLoaded {
        browse_id: String,
        append: bool,
        result: Result<BrowsePage, String>,
    },
    NextUpLoaded {
        for_video_id: String,
        replace_upcoming: bool,
        tracks: Vec<Track>,
        lyrics_browse_id: Option<String>,
    },
    LyricsLoaded(String, Option<LyricsData>),
    AccountVerified(Result<AccountProfile, String>),
    /// The account's rating of a song, fetched when it starts playing.
    VideoResolved {
        for_video: String,
        result: Result<(String, Option<String>), String>,
    },
    TrackInfoLoaded {
        video_id: String,
        info: crate::ytm::types::TrackInfo,
        requested_at: Instant,
    },
    LikeUpdated {
        video_id: String,
        status: LikeStatus,
        error: Option<String>,
    },
    PlaylistCreated(Result<String, String>),
    AddedToPlaylist(Result<String, String>),
}

pub struct YtmApp {
    rt: Runtime,
    client: YtmClient,
    config: AppConfig,
    audio: AudioEngine,
    images: ImageCache,
    tray: Option<TrayManager>,
    media_session: Option<MediaSession>,

    tx: Sender<AppTaskMsg>,
    rx: Receiver<AppTaskMsg>,

    // Navigation & data state
    page: NavPage,
    nav_history: Vec<NavPage>,
    home_page: Option<BrowsePage>,
    explore_page: Option<BrowsePage>,
    loading_home: bool,
    loading_explore: bool,

    search_input: String,
    search_filter: SearchFilter,
    search_results: Option<BrowsePage>,
    search_suggestions: Vec<String>,
    loading_search: bool,
    last_suggestion_query: String,
    last_suggestion_at: Instant,

    library_tab: LibraryTab,
    liked_page: Option<BrowsePage>,
    playlists_page: Option<BrowsePage>,
    albums_page: Option<BrowsePage>,
    /// Bumped on every liked-songs load, so stale pages are dropped.
    liked_seq: u64,
    artists_page: Option<BrowsePage>,
    history_page: Option<BrowsePage>,
    /// Play generation last reported to YouTube Music history.
    recorded_generation: Option<u64>,
    loading_library: bool,

    detail_cache: HashMap<String, BrowsePage>,
    loading_detail: bool,

    // Playback & queue state
    queue: Vec<Track>,
    current_index: Option<usize>,
    play_generation: u64,
    /// Source of unique generation numbers (current track and preloads).
    generation_counter: u64,
    /// Next track queued in the engine for a gapless start: (generation, videoId).
    preloaded: Option<(u64, String)>,
    /// When the user last rated a song themselves (a fetched rating that was
    /// requested before this must not overwrite their click).
    last_user_rating: Option<(String, Instant)>,
    /// Music video each song links to (None: it has none), by song id.
    video_sources: HashMap<String, Option<crate::ytm::types::VideoSource>>,
    video: VideoState,
    /// Lyric line the lyrics view last scrolled to (follows the song).
    lyrics_follow_line: Option<usize>,
    seeking_value: Option<f64>,
    last_smtc_video_id: Option<String>,
    last_smtc_playing: Option<bool>,
    last_smtc_update: Instant,

    // Right drawer (Queue / Lyrics)
    drawer_open: bool,
    drawer_tab: RightDrawerTab,
    lyrics_browse_id: Option<String>,
    lyrics_for_video: Option<String>,
    lyrics_data: Option<LyricsData>,
    loading_lyrics: bool,

    // Modals & notifications
    show_signin_modal: bool,
    cookie_draft: String,
    auth_status_msg: Option<String>,
    verifying_auth: bool,
    /// YouTube no longer accepts the saved cookie: show the re-sign-in banner.
    session_expired: bool,
    /// Set while the Edge sign-in window is open; storing `true` closes it.
    browser_signin: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    last_session_refresh: Option<Instant>,
    ytdlp_check_started: bool,

    new_playlist_title: String,
    /// Filters the Playlists / Albums / Artists grid as you type.
    library_filter: String,

    // View-only state
    search_popup_hovered: bool,
    focus_search: bool,
    dismissed_error: Option<String>,
    /// Next track whose stream was prefetched (so it starts at full quality).
    prefetched_for: Option<String>,
    /// Pre-picked shuffle successor, so it can be prefetched too.
    shuffle_next: Option<usize>,
    dev_shot: Option<devshot::DevShot>,

    toast_message: Option<(String, Instant)>,
    window_visible: bool,
    quitting: bool,
}

impl YtmApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        chrome::round_window_corners(cc);

        let rt = Runtime::new().expect("Failed to create Tokio runtime");
        let mut config = AppConfig::load();
        // Screenshot runs can pretend to be signed out (for shareable images).
        if std::env::var_os("YTM_SHOT_DIR").is_some() && std::env::var_os("YTM_SHOT_SIGNED_OUT").is_some() {
            config.cookie_header = None;
            config.account_name = None;
            config.account_photo = None;
        }
        let client = YtmClient::new(config.cookie_header.as_deref())
            .expect("Failed to initialize YTM HTTP client");
        let resolver = StreamResolver::new(client.clone());
        let audio = AudioEngine::spawn(rt.handle().clone(), client.http().clone(), resolver);
        audio.set_volume(
            config.volume,
            config.muted,
            config.exponential_volume,
            config.loudness_normalization,
        );

        let images = ImageCache::new(client.http().clone(), rt.handle().clone());
        let tray = match TrayManager::new(cc.egui_ctx.clone()) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::warn!("Tray icon unavailable: {e}");
                None
            }
        };
        let media_session = MediaSession::attach(cc, cc.egui_ctx.clone());

        let (tx, rx) = unbounded();

        let mut app = Self {
            rt,
            client,
            config,
            audio,
            images,
            tray,
            media_session,
            tx,
            rx,
            page: NavPage::Home,
            nav_history: Vec::new(),
            home_page: None,
            explore_page: None,
            loading_home: false,
            loading_explore: false,
            search_input: String::new(),
            search_filter: SearchFilter::All,
            search_results: None,
            search_suggestions: Vec::new(),
            loading_search: false,
            last_suggestion_query: String::new(),
            last_suggestion_at: Instant::now(),
            library_tab: LibraryTab::Liked,
            liked_page: None,
            playlists_page: None,
            albums_page: None,
            liked_seq: 0,
            artists_page: None,
            history_page: None,
            recorded_generation: None,
            loading_library: false,
            detail_cache: HashMap::new(),
            loading_detail: false,
            queue: Vec::new(),
            current_index: None,
            play_generation: 0,
            generation_counter: 0,
            preloaded: None,
            last_user_rating: None,
            lyrics_follow_line: None,
            video_sources: HashMap::new(),
            video: VideoState::default(),
            seeking_value: None,
            last_smtc_video_id: None,
            last_smtc_playing: None,
            last_smtc_update: Instant::now(),
            drawer_open: false,
            drawer_tab: RightDrawerTab::Queue,
            lyrics_browse_id: None,
            lyrics_for_video: None,
            lyrics_data: None,
            loading_lyrics: false,
            show_signin_modal: false,
            cookie_draft: String::new(),
            auth_status_msg: None,
            verifying_auth: false,
            session_expired: false,
            browser_signin: None,
            last_session_refresh: None,
            ytdlp_check_started: false,
            new_playlist_title: String::new(),
            library_filter: String::new(),
            search_popup_hovered: false,
            focus_search: false,
            dismissed_error: None,
            prefetched_for: None,
            shuffle_next: None,
            dev_shot: devshot::DevShot::from_env(),
            toast_message: None,
            window_visible: true,
            quitting: false,
        };

        app.load_home();
        if app.client.is_authenticated() {
            app.verify_saved_account();
        }
        app
    }

    // ── Video ──────────────────────────────────────────────────────────

    /// The music video for the song playing now, if YouTube links one.
    fn current_video_source(&self) -> Option<crate::ytm::types::VideoSource> {
        let t = self.current_track()?;
        self.video_sources.get(&t.video_id).cloned().flatten()
    }

    /// Show or hide the video view (mpv is loaded the first time).
    fn toggle_video(&mut self, ctx: &egui::Context) {
        if self.video.open {
            self.close_video();
            return;
        }
        if self.video.player.is_none() {
            match crate::video::VideoPlayer::new(ctx.clone()) {
                Ok(p) => self.video.player = Some(p),
                Err(e) => {
                    tracing::warn!("Video unavailable: {e:#}");
                    self.set_toast(format!("Video unavailable: {e}"));
                    return;
                }
            }
        }
        self.video.open = true;
    }

    fn close_video(&mut self) {
        if !self.video.open {
            return;
        }
        self.video.open = false;
        if self.video.fullscreen {
            self.video.fullscreen = false;
            self.video.exit_fullscreen_pending = true;
        }
        self.unload_video();
    }

    fn unload_video(&mut self) {
        if let Some(p) = self.video.player.as_mut() {
            p.stop();
        }
        self.video.loaded_for = None;
        self.video.segments.clear();
        self.video.texture = None;
        self.video.message = None;
        self.video.paused = None;
    }

    fn set_video_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.video.fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn on_video_resolved(&mut self, for_video: String, result: Result<(String, Option<String>), String>) {
        if self.video.loaded_for.as_deref() != Some(for_video.as_str()) || !self.video.open {
            return;
        }
        match result {
            Ok((url, ua)) => {
                let snap = self.audio.snapshot();
                let start = crate::video::audio_to_video_secs(&self.video.segments, snap.position_secs);
                let paused = snap.status != PlaybackStatus::Playing;
                if let Some(p) = self.video.player.as_mut() {
                    p.load(url, ua, start, paused);
                }
                self.video.paused = Some(paused);
                self.video.last_seek = Some(Instant::now());
                self.video.message = None;
            }
            Err(e) => {
                tracing::warn!("Couldn't load the video: {e}");
                self.video.message = Some("Couldn't load the video".to_string());
            }
        }
    }

    /// Load the right video for the song playing and keep it in step with
    /// the audio, which stays the clock (the video only nudges its speed,
    /// or jumps when it is far off).
    fn maintain_video(&mut self, ctx: &egui::Context, snap: &AudioSnapshotCopy) {
        if self.video.exit_fullscreen_pending {
            self.video.exit_fullscreen_pending = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        if !self.video.open || self.video.player.is_none() {
            return;
        }
        let Some(track_id) = self.current_track().map(|t| t.video_id.clone()) else {
            if self.video.loaded_for.is_some() {
                self.unload_video();
            }
            return;
        };
        if self.video.loaded_for.as_deref() != Some(track_id.as_str()) {
            // Wait until the watch page said whether there is a video.
            let Some(source) = self.video_sources.get(&track_id).cloned() else { return };
            self.unload_video();
            self.video.loaded_for = Some(track_id.clone());
            match source {
                Some(src) => {
                    self.video.segments = src.segments.clone();
                    self.video.message = Some("Loading video…".to_string());
                    let client = self.client.clone();
                    let tx = self.tx.clone();
                    self.rt.spawn(async move {
                        let result = crate::ytm::stream::resolve_video_stream(&client, &src.video_id)
                            .await
                            .map_err(|e| format!("{e:#}"));
                        let _ = tx.send(AppTaskMsg::VideoResolved { for_video: track_id, result });
                    });
                }
                None => self.video.message = Some("This song has no music video".to_string()),
            }
            return;
        }

        let player = self.video.player.as_mut().unwrap();
        if let Some(img) = player.take_frame() {
            match self.video.texture.as_mut() {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.video.texture = Some(ctx.load_texture("video", img, egui::TextureOptions::LINEAR)),
            }
        }
        if let Some(err) = player.error() {
            if self.video.message.is_none() && self.video.texture.is_none() {
                self.video.message = Some(format!("Couldn't play the video ({err})"));
            }
        }
        let playing = snap.status == PlaybackStatus::Playing;
        if self.video.paused != Some(!playing) {
            player.set_paused(!playing);
            self.video.paused = Some(!playing);
        }
        let Some(vpos) = player.position() else { return };
        if self.video.last_seek.is_some_and(|t| t.elapsed() < Duration::from_millis(1200))
            || self.video.last_sync.is_some_and(|t| t.elapsed() < Duration::from_millis(150))
        {
            return;
        }
        self.video.last_sync = Some(Instant::now());
        let target = crate::video::audio_to_video_secs(&self.video.segments, snap.position_secs);
        let drift = vpos - target;
        if drift.abs() > 0.5 {
            player.seek(target);
            player.set_speed(1.0);
            self.video.last_seek = Some(Instant::now());
        } else if playing && drift.abs() > 0.04 {
            player.set_speed((1.0 - drift * 0.8).clamp(0.9, 1.1));
        } else {
            player.set_speed(1.0);
        }
        ctx.request_repaint_after(Duration::from_millis(150));
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_message = Some((msg.into(), Instant::now()));
    }

    fn save_config(&self) {
        if self.dev_shot.is_some() {
            return; // scripted screenshot runs must not touch the user's config
        }
        if let Err(e) = self.config.save() {
            tracing::warn!("Failed saving config: {e}");
        }
    }

    fn current_track(&self) -> Option<&Track> {
        self.current_index.and_then(|idx| self.queue.get(idx))
    }

    fn navigate_to(&mut self, target: NavPage) {
        self.close_video();
        if self.page != target {
            self.nav_history.push(self.page.clone());
            self.page = target.clone();
        }
        match target {
            NavPage::Home if self.home_page.is_none() && !self.loading_home => self.load_home(),
            NavPage::Explore if self.explore_page.is_none() && !self.loading_explore => {
                self.load_explore();
            }
            NavPage::Library => self.ensure_library_loaded(),
            NavPage::Detail { browse_id, .. } => {
                if !self.detail_cache.contains_key(&browse_id) {
                    self.load_detail(&browse_id, None);
                }
            }
            _ => {}
        }
    }

    fn navigate_back(&mut self) {
        if self.video.open {
            self.close_video();
            return;
        }
        if let Some(prev) = self.nav_history.pop() {
            self.page = prev;
        }
    }

    fn load_home(&mut self) {
        self.loading_home = true;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.fetch_home().await.map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::HomeLoaded(res));
        });
    }

    fn load_explore(&mut self) {
        self.loading_explore = true;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.fetch_explore().await.map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::ExploreLoaded(res));
        });
    }

    fn run_search(&mut self, query: &str) {
        let q = query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.search_input = q.clone();
        self.search_suggestions.clear();
        self.config.push_recent_search(&q);
        self.save_config();
        self.loading_search = true;
        let filter = self.search_filter;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.search(&q, filter).await.map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::SearchLoaded {
                query: q,
                filter,
                result: res,
            });
        });
    }

    fn maybe_fetch_suggestions(&mut self) {
        let q = self.search_input.trim().to_string();
        if q.len() < 2 {
            self.search_suggestions.clear();
            return;
        }
        if q == self.last_suggestion_query
            || self.last_suggestion_at.elapsed() < Duration::from_millis(260)
        {
            return;
        }
        self.last_suggestion_query = q.clone();
        self.last_suggestion_at = Instant::now();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            if let Ok(list) = client.search_suggestions(&q).await {
                let _ = tx.send(AppTaskMsg::SuggestionsLoaded(q, list));
            }
        });
    }

    fn ensure_library_loaded(&mut self) {
        let needs = match self.library_tab {
            LibraryTab::Liked => self.liked_page.is_none(),
            LibraryTab::Playlists => self.playlists_page.is_none(),
            LibraryTab::Albums => self.albums_page.is_none(),
            LibraryTab::Artists => self.artists_page.is_none(),
            LibraryTab::History => true,
        };
        if needs && !self.loading_library {
            self.load_library_tab(self.library_tab);
        }
    }

    fn load_library_tab(&mut self, tab: LibraryTab) {
        self.loading_library = true;
        let client = self.client.clone();
        let tx = self.tx.clone();
        if tab == LibraryTab::Liked {
            // Liked songs come ~50 at a time: show the first page, then keep
            // fetching the rest in the background.
            self.liked_seq += 1;
            let seq = self.liked_seq;
            self.rt.spawn(async move {
                let first = client.fetch_liked_songs().await.map_err(|e| e.to_string());
                let mut next = first.as_ref().ok().and_then(|p| p.continuation.clone());
                let _ = tx.send(AppTaskMsg::LibraryLoaded(tab, first));
                for _ in 0..LIKED_MAX_PAGES {
                    let Some(token) = next.take() else { break };
                    match client.browse_continuation(&token).await {
                        Ok(page) => {
                            next = page.continuation.clone();
                            if tx.send(AppTaskMsg::LikedMore { seq, page }).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            tracing::warn!("Liked songs: stopped paging: {e}");
                            break;
                        }
                    }
                }
            });
            return;
        }
        self.rt.spawn(async move {
            let res = match tab {
                LibraryTab::Liked => client.fetch_liked_songs().await,
                LibraryTab::Playlists => client.fetch_library_playlists().await,
                LibraryTab::Albums => client.fetch_library_albums().await,
                LibraryTab::Artists => client.fetch_library_artists().await,
                LibraryTab::History => client.fetch_history().await,
            }
            .map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::LibraryLoaded(tab, res));
        });
    }

    fn load_detail(&mut self, browse_id: &str, continuation: Option<String>) {
        self.loading_detail = true;
        let bid = browse_id.to_string();
        let append = continuation.is_some();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = match continuation {
                Some(tok) => client.browse_continuation(&tok).await,
                None => client.browse(&bid).await,
            }
            .map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::DetailLoaded {
                browse_id: bid,
                append,
                result: res,
            });
        });
    }

    /// Open Edge with the app's own profile for a normal Google sign-in, and
    /// pick up the YouTube cookies when it's done.
    pub(super) fn start_browser_signin(&mut self) {
        if self.browser_signin.is_some() {
            return;
        }
        let profile = match AppConfig::data_dir() {
            Ok(d) => d.join("signin-browser"),
            Err(e) => {
                self.auth_status_msg = Some(format!("Google sign-in unavailable: {e}"));
                return;
            }
        };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.browser_signin = Some(std::sync::Arc::clone(&cancel));
        self.auth_status_msg = Some("Sign in to Google in the Edge window that just opened…".into());
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("ytm-browser-signin".into())
            .spawn(move || {
                let res = crate::desktop::browser_signin::sign_in(&profile, cancel).map_err(|e| e.to_string());
                let _ = tx.send(AppTaskMsg::BrowserSignIn(res));
            })
            .ok();
    }

    pub(super) fn cancel_browser_signin(&mut self) {
        if let Some(c) = self.browser_signin.take() {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn verify_saved_account(&mut self) {
        self.verifying_auth = true;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.verify_account().await.map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::AccountVerified(res));
        });
    }

    fn play_track_now(&mut self, track: Track, fetch_radio: bool) {
        self.queue = vec![track.clone()];
        self.current_index = Some(0);
        self.start_current_track();

        if fetch_radio && self.config.autoplay_radio {
            self.fetch_up_next(&track.video_id, track.playlist_id.as_deref(), true);
        } else {
            self.fetch_up_next(&track.video_id, track.playlist_id.as_deref(), false);
        }
    }

    /// Play `track` followed by its YouTube Music mix (song radio), replacing
    /// the queue whatever list it was picked from.
    fn start_mix(&mut self, track: Track) {
        self.queue = vec![track.clone()];
        self.current_index = Some(0);
        self.start_current_track();
        let mix = format!("RDAMVM{}", track.video_id);
        self.fetch_up_next(&track.video_id, Some(&mix), true);
        self.set_toast(format!("Starting a mix from {}", track.title));
    }

    fn play_track_list(&mut self, mut tracks: Vec<Track>, start_index: usize, shuffle: bool) {
        if tracks.is_empty() {
            return;
        }
        let idx = if shuffle {
            let chosen = tracks.remove(start_index.min(tracks.len() - 1));
            let mut rng = rand::thread_rng();
            tracks.shuffle(&mut rng);
            tracks.insert(0, chosen);
            0
        } else {
            start_index.min(tracks.len() - 1)
        };
        self.queue = tracks;
        self.current_index = Some(idx);
        self.start_current_track();
        if let Some(cur) = self.current_track().cloned() {
            self.fetch_up_next(&cur.video_id, cur.playlist_id.as_deref(), false);
        }
    }

    fn enqueue_track(&mut self, track: Track, next: bool) {
        if self.queue.is_empty() {
            self.play_track_now(track, true);
            return;
        }
        if next {
            let insert_at = self.current_index.map(|i| i + 1).unwrap_or(self.queue.len());
            self.queue.insert(insert_at.min(self.queue.len()), track.clone());
            self.set_toast(format!("Playing next: {}", track.title));
        } else {
            self.queue.push(track.clone());
            self.set_toast(format!("Added to queue: {}", track.title));
        }
    }

    fn start_current_track(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        self.play_generation = self.next_generation();
        self.preloaded = None;
        self.on_track_changed(&track);

        self.audio.load_track(
            self.play_generation,
            track.video_id.clone(),
            self.config.audio_quality,
            self.config.sponsorblock_enabled,
            self.config.loudness_normalization,
            track.duration_secs,
        );
    }

    fn next_generation(&mut self) -> u64 {
        self.generation_counter = self.generation_counter.wrapping_add(1);
        self.generation_counter
    }

    /// Per-track UI state, shared by a normal start and a gapless hand-off.
    fn on_track_changed(&mut self, track: &Track) {
        self.seeking_value = None;
        self.lyrics_browse_id = None;
        self.lyrics_data = None;
        self.lyrics_follow_line = None;
        self.lyrics_for_video = Some(track.video_id.clone());
        if let Some(ref tray) = self.tray {
            tray.set_tooltip(&format!("{} — {}", track.title, track.artists_display()));
        }
        self.fetch_track_info(track.video_id.clone());
    }

    /// Ask YouTube about the song that just started: whether the account has
    /// liked it (fills the heart) and its artist/album links (for songs whose
    /// list didn't carry them, so the player bar can link to them).
    fn fetch_track_info(&self, video_id: String) {
        if self.dev_shot.is_some() && !self.client.is_authenticated() {
            return;
        }
        let client = self.client.clone();
        let tx = self.tx.clone();
        let requested_at = Instant::now();
        self.rt.spawn(async move {
            match client.fetch_track_info(&video_id).await {
                Ok(info) => {
                    let _ = tx.send(AppTaskMsg::TrackInfoLoaded { video_id, info, requested_at });
                }
                Err(e) => {
                    tracing::debug!("Track info unavailable: {e}");
                    let info = crate::ytm::types::TrackInfo::default();
                    let _ = tx.send(AppTaskMsg::TrackInfoLoaded { video_id, info, requested_at });
                }
            }
        });
    }

    /// The engine already moved on to the preloaded track: advance the queue
    /// to match, without reloading. False if the queue no longer leads there.
    fn adopt_preloaded(&mut self, generation: u64, video_id: &str) -> bool {
        let Some(cur) = self.current_index else { return false };
        let len = self.queue.len();
        let sequential = !(self.config.shuffle && len > 1);
        let idx = if !sequential {
            self.shuffle_next.take()
        } else if cur + 1 < len {
            Some(cur + 1)
        } else if self.config.repeat_mode == RepeatMode::All {
            Some(0)
        } else {
            None
        };
        let Some(idx) = idx.filter(|&i| self.queue.get(i).is_some_and(|t| t.video_id == video_id)) else {
            return false;
        };
        self.current_index = Some(idx);
        self.play_generation = generation;
        let track = self.queue[idx].clone();
        self.on_track_changed(&track);
        if sequential && idx > cur {
            self.fetch_up_next(&track.video_id, track.playlist_id.as_deref(), false);
        }
        true
    }

    fn fetch_up_next(&self, video_id: &str, playlist_id: Option<&str>, replace_upcoming: bool) {
        let vid = video_id.to_string();
        let pid = playlist_id.map(str::to_string);
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            if let Ok(next_res) = client.fetch_next_up(&vid, pid.as_deref()).await {
                let _ = tx.send(AppTaskMsg::NextUpLoaded {
                    for_video_id: vid,
                    replace_upcoming,
                    tracks: next_res.tracks,
                    lyrics_browse_id: next_res.lyrics_browse_id,
                });
            }
        });
    }

    fn fetch_lyrics_for_current(&mut self) {
        let Some(bid) = self.lyrics_browse_id.clone() else {
            return;
        };
        let Some(vid) = self.current_track().map(|t| t.video_id.clone()) else {
            return;
        };
        self.loading_lyrics = true;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.fetch_lyrics(&bid).await.ok().flatten();
            let _ = tx.send(AppTaskMsg::LyricsLoaded(vid, res));
        });
    }

    fn play_next(&mut self, from_track_end: bool) {
        if self.queue.is_empty() {
            return;
        }
        let cur = self.current_index.unwrap_or(0);
        if from_track_end && self.config.repeat_mode == RepeatMode::One {
            self.start_current_track();
            return;
        }

        if self.config.shuffle && self.queue.len() > 1 {
            let picked = self.shuffle_next.take().filter(|&i| i != cur && i < self.queue.len());
            let candidates: Vec<usize> = (0..self.queue.len()).filter(|&i| i != cur).collect();
            if let Some(next_idx) = picked.or_else(|| candidates.choose(&mut rand::thread_rng()).copied()) {
                self.current_index = Some(next_idx);
                self.start_current_track();
                return;
            }
        }

        if cur + 1 < self.queue.len() {
            self.current_index = Some(cur + 1);
            self.start_current_track();
            if let Some(t) = self.current_track().cloned() {
                self.fetch_up_next(&t.video_id, t.playlist_id.as_deref(), false);
            }
        } else if self.config.repeat_mode == RepeatMode::All {
            self.current_index = Some(0);
            self.start_current_track();
        } else if self.config.autoplay_radio {
            if let Some(t) = self.current_track().cloned() {
                self.fetch_up_next(&t.video_id, t.playlist_id.as_deref(), true);
                self.set_toast("Fetching radio tracks...");
            }
        }
    }

    fn play_previous(&mut self, pos_secs: f64) {
        if pos_secs > 4.0 {
            self.audio.seek(Duration::ZERO);
            return;
        }
        if let Some(cur) = self.current_index {
            if cur > 0 {
                self.current_index = Some(cur - 1);
                self.start_current_track();
            } else if self.config.repeat_mode == RepeatMode::All && !self.queue.is_empty() {
                self.current_index = Some(self.queue.len() - 1);
                self.start_current_track();
            } else {
                self.audio.seek(Duration::ZERO);
            }
        }
    }

    fn toggle_play_pause(&self, status: PlaybackStatus) {
        match status {
            PlaybackStatus::Playing => self.audio.pause(),
            PlaybackStatus::Paused => self.audio.play(),
            PlaybackStatus::Stopped => {
                if self.current_index.is_some() {
                    self.audio.play();
                }
            }
            PlaybackStatus::Loading => {}
        }
    }

    fn toggle_like(&mut self, video_id: String, target: LikeStatus) {
        if !self.client.is_authenticated() {
            self.show_signin_modal = true;
            return;
        }
        self.apply_like_locally(&video_id, target);
        self.last_user_rating = Some((video_id.clone(), Instant::now()));
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let err = client.set_like_status(&video_id, target).await.err().map(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::LikeUpdated {
                video_id,
                status: target,
                error: err,
            });
        });
    }

    fn apply_like_locally(&mut self, video_id: &str, status: LikeStatus) {
        for t in &mut self.queue {
            if t.video_id == video_id {
                t.like_status = status;
            }
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        self.images.poll_uploads(ctx);

        // Poll audio engine events
        for ev in self.audio.poll_events() {
            match ev {
                AudioEvent::TrackEnded(gen) if gen == self.play_generation => {
                    self.play_next(true);
                }
                AudioEvent::Advanced { from, to } if from == self.play_generation => {
                    let adopted = match self.preloaded.take() {
                        Some((g, vid)) if g == to => self.adopt_preloaded(to, &vid),
                        _ => false,
                    };
                    if !adopted {
                        // The queue changed under us: play what it says instead.
                        self.play_next(true);
                    }
                }
                AudioEvent::Error(gen, err) if gen == self.play_generation => {
                    self.set_toast(format!("Playback error: {err}"));
                }
                AudioEvent::StreamResolved(gen, stream) if gen == self.play_generation => {
                    tracing::info!(
                        "Resolved {} ({}) via {}",
                        stream.video_id,
                        stream.mime_type,
                        stream.resolver_name
                    );
                }
                AudioEvent::StreamResolved(_, _)
                | AudioEvent::TrackEnded(_)
                | AudioEvent::Advanced { .. }
                | AudioEvent::Error(_, _) => {}
            }
        }

        // Poll async API messages
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppTaskMsg::HomeLoaded(res) => {
                    self.loading_home = false;
                    match res {
                        Ok(p) => self.home_page = Some(p),
                        Err(e) => self.set_toast(format!("Home load error: {e}")),
                    }
                }
                AppTaskMsg::ExploreLoaded(res) => {
                    self.loading_explore = false;
                    match res {
                        Ok(p) => self.explore_page = Some(p),
                        Err(e) => self.set_toast(format!("Explore load error: {e}")),
                    }
                }
                AppTaskMsg::SearchLoaded {
                    query,
                    filter,
                    result,
                } => {
                    if query == self.search_input.trim() && filter == self.search_filter {
                        self.loading_search = false;
                        match result {
                            Ok(p) => self.search_results = Some(p),
                            Err(e) => self.set_toast(format!("Search error: {e}")),
                        }
                    }
                }
                AppTaskMsg::SuggestionsLoaded(q, list) => {
                    if self.search_input.trim() == q {
                        self.search_suggestions = list;
                    }
                }
                AppTaskMsg::BrowserSignIn(res) => {
                    self.browser_signin = None;
                    match res {
                        Ok(cookie) => {
                            if self.client.set_cookie_header(Some(&cookie)) {
                                self.config.cookie_header = self.client.auth_snapshot().map(|c| c.cookie_header);
                                self.save_config();
                                self.auth_status_msg = Some("Verifying account…".to_string());
                                self.verify_saved_account();
                            } else {
                                self.auth_status_msg = Some("Signed in, but YouTube's cookies were incomplete. Try again.".into());
                            }
                        }
                        Err(e) => self.auth_status_msg = Some(format!("Google sign-in didn't finish: {e}")),
                    }
                }
                AppTaskMsg::SessionRefreshed(res) => match res {
                    Ok(Some(status)) => {
                        if let Some(cookie) = status.updated_cookie {
                            tracing::info!("Session cookies refreshed by YouTube; saved");
                            self.config.cookie_header = Some(cookie);
                            self.save_config();
                        }
                        if !status.signed_in {
                            tracing::warn!("YouTube no longer treats the saved cookie as signed in");
                        }
                        self.session_expired = !status.signed_in;
                    }
                    Ok(None) => {}
                    // Network trouble isn't an expired session; try again later.
                    Err(e) => tracing::warn!("Session refresh failed: {e}"),
                },
                AppTaskMsg::YtDlpUpdated(res) => {
                    match res {
                        Ok(msg) => tracing::info!("yt-dlp update check: {msg}"),
                        Err(e) => tracing::warn!("yt-dlp update check failed: {e}"),
                    }
                    self.config.ytdlp_checked_at = Some(unix_now());
                    self.save_config();
                }
                AppTaskMsg::PlayRecorded => {
                    if self.page == NavPage::Library && self.library_tab == LibraryTab::History {
                        if !self.loading_library {
                            self.load_library_tab(LibraryTab::History);
                        }
                    } else {
                        self.history_page = None;
                    }
                }
                AppTaskMsg::LibraryLoaded(tab, res) => {
                    self.loading_library = false;
                    match res {
                        Ok(p) => match tab {
                            LibraryTab::Liked => self.liked_page = Some(p),
                            LibraryTab::Playlists => self.playlists_page = Some(p),
                            LibraryTab::Albums => self.albums_page = Some(p),
                            LibraryTab::Artists => self.artists_page = Some(p),
                            LibraryTab::History => self.history_page = Some(p),
                        },
                        Err(e) => self.set_toast(format!("Library error: {e}")),
                    }
                }
                AppTaskMsg::LikedMore { seq, page } => {
                    if seq == self.liked_seq {
                        if let Some(liked) = self.liked_page.as_mut() {
                            liked.tracks.extend(page.tracks);
                            liked.continuation = page.continuation;
                        }
                    }
                }
                AppTaskMsg::DetailLoaded {
                    browse_id,
                    append,
                    result,
                } => {
                    self.loading_detail = false;
                    match result {
                        Ok(new_page) => {
                            if append {
                                if let Some(existing) = self.detail_cache.get_mut(&browse_id) {
                                    existing.tracks.extend(new_page.tracks);
                                    existing.shelves.extend(new_page.shelves);
                                    existing.continuation = new_page.continuation;
                                }
                            } else {
                                self.detail_cache.insert(browse_id, new_page);
                            }
                        }
                        Err(e) => self.set_toast(format!("Load error: {e}")),
                    }
                }
                AppTaskMsg::NextUpLoaded {
                    for_video_id,
                    replace_upcoming,
                    tracks,
                    lyrics_browse_id,
                } => {
                    if self.current_track().map(|t| t.video_id.as_str()) == Some(&for_video_id) {
                        self.lyrics_browse_id = lyrics_browse_id;
                        if self.drawer_open && self.drawer_tab == RightDrawerTab::Lyrics {
                            self.fetch_lyrics_for_current();
                        }
                        if replace_upcoming && !tracks.is_empty() {
                            let cur_idx = self.current_index.unwrap_or(0);
                            let was_at_end = cur_idx + 1 >= self.queue.len();
                            self.queue.truncate(cur_idx + 1);
                            for t in tracks {
                                if t.video_id != for_video_id {
                                    self.queue.push(t);
                                }
                            }
                            if was_at_end
                                && self.audio.snapshot().status == PlaybackStatus::Stopped
                                && cur_idx + 1 < self.queue.len()
                            {
                                self.current_index = Some(cur_idx + 1);
                                self.start_current_track();
                            }
                        }
                    }
                }
                AppTaskMsg::LyricsLoaded(vid, data) => {
                    self.loading_lyrics = false;
                    if self.lyrics_for_video.as_deref() == Some(&vid) {
                        self.lyrics_data = data;
                    }
                }
                AppTaskMsg::AccountVerified(res) => {
                    self.verifying_auth = false;
                    match res {
                        Ok(prof) => {
                            let label = match prof.handle {
                                Some(h) => format!("{} ({h})", prof.name),
                                None => prof.name,
                            };
                            self.config.account_name = Some(label.clone());
                            self.config.account_photo = prof.photo_url;
                            self.session_expired = false;
                            self.save_config();
                            self.auth_status_msg = Some(format!("Signed in as {label}"));
                            if self.show_signin_modal {
                                self.show_signin_modal = false;
                                self.cookie_draft.clear();
                                self.set_toast(format!("Signed in as {label}"));
                                self.home_page = None;
                                self.liked_page = None;
                                self.playlists_page = None;
                                self.albums_page = None;
                                self.artists_page = None;
                                self.load_home();
                            }
                        }
                        Err(e) => {
                            if e.contains("rejected or expired") {
                                self.session_expired = true;
                            }
                            self.auth_status_msg = Some(format!("Auth check failed: {e}"));
                        }
                    }
                }
                AppTaskMsg::VideoResolved { for_video, result } => self.on_video_resolved(for_video, result),
                AppTaskMsg::TrackInfoLoaded { video_id, info, requested_at } => {
                    let user_rated_since = self
                        .last_user_rating
                        .as_ref()
                        .is_some_and(|(v, t)| *v == video_id && *t >= requested_at);
                    self.video_sources.insert(video_id.clone(), info.video.clone());
                    if let (Some(status), false) = (info.like, user_rated_since) {
                        self.apply_like_locally(&video_id, status);
                    }
                    for t in self.queue.iter_mut().filter(|t| t.video_id == video_id) {
                        if !info.artists.is_empty() && !t.artists.iter().any(|a| a.browse_id.is_some()) {
                            t.artists = info.artists.clone();
                        }
                        if info.album.is_some() && !t.album.as_ref().is_some_and(|a| a.browse_id.is_some()) {
                            t.album = info.album.clone();
                        }
                    }
                }
                AppTaskMsg::LikeUpdated {
                    video_id,
                    status,
                    error,
                } => {
                    if let Some(err) = error {
                        self.set_toast(format!("Failed updating rating: {err}"));
                    } else {
                        let word = match status {
                            LikeStatus::Like => "Liked",
                            LikeStatus::Dislike => "Disliked",
                            LikeStatus::Indifferent => "Removed rating",
                        };
                        self.apply_like_locally(&video_id, status);
                        self.set_toast(word);
                    }
                }
                AppTaskMsg::PlaylistCreated(res) => match res {
                    Ok(_) => {
                        self.new_playlist_title.clear();
                        self.set_toast("Playlist created");
                        self.playlists_page = None;
                        self.load_library_tab(LibraryTab::Playlists);
                    }
                    Err(e) => self.set_toast(format!("Create playlist failed: {e}")),
                },
                AppTaskMsg::AddedToPlaylist(res) => match res {
                    Ok(title) => self.set_toast(format!("Added to {title}")),
                    Err(e) => self.set_toast(format!("Add to playlist failed: {e}")),
                },
            }
        }

        // Poll system tray actions
        let snap = self.audio.snapshot();
        if let Some(ref tray) = self.tray {
            tray.set_playing_label(snap.status == PlaybackStatus::Playing);
            for act in tray.poll_actions() {
                match act {
                    TrayAction::ToggleWindow => {
                        self.window_visible = !self.window_visible;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(self.window_visible));
                        if self.window_visible {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        }
                    }
                    TrayAction::PlayPause => self.toggle_play_pause(snap.status),
                    TrayAction::Next => self.play_next(false),
                    TrayAction::Previous => self.play_previous(snap.position_secs),
                    TrayAction::Quit => {
                        self.quitting = true;
                        self.audio.stop();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        // Poll Windows SMTC media key events
        if let Some(ref media) = self.media_session {
            for act in media.poll_actions() {
                match act {
                    MediaKeyAction::Play => self.audio.play(),
                    MediaKeyAction::Pause => self.audio.pause(),
                    MediaKeyAction::Toggle => self.toggle_play_pause(snap.status),
                    MediaKeyAction::Next => self.play_next(false),
                    MediaKeyAction::Previous => self.play_previous(snap.position_secs),
                    MediaKeyAction::Stop => self.audio.stop(),
                    MediaKeyAction::SeekTo(d) => self.audio.seek(d),
                }
            }
        }

        // Sync SMTC metadata & playback state cleanly
        let current_track_clone = self.current_track().cloned();
        if let Some(ref mut media) = self.media_session {
            if let Some(ref t) = current_track_clone {
                if self.last_smtc_video_id.as_deref() != Some(&t.video_id) {
                    self.last_smtc_video_id = Some(t.video_id.clone());
                    media.update_metadata(
                        &t.title,
                        &t.artists_display(),
                        t.album.as_ref().map(|a| a.title.as_str()),
                        t.duration_secs,
                        t.thumbnail_url.as_deref(),
                    );
                }
            }
            let is_playing = snap.status == PlaybackStatus::Playing;
            let is_stopped = snap.status == PlaybackStatus::Stopped;
            if self.last_smtc_playing != Some(is_playing)
                || self.last_smtc_update.elapsed() > Duration::from_secs(2)
            {
                self.last_smtc_playing = Some(is_playing);
                self.last_smtc_update = Instant::now();
                media.update_playback(is_playing, is_stopped, snap.position_secs);
            }
        }
    }

    fn handle_window_lifecycle(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            if self.config.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.window_visible = false;
            } else {
                self.audio.stop();
            }
        }

        if self.config.minimize_to_tray && self.tray.is_some() {
            let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
            if minimized && self.window_visible {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.window_visible = false;
            }
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context, snap: &AudioSnapshotCopy) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let (space, right, left, ctrl, key_m, key_slash) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::ArrowLeft),
                i.modifiers.ctrl,
                i.key_pressed(egui::Key::M),
                i.key_pressed(egui::Key::Slash),
            )
        });
        if space {
            self.toggle_play_pause(snap.status);
        }
        if self.video.fullscreen && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.set_video_fullscreen(ctx, false);
        }
        if right {
            if ctrl {
                self.play_next(false);
            } else {
                self.audio
                    .seek(Duration::from_secs_f64((snap.position_secs + 5.0).max(0.0)));
            }
        }
        if left {
            if ctrl {
                self.play_previous(snap.position_secs);
            } else {
                self.audio
                    .seek(Duration::from_secs_f64((snap.position_secs - 5.0).max(0.0)));
            }
        }
        if key_m {
            self.config.muted = !self.config.muted;
            self.audio.set_volume(
                self.config.volume,
                self.config.muted,
                self.config.exponential_volume,
                self.config.loudness_normalization,
            );
            self.save_config();
        }
        if key_slash {
            self.focus_search = true;
        }
    }
}

pub(crate) struct AudioSnapshotCopy {
    status: PlaybackStatus,
    position_secs: f64,
    duration_secs: f64,
    buffered_fraction: f32,
    codec_label: Option<String>,
    last_error: Option<String>,
    skipped_segment_notice: Option<String>,
}

impl YtmApp {
    /// Every 6 hours (and at startup), refresh the signed-in session so the
    /// saved cookie keeps up with YouTube's rotations instead of going stale.
    fn maintain_session(&mut self) {
        if self.dev_shot.is_some() || !self.client.is_authenticated() {
            return;
        }
        if self.last_session_refresh.is_some_and(|t| t.elapsed() < SESSION_REFRESH_EVERY) {
            return;
        }
        self.last_session_refresh = Some(Instant::now());
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.refresh_session().await.map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::SessionRefreshed(res));
        });
    }

    /// Weekly `yt-dlp -U` in the background.
    fn maintain_yt_dlp(&mut self) {
        if self.dev_shot.is_some() || self.ytdlp_check_started {
            return;
        }
        self.ytdlp_check_started = true;
        let due = self.config.ytdlp_checked_at.is_none_or(|t| unix_now().saturating_sub(t) > YTDLP_UPDATE_EVERY_SECS);
        if !due {
            return;
        }
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = crate::ytm::stream::update_yt_dlp().await.map_err(|e| e.to_string());
            let _ = tx.send(AppTaskMsg::YtDlpUpdated(res));
        });
    }

    /// Once per play, a second in: add the track to the account's YouTube
    /// Music history (the web player does this as playback starts).
    fn record_play_if_due(&mut self, snap: &AudioSnapshotCopy) {
        if self.recorded_generation == Some(self.play_generation)
            || snap.status != PlaybackStatus::Playing
            || snap.position_secs < 1.0
            || self.dev_shot.is_some()
            || !self.client.is_authenticated()
        {
            return;
        }
        let Some(video_id) = self.current_track().map(|t| t.video_id.clone()) else {
            return;
        };
        self.recorded_generation = Some(self.play_generation);
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.record_play(&video_id).await {
                Ok(()) => {
                    tracing::info!("Recorded {video_id} in YouTube Music history");
                    // Give YouTube a moment before History is re-read.
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let _ = tx.send(AppTaskMsg::PlayRecorded);
                }
                Err(e) => tracing::warn!("Could not record {video_id} in history: {e}"),
            }
        });
    }

    /// Near the end of a track, have the engine open the next one and queue it
    /// behind the current one, so playback continues without a gap.
    fn preload_upcoming(&mut self, snap: &AudioSnapshotCopy) {
        let upcoming = self.upcoming_track().map(|t| t.video_id.clone());
        // The queue (or shuffle/repeat) no longer leads to the preloaded track.
        if self.preloaded.as_ref().is_some_and(|(_, v)| upcoming.as_ref() != Some(v)) {
            self.audio.cancel_preload();
            self.preloaded = None;
        }
        if self.preloaded.is_some() || snap.status != PlaybackStatus::Playing || snap.duration_secs <= 0.0 {
            return;
        }
        let remaining = snap.duration_secs - snap.position_secs;
        if snap.position_secs < 1.0 || remaining > PRELOAD_BEFORE_END_SECS {
            return;
        }
        let Some(video_id) = upcoming else { return };
        let generation = self.next_generation();
        tracing::info!("Preloading {video_id} for a gapless start");
        self.audio.preload_next(generation, video_id.clone(), self.config.audio_quality, self.config.sponsorblock_enabled);
        self.preloaded = Some((generation, video_id));
    }

    /// The track `play_next` will start when the current one ends, if known.
    fn upcoming_track(&mut self) -> Option<&Track> {
        let cur = self.current_index?;
        if self.config.repeat_mode == RepeatMode::One {
            return None;
        }
        let len = self.queue.len();
        let idx = if self.config.shuffle && len > 1 {
            if !self.shuffle_next.is_some_and(|i| i != cur && i < len) {
                let candidates: Vec<usize> = (0..len).filter(|&i| i != cur).collect();
                self.shuffle_next = candidates.choose(&mut rand::thread_rng()).copied();
            }
            self.shuffle_next?
        } else if cur + 1 < len {
            cur + 1
        } else if self.config.repeat_mode == RepeatMode::All {
            0
        } else {
            return None;
        };
        self.queue.get(idx)
    }

    /// A few seconds into a track, resolve the next one's stream in the
    /// background so it starts instantly at full quality.
    fn prefetch_upcoming(&mut self, snap: &AudioSnapshotCopy) {
        if snap.status != PlaybackStatus::Playing || snap.position_secs < 5.0 || self.dev_shot.is_some() {
            return;
        }
        let quality = self.config.audio_quality;
        let Some(next_id) = self.upcoming_track().map(|t| t.video_id.clone()) else {
            return;
        };
        if self.prefetched_for.as_deref() != Some(next_id.as_str()) {
            tracing::info!("Prefetching next track {next_id}");
            self.audio.prefetch(next_id.clone(), quality);
            self.prefetched_for = Some(next_id);
        }
    }
}

impl eframe::App for YtmApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Don't leave a sign-in browser window behind: the sign-in thread
        // checks this flag every ~1.5 s and closes the browser.
        if self.browser_signin.is_some() {
            self.cancel_browser_signin();
            std::thread::sleep(Duration::from_millis(2000));
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_window_lifecycle(ctx);
        self.poll_background(ctx);

        let raw_snap = self.audio.snapshot();
        let snap = AudioSnapshotCopy {
            status: raw_snap.status,
            position_secs: raw_snap.position_secs,
            duration_secs: raw_snap.duration_secs,
            buffered_fraction: raw_snap.buffered_fraction,
            codec_label: raw_snap.codec_label,
            last_error: raw_snap.last_error,
            skipped_segment_notice: raw_snap.skipped_segment_notice,
        };

        self.handle_keyboard_shortcuts(ctx, &snap);
        self.prefetch_upcoming(&snap);
        self.record_play_if_due(&snap);
        self.preload_upcoming(&snap);
        self.maintain_session();
        self.maintain_yt_dlp();
        self.maintain_video(ctx, &snap);

        if matches!(snap.status, PlaybackStatus::Playing | PlaybackStatus::Loading) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        self.render(ctx, &snap);
        self.dev_shot_tick(ctx);
    }
}
