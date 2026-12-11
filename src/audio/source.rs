use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use lru::LruCache;
use reqwest::header::RANGE;
use tokio::runtime::Handle;

const CHUNK_SIZE: usize = 256 * 1024; // 256 KiB per HTTP range request
const MAX_CACHED_CHUNKS: usize = 32; // Max 8 MiB RAM per active stream

struct SharedStreamState {
    cache: Mutex<LruCache<u64, Arc<Vec<u8>>>>,
    in_flight: Mutex<std::collections::HashSet<u64>>,
    highest_byte: AtomicU64,
    cancelled: AtomicBool,
}

#[derive(Clone)]
pub struct StreamMetrics {
    shared: Arc<SharedStreamState>,
    total_len: u64,
}

impl StreamMetrics {
    pub fn buffered_fraction(&self) -> f32 {
        if self.total_len == 0 {
            return 0.0;
        }
        let b = self.shared.highest_byte.load(Ordering::Relaxed);
        (b as f32 / self.total_len as f32).clamp(0.0, 1.0)
    }

    pub fn cancel(&self) {
        self.shared.cancelled.store(true, Ordering::Relaxed);
    }
}

pub struct HttpRangeAudioSource {
    http: reqwest::Client,
    url: String,
    rt: Handle,
    total_len: u64,
    pos: u64,
    shared: Arc<SharedStreamState>,
}

impl HttpRangeAudioSource {
    /// Opens an HTTP range-backed stream by fetching the first chunk (256 KiB)
    /// to determine total length and warm the container header (`ftyp` + `moov`).
    pub async fn open(
        http: reqwest::Client,
        url: String,
        known_len: Option<u64>,
        rt: Handle,
    ) -> Result<(Self, StreamMetrics)> {
        let first_end = (CHUNK_SIZE as u64).saturating_sub(1);
        let resp = http
            .get(&url)
            .header(RANGE, format!("bytes=0-{first_end}"))
            .send()
            .await
            .context("Failed to open audio stream")?;

        let status = resp.status();
        if !status.is_success() && status.as_u16() != 206 {
            return Err(anyhow!("Audio stream returned HTTP {status}"));
        }

        let content_range_total = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit('/').next())
            .and_then(|n| n.parse::<u64>().ok());

        let content_len_hdr = resp.content_length();
        let bytes = resp.bytes().await?.to_vec();

        let total_len = content_range_total
            .or(known_len)
            .or_else(|| {
                if status.as_u16() == 200 {
                    content_len_hdr.or(Some(bytes.len() as u64))
                } else {
                    None
                }
            })
            .ok_or_else(|| anyhow!("Could not determine audio stream content length"))?;

        let first_len = bytes.len() as u64;
        let mut cache = LruCache::new(NonZeroUsize::new(MAX_CACHED_CHUNKS).unwrap());
        cache.put(0, Arc::new(bytes));

        let shared = Arc::new(SharedStreamState {
            cache: Mutex::new(cache),
            in_flight: Mutex::new(std::collections::HashSet::new()),
            highest_byte: AtomicU64::new(first_len),
            cancelled: AtomicBool::new(false),
        });

        let metrics = StreamMetrics {
            shared: Arc::clone(&shared),
            total_len,
        };

        let source = Self {
            http,
            url,
            rt,
            total_len,
            pos: 0,
            shared,
        };

        // Pre-warm chunk 1 in the background
        source.spawn_prefetch(1);

        Ok((source, metrics))
    }

    fn fetch_chunk_blocking(&self, chunk_idx: u64) -> io::Result<Arc<Vec<u8>>> {
        if self.shared.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stream cancelled"));
        }

        if let Ok(mut cache) = self.shared.cache.lock() {
            if let Some(hit) = cache.get(&chunk_idx) {
                return Ok(Arc::clone(hit));
            }
        }

        let start = chunk_idx * (CHUNK_SIZE as u64);
        if start >= self.total_len {
            return Ok(Arc::new(Vec::new()));
        }
        let end = (start + CHUNK_SIZE as u64 - 1).min(self.total_len - 1);

        let http = self.http.clone();
        let url = self.url.clone();
        let shared = Arc::clone(&self.shared);

        let data = self.rt.block_on(async move {
            Self::fetch_range_with_retry(&http, &url, start, end, &shared).await
        })?;

        let arc = Arc::new(data);
        let chunk_end = start + arc.len() as u64;
        self.shared
            .highest_byte
            .fetch_max(chunk_end, Ordering::Relaxed);

        if let Ok(mut cache) = self.shared.cache.lock() {
            cache.put(chunk_idx, Arc::clone(&arc));
        }

        Ok(arc)
    }

    async fn fetch_range_with_retry(
        http: &reqwest::Client,
        url: &str,
        start: u64,
        end: u64,
        shared: &SharedStreamState,
    ) -> io::Result<Vec<u8>> {
        let mut last_err = None;
        for attempt in 0..3u64 {
            if shared.cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let res = http
                .get(url)
                .header(RANGE, format!("bytes={start}-{end}"))
                .send()
                .await;

            match res {
                Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 206 => {
                    match resp.bytes().await {
                        Ok(b) => return Ok(b.to_vec()),
                        Err(e) => last_err = Some(io::Error::new(io::ErrorKind::Other, e)),
                    }
                }
                Ok(resp) => {
                    let status = resp.status();
                    last_err = Some(io::Error::new(
                        io::ErrorKind::Other,
                        format!("HTTP {status} for range {start}-{end}"),
                    ));
                    if status.as_u16() == 403 || status.as_u16() == 410 {
                        break;
                    }
                }
                Err(e) => {
                    last_err = Some(io::Error::new(io::ErrorKind::Other, e));
                }
            }
            tokio::time::sleep(Duration::from_millis(120 * (attempt + 1))).await;
        }
        Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "range fetch failed")))
    }

    fn spawn_prefetch(&self, chunk_idx: u64) {
        let start = chunk_idx * (CHUNK_SIZE as u64);
        if start >= self.total_len || self.shared.cancelled.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(cache) = self.shared.cache.lock() {
            if cache.contains(&chunk_idx) {
                return;
            }
        }
        if let Ok(mut inflight) = self.shared.in_flight.lock() {
            if !inflight.insert(chunk_idx) {
                return;
            }
        }

        let end = (start + CHUNK_SIZE as u64 - 1).min(self.total_len - 1);
        let http = self.http.clone();
        let url = self.url.clone();
        let shared = Arc::clone(&self.shared);

        self.rt.spawn(async move {
            let res = Self::fetch_range_with_retry(&http, &url, start, end, &shared).await;
            if let Ok(data) = res {
                let chunk_end = start + data.len() as u64;
                shared.highest_byte.fetch_max(chunk_end, Ordering::Relaxed);
                if let Ok(mut cache) = shared.cache.lock() {
                    cache.put(chunk_idx, Arc::new(data));
                }
            }
            if let Ok(mut inflight) = shared.in_flight.lock() {
                inflight.remove(&chunk_idx);
            }
        });
    }
}

