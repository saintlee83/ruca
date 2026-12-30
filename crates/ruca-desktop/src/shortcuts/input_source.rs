//! Switch keyboard layouts and input modes with Text Input Sources. No
//! synthetic keyboard events, accessibility access or preference writes.
use std::ffi::c_void;

type Ref = *const c_void;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCreateInputSourceList(filter: Ref, include_disabled: u8) -> Ref;
    fn TISCopyCurrentKeyboardInputSource() -> Ref;
    fn TISGetInputSourceProperty(source: Ref, property: Ref) -> Ref;
    fn TISSelectInputSource(source: Ref) -> i32;
    static kTISCategoryKeyboardInputSource: Ref;
    static kTISPropertyInputSourceCategory: Ref;
    static kTISPropertyInputSourceIsSelectCapable: Ref;
    static kTISPropertyInputSourceID: Ref;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFBooleanGetValue(value: Ref) -> u8;
    fn CFEqual(a: Ref, b: Ref) -> u8;
    fn CFRelease(value: Ref);
}

/// A palette can also be selectable. Only keyboard sources belong in the cycle.
pub(super) fn next() -> bool {
    let Some(_main) = objc2::MainThreadMarker::new() else {
        return false;
    };
    // SAFETY: TIS is called on the main thread. A copied source and the
    // enabled-only list own their members and borrowed properties throughout
    // the selection. Both are released once and only after their last use.
    unsafe {
        let current = TISCopyCurrentKeyboardInputSource();
        if current.is_null() {
            return false;
        }
        let list = TISCreateInputSourceList(std::ptr::null(), 0);
        if list.is_null() {
            CFRelease(current);
            return false;
        }
        let current_id = TISGetInputSourceProperty(current, kTISPropertyInputSourceID);
        let mut choices = Vec::new();
        let mut at = None;
        for i in 0..CFArrayGetCount(list) {
            let source = CFArrayGetValueAtIndex(list, i);
            if source.is_null() {
                continue;
            }
            let category = TISGetInputSourceProperty(source, kTISPropertyInputSourceCategory);
            let selectable =
                TISGetInputSourceProperty(source, kTISPropertyInputSourceIsSelectCapable);
            let id = TISGetInputSourceProperty(source, kTISPropertyInputSourceID);
            if category.is_null()
                || CFEqual(category, kTISCategoryKeyboardInputSource) == 0
                || selectable.is_null()
                || CFBooleanGetValue(selectable) == 0
                || id.is_null()
            {
                continue;
            }
            if !current_id.is_null() && CFEqual(current_id, id) != 0 {
                at = Some(choices.len());
            }
            choices.push(source);
        }
        let changed = at.is_some_and(|at| {
            (1..choices.len())
                .any(|offset| TISSelectInputSource(choices[(at + offset) % choices.len()]) == 0)
        });
        CFRelease(list);
        CFRelease(current);
        changed
    }
}
