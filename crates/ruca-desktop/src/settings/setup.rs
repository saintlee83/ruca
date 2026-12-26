//! Project setup is a local preference. Suggestions are inert text and
//! a remembered approval applies only to the exact reviewed script.
use crate::{
    Desktop, Project, ProjectKind, SetupChoice, Store, controls, egui, job::Job, state::Settings,
    theme,
};
use ruca_workspace::repo_hooks::{CommandText, Hooks};
use serde_json::Value;
use std::io;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Policy {
    #[default]
    Ask,
    Always,
    Never,
}

#[derive(Default)]
pub(crate) struct Editor {
    shared: Option<String>,
    local: Option<String>,
    policy: Policy,
    wait: bool,
    error: Option<String>,
    suggestions: Option<Vec<Value>>,
    pending: Option<Job<Vec<Value>>>,
    selected: usize,
    pub(super) dirty: bool,
    /// The archive script of the project's orca.yaml, shown beside the setup.
    pub(super) archive: Option<CommandText>,
}

impl Editor {
    pub(crate) fn read(store: &Store, settings: &Settings, project: &Project) -> Self {
        if project.kind != ProjectKind::Git {
            return Self::default();
        }
        let hooks = store.repo_hooks(project, None);
        Self::with(hooks.map_err(|e| e.to_string()), settings, project)
    }

    fn with(hooks: Result<Hooks, String>, settings: &Settings, project: &Project) -> Self {
        let key = project.path.to_string_lossy();
        let mut editor = Self {
            local: settings.local_setup.get(key.as_ref()).cloned(),
            wait: !settings.parallel_setup.contains(key.as_ref()),
            ..Default::default()
        };
        match hooks {
            Ok(hooks) => {
                editor.shared = hooks.setup.map(|s| s.content);
                editor.archive = hooks.archive;
            }
            Err(error) => editor.error = Some(error),
        }
        editor.policy = if settings.skip_setup.contains(key.as_ref()) {
            Policy::Never
        } else if editor.script().is_some_and(|script| {
            settings
                .setup_scripts
                .get(key.as_ref())
                .is_some_and(|r| r == script)
        }) {
            Policy::Always
        } else {
            Policy::Ask
        };
        editor
    }

