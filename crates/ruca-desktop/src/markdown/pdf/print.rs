//! Prints one page of HTML to a file with WebKit, in a window that is never shown.
use super::Target;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
    sel,
};
use objc2_app_kit::{
    NSBackingStoreType, NSPrintInfo, NSPrintJobSavingURL, NSPrintOperation, NSPrintSaveJob,
    NSPrintingPaginationMode, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};
use std::{
    ffi::c_void,
    io,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(60);
/// A4 and Orca's margin of three quarters of an inch, in points.
const PAPER: NSSize = NSSize::new(595.0, 842.0);
const MARGIN: f64 = 54.0;

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. AppKit calls the method on
    // the thread that printed, and a Sender may be used from any.
    #[unsafe(super = NSObject)]
    #[ivars = mpsc::Sender<bool>]
    struct RucaPdfPrinted;

    impl RucaPdfPrinted {
        #[unsafe(method(printed:success:context:))]
        fn printed(&self, _operation: &NSPrintOperation, success: bool, _context: *mut c_void) {
            let _ = self.ivars().send(success);
        }
    }
);

pub(super) struct Print {
    web: Retained<WKWebView>,
    window: Retained<NSWindow>,
    printing: Option<(mpsc::Receiver<bool>, Retained<RucaPdfPrinted>)>,
    started: Instant,
    // Beside the file it becomes, so an earlier export is replaced whole or not at all.
    folder: tempfile::TempDir,
    to: Target,
}

impl Print {
    /// `html` must have a title: it tells a loaded page from one that never came.
    pub fn start(html: &str, to: Target) -> io::Result<Self> {
        let main = MainThreadMarker::new()
            .ok_or_else(|| io::Error::other("The window is not ready to print. Try again."))?;
        let folder = tempfile::tempdir_in(to.folder())?;
        let frame = NSRect::new(NSPoint::ZERO, PAPER);
        // SAFETY: Plain initializers on the main thread. The window is owned here, so closing
        // it must not release it too.
        let (web, window) = unsafe {
            let web = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(main),
                frame,
                &WKWebViewConfiguration::new(main),
            );
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            );
            window.setReleasedWhenClosed(false);
            window.setContentView(Some(&web));
            web.loadHTMLString_baseURL(&NSString::from_str(html), None);
            (web, window)
        };
        Ok(Self {
            web,
            window,
            printing: None,
            started: Instant::now(),
            folder,
            to,
        })
    }

    fn page(&self) -> PathBuf {
        self.folder.path().join("page.pdf")
    }

    /// The result once the file is in place, `None` until then.
    pub fn poll(&mut self) -> Option<io::Result<()>> {
        if let Some((told, _)) = &self.printing
            && let Ok(success) = told.try_recv()
        {
            self.printing = None;
            return Some(if success {
                tempfile::TempPath::try_from_path(self.page())
                    .and_then(|page| self.to.publish(page))
            } else {
                Err(io::Error::other("The system could not print the page."))
            });
        }
        if self.started.elapsed() > LIMIT {
            return Some(Err(io::Error::other("It took too long. Try again.")));
        }
        // SAFETY: Getters of the live web view, on the main thread it was made on.
        let loaded = unsafe {
            !self.web.isLoading() && self.web.title().is_some_and(|title| !title.is_empty())
        };
        if self.printing.is_none() && loaded {
            self.print();
        }
        None
    }

    fn print(&mut self) {
        let (send, told) = mpsc::channel();
        let done = RucaPdfPrinted::alloc().set_ivars(send);
        // SAFETY: The initializer of NSObject.
        let done: Retained<RucaPdfPrinted> = unsafe { msg_send![super(done), init] };
        let info = NSPrintInfo::new();
        info.setPaperSize(PAPER);
        info.setTopMargin(MARGIN);
        info.setBottomMargin(MARGIN);
        info.setLeftMargin(MARGIN);
        info.setRightMargin(MARGIN);
        info.setHorizontallyCentered(false);
        info.setVerticallyCentered(false);
        info.setHorizontalPagination(NSPrintingPaginationMode::Automatic);
        info.setVerticalPagination(NSPrintingPaginationMode::Automatic);
        let url = NSURL::fileURLWithPath(&NSString::from_str(&self.page().to_string_lossy()));
        // SAFETY: The attribute takes a file URL. The selector is the delegate's method above,
        // and the delegate lives until it is called: see Drop. No panel is shown.
        unsafe {
            info.setJobDisposition(NSPrintSaveJob);
            info.dictionary()
                .setObject_forKey(&url, ProtocolObject::from_ref(NSPrintJobSavingURL));
            let operation = self.web.printOperationWithPrintInfo(&info);
            operation.setShowsPrintPanel(false);
            operation.setShowsProgressPanel(false);
            if let Some(view) = operation.view() {
                // WebKit's printing view starts without a size and would print nothing.
                view.setFrame(self.web.bounds());
            }
            let delegate: &AnyObject = &done;
            operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                &self.window,
                Some(delegate),
                Some(sel!(printed:success:context:)),
                std::ptr::null_mut(),
            );
        }
        self.printing = Some((told, done));
    }
}

impl Drop for Print {
    fn drop(&mut self) {
        // AppKit does not retain the delegate of a print that is still to end.
        if let Some((_, done)) = self.printing.take() {
            std::mem::forget(done);
        }
        self.window.close();
    }
}
