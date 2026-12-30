//! Decode a bounded snapshot once per pick. The image sent is the same
//! snapshot the user reviewed, even if the file at that path is replaced.

use super::mark::Note;
use crate::image_decode::decode;
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::{DynamicImage, ImageFormat};
use ruca_sessions::{
    Uuid,
    chat::{Chats, attachments::WRITE_CHUNK, files, queued::Queued},
};
use std::{
    fs,
    io::{self, Cursor, Read},
    path::Path,
    sync::Arc,
};

pub(in crate::chat) const BYTES: u64 = 8 * 1024 * 1024;
const EDGE: u32 = 2000;
const MARKED_BYTES: usize = 5 * 1024 * 1024 / 4 * 3;

#[derive(Clone)]
pub(in crate::chat) struct File {
    pub name: String,
    pub bytes: Arc<[u8]>,
    /// Highest existing number baked into this copy's source message.
    pub existing: usize,
}

pub(super) fn name(input: &str, extension: &str) -> String {
    let base = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let (base, _) = super::super::hidden::strip(base, None, None);
    let mut base: String = base
        .chars()
        .map(|c| {
            if c.is_control() || c == '/' || c == '\\' {
                ' '
            } else {
                c
            }
        })
        .collect();
    while base.len() + extension.len() > 255 {
        base.pop();
    }
    let base = base.trim();
    format!(
        "{}{extension}",
        if base.is_empty() { "image" } else { base }
    )
}

fn marked_name(filename: &str) -> String {
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if let Some((base, suffix)) = stem.rsplit_once("-notes") {
        let previous = if suffix.is_empty() {
            Some(1)
        } else {
            suffix.strip_prefix('-').and_then(|s| s.parse::<u32>().ok())
        };
        if let Some(n) = previous.and_then(|n| n.checked_add(1)) {
            return name(&format!("{base}.png"), &format!("-notes-{n}.png"));
        }
    }
    name(filename, "-notes.png")
}

/// A marked copy already carries its numbers. Ignore ordinary numbered
/// lists in the message and never let an arbitrary pasted number overflow.
pub(super) fn last_note(prompt: &str) -> usize {
    let mut n = 0;
    let mut inside = false;
    for line in prompt.lines() {
        if inside
            && let Some((index, _)) = line.split_once(". ")
            && let Ok(index) = index.parse::<u16>()
        {
            n = n.max(usize::from(index));
        } else {
            inside = heads_notes(line);
        }
    }
    n
}

fn heads_notes(line: &str) -> bool {
    line.starts_with("Notes on ") && line.ends_with(" (numbered marks in the attached image):")
}

/// A message without the numbered notes on its pictures, which stand at its end.
pub(in crate::chat) fn without_notes(prompt: &str) -> &str {
    let mut from = 0;
    for line in prompt.split_inclusive('\n') {
        if heads_notes(line.trim_end_matches('\n')) {
            return prompt[..from].trim_end_matches('\n');
        }
        from += line.len();
    }
    prompt
}

// The generated PNG carries only the maximum badge number. It survives
// subsequent unmodified forwards and queue text edits without copying any
// prior message or note text into the new prompt.
const MARK_COUNT: &str = "Ruca-Last-Note";

fn embedded_number(bytes: &[u8]) -> usize {
    if !matches!(image::guess_format(bytes), Ok(ImageFormat::Png)) {
        return 0;
    }
    let Ok(reader) = png::Decoder::new(Cursor::new(bytes)).read_info() else {
        return 0;
    };
    reader
        .info()
        .uncompressed_latin1_text
        .iter()
        .filter(|chunk| chunk.keyword == MARK_COUNT)
        .filter_map(|chunk| chunk.text.parse::<u32>().ok())
        .filter_map(|n| usize::try_from(n).ok())
        .filter(|&n| n <= usize::MAX / 2)
        .max()
        .unwrap_or(0)
}

