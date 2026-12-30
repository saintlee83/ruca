//! WebKit's side of the dialogs: the delegate that hears a page ask, and the sheets that ask for
//! a page in a window of its own, which has no egui to draw them.
use super::{Asked, Dialogs, HELD, Kind, STOP};
use crate::browser::{Url, address, links::Host, printing};
use block2::{Block, RcBlock};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject, Sel},
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSControlStateValueOn,
    NSModalResponse, NSTextField,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSSize, NSString, NSTimer};
use objc2_web_kit::{
    WKFrameInfo, WKMediaCaptureType, WKNavigationAction, WKPermissionDecision, WKSecurityOrigin,
    WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
    time::Instant,
};
use wry::WebViewExtMacOS;

pub(in crate::browser) struct State {
    original: Retained<ProtocolObject<dyn WKUIDelegate>>,
    host: Rc<Host>,
    /// When the last print a script asked for was done.
    printed: Rc<Cell<Option<Instant>>>,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. WebKit
    // invokes this per-view delegate on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    pub(in crate::browser) struct RucaBrowserDialogs;

    unsafe impl NSObjectProtocol for RucaBrowserDialogs {}

    impl RucaBrowserDialogs {
        // wry goes on answering for file choosers and permissions, and for new windows' links.
        #[unsafe(method(respondsToSelector:))]
        fn responds(&self, selector: Sel) -> bool {
            let own: bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            own || self.ivars().original.respondsToSelector(selector)
        }

        #[unsafe(method_id(forwardingTargetForSelector:))]
        fn forward(&self, selector: Sel) -> Option<Retained<ProtocolObject<dyn WKUIDelegate>>> {
            let original = &self.ivars().original;
            original.respondsToSelector(selector).then(|| original.clone())
        }

        // WebKit asks to print by this private method only, and does nothing without it. The
        // page's script waits until `done` is called, which WebKit insists on.
        #[unsafe(method(_webView:printFrame:pdfFirstPageSize:completionHandler:))]
        fn print(&self, view: &WKWebView, frame: &AnyObject, _size: NSSize, done: &Block<dyn Fn()>) {
            let printed = self.ivars().printed.clone();
            if view.isHiddenOrHasHiddenAncestor() || !printing::may_ask(printed.get(), Instant::now()) {
                done.call(());
                return;
            }
            let done = done.copy();
            printing::print(view, Some(frame), move || {
                printed.set(Some(Instant::now()));
                done.call(());
            });
        }
    }

