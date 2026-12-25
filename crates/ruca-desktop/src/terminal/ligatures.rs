//! OpenType shaping for coding operators. The PTY still owns every column.
//! Programming fonts may replace one glyph per cell, or draw one glyph with
//! a negative bearing over preceding blank glyphs. Rasterize the whole run.
use super::fonts::PRIMARY;
use ab_glyph::{Font, FontRef, GlyphId, PxScale, point};
use eframe::egui::{self, Color32, ColorImage, FontData, Painter, Pos2, Rect, TextureHandle, Vec2};
use egui::epaint::{AlphaFromCoverage, mutex::Mutex};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

pub(super) const MAX_RUN: usize = 48;
const MAX_ENTRIES: usize = 512;
const MAX_PIXELS: usize = 512 * 1024; // At most 2 MiB of RGBA masks per window.

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    text: egui::Id,
    size: [usize; 2],
    em: u32,
    italic: bool,
}

#[derive(Default)]
struct Cache {
    source: Option<Arc<FontData>>,
    masks: HashMap<Key, Option<TextureHandle>>,
    order: VecDeque<Key>,
    pixels: usize,
}

impl Cache {
    fn insert(&mut self, key: Key, mask: Option<TextureHandle>) {
        let area = |texture: &TextureHandle| texture.size().iter().product::<usize>();
        let pixels = mask.as_ref().map_or(0, area);
        while self.order.len() >= MAX_ENTRIES || self.pixels + pixels > MAX_PIXELS {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(Some(texture)) = self.masks.remove(&old) {
                self.pixels -= area(&texture);
            }
        }
        self.pixels += pixels;
        self.masks.insert(key, mask);
        self.order.push_back(key);
    }
}

pub(super) struct Shaper<'a> {
    painter: &'a Painter,
    cache: Arc<Mutex<Cache>>,
    em: f32,
    row_height: f32,
}

impl<'a> Shaper<'a> {
    pub(super) fn new(painter: &'a Painter, points: f32, row_height: f32) -> Option<Self> {
        let ctx = painter.ctx();
        if !super::theme::terminal_prefs(ctx).ligatures {
            return None;
        }
        // Use egui's active definitions. A font change takes effect on the next frame.
        let source = ctx.fonts(|fonts| {
            fonts
                .lock()
                .fonts
                .definitions()
                .font_data
                .get(PRIMARY)
                .cloned()
        })?;
        let cache = ctx.data_mut(|data| {
            data.get_temp_mut_or_default::<Arc<Mutex<Cache>>>(egui::Id::new(
                "terminal-ligature-masks",
            ))
            .clone()
        });
        {
            let mut cache = cache.lock();
            if !cache
                .source
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, &source))
            {
                *cache = Cache {
                    source: Some(source),
                    ..Default::default()
                };
            }
        }
        Some(Self {
            painter,
            cache,
            em: points * ctx.pixels_per_point(),
            row_height,
        })
    }

    /// Try a tinted mask. A cache miss without a substitution is remembered too.
    pub(super) fn draw(&self, text: &str, rect: Rect, style: super::Ink) -> bool {
        let ctx = self.painter.ctx();
        let ppp = ctx.pixels_per_point();
        let key = Key {
            text: egui::Id::new(text),
            size: [
                (rect.width() * ppp).round() as usize,
                (self.row_height * ppp).round() as usize,
            ],
            em: self.em.to_bits(),
            italic: style.italic,
        };
        let mut cache = self.cache.lock();
        if !cache.masks.contains_key(&key) {
            let mask = cache
                .source
                .as_ref()
                .and_then(|source| rasterize(source, text, key, self.em))
                .map(|image| {
                    ctx.load_texture("terminal ligature", image, egui::TextureOptions::LINEAR)
                });
            cache.insert(key, mask);
        }
        let Some(Some(texture)) = cache.masks.get(&key) else {
            return false;
        };
        use egui::emath::GuiRounding;
        let at = rect.min.round_to_pixels(ppp);
        let dest =
            Rect::from_min_size(at, egui::vec2(key.size[0] as f32, key.size[1] as f32) / ppp);
        let uv = Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0));
        self.painter.image(texture.id(), dest, uv, style.fg);
        if style.bold {
            self.painter
                .image(texture.id(), dest.translate(Vec2::X / ppp), uv, style.fg);
        }
        true
    }
}

