//! Hooks for the embedded macOS web view. WebKit does the actual searching
//! and history navigation. No typed query or shortcut is sent to page scripts.
use super::{
    Told,
    annotate::page::{Mark, Overlay, Place},
    commands::{Action, Overrides},
    egui,
    links::{Host, RucaBrowserLinks},
    page_menu::RucaBrowserMenus,
};
use block2::RcBlock;
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKFindConfiguration, WKFindResult, WKNavigation, WKNavigationDelegate, WKWebView,
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    path::PathBuf,
    ptr::NonNull,
    rc::Rc,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use wry::WebViewExtMacOS;

#[derive(Default)]
struct Input {
    interacted: Cell<bool>,
    // Coalesce high-frequency motion without recording coordinates or
    // keeping a hidden web view active.
    over_page: Cell<bool>,
    hover_changed: Cell<bool>,
    // A page script cannot manufacture an AppKit click. Permit a single
    // new tab shortly after a real primary click or keyboard activation.
    gesture: Cell<Option<Instant>>,
    // When a press outside the page took its keys, as one on a menu's button does.
    left: Cell<Option<Instant>>,
    overrides: Cell<Overrides>,
    engine: RefCell<String>,
    // While the user picks an element, clicks are Ruca's and the page gets none of them. A
    // press that was taken takes its release along, and the rest of a double click.
    annotating: Cell<bool>,
    picking: Cell<bool>,
    held: Cell<bool>,
    taken: Cell<bool>,
}

impl Input {
    fn claim(&self, now: Instant) -> bool {
        recent(self.gesture.take(), now)
    }

    /// The user pressed somewhere in the window while the page `had` the keys or not.
    fn pressed(&self, inside: bool, had: bool, now: Instant) {
        self.left.set((!inside && had).then_some(now));
    }

    /// Whether the page had the keys until just now, when something came to cover it.
    fn had_keys(&self, has: bool, now: Instant) -> bool {
        recent(self.left.take(), now) || has
    }
}

fn recent(at: Option<Instant>, now: Instant) -> bool {
    at.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(2))
}

#[derive(Clone)]
pub(super) struct Sink {
    ctx: egui::Context,
    send: Sender<Told>,
    input: Rc<Input>,
}

impl Sink {
    pub fn new(ctx: egui::Context, send: Sender<Told>) -> Self {
        Self {
            ctx,
            send,
            input: Default::default(),
        }
    }

    pub fn window(&self, url: String) {
        if self.clicked() {
            self.tell(Told::Window(url));
        }
    }

    fn clicked(&self) -> bool {
        self.input.claim(Instant::now())
    }

    /// The search engine a menu names.
    pub fn engine(&self) -> String {
        self.input.engine.borrow().clone()
    }

