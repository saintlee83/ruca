//! Import from Ghostty and Kitty: a user's other terminal says which theme, font, cursor and
//! padding they like. They see what changes in Ruca before it does.
mod files;

use crate::{
    Desktop, controls, fonts,
    job::Job,
    state::Settings,
    terminal_themes::{BUILT_IN, CustomTheme, Palette, TerminalTheme, hex},
};
use eframe::egui::{self, Align, Context, Id, Label, Layout, RichText, ScrollArea};
use files::{Places, Reader, Values, short};
use std::{collections::HashSet, io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Ghostty,
    Kitty,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Ghostty => "Ghostty",
            Self::Kitty => "Kitty",
        }
    }
}

/// A setting of Ruca that the configuration has a value for.
struct Change {
    label: &'static str,
    shown: fn(&Settings) -> String,
    set: Box<dyn Fn(&mut Settings) + Send>,
}

struct Import {
    source: Source,
    files: Vec<String>,
    changes: Vec<Change>,
    left_out: Vec<String>,
}

/// The import that is being read, and then the one that waits for the user's answer.
#[derive(Default)]
pub(crate) struct Pending {
    reading: Option<Job<Import>>,
    found: Option<Import>,
}

impl Pending {
    pub(crate) fn idle(&self) -> bool {
        self.reading.is_none() && self.found.is_none()
    }

    pub(crate) fn start(&mut self, ctx: &Context, source: Source) {
        self.reading = Some(Job::start(ctx, move || {
            let home = crate::skills::home();
            let home = home.ok_or_else(|| io::Error::other("No home folder to look in."))?;
            read(
                source,
                &Places {
                    home,
                    variable: &|name| std::env::var_os(name),
                    mac: cfg!(target_os = "macos"),
                },
            )
        }));
    }
}

fn read(source: Source, places: &Places) -> io::Result<Import> {
    let mut reader = Reader::default();
    let values = match source {
        Source::Ghostty => files::ghostty(places, &mut reader),
        Source::Kitty => files::kitty(places, &mut reader),
    };
    if reader.files.is_empty() {
        let name = source.name();
        let none = format!("No {name} config that can be read was found on this computer.");
        return Err(io::Error::other(none));
    }
    let mut changes = match source {
        Source::Ghostty => ghostty_themes(places, &mut reader, &values),
        Source::Kitty => {
            let mut palette = KITTY;
            let any = paint(&mut palette, &values, kitty_color);
            let name = "Kitty".to_owned();
            let theme = any.then_some(CustomTheme { name, palette });
            let theme = theme.into_iter();
            theme
                .flat_map(|theme| [true, false].map(|dark| themed(&theme, dark)))
                .collect()
        }
    };
    let mut settings = vec![];
    let mut done = HashSet::new();
    for (key, value) in values.iter().rev() {
        // The last value counts, and a program or a secret in one that is not taken is not shown.
        let plain = key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        if !plain || key.len() > 60 || !done.insert(key) {
            continue;
        }
        let found = match source {
            Source::Ghostty if key == "palette" => {
                let mut all = values.iter().filter(|(key, _)| key == "palette");
                if all.any(|(key, value)| ghostty_color(key, value).is_none()) {
                    reader.leave("palette (Ruca has its first 16 colors)");
                }
                continue;
            }
            Source::Ghostty if ghostty_color(key, value).is_some() || key == "theme" => continue,
            Source::Kitty if kitty_color(key, value).is_some() => continue,
            Source::Kitty if number_of(key).is_some_and(|at| at > 15) => {
                reader.leave("color16 and above");
                continue;
            }
            Source::Ghostty if key == "font-family" => family(first_family(&values)),
            Source::Ghostty => ghostty_setting(key, value, places.mac),
            Source::Kitty => kitty_setting(key, value, places.mac),
        };
        if found.is_empty() {
            reader.leave(key.as_str());
        }
        settings.extend(found);
    }
    changes.extend(settings.into_iter().rev());
    let shown = |path: &std::path::PathBuf| match path.strip_prefix(&places.home) {
        Ok(rest) => Path::new("~").join(rest).display().to_string(),
        Err(_) => path.display().to_string(),
    };
    Ok(Import {
        source,
        files: reader.files.iter().map(shown).collect(),
        changes,
        left_out: reader.left_out,
    })
}

