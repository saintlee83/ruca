//! Retry the approved navigation, never whatever happens to be in a draft
//! address bar. The existing workspace Ports reader supplies server readiness.
use super::{Browser, Page, Url, address, egui, inline, may_visit};
use std::time::Instant;

pub(super) struct Failure {
    message: String,
    wait: Option<(u16, Instant)>,
}

fn loopback_port(url: &Url) -> Option<u16> {
    if !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
        return None;
    }
    url.port()
}

fn reason(domain: &str, code: isize) -> Option<String> {
    let cause = match (domain, code) {
        // Stop, superseded loads and transitions to a download are not errors.
        ("NSURLErrorDomain", -999) | ("WebKitErrorDomain", 102) => return None,
        ("NSURLErrorDomain", -1001) => "The server took too long to respond.",
        ("NSURLErrorDomain", -1003 | -1006) => "The server name could not be resolved.",
        ("NSURLErrorDomain", -1004) => "The browser could not connect to the server.",
        ("NSURLErrorDomain", -1005) => "The network connection was lost.",
        ("NSURLErrorDomain", -1007) => "The page redirected too many times.",
        ("NSURLErrorDomain", -1009) => "The network is offline.",
        ("NSURLErrorDomain", -1206..=-1200) => "The browser could not verify a secure connection.",
        _ => return Some(format!("WebKit could not load this page (error {code}).")),
    };
    Some(cause.to_owned())
}

impl Browser {
    pub(super) fn reported_url(&self, raw: &str) -> Option<Url> {
        let local = self.local_root.is_some();
        if !may_visit(raw, local) {
            return None;
        }
        // A document the page made itself is shown as what it is, and never saved.
        if local || inline(raw) {
            Url::parse(raw).ok()
        } else {
            address(raw).ok()
        }
    }

    /// The address that was asked for last, whose page may not have come yet.
    fn on_its_way(&mut self) -> Option<Url> {
        let pending = self.pending.take().map(|pending| pending.url);
        pending.or_else(|| self.committed.clone())
    }

    /// The page in view gave itself another address of its site without loading anything.
    pub(super) fn moved(&mut self, raw: &str, editing: bool) {
        if self.local_root.is_none()
            && self.page.wanted.is_none()
            && self.failure.is_none()
            && let Some(url) = self.reported_url(raw)
            && let Some(now) = &mut self.committed
            && now.origin() == url.origin()
        {
            if !editing {
                self.url = url.to_string();
            }
            *now = url;
        }
    }

    /// A load that was stopped or became a download leaves the page that was there, `shown`.
    fn stayed(&mut self, shown: Option<&str>, stopped: bool, editing: bool) {
        self.page.empty = shown.is_none();
        if self.page.wanted.is_some() {
            return;
        }
        if let Some(url) = shown.and_then(|raw| self.reported_url(raw)) {
            if !editing {
                self.url = url.to_string();
            }
            self.committed = Some(url);
        } else if shown.is_none() && !stopped {
            // Kept, the address would download the file again at every start.
            self.committed = None;
        }
    }

    pub(super) fn failed(
        &mut self,
        url: Option<String>,
        domain: &str,
        code: isize,
        shown: Option<&str>,
        editing: bool,
    ) {
        let Some(message) = reason(domain, code) else {
            self.loading = false;
            self.pending = None;
            self.stayed(shown, code == -999, editing);
            return;
        };
        let destination = match url {
            Some(raw) => {
                let Some(url) = self.reported_url(&raw) else {
                    self.loading = false;
                    self.pending = None;
                    return;
                };
                Some(url)
            }
            None => self.on_its_way(),
        };
        // Only reconnect an explicitly opened loopback address, after a
        // fresh scan sees the requested port in this same workspace.
        let wait = destination
            .as_ref()
            .filter(|url| {
                Some(*url) == self.explicit.as_ref()
                    && domain == "NSURLErrorDomain"
                    && code == -1004
            })
            .and_then(loopback_port)
            .map(|port| (port, Instant::now()));
        self.failed_load(destination, message, wait, editing);
    }

