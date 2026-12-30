//! What a terminal tells its programs of the pane that shows it: the colors and the focus.
//! An answer is typed into the terminal, and must not end up at a shell that did not ask.
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Foreground, background and cursor, as OSC 10, 11 and 12 ask for them, then the sixteen
/// colors that programs name by number. Each is `0xrrggbb`.
pub type ViewColors = [u32; 19];

/// How a terminal is shown. Nobody is told what is not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub focused: Option<bool>,
    pub colors: Option<ViewColors>,
    /// The width and height of a cell in points, where the window shows the pictures that
    /// programs print. Without it they are left out, and no program hears that there could be any.
    pub cell: Option<[f32; 2]>,
}

/// The process group that reads the terminal key by key now. There is none while the terminal
/// collects a line: `cat` shows what a file holds then, and does not wait for an answer. Nor does
/// the user's shell at its prompt.
pub(crate) type Reader = Arc<dyn Fn() -> Option<i32> + Send + Sync>;

/// The color of a number past the sixteen that a theme names: a cube, then grays.
pub fn fixed_color(number: u8) -> u32 {
    let [r, g, b] = match number.saturating_sub(16) {
        n @ 0..216 => {
            [n / 36, n / 6 % 6, n % 6].map(|step| [0, 95, 135, 175, 215, 255][usize::from(step)])
        }
        n => [8 + (n - 216) * 10; 3],
    };
    u32::from_be_bytes([0, r, g, b])
}

/// The view, and who wants to know of it.
#[derive(Clone)]
pub(crate) struct Watch {
    pub view: View,
    pub reader: Reader,
    /// Who switched on focus reports (1004) and color scheme reports (2031). Only that program
    /// hears of a change, and only while it has the terminal.
    focus: Option<i32>,
    colors: Option<i32>,
    /// Who gave the cursor the shape it has.
    pub cursor: Option<i32>,
}

impl Watch {
    pub fn new(view: View, reader: Reader) -> Self {
        Self {
            view,
            reader,
            focus: None,
            colors: None,
            cursor: None,
        }
    }

    /// The program that asked is gone, or its modes were reset.
    pub fn forget(&mut self) {
        (self.focus, self.colors, self.cursor) = (None, None, None);
    }

