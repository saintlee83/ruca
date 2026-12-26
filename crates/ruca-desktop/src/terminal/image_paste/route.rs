//! One explicit non-text keyboard command has one live target for one frame.
use super::Reader;
use eframe::egui::{self, Context, Event, Id, Ui};
use std::{io, sync::Arc};

pub(crate) type Claim = Box<dyn FnOnce() -> io::Result<Option<Reader>> + Send>;

// A chat can replace its provider or draft without replacing the input
// widget. Bind that ownership at capture, before dispatch on the next pass.
#[derive(Clone, Copy, PartialEq)]
struct Target {
    input: Id,
    draft: Option<Id>,
}

#[derive(Default)]
struct Frame {
    target: Option<Target>,
    next: Option<Target>,
    pending: Option<(Target, Claim)>,
    /// The message box that gets a paste while nothing has the keyboard.
    idle: Option<Id>,
    #[cfg(test)]
    fixture: Option<Reader>,
}

fn state<R>(ctx: &Context, f: impl FnOnce(&mut Frame) -> R) -> R {
    let state = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Arc<egui::mutex::Mutex<Frame>>>(Id::new("terminal-image-paste"))
            .clone()
    });
    let mut frame = state.lock();
    f(&mut frame)
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn encoded(bytes: Vec<u8>) -> Reader {
    Box::new(move || Ok(bytes))
}

#[cfg(test)]
pub(crate) fn inject(ctx: &Context, read: Reader) {
    state(ctx, |s| s.fixture = Some(read));
}

fn probe(ctx: &Context) -> io::Result<Option<Claim>> {
    #[cfg(target_os = "macos")]
    if !cfg!(test) {
        let Some(version) = super::macos::version() else {
            return Ok(None);
        };
        return Ok(Some(Box::new(move || {
            super::macos::read(Some(version)).map(|data| data.map(encoded))
        })));
    }
    let Some(offer) = explicit(ctx)? else {
        return Ok(None);
    };
    Ok(Some(Box::new(move || Ok(Some(offer)))))
}

pub(super) fn explicit(_ctx: &Context) -> io::Result<Option<Reader>> {
    #[cfg(test)]
    if let Some(offer) = state(_ctx, |s| s.fixture.take()) {
        return Ok(Some(offer));
    }
    if cfg!(test) {
        return Ok(None);
    }
    #[cfg(target_os = "macos")]
    {
        super::macos::read(None).map(|data| data.map(encoded))
    }
    #[cfg(target_os = "linux")]
    {
        super::linux::offer(_ctx)
    }
    #[cfg(windows)]
    {
        super::windows::offer()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Ok(None)
    }
}

pub(crate) fn install_image_paste(ctx: &Context) {
    egui_winit::clipboard::on_non_text_paste(ctx, |ctx| {
        crate::right_sidebar::file_copy::accepts_non_text(ctx) || capture(ctx, || probe(ctx))
    });
}

fn focused(ctx: &Context) -> Option<Id> {
    if egui::Popup::is_any_open(ctx) || !ctx.input(|i| i.focused) {
        return None;
    }
    let idle = state(ctx, |s| s.idle);
    ctx.memory(|m| {
        let open = m.top_modal_layer().is_none();
        m.focused().or(idle).filter(|_| open)
    })
}

fn capture(ctx: &Context, probe: impl FnOnce() -> io::Result<Option<Claim>>) -> bool {
    let Some(input) = focused(ctx) else {
        return false;
    };
    let Some(target) = state(ctx, |s| {
        s.target.filter(|t| t.input == input && s.pending.is_none())
    }) else {
        return false;
    };
    // A file selection may also advertise an image thumbnail. Do not turn
    // copied files into chat images. Linux rejects text/uri-list at discovery.
    #[cfg(all(target_os = "macos", not(test)))]
    if target.draft.is_some() && super::macos::has_files() {
        return false;
    }
    #[cfg(all(windows, not(test)))]
    if target.draft.is_some()
        && clipboard_win::raw::is_format_avail(clipboard_win::formats::CF_HDROP)
    {
        return false;
    }
    let request: Claim = match probe() {
        Ok(Some(request)) => request,
        Ok(None) => return false,
        Err(err) => Box::new(move || Err(err)),
    };
    state(ctx, |s| s.pending = Some((target, request)));
    true
}

