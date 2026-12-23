//! Keep the SVG's natural-size pixels for Copy as PNG and its tree for display.
//! At most one rasterization is in flight per visible viewer, even during a pinch.
use super::{MAX_PIXELS, MAX_SIDE, dimensions};
use crate::egui::{ColorImage, Context, TextureHandle, TextureOptions, Vec2};
use resvg::{tiny_skia, usvg};
use std::{
    io,
    sync::{Arc, mpsc},
    time::Duration,
};

pub(super) struct Vector {
    tree: Arc<usvg::Tree>,
    pending: Option<mpsc::Receiver<io::Result<ColorImage>>>,
}

fn render(tree: &usvg::Tree, [w, h]: [u32; 2]) -> io::Result<ColorImage> {
    dimensions((w, h))?;
    let mut surface =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| io::Error::other("Invalid SVG viewport."))?;
    let size = tree.size();
    let scale = tiny_skia::Transform::from_scale(w as f32 / size.width(), h as f32 / size.height());
    resvg::render(tree, scale, &mut surface.as_mut());
    Ok(ColorImage::from_rgba_premultiplied(
        [w as usize, h as usize],
        surface.data(),
    ))
}

// Bound both edges and the total raster area before allocating. Round down
// at the limit so a 1 px rounding error cannot put us over the pixel budget.
fn target(size: Vec2, max_side: usize) -> [u32; 2] {
    let w = f64::from(size.x.round()).max(1.);
    let h = f64::from(size.y.round()).max(1.);
    let edge = max_side.min(MAX_SIDE as usize) as f64;
    let scale = (edge / w.max(h)).min((MAX_PIXELS as f64 / (w * h)).sqrt());
    if scale < 1. {
        [(w * scale).max(1.) as u32, (h * scale).max(1.) as u32]
    } else {
        [w as u32, h as u32]
    }
}

fn tree(data: &[u8]) -> io::Result<usvg::Tree> {
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let source = std::str::from_utf8(data).map_err(io::Error::other)?;
    usvg::Tree::from_str(source, &options).map_err(io::Error::other)
}

/// The picture in the middle of a square, `side` pixels wide.
#[cfg(target_os = "macos")]
pub(super) fn icon(data: &[u8], side: u32) -> io::Result<ColorImage> {
    let tree = tree(data)?;
    let mut surface = tiny_skia::Pixmap::new(side, side)
        .ok_or_else(|| io::Error::other("Invalid SVG viewport."))?;
    let (w, h, side) = (tree.size().width(), tree.size().height(), side as f32);
    let scale = side / w.max(h);
    let (x, y) = ((side - w * scale) / 2.0, (side - h * scale) / 2.0);
    let place = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, x, y);
    resvg::render(&tree, place, &mut surface.as_mut());
    Ok(ColorImage::from_rgba_premultiplied(
        [surface.width() as usize; 2],
        surface.data(),
    ))
}

impl Vector {
    pub(super) fn parse(data: &[u8]) -> io::Result<(ColorImage, Self)> {
        let tree = tree(data)?;
        let size = tree.size().to_int_size();
        let image = render(&tree, [size.width(), size.height()])?;
        Ok((
            image,
            Self {
                tree: Arc::new(tree),
                pending: None,
            },
        ))
    }

    pub(super) fn display(
        &mut self,
        ctx: &Context,
        points: Vec2,
        natural: &Arc<ColorImage>,
        texture: &mut TextureHandle,
    ) -> io::Result<()> {
        let size = target(
            points * ctx.pixels_per_point(),
            ctx.input(|i| i.max_texture_side),
        );
        let pixels = size.map(|edge| edge as usize);
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    let image = result?;
                    // A newer zoom or resize may have overtaken this render.
                    if image.size == pixels {
                        texture.set(image, TextureOptions::LINEAR);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(16));
                    return Ok(());
                }
                Err(error) => return Err(io::Error::other(error)),
            }
        }
        if texture.size() == pixels {
            return Ok(());
        }
        if natural.size == pixels {
            texture.set(natural.clone(), TextureOptions::LINEAR);
            return Ok(());
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let tree = self.tree.clone();
        std::thread::Builder::new()
            .name("svg-display".into())
            .spawn(move || {
                let _ = sender.send(render(&tree, size));
            })?;
        self.pending = Some(receiver);
        ctx.request_repaint_after(Duration::from_millis(16));
        Ok(())
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use crate::egui::vec2;

    #[test]
    fn svg_display_respects_canvas_and_device_limits() {
        assert_eq!(target(vec2(10_000., 10_000.), 8192), [4096, 4096]);
        assert_eq!(target(vec2(12_000., 3_000.), 8192), [8192, 2048]);
        assert_eq!(target(vec2(12_000., 3_000.), 2048), [2048, 512]);
        assert_eq!(target(vec2(2., 64_000.), 8192), [1, 8192]);
    }
}
