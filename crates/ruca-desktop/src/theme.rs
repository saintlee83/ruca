//! Orca's design tokens for the egui shell.
//!
//! Values mirror `src/renderer/src/assets/main.css` at the pinned upstream commit. A theme pack
//! overrides the eight tokens Ruca stores; every other role is derived from those so light, dark
//! and themed palettes stay in step.

use eframe::egui::{self, Color32, CornerRadius, FontId, Stroke, TextStyle};
use ruca_workspace::Theme;

/// `--app-header-height`: sidebar header, tab strip and right sidebar activity bar.
pub const HEADER_HEIGHT: f32 = 36.0;
/// The room the window buttons take at the left of the top bar, where the content runs
/// under the title bar.
pub const TRAFFIC_LIGHTS: f32 = if cfg!(target_os = "macos") { 72.0 } else { 0.0 };
pub const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Sub-header under the tab strip (editor path row, changes view switch).
pub const TOOLBAR_HEIGHT: f32 = 32.0;
/// `rounded-md` at `--radius: 0.625rem`.
pub const RADIUS: u8 = 6;
/// Orca's E′ pane cards: their corners, and the frame showing between them.
pub const CARD_RADIUS: u8 = 8;
pub const GUTTER: f32 = 6.0;
/// Orca's pill tabs: their height in the strip, and the gap between them.
pub const PILL_HEIGHT: f32 = 26.0;
pub const PILL_GAP: f32 = 6.0;

