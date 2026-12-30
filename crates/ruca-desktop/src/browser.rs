//! The browser tab: a page inside the window where that is tried, and a window of its own
//! elsewhere.

#[cfg(target_os = "macos")]
mod annotate;
#[cfg(target_os = "macos")]
mod appearance;
#[cfg(target_os = "macos")]
mod commands;
mod creation;
#[cfg(target_os = "macos")]
mod dialogs;
mod downloads;
mod external;
pub(crate) use external::open_external;
mod landing;
mod link_status;
mod preview;
pub(crate) use preview::html;
mod control;
#[cfg(target_os = "macos")]
mod favicon;
#[cfg(target_os = "macos")]
mod find;
pub(crate) mod home;
#[cfg(target_os = "macos")]
pub(crate) mod idle;
#[cfg(target_os = "macos")]
mod links;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
mod page_menu;
#[cfg(target_os = "macos")]
mod printing;
#[cfg(target_os = "macos")]
mod recovery;
mod slow;
mod suggest;
#[cfg(target_os = "macos")]
mod upload;
#[cfg(target_os = "macos")]
mod window_menu;
pub(crate) mod zoom;
#[cfg(target_os = "macos")]
use commands::Action;

use eframe::egui;
use ruca_sessions::Uuid;
use std::{
    borrow::Cow,
    collections::HashMap,
    io::{self, Write},
    path::{Path, PathBuf},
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

#[cfg(any(target_os = "macos", target_os = "linux", windows, test))]
fn media_origin(origin: &Url) -> bool {
    origin.username().is_empty()
        && origin.password().is_none()
        && origin.host_str().is_some()
        && !is_local(origin, cfg!(windows))
        && (origin.scheme() == "https"
            || origin.scheme() == "http"
                && matches!(origin.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

fn address(input: &str) -> io::Result<Url> {
    let parsed = Url::parse(input.trim()).map_err(io::Error::other)?;
    if input.len() > 8192
        || input.chars().any(char::is_control)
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

/// The scheme a page of the workspace's own files is served under. `file:` stays refused, and
/// a page gets less than a browser gives one opened from a file: only the kinds of file a page
/// is made of, from the workspace it was opened in, and no way to the network.
const LOCAL: &str = "ruca-file";
/// Orca's 32-point address slot, 4 above and below it, and the line.
#[cfg(target_os = "macos")]
const TOOLBAR_HEIGHT: f32 = 41.0;

/// Where Windows shows the local scheme's pages. It has no schemes of its own, so wry serves
/// `ruca-file://workspace/a` there as `https://ruca-file.workspace/a`, which the webview hands
/// to the local scheme and never to the network. Under wry's usual HTTP a policy that names
/// this address would let its HTTPS twin through as well, and that one is a web address, so
/// `private` asks for HTTPS.
const SHOWN: &str = "https://ruca-file.workspace";

/// What a local page may do, sent with all it is served: run its own scripts and show its own
/// styles, pictures and fonts. It may not reach the network, read a file as data, frame
/// another page or send a form, so a page from a repository that is not to be trusted has
/// nothing to read the workspace with and nowhere to send it. Its own files are named by the
/// scheme, or on Windows by the address they are shown under, and by nothing else.
///
/// No policy governs WebRTC, and a script that can open a peer connection has a way to the
/// network past all of this. So scripts run only where the web view is kept from it: on macOS
/// by the per-view WebKit preference, and on Linux by WebKitGTK after checking its setting.
// shortcut: a local page runs no scripts on Windows, whose web view has no such switch that
// wry reaches; let them run once one is found and tried there.
fn local_policy(windows: bool, scripts_allowed: bool) -> String {
    let own = if windows { SHOWN } else { "ruca-file:" };
    let scripts = if windows || !scripts_allowed {
        "'none'".to_owned()
    } else {
        format!("{own} 'unsafe-inline' 'unsafe-eval'")
    };
    format!(
        "default-src 'none'; \
         script-src {scripts}; \
         style-src {own} 'unsafe-inline'; \
         img-src {own} data: blob:; font-src {own} data:; \
         media-src {own} data: blob:; \
         connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; \
         base-uri 'none'"
    )
}

/// What kind of content a served file is, by its name: the kinds a page is made of, and none
/// for any other file. A `.env`, a key, a source or a data file is not a page's to load.
fn content_type(file: &Path) -> Option<&'static str> {
    let ext = file.extension().and_then(|e| e.to_str())?;
    Some(match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => return None,
    })
}

/// Whether the file at `inside`, a path within the workspace, may be served: of a kind a page
/// is made of, and neither hidden nor in a hidden folder such as `.git`.
fn servable(inside: &Path) -> bool {
    content_type(inside).is_some()
        && inside.components().all(|part| {
            let std::path::Component::Normal(segment) = part else {
                return false;
            };
            segment.to_str().is_some_and(|s| {
                !s.starts_with('.') && !s.contains([':', '\\']) && !s.chars().any(char::is_control)
            })
        })
}

/// A part of an address with its `%XX` escapes read back, or none when they are not text.
fn unescaped(part: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let pair = [rest.next()?, rest.next()?];
            let pair = std::str::from_utf8(&pair).ok()?;
            bytes.push(u8::from_str_radix(pair, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// The local address of `file`, which must be a page or a part of one in the workspace at
/// `root`: `ruca-file://workspace/docs/a.html`.
fn local_url(root: &Path, file: &Path) -> io::Result<Url> {
    let refused = || io::Error::other("That file is not a page in the open workspace.");
    if !file.is_file() || file.strip_prefix(root).is_ok_and(|path| !servable(path)) {
        return Err(refused());
    }
    let (root, file) = (root.canonicalize()?, file.canonicalize()?);
    let inside = file.strip_prefix(&root).map_err(|_| refused())?;
    if !servable(inside) {
        return Err(refused());
    }
    let mut url = Url::parse(&format!("{LOCAL}://workspace/")).map_err(io::Error::other)?;
    url.path_segments_mut()
        .map_err(|()| refused())?
        .pop_if_empty()
        .extend(inside.iter().map(|part| part.to_string_lossy()));
    Ok(url)
}

/// The file a local address names, when the workspace at `root` may serve it. Each part of the
/// address is one name, read the same on every platform: none that climbs, is hidden, or is
/// itself a path. A symlink is followed and judged by where it leads, so none leads out of
/// the workspace or to a file that is not served.
fn local_file(root: &Path, url: &Url) -> Option<PathBuf> {
    if !local_origin(url) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let mut named = root.clone();
    for part in url.path_segments()? {
        let part = unescaped(part)?;
        if part.is_empty() || part.starts_with('.') || part.contains(['/', '\\', ':']) {
            return None;
        }
        named.push(part);
    }
    let file = named.canonicalize().ok()?;
    let inside = file.strip_prefix(&root).ok()?;
    (servable(inside) && file.is_file()).then_some(file)
}

/// Answers a request on the local scheme with the file it names in `root`, under the local
/// policy, or with Not found when the workspace does not serve such a file, or none is served.
// shortcut: the whole file is read into memory, upgrade to ranges if large media is opened.
fn serve(
    root: Option<&preview::Root>,
    address: &str,
    scripts_allowed: bool,
) -> wry::http::Response<Cow<'static, [u8]>> {
    let found = Url::parse(address).ok().and_then(|url| root?.read(&url));
    let (status, kind, body) = match found {
        Some((kind, body)) => (200, kind, body),
        None => (404, "text/plain; charset=utf-8", b"Not found".to_vec()),
    };
    wry::http::Response::builder()
        .status(status)
        .header("Content-Type", kind)
        .header(
            "Content-Security-Policy",
            local_policy(cfg!(windows), scripts_allowed),
        )
        .header("X-Content-Type-Options", "nosniff")
        .body(Cow::Owned(body))
        .expect("a status and headers make a response")
}

fn local_origin(url: &Url) -> bool {
    url.scheme() == LOCAL
        && url.host_str() == Some("workspace")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

/// Whether `url` is a local address as the page reports it: one of the scheme, or where the
/// platform shows the scheme's pages under another address (`rewritten`), one at that address.
/// Elsewhere that address is a web one like any other.
fn is_local(url: &Url, rewritten: bool) -> bool {
    let shown = url.as_str().strip_prefix(SHOWN);
    local_origin(url) || rewritten && shown.is_some_and(|rest| rest.starts_with('/'))
}

/// Whether a page may go to `target`, in a view made for a `local` page or for a web one. A
/// web page may go to any web address and to no local one. A local page may go to its
/// workspace's other pages and not to the web: what it has read must not leave in an address.
/// The rule is the view's for as long as it lives, not what is served at the moment: a page
/// runs on for a while after the user has left it.
fn may_visit(target: &str, local: bool) -> bool {
    match Url::parse(target) {
        Ok(url) if is_local(&url, cfg!(windows)) => local,
        _ => !local && (address(target).is_ok() || inline(target)),
    }
}

/// Whether `target` is a document a web page made itself, as the frames it writes are.
// A page that goes to a `data:` address would keep the address of the one that sent it. On macOS
// `links` lets a frame go there, elsewhere wry does not say whether a frame asks.
fn inline(target: &str) -> bool {
    matches!(target, "about:blank" | "about:srcdoc") || target.starts_with("blob:")
}

/// Whether the page in view has to make way for a view of its own before `url` loads, which
/// the user or the app asked for. A page of the workspace's files and a page of the web never
/// share a view, since a view keeps the rules it was made with. Going to a web address also
/// ends the serving of local files.
#[cfg(target_os = "macos")]
fn turns<T>(url: &Url, root: &mut Option<T>) -> bool {
    url.scheme() == LOCAL || root.take().is_some()
}

/// What a user typed, read as Orca's address bar does: an address, with HTTP for a local
/// one such as `localhost:3000` and HTTPS for a domain such as `example.org`, or else words
/// searched with `engine`. Another scheme, such as `javascript:`, is refused.
fn typed(input: &str, engine: &str) -> io::Result<Url> {
    let input = input.trim();
    let host = input.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (name, true)
        }
        _ => (host, false),
    };
    let scheme = !port && host.contains(':') && !host.starts_with('[');
    let spaced = input.contains(char::is_whitespace);
    let link = input
        .split_once("://")
        .is_some_and(|(name, _)| !name.contains([' ', ':']));
    // `TypeError: x is not a function` and `site:example.org words` are searches. What could
    // hold a password is not.
    let words = spaced && !input.contains('@') && !input.to_ascii_lowercase().starts_with("data:");
    if input.is_empty() || link || scheme && !words {
        return address(input);
    }
    let local = matches!(name, "localhost" | "0.0.0.0")
        || name.starts_with('[')
        || name.ends_with(".localhost")
        || name.ends_with(".local")
        || name.parse::<std::net::Ipv4Addr>().is_ok();
    let dotted = name.contains('.')
        && name
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()));
    // `intranet/docs`: a single name with a path still navigates. `why?` and `24/7` are words.
    let rest = &input[host.len()..];
    let path = name.contains(|c: char| c.is_ascii_alphabetic())
        && (rest.starts_with('/') || rest.len() > 1);
    let named = !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && (path || port);
    if !spaced && (local || named) {
        return address(&format!("http://{input}"));
    }
    if !spaced && dotted {
        return address(&format!("https://{input}"));
    }
    Ok(search_address(input, engine))
}

/// The address that `input` is, read as the address bar reads it. Words to search for are none.
fn named_address(input: &str) -> Option<Url> {
    let input = input.trim();
    let url = typed(input, "").ok()?;
    (url != search_address(input, "")).then_some(url)
}

/// The address `input` names in the jump palette, where most of what is typed is a name. As in
/// Orca, what is as well a branch, such as `fix/login`, or a file, such as `setup.py`, is none.
/// shortcut: Orca knows all endings a site can have, so `App.vue` is offered here and not there,
/// add the list if that gets in the way.
pub(crate) fn typed_address(input: &str) -> Option<Url> {
    const FILES: &[&str] = &[
        "css", "html", "js", "jsx", "json", "md", "py", "toml", "ts", "tsx", "yaml", "yml",
    ];
    let input = input.trim();
    let url = named_address(input)?;
    let host = url.host_str()?;
    let end = host.rsplit('.').next().unwrap_or_default();
    let single = !host.contains(['.', ':']) && host != "localhost" && url.port().is_none();
    (input.contains("://") || !single && !FILES.contains(&end)).then_some(url)
}

/// Searches from the + menu and from the address bar share the same engine and encoding.
pub(crate) fn search_address(input: &str, engine: &str) -> Url {
    let base = match engine {
        "duckduckgo" => "https://duckduckgo.com/",
        "bing" => "https://www.bing.com/search",
        "kagi" => "https://kagi.com/search",
        _ => "https://www.google.com/search",
    };
    let mut url = Url::parse(base).expect("a built-in search address");
    url.query_pairs_mut().append_pair("q", input);
    url
}

/// The address in the bar, read for a load. A local page shows its own there, which nobody
/// types and `typed` refuses: it is taken as it is while a workspace is `served`, so the page
/// can be loaded again or opened in a window, and anything else is read as typed.
#[cfg(target_os = "macos")]
fn entered(input: &str, engine: &str, served: bool) -> io::Result<Url> {
    match Url::parse(input.trim()) {
        Ok(url) if served && local_origin(&url) => Ok(url),
        _ => typed(input, engine),
    }
}

/// Orca's Viewport Size presets, with their sizes in points.
#[cfg(target_os = "macos")]
const VIEWPORTS: [(&str, (f32, f32)); 7] = [
    ("Mobile S — 320 × 568", (320.0, 568.0)),
    ("Mobile M — 375 × 667", (375.0, 667.0)),
    ("Mobile L — 425 × 812", (425.0, 812.0)),
    ("Tablet — 768 × 1024", (768.0, 1024.0)),
    ("Laptop — 1024 × 768", (1024.0, 768.0)),
    ("Laptop L — 1440 × 900", (1440.0, 900.0)),
    ("Desktop — 1920 × 1080", (1920.0, 1080.0)),
];

/// Orca's search engines, by the key the settings keep, with their names.
pub(crate) const ENGINES: [(&str, &str); 4] = [
    ("google", "Google"),
    ("duckduckgo", "DuckDuckGo"),
    ("bing", "Bing"),
    ("kagi", "Kagi"),
];

/// A Windows custom protocol in an explicit navigation uses the same
/// HTTPS origin that wry rewrites for a URL supplied to the builder.
fn first_navigation(url: &Url, rewrite: bool) -> Cow<'_, str> {
    if rewrite && local_origin(url) {
        format!("{SHOWN}{}", &url[url::Position::BeforePath..]).into()
    } else {
        url.as_str().into()
    }
}

/// A private page whose session is not kept on disk, in a view that keeps to the kind of page it
/// is made for: web addresses for a web page, and its workspace's files for a local one. Its
/// downloads go to the two handlers.
fn private<'a>(
    scripts: std::sync::Arc<std::sync::atomic::AtomicBool>,
    url: &Url,
    root: Option<preview::Root>,
    starts: impl FnMut(String, &mut PathBuf) -> bool + 'static,
    ends: impl Fn(String, Option<PathBuf>, bool) + 'static,
) -> WebViewBuilder<'a> {
    let local = url.scheme() == LOCAL;
    #[cfg(windows)]
    use wry::WebViewBuilderExtWindows;
    let builder = WebViewBuilder::new();
    // What `SHOWN` and the policy count on.
    #[cfg(windows)]
    let builder = builder.with_https_scheme(true);
    // Navigate only once all native permission handlers are attached.
    builder
        .with_incognito(true)
        // WebKit's permission default is not the same as wry's implicit
        // approval. Let the platform ask and deny workspace file pages.
        .with_permission_handler(move |_| {
            if local {
                wry::PermissionResponse::Deny
            } else {
                wry::PermissionResponse::Default
            }
        })
        .with_navigation_handler(move |s| may_visit(&s, local))
        .with_custom_protocol(LOCAL.to_owned(), move |_, request| {
            // A web page gets none of it, even one still running beside a local page.
            serve(
                root.as_ref().filter(|_| local),
                &request.uri().to_string(),
                scripts.load(std::sync::atomic::Ordering::Acquire),
            )
        })
        .with_download_started_handler(starts)
        .with_download_completed_handler(ends)
}