/// kitty's own colors, for those that its configuration leaves out. Its selection is light and
/// makes the text dark, which Ruca does not.
const KITTY: Palette = Palette {
    background: 0x000000,
    foreground: 0xdddddd,
    cursor: 0xcccccc,
    selection: 0x424242,
    ansi: [
        0x000000, 0xcc0403, 0x19cb00, 0xcecb00, 0x0d73cc, 0xcb1ed1, 0x0dcdcd, 0xdddddd, 0x767676,
        0xf2201f, 0x23fd00, 0xfffd00, 0x1a8fff, 0xfd28ff, 0x14ffff, 0xffffff,
    ],
};

/// Which color of a palette a setting is for. The terminals know 256 colors by number, Ruca's
/// themes the first 16.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Background,
    Foreground,
    Cursor,
    Selection,
    Ansi(usize),
}

fn color(value: &str) -> Option<u32> {
    let value = value.split_whitespace().next()?;
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.len() == 3 && digits.is_ascii() {
        return hex(&digits.chars().flat_map(|c| [c, c]).collect::<String>());
    }
    hex(value)
}

fn ghostty_color(key: &str, value: &str) -> Option<(Slot, u32)> {
    let (slot, value) = match key {
        "background" => (Slot::Background, value),
        "foreground" => (Slot::Foreground, value),
        "cursor-color" => (Slot::Cursor, value),
        "selection-background" => (Slot::Selection, value),
        "palette" => {
            let (at, value) = value.split_once('=')?;
            let at = at.trim().parse().ok()?;
            (Slot::Ansi(at), value)
        }
        _ => return None,
    };
    let known = !matches!(slot, Slot::Ansi(16..));
    Some((slot, color(value)?)).filter(|_| known)
}

fn number_of(key: &str) -> Option<usize> {
    key.strip_prefix("color")?.parse().ok()
}

fn kitty_color(key: &str, value: &str) -> Option<(Slot, u32)> {
    let slot = match key {
        "background" => Slot::Background,
        "foreground" => Slot::Foreground,
        "cursor" => Slot::Cursor,
        "selection_background" => Slot::Selection,
        _ => Slot::Ansi(number_of(key).filter(|at| *at < 16)?),
    };
    Some((slot, color(value)?))
}

/// Lays the colors among `values` over `palette`, and says whether there were any.
fn paint<'a>(
    palette: &mut Palette,
    values: impl IntoIterator<Item = &'a (String, String)>,
    read: fn(&str, &str) -> Option<(Slot, u32)>,
) -> bool {
    let mut given = vec![];
    for (key, value) in values {
        let Some((slot, color)) = read(key, value) else {
            continue;
        };
        *match slot {
            Slot::Background => &mut palette.background,
            Slot::Foreground => &mut palette.foreground,
            Slot::Cursor => &mut palette.cursor,
            Slot::Selection => &mut palette.selection,
            Slot::Ansi(at) => &mut palette.ansi[at],
        } = color;
        if !given.contains(&slot) {
            given.push(slot);
        }
    }
    let text = given.contains(&Slot::Foreground);
    if text && !given.contains(&Slot::Cursor) {
        palette.cursor = palette.foreground;
    }
    // Both terminals turn selected text around, Ruca keeps its color.
    if (text || given.contains(&Slot::Background)) && !given.contains(&Slot::Selection) {
        let parts = palette.background.to_be_bytes().into_iter();
        let parts = parts.zip(palette.foreground.to_be_bytes());
        let mixed = parts.map(|(back, text)| (u32::from(back) * 7 + u32::from(text) * 3) / 10);
        palette.selection = mixed.fold(0, |color, part| color << 8 | part);
    }
    !given.is_empty()
}

/// The built-in theme that Ghostty knows by this name.
fn built_in(name: &str) -> Option<&'static TerminalTheme> {
    let name = fonts::fold(name);
    BUILT_IN
        .iter()
        .find(|theme| fonts::fold(theme.name) == name)
}

fn themed(theme: &CustomTheme, dark: bool) -> Change {
    let theme = theme.clone();
    fn shown(name: &str) -> String {
        if name.is_empty() { "App colors" } else { name }.to_owned()
    }
    let set = move |settings: &mut Settings| {
        let kept = &mut settings.custom_terminal_themes;
        if !BUILT_IN.iter().any(|built_in| built_in.name == theme.name) && !kept.contains(&theme) {
            kept.retain(|kept| kept.name != theme.name);
            kept.push(theme.clone());
        }
        let chosen = match dark {
            true => &mut settings.terminal_dark_theme,
            false => &mut settings.terminal_light_theme,
        };
        chosen.clone_from(&theme.name);
    };
    Change {
        label: if dark { "Dark theme" } else { "Light theme" },
        shown: if dark {
            |settings| shown(&settings.terminal_dark_theme)
        } else {
            |settings| shown(&settings.terminal_light_theme)
        },
        set: Box::new(set),
    }
}

