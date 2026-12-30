//! A local, paginated PDF writer for Linux and Windows. No printer, executable
//! or browser is opened. Page sizes and margins are the same as in WebKit.
mod content;
use base64::{Engine, prelude::BASE64_STANDARD};
use content::{Block, Color, Paragraph, Style};
use krilla::{
    Document,
    action::LinkAction,
    annotation::{LinkAnnotation, Target},
    color::rgb,
    geom::{PathBuilder, Point, Rect, Size, Transform},
    image::Image,
    page::PageSettings,
    paint::Fill,
    surface::Surface,
    text::{Font, Tag, TextDirection},
};
use std::{
    io::{self, Write},
    sync::Arc,
};
use unicode_segmentation::UnicodeSegmentation;

const WIDTH: f32 = 595.;
const HEIGHT: f32 = 842.;
const MARGIN: f32 = 54.;
const COLUMN: f32 = WIDTH - 2. * MARGIN;
const BODY: f32 = HEIGHT - 2. * MARGIN;
const BORDER: Color = [207, 215, 225];
const WASH: Color = [245, 247, 250];
const REGULAR: &[u8] = include_bytes!("../../../assets/Geist.ttf");
const MONO: &[u8] = include_bytes!("../../../assets/JetBrainsMono-Regular.ttf");

struct Face<'a> {
    font: Font,
    measure: rustybuzz::Face<'a>,
}

impl<'a> Face<'a> {
    fn new(bytes: &'a [u8], data: krilla::Data, bold: bool) -> Option<Self> {
        let mut measure = rustybuzz::Face::from_slice(bytes, 0)?;
        let font = if bold {
            let _ = measure.set_variation(rustybuzz::ttf_parser::Tag::from_bytes(b"wght"), 650.);
            Font::new_variable(data, 0, &[(Tag::new(b"wght"), 650.)])?
        } else {
            Font::new(data, 0)?
        };
        Some(Self { font, measure })
    }

    fn advance(&self, ch: char, size: f32) -> Option<f32> {
        let glyph = self.measure.glyph_index(ch)?;
        Some(f32::from(self.measure.glyph_hor_advance(glyph)?) * size / self.font.units_per_em())
    }
}

struct Run {
    face: usize,
    text: String,
    style: Style,
    width: f32,
}

#[derive(Default)]
struct Line {
    runs: Vec<Run>,
    height: f32,
    width: f32,
}

impl Line {
    fn push(&mut self, ch: char, face: usize, style: &Style, width: f32) {
        if !self
            .runs
            .last()
            .is_some_and(|r| r.face == face && r.style == *style)
        {
            self.runs.push(Run {
                face,
                text: String::new(),
                style: style.clone(),
                width: 0.,
            });
        }
        let run = self.runs.last_mut().unwrap();
        run.text.push(ch);
        run.width += width;
        self.width += width;
        self.height = self.height.max(style.size * 1.5);
    }
}

fn wrap(paragraph: &Paragraph, fonts: &[Face<'_>], width: f32) -> Vec<Line> {
    let mut lines = vec![];
    let mut line = Line::default();
    for (style, text) in &paragraph.runs {
        let mut style = style.clone();
        if style.mono {
            style.size = 9.0;
        }
        let primary = if style.mono {
            2
        } else {
            usize::from(style.bold)
        };
        let advance = |ch| {
            let measure = |index: usize| {
                fonts[index]
                    .advance(ch, style.size)
                    .map(|width| (index, width))
            };
            measure(primary)
                .or_else(|| (0..fonts.len()).find_map(measure))
                .unwrap_or((primary, style.size))
        };
        for word in text.split_word_bounds() {
            let word_width = word.chars().map(|ch| advance(ch).1).sum::<f32>();
            if word_width <= width && line.width + word_width > width && !word.trim().is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            for ch in word.chars() {
                if ch == '\n' {
                    line.height = line.height.max(style.size * 1.5);
                    lines.push(std::mem::take(&mut line));
                    continue;
                }
                let (face, step) = advance(ch);
                if line.width > 0. && line.width + step > width {
                    lines.push(std::mem::take(&mut line));
                }
                if ch.is_control() || !paragraph.pre && ch == ' ' && line.width == 0. {
                    continue;
                }
                line.push(ch, face, &style, step);
            }
        }
    }
    if !line.runs.is_empty() {
        lines.push(line);
    }
    lines
}

fn fill(surface: &mut Surface<'_>, [r, g, b]: Color) {
    surface.set_fill(Some(Fill {
        paint: rgb::Color::new(r, g, b).into(),
        ..Default::default()
    }));
}

fn rect(surface: &mut Surface<'_>, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        let mut path = PathBuilder::new();
        path.push_rect(r);
        if let Some(path) = path.finish() {
            fill(surface, color);
            surface.draw_path(&path);
        }
    }
}

