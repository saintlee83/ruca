//! DEC's Sixel graphics: a picture as characters, each of them six pixels high.
use crate::view::fixed_color;

/// The registers of the VT340 at its start, in percent, then the colors of the terminal.
const VT340: [[u8; 3]; 16] = [
    [0, 0, 0],
    [20, 20, 80],
    [80, 13, 13],
    [20, 80, 20],
    [80, 20, 80],
    [20, 80, 80],
    [80, 80, 20],
    [53, 53, 53],
    [26, 26, 26],
    [33, 33, 60],
    [60, 26, 26],
    [33, 60, 33],
    [60, 33, 60],
    [33, 60, 60],
    [60, 60, 33],
    [80, 80, 80],
];
pub(super) const REGISTERS: usize = 4096;
/// More than any picture that is shown measures.
const FAR: u32 = 1 << 20;

enum Token {
    /// The register to draw with, and its new color: the color space and three values.
    Color(u32, Option<[u32; 4]>),
    /// Six pixels, the lowest bit on top, and how often.
    Cells(u8, u32),
    /// Back to the left edge.
    Return,
    /// To the next six rows.
    Next,
    /// The size of the picture, if it says so before it draws.
    Size([u32; 2]),
}

/// Reads tokens until `each` says that it has enough.
fn read(data: &[u8], mut each: impl FnMut(Token) -> bool) {
    let mut at = 0;
    // The numbers after a control character, up to five of them.
    let numbers = |at: &mut usize| {
        let mut numbers = [None::<u32>; 5];
        let mut slot = 0;
        while let Some(b) = data.get(*at) {
            match b {
                b'0'..=b'9' => {
                    if let Some(number) = numbers.get_mut(slot) {
                        let digit = u32::from(b - b'0');
                        *number = Some((number.unwrap_or(0) * 10 + digit).min(FAR));
                    }
                }
                b';' => slot += 1,
                b'\n' | b'\r' => {}
                _ => break,
            }
            *at += 1;
        }
        numbers
    };
    while let Some(b) = data.get(at) {
        at += 1;
        let token = match b {
            b'?'..=b'~' => Token::Cells(b - b'?', 1),
            b'!' => {
                let count = numbers(&mut at)[0].unwrap_or(1).max(1);
                let Some(b @ b'?'..=b'~') = data.get(at) else {
                    continue;
                };
                at += 1;
                Token::Cells(b - b'?', count)
            }
            b'#' => {
                let [register, space, x, y, z] = numbers(&mut at);
                let values = [x, y, z].map(|value| value.unwrap_or(0));
                let color = space.map(|space| [space, values[0], values[1], values[2]]);
                Token::Color(register.unwrap_or(0), color)
            }
            b'"' => match numbers(&mut at) {
                [_, _, Some(width @ 1..), Some(height @ 1..), _] => Token::Size([width, height]),
                _ => continue,
            },
            b'$' => Token::Return,
            b'-' => Token::Next,
            _ => continue,
        };
        if !each(token) {
            return;
        }
    }
}

/// The size a picture says it has, or else what it draws on.
pub(super) fn size(data: &[u8]) -> [u32; 2] {
    let (mut width, mut x, mut bands, mut last) = (0, 0, 0, 0);
    let mut said = None;
    read(data, |token| {
        match token {
            Token::Size(size) if width == 0 && bands == 0 => said = Some(size),
            Token::Cells(cells, count) => {
                x = (x + count).min(FAR);
                width = width.max(x);
                last = last.max(8 - cells.leading_zeros());
            }
            Token::Return => x = 0,
            Token::Next => {
                (x, last) = (0, 0);
                bands = (bands + 1).min(FAR);
            }
            Token::Color(..) | Token::Size(_) => {}
        }
        said.is_none()
    });
    said.unwrap_or([width, (bands * 6 + last).min(FAR)])
}

fn percent(value: u32) -> u8 {
    ((value.min(100) * 255 + 50) / 100) as u8
}

fn color([space, x, y, z]: [u32; 4]) -> [u8; 4] {
    let [r, g, b] = if space == 1 {
        // Hue in degrees from blue, lightness and saturation.
        let (l, s) = (y.min(100) as f32 / 100.0, z.min(100) as f32 / 100.0);
        let strong = s * l.min(1.0 - l);
        [0, 8, 4].map(|n| {
            let k = (n as f32 + ((x + 240) % 360) as f32 / 30.0) % 12.0;
            let part = l - strong * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
            (part * 255.0).round() as u8
        })
    } else {
        [x, y, z].map(percent)
    };
    [r, g, b, 255]
}

