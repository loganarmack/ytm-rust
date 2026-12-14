use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use serde_json::{Value, json};

use super::auth::{AuthCredentials, YTM_ORIGIN};
use super::parser::{
    parse_browse_response, parse_lyrics_response, parse_next_response, parse_search_suggestions,
    parse_watch_links, parse_watch_video,
};
use super::types::{
    AccountProfile, BrowsePage, LikeStatus, LyricsData, NextUpResult, SearchFilter, TrackInfo,
};

const YTM_BASE: &str = "https://music.youtube.com/youtubei/v1";
/// Android YouTube Music client version used to fetch time-synced lyrics.
const ANDROID_MUSIC_VERSION: &str = "7.27.52";
const WEB_REMIX_VERSION: &str = "1.20261208.11.00";
const WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// Result of [`YtmClient::refresh_session`].
#[derive(Debug, Clone)]
pub struct SessionStatus {
    /// YouTube still treats the cookie as a signed-in session.
    pub signed_in: bool,
    /// The cookie header with refreshed values, when anything changed.
    pub updated_cookie: Option<String>,
}

/// Apply `Set-Cookie` headers to a `Cookie:` header: replace or add each
/// cookie by name, and drop ones the server expires (deletes).
fn merge_set_cookies(cookie_header: &str, set_cookies: &[String]) -> String {
    let mut jar: Vec<(String, String)> = cookie_header
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    for sc in set_cookies {
        let mut parts = sc.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.trim().split_once('=')) else { continue };
        let deleted = value.is_empty()
            || parts.any(|a| {
                let a = a.trim().to_ascii_lowercase();
                a == "max-age=0" || a.starts_with("max-age=-") || is_past_expiry(&a)
            });
        let pos = jar.iter().position(|(n, _)| n == name);
        match (deleted, pos) {
            (true, Some(i)) => {
                jar.remove(i);
            }
            (true, None) => {}
            (false, Some(i)) => jar[i].1 = value.to_string(),
            (false, None) => jar.push((name.to_string(), value.to_string())),
        }
    }
    jar.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; ")
}

/// `expires=<date>` attribute in the past (YouTube deletes with dates years back).
fn is_past_expiry(attr: &str) -> bool {
    let Some(date) = attr.strip_prefix("expires=") else { return false };
    // Format: "sat, 16-mar-2024 06:04:38 gmt" — the year is enough here.
    let year = date.split(|c: char| c == '-' || c == ' ').find_map(|t| t.parse::<i32>().ok().filter(|y| *y > 1900));
    let now_year = 1970 + (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        / 31_556_952) as i32;
    year.is_some_and(|y| y < now_year)
}

/// Continuation pages fetched up front for Home.
const HOME_EXTRA_PAGES: usize = 3;

/// Keep the song grid ("Song mixes", formerly "Quick picks") right after
/// "Listen again": YouTube moves it around and sometimes only sends it in a
/// continuation page.
fn pin_song_mixes(page: &mut BrowsePage) {
    let shelves = &page.shelves;
    let idx = shelves
        .iter()
        .position(|s| s.title.eq_ignore_ascii_case("song mixes"))
        .or_else(|| shelves.iter().position(|s| s.title.eq_ignore_ascii_case("quick picks")));
    let Some(idx) = idx else { return };
    let shelf = page.shelves.remove(idx);
    let at = page
        .shelves
        .iter()
        .position(|s| s.title.eq_ignore_ascii_case("listen again"))
        .map_or(0, |i| i + 1);
    page.shelves.insert(at, shelf);
}

#[derive(Clone)]
pub struct YtmClient {
    http: reqwest::Client,
    auth: Arc<RwLock<Option<AuthCredentials>>>,
    visitor_data: Arc<RwLock<Option<String>>>,
}

