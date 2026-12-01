//! Orca's Skills page: the agent skills found on this computer and in the open workspace,
//! each a folder with a SKILL.md.

use crate::Desktop;
use crate::controls;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where agents keep skills, under the home folder and under a workspace, and whose they are.
const ROOTS: [(&str, &str); 3] = [
    (".claude/skills", "claude"),
    (".codex/skills", "codex"),
    (".agents/skills", "agents"),
];

/// One skill: its name and description as its SKILL.md gives them, the agent it is for,
/// whether it is global rather than the workspace's, and its SKILL.md.
pub(crate) struct Skill {
    pub name: String,
    pub description: Option<String>,
    pub agent: &'static str,
    pub global: bool,
    pub file: PathBuf,
}

/// The name and description of a SKILL.md's front matter.
fn front(text: &str) -> (Option<String>, Option<String>) {
    let (Some(front), _) = crate::markdown::split_front_matter(text) else {
        return (None, None);
    };
    let field = |key: &str| {
        front.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix(':')?.trim();
            let value = value.trim_matches(|c| c == '"' || c == '\'');
            (!value.is_empty()).then(|| value.to_owned())
        })
    };
    (field("name"), field("description"))
}

/// The skills under the home folder and the workspace, sorted by name.
pub(crate) fn discover(home: Option<&Path>, workspace: Option<&Path>) -> Vec<Skill> {
    let mut found = vec![];
    for (base, global) in [(home, true), (workspace, false)] {
        let Some(base) = base else { continue };
        for (root, agent) in ROOTS {
            let Ok(entries) = std::fs::read_dir(base.join(root)) else {
                continue;
            };
            for entry in entries.flatten() {
                let file = entry.path().join("SKILL.md");
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let (name, description) = front(&text);
                let name = name.unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
                found.push(Skill {
                    name,
                    description,
                    agent,
                    global,
                    file,
                });
            }
        }
    }
    found.sort_by(|a, b| (a.name.to_lowercase(), a.agent).cmp(&(b.name.to_lowercase(), b.agent)));
    found
}

/// The page's state: the skills as last scanned, and for which workspace.
pub(crate) struct Skills {
    /// The home folder skills are looked for under.
    pub home: Option<PathBuf>,
    listed: Option<(Instant, Option<PathBuf>, Vec<Skill>)>,
    search: String,
    agent: Option<&'static str>,
    /// The skill whose details are open, by its SKILL.md.
    open: Option<PathBuf>,
    markdown: egui_commonmark::CommonMarkCache,
}

impl Default for Skills {
    fn default() -> Self {
        Self {
            home: std::env::var_os("HOME").map(PathBuf::from),
            listed: None,
            search: String::new(),
            agent: None,
            open: None,
            markdown: Default::default(),
        }
    }
}

/// An agent's name as the page shows it.
fn agent_name(agent: &str) -> &'static str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        _ => "All agents",
    }
}

