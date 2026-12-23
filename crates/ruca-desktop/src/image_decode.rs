//! Shared size and orientation handling for images supplied by the user.
mod embedded;
mod files;
mod playback;
mod vector;
pub(crate) use embedded::install;
pub(crate) use files::{Link, Revision};
pub(crate) use playback::Playback;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::io::{self, Cursor};

const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits
}

fn dimensions((w, h): (u32, u32)) -> io::Result<()> {
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS
    {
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

/// A picture for a tab from a page's icon: small, square, and with nothing it refers to.
#[cfg(target_os = "macos")]
pub(crate) fn icon(data: &[u8]) -> io::Result<crate::egui::ColorImage> {
    const SIDE: u32 = 32;
    let Ok(image) = decode(data) else {
        return vector::icon(data, SIDE);
    };
    let image = if image.width().max(image.height()) > SIDE {
        image.thumbnail(SIDE, SIDE)
    } else {
        image
    };
    let side = image.width().max(image.height());
    let mut square = image::RgbaImage::new(side, side);
    let (x, y) = ((side - image.width()) / 2, (side - image.height()) / 2);
    image::imageops::replace(&mut square, &image.to_rgba8(), x.into(), y.into());
    let size = [side as usize; 2];
    Ok(crate::egui::ColorImage::from_rgba_unmultiplied(
        size, &square,
    ))
}

#[cfg(test)]
pub(crate) mod fixtures;
