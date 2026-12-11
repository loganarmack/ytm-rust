use crossbeam_channel::{Receiver, unbounded};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleWindow,
    PlayPause,
    Next,
    Previous,
    Quit,
}

pub struct TrayManager {
    _tray: TrayIcon,
    rx: Receiver<TrayAction>,
    play_pause_item: MenuItem,
}

impl TrayManager {
    pub fn new(ctx: egui::Context) -> anyhow::Result<Self> {
        let (tx, rx) = unbounded::<TrayAction>();

        let show_item = MenuItem::new("Show / Hide Window", true, None);
        let play_pause_item = MenuItem::new("Play / Pause", true, None);
        let next_item = MenuItem::new("Next Track", true, None);
        let prev_item = MenuItem::new("Previous Track", true, None);
        let quit_item = MenuItem::new("Quit YTM Rust", true, None);

        let show_id = show_item.id().clone();
        let play_id = play_pause_item.id().clone();
        let next_id = next_item.id().clone();
        let prev_id = prev_item.id().clone();
        let quit_id = quit_item.id().clone();

        let menu = Menu::new();
        menu.append(&show_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&prev_item)?;
        menu.append(&play_pause_item)?;
        menu.append(&next_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&quit_item)?;

        let icon = build_ytm_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("YTM Rust")
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()?;

        let tx_menu = tx.clone();
        let ctx_menu = ctx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = if event.id == show_id {
                Some(TrayAction::ToggleWindow)
            } else if event.id == play_id {
                Some(TrayAction::PlayPause)
            } else if event.id == next_id {
                Some(TrayAction::Next)
            } else if event.id == prev_id {
                Some(TrayAction::Previous)
            } else if event.id == quit_id {
                Some(TrayAction::Quit)
            } else {
                None
            };
            if let Some(act) = action {
                let _ = tx_menu.send(act);
                ctx_menu.request_repaint();
            }
        }));

        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = tx.send(TrayAction::ToggleWindow);
                ctx.request_repaint();
            }
        }));

        Ok(Self {
            _tray: tray,
            rx,
            play_pause_item,
        })
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        while let Ok(a) = self.rx.try_recv() {
            out.push(a);
        }
        out
    }

    pub fn set_playing_label(&self, is_playing: bool) {
        self.play_pause_item
            .set_text(if is_playing { "Pause" } else { "Play" });
    }

    pub fn set_tooltip(&self, text: &str) {
        let _ = self._tray.set_tooltip(Some(text));
    }
}

/// Tray icon: the app icon artwork, pre-rendered at 32 px for crispness.
pub fn build_ytm_icon() -> anyhow::Result<Icon> {
    let img = image::load_from_memory(include_bytes!("../../assets/icon-32.png"))?.into_rgba8();
    let (w, h) = img.dimensions();
    Ok(Icon::from_rgba(img.into_raw(), w, h)?)
}
