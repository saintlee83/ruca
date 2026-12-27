/// A parser for terminal output which produces an in-memory representation of
/// the terminal contents.
pub struct Parser<CB: crate::Callbacks = ()> {
    parser: vte::Parser,
    osc: crate::osc::Boundaries,
    pictures: crate::picture::Pictures,
    screen: crate::screen::WrappedScreen<CB>,
    after_question: bool,
}

impl Parser {
    /// The default number of rows used when creating a parser with
    /// [`Parser::default`].
    ///
    /// The value of this constant is 24.
    // `unwrap` is not `const` in this crate's MSRV.
    pub const DEFAULT_ROWS: core::num::NonZeroU16 =
        match core::num::NonZeroU16::new(24) {
            Some(n) => n,
            None => unreachable!(),
        };

    /// The default number of columns used when creating a parser with
    /// [`Parser::default`].
    ///
    /// The value of this constant is 80.
    pub const DEFAULT_COLS: core::num::NonZeroU16 =
        match core::num::NonZeroU16::new(80) {
            Some(n) => n,
            None => unreachable!(),
        };

    /// Creates a new terminal parser of the given size and with the given
    /// amount of scrollback.
    #[must_use]
    pub fn new(
        rows: core::num::NonZeroU16,
        cols: core::num::NonZeroU16,
        scrollback_capacity: usize,
    ) -> Self {
        Self::new_with_callbacks(rows, cols, scrollback_capacity, ())
    }
}

impl<CB: crate::Callbacks> Parser<CB> {
    /// Creates a new terminal parser of the given size and with the given
    /// amount of scrollback. Terminal events will be reported via method
    /// calls on the provided [`Callbacks`](crate::Callbacks) implementation.
    pub fn new_with_callbacks(
        rows: core::num::NonZeroU16,
        cols: core::num::NonZeroU16,
        scrollback_capacity: usize,
        callbacks: CB,
    ) -> Self {
        let screen = crate::screen::Screen::new(
            crate::grid::Size { rows, cols },
            scrollback_capacity,
        );
        Self {
            parser: vte::Parser::new(),
            osc: crate::osc::Boundaries::default(),
            pictures: crate::picture::Pictures::default(),
            screen: crate::screen::WrappedScreen {
                screen,
                callbacks,
                keyboard_query_or_reply: false,
            },
            after_question: false,
        }
    }

    /// Processes the contents of the given byte string, and updates the
    /// in-memory terminal state.
    pub fn process(&mut self, mut bytes: &[u8]) {
        use crate::picture::Taken;
        while !bytes.is_empty() {
            let (count, taken) = self.pictures.feed(bytes);
            let (read, rest) = bytes.split_at(count);
            bytes = rest;
            match taken {
                Taken::Text => self.process_text(read),
                Taken::Data => {}
                Taken::Picture(kind, data) => self.screen.callbacks.picture(
                    &mut self.screen.screen,
                    kind,
                    data,
                ),
            }
        }
    }

    fn process_text(&mut self, bytes: &[u8]) {
        let normalized = self.osc.feed(bytes);
        let mut bytes = normalized.as_ref();
        while !bytes.is_empty() {
            let n = self
                .parser
                .advance_until_terminated(&mut self.screen, bytes);
            let (read, rest) = bytes.split_at(n);
            bytes = rest;
            // vte reports both CSI ? u (query) and CSI ? 0 u (reply) as
            // one zero parameter. Only stop for that ambiguity, keeping
            // the previous parameter byte across reads and C0 controls.
            let pending =
                core::mem::take(&mut self.screen.keyboard_query_or_reply);
            let prefix = if pending { &read[..n - 1] } else { read };
            if let Some(last) =
                prefix.iter().rev().find(|&&b| (0x20..=0x7e).contains(&b))
            {
                self.after_question = *last == b'?';
            }
            if pending {
                let params: &[&[u16]] =
                    if self.after_question { &[] } else { &[&[0]] };
                self.after_question = false;
                self.screen.callbacks.unhandled_csi(
                    &mut self.screen.screen,
                    Some(b'?'),
                    None,
                    params,
                    'u',
                );
            }
        }
    }