/// The theme for a dark and for a light app: that of the configuration's `theme`, under the
/// colors that are written out beside it.
fn ghostty_themes(places: &Places, reader: &mut Reader, values: &Values) -> Vec<Change> {
    let value = values.iter().rfind(|(key, _)| key == "theme");
    let value = value.map_or("", |(_, value)| value.trim());
    let named = |part: &str| {
        let part = value.split(',').find_map(|p| p.trim().strip_prefix(part));
        part.map(|name| name.trim().trim_matches(['"', '\'']))
    };
    let names = match (named("dark:"), named("light:")) {
        (None, None) => [value, value],
        (dark, light) => [dark.unwrap_or_default(), light.unwrap_or_default()],
    };
    let mut changes = vec![];
    for (name, dark) in names.into_iter().zip([true, false]) {
        let mut palette = BUILT_IN[0].palette();
        let file = files::ghostty_theme(places, name);
        // Ruca knows some of Ghostty's themes itself, also where there is no Ghostty.
        let built_in = built_in(name);
        if let (None, Some(theme)) = (&file, built_in) {
            palette = theme.palette();
        }
        let themed_by_name = file.is_some() || built_in.is_some();
        let file = file.unwrap_or_default();
        let painted = paint(&mut palette, file.iter().chain(values), ghostty_color);
        let name = short(name);
        let title = match built_in {
            Some(theme) if theme.palette() == palette => theme.name.to_owned(),
            // Another palette must not hide behind a built-in one of the same name.
            _ if themed_by_name => format!("{name} (Ghostty)"),
            _ => "Ghostty".to_owned(),
        };
        if !themed_by_name && !name.is_empty() {
            reader.leave(format!("theme ({name} is not in Ghostty's theme folders)"));
        }
        if painted || themed_by_name {
            let name = title;
            changes.push(themed(&CustomTheme { name, palette }, dark));
        }
    }
    changes
}

/// Ghostty's first font is the main one, and an empty name starts the list again.
fn first_family(values: &Values) -> &str {
    let mut first = "";
    for (_, value) in values.iter().filter(|(key, _)| key == "font-family") {
        if first.is_empty() || value.is_empty() {
            first = value;
        }
    }
    first
}

fn family(name: &str) -> Vec<Change> {
    let name = name.trim().to_owned();
    if name.is_empty() || name.len() > 200 || name.contains(',') {
        return vec![];
    }
    vec![Change {
        label: "Font family",
        shown: |settings| match settings.terminal_font_family.as_str() {
            "" => "JetBrains Mono (built-in)".into(),
            name => name.into(),
        },
        set: Box::new(move |settings| settings.terminal_font_family.clone_from(&name)),
    }]
}

fn number(value: &str, range: std::ops::RangeInclusive<f32>) -> Option<f32> {
    let value: f32 = value.trim().parse().ok()?;
    range.contains(&value).then_some(value)
}

fn yes(value: &str) -> Option<bool> {
    match value {
        "true" | "yes" | "y" | "1" | "t" | "T" => Some(true),
        "false" | "no" | "n" | "0" | "f" | "F" => Some(false),
        _ => None,
    }
}

fn on(value: bool) -> String {
    if value { "On" } else { "Off" }.into()
}

fn points(value: f32) -> String {
    format!("{value} px")
}

fn percent(value: f32) -> String {
    format!("{}%", (value * 100.).round())
}

/// The change for a value that was understood, within what Ruca's own setting goes to.
fn change<T: Copy + Send + 'static>(
    value: Option<T>,
    label: &'static str,
    shown: fn(&Settings) -> String,
    set: fn(&mut Settings, T),
) -> Vec<Change> {
    let change = value.map(|value| Change {
        label,
        shown,
        set: Box::new(move |settings| set(settings, value)),
    });
    change.into_iter().collect()
}

fn size(value: Option<f32>) -> Vec<Change> {
    let shown = |s: &Settings| points(s.terminal_font_size);
    change(value, "Font size", shown, |s, size| {
        s.terminal_font_size = size.clamp(9., 24.);
    })
}

