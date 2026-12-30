//! Links that leave the web. WebKit asks here before a frame goes anywhere: a link of another app
//! is handed to the system once the user agreed, and only a frame may show an address that holds
//! its own content.
mod auth;

use super::{Url, address, dialogs::Asked, dialogs::native::origin};
use block2::Block;
use objc2::{
    DefinedClass, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURL, NSURLAuthenticationChallenge};
use objc2_web_kit::{
    WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationType, WKWebView,
};
use std::{cell::Cell, rc::Rc};
use wry::WebViewExtMacOS;

/// Orca's list of what never goes to another app: what a browser shows itself, scripts, folders
/// and shares, and what reaches Ruca.
const NEVER: [&str; 32] = [
    "about",
    "afp",
    "blob",
    "chrome",
    "chrome-extension",
    "cifs",
    "data",
    "devtools",
    "disk",
    "disks",
    "file",
    "filesystem",
    "hcp",
    "http",
    "https",
    "ie.http",
    "javascript",
    "ms-help",
    "nfs",
    "nntp",
    "res",
    "ruca",
    super::LOCAL,
    "shell",
    "smb",
    "vbscript",
    "view-source",
    "vnd.ms.radio",
    "webkit",
    "webkit-extension",
    "ws",
    "wss",
];

type Tell = dyn Fn(&WKWebView, Asked);

/// What a page's delegates know of where it is, and how they reach the user.
pub(super) struct Host {
    /// Shows a question over the page.
    pub tell: Box<Tell>,
    /// Whether the user just clicked in the page. A click pays for one thing.
    pub clicked: Box<dyn Fn() -> bool>,
    /// A page of the workspace's files, which has no way out.
    pub local: bool,
    /// The page is in a window of its own, without tabs.
    pub alone: bool,
    /// Whether what the page asked for last sends a form.
    pub form: Cell<bool>,
}

#[derive(Debug, PartialEq)]
enum Way {
    /// A frame's own content.
    Frame,
    App(Url),
    /// As the view was made to decide.
    Usual,
}

/// What becomes of `target`, which `framed` says a frame within the page goes to.
fn way(target: &str, local: bool, framed: bool) -> Way {
    if local {
        return Way::Usual;
    }
    match Url::parse(target) {
        Ok(url) if framed && url.scheme() == "data" => Way::Frame,
        Ok(url) if target.len() <= 8192 && !NEVER.contains(&url.scheme()) => Way::App(url),
        _ => Way::Usual,
    }
}

fn target(action: &WKNavigationAction) -> Option<String> {
    // SAFETY: A side-effect-free getter of the action WebKit passed to its delegate.
    let url = unsafe { action.request() }.URL()?;
    Some(url.absoluteString()?.to_string())
}

fn source(action: &WKNavigationAction) -> Option<Url> {
    // SAFETY: As above.
    origin(&*unsafe { action.sourceFrame() }?)
}

/// Whether the link is one to save what it holds, which older systems do not tell.
fn saves(action: &WKNavigationAction) -> bool {
    // SAFETY: The checked getter.
    action.respondsToSelector(sel!(shouldPerformDownload))
        && unsafe { action.shouldPerformDownload() }
}

impl Host {
    /// Whether a page's request for a new window is settled here.
    pub fn new_window(&self, view: &WKWebView, action: &WKNavigationAction) -> bool {
        let Some(target) = target(action) else {
            return true;
        };
        match way(&target, self.local, false) {
            Way::App(link) => self.leave(view, action, link),
            _ if !self.alone => return false,
            _ => {
                if !self.local
                    && let Ok(link) = address(&target)
                    && (self.clicked)()
                {
                    // SAFETY: The checked getter. All of the request, as a form can be sent to a
                    // new window too.
                    let (web, request) = (view.retain(), unsafe { action.request() });
                    let open = move || {
                        // SAFETY: To the checked web address, on the thread of the view.
                        unsafe { web.loadRequest(&request) };
                    };
                    let asked = Asked::window(source(action).as_ref(), &link, open);
                    (self.tell)(view, asked);
                }
            }
        }
        true
    }

    /// Asks whether another app may open `link`. A page that nobody clicked in gets nothing.
    fn leave(&self, view: &WKWebView, action: &WKNavigationAction, link: Url) {
        if !(self.clicked)() {
            return;
        }
        let Some(url) = NSURL::URLWithString(&NSString::from_str(link.as_str())) else {
            return;
        };
        let app = NSWorkspace::sharedWorkspace()
            .URLForApplicationToOpenURL(&url)
            .and_then(|app| app.URLByDeletingPathExtension()?.lastPathComponent())
            .map(|name| name.to_string());
        let open = move || {
            NSWorkspace::sharedWorkspace().openURL(&url);
        };
        let asked = Asked::app(source(action).as_ref(), &link, app.as_deref(), open);
        (self.tell)(view, asked);
    }
}

pub(super) struct State {
    original: Retained<ProtocolObject<dyn WKNavigationDelegate>>,
    host: Rc<Host>,
    login: auth::Login,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. WebKit
    // invokes this per-view delegate on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    pub(super) struct RucaBrowserLinks;