    fn focus_report(view: &View) -> &'static str {
        match view.focused {
            Some(true) => "\x1b[I",
            Some(false) => "\x1b[O",
            None => "",
        }
    }

    /// Whether the background is the darker one.
    fn scheme_report(view: &View) -> &'static str {
        let light = |color: u32| {
            let [_, r, g, b] = color.to_be_bytes().map(u32::from);
            299 * r + 587 * g + 114 * b
        };
        match view.colors {
            Some([text, back, ..]) if light(back) < light(text) => "\x1b[?997;1n",
            Some(_) => "\x1b[?997;2n",
            None => "",
        }
    }

    /// What the program in front hears when the view becomes `view`.
    pub fn news(&self, view: &View) -> String {
        let changed = [
            (
                self.focus,
                view.focused != self.view.focused,
                Self::focus_report(view),
            ),
            (
                self.colors,
                view.colors != self.view.colors,
                Self::scheme_report(view),
            ),
        ];
        let told = |(asker, changed, _): &(Option<i32>, bool, _)| {
            *changed && asker.is_some() && *asker == (self.reader)()
        };
        let news = changed.into_iter().filter(told);
        news.map(|(.., report)| report).collect()
    }

    /// Answers a control sequence that asks for the view or for news of it.
    pub fn csi(&mut self, second: Option<u8>, params: &[&[u16]], op: char) -> String {
        // Inspecting a ConPTY reader requires a console query. Cursor
        // visibility, mouse tracking and other unrelated modes need none.
        let report = |mode: &&[u16]| matches!(**mode, [1004] | [2031]);
        let ours = match (second, params, op) {
            (None, _, 'h' | 'l') => params.iter().any(report),
            (None, [[996]], 'n') | (Some(b'$'), [[1004 | 2031]], 'p') => true,
            _ => false,
        };
        if !ours {
            return String::new();
        }
        let asker = (self.reader)();
        match (second, params, op) {
            // As in xterm.js, the focus is told as soon as its reports are on. What is only shown
            // does not switch them on.
            (None, _, 'h') if asker.is_some() && self.switch(params, asker) => {
                return Self::focus_report(&self.view).to_owned();
            }
            (None, _, 'l') => {
                self.switch(params, None);
            }
            _ if asker.is_none() => {}
            (None, [[996]], 'n') => return Self::scheme_report(&self.view).to_owned(),
            // Neovim follows the colors only where this says that they can be followed.
            (Some(b'$'), [[mode @ (1004 | 2031)]], 'p') => {
                let on = if *mode == 1004 {
                    self.focus
                } else {
                    self.colors
                };
                let state = if on == asker { 1 } else { 2 };
                return format!("\x1b[?{mode};{state}$y");
            }
            _ => {}
        }
        String::new()
    }

    /// Switches the reports among `modes` to the program `asker`, or off. Whether it is news
    /// that this program follows the focus.
    fn switch(&mut self, modes: &[&[u16]], asker: Option<i32>) -> bool {
        let before = self.focus;
        for mode in modes {
            match mode {
                [1004] => self.focus = asker,
                [2031] => self.colors = asker,
                _ => {}
            }
        }
        self.focus != before && self.focus.is_some()
    }

    /// Answers OSC 4, 10, 11 and 12 where they ask for a color. Setting one stays without effect.
    // shortcut: a list in one OSC 4 is answered up to its seventh color, as the parser keeps no
    // more parts of it. Raise that when a program asks so; they ask for one at a time.
    pub fn osc(&self, params: &[&[u8]]) -> String {
        let (Some(colors), [name, rest @ ..]) = (self.view.colors, params) else {
            return String::new();
        };
        let number = |text: &[u8]| std::str::from_utf8(text).ok()?.parse::<u8>().ok();
        // The name of an answer, and its color.
        let asked: Vec<(String, u32)> = match number(name) {
            Some(4) => rest
                .chunks_exact(2)
                .filter(|pair| pair[1] == b"?")
                .filter_map(|pair| {
                    let number = number(pair[0])?;
                    let themed = colors.get(3 + usize::from(number)).copied();
                    let color = themed.unwrap_or_else(|| fixed_color(number));
                    Some((format!("4;{number}"), color))
                })
                .collect(),
            // Each further part is for the next of the three.
            Some(first @ 10..=12) => (first..=12)
                .zip(rest)
                .filter(|(_, value)| **value == b"?")
                .map(|(slot, _)| (slot.to_string(), colors[usize::from(slot) - 10]))
                .collect(),
            _ => return String::new(),
        };
        if asked.is_empty() || (self.reader)().is_none() {
            return String::new();
        }
        let answers = asked.into_iter().map(|(name, color)| {
            let [_, r, g, b] = color.to_be_bytes();
            format!("\x1b]{name};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\")
        });
        answers.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, Ordering};

    const DARK: ViewColors = {
        let mut colors = [0x10_20_30; 19];
        (colors[0], colors[1], colors[2]) = (0xeeeeee, 0x1e1e2e, 0xff8000);
        colors
    };

    /// A watch, and the process group that reads the terminal: zero for none.
    fn watch(view: View) -> (Watch, Arc<AtomicI32>) {
        let reader = Arc::new(AtomicI32::new(7));
        let now = reader.clone();
        let asked = move || Some(now.load(Ordering::Relaxed)).filter(|group| *group != 0);
        (Watch::new(view, Arc::new(asked)), reader)
    }

    fn shown(focused: bool, colors: ViewColors) -> View {
        View {
            focused: Some(focused),
            colors: Some(colors),
            cell: None,
        }
    }

    #[test]
    fn colors_are_told_to_who_reads_the_keyboard_and_only_then() {
        let (watch, reader) = watch(shown(true, DARK));
        let ask = |parts: &[&str]| {
            let parts: Vec<_> = parts.iter().map(|part| part.as_bytes()).collect();
            watch.osc(&parts)
        };
        assert_eq!(ask(&["11", "?"]), "\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\");
        assert_eq!(
            ask(&["10", "?", "#123456", "?"]),
            "\x1b]10;rgb:eeee/eeee/eeee\x1b\\\x1b]12;rgb:ffff/8080/0000\x1b\\"
        );
        assert_eq!(
            ask(&["4", "1", "?", "16", "?", "110", "?", "255", "?"]),
            "\x1b]4;1;rgb:1010/2020/3030\x1b\\\x1b]4;16;rgb:0000/0000/0000\x1b\\\
             \x1b]4;110;rgb:8787/afaf/d7d7\x1b\\\x1b]4;255;rgb:eeee/eeee/eeee\x1b\\"
        );
        for other in [
            &["11", "#000000"][..],
            &["4", "256", "?"],
            &["4", "1"],
            &["4", "x", "?"],
            &["13", "?"],
            &["52", "c", "?"],
            &["11"],
        ] {
            assert_eq!(ask(other), "", "{other:?}");
        }
        reader.store(0, Ordering::Relaxed);
        assert_eq!(ask(&["11", "?"]), "");
        assert_eq!(
            super::tests::watch(View::default()).0.osc(&[b"11", b"?"]),
            ""
        );
    }

    #[test]
    fn only_the_program_that_asked_hears_of_the_focus_and_new_colors() {
        let (mut watch, reader) = watch(shown(false, DARK));
        let mut light = DARK;
        light.swap(0, 1);
        // Nobody asked.
        assert_eq!(watch.news(&shown(true, light)), "");
        assert_eq!(watch.csi(None, &[&[1004], &[2031]], 'h'), "\x1b[O");
        // Asked for again, it is no news, also for a program that repeats itself when told.
        assert_eq!(watch.csi(None, &[&[1004], &[2031]], 'h'), "");
        assert_eq!(watch.csi(Some(b'$'), &[&[1004]], 'p'), "\x1b[?1004;1$y");
        assert_eq!(watch.news(&shown(true, DARK)), "\x1b[I");
        assert_eq!(watch.news(&shown(true, light)), "\x1b[I\x1b[?997;2n");
        assert_eq!(watch.news(&shown(false, DARK)), "");
        // Another program has the terminal, such as the shell after a crash.
        for other in [0, 8] {
            reader.store(other, Ordering::Relaxed);
            assert_eq!(watch.news(&shown(true, light)), "");
        }
        assert_eq!(watch.csi(Some(b'$'), &[&[2031]], 'p'), "\x1b[?2031;2$y");
        assert_eq!(watch.csi(None, &[&[996]], 'n'), "\x1b[?997;1n");
        // Shown text asks for nothing, and does not take the reports from who has them.
        reader.store(0, Ordering::Relaxed);
        for (second, params, op) in [
            (None, [&[1004][..]], 'h'),
            (Some(b'$'), [&[1004]], 'p'),
            (None, [&[996]], 'n'),
        ] {
            assert_eq!(watch.csi(second, &params, op), "");
        }
        reader.store(7, Ordering::Relaxed);
        assert_eq!(watch.news(&shown(true, DARK)), "\x1b[I");
        watch.csi(None, &[&[1004]], 'l');
        assert_eq!(watch.news(&shown(true, light)), "\x1b[?997;2n");
        watch.forget();
        assert_eq!(watch.news(&shown(true, light)), "");
    }
}