fn padding(value: Option<f32>, across: bool) -> Vec<Change> {
    let value = value.map(|value| value.round().min(32.));
    if across {
        let shown = |s: &Settings| points(s.terminal_padding_x);
        change(value, "Horizontal padding", shown, |s, v| {
            s.terminal_padding_x = v
        })
    } else {
        let shown = |s: &Settings| points(s.terminal_padding_y);
        change(value, "Vertical padding", shown, |s, v| {
            s.terminal_padding_y = v
        })
    }
}

fn shape(name: Option<&'static str>) -> Vec<Change> {
    let shown = |s: &Settings| s.cursor_shape.clone();
    change(name, "Cursor shape", shown, |s, shape| {
        s.cursor_shape = shape.into()
    })
}

fn blink(value: Option<bool>) -> Vec<Change> {
    let shown = |s: &Settings| on(s.cursor_blink);
    change(value, "Blinking cursor", shown, |s, v| s.cursor_blink = v)
}

fn option_as_alt(value: Option<bool>) -> Vec<Change> {
    let shown = |s: &Settings| on(s.option_as_alt);
    change(value, "Option as Alt", shown, |s, v| s.option_as_alt = v)
}

fn ghostty_setting(key: &str, value: &str, mac: bool) -> Vec<Change> {
    match key {
        "font-size" => size(number(value, 1.0..=255.0)),
        "cursor-style" => shape(match value {
            "block" => Some("block"),
            "bar" => Some("bar"),
            "underline" => Some("underline"),
            _ => None,
        }),
        "cursor-style-blink" => blink(yes(value)),
        "cursor-opacity" => {
            let shown = |s: &Settings| percent(s.terminal_feel.cursor_opacity);
            change(number(value, 0.0..=1.0), "Cursor opacity", shown, |s, v| {
                s.terminal_feel.cursor_opacity = v;
            })
        }
        "window-padding-x" | "window-padding-y" => {
            let sides = value.split(',').map(|side| number(side, 0.0..=512.0));
            padding(mean(sides.collect()), key == "window-padding-x")
        }
        "adjust-cell-height" => {
            let share = value.strip_suffix('%');
            let share = share.and_then(|value| number(value, -20.0..=100.0));
            let shown = |s: &Settings| percent(s.terminal_line_height);
            change(share, "Line height", shown, |s, v| {
                s.terminal_line_height = 1. + v / 100.;
            })
        }
        "unfocused-split-opacity" => {
            let shown = |s: &Settings| percent(s.inactive_pane_opacity);
            let value = number(value, 0.0..=1.0).map(|v| v.max(0.15));
            change(value, "Inactive pane opacity", shown, |s, v| {
                s.inactive_pane_opacity = v;
            })
        }
        "mouse-hide-while-typing" => {
            let shown = |s: &Settings| on(s.terminal_feel.hide_mouse);
            change(yes(value), "Hide mouse while typing", shown, |s, v| {
                s.terminal_feel.hide_mouse = v;
            })
        }
        "focus-follows-mouse" => {
            let shown = |s: &Settings| on(s.terminal_feel.focus_follows_mouse);
            change(yes(value), "Focus follows mouse", shown, |s, v| {
                s.terminal_feel.focus_follows_mouse = v;
            })
        }
        "macos-option-as-alt" if mac => option_as_alt(yes(value)),
        _ => vec![],
    }
}

/// The middle of one or two sides, which have one setting in Ruca.
fn mean(sides: Option<Vec<f32>>) -> Option<f32> {
    let sides = sides.filter(|sides| matches!(sides.len(), 1 | 2))?;
    Some(sides.iter().sum::<f32>() / sides.len() as f32)
}