    unsafe impl NSObjectProtocol for RucaBrowserLinks {}

    impl RucaBrowserLinks {
        #[unsafe(method(respondsToSelector:))]
        fn responds(&self, selector: Sel) -> bool {
            let own: bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            own || self.ivars().original.respondsToSelector(selector)
        }

        #[unsafe(method_id(forwardingTargetForSelector:))]
        fn forward(&self, selector: Sel) -> Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>> {
            let original = &self.ivars().original;
            original.respondsToSelector(selector).then(|| original.clone())
        }
    }

    unsafe impl WKNavigationDelegate for RucaBrowserLinks {
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn authenticate(
            &self,
            view: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            done: &Block<auth::Answer>,
        ) {
            let state = self.ivars();
            state.login.ask(view, state.host.local, challenge, done);
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            view: &WKWebView,
            action: &WKNavigationAction,
            done: &Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let State { original, host, .. } = self.ivars();
            // SAFETY: Side-effect-free getters of the live action, and the call passed on as
            // WebKit made it.
            unsafe {
                let frame = action.targetFrame();
                let framed = frame.as_ref().is_some_and(|frame| !frame.isMainFrame());
                if frame.is_some() && !framed {
                    self.ivars().login.cancel();
                    let method = action.request().HTTPMethod();
                    host.form.set(method.is_none_or(|method| method.to_string() != "GET"));
                }
                let way = target(action)
                    .filter(|_| !saves(action))
                    .map_or(Way::Usual, |target| way(&target, host.local, framed));
                match way {
                    Way::Frame => done.call((WKNavigationActionPolicy::Allow,)),
                    Way::App(link) => {
                        done.call((WKNavigationActionPolicy::Cancel,));
                        host.leave(view, action, link);
                    }
                    Way::Usual if action.navigationType() == WKNavigationType::FormResubmitted => {
                        self.resend(view, action, done);
                    }
                    Way::Usual => original
                        .webView_decidePolicyForNavigationAction_decisionHandler(view, action, done),
                }
            }
        }
    }
);

impl RucaBrowserLinks {
    /// WebKit is about to repeat a form, for a page that is loaded again or gone back to. That
    /// takes the user's word, and then it is decided as ever.
    fn resend(
        &self,
        view: &WKWebView,
        action: &WKNavigationAction,
        done: &Block<dyn Fn(WKNavigationActionPolicy)>,
    ) {
        let State { original, host, .. } = self.ivars();
        let Some(site) = target(action).and_then(|target| address(&target).ok()) else {
            done.call((WKNavigationActionPolicy::Cancel,));
            return;
        };
        let original = original.clone();
        let (web, action, done) = (view.retain(), action.retain(), done.copy());
        let asked = Asked::resend(&site, move |yes| {
            if yes {
                // SAFETY: Passes the call on as WebKit made it, on the thread of the view.
                unsafe {
                    original.webView_decidePolicyForNavigationAction_decisionHandler(
                        &web, &action, &done,
                    );
                }
            } else {
                done.call((WKNavigationActionPolicy::Cancel,));
            }
        });
        (host.tell)(view, asked);
    }

    /// Decides for the page of `view` as long as the delegate is kept.
    pub fn install(view: &wry::WebView, host: Rc<Host>) -> Option<Retained<Self>> {
        let web = view.webview();
        // SAFETY: These are the original weak delegate and its replacement
        // for this exact WKWebView. Both have strong owners until teardown.
        unsafe {
            let this = Self::alloc(web.mtm()).set_ivars(State {
                original: web.navigationDelegate()?,
                host,
                login: auth::Login::default(),
            });
            let this: Retained<Self> = msg_send![super(this), init];
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*this)));
            Some(this)
        }
    }
}

#[cfg(test)]
mod tests;

#[test]
fn a_page_leaves_the_web_only_for_an_app_and_only_a_frame_holds_its_own_content() {
    for link in [
        "mailto:a@b.example?subject=Hi",
        "tel:+1234",
        "vscode://file/a",
        "MAILTO:a@b.c",
    ] {
        assert_eq!(way(link, false, false), Way::App(Url::parse(link).unwrap()));
        assert!(matches!(way(link, false, true), Way::App(_)));
        // What a local page has read must not leave in a link.
        assert_eq!(way(link, true, false), Way::Usual);
    }
    for kept in [
        "https://example.org/",
        "about:blank",
        "blob:https://example.org/1",
        "file:///etc/passwd",
        "FILE:///etc/passwd",
        "ruca://bot/a",
        "ruca-file://workspace/a.html",
        "javascript:alert(1)",
        "smb://host/share",
        "not a link",
        "",
    ] {
        assert_eq!(way(kept, false, false), Way::Usual, "{kept}");
        assert_eq!(way(kept, false, true), Way::Usual, "{kept}");
    }
    assert_eq!(
        way(&format!("mailto:{}", "a".repeat(8192)), false, false),
        Way::Usual
    );
    let page = "data:text/html,hi";
    assert_eq!(way(page, false, true), Way::Frame);
    assert_eq!(way(page, false, false), Way::Usual);
    assert_eq!(way(page, true, true), Way::Usual);
}
