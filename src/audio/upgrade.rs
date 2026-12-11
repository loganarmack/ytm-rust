//! Seamless mid-track stream upgrade.
//!
//! A track that wasn't prefetched starts on the fast standard stream while the
//! Premium (256 kbps) stream resolves in the background. When it's ready, a
//! decoder for it is seeked to a frame slightly ahead of the playhead and
//! handed over here; at exactly that frame we crossfade from the old decoder
//! to the new one. Both are decodes of the same master at the same output
//! rate, so a short linear crossfade makes the switch inaudible.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;

use super::decoder::StreamDecoder;

const CROSSFADE: Duration = Duration::from_millis(25);

/// Shared between the playing source and the thread preparing an upgrade.
#[derive(Default)]
pub struct UpgradeSlot {
    /// Prepared decoder and the output frame its first sample belongs at.
    prepared: Mutex<Option<(StreamDecoder, u64)>>,
    /// A prepared decoder is waiting in `prepared`.
    pending: AtomicBool,
    /// The playhead passed the prepared frame (e.g. a seek): re-seek and retry.
    missed: AtomicBool,
    /// The switch happened.
    done: AtomicBool,
    /// Output frames played so far (the playhead, in frames).
    frame: AtomicU64,
}

impl UpgradeSlot {
    pub fn playhead_frame(&self) -> u64 {
        self.frame.load(Ordering::Relaxed)
    }

    /// Offer a decoder positioned at output frame `at`.
    pub fn offer(&self, decoder: StreamDecoder, at: u64) {
        if let Ok(mut g) = self.prepared.lock() {
            *g = Some((decoder, at));
            self.missed.store(false, Ordering::Relaxed);
            self.pending.store(true, Ordering::Release);
        }
    }

    /// Take back a decoder whose switch point was missed.
    pub fn take_missed(&self) -> Option<StreamDecoder> {
        if !self.missed.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.prepared.lock().ok()?.take().map(|(d, _)| d)
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
}

pub struct UpgradableSource {
    cur: StreamDecoder,
    old: Option<StreamDecoder>,
    fade_pos: usize,
    fade_len: usize,
    channels: usize,
    rate: u32,
    frame: u64,
    ch_pos: usize,
    slot: Arc<UpgradeSlot>,
}

impl UpgradableSource {
    pub fn new(decoder: StreamDecoder, slot: Arc<UpgradeSlot>) -> Self {
        let channels = decoder.channels() as usize;
        let rate = decoder.sample_rate();
        Self {
            cur: decoder,
            old: None,
            fade_pos: 0,
            fade_len: (CROSSFADE.as_secs_f64() * rate as f64) as usize,
            channels,
            rate,
            frame: 0,
            ch_pos: 0,
            slot,
        }
    }

    /// At a frame boundary: switch to a prepared decoder if this is its frame.
    fn check_slot(&mut self) {
        if !self.slot.pending.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut guard) = self.slot.prepared.try_lock() else { return };
        let Some((_, at)) = guard.as_ref() else { return };
        let at = *at;
        if at > self.frame {
            return;
        }
        self.slot.pending.store(false, Ordering::Relaxed);
        if at < self.frame {
            // Too late (seek or slow prepare): hand it back for another try.
            self.slot.missed.store(true, Ordering::Release);
            return;
        }
        let (dec, _) = guard.take().expect("checked above");
        drop(guard);
        if dec.channels() as usize != self.channels || dec.sample_rate() != self.rate {
            return;
        }
        self.old = Some(std::mem::replace(&mut self.cur, dec));
        self.fade_pos = 0;
        self.slot.done.store(true, Ordering::Release);
    }
}