    pub(super) fn failed_load(
        &mut self,
        destination: Option<Url>,
        message: String,
        wait: Option<(u16, Instant)>,
        editing: bool,
    ) {
        self.loading = false;
        self.pending = None;
        self.title = None;
        self.page.hover.clear();
        self.find.changed_page();
        if !editing && let Some(url) = &destination {
            self.url = url.to_string();
        }
        self.committed = destination;
        self.failure = Some(Failure { message, wait });
    }

    pub(super) fn crashed(&mut self) {
        let destination = self.on_its_way();
        self.page = Page {
            muted: self.page.muted,
            ..Page::default()
        };
        self.failed_load(
            destination,
            "The page process stopped unexpectedly.".into(),
            None,
            true,
        );
    }

    pub(super) fn retry(&mut self) {
        if let Some(url) = self.committed.clone() {
            if self.reported_url(url.as_str()).is_none() {
                return;
            }
            self.navigate(url);
        }
    }

    pub(crate) fn watch_servers(&self) -> bool {
        self.failure
            .as_ref()
            .is_some_and(|failure| failure.wait.is_some())
            || (self.page.view.is_none() && self.page.wanted.is_none() && self.failure.is_none())
    }

    pub(crate) fn servers_updated(&mut self, ctx: &egui::Context, scan: Option<Instant>) {
        let Some((port, since)) = self.failure.as_ref().and_then(|failure| failure.wait) else {
            return;
        };
        let (focused, follows) = self.address_focus(ctx);
        if self.servers.contains(&port)
            && scan.is_some_and(|at| at > since)
            && (!focused || follows)
        {
            self.retry();
            // Retry once per explicit request, even when something else has
            // just started listening but is not yet serving HTTP.
            self.explicit = None;
            ctx.request_repaint();
        }
    }

