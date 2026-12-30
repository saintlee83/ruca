//! Optional release of untouched private pages. Hidden is measured by the
//! tab layout: an open popup that temporarily covers a page is not a hide.
use super::{Browser, Page, egui};
use block2::RcBlock;
use objc2::{MainThreadOnly, runtime::AnyObject, sel};
use objc2_foundation::{NSError, NSNumber, NSObjectProtocol, NSString};
use objc2_web_kit::{WKContentWorld, WKMediaCaptureState};
use std::{
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use wry::WebViewExtMacOS;

pub(crate) const LABEL: &str = "Free inactive browser tabs";

pub(crate) fn settings(ui: &mut egui::Ui, hours: &mut Option<u16>) {
    let mut on = hours.is_some();
    if crate::controls::switch_row(ui, &mut on, LABEL).changed() {
        *hours = on.then_some(4);
    }
    crate::settings::quiet(
        ui,
        "Untouched web pages reload when reopened. Temporary site data and sign-ins may be lost. Workspace file previews stay open.",
    );
    if let Some(value) = hours {
        ui.horizontal_wrapped(|ui| {
            ui.label("After");
            let wait = ui.add(egui::DragValue::new(value).range(1..=168).suffix(" hours"));
            crate::controls::name(&wait, "Hours out of view");
            ui.label("out of view");
        });
    }
}

/// Each check belongs to one uninterrupted hidden period. Losing that
/// period also drops the receiver, including any late approval from WebKit.
#[derive(Default)]
pub(super) struct Idle {
    committed: bool,
    protected: bool,
    since: Option<Instant>,
    check: Option<Receiver<bool>>,
}

impl Idle {
    pub fn committed(&mut self) {
        // Only a direct initial web navigation can be replayed. Protect
        // subsequent links, script redirects, history and form submissions.
        self.protected |= self.committed;
        self.committed = true;
        self.visible();
    }

    fn visible(&mut self) {
        self.since = None;
        self.check = None;
    }

    fn delay(&mut self, now: Instant, hours: u16) -> Duration {
        let limit = Duration::from_secs(u64::from(hours.clamp(1, 168)) * 3600);
        let elapsed = now.saturating_duration_since(*self.since.get_or_insert(now));
        limit.saturating_sub(elapsed)
    }

    fn poll(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
        hours: u16,
        probe: impl FnOnce() -> Option<Receiver<bool>>,
    ) -> bool {
        if !self.committed || self.protected {
            return false;
        }
        let wait = self.delay(now, hours);
        if !wait.is_zero() {
            self.check = None;
            ctx.request_repaint_after(wait);
            return false;
        }
        if self.check.is_none() {
            self.check = probe();
        }
        match self.check.as_ref().map(Receiver::try_recv) {
            Some(Ok(true)) => true,
            Some(Err(mpsc::TryRecvError::Empty)) => false,
            _ => {
                // Unknown eligibility is never consent to discard the page.
                self.protected = true;
                self.check = None;
                false
            }
        }
    }
}

impl Browser {
    pub(super) fn release_if_idle(
        &mut self,
        ctx: &egui::Context,
        visible: bool,
        hours: Option<u16>,
    ) {
        let (Some(hours), Some(view), Some(native)) =
            (hours, self.page.view.as_ref(), self.page.native.as_ref())
        else {
            self.idle.visible();
            return;
        };
        if visible
            || native.interacted()
            || self.loading
            || self.find.open
            || self.downloads.running()
            || self.page.dialogs.waiting()
            || self.failure.is_some()
            || self.page.wanted.is_some()
            || self.local_root.is_some()
            || self.committed != self.explicit
            || self.saved_address() != Some(&self.url)
        {
            self.idle.visible();
            return;
        }
        // Recheck after the async reply, including same-document URL changes.
        if self
            .idle
            .poll(ctx, Instant::now(), hours, || check(ctx, view))
            && view.url().ok().as_deref() == self.address()
            && !unsafe { view.webview().isLoading() }
        {
            self.release();
        }
    }

    fn release(&mut self) {
        // An absent place delays rebuilding until the next actual display.
        // The draft and title stay in the tab. No browsing data hits disk.
        self.page = Page {
            wanted: self.committed.clone(),
            muted: self.page.muted,
            ..Default::default()
        };
        self.idle = Idle::default();
        self.find.changed_page();
    }
}

fn check(ctx: &egui::Context, view: &wry::WebView) -> Option<Receiver<bool>> {
    let web = view.webview();
    if view.is_devtools_open()
        || !web.respondsToSelector(sel!(cameraCaptureState))
        || !web.respondsToSelector(sel!(microphoneCaptureState))
        || !web
            .respondsToSelector(sel!(evaluateJavaScript:inFrame:inContentWorld:completionHandler:))
    {
        return None;
    }
    // SAFETY: The availability checks above protect older systems.
    unsafe {
        if web.isLoading()
            || web.cameraCaptureState() != WKMediaCaptureState::None
            || web.microphoneCaptureState() != WKMediaCaptureState::None
        {
            return None;
        }
    }
    // A private content world prevents a page from replacing these DOM
    // methods. No document text, inputs, or browsing identifiers are read.
    let query = NSString::from_str(
        "document.readyState==='complete' && document.contentType==='text/html' && document.designMode==='off' && !document.querySelector('input,form,textarea,select,[contenteditable],audio,video,iframe,frame,object,embed,canvas')",
    );
    let (send, receive) = mpsc::channel();
    let ctx = ctx.clone();
    let completion = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        // SAFETY: WebKit retains the result until this callback returns.
        let clean = error.is_null()
            && unsafe { result.as_ref() }
                .and_then(|v| v.downcast_ref::<NSNumber>())
                .is_some_and(NSNumber::boolValue);
        let _ = send.send(clean);
        ctx.request_repaint();
    });
    // SAFETY: Main frame only. The block and script are retained by WebKit.
    unsafe {
        let world = WKContentWorld::defaultClientWorld(web.mtm());
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &query,
            None,
            &world,
            Some(&completion),
        );
    }
    Some(receive)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_the_same_tab_again_cannot_accept_old_results_or_unload_while_visible() {
        let ctx = egui::Context::default();
        let mut idle = Idle::default();
        idle.committed();
        let now = Instant::now();
        assert_eq!(idle.delay(now, 4), Duration::from_secs(4 * 3600));
        assert_eq!(
            idle.delay(now + Duration::from_secs(3599), 0),
            Duration::from_secs(1)
        );
        assert_eq!(idle.delay(now, u16::MAX), Duration::from_secs(168 * 3600));
        let due = now + Duration::from_secs(4 * 3600);
        let (send, receive) = mpsc::channel();
        assert!(!idle.poll(&ctx, due, 4, || Some(receive)));
        idle.visible();
        assert!(send.send(true).is_err());
        assert!(!idle.poll(&ctx, now, 4, || panic!("freshly hidden")));
        idle.since = Some(now);
        assert!(!idle.poll(&ctx, due, 4, || None));
        assert!(idle.protected);
        assert!(!idle.poll(&ctx, due, 4, || panic!("ineligible")));
    }

    #[test]
    fn only_an_approved_initial_load_rebuilds_from_its_original_url() {
        let ctx = egui::Context::default();
        let mut page = Browser::default();
        let url = "https://example.org/start";
        page.restore(url);
        page.page.wanted = None;
        page.idle.committed();
        let now = Instant::now();
        page.idle.since = Some(now);
        let (tx, rx) = mpsc::channel();
        tx.send(true).unwrap();
        assert!(
            page.idle
                .poll(&ctx, now + Duration::from_secs(3600), 1, || Some(rx))
        );
        page.page.muted = true;
        page.release();
        assert!(page.page.muted);
        assert_eq!(page.page.wanted.as_ref().map(url::Url::as_str), Some(url));
        assert_eq!(page.saved_address(), Some(url));
        assert!(page.page.view.is_none() && page.page.told.is_none());
        page.idle.committed();
        page.idle.committed();
        assert!(page.idle.protected);
    }
}