impl Iterator for UpgradableSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.ch_pos == 0 {
            self.slot.frame.store(self.frame, Ordering::Relaxed);
            self.check_slot();
        }
        let new = self.cur.next()?;
        let out = match self.old.as_mut() {
            Some(old) => {
                let t = self.fade_pos as f32 / self.fade_len.max(1) as f32;
                old.next().unwrap_or(0.0) * (1.0 - t) + new * t
            }
            None => new,
        };
        self.ch_pos += 1;
        if self.ch_pos == self.channels {
            self.ch_pos = 0;
            self.frame += 1;
            if self.old.is_some() {
                self.fade_pos += 1;
                if self.fade_pos >= self.fade_len {
                    self.old = None;
                }
            }
        }
        Some(out)
    }
}

impl Source for UpgradableSource {
    fn current_frame_len(&self) -> Option<usize> {
        // Spec never changes (upgrades must match it), so any length is truthful.
        self.cur.current_frame_len()
    }

    fn channels(&self) -> u16 {
        self.channels as u16
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.cur.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.cur.try_seek(pos)?;
        self.old = None;
        self.ch_pos = 0;
        self.frame = (pos.as_secs_f64() * self.rate as f64).round() as u64;
        self.slot.frame.store(self.frame, Ordering::Relaxed);
        // A prepared upgrade is now at the wrong place unless it's ahead of us
        // within reach; check_slot sorts that out on the next frame.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::source::HttpRangeAudioSource;
    use crate::config::AudioQuality;
    use crate::ytm::{client::YtmClient, stream::StreamResolver};

    /// Upgrading to a second decoder of the *same* stream must be inaudible:
    /// the output should match an uninterrupted decode (proves the switch
    /// lands on the right sample, including Opus seek pre-roll).
    #[test]
    #[ignore = "hits live YouTube endpoints"]
    fn live_upgrade_switch_is_sample_aligned() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let client = YtmClient::new(None).unwrap();
        let resolver = StreamResolver::new(client.clone());
        let stream = rt.block_on(resolver.resolve("9c5Td47bz0M", AudioQuality::High)).expect("resolve");
        let ext = if stream.mime_type.starts_with("audio/webm") { "webm" } else { "m4a" };
        let open = || {
            let (src, _m) = rt
                .block_on(HttpRangeAudioSource::open(
                    client.http().clone(),
                    stream.url.clone(),
                    stream.content_length,
                    rt.handle().clone(),
                ))
                .expect("open");
            src
        };
        let (a, b, c) = (open(), open(), open());
        let ext2 = ext.to_string();
        let (reference, upgraded) = std::thread::spawn(move || {
            let dec = |s| StreamDecoder::new(Box::new(s), &ext2, Some(48_000)).expect("decoder");
            let reference: Vec<f32> = dec(a).take(48_000 * 2 * 8).collect();

            let slot = Arc::new(UpgradeSlot::default());
            let mut src = UpgradableSource::new(dec(b), Arc::clone(&slot));
            let at: u64 = 48_000 * 3 + 123; // 3 s + an odd offset
            let mut next = dec(c);
            next.try_seek(Duration::from_secs_f64(at as f64 / 48_000.0)).unwrap();
            slot.offer(next, at);
            let upgraded: Vec<f32> = src.by_ref().take(48_000 * 2 * 8).collect();
            assert!(slot.is_done(), "upgrade never switched");
            (reference, upgraded)
        })
        .join()
        .unwrap();

        // Compare from the switch point on (skip the 25 ms crossfade window
        // only for reporting; it mixes two identical signals anyway).
        let start = (48_000 * 3 + 123) * 2;
        let diff = reference[start..]
            .iter()
            .zip(&upgraded[start..])
            .map(|(r, u)| (r - u).abs())
            .fold(0.0_f32, f32::max);
        let peak = reference[start..].iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        let db = 20.0 * (diff / peak.max(1e-9)).log10();
        println!("{ext}: max deviation after switch {diff:.2e} (peak {peak:.3}, {db:.1} dB rel)");
        // Opus re-converges after the 80 ms pre-roll; anything audible means misalignment.
        assert!(db < -50.0, "switch misaligned: {db:.1} dB");
    }
}
