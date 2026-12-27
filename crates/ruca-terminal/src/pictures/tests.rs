use super::*;
use std::num::NonZeroU16;
use std::time::{Duration, Instant};
use vt100::{Callbacks, Parser};

/// A terminal that knows pictures, and what it answered.
struct Terminal(Pictures, String);

impl Callbacks for Terminal {
    fn picture(&mut self, screen: &mut Screen, kind: PictureString, data: Vec<u8>) {
        self.1 += &self.0.print(screen, kind, data);
    }
    fn unhandled_csi(
        &mut self,
        screen: &mut Screen,
        prefix: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        op: char,
    ) {
        self.1 += &self.0.csi(screen, prefix, second, params, op);
    }
    fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
        self.1 += &self.0.osc(params);
    }
    fn terminal_reset(&mut self, _: &mut Screen) {
        self.0.reset();
    }
}

const CELL: [f32; 2] = [10.0, 20.0];

fn made(mut pictures: Pictures, cell: Option<[f32; 2]>) -> Parser<Terminal> {
    pictures.set_cell(cell);
    let n = |size| NonZeroU16::new(size).unwrap();
    let terminal = Terminal(pictures, String::new());
    Parser::new_with_callbacks(n(6), n(20), 50, terminal)
}

/// A window after this output.
fn window(output: impl AsRef<[u8]>) -> Parser<Terminal> {
    let mut window = made(Pictures::for_window(), Some(CELL));
    window.process(output.as_ref());
    window
}

/// The cells with a picture: the row, the first column, how many, and which of the picture's.
fn shown(terminal: &Parser<Terminal>) -> Vec<(u16, u16, u16, (u16, u16))> {
    let strips = terminal.screen().pictures(false);
    let strips = strips.filter(|(_, strip)| Picture::of(strip).unwrap().image().is_some());
    let mut shown: Vec<_> = strips
        .map(|(row, strip)| (row, strip.col, strip.cols, strip.cell))
        .collect();
    shown.sort_unstable();
    shown
}

fn answers(terminal: &mut Parser<Terminal>) -> String {
    std::mem::take(&mut terminal.callbacks_mut().1)
}

/// What two terminals must agree on, though only one of them draws.
fn text(terminal: &Parser<Terminal>) -> (String, (u16, u16), usize, String) {
    let screen = terminal.screen();
    (
        screen.contents(),
        screen.cursor_position(),
        screen.scrolled_rows(),
        terminal.callbacks().1.clone(),
    )
}

/// The start of a PNG, as much as its size needs.
fn png(width: u32, height: u32) -> String {
    let header = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    BASE64.encode(
        [
            &header[..],
            &width.to_be_bytes(),
            &height.to_be_bytes(),
            &[0; 9],
        ]
        .concat(),
    )
}

fn iterm(arguments: &str, width: u32, height: u32) -> String {
    format!("\x1b]1337;File={arguments}:{}\x07", png(width, height))
}

fn kitty(command: &str, data: &str) -> String {
    format!("\x1b_G{command};{data}\x1b\\")
}

/// 25 by 6 points with Sixel: three cells in one row.
const SIXEL: &str = "\x1bP0;1q\"1;1;25;6#1!25~\x1b\\";

#[test]
fn every_protocol_is_read_however_its_output_is_split() {
    let data = png(40, 30);
    let (first, second) = data.split_at(20);
    let output = [
        "one ",
        SIXEL,
        " two\r\n",
        &iterm("name=eA==;inline=1", 40, 30),
        "three\x1b[31m red\x1b]0;title\x07\r\n",
        "\x1b]1337;MultipartFile=inline=1;width=2\x07\x1b]1337;FilePart=",
        first,
        "\x07\x1b]1337;FilePart=",
        second,
        "\x1b\\\x1b]1337;FileEnd\x07",
        &kitty("a=T,f=100,i=7,m=1", first),
        &kitty("m=0", second),
        "four\x1bPq?\x1b[1m five \u{d55c}",
        "\x1b_Gi=8,a=q,s=1,v=1,f=24;AAAA\x1b\\",
    ]
    .concat();
    let whole = window(&output);
    assert_eq!(
        whole.screen().contents(),
        "one  two\n\n    three red\n\n      four five \u{d55c}"
    );
    assert_eq!(
        answers(&mut window(&output)),
        "\x1b_Gi=7;OK\x1b\\\x1b_Gi=8;OK\x1b\\"
    );
    assert_eq!(shown(&whole).len(), 5, "{:?}", shown(&whole));
    for at in 0..output.len() {
        let mut split = window(&output[..0]);
        split.process(&output.as_bytes()[..at]);
        split.process(&output.as_bytes()[at..]);
        assert_eq!(text(&split), text(&whole), "{at}");
        assert_eq!(shown(&split), shown(&whole), "{at}");
    }
    let mut single = window("");
    output.bytes().for_each(|b| single.process(&[b]));
    assert_eq!(
        (text(&single), shown(&single)),
        (text(&whole), shown(&whole))
    );
    // The owner of the session keeps no picture, and is in step.
    let mut owner = made(Pictures::default(), Some(CELL));
    owner.process(output.as_bytes());
    assert_eq!(text(&owner), text(&whole));
    assert_eq!((shown(&owner), owner.callbacks().0.kept.len()), (vec![], 0));
}

