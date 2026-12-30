//! Mermaid in a fenced block. The input stays text, and only pixels reach the page.
//! A GitHub comment and an agent's answer can both contain a diagram.
use super::page::Page;
use crate::{job::Job, toast};
use eframe::egui::{self, ColorImage, Context, Id, TextureHandle, TextureOptions, Ui, Vec2};
use resvg::{tiny_skia, usvg};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, LazyLock, Mutex},
};

const INPUT: usize = 32 * 1024;
const ENTRIES: usize = 12;
const DRAWING: usize = 2;
const EDGE: u32 = 2048;
const AREA: f32 = 1_048_576.;

pub(crate) fn fence(lang: Option<&str>) -> bool {
    lang.and_then(|text| text.split_whitespace().next())
        .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid"))
}

fn colors(dark: bool) -> mermaid::Colors {
    let rgb = |hex: u32| {
        let [_, r, g, b] = hex.to_be_bytes();
        [r, g, b, 255]
    };
    let pair = |light, night| rgb(if dark { night } else { light });
    mermaid::Colors {
        bg: pair(0xffffff, 0x17191d),
        fg: pair(0x192130, 0xf1f3f6),
        muted: pair(0x535e71, 0xb7bece),
        line: pair(0x42506a, 0xdce0ec),
        surface: pair(0xeaf1ff, 0x28354d),
        surface_alt: pair(0xdde5f4, 0x354460),
        border: pair(0x687995, 0x9aaed1),
        accent: pair(0x215cc9, 0x91baff),
        critical: pair(0xc53532, 0xf58378),
        series: [
            0x5388d8, 0xf2963e, 0x44a672, 0xeb6654, 0x329da7, 0xe9be41, 0xad79d3, 0x9c7465,
        ]
        .map(rgb),
    }
}

/// Use the same local typefaces on a machine with no font service. The source
/// cannot name a file for a font or an image.
fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_font_data(include_bytes!("../../assets/Geist.ttf").to_vec());
        fonts.load_font_data(include_bytes!("../../assets/JetBrainsMono-Regular.ttf").to_vec());
        if let Some(path) = crate::system_cjk_font()
            && let Ok(bytes) = std::fs::read(path)
        {
            fonts.load_font_data(bytes);
        }
        fonts.set_sans_serif_family("Geist");
        fonts.set_monospace_family("JetBrains Mono");
        Arc::new(fonts)
    });
    FONTS.clone()
}

/// Always run on a worker, including when exporting a document.
pub(super) fn raster(code: &str, dark: bool) -> io::Result<(tiny_skia::Pixmap, Vec2)> {
    if code.len() > INPUT {
        return Err(io::Error::other("The diagram exceeds 32 KiB."));
    }
    let palette = colors(dark);
    let background = palette.bg;
    let options = mermaid::Options {
        colors: Some(palette),
        font_family: Some("Geist".into()),
        font_family_mono: Some("JetBrains Mono".into()),
        responsive: Some(false),
        auto_direction: false,
        links: false,
        images: false,
        max_edges: 400,
        limit: INPUT,
        output_limit: 1_000_000,
        ..Default::default()
    };
    let drawing = mermaid::render(code, &options, &mermaid::Metrics).map_err(io::Error::other)?;
    pixels(&drawing.svg, Some(background))
}

/// SVG previews are inert. Do not resolve stylesheets, images, font URLs
/// or linked files. Generated diagrams and local pictures share the same
/// conservative canvas budget.
pub(crate) fn picture(bytes: &[u8]) -> io::Result<image::DynamicImage> {
    if bytes.len() > 1_000_000 {
        return Err(io::Error::other("The SVG exceeds 1 MB."));
    }
    let source = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    if source.contains("<!DOCTYPE")
        || source.contains("<filter")
        || source.contains("<foreignObject")
    {
        return Err(io::Error::other(
            "This SVG uses unsupported effects or embedded content.",
        ));
    }
    let (drawing, _) = pixels(source, None)?;
    let mut decoded = image::RgbaImage::new(drawing.width(), drawing.height());
    for (out, pixel) in decoded.pixels_mut().zip(drawing.pixels()) {
        let color = pixel.demultiply();
        *out = image::Rgba([color.red(), color.green(), color.blue(), color.alpha()]);
    }
    Ok(image::DynamicImage::ImageRgba8(decoded))
}

