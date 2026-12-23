//! Stable Agents display preferences. Folder scope follows the active window.
use super::Row;
use crate::{Desktop, icons, theme};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;

pub(super) const AGENTS: [(&str, &str); 5] = [
    ("claude", "Claude"),
    ("codex", "Codex"),
    ("gemini", "Gemini"),
    ("opencode", "OpenCode"),
    ("copilot", "Copilot"),
];

pub(super) fn agent_name(agent: &str) -> &str {
    AGENTS
        .iter()
        .find(|(id, _)| *id == agent)
        .map_or(agent, |(_, name)| name)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Group {
    Folder,
    Agent,
    #[default]
    #[serde(other)]
    Project,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct View {
    pub by_created: bool,
    pub newest: bool,
    pub hide_empty: bool,
    pub disabled: BTreeSet<String>,
    pub(super) group: Group,
}

impl View {
    pub(super) fn agents(&self) -> Vec<String> {
        AGENTS
            .iter()
            .filter(|(id, _)| !self.disabled.contains(*id))
            .map(|(id, _)| (*id).to_owned())
            .collect()
    }

    pub fn adjustments(&self) -> usize {
        usize::from(self.group != Group::Project)
            + usize::from(self.hide_empty)
            + usize::from(AGENTS.iter().any(|(id, _)| self.disabled.contains(*id)))
    }

    pub fn empty(&self) -> bool {
        AGENTS.iter().all(|(id, _)| self.disabled.contains(*id))
    }

    pub fn menu(&mut self, ui: &mut egui::Ui, everywhere: &mut bool, indexed: bool) {
        let label = |ui: &mut egui::Ui, title: &str| {
            ui.label(egui::RichText::new(title).size(11.).weak());
        };
        ui.set_min_width(212.);
        ui.vertical(|ui| {
            if indexed {
                label(ui, "Sort results");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.newest, false, "Most relevant");
                    ui.radio_value(&mut self.newest, true, "Newest");
                });
            } else {
                label(ui, "Sort sessions");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.by_created, false, "Last updated");
                    ui.radio_value(&mut self.by_created, true, "Created");
                });
            }
            ui.separator();
            label(ui, "Scope");
            ui.horizontal(|ui| {
                ui.radio_value(everywhere, false, "Current folder");
                ui.radio_value(everywhere, true, "All");
            });
            ui.separator();
            ui.horizontal(|ui| {
                label(ui, "Agents");
                if ui.small_button("Select all").clicked() {
                    self.disabled.clear();
                }
                if ui.small_button("Clear").clicked() {
                    self.disabled = AGENTS.iter().map(|(id, _)| (*id).to_owned()).collect();
                }
            });
            for (id, name) in AGENTS {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(14., 14.), egui::Sense::hover());
                    icons::paint_agent(ui.painter(), rect, id, theme::palette(ui.ctx()).foreground);
                    let mut enabled = !self.disabled.contains(id);
                    if ui.checkbox(&mut enabled, name).changed() {
                        if enabled {
                            self.disabled.remove(id);
                        } else {
                            self.disabled.insert(id.into());
                        }
                    }
                });
            }
            if !indexed {
                ui.separator();
                label(ui, "Group");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.group, Group::Project, "Project");
                    ui.radio_value(&mut self.group, Group::Folder, "Folder");
                    ui.radio_value(&mut self.group, Group::Agent, "Agent");
                });
                ui.checkbox(&mut self.hide_empty, "Hide empty sessions");
            }
            ui.separator();
            if ui.button("Reset view").clicked() {
                *self = Self::default();
            }
        });
    }

    pub fn accepts(&self, row: &Row) -> bool {
        !self.disabled.contains(&row.agent)
            && (!self.hide_empty || row.messages > 0 || row.queued > 0 || !row.preview.is_empty())
    }

    /// Sort first, then group by the first appearance of each key. A
    /// worktree can lie outside its project. Use the deepest registered root.
    pub fn groups<'a>(&self, app: &Desktop, rows: &[&'a Row]) -> Vec<Section<'a>> {
        let mut roots = HashMap::new();
        if self.group == Group::Project {
            for project in &app.projects {
                roots.insert(normalize(&project.path), project);
                let trees = if app.project.as_ref().is_some_and(|p| p.path == project.path) {
                    &app.workspaces
                } else if let Some(info) = app.listings.get(&project.path) {
                    &info.workspaces
                } else {
                    continue;
                };
                for tree in trees {
                    roots.entry(normalize(&tree.path)).or_insert(project);
                }
            }
        }
        let mut sections: Vec<Section<'a>> = Vec::new();
        let mut indexes = HashMap::new();
        for &row in rows {
            let folder = normalize(&row.place);
            let (key, label) = if self.group == Group::Agent {
                let label = agent_name(&row.agent);
                (Key::Agent(row.agent.clone()), label.to_owned())
            } else if let Some(p) = folder.ancestors().find_map(|path| roots.get(path)) {
                (Key::Project(p.path.clone()), p.name.clone())
            } else {
                let label = folder_label(&folder);
                (Key::Folder(folder), label)
            };
            let index = *indexes.entry(key.clone()).or_insert_with(|| {
                sections.push(Section {
                    key,
                    label,
                    rows: vec![],
                });
                sections.len() - 1
            });
            sections[index].rows.push(row);
        }
        sections
    }
}

pub(super) fn normalize(path: &Path) -> PathBuf {
    let normalized: String = path.to_string_lossy().nfc().collect();
    #[cfg(windows)]
    let normalized = normalized.to_lowercase();
    PathBuf::from(normalized)
}

fn folder_label(path: &Path) -> String {
    let Some(name) = path.file_name() else {
        return if path.as_os_str().is_empty() {
            "Unknown location".into()
        } else {
            path.display().to_string()
        };
    };
    if let Some(parent) = path.parent().and_then(Path::file_name) {
        format!("{}/{}", parent.to_string_lossy(), name.to_string_lossy())
    } else {
        name.to_string_lossy().into_owned()
    }
}

#[derive(Clone, Hash, Eq, PartialEq)]
pub(crate) enum Key {
    Agent(String),
    Project(PathBuf),
    Folder(PathBuf),
}

pub(crate) struct Section<'a> {
    pub key: Key,
    pub label: String,
    pub rows: Vec<&'a Row>,
}
