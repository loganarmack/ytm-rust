use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::config::AudioQuality;

use super::client::YtmClient;
use super::types::PlaybackStream;

const YOUTUBE_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";

#[derive(Clone)]
struct CachedStream {
    stream: PlaybackStream,
    expires_at: Instant,
}

/// Premium tier: signed-in YouTube Music Premium accounts can get 256 kbps
/// Opus (itag 774) through yt-dlp's authenticated web client, versus ~140
/// kbps Opus for everyone else. Whether this account has it is learned from
/// the first attempt.
const PREMIUM_UNKNOWN: u8 = 0;
const PREMIUM_YES: u8 = 1;
const PREMIUM_NO: u8 = 2;
/// Anything above this is the Premium tier (standard Opus tops out ~160).
const PREMIUM_MIN_KBPS: u64 = 200;

type PremiumCell = Arc<tokio::sync::OnceCell<Option<PlaybackStream>>>;

#[derive(Clone)]
pub struct StreamResolver {
    client: YtmClient,
    cache: Arc<Mutex<HashMap<String, CachedStream>>>,
    premium_state: Arc<AtomicU8>,
    /// One shared in-flight/finished Premium resolve per video (dedupes
    /// prefetch vs. playback), with its expiry.
    premium: Arc<Mutex<HashMap<String, (PremiumCell, Instant)>>>,
}

static YT_DLP_RUN: AtomicU64 = AtomicU64::new(0);

/// InnerTube clients that return plain (non-ciphered) googlevideo URLs.
///
/// As of late 2026 googlevideo serves only the first ~1 MiB of a format to
/// most of these clients unless the request carries a PO token. VISIONOS is
/// currently exempt, so it goes first; the others are kept as fallbacks, and
/// every candidate URL is checked by fetching the end of the file before use.
#[derive(Debug, Clone, Copy)]
enum PlayerClient {
    VisionOs,
    AndroidVr,
    Ios,
}

struct ClientSpec {
    name: &'static str,
    id: &'static str,
    version: &'static str,
    user_agent: &'static str,
    extra: fn() -> Value,
}

impl PlayerClient {
    const ALL: [PlayerClient; 3] = [Self::VisionOs, Self::AndroidVr, Self::Ios];

    fn spec(self) -> ClientSpec {
        match self {
            Self::VisionOs => ClientSpec {
                name: "VISIONOS",
                id: "101",
                version: "0.1",
                user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
                extra: || json!({
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice14,1",
                    "osName": "visionOS",
                    "osVersion": "1.3.21O771"
                }),
            },
            Self::AndroidVr => ClientSpec {
                name: "ANDROID_VR",
                id: "28",
                version: "1.65.10",
                user_agent: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
                extra: || json!({
                    "deviceMake": "Oculus",
                    "deviceModel": "Quest 3",
                    "osName": "Android",
                    "osVersion": "12L",
                    "androidSdkVersion": 32
                }),
            },
            Self::Ios => ClientSpec {
                name: "IOS",
                id: "5",
                version: "20.10.4",
                user_agent: "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
                extra: || json!({
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82"
                }),
            },
        }
    }
}

#[derive(Debug, Clone)]
struct CandidateFormat {
    url: String,
    mime_type: String,
    bitrate: u64,
    content_length: Option<u64>,
    duration_secs: Option<u64>,
}

