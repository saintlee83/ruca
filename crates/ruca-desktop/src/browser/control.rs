//! A separate private browser window reports its host, display title and
//! actual mute state. Its page has no script bridge to this channel.
#[cfg(target_os = "linux")]
pub(super) mod linux;
#[cfg(windows)]
pub(super) mod webview2;

use super::{Browser, Heard, address, downloads, egui, zoom};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, Read, Write},
    process::{ChildStdin, ChildStdout},
    sync::{Arc, Mutex, Weak, mpsc},
    time::Duration,
};
use tao::event_loop::EventLoopProxy;

/// The first two lines belong to navigation. Paths must never consume
/// or inject part of the command stream that follows.
pub(super) fn opening(url: &super::Url, folder: Option<&std::path::Path>) -> io::Result<String> {
    let folder = match folder {
        Some(path) => path.to_str().ok_or(io::ErrorKind::InvalidInput)?,
        None => "",
    };
    if folder.len() > 8192 || folder.contains(['\n', '\r']) || url.as_str().len() > 8192 {
        return Err(io::Error::other(
            "The page or its folder cannot be opened in a separate window.",
        ));
    }
    Ok(format!("{url}\n{folder}\n"))
}

pub(super) fn read_opening(mut input: impl BufRead) -> io::Result<(String, Option<String>)> {
    let mut line = || -> io::Result<Option<String>> {
        let mut text = String::new();
        if (&mut input).take(8194).read_line(&mut text)? == 0 {
            return Ok(None);
        }
        if !text.ends_with('\n') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
        if text.len() > 8192 || text.contains('\r') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Some(text))
    };
    let url = line()?.ok_or(io::ErrorKind::InvalidInput)?;
    // Older browser launchers close stdin after a single terminated web URL.
    // Only a clean EOF can stand in for an empty folder line. A local preview
    // must still receive its explicit workspace, and partial lines are invalid.
    let folder = match line()? {
        Some(root) => (!root.is_empty()).then_some(root),
        None if address(&url).is_ok() => None,
        None => return Err(io::ErrorKind::InvalidInput.into()),
    };
    Ok((url, folder))
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct View {
    site: Option<String>,
    title: Option<String>,
    muted: Option<bool>,
    /// A new document needs the host's scale even on a reload. A change
    /// in the title or audio of an existing document does not.
    loaded: bool,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub(super) enum Change {
    Audio(bool),
    Scale(String, u16, bool),
}

/// One queue writes complete lines to the window. It is also the only writer
/// of download acknowledgments, which are empty lines.
enum Line {
    Acknowledge,
    Change(Change),
}

pub(super) struct Link {
    send: mpsc::SyncSender<Line>,
    view: Mutex<View>,
}

pub(super) struct Window {
    pub ended: mpsc::Receiver<io::Result<()>>,
    pub link: Arc<Link>,
}

type Links = Vec<Weak<Link>>;

fn registry() -> egui::Id {
    egui::Id::new("browser-windows")
}

pub(super) fn scales(ctx: &egui::Context) {
    let links = ctx.data_mut(|d| {
        let links = d.get_temp_mut_or_default::<Links>(registry());
        links.retain(|w| w.strong_count() > 0);
        links.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
    });
    for link in links {
        link.scale(ctx);
    }
}

impl Link {
    pub(super) fn mute(&self, on: bool) -> bool {
        self.send.try_send(Line::Change(Change::Audio(on))).is_ok()
    }

    fn scale(&self, ctx: &egui::Context) {
        let Some(site) = self.view.lock().unwrap().site.clone() else {
            return;
        };
        let (percent, fit) = zoom::current(ctx, &site);
        let _ = self
            .send
            .try_send(Line::Change(Change::Scale(site, percent, fit)));
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn title(&self) -> Option<String> {
        self.view.lock().unwrap().title.clone()
    }

    fn heard(&self, ctx: &egui::Context, line: &[u8]) {
        let Ok(view) = serde_json::from_slice::<View>(line) else {
            return;
        };
        let needs_scale = view.loaded || self.view.lock().unwrap().site != view.site;
        *self.view.lock().unwrap() = view;
        if needs_scale {
            self.scale(ctx);
        }
        ctx.request_repaint();
    }
}

struct Ack(mpsc::SyncSender<Line>);
impl Write for Ack {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes != b"\n" {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.0
            .send(Line::Acknowledge)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(1)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn connect(
    ctx: &egui::Context,
    mut input: ChildStdin,
    output: ChildStdout,
    saves: mpsc::Sender<downloads::Event>,
) -> Arc<Link> {
    let (tx, rx) = mpsc::sync_channel(32);
    let link = Arc::new(Link {
        send: tx.clone(),
        view: Mutex::default(),
    });
    ctx.data_mut(|d| {
        let links = d.get_temp_mut_or_default::<Links>(registry());
        links.retain(|w| w.strong_count() > 0);
        links.push(Arc::downgrade(&link));
    });
    std::thread::spawn(move || {
        for line in rx {
            if let Line::Change(change) = line
                && serde_json::to_writer(&mut input, &change).is_err()
            {
                break;
            }
            if writeln!(input).is_err() {
                break;
            }
        }
    });
    let repaint = ctx.clone();
    let tab = Arc::downgrade(&link);
    std::thread::spawn(move || {
        downloads::relay(
            io::BufReader::new(output),
            Ack(tx),
            saves,
            |event| {
                downloads::notice(&repaint, event);
                repaint.request_repaint();
            },
            |line| {
                if let Some(tab) = tab.upgrade() {
                    tab.heard(&repaint, line);
                }
            },
        );
        if let Some(tab) = tab.upgrade() {
            *tab.view.lock().unwrap() = View::default();
        }
        repaint.request_repaint();
    });
    link
}

pub(super) struct Answers {
    pending: mpsc::Receiver<()>,
    lost: std::cell::Cell<bool>,
}
impl Read for &Answers {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.lost.get() || self.pending.recv_timeout(Duration::from_secs(10)).is_err() {
            // A delayed acknowledgment must never authorize a later file.
            self.lost.set(true);
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        buf[0] = b'\n';
        Ok(1)
    }
}

/// The reader is independent of the UI thread, which may be waiting for a
/// download acknowledgment when a zoom or mute arrives.
pub(super) fn listen(proxy: EventLoopProxy<Heard>) -> Answers {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if line.is_empty() {
                if tx.send(()).is_err() {
                    break;
                }
            } else if let Ok(change) = serde_json::from_str(&line)
                && proxy.send_event(Heard::Change(change)).is_err()
            {
                break;
            }
        }
    });
    Answers {
        pending: rx,
        lost: Default::default(),
    }
}

fn site(view: &wry::WebView) -> Option<String> {
    let url = address(&view.url().ok()?).ok()?;
    if super::is_local(&url, cfg!(windows)) {
        return None;
    }
    url.host_str().map(str::to_owned)
}

pub(super) fn report(view: &wry::WebView, title: Option<&str>, loaded: bool) {
    let site = site(view);
    let title = site.as_ref().and(title).map(str::to_owned);
    let current = View {
        site,
        title,
        muted: audio(view, None),
        loaded,
    };
    let mut out = io::stdout().lock();
    if serde_json::to_writer(&mut out, &current).is_ok() {
        let _ = writeln!(out);
    }
}

impl Change {
    pub(super) fn apply(self, view: &wry::WebView, fit: &mut zoom::Fit, title: Option<&str>) {
        match self {
            Change::Audio(muted) => {
                audio(view, Some(muted));
                report(view, title, false);
            }
            Change::Scale(host, percent, on)
                if site(view) == Some(host.clone()) && (25..=500).contains(&percent) =>
            {
                let _ = view.zoom(f64::from(percent) / 100.);
                if let Some(call) = fit.turn(on.then_some(host)) {
                    let script = format!("(()=>{{{}\n{call}}})()", zoom::FIT);
                    let _ = view.evaluate_script(&script);
                }
            }
            _ => {}
        }
    }
}

#[cfg(target_os = "linux")]
fn audio(view: &wry::WebView, set: Option<bool>) -> Option<bool> {
    use webkit2gtk::WebViewExt;
    use wry::WebViewExtUnix;
    let web = view.webview();
    if let Some(value) = set {
        web.set_is_muted(value);
    }
    Some(web.is_muted())
}

#[cfg(windows)]
fn audio(view: &wry::WebView, set: Option<bool>) -> Option<bool> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
    use windows::core::{BOOL, Interface};
    use wry::WebViewExtWindows;
    let web = view.webview().cast::<ICoreWebView2_8>().ok()?;
    let mut value = BOOL::default();
    // SAFETY: This controller is used only by the window on its UI thread.
    unsafe {
        if let Some(set) = set {
            web.SetIsMuted(set).ok()?;
        }
        web.IsMuted(&mut value).ok()?;
    }
    Some(value.as_bool())
}

