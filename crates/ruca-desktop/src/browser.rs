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

#[derive(Default)]
pub struct Browser {
    url: String,
    error: Option<String>,
    windows: Vec<mpsc::Receiver<io::Result<()>>>,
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
    /// Opens a browser window on an address that came from elsewhere, such as a terminal link.
    pub fn open(&mut self, url: &str, ctx: &egui::Context) -> io::Result<()> {
        self.launch(address(url)?, ctx.clone())
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.windows.retain(|rx| match rx.try_recv() {
            Ok(Err(e)) => {
                self.error = Some(e.to_string());
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            _ => false,
        });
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
                self.error = address(&self.url)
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
    let builder = WebViewBuilder::new()
        .with_url(url.as_str())
        .with_incognito(true)
        .with_navigation_handler(|s| address(&s).is_ok())
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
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
        }
    }
}