pub fn sans(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// `color-mix(in srgb, top amount, base)`.
pub fn mix(top: Color32, amount: f32, base: Color32) -> Color32 {
    let channel = |a: u8, b: u8| (f32::from(a) * amount + f32::from(b) * (1.0 - amount)).round();
    Color32::from_rgb(
        channel(top.r(), base.r()) as u8,
        channel(top.g(), base.g()) as u8,
        channel(top.b(), base.b()) as u8,
    )
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// App canvas behind the workbench.
    pub background: Color32,
    pub foreground: Color32,
    /// Tab strip, status bar and panels lifted off the canvas.
    pub card: Color32,
    pub popover: Color32,
    /// The single affirmative action in a flow.
    pub primary: Color32,
    pub primary_foreground: Color32,
    pub secondary: Color32,
    pub muted_foreground: Color32,
    /// Hover and current-row fill on `card`, `popover` and `sidebar` surfaces.
    pub accent: Color32,
    pub border: Color32,
    /// Outline of fields and outline buttons.
    pub input: Color32,
    pub ring: Color32,
    pub destructive: Color32,
    pub editor_surface: Color32,
    /// Left project and worktree list.
    pub worktree_sidebar: Color32,
    pub worktree_sidebar_accent: Color32,
    /// Right sidebar.
    pub sidebar: Color32,
    pub sidebar_accent: Color32,
    /// Orca's selected pill tab.
    pub tab_active: Color32,
    pub unread: Color32,
    pub link: Color32,
    pub status_success: Color32,
    pub status_warning: Color32,
    pub git_added: Color32,
    pub git_modified: Color32,
    pub git_deleted: Color32,
    pub git_untracked: Color32,
}

impl Palette {
    pub fn resolve(dark: bool, theme: Option<&Theme>) -> Self {
        let token = |name: &str| {
            theme
                .and_then(|t| t.colors.get(name))
                .map(|c| Color32::from_rgb(c[0], c[1], c[2]))
        };
        let pick =
            |dark_value: u32, light_value: u32| hex(if dark { dark_value } else { light_value });
        let themed = theme.is_some();

        let background = token("--background").unwrap_or(pick(0x0a0a0a, 0xffffff));
        let foreground = token("--foreground").unwrap_or(pick(0xf0f0f0, 0x0a0a0a));
        let lift = |dark_amount: f32, light_amount: f32, base: Color32| {
            mix(
                foreground,
                if dark { dark_amount } else { light_amount },
                base,
            )
        };
        // A themed canvas needs surfaces mixed from its own colors; the stock grays would clash.
        let card = token("--popover").unwrap_or(if themed {
            lift(0.05, 0.0, background)
        } else {
            pick(0x171717, 0xffffff)
        });
        let worktree_sidebar = if themed {
            token("--sidebar").unwrap_or(lift(0.14, 0.04, background))
        } else {
            pick(0x2a2a2a, 0xf5f5f5)
        };
        let accent = token("--accent").unwrap_or(if themed {
            lift(0.22, 0.04, background)
        } else {
            pick(0x404040, 0xf5f5f5)
        });
        let primary = token("--primary").unwrap_or(pick(0xe5e5e5, 0x171717));
        let luminance = 0.299 * f32::from(primary.r())
            + 0.587 * f32::from(primary.g())
            + 0.114 * f32::from(primary.b());
        let border = token("--border").unwrap_or(if dark {
            Color32::from_white_alpha(18)
        } else {
            hex(0xe5e5e5)
        });
        Self {
            dark,
            background,
            foreground,
            card,
            popover: token("--popover").unwrap_or(card),
            primary,
            primary_foreground: hex(if luminance > 140.0 {
                0x171717
            } else {
                0xfafafa
            }),
            secondary: if themed {
                lift(0.1, 0.04, background)
            } else {
                pick(0x262626, 0xf5f5f5)
            },
            muted_foreground: if themed {
                lift(0.7, 0.62, background)
            } else {
                pick(0xacacac, 0x696969)
            },
            accent,
            border,
            input: if dark {
                Color32::from_white_alpha(38)
            } else {
                border
            },
            ring: pick(0x737373, 0xa1a1a1),
            // These and the Git colors are Orca's hues, moved to 4.5:1 on every surface.
            destructive: pick(0xff7072, 0xcc0012),
            editor_surface: token("--editor-surface").unwrap_or(if themed {
                background
            } else {
                pick(0x1e1e1e, 0xffffff)
            }),
            worktree_sidebar,
            worktree_sidebar_accent: if themed {
                lift(0.06, 0.05, worktree_sidebar)
            } else {
                pick(0x353535, 0xeaeaea)
            },
            // Orca's E′ shell frame: the right sidebar sits on it as the left one does.
            sidebar: worktree_sidebar,
            sidebar_accent: if themed {
                lift(0.06, 0.05, worktree_sidebar)
            } else {
                pick(0x353535, 0xeaeaea)
            },
            // Orca's --tab-contrast-mix: the foreground into the card, 14% dark and 10% light.
            tab_active: mix(foreground, if dark { 0.14 } else { 0.10 }, card),
            unread: pick(0x51a2ff, 0x2b7fff),
            link: pick(0x58a6ff, 0x0860c5),
            status_success: pick(0x86efac, 0x147638),
            status_warning: pick(0xeab308, 0x915706),
            git_added: pick(0x81b88b, 0x4f6f0b),
            git_modified: pick(0xe2c08d, 0x895503),
            git_deleted: pick(0xec8172, 0xad0707),
            git_untracked: pick(0x73c991, 0x007100),
        }
    }

    /// Hairline between regions and rows.
    pub fn hairline(&self) -> Stroke {
        Stroke {
            width: 1.0,
            color: self.border,
        }
    }

    /// Stronger seam for a split the eye has to find, such as a selected card's edge.
    pub fn divider(&self, surface: Color32) -> Color32 {
        mix(self.foreground, 0.15, surface)
    }

    /// A translucent wash of the foreground, for a tint that has to work on any surface.
    pub fn wash(&self, amount: f32) -> Color32 {
        self.foreground.gamma_multiply(amount)
    }

    /// Orca's shell frame: the one surface the sidebars, the tab strips, the gaps between pane
    /// cards and the status bar all sit on.
    pub fn frame(&self) -> Color32 {
        self.worktree_sidebar
    }

    /// A pill tab under the pointer.
    pub fn pill_hover(&self) -> Color32 {
        self.wash(if self.dark { 0.06 } else { 0.05 })
    }

    /// The selected pill of a strip whose group does not have the keyboard.
    pub fn pill_unfocused(&self) -> Color32 {
        mix(
            self.tab_active,
            if self.dark { 0.4 } else { 0.65 },
            self.frame(),
        )
    }

    /// Hover fill for a row or ghost button on `surface`, softer than the current-row fill.
    pub fn hover(&self, surface: Color32) -> Color32 {
        mix(
            self.foreground,
            if self.dark { 0.07 } else { 0.05 },
            surface,
        )
    }

    /// Orca's drag handle design D, from `--split-divider-hover` (#71717a light, #a1a1aa
    /// dark): the band, that grey at 6% light and 14% dark, and the line down its middle,
    /// the grey mixed 85% light and 100% dark into the card.
    pub fn divider_band(&self) -> (Color32, Color32) {
        let (grey, band, line) = if self.dark {
            (hex(0xa1a1aa), 0.14, 1.0)
        } else {
            (hex(0x71717a), 0.06, 0.85)
        };
        (grey.gamma_multiply(band), mix(grey, line, self.card))
    }

    /// `--terminal-pane-locate`: the blue a pane's edge flashes in.
    pub fn locate(&self) -> Color32 {
        hex(if self.dark { 0x51a2ff } else { 0x155dfc })
    }

    /// Orca's strip-tinted pane toolbar: `--app-canvas` under it (#fafafa light; dark the
    /// card 46% into the background, #101010), its `--strip-border` line (the foreground at
    /// 8% light, 6% dark) and the `--toolbar-field` of its address (black 6% over the canvas
    /// light, #ebebeb; `--muted` dark, #262626). Only the macOS browser tab has one.
    #[cfg(target_os = "macos")]
    pub fn strip_toolbar(&self) -> (Color32, Color32, Color32) {
        if self.dark {
            let canvas = mix(self.card, 0.46, self.background);
            (canvas, self.wash(0.06), self.secondary)
        } else {
            let canvas = mix(self.foreground, 0.02, self.background);
            (canvas, self.wash(0.08), mix(Color32::BLACK, 0.06, canvas))
        }
    }
}

/// The edge of a pane card on `surface`: Orca picks it by how light the surface is, so it
/// reads on a dark terminal and a light one alike, stronger for the pane with the keyboard.
pub fn pane_border(surface: Color32, active: bool) -> Color32 {
    if active {
        on_pane(surface, 0.26, 0.45)
    } else {
        on_pane(surface, 0.08, 0.18)
    }
}

/// Ink on a pane card: white at `on_dark` over a dark surface, near-black at `on_light`
/// over a light one, as Orca's pane title tokens switch on the terminal's polarity.
pub fn on_pane(surface: Color32, on_dark: f32, on_light: f32) -> Color32 {
    let light = 0.299 * f32::from(surface.r())
        + 0.587 * f32::from(surface.g())
        + 0.114 * f32::from(surface.b())
        > 128.0;
    let alpha = |share: f32| (share * 255.0).round() as u8;
    if light {
        Color32::from_rgba_unmultiplied(24, 24, 27, alpha(on_light))
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, alpha(on_dark))
    }
}

