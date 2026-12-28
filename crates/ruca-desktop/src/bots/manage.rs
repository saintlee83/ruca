//! Moving, snoozing and editing bot items, in Orca's words. The open item and
//! the list's selection share the menus. Each write carries the revision shown.
use super::{controls, theme};
use crate::job::Job;
use eframe::egui::{self, Context, Ui};
use jiff::{ToSpan, Zoned, civil};
use ruca_sessions::{
    Store, Uuid,
    chat::items::{Change, Status},
};
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

pub(super) const STATUSES: [(Status, &str, &str); 6] = [
    (Status::Planned, "planned", "Planned"),
    (Status::Working, "working", "In progress"),
    (Status::Waiting, "waiting", "Waiting"),
    (Status::NeedsYou, "needs_you", "Needs you"),
    (Status::Done, "done", "Done"),
    (Status::Canceled, "canceled", "Canceled"),
];

pub(super) fn closed(status: &str) -> bool {
    matches!(status, "done" | "canceled")
}

/// A move with `text` as what it waits on, the reason it is canceled, or a note.
pub(super) fn set_status(number: u64, status: Status, text: &str) -> Change {
    let text = (!text.is_empty()).then(|| text.to_owned());
    let (note, reason) = if status == Status::Canceled {
        (None, text)
    } else {
        (text, None)
    };
    Change::Set {
        number,
        title: None,
        description: None,
        done_means: None,
        status: Some(status),
        note,
        reason,
    }
}

/// One status of a Move to menu. Waiting and Canceled need words before the store takes them.
pub(super) fn status_choice(ui: &mut Ui, status: Status, name: &str, text: &str) -> bool {
    let (ready, missing) = match status {
        Status::Waiting => (
            !text.is_empty() && !text.contains(['\n', '\r', '\t']) && fits(text, 200),
            "Write what it waits on first: one line of up to 200 characters.",
        ),
        Status::Canceled => (
            !text.is_empty() && fits(text, 8000),
            "Write the reason first.",
        ),
        _ => (fits(text, 8000), "The note is too long."),
    };
    ui.add_enabled(ready, egui::Button::new(name))
        .on_disabled_hover_text(missing)
        .clicked()
}

pub(super) fn fits(text: &str, max: usize) -> bool {
    text.encode_utf16().count() <= max
}

/// Later today, Tomorrow and Monday at 9 AM, and the same time of morning in a week.
fn presets(now: &Zoned) -> Vec<(&'static str, Zoned)> {
    let on = |days: i64, hour: i8| {
        now.date()
            .checked_add(days.days())
            .ok()?
            .at(hour, 0, 0, 0)
            .to_zoned(now.time_zone().clone())
            .ok()
    };
    // Past five, six o'clock is too close to be later.
    let later = if now.hour() < 17 {
        on(0, 18).map(|at| ("Later today", at))
    } else {
        now.checked_add(3.hours()).ok().map(|at| ("In 3 hours", at))
    };
    let monday = i64::from(now.weekday().until(civil::Weekday::Monday));
    let monday = if monday == 0 { 7 } else { monday };
    let mut presets: Vec<_> = later.into_iter().collect();
    presets.extend(on(1, 9).map(|at| ("Tomorrow", at)));
    if !matches!(monday, 1 | 7) {
        presets.extend(on(monday, 9).map(|at| ("Monday", at)));
    }
    presets.extend(on(7, 9).map(|at| ("In a week", at)));
    presets
}

fn wake_text(at: &Zoned, now: &Zoned) -> String {
    let pattern = if at.date() == now.date() {
        "%H:%M"
    } else if at.date() < now.date().saturating_add(6.days()) {
        "%a %H:%M"
    } else {
        "%b %-d, %H:%M"
    };
    at.strftime(pattern).to_string()
}

pub(super) fn wake_time(ms: u64, now: &Zoned) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map(|at| wake_text(&at.to_zoned(now.time_zone().clone()), now))
        .unwrap_or_default()
}

/// A typed local time still ahead, within Orca's limit of a year and a day.
fn picked_time(text: &str, now: &Zoned) -> Result<u64, &'static str> {
    let at = civil::DateTime::strptime("%Y-%m-%d %H:%M", text.trim())
        .ok()
        .and_then(|at| at.to_zoned(now.time_zone().clone()).ok())
        .ok_or("Use a date and time such as 2026-01-31 09:00.")?;
    if at <= *now {
        return Err("Choose a time that is still ahead.");
    }
    if now.checked_add(366.days()).is_ok_and(|latest| at > latest) {
        return Err("Choose a time within a year.");
    }
    u64::try_from(at.timestamp().as_millisecond()).map_err(|_| "Choose a time that is still ahead.")
}