/// The pixels of a picture of this size, as RGBA. `background` is what it does not draw on.
pub(super) fn decode(data: &[u8], [width, height]: [u32; 2], background: [u8; 4]) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    let mut pixels = background.repeat(width * height);
    let mut registers = [[0; 4]; REGISTERS];
    for (at, register) in registers.iter_mut().enumerate().take(256) {
        let [r, g, b] = match VT340.get(at) {
            Some(color) => color.map(|part| percent(part.into())),
            None => {
                let [_, r, g, b] = fixed_color(at as u8).to_be_bytes();
                [r, g, b]
            }
        };
        *register = [r, g, b, 255];
    }
    let (mut ink, mut x, mut top) = (registers[0], 0, 0);
    // A few characters can ask for many pixels, again and again.
    let mut left = 16 * width * height + (1 << 20);
    read(data, |token| {
        match token {
            Token::Color(register, set) => {
                let register = &mut registers[register as usize % REGISTERS];
                if let Some(set) = set {
                    *register = color(set);
                }
                ink = *register;
            }
            Token::Cells(cells, count) => {
                let end = (x + count as usize).min(width.max(x));
                for bit in (0..6).filter(|bit| cells >> bit & 1 == 1) {
                    let row = (top + bit) * width;
                    if top + bit < height && x < end {
                        left = left.saturating_sub(end - x);
                        for pixel in pixels[(row + x) * 4..(row + end) * 4].chunks_exact_mut(4) {
                            pixel.copy_from_slice(&ink);
                        }
                    }
                }
                x = end;
            }
            Token::Return => x = 0,
            Token::Next => (x, top) = (0, top + 6),
            Token::Size(_) => {}
        }
        left > 0 && top < height
    });
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(data: &str, background: [u8; 4]) -> ([u32; 2], Vec<u8>) {
        let size = size(data.as_bytes());
        (size, decode(data.as_bytes(), size, background))
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const NONE: [u8; 4] = [0; 4];

    #[test]
    fn a_picture_is_as_large_as_it_says_or_as_it_draws() {
        // "A" is the second pixel from above, "~" all six.
        for (data, expected) in [
            ("~~", [2, 6]),
            ("#1!5A$#2~", [5, 6]),
            ("AA-A", [2, 8]),
            ("~~-", [2, 6]),
            ("\"1;1;20;10#0~", [20, 10]),
            ("\"1;1~", [1, 6]),
            ("\"1;1;0;4~~", [2, 6]),
            ("#3", [0, 0]),
            ("", [0, 0]),
            ("!99999999999~", [FAR, 6]),
        ] {
            assert_eq!(size(data.as_bytes()), expected, "{data}");
        }
    }

    #[test]
    fn colors_repeats_and_lines_land_where_they_belong() {
        let (size, pixels) = shown("#1;2;100;0;0#1!2@$#2;1;0;50;100??@-#1A", NONE);
        assert_eq!(size, [3, 8]);
        let at = |x: usize, y: usize| pixels[(y * 3 + x) * 4..][..4].to_vec();
        assert_eq!([at(0, 0), at(1, 0), at(2, 0)], [RED, RED, BLUE]);
        assert_eq!([at(0, 1), at(0, 6), at(0, 7)], [NONE, NONE, RED]);
        // What lies outside the size it said is left out.
        let (size, pixels) = shown("\"1;1;2;1#1;2;100;0;0!9~-~", BLUE);
        assert_eq!((size, pixels), ([2, 1], [RED, RED].concat()));
        assert_eq!(color([1, 120, 50, 100]), RED);
        assert_eq!(color([1, 240, 50, 100]), [0, 255, 0, 255]);
        assert_eq!(color([1, 7, 100, 100]), [255; 4]);
        // The registers of the VT340, and those past the 256 that have a color.
        assert_eq!(shown("#1@", NONE).1, [51, 51, 204, 255]);
        assert_eq!(shown("#300@", BLUE).1, NONE);
    }

    #[test]
    fn broken_and_hostile_data_ends() {
        for data in [
            "!",
            "#",
            "\"",
            "!5",
            "#1;",
            "!0~",
            "\"1;1;1;1;1;1;1~",
            ";;~",
        ] {
            let (size, pixels) = shown(data, NONE);
            assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize, "{data}");
        }
        let many = "\"1;1;2000;2000".to_owned() + &"!2000~$".repeat(1_000_000);
        let begun = std::time::Instant::now();
        assert_eq!(shown(&many, NONE).0, [2000, 2000]);
        assert!(begun.elapsed() < std::time::Duration::from_secs(20));
    }
}
