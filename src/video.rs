//! Music-video playback through libmpv (loaded at run time from
//! `libmpv-2.dll`, next to the exe or on PATH). mpv only decodes the picture
//! (no audio: the audio engine stays the clock); a worker thread renders each
//! frame in software into an image the UI shows like any other texture.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context as _, Result};
use crossbeam_channel::{select, unbounded, Receiver, Sender};

const DLL: &str = "libmpv-2.dll";

const MPV_FORMAT_DOUBLE: c_int = 5;
const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_END_FILE_REASON_ERROR: c_int = 4;
const RENDER_PARAM_INVALID: c_int = 0;
const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_SW_SIZE: c_int = 17;
const RENDER_PARAM_SW_FORMAT: c_int = 18;
const RENDER_PARAM_SW_STRIDE: c_int = 19;
const RENDER_PARAM_SW_POINTER: c_int = 20;
const RENDER_UPDATE_FRAME: u64 = 1;
/// Largest frame we render (software scaling cost grows with area).
const MAX_W: u32 = 1920;
const MAX_H: u32 = 1080;

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEndFile {
    reason: c_int,
    error: c_int,
}

type UpdateFn = unsafe extern "C" fn(*mut c_void);

struct Lib {
    _lib: libloading::Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(*mut c_void, *mut *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
    wait_event: unsafe extern "C" fn(*mut c_void, f64) -> *mut MpvEvent,
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    rc_create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut RenderParam) -> c_int,
    rc_set_update_callback: unsafe extern "C" fn(*mut c_void, Option<UpdateFn>, *mut c_void),
    rc_update: unsafe extern "C" fn(*mut c_void) -> u64,
    rc_render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    rc_free: unsafe extern "C" fn(*mut c_void),
}

impl Lib {
    fn load() -> Result<Self> {
        let beside_exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join(DLL)))
            .filter(|p| p.is_file());
        // SAFETY: loading libmpv runs only its own initialisers.
        let lib = unsafe {
            match beside_exe {
                Some(p) => libloading::Library::new(p),
                None => libloading::Library::new(DLL),
            }
        }
        .with_context(|| format!("{DLL} not found (put it next to ytm-rust.exe)"))?;
        // SAFETY: symbol types match mpv/client.h and mpv/render.h (API 2.x).
        unsafe {
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes()).with_context(|| format!("libmpv lacks {}", $name))?
                };
            }
            Ok(Self {
                create: sym!("mpv_create"),
                initialize: sym!("mpv_initialize"),
                set_option_string: sym!("mpv_set_option_string"),
                set_property_string: sym!("mpv_set_property_string"),
                command: sym!("mpv_command"),
                get_property: sym!("mpv_get_property"),
                wait_event: sym!("mpv_wait_event"),
                error_string: sym!("mpv_error_string"),
                terminate_destroy: sym!("mpv_terminate_destroy"),
                rc_create: sym!("mpv_render_context_create"),
                rc_set_update_callback: sym!("mpv_render_context_set_update_callback"),
                rc_update: sym!("mpv_render_context_update"),
                rc_render: sym!("mpv_render_context_render"),
                rc_free: sym!("mpv_render_context_free"),
                _lib: lib,
            })
        }
    }

    fn err(&self, code: c_int) -> String {
        // SAFETY: mpv returns a static string for any error code.
        unsafe { CStr::from_ptr((self.error_string)(code)).to_string_lossy().into_owned() }
    }
}

enum Cmd {
    Load { url: String, user_agent: Option<String>, start: f64, paused: bool },
    Stop,
    Seek(f64),
    Pause(bool),
    Speed(f64),
    Size(u32, u32),
}

#[derive(Default)]
struct Shared {
    frame: Mutex<Option<egui::ColorImage>>,
    /// mpv's playback position (f64 bits), NaN when nothing is loaded.
    time_pos: AtomicU64,
    loaded: AtomicBool,
    error: Mutex<Option<String>>,
}

/// Handle to the video worker. Dropping it shuts mpv down.
pub struct VideoPlayer {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    size: (u32, u32),
    last_speed: f64,
}

