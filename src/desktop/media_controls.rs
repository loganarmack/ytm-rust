use std::ffi::c_void;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKeyAction {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    SeekTo(Duration),
}

pub struct MediaSession {
    controls: MediaControls,
    rx: Receiver<MediaKeyAction>,
}

impl MediaSession {
    pub fn attach(cc: &eframe::CreationContext<'_>, ctx: egui::Context) -> Option<Self> {
        let hwnd = extract_hwnd(cc);
        let config = PlatformConfig {
            dbus_name: "ytm_rust",
            display_name: "YTM Rust",
            hwnd,
        };

        let mut controls = match MediaControls::new(config) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("Could not initialize Windows SMTC media controls: {e:?}");
                return None;
            }
        };

        let (tx, rx) = unbounded::<MediaKeyAction>();
        if let Err(e) = controls.attach(move |event: MediaControlEvent| {
            let mapped = match event {
                MediaControlEvent::Play => Some(MediaKeyAction::Play),
                MediaControlEvent::Pause => Some(MediaKeyAction::Pause),
                MediaControlEvent::Toggle => Some(MediaKeyAction::Toggle),
                MediaControlEvent::Next => Some(MediaKeyAction::Next),
                MediaControlEvent::Previous => Some(MediaKeyAction::Previous),
                MediaControlEvent::Stop => Some(MediaKeyAction::Stop),
                MediaControlEvent::SetPosition(MediaPosition(pos)) => {
                    Some(MediaKeyAction::SeekTo(pos))
                }
                _ => None,
            };
            if let Some(act) = mapped {
                let _ = tx.send(act);
                ctx.request_repaint();
            }
        }) {
            tracing::warn!("Failed attaching SMTC event handler: {e:?}");
            return None;
        }

        Some(Self { controls, rx })
    }

    pub fn poll_actions(&self) -> Vec<MediaKeyAction> {
        let mut out = Vec::new();
        while let Ok(a) = self.rx.try_recv() {
            out.push(a);
        }
        out
    }

    pub fn update_metadata(
        &mut self,
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration_secs: Option<u64>,
        cover_url: Option<&str>,
    ) {
        let _ = self.controls.set_metadata(MediaMetadata {
            title: Some(title),
            artist: Some(artist),
            album,
            duration: duration_secs.map(Duration::from_secs),
            cover_url,
        });
    }

    pub fn update_playback(&mut self, is_playing: bool, is_stopped: bool, pos_secs: f64) {
        let progress = Some(MediaPosition(Duration::from_secs_f64(pos_secs.max(0.0))));
        let state = if is_stopped {
            MediaPlayback::Stopped
        } else if is_playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        };
        let _ = self.controls.set_playback(state);
    }
}

#[cfg(target_os = "windows")]
fn extract_hwnd(cc: &eframe::CreationContext<'_>) -> Option<*mut c_void> {
    let handle = cc.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as *mut c_void),
        _ => None,
    }
}

#[cfg(not(target_os = "windows"))]
fn extract_hwnd(_cc: &eframe::CreationContext<'_>) -> Option<*mut c_void> {
    None
}