    pub fn tell(&self, event: Told) {
        if self.send.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

struct Observer {
    original: Retained<ProtocolObject<dyn WKNavigationDelegate>>,
    sink: Sink,
    // Identity only. A failure belonging to a superseded navigation must
    // never overwrite the state of its successor.
    current: Cell<*const WKNavigation>,
    host: Rc<Host>,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. WebKit
    // invokes this per-view delegate on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Observer]
    struct RucaBrowserNavigation;

    unsafe impl NSObjectProtocol for RucaBrowserNavigation {}

    impl RucaBrowserNavigation {
        // Forward everything except the four extra callbacks below to
        // wry. In particular it still decides all navigation and downloads.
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

        // An app of one page changes its address without a navigation WebKit tells of.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn moved(
            &self,
            _path: Option<&NSString>,
            view: Option<&AnyObject>,
            _change: Option<&AnyObject>,
            _context: *mut c_void,
        ) {
            if let Some(url) = view.and_then(|v| v.downcast_ref::<WKWebView>()).and_then(address) {
                self.ivars().sink.tell(Told::Moved(url));
            }
        }
    }

    unsafe impl WKNavigationDelegate for RucaBrowserNavigation {
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn starting(&self, view: &WKWebView, navigation: Option<&WKNavigation>) {
            self.ivars().current.set(navigation.map_or(std::ptr::null(),std::ptr::from_ref));
            self.ivars().sink.tell(Told::Provisional(address(view), self.ivars().host.form.get()));
        }

        #[unsafe(method(webView:didReceiveServerRedirectForProvisionalNavigation:))]
        fn redirected(&self, view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().sink.tell(Told::Redirected(address(view), self.ivars().host.form.get()));
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn provisional_failed(&self, view: &WKWebView, navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(view, navigation, error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn navigation_failed(&self, view: &WKWebView, navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(view, navigation, error);
        }
    }
);

/// The address the view has now, without one while it has no page.
fn address(view: &WKWebView) -> Option<String> {
    // SAFETY: A side-effect-free getter.
    let url = unsafe { view.URL() }?;
    Some(url.absoluteString()?.to_string())
}

impl RucaBrowserNavigation {
    fn failed(&self, view: &WKWebView, navigation: Option<&WKNavigation>, error: &NSError) {
        if self.ivars().current.get() != navigation.map_or(std::ptr::null(), std::ptr::from_ref) {
            return;
        }
        let info = error.userInfo();
        let url = info
            .objectForKey(&NSString::from_str("NSErrorFailingURLStringKey"))
            .and_then(|v| v.downcast::<NSString>().ok())
            .map(|value| value.to_string());
        self.ivars().sink.tell(Told::Failed {
            url,
            domain: error.domain().to_string(),
            code: error.code(),
            shown: address(view),
        });
    }
}

/// Retain the forwarding delegate for WebKit's weak property and keep the
/// local keyboard monitor alive only while the native surface is visible.
pub(super) struct Native {
    web: Retained<WKWebView>,
    observer: Retained<RucaBrowserNavigation>,
    menus: Option<Retained<RucaBrowserMenus>>,
    keys: Option<Monitor>,
    sink: Sink,
    overlay: Option<Overlay>,
}

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: Exactly the observer added in `install`, removed once.
        let _: () = unsafe {
            msg_send![&*self.web, removeObserver: &*self.observer, forKeyPath: &*NSString::from_str("URL")]
        };
        // AppKit leaves the keys of a view that goes with the bare window, where the app never
        // gets them.
        if has_keys(&self.web)
            && let Some(window) = self.web.window()
        {
            // SAFETY: A side-effect-free getter of a view in a window.
            let parent = unsafe { self.web.superview() };
            window.makeFirstResponder(parent.as_deref().map(|view| &**view));
        }
    }
}

impl Native {
    pub fn install(
        view: &wry::WebView,
        sink: Sink,
        local: bool,
        starts: impl FnMut(String, &mut PathBuf) -> bool + 'static,
        ends: impl Fn(String, Option<PathBuf>, bool) + 'static,
    ) -> Option<Self> {
        let web = view.webview();
        let (asks, clicks) = (sink.clone(), sink.clone());
        let host = Rc::new(Host {
            tell: Box::new(move |_, asked| asks.tell(Told::Dialog(asked))),
            clicked: Box::new(move || clicks.clicked()),
            local,
            alone: false,
            form: Cell::default(),
        });
        // The delegate that follows keeps this one.
        let _links = RucaBrowserLinks::install(view, host.clone())?;
        // SAFETY: These are the original weak delegate and its replacement
        // for this exact WKWebView. Both have strong owners until teardown.
        let original = unsafe { web.navigationDelegate()? };
        let this = RucaBrowserNavigation::alloc(web.mtm()).set_ivars(Observer {
            original,
            sink: sink.clone(),
            current: Cell::new(std::ptr::null()),
            host: host.clone(),
        });
        let observer: Retained<RucaBrowserNavigation> = unsafe { msg_send![super(this), init] };
        unsafe { web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*observer))) };
        let menus = RucaBrowserMenus::install(view, sink.clone(), host, starts, ends)?;
        let web: Retained<WKWebView> = web.into_super();
        // SAFETY: WebKit documents its URL as observable, and `Native` takes the observer away
        // while it still holds both.
        let _: () = unsafe {
            msg_send![
                &*web,
                addObserver: &*observer,
                forKeyPath: &*NSString::from_str("URL"),
                options: 0_usize,
                context: std::ptr::null_mut::<c_void>()
            ]
        };
        Some(Self {
            web,
            observer,
            menus: Some(menus),
            keys: None,
            overlay: Overlay::new(view.webview().into_super()),
            sink,
        })
    }

    pub fn keys(&mut self, view: &wry::WebView, visible: bool, find_open: bool) {
        if !visible {
            self.keys = None;
            self.sink.input.gesture.set(None);
            self.sink.input.over_page.set(false);
            self.sink.input.picking.set(false);
            self.sink.input.held.set(false);
            self.sink.input.hover_changed.set(false);
        } else if let Some(keys) = &self.keys {
            keys.find_open.set(find_open);
        } else {
            self.keys = Monitor::new(view, self.sink.clone(), find_open);
            if self.keys.is_none() {
                self.sink.input.interacted.set(true);
            }
        }
    }

    /// Whether this system can pick elements.
    pub fn picks(&self) -> bool {
        self.overlay.is_some()
    }

    /// Gives the pointer to the picker or back to the page. The outline follows the pointer
    /// unless it is `held` on the picked element.
    pub fn picker(&self, on: bool, picking: bool, held: bool) {
        self.sink.input.annotating.set(on);
        self.sink.input.picking.set(picking);
        let Some(overlay) = &self.overlay else {
            return;
        };
        if picking && !held {
            if self.take_motion() {
                let input = self.sink.input.clone();
                overlay.hover(move || input.picking.get());
            }
        } else if !held {
            overlay.clear();
        }
    }

    /// Outlines the element that is `way` of the outlined one, for an arrow key.
    pub fn step(&self, way: &'static str) {
        if let Some(overlay) = &self.overlay {
            let input = self.sink.input.clone();
            overlay.step(way, move || input.picking.get());
        }
    }

    /// Where a key picks: none while nothing is outlined.
    pub fn aimed(&self) -> Option<(f64, f64)> {
        self.overlay.as_ref().and_then(Overlay::aimed)
    }

    pub fn pick(&self, request: u64, at: (f64, f64)) {
        if let Some(overlay) = &self.overlay {
            let sink = self.sink.clone();
            overlay.pick(request, at, move |answer, picture| {
                sink.tell(Told::Picked(request, answer, picture));
            });
        }
    }

    pub fn capture(&self, request: u64) {
        if let Some(overlay) = &self.overlay {
            let sink = self.sink.clone();
            overlay.capture(move |picture| sink.tell(Told::Captured(request, picture)));
        }
    }

    pub fn track(&self, turn: u64, ids: &[u64], fresh: bool) {
        if let Some(overlay) = &self.overlay {
            let sink = self.sink.clone();
            overlay.track(ids, fresh, move |answer| {
                sink.tell(Told::Tracked(turn, answer));
            });
        }
    }

    pub fn mark(&self, marks: &[Mark], picked: Option<Option<Place>>) {
        if let Some(overlay) = &self.overlay {
            overlay.show(marks, picked);
        }
    }

    pub fn icon(&self, view: &wry::WebView, turn: u64) {
        let sink = self.sink.clone();
        super::favicon::fetch(view, move |icon| sink.tell(Told::Icon(turn, icon)));
    }

    pub fn take_motion(&self) -> bool {
        self.sink.input.hover_changed.take()
    }

    /// Whether what is typed went to the page until something came to cover it.
    pub fn had_keys(&self) -> bool {
        self.sink
            .input
            .had_keys(has_keys(&self.web), Instant::now())
    }

    pub fn interacted(&self) -> bool {
        self.sink.input.interacted.get()
    }

    pub fn save_image(&self, view: &wry::WebView, url: &str) {
        if let Some(menus) = &self.menus {
            menus.save(view, url);
        }
    }

    pub fn preferences(&self, overrides: Overrides, engine: &str) {
        self.sink.input.overrides.set(overrides);
        engine.clone_into(&mut self.sink.input.engine.borrow_mut());
    }

    pub fn find(
        &self,
        view: &wry::WebView,
        query: &str,
        backwards: bool,
        case_sensitive: bool,
        request: u64,
    ) {
        let web = view.webview();
        if !web.respondsToSelector(sel!(findString:withConfiguration:completionHandler:)) {
            self.sink.tell(Told::Found(request, None));
            return;
        }
        let sink = self.sink.clone();
        let completion = RcBlock::new(move |result: NonNull<WKFindResult>| {
            // SAFETY: WebKit supplies the valid result for this callback.
            sink.tell(Told::Found(
                request,
                Some(unsafe { result.as_ref().matchFound() }),
            ));
        });
        // SAFETY: WebKit implements the checked selector and retains the
        // completion while the search runs. An empty query clears the mark.
        unsafe {
            let config = WKFindConfiguration::new(web.mtm());
            config.setWraps(true);
            config.setBackwards(backwards);
            config.setCaseSensitive(case_sensitive);
            web.findString_withConfiguration_completionHandler(
                &NSString::from_str(query),
                Some(&config),
                &completion,
            );
        }
    }
}

