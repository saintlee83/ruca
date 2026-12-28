//! Clipboard paste of pictures and of copied files. The ordered route is shared
//! by terminals and native chat. Only terminals need temporary files and PTY writes.
mod files;
#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod route;
#[cfg(test)]
mod tests;
#[cfg(any(windows, test))]
mod windows;
use super::{Chip, Terminal, paste, safe_word};
use crate::job::Job;
use eframe::egui::{self, Context, TextureHandle};
use image::{ImageEncoder, ImageFormat};
pub(super) use route::arm;
pub(crate) use route::{Claim, Pasted, TELLS_FILES, copied, keep_files, pasted_files};
pub(crate) use route::{arm_chat, beside_request, chat_request, menu_image, pasted, takes_images};
#[cfg(test)]
pub(crate) use route::{copy_files, inject, inject_beside, inject_html};
pub(crate) use route::{finish_paste_frame, install_image_paste};
pub(crate) use route::{html_request, keep_html, menu_text};
use std::{
    io,
    path::{Path, PathBuf},
};
use tempfile::TempPath;

pub(crate) type Reader = Box<dyn FnOnce() -> io::Result<Vec<u8>> + Send>;

pub(crate) const MAX_BYTES: usize = 64 << 20;
/// The HTML beside a longer text is not read.
const MAX_HTML: usize = 1 << 20;
const MAX_FILES: usize = 128;
const MAX_STORAGE: u64 = 256 << 20;

/// Whether HTML or RTF has a picture of its own. If not, a picture that was copied with it shows
/// only its words once more, as spreadsheets add it.
fn has_picture(rich: &[u8]) -> bool {
    let marks: [&[u8]; 3] = [b"<img", b"v:imagedata", br"\pict"];
    marks.iter().any(|mark| {
        let mut parts = rich.windows(mark.len());
        parts.any(|part| part.eq_ignore_ascii_case(mark))
    })
}

/// What to say where [`Terminal::paste_notes`] refuses.
const NOTES_REFUSED: &str = "No agent takes the notes in that terminal, and a shell would run them. Start an agent in it, or use Send to Chat.";

struct Prepared {
    file: TempPath,
    size: u64,
    preview: TextureHandle,
}

fn prepare(ctx: &Context, data: &[u8], dir: &Path) -> io::Result<Prepared> {
    let format = image::guess_format(data).ok();
    let supported = matches!(
        format,
        Some(ImageFormat::Png | ImageFormat::Tiff | ImageFormat::Jpeg)
    ) || (cfg!(any(windows, target_os = "linux", test))
        && format == Some(ImageFormat::Bmp));
    if data.len() > MAX_BYTES || !supported {
        return Err(io::Error::other(
            "Unsupported or oversized clipboard image.",
        ));
    }
    let image = crate::image_decode::decode(data)?;
    let mut file = tempfile::Builder::new()
        .prefix("ruca-paste-")
        .suffix(".png")
        .tempfile_in(dir)?;
    let thumb = image.thumbnail(320, 240).into_rgba8();
    let pixels = image.into_rgba8();
    image::codecs::png::PngEncoder::new(file.as_file_mut())
        .write_image(
            &pixels,
            pixels.width(),
            pixels.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(io::Error::other)?;
    drop(pixels);
    let size = file.as_file().metadata()?.len();
    let preview = ctx.load_texture(
        "Pasted image",
        egui::ColorImage::from_rgba_unmultiplied(
            [thumb.width() as usize, thumb.height() as usize],
            &thumb,
        ),
        egui::TextureOptions::LINEAR,
    );
    Ok(Prepared {
        file: file.into_temp_path(),
        size,
        preview,
    })
}

struct Pending {
    save: Job<Prepared>,
    bracketed: bool,
    following: Vec<u8>,
}

/// A TUI may read a pasted path at submission, long after the preview was
/// dismissed. Retain private files until the pane closes, with a hard limit.
#[derive(Default)]
pub(super) struct Images {
    files: Vec<TempPath>,
    size: u64,
    pending: Option<Pending>,
    /// The pictures of page notes, which the notes hold too.
    notes: Vec<std::sync::Arc<TempPath>>,
}

impl Images {
    pub(super) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    fn start(&mut self, ctx: &Context, read: Reader, bracketed: bool) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::other(
                "Wait for the previous image to finish pasting.",
            ));
        }
        let full = self.files.len() >= MAX_FILES || self.size >= MAX_STORAGE;
        let repaint = ctx.clone();
        self.pending = Some(Pending {
            save: Job::start(ctx, move || {
                // A refused paste must also catch Enter in this input batch.
                if full {
                    return Err(io::Error::other(
                        "This pane reached its temporary image limit.",
                    ));
                }
                prepare(&repaint, &read()?, &std::env::temp_dir())
            }),
            bracketed,
            following: Vec::new(),
        });
        Ok(())
    }

    /// Keep subsequent keystrokes, including Enter, behind the path. Submit
    /// them as one PTY write only after the image is available.
    pub(super) fn defer(&mut self, input: &[u8]) -> Option<io::Result<()>> {
        let pending = self.pending.as_mut()?;
        if pending.following.len().saturating_add(input.len()) > 1 << 20 {
            self.pending = None;
            return Some(Err(io::Error::other(
                "Image paste and following input exceed 1 MiB.",
            )));
        }
        pending.following.extend_from_slice(input);
        Some(Ok(()))
    }

    fn poll(&mut self, send: impl FnOnce(&[u8]) -> io::Result<()>) -> Option<io::Result<Chip>> {
        let ready = self.pending.as_ref()?.save.poll()?;
        let pending = self.pending.take()?;
        Some(ready.and_then(|image| {
            if self.size.saturating_add(image.size) > MAX_STORAGE {
                return Err(io::Error::other(
                    "This pane reached its temporary image limit.",
                ));
            }
            let word = safe_word(&image.file)
                .ok_or_else(|| io::Error::other("Cannot quote the temporary image path."))?;
            let mut input = paste(&word, pending.bracketed);
            input.push(b' ');
            input.extend_from_slice(&pending.following);
            send(&input)?;
            let chip = Chip {
                path: image.file.to_path_buf(),
                preview: Some(image.preview),
            };
            self.size += image.size;
            self.files.push(image.file);
            Ok(chip)
        }))
    }
}