impl StreamResolver {
    pub fn new(client: YtmClient) -> Self {
        Self {
            client,
            cache: Arc::new(Mutex::new(HashMap::new())),
            premium_state: Arc::new(AtomicU8::new(PREMIUM_UNKNOWN)),
            premium: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn invalidate(&self, video_id: &str) {
        if let Ok(mut guard) = self.cache.lock() {
            let prefix = format!("{video_id}:");
            guard.retain(|k, _| !k.starts_with(&prefix));
        }
        if let Ok(mut guard) = self.premium.lock() {
            guard.remove(video_id);
        }
    }

    /// Whether a Premium (256 kbps) stream is worth trying for this quality.
    pub fn premium_eligible(&self, quality: AudioQuality) -> bool {
        quality == AudioQuality::High
            && self.client.auth_snapshot().is_some()
            && self.premium_state.load(Ordering::Relaxed) != PREMIUM_NO
    }

    /// The Premium stream if it has already been resolved (e.g. prefetched).
    pub fn premium_ready(&self, video_id: &str) -> Option<PlaybackStream> {
        let guard = self.premium.lock().ok()?;
        let (cell, expires) = guard.get(video_id)?;
        if Instant::now() >= *expires {
            return None;
        }
        cell.get().cloned().flatten()
    }

    /// Resolve the 256 kbps Premium stream via yt-dlp (~5 s). None when the
    /// account has no Premium tier or the track isn't available that way.
    /// Concurrent callers for the same video share one yt-dlp run.
    pub async fn resolve_premium(&self, video_id: &str, quality: AudioQuality) -> Option<PlaybackStream> {
        if !self.premium_eligible(quality) {
            return None;
        }
        let cell = {
            let mut guard = self.premium.lock().ok()?;
            let now = Instant::now();
            guard.retain(|_, (_, exp)| now < *exp);
            if guard.len() > 64 {
                guard.clear();
            }
            guard
                .entry(video_id.to_string())
                .or_insert_with(|| (Arc::default(), now + Duration::from_secs(3 * 3600)))
                .0
                .clone()
        };
        let result = cell
            .get_or_init(|| async {
                let (dlp, fast) = tokio::join!(
                    self.run_yt_dlp(video_id, &["--extractor-args", "youtube:player_client=web_music"]),
                    self.resolve(video_id, quality),
                );
                let mut stream = match dlp {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!("Premium resolve failed for {video_id}: {e}");
                        return None;
                    }
                };
                if stream.bitrate / 1000 < PREMIUM_MIN_KBPS {
                    tracing::info!(
                        "No Premium audio tier for this account ({} kbps); using standard streams",
                        stream.bitrate / 1000
                    );
                    self.premium_state.store(PREMIUM_NO, Ordering::Relaxed);
                    return None;
                }
                self.premium_state.store(PREMIUM_YES, Ordering::Relaxed);
                // yt-dlp doesn't report loudness; borrow it from the player response.
                stream.loudness_db = fast.ok().and_then(|f| f.loudness_db);
                stream.resolver_name = "Premium".to_string();
                tracing::info!("Resolved {video_id} Premium stream ({} kbps)", stream.bitrate / 1000);
                Some(stream)
            })
            .await
            .clone();
        if result.is_none() {
            // Let a later attempt retry (a NO verdict above stops retries).
            if let Ok(mut guard) = self.premium.lock() {
                guard.remove(video_id);
            }
        }
        result
    }

    pub async fn resolve(&self, video_id: &str, quality: AudioQuality) -> Result<PlaybackStream> {
        let cache_key = format!("{video_id}:{quality:?}");
        if let Ok(guard) = self.cache.lock() {
            if let Some(cached) = guard.get(&cache_key) {
                if Instant::now() < cached.expires_at {
                    return Ok(cached.stream.clone());
                }
            }
        }

        let mut errors = Vec::new();
        let visitor_data = self.client.ensure_visitor_data().await;
        if visitor_data.is_none() {
            errors.push("visitorData: could not obtain token".to_string());
        }

        // 1. InnerTube player clients that yield plain audio URLs
        for kind in PlayerClient::ALL {
            let name = kind.spec().name;
            let resp = match self.fetch_player(kind, video_id, visitor_data.as_deref()).await {
                Ok(resp) => resp,
                Err(e) => {
                    errors.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let Some(stream) = Self::pick_best_stream(video_id, name, &resp, quality) else {
                let status = resp
                    .pointer("/playabilityStatus/status")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let reason = resp
                    .pointer("/playabilityStatus/reason")
                    .and_then(Value::as_str)
                    .unwrap_or("no playable AAC audio format");
                errors.push(format!("{name}: {status} ({reason})"));
                continue;
            };
            match self.verify_full_access(&stream).await {
                Ok(()) => {
                    self.store_cache(cache_key, stream.clone());
                    return Ok(stream);
                }
                Err(e) => errors.push(format!("{name}: {e}")),
            }
        }

        // 2. Fallback to yt-dlp if present on PATH
        match self.run_yt_dlp(video_id, &[]).await {
            Ok(stream) => {
                self.store_cache(cache_key, stream.clone());
                return Ok(stream);
            }
            Err(e) => errors.push(format!("yt-dlp: {e}")),
        }

        Err(anyhow!(
            "Failed to resolve audio stream for {video_id} ({})",
            errors.join("; ")
        ))
    }

    fn store_cache(&self, key: String, stream: PlaybackStream) {
        if let Ok(mut guard) = self.cache.lock() {
            if guard.len() > 64 {
                guard.clear();
            }
            guard.insert(
                key,
                CachedStream {
                    stream,
                    // Googlevideo URLs generally live ~5-6h; refresh after 3h
                    expires_at: Instant::now() + Duration::from_secs(3 * 3600),
                },
            );
        }
    }

    /// googlevideo hands out the first ~1 MiB to un-attested clients and then
    /// 403s, so a URL that "works" may still die mid-song. Fetch a few bytes
    /// near the end of the file to make sure the whole thing is reachable.
    async fn verify_full_access(&self, stream: &PlaybackStream) -> Result<()> {
        let Some(len) = stream.content_length.filter(|&l| l > 2 << 20) else {
            return Ok(()); // short file: the first-MiB allowance covers most of it
        };
        let start = len - 1024;
        let resp = self
            .client
            .http()
            .get(&stream.url)
            .header("Range", format!("bytes={start}-{}", len - 1))
            .send()
            .await?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(anyhow!(
                "URL rejected past first MiB (HTTP {}, PO token required)",
                status.as_u16()
            ))
        }
    }

    async fn fetch_player(
        &self,
        kind: PlayerClient,
        video_id: &str,
        visitor_data: Option<&str>,
    ) -> Result<Value> {
        let spec = kind.spec();
        let mut client = (spec.extra)();
        client["clientName"] = json!(spec.name);
        client["clientVersion"] = json!(spec.version);
        client["hl"] = json!("en");
        client["gl"] = json!("US");
        if let Some(vd) = visitor_data {
            client["visitorData"] = json!(vd);
        }
        let body = json!({
            "context": { "client": client },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true
        });
        let mut req = self
            .client
            .http()
            .post(YOUTUBE_PLAYER_URL)
            .header("User-Agent", spec.user_agent)
            .header("X-YouTube-Client-Name", spec.id)
            .header("X-YouTube-Client-Version", spec.version);
        if let Some(vd) = visitor_data {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
        let resp = req.json(&body).send().await?.error_for_status()?;
        Ok(resp.json::<Value>().await?)
    }

    fn pick_best_stream(
        video_id: &str,
        resolver_name: &str,
        resp: &Value,
        quality: AudioQuality,
    ) -> Option<PlaybackStream> {
        let status = resp
            .pointer("/playabilityStatus/status")
            .and_then(Value::as_str)
            .unwrap_or("");
        if status != "OK" {
            return None;
        }

        let loudness_db = resp
            .pointer("/playerConfig/audioConfig/loudnessDb")
            .and_then(Value::as_f64)
            .map(|v| v as f32);

        let adaptive = resp
            .pointer("/streamingData/adaptiveFormats")
            .and_then(Value::as_array);
        let fallback_formats = resp
            .pointer("/streamingData/formats")
            .and_then(Value::as_array);

        let mut candidates: Vec<CandidateFormat> = Vec::new();

        for arr in [adaptive, fallback_formats].into_iter().flatten() {
            for fmt in arr {
                let Some(url) = fmt.get("url").and_then(Value::as_str) else {
                    continue;
                };
                let mime = fmt
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                // Audio-only: Opus/WebM (libopus) or AAC/MP4 (symphonia).
                let is_opus = mime.starts_with("audio/webm") && mime.contains("opus");
                if !(is_opus || mime.starts_with("audio/mp4")) {
                    continue;
                }
                let bitrate = fmt.get("bitrate").and_then(Value::as_u64).unwrap_or(128_000);
                let content_length = fmt
                    .get("contentLength")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok());
                let duration_secs = fmt
                    .get("approxDurationMs")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|ms| ms / 1000);

                candidates.push(CandidateFormat {
                    url: url.to_string(),
                    mime_type: mime,
                    bitrate,
                    content_length,
                    duration_secs,
                });
            }
        }

        if candidates.is_empty() {
            return None;
        }

        candidates.sort_by_key(|c| c.bitrate);

        // Opus is the better codec at any given bitrate, and YouTube's top Opus
        // stream (~160 kbps, itag 251) outranks its top AAC (~128 kbps).
        let is_opus = |c: &CandidateFormat| c.mime_type.starts_with("audio/webm");
        let chosen = match quality {
            AudioQuality::High => candidates
                .iter()
                .rev()
                .find(|c| is_opus(c))
                .or(candidates.last())?
                .clone(),
            AudioQuality::Low => candidates.first()?.clone(),
            AudioQuality::Medium => candidates
                .iter()
                .min_by_key(|c| c.bitrate.abs_diff(128_000))?
                .clone(),
        };

        Some(PlaybackStream {
            video_id: video_id.to_string(),
            url: chosen.url,
            mime_type: chosen.mime_type,
            bitrate: chosen.bitrate,
            content_length: chosen.content_length,
            duration_secs: chosen.duration_secs,
            loudness_db,
            resolver_name: resolver_name.to_string(),
        })
    }

    async fn run_yt_dlp(&self, video_id: &str, extra_args: &[&str]) -> Result<PlaybackStream> {
        let yt_url = format!("https://music.youtube.com/watch?v={video_id}");
        let mut cmd = yt_dlp_command();
        // Best Opus first (libopus), then AAC. Print the URL and the container.
        cmd.args([
            "-f",
            "bestaudio[acodec=opus][ext=webm]/bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]",
            "--no-playlist",
            "--print",
            "urls",
            "--print",
            "ext",
            "--print",
            "abr",
            "--print",
            "filesize",
        ]);
        cmd.args(extra_args);
        // Signed-in users can reach login-gated tracks through yt-dlp's
        // authenticated clients, which the anonymous resolvers above can't.
        let cookie_file = self.client.auth_snapshot().and_then(|creds| {
            // Unique per run: prefetches and playback may run yt-dlp at once.
            let n = YT_DLP_RUN.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ytm-rust-cookies-{}-{n}.txt", std::process::id()));
            std::fs::write(&path, netscape_cookie_file(&creds.cookie_header)).ok()?;
            Some(path)
        });
        if let Some(path) = &cookie_file {
            cmd.arg("--cookies").arg(path);
        }
        cmd.arg(&yt_url);
        let output = cmd.output().await;
        if let Some(path) = &cookie_file {
            let _ = std::fs::remove_file(path);
        }
        let output = output.context("yt-dlp not available")?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!("yt-dlp exited with error: {err}"));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines().map(str::trim);
        let url = lines.next().unwrap_or("").to_string();
        let ext = lines.next().unwrap_or("m4a");
        let abr_kbps = lines.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(128.0);
        let filesize = lines.next().and_then(|s| s.parse::<u64>().ok());
        if url.is_empty() {
            return Err(anyhow!("yt-dlp returned empty URL"));
        }
        let mime_type = if ext == "webm" { "audio/webm; codecs=\"opus\"" } else { "audio/mp4" };

        Ok(PlaybackStream {
            video_id: video_id.to_string(),
            url,
            mime_type: mime_type.to_string(),
            bitrate: (abr_kbps * 1000.0) as u64,
            content_length: filesize,
            duration_secs: None,
            loudness_db: None,
            resolver_name: "yt-dlp".to_string(),
        })
    }
}