fn terminal_font_id() -> egui::Id {
    egui::Id::new("ruca-terminal-font")
}

/// The terminal font, at the size chosen in settings.
pub fn terminal_font(ctx: &egui::Context) -> FontId {
    let size = ctx
        .data(|data| data.get_temp(terminal_font_id()))
        .unwrap_or(14.0);
    named_or_mono(ctx, TERMINAL_FAMILY, size)
}

/// set_fonts takes effect on the next frame. A newly loaded face can still be
/// missing during the frame that reads its name from the saved settings.
fn named_or_mono(ctx: &egui::Context, family: &'static str, size: f32) -> FontId {
    let name = egui::FontFamily::Name(family.into());
    if ctx.fonts(|fonts| {
        fonts
            .lock()
            .fonts
            .definitions()
            .families
            .contains_key(&name)
    }) {
        FontId::new(size, name)
    } else {
        mono(size)
    }
}

/// The font family the settings' terminal font is registered under.
pub const TERMINAL_FAMILY: &str = "terminal";

/// The family the settings' editor font is registered under.
pub const EDITOR_FAMILY: &str = "editor";

/// Whether the settings' editor font was found and registered.
pub fn set_editor_family(ctx: &egui::Context, found: bool) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new(EDITOR_FAMILY), found);
        data.insert_temp(egui::Id::new("workspace-fonts-frame"), frame);
    });
}

pub fn editor_family_found(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(egui::Id::new(EDITOR_FAMILY)))
        .unwrap_or(false)
}

/// Workspace fonts take effect next pass. Keep a font extension from
/// replacing the pending definitions with a copy of the old set.
pub(crate) fn workspace_fonts_frame(ctx: &egui::Context) -> Option<u64> {
    ctx.data(|data| data.get_temp(egui::Id::new("workspace-fonts-frame")))
}

pub(crate) fn workspace_fonts_pending(ctx: &egui::Context) -> bool {
    workspace_fonts_frame(ctx) == Some(ctx.cumulative_frame_nr())
}

/// Orca's editor font for editors and diffs: the one the settings name, else the terminal's,
/// else the built-in monospace.
pub fn editor_font(ctx: &egui::Context, size: f32) -> FontId {
    if editor_family_found(ctx) {
        named_or_mono(ctx, EDITOR_FAMILY, size)
    } else if terminal_family_found(ctx) {
        named_or_mono(ctx, TERMINAL_FAMILY, size)
    } else {
        mono(size)
    }
}

