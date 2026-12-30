//! The tray belongs to the one native window. A hidden window still receives
//! clicks, even when the system suspends its regular repaint requests.
use crate::{Desktop, app_menu::Action, egui, single_instance, updates::Updates};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

pub(crate) const LABEL: &str = if cfg!(target_os = "macos") {
    "Show menu bar icon"
} else {
    "Show system tray icon"
};
#[cfg(windows)]
pub(crate) const MINIMIZE: &str = "Minimize to tray on close";
const ICON: &str = "ruca";
const OPEN: &str = "ruca-open";
const SETTINGS: &str = "ruca-settings";
const CHECK: &str = "ruca-check";
const ALL: &str = "ruca-quit-all";
const QUIT: &str = "ruca-quit";
const ATTENTION: &str = "Ruca – activity waiting";

#[derive(Clone, Copy, PartialEq)]
enum Request {
    Show,
    Menu(Action),
}

fn request(id: &str) -> Option<Request> {
    Some(match id {
        OPEN => Request::Show,
        SETTINGS => Request::Menu(Action::Settings),
        CHECK => Request::Menu(Action::Updates),
        ALL => Request::Menu(Action::QuitAll),
        QUIT => Request::Menu(Action::Quit),
        _ => return None,
    })
}

fn icon(attention: bool) -> io::Result<Icon> {
    let image = image::load_from_memory_with_format(
        include_bytes!("../assets/ruca.png"),
        image::ImageFormat::Png,
    )
    .map_err(io::Error::other)?;
    let mut pixels = image
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    if attention {
        // Keep the same silhouette even at the smallest system icon size.
        for pixel in pixels.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            if r.max(g).max(b) > 110 {
                pixel.0 = [255, 185, 55, a];
            }
        }
    }
    Icon::from_rgba(pixels.into_raw(), 32, 32).map_err(io::Error::other)
}

