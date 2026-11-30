//! The browser tab: a page inside the window where that is tried, and a window of its own
//! elsewhere.

use eframe::egui;
use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use url::Url;
use wry::{NewWindowResponse, WebViewBuilder};

fn address(input: &str) -> io::Result<Url> {
    let parsed = Url::parse(input.trim()).map_err(io::Error::other)?;
    if input.len() > 8192
        || !matches!(parsed.scheme(), "http" | "https")
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(io::Error::other(
            "Enter an HTTP or HTTPS address without embedded credentials.",
        ));
    }
    Ok(parsed)
}

/// The address a user typed: one without a scheme, such as `localhost:3000`, is an HTTP one.
fn typed(input: &str) -> io::Result<Url> {
    let input = input.trim();
    if input.contains("://") {
        address(input)
    } else {
        address(&format!("http://{input}"))
    }
}

/// A private page that stays on web addresses and saves nothing to disk.
fn private<'a>(url: &Url) -> WebViewBuilder<'a> {
    WebViewBuilder::new()
        .with_url(url.as_str())
        .with_incognito(true)
        .with_navigation_handler(|s| address(&s).is_ok())
        .with_download_started_handler(|_, _| false)
}

/// The page shown inside the window, over the space the browser tab draws for it.
// shortcut: macOS only and one page for the whole window; do the same on Windows once it is
// tried there, and give each workspace's tab a page of its own when two are wanted.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(crate) struct Page {
    view: Option<wry::WebView>,
    /// What the page reports: the address it is at, or with `true` one that asked for a window.
    told: Option<mpsc::Receiver<(bool, String)>>,
    /// The address to load once the page has a place in the window.
    pub(crate) wanted: Option<Url>,
    /// Where the tab drew the page's space in this frame.
    pub(crate) place: Option<egui::Rect>,
    /// Where the page was last put; none while it is hidden.
    shown: Option<egui::Rect>,
}

/// Whether a menu, a dialog or a floating window lies over `place`. The page is a native view
/// above everything the window paints, so it has to step aside for them.
#[cfg(target_os = "macos")]
pub(crate) fn covered(ctx: &egui::Context, place: egui::Rect) -> bool {
    ctx.memory(|memory| {
        memory.areas().visible_layer_ids().into_iter().any(|layer| {
            !matches!(layer.order, egui::Order::Background | egui::Order::Tooltip)
                && memory
                    .area_rect(layer.id)
                    .is_some_and(|rect| rect.intersects(place))
        })
    })
}

#[cfg(target_os = "macos")]
impl Page {
    /// Loads what is wanted and moves the page to `place`, or hides it when there is none.
    fn settle(
        &mut self,
        ctx: &egui::Context,
        window: &eframe::Frame,
        place: Option<egui::Rect>,
    ) -> wry::Result<()> {
        // The window's own points are egui's scaled by the zoom.
        let zoom = f64::from(ctx.zoom_factor());
        let bounds = |rect: egui::Rect| wry::Rect {
            position: wry::dpi::LogicalPosition::new(
                f64::from(rect.left()) * zoom,
                f64::from(rect.top()) * zoom,
            )
            .into(),
            size: wry::dpi::LogicalSize::new(
                f64::from(rect.width()) * zoom,
                f64::from(rect.height()) * zoom,
            )
            .into(),
        };
        if let Some(url) = self.wanted.take() {
            match (&self.view, place) {
                (Some(view), _) => view.load_url(url.as_str())?,
                // The page is made where it first shows.
                (None, Some(rect)) => {
                    let (at, asked) = mpsc::channel();
                    let (loaded, wakes, woken) = (at.clone(), ctx.clone(), ctx.clone());
                    let view = private(&url)
                        .with_bounds(bounds(rect))
                        .with_new_window_req_handler(move |url, _| {
                            let _ = at.send((true, url));
                            wakes.request_repaint();
                            NewWindowResponse::Deny
                        })
                        .with_on_page_load_handler(move |_, url| {
                            let _ = loaded.send((false, url));
                            woken.request_repaint();
                        })
                        .build_as_child(window)?;
                    (self.view, self.told, self.shown) = (Some(view), Some(asked), place);
                }
                (None, None) => self.wanted = Some(url),
            }
        }
        let Some(view) = &self.view else {
            return Ok(());
        };
        if place == self.shown {
            return Ok(());
        }
        if let Some(rect) = place {
            view.set_bounds(bounds(rect))?;
        }
        if place.is_some() != self.shown.is_some() {
            view.set_visible(place.is_some())?;
            if place.is_none() {
                // The keys go back to the window, or what covers the page could not be typed in.
                view.focus_parent()?;
            }
        }
        self.shown = place;
        Ok(())
    }
}

