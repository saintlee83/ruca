//! AppKit hands files and links to the application delegate, which is winit's and has no method for them.
//! One is added to its class before launch ends, and the delegate itself stays in place.

use super::Open;
use crate::{egui, links::Link};
use block2::RcBlock;
use objc2::{
    MainThreadMarker,
    ffi::class_addMethod,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationWillFinishLaunchingNotification};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSURL};
use std::{
    collections::VecDeque,
    ptr::NonNull,
    sync::{Mutex, OnceLock},
};

/// Files and links can arrive before the window does.
static WAITING: Mutex<VecDeque<Open>> = Mutex::new(VecDeque::new());
/// Orca's limit on what one selection can leave waiting.
const LIMIT: usize = 32;
static WINDOW: OnceLock<egui::Context> = OnceLock::new();

unsafe extern "C-unwind" fn open_urls(
    _: &AnyObject,
    _: Sel,
    _: &NSApplication,
    urls: &NSArray<NSURL>,
) {
    let mut waiting = WAITING.lock().unwrap();
    let room = LIMIT.saturating_sub(waiting.len());
    waiting.extend(
        urls.iter()
            .filter_map(|url| {
                if url.isFileURL() {
                    return url.to_file_path().map(Open::Path);
                }
                Link::of(&url.absoluteString()?.to_string()).map(Open::Link)
            })
            .take(room),
    );
    if let Some(ctx) = WINDOW.get() {
        ctx.request_repaint();
    }
}

/// Teaches a delegate's class to take files and links. A class that already can is left as it is.
pub(super) fn accept_files(class: &AnyClass) {
    type OpenUrls = unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSApplication, &NSArray<NSURL>);
    // SAFETY: AppKit calls the method with the arguments its type encoding names: the
    // receiver, the selector and two objects, with no result.
    unsafe {
        let method = std::mem::transmute::<OpenUrls, Imp>(open_urls);
        class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            sel!(application:openURLs:),
            method,
            c"v@:@@".as_ptr(),
        );
    }
}

/// Call before the event loop runs. A launch by "Open With" delivers its files while it starts.
pub(crate) fn install() {
    let block = RcBlock::new(|_: NonNull<NSNotification>| {
        if let Some(mtm) = MainThreadMarker::new()
            && let Some(delegate) = NSApplication::sharedApplication(mtm).delegate()
        {
            let delegate: &AnyObject = (*delegate).as_ref();
            accept_files(delegate.class());
            crate::lifecycle::answer_quit(delegate.class());
        }
    });
    // SAFETY: The block takes the notification, and is called on the main thread, where
    // AppKit posts this one.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationWillFinishLaunchingNotification),
            None,
            None,
            &block,
        )
    };
    std::mem::forget(observer);
}

/// The next file or link AppKit handed over. From the first call on, `ctx` is woken for more.
pub(super) fn next(ctx: &egui::Context) -> Option<Open> {
    WINDOW.get_or_init(|| ctx.clone());
    WAITING.lock().unwrap().pop_front()
}
