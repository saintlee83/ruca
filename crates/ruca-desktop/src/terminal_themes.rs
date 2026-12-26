//! Orca's terminal themes: the palettes it ships, the user's imported ones and their color
//! overrides, and reading Ghostty, Kitty and Warp configs into themes. The built-in palettes
//! are Orca's (MIT), most of them from the apps they are named after.

use serde::{Deserialize, Serialize};

/// The colors a terminal draws with, `0xrrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    /// Black, red, green, yellow, blue, magenta, cyan and white, then their bright kinds.
    pub ansi: [u32; 16],
}

impl Palette {
    /// The colors a terminal tells its programs of.
    pub fn told(&self) -> ruca_terminal::ViewColors {
        let mut colors = [0; 19];
        colors[..3].copy_from_slice(&[self.foreground, self.background, self.cursor]);
        colors[3..].copy_from_slice(&self.ansi);
        colors
    }
}

/// A palette Orca ships, by its name.
pub struct TerminalTheme {
    pub name: &'static str,
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    pub ansi: [u32; 16],
}

impl TerminalTheme {
    pub fn palette(&self) -> Palette {
        Palette {
            background: self.background,
            foreground: self.foreground,
            cursor: self.cursor,
            selection: self.selection,
            ansi: self.ansi,
        }
    }
}

/// A palette the user imported, by the name it was given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomTheme {
    pub name: String,
    pub palette: Palette,
}

/// The palette named `name`, Orca's or one imported; none for the app's own colors.
pub fn find(name: &str, custom: &[CustomTheme]) -> Option<Palette> {
    BUILT_IN
        .iter()
        .find(|theme| theme.name == name)
        .map(TerminalTheme::palette)
        .or_else(|| custom.iter().find(|t| t.name == name).map(|t| t.palette))
}

/// Orca's color overrides: `background`, `foreground`, `cursor`, `selection` or `color0` to
/// `color15`, each `#rrggbb`, laid over `palette`.
pub fn overridden(mut palette: Palette, overrides: &[(String, String)]) -> Palette {
    for (key, value) in overrides {
        let Some(color) = hex(value) else { continue };
        match key.as_str() {
            "background" => palette.background = color,
            "foreground" => palette.foreground = color,
            "cursor" => palette.cursor = color,
            "selection" => palette.selection = color,
            other => {
                let at = other
                    .strip_prefix("color")
                    .and_then(|n| n.parse::<usize>().ok());
                if let Some(slot) = at.and_then(|at| palette.ansi.get_mut(at)) {
                    *slot = color;
                }
            }
        }
    }
    palette
}

/// `#rrggbb` or `rrggbb` as `0xrrggbb`.
pub fn hex(value: &str) -> Option<u32> {
    let digits = value.trim().trim_matches(|c| c == '\'' || c == '"');
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    (digits.len() == 6).then(|| u32::from_str_radix(digits, 16).ok())?
}

/// Orca's Import themes: the colors of Ghostty's config, kitty.conf or every Warp theme, as
/// themes named after them; or why there was nothing to import.
pub fn import(source: &str) -> Result<Vec<CustomTheme>, String> {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or("No home folder to look in.")?;
    let read = |paths: &[std::path::PathBuf]| {
        paths
            .iter()
            .find_map(|path| std::fs::read_to_string(path).ok())
    };
    let theme = |name: &str, palette: Option<Palette>| {
        palette.map(|palette| CustomTheme {
            name: name.to_owned(),
            palette,
        })
    };
    match source {
        "ghostty" => {
            let paths = [
                home.join(".config/ghostty/config"),
                home.join("Library/Application Support/com.mitchellh.ghostty/config"),
            ];
            let config = read(&paths).ok_or("No Ghostty config found on this computer.")?;
            let found = theme("Ghostty", from_ghostty(&config));
            found
                .map(|t| vec![t])
                .ok_or_else(|| "The Ghostty config sets no colors.".into())
        }
        "kitty" => {
            let config = read(&[home.join(".config/kitty/kitty.conf")])
                .ok_or("No kitty.conf found on this computer.")?;
            let found = theme("Kitty", from_kitty(&config));
            found
                .map(|t| vec![t])
                .ok_or_else(|| "kitty.conf sets no colors.".into())
        }
        _ => {
            let entries = std::fs::read_dir(home.join(".warp/themes"))
                .map_err(|_| "No Warp themes found on this computer.".to_owned())?;
            let themes: Vec<CustomTheme> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|e| e == "yaml" || e == "yml"))
                .filter_map(|path| {
                    let name = path.file_stem()?.to_string_lossy().into_owned();
                    theme(&name, from_warp(&std::fs::read_to_string(&path).ok()?))
                })
                .collect();
            if themes.is_empty() {
                Err("No Warp themes found on this computer.".into())
            } else {
                Ok(themes)
            }
        }
    }
}