#[derive(Default)]
pub struct Browser {
    url: String,
    error: Option<String>,
    windows: Vec<mpsc::Receiver<io::Result<()>>>,
    /// An address opened from elsewhere waits in the tab, which has to come to the front.
    reveal: bool,
    #[cfg(target_os = "macos")]
    pub(crate) page: Page,
}

impl Browser {
    fn launch(&mut self, url: Url, ctx: egui::Context) -> io::Result<()> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--workspace-browser")
            .stdin(Stdio::piped())
            .spawn()?;
        let result = writeln!(child.stdin.take().unwrap(), "{url}");
        if let Err(err) = result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        let (tx, rx) = mpsc::channel();
        self.windows.push(rx);
        std::thread::spawn(move || {
            let res = child.wait().and_then(|exit| {
                if exit.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(
                        "Browser closed unexpectedly. Check the system WebView runtime.",
                    ))
                }
            });
            let _ = tx.send(res);
            ctx.request_repaint();
        });
        Ok(())
    }
    /// Opens an address that came from elsewhere, such as a terminal link: in the tab where
    /// pages show inside the window, and in a browser window elsewhere.
    pub fn open(&mut self, url: &str, ctx: &egui::Context) -> io::Result<()> {
        let url = address(url)?;
        #[cfg(target_os = "macos")]
        {
            let _ = ctx;
            self.url = url.to_string();
            self.page.wanted = Some(url);
            self.reveal = true;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        self.launch(url, ctx.clone())
    }

    /// Whether the tab was asked to the front since the last call.
    pub fn wants_front(&mut self) -> bool {
        std::mem::take(&mut self.reveal)
    }

    /// Forgets the windows that closed, keeping what a failed one said.
    fn settle_windows(&mut self) {
        self.windows.retain(|rx| match rx.try_recv() {
            Ok(Err(e)) => {
                self.error = Some(e.to_string());
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            _ => false,
        });
    }

    /// Puts the page where the tab drew its space, hides it when the tab is out of view or
    /// something lies over it, and ends it once no workspace has the tab `open`.
    #[cfg(target_os = "macos")]
    pub fn embed(&mut self, ctx: &egui::Context, window: &eframe::Frame, open: bool) {
        if !open {
            // A closed tab ends its page, sound and all.
            (self.page.view, self.page.told, self.page.shown) = (None, None, None);
            return;
        }
        let drawn = self.page.place.take();
        let place = drawn.filter(|place| !covered(ctx, *place));
        if drawn != place {
            // Nothing else may draw the frame in which what covers the page is gone.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Err(e) = self.page.settle(ctx, window, place) {
            self.error = Some(e.to_string());
        }
    }

    #[cfg(target_os = "macos")]
    pub fn show(&mut self, ui: &mut egui::Ui) {
        use crate::controls;
        self.settle_windows();
        // The page starts right under the bar.
        ui.spacing_mut().item_spacing.y = 0.0;
        let view = self.page.view.as_ref();
        let (mut go, mut window, mut editing) = (false, false, false);
        let mut failed = None;
        let p = crate::theme::palette(ui.ctx());
        controls::toolbar(ui, p.card, |ui| {
            for (label, script) in [("Back", "history.back()"), ("Forward", "history.forward()")] {
                if controls::ghost_button(ui, view.is_some(), label).clicked()
                    && let Some(view) = view
                {
                    failed = view.evaluate_script(script).err();
                }
            }
            if controls::small_icon_button(ui, crate::icons::Icon::Refresh, "Reload").clicked()
                && let Some(view) = view
            {
                failed = view.reload().err();
            }
            // A narrow tab keeps its width for the address.
            let roomy = ui.available_width() >= 320.0;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                window = roomy && controls::ghost_button(ui, true, "Open in a window").clicked();
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("localhost:3000")
                        .desired_width(f32::INFINITY),
                );
                go = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                editing = field.has_focus();
            });
        });
        for (asked, url) in self.page.told.iter().flat_map(|told| told.try_iter()) {
            if asked {
                // A link that asks for a window of its own opens here instead.
                self.page.wanted = address(&url).ok().or(self.page.wanted.take());
            } else if !editing {
                self.url = url;
            }
        }
        if let Some(e) = failed {
            self.error = Some(e.to_string());
        }
        if go || window {
            self.error = match typed(&self.url) {
                Ok(url) if window => self.launch(url, ui.ctx().clone()).err(),
                Ok(url) => {
                    self.page.wanted = Some(url);
                    None
                }
                Err(e) => Some(e),
            }
            .map(|e| e.to_string());
        }
        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        self.page.place = Some(ui.available_rect_before_wrap());
        if self.page.view.is_none() && self.page.wanted.is_none() {
            controls::empty_state(ui, "Enter a web address to open its page here.");
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.settle_windows();
        egui::Frame::new().inner_margin(24).show(ui, |ui| {
            // Clamped: a bare maximum would widen the pane past the space it has.
            ui.set_max_width(ui.available_width().min(720.0));
            ui.heading("Open a browser window");
            ui.label(
                egui::RichText::new("Pages open in a separate window with a private session.")
                    .size(13.0)
                    .weak(),
            );
            ui.add_space(8.0);
            let label = ui.add(
                egui::Label::new(egui::RichText::new("Web address").size(13.0)).selectable(false),
            );
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("http://localhost:3000")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let open = crate::controls::primary_button(ui, true, "Open browser window").clicked();
            if enter || open {
                self.error = typed(&self.url)
                    .and_then(|url| self.launch(url, ui.ctx().clone()))
                    .err()
                    .map(|e| e.to_string());
            }
            if let Some(err) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
        });
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().lock().take(8194).read_to_string(&mut input)?;
    let url = address(input.trim_end())?;
    let events = EventLoopBuilder::<String>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(format!(
            "ruca Browser — {}",
            url.origin().ascii_serialization()
        ))
        .build(&events)?;
    let proxy = events.create_proxy();
    let builder = private(&url)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_on_page_load_handler(move |_, s| {
            if let Ok(u) = address(&s) {
                let _ = proxy.send_event(u.origin().ascii_serialization());
            }
        });
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().ok_or("Missing native container")?)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;
    events.run(move |event, _, flow| {
        let _ = &webview;
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(origin) => window.set_title(&format!("ruca Browser — {origin}")),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *flow = ControlFlow::Exit,
            _ => (),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_navigation_stays_on_web_origins() {
        assert!(address("https://example.org/app").is_ok());
        for url in [
            "file:///etc/passwd",
            "https://test:pwd@example.org",
            "javascript:alert(1)",
            "data:text/html,hi",
            "ruca://pair",
            "orca://pair",
        ] {
            assert!(address(url).is_err());
            assert!(typed(url).is_err());
        }
        // A typed address may leave the scheme out; one that names another scheme may not.
        assert_eq!(
            typed(" localhost:3000/a ").unwrap().as_str(),
            "http://localhost:3000/a"
        );
        assert_eq!(
            typed("https://example.org").unwrap().as_str(),
            "https://example.org/"
        );
        assert!(typed("").is_err());
    }
}