#[test]
fn a_picture_takes_cells_and_leaves_the_cursor_as_its_protocol_wants() {
    for (output, cells, cursor) in [
        // Sixel: in the last row, where the picture started. A line feed goes below it.
        (format!("ab{SIXEL}"), vec![(0, 2, 3, (0, 0))], (0, 2)),
        // With DECSDM at the top left, and the cursor stays.
        (
            format!("\r\nab\x1b[?80h{SIXEL}"),
            vec![(0, 0, 3, (0, 0))],
            (1, 2),
        ),
        (
            format!("\x1b[?80h\x1b[?80lab{SIXEL}"),
            vec![(0, 2, 3, (0, 0))],
            (0, 2),
        ),
        // iTerm2 and kitty: behind the picture.
        (
            format!("ab{}", iterm("inline=1", 25, 25)),
            vec![(0, 2, 3, (0, 0)), (1, 2, 3, (1, 0))],
            (1, 5),
        ),
        (
            format!("ab{}", kitty("a=T,f=100", &png(20, 40))),
            vec![(0, 2, 2, (0, 0)), (1, 2, 2, (1, 0))],
            (1, 4),
        ),
        (
            format!("ab{}", kitty("a=T,f=100,C=1,c=4,r=1", &png(20, 40))),
            vec![(0, 2, 4, (0, 0))],
            (0, 2),
        ),
        // A picture that is not to be shown takes nothing.
        (format!("ab{}", iterm("inline=0", 25, 25)), vec![], (0, 2)),
        (
            format!("ab{}", kitty("a=t,i=1,f=100", &png(20, 40))),
            vec![],
            (0, 2),
        ),
    ] {
        let window = window(&output);
        assert_eq!(shown(&window), cells, "{output:?}");
        assert_eq!(window.screen().cursor_position(), cursor, "{output:?}");
    }
    // Where a region scrolls, the cursor stays in it, or above it.
    let tall = kitty("a=T,f=100,C=1,c=1,r=9", &png(9, 9));
    for (row, after) in [(5, 2), (3, 2), (2, 1)] {
        let window = window(format!("\x1b[3;5r\x1b[{row}H{tall}"));
        assert_eq!(window.screen().cursor_position(), (after, 0), "{row}");
    }
    // At the last column it is cut, and the next character stands in the next row.
    let edge = window(format!("\x1b[1;19H{}x", iterm("inline=1", 40, 20)));
    assert_eq!(shown(&edge), [(0, 18, 2, (0, 0))]);
    assert_eq!(edge.screen().contents(), "\nx");
}

#[test]
fn arguments_say_how_large_a_picture_is() {
    let size =
        |width, height, keep| resized([100.0, 50.0], [width, height], keep, CELL, [20.0, 6.0]);
    for (width, height, keep, expected) in [
        (None, None, true, [100.0, 50.0]),
        (Some("auto"), Some("auto"), true, [100.0, 50.0]),
        (Some("4"), None, true, [40.0, 20.0]),
        (Some("50%"), None, true, [100.0, 50.0]),
        (Some("30px"), Some("auto"), true, [30.0, 15.0]),
        (None, Some("5"), true, [200.0, 100.0]),
        (Some("4"), Some("4"), false, [40.0, 80.0]),
        (Some("4"), Some("4"), true, [40.0, 20.0]),
        (Some("none"), None, true, [100.0, 50.0]),
    ] {
        assert_eq!(
            size(width, height, keep),
            expected,
            "{width:?} {height:?} {keep}"
        );
    }
    // A large one fits on the screen, with a row for what comes next.
    let large = resized([4000.0, 1000.0], [None; 2], true, CELL, [20.0, 6.0]);
    assert_eq!(large, [200.0, 50.0]);
    // kitty: a part of the image, moved inside its first cell, under the text.
    let layout = |command: &str| {
        let output = kitty(&format!("a=T,f=100,{command}"), &png(100, 50));
        let window = window(output);
        let mut strips = window.screen().pictures(false);
        strips.next().map(|(_, strip)| {
            let picture = Picture::of(strip).unwrap();
            (picture.area, picture.part, picture.under_text)
        })
    };
    let whole = [0.0, 0.0, 1.0, 1.0];
    assert_eq!(layout("c=4"), Some(([0.0, 0.0, 4.0, 1.0], whole, false)));
    assert_eq!(
        layout("r=5,z=-1"),
        Some(([0.0, 0.0, 20.0, 5.0], whole, true))
    );
    assert_eq!(
        layout("x=50,y=10,w=20,h=20,X=5,Y=99"),
        Some(([0.5, 0.95, 2.0, 1.0], [0.5, 0.2, 0.2, 0.4], false))
    );
    assert_eq!(layout("x=100"), None);
}