    /// Processes a snapshot of the screen that did not come from the program.
    /// It may arrive in the middle of a sequence of the program, such as a
    /// long clipboard write, and neither ends it nor becomes part of it. It
    /// names no pictures: those on the screen stay where it shows the same
    /// text and cursor as before.
    pub fn process_snapshot(&mut self, bytes: &[u8]) {
        let shown = self.screen.screen.take_shown();
        let pictures = core::mem::take(&mut self.pictures);
        let parser = core::mem::take(&mut self.parser);
        let osc = core::mem::take(&mut self.osc);
        let after_question = core::mem::take(&mut self.after_question);
        // Nor does it lead where the program's text does.
        self.screen.screen.set_link("");
        self.process(bytes);
        self.screen.screen.put_shown(shown);
        self.pictures = pictures;
        self.parser = parser;
        self.osc = osc;
        self.after_question = after_question;
    }

    /// Forgets a sequence whose rest was missed. The output goes on with
    /// `bytes`, which are still to be processed: when they start in the data
    /// of a picture, that is no text.
    pub fn drop_partial_sequence(&mut self, bytes: &[u8]) {
        self.parser = vte::Parser::new();
        self.osc = crate::osc::Boundaries::default();
        self.pictures = crate::picture::Pictures::starting_in(bytes);
        self.after_question = false;
    }

    /// Resizes the terminal.
    ///
    /// When the screen height is decreased, this function does the following:
    ///
    /// * If the cursor is not at the bottom of the screen, rows from the
    ///   bottom are discarded until the cursor is at the bottom (or until the
    ///   desired height is reached, whichever is earlier).
    /// * If the screen is still too tall after that, rows from the top of the
    ///   screen are pushed into scrollback. If this would cause scrollback to
    ///   exceed the maximum size, rows from the top of scrollback are
    ///   discarded, and the [`on_scroll`] callback is called for each of them.
    ///
    /// When the screen height is increased, this function does the following:
    ///
    /// * Rows from the bottom of scrollback are pushed to the top of the
    ///   screen and removed from scrollback, until the desired height is
    ///   reached.[^1]
    /// * If, after pushing all scrollback to the top, the screen is still too
    ///   short, blank rows are added to the bottom of the screen until the
    ///   desired height is reached.
    ///
    /// When the screen width is changed, wrapped lines of the normal screen
    /// and its scrollback are laid out again. The line of the cursor and the
    /// rows of the alternate screen are truncated or extended with blank
    /// cells instead: their program draws them again.
    ///
    /// [^1]: The parser tracks how many rows of scrollback there *would* be if
    /// the scrollback capacity were unbounded. For the purposes of determining
    /// how many rows should be pushed to the top vs. the bottom, this
    /// *theoretical scrollback length* is used rather than the actual length
    /// of the scrollback buffer, which is capped at `scrollback_capacity`.
    /// Assuming a sufficiently large change in height, once the real
    /// scrollback buffer has been emptied, blank rows will continue to be
    /// pushed to the top of the screen until the theoretical scrollback length
    /// is reached, and only then will blank rows be added to the bottom until
    /// the desired height is reached. This behavior is intended to more
    /// closely match the behavior of a real terminal emulator that this parser
    /// might be mirroring.
    ///
    /// [`on_scroll`]: crate::Callbacks::on_scroll
    pub fn set_size(
        &mut self,
        rows: core::num::NonZeroU16,
        cols: core::num::NonZeroU16,
    ) {
        self.screen.set_size_with_cb(rows, cols);
    }

    /// Returns a reference to a [`Screen`](crate::Screen) object containing
    /// the terminal state.
    #[must_use]
    pub fn screen(&self) -> &crate::Screen {
        &self.screen.screen
    }

    /// Returns a mutable reference to a [`Screen`](crate::Screen) object
    /// containing the terminal state.
    #[must_use]
    pub fn screen_mut(&mut self) -> &mut crate::Screen {
        &mut self.screen.screen
    }

    /// Returns a reference to the [`Callbacks`](crate::Callbacks) state object
    /// passed into the constructor.
    pub fn callbacks(&self) -> &CB {
        &self.screen.callbacks
    }

    /// Returns a mutable reference to the [`Callbacks`](crate::Callbacks)
    /// state object passed into the constructor.
    pub fn callbacks_mut(&mut self) -> &mut CB {
        &mut self.screen.callbacks
    }

    /// Returns mutable references to both the [screen](Self::screen_mut) and
    /// [callbacks](Self::callbacks_mut).
    pub fn screen_and_callbacks_mut(
        &mut self,
    ) -> (&mut crate::Screen, &mut CB) {
        (&mut self.screen.screen, &mut self.screen.callbacks)
    }
}

