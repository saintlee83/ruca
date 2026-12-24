//! Orca's Skills page: the agent skills found on this computer and in the open workspace,
//! each a folder with a SKILL.md.
mod codex_plugins;
mod installs;
mod plugin_sources;

use crate::Desktop;
use crate::controls;
use crate::icons::Icon;
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::collections::BTreeSet;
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
    /// The Claude or Codex plugin that brings it, when it is not in a skills folder.
    plugin: Option<String>,
    /// When its SKILL.md last changed, in milliseconds since the epoch.
    updated: Option<u64>,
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
            collect(&base.join(root), agent, global, None, &mut found);
        }
    }
    sort(&mut found);
    found
}

fn sort(found: &mut [Skill]) {
    found.sort_by(|a, b| (a.name.to_lowercase(), a.agent).cmp(&(b.name.to_lowercase(), b.agent)));
}

/// The skill that `folder` is.
fn read(folder: &Path, agent: &'static str, global: bool, plugin: Option<&str>) -> Option<Skill> {
    let file = folder.join("SKILL.md");
    let text = std::fs::read_to_string(&file).ok()?;
    let (name, description) = front(&text);
    let updated = file
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as u64);
    Some(Skill {
        name: name.unwrap_or_else(|| workspace_name(folder)),
        description,
        agent,
        global,
        file,
        plugin: plugin.map(str::to_owned),
        updated,
    })
}

/// Adds the skills in `folder`.
fn collect(
    folder: &Path,
    agent: &'static str,
    global: bool,
    plugin: Option<&str>,
    found: &mut Vec<Skill>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        found.extend(read(&entry.path(), agent, global, plugin));
    }
}

/// What the page lists: the skills of the folders, and those of the enabled plugins.
fn listing(home: Option<&Path>, workspace: Option<&Path>) -> Vec<Skill> {
    let mut found = discover(home, workspace);
    let claude = home.map_or_else(Vec::new, |home| plugin_sources::folders(home, workspace));
    let codex = home.map_or_else(Vec::new, |home| {
        let codex = crate::terminal::home_folder(Some("CODEX_HOME"), ".codex");
        codex_plugins::folders(&codex.unwrap_or_else(|| home.join(".codex")), workspace)
    });
    let claude = claude.into_iter().map(|found| ("claude", found));
    let codex = codex.into_iter().map(|found| ("codex", found));
    for (agent, (plugin, folder)) in claude.chain(codex) {
        let mut brought = vec![];
        // A Claude plugin can name a folder of skills or that of a single one. For Codex each
        // folder is a skill already.
        match read(&folder, agent, true, Some(&plugin)) {
            Some(skill) => brought.push(skill),
            None if agent == "claude" => {
                collect(&folder, agent, true, Some(&plugin), &mut brought);
            }
            None => {}
        }
        brought.retain(|skill| !found.iter().any(|known| known.file == skill.file));
        found.append(&mut brought);
    }
    sort(&mut found);
    found
}

/// The page's state: the skills as last scanned, and for which workspace.
pub(crate) struct Skills {
    /// The home folder skills are looked for under.
    pub home: Option<PathBuf>,
    listed: Option<(Instant, Option<PathBuf>, Vec<Skill>)>,
    /// The scan that runs, and for which workspace.
    scan: Option<(Option<PathBuf>, Job<Vec<Skill>>)>,
    search: String,
    agent: Option<&'static str>,
    /// The skill whose details are open, by its SKILL.md.
    open: Option<PathBuf>,
    /// The skills selected, by their SKILL.md, while in selection mode.
    picked: Option<BTreeSet<PathBuf>>,
    installs: Option<installs::Installs>,
    markdown: egui_commonmark::CommonMarkCache,
}

