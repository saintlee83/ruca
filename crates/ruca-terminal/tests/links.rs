//! Links that programs give their text with OSC 8.
#![cfg(feature = "pty")]
use ruca_terminal::Parser;
use std::num::NonZeroU16;

fn terminal(rows: u16, cols: u16, history: usize, output: &str) -> Parser {
    let n = |size| NonZeroU16::new(size).unwrap();
    let mut parser = Parser::new(n(rows), n(cols), history);
    parser.process(output.as_bytes());
    parser
}

fn link(uri: &str, text: &str) -> String {
    format!("\x1b]8;id=1;{uri}\x1b\\{text}\x1b]8;;\x1b\\")
}

/// The target of every cell on the screen, by rows.
fn targets(parser: &Parser) -> Vec<Vec<Option<String>>> {
    let (rows, cols) = parser.screen().size();
    let row = |row| {
        let target = |col| parser.screen().link(row, col).map(str::to_owned);
        (0..cols.get()).map(target).collect()
    };
    (0..rows.get()).map(row).collect()
}

/// The target of each character of the screen's text, row by row.
fn linked(parser: &Parser) -> Vec<(String, Option<String>)> {
    let (rows, cols) = parser.screen().size();
    let cells = (0..rows.get()).flat_map(|row| (0..cols.get()).map(move |col| (row, col)));
    cells
        .filter_map(|(row, col)| {
            let text = parser.screen().cell(row, col)?.contents();
            let target = parser.screen().link(row, col).map(str::to_owned);
            (!text.is_empty()).then(|| (text.to_owned(), target))
        })
        .collect()
}

#[test]
fn a_link_covers_its_text_and_nothing_else() {
    let docs = "https://example.org/a;b?c=%20#d";
    // Neither a new color nor a move of the cursor ends it.
    let text = "한\x1b[31mb\x1b[m\x1b[2;3Hc";
    let mut parser = terminal(3, 12, 0, &format!("a{}d", link(docs, text)));
    let row = &targets(&parser)[0];
    assert_eq!(row[0], None);
    // Both halves of a wide character.
    assert_eq!(row[1..4], vec![Some(docs.to_owned()); 3]);
    assert!(row[4..].iter().all(Option::is_none));
    let row = &targets(&parser)[1];
    assert_eq!(row[2].as_deref(), Some(docs));
    assert_eq!(row[3], None);

    // Other text over it, erased, and moved within the row.
    parser.process(b"\x1b[1;2Hxy\x1b[1;1H\x1b[2@");
    assert_eq!(targets(&parser)[0][5].as_deref(), Some(docs));
    assert_eq!(targets(&parser)[0].iter().flatten().count(), 1);
    parser.process(b"\x1b[2K");
    assert_eq!(targets(&parser)[0].iter().flatten().count(), 0);

    // A sign that becomes wide in the last column moves to the next row with its link.
    let narrow = terminal(2, 3, 0, &format!("ab{}", link(docs, "⚙\u{fe0f}")));
    assert_eq!(narrow.screen().contents(), "ab\n⚙\u{fe0f}");
    assert_eq!(narrow.screen().link(1, 1), Some(docs));
    assert_eq!(narrow.screen().link(0, 2), None);

    // A program that dies in a link does not leave it on, once the terminal is reset.
    parser.process(b"\x1b]8;;https://example.org\x07x");
    assert!(parser.screen().link(0, 0).is_some());
    ruca_terminal::reset_input_modes(&mut parser);
    parser.process(b"\ry");
    assert_eq!(parser.screen().link(0, 0), None);
    parser.process(b"\x1b]8;;https://example.org\x07\x1bcz");
    assert_eq!(parser.screen().link(0, 0), None);
}

#[test]
fn a_target_that_was_cut_or_is_no_address_is_no_link() {
    let long = |len: usize| format!("https://example.org/{}", "a".repeat(len));
    for (uri, whole) in [
        (long(4_000), true),
        (long(4_100), false),
        (long(400_000), false),
        (format!("https://example.org/{}", ";x".repeat(12)), true),
        (format!("https://example.org/{}", ";x".repeat(13)), false),
        ("https://example.org/\u{85}x".to_owned(), false),
    ] {
        let mut parser = terminal(2, 9, 0, "\x1b]8;;https://before.example\x07");
        for part in link(&uri, "text").as_bytes().chunks(1000) {
            parser.process(part);
        }
        assert_eq!(parser.screen().contents(), "text");
        let expected = whole.then_some(uri.as_str());
        assert!(parser.screen().link(0, 1) == expected, "{}", uri.len());
    }
}

