//! Register a local folder in a project group using the same checked
//! operation as the owner CLI. A group root is optional for manual groups.
use super::*;
use ruca_workspace::groups::Group;

pub(crate) struct FolderForm {
    group: Group,
    path: String,
    name: String,
}

impl FolderForm {
    pub(super) fn new(group: &Group) -> Self {
        Self {
            group: group.clone(),
            path: String::new(),
            name: String::new(),
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui) -> bool {
        ui.heading("New folder workspace");
        ui.label(format!("Project group · {}", self.group.name));
        ui.weak("Choose an existing folder. Its files stay in place and no setup scripts run.");
        let label = ui.label("Folder");
        ui.horizontal(|ui| {
            let hint = self
                .group
                .parent_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Choose a folder…".to_owned());
            let width = (ui.available_width() - 96.).max(100.);
            ui.add(
                egui::TextEdit::singleline(&mut self.path)
                    .hint_text(hint)
                    .desired_width(width),
            )
            .labelled_by(label.id);
            let browse = ui.button("Browse…");
            if let Some(dir) = crate::picker::folder(
                &browse,
                ("group-workspace", &self.group.id),
                self.group.parent_path.as_deref(),
            ) {
                self.path = dir.to_string_lossy().into_owned();
            }
        });
        if let Some(parent) = &self.group.parent_path {
            ui.add(
                Label::new(
                    RichText::new(format!("Leave blank to use {}.", parent.display()))
                        .size(12.)
                        .weak(),
                )
                .wrap(),
            );
        }
        let label = ui.label("Display name");
        ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .hint_text("Folder name")
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
        self.group.parent_path.is_some() || !self.path.trim().is_empty()
    }

    fn register(&self, app: &mut Desktop) -> io::Result<()> {
        let path = self.path.trim();
        let path = if path.is_empty() {
            None
        } else {
            let path = Path::new(path);
            let root = self.group.parent_path.as_deref();
            let selected = if path.is_absolute() {
                path.to_owned()
            } else if let Some(root) = root {
                root.join(path)
            } else {
                return Err(io::Error::other("Choose an absolute folder path."));
            };
            let canonical = ruca_workspace::canonical_path(&selected)?;
            if root.is_some_and(|base| !canonical.starts_with(base)) {
                return Err(io::Error::other(
                    "Choose a folder inside this project group.",
                ));
            }
            Some(canonical)
        };
        let name = self.name.trim();
        let request = ruca_workspace::folders::Create::local(
            self.group.id.clone(),
            path,
            (!name.is_empty()).then(|| name.into()),
        );
        let folder = app.store.create_folder(request)?;
        if app
            .store
            .workspaces(&app.store.get(&folder.folder_path)?, false)?
            .is_empty()
        {
            return Err(io::Error::other(
                "This folder is archived. Restore it before opening.",
            ));
        }
        let project = app.store.get(&folder.folder_path)?;
        app.projects = app.store.list()?;
        app.groups = app.store.groups()?;
        app.listings_stale = true;
        app.collapsed.remove(&group_key(&self.group.id));
        app.collapsed.remove(&project.path);
        app.scroll_to_current = true;
        app.next = Some(Navigation::Open(project, folder.folder_path));
        Ok(())
    }

    pub(super) fn submit(self, app: &mut Desktop) -> io::Result<()> {
        let result = self.register(app);
        if result.is_err() {
            app.prompt = Some(Prompt::Folder(Box::new(self)));
        }
        result
    }
}

impl Desktop {
    pub(super) fn folder_group(&self, project: &Project) -> Option<&Group> {
        self.groups
            .iter()
            .find(|group| group.projects.contains(&project.path))
    }

    pub(super) fn new_folder_in(&mut self, group: &str) {
        if let Some(group) = self.groups.iter().find(|g| g.id == group) {
            self.error = None;
            self.prompt = Some(Prompt::Folder(Box::new(FolderForm::new(group))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, configure_style};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::fs;

    #[test]
    fn folder_dialog_uses_the_group_directory_and_keeps_invalid_input_for_correction()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(tmp.path())?;
        let store = Store::new(root.join("state"));
        let base = root.join("group");
        fs::create_dir(&base)?;
        fs::write(base.join("notes"), "untouched")?;
        let group = store.create_group("Group", None, Some(&base))?;
        let mut app = Desktop::new(store)?;
        app.new_folder_in(&group.id);
        let mut h = Harness::builder().with_size(vec2(1000., 680.)).build_state(
            |ctx, app: &mut Desktop| {
                app.prompt_dialog(ctx);
                app.finish_navigation(ctx);
            },
            app,
        );
        configure_style(&h.ctx);
        let Some(Prompt::Folder(form)) = &mut h.state_mut().prompt else {
            panic!("no form")
        };
        form.name = "새 작업".into();
        form.path = root.display().to_string();
        h.run_steps(4);
        h.get_by_label("Add workspace").click();
        h.run_steps(4);
        h.get_by_label_contains("inside this project group");
        let Some(Prompt::Folder(form)) = &mut h.state_mut().prompt else {
            panic!("draft was lost")
        };
        assert_eq!(form.name, "새 작업");
        form.path.clear();
        h.run_steps(4);
        h.get_by_label("Add workspace").click();
        h.run_steps(4);
        let app = h.state();
        assert!(
            app.prompt.is_none() && app.error.is_none(),
            "{:?}",
            app.error
        );
        assert_eq!(app.workspace.as_ref(), Some(&base));
        assert!(
            app.groups
                .iter()
                .any(|g| g.id == group.id && g.projects.contains(&base))
        );
        assert_eq!(app.metadata[&base].name.as_deref(), Some("새 작업"));
        assert_eq!(fs::read_to_string(base.join("notes"))?, "untouched");
        Ok(())
    }
}
