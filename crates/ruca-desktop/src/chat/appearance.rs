//! The shared appearance preference and per-view text metrics. All styling
//! stays within chat panels so editors, terminals and global zoom are independent.
mod font;
mod settings;
use crate::{controls, icons::Icon, theme};
use eframe::egui::{self, Color32, FontId, RichText, TextStyle, Ui};
use serde::{Deserialize, Serialize};
pub(crate) use settings::settings;

const WIDTHS: [(&str, &str); 3] = [
    ("comfortable", "Comfortable"),
    ("wide", "Wide"),
    ("full", "Full"),
];
const DEFAULT_TEXT: f32 = 13.;
const DEFAULT_CODE: f32 = 12.;
const DEFAULT_LINE: f32 = 1.5;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Preferences {
    font_family: String,
    text_size: f32,
    code_size: f32,
    line_height: f32,
    contrast: f32,
    pub(crate) match_terminal: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            font_family: String::new(),
            text_size: DEFAULT_TEXT,
            code_size: DEFAULT_CODE,
            line_height: DEFAULT_LINE,
            contrast: 100.,
            match_terminal: false,
        }
    }
}

// Corrupt or newer values in one field must not discard other preferences.
impl<'de> Deserialize<'de> for Preferences {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(reader)?;
        let number = |key: &str, default: f32| value[key].as_f64().map_or(default, |n| n as f32);
        let mut prefs = Self {
            font_family: value["font_family"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            text_size: number("text_size", DEFAULT_TEXT),
            code_size: number("code_size", DEFAULT_CODE),
            contrast: number("contrast", 100.),
            line_height: number("line_height", DEFAULT_LINE),
            match_terminal: value["match_terminal"].as_bool().unwrap_or(false),
        };
        prefs.normalize();
        Ok(prefs)
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Resolved {
    pub body: FontId,
    pub code: FontId,
    pub leading: f32,
    pub palette: theme::Palette,
    pub prompt_ink: Color32,
    pub width: f32,
    pub matching: bool,
    family_name: String,
    // Editor/terminal faces can change under an unchanged FontId.
    workspace_fonts: Option<u64>,
}

fn bounded(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn contrast_mix(contrast: f32, light: bool) -> f32 {
    let low = if light { 0.64 } else { 0.56 };
    if contrast < 100. {
        0.88 - (100. - contrast) * (0.88 - low) / 50.
    } else {
        0.88 + (contrast - 100.) * 0.12 / 50.
    }
}

fn rgb(value: u32) -> Color32 {
    let [_, r, g, b] = value.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

// Orca compares the contrast of white and black against the actual
// terminal background. Rgba converts 8-bit sRGB to linear channels.
fn dark_terminal(background: Color32) -> bool {
    let [r, g, b, _] = egui::Rgba::from(background).to_array();
    let surface = 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05;
    1.05 / surface > surface / 0.05
}

impl Preferences {
    fn normalize(&mut self) {
        self.text_size = bounded(self.text_size, 12., 28., DEFAULT_TEXT).round();
        self.code_size = bounded(self.code_size, 10., 24., DEFAULT_CODE).round();
        self.line_height =
            (bounded(self.line_height, 1.2, 2.2, DEFAULT_LINE) * 100.).round() / 100.;
        self.contrast = bounded(self.contrast, 50., 150., 100.).round();
    }

    pub(crate) fn step(&mut self, delta: f32) -> u32 {
        if !self.match_terminal {
            self.text_size = if delta == 0. {
                DEFAULT_TEXT
            } else {
                (self.text_size + delta).clamp(12., 28.)
            };
        }
        self.text_size as u32
    }

    /// The size of a chat's text, for text shown elsewhere to share.
    pub(crate) fn size(&self, ctx: &egui::Context) -> f32 {
        self.resolve(ctx, "").body.size
    }

    pub(super) fn resolve(&self, ctx: &egui::Context, width: &str) -> Resolved {
        self.compute(ctx, width).0
    }

    fn compute(&self, ctx: &egui::Context, width: &str) -> (Resolved, font::Status) {
        let mut prefs = self.clone();
        prefs.normalize();
        let mut palette = theme::palette(ctx);
        let (body, code, status, prompt_ink) = if prefs.match_terminal {
            let mut terminal = theme::terminal_font(ctx);
            terminal.size = bounded(terminal.size, 9., 24., 14.);
            if let Some(colors) = theme::terminal_prefs(ctx).palette {
                let (bg, fg) = (rgb(colors.background), rgb(colors.foreground));
                let dark = dark_terminal(bg);
                if palette.dark != dark {
                    palette = theme::Palette::resolve(dark, None);
                }
                palette.background = bg;
                palette.foreground = fg;
                palette.card = theme::mix(fg, 0.04, bg);
                palette.popover = palette.card;
                palette.border = theme::mix(fg, 0.07, bg);
                palette.muted_foreground = theme::mix(fg, 0.62, bg);
                palette.link = theme::mix(rgb(colors.ansi[4]), 0.65, fg);
                palette.primary = fg;
                palette.primary_foreground = bg;
            }
            (
                terminal.clone(),
                terminal,
                font::Status::Ready,
                palette.foreground,
            )
        } else {
            let (family, status) = font::resolve(ctx, &prefs.font_family);
            let body = FontId::new(prefs.text_size, family);
            let code = theme::editor_font(ctx, prefs.code_size);
            let mix = contrast_mix(prefs.contrast, !palette.dark);
            // Prompts and drafts use the stronger foreground, while model
            // replies (including bold Markdown) use the regular text mix.
            let prompt_ink =
                theme::mix(palette.foreground, (mix + 0.10).min(1.), palette.background);
            palette.foreground = theme::mix(palette.foreground, mix, palette.background);
            (body, code, status, prompt_ink)
        };
        let leading = if prefs.line_height == DEFAULT_LINE {
            (body.size * 20. / DEFAULT_TEXT).round()
        } else {
            (body.size * prefs.line_height).round()
        };
        let width = match width {
            "wide" => 960.,
            "full" => f32::INFINITY,
            _ => super::CONTENT_WIDTH,
        };
        (
            Resolved {
                body,
                code,
                leading,
                palette,
                prompt_ink,
                width,
                matching: prefs.match_terminal,
                family_name: prefs.font_family,
                workspace_fonts: theme::workspace_fonts_frame(ctx)
                    .filter(|f| *f < ctx.cumulative_frame_nr()),
            },
            status,
        )
    }

    pub(super) fn gear(&mut self, ui: &mut Ui, width: &mut String) {
        let gear = controls::small_icon_button(ui, Icon::Settings, "Chat settings");
        egui::Popup::menu(&gear)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(220.);
                let size = if self.match_terminal {
                    theme::terminal_font(ui.ctx()).size
                } else {
                    self.text_size
                };
                ui.label(
                    RichText::new(format!("Text size   {size:.0} px"))
                        .small()
                        .weak(),
                );
                for (step, icon, key, label, enabled) in [
                    (
                        1.,
                        Icon::Plus,
                        egui::Key::Plus,
                        "Increase font size",
                        size < 28.,
                    ),
                    (
                        -1.,
                        Icon::Minus,
                        egui::Key::Minus,
                        "Decrease font size",
                        size > 12.,
                    ),
                    (
                        0.,
                        Icon::named("RotateCcw"),
                        egui::Key::Num0,
                        "Reset",
                        size != DEFAULT_TEXT,
                    ),
                ] {
                    let keys = ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                        egui::Modifiers::COMMAND,
                        key,
                    ));
                    let row = ui.add_enabled(
                        !self.match_terminal && enabled,
                        controls::menu_row(ui, icon, label).shortcut_text(keys.clone()),
                    );
                    // Keep the button name independent of the platform shortcut.
                    ui.ctx().accesskit_node_builder(row.id, |node| {
                        node.set_label(label);
                        node.set_keyboard_shortcut(keys);
                    });
                    if row.clicked() {
                        self.step(step);
                        ui.ctx().request_repaint();
                    }
                }
                if self.match_terminal {
                    ui.label(RichText::new("Set by terminal interface.").small().weak());
                }
                ui.separator();
                ui.label(RichText::new("Width").small().weak());
                for (value, label) in WIDTHS {
                    if ui.radio(width.as_str() == value, label).clicked() {
                        *width = value.to_owned();
                        ui.close();
                    }
                }
            });
    }
}