    pub(super) fn failure_panel(&mut self, ui: &mut egui::Ui) {
        let Some(failure) = &self.failure else { return };
        let mut retry = false;
        let mut stop = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space((ui.available_height() * 0.2).min(88.));
            ui.vertical_centered(|ui| {
                ui.set_max_width(ui.available_width().min(470.));
                ui.heading("This page couldn’t load");
                ui.add_space(8.);
                ui.label(&failure.message);
                if let Some(url) = self.committed.as_ref() {
                    ui.add(egui::Label::new(egui::RichText::new(url.as_str()).weak()).truncate())
                        .on_hover_text(url.as_str());
                    ui.add_space(10.);
                    retry = crate::controls::primary_button(ui, true, "Retry").clicked();
                }
                if let Some((port, _)) = failure.wait {
                    ui.add_space(10.);
                    ui.weak(format!(
                        "Waiting for this workspace’s server on port {port}…"
                    ));
                    stop = ui.small_button("Stop waiting").clicked();
                }
            });
        });
        if retry {
            self.retry();
            ui.ctx().request_repaint();
        } else if stop && let Some(error) = &mut self.failure {
            error.wait = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_requested_workspace_server_is_retried_once_after_a_fresh_scan() {
        let ctx = egui::Context::default();
        let mut page = Browser::default();
        let url = "http://127.0.0.1:3456/page";
        let before = Instant::now();
        page.restore(url);
        page.page.wanted = None;
        page.failed(Some(url.into()), "NSURLErrorDomain", -1004, None, false);
        assert!(page.watch_servers());
        page.servers = vec![3456];
        page.servers_updated(&ctx, Some(before));
        assert!(page.failure.is_some());
        page.servers = vec![3457];
        page.servers_updated(&ctx, Some(Instant::now()));
        assert!(page.failure.is_some());
        page.servers = vec![3456];
        page.servers_updated(&ctx, Some(Instant::now()));
        assert!(page.failure.is_none());
        assert_eq!(page.page.wanted.as_ref().map(Url::as_str), Some(url));
        page.failed(Some(url.into()), "NSURLErrorDomain", -1004, None, false);
        assert!(!page.watch_servers());
        for address in [
            "https://example.org:3456/",
            "http://localhost:3456/redirect",
            "https://[::1]:3456/",
        ] {
            page.restore(url);
            page.failed(Some(address.into()), "NSURLErrorDomain", -1004, None, false);
            assert!(!page.watch_servers());
        }
    }

    #[test]
    fn cancelled_or_invalid_navigations_cannot_replace_the_page_or_trigger_a_retry() {
        let mut page = Browser::default();
        page.restore("https://example.org/");
        for (domain, code, url) in [
            ("NSURLErrorDomain", -999, "https://example.org/other"),
            ("WebKitErrorDomain", 102, "https://example.org/download"),
            ("NSURLErrorDomain", -1004, "https://user:pass@example.org/"),
            (
                "NSURLErrorDomain",
                -1004,
                "ruca-file://workspace/readme.html",
            ),
            ("NSURLErrorDomain", -1004, "file:///tmp/page.html"),
        ] {
            page.page.wanted = None;
            page.failed(
                Some(url.into()),
                domain,
                code,
                Some("https://example.org/"),
                false,
            );
            assert!(page.failure.is_none());
            assert_eq!(page.saved_address(), Some("https://example.org/"));
        }
    }

    #[test]
    fn a_stopped_load_or_a_download_leaves_the_address_of_the_page_in_view() {
        let ctx = egui::Context::default();
        let file = "https://files.example/a.zip";
        let home = "https://example.org/";
        for (domain, code) in [("WebKitErrorDomain", 102), ("NSURLErrorDomain", -999)] {
            let mut page = Browser::default();
            page.restore(home);
            page.title = Some("Home".into());
            page.navigate(Url::parse(file).unwrap());
            // An answer about the page before cannot undo what the user just asked for.
            page.failed(Some(home.into()), domain, code, Some(home), false);
            assert_eq!(page.saved_address(), Some(file));
            page.page.wanted = None;
            page.failed(Some(file.into()), domain, code, Some(home), false);
            assert_eq!(page.saved_address(), Some(home));
            assert_eq!(page.url, home);
            assert_eq!(page.title.as_deref(), Some("Home"));
        }
        // With no page before it, a download is not what the next start opens.
        let mut page = Browser::default();
        page.restore(file);
        page.page.wanted = None;
        page.failed(Some(file.into()), "WebKitErrorDomain", 102, None, false);
        assert!(page.saved_address().is_none());
        assert_eq!(page.url, file);
        // A first load that was stopped keeps its address, and Reload loads it: WebKit has
        // nothing to reload yet.
        page.restore(home);
        page.page.wanted = None;
        page.failed(Some(home.into()), "NSURLErrorDomain", -999, None, false);
        assert_eq!(page.saved_address(), Some(home));
        assert!(page.page.empty);
        page.apply(&ctx, super::super::Action::Reload);
        assert_eq!(page.page.wanted.as_ref().map(Url::as_str), Some(home));
    }

    #[test]
    fn a_document_a_page_made_itself_replaces_the_address_and_is_not_saved() {
        let ctx = egui::Context::default();
        for made in ["blob:https://example.org/12b96204", "about:blank"] {
            let mut page = Browser::default();
            page.restore("https://example.org/");
            page.page.wanted = None;
            let (tx, rx) = std::sync::mpsc::channel();
            page.page.told = Some(rx);
            for event in [super::super::Told::Started, super::super::Told::Finished] {
                tx.send(event(made.into())).unwrap();
            }
            page.receive(&ctx, None);
            assert_eq!((page.address(), &*page.url), (Some(made), made));
            assert!(page.saved_address().is_none() && page.external_address().is_none());
        }
    }

    #[test]
    fn a_page_that_moves_within_its_site_takes_its_address_along() {
        let mut page = Browser::default();
        page.restore("http://localhost:3000/");
        let route = "http://localhost:3000/settings?tab=2#top";
        // The page before the one the user just asked for has no say.
        page.moved(route, false);
        assert_eq!(page.saved_address(), Some("http://localhost:3000/"));
        page.page.wanted = None;
        page.moved(route, false);
        assert_eq!((page.saved_address(), &*page.url), (Some(route), route));
        // What the user is typing stays.
        page.url = "draft".into();
        page.moved("http://localhost:3000/next", true);
        assert_eq!(page.url, "draft");
        // A page only ever moves within its own site.
        for other in [
            "http://localhost:3001/",
            "https://example.org/",
            "ruca-file://workspace/a.html",
        ] {
            page.moved(other, false);
            assert_eq!(page.saved_address(), Some("http://localhost:3000/next"));
        }
    }
}