/// The Snooze menu. A chosen time comes back as `Some(Some(..))`, waking as `Some(None)`.
/// Pick a time leaves its text in `picking` for `snooze_picker`.
pub(super) fn snooze_menu(
    ui: &mut Ui,
    snoozed: bool,
    picking: &mut Option<String>,
) -> Option<Option<u64>> {
    let mut chosen = None;
    ui.menu_button("Snooze", |ui| {
        let now = Zoned::now();
        for (name, at) in presets(&now) {
            let label = format!("{name} · {}", wake_text(&at, &now));
            if ui.button(label).clicked() {
                chosen = u64::try_from(at.timestamp().as_millisecond())
                    .ok()
                    .map(Some);
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Pick a time…").clicked() {
            let tomorrow = now.date().saturating_add(1.days());
            *picking = Some(tomorrow.strftime("%Y-%m-%d 09:00").to_string());
            ui.close();
        }
        if snoozed && ui.button("Unsnooze").clicked() {
            chosen = Some(None);
            ui.close();
        }
    });
    chosen
}

pub(super) fn snooze_picker(ui: &mut Ui, picking: &mut Option<String>) -> Option<u64> {
    let text = picking.as_mut()?;
    let caption = ui.label("Snooze until");
    ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY))
        .labelled_by(caption.id);
    let at = picked_time(text, &Zoned::now());
    let (snooze, keep) = ui
        .horizontal(|ui| {
            (
                controls::primary_button(ui, at.is_ok(), "Set snooze").clicked(),
                controls::ghost_button(ui, true, "Don’t snooze").clicked(),
            )
        })
        .inner;
    if let Err(problem) = at {
        ui.weak(problem);
    }
    if snooze || keep {
        *picking = None;
    }
    at.ok().filter(|_| snooze)
}

/// An edit of one item's words. Only what the user changed is sent, so a change
/// someone else made to another field stays.
pub(super) struct Edit {
    before: [String; 3],
    now: [String; 3],
}

impl Edit {
    pub(super) fn changed(&self) -> bool {
        self.now != self.before
    }

    pub(super) fn new(title: &str, description: &str, done_means: &str) -> Self {
        let before = [title, description, done_means].map(str::to_owned);
        Self {
            now: before.clone(),
            before,
        }
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, enabled: bool) {
        for (at, (name, rows)) in [("Title", 1), ("Description", 4), ("Done when", 2)]
            .into_iter()
            .enumerate()
        {
            let caption = ui.label(name);
            let text = &mut self.now[at];
            let field = if rows == 1 {
                egui::TextEdit::singleline(text)
            } else {
                egui::TextEdit::multiline(text).desired_rows(rows)
            };
            ui.add_enabled(enabled, field.desired_width(f32::INFINITY))
                .labelled_by(caption.id);
        }
        if let Some(problem) = self.problem() {
            ui.weak(problem);
        }
    }

    fn problem(&self) -> Option<&'static str> {
        let [title, description, done_means] = &self.now;
        if title.trim().is_empty() {
            Some("Write a title.")
        } else if !fits(title, 200) {
            Some("Use a title of up to 200 characters.")
        } else if !fits(description, 20_000) {
            Some("Use a description of up to 20,000 characters.")
        } else {
            (!fits(done_means, 2000)).then_some("Use up to 2,000 characters for Done when.")
        }
    }

    pub(super) fn change(&self, number: u64) -> Option<Change> {
        if self.problem().is_some() || self.now == self.before {
            return None;
        }
        let new = |at: usize| (self.now[at] != self.before[at]).then(|| self.now[at].clone());
        Some(Change::Set {
            number,
            title: new(0),
            description: new(1),
            done_means: new(2),
            status: None,
            note: None,
            reason: None,
        })
    }
}

pub(super) struct Row {
    /// The chat it was taken on in.
    pub chat: String,
    pub number: u64,
    pub revision: u64,
    pub title: String,
    pub status: String,
    pub group: &'static str,
}

impl Row {
    /// Whether it waits for the owner, snoozed or not: what Orca's Needs you only leaves.
    pub(super) fn needs_owner(&self) -> bool {
        self.status == "needs_you"
    }
}

/// Orca's Needs you only, with how many of these rows it leaves. `more` were not read yet.
pub(super) fn needs_only<'a>(
    ui: &mut Ui,
    on: &mut bool,
    rows: impl Iterator<Item = &'a Row>,
    more: bool,
) {
    let count = rows.filter(|row| row.needs_owner()).count();
    let plus = if more { "+" } else { "" };
    ui.checkbox(on, format!("Needs you only · {count}{plus}"));
}

/// The items a change was refused for, with the reason.
type Failed = Vec<(u64, String)>;

/// The checked items of a bot's list, and the one change under way for them.
#[derive(Default)]
pub(super) struct Bulk {
    picked: BTreeSet<u64>,
    note: String,
    picking: Option<String>,
    /// How many items were sent, and those that failed with the reason.
    saving: Option<(usize, Job<Failed>)>,
    report: Option<(usize, Failed)>,
    error: Option<String>,
}

