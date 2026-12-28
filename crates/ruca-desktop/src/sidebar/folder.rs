//! Register a local folder in a project group using the same checked
//! operation as the owner CLI. A group root is optional for manual groups.
use super::*;
use crate::{SetupChoice, creation};
use ruca_workspace::groups::Group;

pub(crate) struct FolderForm {
    group: Group,
    path: String,
    name: String,
    /// The group's setup as it was read with the dialog, and what to do with it.
    setup: Option<SetupChoice>,
}

impl FolderForm {
    pub(super) fn show(&mut self, ui: &mut Ui) -> bool {
        ui.heading("New folder workspace");
        ui.label(format!("Project group · {}", self.group.name));
        ui.weak("Choose an existing folder. Its files stay in place.");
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
        if let Some(choice) = &mut self.setup {
            ui.add_space(8.0);
            creation::setup_rows(ui, choice, false, false);
            // Not the folder that is chosen above.
            if let Some(root) = &self.group.parent_path {
                let place = format!("Setup runs in {}.", root.display());
                ui.add(Label::new(RichText::new(place).size(12.).weak()).wrap());
            }
        }
        self.group.parent_path.is_some() || !self.path.trim().is_empty()
    }

    fn register(&self, ctx: &egui::Context, app: &mut Desktop) -> io::Result<()> {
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
            let at = selected.clone();
            let canonical = reach::within(&selected, move || ruca_workspace::canonical_path(&at))??;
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
        self.set_up(ctx, app, &folder.folder_path);
        app.next = Some(Navigation::Open(project, folder.folder_path));
        Ok(())
    }

    /// Runs the group's setup as Orca does: in the group's folder, for the new workspace.
    fn set_up(&self, ctx: &egui::Context, app: &mut Desktop, workspace: &Path) {
        let (Some(choice), Some(root)) = (&self.setup, &self.group.parent_path) else {
            return;
        };
        let key = scripts::group_key(&self.group.id);
        let reviewed = &mut app.settings.setup_scripts;
        reviewed.remove(&key);
        if choice.trust && choice.run {
            reviewed.insert(key, choice.script.clone());
        }
        if choice.run {
            let group = Project {
                name: self.group.name.clone(),
                path: root.clone(),
                kind: ProjectKind::Folder,
            };
            let variables = group.script_variables(workspace);
            let variables = variables.map(|(name, value)| (name.into(), value)).to_vec();
            let script = choice.script.clone();
            app.start_script_terminal(ctx, workspace, root, "Setup", script, variables);
        }
    }

    pub(super) fn submit(self, ctx: &egui::Context, app: &mut Desktop) -> io::Result<()> {
        let result = self.register(ctx, app);
        if result.is_err() {
            app.prompt = Some(Prompt::Folder(Box::new(self)));
        }
        result
    }
}

impl Desktop {
    pub(crate) fn folder_group(&self, project: &Project) -> Option<&Group> {
        self.groups
            .iter()
            .find(|group| group.projects.contains(&project.path))
    }

    pub(super) fn folder_form(&self, group: &Group) -> FolderForm {
        // The setup is a shell script, read here so that what runs is what was shown.
        let setup =
            cfg!(unix).then(|| scripts::GroupSetup::read(&self.store, &self.settings, &group.id));
        FolderForm {
            group: group.clone(),
            path: String::new(),
            name: String::new(),
            setup: setup.flatten().and_then(|setup| setup.choice()),
        }
    }

    pub(super) fn new_folder_in(&mut self, group: &str) {
        if let Some(group) = self.groups.iter().find(|g| g.id == group) {
            let form = self.folder_form(group);
            self.error = None;
            self.prompt = Some(Prompt::Folder(Box::new(form)));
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
        fs::write(base.join("orca.yaml"), "scripts:\n  setup: echo ready\n")?;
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
        // Not in the folder that was typed.
        let place = format!("Setup runs in {}.", base.display());
        assert_eq!(h.query_by_label(&place).is_some(), cfg!(unix));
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

    /// The script comes with a folder that can be a clone.
    #[cfg(unix)]
    #[test]
    fn a_group_s_setup_runs_in_its_folder_only_once_it_was_agreed_to() -> io::Result<()> {
        use ruca_sessions::State;
        use std::time::{Duration, Instant};
        let tmp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(tmp.path())?;
        let store = Store::new(root.join("state"));
        let base = root.join("group");
        for folder in ["one", "two", "three"] {
            fs::create_dir_all(base.join(folder))?;
        }
        let script = r#"printf '<%s>' "$PWD" "$ORCA_ROOT_PATH" "$ORCA_WORKTREE_PATH""#;
        let yaml = |script: &str| {
            let text = format!("scripts:\n  setup: |\n    {script}\n");
            fs::write(base.join("orca.yaml"), text)
        };
        yaml(script)?;
        let group = store.create_group("Group", None, Some(&base))?;
        let mut app = Desktop::new(store)?;
        let ctx = egui::Context::default();
        let form = |app: &mut Desktop, folder: &str| {
            app.new_folder_in(&group.id);
            let Some(Prompt::Folder(mut form)) = app.prompt.take() else {
                panic!("no form")
            };
            form.path = folder.into();
            form
        };
        let first = form(&mut app, "one");
        let choice = first.setup.as_ref().unwrap();
        assert_eq!((&*choice.script, choice.run), (script, false));
        first.submit(&ctx, &mut app)?;
        assert!(app.session_starts.is_empty());

        let mut second = form(&mut app, "two");
        let choice = second.setup.as_mut().unwrap();
        (choice.run, choice.trust) = (true, true);
        second.submit(&ctx, &mut app)?;
        assert_eq!(app.session_starts.len(), 1);
        let two = base.join("two");
        let deadline = Instant::now() + Duration::from_secs(90);
        let ended = loop {
            let rows = app.sessions.list()?;
            if let Some(row) = rows.iter().find(|row| row.state == State::Exited) {
                break row.id;
            }
            assert!(Instant::now() < deadline, "{rows:?}");
            std::thread::sleep(Duration::from_millis(20));
        };
        let transcript = app.sessions.open(ended)?.transcript()?;
        let (base, two) = (base.display(), two.display());
        assert_eq!(
            ruca_sessions::plain_transcript(&transcript),
            format!("<{base}><{base}><{two}>")
        );
        // Trusted from then on, as the text it was.
        assert!(form(&mut app, "three").setup.unwrap().run);
        yaml("echo other")?;
        assert!(!form(&mut app, "three").setup.unwrap().run);
        Ok(())
    }
}