fn kitty_setting(key: &str, value: &str, mac: bool) -> Vec<Change> {
    match key {
        "font_family" => family(kitty_family(value)),
        "font_size" => size(number(value, 1.0..=255.0)),
        "cursor_shape" => shape(match value.to_lowercase().as_str() {
            "block" => Some("block"),
            "beam" => Some("bar"),
            "underline" => Some("underline"),
            _ => None,
        }),
        "cursor_blink_interval" => {
            // Seconds, less than none for the system's, then how it fades.
            let first = value.split_whitespace().next().unwrap_or_default();
            blink(number(first, -1.0..=3600.0).map(|seconds| seconds != 0.))
        }
        "window_padding_width" => {
            // As in CSS: the top, the right, the bottom and the left side.
            let sides = value
                .split_whitespace()
                .map(|side| number(side, 0.0..=512.0));
            let (y, x) = match sides.collect::<Option<Vec<_>>>().as_deref() {
                Some(&[all]) => (all, all),
                Some(&[y, x]) => (y, x),
                Some(&[top, x, bottom]) => ((top + bottom) / 2., x),
                Some(&[top, right, bottom, left]) => ((top + bottom) / 2., (right + left) / 2.),
                _ => return vec![],
            };
            let mut changes = padding(Some(x), true);
            changes.extend(padding(Some(y), false));
            changes
        }
        "macos_option_as_alt" if mac => option_as_alt(match value {
            "both" => Some(true),
            "none" => Some(false),
            _ => yes(value),
        }),
        _ => vec![],
    }
}

/// `Fira Code`, or `family="Fira Code" style=Medium`.
fn kitty_family(value: &str) -> &str {
    let family = match value.split_once("family=") {
        Some((_, rest)) => match rest.chars().next() {
            Some(sign @ ('"' | '\'')) => rest[1..].split(sign).next().unwrap_or_default(),
            _ => rest.split_whitespace().next().unwrap_or_default(),
        },
        // Other ways to name a font.
        None if value.contains('=') => "",
        None => value,
    };
    if matches!(family, "monospace" | "auto") {
        ""
    } else {
        family
    }
}

impl Import {
    /// What differs from the settings now: its name, its value and the new one.
    fn updates(&self, settings: &Settings) -> Vec<(&'static str, String, String)> {
        let changes = self.changes.iter().filter_map(|change| {
            let mut next = settings.clone();
            (change.set)(&mut next);
            let (before, mut after) = ((change.shown)(settings), (change.shown)(&next));
            if before == after {
                after += " (new colors)";
            }
            (next != *settings).then_some((change.label, before, after))
        });
        changes.collect()
    }
}

impl Desktop {
    /// Orca's Import from Ghostty and Import from Kitty.
    pub(crate) fn terminal_import_dialog(&mut self, ctx: &Context) {
        let pending = &mut self.terminal_import;
        if let Some(read) = pending.reading.as_ref().and_then(Job::poll) {
            pending.reading = None;
            match read {
                Ok(import) => pending.found = Some(import),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        let Some(import) = &self.terminal_import.found else {
            return;
        };
        let updates = import.updates(&self.settings);
        let name = import.source.name();
        let mut apply = None;
        let modal = egui::Modal::new(Id::new("terminal-import"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(460.);
                ui.heading(format!("Import from {name}"));
                let about = "Review the settings that will change. Nothing has changed yet.";
                ui.label(RichText::new(about).weak());
                let height = (ui.ctx().screen_rect().height() - 220.).max(80.);
                ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    let files = import.files.join("\n");
                    ui.add(Label::new(RichText::new(files).small().weak()).wrap());
                    ui.add_space(8.);
                    if updates.is_empty() {
                        ui.label("No new settings to import. Your settings already match.");
                    } else {
                        ui.strong("Settings to update");
                        for (label, before, after) in &updates {
                            ui.add(Label::new(format!("{label}: {before} → {after}")).wrap());
                        }
                        let painted = updates.iter().any(|(label, ..)| label.ends_with("theme"));
                        if painted && !self.settings.terminal_overrides.is_empty() {
                            let kept = "Your color overrides stay on top of the new colors.";
                            ui.label(RichText::new(kept).weak());
                        }
                    }
                    if !import.left_out.is_empty() {
                        ui.add_space(8.);
                        ui.strong("Not imported");
                        let left_out = RichText::new(import.left_out.join(", ")).small().weak();
                        ui.add(Label::new(left_out).wrap());
                    }
                });
                ui.add_space(8.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls::primary_button(ui, !updates.is_empty(), "Apply changes").clicked()
                    {
                        apply = Some(true);
                    }
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        apply = Some(false);
                    }
                });
            });
        if modal.should_close() {
            apply.get_or_insert(false);
        }
        if apply == Some(true) {
            for change in &import.changes {
                (change.set)(&mut self.settings);
            }
            crate::toast::info(ctx, format!("Imported from {name}."));
        }
        if apply.is_some() {
            self.terminal_import.found = None;
        }
    }
}

#[cfg(test)]
mod tests;
