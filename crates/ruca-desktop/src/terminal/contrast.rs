//! xterm.js's minimum contrast, which Orca uses: a text color too close to its background moves
//! toward black or white until it can be read. Backgrounds stay as they are.
use crate::diff::ink::contrast;
use eframe::egui::{
    Color32, Context,
    cache::{ComputerMut, FrameCache},
};

/// Orca's Automatic: enough for white text on a light background, and on a dark one for text
/// that all but vanishes in it.
pub(super) fn automatic(background: Color32) -> f32 {
    if contrast(background, Color32::BLACK) > contrast(background, Color32::WHITE) {
        4.5
    } else {
        3.0
    }
}

/// Box-drawing, block and Powerline characters continue the backgrounds beside them, so
/// xterm.js leaves their colors alone.
pub(super) fn joins(text: &str) -> bool {
    text.starts_with(|c| matches!(c, '\u{2500}'..='\u{259f}' | '\u{e0a4}'..='\u{e0d6}'))
}

#[derive(Default)]
struct Raise;

/// The text's color, its background's, and the bits of the contrast wanted.
type Pair = (Color32, Color32, u32);

impl ComputerMut<Pair, Color32> for Raise {
    fn compute(&mut self, (text, back, ratio): Pair) -> Color32 {
        raised(text, back, f32::from_bits(ratio))
    }
}

/// Worked out when the pair first shows and kept for as long as it is on the screen.
pub(super) fn readable(ctx: &Context, text: Color32, back: Color32, ratio: f32) -> Color32 {
    ctx.memory_mut(|m| {
        m.caches
            .cache::<FrameCache<Color32, Raise>>()
            .get((text, back, ratio.to_bits()))
    })
}

fn raised(text: Color32, back: Color32, ratio: f32) -> Color32 {
    if contrast(text, back) >= ratio {
        return text;
    }
    let darker = contrast(text, Color32::BLACK) < contrast(back, Color32::BLACK);
    let near = moved(text, back, ratio, darker);
    if contrast(near, back) >= ratio {
        return near;
    }
    // Not even black or white is enough on the text's own side.
    let far = moved(text, back, ratio, !darker);
    if contrast(near, back) > contrast(far, back) {
        near
    } else {
        far
    }
}