#[test]
fn what_clears_cells_takes_the_picture_from_them() {
    let two = iterm("inline=1", 50, 40);
    let at = |row, cols: &[(u16, u16)]| {
        cols.iter()
            .map(move |(col, count)| (row, *col, *count, (row, *col)))
            .collect::<Vec<_>>()
    };
    for (after, first, second) in [
        ("", &[(0, 5)][..], &[(0, 5)][..]),
        ("\x1b[H\x1b[K", &[], &[(0, 5)]),
        ("\x1b[1;3H\x1b[K", &[(0, 2)], &[(0, 5)]),
        ("\x1b[1;3H\x1b[1K", &[(3, 2)], &[(0, 5)]),
        ("\x1b[1;3H\x1b[2K", &[], &[(0, 5)]),
        ("\x1b[1;3H\x1b[J", &[(0, 2)], &[]),
        ("\x1b[2;2H\x1b[1J", &[], &[(2, 3)]),
        ("\x1b[2J", &[], &[]),
        ("\x1b[1;2H\x1b[2X", &[(0, 1), (3, 2)], &[(0, 5)]),
        ("\x1b[1;2Hx", &[(0, 1), (2, 3)], &[(0, 5)]),
        ("\x1b[1;2H\u{d55c}", &[(0, 1), (3, 2)], &[(0, 5)]),
        // Only text takes cells: the cursor may cross them.
        ("\x1b[H\t\r\n", &[(0, 5)], &[(0, 5)]),
        ("\x1bc", &[], &[]),
        ("\x1b[!p", &[], &[]),
        ("\x1b[?1049h", &[], &[]),
        ("\x1b[?1049h\x1b[2J\x1b[?1049l", &[(0, 5)], &[(0, 5)]),
        ("\x1b_Ga=d\x1b\\", &[(0, 5)], &[(0, 5)]),
    ] {
        let window = window(format!("{two}{after}"));
        let expected = [at(0, first), at(1, second)].concat();
        assert_eq!(shown(&window), expected, "{after:?}");
    }
    // A picture of the other screen is gone when that is left.
    let mut other = window(format!("\x1b[?1049h{two}"));
    assert_eq!(shown(&other).len(), 2);
    other.process(b"\x1b[?1049l\x1b[?47h");
    assert_eq!(shown(&other), []);
    // Rows and cells that move take it with them.
    let mut moved = window(&two);
    moved.process(b"\x1b[1;3H\x1b[2@\x1b[H\x1b[L");
    assert_eq!(
        shown(&moved),
        [(1, 0, 2, (0, 0)), (1, 4, 3, (0, 2)), (2, 0, 5, (1, 0))]
    );
    moved.process(b"\x1b[2;1H\x1b[P\x1b[H\x1b[M");
    assert_eq!(
        shown(&moved),
        [(0, 0, 1, (0, 1)), (0, 3, 3, (0, 2)), (1, 0, 5, (1, 0))]
    );
}

#[test]
fn a_picture_goes_with_its_rows_into_the_scrollback_and_is_freed_with_them() {
    let mut window = window(format!("\x1b[5;1H{}", iterm("inline=1", 20, 80)));
    let cells = |top: u16, rows: std::ops::Range<u16>| {
        let row = |row: u16| (row - top, 0, 2, (row, 0));
        rows.map(row).collect::<Vec<_>>()
    };
    // It needed four rows of six, and there were two.
    assert_eq!(window.screen().scrolled_rows(), 2);
    let moved = |rows: std::ops::Range<u16>, down: u16| {
        rows.map(|row| (row + down, 0, 2, (row, 0)))
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(&window), moved(0..4, 2));
    window.process(b"\r\n\r\n\r\n");
    assert_eq!(shown(&window), cells(1, 1..4));
    window.process(&b"\r\n".repeat(10));
    assert_eq!(shown(&window), []);
    window.screen_mut().set_scrollback(11);
    assert_eq!(shown(&window), moved(0..4, 0));
    let image = window.callbacks().0.kept[0].image.clone();
    window.process(&b"\r\n".repeat(60));
    assert_eq!(image.strong_count(), 0);
}

