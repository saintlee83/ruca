//! An untitled Markdown tab has a real file immediately. Only this window's
//! original, unchanged blank placeholders are disposable.
mod files;
mod templates;

use crate::{
    Desktop, Tab, controls,
    document::{Document, FileIdentity},
    egui,
    explorer::Explorer,
    navigation::Navigation,
};
use ruca_workspace::reach;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct Note {
    identity: Arc<FileIdentity>,
    pristine: Option<cap_std::time::SystemTime>,
}

impl Note {
    pub fn owns(&self, doc: &Document) -> bool {
        self.identity == doc.identity
    }

    /// Autosave replaces the file, but naming still belongs to the first explicit Save.
    pub fn autosaved(&mut self, doc: &Document, previous: &FileIdentity) {
        if self.identity.as_ref() == previous {
            self.saved(doc);
        }
    }

    fn saved(&mut self, doc: &Document) {
        self.identity = doc.identity.clone();
        self.pristine = None;
    }

    pub fn close(self, explorer: &mut Explorer, path: &Path) -> io::Result<bool> {
        reach::answers(explorer.path())?;
        let removed = files::remove_blank(&explorer.root, path, &self)?;
        if removed {
            explorer.reveal(path);
        }
        Ok(removed)
    }
}

pub(crate) struct Dialog {
    workspace: PathBuf,
    focus: bool,
    error: Option<String>,
    kind: Kind,
}

enum Kind {
    Pick {
        second: bool,
        templates: Vec<templates::Template>,
        search: String,
        selected: usize,
    },
    Name {
        path: PathBuf,
        name: String,
        folder: String,
    },
}

impl Desktop {
    pub(crate) fn new_markdown_in_group(&mut self, workspace: &Path, second: bool) {
        if self.workspace.as_deref() != Some(workspace) || self.markdown_dialog.is_some() {
            return;
        }
        let Some(explorer) = &self.explorer else {
            return;
        };
        match reach::answers(workspace).and_then(|()| templates::list(&explorer.root)) {
            Ok(items) if items.is_empty() => {
                if let Err(error) = self.create_markdown(workspace, second, None) {
                    self.error = Some(error.to_string());
                }
            }
            Ok(templates) => {
                self.markdown_dialog = Some(Dialog {
                    workspace: workspace.to_owned(),
                    focus: true,
                    error: None,
                    kind: Kind::Pick {
                        second,
                        templates,
                        search: String::new(),
                        selected: 0,
                    },
                })
            }
            Err(error) => self.error = Some(format!("Could not list Markdown templates: {error}")),
        }
    }