impl YtmClient {
    pub fn new(cookie_header: Option<&str>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .user_agent(WEB_USER_AGENT)
            .build()
            .context("Failed to create HTTP client")?;

        let auth = cookie_header.and_then(AuthCredentials::from_raw_input);

        Ok(Self {
            http,
            auth: Arc::new(RwLock::new(auth)),
            visitor_data: Arc::new(RwLock::new(None)),
        })
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn is_authenticated(&self) -> bool {
        self.auth.read().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn set_cookie_header(&self, raw: Option<&str>) -> bool {
        let creds = raw.and_then(AuthCredentials::from_raw_input);
        let ok = creds.is_some();
        if let Ok(mut guard) = self.auth.write() {
            *guard = creds;
        }
        ok
    }

    /// Keep the signed-in session alive the way a browser tab does: load the
    /// YouTube Music page with our cookie, fold any refreshed cookies YouTube
    /// sends back (`SIDCC` & co.) into it, and report whether the page still
    /// considers us signed in. Returns `None` when not signed in at all.
    pub async fn refresh_session(&self) -> Result<Option<SessionStatus>> {
        let Some(creds) = self.auth_snapshot() else { return Ok(None) };
        let resp = self
            .http
            .get(format!("{YTM_ORIGIN}/"))
            .header(COOKIE, creds.cookie_header.as_str())
            .send()
            .await
            .context("session refresh request failed")?;
        let set_cookies: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect();
        let html = resp.text().await.unwrap_or_default();
        let signed_in = html.contains("\"LOGGED_IN\":true");
        let merged = merge_set_cookies(&creds.cookie_header, &set_cookies);
        let updated = (merged != creds.cookie_header).then_some(merged);
        if let Some(new) = &updated {
            self.set_cookie_header(Some(new));
        }
        Ok(Some(SessionStatus { signed_in, updated_cookie: updated }))
    }

    pub fn auth_snapshot(&self) -> Option<AuthCredentials> {
        self.auth.read().ok().and_then(|g| g.clone())
    }

    /// Returns a visitorData token, fetching an anonymous one from
    /// `music.youtube.com/sw.js_data` if none has been seen yet. Player
    /// requests without one are flagged as bots ("Sign in to confirm...").
    pub async fn ensure_visitor_data(&self) -> Option<String> {
        if let Some(v) = self.visitor_data.read().ok().and_then(|g| g.clone()) {
            return Some(v);
        }
        let text = self
            .http
            .get(format!("{YTM_ORIGIN}/sw.js_data"))
            .header(USER_AGENT, WEB_USER_AGENT)
            .send()
            .await
            .ok()?
            .text()
            .await
            .ok()?;
        let json: Value = serde_json::from_str(text.trim_start_matches(")]}'")).ok()?;
        let vd = json
            .pointer("/0/2/0/0/13")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?
            .to_string();
        if let Ok(mut guard) = self.visitor_data.write() {
            guard.get_or_insert_with(|| vd.clone());
        }
        Some(vd)
    }

    fn web_remix_context(&self) -> Value {
        let visitor = self.visitor_data.read().ok().and_then(|g| g.clone());
        let mut client_obj = json!({
            "clientName": "WEB_REMIX",
            "clientVersion": WEB_REMIX_VERSION,
            "hl": "en",
            "gl": "US",
        });
        if let Some(v) = visitor {
            client_obj["visitorData"] = Value::String(v);
        }
        json!({
            "client": client_obj,
            "user": { "lockedSafetyMode": false }
        })
    }

    async fn post_ytm(&self, endpoint: &str, mut body: Value) -> Result<Value> {
        if let Some(obj) = body.as_object_mut() {
            obj.entry("context")
                .or_insert_with(|| self.web_remix_context());
        }

        let url = format!("{YTM_BASE}/{endpoint}?prettyPrint=false");
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ORIGIN, HeaderValue::from_static(YTM_ORIGIN));
        headers.insert(REFERER, HeaderValue::from_static("https://music.youtube.com/"));
        headers.insert(USER_AGENT, HeaderValue::from_static(WEB_USER_AGENT));
        headers.insert("X-Origin", HeaderValue::from_static(YTM_ORIGIN));
        headers.insert("X-Goog-AuthUser", HeaderValue::from_static("0"));

        if let Some(v) = self.visitor_data.read().ok().and_then(|g| g.clone()) {
            if let Ok(hv) = HeaderValue::from_str(&v) {
                headers.insert("X-Goog-Visitor-Id", hv);
            }
        }

        if let Some(creds) = self.auth_snapshot() {
            if let Ok(hv) = HeaderValue::from_str(&creds.cookie_header) {
                headers.insert(COOKIE, hv);
            }
            let auth_hdr = creds.sapisid_hash_header();
            if let Ok(hv) = HeaderValue::from_str(&auth_hdr) {
                headers.insert(AUTHORIZATION, hv);
            }
        }

        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("InnerTube request failed: {endpoint}"))?;

        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!(
                "YouTube Music API {endpoint} returned HTTP {status}: {}",
                &text[..text.len().min(300)]
            ));
        }

        let json: Value = serde_json::from_str(&text)
            .with_context(|| format!("Invalid JSON from {endpoint}"))?;

        if let Some(vd) = json
            .pointer("/responseContext/visitorData")
            .and_then(Value::as_str)
        {
            if let Ok(mut guard) = self.visitor_data.write() {
                if guard.is_none() {
                    *guard = Some(vd.to_string());
                }
            }
        }

        Ok(json)
    }

    pub async fn fetch_home(&self) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "browseId": "FEmusic_home" }))
            .await?;
        let mut page = parse_browse_response(&json);
        // The first response holds only ~3 shelves; YouTube Music's web app
        // pulls a few more pages straight away, and the song grid often
        // lives in one of them.
        let mut cont = page.continuation.take();
        for _ in 0..HOME_EXTRA_PAGES {
            let Some(token) = cont.take() else { break };
            match self.browse_continuation(&token).await {
                Ok(more) => {
                    page.shelves.extend(more.shelves);
                    cont = more.continuation;
                }
                Err(e) => {
                    tracing::warn!("Home continuation failed: {e}");
                    break;
                }
            }
        }
        page.continuation = cont;
        pin_song_mixes(&mut page);
        Ok(page)
    }

    pub async fn fetch_explore(&self) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "browseId": "FEmusic_explore" }))
            .await?;
        Ok(parse_browse_response(&json))
    }

    pub async fn fetch_liked_songs(&self) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "browseId": "FEmusic_liked_videos" }))
            .await?;
        Ok(parse_browse_response(&json))
    }

    /// Albums saved to the library.
    pub async fn fetch_library_albums(&self) -> Result<BrowsePage> {
        let json = self.post_ytm("browse", json!({ "browseId": "FEmusic_liked_albums" })).await?;
        Ok(parse_browse_response(&json))
    }

    /// Artists the account follows (subscriptions).
    pub async fn fetch_library_artists(&self) -> Result<BrowsePage> {
        let json = self.post_ytm("browse", json!({ "browseId": "FEmusic_library_corpus_artists" })).await?;
        Ok(parse_browse_response(&json))
    }

    pub async fn fetch_library_playlists(&self) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "browseId": "FEmusic_liked_playlists" }))
            .await?;
        Ok(parse_browse_response(&json))
    }

    /// Add a play to the account's YouTube Music history, the way the web
    /// player does: the signed-in player response carries a playback-tracking
    /// URL, and requesting it (with a fresh client playback nonce) records the
    /// play. Our audio comes from other clients, so without this nothing we
    /// play would show up in History.
    pub async fn record_play(&self, video_id: &str) -> Result<()> {
        let creds = self.auth_snapshot().ok_or_else(|| anyhow!("not signed in"))?;
        let player = self.post_ytm("player", json!({ "videoId": video_id })).await?;
        let base = player
            .pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("no playback tracking URL for {video_id}"))?;
        const CPN_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let cpn: String = {
            use rand::Rng;
            let mut rng = rand::thread_rng();
            (0..16).map(|_| CPN_CHARS[rng.gen_range(0..CPN_CHARS.len())] as char).collect()
        };
        let resp = self
            .http
            .get(base)
            .query(&[("ver", "2"), ("c", "WEB_REMIX"), ("cpn", cpn.as_str())])
            .header(COOKIE, creds.cookie_header.as_str())
            .header(AUTHORIZATION, creds.sapisid_hash_header())
            .header(ORIGIN, YTM_ORIGIN)
            .header(REFERER, "https://music.youtube.com/")
            .header("X-Goog-AuthUser", "0")
            .send()
            .await
            .context("playback tracking request failed")?;
        if !resp.status().is_success() {
            return Err(anyhow!("playback tracking returned HTTP {}", resp.status()));
        }
        Ok(())
    }

    pub async fn fetch_history(&self) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "browseId": "FEmusic_history" }))
            .await?;
        Ok(parse_browse_response(&json))
    }

    pub async fn browse(&self, browse_id: &str) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "browseId": browse_id }))
            .await?;
        Ok(parse_browse_response(&json))
    }

    pub async fn browse_continuation(&self, continuation: &str) -> Result<BrowsePage> {
        let json = self
            .post_ytm("browse", json!({ "continuation": continuation }))
            .await?;
        Ok(parse_browse_response(&json))
    }

    pub async fn search(&self, query: &str, filter: SearchFilter) -> Result<BrowsePage> {
        let mut body = json!({ "query": query });
        if let Some(params) = filter.ytm_params() {
            body["params"] = Value::String(params.to_string());
        }
        let json = self.post_ytm("search", body).await?;
        Ok(parse_browse_response(&json))
    }

    pub async fn search_suggestions(&self, input: &str) -> Result<Vec<String>> {
        let json = self
            .post_ytm("music/get_search_suggestions", json!({ "input": input }))
            .await?;
        Ok(parse_search_suggestions(&json))
    }

    pub async fn fetch_next_up(
        &self,
        video_id: &str,
        playlist_id: Option<&str>,
    ) -> Result<NextUpResult> {
        let mut body = json!({
            "videoId": video_id,
            "isAudioOnly": true,
            "enablePersistentPlaylistPanel": true,
            "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"
        });
        if let Some(pid) = playlist_id {
            body["playlistId"] = Value::String(pid.to_string());
        } else {
            body["playlistId"] = Value::String(format!("RDAMVM{video_id}"));
        }
        let json = self.post_ytm("next", body).await?;
        Ok(parse_next_response(&json))
    }

    pub async fn fetch_lyrics(&self, lyrics_browse_id: &str) -> Result<Option<LyricsData>> {
        // Time-synced lyrics are only served to the Android app; ask as it
        // first (anonymously), then fall back to the web's plain text.
        match self.fetch_timed_lyrics(lyrics_browse_id).await {
            Ok(Some(l)) => return Ok(Some(l)),
            Ok(None) => {}
            Err(e) => tracing::debug!("Timed lyrics unavailable: {e}"),
        }
        let json = self
            .post_ytm("browse", json!({ "browseId": lyrics_browse_id }))
            .await?;
        Ok(parse_lyrics_response(&json))
    }

    async fn fetch_timed_lyrics(&self, lyrics_browse_id: &str) -> Result<Option<LyricsData>> {
        let body = json!({
            "browseId": lyrics_browse_id,
            "context": { "client": {
                "clientName": "ANDROID_MUSIC",
                "clientVersion": ANDROID_MUSIC_VERSION,
                "androidSdkVersion": 34,
                "hl": "en",
            }},
        });
        let resp = self
            .http
            .post(format!("{YTM_BASE}/browse?prettyPrint=false"))
            .header(CONTENT_TYPE, "application/json")
            .header(ORIGIN, YTM_ORIGIN)
            .header(USER_AGENT, WEB_USER_AGENT)
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("HTTP {}", resp.status()));
        }
        let json: Value = resp.json().await?;
        Ok(parse_lyrics_response(&json).filter(|l| l.times_ms.is_some()))
    }

    /// The signed-in account's rating of one song. Queue, search and list
    /// responses don't carry it; the watch ("next") response does, in the
    /// player overlay's like button.
    pub async fn fetch_track_info(&self, video_id: &str) -> Result<TrackInfo> {
        let json = self.post_ytm("next", json!({ "videoId": video_id, "isAudioOnly": true })).await?;
        let like = self
            .is_authenticated()
            .then(|| {
                json.pointer("/playerOverlays/playerOverlayRenderer/actions")
                    .and_then(Value::as_array)?
                    .iter()
                    .find_map(|a| a.pointer("/likeButtonRenderer/likeStatus").and_then(Value::as_str))
            })
            .flatten()
            .map(|s| match s {
                "LIKE" => LikeStatus::Like,
                "DISLIKE" => LikeStatus::Dislike,
                _ => LikeStatus::Indifferent,
            });
        let (artists, album) = parse_watch_links(&json, video_id);
        let video = parse_watch_video(&json, video_id);
        Ok(TrackInfo { like, artists, album, video })
    }

    pub async fn set_like_status(&self, video_id: &str, status: LikeStatus) -> Result<()> {
        if !self.is_authenticated() {
            return Err(anyhow!("Sign in with your YouTube Music cookie to rate songs"));
        }
        let endpoint = match status {
            LikeStatus::Like => "like/like",
            LikeStatus::Dislike => "like/dislike",
            LikeStatus::Indifferent => "like/removelike",
        };
        self.post_ytm(endpoint, json!({ "target": { "videoId": video_id } }))
            .await?;
        Ok(())
    }

    pub async fn create_playlist(&self, title: &str, description: &str) -> Result<String> {
        if !self.is_authenticated() {
            return Err(anyhow!("Sign in first to create playlists"));
        }
        let json = self
            .post_ytm(
                "playlist/create",
                json!({
                    "title": title,
                    "description": description,
                    "privacyStatus": "PRIVATE"
                }),
            )
            .await?;
        json.get("playlistId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("Playlist created but no playlistId returned"))
    }

    pub async fn add_to_playlist(&self, playlist_id: &str, video_id: &str) -> Result<()> {
        if !self.is_authenticated() {
            return Err(anyhow!("Sign in first to edit playlists"));
        }
        let clean_id = playlist_id.trim_start_matches("VL");
        self.post_ytm(
            "browse/edit_playlist",
            json!({
                "playlistId": clean_id,
                "actions": [{
                    "action": "ACTION_ADD_VIDEO",
                    "addedVideoId": video_id
                }]
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn verify_account(&self) -> Result<AccountProfile> {
        if !self.is_authenticated() {
            return Err(anyhow!("No valid SAPISID cookie found"));
        }
        let json = self.post_ytm("account/account_menu", json!({})).await?;
        let header = json.pointer(
            "/actions/0/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer",
        );
        let name = header
            .and_then(|h| h.pointer("/accountName/runs/0/text"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("Cookie rejected or expired (no active account returned)"))?
            .to_string();
        let handle = header
            .and_then(|h| h.pointer("/channelHandle/runs/0/text"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let photo_url = header
            .and_then(|h| h.pointer("/accountPhoto/thumbnails"))
            .and_then(Value::as_array)
            .and_then(|t| t.last())
            .and_then(|t| t.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(AccountProfile { name, handle, photo_url })
    }
}

#[cfg(test)]
mod record_play_live {
    use super::*;

    #[test]
    #[ignore = "writes to the signed-in account's YouTube Music history"]
    fn live_record_play_reaches_history_top() {
        let cfg = crate::config::AppConfig::load();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let client = YtmClient::new(cfg.cookie_header.as_deref()).unwrap();
            // Only runs when asked: it adds a real entry to the account's history.
            let Ok(vid) = std::env::var("YTM_RECORD_VID") else {
                println!("skipped: set YTM_RECORD_VID=<videoId> to run");
                return;
            };
            client.record_play(&vid).await.expect("record_play");
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let page = client.fetch_history().await.expect("history");
            for t in page.tracks.iter().take(3) {
                println!("TOP {} | {} [{}]", t.title, t.artists_display(), t.video_id);
            }
            assert_eq!(page.tracks.first().map(|t| t.video_id.as_str()), Some(vid.as_str()));
        });
    }
}

#[cfg(test)]
mod cookie_merge_tests {
    use super::merge_set_cookies;

    #[test]
    fn merges_refreshes_adds_and_deletes() {
        let jar = "SID=a; SIDCC=old; YEC=x";
        let out = merge_set_cookies(
            jar,
            &[
                "SIDCC=new; expires=Sat, 11-Dec-2099 06:04:38 GMT; path=/".into(),
                "NEW=1; Max-Age=3600".into(),
                "YEC=gone; Expires=Sat, 16-Mar-2001 06:04:38 GMT".into(),
            ],
        );
        assert_eq!(out, "SID=a; SIDCC=new; NEW=1");
    }
}
