use super::*;
use crate::diff::Stack;
use ruca_workspace::{Workspace, comparison::whole};

impl Graph {
    fn references(&self, ui: &mut Ui, id: &str, workspaces: &[Workspace]) -> Option<Request> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            for reference in self.page.refs.iter().filter(|reference| reference.id == id) {
                let name = &reference.name;
                let branch = name.strip_prefix("refs/heads/");
                let (kind, short) = if let Some(local) = branch {
                    ("Branch", local)
                } else if let Some(tag) = name.strip_prefix("refs/tags/") {
                    ("Tag", tag)
                } else {
                    ("Remote", name.strip_prefix("refs/remotes/").unwrap_or(name))
                };
                let button = ui
                    .add(egui::Button::new(format!("{kind} {short}")).truncate())
                    .on_hover_text(name);
                egui::Popup::menu(&button).show(|ui| {
                    let label = if kind == "Tag" {
                        "Copy tag name"
                    } else {
                        "Copy branch name"
                    };
                    if ui.button(label).clicked() {
                        crate::toast::copy(ui.ctx(), short, "reference name");
                        ui.close();
                    }
                    if ui.button("Filter by this ref").clicked() {
                        action = Some(Request::Filter(name.clone()));
                        ui.close();
                    }
                    let elsewhere = branch.and_then(|branch| {
                        let on = |w: &&Workspace| w.branch.as_deref() == Some(branch);
                        workspaces.iter().filter(|w| w.path != self.path).find(on)
                    });
                    if let Some(worktree) = elsewhere {
                        if ui.button("Switch to workspace").clicked() {
                            action = Some(Request::Open(Open::Workspace(worktree.path.clone())));
                            ui.close();
                        }
                    } else if self.offers_checkout(name)
                        && ui
                            .add_enabled(self.mutation.is_none(), egui::Button::new("Check out"))
                            .clicked()
                    {
                        let switch = GraphAction::Switch(name.clone(), id.to_owned());
                        action = Some(Request::Mutation(switch, String::new()));
                        ui.close();
                    }
                });
            }
        });
        action
    }

    /// Whether a ref is a branch that can be checked out: not the one that is, and of a remote
    /// one that has no local branch yet.
    fn offers_checkout(&self, name: &str) -> bool {
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            return self.page.head.branch.as_deref() != Some(branch);
        }
        let remote = name.strip_prefix("refs/remotes/");
        remote
            .and_then(|name| name.split_once('/'))
            .is_some_and(|(_, name)| {
                let local = format!("refs/heads/{name}");
                !self.page.refs.iter().any(|other| other.name == local)
            })
    }

    pub(super) fn details(
        &self,
        ui: &mut Ui,
        workspaces: &[ruca_workspace::Workspace],
    ) -> Option<Request> {
        let id = self.selected.as_ref()?;
        let details = match &self.details {
            None => {
                crate::motion::spinner(ui);
                return None;
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                if ui.button("Retry commit").clicked() {
                    return Some(Request::Retry(id.clone()));
                }
                return None;
            }
            Some(Ok(item)) => item,
        };
        let p = theme::palette(ui.ctx());
        let mut request = None;
        egui::ScrollArea::vertical()
            .id_salt(("commit-info", &self.path, id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 7.0;
                ui.add(
                    egui::Label::new(egui::RichText::new(&details.subject).strong().size(15.0))
                        .wrap(),
                );
                ui.horizontal_wrapped(|ui| {
                    if controls::ghost_button(ui, true, "Open diff").clicked() {
                        request = Some(Request::Open(Open::Commit(id.clone())));
                    }
                    if controls::small_icon_button(ui, Icon::Copy, "Copy summary").clicked() {
                        crate::toast::copy(ui.ctx(), details.subject.clone(), "commit summary");
                    }
                    let more = controls::small_icon_button(ui, Icon::Ellipsis, "Commit actions");
                    egui::Popup::menu(&more).show(|ui| {
                        request = rows::menu(
                            ui,
                            &self.path,
                            id,
                            &details.subject,
                            details.parents.len() > 1,
                            self.mutation.is_some(),
                        );
                    });
                });
                let body = details
                    .message
                    .strip_prefix(&details.subject)
                    .unwrap_or(&details.message)
                    .trim();
                if !body.is_empty() {
                    ui.add(egui::Label::new(body).wrap().selectable(true));
                }
                if details.message_truncated {
                    ui.weak("The commit message exceeds the 256 KiB display limit.");
                } else if ui.small_button("Copy commit message").clicked() {
                    crate::toast::copy(ui.ctx(), details.message.clone(), "commit message");
                }
                let by = if details.email.is_empty() {
                    details.author.clone()
                } else {
                    format!("{} <{}>", details.author, details.email)
                };
                ui.add(egui::Label::new(by).wrap());
                ui.weak(details.date.replace('T', " "));
                if !details.refs.is_empty() {
                    ui.colored_label(p.git_added, &details.refs);
                    request = self.references(ui, id, workspaces).or(request.take());
                }
                ui.horizontal(|ui| {
                    if controls::small_icon_button(ui, Icon::Copy, "Copy commit hash").clicked() {
                        crate::toast::copy(ui.ctx(), id.clone(), "commit hash");
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(id).font(theme::mono(11.0)))
                            .wrap()
                            .selectable(true),
                    );
                });
                if !details.parents.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak("Parents");
                        for parent in &details.parents {
                            if ui
                                .small_button(&parent[..7])
                                .on_hover_text(parent)
                                .clicked()
                            {
                                request = Some(Request::Parent(parent.clone()));
                            }
                        }
                    });
                    if details.parents.len() > 1 {
                        ui.weak("Changes are compared with the first parent.");
                    }
                }
                ui.separator();
                ui.label(egui::RichText::new("Files").strong());
                if details.files.is_empty() && !details.files_truncated {
                    ui.weak("No files changed.");
                }
                for entry in &details.files {
                    let name = entry.old_path.as_ref().map_or_else(
                        || entry.path.clone(),
                        |old| format!("{old} → {}", entry.path),
                    );
                    let button = egui::Button::image_and_text(
                        crate::icons::widget(
                            crate::file_icons::for_path(&entry.path),
                            14.0,
                            p.muted_foreground,
                        ),
                        name.as_str(),
                    )
                    .right_text(entry.status.to_string())
                    .frame(false)
                    .truncate();
                    let hit = ui
                        .add_sized([ui.available_width(), 24.0], button)
                        .on_hover_text(&name);
                    if hit.clicked() {
                        let mode = if hit.double_clicked() {
                            file::Mode::Permanent
                        } else {
                            file::Mode::Preview
                        };
                        request = Some(Request::Open(Open::File(file::Request {
                            target: file::Target {
                                path: entry.path.clone(),
                                old_path: entry.old_path.clone(),
                                source: file::Source::Commit(id.clone()),
                            },
                            mode,
                        })));
                    }
                }
                if details.files_truncated {
                    ui.weak("Only the available part of the file list is shown.");
                }
            });
        request
    }
}