fn create() -> io::Result<TrayIcon> {
    let menu = Menu::new();
    for (id, label, enabled) in [
        (OPEN, "Open Ruca", true),
        (SETTINGS, "Settings…", true),
        (CHECK, "Check for Updates…", Updates::configured()),
        (ALL, "Quit Completely…", true),
        (QUIT, "Quit Ruca", true),
    ] {
        if id == ALL {
            menu.append(&PredefinedMenuItem::separator())
                .map_err(io::Error::other)?;
        }
        menu.append(&MenuItem::with_id(id, label, enabled, None))
            .map_err(io::Error::other)?;
    }
    TrayIconBuilder::new()
        .with_id(ICON)
        .with_tooltip("Ruca")
        .with_icon(icon(false)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .build()
        .map_err(|e| io::Error::other(e.to_string()))
}

#[derive(Default)]
pub(super) struct Tray {
    icon: Option<TrayIcon>,
    heard: Option<mpsc::Receiver<(u64, Request)>>,
    /// AppKit/Win32 callbacks outlive a disabled or rebuilt tray icon.
    /// Even generations are disabled and queued requests must match.
    generation: Arc<AtomicU64>,
    checked: Option<Instant>,
    pub(super) unavailable: bool,
    amber: bool,
    #[cfg(windows)]
    pub(super) quitting: bool,
}

impl Tray {
    fn listen(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let (send, heard) = mpsc::sync_channel(16);
        self.heard = Some(heard);
        let ctx = ctx.clone();
        #[cfg(windows)]
        let native = {
            use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            frame
                .window_handle()
                .ok()
                .and_then(|handle| match handle.as_raw() {
                    RawWindowHandle::Win32(win) => Some(win.hwnd.get()),
                    _ => None,
                })
        };
        #[cfg(not(windows))]
        let _ = frame;
        let generation = self.generation.clone();
        let wake = move |event| {
            let ticket = generation.load(Ordering::Acquire);
            if ticket % 2 == 1
                && send.try_send((ticket, event)).is_ok()
                && generation.load(Ordering::Acquire) == ticket
            {
                #[cfg(windows)]
                if let Some(hwnd) = native {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, ShowWindowAsync,
                    };
                    // SAFETY: the handle was published by this frame. The tray lives only
                    // until the window shuts down. Do not wait for its message loop here.
                    unsafe {
                        let hwnd = hwnd as _;
                        if IsIconic(hwnd) != 0 {
                            ShowWindowAsync(hwnd, SW_RESTORE);
                        } else if IsWindowVisible(hwnd) == 0 {
                            ShowWindowAsync(hwnd, SW_SHOW);
                        }
                    }
                }
                ctx.request_repaint();
            }
        };
        let pick = wake.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(choice) = request(&event.id.0) {
                pick(choice);
            }
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if !cfg!(target_os = "macos")
                && matches!(event, TrayIconEvent::Click {
                id, button: MouseButton::Left, button_state: MouseButtonState::Up, ..
            } if id.0 == ICON)
            {
                wake(Request::Show);
            }
        }));
    }

    fn enabled(&self, on: bool) {
        let generation = self.generation.load(Ordering::Acquire);
        if (generation % 2 == 1) != on {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn requested(&self) -> Option<Request> {
        let current = self.generation.load(Ordering::Acquire);
        self.heard
            .as_ref()?
            .try_iter()
            .find_map(|(ticket, request)| (ticket % 2 == 1 && ticket == current).then_some(request))
    }

    fn set_attention(&mut self, amber: bool) {
        if amber != self.amber
            && let Some(tray) = &self.icon
            && let Ok(image) = icon(amber)
            && tray.set_icon(Some(image)).is_ok()
        {
            let _ = tray.set_tooltip(Some(if amber { ATTENTION } else { "Ruca" }));
            self.amber = amber;
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.enabled(false);
    }
}

impl Desktop {
    /// Only the eframe entry point calls this. Tests never put an icon on the user's desktop.
    pub(super) fn tray_frame(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if !self.settings.show_tray {
            self.tray.enabled(false);
            self.tray.icon = None;
            if let Some(queue) = &self.tray.heard {
                while queue.try_recv().is_ok() {}
            }
            self.tray.unavailable = false;
            self.tray.amber = false;
            self.tray.checked = None;
            return;
        }
        if self.tray.heard.is_none() {
            self.tray.listen(ctx, frame);
        }
        if self.tray.icon.is_none() && !self.tray.unavailable {
            self.tray.icon = create().ok();
            self.tray.unavailable = self.tray.icon.is_none();
            self.tray.enabled(!self.tray.unavailable);
        }
        if self.tray.icon.is_none() {
            return;
        }
        if let Some(request) = self.tray.requested() {
            single_instance::bring_forward(ctx);
            if let Request::Menu(action) = request {
                self.apply_menu_action(ctx, action);
            }
            ctx.request_repaint();
        }
        if self
            .tray
            .checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.tray.checked = Some(Instant::now());
            let waiting = self
                .benches
                .values()
                .flat_map(|tabs| tabs.terminals())
                .flat_map(|split| split.leaves())
                .any(|t| t.needs_you())
                || self
                    .native_threads(None)
                    .any(|(t, _)| t.status == "Needs attention")
                || self
                    .unopened_agents()
                    .any(|(_, _, row)| row.status == "Needs attention")
                || self.bot_needs() > 0;
            self.tray.set_attention(waiting);
        }
    }

    #[cfg(windows)]
    pub(super) fn closes_to_tray(&self) -> bool {
        self.settings.show_tray
            && self.settings.minimize_to_tray
            && self.tray.icon.is_some()
            && !self.tray.quitting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_entries_include_distinct_ways_to_quit() {
        assert!(request("unknown").is_none());
        assert!(request(OPEN) == Some(Request::Show));
        assert!(request(CHECK) == Some(Request::Menu(Action::Updates)));
        assert!(request(ALL) == Some(Request::Menu(Action::QuitAll)));
        assert!(request(QUIT) == Some(Request::Menu(Action::Quit)));
    }

    #[test]
    fn a_tray_event_cannot_outlive_the_icon_that_received_it() {
        let mut tray = Tray::default();
        let (send, heard) = mpsc::sync_channel(4);
        tray.heard = Some(heard);
        tray.enabled(true);
        send.send((1, Request::Menu(Action::Quit))).unwrap();
        tray.enabled(false);
        send.send((2, Request::Menu(Action::Quit))).unwrap();
        tray.enabled(true);
        send.send((3, Request::Show)).unwrap();
        assert!(tray.requested() == Some(Request::Show));
        assert!(tray.requested().is_none());
    }

    #[test]
    fn a_saved_profile_from_before_the_tray_gets_its_icon() {
        let old: crate::state::Settings = serde_json::from_str("{}").unwrap();
        assert!(old.show_tray);
        #[cfg(windows)]
        assert!(!old.minimize_to_tray);
        let off: crate::state::Settings = serde_json::from_str(r#"{"show_tray":false}"#).unwrap();
        assert!(!off.show_tray);
    }
}
