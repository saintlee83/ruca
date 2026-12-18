//! Terminal-only typefaces and the fixed-cell example in Settings.
use super::{Marks, paint, theme};
use ab_glyph::{Font, FontRef};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(super) const PRIMARY: &str = "Terminal";
const SYMBOLS: &str = "Symbols Nerd Font Mono";
const MONO: &[u8] = include_bytes!("../../assets/JetBrainsMono-Regular.ttf");
const ICONS: &[u8] = include_bytes!("../../assets/SymbolsNerdFontMono-Regular.ttf");

pub(crate) fn register_fonts(fonts: &mut egui::FontDefinitions, custom: Option<Vec<u8>>) {
    use egui::{FontData, FontFamily};
    let primary = custom.map_or_else(|| FontData::from_static(MONO), FontData::from_owned);
    // The symbols face is square. Fit the advance of the terminal's M, including
    // for narrow custom faces. Consult this face before egui's private-use icons.
    let width = FontRef::try_from_slice(&primary.font)
        .ok()
        .and_then(|face| Some(face.h_advance_unscaled(face.glyph_id('M')) / face.units_per_em()?))
        .unwrap_or(0.6);
    let symbols = FontData::from_static(ICONS).tweak(egui::FontTweak {
        scale: width.clamp(0.4, 1.0),
        ..Default::default()
    });
    fonts.font_data.insert(PRIMARY.into(), primary.into());
    fonts.font_data.insert(SYMBOLS.into(), symbols.into());
    let mut chain = vec![PRIMARY.to_owned(), SYMBOLS.to_owned()];
    chain.extend(fonts.families[&FontFamily::Monospace].iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(theme::TERMINAL_FAMILY.into()), chain);
}

/// Invalid files must fall back before egui tries to instantiate the face.
pub(crate) fn read_font(path: PathBuf) -> Option<Vec<u8>> {
    if std::fs::metadata(&path).ok()?.len() > 64 * 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let face = FontRef::try_from_slice(&bytes).ok()?;
    face.units_per_em()?;
    (face.height_unscaled() > 0.0
        && face.glyph_id('M').0 != 0
        && face.h_advance_unscaled(face.glyph_id('M')) > 0.0)
        .then_some(bytes)
}

pub(crate) fn primary_family(stack: &str) -> &str {
    stack
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches(['\'', '"'])
        .trim()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ligatures {
    On,
    Off,
    #[default]
    #[serde(other)]
    Auto,
}

impl Ligatures {
    /// Match Orca's first-family rule, including compact names used by Nerd Fonts.
    pub fn enabled(self, family: &str, custom_loaded: bool) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Auto if !custom_loaded => true, // Bundled JetBrains Mono.
            Self::Auto => {
                let name: String = primary_family(family)
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                [
                    "firacode",
                    "firamono",
                    "jetbrainsmono",
                    "cascadiacode",
                    "cascadiamono",
                    "iosevka",
                    "victormono",
                    "hasklig",
                    "monoid",
                    "operatormono",
                    "dankmono",
                    "mononoki",
                    "pragmatapro",
                    "recursive",
                    "monolisa",
                    "commitmono",
                    "geistmono",
                    "maplemono",
                    "departuremono",
                ]
                .iter()
                .any(|token| name.contains(token))
            }
        }
    }
}

pub(crate) fn font_preview(ui: &mut egui::Ui) {
    use std::num::NonZeroU16;
    const SAMPLE: &str = "\u{f179} \u{e617} \u{f07c}  -> => != === <= >=  \u{f017}";
    let font = theme::terminal_font(ui.ctx());
    let prefs = theme::terminal_prefs(ui.ctx());
    let cell = ui.fonts(|f| {
        egui::vec2(
            f.glyph_width(&font, 'M'),
            f.row_height(&font) * prefs.line_height.max(0.8),
        )
    });
    let mut parser = ruca_terminal::Parser::new(
        NonZeroU16::MIN,
        NonZeroU16::new(SAMPLE.chars().count() as u16).unwrap(),
        0,
    );
    parser.process(SAMPLE.as_bytes());
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), cell.y + 12.0));
    let painter = ui.painter_at(rect);
    let colors = super::terminal_colors(ui);
    painter.rect_filled(rect, 4, colors.background);
    paint(
        &painter,
        rect.min + egui::vec2(8.0, 6.0),
        cell,
        &font,
        parser.screen(),
        &Marks {
            selection: None,
            find: None,
            active: None,
        },
        &colors,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_uses_the_first_family_and_explicit_modes_survive_font_changes() {
        assert!(Ligatures::Auto.enabled("", false));
        assert!(Ligatures::Auto.enabled(" 'FiraCode Nerd Font Mono', Menlo", true));
        assert!(Ligatures::Auto.enabled("\"JetBrains Mono\", monospace", true));
        assert!(!Ligatures::Auto.enabled("Menlo, Fira Code", true));
        assert!(!Ligatures::Off.enabled("", false));
        assert!(Ligatures::On.enabled("Menlo", true));
        let mut settings: crate::state::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.terminal_ligatures, Ligatures::Auto);
        for mode in [Ligatures::On, Ligatures::Off, Ligatures::Auto] {
            settings.terminal_ligatures = mode;
            let saved = serde_json::to_string(&settings).unwrap();
            let restored: crate::state::Settings = serde_json::from_str(&saved).unwrap();
            assert_eq!(restored.terminal_ligatures, mode);
        }
    }

    #[test]
    fn prompt_icons_resolve_before_conflicting_emoji_without_changing_the_editor() {
        let mut fonts = egui::FontDefinitions::default();
        let before = fonts.families[&egui::FontFamily::Monospace].clone();
        register_fonts(&mut fonts, None);
        assert_eq!(fonts.families[&egui::FontFamily::Monospace], before);
        let family = egui::FontFamily::Name(theme::TERMINAL_FAMILY.into());
        let chain = &fonts.families[&family];
        assert_eq!(&chain[..2], [PRIMARY, SYMBOLS]);
        let symbols = FontRef::try_from_slice(&fonts.font_data[SYMBOLS].font).unwrap();
        let mut seen = std::collections::HashSet::new();
        for c in [
            '\u{f179}', '\u{f17c}', '\u{f017}', '\u{e617}', '\u{f07c}', '\u{e0b0}', '\u{e0b2}',
        ] {
            let glyph = symbols.glyph_id(c);
            assert_ne!(glyph.0, 0);
            assert!(seen.insert(glyph.0));
        }
    }
}
