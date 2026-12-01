//! Orca's Activity: the agent threads of every workspace in one list, in place of the
//! projects, with what each is doing and whether it holds something unread.

use crate::Desktop;
use crate::controls;
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::tabs::Tab;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::path::PathBuf;

/// How the threads are grouped: Orca's Group by.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Group {
    #[default]
    None,
    Workspace,
    Status,
}

/// One agent's thread: where it runs, and what it is doing.
struct Thread {
    workspace: PathBuf,
    tab: usize,
    pane: ruca_sessions::Uuid,
    agent: &'static str,
    title: String,
    status: &'static str,
    unread: bool,
}

/// What a thread's row asked for.
enum Ask {
    Open(PathBuf, usize),
    Workspace(PathBuf),
    Read(ruca_sessions::Uuid, bool),
    AllRead,
}

/// Orca's word for what an agent's terminal is doing.
fn status(terminal: &crate::terminal::Terminal) -> &'static str {
    if terminal.rung {
        "Needs attention"
    } else if terminal.working && !terminal.ended {
        "Working"
    } else if terminal.unseen {
        "Done"
    } else {
        "Idle"
    }
}

impl Desktop {
    fn threads(&self) -> Vec<Thread> {
        let mut found = vec![];
        for (workspace, tabs) in &self.benches {
            for (tab, entry) in tabs.list.iter().enumerate() {
                let Tab::Terminal(split) = entry else {
                    continue;
                };
                for terminal in split.leaves() {
                    let Some(agent) = terminal.agent() else {
                        continue;
                    };
                    found.push(Thread {
                        workspace: workspace.clone(),
                        tab,
                        pane: terminal.id(),
                        agent,
                        title: terminal.label().to_owned(),
                        status: status(terminal),
                        unread: terminal.unseen || terminal.rung,
                    });
                }
            }
        }
        found.sort_by(|a, b| a.workspace.cmp(&b.workspace).then(a.tab.cmp(&b.tab)));
        found
    }

    /// How many threads hold something unread, for the bell's badge.
    pub(crate) fn unread_threads(&self) -> usize {
        self.threads().iter().filter(|t| t.unread).count()
    }