impl Resolved {
    pub(super) fn apply(&self, ui: &mut Ui) {
        let style = ui.style_mut();
        let p = self.palette;
        style.text_styles.insert(TextStyle::Body, self.body.clone());
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(self.body.size * 1.55, self.body.family.clone()),
        );
        style
            .text_styles
            .insert(TextStyle::Monospace, self.code.clone());
        let visuals = &mut style.visuals;
        visuals.dark_mode = p.dark;
        visuals.override_text_color = Some(p.foreground);
        visuals.widgets.noninteractive.fg_stroke.color = p.foreground;
        visuals.widgets.active.fg_stroke.color = p.foreground;
        visuals.weak_text_color = Some(p.muted_foreground);
        visuals.hyperlink_color = p.link;
        visuals.panel_fill = p.background;
        visuals.window_fill = p.card;
        visuals.window_stroke.color = p.border;
        visuals.code_bg_color = theme::mix(p.foreground, 0.10, p.background);
        if self.matching {
            // The app and terminal may have opposite light/dark themes.
            // Keep input, selection and hover states legible in the chat.
            visuals.text_cursor.stroke.color = p.foreground;
            visuals.selection.bg_fill = theme::mix(p.foreground, 0.24, p.background);
            visuals.selection.stroke.color = p.foreground;
            visuals.warn_fg_color = p.status_warning;
            visuals.error_fg_color = p.destructive;
            visuals.widgets.noninteractive.bg_fill = p.card;
            visuals.widgets.noninteractive.bg_stroke.color = p.border;
            for widget in [
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
                &mut visuals.widgets.open,
            ] {
                widget.fg_stroke.color = p.foreground;
                widget.bg_stroke.color = p.border;
                widget.bg_fill = p.card;
            }
            visuals.extreme_bg_color = p.background;
            visuals.text_edit_bg_color = Some(p.card);
            visuals.widgets.inactive.weak_bg_fill = p.wash(0.08);
            visuals.widgets.hovered.weak_bg_fill = p.wash(0.14);
            visuals.widgets.active.weak_bg_fill = p.wash(0.18);
        }
    }
}

pub(super) fn palette(ui: &Ui) -> theme::Palette {
    let mut p = theme::palette(ui.ctx());
    let v = ui.visuals();
    if p.dark != v.dark_mode {
        p = theme::Palette::resolve(v.dark_mode, None);
    }
    p.foreground = v.text_color();
    p.muted_foreground = v.weak_text_color();
    p.background = v.panel_fill;
    p.card = v.window_fill;
    p.border = v.window_stroke.color;
    p.link = v.hyperlink_color;
    p
}

pub(super) fn activity_font(ui: &Ui) -> FontId {
    let mut font = TextStyle::Body.resolve(ui.style());
    font.size = if font.size == DEFAULT_TEXT {
        14.
    } else {
        font.size.clamp(12., 20.)
    };
    font
}

#[cfg(test)]
mod tests;