#[test]
fn a_picture_stays_with_its_text_when_the_width_changes() {
    let n = |size| NonZeroU16::new(size).unwrap();
    // It stands in the second row of a line, which goes on behind it.
    let line = "a".repeat(21);
    let mut window = window(format!("{line}{}bcd\r\nend", iterm("inline=1", 30, 20)));
    assert_eq!(shown(&window), [(1, 1, 3, (0, 0))]);
    window.screen_mut().set_size(n(6), n(12));
    assert_eq!(shown(&window), [(1, 9, 3, (0, 0))]);
    window.screen_mut().set_size(n(6), n(9));
    assert_eq!(shown(&window), [(2, 3, 3, (0, 0))]);
    window.screen_mut().set_size(n(6), n(20));
    assert_eq!(shown(&window), [(1, 1, 3, (0, 0))]);
    // A row that ends in the middle of it takes a part of it along.
    window.screen_mut().set_size(n(6), n(11));
    assert_eq!(shown(&window), [(1, 10, 1, (0, 0)), (2, 0, 2, (0, 1))]);
    window.screen_mut().set_size(n(6), n(20));
    assert_eq!(shown(&window), [(1, 1, 1, (0, 0)), (1, 2, 2, (0, 1))]);
    // Without text in its row it stands still, and shows again what did not fit.
    let mut window = super::tests::window(iterm("inline=1", 100, 40));
    window.screen_mut().set_size(n(6), n(4));
    window.screen_mut().set_size(n(6), n(20));
    assert_eq!(shown(&window), [(0, 0, 10, (0, 0)), (1, 0, 10, (1, 0))]);
    // Its rows below the cursor are no blank rows, which a new width may take away.
    let mut window = super::tests::window(kitty("a=T,f=100,C=1,c=4,r=3", &png(40, 60)));
    assert_eq!(window.screen().cursor_position(), (0, 0));
    window.screen_mut().set_size(n(6), n(12));
    let rows = [(0, 0, 4, (0, 0)), (1, 0, 4, (1, 0)), (2, 0, 4, (2, 0))];
    assert_eq!(shown(&window), rows);
}

#[test]
fn a_snapshot_keeps_the_pictures_beside_the_same_text() {
    let output = format!("$ show\r\n{}\r\n$ ", iterm("inline=1", 30, 40));
    let mut window = window(&output);
    let before = shown(&window);
    assert_eq!(before.len(), 2);
    let snapshot = window.screen().state_formatted();
    window.process_snapshot(snapshot.as_bytes());
    assert_eq!(shown(&window), before);
    // After output that the window missed it shows something else.
    let mut later = super::tests::window(&output);
    later.process(b"ls");
    window.process_snapshot(later.screen().state_formatted().as_bytes());
    assert_eq!(window.screen().contents(), later.screen().contents());
    assert_eq!(shown(&window), []);
    // Clearing a pane that shows nothing else does take it away.
    let mut window = super::tests::window(SIXEL);
    assert_eq!(shown(&window).len(), 1);
    crate::clear(&mut window);
    assert_eq!(shown(&window), []);
    // One that arrives in the middle of a picture does not end it.
    let mut window = super::tests::window("");
    let picture = iterm("inline=1", 30, 40);
    let (start, end) = picture.split_at(60);
    window.process(start.as_bytes());
    window.process_snapshot(b"\x1b[H\x1b[J");
    window.process(end.as_bytes());
    assert_eq!(
        (shown(&window).len(), window.screen().contents()),
        (2, String::new())
    );
}

#[test]
fn a_picture_whose_start_is_missing_shows_no_rubbish() {
    let long = BASE64.encode([7; 9000]);
    let start = window("");
    let after = |rest: &str| {
        let mut window = window("before ");
        window.callbacks_mut().0.drop_partial();
        window.drop_partial_sequence(rest.as_bytes());
        window.process(rest.as_bytes());
        assert_eq!(shown(&window), shown(&start), "{rest:?}");
        window.screen().contents()
    };
    for (rest, text) in [
        ("QUJD+/==\x07after", "before after"),
        ("QUJD+/==\x1b\\after", "before after"),
        ("#1!5~$-\x1b\\after", "before after"),
        ("make: done", "before make: done"),
        ("word\x1b[1m next", "before word next"),
        ("", "before "),
        (&long, "before "),
        (&format!("{long}\x07after"), "before after"),
        (&format!("{long} after"), "before  after"),
        // A list of words is no picture, not even with a bell at its end.
        ("one\r\ntwo\r\n", "before one\ntwo"),
        ("one\r\ntwo\r\n\x07", "before one\ntwo"),
        ("one\r\ntwo\x1b[1m three", "before one\ntwo three"),
        ("QUJD\r\nQUJD\r\n\x1b\\after", "before after"),
    ] {
        assert_eq!(after(rest), text, "{:?}", &rest[..rest.len().min(20)]);
    }
}

