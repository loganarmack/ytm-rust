#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod config;
mod desktop;
mod ui;
mod video;
mod ytm;

use eframe::egui;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Window title; also how a second launch finds the running copy.
const WINDOW_TITLE: &str = "YTM Rust";
/// Rotate the log once it passes this size (keeps one previous file).
const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;

fn main() -> eframe::Result<()> {
    // Scripted screenshot runs are throwaway instances: no log file, and they
    // may run alongside the real app.
    let dev_shot = std::env::var_os("YTM_SHOT_DIR").is_some();
    init_logging(!dev_shot);
    if !dev_shot && !single_instance::acquire() {
        single_instance::focus_existing(WINDOW_TITLE);
        return Ok(());
    }

    let icon_data = build_window_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([840.0, 560.0])
            .with_icon(icon_data)
            // Borderless: the app draws its own window controls and drag areas.
            .with_decorations(false),
        ..Default::default()
    };

    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(|cc| Ok(Box::new(app::YtmApp::new(cc)))),
    )
}

fn build_window_icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .expect("bundled icon decodes")
        .into_rgba8();
    let (width, height) = img.dimensions();
    egui::IconData { rgba: img.into_raw(), width, height }
}

/// Log to stderr and, for real runs, to `logs/ytm-rust.log` in the app's data
/// folder (the release build has no console). Panics are logged before the
/// process aborts, so crashes leave a trace.
fn init_logging(to_file: bool) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file = to_file.then(open_log_file).flatten();
    let path_note = file.as_ref().map(|(_, p)| p.display().to_string());
    let file_layer = file.map(|(f, _)| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(f))
    });
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(file_layer)
        .init();
    if let Some(p) = path_note {
        tracing::info!("ytm-rust {} starting; logging to {p}", env!("CARGO_PKG_VERSION"));
    }
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        tracing::error!("PANIC: {info}\n{bt}");
    }));
}

fn open_log_file() -> Option<(std::fs::File, std::path::PathBuf)> {
    let dir = config::AppConfig::data_dir().ok()?.join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("ytm-rust.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
        let _ = std::fs::rename(&path, dir.join("ytm-rust.old.log"));
    }
    let f = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    Some((f, path))
}

/// One copy at a time: a second launch brings the running window forward
/// instead of starting another player (two copies means doubled audio).
mod single_instance {
    #[cfg(windows)]
    pub fn acquire() -> bool {
        use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = "Local\\ytm-rust-single-instance\0".encode_utf16().collect();
        // SAFETY: valid NUL-terminated name. The handle is deliberately leaked:
        // the mutex must live as long as the process.
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            !(handle.is_null() || GetLastError() == ERROR_ALREADY_EXISTS)
        }
    }

    #[cfg(windows)]
    pub fn focus_existing(title: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: plain Win32 calls on a window handle we just looked up.
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if hwnd.is_null() {
                return;
            }
            ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hwnd);
        }
        tracing::info!("Another copy is already running; focused it instead");
    }

    #[cfg(not(windows))]
    pub fn acquire() -> bool {
        true
    }

    #[cfg(not(windows))]
    pub fn focus_existing(_title: &str) {}
}
