//! WebKit's side of the dialogs: the delegate that hears a page ask, and the sheets that ask for
//! a page in a window of its own, which has no egui to draw them.
use super::{Asked, Dialogs, HELD, Kind, STOP};
use crate::browser::address;
use block2::{Block, RcBlock};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, ProtocolObject, Sel},
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSControlStateValueOn, NSModalResponse, NSTextField,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSSize, NSString, NSTimer};
use objc2_web_kit::{WKFrameInfo, WKUIDelegate, WKWebView};
use std::{cell::RefCell, ptr::NonNull, rc::Rc};
use wry::WebViewExtMacOS;

type Tell = dyn Fn(&WKWebView, Asked);

pub(in crate::browser) struct State {
    original: Retained<ProtocolObject<dyn WKUIDelegate>>,
    tell: Box<Tell>,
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
        // wry goes on answering for new windows, file choosers and permissions.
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
    }

    unsafe impl WKUIDelegate for RucaBrowserDialogs {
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
    pub fn install(
        view: &wry::WebView,
        tell: impl Fn(&WKWebView, Asked) + 'static,
    ) -> Option<Retained<Self>> {
        let web = view.webview();
        // SAFETY: These are the original weak delegate and its replacement
        // for this exact WKWebView. Both have strong owners until teardown.
        unsafe {
            let this = Self::alloc(web.mtm()).set_ivars(State {
                original: web.UIDelegate()?,
                tell: Box::new(tell),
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
        // SAFETY: Side-effect-free getters of the frame WebKit passed to its delegate. The
        // frame that asks is named, so an embedded page cannot speak as the site around it.
        let origin = unsafe {
            let origin = frame.securityOrigin();
            let (scheme, host) = (origin.protocol(), origin.host());
            match origin.port() {
                0 => format!("{scheme}://{host}"),
                port => format!("{scheme}://{host}:{port}"),
            }
        };
        let text = text.map(NSString::to_string).unwrap_or_default();
        let origin = address(&origin).ok();
        let asked = Asked::new(kind, origin.as_ref(), &message.to_string(), &text, answer);
        (self.ivars().tell)(view, asked);
    }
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
        let done = RcBlock::new(move |code: NSModalResponse| {
            this.answered(&own, field.as_deref(), code == NSAlertFirstButtonReturn);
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
        let mut buttons = vec![alert.addButtonWithTitle(&NSString::from_str("OK"))];
        if asked.kind != Kind::Alert {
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
