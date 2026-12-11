use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use rodio::{OutputStream, Sink, Source};
use tokio::runtime::Handle;

use crate::config::AudioQuality;
use crate::ytm::stream::StreamResolver;
use crate::ytm::types::PlaybackStream;

use super::decoder::StreamDecoder;
use super::source::{HttpRangeAudioSource, StreamMetrics};
use super::sponsorblock::{SkipSegment, fetch_skip_segments};
use super::upgrade::{UpgradableSource, UpgradeSlot};

/// How far ahead of the playhead a mid-track upgrade is scheduled: enough for
/// the new stream's seek (one HTTP range request) to finish first.
const UPGRADE_LEAD: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackStatus {
    Stopped,
    Loading,
    Playing,
    Paused,
}

#[derive(Debug, Clone)]
pub struct AudioSnapshot {
    pub status: PlaybackStatus,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub buffered_fraction: f32,
    pub codec_label: Option<String>,
    pub last_error: Option<String>,
    pub skipped_segment_notice: Option<String>,
}

impl Default for AudioSnapshot {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            position_secs: 0.0,
            duration_secs: 0.0,
            buffered_fraction: 0.0,
            codec_label: None,
            last_error: None,
            skipped_segment_notice: None,
        }
    }
}

#[derive(Debug)]
pub enum AudioEvent {
    TrackEnded(u64),
    /// Gapless hand-off: track `from` finished and the preloaded `to` is
    /// already playing on the same output.
    Advanced { from: u64, to: u64 },
    Error(u64, String),
    StreamResolved(u64, PlaybackStream),
}

enum AudioCommand {
    Load {
        generation: u64,
        video_id: String,
        quality: AudioQuality,
        sponsorblock: bool,
        loudness_norm: bool,
        duration_hint_secs: Option<u64>,
    },
    Play,
    Pause,
    Stop,
    Seek(Duration),
    /// Open and queue the track that follows the current one, so it starts on
    /// the very next sample (gapless).
    PreloadNext {
        generation: u64,
        video_id: String,
        quality: AudioQuality,
        sponsorblock: bool,
    },
    /// The queued next track is no longer what follows; drop it.
    CancelPreload,
    /// Resolve (and cache) a track's best stream ahead of time.
    Prefetch {
        video_id: String,
        quality: AudioQuality,
    },
    SetVolume {
        linear: f32,
        muted: bool,
        exponential: bool,
        loudness_norm: bool,
    },
}

pub fn compute_gain(
    linear: f32,
    muted: bool,
    exponential: bool,
    loudness_db: Option<f32>,
    loudness_norm: bool,
) -> f32 {
    if muted || linear <= 0.001 {
        return 0.0;
    }
    let v = linear.clamp(0.0, 1.0);
    // Exponential curve matching human loudness perception
    let base = if exponential { v * v } else { v };
    let norm_gain = if loudness_norm {
        if let Some(db) = loudness_db {
            // Target -14 LUFS (~0 dB YouTube loudnessDb reference is around -14 LUFS)
            // Positive loudnessDb means track is louder than target -> attenuate
            let delta = (-db).clamp(-12.0, 6.0);
            10.0_f32.powf(delta / 20.0)
        } else {
            1.0
        }
    } else {
        1.0
    };
    (base * norm_gain).clamp(0.0, 1.5)
}

/// Loudness-normalisation factor for one track. Applied per track (inside its
/// source) so a gapless hand-off switches level exactly at the boundary;
/// the user's volume stays on the output.
fn norm_factor(loudness_db: Option<f32>, loudness_norm: bool) -> f32 {
    match (loudness_norm, loudness_db) {
        (true, Some(db)) => 10.0_f32.powf((-db).clamp(-12.0, 6.0) / 20.0).min(1.5),
        _ => 1.0,
    }
}

/// One track as queued on the output: its decoder, its normalisation gain,
/// and a stop switch (rodio can't remove a queued source, so a cancelled
/// preload ends itself instead).
struct TrackSource {
    inner: UpgradableSource,
    gain: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    channels: u16,
    ch_pos: u16,
}

