//! These settings on the Terminal page, with Orca's words for them.
use super::Feel;
use crate::controls;
use crate::settings::{named, quiet, row};
use eframe::egui::{RichText, Slider, Ui};

pub(crate) const CONTRAST: &str = "Color contrast";
pub(crate) const BOLD: &str = "Bold text in bright colors";
pub(crate) const INLINE: &str = "Inline images";
pub(crate) const PREVIEWS: &str = "Image previews in pane headers";
pub(crate) const SPEED: &str = "Scroll speed";
pub(crate) const NORMAL: &str = "Normal scroll speed";
pub(crate) const FAST: &str = "Fast scroll speed";
pub(crate) const TUI: &str = "TUI scroll speed";
pub(crate) const TO_END: &str = "Scroll to bottom on input";
pub(crate) const FOLLOW: &str = "Focus follows mouse";
pub(crate) const TRIM: &str = "Trim indentation on copy";
pub(crate) const HIDE: &str = "Hide mouse while typing";
pub(crate) const OPACITY: &str = "Cursor opacity";

/// Orca's other words for `setting`, for the settings search.
pub(crate) fn matches(setting: &str, wanted: &str) -> bool {
    let words = match setting {
        CONTRAST => {
            "terminal contrast target minimum ratio readability accessibility wcag powerline statusline dim washed out colors"
        }
        BOLD => "terminal bold bright ansi colors",
        INLINE => {
            "terminal image images inline sixel iterm iterm2 iip kitty graphics picture pictures"
        }
        PREVIEWS => "terminal paste drop image preview",
        SPEED => "terminal scroll scrolling speed wheel mouse trackpad",
        NORMAL => "terminal scrollback wheel multiplier trackpad",
        FAST => "terminal fast scroll wheel multiplier modifier option alt",
        TUI => "terminal tui opencode full-screen wheel reports mouse trackpad",
        TO_END => "terminal scroll bottom jump latest output type typing paste input",
        FOLLOW => "focus follows mouse hover pane ghostty active",
        TRIM => "clipboard copy gutter indent margin leading whitespace spaces selection paste",
        HIDE => "mouse hide typing cursor pointer",
        OPACITY => "terminal cursor opacity transparency",
        _ => return false,
    };
    words.contains(wanted)
}

#[derive(Clone, Copy, PartialEq)]
enum Contrast {
    Automatic,
    Off,
    Custom,
}

fn contrast(ui: &mut Ui, ratio: &mut Option<f32>) {
    let mode = match *ratio {
        None => Contrast::Automatic,
        Some(ratio) if ratio <= 1.0 => Contrast::Off,
        Some(_) => Contrast::Custom,
    };
    let about = match mode {
        Contrast::Automatic => "Balances readability with your terminal theme. Recommended.",
        Contrast::Off => {
            "Keeps program colors unchanged, including dim text and Powerline separators."
        }
        Contrast::Custom => "Choose how much to increase contrast between text and its background.",
    };
    let modes = [
        (Contrast::Automatic, "Automatic"),
        (Contrast::Off, "Off"),
        (Contrast::Custom, "Custom"),
    ];
    let chosen = row(ui, CONTRAST, about, |ui| {
        controls::segmented(ui, mode, &modes)
    });
    // The ratio set last, for a change back to Custom.
    let last = ui.make_persistent_id("terminal-contrast");
    if mode == Contrast::Custom {
        ui.data_mut(|d| d.insert_temp(last, *ratio));
        let about =
            "Higher values increase contrast where possible. Background colors stay unchanged.";
        row(ui, "Contrast target", about, |ui| {
            ui.label(RichText::new("Subtle").small().weak());
            let slider = Slider::new(ratio.get_or_insert(4.5), 1.1..=21.0);
            ui.add(slider.step_by(0.1).suffix(":1"));
            ui.label(RichText::new("Strong").small().weak());
        });
    }
    match chosen.filter(|chosen| *chosen != mode) {
        Some(Contrast::Automatic) => *ratio = None,
        Some(Contrast::Off) => *ratio = Some(1.0),
        Some(Contrast::Custom) => {
            *ratio = ui
                .data(|d| d.get_temp::<Option<f32>>(last))
                .flatten()
                .or(Some(4.5));
        }
        None => {}
    }
}

/// Orca's Rendering.
pub(crate) fn rendering(ui: &mut Ui, feel: &mut Feel) {
    contrast(ui, &mut feel.contrast);
    controls::switch_row(ui, &mut feel.bold_bright, BOLD);
    quiet(
        ui,
        "Use brighter versions of the eight base ANSI colors for bold text.",
    );
    controls::switch_row(ui, &mut feel.inline_images, INLINE);
    quiet(
        ui,
        "Display SIXEL, iTerm2 (IIP) and Kitty graphics in terminals.",
    );
    controls::switch_row(ui, &mut feel.image_previews, PREVIEWS);
    quiet(ui, "Show recent local images you paste or drop.");
}

pub(crate) fn scrolling(ui: &mut Ui, feel: &mut Feel) {
    let about = "Set wheel speed for scrollback and interactive apps.";
    row(ui, SPEED, about, |ui| {
        if named(ui.button("Reset"), "Reset scroll speed").clicked() {
            let usual = Feel::default();
            feel.scroll_speed = usual.scroll_speed;
            feel.fast_scroll = usual.fast_scroll;
            feel.tui_scroll = usual.tui_scroll;
        }
    });
    let fast = if cfg!(target_os = "macos") {
        "Extra multiplier while scrolling with Option held."
    } else {
        "Extra multiplier while scrolling with Alt held."
    };
    for (label, about, speed, range, step) in [
        (
            NORMAL,
            "Scrollback wheel multiplier.",
            &mut feel.scroll_speed,
            0.5..=3.0,
            0.05,
        ),
        (FAST, fast, &mut feel.fast_scroll, 1.0..=10.0, 0.5),
        (
            TUI,
            "Wheel reports for full-screen terminal apps.",
            &mut feel.tui_scroll,
            1.0..=10.0,
            1.0,
        ),
    ] {
        row(ui, label, about, |ui| {
            ui.add(Slider::new(speed, range).step_by(step).suffix("x"));
        });
    }
    controls::switch_row(ui, &mut feel.scroll_on_input, TO_END);
    quiet(ui, "Jump to the latest output when you type or paste.");
}

pub(crate) fn follow(ui: &mut Ui, feel: &mut Feel) {
    controls::switch_row(ui, &mut feel.focus_follows_mouse, FOLLOW);
    quiet(
        ui,
        "Hovering a terminal pane activates it without needing to click.",
    );
}

pub(crate) fn trim(ui: &mut Ui, feel: &mut Feel) {
    controls::switch_row(ui, &mut feel.trim_copy, TRIM);
    quiet(
        ui,
        "Remove only the leading spaces shared by all selected lines.",
    );
}

pub(crate) fn hide(ui: &mut Ui, feel: &mut Feel) {
    controls::switch_row(ui, &mut feel.hide_mouse, HIDE);
    quiet(ui, "Hide the mouse cursor when typing in the terminal.");
}

pub(crate) fn cursor(ui: &mut Ui, feel: &mut Feel) {
    row(ui, OPACITY, "Opacity of the terminal cursor.", |ui| {
        ui.add(Slider::new(&mut feel.cursor_opacity, 0.0..=1.0).step_by(0.05));
    });
}
