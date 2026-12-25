//! Pickers for the labels, assignees, reviewers and state of one GitHub issue or pull request.
//! What is being sent lives in the window's memory by item, so a refresh or navigation
//! cannot send it again and its answer cannot reach another item.

use crate::{
    controls,
    icons::{self, Icon},
    job::Job,
    theme, toast,
};
use eframe::egui::{self, Color32, Rect, Response, RichText, Ui, pos2, vec2};
pub(crate) use ruca_workspace::github::people::Item;
use ruca_workspace::github::people::{Change, Choices, Kind, Part, Reason, has};
use serde_json::Value;
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) type Fake = Arc<dyn Fn(&Change) -> io::Result<Value> + Send + Sync>;

#[derive(Default)]
pub(crate) struct Editor {
    /// The picker on screen, by its popup, with its search and names. The Checks panel
    /// can show the same item as the page.
    open: Option<(Kind, egui::Id)>,
    query: String,
    loading: Option<Job<Choices>>,
    choices: Option<io::Result<Choices>>,
    pub sending: Option<(Change, Job<Value>)>,
    /// The last change that failed, and why.
    pub problem: Option<(Change, String)>,
    /// The number of the other issue, while the state menu asks for it.
    duplicate: Option<String>,
    /// The item GitHub returned after the last change made here, and when.
    confirmed: Option<(Value, Instant)>,
    #[cfg(test)]
    pub fake: Option<Fake>,
}

pub(crate) fn editor(ctx: &egui::Context, item: &Item) -> Arc<Mutex<Editor>> {
    let id = egui::Id::new(("github-people", item.url().to_lowercase()));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Editor>>>(id).clone())
}

/// A line about something that failed. True once it is dismissed.
pub(super) fn notice(ui: &mut Ui, text: &str) -> bool {
    let ink = theme::palette(ui.ctx()).destructive;
    let row = |ui: &mut Ui| {
        let dismissed = controls::small_icon_button(ui, Icon::Close, "Dismiss").clicked();
        ui.add(egui::Label::new(RichText::new(text).color(ink)).wrap());
        dismissed
    };
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 4))
        .show(ui, |ui| ui.horizontal_top(row).inner)
        .inner
}

/// Why the changes to these items failed, also for one that the list does not show now.
pub(crate) fn notices(ui: &mut Ui, items: impl Iterator<Item = Item>) {
    for item in items {
        let shared = editor(ui.ctx(), &item);
        let mut editor = shared.lock().unwrap();
        if let Some((_, problem)) = &editor.problem
            && notice(ui, &format!("#{}: {problem}", item.number()))
        {
            editor.problem = None;
        }
    }
}

/// The assignees as part of the line under a title.
pub(crate) fn assigned(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| format!("Assigned to {}", names.join(", ")))
}

/// A button painted by its row. Its ID comes from the item, because another item can take
/// the place of this one while the menu of the button is open.
pub(crate) fn hit(ui: &Ui, rect: Rect, item: &Item, name: &str, label: &str) -> Response {
    let p = theme::palette(ui.ctx());
    let id = ui.id().with((item.url(), name));
    let hit = ui.interact(rect, id, egui::Sense::click());
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if hit.hovered() || hit.has_focus() {
        ui.painter().rect_filled(rect, 4, p.wash(0.1));
    }
    if hit.has_focus() {
        let ring = (1.0, p.ring);
        let inside = egui::StrokeKind::Inside;
        ui.painter().rect_stroke(rect, 4, ring, inside);
    }
    hit.on_hover_text(label)
}

fn title(kind: Kind) -> &'static str {
    match kind {
        Kind::Label => "Labels",
        Kind::Assignee => "Assignees",
        Kind::Reviewer | Kind::Team => "Reviewers",
    }
}