/// The palette a theme file starts from: Ghostty's, which Ruca draws with by default.
fn base() -> Palette {
    BUILT_IN[0].palette()
}

/// A Ghostty config's colors: `background`, `foreground`, `cursor-color`,
/// `selection-background` and `palette = N=#rrggbb`. None when it sets no color.
pub fn from_ghostty(config: &str) -> Option<Palette> {
    let mut palette = base();
    let mut any = false;
    for line in config.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let slot = match key {
            "background" => Some(&mut palette.background),
            "foreground" => Some(&mut palette.foreground),
            "cursor-color" => Some(&mut palette.cursor),
            "selection-background" => Some(&mut palette.selection),
            "palette" => value
                .split_once('=')
                .and_then(|(n, _)| n.trim().parse::<usize>().ok())
                .and_then(|n| palette.ansi.get_mut(n)),
            _ => None,
        };
        let value = value.rsplit('=').next().unwrap_or(value);
        if let (Some(slot), Some(color)) = (slot, hex(value)) {
            *slot = color;
            any = true;
        }
    }
    any.then_some(palette)
}

/// A kitty.conf's colors: `background`, `foreground`, `cursor`, `selection_background` and
/// `color0` to `color15`.
pub fn from_kitty(config: &str) -> Option<Palette> {
    let mut palette = base();
    let mut any = false;
    for line in config.lines() {
        let mut words = line.split_whitespace();
        let (Some(key), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        let slot = match key {
            "background" => Some(&mut palette.background),
            "foreground" => Some(&mut palette.foreground),
            "cursor" => Some(&mut palette.cursor),
            "selection_background" => Some(&mut palette.selection),
            other => other
                .strip_prefix("color")
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| palette.ansi.get_mut(n)),
        };
        if let (Some(slot), Some(color)) = (slot, hex(value)) {
            *slot = color;
            any = true;
        }
    }
    any.then_some(palette)
}

/// A Warp theme's YAML: `background`, `foreground`, `accent` for the cursor, and
/// `terminal_colors` with `normal` and `bright` colors by name.
pub fn from_warp(yaml: &str) -> Option<Palette> {
    const NAMES: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    let mut palette = base();
    let mut any = false;
    let mut bright = None;
    for line in yaml.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "normal" => bright = Some(false),
            "bright" => bright = Some(true),
            _ => {}
        }
        let slot = match key {
            "background" => Some(&mut palette.background),
            "foreground" => Some(&mut palette.foreground),
            "accent" => Some(&mut palette.cursor),
            name => NAMES.iter().position(|n| *n == name).and_then(|at| {
                let at = at + if bright? { 8 } else { 0 };
                palette.ansi.get_mut(at)
            }),
        };
        if let (Some(slot), Some(color)) = (slot, hex(value)) {
            *slot = color;
            any = true;
        }
    }
    any.then_some(palette)
}

