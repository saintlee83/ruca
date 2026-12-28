//! Fenced code in a message box: its colours, by the highlighter of the editor, and the list to
//! choose its language from. The draft stays the text that is typed and sent.
use super::{composition::Frames, style::Block};
use crate::{chat::appearance, diff::ink::readable, focus, workbench::text_layout::colors::Colors};
use eframe::egui::{
    self, Align, Button, Color32, Id, Key, KeyboardShortcut, Layout, Modifiers, Popup, Rect,
    RichText, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, WidgetType, text::CCursor,
    text_edit::TextEditOutput,
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

/// Longer code stays plain, as in Orca.
const LONGEST: usize = 50_000;
/// shortcut: the blocks after this many stay plain and have no button, take those in view once
/// drafts have more.
const MOST: usize = 100;
/// How long a frame may wait for the colours of new code.
const PATIENCE: Duration = Duration::from_millis(30);
/// What a name takes at most of its line. A fence can name a whole path instead of a language.
const WIDEST: f32 = 144.0;
/// What opens the list of the block with the cursor.
pub(super) const KEY: (Modifiers, Key) = (Modifiers::ALT, Key::ArrowDown);

/// Orca's list, without its row of pictures.
pub(super) const LANGUAGES: [(&str, &str); 26] = [
    ("Plain text", ""),
    ("Bash", "bash"),
    ("C", "c"),
    ("C++", "cpp"),
    ("CSS", "css"),
    ("Diff", "diff"),
    ("Go", "go"),
    ("GraphQL", "graphql"),
    ("HTML", "html"),
    ("Java", "java"),
    ("JavaScript", "javascript"),
    ("JSON", "json"),
    ("Kotlin", "kotlin"),
    ("Markdown", "markdown"),
    ("Mermaid", "mermaid"),
    ("PowerShell", "powershell"),
    ("Python", "python"),
    ("Ruby", "ruby"),
    ("Rust", "rust"),
    ("SCSS", "scss"),
    ("Shell", "shell"),
    ("SQL", "sql"),
    ("Swift", "swift"),
    ("TypeScript", "typescript"),
    ("XML", "xml"),
    ("YAML", "yaml"),
];

/// Where the name of the language is in what follows a fence.
fn name(info: &str) -> Range<usize> {
    let start = info.len() - info.trim_start().len();
    let rest = &info[start..];
    start..start + rest.find([' ', '\t', ',', '{']).unwrap_or(rest.len())
}

/// The entry of the list for a name.
fn listed(name: &str) -> Option<usize> {
    let name = name.to_ascii_lowercase();
    let name = match name.as_str() {
        "js" => "javascript",
        "ts" => "typescript",
        "py" => "python",
        "rb" => "ruby",
        "rs" => "rust",
        "sh" | "zsh" | "console" => "shell",
        "yml" => "yaml",
        "md" => "markdown",
        "c++" => "cpp",
        "golang" => "go",
        name => name,
    };
    LANGUAGES.iter().position(|(_, value)| *value == name)
}

/// The colours of the blocks of one message box, as long as it is drawn.
#[derive(Clone, Default)]
pub(super) struct Highlights(Vec<Colors>);

impl Highlights {
    pub fn load(ui: &Ui, field: Id) -> Self {
        let key = (ui.ctx().viewport_id(), field);
        ui.memory_mut(|m| m.caches.cache::<Frames<Self>>().get(&key).cloned())
            .unwrap_or_default()
    }

    pub fn store(self, ui: &Ui, field: Id) {
        let key = (ui.ctx().viewport_id(), field);
        ui.memory_mut(|m| m.caches.cache::<Frames<Self>>().set(key, self));
    }

    /// The coloured parts of the code, by their bytes in the draft.
    pub fn inks(&mut self, ui: &Ui, blocks: &[Block]) -> Vec<(Range<usize>, Color32)> {
        let told = |b: &&Block| {
            !b.language.is_empty() && b.code.text.len() <= LONGEST && !b.code.text.trim().is_empty()
        };
        let blocks: Vec<_> = blocks.iter().filter(told).take(MOST).collect();
        let mut old: Vec<_> = self.0.drain(..).map(Some).collect();
        let mut take = |is: &dyn Fn(&Colors) -> bool| {
            let mut old = old.iter_mut();
            old.find(|c| c.as_ref().is_some_and(is))?.take()
        };
        // Code that did not change keeps its colours, wherever it went. The rest is what was
        // edited, whose colours follow until they are read again.
        let mut kept: Vec<_> = blocks
            .iter()
            .map(|b| take(&|c| c.of(&b.code.text, &b.language)))
            .collect();
        for (kept, block) in kept.iter_mut().zip(&blocks) {
            if kept.is_none() {
                *kept = take(&|c| c.language() == block.language);
            }
        }
        self.0 = kept.into_iter().map(Option::unwrap_or_default).collect();

        let began = Instant::now();
        for (colors, block) in self.0.iter_mut().zip(&blocks) {
            if colors.reads() {
                colors.update(ui, &block.code, Some(&block.language));
            }
        }
        // One worker at a time, also for a paste of many blocks.
        let mut busy = self.0.iter().any(Colors::reads);
        let mut late = false;
        for (colors, block) in self.0.iter_mut().zip(&blocks) {
            if busy || began.elapsed() > PATIENCE {
                colors.follow(&block.code);
                late |= !colors.is_fresh();
            } else {
                colors.update(ui, &block.code, Some(&block.language));
                busy = colors.reads();
            }
        }
        if late && !busy {
            ui.ctx().request_repaint();
        }

        let p = appearance::palette(ui);
        let on = p.card.blend(p.wash(0.07));
        let mut readables: Vec<(Color32, Color32)> = vec![];
        let mut inks: Vec<(Range<usize>, Color32)> = vec![];
        for (colors, block) in self.0.iter().zip(&blocks) {
            // A language that is not known comes back as one piece.
            if colors.at(0).nth(1).is_none() {
                continue;
            }
            for (n, (start, place)) in block.lines.iter().enumerate() {
                let next = block.lines.get(n + 1).map(|(at, _)| *at);
                let end = next.unwrap_or(block.code.text.len()) - 1;
                let mut at = *start;
                for (until, format) in colors.at(at) {
                    let until = until.min(end);
                    if let Some(format) = format
                        && at < until
                    {
                        let known = readables.iter().find(|(ink, _)| *ink == format.color);
                        let ink = known.map(|(_, ink)| *ink).unwrap_or_else(|| {
                            let ink = readable(format.color, on, p.foreground);
                            readables.push((format.color, ink));
                            ink
                        });
                        let part = place + at - start..place + until - start;
                        match inks.last_mut() {
                            Some((last, same)) if last.end == part.start && *same == ink => {
                                last.end = part.end;
                            }
                            _ => inks.push((part, ink)),
                        }
                    }
                    at = until;
                    if at >= end {
                        break;
                    }
                }
            }
        }
        inks
    }
}

/// The language of each block at the right end of its first line, which opens the list. `open` is
/// the block whose list was asked for with the key. Gives the bytes that a choice replaces.
pub(super) fn languages(
    ui: &mut Ui,
    field: Id,
    text: &str,
    drawn: &TextEditOutput,
    blocks: &[Block],
    open: Option<usize>,
) -> Option<(Range<usize>, &'static str)> {
    let p = appearance::palette(ui);
    let view = ui.clip_rect();
    let (modifiers, key) = KEY;
    let keys = ui
        .ctx()
        .format_shortcut(&KeyboardShortcut::new(modifiers, key));
    let mut chosen = None;
    for (n, block) in blocks.iter().take(MOST).enumerate() {
        let id = field.with(("code-language", n));
        let list = id.with("list");
        let first = CCursor::new(text[..block.range.start].chars().count());
        let line = drawn.galley.pos_from_cursor(first);
        let mut line = line.translate(drawn.galley_pos.to_vec2()).y_range();
        let shows = open == Some(n) || Popup::is_id_open(ui.ctx(), list);
        if shows {
            // Its line can be out of view, and the list needs a place.
            let into = (view.top() - line.min).max(0.0) + (view.bottom() - line.max).min(0.0);
            line = egui::Rangef::new(line.min + into, line.max + into);
        }
        let edge = drawn.response.rect.x_range();
        let left = edge.min.max(edge.max - WIDEST);
        let place = Rect::from_x_y_ranges(left..=edge.max - 4.0, line);
        let layout = Layout::right_to_left(Align::Center);
        let mut ui = ui.new_child(UiBuilder::new().id_salt(id).max_rect(place).layout(layout));
        // After the child, which egui counts to name the next one.
        if !shows && !view.y_range().contains(line.center()) {
            continue;
        }
        // It can lie over a long first line.
        ui.visuals_mut().widgets.inactive.weak_bg_fill = p.card;
        ui.spacing_mut().interact_size.y = 0.0;
        let info = &text[block.info.clone()];
        let name = name(info);
        let current = listed(&info[name.clone()]);
        let label = current.map_or(&info[name.clone()], |at| LANGUAGES[at].0);
        // With drags too, else the text below it takes them for a selection.
        let button = Button::new(RichText::new(label).size(11.0).color(p.muted_foreground))
            .small()
            .truncate()
            .sense(Sense::click_and_drag());
        let button = ui
            .add(button)
            .on_hover_text(format!("Choose the language of the code ({keys})"));
        let about = format!("Code block language: {label}");
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &about));
        if open == Some(n) {
            focus::by_keys(ui.ctx());
            Popup::open_id(ui.ctx(), list);
        }
        let opened = open == Some(n) || button.clicked();
        let picked = Popup::menu(&button).id(list).show(|ui| {
            let area = ScrollArea::vertical().max_height(240.0);
            let rows = area.show(ui, |ui| {
                ui.set_min_width(130.0);
                let mut picked = None;
                for (at, (label, value)) in LANGUAGES.into_iter().enumerate() {
                    let row = ui.selectable_label(current == Some(at), label);
                    if opened && current.unwrap_or(0) == at {
                        row.scroll_to_me(Some(Align::Center));
                        if focus::keys_used(ui.ctx()) {
                            row.request_focus();
                        }
                    }
                    if row.clicked() {
                        picked = Some(value);
                        // egui does it by itself only after a click with the pointer.
                        ui.close();
                    }
                }
                picked
            });
            rows.inner
        });
        if let Some(value) = picked.and_then(|list| list.inner) {
            // Plain text has no words behind the fence at all.
            let old = if value.is_empty() {
                0..info.len()
            } else {
                name
            };
            let start = block.info.start;
            chosen = Some((start + old.start..start + old.end, value));
        }
    }
    chosen
}