/// Whether what is typed goes to the page.
pub(super) fn has_keys(web: &NSView) -> bool {
    web.window()
        .and_then(|window| window.firstResponder())
        .is_some_and(|r| {
            r.downcast_ref::<NSView>()
                .is_some_and(|v| v.isDescendantOf(web))
        })
}

/// Whether `event` is over the page.
fn over(web: &NSView, event: &NSEvent) -> bool {
    let at = web.convertPoint_fromView(event.locationInWindow(), None);
    let rect = web.bounds();
    (rect.origin.x..rect.origin.x + rect.size.width).contains(&at.x)
        && (rect.origin.y..rect.origin.y + rect.size.height).contains(&at.y)
}

/// Whether a key that activates what is focused went down.
fn activates(key: &NSEvent) -> bool {
    matches!(key.keyCode(), 36 | 49 | 76) && !key.isARepeat()
}

/// Says whether the user just clicked in the page of a window of its own, once for each click.
/// It watches for as long as the process lives.
pub(super) fn clicks(view: &wry::WebView) -> impl Fn() -> bool + 'static {
    let web = view.webview();
    let input = Rc::new(Input::default());
    let seen = input.clone();
    let monitor = RcBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit invokes this block with its live input event.
        let live = unsafe { event.as_ref() };
        let ours = live
            .window(web.mtm())
            .is_some_and(|w| web.window() == Some(w));
        let clicked = if live.r#type() == NSEventType::KeyDown {
            activates(live) && has_keys(&web)
        } else {
            over(&web, live)
        };
        if ours && clicked {
            seen.gesture.set(Some(Instant::now()));
        }
        event.as_ptr()
    });
    // SAFETY: An application-local monitor that returns each event as it came. AppKit keeps it.
    let _ = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::KeyDown | NSEventMask::LeftMouseDown,
            &monitor,
        )
    };
    move || input.claim(Instant::now())
}

