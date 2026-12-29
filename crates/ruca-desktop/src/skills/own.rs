//! Ruca's own skill on the Skills page: what it does, which agents have it, and Install, Update
//! and Remove for each folder. Nothing is written before a click there.
use super::{agent_names, front};
use crate::controls::{self, Answer};
use crate::{job::Job, theme, toast};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::chat::Provider;
use ruca_workspace::own_skill::{self, Found, Held, NAME};
use ruca_workspace::skill_copy::Place;
use std::{io, path::Path};

/// What the search of the settings finds the page by.
pub(crate) const WORDS: &str = "ruca command line cli skills for agents";

/// What a skills folder has of it, or why that cannot be told.
pub(super) type Seen = Result<Found, String>;
type Targets = [(Place, Vec<Provider>)];

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Write,
    Remove,
}

/// What a click asks for, as the user saw it.
#[derive(Clone)]
struct Change {
    act: Act,
    agents: String,
    place: Place,
    seen: Found,
}

/// A change that ended, and what its folder has now.
struct Done {
    change: Change,
    said: io::Result<&'static str>,
    now: Seen,
}

#[derive(Default)]
pub(super) struct OwnSkill {
    pub open: bool,
    /// A change that waits for a yes.
    asked: Option<Change>,
    job: Option<Job<Done>>,
    error: Option<String>,
}

pub(super) fn look(place: &Place) -> Seen {
    own_skill::look(place).map_err(|e| e.to_string())
}

fn description() -> String {
    front(&own_skill::text()).1.unwrap_or_default()
}

/// Whether the page shows it with this search, in lower case, and this agent chosen.
pub(super) fn matches(wanted: &str, agent: Option<Provider>, targets: &Targets) -> bool {
    let read = |agent| targets.iter().any(|(_, agents)| agents.contains(&agent));
    agent.is_none_or(read)
        && (NAME.contains(wanted) || description().to_lowercase().contains(wanted))
}

fn work(change: Change) -> Done {
    let Change { place, seen, .. } = &change;
    let said = match change.act {
        Act::Write => own_skill::write(place, seen).map(|()| match seen.held {
            Held::Missing => "Skill installed",
            Held::Older => "Skill updated",
            _ => "Skill replaced",
        }),
        Act::Remove => own_skill::remove(place, seen).map(|gone| match gone {
            true => "Skill removed",
            false => "Skill removed. Its folder stays: it has other files or cannot be deleted.",
        }),
    };
    let now = look(place);
    Done { change, said, now }
}

/// The agents that read one of the places of which `that` is true.
fn readers(targets: &Targets, seen: &[Seen], that: impl Fn(&Found) -> bool) -> Vec<Provider> {
    let mut agents = vec![];
    for ((_, readers), seen) in targets.iter().zip(seen) {
        if seen.as_ref().is_ok_and(&that) {
            agents.extend(readers);
        }
    }
    let known = super::AGENTS.into_iter();
    known.filter(|agent| agents.contains(agent)).collect()
}

/// Whether two places are one folder, by a link.
fn same(one: &Seen, other: &Seen) -> bool {
    matches!((one, other), (Ok(one), Ok(other)) if one.folder == other.folder)
}