/// Insert one standard tEXt chunk immediately after PNG's fixed-size IHDR,
/// so even a legacy annotated copy can keep its original compressed pixels.
fn with_number(bytes: &[u8], number: usize) -> io::Result<Vec<u8>> {
    use png::text_metadata::{EncodableTextChunk, TEXtChunk};
    const HEADER: usize = 8 + 4 + 4 + 13 + 4; // signature, length, IHDR, data, CRC
    if bytes.len() < HEADER || bytes.get(12..16) != Some(b"IHDR") {
        return Err(io::Error::other("Invalid note image header."));
    }
    let mut out = Vec::with_capacity(bytes.len() + 48);
    out.extend_from_slice(&bytes[..HEADER]);
    TEXtChunk::new(MARK_COUNT, number.to_string())
        .encode(&mut out)
        .map_err(io::Error::other)?;
    out.extend_from_slice(&bytes[HEADER..]);
    Ok(out)
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    // Looked at before it is opened: a pipe would wait for its writer without end.
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("Choose a regular image file."));
    }
    let file = fs::File::open(path)?;
    let mut data = Vec::new();
    file.take(BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > BYTES {
        return Err(io::Error::other("This image exceeds 8 MiB."));
    }
    Ok(data)
}

pub(in crate::chat) fn is_heif(data: &[u8]) -> bool {
    data.get(4..8) == Some(b"ftyp")
        && matches!(
            heifer::check_file_type(data),
            heifer::FileTypeResult::Supported | heifer::FileTypeResult::MayBe
        )
}

/// HEIF grids are scaled as the tiles arrive. A large photo never needs
/// a full-size output buffer, or a second file containing its metadata.
pub(super) fn heic(data: &[u8]) -> io::Result<DynamicImage> {
    let options = heifer::Options::new()
        .with_max_threads(1)
        .with_max_pixels(16 * 1024 * 1024)
        .with_max_memory_bytes(64 * 1024 * 1024)
        .with_fallback_to_coded_color(true);
    let preview = heifer::PreviewOptions::new(EDGE, EDGE)
        .with_max_canvas_pixels(64 * 1024 * 1024)
        .with_decode_options(options);
    let image = heifer::decode_preview_rgba8(data, &preview).map_err(|_| {
        io::Error::other("This HEIC image could not be decoded within the preview limits.")
    })?;
    let rgba = image::RgbaImage::from_raw(image.width, image.height, image.data)
        .ok_or_else(|| io::Error::other("Invalid HEIC image dimensions."))?;
    Ok(DynamicImage::ImageRgba8(rgba))
}

fn jpeg(image: DynamicImage) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&fit(image, EDGE).to_rgb8())
        .map_err(io::Error::other)?;
    Ok(out)
}

fn fit(image: DynamicImage, edge: u32) -> DynamicImage {
    if image.width().max(image.height()) > edge {
        image.thumbnail(edge, edge)
    } else {
        image
    }
}

fn texture(ctx: &Context, image: DynamicImage) -> TextureHandle {
    let pixels = image.into_rgba8();
    let size = [pixels.width() as usize, pixels.height() as usize];
    ctx.load_texture(
        "chat image",
        ColorImage::from_rgba_unmultiplied(size, &pixels),
        TextureOptions::LINEAR,
    )
}

impl File {
    pub fn pick(path: &Path) -> io::Result<Self> {
        let original = path.file_name().unwrap_or_default().to_string_lossy();
        let bytes = read(path)?;
        let (name, bytes) = match image::guess_format(&bytes) {
            Ok(ImageFormat::Png) => (name(&original, ".png"), bytes),
            Ok(ImageFormat::Jpeg) => (name(&original, ".jpg"), bytes),
            Ok(ImageFormat::Tiff) => (name(&original, ".jpg"), jpeg(decode(&bytes)?)?),
            _ if path.extension().is_some_and(|s| {
                s.eq_ignore_ascii_case("heic") || s.eq_ignore_ascii_case("heif")
            }) && is_heif(&bytes) =>
            {
                (name(&original, ".jpg"), jpeg(heic(&bytes)?)?)
            }
            _ => return Err(io::Error::other("Unsupported or invalid image.")),
        };
        if bytes.len() as u64 > BYTES {
            return Err(io::Error::other("Converted image exceeds 8 MiB."));
        }
        Ok(Self::saved(name, bytes))
    }

