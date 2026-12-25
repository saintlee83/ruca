//! Orca's quiet rows for what a bot did in its chat: items, automations and facts it changed,
//! tasks it handed over, questions it asked, and the messages between agents. What they say was written by agents, so
//! it is shown as plain text: no links, no Markdown, and nothing is done because of it.
use super::{Turn, Uuid, appearance, controls, egui, hidden, transcript};
use crate::icons::{self, Icon};
use egui::{RichText, Sense, Ui, vec2};
use ruca_sessions::chat::bots::record::{Entry, Excerpt, ItemChange, Record, What};
use std::collections::HashSet;

/// The characters of a text on its row; the rest is under it.
const PREVIEW: usize = 200;

/// What a row leads to, for the window to open.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Item {
        bot: Uuid,
        number: u64,
    },
    Chat {
        bot: Uuid,
        chat: Uuid,
        title: String,
    },
    Automation(Uuid),
    /// Ends a bot's pause.
    Resume(Uuid),
    Room {
        group: Uuid,
        room: Uuid,
        title: String,
    },
}

struct Row {
    /// Its time, and its place among the rows of that time.
    key: (u64, usize),
    turn: Option<u64>,
    heads: bool,
    icon: Icon,
    label: String,
    failed: bool,
    detail: Option<String>,
    target: Option<(&'static str, Target)>,
}

#[derive(Default)]
pub(super) struct BotCards {
    record: Record,
    rows: Vec<Row>,
    unfolded: HashSet<(u64, usize)>,
    /// The row's target asked for.
    pub open: Option<Target>,
}

fn clean(text: &str) -> String {
    hidden::strip(text, None, None).0
}

pub(super) fn line(text: &str) -> String {
    let text = clean(text).split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(PREVIEW) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

fn whole(excerpt: &Excerpt) -> String {
    let text = clean(excerpt.text.trim());
    if excerpt.cut {
        format!("{text}…\n\nThe rest is not shown here.")
    } else {
        text
    }
}

fn status(status: &str) -> &str {
    match status {
        "planned" => "Planned",
        "working" => "In progress",
        "waiting" => "Waiting",
        "needs_you" => "Needs you",
        other => other,
    }
}

fn row(entry: &Entry, key: (u64, usize)) -> Row {
    let mut failed = false;
    let mut detail = None;
    let mut target = None;
    let (icon, label) = match &entry.what {
        What::Item {
            bot,
            number,
            title,
            change,
            text,
        } => {
            target = Some((
                "Open item",
                Target::Item {
                    bot: *bot,
                    number: *number,
                },
            ));
            detail = text.as_ref().map(whole);
            let item = format!("#{number} {}", line(title));
            let said = text
                .as_ref()
                .map(|text| line(&text.text))
                .unwrap_or_default();
            let mut label = match change {
                ItemChange::Added => format!("Added {item}"),
                ItemChange::Moved(to) if to == "done" => format!("Marked {item} done"),
                ItemChange::Moved(to) if to == "canceled" => format!("Canceled {item}"),
                ItemChange::Moved(to) => format!("Moved {item} to {}", status(to)),
                ItemChange::Edited => format!("Updated {item}"),
                ItemChange::Commented => format!("Commented on {item}"),
                ItemChange::OwnerCommented => format!("You commented on {item}"),
                ItemChange::Linked => format!("Linked to {item}"),
                ItemChange::Reassigned { owner: true } => format!("You took over {item}"),
                ItemChange::Reassigned { owner: false } => format!("You gave this bot {item}"),
            };
            if !said.is_empty() {
                label = format!("{label}: {said}");
            }
            (Icon::ListChecks, label)
        }
        What::Gate {
            question,
            status,
            resolution,
        } => {
            detail = Some(whole(question));
            let state = match (status.as_str(), resolution) {
                ("pending", _) => "Waiting for you".to_owned(),
                ("resolved", Some(choice)) => format!("You chose {}", line(choice)),
                ("rejected", _) => "Rejected".to_owned(),
                ("timeout", _) => "Expired".to_owned(),
                (other, _) => line(other),
            };
            let label = format!("Asked you · {state}: {}", line(&question.text));
            (Icon::Help, label)
        }
        What::HandedTo {
            bot,
            name,
            chat,
            saved,
            state,
            reply,
        } => {
            let state = match state.as_str() {
                "queued" | "running" => "Working",
                "completed" => "Done",
                "failed" => "Failed",
                _ => "Stopped",
            };
            failed = state == "Failed";
            detail = reply.as_ref().map(whole);
            target = Some((
                "Open chat",
                Target::Chat {
                    bot: *bot,
                    chat: *chat,
                    title: line(saved),
                },
            ));
            let label = format!("Handed off to {} · {} · {state}", line(name), line(saved));
            (Icon::ArrowRight, label)
        }
        What::HandedBy {
            bot,
            name,
            chat,
            saved,
        } => {
            let name = line(name);
            let label = format!("Task from {name} · {}", line(saved));
            target = Some((
                "Open chat",
                Target::Chat {
                    bot: *bot,
                    chat: *chat,
                    title: format!("{name} Chat"),
                },
            ));
            (Icon::Bot, label)
        }
        What::Asked { text, options } => {
            let mut said = whole(text);
            if !options.is_empty() {
                let options: Vec<_> = options.iter().map(|option| line(option)).collect();
                said = format!("{said}\n\nSuggested answers: {}", options.join(", "));
            }
            detail = Some(said);
            let label = format!("Asked the coordinator: {}", line(&text.text));
            (Icon::Chat, label)
        }
        What::Answered(text) => {
            detail = Some(whole(text));
            let label = format!("Message from the coordinator: {}", line(&text.text));
            (Icon::Bot, label)
        }
        What::Automation {
            schedule,
            name,
            exists,
        } => {
            target = exists.then_some(("Open automation", Target::Automation(*schedule)));
            let label = format!("Automation created · {}", line(name));
            (Icon::Automations, label)
        }
        What::Memory { old, new } => {
            let verb = match (old, new) {
                (Some(_), Some(_)) => "Updated memory",
                (Some(_), None) => "Forgot",
                (None, _) => "Remembered",
            };
            detail = match (old, new) {
                (Some(old), Some(new)) => {
                    Some(format!("Before: {}\n\nNow: {}", whole(old), whole(new)))
                }
                _ => old.as_ref().or(new.as_ref()).map(whole),
            };
            let fact = new.as_ref().or(old.as_ref());
            let fact = fact.map(|fact| line(&fact.text)).unwrap_or_default();
            (Icon::Book, format!("{verb}: {fact}"))
        }
        What::Posted {
            group,
            name,
            room,
            title,
        } => {
            let (name, title) = (line(name), line(title));
            let label = if room == group {
                format!("Posted in {name}")
            } else {
                format!("Posted in {name} · {title}")
            };
            target = Some((
                "Open group",
                Target::Room {
                    group: *group,
                    room: *room,
                    title,
                },
            ));
            (Icon::Chats, label)
        }
    };
    Row {
        key,
        turn: entry.turn,
        heads: entry.heads_turn(),
        icon,
        label,
        failed,
        detail: detail.filter(|text| !text.is_empty()),
        target,
    }
}

impl BotCards {
    /// Whether the rows changed.
    pub fn set(&mut self, record: Record) -> bool {
        if self.record == record {
            return false;
        }
        self.rows.clear();
        for entry in &record.entries {
            let same = |row: &&Row| row.key.0 == entry.at_ms;
            let place = self.rows.iter().filter(same).count();
            self.rows.push(row(entry, (entry.at_ms, place)));
        }
        self.record = record;
        true
    }

    /// Whether a question to the owner is open, which runs out without a write.
    pub fn waits(&self) -> bool {
        self.record
            .entries
            .iter()
            .any(|entry| matches!(&entry.what, What::Gate { status, .. } if status == "pending"))
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Where the turn's message came from, over it.
    pub fn over(&mut self, ui: &mut Ui, turn: &Turn, now: &jiff::Zoned) {
        self.show(ui, Some(turn.number), true, now);
    }

    /// What was recorded in the turn or after it; before the first turn for none.
    pub fn after(&mut self, ui: &mut Ui, turn: Option<u64>, now: &jiff::Zoned) {
        self.show(ui, turn, false, now);
    }

    /// Says that older rows are missing, over the oldest one kept.
    pub fn omitted(&self, ui: &mut Ui) {
        if self.record.more {
            let ink = appearance::palette(ui).muted_foreground;
            let said = "Earlier bot activity in these turns is not shown.";
            ui.label(RichText::new(said).size(12.0).color(ink));
        }
    }

    fn show(&mut self, ui: &mut Ui, turn: Option<u64>, heads: bool, now: &jiff::Zoned) {
        let p = appearance::palette(ui);
        let linked = crate::bots::enabled(ui.ctx());
        for row in &self.rows {
            if row.turn != turn || row.heads != heads {
                continue;
            }
            let open = self.unfolded.contains(&row.key);
            ui.push_id(("bot-card", row.key), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let ink = if row.failed {
                        p.destructive
                    } else {
                        p.muted_foreground
                    };
                    let (mark, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    icons::paint(ui.painter(), mark, row.icon, ink);
                    let font = appearance::activity_font(ui);
                    let room = (ui.available_width() - 200.0).max(80.0);
                    let shown = controls::truncated(ui, &row.label, font, ink, room);
                    if row.detail.is_none() {
                        ui.label(shown).on_hover_text(&row.label);
                    } else {
                        let title = ui.add(egui::Button::new(shown).frame(false));
                        title.widget_info(|| {
                            let kind = egui::WidgetType::CollapsingHeader;
                            egui::WidgetInfo::selected(kind, true, open, &row.label)
                        });
                        let side = if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        };
                        let (mark, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        icons::paint(ui.painter(), mark, side, p.muted_foreground);
                        if title.clicked() && !self.unfolded.remove(&row.key) {
                            self.unfolded.insert(row.key);
                        }
                    }
                    transcript::timestamp(ui, row.key.0, now);
                    if let Some((label, target)) = &row.target
                        && linked
                        && ui.link(*label).clicked()
                    {
                        self.open = Some(target.clone());
                    }
                });
                if let Some(detail) = row.detail.as_ref().filter(|_| open) {
                    ui.indent("detail", |ui| {
                        ui.label(RichText::new(detail).size(13.0).color(p.foreground));
                    });
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
