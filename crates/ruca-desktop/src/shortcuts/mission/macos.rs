//! Resolve just the nine desktop keys on the active keyboard layout.
//! No event tap, synthesized keystroke or input-source switch is needed.
use super::{Layout, ROW};
use std::ffi::{c_ulong, c_void};

type Ref = *const c_void;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> Ref;
    fn TISGetInputSourceProperty(source: Ref, property: Ref) -> Ref;
    static kTISPropertyUnicodeKeyLayoutData: Ref;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: Ref,
        code: u16,
        action: u16,
        modifiers: u32,
        hardware: u32,
        options: u32,
        dead_key: *mut u32,
        capacity: c_ulong,
        length: *mut c_ulong,
        characters: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFRelease(object: Ref);
}

pub(super) fn read() -> Layout {
    const DISPLAY: u16 = 3;
    const NO_DEAD_KEYS: u32 = 1;
    let Some(_main) = objc2::MainThreadMarker::new() else {
        return [None; 9];
    };
    // SAFETY: TIS and the hardware query run on the main thread. The
    // copied source owns its CFData and the keyboard layout bytes until
    // the single CFRelease below. UCKeyTranslate writes at most the
    // supplied number of UTF-16 code units into each local array.
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return [None; 9];
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let mut row = [None; 9];
        if !data.is_null() && CFDataGetLength(data) > 0 {
            let layout = CFDataGetBytePtr(data);
            if !layout.is_null() {
                let hardware = u32::from(LMGetKbdType());
                for (slot, code) in row.iter_mut().zip(ROW) {
                    let mut characters = [0u16; 16];
                    let mut length = 0;
                    let mut dead_key = 0;
                    let status = UCKeyTranslate(
                        layout.cast(),
                        code,
                        DISPLAY,
                        0,
                        hardware,
                        NO_DEAD_KEYS,
                        &mut dead_key,
                        characters.len() as c_ulong,
                        &mut length,
                        characters.as_mut_ptr(),
                    );
                    if status == 0 && length == 1 && dead_key == 0 {
                        *slot = char::from_u32(u32::from(characters[0]));
                    }
                }
            }
        }
        CFRelease(source);
        row
    }
}
