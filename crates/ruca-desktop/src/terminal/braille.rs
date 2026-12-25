//! Terminal graphics and spinners use the full Braille block, which is absent
//! from many programming fonts. Keep the Unicode text in the PTY and draw
//! just the dots, aligned to the same grid across adjacent cells.
use super::Glyph;
use eframe::egui::{self, Painter, Shape};

// Unicode numbers the left column 1, 2, 3, 7 and the right column 4, 5, 6, 8.
const DOTS: [(u8, u8); 8] = [
    (0, 0),
    (0, 1),
    (0, 2),
    (1, 0),
    (1, 1),
    (1, 2),
    (0, 3),
    (1, 3),
];

pub(super) fn paint(painter: &Painter, glyph: &Glyph<'_>) -> bool {
    // Leave graphemes with combining marks to the normal text renderer.
    if glyph.text.len() != 3 {
        return false;
    }
    let Some(c @ '\u{2800}'..='\u{28ff}') = glyph.text.chars().next() else {
        return false;
    };
    let bits = c as u32 - 0x2800;
    let step = glyph.rect.size() / egui::vec2(2., 4.);
    let radius = step.x.min(step.y) * if glyph.ink.bold { 0.45 } else { 0.38 };
    painter.extend(
        DOTS.into_iter()
            .enumerate()
            .filter(|(i, _)| bits & (1 << i) != 0)
            .map(|(_, (x, y))| {
                let offset = egui::vec2(f32::from(x) + 0.5, f32::from(y) + 0.5) * step;
                Shape::circle_filled(glyph.rect.min + offset, radius, glyph.ink.fg)
            }),
    );
    true
}

#[cfg(test)]
mod tests {
    use super::super::{CellPos, Colors, Marks, paint};
    use eframe::egui::{self, Color32, Pos2, Shape};
    use std::num::NonZeroU16;

    fn render(text: &str, selection: Option<(CellPos, CellPos)>) -> egui::FullOutput {
        let mut parser =
            ruca_terminal::Parser::new(NonZeroU16::MIN, NonZeroU16::new(260).unwrap(), 0);
        parser.process(text.as_bytes());
        let screen = parser.screen();
        let before = (screen.contents(), screen.cursor_position());
        let ctx = egui::Context::default();
        let colors = Colors {
            background: Color32::BLACK,
            foreground: Color32::WHITE,
            cursor: Color32::YELLOW,
            selection: Color32::BLUE,
            ansi: crate::terminal_themes::BUILT_IN[0].ansi,
            contrast: 1.0,
            bold_bright: false,
        };
        let marks = Marks {
            selection,
            find: None,
            active: None,
        };
        let output = ctx.run(Default::default(), |ctx| {
            paint(
                &ctx.layer_painter(egui::LayerId::background()),
                Pos2::ZERO,
                egui::vec2(8., 16.),
                &egui::FontId::monospace(14.),
                screen,
                &marks,
                &colors,
            );
        });
        assert_eq!((screen.contents(), screen.cursor_position()), before);
        output
    }

    #[test]
    fn all_patterns_follow_the_unicode_dot_order_within_one_cell() {
        let text: String = ('\u{2800}'..='\u{28ff}').collect();
        let output = render(&text, None);
        let mut patterns = [0u8; 256];
        for shape in output.shapes {
            let Shape::Circle(dot) = shape.shape else {
                panic!("expected only dots");
            };
            let x = dot.center.x as usize;
            let y = dot.center.y as usize;
            assert!(dot.radius > 0.0 && dot.radius < 2.0);
            assert_eq!((x % 4, y % 4), (2, 2));
            let bit = [[0, 3], [1, 4], [2, 5], [6, 7]][y / 4][x % 8 / 4];
            patterns[x / 8] |= 1 << bit;
        }
        assert!(patterns.into_iter().eq(0..=255));
    }

    #[test]
    fn codex_graphics_use_colored_dots_and_keep_adjacent_text() {
        let output = render("\x1b[38;2;24;125;231m⠁⠀⡀⢀⣿A", Some(((0, 3), (0, 3))));
        let dots: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Circle(dot) => Some(dot),
                _ => None,
            })
            .collect();
        assert_eq!(dots.len(), 11);
        assert_eq!(dots[0].center, egui::pos2(2., 2.));
        assert_eq!(dots[1].center, egui::pos2(18., 14.));
        assert_eq!(dots[2].center, egui::pos2(30., 14.));
        assert_eq!(dots[2].fill, Color32::WHITE);
        assert_eq!(dots[3].fill, Color32::from_rgb(24, 125, 231));
        let text: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!(text, ["A"]);
    }
}
