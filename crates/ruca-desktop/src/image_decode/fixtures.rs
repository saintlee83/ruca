//! Synthetic, local files. Build a real animated WebP container by wrapping
//! independently encoded lossless frames in the standard RIFF animation chunks.
use image::{
    DynamicImage, ImageEncoder, ImageFormat, Rgba, RgbaImage,
    codecs::{
        gif::{GifEncoder, Repeat},
        webp::WebPEncoder,
    },
};
use std::io::Cursor;

pub(crate) const RED: [u8; 4] = [255, 0, 0, 255];
pub(crate) const BLUE: [u8; 4] = [0, 0, 255, 255];

pub(crate) fn raster(kind: ImageFormat, w: u32, h: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let pixels = RgbaImage::from_pixel(w, h, Rgba(RED));
    DynamicImage::ImageRgba8(pixels)
        .write_to(&mut bytes, kind)
        .unwrap();
    bytes.into_inner()
}

pub(crate) fn gif() -> Vec<u8> {
    let mut data = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut data);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for color in [RED, BLUE] {
            let pixels = RgbaImage::from_pixel(2, 2, Rgba(color));
            let frame =
                image::Frame::from_parts(pixels, 0, 0, image::Delay::from_numer_denom_ms(50, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }
    data
}

fn chunk(bytes: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    bytes.extend_from_slice(kind);
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    if data.len() % 2 == 1 {
        bytes.push(0);
    }
}

pub(crate) fn webp(repeats: u16, frames: usize) -> Vec<u8> {
    let mut content = b"WEBP".to_vec();
    // Width and height are encoded as 24-bit values minus one.
    chunk(&mut content, b"VP8X", &[2, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
    let mut animation = vec![0; 4];
    animation.extend_from_slice(&repeats.to_le_bytes());
    chunk(&mut content, b"ANIM", &animation);
    let frameset = [RED, BLUE].map(|color| {
        let mut webp = Vec::new();
        WebPEncoder::new_lossless(&mut webp)
            .write_image(&color.repeat(4), 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let mut frame = vec![0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 50, 0, 0, 2];
        frame.extend_from_slice(&webp[12..]);
        frame
    });
    for i in 0..frames {
        chunk(&mut content, b"ANMF", &frameset[i % 2]);
    }
    let mut data = Vec::new();
    chunk(&mut data, b"RIFF", &content);
    data
}

pub(crate) const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="red"/></svg>"#;