fn done(change: &Change) -> &'static str {
    match change {
        Change::Add(Kind::Label, _) => "Label added",
        Change::Remove(Kind::Label, _) => "Label removed",
        Change::Add(Kind::Assignee, _) => "Assignee added",
        Change::Remove(Kind::Assignee, _) => "Assignee removed",
        Change::Add(..) => "Reviewer requested",
        Change::Remove(..) => "Reviewer removed",
        Change::Close(_) => "Issue closed",
        Change::Duplicate(_) => "Issue closed as a duplicate",
        Change::Reopen => "Issue reopened",
        Change::Edit { part, .. } => match part {
            Part::Title => "Title saved",
            Part::Description => "Description saved",
        },
    }
}

/// The issue number the user typed for the original.
fn original(text: &str, own: u64) -> Result<u64, &'static str> {
    let text = text.trim();
    let text = text.strip_prefix('#').unwrap_or(text);
    if text.is_empty() {
        return Err("Enter an issue number in this repository.");
    }
    match text.parse() {
        Err(_) => Err("Use a whole issue number."),
        Ok(0) => Err("Use a positive issue number."),
        Ok(number) if number == own => Err("Choose a different issue."),
        Ok(number) => Ok(number),
    }
}

impl Editor {
    /// Takes a finished answer. Returns the changed item unless the page, loaded at `loaded`,
    /// has read a newer one.
    pub fn confirmed(
        &mut self,
        ctx: &egui::Context,
        updated: &str,
        loaded: Instant,
    ) -> Option<&Value> {
        if let Some(result) = self.sending.as_ref().and_then(|(_, job)| job.poll())
            && let Some((change, _)) = self.sending.take()
        {
            match result {
                Ok(item) => self.confirmed = Some((item, Instant::now())),
                Err(error) => self.problem = Some((change, error.to_string())),
            }
            ctx.request_repaint();
        }
        // A read that started before the change can still arrive after it. GitHub's times are in
        // seconds, so of two equal ones the later arrival counts.
        let (item, at) = self.confirmed.as_ref()?;
        let changed = item["updated_at"].as_str().unwrap_or_default();
        ((changed, *at) > (updated, loaded)).then_some(item)
    }

    pub fn send(&mut self, ctx: &egui::Context, path: &Path, item: &Item, change: Change) {
        if self.sending.is_some() {
            return;
        }
        self.problem = None;
        let (path, item, sent, worker) =
            (path.to_owned(), item.clone(), change.clone(), ctx.clone());
        #[cfg(test)]
        let fake = self.fake.clone();
        let job = Job::start(ctx, move || {
            #[cfg(not(test))]
            let result = item.change(&path, &sent);
            #[cfg(test)]
            let result = {
                let _ = path;
                fake.expect("a test must not reach GitHub")(&sent)
            };
            // Reported from here because the user may have left this page.
            let url = item.url();
            let name = url.trim_start_matches("https://github.com/");
            toast::info(
                &worker,
                match &result {
                    Ok(_) => done(&sent).to_owned(),
                    Err(_) => format!("The change to {name} was not confirmed"),
                },
            );
            result
        });
        self.sending = Some((change, job));
    }

    #[cfg(test)]
    pub fn offer(&mut self, names: &[&str], cut: bool) {
        self.choices = Some(Ok(Choices {
            names: names.iter().map(|name| name.to_string()).collect(),
            cut,
        }));
    }

    pub fn sending(&self) -> bool {
        self.sending.is_some()
    }

    /// One line with the names an item has and the picker that changes them.
    pub fn field(&mut self, ui: &mut Ui, path: &Path, item: &Item, kind: Kind, names: &[String]) {
        ui.horizontal_wrapped(|ui| {
            ui.weak(title(kind));
            if !names.is_empty() {
                ui.label(names.join(" · "));
            } else {
                ui.weak(if kind == Kind::Label {
                    "None yet"
                } else {
                    "No one assigned"
                });
            }
            self.picker(ui, path, item, kind, names, "");
        });
    }

