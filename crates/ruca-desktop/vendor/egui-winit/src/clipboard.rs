use raw_window_handle::RawDisplayHandle;

/// The keyboard source of Copy/Cut is useful to a terminal. Keep its details
/// outside egui's normal event stream so editors still receive just Copy/Cut.
#[derive(Clone, Default)]
struct ClipboardKeys {
    frame: u64,
    target: Option<egui::Id>,
    presses: std::collections::VecDeque<egui::Event>,
}

fn key_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("clipboard-key-source", ctx.viewport_id()))
}

/// Opt a focused input into receiving keyboard details for the next frame.
pub fn retain_copy_cut_keys(ctx: &egui::Context, target: egui::Id) {
    let id = key_id(ctx);
    let frame = ctx.cumulative_frame_nr() + 1;
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            ClipboardKeys {
                frame,
                target: Some(target),
                ..Default::default()
            },
        );
    });
}

/// Capture the original press before transforming it into a clipboard command.
/// Only the live, focused recipient of the preceding frame can claim it.
pub fn copy_cut_event(
    ctx: &egui::Context,
    key: egui::Key,
    physical_key: Option<egui::Key>,
    modifiers: egui::Modifiers,
    repeat: bool,
) -> Option<egui::Event> {
    let action = if super::is_cut_command(modifiers, key) {
        egui::Event::Cut
    } else if super::is_copy_command(modifiers, key) {
        egui::Event::Copy
    } else {
        return None;
    };
    let id = key_id(ctx);
    let frame = ctx.cumulative_frame_nr();
    let focus = ctx.memory(|m| m.focused().filter(|_| m.top_modal_layer().is_none()));
    if focus.is_some() && ctx.input(|i| i.focused) && !egui::Popup::is_any_open(ctx) {
        ctx.data_mut(|d| {
            let keys = d.get_temp_mut_or_default::<ClipboardKeys>(id);
            if keys.frame == frame && keys.target == focus {
                keys.presses.push_back(egui::Event::Key {
                    key,
                    physical_key,
                    modifiers,
                    pressed: true,
                    repeat,
                });
            }
        });
    }
    Some(action)
}

/// Consume one source in clipboard-event order, including for a selection copy.
pub fn take_copy_cut_key(ctx: &egui::Context, target: egui::Id) -> Option<egui::Event> {
    let id = key_id(ctx);
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let keys = d.get_temp_mut_or_default::<ClipboardKeys>(id);
        if keys.frame == frame && keys.target == Some(target) {
            keys.presses.pop_front()
        } else {
            None
        }
    })
}

/// Keep only the backend identity, never a native display pointer. Both
/// DISPLAY and WAYLAND_DISPLAY can be set in the same session.
pub(crate) fn remember_display(
    ctx: &egui::Context,
    viewport: egui::ViewportId,
    display: Option<RawDisplayHandle>,
) {
    let id = egui::Id::new(("wayland-clipboard", viewport));
    let wayland = matches!(display, Some(RawDisplayHandle::Wayland(_)));
    ctx.data_mut(|data| data.insert_temp(id, wayland));
}

#[doc(hidden)]
pub fn uses_wayland(ctx: &egui::Context) -> bool {
    let id = egui::Id::new(("wayland-clipboard", ctx.viewport_id()));
    ctx.data(|data| data.get_temp(id)).unwrap_or_default()
}

/// An explicit in-window file copy can leave pre-existing Wayland text in
/// place. Compare with that text on paste without storing clipboard contents.
#[derive(Default)]
pub struct TextFingerprint {
    key: std::collections::hash_map::RandomState,
    value: std::sync::OnceLock<u64>,
}

fn fingerprint_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("clipboard-text-fingerprint", ctx.viewport_id()))
}

impl TextFingerprint {
    /// Schedule a single read at the end of this platform frame. Replacing
    /// or dropping the request cancels it before any native clipboard access.
    pub fn request(ctx: &egui::Context) -> std::sync::Arc<Self> {
        let stamp = std::sync::Arc::new(Self::default());
        let id = fingerprint_id(ctx);
        ctx.data_mut(|d| d.insert_temp(id, std::sync::Arc::downgrade(&stamp)));
        stamp
    }

    fn hash(&self, text: &str) -> u64 {
        use std::hash::{BuildHasher as _, Hasher as _};
        let mut hasher = self.key.build_hasher();
        // Normalize CRLF exactly as paste_event does, without another copy.
        for line in text.split_inclusive('\n') {
            if let Some(body) = line.strip_suffix('\n') {
                hasher.write(body.strip_suffix('\r').unwrap_or(body).as_bytes());
                hasher.write_u8(b'\n');
            } else {
                hasher.write(line.as_bytes());
            }
        }
        hasher.finish()
    }

    pub fn matches(&self, text: &str) -> bool {
        self.value
            .get()
            .is_some_and(|value| *value == self.hash(text))
    }
}

#[doc(hidden)]
pub fn capture_requested_text(ctx: &egui::Context, read: impl FnOnce() -> Option<String>) {
    let id = fingerprint_id(ctx);
    let request = ctx.data_mut(|d| d.remove_temp::<std::sync::Weak<TextFingerprint>>(id));
    if let Some(stamp) = request.and_then(|weak| weak.upgrade()) {
        let _ = stamp
            .value
            .set(stamp.hash(read().as_deref().unwrap_or_default()));
    }
}

type NonTextPaste = fn(&egui::Context, &str) -> bool;