impl OwnSkill {
    /// Its place on the page.
    pub fn entry(&mut self, ui: &mut Ui, targets: &Targets, seen: &[Seen]) {
        let p = theme::palette(ui.ctx());
        let having = |held| {
            let agents = readers(targets, seen, |seen| seen.held == held);
            (!agents.is_empty()).then(|| agent_names(&agents))
        };
        let (state, button) = if let Some(agents) = having(Held::Older) {
            (format!("Update available for {agents}"), "Update…")
        } else if let Some(agents) = having(Held::Current) {
            (format!("Installed for {agents}"), "Manage…")
        } else if let Some(agents) = having(Held::Changed) {
            (format!("Changed by hand for {agents}"), "Manage…")
        } else if let Some(agents) = having(Held::Link) {
            (format!("A link for {agents}"), "Manage…")
        } else {
            ("Not installed".to_owned(), "Install…")
        };
        let quiet = |text: &str, size| RichText::new(text).size(size).color(p.muted_foreground);
        ui.add_space(8.0);
        ui.label(quiet("From Ruca", 12.0).strong());
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(NAME).size(13.5).strong());
                    ui.label(quiet(&state, 11.5));
                });
                let about = "Tells an agent how to open a file or a diff for you, run a program in \
                             a tab beside you and use workspaces, with the ruca command.";
                ui.add(egui::Label::new(quiet(about, 12.5)).wrap());
                ui.add_space(4.0);
                if ui.button(button).clicked() {
                    self.open = true;
                    self.error = None;
                }
            });
    }

    fn start(&mut self, ctx: &egui::Context, change: Change) {
        self.error = None;
        let base = change.place.base.clone();
        self.job = Some(Job::on(ctx, &base, move || Ok(work(change))));
    }

    /// The dialog, if it is open. Gives the place that was changed, and what it has now.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        targets: &Targets,
        seen: &[Seen],
        markdown: &mut egui_commonmark::CommonMarkCache,
    ) -> Option<(Place, Seen)> {
        let mut changed = None;
        if let Some(done) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            match done {
                Ok(done) => {
                    match done.said {
                        Ok(said) => toast::info(ctx, said),
                        Err(e) => {
                            let folder = done.change.seen.folder.display();
                            self.error = Some(format!("{folder} was not changed. {e}"));
                        }
                    }
                    changed = Some((done.change.place, done.now));
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if !self.open {
            return changed;
        }
        if let Some(change) = self.asked.take() {
            match ask(ctx, &change) {
                Some(Answer::Confirm { .. }) => self.start(ctx, change),
                Some(Answer::Cancel) => {}
                None => self.asked = Some(change),
            }
            return changed;
        }
        let modal = egui::Modal::new(egui::Id::new("own-skill"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 620.0);
                ui.label(RichText::new("Ruca's skill for agents").size(16.0).strong());
                let chosen = controls::dialog_body(ui, 140.0, |ui| {
                    let about = "Choose who gets it. An agent then knows the ruca command and can \
                                 use it when you ask for something in Ruca. What it may run \
                                 without asking stays as you set it up. Ruca writes one file, and \
                                 only when you click. After an update of Ruca this page offers the \
                                 new text.";
                    ui.add(egui::Label::new(RichText::new(about).size(12.5).weak()).wrap());
                    ui.add_space(8.0);
                    let mut chosen = None;
                    for (at, ((place, agents), now)) in targets.iter().zip(seen).enumerate() {
                        // One folder is one row, with all who read it: a change there is for all.
                        if seen[..at].iter().any(|before| same(before, now)) {
                            continue;
                        }
                        let agents = match now {
                            Ok(now) => readers(targets, seen, |seen| seen.folder == now.folder),
                            Err(_) => agents.clone(),
                        };
                        let picked = row(ui, place, &agents, now, self.job.is_none());
                        chosen = picked.or(chosen);
                    }
                    ui.separator();
                    ui.label(RichText::new("What it says").size(13.5).strong());
                    let text = own_skill::text();
                    let (_, body) = crate::markdown::split_front_matter(&text);
                    ui.add(egui::Label::new(RichText::new(description()).size(12.5).weak()).wrap());
                    crate::markdown::text(ui, markdown, body);
                    chosen
                });
                if let Some(change) = chosen {
                    match (change.act, change.seen.held) {
                        (Act::Write, Held::Missing | Held::Older) => self.start(ui.ctx(), change),
                        _ => self.asked = Some(change),
                    }
                }
                if let Some(error) = &self.error {
                    controls::dialog_error(ui, error);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let end = egui::Layout::right_to_left(egui::Align::Center);
                    let close = |ui: &mut Ui| {
                        let close = controls::ghost_button(ui, self.job.is_none(), "Close");
                        if self.job.is_some() {
                            crate::motion::spinner(ui);
                        }
                        close.clicked()
                    };
                    ui.with_layout(end, close).inner
                })
                .inner
            });
        // A change that runs is waited for, so that its result is seen.
        if (modal.inner || modal.should_close()) && self.job.is_none() && self.asked.is_none() {
            self.open = false;
        }
        changed
    }
}