    fn script(&self) -> Option<&str> {
        self.local
            .as_deref()
            .or(self.shared.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    pub(crate) fn choice(&self) -> Option<SetupChoice> {
        if self.policy == Policy::Never || self.validate().is_err() {
            return None;
        }
        let trusted = self.policy == Policy::Always;
        Some(SetupChoice {
            script: self.script()?.to_owned(),
            source: if self.local.is_some() {
                "local settings"
            } else {
                "orca.yaml"
            },
            run: trusted,
            trust: trusted,
            wait: self.wait,
            seen: false,
        })
    }

    fn changed(&mut self) {
        self.dirty = true;
        if self.policy == Policy::Always {
            self.policy = Policy::Ask;
        }
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        if let Some(script) = &self.local
            && (script.trim().is_empty() || script.len() > 64 * 1024 || script.contains('\0'))
        {
            return Err(io::Error::other(
                "Enter a local setup script of up to 64 KiB or choose the repository script.",
            ));
        }
        if self.policy == Policy::Always && self.script().is_none() {
            return Err(io::Error::other(
                "Review a setup script before allowing it to run.",
            ));
        }
        Ok(())
    }

    /// What a save takes along. The page is unsaved again with its next edit.
    pub(super) fn submit(&mut self) -> Self {
        Self {
            shared: self.shared.clone(),
            local: self.local.clone(),
            policy: self.policy,
            wait: self.wait,
            dirty: std::mem::take(&mut self.dirty),
            ..Default::default()
        }
    }

    pub(crate) fn apply(&mut self, settings: &mut Settings, project: &Project) {
        if !self.dirty || project.kind != ProjectKind::Git || self.validate().is_err() {
            return;
        }
        let key = project.path.to_string_lossy().into_owned();
        settings.setup_scripts.remove(&key);
        settings.local_setup.remove(&key);
        settings.skip_setup.remove(&key);
        settings.parallel_setup.remove(&key);
        if let Some(ref local) = self.local {
            settings.local_setup.insert(key.clone(), local.clone());
        }
        if !self.wait {
            settings.parallel_setup.insert(key.clone());
        }
        match self.policy {
            Policy::Always => {
                settings
                    .setup_scripts
                    .insert(key, self.script().unwrap().to_owned());
            }
            Policy::Never => {
                settings.skip_setup.insert(key);
            }
            Policy::Ask => {}
        }
        self.dirty = false;
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, store: &Store, project: &Project) {
        let p = theme::palette(ui.ctx());
        ui.weak("Applies to new worktrees in this desktop profile. Saving keeps the repository files unchanged.");
        let mut local = self.local.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut local, false, "Repository script");
            ui.selectable_value(&mut local, true, "Local script");
        });
        if local != self.local.is_some() {
            self.local = local.then(|| self.shared.clone().unwrap_or_default());
            self.changed();
        }
        if let Some(text) = self.local.as_mut() {
            let field = ui.add(
                egui::TextEdit::multiline(text)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Enter commands to run in a new worktree…"),
            );
            ui.ctx()
                .accesskit_node_builder(field.id, |node| node.set_label("Local setup script"));
            if field.changed() {
                self.changed();
            }
        } else if let Some(text) = &self.shared {
            ui.weak("orca.yaml");
            script_preview(ui, "shared-setup", text);
        } else {
            ui.weak("No setup script in orca.yaml.");
        }
        ui.horizontal_wrapped(|ui| {
            let loading = self.pending.is_some();
            if ui
                .add_enabled(!loading, egui::Button::new("Find setup suggestions"))
                .clicked()
            {
                let store = store.clone();
                let path = project.path.clone();
                self.selected = 0;
                self.error = None;
                self.suggestions = None;
                self.pending = Some(Job::start(ui.ctx(), move || store.setup_imports(&path)));
            }
            if loading {
                ui.spinner();
            }
        });
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match result {
                Ok(rows) => self.suggestions = Some(rows),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(p.destructive, error);
        }
        if let Some(rows) = &self.suggestions {
            if rows.is_empty() {
                ui.weak("No setup suggestions found.");
            } else {
                let name = |index: usize| {
                    rows[index]["label"]
                        .as_str()
                        .unwrap_or("Project configuration")
                };
                let chooser = egui::ComboBox::from_id_salt("suggested-script")
                    .selected_text(name(self.selected))
                    .show_ui(ui, |ui| {
                        for index in 0..rows.len() {
                            ui.selectable_value(&mut self.selected, index, name(index));
                        }
                    });
                controls::name(&chooser.response, "Setup suggestion");
                let row = &rows[self.selected];
                for (key, prefix) in [("files", "From"), ("unsupportedFields", "Skipped")] {
                    let text = row[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    if !text.is_empty() {
                        ui.weak(format!("{prefix} · {text}"));
                    }
                }
                if let Some(script) = row["setup"].as_str() {
                    script_preview(ui, "suggested-setup", script);
                    if controls::ghost_button(ui, true, "Use as local script").clicked() {
                        self.local = Some(script.to_owned());
                        self.changed();
                        self.suggestions = None;
                    }
                }
            }
        }
        ui.add_space(6.);
        ui.label("Run setup");
        let before = self.policy;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.policy, Policy::Ask, "Ask each time");
            let available = self.script().is_some();
            ui.add_enabled_ui(available, |ui| {
                ui.selectable_value(&mut self.policy, Policy::Always, "Always for this script");
            });
            ui.selectable_value(&mut self.policy, Policy::Never, "Never");
        });
        self.dirty |= self.policy != before;
        if self.policy != Policy::Never {
            self.dirty |= ui.checkbox(&mut self.wait, "Wait before agent").changed();
        }
        if !cfg!(unix) {
            ui.weak("Setup requires a POSIX shell on this host.");
        }
        if let Err(error) = self.validate() {
            ui.colored_label(p.destructive, error.to_string());
        }
    }
}

impl Desktop {
    /// Of a bare repository as the listing read it off the UI thread, since that takes Git.
    pub(crate) fn setup_editor(&self, project: &Project) -> Editor {
        let listing = self.listings.get(&project.path);
        match listing.and_then(|listing| listing.bare.clone()) {
            Some(hooks) => Editor::with(hooks, &self.settings, project),
            // Before the first listing it is read here.
            None => Editor::read(&self.store, &self.settings, project),
        }
    }
}