    fn create_markdown(
        &mut self,
        workspace: &Path,
        second: bool,
        template: Option<&Path>,
    ) -> io::Result<()> {
        let Some(explorer) = &mut self.explorer else {
            return Err(missing());
        };
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return Err(missing());
        };
        reach::answers(workspace)?;
        let (path, note) = files::create(explorer, template)?;
        tabs.untitled.insert(path.clone(), note);
        tabs.note_editors
            .insert(path.clone(), ruca_sessions::Uuid::new_v4());
        // Creation is always a permanent source tab, including with Preview as default.
        self.previews.remove(&path);
        self.side_previews.remove(&path);
        self.reveal_line = Some((path.clone(), 1));
        tabs.reveal_in_group(Tab::File(path), second);
        Ok(())
    }

    pub(crate) fn request_markdown_name(&mut self) -> bool {
        if self.markdown_dialog.is_some() {
            return true;
        }
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return false;
        };
        let Some(doc) = explorer.documents.get(explorer.active) else {
            return false;
        };
        let Some(note) = self
            .benches
            .get(workspace)
            .and_then(|tabs| tabs.untitled.get(&doc.path))
        else {
            return false;
        };
        if !note.owns(doc) {
            return false;
        }
        self.markdown_dialog = Some(Dialog {
            workspace: workspace.clone(),
            focus: true,
            error: None,
            kind: Kind::Name {
                path: doc.path.clone(),
                name: doc
                    .path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                folder: workspace.display().to_string(),
            },
        });
        true
    }

    fn name_markdown(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        path: &Path,
        folder: &str,
        name: &str,
    ) -> io::Result<()> {
        let Some(explorer) = &mut self.explorer else {
            return Err(missing());
        };
        let Some(tabs) = self.benches.get(workspace) else {
            return Err(missing());
        };
        let index = explorer
            .documents
            .iter()
            .position(|doc| doc.path == path)
            .ok_or_else(missing)?;
        let doc = &explorer.documents[index];
        let tab = tabs
            .list
            .iter()
            .position(|t| matches!(t, Tab::File(p) if p == path))
            .ok_or_else(missing)?;
        if !tabs.untitled.get(path).is_some_and(|note| note.owns(doc))
            || doc.changed(&explorer.root, workspace)?
        {
            return Err(io::Error::other(
                "The file changed on disk. Review it before saving.",
            ));
        }
        let (dir, target) = files::destination(&explorer.root, workspace, folder, name)?;
        let leaf = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(missing)?;
        if target != path
            && (dir.symlink_metadata(leaf).is_ok()
                || explorer.documents.iter().any(|doc| doc.path == target)
                || tabs.index_of(&Tab::File(target.clone()).key()).is_some())
        {
            return Err(io::Error::other("A file with that name already exists."));
        }
        // A background tab may be closing. Keep the keyboard in the original group.
        let active = std::mem::replace(&mut explorer.active, index);
        let saved = self.save_file_now();
        let explorer = self.explorer.as_mut().ok_or_else(missing)?;
        explorer.active = active;
        if !saved {
            return Err(io::Error::other(
                self.error
                    .take()
                    .unwrap_or_else(|| "Could not save file.".to_owned()),
            ));
        }
        let tabs = self.benches.get_mut(workspace).ok_or_else(missing)?;
        let doc = &mut explorer.documents[index];
        tabs.untitled.get_mut(path).ok_or_else(missing)?.saved(doc);
        if target != path {
            let installed = files::rename(&explorer.root, doc, &dir, leaf)?;
            doc.identity = Arc::new(installed);
            doc.path = target.clone();
            tabs.replace_tab(tab, Tab::File(target.clone()));
            if let Some(Navigation::CloseFile { path: closing, .. }) = &mut self.next
                && closing == path
            {
                *closing = target.clone();
            }
            for views in [&mut self.previews, &mut self.side_previews] {
                if views.remove(path) {
                    views.insert(target.clone());
                }
            }
            explorer.reveal(&target);
        }
        tabs.untitled.remove(path);
        self.format_saved(ctx, &target);
        Ok(())
    }

    pub(crate) fn markdown_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.markdown_dialog.take() else {
            return;
        };
        if self.workspace.as_ref() != Some(&dialog.workspace) {
            return;
        }
        let mut done = false;
        let modal = egui::Modal::new("new-markdown".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let focus = std::mem::take(&mut dialog.focus);
                let result = match &mut dialog.kind {
                    Kind::Pick {
                        second,
                        templates,
                        search,
                        selected,
                    } => picker(ui, templates, search, selected, focus)
                        .map(|path| self.create_markdown(&dialog.workspace, *second, path)),
                    Kind::Name { path, name, folder } => {
                        save_as(ui, &dialog.workspace, path, name, folder, focus)
                            .then(|| self.name_markdown(ctx, &dialog.workspace, path, folder, name))
                    }
                };
                match result {
                    Some(Ok(())) => done = true,
                    Some(Err(e)) => {
                        dialog.error = Some(e.to_string());
                        // Enter has let go of the field, whose text is to be changed now.
                        dialog.focus = true;
                    }
                    None => {}
                }
                if let Some(error) = &dialog.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            });
        if done {
            if matches!(dialog.kind, Kind::Name { .. })
                && self.next.is_none()
                && let Some(tabs) = self.benches.get(&dialog.workspace)
                && let Some(Tab::File(file)) = tabs.front()
                && !self.previews.contains(file)
            {
                let id = tabs.editor_id(&dialog.workspace, file);
                // The modal owns the keyboard through the end of this frame.
                ctx.data_mut(|data| data.insert_temp(id.with("resume-source"), true));
            }
            ctx.request_repaint();
        } else if modal.should_close() {
            if matches!(dialog.kind, Kind::Name { .. }) {
                self.closing = None;
                self.next = None;
            }
        } else {
            self.markdown_dialog = Some(dialog);
        }
    }
}