/// One folder: who reads it, what it has, and what can be done there.
fn row(ui: &mut Ui, place: &Place, agents: &[Provider], seen: &Seen, idle: bool) -> Option<Change> {
    let p = theme::palette(ui.ctx());
    let mut agents = agent_names(agents);
    if place.confined {
        agents.push_str(&format!(" in {}", super::workspace_name(&place.base)));
    }
    ui.add(egui::Label::new(RichText::new(&agents).size(13.5).strong()).wrap());
    let seen = match seen {
        Ok(seen) => seen,
        Err(why) => {
            ui.colored_label(p.destructive, why);
            path(ui, &place.path());
            ui.add_space(8.0);
            return None;
        }
    };
    let (said, acts): (_, &[_]) = match seen.held {
        Held::Missing => ("Not installed", &[("Install", Act::Write)]),
        Held::Current => ("Installed", &[("Remove…", Act::Remove)]),
        Held::Older => (
            "Installed by another version of Ruca",
            &[("Update", Act::Write), ("Remove…", Act::Remove)],
        ),
        Held::Changed => (
            "Changed since Ruca wrote it. Ruca leaves it as it is.",
            &[("Replace…", Act::Write), ("Remove…", Act::Remove)],
        ),
        Held::Foreign => (
            "Something else has this name. Ruca leaves it as it is.",
            &[("Replace…", Act::Write)],
        ),
        Held::Link => ("A link, which Ruca neither follows nor replaces", &[]),
    };
    ui.add(egui::Label::new(RichText::new(said).size(12.5)).wrap());
    path(ui, &seen.folder);
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        for (label, act) in acts {
            let button = ui.add_enabled(idle, egui::Button::new(*label));
            ui.ctx().accesskit_node_builder(button.id, |node| {
                node.set_label(format!("{label} {agents}"))
            });
            if button.clicked() {
                chosen = Some(Change {
                    act: *act,
                    agents: agents.clone(),
                    place: place.clone(),
                    seen: seen.clone(),
                });
            }
        }
    });
    ui.add_space(8.0);
    chosen
}

fn path(ui: &mut Ui, folder: &Path) {
    let folder = folder.display().to_string();
    ui.add(egui::Label::new(RichText::new(&folder).monospace().size(11.5).weak()).truncate())
        .on_hover_text(folder);
}

fn ask(ctx: &egui::Context, change: &Change) -> Option<Answer> {
    let Change { agents, seen, .. } = change;
    let folder = seen.folder.display();
    let (title, body, action) = match change.act {
        Act::Write => {
            let whose = match seen.held {
                Held::Changed => "Somebody changed it since Ruca wrote it.",
                _ => "Ruca did not write it.",
            };
            let lost = match seen.has_doc() {
                true => {
                    "The SKILL.md in it is lost, and Ruca's takes its place. Other files in \
                         the folder stay."
                }
                false => "It has no SKILL.md. Ruca adds one, and what is in the folder stays.",
            };
            let body = format!("{folder}\n\n{whose} {lost}");
            (format!("Replace {NAME} for {agents}?"), body, "Replace")
        }
        Act::Remove => {
            let lost = match seen.held {
                Held::Changed => ", with what was changed in it",
                _ => "",
            };
            let body = format!(
                "{folder}\n\nThe SKILL.md in it is deleted{lost}. The folder goes too if \
                 nothing else is in it."
            );
            (format!("Remove {NAME} for {agents}?"), body, "Remove")
        }
    };
    controls::confirm_always(ctx, "own-skill", &title, &body, action)
}

#[cfg(test)]
mod tests;
