//! Link destinations are ephemeral, display-only state. The native view
//! overlays egui, so its status line gets a stable slot below the document.
//! Changing a link must not move the target away from the pointer.
use super::{Url, egui, external::web_url};
use crate::{controls, theme};
use egui::{Rect, Ui, pos2};

const HEIGHT: f32 = 20.;

/// Never permit hrefs to change the trust boundary of the originating
/// page. A local status shows the workspace scheme, never a disk location.
#[cfg(target_os = "macos")]
fn destination(raw: &str, local: bool) -> Option<Url> {
    use super::{local_origin, servable, unescaped};
    if !local {
        return web_url(raw);
    }
    if raw.len() > 8192 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !local_origin(&url) {
        return None;
    }
    let mut path = std::path::PathBuf::new();
    for part in url.path_segments()? {
        let name = unescaped(part)?;
        if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) {
            return None;
        }
        path.push(name);
    }
    servable(&path).then_some(url)
}

/// Takes the strip off the bottom of a page's `place`, unless that leaves the page too little.
#[cfg(target_os = "macos")]
pub(super) fn strip(place: &mut Rect) -> Option<Rect> {
    if place.height() < HEIGHT * 2. {
        return None;
    }
    let area = place.with_min_y(place.bottom() - HEIGHT);
    place.set_bottom(area.top());
    Some(area)
}

pub(super) fn ground(ui: &Ui, area: Rect) -> egui::Painter {
    let p = theme::palette(ui.ctx());
    let painter = ui.painter().with_clip_rect(area);
    painter.rect_filled(area, 0, p.frame());
    painter.hline(area.x_range(), area.top(), p.hairline());
    painter
}

fn paint(ui: &Ui, area: Rect, url: Option<&Url>, local: bool) {
    let p = theme::palette(ui.ctx());
    let painter = ground(ui, area);
    let label = match url {
        Some(target) => target.as_str(),
        None if local => "Workspace preview",
        None => "Private session",
    };
    let font = theme::mono(11.);
    let color = if url.is_some() {
        p.foreground
    } else {
        p.muted_foreground
    };
    let width = (area.width() - 16.).max(0.);
    let mut head = controls::truncated(ui, label, font.clone(), color, width);
    // Keep the origin ahead of any path suffix. Extremely narrow splits
    // always give the available space to the beginning of the address.
    if head.elided
        && width > 270.
        && let Some(url) = url
    {
        let path = &url[url::Position::BeforePath..];
        if let Some((at, _)) = path.char_indices().rev().nth(19) {
            let tail = controls::truncated(ui, &path[at..], font.clone(), color, width * 0.4);
            let room = width - tail.size().x;
            let origin = &url[..url::Position::BeforePath];
            if !tail.elided && !controls::truncated(ui, origin, font.clone(), color, room).elided {
                head = controls::truncated(ui, label, font, color, room);
                painter.galley(
                    pos2(
                        area.left() + 8. + head.size().x,
                        area.center().y - tail.size().y / 2.,
                    ),
                    tail,
                    color,
                );
            }
        }
    }
    painter.galley(
        pos2(area.left() + 8., area.center().y - head.size().y / 2.),
        head,
        color,
    );
    if let Some(url) = url {
        let status = ui.interact(
            area,
            ui.id().with("browser-link-status"),
            egui::Sense::hover(),
        );
        status.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Link destination")
        });
        ui.ctx().accesskit_node_builder(status.id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_label("Link destination");
            node.set_value(url.as_str());
        });
    }
}

/// The built-in start page has no overlaid web view. Keep its strip clear
/// of the link that triggered it, including at the bottom of a short pane.
pub(super) fn start_page(ui: &Ui, bounds: Rect, hovered: Option<&Url>) {
    let Some(url) = hovered.and_then(|u| web_url(u.as_str())) else {
        return;
    };
    if bounds.height() < HEIGHT * 2. {
        return;
    }
    let bottom = bounds.with_min_y(bounds.bottom() - HEIGHT);
    let area = if ui.rect_contains_pointer(bottom) {
        bounds.with_max_y(bounds.top() + HEIGHT)
    } else {
        bottom
    };
    paint(ui, area, Some(&url), false);
}

#[cfg(target_os = "macos")]
mod embedded {
    use super::{Rect, Ui, Url, destination, egui, paint};
    use block2::RcBlock;
    use objc2::{MainThreadOnly, runtime::AnyObject, sel};
    use objc2_foundation::{NSError, NSObjectProtocol, NSString};
    use objc2_web_kit::WKContentWorld;
    use std::{
        sync::mpsc::{self, Receiver, TryRecvError},
        time::{Duration, Instant},
    };
    use wry::WebViewExtMacOS;