/// Takes WebRTC from the page of `view`, which the policy of a local page cannot do. WebKit
/// keeps the switch out of its public settings, so it is asked for by name, and left alone on
/// a system that has none. Until this succeeds, the local response forbids scripts.
#[cfg(target_os = "macos")]
fn without_peers(view: &wry::WebView) -> bool {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject, sel};
    use wry::WebViewExtMacOS;
    let page = view.webview();
    // SAFETY: two getters of a view this thread made, and a setter that is called only where
    // the object answers to it, with the one BOOL it takes.
    unsafe {
        let configuration: Option<Retained<AnyObject>> = msg_send![&*page, configuration];
        let Some(configuration) = configuration else {
            return false;
        };
        let preferences: Option<Retained<AnyObject>> = msg_send![&*configuration, preferences];
        let Some(preferences) = preferences else {
            return false;
        };
        let off = sel!(_setPeerConnectionEnabled:);
        let known: bool = msg_send![&*preferences, respondsToSelector: off];
        if !known {
            return false;
        }
        let _: () = msg_send![&*preferences, _setPeerConnectionEnabled: false];
        true
    }
}

/// The page shown inside the window, over the space the browser tab draws for it.
// shortcut: macOS only, other hosts still use separate private windows.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(crate) struct Page {
    hover: link_status::Status,
    dialogs: dialogs::Dialogs,
    uploads: upload::Uploads,
    native: Option<native::Native>,
    view: Option<wry::WebView>,
    /// Workspace last presenting this view, for the shared link tab too.
    owner: Option<PathBuf>,
    /// What the page reports.
    told: Option<mpsc::Receiver<Told>>,
    /// The address to load once the page has a place in the window.
    pub(crate) wanted: Option<Url>,
    /// Where the tab drew the page's space in this frame.
    pub(crate) place: Option<egui::Rect>,
    /// Where the page was last put; none while it is hidden.
    shown: Option<egui::Rect>,
    /// What covers the page took its keys.
    keys: bool,
    /// The appearance the view was last given.
    dark: Option<bool>,
    /// The zoom the view was last given.
    zoom: Option<f64>,
    muted: bool,
    fit: zoom::Fit,
    /// The first load was stopped or became a download, and the view shows nothing.
    empty: bool,
}