impl TrackSource {
    fn new(decoder: StreamDecoder, slot: Arc<UpgradeSlot>, gain: Arc<AtomicU32>, stop: Arc<AtomicBool>) -> Self {
        let inner = UpgradableSource::new(decoder, slot);
        let channels = inner.channels().max(1);
        Self { inner, gain, stop, channels, ch_pos: 0 }
    }
}

impl Iterator for TrackSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.ch_pos == 0 && self.stop.load(Ordering::Relaxed) {
            return None;
        }
        let s = self.inner.next()?;
        self.ch_pos = (self.ch_pos + 1) % self.channels;
        Some(s * f32::from_bits(self.gain.load(Ordering::Relaxed)))
    }
}

impl Source for TrackSource {
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.inner.try_seek(pos)?;
        self.ch_pos = 0;
        Ok(())
    }
}

fn gain_cell(v: f32) -> Arc<AtomicU32> {
    Arc::new(AtomicU32::new(v.to_bits()))
}

/// The next track, being opened or already queued behind the current one.
struct Preload {
    generation: u64,
    cancel: Arc<AtomicBool>,
    queued: Option<QueuedTrack>,
}

struct QueuedTrack {
    stream: PlaybackStream,
    metrics: StreamMetrics,
    segments: Vec<SkipSegment>,
    slot: Arc<UpgradeSlot>,
    gain: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    duration_secs: f64,
}

impl Preload {
    fn discard(self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(q) = self.queued {
            q.stop.store(true, Ordering::Relaxed);
            q.metrics.cancel();
        }
    }
}

#[derive(Clone)]
pub struct AudioEngine {
    cmd_tx: Sender<AudioCommand>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    event_rx: Receiver<AudioEvent>,
}

impl AudioEngine {
    pub fn spawn(rt: Handle, http: reqwest::Client, resolver: StreamResolver) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<AudioCommand>();
        let (event_tx, event_rx) = unbounded::<AudioEvent>();
        let snapshot = Arc::new(Mutex::new(AudioSnapshot::default()));
        let snap_thread = Arc::clone(&snapshot);

        std::thread::Builder::new()
            .name("ytm-audio-engine".to_string())
            .spawn(move || {
                audio_thread_main(rt, http, resolver, cmd_rx, event_tx, snap_thread);
            })
            .expect("Failed to spawn audio thread");