fn pixels(source: &str, background: Option<[u8; 4]>) -> io::Result<(tiny_skia::Pixmap, Vec2)> {
    let options = usvg::Options {
        fontdb: fonts(),
        font_family: "Geist".into(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(source, &options).map_err(io::Error::other)?;
    if tree.root().children().is_empty() {
        return Err(io::Error::other("This drawing has no visible shapes."));
    }
    let size = egui::vec2(tree.size().width(), tree.size().height());
    if !size.is_finite() || size.min_elem() <= 0. || size.max_elem() > 32_768. {
        return Err(io::Error::other("The diagram dimensions are out of range."));
    }
    let scale = 2.0f32
        .min(EDGE as f32 / size.max_elem())
        .min((AREA / (size.x * size.y)).sqrt());
    let dim = |edge: f32| (edge * scale).round().clamp(1., EDGE as f32) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(dim(size.x), dim(size.y))
        .ok_or_else(|| io::Error::other("Could not allocate the diagram."))?;
    if let Some([r, g, b, a]) = background {
        pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
    }
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok((pixmap, size))
}

enum State {
    Drawing(Job<(ColorImage, Vec2)>),
    Ready(TextureHandle, Vec2),
    Failed(String),
}

#[derive(Default)]
struct Pool {
    entries: HashMap<Id, (u64, State)>,
}

type Shared = Arc<Mutex<Pool>>;

impl Pool {
    /// All operations but texture upload and drawing stay off the window thread.
    fn lookup(
        &mut self,
        ctx: &Context,
        id: Id,
        code: &str,
        dark: bool,
    ) -> Result<Option<(TextureHandle, Vec2)>, String> {
        let pass = ctx.cumulative_pass_nr();
        let mut running = 0;
        for (_, state) in self.entries.values_mut() {
            let State::Drawing(job) = state else { continue };
            *state = match job.poll() {
                None => {
                    running += 1;
                    continue;
                }
                Some(Ok((pixels, size))) => State::Ready(
                    ctx.load_texture("Mermaid", pixels, TextureOptions::LINEAR),
                    size,
                ),
                Some(Err(e)) => State::Failed(e.to_string().chars().take(300).collect()),
            };
        }
        if let Some((seen, state)) = self.entries.get_mut(&id) {
            *seen = pass;
            return match state {
                State::Drawing(_) => Ok(None),
                State::Ready(texture, size) => Ok(Some((texture.clone(), *size))),
                State::Failed(why) => Err(why.clone()),
            };
        }
        if running >= DRAWING {
            return Ok(None);
        }
        if self.entries.len() >= ENTRIES {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, (seen, state))| {
                    *seen + 1 < pass && !matches!(state, State::Drawing(_))
                })
                .min_by_key(|(_, (seen, _))| *seen)
                .map(|(id, _)| *id);
            let Some(oldest) = oldest else {
                return Err("Too many diagrams on this page.".into());
            };
            self.entries.remove(&oldest);
        }
        let code = code.to_owned();
        let job = Job::start(ctx, move || {
            let (image, size) = raster(&code, dark)?;
            let pixels = ColorImage::from_rgba_premultiplied(
                [image.width() as usize, image.height() as usize],
                image.data(),
            );
            Ok((pixels, size))
        });
        self.entries.insert(id, (pass, State::Drawing(job)));
        Ok(None)
    }
}

/// Returns false for a normal code block, for Find, or if the source was
/// requested. This keeps the original highlighter, wrapping and copy actions.
pub(crate) fn show(ui: &mut Ui, lang: Option<&str>, code: &str, max_width: f32) -> bool {
    if !fence(lang) || Page::current(ui).is_some_and(|p| p.unfold || p.measured(ui)) {
        return false;
    }
    if code.len() > INPUT {
        ui.weak("Mermaid diagrams over 32 KiB are shown as code.");
        return false;
    }
    let key = ui.next_auto_id().with(("diagram-source", code));
    let source = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or_default();
    let dark = ui.visuals().dark_mode;
    let id = Id::new((code, dark));
    if source {
        if ui.small_button("Show diagram").clicked() {
            ui.data_mut(|d| d.remove::<bool>(key));
            ui.ctx().request_repaint();
        }
        return false;
    }
    let width = max_width.min(ui.available_width()).max(40.);
    let pool = ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Shared>(Id::new("mermaid-drawings"))
            .clone()
    });
    let picture = pool.lock().unwrap().lookup(ui.ctx(), id, code, dark);
    let failed = picture.is_err();
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_max_width(width);
            if let Err(why) = &picture {
                ui.colored_label(
                    crate::theme::palette(ui.ctx()).status_warning,
                    format!("Could not draw Mermaid. {why}"),
                );
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.weak("Mermaid");
                if ui.small_button("Show source").clicked() {
                    ui.data_mut(|d| d.insert_temp(key, true));
                    ui.ctx().request_repaint();
                }
                if ui.small_button("Copy code").clicked() {
                    toast::copy(ui.ctx(), code.to_owned(), "code");
                }
            });
            if let Ok(Some((texture, size))) = picture {
                let bounds = egui::vec2(width, ui.ctx().screen_rect().height().max(400.) * 0.75);
                let fit = size * (bounds / size).min_elem().min(1.);
                ui.add(egui::Image::new((texture.id(), fit)).alt_text("Mermaid diagram"));
            } else {
                ui.spinner();
            }
        },
    );
    !failed
}

#[cfg(test)]
mod tests;