    unsafe impl WKUIDelegate for RucaBrowserDialogs {
        // A script opens a window without asking the navigation delegate about its address.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn window(
            &self,
            view: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            let State { original, host, .. } = self.ivars();
            if host.new_window(view, action) {
                None
            } else {
                // SAFETY: Passes the call on as WebKit made it.
                unsafe {
                    original
                        .webView_createWebViewWithConfiguration_forNavigationAction_windowFeatures(
                            view,
                            configuration,
                            action,
                            features,
                        )
                }
            }
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media(
            &self,
            view: &WKWebView,
            from: &WKSecurityOrigin,
            frame: &WKFrameInfo,
            kind: WKMediaCaptureType,
            answer: &Block<dyn Fn(WKPermissionDecision)>,
        ) {
            let host = &self.ivars().host;
            let site = security_origin(from);
            let frame = origin(frame);
            let device = match kind {
                WKMediaCaptureType::Camera => Some("camera"),
                WKMediaCaptureType::Microphone => Some("microphone"),
                WKMediaCaptureType::CameraAndMicrophone => Some("camera and microphone"),
                _ => None,
            };
            let Some((site, device)) = site.zip(device).filter(|(site, _)| {
                !host.local
                    && !view.isHiddenOrHasHiddenAncestor()
                    && frame.as_ref().is_some_and(|frame| frame.origin() == site.origin())
                    && crate::browser::media_origin(site)
            }) else {
                answer.call((WKPermissionDecision::Deny,));
                return;
            };
            let answer = answer.copy();
            let asked = Asked::media(&site, device, move |yes| {
                let decision = if yes {
                    WKPermissionDecision::Grant
                } else {
                    WKPermissionDecision::Deny
                };
                answer.call((decision,));
            });
            (host.tell)(view, asked);
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn()>,
        ) {
            let done = done.copy();
            self.ask(view, Kind::Alert, frame, message, None, move |_| done.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            self.ask(view, Kind::Confirm, frame, message, None, move |answer| {
                done.call((Bool::new(answer.is_some()),));
            });
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            view: &WKWebView,
            message: &NSString,
            text: Option<&NSString>,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn(*mut NSString)>,
        ) {
            let done = done.copy();
            self.ask(view, Kind::Prompt, frame, message, text, move |answer| {
                let answer = answer.map(NSString::from_str);
                done.call((answer.as_deref().map_or(std::ptr::null_mut(), |text| {
                    std::ptr::from_ref(text).cast_mut()
                }),));
            });
        }
    }
);

impl RucaBrowserDialogs {
    /// Passes on what the page of `view` asks for as long as the delegate is kept.
    pub fn install(view: &wry::WebView, host: Rc<Host>) -> Option<Retained<Self>> {
        let web = view.webview();
        // SAFETY: These are the original weak delegate and its replacement
        // for this exact WKWebView. Both have strong owners until teardown.
        unsafe {
            let this = Self::alloc(web.mtm()).set_ivars(State {
                original: web.UIDelegate()?,
                host,
                printed: Rc::default(),
            });
            let this: Retained<Self> = msg_send![super(this), init];
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*this)));
            Some(this)
        }
    }

    fn ask(
        &self,
        view: &WKWebView,
        kind: Kind,
        frame: &WKFrameInfo,
        message: &NSString,
        text: Option<&NSString>,
        answer: impl FnOnce(Option<&str>) + 'static,
    ) {
        let text = text.map(NSString::to_string).unwrap_or_default();
        let origin = origin(frame);
        let asked = Asked::new(kind, origin.as_ref(), &message.to_string(), &text, answer);
        (self.ivars().host.tell)(view, asked);
    }
}

/// The site of the frame that asks, so an embedded page cannot speak as the one around it.
pub(in crate::browser) fn origin(frame: &WKFrameInfo) -> Option<Url> {
    // SAFETY: Side-effect-free getters of the frame WebKit passed to its delegate.
    let origin = unsafe { frame.securityOrigin() };
    security_origin(&origin)
}

fn security_origin(origin: &WKSecurityOrigin) -> Option<Url> {
    // SAFETY: Side-effect-free getters on the native origin.
    let origin = unsafe {
        let (scheme, host) = (origin.protocol(), origin.host());
        match origin.port() {
            0 => format!("{scheme}://{host}"),
            port => format!("{scheme}://{host}:{port}"),
        }
    };
    address(&origin).ok()
}

/// `message` as far as a sheet keeps its buttons on the screen.
// shortcut: the rest is not shown, put the words in a scrolling view if pages need more.
pub(super) fn brief(message: &str) -> String {
    let mut lines = message.trim_end().lines();
    let all = lines.by_ref().take(20).collect::<Vec<_>>().join("\n");
    let mut text: String = all.chars().take(1000).collect();
    if text.len() < all.len() || lines.next().is_some() {
        text.push('…');
    }
    text
}

/// The dialogs of a page in a window of its own.
#[derive(Default)]
pub(in crate::browser) struct Sheets {
    dialogs: RefCell<Dialogs>,
    shown: RefCell<Option<Retained<NSAlert>>>,
}

impl Sheets {
    /// Another page is in the window. A question of the last one goes unanswered with it.
    pub fn new_page(&self) {
        let alert = self.shown.take();
        drop(self.dialogs.take());
        if let Some(sheet) = alert.map(|alert| alert.window())
            && let Some(window) = sheet.sheetParent()
        {
            window.endSheet(&sheet);
        }
    }

