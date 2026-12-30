//! The delegate's own answers, with stand-ins for what WebKit passes to it.
use super::*;
use block2::RcBlock;
use objc2_foundation::{MainThreadMarker, NSURLRequest};
use objc2_web_kit::WKFrameInfo;
use std::cell::RefCell;

define_class!(
    // SAFETY: NSObject has no additional subclass requirements.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = (WKNavigationType, Retained<NSURLRequest>)]
    struct RucaTestAction;

    impl RucaTestAction {
        #[unsafe(method(navigationType))]
        fn kind(&self) -> WKNavigationType {
            self.ivars().0
        }

        #[unsafe(method_id(request))]
        fn request(&self) -> Retained<NSURLRequest> {
            self.ivars().1.clone()
        }

        #[unsafe(method_id(targetFrame))]
        fn frame(&self) -> Option<Retained<WKFrameInfo>> {
            None
        }
    }
);

define_class!(
    // SAFETY: NSObject has no additional subclass requirements.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    struct RucaTestDelegate;

    unsafe impl NSObjectProtocol for RucaTestDelegate {}

    unsafe impl WKNavigationDelegate for RucaTestDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            _view: &WKWebView,
            action: &WKNavigationAction,
            done: &Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let allowed = target(action).is_some_and(|to| crate::browser::may_visit(&to, false));
            done.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }
    }
);

/// What the delegate did about a navigation of `kind` to `to`: whether it asked the user, and
/// what it told WebKit before and after the user's answer, which is `agrees`.
type Told = (
    bool,
    Option<WKNavigationActionPolicy>,
    Option<WKNavigationActionPolicy>,
);

fn told(kind: WKNavigationType, to: &str, agrees: bool) -> Told {
    let asked = Rc::new(RefCell::new(None));
    let question = asked.clone();
    let host = Rc::new(Host {
        tell: Box::new(move |_, asked| drop(question.replace(Some(asked)))),
        clicked: Box::new(|| false),
        local: false,
        alone: false,
        form: Cell::default(),
    });
    let policy = Rc::new(Cell::new(None));
    let answer = policy.clone();
    let done: RcBlock<dyn Fn(WKNavigationActionPolicy)> = RcBlock::new(move |policy| {
        assert!(
            answer.replace(Some(policy)).is_none(),
            "WebKit takes one answer"
        );
    });
    let url = NSURL::URLWithString(&NSString::from_str(to)).unwrap();
    // SAFETY: The objects are plain ones of this thread. The view is only kept and passed on,
    // and the action answers to all the delegate asks of it.
    unsafe {
        let mtm = MainThreadMarker::new_unchecked();
        let ivars = (kind, NSURLRequest::requestWithURL(&url));
        let action = RucaTestAction::alloc(mtm).set_ivars(ivars);
        let action: Retained<RucaTestAction> = msg_send![super(action), init];
        let action: Retained<WKNavigationAction> = Retained::cast_unchecked(action);
        let view: Retained<WKWebView> = Retained::cast_unchecked(NSObject::new());
        let original = RucaTestDelegate::alloc(mtm).set_ivars(());
        let original: Retained<RucaTestDelegate> = msg_send![super(original), init];
        let links = RucaBrowserLinks::alloc(mtm).set_ivars(State {
            original: ProtocolObject::from_retained(original),
            host,
            login: auth::Login::default(),
        });
        let links: Retained<RucaBrowserLinks> = msg_send![super(links), init];
        links.webView_decidePolicyForNavigationAction_decisionHandler(&view, &action, &done);
    }
    let first = policy.get();
    let question = asked.take();
    let was_asked = question.is_some();
    if let Some(mut question) = question {
        question.reply(agrees);
    }
    (was_asked, first, policy.get())
}

#[test]
fn a_form_is_repeated_only_with_the_user_s_word_and_only_where_a_page_may_go() {
    const ALLOW: Option<WKNavigationActionPolicy> = Some(WKNavigationActionPolicy::Allow);
    const CANCEL: Option<WKNavigationActionPolicy> = Some(WKNavigationActionPolicy::Cancel);
    let again = WKNavigationType::FormResubmitted;
    let shop = "https://shop.example/pay";
    // WebKit hears nothing while the question is open.
    assert_eq!(told(again, shop, true), (true, None, ALLOW));
    assert_eq!(told(again, shop, false), (true, None, CANCEL));
    let secret = "https://user:secret@shop.example/pay";
    assert_eq!(told(again, secret, true), (false, CANCEL, CANCEL));
    for kind in [
        WKNavigationType::LinkActivated,
        WKNavigationType::FormSubmitted,
        WKNavigationType::BackForward,
        WKNavigationType::Reload,
        WKNavigationType::Other,
    ] {
        assert_eq!(told(kind, shop, true), (false, ALLOW, ALLOW));
        assert_eq!(told(kind, secret, true), (false, CANCEL, CANCEL));
    }
}