impl VideoPlayer {
    /// Load libmpv and start the worker. Fails when the DLL is missing.
    pub fn new(ctx: egui::Context) -> Result<Self> {
        let lib = Lib::load()?;
        let (tx, rx) = unbounded();
        let shared = Arc::new(Shared::default());
        shared.time_pos.store(f64::NAN.to_bits(), Ordering::Relaxed);
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("video".into())
            .spawn(move || match Worker::new(lib, sh, ctx) {
                Ok(mut w) => {
                    let _ = ready_tx.send(Ok(()));
                    w.run(rx);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        ready_rx.recv().map_err(|_| anyhow!("video thread died"))??;
        Ok(Self { tx, shared, size: (0, 0), last_speed: 1.0 })
    }

    pub fn load(&mut self, url: String, user_agent: Option<String>, start: f64, paused: bool) {
        self.shared.loaded.store(false, Ordering::Relaxed);
        self.shared.time_pos.store(f64::NAN.to_bits(), Ordering::Relaxed);
        *self.shared.error.lock().unwrap() = None;
        self.last_speed = 1.0;
        let _ = self.tx.send(Cmd::Load { url, user_agent, start, paused });
    }

    pub fn stop(&mut self) {
        self.shared.loaded.store(false, Ordering::Relaxed);
        self.shared.time_pos.store(f64::NAN.to_bits(), Ordering::Relaxed);
        *self.shared.frame.lock().unwrap() = None;
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(Cmd::Seek(secs));
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(Cmd::Pause(paused));
    }

    pub fn set_speed(&mut self, speed: f64) {
        if (speed - self.last_speed).abs() > 0.001 {
            self.last_speed = speed;
            let _ = self.tx.send(Cmd::Speed(speed));
        }
    }

    /// Render frames at this size (physical pixels); mpv letterboxes into it.
    pub fn set_size(&mut self, w: u32, h: u32) {
        let scale = (MAX_W as f32 / w.max(1) as f32).min(MAX_H as f32 / h.max(1) as f32).min(1.0);
        let size = (((w as f32 * scale) as u32).max(2), ((h as f32 * scale) as u32).max(2));
        if size != self.size {
            self.size = size;
            let _ = self.tx.send(Cmd::Size(size.0, size.1));
        }
    }

    /// The newest frame, if one arrived since the last call.
    pub fn take_frame(&self) -> Option<egui::ColorImage> {
        self.shared.frame.lock().unwrap().take()
    }

    /// Where mpv is in the video (seconds), once it has loaded.
    pub fn position(&self) -> Option<f64> {
        let t = f64::from_bits(self.shared.time_pos.load(Ordering::Relaxed));
        (self.shared.loaded.load(Ordering::Relaxed) && t.is_finite()).then_some(t)
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }
}

struct Worker {
    lib: Lib,
    mpv: *mut c_void,
    rc: *mut c_void,
    shared: Arc<Shared>,
    ctx: egui::Context,
    update_rx: Receiver<()>,
    /// Owned by the update callback; freed after the render context.
    update_tx: *mut Sender<()>,
    size: (u32, u32),
    buf: Vec<u8>,
    active: bool,
}

unsafe extern "C" fn on_update(data: *mut c_void) {
    // SAFETY: `data` is the boxed Sender that outlives the render context.
    let tx = unsafe { &*(data as *const Sender<()>) };
    let _ = tx.try_send(());
}

impl Worker {
    fn new(lib: Lib, shared: Arc<Shared>, ctx: egui::Context) -> Result<Self> {
        // SAFETY: plain libmpv setup; handles stay on this thread.
        unsafe {
            let mpv = (lib.create)();
            if mpv.is_null() {
                return Err(anyhow!("mpv_create failed"));
            }
            let opts = [
                ("vo", "libmpv"),
                ("audio", "no"),
                ("hwdec", "auto-copy"),
                ("keep-open", "yes"),
                ("idle", "yes"),
                ("ytdl", "no"),
                ("terminal", "no"),
                ("input-default-bindings", "no"),
                ("sid", "no"),
                ("cache", "yes"),
                ("demuxer-max-bytes", "64MiB"),
                ("video-sync", "display-desync"),
            ];
            for (k, v) in opts {
                let (k, v) = (CString::new(k)?, CString::new(v)?);
                (lib.set_option_string)(mpv, k.as_ptr(), v.as_ptr());
            }
            let rc = (lib.initialize)(mpv);
            if rc < 0 {
                (lib.terminate_destroy)(mpv);
                return Err(anyhow!("mpv_initialize: {}", lib.err(rc)));
            }
            let api = CString::new("sw")?;
            let mut params = [
                RenderParam { kind: RENDER_PARAM_API_TYPE, data: api.as_ptr() as *mut c_void },
                RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
            ];
            let mut render: *mut c_void = std::ptr::null_mut();
            let rc = (lib.rc_create)(&mut render, mpv, params.as_mut_ptr());
            if rc < 0 {
                (lib.terminate_destroy)(mpv);
                return Err(anyhow!("mpv render context: {}", lib.err(rc)));
            }
            let (utx, urx) = crossbeam_channel::bounded(1);
            let update_tx = Box::into_raw(Box::new(utx));
            (lib.rc_set_update_callback)(render, Some(on_update), update_tx as *mut c_void);
            Ok(Self {
                lib,
                mpv,
                rc: render,
                shared,
                ctx,
                update_rx: urx,
                update_tx,
                size: (0, 0),
                buf: Vec::new(),
                active: false,
            })
        }
    }

    fn set_prop(&self, name: &str, value: &str) {
        let (Ok(k), Ok(v)) = (CString::new(name), CString::new(value)) else { return };
        // SAFETY: valid handle and NUL-terminated strings.
        let rc = unsafe { (self.lib.set_property_string)(self.mpv, k.as_ptr(), v.as_ptr()) };
        if rc < 0 {
            tracing::debug!("mpv set {name}={value}: {}", self.lib.err(rc));
        }
    }

    fn command(&self, args: &[&str]) {
        let owned: Vec<CString> = args.iter().filter_map(|a| CString::new(*a).ok()).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // SAFETY: NULL-terminated array of valid strings, alive for the call.
        let rc = unsafe { (self.lib.command)(self.mpv, ptrs.as_mut_ptr()) };
        if rc < 0 {
            tracing::debug!("mpv {}: {}", args[0], self.lib.err(rc));
        }
    }

    fn run(&mut self, rx: Receiver<Cmd>) {
        loop {
            select! {
                recv(rx) -> cmd => match cmd {
                    Ok(cmd) => self.handle(cmd),
                    Err(_) => break,
                },
                recv(self.update_rx) -> _ => self.render(false),
                default(Duration::from_millis(40)) => {}
            }
            self.drain_events();
            self.publish_time();
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Load { url, user_agent, start, paused } => {
                self.set_prop("user-agent", user_agent.as_deref().unwrap_or(""));
                self.set_prop("start", &format!("{start:.3}"));
                self.set_prop("pause", if paused { "yes" } else { "no" });
                self.set_prop("speed", "1");
                self.command(&["loadfile", &url, "replace"]);
                self.active = true;
            }
            Cmd::Stop => {
                self.command(&["stop"]);
                self.active = false;
            }
            Cmd::Seek(t) => self.command(&["seek", &format!("{t:.3}"), "absolute+exact"]),
            Cmd::Pause(p) => self.set_prop("pause", if p { "yes" } else { "no" }),
            Cmd::Speed(s) => self.set_prop("speed", &format!("{s:.4}")),
            Cmd::Size(w, h) => {
                self.size = (w, h);
                self.render(true);
            }
        }
    }

    fn drain_events(&mut self) {
        loop {
            // SAFETY: valid handle; the event stays valid until the next call.
            let ev = unsafe { &*(self.lib.wait_event)(self.mpv, 0.0) };
            match ev.event_id {
                MPV_EVENT_NONE => break,
                MPV_EVENT_FILE_LOADED => {
                    self.shared.loaded.store(true, Ordering::Relaxed);
                }
                MPV_EVENT_END_FILE if !ev.data.is_null() => {
                    // SAFETY: END_FILE carries an mpv_event_end_file.
                    let end = unsafe { &*(ev.data as *const MpvEndFile) };
                    if end.reason == MPV_END_FILE_REASON_ERROR {
                        let msg = self.lib.err(end.error);
                        tracing::warn!("Video failed to play: {msg}");
                        *self.shared.error.lock().unwrap() = Some(msg);
                        self.shared.loaded.store(false, Ordering::Relaxed);
                    }
                }
                _ => {}
            }
        }
    }

    fn publish_time(&self) {
        let mut t = f64::NAN;
        if self.active {
            let name = c"time-pos";
            // SAFETY: DOUBLE format writes one f64.
            let rc = unsafe {
                (self.lib.get_property)(self.mpv, name.as_ptr(), MPV_FORMAT_DOUBLE, &mut t as *mut f64 as *mut c_void)
            };
            if rc < 0 {
                t = f64::NAN;
            }
        }
        self.shared.time_pos.store(t.to_bits(), Ordering::Relaxed);
    }

    /// Draw the current frame into an image for the UI.
    fn render(&mut self, force: bool) {
        // SAFETY: render context is valid on this thread.
        let flags = unsafe { (self.lib.rc_update)(self.rc) };
        let (w, h) = self.size;
        if !self.active || w == 0 || h == 0 || (!force && flags & RENDER_UPDATE_FRAME == 0) {
            return;
        }
        let stride = (w as usize * 4).div_ceil(64) * 64;
        let need = stride * h as usize + 64;
        if self.buf.len() < need {
            self.buf.resize(need, 0);
        }
        let off = self.buf.as_ptr().align_offset(64);
        let ptr = self.buf[off..].as_mut_ptr();
        let mut size = [w as c_int, h as c_int];
        let mut stride_v = stride;
        let fmt = c"rgb0";
        let mut params = [
            RenderParam { kind: RENDER_PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            RenderParam { kind: RENDER_PARAM_SW_FORMAT, data: fmt.as_ptr() as *mut c_void },
            RenderParam { kind: RENDER_PARAM_SW_STRIDE, data: &mut stride_v as *mut usize as *mut c_void },
            RenderParam { kind: RENDER_PARAM_SW_POINTER, data: ptr as *mut c_void },
            RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        // SAFETY: buffer holds stride*h bytes at a 64-byte-aligned pointer.
        let rc = unsafe { (self.lib.rc_render)(self.rc, params.as_mut_ptr()) };
        if rc < 0 {
            tracing::debug!("mpv render: {}", self.lib.err(rc));
            return;
        }
        let src = &self.buf[off..off + stride * h as usize];
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for row in src.chunks_exact(stride) {
            pixels.extend(
                row[..w as usize * 4]
                    .chunks_exact(4)
                    .map(|p| egui::Color32::from_rgb(p[0], p[1], p[2])),
            );
        }
        let img = egui::ColorImage { size: [w as usize, h as usize], pixels };
        *self.shared.frame.lock().unwrap() = Some(img);
        self.ctx.request_repaint();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // SAFETY: free the render context before the core, then the callback's sender.
        unsafe {
            (self.lib.rc_free)(self.rc);
            (self.lib.terminate_destroy)(self.mpv);
            drop(Box::from_raw(self.update_tx));
        }
    }
}

/// Map a time in the song's audio to the matching time in its video.
/// No segments: the video is the same recording (identical timing).
pub fn audio_to_video_secs(segments: &[crate::ytm::types::VideoSegment], audio_secs: f64) -> f64 {
    if segments.is_empty() {
        return audio_secs;
    }
    let ms = (audio_secs * 1000.0).max(0.0) as u64;
    for s in segments {
        if ms < s.audio_ms {
            // In a gap before this segment: hold at its start.
            return s.video_ms as f64 / 1000.0;
        }
        if ms < s.audio_ms + s.dur_ms {
            return (s.video_ms + (ms - s.audio_ms)) as f64 / 1000.0;
        }
    }
    let last = segments.last().unwrap();
    (last.video_ms + last.dur_ms + (ms - last.audio_ms - last.dur_ms)) as f64 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ytm::types::VideoSegment;

    #[test]
    fn maps_song_time_into_video_segments() {
        let segs = vec![
            VideoSegment { audio_ms: 193, video_ms: 0, dur_ms: 169_266 },
            VideoSegment { audio_ms: 169_500, video_ms: 179_392, dur_ms: 34_912 },
        ];
        assert_eq!(audio_to_video_secs(&segs, 0.1), 0.0);
        assert!((audio_to_video_secs(&segs, 10.193) - 10.0).abs() < 1e-6);
        assert!((audio_to_video_secs(&segs, 170.5) - 180.392).abs() < 1e-6);
        assert_eq!(audio_to_video_secs(&[], 42.0), 42.0);
    }
}