fn missing() -> io::Error {
    io::Error::other("The Markdown tab or workspace is no longer open.")
}

fn picker<'a>(
    ui: &mut egui::Ui,
    templates: &'a [templates::Template],
    search: &mut String,
    selected: &mut usize,
    focus: bool,
) -> Option<Option<&'a Path>> {
    controls::dialog_width(ui, 440.0);
    ui.heading("New Markdown");
    let field = ui.add(
        egui::TextEdit::singleline(search)
            .hint_text("Search templates...")
            .desired_width(f32::INFINITY),
    );
    if focus {
        field.request_focus();
    }
    if field.changed() {
        *selected = 0;
    }
    let query = search.trim().to_lowercase();
    let mut rows = vec![];
    if "blank markdown document".contains(&query) {
        rows.push(("Blank Markdown", Path::new("untitled.md"), None));
    }
    for template in templates {
        if template.title.to_lowercase().contains(&query)
            || template
                .path
                .to_string_lossy()
                .to_lowercase()
                .contains(&query)
        {
            rows.push((
                &template.title,
                &template.path,
                Some(template.path.as_path()),
            ));
        }
    }
    let next = ui.input(|i| i.key_pressed(egui::Key::ArrowDown));
    let previous = ui.input(|i| i.key_pressed(egui::Key::ArrowUp));
    if next {
        *selected += 1;
    }
    if previous {
        *selected = selected.saturating_sub(1);
    }
    *selected = (*selected).min(rows.len().saturating_sub(1));
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let mut chosen = None;
    let tall = (ui.ctx().screen_rect().height() - 180.0).clamp(60.0, 320.0);
    if let Some((name, path, _)) = rows.get(*selected) {
        let row = format!("{name}, {}", path.display());
        controls::say_row(ui, ui.id().with("templates"), &row, *selected, rows.len());
    }
    egui::ScrollArea::vertical()
        .max_height(tall)
        .show(ui, |ui| {
            if rows.is_empty() {
                let none = "No matching templates.";
                controls::say_label(&ui.label(none), ui, none);
            }
            for (i, (name, path, choice)) in rows.into_iter().enumerate() {
                let selected = i == *selected;
                let row = ui.add(
                    egui::Button::new(name)
                        .selected(selected)
                        .shortcut_text(path.display().to_string()),
                );
                if selected && (next || previous) {
                    row.scroll_to_me(None);
                }
                if row.clicked() || selected && enter {
                    chosen = Some(choice);
                }
            }
        });
    if controls::ghost_button(ui, true, "Cancel").clicked() {
        ui.close();
    }
    chosen
}

fn save_as(
    ui: &mut egui::Ui,
    workspace: &Path,
    path: &Path,
    name: &mut String,
    folder: &mut String,
    focus: bool,
) -> bool {
    controls::dialog_width(ui, 360.0);
    ui.heading("Save as");
    let mut enter = false;
    let label = ui.label("Name");
    ui.horizontal(|ui| {
        let edit = egui::TextEdit::singleline(name).desired_width(ui.available_width() - 62.0);
        let field = ui.add(controls::name_edit("name", edit));
        if focus {
            crate::browser::select_all(ui.ctx(), &field, name);
        }
        enter |= field.lost_focus();
        field.labelled_by(label.id);
        ui.label(".md");
    });
    let label = ui.label("Folder");
    ui.horizontal(|ui| {
        let edit = egui::TextEdit::singleline(folder).desired_width(ui.available_width() - 88.0);
        let field = ui.add(controls::name_edit("folder", edit));
        enter |= field.lost_focus();
        field.labelled_by(label.id);
        if let Some(dir) = crate::picker::folder(
            &ui.button("Browse…"),
            ("save-note", workspace, path),
            Some(workspace),
        ) {
            *folder = dir.display().to_string();
        }
    });
    ui.add_space(8.0);
    // A row of its own height: it would fill that of the frame before, and grow with an error.
    let row = egui::vec2(ui.available_width(), 28.0);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(row, layout, |ui| {
        let save = controls::primary_button(ui, true, "Save").clicked()
            || enter && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if controls::ghost_button(ui, true, "Cancel").clicked() {
            ui.close();
        }
        save
    })
    .inner
}

#[cfg(test)]
mod tests;