/// The script as it has to be read before it may run: a character that hides something shows its
/// code. Whether there is more of it than the box shows at once.
pub(crate) fn script_preview(ui: &mut egui::Ui, id: &str, script: &str) -> bool {
    let script = crate::chat::hidden::reveal(script);
    let area = egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(120.)
        .show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(script).font(theme::mono(12.))).wrap());
        });
    area.content_size.y > area.inner_rect.height()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Form, configure_style};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::{
        fs,
        path::Path,
        process::Command,
        time::{Duration, Instant},
    };

    fn project(root: &Path) -> io::Result<(Store, Project)> {
        let repo = root.join("repo");
        fs::create_dir(&repo)?;
        let out = Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q", "-b", "main"])
            .output()?;
        assert!(out.status.success());
        fs::write(
            repo.join("orca.yaml"),
            "scripts:\n  setup: 'echo shared'\n  archive: 'echo bye'\n",
        )?;
        fs::write(repo.join("package.json"), "{}")?;
        fs::write(repo.join("package-lock.json"), "{}")?;
        let store = Store::new(root.join("profile"));
        let p = store.add(&repo)?;
        Ok((store, p))
    }

    #[test]
    fn suggestions_are_inert_until_selected_and_locally_approved() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (store, project) = project(tmp.path())?;
        let mut prefs: Settings = serde_json::from_str("{}")?;
        let editor = Editor::read(&store, &prefs, &project);
        assert_eq!(editor.archive.as_ref().unwrap().content, "echo bye");
        let show = project.clone();
        let data = store.clone();
        let mut h = Harness::builder()
            .with_size(egui::vec2(820., 920.))
            .build_ui_state(move |ui, e: &mut Editor| e.show(ui, &data, &show), editor);
        configure_style(&h.ctx);
        h.run_steps(3);
        h.get_by_label("Find setup suggestions").click();
        let deadline = Instant::now() + Duration::from_secs(15);
        while h.query_by_label("Use as local script").is_none() {
            h.run_steps(3);
            assert!(Instant::now() < deadline, "{:?}", h.state().error);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(h.state().script(), Some("echo shared"));
        h.get_by_label("Use as local script").click();
        h.run_steps(3);
        assert_eq!(h.state().script(), Some("npm install"));
        assert!(!h.state().choice().unwrap().run);
        assert!(prefs.local_setup.is_empty());
        h.get_by_label("Always for this script").click();
        h.run_steps(2);
        h.get_by_label("Wait before agent").click();
        h.run_steps(3);
        h.state_mut().apply(&mut prefs, &project);
        let prefs: Settings = serde_json::from_str(&serde_json::to_string(&prefs)?)?;
        let choice = Editor::read(&store, &prefs, &project).choice().unwrap();
        assert!(choice.run && choice.trust && !choice.wait);
        assert_eq!(choice.source, "local settings");
        assert_eq!(choice.script, "npm install");
        assert!(!project.path.join("node_modules").exists());
        assert_eq!(
            fs::read_to_string(project.path.join("orca.yaml"))?,
            "scripts:\n  setup: 'echo shared'\n  archive: 'echo bye'\n"
        );
        Ok(())
    }

    #[test]
    fn changed_local_or_shared_commands_do_not_inherit_trust_and_never_is_explicit()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (store, p) = project(tmp.path())?;
        let mut app = Desktop::new(store)?;
        let mut editor = Editor::read(&app.store, &app.settings, &p);
        editor.policy = Policy::Always;
        editor.dirty = true;
        editor.apply(&mut app.settings, &p);
        let choice = |app: &mut Desktop| {
            app.open_worktree_form_with_shell(Some(p.clone()), true);
            let Some(Form::Worktree { setup, .. }) = app.form.take() else {
                panic!("Missing form")
            };
            setup
        };
        assert!(choice(&mut app).unwrap().run);
        fs::write(
            p.path.join("orca.yaml"),
            "scripts:\n  setup: echo changed\n",
        )?;
        assert!(!choice(&mut app).unwrap().run);
        editor.local = Some("custom".into());
        editor.changed();
        editor.apply(&mut app.settings, &p);
        let local = choice(&mut app).unwrap();
        assert!(!local.run);
        assert_eq!(local.script, "custom");
        editor.policy = Policy::Never;
        editor.dirty = true;
        editor.apply(&mut app.settings, &p);
        assert!(choice(&mut app).is_none());
        editor.local = Some(" ".into());
        assert!(editor.validate().is_err());
        editor.local = Some("x".repeat(65537));
        assert!(editor.validate().is_err());
        Ok(())
    }
}