/// An immutable commit tab is separate from the worktree's Changes tab.
/// Only the object ID is restored across a restart.
pub(crate) struct CommitDiff {
    pub id: String,
    read: Option<Job<whole::List>>,
    view: Option<io::Result<Stack>>,
}

impl CommitDiff {
    pub fn new(id: String) -> Box<Self> {
        Box::new(Self {
            id,
            read: None,
            view: None,
        })
    }

    pub fn show(&mut self, ui: &mut Ui, path: &Path, split: &mut bool, active: bool) {
        let mut reload = false;
        if let Some(result) = self.read.as_ref().and_then(Job::poll) {
            self.read = None;
            let old = self.view.take().and_then(Result::ok);
            self.view = Some(result.map(|list| {
                let mut stack = Stack::new(path, list);
                if let Some(old) = old {
                    stack.follow(old);
                }
                stack
            }));
        }
        ui.push_id((path, &self.id), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Commit changes");
                ui.monospace(self.id.get(..10).unwrap_or(&self.id))
                    .on_hover_text(&self.id);
                if controls::small_icon_button(ui, Icon::Copy, "Copy commit hash").clicked() {
                    crate::toast::copy(ui.ctx(), self.id.clone(), "commit hash");
                }
                ui.checkbox(split, "Side by side");
                reload =
                    controls::small_icon_button(ui, Icon::Refresh, "Refresh commit diff").clicked();
            });
            match &mut self.view {
                None => {
                    crate::motion::spinner(ui);
                }
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                    reload |= ui.button("Retry").clicked();
                }
                Some(Ok(stack)) if stack.is_empty() => {
                    controls::empty_state(ui, "No files changed.");
                }
                Some(Ok(stack)) => {
                    stack.split = *split;
                    stack.show(ui, active);
                }
            }
        });
        if (self.view.is_none() || reload) && self.read.is_none() {
            let (disk, path, id) = (path, path.to_owned(), self.id.clone());
            self.read = Some(Job::on(ui.ctx(), disk, move || whole::commit(&path, &id)));
        }
    }
}
