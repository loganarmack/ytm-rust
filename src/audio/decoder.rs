//! Symphonia-backed rodio `Source` for our HTTP range stream.
//!
//! Why not `rodio::Decoder`:
//! * rodio 0.20 wraps the reader in a source whose `byte_len()` is always
//!   `None`; symphonia's MP4 demuxer rejects seekable streams without a length
//!   and rodio turns that error into a panic.
//! * rodio converts sample rates with linear interpolation, which aliases
//!   audibly. We resample with a band-limited FFT resampler (rubato) straight
//!   to the output device's rate, so rodio never has to convert.
//!
//! * Opus (YouTube's best audio, WebM) is decoded with libopus — the
//!   reference decoder — since symphonia has no Opus codec.
//!
//! Frame contract: `current_frame_len()` always reports the samples left in a
//! fully decoded chunk (a multiple of the channel count). The next chunk is
//! decoded eagerly when the current one runs out, so rodio never sees a
//! partial frame and left/right stay aligned.

use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;
use rubato::{FftFixedIn, Resampler};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CODEC_TYPE_NULL, CODEC_TYPE_OPUS, Decoder, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

const MAX_DECODE_ERRORS: usize = 8;
const RESAMPLE_CHUNK: usize = 1024;
/// libopus needs ~80 ms of audio after a seek before its output converges
/// (RFC 7845 §4.6); we decode from that far back and discard it.
const OPUS_PREROLL: Duration = Duration::from_millis(80);
/// Largest Opus packet: 120 ms at 48 kHz.
const OPUS_MAX_FRAMES: usize = 5760;

enum Codec {
    Symphonia(Box<dyn Decoder>),
    Opus {
        dec: opus::Decoder,
        gain: f32,
        buf: Vec<f32>,
        pre_skip: usize,
        /// Timestamp of the stream's first packet: WebM block timestamps are
        /// only ms-precise (and YouTube's start at 1 ms), so seeks measure
        /// from here and snap to Opus's 2.5 ms frame grid.
        first_ts: Option<u64>,
    },
}

impl Codec {
    fn reset(&mut self) {
        match self {
            Codec::Symphonia(d) => d.reset(),
            Codec::Opus { dec, .. } => {
                let _ = dec.reset_state();
            }
        }
    }
}

/// Parse an OpusHead (RFC 7845 §5.1): (channels, pre-skip, output gain).
fn parse_opus_head(head: &[u8]) -> Result<(usize, usize, f32), String> {
    if head.len() < 19 || &head[..8] != b"OpusHead" {
        return Err("missing OpusHead".into());
    }
    let channels = head[9] as usize;
    let pre_skip = u16::from_le_bytes([head[10], head[11]]) as usize;
    let gain_q8 = i16::from_le_bytes([head[16], head[17]]);
    if head[18] != 0 || !(1..=2).contains(&channels) {
        return Err(format!("unsupported Opus channel layout ({channels} ch, family {})", head[18]));
    }
    // Q7.8 dB -> linear
    let gain = 10f32.powf(gain_q8 as f32 / 256.0 / 20.0);
    Ok((channels, pre_skip, gain))
}

pub struct StreamDecoder {
    format: Box<dyn FormatReader>,
    codec: Codec,
    track_id: u32,
    time_base: Option<TimeBase>,
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    scratch: Option<SampleBuffer<f32>>,
    /// Decoded-but-not-yet-resampled input, one Vec per channel.
    pending: Vec<Vec<f32>>,
    resampler: Option<FftFixedIn<f32>>,
    /// Current output chunk (interleaved, at `out_rate`).
    out: Vec<f32>,
    pos: usize,
    /// Decoded input frames still to drop (Opus pre-skip, seek lead-in).
    skip_in: usize,
    /// Interleaved output samples still to drop (resampler latency).
    skip: usize,
    input_done: bool,
    flushed: bool,
    ended: bool,
    total: Option<Duration>,
}