        Self {
            cmd_tx,
            snapshot,
            event_rx,
        }
    }

    pub fn load_track(
        &self,
        generation: u64,
        video_id: String,
        quality: AudioQuality,
        sponsorblock: bool,
        loudness_norm: bool,
        duration_hint_secs: Option<u64>,
    ) {
        let _ = self.cmd_tx.send(AudioCommand::Load {
            generation,
            video_id,
            quality,
            sponsorblock,
            loudness_norm,
            duration_hint_secs,
        });
    }

    pub fn play(&self) {
        let _ = self.cmd_tx.send(AudioCommand::Play);
    }

    pub fn pause(&self) {
        let _ = self.cmd_tx.send(AudioCommand::Pause);
    }

    pub fn stop(&self) {
        let _ = self.cmd_tx.send(AudioCommand::Stop);
    }

    pub fn seek(&self, pos: Duration) {
        let _ = self.cmd_tx.send(AudioCommand::Seek(pos));
    }

    pub fn preload_next(&self, generation: u64, video_id: String, quality: AudioQuality, sponsorblock: bool) {
        let _ = self.cmd_tx.send(AudioCommand::PreloadNext { generation, video_id, quality, sponsorblock });
    }

    pub fn cancel_preload(&self) {
        let _ = self.cmd_tx.send(AudioCommand::CancelPreload);
    }

    pub fn prefetch(&self, video_id: String, quality: AudioQuality) {
        let _ = self.cmd_tx.send(AudioCommand::Prefetch { video_id, quality });
    }

    pub fn set_volume(
        &self,
        linear: f32,
        muted: bool,
        exponential: bool,
        loudness_norm: bool,
    ) {
        let _ = self.cmd_tx.send(AudioCommand::SetVolume {
            linear,
            muted,
            exponential,
            loudness_norm,
        });
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn poll_events(&self) -> Vec<AudioEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

enum InternalLoadResult {
    Ready {
        generation: u64,
        stream: PlaybackStream,
        source: HttpRangeAudioSource,
        metrics: StreamMetrics,
        segments: Vec<SkipSegment>,
    },
    Failed {
        generation: u64,
        error: String,
    },
    /// The next track's stream is open, ready to queue.
    Preloaded {
        generation: u64,
        stream: PlaybackStream,
        source: HttpRangeAudioSource,
        metrics: StreamMetrics,
        segments: Vec<SkipSegment>,
    },
}

/// A Premium stream queued into the playing source's upgrade slot.
struct PendingUpgrade {
    generation: u64,
    stream: PlaybackStream,
    metrics: StreamMetrics,
}

fn codec_label_for(stream: &PlaybackStream) -> String {
    let codec = if stream.mime_type.starts_with("audio/webm") { "Opus" } else { "AAC" };
    format!("{codec} {} kbps ({})", stream.bitrate / 1000, stream.resolver_name)
}

/// Open a decoder for `stream` and keep it parked in `slot` just ahead of the
/// playhead until the source switches over (retrying if the playhead jumps).
#[allow(clippy::too_many_arguments)]
fn prepare_upgrade(
    rt: Handle,
    http: reqwest::Client,
    stream: PlaybackStream,
    device_rate: Option<u32>,
    slot: Arc<UpgradeSlot>,
    cancel: Arc<AtomicBool>,
    tx: Sender<PendingUpgrade>,
    generation: u64,
) {
    let open = rt.block_on(HttpRangeAudioSource::open(
        http,
        stream.url.clone(),
        stream.content_length,
        rt.clone(),
    ));
    let Ok((source, metrics)) = open else {
        tracing::warn!("Premium upgrade: could not open stream");
        return;
    };
    let ext = if stream.mime_type.starts_with("audio/webm") { "webm" } else { "m4a" };
    let mut decoder = match StreamDecoder::new(Box::new(source), ext, device_rate) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("Premium upgrade: decoder error: {e}");
            metrics.cancel();
            return;
        }
    };
    let rate = decoder.sample_rate() as u64;
    let lead = (UPGRADE_LEAD.as_secs_f64() * rate as f64) as u64;
    let _ = tx.send(PendingUpgrade { generation, stream, metrics: metrics.clone() });
    for _attempt in 0..5 {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let at = slot.playhead_frame() + lead;
        if decoder.try_seek(Duration::from_secs_f64(at as f64 / rate as f64)).is_err() {
            break;
        }
        slot.offer(decoder, at);
        // Wait for the switch, a miss, or cancellation.
        loop {
            std::thread::sleep(Duration::from_millis(50));
            if slot.is_done() || cancel.load(Ordering::Relaxed) {
                return;
            }
            if let Some(d) = slot.take_missed() {
                decoder = d;
                break;
            }
        }
    }
    metrics.cancel();
}