impl Read for HttpRangeAudioSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.total_len || buf.is_empty() {
            return Ok(0);
        }

        let chunk_idx = self.pos / (CHUNK_SIZE as u64);
        let offset_in_chunk = (self.pos % (CHUNK_SIZE as u64)) as usize;

        // Prefetch next two chunks proactively
        self.spawn_prefetch(chunk_idx + 1);
        self.spawn_prefetch(chunk_idx + 2);

        let chunk = self.fetch_chunk_blocking(chunk_idx)?;
        if offset_in_chunk >= chunk.len() {
            return Ok(0);
        }

        let avail = &chunk[offset_in_chunk..];
        let to_copy = avail.len().min(buf.len());
        buf[..to_copy].copy_from_slice(&avail[..to_copy]);
        self.pos += to_copy as u64;
        Ok(to_copy)
    }
}

impl symphonia::core::io::MediaSource for HttpRangeAudioSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.total_len)
    }
}

impl Seek for HttpRangeAudioSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let next_pos: i128 = match style {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::Current(delta) => (self.pos as i128) + (delta as i128),
            SeekFrom::End(delta) => (self.total_len as i128) + (delta as i128),
        };
        if next_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to a negative position",
            ));
        }
        self.pos = (next_pos as u64).min(self.total_len);
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AudioQuality;
    use crate::ytm::{client::YtmClient, stream::StreamResolver};
    use rodio::Source;

    #[test]
    #[ignore = "hits live YouTube endpoints"]
    fn live_decode_first_seconds() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let vid = std::env::var("YTM_TEST_VID").unwrap_or_else(|_| "9c5Td47bz0M".into());
        let client = YtmClient::new(None).unwrap();
        let resolver = StreamResolver::new(client.clone());
        let stream = rt.block_on(resolver.resolve(&vid, AudioQuality::High)).expect("resolve");
        let ext: &'static str = if stream.mime_type.starts_with("audio/webm") { "webm" } else { "m4a" };
        println!("{vid}: {} @ {} kbps via {}", stream.mime_type, stream.bitrate / 1000, stream.resolver_name);
        let (src, _m) = rt
            .block_on(HttpRangeAudioSource::open(
                client.http().clone(),
                stream.url.clone(),
                stream.content_length,
                rt.handle().clone(),
            ))
            .expect("open");
        // Decoder reads block on the runtime, so run it off the runtime thread.
        let handle = std::thread::spawn(move || {
            let dec = crate::audio::decoder::StreamDecoder::new(Box::new(src), ext, Some(48_000)).expect("decoder");
            let (sr, ch, dur) = (dec.sample_rate(), dec.channels(), dec.total_duration());
            let mut dec = dec;
            let n = dec.by_ref().take(sr as usize * ch as usize * 3).count();
            dec.try_seek(std::time::Duration::from_secs(90)).expect("seek to 1:30");
            let after = dec.take(sr as usize * ch as usize).count();
            assert!(after > 0, "no audio after seeking");
            (sr, ch, dur, n)
        });
        let (sr, ch, dur, n) = handle.join().expect("decode thread");
        if let Ok(dir) = std::env::var("YTM_DUMP_DIR") {
            // Dump 10s of decoder output + the source URL for offline comparison.
            for (rate, name) in [(None, "ours"), (Some(48_000), "ours48")] {
                let (src, _m) = rt
                    .block_on(HttpRangeAudioSource::open(client.http().clone(), stream.url.clone(), stream.content_length, rt.handle().clone()))
                    .expect("reopen");
                let samples: Vec<f32> = std::thread::spawn(move || {
                    let dec = crate::audio::decoder::StreamDecoder::new(Box::new(src), ext, rate).expect("decoder");
                    let n = dec.sample_rate() as usize * dec.channels() as usize * 10;
                    dec.take(n).collect()
                })
                .join()
                .unwrap();
                let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                std::fs::write(format!("{dir}/{name}.f32"), bytes).unwrap();
            }
            std::fs::write(format!("{dir}/url.txt"), &stream.url).unwrap();
        }
        println!("{vid}: {sr} Hz x{ch}, duration {dur:?}, decoded {n} samples");
        assert!(n > 0);
    }
}
