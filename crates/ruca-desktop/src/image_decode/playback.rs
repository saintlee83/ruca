//! A preview owns one texture and at most one decoded frame waiting for
//! display. Dropping the receiver releases the decoder, even mid-loop.
use super::{decode, dimensions, limits};
use crate::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    metadata::LoopCount,
};
use std::{
    io::{self, Cursor},
    sync::{Arc, mpsc},
    time::Duration,
};

struct Frame {
    pixels: Arc<ColorImage>,
    delay: Option<Duration>,
    bytes: usize,
}

pub(crate) struct Playback {
    frames: mpsc::Receiver<io::Result<Frame>>,
    advance: Option<mpsc::SyncSender<()>>,
    due: Option<f64>,
    poster_only: bool,
    pub image: Option<Arc<ColorImage>>,
    pub texture: Option<TextureHandle>,
    pub error: Option<String>,
    pub bytes: usize,
    pub seen: u64,
}

impl Playback {
    pub fn start<T: AsRef<[u8]>>(
        vector: bool,
        read: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> Self {
        Self::limited(vector, read, None)
    }

    pub(super) fn paused(&self) -> bool {
        self.poster_only && self.advance.is_none() && self.image.is_some() && self.error.is_none()
    }

    pub(super) fn limited<T: AsRef<[u8]>>(
        vector: bool,
        read: impl FnOnce() -> io::Result<T> + Send + 'static,
        slot: Option<super::embedded::Slot>,
    ) -> Self {
        let poster_only = slot.as_ref().is_some_and(|slot| slot.poster_only);
        let (send, frames) = mpsc::sync_channel(1);
        let (advance, presented) = mpsc::sync_channel(1);
        let task = std::thread::Builder::new()
            .name("image-preview".into())
            .spawn(move || {
                let _slot = slot;
                let result = read().and_then(|data| {
                    stream(data.as_ref(), vector, |frame| {
                        // Wait for presentation before asking the codec for another
                        // full canvas. No Context or texture cache is held here.
                        send.send(Ok(frame)).is_ok() && presented.recv().is_ok()
                    })
                });
                if let Err(error) = result {
                    let _ = send.send(Err(error));
                }
            });
        let error = task.err().map(|e| e.to_string());
        Self {
            frames,
            poster_only,
            advance: Some(advance),
            due: error.is_none().then_some(0.0),
            image: None,
            texture: None,
            error,
            bytes: 0,
            seen: 0,
        }
    }

    pub fn update(&mut self, ctx: &egui::Context, options: TextureOptions) {
        self.seen = ctx.cumulative_pass_nr();
        let Some(due) = self.due else { return };
        let now = ctx.input(|i| i.time);
        if now < due {
            ctx.request_repaint_after(Duration::from_secs_f64(due - now));
            return;
        }
        self.due = None;
        match self.frames.try_recv() {
            Ok(Ok(frame)) => {
                if frame
                    .pixels
                    .size
                    .iter()
                    .any(|n| *n > ctx.input(|i| i.max_texture_side))
                {
                    self.advance = None;
                    self.error = Some("Image exceeds this display's texture size limit.".into());
                    return;
                }
                self.bytes = frame.bytes;
                if let Some(texture) = &mut self.texture {
                    texture.set(frame.pixels.clone(), options);
                } else {
                    self.texture =
                        Some(ctx.load_texture("Image preview", frame.pixels.clone(), options));
                }
                self.image = Some(frame.pixels);
                if let Some(delay) = frame.delay.filter(|_| !self.poster_only) {
                    self.due = Some(now + delay.as_secs_f64());
                    ctx.request_repaint_after(delay);
                    if let Some(sender) = &self.advance {
                        let _ = sender.try_send(());
                    }
                } else {
                    // Static images and posters need no further frames.
                    self.poster_only &= frame.delay.is_some();
                    self.advance = None;
                }
            }
            Ok(Err(error)) => self.error = Some(error.to_string()),
            Err(mpsc::TryRecvError::Empty) => {
                self.due = Some(now);
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            Err(mpsc::TryRecvError::Disconnected) if self.image.is_none() => {
                self.error = Some("The image could not be decoded.".into());
            }
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }
}

fn pixels(image: DynamicImage) -> ColorImage {
    let rgba = image.into_rgba8();
    ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba)
}

fn svg(data: &[u8]) -> io::Result<ColorImage> {
    use resvg::{tiny_skia, usvg};
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let source = std::str::from_utf8(data).map_err(io::Error::other)?;
    let tree = usvg::Tree::from_str(source, &options).map_err(io::Error::other)?;
    let size = tree.size().to_int_size();
    let (w, h) = (size.width(), size.height());
    dimensions((w, h))?;
    let mut surface =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| io::Error::other("Invalid SVG viewport."))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut surface.as_mut(),
    );
    Ok(ColorImage::from_rgba_premultiplied(
        [w as usize, h as usize],
        surface.data(),
    ))
}

