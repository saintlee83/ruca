//! The menu bar of a page in a window of its own, whose process has no other. AppKit takes the
//! usual keys, such as Command+C, only from menu items.
use super::printing;
use crate::mac_menu::{native, submenu};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_web_kit::WKWebView;
use wry::WebViewExtMacOS;

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. AppKit sends
    // the action of a menu item on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Retained<WKWebView>]
    pub(super) struct RucaBrowserPrinter;

    unsafe impl NSObjectProtocol for RucaBrowserPrinter {}

    impl RucaBrowserPrinter {
        #[unsafe(method(printPage:))]
        fn print(&self, _item: &NSMenuItem) {
            printing::print(self.ivars(), None, || ());
        }
    }
);

/// Gives the app its menu bar. Print… works as long as what this returns is kept.
pub(super) fn install(view: &wry::WebView) -> Retained<RucaBrowserPrinter> {
    let web = view.webview().into_super();
    let mtm = web.mtm();
    let printer = RucaBrowserPrinter::alloc(mtm).set_ivars(web);
    // SAFETY: The initializer of NSObject.
    let printer: Retained<RucaBrowserPrinter> = unsafe { msg_send![super(printer), init] };
    let root = NSMenu::new(mtm);
    let sep = |menu: &NSMenu| menu.addItem(&NSMenuItem::separatorItem(mtm));

    let app = submenu(mtm, &root, "ruca Browser");
    native(mtm, &app, "Hide ruca Browser", sel!(hide:), "h");
    native(mtm, &app, "Show All", sel!(unhideAllApplications:), "");
    sep(&app);
    native(mtm, &app, "Quit ruca Browser", sel!(terminate:), "q");

    let file = submenu(mtm, &root, "File");
    let print = native(mtm, &file, "Print…", sel!(printPage:), "p");
    // SAFETY: The printer implements the action, and the item holds it weakly.
    unsafe { print.setTarget(Some(&printer)) };
    sep(&file);
    native(mtm, &file, "Close Window", sel!(performClose:), "w");

    let edit = submenu(mtm, &root, "Edit");
    native(mtm, &edit, "Undo", sel!(undo:), "z");
    native(mtm, &edit, "Redo", sel!(redo:), "Z");
    sep(&edit);
    native(mtm, &edit, "Cut", sel!(cut:), "x");
    native(mtm, &edit, "Copy", sel!(copy:), "c");
    native(mtm, &edit, "Paste", sel!(paste:), "v");
    native(mtm, &edit, "Select All", sel!(selectAll:), "a");

    let window = submenu(mtm, &root, "Window");
    native(mtm, &window, "Minimize", sel!(performMiniaturize:), "m");
    native(mtm, &window, "Zoom", sel!(performZoom:), "");
    sep(&window);
    native(
        mtm,
        &window,
        "Bring All to Front",
        sel!(arrangeInFront:),
        "",
    );

    let app = NSApplication::sharedApplication(mtm);
    app.setMainMenu(Some(&root));
    app.setWindowsMenu(Some(&window));
    printer
}