impl Default for Skills {
    fn default() -> Self {
        Self {
            // A test names its own home folder: the user's is not its business.
            home: (!cfg!(test))
                .then(|| std::env::var_os("HOME").map(PathBuf::from))
                .flatten(),
            listed: None,
            scan: None,
            search: String::new(),
            agent: None,
            open: None,
            picked: None,
            installs: None,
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

fn workspace_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "Workspace".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// What a row's menu or the details dialog asks for.
enum Action {
    Open,
    Manage,
}

/// The actions of a row, as Orca's menu has them.
fn actions(ui: &mut Ui, skill: &Skill) -> Option<Action> {
    let mut action = None;
    if controls::menu_item(ui, Icon::named("Eye"), "View details").clicked() {
        action = Some(Action::Open);
    }
    if controls::menu_item(ui, Icon::Skills, "Manage installs").clicked() {
        action = Some(Action::Manage);
    }
    if controls::menu_item(ui, Icon::Folder, "Reveal file").clicked()
        && let Some(folder) = skill.file.parent()
    {
        crate::open_with_default_app(folder);
    }
    if controls::menu_item(ui, Icon::Copy, "Copy path").clicked() {
        crate::toast::copy(ui.ctx(), skill.file.display().to_string(), "path");
    }
    action
}

impl Skills {
    /// Whether Escape closes something on the page before it leaves the page.
    pub(crate) fn owns_escape(&self) -> bool {
        self.open.is_some() || self.picked.is_some() || self.installs.is_some()
    }

    /// Takes a finished scan, and starts one when the list is stale.
    fn refresh(&mut self, ctx: &egui::Context, workspace: Option<&Path>, now: bool) {
        if let Some((place, job)) = &self.scan
            && let Some(found) = job.poll()
        {
            // One for a workspace left meanwhile is not shown.
            if place.as_deref() == workspace {
                self.listed = Some((Instant::now(), place.clone(), found.unwrap_or_default()));
            }
            self.scan = None;
        }
        if self
            .listed
            .as_ref()
            .is_some_and(|(_, place, _)| place.as_deref() != workspace)
        {
            self.listed = None;
        }
        let stale = self
            .listed
            .as_ref()
            .is_none_or(|(at, ..)| at.elapsed() >= Duration::from_secs(10));
        let running = self
            .scan
            .as_ref()
            .is_some_and(|(place, _)| place.as_deref() == workspace);
        // One asked for while another runs may miss what just changed, so it replaces that one.
        if now || (stale && !running) {
            let (home, place) = (self.home.clone(), workspace.map(Path::to_owned));
            let scanned = place.clone();
            let job = Job::start(ctx, move || {
                Ok(listing(home.as_deref(), scanned.as_deref()))
            });
            self.scan = Some((place, job));
        }
    }
}

impl Desktop {
    pub(crate) fn skills_page(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let workspace = self.workspace.clone();
        let page = &mut self.skills;
        page.refresh(ui.ctx(), workspace.as_deref(), false);
        let mut refresh = false;
        let skills = page.listed.as_ref().map_or(&[][..], |(.., s)| &s[..]);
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
        // Only a skill that is listed stays selected.
        if let Some(picked) = &mut page.picked {
            picked.retain(|file| shown.iter().any(|s| s.file == *file));
        }
        let mut chosen: Option<(Action, Vec<&Skill>)> = None;
        controls::toolbar(ui, p.card, |ui| {
            let Some(picked) = &mut page.picked else {
                ui.label(RichText::new("Skills").size(14.0).color(p.foreground));
                ui.label(
                    RichText::new(format!("{} skills", skills.len()))
                        .size(12.0)
                        .color(p.muted_foreground),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    refresh = controls::small_icon_button(ui, Icon::Refresh, "Refresh").clicked();
                    if ui.small_button("Select skills").clicked() {
                        page.picked = Some(BTreeSet::new());
                    }
                });
                return;
            };
            let leave = controls::small_icon_button_tip(
                ui,
                Icon::Close,
                "Exit selection",
                "Exit selection · Esc",
            );
            ui.label(RichText::new(format!("{} selected", picked.len())).size(12.5));
            if ui
                .small_button(format!("Select all {}", shown.len()))
                .clicked()
            {
                picked.extend(shown.iter().map(|s| s.file.clone()));
            }
            if ui.small_button("Clear").clicked() {
                picked.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any = !picked.is_empty();
                if controls::primary_button(ui, any, "Manage installs").clicked() {
                    let batch = shown.iter().filter(|s| picked.contains(&s.file));
                    chosen = Some((Action::Manage, batch.copied().collect()));
                }
                if controls::ghost_button(ui, any, "Copy paths").clicked() {
                    let paths: Vec<_> = picked.iter().map(|f| f.display().to_string()).collect();
                    crate::toast::copy(ui.ctx(), paths.join("\n"), "paths");
                }
            });
            let idle = page.open.is_none()
                && page.installs.is_none()
                && !egui::Popup::is_any_open(ui.ctx())
                && ui.memory(|m| m.focused().is_none());
            if leave.clicked()
                || idle && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                page.picked = None;
            }
        });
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
        egui::ScrollArea::vertical()
            .id_salt("skills")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(24, 4))
                    .show(ui, |ui| {
                        if page.listed.is_none() {
                            controls::empty_state(ui, "Looking for skills…");
                            return;
                        }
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
                        let now = crate::sidebar::now_ms();
                        for (global, plugin) in [(true, false), (false, false), (true, true)] {
                            let group: Vec<&&Skill> = shown
                                .iter()
                                .filter(|s| s.global == global && s.plugin.is_some() == plugin)
                                .collect();
                            if group.is_empty() {
                                continue;
                            }
                            let heading = match (plugin, workspace.as_deref()) {
                                (true, _) => "Plugin skills".to_owned(),
                                (false, Some(path)) if !global => workspace_name(path),
                                _ => "Global skills".to_owned(),
                            };
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(heading)
                                    .size(12.0)
                                    .strong()
                                    .color(p.muted_foreground),
                            );
                            for skill in group {
                                let mut marked = page
                                    .picked
                                    .as_ref()
                                    .is_some_and(|picked| picked.contains(&skill.file));
                                let mut toggled = false;
                                let row = egui::Frame::new()
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        // The menu button takes the end of the row.
                                        ui.set_width(ui.available_width() - 28.0);
                                        ui.horizontal(|ui| {
                                            if page.picked.is_some() {
                                                let check =
                                                    egui::Checkbox::without_text(&mut marked);
                                                let label = format!("Select {}", skill.name);
                                                let check = ui.add(check);
                                                // By keyboard: the row takes the pointer's clicks.
                                                toggled = check.changed();
                                                ui.ctx().accesskit_node_builder(check.id, |node| {
                                                    node.set_label(label)
                                                });
                                            }
                                            ui.label(
                                                RichText::new(&skill.name).size(13.5).strong(),
                                            );
                                            ui.label(
                                                RichText::new(source(skill))
                                                    .size(11.5)
                                                    .color(p.muted_foreground),
                                            );
                                            if let Some(at) = skill.updated {
                                                ui.label(
                                                    RichText::new(crate::chat::ago(at, now))
                                                        .size(11.5)
                                                        .color(p.muted_foreground),
                                                )
                                                .on_hover_text("Last changed");
                                            }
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
                                let hint = if page.picked.is_some() {
                                    "Select skill"
                                } else {
                                    "Inspect skill"
                                };
                                let row = row.on_hover_text(hint);
                                controls::name_button(&row, &skill.name, hint);
                                let mut menu = |ui: &mut Ui| {
                                    if let Some(action) = actions(ui, skill) {
                                        chosen = Some((action, vec![*skill]));
                                    }
                                };
                                row.context_menu(&mut menu);
                                let area = egui::Rect::from_center_size(
                                    egui::pos2(row.rect.right() + 14.0, row.rect.center().y),
                                    egui::vec2(24.0, 24.0),
                                );
                                let button = ui.put(area, |ui: &mut Ui| {
                                    controls::small_icon_button_tip(
                                        ui,
                                        Icon::Ellipsis,
                                        &format!("Actions for {}", skill.name),
                                        "More skill actions",
                                    )
                                });
                                // The next row starts below this one, not below the button.
                                ui.advance_cursor_after_rect(row.rect);
                                egui::Popup::menu(&button).show(menu);
                                if toggled || row.clicked() {
                                    if let Some(picked) = &mut page.picked {
                                        if !picked.remove(&skill.file) {
                                            picked.insert(skill.file.clone());
                                        }
                                    } else {
                                        chosen = Some((Action::Open, vec![*skill]));
                                    }
                                }
                            }
                        }
                    });
            });
        match chosen {
            Some((Action::Open, chosen)) => page.open = chosen.first().map(|s| s.file.clone()),
            Some((Action::Manage, chosen)) => {
                page.installs = Some(installs::Installs::new(
                    ui.ctx(),
                    &chosen,
                    page.home.as_deref(),
                    workspace.as_deref(),
                ));
            }
            None => {}
        }
        let open = page
            .open
            .as_ref()
            .and_then(|file| skills.iter().find(|s| s.file == *file));
        if let Some(skill) = open {
            let (close, manage) = details(ui.ctx(), skill, &mut page.markdown);
            if manage {
                page.installs = Some(installs::Installs::new(
                    ui.ctx(),
                    &[skill],
                    page.home.as_deref(),
                    workspace.as_deref(),
                ));
            }
            if close || manage {
                page.open = None;
            }
        } else if page.listed.is_some() {
            page.open = None;
        }
        match page.installs.as_mut().map(|dialog| dialog.show(ui.ctx())) {
            Some(installs::Outcome::Added) => refresh = true,
            Some(installs::Outcome::Close) => page.installs = None,
            Some(installs::Outcome::Open) | None => {}
        }
        if refresh {
            page.refresh(ui.ctx(), workspace.as_deref(), true);
        }
    }
}

