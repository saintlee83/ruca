//! egui-winit consumes Command-V before the key reaches egui and only
//! supplies a Paste event for nonempty text. Observe the app's own window
//! while a live terminal has the keyboard. Pass the event through unmodified.
use super::MAX_BYTES;
use block2::RcBlock;
use eframe::egui::{self, Context, Id};
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags as Flags, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF, NSView,
};
use objc2_foundation::{NSArray, ns_string};
use std::{cell::Cell, io, ptr::NonNull, rc::Rc};
use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[derive(Clone, Copy)]
struct Request {
    input: Id,
    change: isize,
}

#[derive(Default)]
struct Keyboard {
    target: Cell<Option<Id>>,
    pending: Cell<Option<Request>>,
}

pub(crate) struct PasteMonitor {
    token: Retained<AnyObject>,
    keyboard: Rc<Keyboard>,
}

impl Drop for PasteMonitor {
    fn drop(&mut self) {
        // SAFETY: this is the token returned by the local monitor below.
        unsafe { NSEvent::removeMonitor(&self.token) };
    }
}

#[derive(Clone, Default)]
struct Frame {
    pending: Option<Request>,
    target: Option<Id>,
}

fn frame_id() -> Id {
    Id::new("terminal-image-paste")
}

impl PasteMonitor {
    fn install(ctx: &Context, frame: &eframe::Frame) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let handle = frame.window_handle().ok()?;
        let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
            return None;
        };
        // SAFETY: the frame owns this main-thread NSView for the duration of
        // this call. Only its window number and address are compared later.
        let view = unsafe { raw.ns_view.cast::<NSView>().as_ref() };
        let window = view.window()?.windowNumber();
        let view_address = raw.ns_view.as_ptr() as usize;
        let keyboard = Rc::new(Keyboard::default());
        let slot = keyboard.clone();
        let ctx = ctx.clone();
        let block = RcBlock::new(move |ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit holds the non-null NSEvent for the callback.
            let event = unsafe { ptr.as_ref() };
            let flags = event.modifierFlags();
            if let Some(input) = slot.target.get()
                && flags.contains(Flags::Command)
                && !flags.intersects(Flags::Option | Flags::Control | Flags::Shift)
                && !event.isARepeat()
                && event.windowNumber() == window
                && let Some(owner) = event.window(mtm)
                && owner.isKeyWindow()
                && owner.attachedSheet().is_none()
                && owner
                    .firstResponder()
                    .is_some_and(|responder| Retained::as_ptr(&responder) as usize == view_address)
                && event
                    .characters()
                    .is_some_and(|keys| paste_key(&keys.to_string(), event.keyCode()))
            {
                // Remember the content version, never the key or clipboard
                // data. Copy an image only after the same pane claims it.
                slot.pending.set(Some(Request {
                    input,
                    change: NSPasteboard::generalPasteboard().changeCount(),
                }));
                ctx.request_repaint();
            }
            ptr.as_ptr()
        });
        // SAFETY: the block returns its original live event pointer and is
        // called by AppKit on this window's main thread.
        let token = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        }?;
        Some(Self { token, keyboard })
    }

    pub(crate) fn begin(monitor: &mut Option<Self>, ctx: &Context, frame: &eframe::Frame) {
        if monitor.is_none() {
            *monitor = Self::install(ctx, frame);
        }
        if let Some(monitor) = monitor {
            let pending = monitor.keyboard.pending.take();
            ctx.data_mut(|data| {
                data.insert_temp(
                    frame_id(),
                    Frame {
                        pending,
                        target: None,
                    },
                )
            });
        }
    }

    pub(crate) fn end(&self, ctx: &Context) {
        let target = ctx
            .data_mut(|data| data.remove_temp::<Frame>(frame_id()))
            .and_then(|f| f.target);
        self.keyboard.target.set(target.filter(|id| {
            ctx.memory(|m| m.focused() == Some(*id) && m.top_modal_layer().is_none())
                && !egui::Popup::is_any_open(ctx)
        }));
    }
}

fn paste_key(key: &str, key_code: u16) -> bool {
    // As in egui-winit, use the physical V key for non-Latin layouts.
    key.eq_ignore_ascii_case("v") || (!key.is_ascii() && key_code == 9)
}