struct Monitor {
    handle: Retained<AnyObject>,
    find_open: Rc<Cell<bool>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: Exactly the handle returned by AppKit, removed once.
        unsafe { NSEvent::removeMonitor(&self.handle) };
    }
}

impl Monitor {
    fn new(view: &wry::WebView, sink: Sink, find: bool) -> Option<Self> {
        let web = view.webview();
        let find_open = Rc::new(Cell::new(find));
        let escape = find_open.clone();
        let monitor = RcBlock::new(move |input: NonNull<NSEvent>| {
            // SAFETY: AppKit invokes this block with its live input event.
            let event = unsafe { input.as_ref() };
            let untouched = input.as_ptr();
            let null = std::ptr::null_mut();
            let Some(window) = event.window(web.mtm()) else {
                return untouched;
            };
            if web.window().as_deref() != Some(&window) {
                return untouched;
            }
            if event.r#type() != NSEventType::KeyDown {
                let inside = over(&web, event);
                if matches!(
                    event.r#type(),
                    NSEventType::MouseMoved
                        | NSEventType::MouseEntered
                        | NSEventType::MouseExited
                        | NSEventType::ScrollWheel
                ) {
                    let previous = sink.input.over_page.replace(inside);
                    if (inside || previous) && !sink.input.hover_changed.replace(true) {
                        sink.ctx.request_repaint_after(Duration::from_millis(16));
                    }
                    let taken = inside
                        && sink.input.picking.get()
                        && event.r#type() == NSEventType::MouseMoved;
                    return if taken { null } else { untouched };
                }
                let down = matches!(
                    event.r#type(),
                    NSEventType::LeftMouseDown
                        | NSEventType::RightMouseDown
                        | NSEventType::OtherMouseDown
                );
                if !down {
                    // A release or a drag, which matter only after a press that was taken.
                    let taken = sink.input.held.get();
                    if event.r#type() != NSEventType::LeftMouseDragged {
                        sink.input.held.set(false);
                    }
                    return if taken { null } else { untouched };
                }
                sink.input.pressed(inside, has_keys(&web), Instant::now());
                let again = event.clickCount() > 1 && sink.input.taken.get();
                let taken = inside && (sink.input.picking.get() || again);
                sink.input.held.set(taken);
                sink.input.taken.set(taken);
                if taken {
                    sink.input.interacted.set(true);
                    if event.r#type() == NSEventType::LeftMouseDown && !again {
                        sink.tell(Told::Focused);
                        let add = NSEventModifierFlags::Shift | NSEventModifierFlags::Command;
                        let add = event.modifierFlags().intersects(add);
                        let at = web.convertPoint_fromView(event.locationInWindow(), None);
                        sink.tell(Told::Pick(at.x, at.y, add));
                    }
                    return null;
                }
                if inside {
                    sink.input.interacted.set(true);
                    if event.r#type() == NSEventType::LeftMouseDown {
                        sink.input.gesture.set(Some(Instant::now()));
                        sink.tell(Told::Focused);
                    }
                }
                return untouched;
            }
            if !has_keys(&web) {
                sink.input.left.set(None);
                return untouched;
            }
            sink.input.interacted.set(true);
            if activates(event) {
                sink.input.gesture.set(Some(Instant::now()));
            }
            let flags = event.modifierFlags();
            if flags.intersects(NSEventModifierFlags::Control | NSEventModifierFlags::Option) {
                return untouched;
            }
            let shift = flags.contains(NSEventModifierFlags::Shift);
            let action = if flags.contains(NSEventModifierFlags::Command) {
                let chars = event
                    .charactersIgnoringModifiers()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                Action::native(&chars, event.keyCode(), shift)
                    .and_then(|command| sink.input.overrides.get().resolve(command))
            } else if event.keyCode() == 53 && !shift && escape.get() {
                Some(Action::CloseFind)
            } else if event.keyCode() == 53 && !shift && sink.input.annotating.get() {
                Some(Action::StopPicking)
            } else {
                None
            };
            if let Some(action) = action {
                if !event.isARepeat() || action.repeats() {
                    sink.tell(Told::Shortcut(action));
                }
                null
            } else {
                untouched
            }
        });
        // SAFETY: This is an application-local monitor. Its only
        // return values are the original event and null for handled chords.
        let handle = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown
                    | NSEventMask::MouseMoved
                    | NSEventMask::MouseEntered
                    | NSEventMask::MouseExited
                    | NSEventMask::ScrollWheel
                    | NSEventMask::LeftMouseDown
                    | NSEventMask::LeftMouseUp
                    | NSEventMask::LeftMouseDragged
                    | NSEventMask::RightMouseUp
                    | NSEventMask::OtherMouseUp
                    | NSEventMask::RightMouseDown
                    | NSEventMask::OtherMouseDown,
                &monitor,
            )
        }?;
        Some(Self { handle, find_open })
    }
}