#[cfg(target_os = "macos")]
fn audio(view: &wry::WebView, set: Option<bool>) -> Option<bool> {
    use objc2::{msg_send, sel};
    use objc2_foundation::NSObjectProtocol;
    use wry::WebViewExtMacOS;
    let web = view.webview();
    if !web.respondsToSelector(sel!(_mediaMutedState))
        || !web.respondsToSelector(sel!(_setPageMuted:))
    {
        return None;
    }
    // SAFETY: WebKit declares both selectors with _WKMediaMutedState, an
    // NSUInteger bit mask. Change only the playback bit, never camera, mic
    // or screen capture. Re-read the actual value before reporting success.
    unsafe {
        let before: usize = msg_send![&*web, _mediaMutedState];
        if let Some(mute) = set {
            let next = audio_bit(before, mute);
            let _: () = msg_send![&*web,_setPageMuted:next];
        }
        let now: usize = msg_send![&*web, _mediaMutedState];
        Some(now & 1 != 0)
    }
}

#[cfg(any(test, target_os = "macos"))]
fn audio_bit(flags: usize, muted: bool) -> usize {
    (flags & !1) | usize::from(muted)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn audio(_: &wry::WebView, _: Option<bool>) -> Option<bool> {
    None
}

impl Browser {
    pub(crate) fn muted(&self) -> Option<bool> {
        let windows = self
            .windows
            .iter()
            .map(|w| w.link.view.lock().unwrap().muted);
        #[cfg(target_os = "macos")]
        let windows = self
            .page
            .view
            .iter()
            .map(|view| audio(view, None))
            .chain(windows);
        let mut states = windows.peekable();
        states.peek()?;
        states.try_fold(true, |all, one| {
            let on = one?;
            Some(all && on)
        })
    }

    pub(crate) fn mute(&mut self, ctx: &egui::Context, on: bool) {
        if self.muted().is_none() {
            crate::toast::warning(ctx, "This browser cannot change the audio of this tab.");
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(view) = self.page.view.as_ref() {
            if audio(view, Some(on)) != Some(on) {
                crate::toast::warning(ctx, "The browser could not change this tab’s audio.");
                return;
            }
            self.page.muted = on;
        }
        for window in &self.windows {
            if !window.link.mute(on) {
                crate::toast::warning(ctx, "This window did not receive the audio change.");
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn window_scales(windows: &[Window], ui: &mut egui::Ui) {
        let mut seen = std::collections::BTreeSet::new();
        for window in windows {
            let site = window.link.view.lock().unwrap().site.clone();
            if let Some(site) = site
                && seen.insert(site.clone())
            {
                zoom::controls(ui, &site);
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn restore_audio(view: &wry::WebView, muted: &mut bool, ctx: &egui::Context) {
    if *muted && audio(view, Some(true)) != Some(true) {
        *muted = false;
        crate::toast::warning(ctx, "The new page could not be muted.");
    }
}

#[cfg(test)]
mod tests;