fn audio_thread_main(
    rt: Handle,
    http: reqwest::Client,
    resolver: StreamResolver,
    cmd_rx: Receiver<AudioCommand>,
    event_tx: Sender<AudioEvent>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
) {
    let Ok((_output_stream, stream_handle)) = OutputStream::try_default() else {
        if let Ok(mut s) = snapshot.lock() {
            s.last_error = Some("No audio output device available".to_string());
        }
        return;
    };
    // Decode straight to the device rate so rodio never resamples (its
    // converter is linear interpolation, which aliases audibly).
    let device_rate = super::decoder::output_device_rate();
    tracing::info!("Audio output device rate: {device_rate:?} Hz");


    let mut sink: Option<Sink> = None;
    let mut active_metrics: Option<StreamMetrics> = None;
    let mut active_generation: u64 = 0;
    let mut active_loudness_db: Option<f32> = None;
    let mut active_gain: Arc<AtomicU32> = gain_cell(1.0);
    let mut preload: Option<Preload> = None;
    let mut active_segments: Vec<SkipSegment> = Vec::new();
    let mut last_skip_time = Instant::now() - Duration::from_secs(10);

    let mut vol_linear = 0.75_f32;
    let mut vol_muted = false;
    let mut vol_exp = true;
    let mut vol_norm = true;

    let mut status = PlaybackStatus::Stopped;
    let mut duration_secs = 0.0_f64;
    let mut codec_label: Option<String> = None;
    let mut last_error: Option<String> = None;
    let mut skipped_notice: Option<String> = None;

    let (load_tx, load_rx) = unbounded::<InternalLoadResult>();
    let (upgrade_tx, upgrade_rx) = unbounded::<PendingUpgrade>();
    let mut upgrade_slot: Arc<UpgradeSlot> = Arc::new(UpgradeSlot::default());
    let mut pending_upgrade: Option<PendingUpgrade> = None;
    let cancel_flag = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));

    loop {
        // Process commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                AudioCommand::Load {
                    generation,
                    video_id,
                    quality,
                    sponsorblock,
                    loudness_norm,
                    duration_hint_secs,
                } => {
                    active_generation = generation;
                    vol_norm = loudness_norm;
                    if let Some(p) = preload.take() {
                        p.discard();
                    }
                    if let Some(old_m) = active_metrics.take() {
                        old_m.cancel();
                    }
                    if let Some(old_sink) = sink.take() {
                        old_sink.stop();
                    }
                    if let Some(up) = pending_upgrade.take() {
                        up.metrics.cancel();
                    }
                    upgrade_slot = Arc::new(UpgradeSlot::default());
                    if let Ok(mut cf) = cancel_flag.lock() {
                        cf.store(true, Ordering::Relaxed);
                        *cf = Arc::new(AtomicBool::new(false));
                    }

                    active_segments.clear();
                    active_loudness_db = None;
                    status = PlaybackStatus::Loading;
                    duration_secs = duration_hint_secs.unwrap_or(0) as f64;
                    codec_label = None;
                    last_error = None;
                    skipped_notice = None;

                    let rt_clone = rt.clone();
                    let http_clone = http.clone();
                    let resolver_clone = resolver.clone();
                    let load_tx_clone = load_tx.clone();
                    let my_cancel = cancel_flag.lock().map(|g| Arc::clone(&*g)).unwrap();

                    let upgrade_tx = upgrade_tx.clone();
                    let slot = Arc::clone(&upgrade_slot);
                    rt.spawn(async move {
                        // Best case: the Premium stream was prefetched.
                        let premium = resolver_clone.premium_ready(&video_id);
                        let got_premium = premium.is_some();
                        let stream_res = match premium {
                            Some(p) => Ok(p),
                            None => resolver_clone.resolve(&video_id, quality).await,
                        };
                        if my_cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        // Otherwise start now on the standard stream and switch
                        // to Premium mid-track once it resolves.
                        if !got_premium && stream_res.is_ok() && resolver_clone.premium_eligible(quality) {
                            let resolver_up = resolver_clone.clone();
                            let rt_up = rt_clone.clone();
                            let http_up = http_clone.clone();
                            let cancel_up = Arc::clone(&my_cancel);
                            let vid = video_id.clone();
                            rt_clone.spawn(async move {
                                let Some(stream) = resolver_up.resolve_premium(&vid, quality).await else {
                                    return;
                                };
                                if cancel_up.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::Builder::new()
                                    .name("ytm-upgrade".to_string())
                                    .spawn(move || {
                                        prepare_upgrade(
                                            rt_up, http_up, stream, device_rate, slot, cancel_up, upgrade_tx,
                                            generation,
                                        )
                                    })
                                    .ok();
                            });
                        }
                        let stream = match stream_res {
                            Ok(s) => s,
                            Err(e) => {
                                let _ = load_tx_clone.send(InternalLoadResult::Failed {
                                    generation,
                                    error: e.to_string(),
                                });
                                return;
                            }
                        };

                        let sb_fut = async {
                            if sponsorblock {
                                fetch_skip_segments(&http_clone, &video_id).await
                            } else {
                                Vec::new()
                            }
                        };

                        let open_fut = HttpRangeAudioSource::open(
                            http_clone.clone(),
                            stream.url.clone(),
                            stream.content_length,
                            rt_clone,
                        );

                        let (open_res, segments) = tokio::join!(open_fut, sb_fut);
                        if my_cancel.load(Ordering::Relaxed) {
                            return;
                        }

                        match open_res {
                            Ok((source, metrics)) => {
                                let _ = load_tx_clone.send(InternalLoadResult::Ready {
                                    generation,
                                    stream,
                                    source,
                                    metrics,
                                    segments,
                                });
                            }
                            Err(e) => {
                                // Invalidate cached URL in case googlevideo URL expired (403)
                                resolver_clone.invalidate(&video_id);
                                let _ = load_tx_clone.send(InternalLoadResult::Failed {
                                    generation,
                                    error: e.to_string(),
                                });
                            }
                        }
                    });
                }
                AudioCommand::Play => {
                    if let Some(ref s) = sink {
                        s.play();
                        status = PlaybackStatus::Playing;
                    }
                }
                AudioCommand::Pause => {
                    if let Some(ref s) = sink {
                        s.pause();
                        status = PlaybackStatus::Paused;
                    }
                }
                AudioCommand::Stop => {
                    if let Some(p) = preload.take() {
                        p.discard();
                    }
                    if let Some(m) = active_metrics.take() {
                        m.cancel();
                    }
                    if let Some(s) = sink.take() {
                        s.stop();
                    }
                    status = PlaybackStatus::Stopped;
                }
                AudioCommand::Seek(pos) => {
                    if let Some(ref s) = sink {
                        if let Err(e) = s.try_seek(pos) {
                            tracing::warn!("Seek failed: {e:?}");
                        }
                    }
                }
                AudioCommand::PreloadNext { generation, video_id, quality, sponsorblock } => {
                    if let Some(p) = preload.take() {
                        p.discard();
                    }
                    let cancel = Arc::new(AtomicBool::new(false));
                    preload = Some(Preload { generation, cancel: Arc::clone(&cancel), queued: None });
                    let resolver_clone = resolver.clone();
                    let http_clone = http.clone();
                    let rt_clone = rt.clone();
                    let load_tx_clone = load_tx.clone();
                    rt.spawn(async move {
                        // There's time before the boundary, so wait for the
                        // Premium stream (usually already prefetched) rather
                        // than upgrading mid-track later.
                        let premium = if resolver_clone.premium_eligible(quality) {
                            resolver_clone.resolve_premium(&video_id, quality).await
                        } else {
                            None
                        };
                        let stream = match premium {
                            Some(s) => s,
                            None => match resolver_clone.resolve(&video_id, quality).await {
                                Ok(s) => s,
                                Err(e) => {
                                    tracing::warn!("Preload of {video_id} failed: {e}");
                                    return;
                                }
                            },
                        };
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let sb_fut = async {
                            if sponsorblock {
                                fetch_skip_segments(&http_clone, &video_id).await
                            } else {
                                Vec::new()
                            }
                        };
                        let open_fut =
                            HttpRangeAudioSource::open(http_clone.clone(), stream.url.clone(), stream.content_length, rt_clone);
                        let (open_res, segments) = tokio::join!(open_fut, sb_fut);
                        match open_res {
                            Ok((source, metrics)) => {
                                if cancel.load(Ordering::Relaxed) {
                                    metrics.cancel();
                                    return;
                                }
                                let _ = load_tx_clone.send(InternalLoadResult::Preloaded {
                                    generation,
                                    stream,
                                    source,
                                    metrics,
                                    segments,
                                });
                            }
                            Err(e) => {
                                resolver_clone.invalidate(&video_id);
                                tracing::warn!("Preload of {video_id} could not open: {e}");
                            }
                        }
                    });
                }
                AudioCommand::CancelPreload => {
                    if let Some(p) = preload.take() {
                        p.discard();
                    }
                }
                AudioCommand::Prefetch { video_id, quality } => {
                    let resolver_clone = resolver.clone();
                    rt.spawn(async move {
                        if resolver_clone.premium_eligible(quality) {
                            resolver_clone.resolve_premium(&video_id, quality).await;
                        } else {
                            let _ = resolver_clone.resolve(&video_id, quality).await;
                        }
                    });
                }
                AudioCommand::SetVolume {
                    linear,
                    muted,
                    exponential,
                    loudness_norm,
                } => {
                    vol_linear = linear;
                    vol_muted = muted;
                    vol_exp = exponential;
                    vol_norm = loudness_norm;
                    if let Some(ref s) = sink {
                        s.set_volume(compute_gain(vol_linear, vol_muted, vol_exp, None, false));
                    }
                    active_gain.store(norm_factor(active_loudness_db, vol_norm).to_bits(), Ordering::Relaxed);
                    if let Some(q) = preload.as_ref().and_then(|p| p.queued.as_ref()) {
                        q.gain.store(norm_factor(q.stream.loudness_db, vol_norm).to_bits(), Ordering::Relaxed);
                    }
                }
            }
        }

        // Process completed stream loads
        while let Ok(res) = load_rx.try_recv() {
            match res {
                InternalLoadResult::Ready {
                    generation,
                    stream,
                    source,
                    metrics,
                    segments,
                } => {
                    if generation != active_generation {
                        metrics.cancel();
                        continue;
                    }
                    let _ = event_tx.send(AudioEvent::StreamResolved(generation, stream.clone()));
                    let ext = if stream.mime_type.starts_with("audio/webm") { "webm" } else { "m4a" };
                    match StreamDecoder::new(Box::new(source), ext, device_rate) {
                        Ok(decoder) => {
                            if let Some(d) = decoder.total_duration() {
                                duration_secs = d.as_secs_f64();
                            } else if let Some(ds) = stream.duration_secs {
                                duration_secs = ds as f64;
                            }

                            match Sink::try_new(&stream_handle) {
                                Ok(new_sink) => {
                                    active_loudness_db = stream.loudness_db;
                                    new_sink.set_volume(compute_gain(vol_linear, vol_muted, vol_exp, None, false));
                                    active_gain = gain_cell(norm_factor(active_loudness_db, vol_norm));
                                    new_sink.append(TrackSource::new(
                                        decoder,
                                        Arc::clone(&upgrade_slot),
                                        Arc::clone(&active_gain),
                                        Arc::new(AtomicBool::new(false)),
                                    ));
                                    sink = Some(new_sink);
                                    active_metrics = Some(metrics);
                                    active_segments = segments;
                                    status = PlaybackStatus::Playing;
                                    codec_label = Some(codec_label_for(&stream));
                                }
                                Err(e) => {
                                    metrics.cancel();
                                    status = PlaybackStatus::Stopped;
                                    let msg = format!("Audio sink error: {e}");
                                    last_error = Some(msg.clone());
                                    let _ = event_tx.send(AudioEvent::Error(generation, msg));
                                }
                            }
                        }
                        Err(e) => {
                            metrics.cancel();
                            status = PlaybackStatus::Stopped;
                            let msg = format!("Audio decoder error: {e}");
                            last_error = Some(msg.clone());
                            let _ = event_tx.send(AudioEvent::Error(generation, msg));
                        }
                    }
                }
                InternalLoadResult::Preloaded { generation, stream, source, metrics, segments } => {
                    let wanted = preload
                        .as_ref()
                        .is_some_and(|p| p.generation == generation && p.queued.is_none());
                    let Some(s) = sink.as_ref().filter(|_| wanted) else {
                        metrics.cancel();
                        continue;
                    };
                    let ext = if stream.mime_type.starts_with("audio/webm") { "webm" } else { "m4a" };
                    match StreamDecoder::new(Box::new(source), ext, device_rate) {
                        Ok(decoder) => {
                            let duration = decoder
                                .total_duration()
                                .map(|d| d.as_secs_f64())
                                .or(stream.duration_secs.map(|d| d as f64))
                                .unwrap_or(0.0);
                            let slot = Arc::new(UpgradeSlot::default());
                            let gain = gain_cell(norm_factor(stream.loudness_db, vol_norm));
                            let stop = Arc::new(AtomicBool::new(false));
                            s.append(TrackSource::new(decoder, Arc::clone(&slot), Arc::clone(&gain), Arc::clone(&stop)));
                            tracing::info!("Queued next track gaplessly ({})", codec_label_for(&stream));
                            if let Some(p) = preload.as_mut() {
                                p.queued = Some(QueuedTrack {
                                    stream,
                                    metrics,
                                    segments,
                                    slot,
                                    gain,
                                    stop,
                                    duration_secs: duration,
                                });
                            }
                        }
                        Err(e) => {
                            tracing::warn!("Preload decoder error: {e}");
                            metrics.cancel();
                            if let Some(p) = preload.take() {
                                p.discard();
                            }
                        }
                    }
                }
                InternalLoadResult::Failed { generation, error } => {
                    if generation != active_generation {
                        continue;
                    }
                    status = PlaybackStatus::Stopped;
                    last_error = Some(error.clone());
                    let _ = event_tx.send(AudioEvent::Error(generation, error));
                }
            }
        }

        // Mid-track Premium upgrade: adopt the new stream once switched.
        while let Ok(up) = upgrade_rx.try_recv() {
            if up.generation == active_generation {
                if let Some(old) = pending_upgrade.replace(up) {
                    old.metrics.cancel();
                }
            } else {
                up.metrics.cancel();
            }
        }
        if pending_upgrade.is_some() && upgrade_slot.is_done() {
            let up = pending_upgrade.take().expect("checked");
            tracing::info!("Switched to Premium stream ({} kbps)", up.stream.bitrate / 1000);
            if let Some(old) = active_metrics.replace(up.metrics) {
                old.cancel();
            }
            codec_label = Some(codec_label_for(&up.stream));
            let _ = event_tx.send(AudioEvent::StreamResolved(active_generation, up.stream));
        }

        // Check SponsorBlock & track completion
        let mut pos_secs = 0.0_f64;
        if let Some(ref s) = sink {
            pos_secs = s.get_pos().as_secs_f64();

            // SponsorBlock segment skipping
            if status == PlaybackStatus::Playing
                && !active_segments.is_empty()
                && last_skip_time.elapsed() > Duration::from_secs(2)
            {
                if let Some(seg) = active_segments
                    .iter()
                    .find(|seg| pos_secs >= seg.start_secs && pos_secs < seg.end_secs - 0.5)
                {
                    let target = Duration::from_secs_f64(seg.end_secs);
                    if s.try_seek(target).is_ok() {
                        last_skip_time = Instant::now();
                        skipped_notice = Some(format!("Skipped {} segment", seg.category));
                        pos_secs = seg.end_secs;
                    }
                }
            }

            // Gapless hand-off: the queued track is now the only one left.
            if preload.as_ref().is_some_and(|p| p.queued.is_some()) && s.len() <= 1 && !s.empty() {
                let p = preload.take().expect("checked");
                let q = p.queued.expect("checked");
                let from = active_generation;
                active_generation = p.generation;
                if let Some(old) = active_metrics.replace(q.metrics) {
                    old.cancel();
                }
                if let Some(up) = pending_upgrade.take() {
                    up.metrics.cancel();
                }
                if let Ok(mut cf) = cancel_flag.lock() {
                    cf.store(true, Ordering::Relaxed);
                    *cf = Arc::new(AtomicBool::new(false));
                }
                upgrade_slot = q.slot;
                active_segments = q.segments;
                active_loudness_db = q.stream.loudness_db;
                active_gain = q.gain;
                duration_secs = q.duration_secs;
                codec_label = Some(codec_label_for(&q.stream));
                last_error = None;
                skipped_notice = None;
                pos_secs = s.get_pos().as_secs_f64();
                let _ = event_tx.send(AudioEvent::Advanced { from, to: active_generation });
                let _ = event_tx.send(AudioEvent::StreamResolved(active_generation, q.stream));
            }

            if status == PlaybackStatus::Playing && s.empty() {
                status = PlaybackStatus::Stopped;
                if let Some(m) = active_metrics.take() {
                    m.cancel();
                }
                sink = None;
                if let Some(p) = preload.take() {
                    p.discard();
                }
                let _ = event_tx.send(AudioEvent::TrackEnded(active_generation));
            }
        }

        let buffered_fraction = active_metrics
            .as_ref()
            .map(StreamMetrics::buffered_fraction)
            .unwrap_or(0.0);

        if let Ok(mut guard) = snapshot.lock() {
            guard.status = status;
            guard.position_secs = pos_secs;
            guard.duration_secs = duration_secs;
            guard.buffered_fraction = buffered_fraction;
            guard.codec_label = codec_label.clone();
            guard.last_error = last_error.clone();
            guard.skipped_segment_notice = skipped_notice.clone();
        }

        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_volume_and_normalization_bounds() {
        assert_eq!(compute_gain(0.5, true, true, None, true), 0.0);
        let lin = compute_gain(0.5, false, false, None, false);
        let exp = compute_gain(0.5, false, true, None, false);
        assert!((lin - 0.5).abs() < 1e-4);
        assert!((exp - 0.25).abs() < 1e-4);

        // Louder track (+6 dB) gets attenuated when loudness_norm is enabled
        let norm_loud = compute_gain(1.0, false, false, Some(6.0), true);
        assert!(norm_loud < 0.6 && norm_loud > 0.45);
    }
}