/// Where a skill comes from: the agent it is for, or the plugin that brings it.
fn source(skill: &Skill) -> String {
    let agent = agent_name(skill.agent);
    match &skill.plugin {
        Some(plugin) => format!("{agent} plugin · {plugin}"),
        None => agent.to_owned(),
    }
}

/// Orca's details: About this skill, with its SKILL.md. Whether it closes, and whether
/// Manage installs was asked for.
fn details(
    ctx: &egui::Context,
    skill: &Skill,
    markdown: &mut egui_commonmark::CommonMarkCache,
) -> (bool, bool) {
    let p = theme::palette(ctx);
    let file = &skill.file;
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let (_, body) = crate::markdown::split_front_matter(&text);
    let (mut close, mut manage) = (false, false);
    let modal = egui::Modal::new(egui::Id::new("skill-details")).show(ctx, |ui| {
        ui.set_width(620.0);
        ui.label(
            RichText::new("About this skill")
                .size(12.0)
                .color(p.muted_foreground),
        );
        ui.label(RichText::new(&skill.name).size(17.0).strong());
        let kind = match (skill.plugin.is_some(), skill.global) {
            (true, _) => "Plugin skill",
            (false, true) => "Global skill",
            (false, false) => "Workspace skill",
        };
        let mut facts = format!("{kind} · {}", source(skill));
        if let Some(at) = skill.updated {
            let ago = crate::chat::ago(at, crate::sidebar::now_ms());
            facts.push_str(&format!(" · Changed {ago}"));
            if ago != "now" {
                facts.push_str(" ago");
            }
        }
        ui.label(RichText::new(facts).size(12.0).color(p.muted_foreground));
        if let Some(description) = &skill.description {
            ui.label(RichText::new(description).size(13.0));
        }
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
                egui_commonmark::CommonMarkViewer::new().show(ui, markdown, body);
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
            manage = ui.button("Manage installs").clicked();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Close").clicked();
            });
        });
    });
    (close || modal.should_close(), manage)
}

#[cfg(test)]
mod page_tests;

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