/// The video stream (picture only, up to 1080p, H.264 preferred as it is the
/// cheapest to decode) for `video_id`, and the User-Agent it must be fetched
/// with.
pub async fn resolve_video_stream(
    client: &crate::ytm::client::YtmClient,
    video_id: &str,
) -> Result<(String, Option<String>)> {
    let mut cmd = yt_dlp_command();
    cmd.args([
        "-f",
        "bestvideo[height<=1080][vcodec^=avc1]/bestvideo[height<=1080]/best[height<=1080]",
        "--no-playlist",
        "--print",
        "urls",
        "--print",
        "%(http_headers.User-Agent)s",
    ]);
    let cookie_file = client.auth_snapshot().and_then(|creds| {
        let n = YT_DLP_RUN.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ytm-rust-cookies-{}-v{n}.txt", std::process::id()));
        std::fs::write(&path, netscape_cookie_file(&creds.cookie_header)).ok()?;
        Some(path)
    });
    if let Some(path) = &cookie_file {
        cmd.arg("--cookies").arg(path);
    }
    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));
    let output = cmd.output().await;
    if let Some(path) = &cookie_file {
        let _ = std::fs::remove_file(path);
    }
    let output = output.context("yt-dlp not available")?;
    if !output.status.success() {
        return Err(anyhow!("yt-dlp: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines().map(str::trim);
    let url = lines.next().unwrap_or("").to_string();
    let ua = lines.next().filter(|s| !s.is_empty() && *s != "NA").map(str::to_string);
    if url.is_empty() {
        return Err(anyhow!("yt-dlp returned no video URL"));
    }
    Ok((url, ua))
}

/// yt-dlp: a copy next to our exe if present, else whatever is on PATH.
/// (It also needs a JS runtime — Deno — on PATH for YouTube.)
fn yt_dlp_command() -> Command {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("yt-dlp.exe")))
        .filter(|p| p.is_file());
    let mut cmd = match bundled {
        Some(path) => Command::new(path),
        None => Command::new("yt-dlp"),
    };
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    cmd
}

