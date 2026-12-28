//! A thread belongs to a workspace, even when a different project is active.
use super::Desktop;
use crate::sidebar::Prompt;
use eframe::egui::{self, Ui};
use ruca_workspace::{Project, Workspace, workspace_meta::Metadata};
use std::{io, path::Path};

pub(crate) struct Notes {
    project: Project,
    workspace: Workspace,
    original: String,
    text: String,
    focus: bool,
    identity: same_file::Handle,
}

impl Notes {
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if self.text != self.original && !self.text.trim().is_empty() {
            let name = self.workspace.path.file_name().unwrap_or_default();
            let place = crate::unsent::titled("Notes on a workspace", &name.to_string_lossy());
            places.push(place);
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui) {
        ui.heading("Edit notes");
        ui.add(egui::Label::new(self.workspace.path.to_string_lossy()).truncate())
            .on_hover_text(self.workspace.path.display().to_string());
        let label = ui.label("Workspace notes");
        let field = ui
            .add(
                egui::TextEdit::multiline(&mut self.text)
                    .id_salt(("workspace-notes", &self.workspace.path))
                    .desired_width(f32::INFINITY)
                    .desired_rows(6),
            )
            .labelled_by(label.id);
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
    }
}

impl Desktop {
    fn note_owner(&self, path: &Path) -> Option<(&Project, &Workspace, Option<&Metadata>)> {
        self.projects.iter().find_map(|project| {
            let (rows, metadata) = self.listed(project);
            rows.iter()
                .find(|row| row.path == path)
                .map(|ws| (project, ws, metadata.get(path)))
        })
    }

    pub(super) fn notes_for(&self, path: &Path) -> Option<&str> {
        self.note_owner(path)
            .map(|(_, _, meta)| meta.map_or("", |m| m.comment.as_str()))
    }

    pub(super) fn edit_activity_notes(&mut self, path: &Path) {
        let Some((project, workspace, meta)) = self.note_owner(path) else {
            return;
        };
        let text = meta.map(|m| m.comment.clone()).unwrap_or_default();
        let identity = match same_file::Handle::from_path(&workspace.path) {
            Ok(file) => file,
            Err(err) => {
                self.error = Some(err.to_string());
                return;
            }
        };
        self.prompt = Some(Prompt::Notes(Box::new(Notes {
            project: project.clone(),
            workspace: workspace.clone(),
            original: text.clone(),
            text,
            focus: true,
            identity,
        })));
        self.error = None;
    }

    pub(crate) fn save_activity_notes(&mut self, mut notes: Box<Notes>) -> io::Result<()> {
        if notes.original == notes.text {
            return Ok(());
        }
        let result = if let Err(e) = ruca_workspace::reach::answers(&notes.workspace.path) {
            Err(e)
        } else if !same_file::Handle::from_path(&notes.workspace.path)
            .is_ok_and(|id| id == notes.identity)
        {
            Err(io::Error::other(
                "This workspace has moved or was replaced. Your notes have not been saved.",
            ))
        } else {
            self.store.save_workspace_notes(
                &notes.project,
                &notes.workspace,
                &notes.original,
                notes.text.clone(),
            )
        };
        self.reload_metadata(&notes.project);
        if let Err(err) = result {
            notes.focus = true;
            self.prompt = Some(Prompt::Notes(notes));
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use ruca_workspace::workspace_meta::Patch;

    #[test]
    fn notes_use_the_selected_workspace_preserve_other_fields_and_keep_a_conflicted_draft()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let path = h.state().workspace.clone().unwrap();
        let project = h.state().project.clone().unwrap();
        let workspace = h.state().workspaces[0].clone();
        h.state_mut().edit_activity_notes(&path);
        h.run_steps(4);
        h.input_mut()
            .events
            .push(egui::Event::Text("새 메모".into()));
        h.run_steps(2);
        let asked = crate::unsent::tests::asked;
        assert_eq!(asked(&h), ["Notes on a workspace: project"]);
        h.state().store.workspace_metadata(
            &project,
            &workspace,
            Patch {
                pinned: Some(true),
                ..Default::default()
            },
        )?;
        h.get_by_label("Save").click();
        h.run_steps(4);
        assert!(h.state().prompt.is_none());
        let stored = h.state().store.project_metadata(&project)?;
        assert!(stored[&path].pinned);
        assert_eq!(stored[&path].comment, "새 메모");
        h.state_mut().edit_activity_notes(&path);
        h.run_steps(4);
        assert!(asked(&h).is_empty(), "nothing is changed");
        h.input_mut().events.push(egui::Event::Text("draft".into()));
        h.run_steps(2);
        h.state()
            .store
            .save_workspace_notes(&project, &workspace, "새 메모", "newer".into())?;
        h.get_by_label("Save").click();
        h.run_steps(4);
        let Some(Prompt::Notes(draft)) = &h.state().prompt else {
            panic!("lost the draft")
        };
        assert!(draft.text.contains("draft"));
        h.get_by_label_contains("Notes changed since");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().prompt.is_none());
        assert_eq!(
            h.state().store.project_metadata(&project)?[&path].comment,
            "newer"
        );
        Ok(())
    }

    #[test]
    fn another_projects_note_does_not_switch_the_open_editor() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let here = h.state().workspace.clone().unwrap();
        let folder = temp.path().join("neighbor");
        std::fs::create_dir(&folder)?;
        let project = h.state().store.add(&folder)?;
        let other = project.path.clone();
        h.state_mut().projects.push(project.clone());
        h.state_mut().listings_stale = true;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while h.state().notes_for(&other).is_none() {
            h.run_steps(2);
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        h.state_mut().edit_activity_notes(&other);
        h.run_steps(4);
        h.input_mut()
            .events
            .push(egui::Event::Text("neighbor only".into()));
        h.run_steps(2);
        h.get_by_label("Save").click();
        h.run_steps(4);
        assert_eq!(h.state().workspace.as_ref(), Some(&here));
        assert_eq!(h.state().notes_for(&here), Some(""));
        assert_eq!(
            h.state().store.project_metadata(&project)?[&other].comment,
            "neighbor only"
        );
        Ok(())
    }
}