/// What the page reports: a link that asked for a window, or an address starting or done
/// loading.
#[cfg(target_os = "macos")]
enum Told {
    Window(String),
    Shortcut(Action),
    /// An item the user chose from the page's menu.
    Chosen(page_menu::Choice),
    Focused,
    /// A click in the page while its elements are picked, with whether it adds to the
    /// selection, and the element it hit.
    Pick(f64, f64, bool),
    Picked(u64, Option<String>, Option<Vec<u8>>),
    /// The picture of the page to draw on.
    Captured(u64, Option<Vec<u8>>),
    /// Where the elements with notes are now.
    Tracked(u64, Option<String>),
    /// A page is on its way, and whether it answers a form.
    Provisional(Option<String>, bool),
    /// Its server sent it on to another address.
    Redirected(Option<String>, bool),
    Started(String),
    Finished(String),
    Title(String),
    /// The icon a numbered question found, in Base64.
    Icon(u64, Option<String>),
    Dialog(dialogs::Asked),
    Found(u64, Option<bool>),
    /// The address of the view changed, with or without a load.
    Moved(String),
    Failed {
        url: Option<String>,
        domain: String,
        code: isize,
        /// The address the view goes on showing.
        shown: Option<String>,
    },
    Crashed,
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
        root: &mut Option<preview::Root>,
        downloads: &mut downloads::List,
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
            // Asked for by the user or the app, never by the page in view.
            if turns(&url, root) {
                self.native = None;
                (self.view, self.told, self.shown) = (None, None, None);
                (self.dark, self.zoom) = (None, None);
                self.fit = Default::default();
                self.uploads = Default::default();
                self.dialogs = Default::default();
                self.empty = false;
            }
            let local = url.scheme() == LOCAL;
            match (&self.view, place) {
                (Some(view), _) => view.load_url(url.as_str())?,
                // The page is made where it first shows.
                (None, Some(rect)) => {
                    let (at, asked) = mpsc::channel();
                    use wry::WebViewBuilderExtDarwin;
                    let sink = native::Sink::new(ctx.clone(), at);
                    let (windows, loads, titles, crash) =
                        (sink.clone(), sink.clone(), sink.clone(), sink.clone());
                    let (saves, repaint) = (downloads.source(), ctx.clone());
                    let saved = move |event| {
                        let heard = saves.send(event).is_ok();
                        repaint.request_repaint();
                        heard
                    };
                    let folder = ruca_workspace::downloads_dir();
                    let (starts, ends) = downloads::handlers(local, folder, saved);
                    let scripts = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let view = private(
                        scripts.clone(),
                        &url,
                        root.clone(),
                        starts.clone(),
                        ends.clone(),
                    )
                    .with_bounds(bounds(rect))
                    .with_new_window_req_handler(move |url, _| {
                        if !local && address(&url).is_ok() {
                            windows.window(url);
                        }
                        NewWindowResponse::Deny
                    })
                    .with_document_title_changed_handler(move |title| {
                        titles.tell(Told::Title(title))
                    })
                    .with_on_web_content_process_terminate_handler(move || {
                        crash.tell(Told::Crashed)
                    })
                    .with_on_page_load_handler(move |event, url| {
                        loads.tell(match event {
                            wry::PageLoadEvent::Started => Told::Started(url),
                            wry::PageLoadEvent::Finished => Told::Finished(url),
                        });
                    })
                    .build_as_child(window)?;
                    if local {
                        scripts.store(without_peers(&view), std::sync::atomic::Ordering::Release);
                    }
                    control::restore_audio(&view, &mut self.muted, ctx);
                    self.native = Some(
                        native::Native::install(&view, sink, local, starts, ends).ok_or_else(
                            || io::Error::other("Could not prepare browser permissions."),
                        )?,
                    );
                    view.load_url(url.as_str())?;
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
                self.keys = self.native.as_ref().is_some_and(native::Native::had_keys);
                // The keys go back to the window, or what covers the page could not be typed in.
                view.focus_parent()?;
            }
        }
        self.shown = place;
        Ok(())
    }

    /// Whether the page gets its keys back: what covered it is gone, the tab stayed in view, and
    /// nothing in the window has the keyboard by the frame after, when what the user chose in a
    /// menu has taken it.
    fn gets_keys(&mut self, ctx: &egui::Context, in_view: bool, was_shown: bool) -> bool {
        self.keys &= in_view;
        if !self.keys || self.shown.is_none() {
            return false;
        }
        if !was_shown {
            ctx.request_repaint();
            return false;
        }
        self.keys = false;
        ctx.memory(|m| m.focused().is_none())
    }
}

/// User-created pages belong to their workspace. Closing drops the native view,
/// callbacks and in-memory draft. Reopen can bring back the last web address.
#[derive(Default)]
pub(crate) struct Pages {
    open: HashMap<Uuid, Browser>,
    closed: HashMap<Uuid, String>,
    /// The notes of closed pages, for when they are reopened.
    #[cfg(target_os = "macos")]
    notes: HashMap<Uuid, Vec<annotate::Note>>,
}

#[cfg(target_os = "macos")]
impl Browser {
    /// Adds the page with notes that no agent has yet.
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        let page = self.annotate.unsent();
        places.extend(page.map(|page| crate::unsent::titled("Notes on a web page", page)));
    }
}

#[cfg(target_os = "macos")]
impl Pages {
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        for page in self.open.values() {
            page.unsent(places);
        }
        let closed = self.notes.values().filter_map(annotate::unsent);
        places.extend(closed.map(|page| crate::unsent::titled("Notes on a web page", page)));
    }
}

impl Pages {
    pub fn open(&mut self, id: Uuid) -> &mut Browser {
        self.open.entry(id).or_insert_with(|| {
            let mut browser = Browser::default();
            if let Some(url) = self.closed.remove(&id) {
                browser.restore(&url);
            } else {
                browser.focus_address = true;
            }
            #[cfg(target_os = "macos")]
            {
                browser
                    .annotate
                    .bring_back(self.notes.remove(&id).unwrap_or_default());
            }
            browser
        })
    }

