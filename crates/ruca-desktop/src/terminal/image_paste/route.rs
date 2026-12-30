//! One explicit non-text keyboard command has one live target for one frame.
use super::{MAX_HTML, Reader, files};
use eframe::egui::{self, Context, Event, Id, Ui};
use std::{io, path::PathBuf, sync::Arc};

pub(crate) type Claim = Box<dyn FnOnce() -> io::Result<Option<Reader>> + Send>;

// A chat can replace its provider or draft without replacing the input
// widget. Bind that ownership at capture, before dispatch on the next pass.
#[derive(Clone, Copy, PartialEq)]
struct Target {
    input: Id,
    draft: Option<Id>,
}

/// Whether a target takes these files. If not, a paste types their names as before.
type Takes = fn(&[PathBuf]) -> bool;

#[derive(Default)]
struct Frame {
    target: Option<(Target, Takes)>,
    next: Option<(Target, Takes)>,
    pending: Option<(Target, Claim)>,
    /// The picture that was copied together with the text of a paste.
    beside: Option<(Target, Claim)>,
    /// The page that was copied together with the text of a paste.
    html: Option<(Target, String)>,
    /// The same for a text that comes to its field a frame later, as one from a menu.
    html_next: Option<(Target, String)>,
    /// Files that were on the clipboard as the key was pressed.
    files: Option<(Target, Vec<PathBuf>)>,
    /// The message box that gets a paste while nothing has the keyboard.
    idle: Option<Id>,
    #[cfg(test)]
    fixture: Option<Reader>,
    #[cfg(test)]
    with_text: Option<Reader>,
    #[cfg(test)]
    page: Option<String>,
    #[cfg(test)]
    copied: Vec<PathBuf>,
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

/// Puts a picture beside the text of the next paste.
#[cfg(test)]
pub(crate) fn inject_beside(ctx: &Context, read: Reader) {
    state(ctx, |s| s.with_text = Some(read));
}

/// Puts the HTML of a page beside the text of the next paste.
#[cfg(test)]
pub(crate) fn inject_html(ctx: &Context, html: &str) {
    state(ctx, |s| s.page = Some(html.into()));
}

/// Puts `files` on the clipboard of a test, where they stay.
#[cfg(test)]
pub(crate) fn copy_files(ctx: &Context, files: &[PathBuf]) {
    state(ctx, |s| s.copied = files.to_vec());
}

/// Whether [`copied`] can tell the files of another app on this system.
pub(crate) const TELLS_FILES: bool =
    cfg!(any(test, windows, target_os = "linux", target_os = "macos"));

/// The files on the clipboard, beside `text`. Only an explicit paste may ask for them.
pub(crate) fn copied(_ctx: &Context, _text: &str) -> Vec<PathBuf> {
    #[cfg(test)]
    {
        state(_ctx, |s| s.copied.clone())
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        super::macos::files()
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        super::linux::files(_ctx, _text)
    }
    #[cfg(all(not(test), windows))]
    {
        super::windows::files().unwrap_or_default()
    }
    #[cfg(not(any(test, windows, target_os = "linux", target_os = "macos")))]
    {
        Vec::new()
    }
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

/// The picture that was copied with a text, unless it only shows that text.
fn beside(_ctx: &Context) -> io::Result<Option<Claim>> {
    #[cfg(test)]
    if let Some(offer) = state(_ctx, |s| s.with_text.take()) {
        return Ok(Some(Box::new(move || Ok(Some(offer)))));
    }
    if cfg!(test) {
        return Ok(None);
    }
    #[cfg(target_os = "macos")]
    {
        Ok(super::macos::beside().map(|version| -> Claim {
            Box::new(move || super::macos::read_beside(version).map(|data| data.map(encoded)))
        }))
    }
    #[cfg(target_os = "linux")]
    {
        let offer = super::linux::beside(_ctx)?;
        Ok(offer.map(|offer| -> Claim { Box::new(move || Ok(Some(offer))) }))
    }
    #[cfg(windows)]
    {
        let offer = super::windows::beside()?;
        Ok(offer.map(|offer| -> Claim { Box::new(move || Ok(Some(offer))) }))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Ok(None)
    }
}

/// The page or the document that a text was copied from, as HTML.
fn page(_ctx: &Context) -> Option<String> {
    #[cfg(test)]
    if let Some(page) = state(_ctx, |s| s.page.take()) {
        return Some(page);
    }
    if cfg!(test) {
        return None;
    }
    #[cfg(target_os = "macos")]
    let html = super::macos::html();
    #[cfg(target_os = "linux")]
    let html = super::linux::html(_ctx);
    #[cfg(windows)]
    let html = super::windows::html();
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let html: Option<Vec<u8>> = None;
    html.filter(|html| html.len() <= MAX_HTML)
        .map(|html| decoded(&html))
}

/// Some browsers offer their pages in UTF-16.
fn decoded(html: &[u8]) -> String {
    let Some(wide) = html.strip_prefix(b"\xff\xfe") else {
        return String::from_utf8_lossy(html).into_owned();
    };
    let wide = wide
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]));
    char::decode_utf16(wide)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

