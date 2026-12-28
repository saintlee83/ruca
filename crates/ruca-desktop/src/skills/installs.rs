//! Manage installs: in which agents' skills folders the chosen skills are, and adding them to
//! another. Nothing is ever replaced or removed there; Reveal opens the folder for that.
use super::{Skill, agent_names};
use crate::{controls, job::Job, theme, toast};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::chat::Provider;
use ruca_workspace::skill_copy::{self, Held, Place};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

#[derive(Clone)]
struct Target {
    label: String,
    place: Place,
}

#[derive(Clone)]
struct Copy {
    source: PathBuf,
    place: Place,
    dest: PathBuf,
}

/// The state of the folders after a job, by target and then by skill.
struct Report {
    targets: Vec<Result<Vec<(PathBuf, Held)>, String>>,
    /// Why a skill cannot be copied.
    unreadable: Vec<Option<String>>,
    copied: usize,
    errors: Vec<String>,
}

pub(super) struct Installs {
    /// Each skill's name and folder.
    skills: Vec<(String, PathBuf)>,
    about: String,
    /// What was left out of the batch, if anything.
    note: Option<String>,
    targets: Vec<Target>,
    report: Option<Report>,
    job: Option<Job<Report>>,
    copying: bool,
    /// The copies that wait for a yes, and the target's label.
    asked: Option<(String, Vec<Copy>)>,
}

pub(super) enum Outcome {
    Open,
    /// Skills were added, so the page's list is out of date.
    Added,
    Close,
}

fn folder_name(folder: &Path) -> &OsStr {
    folder.file_name().unwrap_or_default()
}

/// Makes the copies, then looks at every target.
fn work(skills: &[(String, PathBuf)], targets: &[Target], copies: &[Copy]) -> Report {
    let mut errors = vec![];
    let mut copied = 0;
    for copy in copies {
        match skill_copy::copy(&copy.source, &copy.place, &copy.dest) {
            Ok(added) => copied += usize::from(added),
            Err(e) => errors.push(format!(
                "{} was not added. {e}",
                folder_name(&copy.source).to_string_lossy()
            )),
        }
    }
    let read: Vec<_> = skills
        .iter()
        .map(|(_, dir)| skill_copy::read(dir))
        .collect();
    let seen = |target: &Target| -> std::io::Result<Vec<(PathBuf, Held)>> {
        skills
            .iter()
            .zip(&read)
            .map(|((_, source), contents)| {
                let dest = target.place.destination(folder_name(source))?;
                let held = skill_copy::held(source, contents.as_ref().ok(), &dest)?;
                Ok((dest, held))
            })
            .collect()
    };
    Report {
        targets: targets
            .iter()
            .map(|target| seen(target).map_err(|e| e.to_string()))
            .collect(),
        unreadable: read
            .iter()
            .map(|r| r.as_ref().err().map(ToString::to_string))
            .collect(),
        copied,
        errors,
    }
}

impl Installs {
    pub fn new(
        ctx: &egui::Context,
        chosen: &[&Skill],
        targets: &[(Place, Vec<Provider>)],
        workspace: Option<&Path>,
    ) -> Self {
        let mut skills: Vec<(String, PathBuf)> = vec![];
        let mut left = vec![];
        for skill in chosen {
            let Some(folder) = skill.file.parent() else {
                continue;
            };
            // One place holds one folder of a name.
            if skills
                .iter()
                .any(|(_, known)| folder_name(known) == folder_name(folder))
            {
                left.push(folder.display().to_string());
            } else {
                skills.push((skill.name.clone(), folder.to_owned()));
            }
        }
        let note = (!left.is_empty()).then(|| {
            format!(
                "Left out, because another selected skill has the same folder name: {}",
                left.join(", ")
            )
        });
        let mut about = match &skills[..] {
            [(name, _)] => format!("Where {name} is installed."),
            skills => format!("Where these {} skills are installed.", skills.len()),
        };
        // It can be in a folder that no copy goes to.
        if let [skill] = chosen
            && let Some(folder) = skill.file.parent().and_then(Path::parent)
            && !targets.iter().any(|(place, _)| place.path() == folder)
        {
            let agents = agent_names(&skill.agents);
            let folder = folder.display();
            about.push_str(&format!(" This one is in {folder}, read by {agents}."));
        }
        let name = workspace.map_or_else(String::new, super::workspace_name);
        let targets = targets
            .iter()
            .map(|(place, readers)| {
                let scope = if place.confined { &name } else { "Global" };
                Target {
                    label: format!("{scope} · {}", agent_names(readers)),
                    place: place.clone(),
                }
            })
            .collect();
        let mut installs = Self {
            skills,
            about,
            note,
            targets,
            report: None,
            job: None,
            copying: false,
            asked: None,
        };
        installs.start(ctx, vec![]);
        installs
    }