impl Line {
    fn draw(
        &self,
        surface: &mut Surface<'_>,
        fonts: &[Face<'_>],
        mut x: f32,
        y: f32,
        links: &mut Vec<LinkAnnotation>,
    ) {
        for run in &self.runs {
            let style = &run.style;
            let baseline = y + self.height * 0.72;
            if style.mono {
                rect(surface, x, y, run.width, self.height, WASH);
            }
            fill(surface, style.color);
            let (x0, y0) = if style.italic {
                surface.push_transform(&Transform::from_row(1., 0., -0.18, 1., x, baseline));
                (0., 0.)
            } else {
                (x, baseline)
            };
            surface.draw_text(
                Point::from_xy(x0, y0),
                fonts[run.face].font.clone(),
                style.size,
                &run.text,
                false,
                TextDirection::Auto,
            );
            if style.italic {
                surface.pop();
            }
            if style.strike {
                rect(
                    surface,
                    x,
                    baseline - style.size * 0.28,
                    run.width,
                    0.7,
                    style.color,
                );
            }
            if let Some(url) = &style.link
                && let Some(bounds) = Rect::from_xywh(x, y, run.width, self.height)
            {
                let action = LinkAction::new(url.to_string());
                links.push(LinkAnnotation::new(bounds, Target::Action(action.into())));
                rect(surface, x, baseline + 1., run.width, 0.5, style.color);
            }
            x += run.width;
        }
    }
}

enum Paint {
    Words(f32, f32, Line),
    Shade(f32, f32, f32, f32, Color),
    Photo(f32, Size, Image),
}

struct Paper<'a> {
    fonts: Vec<Face<'a>>,
    document: Document,
    page: Vec<Paint>,
    y: f32,
    count: usize,
    pixels: u64,
}

