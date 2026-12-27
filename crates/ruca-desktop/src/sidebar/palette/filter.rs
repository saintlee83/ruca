//! Orca's filter of the palette by project: a button beside the field, which Tab opens, and a
//! line under the field with the projects chosen.
use crate::controls;
use crate::icons::Icon;
use crate::search::fold;
use eframe::egui::{
    self, Align, Id, Key, Layout, Popup, RectAlign, ScrollArea, TextEdit, Ui, vec2,
};
use ruca_workspace::Project;
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Default)]
pub(in crate::sidebar) struct Filter {
    /// The projects by path. None chosen is no filter.
    pub on: BTreeSet<PathBuf>,
    search: String,
    composing: bool,
}

pub(super) const MENU: &str = "jump-palette-filter";

impl Filter {
    /// Draws the palette's `field` with the filter around it. One project needs none.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        field: TextEdit<'_>,
        field_id: Id,
        projects: &[Project],
    ) -> egui::Response {
        // A project can be removed meanwhile, and nobody could take back its choice.
        self.on
            .retain(|on| projects.len() > 1 && projects.iter().any(|p| p.path == *on));
        if projects.len() < 2 {
            return ui.add(field);
        }
        let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
        let layout = Layout::right_to_left(Align::Center);
        let row = ui.allocate_ui_with_layout(size, layout, |ui| {
            let label = match self.on.len() {
                0 => "Filter".to_owned(),
                count => format!("Filter ({count})"),
            };
            let button = controls::ghost_button(ui, true, &label);
            let button = button.on_hover_text("Show only some projects (Tab)");
            self.menu(ui, &button, field_id, projects);
            // The menu has the Tab of the field, which would go to the first row.
            ui.add(field.lock_focus(true))
        });
        self.chosen(ui, projects);
        row.inner
    }

    fn menu(&mut self, ui: &Ui, button: &egui::Response, field_id: Id, projects: &[Project]) {
        let ctx = ui.ctx();
        let id = Id::new(MENU);
        let tab = ctx.memory(|m| m.has_focus(field_id))
            && ctx.input_mut(|i| {
                i.modifiers.is_none() && i.consume_key(egui::Modifiers::NONE, Key::Tab)
            });
        if tab {
            Popup::open_id(ctx, id);
        }
        let open = Popup::is_id_open(ctx, id);
        if !open {
            self.search.clear();
            self.composing = false;
        }
        Popup::from_toggle_button_response(button)
            .id(id)
            .align(RectAlign::BOTTOM_END)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(290.0)
            .show(|ui| {
                let search = id.with("search");
                let owns = ui.memory(|m| m.has_focus(search));
                // The key that ends a syllable does not close the menu.
                controls::ime_navigation(ui, &mut self.composing, owns);
                let edit = TextEdit::singleline(&mut self.search)
                    .id(search)
                    .hint_text("Search projects")
                    .desired_width(f32::INFINITY);
                let edit = ui.add(edit);
                if ui.memory(|m| m.focused().is_none_or(|id| id == field_id)) {
                    edit.request_focus();
                }
                controls::keep_ime_focus(&edit, self.composing);
                let wanted = fold(self.search.trim());
                let named = |p: &&Project| fold(&p.name).contains(&wanted);
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let mut none = true;
                    for project in projects.iter().filter(named) {
                        none = false;
                        let mut on = self.on.contains(&project.path);
                        // Two projects can have one name.
                        let path = project.path.display().to_string();
                        let checkbox = ui.push_id(&project.path, |ui| {
                            ui.checkbox(&mut on, &project.name).on_hover_text(path)
                        });
                        if checkbox.inner.changed() {
                            if on {
                                self.on.insert(project.path.clone());
                            } else {
                                self.on.remove(&project.path);
                            }
                        }
                    }
                    if none {
                        controls::empty_state(ui, "No matches");
                    }
                });
            });
        if open && !Popup::is_id_open(ctx, id) {
            // Now, not once egui sees that its search is gone: a letter typed till then is lost.
            ctx.memory_mut(|m| m.request_focus(field_id));
        }
    }

    fn chosen(&mut self, ui: &mut Ui, projects: &[Project]) {
        if self.on.is_empty() {
            return;
        }
        let mut removed = None;
        let mut clear = false;
        ScrollArea::horizontal()
            .id_salt("jump-palette-chosen")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for project in projects.iter().filter(|p| self.on.contains(&p.path)) {
                        ui.push_id(&project.path, |ui| {
                            // Two projects can have one name.
                            ui.label(egui::RichText::new(&project.name).size(12.0))
                                .on_hover_text(project.path.display().to_string());
                            let label = format!("Remove filter {}", project.name);
                            if controls::small_icon_button(ui, Icon::Close, &label).clicked() {
                                removed = Some(project.path.clone());
                            }
                        });
                    }
                    clear = controls::ghost_button(ui, true, "Clear all").clicked();
                });
            });
        if let Some(path) = removed {
            self.on.remove(&path);
        }
        if clear {
            self.on.clear();
        }
    }
}