fn stream(data: &[u8], vector: bool, mut emit: impl FnMut(Frame) -> bool) -> io::Result<()> {
    let bytes = data.len();
    let format = image::guess_format(data).ok();
    match format {
        Some(ImageFormat::Gif) => {
            return animate(bytes, || GifDecoder::new(Cursor::new(data)), emit);
        }
        Some(ImageFormat::WebP) => {
            validate_webp(data)?;
            let create = || WebPDecoder::new(Cursor::new(data));
            if create().map_err(io::Error::other)?.has_animation() {
                return animate(bytes, create, emit);
            }
        }
        _ => {}
    }
    let pixels = if format.is_none() && vector {
        svg(data)?
    } else {
        pixels(decode(data)?)
    };
    emit(Frame {
        pixels: Arc::new(pixels),
        delay: None,
        bytes,
    });
    Ok(())
}

// A tiny frame patch can still require compositing and uploading the
// whole canvas. Limit each playback to 32 Mi pixels/s (128 MiB/s RGBA).
const PIXELS_PER_SECOND: u64 = 32 * 1024 * 1024;

fn frame_delay(requested: Duration, pixels: usize) -> Duration {
    let delay = if requested < Duration::from_millis(11) {
        Duration::from_millis(100)
    } else {
        requested
    };
    let nanos = (pixels as u64)
        .saturating_mul(1_000_000_000)
        .div_ceil(PIXELS_PER_SECOND);
    delay.max(Duration::from_nanos(nanos))
}

fn animate<'a, D: AnimationDecoder<'a> + ImageDecoder>(
    bytes: usize,
    open: impl Fn() -> image::ImageResult<D>,
    mut emit: impl FnMut(Frame) -> bool,
) -> io::Result<()> {
    let mut played = 0u64;
    loop {
        let mut decoder = open().map_err(io::Error::other)?;
        dimensions(decoder.dimensions())?;
        decoder.set_limits(limits()).map_err(io::Error::other)?;
        let orientation = decoder.orientation().ok();
        let loops = decoder.loop_count();
        let mut count = 0;
        for frame in decoder.into_frames() {
            let frame = frame.map_err(io::Error::other)?;
            let delay: Duration = frame.delay().into();
            let mut image = DynamicImage::ImageRgba8(frame.into_buffer());
            if let Some(orientation) = orientation {
                image.apply_orientation(orientation);
            }
            let canvas = pixels(image);
            let delay = frame_delay(delay, canvas.pixels.len());
            count += 1;
            if !emit(Frame {
                pixels: Arc::new(canvas),
                delay: Some(delay),
                bytes,
            }) {
                return Ok(());
            }
        }
        if count == 0 {
            return Err(io::Error::other("The image contains no frames."));
        }
        played += 1;
        if count == 1 || matches!(loops, LoopCount::Finite(n) if played >= u64::from(n.get())) {
            return Ok(());
        }
    }
}

// WebP's EXIF reader can allocate the declared chunk size before reading it.
// Reject truncated containers and oversized embedded frames before decoding.
pub(super) fn validate_webp(data: &[u8]) -> io::Result<()> {
    fn invalid() -> io::Error {
        io::Error::other("Invalid WebP chunk size.")
    }
    fn number(bytes: &[u8]) -> io::Result<usize> {
        let raw = bytes.get(..4).ok_or_else(invalid)?;
        Ok(u32::from_le_bytes(raw.try_into().unwrap()) as usize)
    }
    fn chunks(mut data: &[u8], nested: bool) -> io::Result<()> {
        while !data.is_empty() {
            let (head, rest) = data.split_at_checked(8).ok_or_else(invalid)?;
            let n = number(&head[4..])?;
            let (payload, rest) = rest.split_at_checked(n).ok_or_else(invalid)?;
            match &head[..4] {
                b"ANMF" if nested => return Err(invalid()),
                b"ANMF" => {
                    let (frame, inner) = payload.split_at_checked(16).ok_or_else(invalid)?;
                    let width = (number(&frame[6..])? & 0xff_ffff) + 1;
                    let height = (number(&frame[9..])? & 0xff_ffff) + 1;
                    dimensions((width as u32, height as u32))?;
                    chunks(inner, true)?;
                }
                // Validate the coded image, not only the advertised canvas.
                b"VP8 " | b"VP8L" => {
                    let lossless = &head[..4] == b"VP8L";
                    let start = if lossless { 1 } else { 6 };
                    let raw = number(payload.get(start..).ok_or_else(invalid)?)? as u32;
                    let (shift, plus) = if lossless { (14, 1) } else { (16, 0) };
                    dimensions(((raw & 0x3fff) + plus, ((raw >> shift) & 0x3fff) + plus))?;
                }
                _ => {}
            }
            data = rest.get(n % 2..).ok_or_else(invalid)?;
        }
        Ok(())
    }
    let riff = number(data.get(4..).ok_or_else(invalid)?)?;
    let end = 8usize.checked_add(riff).ok_or_else(invalid)?;
    // Decode the same byte range we checked. The decoder receives the
    // entire buffer and can scan chunks after the declared RIFF end.
    if end != data.len() {
        return Err(invalid());
    }
    chunks(data.get(12..).ok_or_else(invalid)?, false)
}

#[cfg(test)]
mod picture_tests;
