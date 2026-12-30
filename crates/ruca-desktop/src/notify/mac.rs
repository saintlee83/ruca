//! The system receives a random identifier. A recent click can still find
//! its target on a later launch of this profile.

use super::Target;
use crate::egui;
use block2::{DynBlock, RcBlock};
use objc2::{
    AnyThread, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::*;
use std::{
    collections::VecDeque,
    ptr::NonNull,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// The notifications of this run whose click is still followed to its target.
static SENT: Mutex<VecDeque<(String, Target)>> = Mutex::new(VecDeque::new());
const FOLLOWED: usize = 256;
static WINDOW: OnceLock<egui::Context> = OnceLock::new();

/// The notification center raises an exception in a process without a bundle, such as one
/// started by `cargo run`.
pub(super) fn bundled() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this type has no state or Drop.
    #[unsafe(super = NSObject)]
    struct RucaNotificationDelegate;

    // SAFETY: No additional requirements for NSObjectProtocol.
    unsafe impl NSObjectProtocol for RucaNotificationDelegate {}

    // SAFETY: Both signatures are the protocol's, and each handler is called once.
    unsafe impl UNUserNotificationCenterDelegate for RucaNotificationDelegate {
        /// Without this nothing is shown while the app is in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,
            ));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let id = response.notification().request().identifier().to_string();
            if let Some(ctx) = WINDOW.get() {
                let saved = id.parse().ok().and_then(|id| super::routes::take(ctx, id));
                super::follow(ctx, target(&id).or(saved));
            }
            done.call(());
        }
    }
);

pub(super) fn target(id: &str) -> Option<Target> {
    let mut sent = SENT.lock().unwrap();
    let at = sent.iter().position(|(known, _)| known == id)?;
    sent.remove(at).map(|(_, target)| target)
}

pub(super) fn remember(id: &str, target: Target) {
    let mut sent = SENT.lock().unwrap();
    sent.push_back((id.to_owned(), target));
    if sent.len() > FOLLOWED {
        sent.pop_front();
    }
}

fn center(ctx: &egui::Context) -> Retained<UNUserNotificationCenter> {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    WINDOW.get_or_init(|| {
        // SAFETY: init of NSObject, on a class without state.
        let delegate: Retained<RucaNotificationDelegate> =
            unsafe { msg_send![RucaNotificationDelegate::alloc(), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The center holds it weakly, and it serves until the process ends.
        std::mem::forget(delegate);
        ctx.clone()
    });
    center
}

/// A launch can itself be the result of clicking an earlier notification.
/// Installing the delegate asks for no permission.
pub(super) fn listen(ctx: &egui::Context) {
    if bundled() {
        center(ctx);
    }
}

/// The system asks for permission at the first one, and shows none after a refusal.
pub(super) fn send(ctx: &egui::Context, title: &str, body: &str, notified: Option<Target>) {
    let ticket = ruca_sessions::Uuid::new_v4();
    let id = ticket.to_string();
    if let Some(notified) = notified {
        super::routes::remember(ctx, ticket, &notified);
        remember(&id, notified);
    }
    let (title, body) = (title.to_owned(), body.to_owned());
    let add = RcBlock::new(move |granted: Bool, _: *mut NSError| {
        if !granted.as_bool() {
            return;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setBody(&NSString::from_str(&body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&id),
            &content,
            None,
        );
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, None);
    });
    center(ctx)
        .requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert, &add);
}

/// The system's last answer, asked for again every two seconds while this is on screen.
pub(super) fn refused(ctx: &egui::Context) -> bool {
    static REFUSED: AtomicBool = AtomicBool::new(false);
    static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
    const EVERY: Duration = Duration::from_secs(2);
    let mut asked = ASKED.lock().unwrap();
    if asked.is_none_or(|at| at.elapsed() >= EVERY) {
        *asked = Some(Instant::now());
        let window = ctx.clone();
        let answer = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: The system passes a valid object for the length of the call.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            let denied = status == UNAuthorizationStatus::Denied;
            if REFUSED.swap(denied, Ordering::Relaxed) != denied {
                window.request_repaint();
            }
        });
        center(ctx).getNotificationSettingsWithCompletionHandler(&answer);
    }
    ctx.request_repaint_after(EVERY);
    REFUSED.load(Ordering::Relaxed)
}