/// Whether the settings' terminal font is in use.
pub fn terminal_family_found(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(egui::Id::new(TERMINAL_FAMILY)))
        .unwrap_or(false)
}

/// Whether the settings' terminal font was found and registered.
pub fn set_terminal_family(ctx: &egui::Context, found: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(TERMINAL_FAMILY), found));
}

/// A font file of the system named `family`, in `weight`: its file named after both, such as
/// `JetBrainsMono-Bold.ttf`, or after the family alone for Regular.
pub fn find_font(family: &str, weight: &str) -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut dirs: Vec<std::path::PathBuf> = vec![
        "/System/Library/Fonts".into(),
        "/Library/Fonts".into(),
        "/usr/share/fonts".into(),
        "/usr/local/share/fonts".into(),
        "C:\\Windows\\Fonts".into(),
    ];
    if let Some(home) = home {
        dirs.extend([
            home.join("Library/Fonts"),
            home.join(".local/share/fonts"),
            home.join(".fonts"),
        ]);
    }
    fn walk(
        dir: &std::path::Path,
        depth: u8,
        found: &mut dyn FnMut(&std::path::Path) -> bool,
    ) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth > 0 && walk(&path, depth - 1, found) {
                    return true;
                }
            } else if found(&path) {
                return true;
            }
        }
        false
    }
    let mut hit = None;
    for dir in dirs {
        let found = walk(&dir, 3, &mut |path| {
            let font = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| ["ttf", "otf", "ttc"].contains(&e.to_ascii_lowercase().as_str()));
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let matched = font && font_named(stem, family, weight);
            if matched {
                hit = Some(path.to_owned());
            }
            matched
        });
        if found {
            break;
        }
    }
    hit
}

/// Whether a font file named `stem` is `family` in `weight`, spaces, dashes and case aside.
fn font_named(stem: &str, family: &str, weight: &str) -> bool {
    let plain = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let (stem, family, weight) = (plain(stem), plain(family), plain(weight));
    if weight.is_empty() || weight == "regular" {
        stem == family || stem == format!("{family}regular")
    } else {
        stem == format!("{family}{weight}")
    }
}

pub fn set_terminal_font_size(ctx: &egui::Context, size: f32) {
    ctx.data_mut(|data| data.insert_temp(terminal_font_id(), size));
}

/// How terminals draw their cursor and treat a selection, as chosen in settings.
#[derive(Clone, Default)]
pub struct TerminalPrefs {
    pub cursor_shape: String,
    pub copy_on_select: bool,
    /// Orca's Inactive pane opacity and the window's padding.
    pub inactive_opacity: f32,
    pub padding: (f32, f32),
    /// Orca's Terminal URL clicks: what a plain and a middle click on a link do, `actions`,
    /// `open` or `terminal`.
    pub plain_click: String,
    pub middle_click: String,
    /// Orca's interaction: programs may write the clipboard with OSC 52, a right click pastes,
    /// and what ends a word a double click selects.
    pub osc52: bool,
    pub right_click_paste: bool,
    pub word_separators: String,
    /// Orca's Option as Alt on macOS: Option with a key sends Escape and the key.
    pub option_as_alt: bool,
    /// The height of a row as a share of the font's own, and whether the cursor blinks.
    pub line_height: f32,
    pub ligatures: bool,
    pub cursor_blink: bool,
    pub(crate) feel: crate::terminal::Feel,
    /// The palette terminals draw with: the theme in use with its overrides, or the app's.
    pub palette: Option<crate::terminal_themes::Palette>,
}

pub fn terminal_prefs(ctx: &egui::Context) -> TerminalPrefs {
    ctx.data(|data| data.get_temp(egui::Id::new("ruca-terminal-prefs")))
        .unwrap_or_default()
}

pub fn set_terminal_prefs(ctx: &egui::Context, prefs: TerminalPrefs) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("ruca-terminal-prefs"), prefs));
}

fn palettes_id() -> egui::Id {
    egui::Id::new("ruca-palettes")
}