fn rasterize(source: &FontData, text: &str, key: Key, em: f32) -> Option<ColorImage> {
    let [width, height] = key.size;
    if !(1..=2048).contains(&width)
        || !(1..=128).contains(&height)
        || !(2..=MAX_RUN).contains(&text.len())
    {
        return None;
    }
    let face = rustybuzz::Face::from_slice(&source.font, source.index)?;
    let mut buf = rustybuzz::UnicodeBuffer::new();
    buf.set_direction(rustybuzz::Direction::LeftToRight);
    buf.set_script(rustybuzz::script::LATIN);
    buf.push_str(text);
    let shaped = rustybuzz::shape(&face, &[], buf);
    let infos = shaped.glyph_infos();
    if infos.iter().any(|info| info.glyph_id == 0)
        || (infos.len() == text.len()
            && infos.iter().zip(text.chars()).all(|(info, ch)| {
                face.glyph_index(ch)
                    .is_some_and(|id| u32::from(id.0) == info.glyph_id)
            }))
    {
        return None;
    }

    let font = FontRef::try_from_slice_and_index(&source.font, source.index).ok()?;
    let advance: f32 = shaped
        .glyph_positions()
        .iter()
        .map(|p| p.x_advance as f32)
        .sum();
    if advance <= 0.0 {
        return None;
    }
    // Match egui's rounded height and baseline. Horizontal advances occupy
    // exactly the original grid columns, even at fractional window scales.
    let x_scale = width as f32 / advance;
    let y_scale = em / font.units_per_em()?;
    let baseline = (font.ascent_unscaled() * y_scale).round();
    let scale = PxScale {
        x: font.height_unscaled() * x_scale,
        y: (font.height_unscaled() * y_scale).round(),
    };
    let mut image = ColorImage::filled(key.size, Color32::TRANSPARENT);
    let mut pen = 0.0;
    let mut visible = false;
    for (glyph, pos) in infos.iter().zip(shaped.glyph_positions()) {
        let at = point(
            (pen + pos.x_offset as f32) * x_scale,
            baseline - pos.y_offset as f32 * y_scale,
        );
        pen += pos.x_advance as f32;
        let glyph = GlyphId(u16::try_from(glyph.glyph_id).ok()?).with_scale_and_position(scale, at);
        let Some(outline) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outline.px_bounds();
        if bounds.width() > 4096.0 || bounds.height() > 256.0 {
            return None;
        }
        outline.draw(|x, y, coverage| {
            let y = bounds.min.y as i32 + y as i32;
            let shift = if key.italic {
                ((baseline - y as f32) * 0.18).round() as i32
            } else {
                0
            };
            let x = bounds.min.x as i32 + x as i32 + shift;
            if x >= 0 && y >= 0 && x < width as i32 && y < height as i32 && coverage > 0.0 {
                visible = true;
                let ink = AlphaFromCoverage::default().color_from_coverage(coverage);
                let pixel = &mut image[(x as usize, y as usize)];
                if ink.a() > pixel.a() {
                    *pixel = ink;
                }
            }
        });
    }
    visible.then_some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{terminal, theme};
    use std::num::NonZeroU16;

    #[test]
    fn substitutions_keep_ink_across_their_original_columns() {
        let fonts = crate::app_fonts(None, None);
        let render = |text: &str, width, height| {
            let key = Key {
                text: egui::Id::new(text),
                size: [width, height],
                em: 30.0f32.to_bits(),
                italic: false,
            };
            rasterize(&fonts.font_data[PRIMARY], text, key, 30.0)
        };
        for operator in ["->", "=>", "==", "===", "<=", ">=", "!="] {
            let image = render(operator, 18 * operator.len(), 40).expect(operator);
            for col in 0..operator.len() {
                assert!(
                    (0..40).any(|y| (col * 18..(col + 1) * 18).any(|x| image[(x, y)].a() > 0)),
                    "blank column {col} of {operator}"
                );
            }
        }
        assert!(render("?!", 36, 40).is_none());
        assert!(render("=>", 0, 40).is_none());
        assert!(render("=>", 4096, 40).is_none());
    }

    fn frame(
        ctx: &egui::Context,
        text: &str,
        enabled: bool,
        select: bool,
        find: &str,
    ) -> egui::FullOutput {
        let mut parser =
            ruca_terminal::Parser::new(NonZeroU16::MIN, NonZeroU16::new(48).unwrap(), 0);
        parser.process(text.as_bytes());
        let screen = parser.screen();
        let before = (screen.contents(), screen.cursor_position());
        theme::set_terminal_family(ctx, false);
        theme::set_terminal_prefs(
            ctx,
            theme::TerminalPrefs {
                ligatures: enabled,
                ..Default::default()
            },
        );
        let result = ctx.run(Default::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let font = theme::terminal_font(ctx);
            let colors = terminal::Colors {
                background: Color32::BLACK,
                foreground: Color32::WHITE,
                cursor: Color32::YELLOW,
                selection: Color32::BLUE,
                ansi: crate::terminal_themes::BUILT_IN[0].ansi,
                contrast: 1.0,
                bold_bright: false,
            };
            let found = terminal::Found::new(find, false, false);
            let marks = terminal::Marks {
                selection: select.then_some(((0, 0), (0, 0))),
                find: Some(&found),
                active: None,
            };
            terminal::paint(
                &painter,
                Pos2::ZERO,
                egui::vec2(9.0, 22.0),
                &font,
                screen,
                &marks,
                &colors,
            );
        });
        assert_eq!((screen.contents(), screen.cursor_position()), before);
        result
    }

    fn masks(output: &egui::FullOutput) -> Vec<&egui::Mesh> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                    Some(mesh.as_ref())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn shaping_obeys_column_style_selection_and_find_boundaries() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::app_fonts(None, None));
        let draw =
            |text, enabled, select, find| masks(&frame(&ctx, text, enabled, select, find)).len();
        assert_eq!(draw("=>", true, false, ""), 1);
        assert_eq!(draw("=>", false, false, ""), 0);
        assert_eq!(draw("=>", true, true, ""), 0);
        assert_eq!(draw("=>", true, false, "="), 0);
        // The search mark must still separate the operators after wide and
        // multi-codepoint cells.
        assert_eq!(draw("한=>", true, false, "="), 0);
        assert_eq!(draw("e\u{301}=>", true, false, ">"), 0);
        assert_eq!(draw("=>", true, false, "=>"), 1);
        for split in [
            "=\x1b[32m>",
            "=\x1b[44m>",
            "=\x1b[1m>",
            "=\x1b[3m>",
            "=\x1b[4m>",
            "= >",
            "=\x1b[C>",
            "=\u{0301}>",
            "=한>",
        ] {
            assert_eq!(draw(split, true, false, ""), 0, "{split:?}");
        }
        let colored = frame(&ctx, "한\x1b[38;2;13;156;210m=>\x1b[0m", true, false, "");
        let mesh = masks(&colored)[0];
        assert_eq!(mesh.calc_bounds().left(), 18.0);
        assert_eq!(mesh.calc_bounds().width(), 18.0);
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.color == Color32::from_rgb(13, 156, 210))
        );
    }

    #[test]
    fn repeated_masks_reuse_textures_and_changing_the_font_drops_them() {
        let ctx = egui::Context::default();
        let fonts = crate::app_fonts(None, None);
        let hack = fonts.font_data["Hack"].font.to_vec();
        ctx.set_fonts(fonts);
        let first = frame(&ctx, "=> =>", true, false, "");
        let one = masks(&first);
        assert_eq!(one.len(), 2);
        assert_eq!(one[0].texture_id, one[1].texture_id);
        let second = frame(&ctx, "\x1b[33m=>", true, false, "");
        assert_eq!(one[0].texture_id, masks(&second)[0].texture_id);
        theme::set_terminal_font_size(&ctx, 20.0);
        let larger = frame(&ctx, "=>", true, false, "");
        assert_ne!(one[0].texture_id, masks(&larger)[0].texture_id);
        ctx.set_fonts(crate::app_fonts(Some(hack), None));
        let unshaped = frame(&ctx, "=>", true, false, "");
        assert!(masks(&unshaped).is_empty());
        assert!(unshaped.textures_delta.free.contains(&one[0].texture_id));
    }

    #[test]
    fn negative_cache_is_bounded_too() {
        let mut cache = Cache::default();
        for i in 0..MAX_ENTRIES * 2 {
            cache.insert(
                Key {
                    text: egui::Id::new(i),
                    size: [24, 20],
                    em: 0,
                    italic: false,
                },
                None,
            );
        }
        assert_eq!(cache.order.len(), MAX_ENTRIES);
        assert_eq!(cache.masks.len(), MAX_ENTRIES);
        assert_eq!(cache.pixels, 0);
    }
}