    const SETTLE: Duration = Duration::from_millis(80);
    const RECHECK: Duration = Duration::from_millis(400);
    const TIMEOUT: Duration = Duration::from_secs(2);

    #[derive(Default)]
    pub(crate) struct Status {
        due: Option<Instant>,
        pending: Option<(Instant, Receiver<Option<String>>)>,
        shown: Option<Url>,
    }

    impl Status {
        pub fn clear(&mut self) {
            *self = Self::default();
        }

        pub fn show(&self, ui: &Ui, area: Rect, local: bool) {
            paint(ui, area, self.shown.as_ref(), local);
        }

        pub fn sample(
            &mut self,
            ctx: &egui::Context,
            view: &wry::WebView,
            local: bool,
            moved: bool,
        ) {
            if !moved && self.due.is_none() && self.pending.is_none() {
                return;
            }
            let web = view.webview();
            let inside = web.window().is_some_and(|window| {
                let point =
                    web.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
                let rect = web.bounds();
                window.isKeyWindow()
                    && (rect.origin.x..rect.origin.x + rect.size.width).contains(&point.x)
                    && (rect.origin.y..rect.origin.y + rect.size.height).contains(&point.y)
            });
            if !inside {
                self.clear();
                return;
            }
            self.tick(ctx, Instant::now(), moved, local, || read(ctx, view));
        }

        fn tick(
            &mut self,
            ctx: &egui::Context,
            now: Instant,
            moved: bool,
            local: bool,
            read: impl FnOnce() -> Option<Receiver<Option<String>>>,
        ) {
            if moved {
                // Dropping the receiver invalidates stale replies even when
                // the next link happens to have the same destination.
                self.pending = None;
                self.shown = None;
                self.due = Some(now + SETTLE);
            }
            if let Some((at, reply)) = &self.pending {
                match reply.try_recv() {
                    Ok(raw) => {
                        self.shown = raw.and_then(|value| destination(&value, local));
                        self.pending = None;
                        self.due = self.shown.as_ref().map(|_| now + RECHECK);
                    }
                    Err(TryRecvError::Empty) if now.duration_since(*at) < TIMEOUT => {
                        ctx.request_repaint_after(TIMEOUT.saturating_sub(now.duration_since(*at)));
                        return;
                    }
                    _ => self.clear(),
                }
            }
            if let Some(due) = self.due {
                if due > now {
                    ctx.request_repaint_after(due.duration_since(now));
                } else if let Some(receiver) = read() {
                    self.pending = Some((now, receiver));
                    self.due = None;
                    ctx.request_repaint_after(TIMEOUT);
                } else {
                    self.clear();
                }
            }
        }
    }