    /// The pencil that opens the searchable list. A click on a name sends that one change.
    pub fn picker(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        item: &Item,
        kind: Kind,
        selected: &[String],
        except: &str,
    ) {
        let label = format!("Edit {}", title(kind).to_lowercase());
        let button = controls::small_icon_button(ui, Icon::Pencil, &label);
        // Not the button's own ID, which changes when a refresh adds something above it.
        let popup = ui.id().with(("people", title(kind)));
        self.names(&button, popup, path, item, kind, selected, except);
        if self.changing(kind) {
            ui.spinner();
        }
    }

    fn changing(&self, kind: Kind) -> bool {
        matches!(&self.sending, Some((Change::Add(k, _) | Change::Remove(k, _), _))
            if title(*k) == title(kind))
    }

    /// The label and assignee pickers of a list row, side by side in `rect`.
    pub fn row(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        path: &Path,
        item: &Item,
        labels: &[String],
        assignees: &[String],
    ) {
        let half = rect.width() / 2.0;
        for (kind, icon, names, x) in [
            (Kind::Label, Icon::named("Tag"), labels, 0.5),
            (Kind::Assignee, Icon::named("UserRound"), assignees, 1.5),
        ] {
            let center = pos2(rect.left() + half * x, rect.center().y);
            let name = title(kind).to_lowercase();
            let label = format!("Edit {name} of #{}", item.number());
            let at = Rect::from_center_size(center, vec2(22.0, 22.0));
            let button = hit(ui, at, item, &name, &label);
            let glyph = Rect::from_center_size(center, vec2(14.0, 14.0));
            if self.changing(kind) {
                egui::Spinner::new().paint_at(ui, glyph);
            } else {
                let ink = theme::palette(ui.ctx()).muted_foreground;
                icons::paint(ui.painter(), glyph, icon, ink);
            }
            let popup = button.id.with("people");
            self.names(&button, popup, path, item, kind, names, "");
        }
    }