/// Opt in to an ordered non-text paste event. The handler gets the text on
/// the clipboard, empty if there is none, and returns true only when a
/// focused widget takes what the text stands for, or a paste without text.
pub fn on_non_text_paste(ctx: &egui::Context, handler: NonTextPaste) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("non-text-paste"), handler));
}

/// Text is pasted unless the handler takes the paste. A single empty Paste
/// marks the exact place of an accepted request in the input stream.
pub fn paste_event(
    ctx: &egui::Context,
    contents: Option<String>,
    repeat: bool,
) -> Option<egui::Event> {
    let text = contents.unwrap_or_default().replace("\r\n", "\n");
    if text.is_empty() && repeat {
        return None;
    }
    let handle = ctx.data(|data| data.get_temp::<NonTextPaste>(egui::Id::new("non-text-paste")));
    if handle.is_some_and(|handle| handle(ctx, &text)) {
        return (!repeat).then(|| egui::Event::Paste(String::new()));
    }
    (!text.is_empty()).then_some(egui::Event::Paste(text))
}

/// Handles interfacing with the OS clipboard.
///
/// If the "clipboard" feature is off, or we cannot connect to the OS clipboard,
/// then a fallback clipboard that just works within the same app is used instead.
pub struct Clipboard {
    #[cfg(all(feature = "arboard", not(target_os = "android")))]
    arboard: Option<arboard::Clipboard>,

    #[cfg(all(
        any(
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        ),
        feature = "smithay-clipboard"
    ))]
    smithay: Option<smithay_clipboard::Clipboard>,

    /// Fallback manual clipboard.
    clipboard: String,
}

impl Clipboard {
    /// Construct a new instance
    pub fn new(_raw_display_handle: Option<RawDisplayHandle>) -> Self {
        Self {
            #[cfg(all(feature = "arboard", not(target_os = "android")))]
            arboard: init_arboard(),

            #[cfg(all(
                any(
                    target_os = "linux",
                    target_os = "dragonfly",
                    target_os = "freebsd",
                    target_os = "netbsd",
                    target_os = "openbsd"
                ),
                feature = "smithay-clipboard"
            ))]
            smithay: init_smithay_clipboard(_raw_display_handle),

            clipboard: Default::default(),
        }
    }

    pub fn get(&mut self) -> Option<String> {
        #[cfg(all(
            any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd"
            ),
            feature = "smithay-clipboard"
        ))]
        if let Some(clipboard) = &mut self.smithay {
            return match clipboard.load() {
                Ok(text) => Some(text),
                Err(err) => {
                    log::error!("smithay paste error: {err}");
                    None
                }
            };
        }

        #[cfg(all(feature = "arboard", not(target_os = "android")))]
        if let Some(clipboard) = &mut self.arboard {
            return match clipboard.get_text() {
                Ok(text) => Some(text),
                Err(err) => {
                    log::error!("arboard paste error: {err}");
                    None
                }
            };
        }

        Some(self.clipboard.clone())
    }

    pub fn set_text(&mut self, text: String) {
        #[cfg(all(
            any(
                target_os = "linux",
                target_os = "dragonfly",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd"
            ),
            feature = "smithay-clipboard"
        ))]
        if let Some(clipboard) = &mut self.smithay {
            clipboard.store(text);
            return;
        }

        #[cfg(all(feature = "arboard", not(target_os = "android")))]
        if let Some(clipboard) = &mut self.arboard {
            if let Err(err) = clipboard.set_text(text) {
                log::error!("arboard copy/cut error: {err}");
            }
            return;
        }

        self.clipboard = text;
    }

    pub fn set_image(&mut self, image: &egui::ColorImage) {
        #[cfg(all(feature = "arboard", not(target_os = "android")))]
        if let Some(clipboard) = &mut self.arboard {
            if let Err(err) = clipboard.set_image(arboard::ImageData {
                width: image.width(),
                height: image.height(),
                bytes: std::borrow::Cow::Borrowed(bytemuck::cast_slice(&image.pixels)),
            }) {
                log::error!("arboard copy/cut error: {err}");
            }
            log::debug!("Copied image to clipboard");
            return;
        }

        log::error!(
            "Copying images is not supported. Enable the 'clipboard' feature of `egui-winit` to enable it."
        );
        _ = image;
    }
}

#[cfg(all(feature = "arboard", not(target_os = "android")))]
fn init_arboard() -> Option<arboard::Clipboard> {
    profiling::function_scope!();

    log::trace!("Initializing arboard clipboard…");
    match arboard::Clipboard::new() {
        Ok(clipboard) => Some(clipboard),
        Err(err) => {
            log::warn!("Failed to initialize arboard clipboard: {err}");
            None
        }
    }
}

#[cfg(all(
    any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ),
    feature = "smithay-clipboard"
))]
fn init_smithay_clipboard(
    raw_display_handle: Option<RawDisplayHandle>,
) -> Option<smithay_clipboard::Clipboard> {
    #![allow(clippy::undocumented_unsafe_blocks)]

    profiling::function_scope!();

    if let Some(RawDisplayHandle::Wayland(display)) = raw_display_handle {
        log::trace!("Initializing smithay clipboard…");
        #[expect(unsafe_code)]
        Some(unsafe { smithay_clipboard::Clipboard::new(display.display.as_ptr()) })
    } else {
        #[cfg(feature = "wayland")]
        log::debug!("Cannot init smithay clipboard without a Wayland display handle");
        #[cfg(not(feature = "wayland"))]
        log::debug!(
            "Cannot init smithay clipboard: the 'wayland' feature of 'egui-winit' is not enabled"
        );
        None
    }
}
