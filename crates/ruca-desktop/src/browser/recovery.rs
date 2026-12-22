//! Retry the approved navigation, never whatever happens to be in a draft
//! address bar. The existing workspace Ports reader supplies server readiness.
use super::{Browser, Page, Url, address, egui, may_visit};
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
        if local {
            Url::parse(raw).ok()
        } else {
            address(raw).ok()
        }
    }

    pub(super) fn failed(&mut self, url: Option<String>, domain: &str, code: isize, editing: bool) {
        let Some(message) = reason(domain, code) else {
            self.loading = false;
            self.pending = None;
            return;
        };
        let destination = match url {
            Some(raw) => {
                let Some(url) = self.reported_url(&raw) else {
                    return;
                };
                Some(url)
            }
            None => self.pending.take().or_else(|| self.committed.clone()),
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
        let destination = self.pending.take().or_else(|| self.committed.clone());
        self.page = Page::default();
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
        if self.servers.contains(&port)
            && scan.is_some_and(|at| at > since)
            && !self
                .address_input
                .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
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
        page.failed(Some(url.into()), "NSURLErrorDomain", -1004, false);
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
        page.failed(Some(url.into()), "NSURLErrorDomain", -1004, false);
        assert!(!page.watch_servers());
        for address in [
            "https://example.org:3456/",
            "http://localhost:3456/redirect",
            "https://[::1]:3456/",
        ] {
            page.restore(url);
            page.failed(Some(address.into()), "NSURLErrorDomain", -1004, false);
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
            page.failed(Some(url.into()), domain, code, false);
            assert!(page.failure.is_none());
            assert_eq!(page.saved_address(), Some("https://example.org/"));
        }
    }
}