impl Terminal {
    /// The copied files a paste into this pane stands for in this frame.
    pub(super) fn keyboard_files(&self, ctx: &Context) -> Option<Vec<PathBuf>> {
        route::pasted_files(ctx, self.input_id(), None)
    }

    pub(super) fn keyboard_image(&mut self, ctx: &Context) {
        if self.preedit.is_empty() {
            let input = self.input_id();
            self.image_paste(ctx, || route::claim(ctx, input));
        }
    }

    pub(super) fn explicit_image(&mut self, ctx: &Context) -> bool {
        self.preedit.is_empty() && self.image_paste(ctx, || route::explicit(ctx))
    }

    fn image_paste(
        &mut self,
        ctx: &Context,
        read: impl FnOnce() -> io::Result<Option<Reader>>,
    ) -> bool {
        let transfer: Reader = match read() {
            Ok(None) => return false,
            Ok(Some(transfer)) => transfer,
            // Keep subsequent Enter behind the failed read as well.
            Err(err) => Box::new(move || Err(err)),
        };
        let bracketed = self.session.with_screen(|s| s.bracketed_paste());
        if let Err(err) = self
            .pasted
            .get_or_insert_with(Default::default)
            .start(ctx, transfer, bracketed)
        {
            self.error = Some(format!("Image paste failed. {err}"));
        }
        true
    }

    /// Pastes notes for an agent that name `files`, which stay until the pane closes. Refused, with
    /// what to tell the user, where the program takes a pasted line as entered, and where only the
    /// pane's shell is left: the words would run.
    pub(crate) fn paste_notes(
        &mut self,
        text: &str,
        files: Vec<std::sync::Arc<TempPath>>,
    ) -> Result<(), String> {
        self.arrive(true);
        // An agent that was killed can leave this on in a shell that does not know of it.
        if !self.session.with_screen(|s| s.bracketed_paste()) || self.only_shell_left() {
            return Err(NOTES_REFUSED.into());
        }
        self.send_input(&paste(text, true))
            .map_err(|err| format!("The notes were not pasted, and are still here. {err}"))?;
        if !files.is_empty() {
            let images = self.pasted.get_or_insert_with(Default::default);
            images.notes.extend(files);
        }
        Ok(())
    }

    pub(super) fn finish_image(&mut self) {
        for job in std::mem::take(&mut self.previews) {
            let Some(read) = job.poll() else {
                self.previews.push(job);
                continue;
            };
            for path in read.unwrap_or_default() {
                self.remember_image(Chip {
                    path,
                    preview: None,
                });
            }
        }
        let Some(images) = &mut self.pasted else {
            return;
        };
        match images.poll(|input| self.session.send(input)) {
            Some(Ok(chip)) => {
                self.remember_image(chip);
                self.selection = None;
                self.drag = None;
                self.feel.sent = true;
                self.error = None;
            }
            Some(Err(err)) => self.error = Some(format!("Image paste failed. {err}")),
            None => {}
        }
    }
}

#[cfg(any(windows, test))]
fn unchanged<V: Copy + Eq, T>(
    expected: V,
    version: impl Fn() -> Option<V>,
    read: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let changed = || io::Error::other("Clipboard changed during paste. Try again.");
    if version() != Some(expected) {
        return Err(changed());
    }
    let data = read()?;
    if version() != Some(expected) {
        return Err(changed());
    }
    Ok(data)
}