#[test]
fn a_wrapped_link_follows_the_width_and_the_scrollback() {
    let uri = "file:///tmp/a%20b";
    let text = format!("{}\r\n1\r\n2\r\n$ ", link(uri, "abcdefgh가ijkl"));
    let mut parser = terminal(3, 5, 20, &text);
    let n = |size| NonZeroU16::new(size).unwrap();
    for cols in [5, 7, 20, 3, 5] {
        parser.set_size(n(3), n(cols));
        let lines = parser.screen().scrollback_len();
        parser.screen_mut().set_scrollback(lines);
        parser.set_size(n(9), n(cols));
        for (text, target) in linked(&parser) {
            let inside = !"12$ ".contains(&text);
            assert_eq!(target.as_deref(), inside.then_some(uri), "{cols} {text:?}");
        }
        parser.set_size(n(3), n(cols));
    }
}

#[test]
fn a_snapshot_keeps_the_links_and_goes_on_in_an_open_one() {
    let start = format!(
        "{}{}{}",
        link("https://a.example", "wraps here 한글"),
        link("https://b.example", "next"),
        // The last column is taken, and the cursor waits behind it, above other text.
        "\x1b[5;1Hz\x1b[4;1H\x1b]8;;https://open.example\x1b\\123456789",
    );
    let mut worker = terminal(5, 9, 10, &start);
    // The reader has a link and a cursor shape of its own.
    let mut window = terminal(5, 9, 10, "\x1b[5 q\x1b]8;;https://old.example\x07old");
    let snapshot = worker.screen().state_formatted();
    for part in ["", "x", "\x1b]8;;\x07y"] {
        if part.is_empty() {
            window.process(snapshot.as_bytes());
        }
        worker.process(part.as_bytes());
        window.process(part.as_bytes());
        assert_eq!(linked(&window), linked(&worker), "{part:?}");
    }
    assert_eq!(
        window.screen().cursor_style(),
        worker.screen().cursor_style()
    );
    let row = worker.screen().contents();
    assert!(row.contains("123456789xy"), "{row}");
    assert_eq!(worker.screen().link(4, 0), Some("https://open.example"));
    assert_eq!(worker.screen().link(4, 1), None);

    // A copy of the screen that is drawn while the program is in a link is not part of it.
    window.process(b"\x1b]8;;https://open.example\x07");
    window.process_snapshot(b"\x1b[H\x1b[2Jplain");
    assert!(linked(&window).iter().all(|(_, target)| target.is_none()));
}

#[test]
fn many_links_take_bounded_room_and_the_newest_stay() {
    let path = "x".repeat(1_000);
    let mut parser = terminal(4, 20, 50_000, "");
    let count = 6_000;
    for i in 0..count {
        let uri = format!("https://example.org/{i}/{path}");
        parser.process(format!("\r\n{}", link(&uri, &i.to_string())).as_bytes());
    }
    let screen = parser.screen_mut();
    let mut first = None;
    screen.set_scrollback(usize::MAX);
    while screen.scrollback() > 0 {
        let text = screen.rows(0, 20).next().unwrap();
        if let Some(uri) = screen.link(0, 0) {
            first.get_or_insert_with(|| text.parse::<u32>().unwrap());
            assert!(uri.starts_with(&format!("https://example.org/{text}/")));
        } else {
            assert_eq!(first, None, "{text}");
        }
        screen.set_scrollback(screen.scrollback() - 1);
    }
    // Four megabytes hold somewhat less than four thousand of these.
    let kept = count - first.unwrap();
    assert!((1_900..4_000).contains(&kept), "{kept}");
    // The snapshot has room for a screen of them, and not for one that repeats a long one.
    assert!(screen.state_formatted().contains(&path));
    let long = "y".repeat(3_000);
    let mut dense = terminal(20, 200, 0, "");
    for i in 0..2_000 {
        let uri = format!("https://{}.example/{long}", i % 2);
        dense.process(link(&uri, "ab").as_bytes());
    }
    let size = dense.screen().state_formatted().len();
    assert!(size < 512 * 1024, "{size}");
}
