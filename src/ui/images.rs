use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::mpsc::{Receiver, Sender, channel};

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use lru::LruCache;
use tokio::runtime::Handle;

const MAX_CACHED_TEXTURES: usize = 80;
const MAX_THUMB_DIM: u32 = 224;

struct LoadedImage {
    url: String,
    image: ColorImage,
}

/// Bounded LRU thumbnail cache that downscales artwork before GPU upload
/// to keep total UI memory footprint minimal.
pub struct ImageCache {
    textures: LruCache<String, TextureHandle>,
    in_flight: HashSet<String>,
    failed: HashSet<String>,
    tx: Sender<LoadedImage>,
    rx: Receiver<LoadedImage>,
    http: reqwest::Client,
    rt: Handle,
}

impl ImageCache {
    pub fn new(http: reqwest::Client, rt: Handle) -> Self {
        let (tx, rx) = channel();
        Self {
            textures: LruCache::new(NonZeroUsize::new(MAX_CACHED_TEXTURES).unwrap()),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            tx,
            rx,
            http,
            rt,
        }
    }

    pub fn poll_uploads(&mut self, ctx: &Context) {
        while let Ok(item) = self.rx.try_recv() {
            self.in_flight.remove(&item.url);
            let handle =
                ctx.load_texture(item.url.clone(), item.image, TextureOptions::LINEAR);
            self.textures.put(item.url, handle);
        }
    }

    pub fn get_or_fetch(&mut self, ctx: &Context, url: &str) -> Option<TextureHandle> {
        if let Some(tex) = self.textures.get(url) {
            return Some(tex.clone());
        }
        if self.in_flight.contains(url) || self.failed.contains(url) {
            return None;
        }
        if self.in_flight.len() >= 12 {
            return None;
        }

        self.in_flight.insert(url.to_string());
        let url_owned = url.to_string();
        let http = self.http.clone();
        let tx = self.tx.clone();
        let ctx_clone = ctx.clone();

        self.rt.spawn(async move {
            if let Ok(resp) = http
                .get(&url_owned)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        let decoded = tokio::task::spawn_blocking(move || {
                            let img = image::load_from_memory(&bytes).ok()?;
                            let resized = if img.width() > MAX_THUMB_DIM || img.height() > MAX_THUMB_DIM {
                                img.resize(MAX_THUMB_DIM, MAX_THUMB_DIM, FilterType::Triangle)
                            } else {
                                img
                            };
                            let rgba = resized.to_rgba8();
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
                        })
                        .await
                        .ok()
                        .flatten();

                        if let Some(color_image) = decoded {
                            let _ = tx.send(LoadedImage {
                                url: url_owned,
                                image: color_image,
                            });
                            ctx_clone.request_repaint();
                            return;
                        }
                    }
                }
            }
        });

        None
    }
}
