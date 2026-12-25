//! How wrapped lines follow a change of the terminal's width.
#![cfg(feature = "pty")]
use ruca_terminal::{Parser, Screen};
use std::num::NonZeroU16;

fn n(size: u16) -> NonZeroU16 {
    NonZeroU16::new(size).unwrap()
}

fn terminal(rows: u16, cols: u16, history: usize, output: &str) -> Parser {
    let mut parser = Parser::new(n(rows), n(cols), history);
    parser.process(output.as_bytes());
    parser
}

/// The kept lines as they were printed, without the empty rows at the end.
fn lines(screen: &Screen) -> Vec<String> {
    let mut lines = vec![String::new()];
    for (text, wrap) in screen.retained_rows(false, usize::MAX) {
        let line = lines.last_mut().unwrap();
        line.push_str(&text);
        match wrap {
            Some(gap) => line.push_str(&" ".repeat(gap.into())),
            None => lines.push(String::new()),
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// The character right before the cursor.
fn before_cursor(screen: &Screen) -> &str {
    let (row, col) = screen.cursor_position();
    let cell = screen.cell(row, col - 1).unwrap();
    if cell.is_wide_continuation() {
        screen.cell(row, col - 2).unwrap().contents()
    } else {
        cell.contents()
    }
}

/// Numbers that look random and are the same in every run.
fn random(seed: &mut u64, below: u64) -> u64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 33) % below
}

#[test]
fn a_wrapped_line_follows_the_width_there_and_back() {
    let mut parser = terminal(6, 10, 50, "abcdefghijklmno\r\n가나다라마바\r\n$ ");
    let before = parser.screen().contents_formatted();
    assert_eq!(
        parser.screen().contents(),
        "abcdefghijklmno\n가나다라마바\n$ "
    );
    let rows = |parser: &Parser| -> Vec<String> { parser.screen().rows(0, 40).collect() };

    parser.set_size(n(6), n(7));
    // A wide character that has one column left goes to the next row.
    let expected = ["abcdefg", "hijklmn", "o", "가나다", "라마바", "$ "];
    assert_eq!(rows(&parser), expected);
    assert_eq!(
        lines(parser.screen()),
        ["abcdefghijklmno", "가나다라마바", "$ "]
    );
    assert_eq!(parser.screen().cursor_position(), (5, 2));

    parser.set_size(n(6), n(20));
    assert_eq!(
        &rows(&parser)[..3],
        ["abcdefghijklmno", "가나다라마바", "$ "]
    );
    assert_eq!(parser.screen().cursor_position(), (2, 2));

    parser.set_size(n(6), n(10));
    assert_eq!(parser.screen().contents_formatted(), before);
}

#[test]
fn colors_and_combining_marks_move_with_their_character() {
    let mut parser = terminal(4, 8, 50, "1234567\x1b[31me\u{301}\x1b[44m한\x1b[0mx\r\n");
    for cols in [3, 8, 5, 30] {
        parser.set_size(n(4), n(cols));
    }
    let screen = parser.screen();
    assert_eq!(lines(screen), ["1234567e\u{301}한x"]);
    let row = screen.cursor_position().0 - 1;
    assert_eq!(
        screen.cell(row, 7).unwrap().fgcolor(),
        ruca_terminal::Color::Idx(1)
    );
    assert_eq!(
        screen.cell(row, 8).unwrap().bgcolor(),
        ruca_terminal::Color::Idx(4)
    );
    assert!(screen.cell(row, 9).unwrap().is_wide_continuation());
}

#[test]
fn every_line_and_the_cursor_survive_many_widths() {
    let mut seed = 7;
    for _ in 0..40 {
        let printed: Vec<String> = (0..60)
            .map(|_| {
                let size = random(&mut seed, 45);
                let mut line: String = (0..size)
                    .map(|_| ['a', 'b', ' ', '한', '글', '9'][random(&mut seed, 6) as usize])
                    .collect();
                line.push('.');
                line
            })
            .collect();
        let output = printed.join("\r\n") + "\r\n$ 끝";
        // A window keeps more history than the worker. Both show the same screen.
        let mut window = terminal(8, 24, 5_000, &output);
        let mut worker = terminal(8, 24, 100, &output);
        for _ in 0..12 {
            let rows = n(3 + random(&mut seed, 20) as u16);
            let cols = n(5 + random(&mut seed, 40) as u16);
            window.set_size(rows, cols);
            worker.set_size(rows, cols);
            let screen = window.screen();
            assert_eq!(screen.size(), (rows, cols));
            let kept = lines(screen);
            assert_eq!(kept[..60], printed);
            assert_eq!(kept[60..], ["$ 끝"]);
            assert_eq!(before_cursor(screen), "끝");
            assert_eq!(
                screen.contents_formatted(),
                worker.screen().contents_formatted()
            );
        }
        // One column has no room for a wide character, which comes back all the same.
        window.set_size(n(8), n(1));
        window.set_size(n(8), n(30));
        assert_eq!(lines(window.screen())[..60], printed);
    }
}

#[test]
fn the_line_of_the_cursor_keeps_its_rows_until_the_cursor_leaves() {
    let mut parser = terminal(5, 10, 50, "$ echo 한글 abc");
    assert_eq!(parser.screen().cursor_position(), (1, 6));
    parser.set_size(n(5), n(30));
    // A shell goes up one row to draw its command again.
    assert_eq!(parser.screen().cursor_position(), (1, 6));
    assert_eq!(before_cursor(parser.screen()), "c");
    parser.process(b"\r\n");
    parser.set_size(n(5), n(40));
    assert_eq!(lines(parser.screen()), ["$ echo 한글 abc"]);
    assert_eq!(parser.screen().contents(), "$ echo 한글 abc");
}

#[test]
fn the_alternate_screen_never_reflows() {
    let mut parser = terminal(4, 10, 50, "abcdefghijklmno\r\n$ \x1b[?1049h");
    parser.process("tui row 1x2\x1b[4;1Hstat 한글".as_bytes());
    parser.set_size(n(4), n(8));
    let rows: Vec<_> = parser.screen().rows(0, 8).collect();
    assert_eq!(rows, ["tui row ", "2", "", "stat 한"]);
    parser.process(b"\x1b[?1049l");
    let rows: Vec<_> = parser.screen().rows(0, 8).collect();
    assert_eq!(rows, ["abcdefgh", "ijklmno", "$ ", ""]);
    assert_eq!(parser.screen().cursor_position(), (2, 2));
}

#[test]
fn a_view_into_the_scrollback_stays_on_its_text() {
    let output: String = (0..40)
        .map(|i| format!("{i:02} 가나다라마바사아자차\r\n"))
        .collect();
    let mut parser = terminal(6, 24, 500, &output);
    parser.screen_mut().set_scrollback(20);
    assert!(parser.screen().contents().starts_with("15 가"));
    for (rows, cols) in [(6, 9), (4, 9), (9, 11), (6, 50), (6, 24)] {
        parser.set_size(n(rows), n(cols));
        let first = parser.screen().rows(0, cols).next().unwrap();
        assert!(first.starts_with("15 가"), "{rows}x{cols}: {first}");
    }
}

#[test]
fn what_a_program_clears_or_inserts_is_not_joined_to_the_line_above() {
    for (change, expected) in [
        ("\r\x1b[Kxy", "0123456789\nxy"),
        ("\r\x1b[2Kxy", "0123456789\nxy"),
        ("\r\x1b[Lxy", "0123456789\nxy\nab"),
        ("\r\x1b[Mxy", "0123456789\nxy"),
        ("cd", "0123456789abcd"),
    ] {
        let mut parser = terminal(4, 10, 50, &format!("0123456789ab{change}\r\n"));
        assert_eq!(
            parser.screen().contents().trim_end(),
            expected,
            "{change:?}"
        );
        parser.set_size(n(4), n(20));
        assert_eq!(
            parser.screen().contents().trim_end(),
            expected,
            "{change:?}"
        );
    }
}

#[test]
fn a_snapshot_keeps_lines_whole() {
    // A wide character does not fit in the last of 9 columns.
    let mut worker = terminal(6, 9, 50, "가나다라마바사\r\n0123456789ab\r\n");
    let mut window = Parser::new(n(6), n(9), 50);
    window.process_snapshot(worker.screen().state_formatted().as_bytes());
    for cols in [12, 5, 9] {
        worker.set_size(n(6), n(cols));
        window.set_size(n(6), n(cols));
        assert_eq!(lines(window.screen()), lines(worker.screen()));
        assert_eq!(
            window.screen().contents_formatted(),
            worker.screen().contents_formatted()
        );
    }
}

#[test]
fn a_copy_reaches_over_the_scrollback_and_joins_wrapped_lines() {
    let output = "첫 줄\r\n가나다라마바사\r\n0123456789ab   \x1b[K\r\n\r\n끝\r\n$ ";
    let mut parser = terminal(3, 9, 50, output);
    let last = parser.screen().scrolled_rows() + 2;
    for scroll in [0, 4] {
        parser.screen_mut().set_scrollback(scroll);
        let screen = parser.screen();
        assert_eq!(
            screen.contents_between_lines((0, 0), (last, 2)),
            "첫 줄\n가나다라마바사\n0123456789ab   \n\n끝\n$ "
        );
        assert_eq!(screen.contents_between_lines((1, 2), (2, 2)), "나다라마");
        assert_eq!(screen.contents_between_lines((2, 0), (1, 5)), "");
    }
    // Rows that are no longer kept are left out.
    parser.screen_mut().set_scrollback_capacity(1);
    let copied = parser.screen().contents_between_lines((0, 0), (last, 2));
    assert_eq!(copied, "9ab   \n\n끝\n$ ");
}

#[test]
fn any_output_and_any_size_leave_a_sound_screen() {
    let parts = [
        "word ",
        "한글",
        "0123456789",
        "e\u{301}",
        "\r\n",
        "\r",
        "\n",
        "\x1b[K",
        "\x1b[1K",
        "\x1b[2K",
        "\x1b[J",
        "\x1b[2J",
        "\x1b[3J",
        "\x1b[H",
        "\x1b[3;4H",
        "\x1b[2A",
        "\x1b[L",
        "\x1b[2M",
        "\x1b[3P",
        "\x1b[2@",
        "\x1b[4X",
        "\x1b[2;4r",
        "\x1b[r",
        "\x1bM",
        "\x1b[2S",
        "\x1b[2T",
        "\x1b7",
        "\x1b8",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "\x1b[44m",
        "\x1b[0m",
        "\t",
        "\u{2764}\u{fe0f}",
    ];
    let mut seed = 11;
    for _ in 0..300 {
        let mut parser = terminal(5, 12, random(&mut seed, 12) as usize, "");
        for _ in 0..120 {
            match random(&mut seed, 12) {
                0 => {
                    let rows = n(1 + random(&mut seed, 9) as u16);
                    let cols = n(1 + random(&mut seed, 25) as u16);
                    parser.set_size(rows, cols);
                }
                1 => {
                    let rows = random(&mut seed, 14) as usize;
                    parser.screen_mut().set_scrollback(rows);
                }
                _ => {
                    let part = parts[random(&mut seed, parts.len() as u64) as usize];
                    parser.process(part.as_bytes());
                }
            }
            let screen = parser.screen();
            let (rows, cols) = screen.size();
            let (row, col) = screen.cursor_position();
            assert!(row < rows.get() && col <= cols.get());
            assert!(screen.scrollback() <= screen.scrollback_len());
            assert!(screen.scrollback_len() <= screen.scrolled_rows());
            let _ = (screen.state_formatted(), lines(screen));
            let all = (screen.scrolled_rows() + 9, cols.get());
            let _ = screen.contents_between_lines((0, 0), all);
        }
    }
}
