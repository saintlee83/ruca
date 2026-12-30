//! Native, per-request HTTP authentication. No password enters egui, page
//! script, the browser window pipe, the settings file or a login store.
use block2::{Block, RcBlock};
use objc2::{MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSAlert, NSAlertSecondButtonReturn, NSModalResponse, NSSecureTextField, NSTextField, NSView,
};
use objc2_foundation::{
    NSPoint, NSRect, NSSize, NSString, NSURLAuthenticationChallenge,
    NSURLAuthenticationMethodHTTPBasic, NSURLAuthenticationMethodHTTPDigest, NSURLCredential,
    NSURLCredentialPersistence, NSURLSessionAuthChallengeDisposition as Decision,
};
use objc2_web_kit::WKWebView;
use std::{cell::RefCell, ptr, rc::Rc};

pub(super) type Answer = dyn Fn(Decision, *mut NSURLCredential);

#[derive(Default)]
pub(super) struct Login(Rc<RefCell<Option<Pending>>>);

struct Pending {
    alert: Retained<NSAlert>,
    user: Retained<NSTextField>,
    password: Retained<NSSecureTextField>,
    done: Option<RcBlock<Answer>>,
}

impl Pending {
    fn answer(&mut self, accepted: bool) {
        let Some(done) = self.done.take() else { return };
        let credential = accepted.then(|| {
            NSURLCredential::credentialWithUser_password_persistence(
                &self.user.stringValue(),
                &self.password.stringValue(),
                NSURLCredentialPersistence::None,
            )
        });
        let empty = NSString::from_str("");
        self.password.setStringValue(&empty);
        self.user.setStringValue(&empty);
        if let Some(value) = credential {
            done.call((Decision::UseCredential, ptr::from_ref(&*value).cast_mut()));
        } else {
            done.call((Decision::CancelAuthenticationChallenge, ptr::null_mut()));
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.done.is_some() {
            let sheet = self.alert.window();
            if let Some(window) = sheet.sheetParent() {
                window.endSheet(&sheet);
            }
            self.answer(false);
        }
    }
}

/// Only a protection space identified by the system can name the host.
/// A server-supplied realm is free text, so it never goes in this prompt.
fn site(protocol: &str, host: &str, port: isize) -> Option<String> {
    if !protocol.eq_ignore_ascii_case("https") || host.chars().any(char::is_whitespace) {
        return None;
    }
    let host = url::Host::parse(host).ok()?;
    let port = u16::try_from(port).ok().filter(|v| *v != 0)?;
    let url = super::address(&format!("https://{host}:{port}/")).ok()?;
    Some(url.origin().ascii_serialization())
}

impl Login {
    pub(super) fn cancel(&self) {
        // Release the borrow before the sheet completion can run.
        drop(self.0.take());
    }

    pub(super) fn ask(
        &self,
        web: &WKWebView,
        local: bool,
        challenge: &NSURLAuthenticationChallenge,
        done: &Block<Answer>,
    ) {
        let space = challenge.protectionSpace();
        let method = space.authenticationMethod();
        // SAFETY: The constants are provided by Foundation for this comparison.
        let http = unsafe {
            &*method == NSURLAuthenticationMethodHTTPBasic
                || &*method == NSURLAuthenticationMethodHTTPDigest
        };
        if !http {
            // In particular, leave certificate validation to WebKit.
            done.call((Decision::PerformDefaultHandling, ptr::null_mut()));
            return;
        }
        let from = space.protocol().and_then(|protocol| {
            site(
                &protocol.to_string(),
                &space.host().to_string(),
                space.port(),
            )
        });
        let Some((site, window)) = from.zip(web.window()).filter(|(_, window)| {
            !local
                && !space.isProxy()
                && challenge.previousFailureCount() < 3
                && !web.isHiddenOrHasHiddenAncestor()
                && window.attachedSheet().is_none()
                && self.0.borrow().is_none()
        }) else {
            done.call((Decision::CancelAuthenticationChallenge, ptr::null_mut()));
            return;
        };
        let mtm = web.mtm();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&format!("Sign in to {site}?")));
        let explanation = if challenge.previousFailureCount() > 0 {
            "Sign-in failed. Check your username and password. Ruca won’t save them."
        } else {
            "Only continue if you expected this site to ask. Ruca won’t save your username or password."
        };
        alert.setInformativeText(&NSString::from_str(explanation));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.addButtonWithTitle(&NSString::from_str("Sign in"));
        let rect = |y, height| NSRect::new(NSPoint::new(0., y), NSSize::new(320., height));
        let form = NSView::initWithFrame(NSView::alloc(mtm), rect(0., 58.));
        let user = NSTextField::initWithFrame(NSTextField::alloc(mtm), rect(32., 26.));
        user.setPlaceholderString(Some(&NSString::from_str("Username")));
        let password =
            NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), rect(0., 26.));
        password.setPlaceholderString(Some(&NSString::from_str("Password")));
        form.addSubview(&user);
        form.addSubview(&password);
        alert.setAccessoryView(Some(&form));
        alert.layout();
        alert.window().setInitialFirstResponder(Some(&user));
        let active = Rc::downgrade(&self.0);
        let identity = ptr::from_ref(&*alert);
        self.0.replace(Some(Pending {
            alert: alert.clone(),
            user,
            password,
            done: Some(done.copy()),
        }));
        let respond = RcBlock::new(move |code: NSModalResponse| {
            let Some(active) = active.upgrade() else {
                return;
            };
            if active
                .borrow()
                .as_ref()
                .is_some_and(|p| ptr::eq(&*p.alert, identity))
            {
                let pending = active.take();
                if let Some(mut pending) = pending {
                    pending.answer(code == NSAlertSecondButtonReturn);
                }
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&respond));
    }
}

#[test]
fn a_sign_in_names_only_the_secure_challenge_origin() {
    assert_eq!(
        site("HTTPS", "example.org", 443).as_deref(),
        Some("https://example.org")
    );
    assert_eq!(
        site("https", "example.org", 8443).as_deref(),
        Some("https://example.org:8443")
    );
    for (scheme, host, port) in [
        ("http", "example.org", 80),
        ("https", "example.org/path", 443),
        ("https", "a@b.example", 443),
        ("https", "a b", 443),
        ("https", "", 443),
        ("https", "example.org", 0),
        ("https", "example.org", -1),
    ] {
        assert!(site(scheme, host, port).is_none());
    }
}
