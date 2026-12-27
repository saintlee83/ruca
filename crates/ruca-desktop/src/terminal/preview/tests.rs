use super::*;
use std::num::NonZeroU16;

fn parser(rows: u16, cols: u16) -> ruca_terminal::Parser {
    ruca_terminal::Parser::new(
        NonZeroU16::new(rows).unwrap(),
        NonZeroU16::new(cols).unwrap(),
        50,
    )
}

fn drawn(screen: &Screen) -> String {
    let ctx = Context::default();
    crate::configure_style(&ctx);
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let (held, mut shown) = Default::default();
            grid(ui, screen, &held, &mut shown, vec2(350., 260.));
        });
    });
    frame
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect()
}

#[test]
fn preview_uses_current_output_without_scrolling_resizing_or_consuming_a_partial_escape() {
    let mut p = parser(2, 20);
    p.process(b"history\r\nprior\r\n\x1b[33mlive");
    p.screen_mut().set_scrollback(1);
    p.process(b"\x1b[38;2;6");
    let before = (
        p.screen().contents(),
        p.screen().scrollback(),
        p.screen().cursor_position(),
        p.screen().size(),
    );
    let text = drawn(p.screen());
    assert!(
        text.contains("priorlive") && !text.contains("history"),
        "{text}"
    );
    assert_eq!(
        before,
        (
            p.screen().contents(),
            p.screen().scrollback(),
            p.screen().cursor_position(),
            p.screen().size()
        )
    );
    p.process(b";9;32mZ");
    assert!(drawn(p.screen()).contains("liveZ"));
    assert_eq!(
        p.screen().live_cell(1, 4).unwrap().fgcolor(),
        ruca_terminal::Color::Rgb(6, 9, 32)
    );
    p.process("\x1b[?1049h\x1b[H한글".as_bytes());
    assert!(p.screen().alternate_screen());
    let text = drawn(p.screen());
    assert!(text.contains("한글") && !text.contains("live"));
    assert!(p.screen().alternate_screen());
}

#[test]
fn a_large_preview_stays_bounded_and_follows_the_cursor() {
    let mut p = parser(100, 220);
    p.process(b"\x1b[99;220H");
    for size in [Vec2::ZERO, vec2(68., 50.), vec2(20000., 20000.)] {
        let c = Crop::new(p.screen(), size, vec2(8., 16.));
        assert!(c.cols <= 160 && c.rows <= 60);
        assert!((c.top..c.top + c.rows).contains(&98));
        assert!((c.left..c.left + c.cols).contains(&219));
    }
}