/// The palette for the style egui is painting with, so a system theme switch needs no reload.
pub fn palette(ctx: &egui::Context) -> Palette {
    let dark = ctx.style().visuals.dark_mode;
    let (both, tint) = ctx.data(|data| {
        (
            data.get_temp::<[Palette; 2]>(palettes_id()),
            data.get_temp::<Option<(Color32, f32)>>(tint_id()).flatten(),
        )
    });
    let mut p = both.map_or_else(
        || Palette::resolve(dark, None),
        |both| both[usize::from(dark)],
    );
    // Orca's Tinted left sidebar: the tint mixed into its surface.
    if let Some((tint, strength)) = tint {
        p.worktree_sidebar = mix(tint, strength, p.worktree_sidebar);
    }
    p
}

fn tint_id() -> egui::Id {
    egui::Id::new("ruca-sidebar-tint")
}

/// Orca's left sidebar tint and its strength, or none for the default surface.
pub fn set_sidebar_tint(ctx: &egui::Context, tint: Option<(Color32, f32)>) {
    ctx.data_mut(|data| data.insert_temp(tint_id(), tint));
}

/// Styles egui with the theme of each mode, the built-in one where there is none; which
/// mode shows is the settings' Theme.
pub fn apply(ctx: &egui::Context, light: Option<&Theme>, dark: Option<&Theme>) {
    let palettes = [Palette::resolve(false, light), Palette::resolve(true, dark)];
    ctx.data_mut(|data| data.insert_temp(palettes_id(), palettes));
    ctx.all_styles_mut(|style| {
        let p = palettes[usize::from(style.visuals.dark_mode)];
        style.text_styles = [
            (TextStyle::Small, sans(11.0)),
            (TextStyle::Body, sans(14.0)),
            (TextStyle::Button, sans(13.0)),
            (TextStyle::Heading, sans(16.0)),
            (TextStyle::Monospace, mono(13.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.window_margin = egui::Margin::same(14);
        style.spacing.menu_margin = egui::Margin::same(6);

        let v = &mut style.visuals;
        *v = if p.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = p.background;
        v.window_fill = p.popover;
        v.window_stroke = p.hairline();
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        // `--shadow-floating`, the one elevation above a hairline.
        let floating = egui::Shadow {
            offset: [0, 10],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(46),
        };
        v.window_shadow = floating;
        v.popup_shadow = floating;
        v.extreme_bg_color = p.editor_surface;
        v.faint_bg_color = p.hover(p.background);
        v.code_bg_color = p.secondary;
        v.hyperlink_color = p.link;
        v.error_fg_color = p.destructive;
        v.warn_fg_color = p.status_warning;
        v.weak_text_color = Some(p.muted_foreground);
        v.text_cursor.stroke.color = p.foreground;
        // Text selection, and the fill behind a selected combo box entry.
        v.selection.bg_fill = mix(p.ring, if p.dark { 0.45 } else { 0.35 }, p.popover);
        v.selection.stroke = Stroke {
            width: 1.0,
            color: p.foreground,
        };
        v.striped = false;
        v.indent_has_left_vline = false;
        v.collapsing_header_frame = false;

        // Framed buttons and fields follow the outline variant: a faint fill inside an `input` edge.
        let (idle, hot, pressed) = if p.dark {
            (
                Color32::from_white_alpha(11),
                Color32::from_white_alpha(22),
                Color32::from_white_alpha(32),
            )
        } else {
            (
                p.background,
                p.accent,
                mix(p.foreground, 0.08, p.background),
            )
        };
        v.text_edit_bg_color = Some(idle);
        let radius = CornerRadius::same(RADIUS);
        let text = Stroke {
            width: 1.0,
            color: p.foreground,
        };
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = p.card;
        w.noninteractive.weak_bg_fill = p.card;
        w.noninteractive.bg_stroke = p.hairline();
        w.noninteractive.fg_stroke = text;
        w.noninteractive.corner_radius = radius;
        for (state, fill) in [
            (&mut w.inactive, idle),
            (&mut w.hovered, hot),
            (&mut w.active, pressed),
            (&mut w.open, hot),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke {
                width: 1.0,
                color: p.input,
            };
            state.fg_stroke = text;
            state.corner_radius = radius;
            // Hover must not resize a control: its neighbors would shift.
            state.expansion = 0.0;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn stock_palettes_match_upstream_tokens() {
        let dark = Palette::resolve(true, None);
        assert_eq!(dark.background, hex(0x0a0a0a));
        assert_eq!(dark.card, hex(0x171717));
        assert_eq!(dark.worktree_sidebar, hex(0x2a2a2a));
        // Orca's E′ selected pill: ≈#353535 dark, ≈#e6e6e6 light.
        assert_eq!(dark.tab_active, hex(0x353535));
        let light = Palette::resolve(false, None);
        assert_eq!(light.worktree_sidebar, hex(0xf5f5f5));
        assert!((230..=231).contains(&light.tab_active.r()));
        assert_eq!(light.primary_foreground, hex(0xfafafa));
        assert_eq!(dark.primary_foreground, hex(0x171717));
    }

    #[test]
    fn text_colors_can_be_read_on_every_surface() {
        let light = |c: Color32| {
            let [r, g, b] = [c.r(), c.g(), c.b()].map(egui::ecolor::linear_f32_from_gamma_u8);
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        for dark in [false, true] {
            let p = Palette::resolve(dark, None);
            let surfaces = [
                p.background,
                p.card,
                p.secondary,
                p.editor_surface,
                p.worktree_sidebar,
                p.worktree_sidebar_accent,
            ];
            let inks = [
                ("foreground", p.foreground),
                ("muted", p.muted_foreground),
                ("destructive", p.destructive),
                ("link", p.link),
                ("success", p.status_success),
                ("warning", p.status_warning),
                ("added", p.git_added),
                ("modified", p.git_modified),
                ("deleted", p.git_deleted),
                ("untracked", p.git_untracked),
            ];
            for (name, ink) in inks {
                for surface in surfaces {
                    let (a, b) = (light(ink), light(surface));
                    let ratio = a.max(b) / a.min(b);
                    assert!(
                        ratio >= 4.5,
                        "{name} on {surface:?}, dark {dark}: {ratio:.2}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_divider_band_is_orca_s_hover_grey() {
        // The line mixed into the card: #86868e light, the grey itself dark.
        let (band, line) = Palette::resolve(false, None).divider_band();
        assert_eq!((line, band.a()), (hex(0x86868e), 15));
        let (band, line) = Palette::resolve(true, None).divider_band();
        assert_eq!((line, band.a()), (hex(0xa1a1aa), 36));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_browser_toolbar_takes_orca_s_strip_tint() {
        let (canvas, line, field) = Palette::resolve(false, None).strip_toolbar();
        assert_eq!(
            (canvas, line.a(), field),
            (hex(0xfafafa), 20, hex(0xebebeb))
        );
        let (canvas, line, field) = Palette::resolve(true, None).strip_toolbar();
        assert_eq!(
            (canvas, line.a(), field),
            (hex(0x101010), 15, hex(0x262626))
        );
    }

    #[test]
    fn a_pane_edge_follows_how_light_its_surface_is() {
        // White on a dark terminal, near-black on a light one; stronger with the keyboard.
        let dark = pane_border(hex(0x0a0a0a), false);
        let light = pane_border(hex(0xffffff), false);
        assert_eq!((dark.r(), light.r() < 128), (dark.g(), true));
        assert!(dark.r() > 0 && dark.a() < pane_border(hex(0x0a0a0a), true).a());
        assert!(light.a() < pane_border(hex(0xffffff), true).a());
    }

    #[test]
    fn theme_tokens_override_and_derive_the_remaining_surfaces() {
        let theme = Theme {
            title: "Navy".into(),
            dark: true,
            colors: BTreeMap::from([
                ("--background".to_owned(), [0x0b, 0x10, 0x20]),
                ("--foreground".to_owned(), [0xe6, 0xea, 0xf2]),
                ("--primary".to_owned(), [0x20, 0x40, 0xa0]),
            ]),
        };
        let p = Palette::resolve(true, Some(&theme));
        assert_eq!(p.background, hex(0x0b1020));
        assert_eq!(p.foreground, hex(0xe6eaf2));
        // No stock gray may survive on a themed canvas.
        for surface in [p.card, p.sidebar, p.worktree_sidebar, p.secondary] {
            assert!(surface.b() > surface.r(), "{surface:?} lost the theme tint");
        }
        assert_eq!(p.primary_foreground, hex(0xfafafa));
    }
}

#[cfg(test)]
mod font_tests {
    use super::font_named;

    #[test]
    fn a_font_file_is_known_by_its_family_and_weight() {
        assert!(font_named(
            "JetBrainsMono-Regular",
            "JetBrains Mono",
            "Regular"
        ));
        assert!(font_named("Menlo", "menlo", ""));
        assert!(font_named("FiraCode-Bold", "Fira Code", "Bold"));
        assert!(!font_named("FiraCode-Bold", "Fira Code", "Regular"));
        assert!(!font_named("FiraSans", "Fira Code", "Regular"));
    }
}