fn moved(mut text: Color32, back: Color32, ratio: f32, darker: bool) -> Color32 {
    let end = if darker {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let step = |c: u8| {
        if darker {
            c - c.div_ceil(10)
        } else {
            c + (255 - c).div_ceil(10)
        }
    };
    while text != end && contrast(text, back) < ratio {
        text = Color32::from_rgb(step(text.r()), step(text.g()), step(text.b()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::super::{Colors, Found, Marks, paint, rgb};
    use super::*;
    use eframe::egui::{self, Pos2, cache::CacheTrait};
    use std::num::NonZeroU16;

    const LIGHT: Color32 = Color32::from_rgb(0xfa, 0xfa, 0xfa);
    const DARK: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x1e);

    #[test]
    fn text_moves_only_as_far_as_it_takes_and_to_the_side_that_can_be_read() {
        assert_eq!((automatic(LIGHT), automatic(DARK)), (4.5, 3.0));
        for (text, back) in [
            (Color32::WHITE, LIGHT),
            (Color32::from_rgb(0xe5, 0xe5, 0x10), LIGHT),
            (Color32::BLACK, DARK),
            (Color32::from_rgb(0x20, 0x20, 0x60), DARK),
        ] {
            let ratio = automatic(back);
            let seen = raised(text, back, ratio);
            assert!(contrast(seen, back) >= ratio, "{text:?} on {back:?}");
            // A tenth less would not have been enough.
            assert!(contrast(seen, back) < ratio * 1.4, "{seen:?} on {back:?}");
        }
        // White on white can only become darker, and black on black lighter.
        assert!(raised(Color32::WHITE, LIGHT, 4.5).r() < 0x80);
        assert!(raised(Color32::BLACK, DARK, 3.0).r() > 0x50);
        // What can be read is left alone, and no contrast at all asks for nothing.
        let red = Color32::from_rgb(0xcd, 0x31, 0x31);
        assert_eq!(raised(red, DARK, 3.0), red);
        assert_eq!(raised(DARK, DARK, 1.0), DARK);
        // More than there is ends at the better of black and white.
        assert_eq!(raised(Color32::GRAY, LIGHT, 21.0), Color32::BLACK);
        assert_eq!(raised(Color32::GRAY, DARK, 21.0), Color32::WHITE);
    }

    fn frame(ctx: &Context, text: &str, colors: &Colors, marked: bool) -> Vec<(String, Color32)> {
        let rows = NonZeroU16::new(4).unwrap();
        let mut parser = ruca_terminal::Parser::new(rows, NonZeroU16::new(90).unwrap(), 0);
        parser.process(text.as_bytes());
        let found = Found::new("found", false, false);
        let marks = Marks {
            selection: marked.then_some(((1, 0), (1, 89))),
            find: marked.then_some(&found),
            active: None,
        };
        let output = ctx.run(Default::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let cell = egui::vec2(9., 18.);
            let font = egui::FontId::monospace(14.);
            paint(
                &painter,
                Pos2::ZERO,
                cell,
                &font,
                parser.screen(),
                &marks,
                colors,
            );
        });
        let shapes = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => {
                let format = &text.galley.job.sections[0].format;
                Some((text.galley.text().to_owned(), format.color))
            }
            _ => None,
        });
        shapes.collect()
    }

    fn colors(background: Color32, contrast: f32, bold_bright: bool) -> Colors {
        Colors {
            background,
            foreground: Color32::GRAY,
            cursor: Color32::GRAY,
            selection: Color32::from_gray(0xaa),
            ansi: crate::terminal_themes::BUILT_IN[0].ansi,
            contrast,
            bold_bright,
        }
    }

    #[test]
    fn a_grid_raises_text_and_leaves_shapes_selections_and_matches() {
        let ctx = Context::default();
        let white = Color32::from_rgb(250, 250, 250);
        // Text, a line, a block, dim text, inverse text and an underlined gap; then what is
        // selected, and what was searched for.
        let text = "\x1b[38;2;250;250;250mt─█\x1b[2md\x1b[22;7mi\r\n\x1b[27ms\r\nfound";
        for (background, ratio) in [(LIGHT, 4.5), (DARK, 21.0)] {
            let drawn = frame(&ctx, text, &colors(background, ratio, false), true);
            let ink = |c: &str| drawn.iter().find(|(text, _)| text == c).unwrap().1;
            for shape in ["─", "█"] {
                assert_eq!(ink(shape), white);
            }
            assert_eq!(ink("s"), Color32::GRAY);
            assert_eq!(ink("f"), Color32::WHITE);
            let seen = |back, c, ratio| contrast(ink(c), back) >= ratio;
            if background == LIGHT {
                assert!(seen(LIGHT, "t", 4.5) && !seen(LIGHT, "d", 4.5));
                assert!(seen(LIGHT, "d", 2.25));
                assert!(seen(white, "i", 4.5));
            } else {
                assert_eq!((ink("t"), ink("i")), (Color32::WHITE, Color32::BLACK));
            }
            // Turned off, each keeps its own.
            let off = frame(&ctx, text, &colors(background, 1.0, false), true);
            let ink = |c: &str| off.iter().find(|(text, _)| text == c).unwrap().1;
            assert_eq!((ink("t"), ink("i")), (white, background));
            assert_eq!(ink("d"), white.gamma_multiply(0.65));
        }
    }

    #[test]
    fn a_pair_is_worked_out_once_however_many_cells_have_it() {
        let ctx = Context::default();
        let cached = |ctx: &Context| {
            ctx.memory_mut(|m| CacheTrait::len(m.caches.cache::<FrameCache<Color32, Raise>>()))
        };
        // 180 cells in two colors, then 90 in 24-bit colors of their own.
        let pair = "\x1b[97mab\x1b[93mab".repeat(45);
        for _ in 0..3 {
            frame(&ctx, &pair, &colors(LIGHT, 4.5, false), false);
            assert_eq!(cached(&ctx), 2);
        }
        let own: String = (0..90)
            .map(|i| format!("\x1b[38;2;200;200;{i}mx"))
            .collect();
        frame(&ctx, &own, &colors(LIGHT, 4.5, false), false);
        assert_eq!(cached(&ctx), 90);
        // What is off the screen is forgotten.
        frame(&ctx, "", &colors(LIGHT, 4.5, false), false);
        frame(&ctx, "", &colors(LIGHT, 4.5, false), false);
        assert_eq!(cached(&ctx), 0);
    }

    #[test]
    fn bold_text_takes_the_bright_version_of_its_color_and_nothing_else_does() {
        let ctx = Context::default();
        let text = "\x1b[31ma\x1b[1mb\x1b[7mc\x1b[27;93md\x1b[38;5;34me\x1b[38;2;1;2;3mf\x1b[39mg";
        let named = |index: usize| rgb(crate::terminal_themes::BUILT_IN[0].ansi[index]);
        for (on, bold) in [(true, named(9)), (false, named(1))] {
            let drawn = frame(&ctx, text, &colors(DARK, 1.0, on), false);
            let ink = |c: &str| drawn.iter().find(|(text, _)| text == c).unwrap().1;
            assert_eq!((ink("a"), ink("b")), (named(1), bold));
            // Behind inverse text is the color it had, and it is drawn in the background's.
            assert_eq!(ink("c"), DARK);
            assert_eq!(ink("d"), named(11));
            assert_eq!(ink("e"), Color32::from_rgb(0, 175, 0));
            assert_eq!(ink("f"), Color32::from_rgb(1, 2, 3));
            assert_eq!(ink("g"), Color32::GRAY);
        }
    }

    #[test]
    fn characters_that_draw_shapes_are_told_from_text() {
        for shape in ["─", "█", "░", "\u{e0b0}", "\u{e0a4}"] {
            assert!(joins(shape), "{shape}");
        }
        for text in ["a", "한", "⠿", "\u{f179}", ""] {
            assert!(!joins(text), "{text}");
        }
    }
}