#[test]
fn a_broken_string_hides_what_it_did_before_there_were_pictures() {
    for start in [
        "\x1bPq#1~",
        "\x1b_Ga=T,f=100;iVBO",
        "\x1b]1337;File=inline=1:iVBO",
    ] {
        for next in [
            "\x1b[1mthe rest",
            "\x18the rest",
            // Another program printed something between the parts of the data.
            "warning: \u{ac00}\r\nQUJDQUJD\x1b\\the rest",
        ] {
            let window = window(format!("{start}{next}"));
            assert_eq!(
                window.screen().contents().trim(),
                "the rest",
                "{start:?} {next:?}"
            );
            assert_eq!(answers(&mut { window }), "");
        }
    }
    // A string in a string ends the first one.
    let nested = format!("\x1b_Ga=T,f=100;iVBO{SIXEL}\r\nafter");
    let window = window(nested);
    assert_eq!(shown(&window), [(0, 0, 3, (0, 0))]);
    assert_eq!(window.screen().contents(), "\nafter");
}

#[test]
fn the_limits_hold() {
    let end = "after";
    // Sizes that nobody can show, from a few bytes.
    for picture in [
        "\x1bPq\"1;1;99999;99999~\x1b\\".to_owned(),
        "\x1bPq!99999999~\x1b\\".to_owned(),
        "\x1bPq\"1;1;4000;4000~\x1b\\".to_owned(),
        iterm("inline=1", u32::MAX, u32::MAX),
        iterm("inline=1", 0, 7),
        iterm("inline=1;width=4000000000", 9, 9),
        iterm("inline=1;width=99999999999999999999", 0, 0),
        iterm("inline=1;height=50000000%", 9, 9),
        kitty("a=T,f=100", &png(3000, 3000)),
        kitty("a=T,s=4294967295,v=4294967295", "AAAA"),
        kitty("a=T,s=4000000000,v=4000000000,o=z", "AAAA"),
        kitty("a=T,f=100,c=4294967295,r=4294967295", &png(9, 9)),
        kitty(&format!("a=T,{}", "x=1,".repeat(200)), &png(9, 9)),
    ] {
        let window = window(format!("{picture}{end}"));
        assert_eq!(
            (shown(&window), window.screen().contents()),
            (vec![], end.to_owned())
        );
    }
    // More data than a picture may have, in one string and in many.
    let much = "A".repeat(DATA + 1);
    let header = png(9, 9);
    let mut window = window(format!("\x1b]1337;File=inline=1:{header}{much}\x07{end}"));
    assert_eq!(
        (shown(&window), window.screen().contents()),
        (vec![], end.to_owned())
    );
    let half = &much[..DATA / 2 + 1];
    window.process(format!("\x1b]1337;MultipartFile=inline=1:{header}\x07").as_bytes());
    window.process(kitty("a=T,f=100,m=1", &header).as_bytes());
    for _ in 0..6 {
        window.process(format!("\x1b]1337;FilePart={half}\x07").as_bytes());
        window.process(kitty("m=1", half).as_bytes());
        let pictures = &window.callbacks().0;
        let file = pictures.file.as_ref().map_or(0, |(_, data)| data.len());
        let pending = pictures.kitty.pending.as_ref();
        assert!(file.max(pending.map_or(0, |(_, data)| data.len())) <= DATA + 100);
    }
    window.process(b"\x1b]1337;FileEnd\x07");
    assert_eq!(shown(&window), []);
}

#[test]
fn the_oldest_pictures_make_room() {
    let memory = |window: &Parser<Terminal>| {
        let kept = &window.callbacks().0.kept;
        let live = kept.iter().filter(|kept| kept.image.strong_count() > 0);
        live.map(|kept| kept.cost).sum::<usize>()
    };
    // Four million bytes each.
    let picture = |id: u32| kitty(&format!("a=T,f=100,i={id},c=1,r=1"), &png(1000, 1000));
    let mut window = window("");
    for id in 1..=9 {
        window.process(picture(id).as_bytes());
    }
    let first: Vec<_> = shown(&window).iter().map(|strip| strip.1).collect();
    assert_eq!(first, (1..9).collect::<Vec<u16>>());
    assert_eq!(memory(&window), 32_000_000);
    answers(&mut window);
    // Its number is still known, and showing it draws nothing.
    window.process(b"\x1b_Ga=p,i=1,c=1,r=1\x1b\\");
    assert_eq!(
        (answers(&mut window), shown(&window).len()),
        ("\x1b_Gi=1;OK\x1b\\".into(), 8)
    );
    // Tiny ones are counted too, wherever they stand.
    for id in 0..2000 {
        let command = format!("a=T,f=100,C=1,i={}", id + 1);
        window.process(kitty(&command, &png(1, 1)).as_bytes());
        window.process(format!("{}\x1b[C", kitty("a=T,f=100", &png(1, 1))).as_bytes());
    }
    assert!(memory(&window) <= MEMORY);
    let pictures = &window.callbacks().0;
    assert!(pictures.kept.len() <= MEMORY / LEAST);
    assert_eq!(pictures.kitty.images.len(), 256);
}