    /// The searchable list behind `button`.
    #[allow(clippy::too_many_arguments)]
    fn names(
        &mut self,
        button: &Response,
        popup: egui::Id,
        path: &Path,
        item: &Item,
        kind: Kind,
        selected: &[String],
        except: &str,
    ) {
        let at = Some((kind, popup));
        let shown = egui::Popup::menu(button)
            .id(popup)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(240.0);
                let opened = self.open != at;
                if opened {
                    self.open = at;
                    self.query.clear();
                    self.choices = None;
                    self.load(ui.ctx(), path, item, kind);
                }
                self.list(ui, path, item, kind, selected, except, opened);
            });
        if shown.is_none() && self.open == at {
            self.open = None;
            self.loading = None;
            self.choices = None;
        }
    }

    fn load(&mut self, ctx: &egui::Context, path: &Path, item: &Item, kind: Kind) {
        #[cfg(test)]
        if self.fake.is_some() {
            return;
        }
        let (path, item) = (path.to_owned(), item.clone());
        self.loading = Some(Job::start(ctx, move || item.choices(&path, kind)));
    }

    #[allow(clippy::too_many_arguments)]
    fn list(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        item: &Item,
        kind: Kind,
        selected: &[String],
        except: &str,
        opened: bool,
    ) {
        if let Some(result) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            self.choices = Some(result);
        }
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(if kind == Kind::Label {
                    "Find labels"
                } else {
                    "Type or choose a user"
                })
                .desired_width(f32::INFINITY),
        );
        if opened {
            field.request_focus();
        }
        let choices = match &self.choices {
            None => {
                ui.weak("Loading...");
                return;
            }
            Some(Err(error)) => {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error.to_string());
                if controls::ghost_button(ui, true, "Retry").clicked() {
                    self.choices = None;
                    self.load(ui.ctx(), path, item, kind);
                }
                return;
            }
            Some(Ok(choices)) => choices,
        };
        let mut wanted = self.query.trim().to_lowercase();
        if kind != Kind::Label {
            wanted = wanted.trim_start_matches('@').to_owned();
        }
        // A name the item already has can be missing from the repository's list.
        let names = selected
            .iter()
            .filter(|name| !has(&choices.names, name))
            .chain(&choices.names)
            .filter(|name| !name.eq_ignore_ascii_case(except))
            .filter(|name| name.to_lowercase().contains(&wanted))
            .collect::<Vec<_>>();
        let mut change = None;
        if names.is_empty() {
            ui.weak("No matches.");
        }
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .min_scrolled_height(240.0)
            .show_rows(ui, height, names.len(), |ui, rows| {
                ui.set_min_width(ui.available_width());
                for name in &names[rows] {
                    let mut on = has(selected, name);
                    let choice = egui::Checkbox::new(&mut on, name.as_str());
                    if ui.add_enabled(self.sending.is_none(), choice).changed() {
                        change = Some(if on {
                            Change::Add(kind, name.to_string())
                        } else {
                            Change::Remove(kind, name.to_string())
                        });
                    }
                }
            });
        if choices.cut {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.weak(format!(
                "Only {} names were read. Choose the others on GitHub.",
                choices.names.len()
            ));
        }
        if let Some(change) = change {
            self.send(ui.ctx(), path, item, change);
        }
    }

    /// The issue state, as the menu that changes it.
    pub fn state(&mut self, ui: &mut Ui, path: &Path, item: &Item, state: &str, color: Color32) {
        let text = RichText::new(state).color(color).size(12.0);
        let button = ui.add_enabled(self.sending.is_none(), egui::Button::new(text));
        self.states(ui, &button, path, item, state);
        if matches!(
            self.sending,
            Some((Change::Close(_) | Change::Duplicate(_) | Change::Reopen, _))
        ) {
            ui.spinner();
        }
    }

    /// The changes of the issue state behind `button`.
    pub fn states(&mut self, ui: &Ui, button: &Response, path: &Path, item: &Item, state: &str) {
        let mut change = None;
        let shown = egui::Popup::menu(button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if self.sending.is_some() {
                    ui.disable();
                }
                if state != "Open" {
                    if controls::menu_item(ui, Icon::CircleDot, "Open").clicked() {
                        change = Some(Change::Reopen);
                    }
                } else if self.duplicate.is_some() {
                    change = self.ask_original(ui, item);
                } else {
                    for (icon, label, reason) in [
                        (Icon::CircleCheck, "Close as completed", Reason::Completed),
                        (
                            Icon::named("CircleSlash"),
                            "Close as not planned",
                            Reason::NotPlanned,
                        ),
                    ] {
                        if controls::menu_item(ui, icon, label).clicked() {
                            change = Some(Change::Close(reason));
                        }
                    }
                    if controls::menu_item(ui, Icon::Copy, "Close as duplicate…").clicked() {
                        self.duplicate = Some(String::new());
                        ui.ctx().request_repaint();
                    }
                }
                if change.is_some() {
                    ui.close();
                }
            });
        if shown.is_none() {
            self.duplicate = None;
        }
        if let Some(change) = change {
            self.duplicate = None;
            self.send(ui.ctx(), path, item, change);
        }
    }

    fn ask_original(&mut self, ui: &mut Ui, item: &Item) -> Option<Change> {
        let text = self.duplicate.as_mut()?;
        ui.set_width(240.0);
        let label = ui.label("Close as a duplicate of issue");
        let field = ui
            .add(
                egui::TextEdit::singleline(text)
                    .id_salt(("duplicate-of", item.number()))
                    .hint_text("#123")
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let original = original(text, item.number());
        if let Err(problem) = original
            && !text.trim().is_empty()
        {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
        let close = controls::primary_button(ui, original.is_ok(), "Close as duplicate");
        if !enter && !close.clicked() {
            if ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            return None;
        }
        original.ok().map(Change::Duplicate)
    }

    /// Why the last change failed, if it is one that is shown `here`.
    pub fn problem(&self, ui: &mut Ui, here: impl Fn(&Change) -> bool) {
        if let Some((change, problem)) = &self.problem
            && here(change)
        {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
    }
}