    /// Opening a URL from the + menu creates a new page in its invoking group.
    pub fn create(&mut self, input: &str, engine: &str, ctx: &egui::Context) -> io::Result<Uuid> {
        let mut browser = Browser::default();
        browser.go(typed(input, engine)?, ctx)?;
        let id = Uuid::new_v4();
        self.open.insert(id, browser);
        Ok(id)
    }

    pub fn restore(&mut self, id: Uuid, url: Option<&str>) -> Uuid {
        // Even duplicate IDs in a saved strip must not share a view.
        let id = if self.open.contains_key(&id) {
            Uuid::new_v4()
        } else {
            id
        };
        let mut browser = Browser::default();
        if let Some(url) = url {
            browser.restore(url);
        }
        self.open.insert(id, browser);
        id
    }

    pub fn saved_address(&self, id: Uuid) -> Option<&str> {
        self.open
            .get(&id)
            .and_then(Browser::saved_address)
            .or_else(|| self.closed.get(&id).map(String::as_str))
    }

    pub(crate) fn address_input(&self, id: Uuid) -> Option<egui::Id> {
        self.open.get(&id)?.address_input
    }

    pub fn title(&self, id: Uuid) -> Option<String> {
        let browser = self.open.get(&id)?;
        if let Some(reader) = &browser.artifact {
            return Some(reader.title());
        }
        if let Some(url) = &browser.committed
            && url.scheme() == LOCAL
        {
            return preview_name(url);
        }
        #[cfg(target_os = "macos")]
        if let Some(title) = &browser.title {
            return Some(title.clone());
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(title) = browser.windows.last().and_then(|w| w.link.title()) {
            return Some(title);
        }
        let url = browser.committed.as_ref()?;
        Some(if url.has_host() {
            url[url::Position::BeforeHost..url::Position::AfterPort].to_owned()
        } else {
            url.to_string()
        })
    }

    pub fn get(&self, id: Uuid) -> Option<&Browser> {
        self.open.get(&id)
    }

    pub fn forget_closed(&mut self, id: Uuid) {
        self.closed.remove(&id);
        #[cfg(target_os = "macos")]
        self.notes.remove(&id);
    }

    pub fn close(&mut self, id: Uuid) {
        let Some(browser) = self.open.remove(&id) else {
            return;
        };
        if let Some(url) = browser.saved_address() {
            self.closed.insert(id, url.to_owned());
        }
        // A preview's address does not come back, but what the user wrote on it does.
        #[cfg(target_os = "macos")]
        {
            let mut annotate = browser.annotate;
            annotate.left_page();
            self.notes.insert(id, annotate.into_notes());
        }
    }

    #[cfg(target_os = "macos")]
    pub fn embed(&mut self, ctx: &egui::Context, window: &eframe::Frame, hours: Option<u16>) {
        for browser in self.open.values_mut() {
            browser.embed(ctx, window, true, hours);
        }
    }
}

#[derive(Default)]
pub struct Browser {
    /// An artifact reader is a static, in-process document with no page
    /// URL, file grant, network handler or script engine.
    artifact: Option<crate::artifacts::Reader>,
    /// Address bar text can differ from what the user actually opened.
    url: String,
    committed: Option<Url>,
    focus_address: bool,
    pub(crate) address_input: Option<egui::Id>,
    /// A local file grant belongs to one browser only. Each native view captures
    /// its own copy, so later navigation cannot grant it another workspace.
    local_root: Option<preview::Root>,
    error: Option<String>,
    windows: Vec<control::Window>,
    downloads: downloads::List,
    /// An address opened from elsewhere waits in the tab, which has to come to the front.
    reveal: bool,
    /// Orca's Default search engine, for words typed in the address bar.
    pub(crate) engine: String,
    /// The ports the workspace serves, for the New Tab page and the address bar.
    pub(crate) servers: Vec<u16>,
    suggest: suggest::Suggest,
    address_composing: bool,
    /// Browser Settings… was chosen from the menu.
    pub(crate) wants_settings: bool,
    #[cfg(target_os = "macos")]
    title: Option<String>,
    #[cfg(target_os = "macos")]
    icon: favicon::Icon,
    #[cfg(target_os = "macos")]
    find: find::Find,
    #[cfg(target_os = "macos")]
    annotate: annotate::Annotate,
    #[cfg(target_os = "macos")]
    idle: idle::Idle,
    #[cfg(target_os = "macos")]
    failure: Option<recovery::Failure>,
    #[cfg(target_os = "macos")]
    pending: Option<slow::Pending>,
    #[cfg(target_os = "macos")]
    explicit: Option<Url>,
    /// The page is loading.
    #[cfg(target_os = "macos")]
    loading: bool,
    /// Orca's Viewport Size: the page drawn at a device's size, centered.
    #[cfg(target_os = "macos")]
    viewport: Option<(f32, f32)>,
    #[cfg(target_os = "macos")]
    pub(crate) page: Page,
}

impl Browser {
    fn launch(&mut self, url: Url, ctx: egui::Context) -> io::Result<()> {
        let folder = self.local_root.as_ref().filter(|_| url.scheme() == LOCAL);
        let opening = control::opening(&url, folder.map(|root| root.path.as_path()))?;
        let mut child = Command::new(ruca_workspace::program::path()?)
            .arg("--workspace-browser")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let result = input.write_all(opening.as_bytes());
        if let Err(err) = result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        suggest::remember(&ctx, &url, None);
        #[cfg(not(target_os = "macos"))]
        {
            self.url = url.to_string();
            self.committed = Some(url);
        }
        // The window's downloads come back as lines, and are listed in this tab.
        let output = child.stdout.take().unwrap();
        let link = control::connect(&ctx, input, output, self.downloads.source());
        if self.muted() == Some(true) && !link.mute(true) {
            crate::toast::warning(&ctx, "The new window did not receive the mute request.");
        }
        let (tx, rx) = mpsc::channel();
        self.windows.push(control::Window { ended: rx, link });
        std::thread::spawn(move || {
            let res = child.wait().and_then(|exit| {
                if exit.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(
                        if cfg!(windows){
                            "Could not open the private browser. Check or update Microsoft Edge WebView2 Runtime."
                        }else{
                            "Browser closed unexpectedly. Check the system WebView runtime."
                        },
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
        self.go(address(url)?, ctx)
    }

    fn go(&mut self, url: Url, ctx: &egui::Context) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            let _ = ctx;
            self.navigate(url);
            self.reveal = true;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        self.launch(url, ctx.clone())
    }

    /// Only a submitted web address can be restored. Local pages require a new grant.
    pub fn saved_address(&self) -> Option<&str> {
        self.address().filter(|url| address(url).is_ok())
    }

    /// The page's icon, for its tab. Pages in a window of their own report none.
    pub fn icon(&self) -> Option<egui::TextureId> {
        #[cfg(target_os = "macos")]
        return self.icon.of(self.committed.as_ref());
        #[cfg(not(target_os = "macos"))]
        None
    }

    /// Whether the page stands still until a dialog of its own is answered.
    pub fn waiting(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.page.dialogs.waiting();
        #[cfg(not(target_os = "macos"))]
        false
    }

    pub fn address(&self) -> Option<&str> {
        self.committed.as_ref().map(Url::as_str)
    }

    fn navigate(&mut self, url: Url) {
        self.url = url.to_string();
        self.suggest = Default::default();
        #[cfg(target_os = "macos")]
        {
            self.explicit = Some(url.clone());
            self.page.hover.clear();
            self.page.dialogs.leave();
            self.idle = idle::Idle::default();
            self.pending = None;
            self.failure = None;
            self.find.changed_page();
            self.error = None;
            self.page.wanted = Some(url.clone());
        }
        self.committed = Some(url);
    }

    /// Brings back the address of the last launch, loaded when the tab shows.
    pub fn restore(&mut self, url: &str) {
        if let Ok(url) = address(url) {
            self.navigate(url);
        }
    }

    /// Whether the tab was asked to the front since the last call.
    pub fn wants_front(&mut self) -> bool {
        std::mem::take(&mut self.reveal)
    }

    /// Forgets the windows that closed, keeping what a failed one said, and lists downloads.
    fn settle_windows(&mut self) {
        self.downloads.poll(|_| ());
        self.windows.retain(|window| match window.ended.try_recv() {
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
    pub fn embed(
        &mut self,
        ctx: &egui::Context,
        window: &eframe::Frame,
        open: bool,
        hours: Option<u16>,
    ) {
        // What is left here came to a tab out of view.
        self.downloads.poll(|event| downloads::notice(ctx, event));
        if !open {
            self.end();
            return;
        }
        let drawn = self.page.place.take();
        let mut place = drawn.filter(|place| !covered(ctx, *place));
        if drawn != place {
            // Nothing else may draw the frame in which what covers the page is gone.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.annotate.drawing() {
            // A picture of the page is in its place.
            place = None;
        }
        if drawn.is_none() {
            // Do not replay new-window requests or keys on a future visit.
            self.receive(ctx, None);
            self.annotate.stop();
        }
        if place.is_none() {
            self.page.hover.clear();
        }
        self.release_if_idle(ctx, drawn.is_some(), hours);
        let was_shown = self.page.shown.is_some();
        if let Err(e) = self.page.settle(
            ctx,
            window,
            place,
            &mut self.local_root,
            &mut self.downloads,
        ) {
            self.page = Page {
                muted: self.page.muted,
                ..Page::default()
            };
            self.failed_load(self.committed.clone(), e.to_string(), None, true);
            ctx.request_repaint();
        }
        if self.page.gets_keys(ctx, drawn.is_some(), was_shown)
            && let Some(view) = &self.page.view
        {
            let _ = view.focus();
        }
        self.page.dress(self.dark(ctx));
        self.apply_zoom(ctx);
        if let (Some(native), Some(view)) = (&mut self.page.native, &self.page.view) {
            native.keys(view, place.is_some(), self.find.open);
        }
    }

    /// A closed tab ends its page, sound and all. Its web address loads when it is reopened.
    #[cfg(target_os = "macos")]
    fn end(&mut self) {
        // A link opened late in this frame can still be waiting to reveal
        // the workspace browser on the next frame.
        if !self.reveal {
            if self.local_root.take().is_some() {
                self.committed = None;
                self.url.clear();
            }
            self.page.wanted = self.saved_address().and_then(|url| address(url).ok());
        }
        self.page = Page {
            wanted: self.page.wanted.take(),
            ..Page::default()
        };
        self.loading = false;
        self.failure = None;
        self.find = Default::default();
        self.annotate.left_page();
        self.title = None;
        self.pending = None;
    }

    #[cfg(target_os = "macos")]
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Path,
        focused: bool,
        landing: &mut landing::Landing,
    ) {
        use crate::controls;
        use wry::WebViewExtMacOS;
        if self.page.owner.as_deref() != Some(workspace)
            || self.loading
            || self.failure.is_some()
            || self.page.wanted.is_some()
            || self.page.shown.is_none()
            || self.annotate.picking()
            || !ui.input(|i| i.focused)
        {
            self.page.hover.clear();
        } else if let (Some(view), Some(native)) = (&self.page.view, &self.page.native) {
            self.page.hover.sample(
                ui.ctx(),
                view,
                self.local_root.is_some(),
                native.take_motion(),
            );
        }
        self.page.owner = Some(workspace.to_owned());
        self.settle_windows();
        // The page starts right under the bar.
        ui.spacing_mut().item_spacing.y = 0.0;
        let view = self.page.view.as_ref();
        let (mut go, mut window) = (false, false);
        let p = crate::theme::palette(ui.ctx());
        use crate::icons::Icon;
        let (zoom, fits) = (self.own_zoom(ui.ctx()), self.fits(ui.ctx()));
        let mut fit = fits;
        let site = self.site().map(str::to_owned);
        let mut action = None;
        let (back, forward) = view.map(native::history).unwrap_or_default();
        let has_page = self.committed.is_some();
        let default_address = self.external_address().map(str::to_owned);
        let retry = self.failure.is_some();
        let owns_address = self
            .address_input
            .is_some_and(|id| ui.memory(|m| m.has_focus(id)));
        let composing = controls::ime_navigation(ui, &mut self.address_composing, owns_address);
        if owns_address
            && !composing
            && let Some(id) = self.address_input
        {
            self.suggest.keys(ui, id, &mut self.url);
        }
        // Orca's E′ browser toolbar takes the tab strip's tint inside the pane card: the app
        // canvas, rounded with the card's top corners, over a strip-border line.
        let (canvas, line, field_fill) = p.strip_toolbar();
        let bar = egui::Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(ui.available_width(), TOOLBAR_HEIGHT),
        );
        let corner = crate::theme::CARD_RADIUS - 1;
        let top = egui::CornerRadius {
            nw: corner,
            ne: corner,
            ..Default::default()
        };
        ui.painter().rect_filled(bar, top, canvas);
        ui.painter().hline(
            bar.x_range(),
            bar.bottom() - 0.5,
            egui::Stroke::new(1.0_f32, line),
        );
        controls::strip(ui, TOOLBAR_HEIGHT, 12.0, |ui| {
            // Orca's arrows, and Reload that turns Stop while the page loads.
            for (icon, label, enabled, direction) in [
                (Icon::ArrowLeft, "Back", back, Action::Back),
                (Icon::ArrowRight, "Forward", forward, Action::Forward),
            ] {
                if ui
                    .add_enabled_ui(enabled, |ui| controls::small_icon_button(ui, icon, label))
                    .inner
                    .clicked()
                {
                    action = Some(direction);
                }
            }
            let (icon, label, command) = if self.loading {
                (Icon::Close, "Stop", Action::Stop)
            } else if retry {
                (Icon::Refresh, "Retry page", Action::Reload)
            } else {
                (Icon::Refresh, "Reload", Action::Reload)
            };
            if ui
                .add_enabled_ui(has_page, |ui| controls::small_icon_button(ui, icon, label))
                .inner
                .clicked()
            {
                action = Some(command);
            }
            // A narrow tab keeps its width for the address.
            let roomy = ui.available_width() >= 320.0;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Orca's Browser menu.
                let menu = controls::small_icon_button(ui, Icon::Ellipsis, "Browser menu");
                egui::Popup::menu(&menu)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        if ui
                            .add_enabled(
                                has_page && !retry,
                                egui::Button::new("Find in page…").shortcut_text(
                                    crate::shortcuts::shared_keys(
                                        ui.ctx(),
                                        crate::shortcuts::Command::Find,
                                    ),
                                ),
                            )
                            .clicked()
                        {
                            action = Some(Action::Find);
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                has_page,
                                egui::Button::new("Hard Reload").shortcut_text("⇧⌘R"),
                            )
                            .clicked()
                        {
                            action = Some(Action::HardReload);
                            ui.close();
                        }
                        ui.separator();
                        Self::window_scales(&self.windows, ui);
                        for (label, command) in [
                            ("Zoom in", Action::ZoomIn),
                            ("Zoom out", Action::ZoomOut),
                            ("Reset zoom", Action::ZoomReset),
                        ] {
                            if ui.add_enabled(has_page, egui::Button::new(label)).clicked() {
                                action = Some(command);
                            }
                        }
                        let label = egui::Checkbox::new(&mut fit, "Fit to Width");
                        if ui.add_enabled(site.is_some(), label).changed() {
                            ui.close();
                        }
                        // Orca's Viewport Size presets.
                        ui.menu_button("Viewport Size", |ui| {
                            for (label, size) in VIEWPORTS {
                                if ui.radio(self.viewport == Some(size), label).clicked() {
                                    self.viewport = Some(size);
                                    ui.close();
                                }
                            }
                            ui.separator();
                            let reset = egui::Button::new("Reset viewport size");
                            if ui.add_enabled(self.viewport.is_some(), reset).clicked() {
                                self.viewport = None;
                                ui.close();
                            }
                        });
                        appearance::menu(ui, site.as_deref());
                        if ui
                            .add_enabled(view.is_some(), egui::Button::new("Print…"))
                            .clicked()
                            && let Some(view) = view
                        {
                            printing::print(&view.webview(), None, || ());
                            ui.close();
                        }
                        if ui
                            .add_enabled(view.is_some(), egui::Button::new("DevTools"))
                            .clicked()
                            && let Some(view) = view
                        {
                            view.open_devtools();
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(roomy, egui::Button::new("Open in a window"))
                            .clicked()
                        {
                            window = true;
                            ui.close();
                        }
                        // A web address only: a local page's is this window's own, and
                        // means nothing to another browser.
                        if ui
                            .add_enabled(
                                default_address.is_some(),
                                egui::Button::new("Open Page In Default Browser"),
                            )
                            .clicked()
                        {
                            if let Some(url) = &default_address {
                                open_external(ui.ctx(), url);
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Browser Settings…").clicked() {
                            self.wants_settings = true;
                            ui.close();
                        }
                    });
                self.annotate.button(ui, &self.page, has_page && !retry);
                // Orca's chips, from the right: Fit to Width and the site's own zoom, each undone
                // on a click.
                if fit
                    && controls::ghost_button(ui, true, "Fit to Width")
                        .on_hover_text("Stop fitting to width")
                        .clicked()
                {
                    fit = false;
                }
                if let Some(zoom) = zoom
                    && controls::ghost_button(ui, true, &format!("{:.0}%", zoom * 100.0))
                        .on_hover_text("Reset zoom")
                        .clicked()
                {
                    action = Some(Action::ZoomReset);
                }
                // Orca's address field: filled a step off the canvas, rounded 10, with an edge
                // only while it has the keyboard.
                let field = ui
                    .scope(|ui| {
                        let visuals = ui.visuals_mut();
                        let widgets = &mut visuals.widgets;
                        for state in [
                            &mut widgets.inactive,
                            &mut widgets.hovered,
                            &mut widgets.active,
                        ] {
                            state.corner_radius = egui::CornerRadius::same(10);
                            state.bg_stroke = egui::Stroke::NONE;
                        }
                        visuals.selection.stroke = egui::Stroke::new(1.0_f32, p.border);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.url)
                                .hint_text("Search or enter address")
                                .background_color(field_fill)
                                .margin(egui::Margin::symmetric(10, 2))
                                .min_size(egui::vec2(0.0, 32.0))
                                .vertical_align(egui::Align::Center)
                                .desired_width(f32::INFINITY),
                        )
                    })
                    .inner;
                self.address_input = Some(field.id);
                ui.ctx().accesskit_node_builder(field.id, |node| {
                    node.set_label("Search or enter address")
                });
                controls::keep_ime_focus(&field, self.address_composing);
                self.suggest.follow(&field, &self.url, composing);
                if focused && std::mem::take(&mut self.focus_address) {
                    select_all(ui.ctx(), &field, &self.url);
                }
                go = !composing
                    && field.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !composing
                    && field.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    self.url = self
                        .committed
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    self.error = None;
                }
            });
        });
        if fit != fits {
            self.fit_site(ui.ctx(), fit);
            ui.ctx().request_repaint();
        }
        if let Some(action) = action {
            self.apply(ui.ctx(), action);
        }
        if go || window {
            let served = self.local_root.is_some();
            self.error = match entered(&self.url, &self.engine, served) {
                Ok(url) if window => self.launch(url, ui.ctx().clone()).err(),
                Ok(url) => {
                    self.navigate(url);
                    None
                }
                Err(e) => Some(e),
            }
            .map(|e| e.to_string());
        }
        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        self.downloads.show(ui);
        let space = ui.available_rect_before_wrap();
        if self.annotate.show(ui, &self.page, focused, self.find.open) {
            self.page.place = space.is_positive().then_some(space);
            return;
        }
        if self.failure.is_some() {
            self.page.place = None;
            self.failure_panel(ui);
            return;
        }
        if let Some(address) = self.address_input {
            self.find
                .show(ui, &self.page, address.with("page-find"), focused);
        }
        // Orca's load progress: a line running along the page's top edge.
        let mut place = ui.available_rect_before_wrap();
        if self.loading {
            let run =
                (crate::motion::clock(ui.ctx(), std::time::Duration::ZERO) * 0.8).fract() as f32;
            // Standing still, it lies along the whole edge.
            let long = if crate::motion::calm(ui.ctx()) {
                1.0
            } else {
                0.3
            };
            let line = egui::Rect::from_min_size(
                egui::pos2(place.left() + place.width() * run * 0.7, place.top()),
                egui::vec2(place.width() * long, 2.0),
            );
            ui.painter().rect_filled(line, 0, p.link);
            // The native view is composited above all egui paint.
            place.set_top(line.bottom());
        }
        if has_page
            && let Some(strip) = link_status::strip(&mut place)
            && !self.slow_notice(ui, strip)
        {
            self.page.hover.show(ui, strip, self.local_root.is_some());
        }
        // A viewport size draws the page at it, centered, as far as the tab has room.
        let place = match self.viewport {
            Some((width, height)) => {
                ui.painter().rect_filled(place, 0, p.background);
                let size = egui::vec2(width.min(place.width()), height.min(place.height()));
                let top = egui::pos2(place.center().x, place.top() + size.y / 2.0);
                egui::Rect::from_center_size(top, size)
            }
            None => place,
        };
        self.page.place = place.is_positive().then_some(place);
        if let Some(place) = self.page.place
            && let Some(address) = self.address_input
        {
            let id = address.with("page-dialog");
            self.page.dialogs.show(ui.ctx(), id, place, focused);
        }
        if !has_page && self.page.view.is_none() && self.page.wanted.is_none() {
            // Orca's New Tab page, with what the workspace serves.
            egui::ScrollArea::vertical()
                .id_salt("new-tab-links")
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(48.0);
                        ui.heading("New Tab");
                        ui.label(
                            egui::RichText::new(
                                "Search or enter a web address to open its page here.",
                            )
                            .weak(),
                        );
                        landing.show(ui);
                        if !self.servers.is_empty() {
                            ui.add_space(16.0);
                            ui.label(egui::RichText::new("Dev servers").size(12.0).weak());
                            for port in &self.servers {
                                let at = format!("localhost:{port}");
                                let link = ui.link(&at);
                                if link.hovered() {
                                    landing.hovered = address(&format!("http://{at}")).ok();
                                }
                                if link.clicked()
                                    && let Ok(url) = address(&format!("http://{at}"))
                                {
                                    self.navigate(url);
                                    break;
                                }
                            }
                        }
                    })
                });
            link_status::start_page(ui, place, landing.hovered.as_ref());
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        _workspace: &Path,
        focused: bool,
        landing: &mut landing::Landing,
    ) {
        use crate::controls;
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
            let owned = self
                .address_input
                .filter(|id| ui.memory(|m| m.has_focus(*id)));
            let composing =
                controls::ime_navigation(ui, &mut self.address_composing, owned.is_some());
            if let Some(id) = owned.filter(|_| !composing) {
                self.suggest.keys(ui, id, &mut self.url);
            }
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("http://localhost:3000")
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
            self.address_input = Some(field.id);
            controls::keep_ime_focus(&field, self.address_composing);
            self.suggest.follow(&field, &self.url, composing);
            if focused && std::mem::take(&mut self.focus_address) {
                select_all(ui.ctx(), &field, &self.url);
            }
            let enter =
                !composing && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let open = ui
                .horizontal(|ui| {
                    let open = controls::primary_button(ui, true, "Open browser window").clicked();
                    self.wants_settings =
                        controls::ghost_button(ui, true, "Browser Settings…").clicked();
                    open
                })
                .inner;
            if enter || open {
                self.error = typed(&self.url, &self.engine)
                    .and_then(|url| self.launch(url, ui.ctx().clone()))
                    .err()
                    .map(|e| e.to_string());
            }
            if let Some(err) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
            Self::window_scales(&self.windows, ui);
            self.downloads.show(ui);
            let place = ui.available_rect_before_wrap();
            egui::ScrollArea::vertical()
                .id_salt("new-tab-links")
                .show(ui, |ui| landing.show(ui));
            link_status::start_page(ui, place, landing.hovered.as_ref());
        });
    }
}