#[test]
fn a_few_bytes_do_not_scroll_for_long() {
    let begun = Instant::now();
    let mut window = window("");
    let tall = kitty("a=T,f=100,i=1,c=1,r=65535", &png(1, 1));
    window.process(tall.repeat(100).as_bytes());
    let again = kitty("a=p,i=1,c=1,r=65535", "");
    window.process(again.repeat(20_000).as_bytes());
    // As high as the screen they are cut too, once they scrolled much further than text could.
    let n = |size| NonZeroU16::new(size).unwrap();
    window.set_size(n(200), n(20));
    let again = "\r".to_owned() + &kitty("a=p,i=1,c=1,r=200", "");
    window.process(again.repeat(100).as_bytes());
    let starts = shown(&window).iter().filter(|strip| strip.3.0 == 0).count();
    assert!(starts > 3, "{starts}");
    // One placement of an image keeps a number, not a list without end.
    let kept = &window.callbacks().0.kept;
    assert!(kept.iter().map(|kept| kept.places.len()).sum::<usize>() < 5_000);
    assert!(
        begun.elapsed() < Duration::from_secs(20),
        "{:?}",
        begun.elapsed()
    );
}

#[test]
fn a_few_bytes_do_not_search_through_many_places() {
    let n = |size| NonZeroU16::new(size).unwrap();
    let mut window = made(Pictures::for_window(), Some(CELL));
    window.set_size(n(200), n(200));
    window.process(kitty("a=t,f=100,i=1,q=1", &png(1, 1)).as_bytes());
    // All of them stay on the screen.
    let line = kitty("a=p,i=1,c=1,r=1,q=1", "").repeat(199) + "\r\n";
    window.process(line.repeat(150).as_bytes());
    let places = |window: &Parser<Terminal>| window.callbacks().0.kept[0].places.len();
    assert!(shown(&window).len() >= PLACES);
    assert!((PLACES..PLACES * 4).contains(&places(&window)));
    window.process(kitty("a=d", "").as_bytes());
    assert_eq!((places(&window), shown(&window)), (0, vec![]));
}

#[test]
fn kitty_pictures_without_a_number_are_deleted_with_all_others() {
    let mut window = window(SIXEL);
    let preview = kitty("a=T,f=100,q=2", &png(20, 20));
    for all in ["a=d", "a=d,d=a", "a=d,d=A"] {
        window.process(format!("\x1b[3;1H{preview}{preview}").as_bytes());
        assert_eq!(shown(&window).len(), 3, "{all}");
        window.process(kitty(all, "").as_bytes());
        assert_eq!(shown(&window), [(0, 0, 3, (0, 0))], "{all}");
    }
}

