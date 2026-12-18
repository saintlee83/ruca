//! Image-only terminal paste on macOS. Capture the pasteboard on the main
//! thread. Decode and write the snapshot off-thread, in the owning pane.
mod macos;
#[cfg(test)]
mod tests;
use super::{Chip, Terminal, paste, shell_word};
use crate::job::Job;
use eframe::egui::{self, Context, TextureHandle};
use image::{ImageEncoder, ImageFormat};
pub(super) use macos::arm;
pub(crate) use macos::{finish_paste_frame, install_image_paste};
use std::{io, path::Path};
use tempfile::TempPath;

const MAX_BYTES: usize = 64 << 20;
const MAX_FILES: usize = 128;
const MAX_STORAGE: u64 = 256 << 20;

struct Prepared {
    file: TempPath,
    size: u64,
    preview: TextureHandle,
}

fn prepare(ctx: &Context, data: &[u8], dir: &Path) -> io::Result<Prepared> {
    if data.len() > MAX_BYTES
        || !matches!(
            image::guess_format(data),
            Ok(ImageFormat::Png | ImageFormat::Tiff | ImageFormat::Jpeg)
        )
    {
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
}

impl Images {
    pub(super) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    fn start(&mut self, ctx: &Context, data: Vec<u8>, bracketed: bool) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::other(
                "Wait for the previous image to finish pasting.",
            ));
        }
        if self.files.len() >= MAX_FILES || self.size >= MAX_STORAGE {
            return Err(io::Error::other(
                "This pane reached its temporary image limit.",
            ));
        }
        let repaint = ctx.clone();
        self.pending = Some(Pending {
            save: Job::start(ctx, move || prepare(&repaint, &data, &std::env::temp_dir())),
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
            let word = image
                .file
                .to_str()
                .filter(|name| !name.chars().any(char::is_control))
                .and_then(|_| shell_word(&image.file))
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
    pub(super) fn keyboard_image(&mut self, ctx: &Context) {
        if self.preedit.is_empty() {
            let input = self.input_id();
            self.image_paste(ctx, || macos::claim(ctx, input));
        }
    }

    pub(super) fn explicit_image(&mut self, ctx: &Context) -> bool {
        self.preedit.is_empty() && self.image_paste(ctx, || macos::read(None))
    }

    fn image_paste(
        &mut self,
        ctx: &Context,
        read: impl FnOnce() -> io::Result<Option<Vec<u8>>>,
    ) -> bool {
        let result = read().and_then(|data| {
            let Some(data) = data else { return Ok(false) };
            let bracketed = self.session.with_screen(|s| s.bracketed_paste());
            self.pasted
                .get_or_insert_with(Default::default)
                .start(ctx, data, bracketed)?;
            Ok(true)
        });
        result.unwrap_or_else(|err| {
            self.error = Some(format!("Image paste failed. {err}"));
            true
        })
    }

    pub(super) fn finish_image(&mut self) {
        let Some(images) = &mut self.pasted else {
            return;
        };
        let mut pending = false;
        let result = images.poll(|input| {
            pending = !input.ends_with(b"\r");
            self.session.send(input)
        });
        match result {
            Some(Ok(chip)) => {
                self.terminal_input(pending);
                self.remember_image(chip);
                self.selection = None;
                self.session.scroll(isize::MIN);
                self.error = None;
            }
            Some(Err(err)) => self.error = Some(format!("Image paste failed. {err}")),
            None => {}
        }
    }
}