impl Desktop {
    pub(crate) fn skills_page(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let workspace = self.workspace.clone();
        let page = &mut self.skills;
        let mut refresh = false;
        controls::toolbar(ui, p.card, |ui| {
            ui.label(RichText::new("Skills").size(14.0).color(p.foreground));
            let count = page.listed.as_ref().map_or(0, |(.., s)| s.len());
            ui.label(
                RichText::new(format!("{count} skills"))
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                refresh = controls::small_icon_button(ui, crate::icons::Icon::Refresh, "Refresh")
                    .clicked();
            });
        });
        let stale = page.listed.as_ref().is_none_or(|(at, place, _)| {
            at.elapsed() >= Duration::from_secs(10) || *place != workspace
        });
        if refresh || stale {
            let found = discover(page.home.as_deref(), workspace.as_deref());
            page.listed = Some((Instant::now(), workspace.clone(), found));
        }
        let skills = page.listed.as_ref().map_or(&[][..], |(.., s)| &s[..]);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(24, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut page.search)
                            .hint_text("Search skills")
                            .desired_width(240.0),
                    );
                    // Orca's agent filter.
                    for (agent, label) in [
                        (None, "All"),
                        (Some("claude"), "Claude"),
                        (Some("codex"), "Codex"),
                        (Some("agents"), "All agents"),
                    ] {
                        if ui.selectable_label(page.agent == agent, label).clicked() {
                            page.agent = agent;
                        }
                    }
                });
            });
        let wanted = page.search.trim().to_lowercase();
        let shown: Vec<&Skill> = skills
            .iter()
            .filter(|s| page.agent.is_none_or(|a| a == s.agent))
            .filter(|s| {
                wanted.is_empty()
                    || s.name.to_lowercase().contains(&wanted)
                    || s.description
                        .as_deref()
                        .is_some_and(|d| d.to_lowercase().contains(&wanted))
            })
            .collect();
        let mut opened = None;
        egui::ScrollArea::vertical()
            .id_salt("skills")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(24, 4))
                    .show(ui, |ui| {
                        if shown.is_empty() {
                            controls::empty_state(ui, "No skills found");
                            // Where they were looked for.
                            ui.label(
                                RichText::new("Skill folders")
                                    .size(12.0)
                                    .color(p.muted_foreground),
                            );
                            for (base, _) in
                                [(page.home.as_deref(), true), (workspace.as_deref(), false)]
                            {
                                let Some(base) = base else { continue };
                                for (root, _) in ROOTS {
                                    ui.label(
                                        RichText::new(base.join(root).display().to_string())
                                            .monospace()
                                            .size(11.5)
                                            .weak(),
                                    );
                                }
                            }
                            return;
                        }
                        for global in [true, false] {
                            let group: Vec<&&Skill> =
                                shown.iter().filter(|s| s.global == global).collect();
                            if group.is_empty() {
                                continue;
                            }
                            let heading = if global {
                                "Global skills".to_owned()
                            } else {
                                workspace
                                    .as_deref()
                                    .and_then(|w| w.file_name())
                                    .map_or_else(
                                        || "Workspace".to_owned(),
                                        |n| n.to_string_lossy().into_owned(),
                                    )
                            };
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(heading)
                                    .size(12.0)
                                    .strong()
                                    .color(p.muted_foreground),
                            );
                            for skill in group {
                                let row = egui::Frame::new()
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&skill.name).size(13.5).strong(),
                                            );
                                            ui.label(
                                                RichText::new(agent_name(skill.agent))
                                                    .size(11.5)
                                                    .color(p.muted_foreground),
                                            );
                                        });
                                        let about = skill
                                            .description
                                            .as_deref()
                                            .unwrap_or("No description found.");
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(about)
                                                    .size(12.5)
                                                    .color(p.muted_foreground),
                                            )
                                            .truncate(),
                                        );
                                    })
                                    .response
                                    .interact(egui::Sense::click());
                                if row.hovered() {
                                    ui.painter().rect_filled(row.rect, 6, p.wash(0.04));
                                }
                                if row.on_hover_text("Inspect skill").clicked() {
                                    opened = Some(skill.file.clone());
                                }
                            }
                        }
                    });
            });
        if opened.is_some() {
            page.open = opened;
        }
        // Orca's details: About this skill, with its SKILL.md.
        let Some(file) = page.open.clone() else {
            return;
        };
        let Some(skill) = skills.iter().find(|s| s.file == file) else {
            page.open = None;
            return;
        };
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let (_, body) = crate::markdown::split_front_matter(&text);
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("skill-details")).show(ui.ctx(), |ui| {
            ui.set_width(620.0);
            ui.label(
                RichText::new("About this skill")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.label(RichText::new(&skill.name).size(17.0).strong());
            ui.label(
                RichText::new(file.display().to_string())
                    .monospace()
                    .size(11.5)
                    .weak(),
            );
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .show(ui, |ui| {
                    egui_commonmark::CommonMarkViewer::new().show(ui, &mut page.markdown, body);
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Copy path").clicked() {
                    crate::toast::copy(ui.ctx(), file.display().to_string(), "path");
                }
                if ui.button("Reveal file").clicked()
                    && let Some(folder) = file.parent()
                {
                    crate::open_with_default_app(folder);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button("Close").clicked();
                });
            });
        });
        if close || modal.should_close() {
            page.open = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_are_found_in_the_agents_folders_with_their_front_matter() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let workspace = tempfile::tempdir()?;
        let skill = |base: &Path, root: &str, folder: &str, text: &str| -> std::io::Result<()> {
            let dir = base.join(root).join(folder);
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("SKILL.md"), text)
        };
        skill(
            home.path(),
            ".claude/skills",
            "pdf",
            "---\nname: pdf\ndescription: \"Read PDFs\"\n---\n# PDF\n",
        )?;
        skill(home.path(), ".codex/skills", "plain", "# No front matter\n")?;
        skill(
            workspace.path(),
            ".agents/skills",
            "deploy",
            "---\nname: Deploy\n---\nbody\n",
        )?;
        // A folder without a SKILL.md is not a skill.
        std::fs::create_dir_all(home.path().join(".claude/skills/empty"))?;
        let found = discover(Some(home.path()), Some(workspace.path()));
        let seen: Vec<_> = found
            .iter()
            .map(|s| (s.name.as_str(), s.description.as_deref(), s.agent, s.global))
            .collect();
        assert_eq!(
            seen,
            [
                ("Deploy", None, "agents", false),
                ("pdf", Some("Read PDFs"), "claude", true),
                ("plain", None, "codex", true),
            ]
        );
        Ok(())
    }
}