pub(crate) fn install_image_paste(ctx: &Context) {
    egui_winit::clipboard::on_non_text_paste(ctx, |ctx, text| {
        crate::right_sidebar::file_copy::takes_paste(ctx, text)
            || (text.is_empty() && capture(ctx, || probe(ctx)))
            || capture_files(ctx, text)
            || {
                capture_beside(ctx, text);
                capture_page(ctx, text);
                false
            }
    });
}

/// The text goes to its field as ever, and the picture waits for whoever takes one.
fn capture_beside(ctx: &Context, text: &str) {
    let input = focused(ctx).filter(|_| !text.is_empty());
    let target = state(ctx, |s| {
        let (target, _) = s.target?;
        let takes = Some(target.input) == input && target.draft.is_some() && s.beside.is_none();
        takes.then_some(target)
    });
    // The words come also if the picture cannot be told.
    if let Some(target) = target
        && let Ok(Some(claim)) = beside(ctx)
    {
        state(ctx, |s| s.beside = Some((target, claim)));
    }
}

/// The picture that was copied with the text of a paste into `input`.
pub(crate) fn beside_request(ctx: &Context, input: Id, draft: Id) -> Option<Claim> {
    let draft = Some(draft);
    state(ctx, |s| {
        let ours = |(owner, _): &mut (Target, Claim)| *owner == Target { input, draft };
        s.beside.take_if(ours).map(|(_, claim)| claim)
    })
}

fn capture_page(ctx: &Context, text: &str) {
    let input = focused(ctx).filter(|_| !text.is_empty());
    let target = message(ctx).filter(|target| Some(target.input) == input);
    if let Some(target) = target
        && let Some(html) = page(ctx)
    {
        state(ctx, |s| s.html = Some((target, html)));
    }
}

/// What takes a paste, if it is a message, a comment or a note.
fn message(ctx: &Context) -> Option<Target> {
    let target = state(ctx, |s| s.target.map(|(target, _)| target));
    target.filter(|target| target.draft.is_some())
}

/// The page that the text of a paste into `input` was copied from.
pub(crate) fn html_request(ctx: &Context, input: Id) -> Option<String> {
    state(ctx, |s| {
        let ours = |(owner, _): &mut (Target, String)| owner.input == input;
        s.html.take_if(ours).map(|(_, html)| html)
    })
}