    /// The Activity list, in the sidebar's place for the projects.
    pub(crate) fn activity_list(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let mut asked = None;
        // Orca's Thread list options.
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Activity")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let options = controls::small_icon_button(ui, Icon::Sliders, "Thread list options");
                egui::Popup::menu(&options)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.label(RichText::new("Group by").size(11.0).weak());
                        let group = &mut self.activity_group;
                        ui.radio_value(group, Group::None, "None");
                        ui.radio_value(group, Group::Workspace, "Worktree");
                        ui.radio_value(group, Group::Status, "Status");
                        ui.separator();
                        ui.label(RichText::new("Filters").size(11.0).weak());
                        ui.checkbox(&mut self.activity_unread_only, "Show unread only");
                        ui.separator();
                        if ui.button("Mark all read").clicked() {
                            asked = Some(Ask::AllRead);
                            ui.close();
                        }
                    });
            });
        });
        let mut threads = self.threads();
        let any = !threads.is_empty();
        if self.activity_unread_only {
            threads.retain(|t| t.unread);
        }
        if threads.is_empty() {
            let said = if any {
                "You’re all caught up"
            } else {
                "No activity yet."
            };
            controls::empty_state(ui, said);
        }
        let group_of = |thread: &Thread| -> String {
            match self.activity_group {
                Group::None => String::new(),
                Group::Workspace => thread
                    .workspace
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                Group::Status => thread.status.to_owned(),
            }
        };
        if self.activity_group == Group::Status {
            let rank = |s: &str| {
                ["Needs attention", "Working", "Done", "Idle"]
                    .iter()
                    .position(|w| *w == s)
            };
            threads.sort_by_key(|t| rank(t.status));
        }
        let fill = controls::RowFill {
            hover: p.hover(p.sidebar),
            current: p.sidebar_accent,
        };
        egui::ScrollArea::vertical()
            .id_salt("activity-threads")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut heading = None;
                for thread in &threads {
                    let group = group_of(thread);
                    if !group.is_empty() && heading.as_ref() != Some(&group) {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&group).size(11.0).color(p.muted_foreground));
                        heading = Some(group);
                    }
                    let place = thread
                        .workspace
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    let (rect, response) =
                        controls::row(ui, 40.0, false, true, fill, &thread.title);
                    let glyph = egui::Rect::from_center_size(
                        egui::pos2(rect.left() + 14.0, rect.top() + 13.0),
                        egui::vec2(14.0, 14.0),
                    );
                    icons::paint_agent(ui.painter(), glyph, thread.agent, p.foreground);
                    if thread.unread {
                        ui.painter().circle_filled(
                            egui::pos2(rect.left() + 22.0, rect.top() + 7.0),
                            3.0,
                            p.unread,
                        );
                    }
                    controls::text(
                        ui,
                        egui::pos2(rect.left() + 28.0, rect.top() + 13.0),
                        rect.width() - 36.0,
                        &thread.title,
                        theme::sans(13.0),
                        p.foreground,
                    );
                    let ink = match thread.status {
                        "Needs attention" => p.status_warning,
                        "Working" => p.link,
                        _ => p.muted_foreground,
                    };
                    controls::text(
                        ui,
                        egui::pos2(rect.left() + 28.0, rect.top() + 29.0),
                        rect.width() - 36.0,
                        &format!("{} · {place}", thread.status),
                        theme::sans(11.5),
                        ink,
                    );
                    // Orca's hover card.
                    let response = response.on_hover_ui(|ui| {
                        ui.label(RichText::new(&thread.title).strong());
                        ui.label(
                            RichText::new(format!("{} · {}", thread.agent, thread.status))
                                .size(12.0),
                        );
                        ui.label(
                            RichText::new(thread.workspace.display().to_string())
                                .size(11.5)
                                .weak(),
                        );
                    });
                    if response.clicked() {
                        asked = Some(Ask::Open(thread.workspace.clone(), thread.tab));
                    }
                    // Orca's thread menu.
                    response.context_menu(|ui| {
                        if ui.button("Open").clicked() {
                            asked = Some(Ask::Open(thread.workspace.clone(), thread.tab));
                            ui.close();
                        }
                        let (label, read) = if thread.unread {
                            ("Mark Read", true)
                        } else {
                            ("Mark Unread", false)
                        };
                        if ui.button(label).clicked() {
                            asked = Some(Ask::Read(thread.pane, read));
                            ui.close();
                        }
                        if ui.button("Go to Workspace").clicked() {
                            asked = Some(Ask::Workspace(thread.workspace.clone()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Copy Title").clicked() {
                            crate::toast::copy(ui.ctx(), thread.title.clone(), "title");
                            ui.close();
                        }
                        if ui.button("Copy Path").clicked() {
                            crate::toast::copy(
                                ui.ctx(),
                                thread.workspace.display().to_string(),
                                "path",
                            );
                            ui.close();
                        }
                    });
                }
            });
        match asked {
            Some(Ask::Open(workspace, tab)) => {
                if let Some(tabs) = self.benches.get_mut(&workspace) {
                    tabs.focus(tab);
                }
                self.next = Some(Navigation::Workspace(workspace));
            }
            Some(Ask::Workspace(workspace)) => self.next = Some(Navigation::Workspace(workspace)),
            Some(Ask::Read(pane, read)) => {
                for terminal in self
                    .benches
                    .values_mut()
                    .flat_map(|tabs| tabs.terminals_mut())
                    .flat_map(|split| split.leaves_mut())
                {
                    if terminal.id() == pane {
                        terminal.unseen = !read;
                        if read {
                            terminal.rung = false;
                        }
                    }
                }
            }
            Some(Ask::AllRead) => {
                for terminal in self
                    .benches
                    .values_mut()
                    .flat_map(|tabs| tabs.terminals_mut())
                    .flat_map(|split| split.leaves_mut())
                {
                    terminal.unseen = false;
                    terminal.rung = false;
                }
            }
            None => {}
        }
    }
}