    /// Clipboard TIFF and packed Windows bitmaps arrive as encoded bytes.
    /// Preserve PNG/JPEG originals that already fit. Other formats are
    /// converted in memory with alpha intact, under the normal image limits.
    pub(super) fn clipboard(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() > crate::terminal::image_paste::MAX_BYTES {
            return Err(io::Error::other("The clipboard image exceeds 64 MiB."));
        }
        if is_heif(&bytes) {
            return Ok(Self::saved("Pasted image.jpg".into(), jpeg(heic(&bytes)?)?));
        }
        let format = image::guess_format(&bytes).ok();
        let name = match format {
            Some(ImageFormat::Png) => "Pasted image.png",
            Some(ImageFormat::Jpeg) => "Pasted image.jpg",
            Some(ImageFormat::Tiff | ImageFormat::Bmp) => "",
            _ => return Err(io::Error::other("Unsupported clipboard image.")),
        };
        if !name.is_empty() && bytes.len() as u64 <= BYTES {
            return Ok(Self::saved(name.into(), bytes));
        }
        let mut image = DynamicImage::ImageRgba8(decode(&bytes)?.into_rgba8());
        drop(bytes);
        for edge in [EDGE, 1500, 1125] {
            image = fit(image, edge);
            let mut encoded = Cursor::new(Vec::new());
            image
                .write_to(&mut encoded, ImageFormat::Png)
                .map_err(io::Error::other)?;
            if encoded.get_ref().len() as u64 <= BYTES {
                return Ok(Self::saved("Pasted image.png".into(), encoded.into_inner()));
            }
        }
        Err(io::Error::other("Converted image exceeds 8 MiB."))
    }

    pub fn saved(name: String, bytes: Vec<u8>) -> Self {
        Self {
            name,
            existing: embedded_number(&bytes),
            bytes: bytes.into(),
        }
    }

    pub fn inherit_legacy_number(&mut self, number: usize) {
        // Pre-metadata copies have a generated name and the original notes
        // alongside them. An unmarked sibling should keep its exact bytes.
        if self.existing == 0
            && matches!(image::guess_format(&self.bytes), Ok(ImageFormat::Png))
            && let Some((_, suffix)) = self
                .name
                .strip_suffix(".png")
                .and_then(|stem| stem.rsplit_once("-notes"))
            && (suffix.is_empty()
                || suffix
                    .strip_prefix('-')
                    .is_some_and(|n| n.parse::<u32>().is_ok()))
        {
            self.existing = number;
        }
    }

    pub fn preview(&self, ctx: &Context) -> io::Result<([u32; 2], TextureHandle)> {
        let image = decode(&self.bytes)?;
        Ok((
            [image.width(), image.height()],
            texture(ctx, fit(image, 160)),
        ))
    }

    pub fn full(&self, ctx: &Context) -> io::Result<TextureHandle> {
        Ok(texture(ctx, fit(decode(&self.bytes)?, EDGE)))
    }

    fn marked(&self, notes: &[Note], after: usize) -> io::Result<Self> {
        if notes.is_empty() {
            let mut file = self.clone();
            if self.existing > 0 && embedded_number(&self.bytes) == 0 {
                file.bytes = with_number(&self.bytes, self.existing)?.into();
            }
            return Ok(file);
        }
        let original = fit(decode(&self.bytes)?, EDGE);
        let mut edge = original.width().max(original.height());
        for _ in 0..=4 {
            let mut pixels = if edge == original.width().max(original.height()) {
                original.to_rgba8()
            } else {
                original.thumbnail(edge, edge).into_rgba8()
            };
            for (n, note) in notes.iter().enumerate() {
                note.mark.draw(&mut pixels, after + n + 1);
            }
            let mut out = Cursor::new(Vec::new());
            pixels
                .write_to(&mut out, ImageFormat::Png)
                .map_err(io::Error::other)?;
            let bytes = with_number(out.get_ref(), after + notes.len())?;
            if bytes.len() <= MARKED_BYTES {
                return Ok(Self {
                    name: marked_name(&self.name),
                    existing: after + notes.len(),
                    bytes: bytes.into(),
                });
            }
            edge = (edge * 3 / 4).max(1);
        }
        Err(io::Error::other(
            "Could not fit the marked copy within the image size limit.",
        ))
    }