/// The text of this frame's paste only comes to its field in the next one.
pub(crate) fn keep_html(ctx: &Context) {
    state(ctx, |s| s.html_next = s.html.take());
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
    let Some((target, _)) = state(ctx, |s| {
        s.target
            .filter(|(t, _)| t.input == input && s.pending.is_none())
    }) else {
        return false;
    };
    // A file selection may also advertise an image thumbnail. Do not turn
    // copied files into chat images. The Finder names its files as text, so a
    // picture without text is one, also beside the file a screenshot tool adds.
    // Linux rejects text/uri-list at discovery.
    #[cfg(all(windows, not(test)))]
    if clipboard_win::raw::is_format_avail(clipboard_win::formats::CF_HDROP) {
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

/// Files go before text that only names them, as in Orca. Any other text is the user's.
fn capture_files(ctx: &Context, text: &str) -> bool {
    let input = focused(ctx);
    let Some((target, takes)) = state(ctx, |s| {
        s.target
            .filter(|(t, _)| Some(t.input) == input && s.pending.is_none())
    }) else {
        return false;
    };
    let copied = copied(ctx, text);
    let taken = !copied.is_empty()
        && (text.is_empty() || files::only_names(text, &copied))
        && takes(&copied);
    if taken {
        state(ctx, |s| s.files = Some((target, copied)));
    }
    taken
}

/// Keeps files for the tree of files, which has a paste of its own.
pub(crate) fn keep_files(ctx: &Context, input: Id, files: Vec<PathBuf>) {
    state(ctx, |s| {
        s.files = Some((Target { input, draft: None }, files))
    });
}

/// Whether a paste without text is among the input. A clipboard that holds a picture and no
/// text arrives as one, and so do copied files.
fn marked(ctx: &Context) -> bool {
    let empty = |event: &Event| matches!(event, Event::Paste(text) if text.is_empty());
    ctx.input(|i| i.events.iter().any(empty))
}

/// The files that a paste into `input` stands for in this frame.
pub(crate) fn pasted_files(ctx: &Context, input: Id, draft: Option<Id>) -> Option<Vec<PathBuf>> {
    // A held key keeps files as well, but only its first press is a paste.
    if draft.is_some() && !marked(ctx) {
        return None;
    }
    let focused = focused(ctx);
    state(ctx, |s| {
        let target = Target { input, draft };
        let live = |(owner, _): &mut (Target, _)| *owner == target && focused == Some(input);
        s.files.take_if(live).map(|(_, files)| files)
    })
}

pub(in crate::terminal) fn arm(ctx: &Context, input: Id) {
    let target = Target { input, draft: None };
    state(ctx, |s| s.next = Some((target, |_| true)));
}

/// `input` has the keyboard, or gets what is typed while nothing has it.
pub(crate) fn arm_chat(ctx: &Context, input: Id, draft: Id, takes: Takes) {
    let idle = ctx.memory(|m| m.focused().is_none());
    let draft = Some(draft);
    state(ctx, |s| {
        s.idle = idle.then_some(input);
        s.next = Some((Target { input, draft }, takes));
    });
}

pub(crate) fn finish_paste_frame(ctx: &Context) {
    let focused = focused(ctx);
    state(ctx, |s| {
        s.target = s.next.take().filter(|(t, _)| Some(t.input) == focused);
        s.pending = None;
        s.beside = None;
        s.html = s.html_next.take();
        s.files = None;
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

pub(crate) enum Pasted {
    Picture(Reader),
    Files(Vec<PathBuf>),
}

/// The picture, or the files it `takes`, that a paste into the focused `field` stands for. The
/// field takes one from the next frame on, so it has to be asked in each.
pub(crate) fn pasted(ui: &Ui, field: Id, draft: Id, takes: Takes) -> Option<Pasted> {
    if !ui.memory(|m| m.has_focus(field)) {
        return None;
    }
    arm_chat(ui.ctx(), field, draft, takes);
    if !marked(ui.ctx()) {
        return None;
    }
    if let Some(files) = pasted_files(ui.ctx(), field, Some(draft)) {
        return Some(Pasted::Files(files));
    }
    Some(Pasted::Picture(
        match chat_request(ui.ctx(), field, draft)?() {
            Ok(Some(read)) => read,
            Ok(None) => Box::new(|| {
                Err(io::Error::other(
                    "The clipboard changed. Paste the image again.",
                ))
            }),
            Err(error) => Box::new(move || Err(error)),
        },
    ))
}

pub(super) fn claim(ctx: &Context, input: Id) -> io::Result<Option<Reader>> {
    request(ctx, Target { input, draft: None }).map_or(Ok(None), |read| read())
}

/// Whether `input` is a message, a comment or a note that takes a pasted image.
pub(crate) fn takes_images(ctx: &Context, input: Id) -> bool {
    message(ctx).is_some_and(|target| target.input == input)
}

/// eframe's RequestPaste handles text alone. Give an armed editor an image
/// marker only if the explicit menu command actually holds an image.
pub(crate) fn menu_image(ctx: &Context) -> bool {
    if message(ctx).is_none() {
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

/// Pastes the text for a menu. eframe brings the words alone, a frame later.
pub(crate) fn menu_text(ctx: &Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    if let Some(target) = message(ctx)
        && let Some(html) = page(ctx)
    {
        state(ctx, |s| s.html_next = Some((target, html)));
    }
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

    fn fake(ctx: &Context, text: &str) -> bool {
        text.is_empty()
            && capture(ctx, || {
                Ok(Some(Box::new(|| {
                    Ok(Some(encoded(
                        include_bytes!("../../../assets/ruca.png").to_vec(),
                    )))
                })))
            })
    }

    #[test]
    fn a_page_in_utf_16_is_read_too() {
        let wide = "\u{feff}<a href>문서</a>".encode_utf16();
        let wide: Vec<u8> = wide.flat_map(u16::to_le_bytes).collect();
        assert_eq!(decoded(&wide), "<a href>문서</a>");
        assert_eq!(decoded("문서".as_bytes()), "문서");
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
    fn copied_files_replace_their_names_once_and_only_where_they_are_taken() {
        let input = Id::new("field");
        let file = vec![PathBuf::from("/w/a.txt")];
        let ctx = Context::default();
        install_image_paste(&ctx);
        copy_files(&ctx, &file);
        let press = |repeat| clipboard::paste_event(&ctx, Some("a.txt".into()), repeat);
        let text = Some(Event::Paste("a.txt".into()));
        let marker = Some(Event::Paste(String::new()));
        let taken = || pasted_files(&ctx, input, None);
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.memory_mut(|m| m.request_focus(input));
            finish_paste_frame(ctx);
            // A field that takes no files, or not these.
            assert_eq!(press(false), text);
            arm_chat(ctx, input, input, |_| false);
            finish_paste_frame(ctx);
            assert_eq!(press(false), text);
            arm(ctx, input);
            finish_paste_frame(ctx);
            // Two keys in one frame paste once, and a held one no more, not even the names.
            assert_eq!(press(false), marker);
            assert_eq!(press(false), marker);
            assert_eq!(press(true), None);
            assert_eq!(pasted_files(ctx, Id::new("other"), None), None);
            assert_eq!(pasted_files(ctx, input, Some(input)), None);
            assert_eq!(taken(), Some(file.clone()));
            assert_eq!(taken(), None);
            // What no field took is gone in the next frame.
            arm(ctx, input);
            finish_paste_frame(ctx);
            assert_eq!(press(false), marker);
            finish_paste_frame(ctx);
            assert_eq!(taken(), None);
        });
        // A dialog over the field has the keys.
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::Modal::new(Id::new("dialog")).show(ctx, |ui| ui.label("Sure?"));
                ctx.memory_mut(|m| m.request_focus(input));
                arm(ctx, input);
                finish_paste_frame(ctx);
            });
        }
        assert_eq!(press(false), text);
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
