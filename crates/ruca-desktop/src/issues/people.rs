//! Pickers for the labels, assignees, reviewers and state of one GitHub issue or pull request.
//! What is being sent lives in the window's memory by item, so a refresh or navigation
//! cannot send it again and its answer cannot reach another item.

use crate::{controls, icons::Icon, job::Job, theme, toast};
use eframe::egui::{self, Color32, RichText, Ui};
use ruca_workspace::github::people::{Change, Choices, Item, Kind, Reason, has};
use serde_json::Value;
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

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
    sending: Option<(Change, Job<Value>)>,
    problem: Option<String>,
    /// The item GitHub returned after the last change made here, and when.
    confirmed: Option<(Value, Instant)>,
    #[cfg(test)]
    pub fake: Option<Fake>,
}

pub(crate) fn editor(ctx: &egui::Context, item: &Item) -> Arc<Mutex<Editor>> {
    let id = egui::Id::new(("github-people", item.url().to_lowercase()));
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Editor>>>(id).clone())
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
        Change::Reopen => "Issue reopened",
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
        if let Some(result) = self.sending.as_ref().and_then(|(_, job)| job.poll()) {
            self.sending = None;
            match result {
                Ok(item) => self.confirmed = Some((item, Instant::now())),
                Err(error) => self.problem = Some(error.to_string()),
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
        let at = Some((kind, popup));
        let shown = egui::Popup::menu(&button)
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
        if matches!(&self.sending, Some((Change::Add(k, _) | Change::Remove(k, _), _))
            if title(*k) == title(kind))
        {
            ui.spinner();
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
        let mut change = None;
        ui.add_enabled_ui(self.sending.is_none(), |ui| {
            ui.menu_button(text, |ui| {
                if state != "Open" {
                    if controls::menu_item(ui, Icon::CircleDot, "Open").clicked() {
                        change = Some(Change::Reopen);
                    }
                    return;
                }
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
            });
        });
        if matches!(self.sending, Some((Change::Close(_) | Change::Reopen, _))) {
            ui.spinner();
        }
        if let Some(change) = change {
            self.send(ui.ctx(), path, item, change);
        }
    }

    pub fn problem(&self, ui: &mut Ui) {
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::palette(ui.ctx()).destructive, problem);
        }
    }
}