    fn start(&mut self, ctx: &egui::Context, copies: Vec<Copy>) {
        self.copying = !copies.is_empty();
        let (skills, targets) = (self.skills.clone(), self.targets.clone());
        self.job = Some(Job::start(ctx, move || {
            Ok(work(&skills, &targets, &copies))
        }));
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let mut outcome = Outcome::Open;
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.copying = false;
            let report = result.unwrap_or_else(|e| Report {
                targets: vec![],
                unreadable: vec![],
                copied: 0,
                errors: vec![format!("{e} Close this and open it again.")],
            });
            if report.copied > 0 {
                let what = match report.copied {
                    1 => "Skill added".to_owned(),
                    n => format!("{n} skills added"),
                };
                toast::info(ctx, what);
                outcome = Outcome::Added;
            }
            self.report = Some(report);
        }
        let modal = egui::Modal::new(egui::Id::new("skill-installs"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 620.0);
                match self.asked.take() {
                    Some(asked) => self.ask(ui, asked),
                    None => self.places(ui),
                }
            });
        // A copy that runs is waited for, so that its result is seen.
        if (modal.inner || modal.should_close()) && !self.copying {
            return Outcome::Close;
        }
        outcome
    }

    /// The exact destinations, before anything is written. Never closes the dialog.
    fn ask(&mut self, ui: &mut Ui, (label, copies): (String, Vec<Copy>)) -> bool {
        ui.label(
            RichText::new(format!("Add to {label}?"))
                .size(16.0)
                .strong(),
        );
        let weak = |text: String| RichText::new(text).size(12.5).weak();
        ui.label(weak(
            "The whole skill folder is copied. Nothing that exists is replaced.".to_owned(),
        ));
        ui.add_space(6.0);
        let tall = (ui.ctx().screen_rect().height() - 190.0).clamp(80.0, 320.0);
        egui::ScrollArea::vertical()
            .max_height(tall)
            .min_scrolled_height(tall)
            .show(ui, |ui| {
                for copy in &copies {
                    ui.label(weak(format!("From {}", copy.source.display())));
                    ui.label(
                        RichText::new(copy.dest.display().to_string())
                            .monospace()
                            .size(12.0),
                    );
                    ui.add_space(6.0);
                }
            });
        let (mut copy, mut back) = (false, false);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                copy = controls::primary_button(ui, true, "Copy here").clicked();
                back = controls::ghost_button(ui, true, "Back").clicked();
            });
        });
        if copy {
            self.start(ui.ctx(), copies);
        } else if !back {
            self.asked = Some((label, copies));
        }
        false
    }

    fn places(&mut self, ui: &mut Ui) -> bool {
        let p = theme::palette(ui.ctx());
        let single = self.skills.len() == 1;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Manage installs").size(16.0).strong());
            if self.job.is_some() {
                crate::motion::spinner(ui);
                ui.weak(if self.copying {
                    "Copying…"
                } else {
                    "Looking…"
                });
            }
        });
        ui.label(RichText::new(&self.about).size(12.5).weak());
        if let Some(note) = &self.note {
            ui.label(RichText::new(note).size(12.5).weak());
        }
        if let Some(report) = &self.report {
            for error in &report.errors {
                ui.colored_label(p.destructive, error);
            }
            for ((name, _), reason) in self.skills.iter().zip(&report.unreadable) {
                if let Some(reason) = reason {
                    ui.colored_label(p.destructive, format!("{name} can't be copied. {reason}"));
                }
            }
        }
        ui.add_space(6.0);
        let mut asked = None;
        let tall = (ui.ctx().screen_rect().height() - 240.0).clamp(60.0, 470.0);
        let results = self.report.as_ref().map_or(&[][..], |r| &r.targets[..]);
        let unreadable = self.report.as_ref().map_or(&[][..], |r| &r.unreadable[..]);
        egui::ScrollArea::vertical()
            .max_height(tall)
            // The dialog opens small and must grow once the folders are read.
            .min_scrolled_height(tall)
            .show(ui, |ui| {
                for (target, seen) in self.targets.iter().zip(results) {
                    let copies: Vec<Copy> = seen
                        .iter()
                        .flatten()
                        .zip(&self.skills)
                        .zip(unreadable)
                        .filter(|(((_, held), _), unreadable)| {
                            *held == Held::Missing && unreadable.is_none()
                        })
                        .map(|(((dest, _), (_, source)), _)| Copy {
                            source: source.clone(),
                            place: target.place.clone(),
                            dest: dest.clone(),
                        })
                        .collect();
                    ui.horizontal(|ui| {
                        // Several agents read some folders: the button keeps its room.
                        let tall = ui.spacing().interact_size.y;
                        let room = egui::vec2(ui.available_width() - 84.0, tall);
                        let label = RichText::new(&target.label).size(13.5).strong();
                        ui.allocate_ui(room, |ui| ui.add(egui::Label::new(label).wrap()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if copies.is_empty() {
                                return;
                            }
                            let label = if single {
                                "Add…".to_owned()
                            } else {
                                format!("Add {}…", copies.len())
                            };
                            let add = ui.add_enabled(self.job.is_none(), egui::Button::new(label));
                            ui.ctx().accesskit_node_builder(add.id, |node| {
                                node.set_label(format!("Add to {}", target.label))
                            });
                            if add.clicked() {
                                asked = Some((target.label.clone(), copies));
                            }
                        });
                    });
                    match seen {
                        Err(error) => {
                            ui.colored_label(p.destructive, error);
                        }
                        Ok(seen) => {
                            for ((dest, held), (name, _)) in seen.iter().zip(&self.skills) {
                                state(ui, dest, *held, (!single).then_some(name));
                            }
                        }
                    }
                    ui.add_space(8.0);
                }
            });
        if asked.is_some() {
            self.asked = asked;
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                controls::ghost_button(ui, !self.copying, "Close").clicked()
            })
            .inner
        })
        .inner
    }
}

/// One skill in one place: its path, whether it is there, and Reveal when something is.
fn state(ui: &mut Ui, dest: &Path, held: Held, name: Option<&String>) {
    let p = theme::palette(ui.ctx());
    let said = match held {
        Held::Missing => "Not installed",
        Held::Same => "Installed",
        Held::Other => "Other content",
    };
    ui.horizontal(|ui| {
        let said = name.map_or_else(|| said.to_owned(), |name| format!("{name}: {said}"));
        let color = if held == Held::Missing {
            p.muted_foreground
        } else {
            p.foreground
        };
        let label = ui.label(RichText::new(said).size(12.5).color(color));
        if held == Held::Other {
            label.on_hover_text(
                "A folder of this name with other content is here. Ruca never replaces it: \
                 reveal it, and move or rename it yourself to add this skill.",
            );
        }
        if held != Held::Missing && ui.small_button("Reveal").clicked() {
            crate::open_with_default_app(ui.ctx(), dest);
        }
        ui.add(
            egui::Label::new(
                RichText::new(dest.display().to_string())
                    .monospace()
                    .size(11.5)
                    .weak(),
            )
            .truncate(),
        );
    });
}