pub(super) fn navigate(view: &wry::WebView, action: Action) {
    let web = view.webview();
    // SAFETY: WebKit handles history, cancellation and cache revalidation
    // directly. A page cannot replace them by redefining JavaScript globals.
    unsafe {
        match action {
            Action::Back => {
                web.goBack();
            }
            Action::Forward => {
                web.goForward();
            }
            Action::Stop => web.stopLoading(),
            Action::Reload => {
                web.reload();
            }
            Action::HardReload => {
                web.reloadFromOrigin();
            }
            _ => (),
        }
    }
}

pub(super) fn history(view: &wry::WebView) -> (bool, bool) {
    let web = view.webview();
    // SAFETY: Public, side-effect-free getters on the main-thread WKWebView.
    unsafe { (web.canGoBack(), web.canGoForward()) }
}

#[test]
fn a_page_can_create_only_one_new_tab_per_recent_user_gesture() {
    let input = Input::default();
    let now = Instant::now();
    assert!(!input.claim(now));
    input.gesture.set(Some(now));
    assert!(input.claim(now + Duration::from_millis(80)));
    assert!(!input.claim(now + Duration::from_millis(90)));
    input.gesture.set(Some(now));
    assert!(!input.claim(now + Duration::from_secs(3)));
}

#[test]
fn a_page_had_the_keys_when_the_press_that_covered_it_took_them() {
    let input = Input::default();
    let now = Instant::now();
    assert!(input.had_keys(true, now) && !input.had_keys(false, now));
    // A press on a menu's button while the user types in the page, then one that lands in it.
    input.pressed(false, true, now);
    assert!(input.had_keys(false, now + Duration::from_millis(200)));
    assert!(!input.had_keys(false, now + Duration::from_millis(200)));
    for (inside, had) in [(true, true), (false, false)] {
        input.pressed(false, true, now);
        input.pressed(inside, had, now);
        assert!(!input.had_keys(false, now));
    }
    input.pressed(false, true, now);
    assert!(!input.had_keys(false, now + Duration::from_secs(3)));
}
