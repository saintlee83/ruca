use super::*;
use ruca_terminal::{Callbacks, Parser, PictureString};
use std::num::NonZeroU16;
use std::time::{Duration, Instant};

struct Held(Pictures);

impl Callbacks for Held {
    fn picture(&mut self, screen: &mut Screen, kind: PictureString, data: Vec<u8>) {
        self.0.print(screen, kind, data);
    }
}

const CELL: Vec2 = Vec2::new(10.0, 20.0);
const AT: Pos2 = Pos2::new(100.0, 50.0);
const ANSI: [u32; 16] = [0x102030; 16];

fn terminal(output: &str) -> Parser<Held> {
    let mut pictures = Pictures::for_window();
    pictures.set_cell(Some(CELL.into()));
    let n = |size| NonZeroU16::new(size).unwrap();
    let mut terminal = Parser::new_with_callbacks(n(6), n(20), 50, Held(pictures));
    terminal.process(output.as_bytes());
    terminal
}

/// A picture of kitty's protocol in one color, `width` by `height` points.
fn kitty(command: &str, width: u32, height: u32) -> String {
    use base64::Engine;
    let pixels = [255, 0, 0, 128].repeat((width * height) as usize);
    let data = base64::engine::general_purpose::STANDARD.encode(pixels);
    format!("\x1b_G{command},s={width},v={height};{data}\x1b\\")
}

fn frame(
    ctx: &Context,
    shown: &mut Shown,
    terminal: &Parser<Held>,
    crop: Option<Crop>,
    time: f64,
) -> Layer {
    let mut layer = None;
    let input = egui::RawInput {
        time: Some(time),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        let held = (terminal.screen(), &terminal.callbacks().0);
        layer = Some(shown.layer(ctx, held, crop, (AT, CELL), &ANSI));
    });
    layer.unwrap()
}

/// The frame once everything in view is decoded.
fn drawn(ctx: &Context, shown: &mut Shown, terminal: &Parser<Held>, crop: Option<Crop>) -> Layer {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let layer = frame(ctx, shown, terminal, crop, 0.0);
        if shown.decoding.is_none() {
            return layer;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The bounds of each rectangle that is drawn.
fn places<'a>(meshes: impl IntoIterator<Item = &'a Mesh>) -> Vec<Rect> {
    let corners = meshes.into_iter().flat_map(|mesh| mesh.vertices.chunks(4));
    corners
        .map(|corners| Rect::from_points(&corners.iter().map(|v| v.pos).collect::<Vec<_>>()))
        .collect()
}

fn over(layer: &Layer) -> Vec<Rect> {
    places(layer.over.iter().map(|mesh| &**mesh))
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height))
}

#[test]
fn a_picture_is_decoded_beside_the_frames_and_drawn_where_its_cells_are() {
    let ctx = Context::default();
    let mut shown = Shown::default();
    let mut terminal = terminal(&format!("ab{}", kitty("a=T", 25, 30)));
    // The first frame has nothing to draw yet, and does not wait for it.
    assert!(
        frame(&ctx, &mut shown, &terminal, None, 0.0)
            .over
            .is_empty()
    );
    let layer = drawn(&ctx, &mut shown, &terminal, None);
    assert_eq!(
        over(&layer),
        [rect(120., 50., 25., 20.), rect(120., 70., 25., 10.)]
    );
    let textures = |shown: &Shown| {
        let all = shown.textures.values();
        all.filter(|(_, texture)| texture.is_some()).count()
    };
    assert_eq!((layer.over.len(), textures(&shown)), (1, 1));
    // A part of the picture is a part of its texture, without a gap between the rows.
    let edges: Vec<_> = layer.over[0].vertices.iter().map(|v| v.uv.y).collect();
    assert!(
        edges.iter().any(|y| (y - 2.0 / 3.0).abs() < 1e-5),
        "{edges:?}"
    );

    // Text over it takes its cells, and scrolling takes it along.
    terminal.process(b"\x1b[1;4Hx\x1b[6;1H\n");
    let layer = drawn(&ctx, &mut shown, &terminal, None);
    assert_eq!(over(&layer), [rect(120., 50., 25., 10.)]);
    terminal.screen_mut().set_scrollback(1);
    let layer = drawn(&ctx, &mut shown, &terminal, None);
    assert_eq!(
        over(&layer),
        [
            rect(120., 50., 10., 20.),
            rect(140., 50., 5., 20.),
            rect(120., 70., 25., 10.)
        ]
    );
    // A preview shows the live screen, from its corner on.
    let crop = Crop {
        top: 0,
        left: 1,
        rows: 3,
        cols: 9,
    };
    let layer = drawn(&ctx, &mut shown, &terminal, Some(crop));
    assert_eq!(over(&layer), [rect(110., 50., 25., 10.)]);

    // Its texture goes with it, also where the pane is not drawn.
    terminal.process(b"\x1bc");
    shown.forget();
    assert_eq!(shown.textures.len(), 0);
    terminal.process(kitty("a=T,z=-1", 25, 30).as_bytes());
    let layer = drawn(&ctx, &mut shown, &terminal, None);
    let mut under: Vec<_> = layer.under.iter().map(|(row, _)| *row).collect();
    under.sort_unstable();
    assert_eq!((layer.over.len(), under), (0, vec![0, 1]));

    // Turned off, nothing is drawn, even before the session heard of it.
    let mut prefs = theme::terminal_prefs(&ctx);
    prefs.feel.inline_images = false;
    theme::set_terminal_prefs(&ctx, prefs);
    let layer = frame(&ctx, &mut shown, &terminal, None, 0.0);
    assert!(layer.under.is_empty() && told(&ctx).is_none());
}

