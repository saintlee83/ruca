//! Shared size and orientation handling for images supplied by the user.
mod embedded;
mod playback;
pub(crate) use embedded::install;
pub(crate) use playback::Playback;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::io::{self, Cursor};

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits
}

fn dimensions((w, h): (u32, u32)) -> io::Result<()> {
    if w == 0 || h == 0 || w > 8192 || h > 8192 || u64::from(w) * u64::from(h) > 16 * 1024 * 1024 {
        return Err(io::Error::other(
            "Image dimensions exceed the preview limit.",
        ));
    }
    Ok(())
}

pub(crate) fn decode(data: &[u8]) -> io::Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    if reader.format() == Some(image::ImageFormat::WebP) {
        playback::validate_webp(data)?;
    }
    reader.limits(limits());
    let mut decoder = reader.into_decoder().map_err(io::Error::other)?;
    dimensions(decoder.dimensions())?;
    if decoder.total_bytes() > 64 * 1024 * 1024 {
        return Err(io::Error::other(
            "Image dimensions exceed the preview limit.",
        ));
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(io::Error::other)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok(image)
}

#[cfg(test)]
pub(crate) mod fixtures;