#[cfg(test)]
mod gapless_live {
    use super::*;
    use crate::ytm::client::YtmClient;

    #[test]
    #[ignore = "hits live YouTube endpoints and opens the audio device (muted)"]
    fn live_gapless_handoff() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let client = YtmClient::new(None).unwrap();
        let resolver = StreamResolver::new(client.clone());
        let engine = AudioEngine::spawn(rt.handle().clone(), client.http().clone(), resolver);
        engine.set_volume(0.0, true, true, true);
        engine.load_track(1, "9c5Td47bz0M".into(), AudioQuality::High, false, true, None);

        let wait = |what: &str, secs: u64, f: &mut dyn FnMut(&AudioSnapshot, &[AudioEvent]) -> bool| {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(secs) {
                let evs = engine.poll_events();
                if f(&engine.snapshot(), &evs) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("timed out waiting for {what}");
        };
        wait("first track", 30, &mut |s, _| s.status == PlaybackStatus::Playing && s.duration_secs > 10.0);
        let dur = engine.snapshot().duration_secs;
        engine.seek(Duration::from_secs_f64(dur - 6.0));
        engine.preload_next(2, "J6jvC-Gneyk".into(), AudioQuality::High, false);

        let mut ended = false;
        let mut advanced_at = None;
        wait("hand-off", 30, &mut |_, evs| {
            for e in evs {
                match e {
                    AudioEvent::Advanced { from: 1, to: 2 } => advanced_at = Some(Instant::now()),
                    AudioEvent::TrackEnded(_) => ended = true,
                    _ => {}
                }
            }
            advanced_at.is_some() || ended
        });
        assert!(!ended, "track ended without a gapless hand-off");
        std::thread::sleep(Duration::from_millis(1500));
        let s = engine.snapshot();
        println!("after hand-off: status {:?} pos {:.2}s dur {:.1}s codec {:?}", s.status, s.position_secs, s.duration_secs, s.codec_label);
        assert_eq!(s.status, PlaybackStatus::Playing);
        assert!(s.position_secs > 1.2 && s.position_secs < 2.0, "new track position {}", s.position_secs);
    }
}