pub(in crate::terminal) fn arm(ctx: &Context, input: Id) {
    state(ctx, |s| s.next = Some(Target { input, draft: None }));
}

/// `input` has the keyboard, or gets what is typed while nothing has it.
pub(crate) fn arm_chat(ctx: &Context, input: Id, draft: Id) {
    let idle = ctx.memory(|m| m.focused().is_none());
    state(ctx, |s| {
        s.idle = idle.then_some(input);
        s.next = Some(Target {
            input,
            draft: Some(draft),
        })
    });
}

pub(crate) fn finish_paste_frame(ctx: &Context) {
    let focused = focused(ctx);
    state(ctx, |s| {
        s.target = s.next.take().filter(|target| Some(target.input) == focused);
        s.pending = None;
    });
}

/// Take only the matching command, without reading the image yet. A full
/// composer can consume its marker and decline the transfer.
fn request(ctx: &Context, target: Target) -> Option<Claim> {
    if focused(ctx) != Some(target.input) {
        return None;
    }
    state(ctx, |s| {
        if s.pending
            .as_ref()
            .is_some_and(|(owner, _)| *owner == target)
        {
            s.pending.take().map(|(_, read)| read)
        } else {
            None
        }
    })
}

pub(crate) fn chat_request(ctx: &Context, input: Id, draft: Id) -> Option<Claim> {
    request(
        ctx,
        Target {
            input,
            draft: Some(draft),
        },
    )
}

/// The picture that a paste into the focused `field` stands for. The field takes one from the
/// next frame on, so it has to be asked in each.
pub(crate) fn pasted(ui: &Ui, field: Id, draft: Id) -> Option<Reader> {
    if !ui.memory(|m| m.has_focus(field)) {
        return None;
    }
    arm_chat(ui.ctx(), field, draft);
    // A clipboard that holds a picture and no text arrives as an empty paste.
    let empty = |event: &Event| matches!(event, Event::Paste(text) if text.is_empty());
    if !ui.input(|i| i.events.iter().any(empty)) {
        return None;
    }
    match chat_request(ui.ctx(), field, draft)?() {
        Ok(Some(read)) => Some(read),
        Ok(None) => Some(Box::new(|| {
            Err(io::Error::other(
                "The clipboard changed. Paste the image again.",
            ))
        })),
        Err(error) => Some(Box::new(move || Err(error))),
    }
}

pub(super) fn claim(ctx: &Context, input: Id) -> io::Result<Option<Reader>> {
    request(ctx, Target { input, draft: None }).map_or(Ok(None), |read| read())
}

/// Whether `input` is a message, a comment or a note that takes a pasted image.
pub(crate) fn takes_images(ctx: &Context, input: Id) -> bool {
    state(ctx, |s| {
        s.target
            .is_some_and(|t| t.input == input && t.draft.is_some())
    })
}

/// eframe's RequestPaste handles text alone. Give an armed editor an image
/// marker only if the explicit menu command actually holds an image.
pub(crate) fn menu_image(ctx: &Context) -> bool {
    if !state(ctx, |s| s.target.is_some_and(|t| t.draft.is_some())) {
        return false;
    }
    let accepted = capture(ctx, || {
        let Some(offer) = explicit(ctx)? else {
            return Ok(None);
        };
        Ok(Some(Box::new(move || Ok(Some(offer)))))
    });
    if accepted {
        ctx.input_mut(|i| i.events.push(egui::Event::Paste(String::new())));
    }
    accepted
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn snapshot<T>(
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::terminal::Terminal;
    use egui_winit::clipboard;
    use std::cell::Cell;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    fn fake(ctx: &Context) -> bool {
        capture(ctx, || {
            Ok(Some(Box::new(|| {
                Ok(Some(encoded(
                    include_bytes!("../../../assets/ruca.png").to_vec(),
                )))
            })))
        })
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
    #[cfg(target_os = "macos")]
    #[test]
    fn __orca_session_worker_v1() {
        if std::env::var_os("RUCA_TERMINAL_HANDLE").is_some() {
            ruca_sessions::run_pty_worker_if_requested();
        }
    }

    #[cfg(unix)]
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