impl StreamDecoder {
    /// `out_rate`: the output device's sample rate. Audio is resampled to it
    /// with a high-quality resampler when it differs from the stream's rate.
    pub fn new(source: Box<dyn MediaSource>, extension: &str, out_rate: Option<u32>) -> Result<Self, String> {
        let mss = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        hint.with_extension(extension);
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions { enable_gapless: true, ..Default::default() },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("unsupported stream: {e}"))?;
        let format = probed.format;

        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("no playable audio track")?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let total = params.time_base.zip(params.n_frames).map(|(tb, n)| {
            let t = tb.calc_time(n);
            Duration::from_secs(t.seconds) + Duration::from_secs_f64(t.frac)
        });
        let (codec, in_rate, channels, skip_in) = if params.codec == CODEC_TYPE_OPUS {
            let head = params.extra_data.as_deref().ok_or("Opus stream without OpusHead")?;
            let (channels, pre_skip, gain) = parse_opus_head(head)?;
            let layout = if channels == 1 { opus::Channels::Mono } else { opus::Channels::Stereo };
            // Opus always decodes at 48 kHz (the OpusHead rate is informational).
            let dec = opus::Decoder::new(48_000, layout).map_err(|e| format!("libopus: {e}"))?;
            let buf = vec![0.0; OPUS_MAX_FRAMES * channels];
            (Codec::Opus { dec, gain, buf, pre_skip, first_ts: None }, 48_000, channels, pre_skip)
        } else {
            let decoder = symphonia::default::get_codecs()
                .make(&params, &DecoderOptions::default())
                .map_err(|e| format!("unsupported codec: {e}"))?;
            let in_rate = params.sample_rate.ok_or("stream has no sample rate")?;
            let channels = params.channels.map(|c| c.count()).unwrap_or(2).max(1);
            (Codec::Symphonia(decoder), in_rate, channels, 0)
        };
        let out_rate = out_rate.unwrap_or(in_rate);

        let mut me = Self {
            format,
            codec,
            track_id,
            time_base: params.time_base,
            in_rate,
            out_rate,
            channels,
            scratch: None,
            pending: vec![Vec::new(); channels],
            resampler: None,
            out: Vec::new(),
            pos: 0,
            skip_in,
            skip: 0,
            input_done: false,
            flushed: false,
            ended: false,
            total,
        };
        me.reset_resampler()?;
        if !me.advance() {
            return Err("stream contained no audio".into());
        }
        Ok(me)
    }

    fn reset_resampler(&mut self) -> Result<(), String> {
        self.pending.iter_mut().for_each(Vec::clear);
        self.flushed = false;
        self.skip = 0;
        if self.in_rate == self.out_rate {
            self.resampler = None;
            return Ok(());
        }
        let rs = FftFixedIn::<f32>::new(
            self.in_rate as usize,
            self.out_rate as usize,
            RESAMPLE_CHUNK,
            2,
            self.channels,
        )
        .map_err(|e| format!("resampler: {e}"))?;
        // Drop the resampler's group delay so output stays time-aligned.
        self.skip = rs.output_delay() * self.channels;
        self.resampler = Some(rs);
        Ok(())
    }

    /// Decode one packet of our track into `pending`. False at end of stream.
    fn decode_packet(&mut self) -> bool {
        let mut errors = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let ch_out = self.channels;
            let produced = match &mut self.codec {
                Codec::Opus { dec, gain, buf, first_ts, .. } => match dec.decode_float(packet.buf(), buf, false) {
                    Ok(frames) => {
                        first_ts.get_or_insert(packet.ts());
                        let start = self.skip_in.min(frames);
                        self.skip_in -= start;
                        let g = *gain;
                        for (i, s) in buf[start * ch_out..frames * ch_out].iter().enumerate() {
                            self.pending[i % ch_out].push(s * g);
                        }
                        Ok(frames > 0)
                    }
                    Err(e) => Err(e.to_string()),
                },
                Codec::Symphonia(decoder) => match decoder.decode(&packet) {
                    Ok(decoded) => {
                        let frames = decoded.frames();
                        if frames == 0 {
                            Ok(false)
                        } else {
                            let spec: SignalSpec = *decoded.spec();
                            let needs_new = self
                                .scratch
                                .as_ref()
                                .is_none_or(|b| b.capacity() < decoded.capacity() * spec.channels.count());
                            if needs_new {
                                self.scratch = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
                            }
                            let buf = self.scratch.as_mut().expect("scratch allocated above");
                            buf.copy_interleaved_ref(decoded);
                            let ch = spec.channels.count().max(1);
                            let start = self.skip_in.min(frames);
                            self.skip_in -= start;
                            for (i, s) in buf.samples()[start * ch..].iter().enumerate() {
                                // Fold any extra channels onto the ones we set up.
                                self.pending[(i % ch) % ch_out].push(*s);
                            }
                            Ok(true)
                        }
                    }
                    Err(Error::DecodeError(e)) => Err(e.to_string()),
                    Err(_) => return false,
                },
            };
            match produced {
                Ok(true) => return true,
                Ok(false) => continue,
                Err(e) if errors < MAX_DECODE_ERRORS => {
                    tracing::warn!("audio decode error (skipping packet): {e}");
                    errors += 1;
                }
                Err(_) => return false,
            }
        }
    }

    fn interleave(&mut self, planes: &[Vec<f32>]) {
        self.out.clear();
        self.pos = 0;
        let frames = planes.first().map_or(0, Vec::len);
        self.out.reserve(frames * self.channels);
        for f in 0..frames {
            for plane in planes {
                self.out.push(plane[f]);
            }
        }
    }

    /// Produce the next non-empty output chunk into `out`. False when done.
    fn fill_out(&mut self) -> bool {
        loop {
            let Some(rs) = self.resampler.as_mut() else {
                // Native rate: hand decoded packets straight through.
                if !self.decode_packet() {
                    return false;
                }
                let planes = std::mem::take(&mut self.pending);
                self.interleave(&planes);
                self.pending = planes;
                self.pending.iter_mut().for_each(Vec::clear);
                return true;
            };

            let need = rs.input_frames_next();
            if self.pending[0].len() >= need {
                let chunk: Vec<Vec<f32>> = self.pending.iter_mut().map(|p| p.drain(..need).collect()).collect();
                let Ok(planes) = rs.process(&chunk, None) else { return false };
                self.interleave(&planes);
            } else if !self.input_done {
                if !self.decode_packet() {
                    self.input_done = true;
                }
                continue;
            } else if !self.flushed {
                // End of input: push the remainder (zero-padded) through.
                self.flushed = true;
                let rest: Vec<Vec<f32>> = self.pending.iter_mut().map(std::mem::take).collect();
                let Ok(planes) = rs.process_partial(Some(&rest), None) else { return false };
                self.interleave(&planes);
            } else {
                return false;
            }
            if !self.out.is_empty() {
                return true;
            }
        }
    }

    /// Move to the next output chunk, applying any pending skip.
    fn advance(&mut self) -> bool {
        loop {
            if !self.fill_out() {
                self.ended = true;
                return false;
            }
            if self.skip >= self.out.len() {
                self.skip -= self.out.len();
                continue;
            }
            self.pos = self.skip;
            self.skip = 0;
            return true;
        }
    }
}