    /// WebKit's public navigation API does not expose hover. Inspect only
    /// the top-frame anchor under the pointer, in a separate content world
    /// without adding a script handler or a callable bridge to the page.
    fn read(ctx: &egui::Context, view: &wry::WebView) -> Option<Receiver<Option<String>>> {
        let web = view.webview();
        if !web
            .respondsToSelector(sel!(evaluateJavaScript:inFrame:inContentWorld:completionHandler:))
        {
            return None;
        }
        let query = NSString::from_str(
            "(() => { const href = document.querySelector('a[href]:hover,area[href]:hover')?.href; return typeof href === 'string' && href.length <= 8192 ? href : null; })()",
        );
        let (send, reply) = mpsc::channel();
        let ctx = ctx.clone();
        let result = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            // SAFETY: WebKit owns the result for the duration of this callback.
            let target = if error.is_null() {
                unsafe { value.as_ref() }
                    .and_then(|value| value.downcast_ref::<NSString>())
                    .map(|s| s.to_string())
            } else {
                None
            };
            if send.send(target).is_ok() {
                ctx.request_repaint();
            }
        });
        // SAFETY: Main frame, constant script and availability-checked API.
        unsafe {
            let world = WKContentWorld::defaultClientWorld(web.mtm());
            web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                &query,
                None,
                &world,
                Some(&result),
            );
        }
        Some(reply)
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::{Tab, tests::window};
        use egui_kittest::kittest::Queryable;
        use ruca_sessions::Uuid;
        use std::io;

        #[test]
        fn navigation_motion_and_timeout_discard_outdated_replies() {
            let mut status = Status::default();
            let ctx = egui::Context::default();
            let now = Instant::now();
            let (send, rx) = mpsc::channel();
            status.tick(&ctx, now, true, false, || {
                panic!("wait for the pointer to settle")
            });
            status.tick(&ctx, now + SETTLE, false, false, || Some(rx));
            status.tick(&ctx, now + SETTLE, true, false, || {
                panic!("stale reply must be discarded")
            });
            assert!(send.send(Some("https://old.example/".into())).is_err());
            let (send, rx) = mpsc::channel();
            status.tick(&ctx, now + SETTLE * 2, false, false, || Some(rx));
            let current = "https://new.example/page?search=abc#next";
            send.send(Some(current.into())).unwrap();
            status.tick(&ctx, now + SETTLE * 2, false, false, || {
                panic!("do not poll on every frame")
            });
            assert_eq!(status.shown.as_ref().map(Url::as_str), Some(current));
            let (send, rx) = mpsc::channel();
            let later = now + SETTLE * 2 + RECHECK;
            status.tick(&ctx, later, false, false, || Some(rx));
            status.tick(&ctx, later + TIMEOUT, false, false, || {
                panic!("do not repeat a stalled lookup")
            });
            assert!(send.send(Some(current.into())).is_err());
            assert!(status.shown.is_none() && status.due.is_none());
            let (send, rx) = mpsc::channel();
            status.tick(&ctx, later + TIMEOUT, true, false, || None);
            status.tick(&ctx, later + TIMEOUT + SETTLE, false, false, || Some(rx));
            status.clear();
            assert!(send.send(Some(current.into())).is_err());
        }

        #[test]
        fn only_ordinary_web_links_or_the_views_own_supported_local_names_are_displayable() {
            let local = "ruca-file://workspace/docs/%ED%95%9C%EA%B8%80.html#next";
            let web = "https://example.org:8443/a?b=1#item";
            assert_eq!(destination(web, false).unwrap().as_str(), web);
            assert_eq!(destination(local, true).unwrap().as_str(), local);
            assert!(destination(local, false).is_none());
            assert!(destination(web, true).is_none());
            for denied in [
                "file:///tmp/external",
                "https://name:password@example.org/",
                "javascript:alert(1)",
                "data:text/plain,ok",
                "mailto:a@example.org",
                "ruca-file://workspace/.git/info.html",
                "ruca-file://workspace/%2Eenv",
                "ruca-file://workspace/a%2Fsecret.html",
                "ruca-file://workspace/file.rs",
                "ruca-file://another/a.html",
            ] {
                for local in [false, true] {
                    assert!(destination(denied, local).is_none(), "{denied} in {local}");
                }
            }
        }

        #[test]
        fn only_the_owning_split_renders_a_target_and_navigation_clears_it_without_resizing()
        -> io::Result<()> {
            let root = tempfile::tempdir()?;
            let mut h = window(root.path())?;
            let path = h.state().workspace.clone().unwrap();
            let tabs = h.state_mut().benches.get_mut(&path).unwrap();
            let first = tabs
                .browser_pages
                .restore(Uuid::new_v4(), Some("https://first.example/"));
            let second = tabs
                .browser_pages
                .restore(Uuid::new_v4(), Some("https://second.example/"));
            tabs.reveal(Tab::BrowserPage(first));
            tabs.reveal(Tab::BrowserPage(second));
            tabs.move_to_group(tabs.front, true, false, false);
            h.run_steps(3);
            let tabs = h.state_mut().benches.get_mut(&path).unwrap();
            let page = &mut tabs.browser_pages.open(first).page;
            page.wanted = None;
            page.shown = page.place;
            let (tx, rx) = mpsc::channel();
            page.told = Some(rx);
            let initial = page.place.unwrap();
            let target = format!(
                "https://first.example/docs/{}/guide?page=5#footer",
                "x".repeat(250)
            );
            page.hover.shown = Some(Url::parse(&target).unwrap());
            h.run_steps(3);
            let strip = h.get_by_label("Link destination");
            assert_eq!(strip.value().as_deref(), Some(target.as_str()));
            assert!(strip.rect().top() >= initial.bottom());
            assert!(strip.rect().right() <= initial.right() + 0.1);
            let snapshot = serde_json::to_string(&h.state().snapshot(&h.ctx))?;
            assert!(!snapshot.contains(&target));
            let page = &h.state().benches[&path].browser_pages.open[&first].page;
            assert_eq!(page.place, Some(initial));
            tx.send(crate::browser::Told::Started(
                "https://first.example/changed".into(),
            ))
            .unwrap();
            h.run_steps(2);
            assert!(h.query_by_label("Link destination").is_none());
            assert!(matches!(h.state().front_tab(),Some(Tab::BrowserPage(id)) if *id==second));
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) use embedded::Status;