pub const BUILT_IN: [TerminalTheme; 31] = [
    TerminalTheme {
        name: "Ghostty Default Style Dark",
        background: 0x282c34,
        foreground: 0xffffff,
        cursor: 0xffffff,
        selection: 0x5a7898,
        ansi: [
            0x1d1f21, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xc5c8c6,
            0x666666, 0xd54e53, 0xb9ca4a, 0xe7c547, 0x7aa6da, 0xc397d8, 0x70c0b1, 0xeaeaea,
        ],
    },
    TerminalTheme {
        name: "Builtin Tango Light",
        background: 0xffffff,
        foreground: 0x2e3434,
        cursor: 0x2e3434,
        selection: 0xaccef7,
        ansi: [
            0x2e3436, 0xcc0000, 0x4e9a06, 0x8e7700, 0x3465a4, 0x75507b, 0x05727e, 0x6a6a6a,
            0x555753, 0xef2929, 0x1b7a1b, 0x6d5a00, 0x204a87, 0xad7fa8, 0x034b50, 0x3d3d3d,
        ],
    },
    TerminalTheme {
        name: "Dracula",
        background: 0x282a36,
        foreground: 0xf8f8f2,
        cursor: 0xf8f8f2,
        selection: 0x44475a,
        ansi: [
            0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
            0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
        ],
    },
    TerminalTheme {
        name: "One Dark",
        background: 0x282c34,
        foreground: 0xabb2bf,
        cursor: 0x528bff,
        selection: 0x3e4451,
        ansi: [
            0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
            0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
        ],
    },
    TerminalTheme {
        name: "Nord",
        background: 0x2e3440,
        foreground: 0xd8dee9,
        cursor: 0xd8dee9,
        selection: 0x434c5e,
        ansi: [
            0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
            0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
        ],
    },
    TerminalTheme {
        name: "Monokai",
        background: 0x272822,
        foreground: 0xf8f8f2,
        cursor: 0xf8f8f0,
        selection: 0x49483e,
        ansi: [
            0x272822, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2,
            0x75715e, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf9f8f5,
        ],
    },
    TerminalTheme {
        name: "Tokyo Night",
        background: 0x1a1b26,
        foreground: 0xc0caf5,
        cursor: 0xc0caf5,
        selection: 0x33467c,
        ansi: [
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
        ],
    },
    TerminalTheme {
        name: "Gruvbox Dark",
        background: 0x282828,
        foreground: 0xebdbb2,
        cursor: 0xebdbb2,
        selection: 0x504945,
        ansi: [
            0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
            0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
        ],
    },
    TerminalTheme {
        name: "Catppuccin Mocha",
        background: 0x1e1e2e,
        foreground: 0xcdd6f4,
        cursor: 0xf5e0dc,
        selection: 0x585b70,
        ansi: [
            0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
            0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
        ],
    },
    TerminalTheme {
        name: "Solarized Dark",
        background: 0x002b36,
        foreground: 0x839496,
        cursor: 0x839496,
        selection: 0x073642,
        ansi: [
            0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
            0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
        ],
    },
    TerminalTheme {
        name: "Material Dark",
        background: 0x263238,
        foreground: 0xeeffff,
        cursor: 0xffcc00,
        selection: 0x546e7a,
        ansi: [
            0x000000, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xeeffff,
            0x546e7a, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
        ],
    },
    TerminalTheme {
        name: "Ayu Dark",
        background: 0x0a0e14,
        foreground: 0xb3b1ad,
        cursor: 0xe6b450,
        selection: 0x273747,
        ansi: [
            0x01060e, 0xea6c73, 0x91b362, 0xf9af4f, 0x53bdfa, 0xfae994, 0x90e1c6, 0xc7c7c7,
            0x686868, 0xf07178, 0xc2d94c, 0xffb454, 0x59c2ff, 0xffee99, 0x95e6cb, 0xffffff,
        ],
    },
    TerminalTheme {
        name: "Nightfox",
        background: 0x192330,
        foreground: 0xcdcecf,
        cursor: 0xcdcecf,
        selection: 0x2b3b51,
        ansi: [
            0x393b44, 0xc94f6d, 0x81b29a, 0xdbc074, 0x719cd6, 0x9d79d6, 0x63cdcf, 0xdfdfe0,
            0x575860, 0xd16983, 0x8ebaa4, 0xe0c989, 0x86abdc, 0xbaa1e2, 0x7ad5d6, 0xe4e4e5,
        ],
    },
    TerminalTheme {
        name: "Kanagawa",
        background: 0x1f1f28,
        foreground: 0xdcd7ba,
        cursor: 0xc8c093,
        selection: 0x2d4f67,
        ansi: [
            0x090618, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
            0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
        ],
    },
    TerminalTheme {
        name: "Rose Pine",
        background: 0x191724,
        foreground: 0xe0def4,
        cursor: 0x524f67,
        selection: 0x403d52,
        ansi: [
            0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
        ],
    },
    TerminalTheme {
        name: "Everforest Dark",
        background: 0x2d353b,
        foreground: 0xd3c6aa,
        cursor: 0xd3c6aa,
        selection: 0x543a48,
        ansi: [
            0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
            0x697379, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
        ],
    },
    TerminalTheme {
        name: "Palenight",
        background: 0x292d3e,
        foreground: 0xa6accd,
        cursor: 0xffcc00,
        selection: 0x434758,
        ansi: [
            0x292d3e, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xa6accd,
            0x676e95, 0xf07178, 0xc3e88d, 0xffcb6b, 0x82aaff, 0xc792ea, 0x89ddff, 0xffffff,
        ],
    },
    TerminalTheme {
        name: "Horizon Dark",
        background: 0x1c1e26,
        foreground: 0xe0e0e0,
        cursor: 0xe95678,
        selection: 0x2e303e,
        ansi: [
            0x16161c, 0xe95678, 0x29d398, 0xfab795, 0x26bbd9, 0xee64ac, 0x59e1e3, 0xd5d8da,
            0x6c6f93, 0xec6a88, 0x3fdaa4, 0xfbc3a7, 0x3fc4de, 0xf075b5, 0x6be4e6, 0xf0f0f0,
        ],
    },
    TerminalTheme {
        name: "Night Owl",
        background: 0x011627,
        foreground: 0xd6deeb,
        cursor: 0x80a4c2,
        selection: 0x1d3b53,
        ansi: [
            0x011627, 0xef5350, 0x22da6e, 0xaddb67, 0x82aaff, 0xc792ea, 0x21c7a8, 0xffffff,
            0x575656, 0xef5350, 0x22da6e, 0xffeb95, 0x82aaff, 0xc792ea, 0x7fdbca, 0xffffff,
        ],
    },
    TerminalTheme {
        name: "Slatewave",
        background: 0x282c34,
        foreground: 0xe2e8f0,
        cursor: 0x5eead4,
        selection: 0x334155,
        ansi: [
            0x1e293b, 0xfb7185, 0x5eead4, 0xf59e0b, 0x38bdf8, 0xb388ff, 0x0e7490, 0xe2e8f0,
            0x475569, 0xef5350, 0x99f6e4, 0xfcd34d, 0x7dd3fc, 0xc4b5fd, 0x67e8f9, 0xf1f5f9,
        ],
    },
    TerminalTheme {
        name: "Solarized Light",
        background: 0xfdf6e3,
        foreground: 0x657b83,
        cursor: 0x657b83,
        selection: 0xeee8d5,
        ansi: [
            0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
            0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
        ],
    },
    TerminalTheme {
        name: "One Light",
        background: 0xfafafa,
        foreground: 0x383a42,
        cursor: 0x526fff,
        selection: 0xe5e5e6,
        ansi: [
            0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0xa0a1a7,
            0x696c77, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0xfafafa,
        ],
    },
    TerminalTheme {
        name: "Catppuccin Latte",
        background: 0xeff1f5,
        foreground: 0x4c4f69,
        cursor: 0xdc8a78,
        selection: 0xacb0be,
        ansi: [
            0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
            0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
        ],
    },
    TerminalTheme {
        name: "GitHub Light",
        background: 0xffffff,
        foreground: 0x24292e,
        cursor: 0x044289,
        selection: 0xc8c8fa,
        ansi: [
            0x24292e, 0xd73a49, 0x28a745, 0xdbab09, 0x0366d6, 0x5a32a3, 0x0598bc, 0x6a737d,
            0x959da5, 0xcb2431, 0x22863a, 0xb08800, 0x005cc5, 0x5a32a3, 0x3192aa, 0xd1d5da,
        ],
    },
    TerminalTheme {
        name: "Rose Pine Dawn",
        background: 0xfaf4ed,
        foreground: 0x575279,
        cursor: 0x9893a5,
        selection: 0xdfdad9,
        ansi: [
            0xf2e9e1, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
            0x9893a5, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
        ],
    },
    TerminalTheme {
        name: "Gruvbox Light",
        background: 0xfbf1c7,
        foreground: 0x3c3836,
        cursor: 0x3c3836,
        selection: 0xebdbb2,
        ansi: [
            0xfbf1c7, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
            0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836,
        ],
    },
    TerminalTheme {
        name: "Tokyo Night Light",
        background: 0xd5d6db,
        foreground: 0x343b58,
        cursor: 0x343b58,
        selection: 0x9699a3,
        ansi: [
            0x0f0f14, 0x8c4351, 0x485e30, 0x8f5e15, 0x34548a, 0x5a4a78, 0x0f4b6e, 0x343b58,
            0x9699a3, 0x8c4351, 0x485e30, 0x8f5e15, 0x34548a, 0x5a4a78, 0x0f4b6e, 0x343b58,
        ],
    },
    TerminalTheme {
        name: "Everforest Light",
        background: 0xfdf6e3,
        foreground: 0x5c6a72,
        cursor: 0x5c6a72,
        selection: 0xe6e2cc,
        ansi: [
            0x5c6a72, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0xdfd9a8,
            0x939f91, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0xfdf6e3,
        ],
    },
    TerminalTheme {
        name: "Tango Dark",
        background: 0x000000,
        foreground: 0xd3d7cf,
        cursor: 0xd3d7cf,
        selection: 0x555753,
        ansi: [
            0x2e3436, 0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a, 0xd3d7cf,
            0x555753, 0xef2929, 0x8ae234, 0xfce94f, 0x729fcf, 0xad7fa8, 0x34e2e2, 0xeeeeec,
        ],
    },
    TerminalTheme {
        name: "Homebrew",
        background: 0x000000,
        foreground: 0x00ff00,
        cursor: 0x00ff00,
        selection: 0x005500,
        ansi: [
            0x000000, 0x990000, 0x00a600, 0x999900, 0x0000b2, 0xb200b2, 0x00a6b2, 0xbfbfbf,
            0x666666, 0xe50000, 0x00d900, 0xe5e500, 0x0000ff, 0xe500e5, 0x00e5e5, 0xe5e5e5,
        ],
    },
    TerminalTheme {
        name: "Snazzy",
        background: 0x282a36,
        foreground: 0xeff0eb,
        cursor: 0x97979b,
        selection: 0x3e404a,
        ansi: [
            0x282a36, 0xff5c57, 0x5af78e, 0xf3f99d, 0x57c7ff, 0xff6ac1, 0x9aedfe, 0xf1f1f0,
            0x686868, 0xff5c57, 0x5af78e, 0xf3f99d, 0x57c7ff, 0xff6ac1, 0x9aedfe, 0xf1f1f0,
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configs_of_other_terminals_read_as_palettes() {
        let ghostty = "background = #101010\npalette = 1=#ff0000\ntheme = something\n";
        let read = from_ghostty(ghostty).unwrap();
        assert_eq!((read.background, read.ansi[1]), (0x101010, 0xff0000));
        assert_eq!(read.foreground, base().foreground);
        let kitty = "# a comment\nforeground #eeeeee\ncolor15 #fafafa\nfont_size 12\n";
        let read = from_kitty(kitty).unwrap();
        assert_eq!((read.foreground, read.ansi[15]), (0xeeeeee, 0xfafafa));
        let warp = "accent: '#00ff00'\nbackground: '#000000'\nterminal_colors:\n  normal:\n    red: '#aa0000'\n  bright:\n    red: '#ff5555'\n";
        let read = from_warp(warp).unwrap();
        assert_eq!(
            (read.cursor, read.ansi[1], read.ansi[9]),
            (0x00ff00, 0xaa0000, 0xff5555)
        );
        assert_eq!(from_kitty("font_size 12"), None);
    }

    #[test]
    fn overrides_lay_over_a_theme_and_themes_are_found_by_name() {
        let dracula = find("Dracula", &[]).unwrap();
        let over = [
            ("color4".to_owned(), "#123456".to_owned()),
            ("cursor".to_owned(), "bad".to_owned()),
        ];
        let laid = overridden(dracula, &over);
        assert_eq!(laid.ansi[4], 0x123456);
        assert_eq!(laid.cursor, dracula.cursor);
        let custom = [CustomTheme {
            name: "Mine".into(),
            palette: base(),
        }];
        assert_eq!(find("Mine", &custom), Some(base()));
        assert_eq!(find("Nothing", &custom), None);
    }
}
