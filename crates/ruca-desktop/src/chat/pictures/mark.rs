//! Store marks relative to the photo, not the viewport. Preview and PNG
//! export use the same geometry, including badges close to an edge.

use ab_glyph::{Font, FontRef, ScaleFont, point};
use eframe::egui::{self, Color32, Pos2, Rect, Vec2, pos2, vec2};
use image::{Pixel, Rgba, RgbaImage};

const BLUE: Color32 = Color32::from_rgb(47, 91, 211);
const INK: Rgba<u8> = Rgba([47, 91, 211, 255]);
const WHITE: Rgba<u8> = Rgba([255; 4]);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Mark {
    pub(super) start: Pos2,
    pub(super) end: Pos2,
}

#[derive(Clone, Debug)]
pub(in crate::chat) struct Note {
    pub(super) mark: Mark,
    pub text: String,
}

impl Mark {
    pub fn from_drag(start: Pos2, end: Pos2) -> Self {
        let unit = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        let bounds = Rect::from_two_pos(unit.clamp(start), unit.clamp(end));
        if bounds.width().max(bounds.height()) < 0.01 {
            Self {
                start: unit.clamp(start),
                end: unit.clamp(start),
            }
        } else {
            Self {
                start: bounds.min,
                end: bounds.max,
            }
        }
    }

    fn project(self, rect: Rect, radius: f32) -> (Rect, Pos2) {
        let map = |p: Pos2| rect.min + p.to_vec2() * rect.size();
        let area = Rect::from_min_max(map(self.start), map(self.end));
        let at = if self.start == self.end {
            area.min + vec2(0.8, -1.1) * radius
        } else {
            area.min
        };
        let room = rect.size() * 0.5;
        let inset = Vec2::splat(radius).min(room);
        (area, rect.shrink2(inset).clamp(at))
    }

    pub fn paint(self, painter: &egui::Painter, rect: Rect, number: usize) {
        let (area, at) = self.project(rect, 11.0);
        if self.start == self.end {
            painter.line_segment([area.min, at], (4.0, Color32::WHITE));
            painter.line_segment([area.min, at], (2.0, BLUE));
        } else {
            painter.rect_filled(area, 1.0, BLUE.gamma_multiply(0.16));
            painter.rect_stroke(area, 1.0, (4.0, Color32::WHITE), egui::StrokeKind::Middle);
            painter.rect_stroke(area, 1.0, (2.0, BLUE), egui::StrokeKind::Middle);
        }
        painter.circle(at, 10.0, BLUE, (1.5, Color32::WHITE));
        painter.text(
            at,
            egui::Align2::CENTER_CENTER,
            number.to_string(),
            egui::FontId::proportional(12.0),
            Color32::WHITE,
        );
    }

    /// Bake a visible numbered reference into a new PNG. The picked source
    /// remains untouched, including when the send is retried.
    pub fn draw(self, image: &mut RgbaImage, number: usize) {
        let size = vec2(image.width() as f32, image.height() as f32);
        let radius = (size.max_elem() / 74.0)
            .clamp(10.0, 28.0)
            .min(size.min_elem() * 0.5);
        let (area, at) = self.project(Rect::from_min_size(Pos2::ZERO, size), radius);
        let thickness = (radius * 0.15).max(1.0);
        if self.start == self.end {
            let tip = area.min;
            let delta = at - tip;
            pixels(
                image,
                Rect::from_two_pos(tip, at).expand(thickness),
                |p, pixel| {
                    let t = ((p - tip).dot(delta) / delta.length_sq().max(0.001)).clamp(0.0, 1.0);
                    let distance = p.distance(tip + delta * t);
                    if distance <= thickness {
                        *pixel = if distance <= thickness * 0.6 {
                            INK
                        } else {
                            WHITE
                        };
                    }
                },
            );
        } else {
            pixels(image, area.expand(thickness), |p, pixel| {
                if area.shrink(thickness).contains(p) {
                    pixel.blend(&Rgba([47, 91, 211, 41]));
                } else if area.expand(thickness * 0.55).contains(p)
                    && !area.shrink(thickness * 0.55).contains(p)
                {
                    *pixel = INK;
                } else {
                    *pixel = WHITE;
                }
            });
        }
        pixels(
            image,
            Rect::from_center_size(at, Vec2::splat(2.0 * radius)),
            |p, pixel| {
                let d = p.distance(at);
                if d <= radius {
                    *pixel = if d < radius - thickness * 0.6 {
                        INK
                    } else {
                        WHITE
                    };
                }
            },
        );
        let digits = number.to_string();
        let font = FontRef::try_from_slice(include_bytes!("../../../assets/Geist.ttf"))
            .expect("bundled chat font");
        let font = font.as_scaled(radius * (1.48f32).min(2.35 / digits.len() as f32));
        let width: f32 = digits
            .chars()
            .map(|d| font.h_advance(font.glyph_id(d)))
            .sum();
        let mut x = at.x - width / 2.0;
        let baseline = at.y + (font.ascent() + font.descent()) * 0.5;
        for digit in digits.chars() {
            let mut glyph = font.scaled_glyph(digit);
            glyph.position = point(x, baseline);
            x += font.h_advance(glyph.id);
            if let Some(outline) = font.outline_glyph(glyph) {
                let min = outline.px_bounds().min;
                outline.draw(|dx, dy, coverage| {
                    let col = min.x as i32 + dx as i32;
                    let row = min.y as i32 + dy as i32;
                    if let Some(pixel) = image.get_pixel_mut_checked(col as u32, row as u32) {
                        pixel.blend(&Rgba([255, 255, 255, (coverage * 255.0) as u8]));
                    }
                });
            }
        }
    }
}

fn pixels(image: &mut RgbaImage, area: Rect, mut draw: impl FnMut(Pos2, &mut Rgba<u8>)) {
    for row in (area.top().floor() as u32)..(area.bottom().ceil() as u32).min(image.height()) {
        for col in (area.left().floor() as u32)..(area.right().ceil() as u32).min(image.width()) {
            draw(
                pos2(col as f32 + 0.5, row as f32 + 0.5),
                image.get_pixel_mut(col, row),
            );
        }
    }
}