impl Default for Parser {
    /// Returns a parser with dimensions 80x24 and no scrollback.
    fn default() -> Self {
        Self::new(Self::DEFAULT_ROWS, Self::DEFAULT_COLS, 0)
    }
}

#[cfg(feature = "std")]
impl std::io::Write for Parser {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.process(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "embedded-io")]
impl embedded_io::ErrorType for Parser {
    type Error = core::convert::Infallible;
}

#[cfg(feature = "embedded-io")]
impl embedded_io::Write for Parser {
    fn write(
        &mut self,
        buf: &[u8],
    ) -> core::result::Result<usize, Self::Error> {
        self.process(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> core::result::Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(feature = "embedded-io")]
impl embedded_io::WriteReady for Parser {
    fn write_ready(&mut self) -> core::result::Result<bool, Self::Error> {
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PictureString, Screen};
    use alloc::{format, string::String, vec::Vec};

    /// All that a program can say beside its text.
    #[derive(Default)]
    struct Heard(Vec<String>);

    impl crate::Callbacks for Heard {
        fn audible_bell(&mut self, _: &mut Screen) {
            self.0.push("bell".into());
        }
        fn set_window_title(&mut self, _: &mut Screen, title: &[u8]) {
            self.0.push(format!("title {title:?}"));
        }
        fn copy_to_clipboard(
            &mut self,
            _: &mut Screen,
            _: &[u8],
            data: &[u8],
        ) {
            self.0.push(format!("copy {data:?}"));
        }
        fn unhandled_char(&mut self, _: &mut Screen, c: char) {
            self.0.push(format!("char {c:?}"));
        }
        fn unhandled_control(&mut self, _: &mut Screen, b: u8) {
            self.0.push(format!("control {b}"));
        }
        fn unhandled_escape(
            &mut self,
            _: &mut Screen,
            first: Option<u8>,
            second: Option<u8>,
            b: u8,
        ) {
            self.0.push(format!("escape {first:?} {second:?} {b}"));
        }
        fn unhandled_csi(
            &mut self,
            _: &mut Screen,
            first: Option<u8>,
            second: Option<u8>,
            params: &[&[u16]],
            c: char,
        ) {
            self.0
                .push(format!("csi {first:?} {second:?} {params:?} {c}"));
        }
        fn unhandled_osc(&mut self, _: &mut Screen, params: &[&[u8]]) {
            // Of a picture only its data is missing.
            let picture = matches!(params, [b"1337", name, ..]
                if name.starts_with(b"F") || name.starts_with(b"Multi"));
            if !picture {
                self.0.push(format!("osc {params:?}"));
            }
        }
    }

    const PARTS: [&[u8]; 58] = [
        b"\x1b",
        b"\x1b_G",
        b"\x1b_",
        b"\x1b_G a=T,f=100;",
        b"\x1b_Ga=T;",
        b"\x1b_tmux status",
        b"\x1b^private",
        b"\x1bXstart",
        b"\x1bk",
        b"\x1bP",
        b"\x1bPq",
        b"\x1bP0;1;0q\"1;1;9;9",
        b"\x1bP1$r0m",
        b"\x1bP+q544e",
        b"\x1bP>|tmux 3.6",
        b"\x1bP1000p",
        b"\x1bPtmux;",
        b"\x1b]1337;File=inline=1:",
        b"\x1b]1337;File=name=\xed\x95\x9c\xea\xb0\x9c;inline=1:",
        b"\x1b]1337;MultipartFile=inline=1",
        b"\x1b]1337;FilePart=",
        b"\x1b]1337;FileEnd",
        b"\x1b]1337;FileX",
        b"\x1b]1337;CurrentDir=/a",
        b"\x1b]1337;SetMark",
        b"\x1b]1337;RemoteHost=me@here",
        b"\x1b]0;\xed\x95\x9c\xea\xb0\x9c \xf0\x9f\x90\x9c",
        b"\x1b]52;c;QUJD",
        b"\x1b]8;;http://a.b/",
        b"\x1b]133;A",
        b"\x1b]633;P;Cwd=/a",
        b"\x07",
        b"\x1b\\",
        b"\x9c",
        b"\xc2\x9c",
        b"\x90",
        b"\x9d",
        b"\x9f",
        b"\x18",
        b"\x1a",
        b"\x00",
        b"\x7f",
        b"\r\n",
        b"\n",
        b" ",
        b"QUJD+/==",
        b"#1!25~$-??",
        b"the next text",
        b"\xed\x95\x9c\xea\xb0\x9c\xec\xa0\x90",
        b"\xf0\x9f\x90\x9c\xf0\x9f\x98\x80",
        b"\xf0\x9f\x90",
        b"\x1b[31m",
        b"\x1b[H\x1b[2J",
        b"\x1b[?1049h",
        b"\x1b[?1049l",
        b"\x1b[?u",
        b"\x1b[?0u",
        b"\x1b[2;3r",
    ];

    /// The output of every program goes through [`Pictures`]. Where nobody
    /// gives a picture cells, all of it must be as vte alone reads it.
    ///
    /// [`Pictures`]: crate::picture::Pictures
    #[test]
    fn a_picture_changes_nothing_of_the_output_around_it() {
        let mut seed = 1u32;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % below
        };
        let size = |n| core::num::NonZeroU16::new(n).unwrap();
        let make = || {
            Parser::new_with_callbacks(size(5), size(20), 9, Heard::default())
        };
        let shown = |parser: &mut Parser<Heard>| {
            parser.screen_mut().set_scrollback(9);
            let above = parser.screen().contents();
            parser.screen_mut().set_scrollback(0);
            let state = parser.screen().state_formatted();
            (state, above, core::mem::take(&mut parser.callbacks_mut().0))
        };
        for _ in 0..20_000 {
            let mut output = Vec::new();
            for _ in 0..1 + random(9) {
                match random(9) {
                    0 => output.push(u8::try_from(random(256)).unwrap()),
                    _ => output.extend_from_slice(PARTS[random(PARTS.len())]),
                }
            }
            let (mut with, mut without) = (make(), make());
            let mut rest = &output[..];
            while !rest.is_empty() {
                let cut = [rest.len(), 1, 1 + random(rest.len())][random(3)];
                let (read, next) = rest.split_at(cut);
                with.process(read);
                without.process_text(read);
                rest = next;
            }
            let text = String::from_utf8_lossy(&output);
            assert_eq!(shown(&mut with), shown(&mut without), "{text:?}");
        }
    }

    #[test]
    fn a_picture_ends_where_its_string_does() {
        struct Took(Vec<(PictureString, String)>);
        impl crate::Callbacks for Took {
            fn picture(
                &mut self,
                _: &mut Screen,
                kind: PictureString,
                data: Vec<u8>,
            ) {
                self.0.push((kind, String::from_utf8(data).unwrap()));
            }
        }
        let (sixel, iterm, kitty) = (
            PictureString::Sixel,
            PictureString::Iterm,
            PictureString::Kitty,
        );
        for (output, picture, text) in [
            ("\x1bP0;1q#1 ~\x1b\\a", Some((sixel, "0;1q#1 ~")), "a"),
            ("\x1bPq~\x1b[1ma", Some((sixel, "q~")), "a"),
            ("\x1bPq~\x07\x1b\\a", None, "a"),
            (
                "\x1b]1337;File=a b:QU\r\nJD\x07a",
                Some((iterm, "File=a b:QU\r\nJD")),
                "a",
            ),
            (
                "\x1b]1337;FilePart=QUJD\x1b\\a",
                Some((iterm, "FilePart=QUJD")),
                "a",
            ),
            ("\x1b]1337;File=:QU JD\x07a", None, "a"),
            ("\x1b_Ga=T;QUJD\x1b\\a", Some((kitty, "a=T;QUJD")), "a"),
            // Somebody else printed between its parts.
            ("\x1b_Ga=T;QU no JDQUJD\x1b\\a", None, "a"),
            ("\x1b_Ga=T;QU\x18a", None, "a"),
            ("\x1b_Git log\x1b\\a", None, "a"),
        ] {
            for cut in 0..output.len() {
                let mut parser = Parser::new_with_callbacks(
                    Parser::DEFAULT_ROWS,
                    Parser::DEFAULT_COLS,
                    0,
                    Took(Vec::new()),
                );
                parser.process(&output.as_bytes()[..cut]);
                parser.process(&output.as_bytes()[cut..]);
                let took = parser.callbacks().0.iter();
                let took: Vec<_> =
                    took.map(|(kind, data)| (*kind, &**data)).collect();
                assert_eq!(took, Vec::from_iter(picture), "{output:?} {cut}");
                assert_eq!(parser.screen().contents(), text, "{output:?}");
            }
        }
    }
}