/// Called by the focused terminal only, and only while accepting input.
/// A request expires at the end of this frame even if its pane is gone.
pub(super) fn claim(ctx: &Context, input: Id) -> Option<isize> {
    let request = ctx.data_mut(|data| {
        let frame = data.get_temp_mut_or_default::<Frame>(frame_id());
        frame.target = Some(input);
        if frame.pending.is_some_and(|request| request.input == input) {
            return frame.pending.take();
        }
        None
    })?;
    let text_or_ime = ctx.input(|i| {
        i.events.iter().any(|event| {
            matches!(event, egui::Event::Paste(s) |
                egui::Event::Ime(egui::ImeEvent::Preedit(s) | egui::ImeEvent::Commit(s))
                if !s.is_empty())
        })
    });
    (!text_or_ime
        && !egui::Popup::is_any_open(ctx)
        && ctx.memory(|m| m.top_modal_layer().is_none()))
    .then_some(request.change)
}

fn snapshot<T>(
    expected: Option<isize>,
    version: impl Fn() -> isize,
    read: impl FnOnce() -> io::Result<Option<T>>,
) -> io::Result<Option<T>> {
    let change = version();
    if expected.is_some_and(|v| v != change) {
        return Ok(None);
    }
    let data = read()?;
    if version() != change {
        return Err(io::Error::other(
            "The clipboard changed during paste. Try again.",
        ));
    }
    Ok(data)
}

pub(super) fn read(expected: Option<isize>) -> io::Result<Option<Vec<u8>>> {
    // Headless UI tests supply snapshots directly, never use the desktop pasteboard.
    if cfg!(test) {
        return Ok(None);
    }
    let board = NSPasteboard::generalPasteboard();
    snapshot(expected, || board.changeCount(), || read_image(&board))
}

fn read_image(pasteboard: &NSPasteboard) -> io::Result<Option<Vec<u8>>> {
    // SAFETY: all three constants are available on supported macOS versions.
    let (png, tiff, text) = unsafe {
        (
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
            NSPasteboardTypeString,
        )
    };
    let formats = NSArray::from_slice(&[png, tiff, ns_string!("public.jpeg")]);
    let Some(format) = pasteboard.availableTypeFromArray(&formats) else {
        return Ok(None);
    };
    if pasteboard
        .stringForType(text)
        .is_some_and(|s| s.length() != 0)
    {
        return Ok(None);
    }
    let data = pasteboard
        .dataForType(&format)
        .ok_or_else(|| io::Error::other("Could not read the clipboard image."))?;
    if data.length() > MAX_BYTES {
        return Err(io::Error::other("The clipboard image exceeds 64 MiB."));
    }
    Ok(Some(data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_request_is_claimed_once_by_the_same_input_only_without_text_or_ime() {
        let left = Id::new("left-pane");
        let right = Id::new("right-pane");
        for (events, expected) in [
            (vec![], Some(42)),
            (vec![egui::Event::Paste("text".into())], None),
            (
                vec![egui::Event::Ime(egui::ImeEvent::Preedit("입".into()))],
                None,
            ),
        ] {
            let _ = Context::default().run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    ctx.data_mut(|d| {
                        d.insert_temp(
                            frame_id(),
                            Frame {
                                pending: Some(Request {
                                    input: right,
                                    change: 42,
                                }),
                                target: None,
                            },
                        )
                    });
                    assert_eq!(claim(ctx, left), None);
                    assert_eq!(claim(ctx, right), expected);
                    assert_eq!(claim(ctx, right), None);
                    let frame = ctx
                        .data_mut(|d| d.remove_temp::<Frame>(frame_id()))
                        .unwrap();
                    assert_eq!(frame.target, Some(right));
                    assert!(frame.pending.is_none());
                },
            );
        }
    }

    #[test]
    fn a_changed_pasteboard_cannot_paste_the_next_item() {
        let version = Cell::new(11);
        let unchanged = snapshot(Some(11), || version.get(), || Ok(Some("sample"))).unwrap();
        assert_eq!(unchanged, Some("sample"));
        assert_eq!(
            snapshot::<u8>(Some(10), || version.get(), || panic!("stale read")).unwrap(),
            None
        );
        assert!(
            snapshot(
                None,
                || version.get(),
                || {
                    version.set(12);
                    Ok(Some(42))
                }
            )
            .is_err()
        );
    }

    #[test]
    fn shortcut_matches_latin_and_korean_layouts() {
        assert!(paste_key("V", 9));
        assert!(paste_key("v", 28));
        assert!(paste_key("ㅍ", 9));
        assert!(!paste_key("t", 9));
        assert!(!paste_key("ㅌ", 13));
    }
}
