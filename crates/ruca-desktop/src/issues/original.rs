//! The list that asks which other issue one repeats, before it is closed as a duplicate.

use super::people::Item;
use crate::{
    chat::hidden,
    controls,
    icons::{self, Icon},
    job::Job,
    theme,
};
use eframe::egui::{self, Ui};
use serde_json::Value;
use std::{io, path::Path};

struct Found {
    number: u64,
    title: String,
    open: bool,
}

pub(super) enum Answer {
    Back,
    Issue(u64),
}

#[derive(Default)]
pub(super) struct Original {
    pub(super) text: String,
    /// What GitHub was last asked for.
    asked: String,
    reading: Option<Job<Vec<Found>>>,
    found: Option<io::Result<Vec<Found>>>,
    chosen: Option<u64>,
    opened: bool,
}

/// The issue number in `text`, unless that is something to look for.
fn typed(text: &str, own: u64) -> Option<Result<u64, &'static str>> {
    let digits = match text.strip_prefix('#') {
        Some(rest) if !rest.is_empty() => rest,
        None if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => text,
        _ => return None,
    };
    Some(match digits.parse() {
        Err(_) => Err("Use a whole issue number."),
        Ok(0) => Err("Use a positive issue number."),
        Ok(number) if number == own => Err("Choose a different issue."),
        Ok(number) => Ok(number),
    })
}

fn rows(items: &[Value], own: u64) -> Vec<Found> {
    let row = |item: &Value| {
        Some(Found {
            number: item["number"].as_u64().filter(|number| *number != own)?,
            title: hidden::reveal(item["title"].as_str()?),
            open: item["state"] == "open",
        })
    };
    items.iter().filter_map(row).collect()
}

impl Original {
    fn read(&mut self, ctx: &egui::Context, path: &Path, item: &Item) {
        self.asked = self.text.trim().to_owned();
        (self.found, self.chosen) = (None, None);
        let (path, item, text) = (path.to_owned(), item.clone(), self.asked.clone());
        self.reading = Some(Job::start(ctx, move || {
            Ok(rows(&item.issues(&path, &text)?, item.number()))
        }));
    }

    pub fn show(&mut self, ui: &mut Ui, path: &Path, item: &Item) -> Option<Answer> {
        ui.set_width(340.0);
        let mut answer = None;
        ui.horizontal(|ui| {
            if controls::small_icon_button(ui, Icon::ArrowLeft, "Back").clicked() {
                answer = Some(Answer::Back);
            }
            ui.strong("Close as a duplicate of");
        });
        let hint = "Find an issue, or type #123";
        let field = egui::TextEdit::singleline(&mut self.text)
            .id_salt(("duplicate-of", item.url()))
            .hint_text(hint)
            .desired_width(f32::INFINITY);
        let field = ui.add(field);
        let opening = !std::mem::replace(&mut self.opened, true);
        if opening {
            field.request_focus();
            // The issues that changed last, one of which it often is.
            self.read(ui.ctx(), path, item);
        }
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let text = self.text.trim().to_owned();
        let number = typed(&text, item.number());
        let p = theme::palette(ui.ctx());
        if field.changed() {
            self.chosen = number.and_then(Result::ok);
        }
        if let Some(Err(problem)) = number {
            ui.colored_label(p.destructive, problem);
        }
        let words = number.is_none() && text != self.asked;
        let mut search = enter && words;
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            self.found = Some(result);
        }
        match &self.found {
            None => drop(ui.weak("Loading issues…")),
            Some(Err(error)) => {
                ui.colored_label(p.destructive, error.to_string());
                ui.weak("Type the number of the issue to go on.");
                search |= controls::ghost_button(ui, true, "Retry").clicked();
            }
            Some(Ok(found)) => {
                // What GitHub found for a text need not contain it.
                let wanted = if words || number.is_some() {
                    text.to_lowercase()
                } else {
                    String::new()
                };
                let shown: Vec<_> = (found.iter())
                    .map(|issue| (issue, format!("#{} {}", issue.number, issue.title)))
                    .filter(|(_, name)| name.to_lowercase().contains(&wanted))
                    .collect();
                if shown.is_empty() {
                    ui.weak(if words {
                        "No match among these. Press Enter to search GitHub."
                    } else {
                        "No matches."
                    });
                }
                let area = egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .min_scrolled_height(220.0);
                controls::button_rows(ui, area, &shown, |ui, (issue, name)| {
                    let (icon, color, state) = if issue.open {
                        (Icon::CircleDot, p.status_success, "open")
                    } else {
                        (Icon::CircleCheck, p.muted_foreground, "closed")
                    };
                    let icon = icons::widget(icon, 13.0, color);
                    let on = self.chosen == Some(issue.number);
                    let row = egui::Button::image_and_text(icon, name.as_str())
                        .frame_when_inactive(on)
                        .selected(on)
                        .truncate();
                    let row = ui.add(row).on_hover_text(name);
                    controls::name(&row, &format!("{name} ({state})"));
                    if row.clicked() {
                        self.chosen = Some(issue.number);
                    }
                    row
                });
            }
        }
        if search {
            self.read(ui.ctx(), path, item);
            self.chosen = number.and_then(Result::ok);
        }
        let label = match self.chosen {
            Some(number) => format!("Close as duplicate of #{number}"),
            None => "Close as duplicate".to_owned(),
        };
        let close = controls::primary_button(ui, self.chosen.is_some(), &label);
        if close.clicked() {
            answer = self.chosen.map(Answer::Issue).or(answer);
        } else if enter && self.chosen.is_some() {
            // It says which issue it is before it is pressed.
            close.request_focus();
        } else if enter {
            field.request_focus();
        }
        answer
    }

    /// The issues that a read would bring.
    #[cfg(test)]
    pub fn offer(&mut self, items: &[Value], own: u64) {
        self.reading = None;
        self.found = Some(Ok(rows(items, own)));
    }
}