#[test]
fn kitty_pictures_come_in_parts_and_are_shown_moved_and_deleted_by_number() {
    let data = png(20, 20);
    let mut window = window(kitty("a=t,f=100,i=5", &data));
    assert_eq!(
        (answers(&mut window), shown(&window)),
        ("\x1b_Gi=5;OK\x1b\\".into(), vec![])
    );
    let mut says = |output: &str, answer: &str, cells: &[(u16, u16)]| {
        window.process(output.as_bytes());
        assert_eq!(answers(&mut window), answer, "{output:?}");
        let at: Vec<_> = shown(&window)
            .iter()
            .map(|strip| (strip.0, strip.1))
            .collect();
        assert_eq!(at, cells, "{output:?}");
    };
    says(
        "\x1b_Ga=p,i=5,p=2\x1b\\",
        "\x1b_Gi=5,p=2;OK\x1b\\",
        &[(0, 0)],
    );
    // The same place again moves it, another one is added.
    says("\x1b[3;1H\x1b_Ga=p,i=5,p=2,q=1\x1b\\", "", &[(2, 0)]);
    says(
        "\x1b[4;1H\x1b_Ga=p,i=5,p=3,q=1\x1b\\",
        "",
        &[(2, 0), (3, 0)],
    );
    says("\x1b_Ga=d,d=i,i=5,p=2\x1b\\", "", &[(3, 0)]);
    says("\x1b_Ga=d,d=x,x=1\x1b\\", "", &[(3, 0)]);
    says("\x1b_Ga=d,d=I,i=5\x1b\\", "", &[]);
    says(
        "\x1b_Ga=p,i=5\x1b\\",
        "\x1b_Gi=5;ENOENT:image not found\x1b\\",
        &[],
    );
    says("\x1b_Ga=p,i=5,q=2\x1b\\", "", &[]);
    // A new image with a number takes the place of the old one.
    let one = kitty("a=T,f=100,i=5,q=1", &data);
    says(&format!("\x1b[H{one}"), "", &[(0, 0)]);
    says(&format!("\x1b[2;1H{one}"), "", &[(1, 0)]);
    says("\x1b_Ga=d,d=A\x1b\\", "", &[]);
    says(
        "\x1b_Ga=p,i=5,q=1\x1b\\",
        "\x1b_Gi=5;ENOENT:image not found\x1b\\",
        &[],
    );
    // A transfer that was stopped does not become a part of the next.
    let (start, _) = data.split_at(16);
    says(&kitty("a=T,f=100,i=6,m=1", start), "", &[]);
    says(&format!("\x1b[H{one}"), "", &[(0, 0)]);
    // Raw pixels must be there, and unknown requests are refused.
    for (command, data, error) in [
        (
            "a=T,i=9,s=2,v=2,f=24",
            "AAAA",
            "EINVAL:insufficient pixel data",
        ),
        (
            "a=T,i=9,f=24",
            "AAAA",
            "EINVAL:width and height required for raw pixel data",
        ),
        ("a=T,i=9,f=100", "AAAA", "EINVAL:not a PNG"),
        ("a=T,i=9,f=7", "AAAA", "EINVAL:unsupported format"),
        ("a=f,i=9", "AAAA", "EINVAL:unsupported action"),
        (
            "a=t,i=9,I=3",
            "AAAA",
            "EINVAL:cannot specify both i and I keys",
        ),
    ] {
        says(
            &kitty(command, data),
            &format!("\x1b_Gi=9;{error}\x1b\\"),
            &[(0, 0)],
        );
    }
}

#[test]
fn a_file_or_memory_that_the_output_names_is_never_touched() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("tty-graphics-protocol.png");
    let file = BASE64.decode(png(20, 20)).unwrap();
    std::fs::write(&path, &file).unwrap();
    let name = BASE64.encode(path.to_str().unwrap());
    for medium in ["f", "t", "s"] {
        for action in ["t", "T", "q"] {
            let command = format!("a={action},f=100,i=3,t={medium}");
            let mut window = window(kitty(&command, &name));
            let refused = "\x1b_Gi=3;EINVAL:unsupported transmission medium\x1b\\";
            assert_eq!(answers(&mut window), refused, "{command}");
            assert_eq!(shown(&window), []);
            assert!(window.callbacks().0.kept.is_empty());
        }
    }
    assert_eq!(std::fs::read(path).unwrap(), file);
}

#[test]
fn a_program_that_asks_hears_only_what_works() {
    let questions = [
        ("\x1b[14t", "\x1b[4;120;200t"),
        ("\x1b[16t", "\x1b[6;20;10t"),
        ("\x1b[18t", ""),
        ("\x1b[?1;1S", "\x1b[?1;0;4096S"),
        ("\x1b[?1;3;256S", "\x1b[?1;0;256S"),
        ("\x1b[?1;3;9999S", "\x1b[?1;2S"),
        ("\x1b[?2;1S", "\x1b[?2;0;200;120S"),
        ("\x1b[?2;4S", "\x1b[?2;0;2828;2828S"),
        ("\x1b[?2;3;9;9S", "\x1b[?2;2S"),
        ("\x1b[?3;1S", "\x1b[?3;1S"),
        (
            "\x1b]1337;ReportCellSize\x07",
            "\x1b]1337;ReportCellSize=20.0;10.0;1.0\x1b\\",
        ),
        (
            "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
            "\x1b_Gi=31;OK\x1b\\",
        ),
        ("\x1b_Ga=q,s=1,v=1,f=24;AAAA\x1b\\", "\x1b_Gi=0;OK\x1b\\"),
        (
            "\x1b_Ga=q,i=4,s=9,v=9,f=24;AAAA\x1b\\",
            "\x1b_Gi=4;EINVAL:insufficient pixel data\x1b\\",
        ),
    ];
    let mut on = window("");
    let mut off = made(Pictures::for_window(), None);
    for (question, answer) in questions {
        on.process(question.as_bytes());
        assert_eq!(answers(&mut on), answer, "{question:?}");
        off.process(question.as_bytes());
        assert_eq!(answers(&mut off), "", "{question:?}");
    }
    // Nothing of it is on the screen, and a question shows nothing.
    assert_eq!(
        (on.screen().contents(), shown(&on)),
        (String::new(), vec![])
    );
    // Turned off, the strings leave no trace. What was shown goes at once.
    let output = [
        SIXEL,
        &iterm("inline=1", 40, 40),
        &kitty("a=T,f=100", &png(9, 90)),
    ]
    .concat();
    off.process(format!("a{output}b").as_bytes());
    assert_eq!(
        (off.screen().contents(), shown(&off)),
        ("ab".into(), vec![])
    );
    on.process(output.as_bytes());
    assert!(!shown(&on).is_empty());
    on.callbacks_mut().0.set_cell(None);
    assert_eq!(shown(&on), []);
}