#[test]
fn a_broken_picture_is_tried_once_and_an_animation_stands_still() {
    use base64::Engine;
    let ctx = Context::default();
    let mut shown = Shown::default();
    let broken = "\x1b_Ga=T,f=100;iVBORw0KGgoAAAANSUhEUgAAAAoAAAAKAAAA\x1b\\";
    let terminal = terminal(broken);
    assert_eq!(terminal.screen().pictures(false).count(), 1);
    for _ in 0..3 {
        assert!(drawn(&ctx, &mut shown, &terminal, None).over.is_empty());
        assert_eq!(shown.textures.len(), 1);
    }
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        let frame =
            |red| image::Frame::new(image::RgbaImage::from_pixel(9, 9, [red, 0, 0, 255].into()));
        encoder.encode_frames([frame(200), frame(10)]).unwrap();
    }
    let data = base64::engine::general_purpose::STANDARD.encode(gif);
    let terminal = super::tests::terminal(&format!("\x1b]1337;File=inline=1:{data}\x07"));
    assert_eq!(drawn(&ctx, &mut shown, &terminal, None).over.len(), 1);
    let mut asked = false;
    for _ in 0..3 {
        frame(&ctx, &mut shown, &terminal, None, 0.0);
        asked = ctx.has_requested_repaint();
    }
    assert!(!asked);
}

#[test]
fn the_picture_before_stays_until_the_next_one_is_there() {
    let ctx = Context::default();
    let mut shown = Shown::default();
    let picture = kitty("a=T,i=1,C=1", 25, 30);
    let mut terminal = terminal(&picture);
    let first = over(&drawn(&ctx, &mut shown, &terminal, None));
    terminal.process(picture.as_bytes());
    let layer = frame(&ctx, &mut shown, &terminal, None, 0.1);
    assert_eq!(over(&layer), first);
    assert_eq!(over(&drawn(&ctx, &mut shown, &terminal, None)), first);
    // Not for long, and not where something else stands now.
    terminal.process(picture.as_bytes());
    shown.decoding = Some(Job::start(&ctx, || {
        std::thread::sleep(Duration::from_secs(5));
        Ok(Vec::new())
    }));
    assert!(
        !frame(&ctx, &mut shown, &terminal, None, 0.2)
            .over
            .is_empty()
    );
    assert!(
        frame(&ctx, &mut shown, &terminal, None, 0.3)
            .over
            .is_empty()
    );
    terminal.process(b"\x1b[6;1H\n");
    assert!(
        frame(&ctx, &mut shown, &terminal, None, 0.2)
            .over
            .is_empty()
    );
}

#[test]
fn placeholders_show_the_cells_they_name_and_are_no_text() {
    let ctx = Context::default();
    let mut shown = Shown::default();
    // Two rows of two cells. The second cell of each says nothing about itself.
    let held = "\u{10eeee}\u{305}\u{10eeee}";
    let next = "\u{10eeee}\u{30d}\u{305}\u{10eeee}";
    let output = format!(
        "{}\x1b[38;5;7m\r\n  {held}\x1b[39m\r\n\u{10eeee} \x1b[38;2;0;0;7m{next}x\x1b[38;5;9m\u{10eeee}",
        kitty("a=T,i=7,U=1,c=2,r=2", 20, 40)
    );
    let terminal = terminal(&output);
    let layer = drawn(&ctx, &mut shown, &terminal, None);
    assert_eq!(
        over(&layer),
        [
            rect(120., 70., 10., 20.),
            rect(130., 70., 10., 20.),
            rect(120., 90., 10., 20.),
            rect(130., 90., 10., 20.)
        ]
    );
    let bottom = &layer.over[0].vertices[8..12];
    assert_eq!(
        (bottom[0].uv, bottom[3].uv),
        (egui::pos2(0.0, 0.5), egui::pos2(0.5, 1.0))
    );
    assert!(holds_place(held) && !holds_place("x"));
    let copied = format!("a{next}e\u{301}\u{10eeee}\u{305}\u{305}\u{305}\u{305}b");
    assert_eq!(without_places(copied), "ae\u{301}\u{305}b");
    assert_eq!(without_places("e\u{305}".into()), "e\u{305}");
    assert!(MARKS.is_sorted() && mark('\u{305}') == Some(0) && mark('a').is_none());
}