/// Self-update yt-dlp (`yt-dlp -U`). YouTube changes break older releases
/// within weeks, which would silently cost the Premium stream. Returns
/// yt-dlp's own one-line verdict.
pub async fn update_yt_dlp() -> Result<String> {
    let out = yt_dlp_command().arg("-U").output().await.context("yt-dlp not available")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    if out.status.success() {
        Ok(last)
    } else {
        Err(anyhow!("yt-dlp -U failed: {} {}", last, String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Convert a `Cookie:` header into the Netscape cookies.txt format yt-dlp reads.
fn netscape_cookie_file(cookie_header: &str) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for pair in cookie_header.split(';') {
        let Some((name, value)) = pair.trim().split_once('=') else {
            continue;
        };
        out.push_str(&format!(".youtube.com\tTRUE\t/\tTRUE\t2147483647\t{}\t{}\n", name.trim(), value.trim()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "hits live YouTube endpoints"]
    fn live_resolve_full_file_reachable() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let client = YtmClient::new(None).unwrap();
            let resolver = StreamResolver::new(client.clone());
            for vid in ["9c5Td47bz0M", "fJ9rUzIMcZQ"] {
                let stream = resolver
                    .resolve(vid, AudioQuality::High)
                    .await
                    .expect("resolve stream");
                let len = stream.content_length.expect("content length");
                let status = client
                    .http()
                    .get(&stream.url)
                    .header("Range", format!("bytes={}-{}", len / 2, len / 2 + 65535))
                    .send()
                    .await
                    .unwrap()
                    .status();
                assert_eq!(status.as_u16(), 206, "mid-file range for {vid}");
                println!("{vid}: resolver={} bitrate={} len={len}", stream.resolver_name, stream.bitrate);
            }
        });
    }

    #[test]
    #[ignore = "hits live YouTube Music InnerTube endpoints"]
    fn live_ytm_home_search_and_stream_smoke() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let client = YtmClient::new(None).unwrap();
            let home = client.fetch_home().await.expect("fetch_home");
            assert!(!home.shelves.is_empty(), "expected non-empty home shelves");

            let search = client
                .search("M83 Midnight City", crate::ytm::types::SearchFilter::Songs)
                .await
                .expect("search");
            let track_ids: Vec<String> = search
                .shelves
                .iter()
                .flat_map(|s| s.items.iter())
                .filter_map(|i| match i {
                    crate::ytm::types::BrowseItem::Track(t) => Some(t.video_id.clone()),
                    _ => None,
                })
                .take(5)
                .collect();
            assert!(!track_ids.is_empty(), "expected a track in search results");

            // A few tracks are login-gated for anonymous clients; any one of
            // the top results resolving proves the pipeline works.
            let resolver = StreamResolver::new(client.clone());
            let mut resolved = None;
            for vid in &track_ids {
                match resolver.resolve(vid, AudioQuality::High).await {
                    Ok(s) => {
                        resolved = Some((vid.clone(), s));
                        break;
                    }
                    Err(e) => println!("skip {vid}: {e}"),
                }
            }
            let (first_vid, stream) = resolved.expect("no top search result resolved");
            assert!(stream.url.starts_with("https://"));

            let (_src, metrics) = crate::audio::source::HttpRangeAudioSource::open(
                client.http().clone(),
                stream.url.clone(),
                stream.content_length,
                tokio::runtime::Handle::current(),
            )
            .await
            .expect("open HTTP range audio source");
            assert!(metrics.buffered_fraction() > 0.0);
            metrics.cancel();
            println!(
                "Live smoke OK: home_shelves={}, video_id={}, resolver={}, bitrate={}",
                home.shelves.len(),
                first_vid,
                stream.resolver_name,
                stream.bitrate
            );
        });
    }
}