    pub fn upload(&self, chats: &Chats, chat: Uuid) -> io::Result<Uuid> {
        let item = chats.attachment_to_send(chat, &self.name, self.bytes.len() as u64)?;
        let save = || -> io::Result<()> {
            for (index, chunk) in self.bytes.chunks(WRITE_CHUNK).enumerate() {
                chats.attachment_append(chat, item.id, (index * WRITE_CHUNK) as u64, chunk)?;
            }
            chats.attachment_commit(chat, item.id)?;
            Ok(())
        };
        if let Err(e) = save() {
            let _ = chats.abort_attachment(chat, item.id);
            return Err(e);
        }
        Ok(item.id)
    }
}

/// What a message says that has only pictures: no agent takes one without words, and its title
/// and notices need some too.
pub(in crate::chat) fn alone(pictures: usize) -> &'static str {
    match pictures {
        1 => "See the attached picture.",
        _ => "See the attached pictures.",
    }
}

/// Produce every copy before starting any upload. Keep the user's prompt
/// intact and use the same numbering in the preview, image and note text.
pub(in crate::chat) fn prepare(
    mut prompt: String,
    picks: Vec<(File, Vec<Note>)>,
) -> io::Result<(String, Vec<File>)> {
    let mut files = Vec::new();
    let mut after = picks
        .iter()
        .map(|(file, _)| file.existing)
        .max()
        .unwrap_or(0);
    let mut remaining = BYTES;
    for (file, notes) in picks {
        let marked = file.marked(&notes, after)?;
        remaining = remaining
            .checked_sub(marked.bytes.len() as u64)
            .ok_or_else(|| io::Error::other("Choose images totaling at most 8 MiB."))?;
        if !notes.is_empty() {
            if !prompt.is_empty() {
                prompt.push_str("\n\n");
            }
            prompt.push_str(&format!(
                "Notes on {} (numbered marks in the attached image):",
                super::super::hidden::strip(&file.name, None, None)
                    .0
                    .replace('\n', " ")
            ));
            for note in &notes {
                after += 1;
                let words = note.text.split_whitespace().collect::<Vec<_>>().join(" ");
                prompt.push_str(&format!("\n{after}. {words}"));
            }
        }
        files.push(marked);
    }
    if prompt.trim().is_empty() && !files.is_empty() {
        prompt = alone(files.len()).to_owned();
    }
    if prompt.len() > 128 * 1024 {
        return Err(io::Error::other(
            "The message and image notes exceed 128 KiB.",
        ));
    }
    Ok((prompt, files))
}

pub(in crate::chat) fn deliver(
    chats: &Chats,
    chat: Uuid,
    prompt: String,
    (mentions, copies): (&str, Vec<File>),
    picks: Vec<(File, Vec<Note>)>,
    queue: bool,
    worker: &Path,
) -> io::Result<Option<Queued>> {
    let more = (mentions, vec![], copies);
    attach(chats, chat, prompt, more, picks, |text, ids| {
        if queue {
            return chats.queue_add_with_images(chat, text, ids).map(Some);
        }
        chats.send_with_images(chat, &text, worker, ids)?;
        Ok(None)
    })
}

/// Stores the copies and pictures of a message, and leaves none if it is not `sent`. `laid`: the
/// files it has already.
pub(in crate::chat) fn attach<T>(
    chats: &Chats,
    chat: Uuid,
    prompt: String,
    (mentions, mut laid, copies): (&str, Vec<files::Attached>, Vec<File>),
    picks: Vec<(File, Vec<Note>)>,
    sent: impl FnOnce(String, &[Uuid]) -> io::Result<T>,
) -> io::Result<T> {
    let (mut text, files) = prepare(prompt, picks)?;
    // Last, where they are told from the message.
    text.push_str(mentions);
    let mut ids = Vec::new();
    let mut kept = Vec::new();
    let result = (|| {
        for file in copies {
            let id = file.upload(chats, chat)?;
            kept.push(id);
            laid.push(chats.lay_file(chat, id)?);
        }
        text.push_str(&files::notes(&laid));
        for file in files {
            ids.push(file.upload(chats, chat)?);
        }
        chats.renew_attachments(chat, &[&kept[..], &ids].concat())?;
        sent(text, &ids)
    })();
    if result.is_err() {
        // An adapter can fail after a turn has already taken custody. Never
        // delete an upload in use by the queue or any saved turn.
        for id in ids.into_iter().chain(kept) {
            let _ = chats.discard_unused_attachment(chat, id);
        }
    }
    result
}