impl Iterator for StreamDecoder {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.ended {
            return None;
        }
        let s = self.out[self.pos];
        self.pos += 1;
        if self.pos >= self.out.len() {
            self.advance();
        }
        Some(s)
    }
}

impl Source for StreamDecoder {
    fn current_frame_len(&self) -> Option<usize> {
        if self.ended {
            Some(0)
        } else {
            Some(self.out.len() - self.pos)
        }
    }

    fn channels(&self) -> u16 {
        self.channels as u16
    }

    fn sample_rate(&self) -> u32 {
        self.out_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let target = match self.total {
            Some(total) if pos >= total => total.saturating_sub(Duration::from_millis(50)),
            _ => pos,
        };
        let is_opus = matches!(self.codec, Codec::Opus { .. });
        let seek_to = if is_opus { target.saturating_sub(OPUS_PREROLL) } else { target };
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time { time: Time::from(seek_to.as_secs_f64()), track_id: Some(self.track_id) },
            )
            .map_err(|e| SeekError::Other(Box::new(e)))?;
        self.codec.reset();
        self.input_done = false;
        self.ended = false;
        self.out.clear();
        self.pos = 0;
        self.reset_resampler()
            .map_err(|e| SeekError::Other(Box::new(std::io::Error::other(e))))?;
        if let Some(rs) = self.resampler.as_mut() {
            rs.reset();
        }
        // Drop the decoded lead-in between where decoding restarts and the
        // target. Packet timestamps are in the container's time base (samples
        // for MP4, milliseconds for WebM), so go through seconds.
        let secs = |ts: u64| {
            self.time_base.map(|tb| {
                let t = tb.calc_time(ts);
                t.seconds as f64 + t.frac
            })
        };
        let target_frame = (target.as_secs_f64() * self.in_rate as f64).round() as i64;
        // Output frame where the first decoded sample after the seek belongs.
        let actual_frame = match &self.codec {
            Codec::Opus { pre_skip, first_ts: Some(first), .. } => {
                let rel = secs(seeked.actual_ts.saturating_sub(*first)).unwrap_or(0.0);
                let decoded = ((rel * 48_000.0 / 120.0).round() as i64) * 120;
                decoded - *pre_skip as i64
            }
            _ => {
                let actual = secs(seeked.actual_ts).unwrap_or(seek_to.as_secs_f64());
                (actual * self.in_rate as f64).round() as i64
            }
        };
        self.skip_in = (target_frame - actual_frame).max(0) as usize;
        self.advance();
        Ok(())
    }
}

/// Sample rate of the default output device (what rodio opens), if known.
pub fn output_device_rate() -> Option<u32> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let device = rodio::cpal::default_host().default_output_device()?;
    device.default_output_config().ok().map(|c| c.sample_rate().0)
}