    pub fn ask(self: &Rc<Self>, view: &WKWebView, asked: Asked) {
        let Some(window) = view.window() else { return };
        if self.dialogs.borrow().waiting() {
            return;
        }
        self.dialogs.borrow_mut().ask(asked);
        let Some((alert, field)) = self.alert(view) else {
            return;
        };
        self.shown.replace(Some(alert.clone()));
        let (this, own) = (self.clone(), alert.clone());
        let capture = self
            .dialogs
            .borrow()
            .open
            .as_ref()
            .is_some_and(|o| o.asked.kind == Kind::Capture);
        let accepted = if capture {
            NSAlertSecondButtonReturn
        } else {
            NSAlertFirstButtonReturn
        };
        let done = RcBlock::new(move |code: NSModalResponse| {
            this.answered(&own, field.as_deref(), code == accepted);
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&done));
    }

    /// The sheet for the open dialog, with the field of a prompt.
    fn alert(
        &self,
        view: &WKWebView,
    ) -> Option<(Retained<NSAlert>, Option<Retained<NSTextField>>)> {
        let dialogs = self.dialogs.borrow();
        let asked = &dialogs.open.as_ref()?.asked;
        let mtm = view.mtm();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&asked.title));
        alert.setInformativeText(&NSString::from_str(&brief(&asked.message)));
        let mut buttons = vec![];
        if asked.kind == Kind::Capture {
            buttons.push(alert.addButtonWithTitle(&NSString::from_str("Deny")));
        }
        buttons.push(alert.addButtonWithTitle(&NSString::from_str(&asked.accept)));
        if !matches!(asked.kind, Kind::Alert | Kind::Capture) {
            buttons.push(alert.addButtonWithTitle(&NSString::from_str("Cancel")));
        }
        if dialogs.count > 1 {
            alert.setShowsSuppressionButton(true);
            if let Some(stop) = alert.suppressionButton() {
                stop.setTitle(&NSString::from_str(STOP));
            }
        }
        let field = (asked.kind == Kind::Prompt).then(|| {
            let field = NSTextField::textFieldWithString(&NSString::from_str(&asked.text), mtm);
            field.setFrameSize(NSSize::new(300.0, 24.0));
            // SAFETY: NSView's own accessibility setter, which copies the text.
            let _: () = unsafe {
                msg_send![&*field, setAccessibilityLabel: &*NSString::from_str("Answer")]
            };
            alert.setAccessoryView(Some(&field));
            alert.layout();
            alert.window().setInitialFirstResponder(Some(&field));
            field
        });
        // As in the app, the key that made the page ask does not also answer.
        for button in &buttons {
            button.setEnabled(false);
        }
        let ready = RcBlock::new(move |_: NonNull<NSTimer>| {
            for button in &buttons {
                button.setEnabled(true);
            }
        });
        // SAFETY: The block runs on this thread's run loop, the main one, where the buttons
        // belong.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(HELD, false, &ready) };
        Some((alert, field))
    }

    fn answered(&self, alert: &NSAlert, field: Option<&NSTextField>, accepted: bool) {
        // A sheet that went with its page has no answer for the next one.
        let own = |shown: &Retained<NSAlert>| std::ptr::eq(&**shown, alert);
        if !self.shown.borrow().as_ref().is_some_and(own) {
            return;
        }
        self.shown.take();
        let mut dialogs = self.dialogs.borrow_mut();
        if let Some(open) = &mut dialogs.open {
            open.stop = alert
                .suppressionButton()
                .is_some_and(|stop| stop.state() == NSControlStateValueOn);
            if let Some(field) = field {
                open.asked.text = field.stringValue().to_string();
            }
        }
        dialogs.answer(accepted);
    }
}