impl Bulk {
    pub(super) fn written(&self) -> bool {
        !self.note.trim().is_empty()
    }

    /// True once a change has ended. What failed stays checked, with the note for another try.
    pub(super) fn poll(&mut self) -> bool {
        let Some((sent, result)) = self
            .saving
            .as_ref()
            .and_then(|(sent, job)| Some((*sent, job.poll()?)))
        else {
            return false;
        };
        self.saving = None;
        match result {
            Ok(failed) => {
                self.picked = failed.iter().map(|(number, _)| *number).collect();
                if failed.is_empty() {
                    self.note.clear();
                }
                self.report = Some((sent, failed));
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        true
    }

    pub(super) fn keep_listed(&mut self, rows: &[Row], needs_only: bool) {
        if self.saving.is_none() {
            self.picked.retain(|number| {
                let row = rows.iter().find(|row| row.number == *number);
                row.is_some_and(|row| !needs_only || row.needs_owner())
            });
        }
    }

    pub(super) fn checkbox(&mut self, ui: &mut Ui, row: &Row) {
        let mut on = self.picked.contains(&row.number);
        let enabled = self.saving.is_none();
        let label = format!("Select #{}", row.number);
        let check = ui.add_enabled(enabled, egui::Checkbox::without_text(&mut on));
        check.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, &label)
        });
        if check.on_hover_text(&label).changed() {
            if on {
                self.picked.insert(row.number);
            } else {
                self.picked.remove(&row.number);
            }
            self.report = None;
            self.error = None;
        }
    }

    pub(super) fn bar(&mut self, ui: &mut Ui, bot: Uuid, sessions: &Store, rows: &[Row]) {
        let ink = theme::palette(ui.ctx()).destructive;
        if let Some((sent, failed)) = &self.report {
            let done = sent - failed.len();
            let items = if *sent == 1 { "item" } else { "items" };
            if failed.is_empty() {
                ui.weak(format!("Changed {done} {items}."));
            } else {
                ui.colored_label(ink, format!("Changed {done} of {sent} {items}."));
                egui::ScrollArea::vertical()
                    .id_salt(("bulk-failed", bot))
                    .max_height(110.)
                    .show(ui, |ui| {
                        for (number, reason) in failed {
                            ui.label(format!("#{number}: {reason}"));
                        }
                    });
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(ink, format!("Nothing was changed. {error}"));
        }
        if self.picked.is_empty() {
            return;
        }
        if self.saving.is_some() {
            crate::motion::spinner(ui);
            return;
        }
        let picked: Vec<_> = rows
            .iter()
            .filter(|row| self.picked.contains(&row.number))
            .collect();
        ui.add(
            egui::TextEdit::singleline(&mut self.note)
                .id_salt(("bulk-note", bot))
                .hint_text("Note, reason or what they wait on")
                .desired_width(f32::INFINITY),
        );
        let text = self.note.trim().to_owned();
        let mut moved = None;
        let mut snoozed = None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{} selected", picked.len()));
            ui.menu_button("Move to", |ui| {
                for (status, _, name) in STATUSES {
                    if status_choice(ui, status, name, &text) {
                        moved = Some(status);
                        ui.close();
                    }
                }
            });
            if picked.iter().any(|row| !closed(&row.status)) {
                let any = picked.iter().any(|row| row.group == "Snoozed");
                snoozed = snooze_menu(ui, any, &mut self.picking);
            }
            if controls::ghost_button(ui, true, "Clear selection").clicked() {
                self.picked.clear();
                self.picking = None;
            }
        });
        if let Some(until) = snooze_picker(ui, &mut self.picking) {
            snoozed = Some(Some(until));
        }
        let changes: Vec<_> = if let Some(status) = moved {
            picked
                .iter()
                .map(|row| (row.revision, set_status(row.number, status, &text)))
                .collect()
        } else if let Some(until) = snoozed {
            picked
                .iter()
                .filter(|row| !closed(&row.status) && (until.is_some() || row.group == "Snoozed"))
                .map(|row| {
                    let number = row.number;
                    (row.revision, Change::Snooze { number, until })
                })
                .collect()
        } else {
            return;
        };
        self.send(ui.ctx(), bot, sessions, changes);
    }

    fn send(&mut self, ctx: &Context, bot: Uuid, sessions: &Store, changes: Vec<(u64, Change)>) {
        self.report = None;
        self.error = None;
        let store = sessions.clone();
        let sent = changes.len();
        let job = Job::start(ctx, move || {
            let chats = store.chats()?;
            Ok(changes
                .into_iter()
                .filter_map(|(revision, change)| {
                    let number = match &change {
                        Change::Set { number, .. } | Change::Snooze { number, .. } => *number,
                        _ => return None,
                    };
                    let result = chats.change_item(bot, Uuid::new_v4(), Some(revision), change);
                    Some((number, result.err()?.to_string()))
                })
                .collect())
        });
        self.saving = Some((sent, job));
    }
}
