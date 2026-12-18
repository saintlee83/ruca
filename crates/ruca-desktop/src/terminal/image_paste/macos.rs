//! A non-text request has a one-frame lifetime and a single owning input.
//! Keep the clipboard version so a later copy cannot replace the image.
use super::MAX_BYTES;
use eframe::egui::{self, Context, Id};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, ns_string};
use std::io;

type ReadImage = fn(Option<isize>) -> io::Result<Option<Vec<u8>>>;

#[derive(Clone)]
struct Request {
    input: Id,
    change: isize,
    read: ReadImage,
}

#[derive(Clone, Default)]
struct Frame {
    target: Option<Id>,
    next: Option<Id>,
    pending: Option<Request>,
}

fn state<R>(ctx: &Context, f: impl FnOnce(&mut Frame) -> R) -> R {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default(Id::new("terminal-image-paste"))))
}

pub(crate) fn install_image_paste(ctx: &Context) {
    egui_winit::clipboard::on_non_text_paste(ctx, |ctx| {
        capture(
            ctx,
            || {
                if cfg!(test) {
                    return None;
                }
                let board = NSPasteboard::generalPasteboard();
                let change = board.changeCount();
                board.availableTypeFromArray(&formats()).map(|_| change)
            },
            read,
        )
    });
}

fn focused(ctx: &Context) -> Option<Id> {
    if egui::Popup::is_any_open(ctx) || !ctx.input(|i| i.focused) {
        return None;
    }
    ctx.memory(|m| m.focused().filter(|_| m.top_modal_layer().is_none()))
}

fn capture(ctx: &Context, version: impl FnOnce() -> Option<isize>, read: ReadImage) -> bool {
    let Some(input) = focused(ctx) else {
        return false;
    };
    if !state(ctx, |s| s.target == Some(input) && s.pending.is_none()) {
        return false;
    }
    let Some(change) = version() else {
        return false;
    };
    state(ctx, |s| {
        s.pending = Some(Request {
            input,
            change,
            read,
        })
    });
    true
}

pub(in crate::terminal) fn arm(ctx: &Context, input: Id) {
    state(ctx, |s| s.next = Some(input));
}

/// Only accept another key when the pane drew, was live and remained focused.
pub(crate) fn finish_paste_frame(ctx: &Context) {
    let focused = focused(ctx);
    state(ctx, |s| {
        s.target = s.next.take().filter(|id| Some(*id) == focused);
        s.pending = None;
    });
}

pub(super) fn claim(ctx: &Context, input: Id) -> io::Result<Option<Vec<u8>>> {
    if focused(ctx) != Some(input) {
        return Ok(None);
    }
    let request = state(ctx, |s| {
        if s.pending
            .as_ref()
            .is_some_and(|request| request.input == input)
        {
            s.pending.take()
        } else {
            None
        }
    });
    match request {
        Some(request) => (request.read)(Some(request.change)),
        None => Ok(None),
    }
}

fn formats() -> objc2::rc::Retained<NSArray<objc2_foundation::NSString>> {
    // SAFETY: both constants are available on supported macOS versions.
    unsafe {
        NSArray::from_slice(&[
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
            ns_string!("public.jpeg"),
        ])
    }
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
    // SAFETY: the string type is available on supported macOS versions.
    let text = unsafe { NSPasteboardTypeString };
    let Some(format) = pasteboard.availableTypeFromArray(&formats()) else {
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
    use crate::terminal::Terminal;
    use egui_winit::clipboard;
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    fn fake(ctx: &Context) -> bool {
        capture(
            ctx,
            || Some(42),
            |version| {
                assert_eq!(version, Some(42));
                Ok(Some(include_bytes!("../../../assets/ruca.png").to_vec()))
            },
        )
    }

    #[test]
    fn only_the_live_focused_pane_claims_one_non_text_paste() {
        let left = Id::new("left");
        let right = Id::new("right");
        let ctx = Context::default();
        clipboard::on_non_text_paste(&ctx, fake);
        let _ = ctx.run(Default::default(), |ctx| {
            assert_eq!(clipboard::paste_event(ctx, None, false), None);
            ctx.memory_mut(|m| m.request_focus(right));
            // An editor, a composing pane, and a stopped pane do not arm.
            finish_paste_frame(ctx);
            assert_eq!(clipboard::paste_event(ctx, None, false), None);
            arm(ctx, right);
            finish_paste_frame(ctx);
            assert_eq!(clipboard::paste_event(ctx, None, true), None);
            assert_eq!(
                clipboard::paste_event(ctx, Some("hello\r\n".into()), false),
                Some(egui::Event::Paste("hello\n".into()))
            );
            assert!(claim(ctx, right).unwrap().is_none());
            assert_eq!(
                clipboard::paste_event(ctx, None, false),
                Some(egui::Event::Paste(String::new()))
            );
            assert!(claim(ctx, left).unwrap().is_none());
            assert!(claim(ctx, right).unwrap().is_some());
            assert!(claim(ctx, right).unwrap().is_none());
            arm(ctx, right);
            finish_paste_frame(ctx);
            assert!(clipboard::paste_event(ctx, None, false).is_some());
            // An unclaimed request expires before the next frame.
            finish_paste_frame(ctx);
            assert!(claim(ctx, right).unwrap().is_none());
        });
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

    // The detached worker launched by Store::start runs this test binary
    // with just its worker selector. Normal test runs do no work here.
    #[test]
    fn __orca_session_worker_v1() {
        if std::env::var_os("RUCA_TERMINAL_HANDLE").is_some() {
            ruca_sessions::run_pty_worker_if_requested();
        }
    }

    #[test]
    fn same_frame_text_image_and_enter_arrive_in_order_on_the_pty() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = ruca_sessions::Store::at(root.path())?;
        let argv = [
            "/bin/sh",
            "-f",
            "-c",
            "IFS= read -r line; printf 'reply=%s\\n' \"$line\"",
        ]
        .map(std::ffi::OsString::from);
        let session = store.start(root.path(), &argv, &std::env::current_exe()?)?;
        struct Stop(ruca_sessions::Session);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.stop();
            }
        }
        let copy = Stop(store.open(session.id())?);
        let terminal = Terminal::attach(session)?;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900., 370.))
            .build_ui_state(
                |ui, pane: &mut Terminal| {
                    let _ = pane.show(ui);
                    finish_paste_frame(ui.ctx());
                },
                terminal,
            );
        clipboard::on_non_text_paste(&h.ctx, fake);
        h.run_steps(3);
        // A composition that starts in the same frame still owns input.
        let blocked = clipboard::paste_event(&h.ctx, None, false).unwrap();
        h.input_mut().events.extend([
            egui::Event::Ime(egui::ImeEvent::Preedit("한".into())),
            blocked,
            egui::Event::Ime(egui::ImeEvent::Disabled),
        ]);
        h.step();
        assert!(h.state().pasted.is_none());
        let image = clipboard::paste_event(&h.ctx, None, false).expect("active terminal");
        h.input_mut().events.extend([
            egui::Event::Text("before ".into()),
            image,
            egui::Event::Text("after".into()),
            egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        h.step();
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            h.step();
            let out = ruca_sessions::plain_transcript(&copy.0.transcript()?);
            if out.contains("reply=") {
                let images = &h.state().images;
                assert_eq!(images.len(), 1);
                let path = crate::terminal::shell_word(&images[0].path).unwrap();
                assert!(
                    out.lines()
                        .any(|line| line == format!("reply=before {path} after")),
                    "{out}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "no reply from worker");
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}
