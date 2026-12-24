//! The system's print panel for a page, which is also where the user agrees to print.
use block2::RcBlock;
use objc2::{
    AnyThread, DefinedClass, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{NSPrintInfo, NSPrintOperation, NSWindow};
use objc2_foundation::{NSObject, NSTimer};
use objc2_web_kit::WKWebView;
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::NonNull,
    time::{Duration, Instant},
};

/// Whether a script may ask to print, after the last one was `printed`. One that asks again at
/// once would leave the user no moment to close its page.
pub(super) fn may_ask(printed: Option<Instant>, now: Instant) -> bool {
    printed.is_none_or(|at| now.saturating_duration_since(at) > Duration::from_secs(2))
}

struct Waiting {
    done: Box<dyn Fn()>,
    // AppKit does not hold its delegate.
    _this: Retained<RucaBrowserPrinted>,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. AppKit calls `printed` on the
    // thread that printed, which touches nothing of the object. The rest is the main thread's.
    #[unsafe(super = NSObject)]
    #[ivars = RefCell<Option<Waiting>>]
    struct RucaBrowserPrinted;

    impl RucaBrowserPrinted {
        #[unsafe(method(printed:success:context:))]
        fn printed(&self, _operation: &NSPrintOperation, _success: bool, _context: *mut c_void) {
            // SAFETY: The method below, which takes no argument it reads.
            let _: () = unsafe {
                msg_send![
                    self,
                    performSelectorOnMainThread: sel!(finish),
                    withObject: None::<&AnyObject>,
                    waitUntilDone: false
                ]
            };
        }

        #[unsafe(method(finish))]
        fn finish(&self) {
            let waiting = self.ivars().take();
            if let Some(waiting) = waiting {
                (waiting.done)();
            }
        }
    }
);

/// Prints `frame`, or the whole page of `web`, as the user chooses in the panel. `done` is
/// called once, when nothing is left of it on the screen.
pub(super) fn print(web: &WKWebView, frame: Option<&AnyObject>, done: impl Fn() + 'static) {
    let (web, frame, done) = (
        web.retain(),
        frame.map(Message::retain),
        RefCell::new(Some(done)),
    );
    // After what asked is through: the panel runs events of its own.
    let start = RcBlock::new(move |_: NonNull<NSTimer>| {
        let Some(done) = done.take() else { return };
        match web
            .window()
            .filter(|window| window.attachedSheet().is_none())
        {
            Some(window) => run(&operation(&web, frame.as_deref()), &window, done),
            None => done(),
        }
    });
    // SAFETY: The block runs on this thread's run loop, the main one, where the view belongs.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.0, false, &start) };
}

fn operation(web: &WKWebView, frame: Option<&AnyObject>) -> Retained<NSPrintOperation> {
    let info = NSPrintInfo::sharedPrintInfo();
    let framed = sel!(_printOperationWithPrintInfo:forFrame:);
    // SAFETY: WebKit's public method, or its private twin for one frame where that exists, with
    // the frame WebKit gave.
    let operation: Retained<NSPrintOperation> = unsafe {
        match frame.filter(|_| web.respondsToSelector(framed)) {
            Some(frame) => {
                msg_send![web, _printOperationWithPrintInfo: &*info, forFrame: frame]
            }
            None => web.printOperationWithPrintInfo(&info),
        }
    };
    if let Some(view) = operation.view() {
        // WebKit's printing view starts without a size and would print nothing.
        view.setFrame(web.bounds());
    }
    operation
}

fn run(operation: &NSPrintOperation, window: &NSWindow, done: impl Fn() + 'static) {
    // On the main thread WebKit's view cannot learn how many pages there are while a script
    // waits, and prints without end.
    operation.setCanSpawnSeparateThread(true);
    let this = RucaBrowserPrinted::alloc().set_ivars(RefCell::default());
    // SAFETY: The initializer of NSObject.
    let this: Retained<RucaBrowserPrinted> = unsafe { msg_send![super(this), init] };
    this.ivars().replace(Some(Waiting {
        done: Box::new(done),
        _this: this.clone(),
    }));
    // SAFETY: The selector is the delegate's method above, and the delegate holds itself until
    // that is called.
    unsafe {
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
            window,
            Some(&this),
            Some(sel!(printed:success:context:)),
            std::ptr::null_mut(),
        );
    }
}

#[test]
fn a_script_that_keeps_asking_to_print_leaves_the_user_a_moment() {
    let now = Instant::now();
    assert!(may_ask(None, now));
    assert!(!may_ask(Some(now), now + Duration::from_millis(500)));
    assert!(may_ask(Some(now), now + Duration::from_secs(3)));
}
