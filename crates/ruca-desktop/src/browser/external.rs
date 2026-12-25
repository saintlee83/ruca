//! Explicit system-browser navigation only. A typed address, a sleeping
//! tab's old slot, or a workspace file URL cannot substitute for this page.
use super::{Browser, address, egui, is_local};
use crate::{Desktop, Page, Tab, tabs::Tabs};
use url::Url;

pub(super) fn web_url(raw: &str) -> Option<Url> {
    let url = address(raw).ok()?;
    (!is_local(&url, cfg!(windows))).then_some(url)
}

/// Use the platform adapter for HTTP(S), never a file-manager command.
/// Only a user gesture calls this. Revalidate even a static menu target.
pub(crate) fn open_external(ctx: &egui::Context, raw: &str) {
    if let Some(url) = web_url(raw) {
        ctx.open_url(egui::OpenUrl::new_tab(url.as_str()));
    }
}

impl Browser {
    pub(super) fn external_address(&self) -> Option<&str> {
        if self.artifact.is_some() || self.local_root.is_some() {
            return None;
        }
        let raw = self.address()?;
        web_url(raw)?;
        Some(raw)
    }
}

impl Desktop {
    pub(crate) fn active_page_address(&self) -> Option<&str> {
        if self.page != Page::Workbench {
            return None;
        }
        let tabs = self.benches.get(self.workspace.as_ref()?)?;
        tabs.web_address(tabs.front()?, &self.browser)
    }
}

impl Tabs {
    /// The address `tab` shows that another browser can open too.
    pub(crate) fn web_address<'a>(&'a self, tab: &Tab, links: &'a Browser) -> Option<&'a str> {
        match tab {
            Tab::Browser => links.external_address(),
            Tab::BrowserPage(id) => self.browser_pages.open.get(id)?.external_address(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::window;
    use egui::{OpenUrl, OutputCommand};
    use egui_kittest::kittest::Queryable;
    use ruca_sessions::Uuid;
    use std::io;

    const LABEL: &str = "Open Page In Default Browser";

    #[test]
    fn sidebar_opens_only_the_current_groups_submitted_url_without_replacing_its_draft()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let first = tabs
            .browser_pages
            .restore(Uuid::new_v4(), Some("https://one.example/a"));
        let expected = "http://localhost:3030/guide?q=ok#test";
        let second = tabs.browser_pages.restore(Uuid::new_v4(), Some(expected));
        tabs.reveal(Tab::BrowserPage(first));
        tabs.reveal(Tab::BrowserPage(second));
        tabs.move_to_group(tabs.front, true, false, false);
        tabs.browser_pages.open(second).url = "https://draft.example/".into();
        h.run_steps(3);
        h.get_by_label(LABEL).click();
        h.step();
        assert!(
            h.output()
                .platform_output
                .commands
                .contains(&OutputCommand::OpenUrl(OpenUrl::new_tab(expected)))
        );
        assert_eq!(h.state().active_page_address(), Some(expected));
        assert_eq!(
            h.state().benches[&path].browser_pages.open[&second].url,
            "https://draft.example/"
        );
        h.state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .reveal(Tab::BrowserPage(first));
        h.run_steps(3);
        assert_eq!(
            h.state().active_page_address(),
            Some("https://one.example/a")
        );
        h.state_mut()
            .benches
            .get_mut(&path)
            .unwrap()
            .reveal(Tab::Chat);
        h.run_steps(3);
        assert!(h.query_by_label(LABEL).is_none());
        let app = h.state_mut();
        app.browser.restore("https://shared.example/");
        app.benches.get_mut(&path).unwrap().reveal(Tab::Browser);
        h.run_steps(3);
        assert_eq!(
            h.state().active_page_address(),
            Some("https://shared.example/")
        );
        h.state_mut().page = Page::Tasks;
        assert!(h.state().active_page_address().is_none());
        Ok(())
    }

    #[test]
    fn invalid_drafts_local_grants_and_credentials_cannot_be_handed_to_the_system() {
        let ctx = egui::Context::default();
        let mut browser = Browser {
            url: "https://unsent.example/".into(),
            ..Default::default()
        };
        assert!(browser.external_address().is_none());
        for denied in [
            "file:///tmp/page.html",
            "ruca-file://workspace/readme.html",
            "javascript:void(0)",
            "https://u:p@example.org/",
            "data:text/plain,a",
            "mailto:owner@example.org",
            "https://example.org/\nother",
        ] {
            let output = ctx.run(Default::default(), |ctx| open_external(ctx, denied));
            assert!(
                !output
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c, OutputCommand::OpenUrl(_)))
            );
        }
        browser.committed = Some(Url::parse("https://user:pass@example.org/").unwrap());
        assert!(browser.external_address().is_none());
        browser.committed = Some(Url::parse("ruca-file://workspace/private.html").unwrap());
        assert!(browser.external_address().is_none());
    }
}
