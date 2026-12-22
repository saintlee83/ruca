//! Workspace list controls shared by projected and cross-project views.
use super::*;

impl Desktop {
    pub(super) fn active_filters(&self) -> usize {
        let s = &self.settings;
        [
            !self.filter.trim().is_empty(),
            !s.project_filter.is_empty(),
            s.hide_sleeping_workspaces,
            s.hide_primary_workspaces,
            s.hide_detached_workspaces,
            s.hide_cli_workspaces,
            s.hide_paired_workspaces,
            s.hide_automation_workspaces,
        ]
        .into_iter()
        .filter(|enabled| *enabled)
        .count()
    }

    pub(super) fn clear_workspace_filters(&mut self) {
        self.filter.clear();
        self.settings.project_filter.clear();
        self.settings.hide_primary_workspaces = false;
        self.settings.hide_detached_workspaces = false;
        self.settings.hide_cli_workspaces = false;
        self.settings.hide_paired_workspaces = false;
        self.settings.hide_automation_workspaces = false;
        self.reset_sleeping_filter();
        self.scroll_to_current = true;
    }

    pub(super) fn workspace_options(&mut self, ui: &mut Ui, p: &Palette) {
        let count = self.active_filters();
        let options = controls::small_icon_button(ui, Icon::Sliders, "Workspace options");
        if count > 0 {
            let at = options.rect.right_top() + vec2(-3., 3.);
            ui.painter().circle_filled(at, 6.5, p.primary);
            ui.painter().text(
                at,
                Align2::CENTER_CENTER,
                count.to_string(),
                theme::sans(10.),
                p.primary_foreground,
            );
            ui.ctx().accesskit_node_builder(options.id, |n| {
                n.set_description(format!("{count} active filters"));
            });
        }
        egui::Popup::menu(&options)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(234.);
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("Filter workspaces")
                        .desired_width(f32::INFINITY),
                );
                ui.menu_button("Projects", |ui| self.project_filter_menu(ui));
                ui.separator();
                ui.label(
                    RichText::new("Group by")
                        .size(11.)
                        .color(p.muted_foreground),
                );
                for (group, label) in [
                    (Group::None, "None"),
                    (Group::Status, "Workspace status"),
                    (Group::PullRequest, "PR status"),
                    (Group::Project, "Project"),
                ] {
                    if ui
                        .selectable_value(&mut self.settings.view.group, group, label)
                        .changed()
                    {
                        self.scroll_to_current = true;
                        if group == Group::PullRequest {
                            self.listings_stale = true;
                        }
                    }
                }
                ui.separator();
                let s = &mut self.settings;
                ui.menu_button("Sort by", |ui| {
                    for sort in [
                        Sort::Name,
                        Sort::Activity,
                        Sort::Recent,
                        Sort::Project,
                        Sort::Manual,
                    ] {
                        let hint = match sort {
                            Sort::Activity => {
                                "Unread or working agents first, then recent activity."
                            }
                            Sort::Name => "Alphabetical by workspace name.",
                            Sort::Recent => {
                                "Recent visits, terminal output and chat completions first."
                            }
                            Sort::Project => "Project name, then workspace name.",
                            Sort::Manual => "Drag workspaces to arrange them within each group.",
                        };
                        if ui
                            .selectable_value(&mut s.view.sort, sort, sort.label())
                            .on_hover_text(hint)
                            .clicked()
                        {
                            self.manual_switch = None;
                            self.scroll_to_current = true;
                            ui.close();
                        }
                    }
                });
                if s.view.group == Group::Project {
                    ui.menu_button("Project order", |ui| {
                        ui.selectable_value(&mut s.project_order_recent, false, "Manual")
                            .on_hover_text("Drag projects to arrange them.");
                        ui.selectable_value(&mut s.project_order_recent, true, "Recent")
                            .on_hover_text("Most recent workspace activity.");
                    });
                }
                ui.menu_button("Card display", |ui| {
                    let multiple = project_badges::multiple(&self.projects, &s.hidden_projects);
                    ui.set_width(278.);
                    egui::ScrollArea::vertical()
                        .max_height((ui.ctx().screen_rect().height() - 60.).max(140.))
                        .show(ui, |ui| display::controls_for_cards(ui, s, multiple, true));
                });
                ui.separator();
                let tip = shortcuts::tip(
                    ui.ctx(),
                    &s.shortcuts,
                    "Hide workspaces without a live terminal, chat or browser",
                    Command::ToggleSleeping,
                );
                if ui
                    .checkbox(&mut s.hide_sleeping_workspaces, "Hide sleeping")
                    .on_hover_text(tip)
                    .changed()
                {
                    self.scroll_to_current = true;
                }
                if s.hide_sleeping_workspaces {
                    ui.indent("primary-workspaces", |ui| {
                        ui.checkbox(&mut s.keep_primary_workspaces, "Except default branch")
                            .on_hover_text("Keep the primary checkout visible when sleeping.");
                    });
                }
                ui.checkbox(&mut s.hide_primary_workspaces, "Hide primary worktrees")
                    .on_hover_text("Hide the main checkout of each Git project.");
                ui.checkbox(&mut s.hide_detached_workspaces, "Hide detached HEAD");
                ui.checkbox(&mut s.hide_cli_workspaces, "Hide CLI-created");
                ui.checkbox(
                    &mut s.hide_paired_workspaces,
                    "Hide paired-client workspaces",
                );
                ui.checkbox(&mut s.hide_automation_workspaces, "Hide automation-created");
                if count > 0 {
                    ui.separator();
                    if ui.button("Reset filters").clicked() {
                        self.clear_workspace_filters();
                    }
                }
            });
    }

    fn project_filter_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(200.);
        let shown = &mut self.settings.project_filter;
        let mut all = shown.is_empty();
        if ui.checkbox(&mut all, "All projects").changed() && all {
            shown.clear();
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(320.)
            .show(ui, |ui| {
                for project in &self.projects {
                    let key = project.path.to_string_lossy().into_owned();
                    let mut on = shown.is_empty() || shown.contains(&key);
                    if ui
                        .checkbox(&mut on, &project.name)
                        .on_hover_text(&key)
                        .changed()
                    {
                        if shown.is_empty() {
                            shown.extend(
                                self.projects
                                    .iter()
                                    .map(|p| p.path.to_string_lossy().into_owned()),
                            );
                        }
                        shown.retain(|k| *k != key);
                        if on {
                            shown.push(key);
                        }
                        if self
                            .projects
                            .iter()
                            .all(|p| shown.iter().any(|key| Path::new(key) == p.path))
                        {
                            shown.clear();
                        }
                    }
                }
            });
    }

    pub(super) fn collapse_button(&mut self, ui: &mut Ui) {
        let group = self.settings.view.group;
        let folded = if group == Group::Project {
            !self.projects.is_empty()
                && self
                    .projects
                    .iter()
                    .all(|p| self.collapsed.contains(&p.path))
        } else {
            let keys = self.card_group_keys();
            if keys.is_empty() {
                return;
            }
            keys.iter().all(|key| self.collapsed.contains(key))
        };
        let target = match group {
            Group::Status => "all statuses",
            Group::PullRequest => "all PR groups",
            Group::None => "pinned workspaces",
            Group::Project => "all projects",
        };
        let (icon, verb) = if folded {
            (Icon::ChevronsUpDown, "Expand")
        } else {
            (Icon::ChevronsDownUp, "Collapse")
        };
        if controls::small_icon_button(ui, icon, &format!("{verb} {target}")).clicked() {
            self.collapse_projects();
        }
    }
}