#[test]
fn placeholder_characters_stand_for_the_cells_of_a_picture() {
    let mut window = window(kitty("a=T,f=100,i=258,U=1,c=4,r=2,q=2", &png(80, 40)));
    assert_eq!(
        (shown(&window), window.screen().cursor_position()),
        (vec![], (0, 0))
    );
    let pictures = &window.callbacks().0;
    let (picture, cells) = pictures.placeholder(258).unwrap();
    assert_eq!((cells, picture.area), ([4, 2], [0.0, 0.5, 4.0, 1.0]));
    assert!(pictures.has_placeholders() && pictures.placeholder(2).is_none());
    // The character keeps its marks and its color.
    window.process("\x1b[38;2;0;1;2m\u{10eeee}\u{30d}\u{305}\u{305}".as_bytes());
    let cell = window.screen().cell(0, 0).unwrap();
    assert_eq!(cell.contents(), "\u{10eeee}\u{30d}\u{305}\u{305}");
    assert_eq!(cell.fgcolor(), Color::Rgb(0, 1, 2));
    window.process(b"\x1b_Ga=d,d=i,i=258\x1b\\");
    assert!(!window.callbacks().0.has_placeholders());
}

#[test]
fn an_image_is_decoded_once_from_what_was_sent() {
    let taken = |command: &str, data: Vec<u8>| {
        let window = window(kitty(&format!("a=T,{command}"), &BASE64.encode(data)));
        let (_, strip) = window.screen().pictures(false).next().unwrap();
        let image = Picture::of(strip).unwrap().image().unwrap();
        let pixels = match image.take(|_| [0; 3]) {
            Some(Pixels::Rgba(pixels)) => Some(pixels),
            Some(Pixels::File(file)) => Some(file),
            None => None,
        };
        assert!(image.data.lock().unwrap().is_empty());
        pixels
    };
    let raw = [1, 2, 3, 4, 5, 6, 7, 8];
    assert_eq!(taken("s=2,v=1", raw.to_vec()), Some(raw.to_vec()));
    let opaque = vec![1, 2, 3, 255, 4, 5, 6, 255];
    assert_eq!(
        taken("s=2,v=1,f=24", raw[..6].to_vec()),
        Some(opaque.clone())
    );
    let packed = |raw: &[u8], header: bool| {
        use flate2::{
            Compression,
            read::{DeflateEncoder, ZlibEncoder},
        };
        let mut out = Vec::new();
        if header {
            ZlibEncoder::new(raw, Compression::fast())
                .read_to_end(&mut out)
                .unwrap();
        } else {
            DeflateEncoder::new(raw, Compression::fast())
                .read_to_end(&mut out)
                .unwrap();
        }
        out
    };
    for header in [true, false] {
        assert_eq!(
            taken("s=2,v=1,f=24,o=z", packed(&raw[..6], header)),
            Some(opaque.clone())
        );
    }
    // Fewer pixels than it said, and many more than it said, in a few bytes.
    assert_eq!(taken("s=2,v=2,o=z", packed(&raw, true)), None);
    let bomb = packed(&vec![9; 40_000_000], true);
    assert_eq!(taken("s=2,v=1,o=z", bomb), Some(vec![9; 8]));
    let file = BASE64.decode(png(5, 5)).unwrap();
    assert_eq!(taken("f=100", file.clone()), Some(file.clone()));
    assert_eq!(taken("f=100,o=z", packed(&file, true)), Some(file));
    // What Sixel does not draw on has the color of the text's background, or none.
    let sixel = |output: &str| {
        let window = window(output);
        let (_, strip) = window.screen().pictures(false).next().unwrap();
        let image = Picture::of(strip).unwrap().image().unwrap();
        match image.take(|color| {
            if color == Color::Idx(4) {
                [0, 0, 9]
            } else {
                [7; 3]
            }
        }) {
            Some(Pixels::Rgba(pixels)) => pixels[..4].to_vec(),
            _ => panic!("no pixels"),
        }
    };
    assert_eq!(sixel("\x1bPqA\x1b\\"), [0; 4]);
    assert_eq!(sixel("\x1b[44m\x1bPqA\x1b\\"), [0, 0, 9, 255]);
    assert_eq!(sixel("\x1b[44m\x1bP0;1;0qA\x1b\\"), [0; 4]);
}