impl Paper<'_> {
    fn finish_page(&mut self) -> io::Result<()> {
        if self.count >= 500 {
            return Err(io::Error::other("This export exceeds 500 pages."));
        }
        self.count += 1;
        let mut page = self
            .document
            .start_page_with(PageSettings::from_wh(WIDTH, HEIGHT).unwrap());
        let mut links = vec![];
        let mut surface = page.surface();
        for item in self.page.drain(..) {
            match item {
                Paint::Words(x, y, line) => line.draw(&mut surface, &self.fonts, x, y, &mut links),
                Paint::Shade(x, y, w, h, c) => rect(&mut surface, x, y, w, h, c),
                Paint::Photo(y, size, image) => {
                    surface
                        .push_transform(&Transform::from_translate((WIDTH - size.width()) / 2., y));
                    surface.draw_image(image, size);
                    surface.pop();
                }
            }
        }
        fill(&mut surface, [91, 99, 111]);
        surface.draw_text(
            Point::from_xy(WIDTH - MARGIN - 15., HEIGHT - 27.),
            self.fonts[0].font.clone(),
            8.,
            &self.count.to_string(),
            false,
            TextDirection::Auto,
        );
        surface.finish();
        for link in links {
            page.add_annotation(link.into());
        }
        page.finish();
        self.y = MARGIN;
        Ok(())
    }

    fn need(&mut self, height: f32) -> io::Result<()> {
        if self.y + height > HEIGHT - MARGIN && !self.page.is_empty() {
            self.finish_page()?;
        }
        Ok(())
    }

    fn text(&mut self, paragraph: Paragraph) -> io::Result<()> {
        let pad = if paragraph.pre || paragraph.quote {
            8.
        } else {
            0.
        };
        let width = COLUMN - paragraph.indent;
        let x = MARGIN + paragraph.indent;
        let lines = wrap(&paragraph, &self.fonts, width - pad * 2.);
        if paragraph.heading {
            self.need(lines.iter().map(|l| l.height).sum::<f32>() + 48.)?;
            if !self.page.is_empty() {
                self.y += 7.;
            }
        }
        for line in lines {
            let height = line.height;
            self.need(height)?;
            if paragraph.pre {
                self.page.push(Paint::Shade(x, self.y, width, height, WASH));
            }
            if paragraph.quote {
                self.page.push(Paint::Shade(x, self.y, 2., height, BORDER));
            }
            self.page.push(Paint::Words(x + pad, self.y, line));
            self.y += height;
        }
        self.y += 7.;
        Ok(())
    }

    fn table(&mut self, row: Vec<Paragraph>, header: bool) -> io::Result<()> {
        // Never let a very wide row spill past the paper.
        if row.len() > 16 {
            for cell in row {
                self.text(cell)?;
            }
            return Ok(());
        }
        let width = COLUMN / row.len() as f32;
        let mut cells: Vec<_> = row
            .iter()
            .map(|p| wrap(p, &self.fonts, width - 8.).into_iter())
            .collect();
        loop {
            let lines: Vec<_> = cells.iter_mut().map(Iterator::next).collect();
            if lines.iter().all(Option::is_none) {
                break;
            }
            let height = lines
                .iter()
                .flatten()
                .map(|l| l.height)
                .fold(14.0f32, f32::max)
                + 6.;
            self.need(height)?;
            if header {
                self.page
                    .push(Paint::Shade(MARGIN, self.y, COLUMN, height, WASH));
            }
            for (i, line) in lines.into_iter().enumerate() {
                let x = MARGIN + i as f32 * width;
                self.page.push(Paint::Shade(x, self.y, 0.6, height, BORDER));
                if let Some(line) = line {
                    self.page.push(Paint::Words(x + 4., self.y + 3., line));
                }
            }
            self.page
                .push(Paint::Shade(WIDTH - MARGIN, self.y, 0.6, height, BORDER));
            self.y += height;
        }
        self.page
            .push(Paint::Shade(MARGIN, self.y, COLUMN, 0.6, BORDER));
        Ok(())
    }

    fn picture(&mut self, src: &str, alt: String) -> io::Result<()> {
        let pixels = src
            .strip_prefix("data:image/")
            .and_then(|s| s.split_once(";base64,"))
            .and_then(|(kind, data)| {
                if data.len() > 24 * 1024 * 1024 {
                    return None;
                }
                let bytes = BASE64_STANDARD.decode(data).ok()?;
                if kind == "svg+xml" {
                    crate::markdown::diagrams::picture(&bytes).ok()
                } else {
                    crate::image_decode::decode(&bytes).ok()
                }
            });
        let Some(pixels) = pixels else {
            let mut caption = Paragraph::default();
            let text = if alt.is_empty() {
                "[Image unavailable]".into()
            } else {
                format!("[Image: {alt}]")
            };
            caption.runs.push((Style::default(), text));
            return self.text(caption);
        };
        let (w, h) = (pixels.width(), pixels.height());
        self.pixels += u64::from(w) * u64::from(h);
        if self.pixels > 32 * 1024 * 1024 {
            return Err(io::Error::other(
                "The pictures exceed this export's pixel limit.",
            ));
        }
        let scale = (COLUMN / w as f32).min((BODY - 8.) / h as f32).min(0.75);
        let size = Size::from_wh(w as f32 * scale, h as f32 * scale)
            .ok_or_else(|| io::Error::other("Invalid picture dimensions."))?;
        self.need(size.height())?;
        self.page.push(Paint::Photo(
            self.y,
            size,
            Image::from_rgba8(pixels.into_rgba8().into_raw(), w, h),
        ));
        self.y += size.height() + 8.;
        Ok(())
    }
}

fn render(html: &str) -> io::Result<Vec<u8>> {
    let fallback = crate::system_cjk_font()
        .and_then(|p| std::fs::read(p).ok())
        .map(Arc::new);
    let invalid = || io::Error::other("The PDF font could not be read.");
    let mut fonts = vec![
        Face::new(REGULAR, REGULAR.into(), false).ok_or_else(invalid)?,
        Face::new(REGULAR, REGULAR.into(), true).ok_or_else(invalid)?,
        Face::new(MONO, MONO.into(), false).ok_or_else(invalid)?,
    ];
    if let Some(file) = &fallback
        && let Some(face) = Face::new(file, file.clone().into(), false)
    {
        fonts.push(face);
    }
    let mut paper = Paper {
        fonts,
        document: Document::new(),
        page: vec![],
        y: MARGIN,
        count: 0,
        pixels: 0,
    };
    for block in content::parse(html)? {
        match block {
            Block::Text(p) => paper.text(p)?,
            Block::Cells(cells, header) => paper.table(cells, header)?,
            Block::Rule => {
                paper.need(12.)?;
                paper
                    .page
                    .push(Paint::Shade(MARGIN, paper.y, COLUMN, 1., BORDER));
                paper.y += 12.;
            }
            Block::Picture(src, alt) => paper.picture(&src, alt)?,
        }
    }
    paper.finish_page()?;
    paper
        .document
        .finish()
        .map_err(|_| io::Error::other("Could not write the PDF document."))
}

pub(super) fn write(html: &str, mut to: super::Target) -> io::Result<()> {
    let bytes = render(html)?;
    // Leave an earlier export intact if generation or writing fails.
    let mut temp = tempfile::NamedTempFile::new_in(to.folder())?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    to.publish(temp.into_temp_path())
}

#[cfg(test)]
mod tests;