pub(crate) fn select_all(ctx: &egui::Context, field: &egui::Response, text: &str) {
    use egui::text::{CCursor, CCursorRange};
    field.request_focus();
    if let Some(mut state) = egui::TextEdit::load_state(ctx, field.id) {
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(text.chars().count()),
        )));
        state.store(ctx, field.id);
    }
}

/// What a preview of the page at the local address `url` is called.
fn preview_name(url: &Url) -> Option<String> {
    let name = unescaped(url.path_segments()?.next_back()?)?;
    Some(format!("{name} · Preview"))
}

/// The title of a window that shows `url`: the site, as a page could give itself any name.
fn window_title(url: &Url) -> String {
    let preview = is_local(url, cfg!(windows)).then(|| preview_name(url));
    let name = preview
        .flatten()
        .unwrap_or_else(|| url.origin().ascii_serialization());
    format!("ruca Browser — {name}")
}

fn clean_title(raw: &str) -> Option<String> {
    let value: String = raw
        .chars()
        .take(384)
        .filter(|c| !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\0'))
        .collect();
    let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

/// What a page tells the window it has to itself.
enum Heard {
    /// It came, or its load ended without it, and the title for it, if it has an address to show.
    Page(Option<String>, bool),
    Title(String),
    Change(control::Change),
    /// The first page had its time to come.
    Slow,
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (first, folder) = control::read_opening(io::stdin().lock())?;
    let first = first.as_str();
    let (url, root) = match (Url::parse(first), folder.as_deref()) {
        (Ok(url), Some(folder)) if local_origin(&url) => {
            (url, Some(preview::Root::open(Path::new(folder))?))
        }
        _ => (address(first)?, None),
    };
    let events = EventLoopBuilder::<Heard>::with_user_event().build();
    let mut title = window_title(&url);
    let window = WindowBuilder::new().with_title(&title).build(&events)?;
    let proxy = events.create_proxy();
    // The app lists the downloads. Once it is gone, or its tab, none start.
    let answers = control::listen(events.create_proxy());
    let tell = move |event| downloads::ask(&event, io::stdout().lock(), &answers);
    let local = url.scheme() == LOCAL;
    let (starts, ends) = downloads::handlers(local, ruca_workspace::downloads_dir(), tell);
    #[cfg(target_os = "macos")]
    let sheets = std::rc::Rc::new(dialogs::native::Sheets::default());
    #[cfg(target_os = "macos")]
    let asking = sheets.clone();
    let titles = events.create_proxy();
    let scripts = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let builder = private(scripts.clone(), &url, root, starts, ends)
        .with_document_title_changed_handler(move |title| {
            let _ = titles.send_event(Heard::Title(title));
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_on_page_load_handler(move |event, s| {
            #[cfg(target_os = "macos")]
            if matches!(event, wry::PageLoadEvent::Started) {
                sheets.new_page();
            }
            let started = matches!(event, wry::PageLoadEvent::Started);
            let shown = Url::parse(&s).ok();
            let shown = shown.filter(|_| may_visit(&s, local) && !inline(&s));
            let _ = proxy.send_event(Heard::Page(shown.as_ref().map(window_title), started));
        });
    // Only of the first page is it sure that the window waits for it: on Linux wry does not say
    // whether a later address is a page's or a frame's. On macOS it does not tell of a load that
    // failed, so a window would go on waiting.
    if !local && cfg!(not(target_os = "macos")) {
        let late = events.create_proxy();
        std::thread::spawn(move || {
            std::thread::sleep(slow::AFTER);
            let _ = late.send_event(Heard::Slow);
        });
    }
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().ok_or("Missing native container")?)?
    };
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    control::linux::install(&webview, local, &scripts);
    #[cfg(windows)]
    control::webview2::install(&webview, local)?;
    #[cfg(target_os = "macos")]
    if url.scheme() == LOCAL {
        scripts.store(
            without_peers(&webview),
            std::sync::atomic::Ordering::Release,
        );
    }
    #[cfg(target_os = "macos")]
    let asked = {
        let host = std::rc::Rc::new(links::Host {
            tell: Box::new(move |view, asked| asking.ask(view, asked)),
            clicked: Box::new(native::clicks(&webview)),
            local,
            alone: true,
            form: Default::default(),
        });
        (
            links::RucaBrowserLinks::install(&webview, host.clone())
                .ok_or("Could not prepare browser navigation.")?,
            dialogs::native::RucaBrowserDialogs::install(&webview, host)
                .ok_or("Could not prepare browser permissions.")?,
            window_menu::install(&webview),
        )
    };
    webview.load_url(&first_navigation(&url, cfg!(windows)))?;
    let mut waiting = true;
    let mut page_title = None;
    let mut fit = zoom::Fit::default();
    control::report(&webview, page_title.as_deref(), true);
    events.run(move |event, _, flow| {
        let _ = &webview;
        // WebKit holds its delegates weakly, and so does the menu.
        #[cfg(target_os = "macos")]
        let _ = &asked;
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Heard::Change(change)) => {
                change.apply(&webview, &mut fit, page_title.as_deref())
            }
            Event::UserEvent(Heard::Title(name)) => {
                page_title = clean_title(&name);
                control::report(&webview, page_title.as_deref(), false);
            }
            Event::UserEvent(Heard::Page(page, started)) => {
                if started {
                    page_title = None;
                }
                fit.loaded();
                control::report(&webview, page_title.as_deref(), true);
                waiting = false;
                if let Some(page) = page {
                    title = page;
                }
                window.set_title(&title);
            }
            // It may as well ask for a sign-in now, so the title does not say who keeps it.
            Event::UserEvent(Heard::Slow) if waiting => {
                window.set_title(&format!("{title} has not loaded yet"));
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *flow = ControlFlow::Exit,
            _ => (),
        }
    });
}

#[cfg(test)]
mod tab_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_initial_navigation_rewrites_only_windows_workspace_files() {
        let local = Url::parse("ruca-file://workspace/docs/a%20b.html?part=1#title").unwrap();
        assert_eq!(
            first_navigation(&local, true),
            "https://ruca-file.workspace/docs/a%20b.html?part=1#title"
        );
        assert_eq!(first_navigation(&local, false), local.as_str());
        let web = Url::parse("https://example.org/docs?file=1#x").unwrap();
        assert_eq!(first_navigation(&web, true), web.as_str());
    }

    #[test]
    fn media_only_on_an_identified_secure_site_or_the_local_development_server() {
        for address in [
            "https://example.org:8443/page",
            "http://localhost:3000",
            "http://127.0.0.1/",
            "http://[::1]:8080/",
        ] {
            assert!(media_origin(&Url::parse(address).unwrap()), "{address}");
        }
        for address in [
            "http://example.org/",
            "http://localhost.example/",
            "https://user@example.org/",
            "file:///tmp/",
            "ruca-file://workspace/root.html",
            "data:text/plain,hi",
        ] {
            assert!(!media_origin(&Url::parse(address).unwrap()), "{address}");
        }
    }

    #[test]
    fn a_local_page_gets_the_parts_of_a_page_from_its_workspace_and_nothing_else() -> io::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("work");
        std::fs::create_dir_all(root.join("docs/.cache"))?;
        std::fs::create_dir_all(root.join(".git"))?;
        std::fs::write(root.join("docs/my page.html"), "<p>hi</p>")?;
        std::fs::write(root.join("docs/style.css"), "p {}")?;
        std::fs::write(root.join("docs/한글.js"), "1")?;
        // What a page must not get, though it lies in the workspace.
        for kept in [
            ".env",
            "notes.txt",
            "data.json",
            "main.rs",
            ".git/config",
            "docs/.cache/page.html",
        ] {
            std::fs::write(root.join(kept), "secret")?;
        }
        std::fs::write(dir.path().join("secret.txt"), "no")?;
        std::fs::write(dir.path().join("outside.html"), "no")?;
        let page = local_url(&root, &root.join("docs/my page.html"))?;
        assert_eq!(page.as_str(), "ruca-file://workspace/docs/my%20page.html");
        let held = root.canonicalize()?;
        let grant = preview::Root::open(&root)?;
        assert_eq!(
            local_file(&root, &page),
            Some(held.join("docs/my page.html"))
        );
        // What the page links to beside it is served too, by names read the same everywhere.
        for (link, file) in [
            ("style.css", "docs/style.css"),
            ("%ED%95%9C%EA%B8%80.js", "docs/한글.js"),
        ] {
            let url = page.join(link).map_err(io::Error::other)?;
            assert_eq!(local_file(&root, &url), Some(held.join(file)), "{link}");
        }

        // Symlinks are judged by where they lead: out of the workspace, or to what is kept.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(dir.path().join("outside.html"), root.join("docs/out.html"))?;
            symlink(root.join(".env"), root.join("docs/env.js"))?;
            symlink(root.join(".git/config"), root.join("docs/git.css"))?;
        }
        let outside = dir.path().join("secret.txt");
        for address in [
            "ruca-file://workspace/.env".to_owned(),
            "ruca-file://workspace/notes.txt".to_owned(),
            "ruca-file://workspace/data.json".to_owned(),
            "ruca-file://workspace/main.rs".to_owned(),
            "ruca-file://workspace/.git/config".to_owned(),
            "ruca-file://workspace/docs/.cache/page.html".to_owned(),
            "ruca-file://workspace/docs/out.html".to_owned(),
            "ruca-file://workspace/docs/env.js".to_owned(),
            "ruca-file://workspace/docs/git.css".to_owned(),
            "ruca-file://workspace/../outside.html".to_owned(),
            "ruca-file://workspace/docs/%2e%2e/%2e%2e/outside.html".to_owned(),
            "ruca-file://workspace/docs%2Fstyle.css".to_owned(),
            "ruca-file://workspace/docs%5Cstyle.css".to_owned(),
            "ruca-file://workspace/docs/%ff.css".to_owned(),
            "ruca-file://elsewhere/docs/style.css".to_owned(),
            "ruca-file://workspace/docs/missing.html".to_owned(),
            "ruca-file://workspace/docs/".to_owned(),
            format!("file://{}", outside.display()),
        ] {
            let url = Url::parse(&address).map_err(io::Error::other)?;
            assert_eq!(local_file(&root, &url), None, "{address}");
            assert_eq!(
                serve(Some(&grant), &address, true).status(),
                404,
                "{address}"
            );
        }
        // Nor is such a file opened as a page in the first place.
        for kept in [".env", "notes.txt", ".git/config", "docs/.cache/page.html"] {
            assert!(local_url(&root, &root.join(kept)).is_err(), "{kept}");
        }
        assert!(local_url(&root, &dir.path().join("outside.html")).is_err());

        // What is served goes under the policy: no network, no file read as data, no frames.
        let served = serve(Some(&grant), page.as_str(), true);
        assert_eq!(served.status(), 200);
        assert_eq!(served.headers()["Content-Type"], "text/html; charset=utf-8");
        assert_eq!(&served.body()[..], b"<p>hi</p>");
        let policy = served.headers()["Content-Security-Policy"]
            .to_str()
            .unwrap();
        for rule in [
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src 'none'",
            "form-action 'none'",
        ] {
            assert!(policy.contains(rule), "{rule}");
        }
        assert_eq!(policy, local_policy(cfg!(windows), true));
        assert!(!local_policy(false, true).contains("http"));
        assert!(local_policy(false, true).contains("script-src ruca-file: 'unsafe-inline'"));
        // Windows names a page's own files by the address it shows them under, and no other.
        // Its web view cannot be kept from WebRTC, which no policy governs, so a page runs no
        // scripts there.
        assert!(local_policy(false, false).contains("script-src 'none';"));
        let windows = local_policy(true, true);
        assert!(!windows.contains("ruca-file:"));
        assert!(windows.contains("script-src 'none';"));
        assert_eq!(windows.matches("http").count(), 4);
        assert_eq!(windows.matches(" https://ruca-file.workspace ").count(), 4);
        assert_eq!(served.headers()["X-Content-Type-Options"], "nosniff");
        assert_eq!(content_type(Path::new("a.SVG")), Some("image/svg+xml"));
        // With no workspace being served, nothing is.
        assert_eq!(serve(None, page.as_str(), true).status(), 404);

        // A local page may go on to its workspace's pages, never to the web or to `file:`:
        // what it has read must not leave in an address. A web page may not come for them.
        let (local, web) = (true, false);
        assert!(may_visit(page.as_str(), local));
        assert!(!may_visit("https://example.org/?stolen", local));
        assert!(!may_visit(&format!("file://{}", outside.display()), local));
        assert!(may_visit("https://example.org/", web));
        assert!(!may_visit(page.as_str(), web));
        // A web page's own frames have no web address. A local page still has no frames.
        for made in [
            "about:blank",
            "about:srcdoc",
            "blob:https://example.org/12b96204",
        ] {
            assert!(may_visit(made, web) && !may_visit(made, local), "{made}");
        }
        for other in ["about:config", "data:text/html,hi", "javascript:alert(1)"] {
            assert!(!may_visit(other, web), "{other}");
        }
        // A window of its own is named by the file or the site, not by a page's own words.
        assert_eq!(window_title(&page), "ruca Browser — my page.html · Preview");
        let site = Url::parse("https://example.org:8443/a?b").unwrap();
        assert_eq!(
            window_title(&site),
            "ruca Browser — https://example.org:8443"
        );

        // The bar shows a local page's own address, which is read as it is while its
        // workspace is served and is nothing a user may type otherwise.
        #[cfg(target_os = "macos")]
        {
            assert_eq!(entered(page.as_str(), "google", true)?, page);
            assert!(entered(page.as_str(), "google", false).is_err());
            let web = entered("example.org", "google", true)?;
            assert_eq!(web.as_str(), "https://example.org/");
        }

        // Windows shows a local page under an HTTPS address of wry's making, which is local
        // there and a web address like any other elsewhere. Nothing near it is local.
        let shown = page
            .as_str()
            .replacen("ruca-file://", "https://ruca-file.", 1);
        assert_eq!(shown, "https://ruca-file.workspace/docs/my%20page.html");
        assert_eq!(may_visit(&shown, local), cfg!(windows));
        assert_eq!(may_visit(&shown, web), !cfg!(windows));
        let shown = Url::parse(&shown).unwrap();
        assert!(is_local(&shown, true) && !is_local(&shown, false));
        for other in [
            "https://ruca-file.workspace.example.org/",
            "https://ruca-file.example.org/",
            "https://user@ruca-file.workspace/",
            "https://ruca-file.workspace:8443/",
            "http://ruca-file.workspace/",
            "https://workspace/",
        ] {
            assert!(!is_local(&Url::parse(other).unwrap(), true), "{other}");
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_page_of_one_kind_makes_way_for_a_page_of_the_other() {
        let mut served = Some(PathBuf::from("/workspace"));
        let local = Url::parse("ruca-file://workspace/a.html").unwrap();
        let web = Url::parse("https://example.org/").unwrap();
        // A local page always gets a view of its own, and its workspace goes on being served.
        assert!(turns(&local, &mut served));
        assert!(served.is_some());
        // So does the first web page after it, and that ends the serving.
        assert!(turns(&web, &mut served));
        assert!(served.is_none());
        // From one web page to the next the view stays.
        assert!(!turns(&web, &mut served));
        assert!(turns(&local, &mut served));
    }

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
            assert!(typed(url, "google").is_err());
        }
        // A typed address may leave the scheme out; one that names another scheme may not.
        let at = |input: &str| typed(input, "duckduckgo").unwrap().to_string();
        assert_eq!(at(" localhost:3000/a "), "http://localhost:3000/a");
        assert_eq!(at("127.0.0.1:8080"), "http://127.0.0.1:8080/");
        assert_eq!(at("intranet/docs"), "http://intranet/docs");
        assert_eq!(at("example.org"), "https://example.org/");
        assert_eq!(at("https://example.org"), "https://example.org/");
        // Words are searched with the engine chosen.
        assert_eq!(at("react hooks"), "https://duckduckgo.com/?q=react+hooks");
        assert_eq!(at("rust"), "https://duckduckgo.com/?q=rust");
        assert_eq!(
            typed("a & b", "google").unwrap().as_str(),
            "https://www.google.com/search?q=a+%26+b"
        );
        assert!(typed("", "google").is_err());
        for words in [
            "TypeError: x is not a function",
            "error: failed at https://example.org/a",
            "site:https://example.org hooks",
            "why?",
            "c#",
            "24/7",
        ] {
            let query = typed(words, "duckduckgo").unwrap();
            assert_eq!(query.host_str(), Some("duckduckgo.com"), "{words}");
            let asked = query.query_pairs().next().unwrap().1.into_owned();
            assert_eq!(asked, words);
        }
        assert_eq!(at("intranet?q=1"), "http://intranet/?q=1");
        assert_eq!(at("https://example.org/a b"), "https://example.org/a%20b");
        for kept in [
            "https://test:my pwd@example.org",
            "postgres:me:my pwd@example.org",
            "data:text/html, hi there",
        ] {
            assert!(typed(kept, "google").is_err(), "{kept}");
            assert!(typed_address(kept).is_none(), "{kept}");
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod embedded_tests;
