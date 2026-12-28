//! A new workspace gets one shell after the window has settled navigation and
//! explicit launch requests. A workspace with a saved strip keeps that strip.

use crate::{Desktop, egui};
use ruca_sessions::Uuid;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

impl Desktop {
    pub(crate) fn opening_terminal(&self, workspace: &Path) -> bool {
        if self.fills_first(workspace) {
            return true;
        }
        self.benches.get(workspace).is_some_and(|tabs| {
            tabs.initial_shell
                || self.session_starts.iter().any(|launch| {
                    launch.workspace == workspace && launch.target.index(tabs).is_some()
                })
        })
    }

    pub(crate) fn activate_initial_terminal(
        &mut self,
        ctx: &egui::Context,
        launch: impl FnOnce(&mut Self, &egui::Context, PathBuf, Vec<OsString>, Option<(Uuid, bool)>),
    ) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let being_made = self.creations().any(|job| !job.progress.before_checkout());
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        if !tabs.initial_shell {
            return;
        }
        if !tabs.list.is_empty()
            || self
                .session_starts
                .iter()
                .any(|job| job.workspace == *workspace)
        {
            tabs.initial_shell = false;
            return;
        }
        // A launch elsewhere delays this request. It does not consume it.
        if !self.session_starts.is_empty()
            // One that still waits for a server can take long.
            || being_made
            || self.next.is_some()
            // The folder of this launch, which opens instead.
            || !self.adding.jobs.is_empty()
            || self.explorer.is_none()
            || ctx.input(|i| i.viewport().close_requested())
        {
            return;
        }
        tabs.initial_shell = false;
        // An empty command asks the regular terminal launcher for the configured shell.
        launch(self, ctx, workspace.clone(), vec![], None);
        // The configured shell can be rejected before the worker is started.
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Launch, Page, Store, Tab, job::Job, navigation::Navigation};
    use std::{fs, io};

    fn project(root: &Path) -> io::Result<Store> {
        let folder = root.join("project");
        fs::create_dir(&folder)?;
        fs::write(folder.join("notes"), "unchanged")?;
        let store = Store::new(root.join("profile"));
        store.add(&folder)?;
        Ok(store)
    }

    // Capture the same request the native window hands to Desktop::start_terminal.
    fn request(app: &mut Desktop, ctx: &egui::Context) -> Option<PathBuf> {
        let mut sent = None;
        app.activate_initial_terminal(ctx, |_, _, workspace, argv, beside| {
            assert!(argv.is_empty() && beside.is_none());
            sent = Some(workspace);
        });
        sent
    }

    #[test]
    fn a_first_visit_requests_one_default_shell_even_when_settings_opens() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = project(root.path())?;
        let app = Desktop::new(store)?;
        let workspace = app.workspace.clone().unwrap();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&harness.ctx);
        harness.run_steps(2);
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        assert!(app.benches[&workspace].list.is_empty());
        assert!(
            !app.snapshot(&ctx)
                .workspaces
                .contains_key(workspace.to_str().unwrap())
        );
        app.open_settings(&ctx, None);
        assert_eq!(request(app, &ctx), Some(workspace.clone()));
        assert_eq!(app.page, Page::Settings);
        assert_eq!(request(app, &ctx), None);
        app.select_workspace(workspace);
        assert_eq!(request(app, &ctx), None);
        Ok(())
    }

    #[test]
    fn a_fresh_git_workspace_starts_without_a_changes_tab() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let repo = ruca_workspace::canonical_path(root.path())?.join("repo");
        fs::create_dir(&repo)?;
        let git = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q", "-b", "main"])
            .output()?;
        assert!(git.status.success());
        let store = Store::new(root.path().join("profile"));
        let workspace = store.add(&repo)?.path;
        let mut app = Desktop::new(store)?;
        assert!(app.is_git());
        assert!(app.benches[&workspace].list.is_empty());
        assert_eq!(
            request(&mut app, &egui::Context::default()),
            Some(workspace)
        );
        Ok(())
    }

    #[test]
    fn a_busy_launcher_preserves_the_other_workspaces_request() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = project(root.path())?;
        let mut app = Desktop::new(store.clone())?;
        let first = app.project.clone().unwrap();
        let second = root.path().join("second");
        fs::create_dir(&second)?;
        let second = store.add(&second)?;
        let ctx = egui::Context::default();
        // An explicit worktree command is already starting. No terminal is run in this test.
        app.session_starts.push(Launch {
            workspace: first.path.clone(),
            target: crate::workbench::LaunchTarget::Tab(Uuid::new_v4()),
            replaces: false,
            source: None,
            resumes: None,
            title: Some("Agent".to_owned()),
            quick: None,
            review_notes: None,
            taken: None,
            result: Job::start(&ctx, || Err(io::Error::other("test launch"))),
        });
        app.select_project(Some(second.clone()), None);
        assert_eq!(request(&mut app, &ctx), None);
        assert!(
            !app.snapshot(&ctx)
                .workspaces
                .contains_key(second.path.to_str().unwrap())
        );
        app.select_project(Some(first), None);
        assert_eq!(request(&mut app, &ctx), None);
        app.session_starts.clear();
        assert_eq!(request(&mut app, &ctx), None);
        app.select_project(Some(second.clone()), None);
        assert_eq!(request(&mut app, &ctx), Some(second.path));
        assert_eq!(request(&mut app, &ctx), None);
        Ok(())
    }

    #[test]
    fn a_folder_that_is_still_being_added_goes_before_a_shell_elsewhere() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(project(root.path())?)?;
        let ctx = egui::Context::default();
        let first = app.workspace.clone().unwrap();
        let second = root.path().join("second");
        fs::create_dir(&second)?;
        app.add_project(&ctx, second);
        assert_eq!(request(&mut app, &ctx), None);
        while !app.adding.jobs.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.finish_adding(&ctx);
        }
        assert_ne!(app.workspace, Some(first));
        assert_eq!(request(&mut app, &ctx), app.workspace);
        Ok(())
    }

    #[test]
    fn closing_the_only_explicit_tab_keeps_an_empty_strip_after_restart() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = project(root.path())?;
        let mut app = Desktop::new(store.clone())?;
        let ctx = egui::Context::default();
        let workspace = app.workspace.clone().unwrap();
        app.benches.get_mut(&workspace).unwrap().reveal(Tab::Chat);
        app.close_or_ask(&workspace, 0);
        assert_eq!(request(&mut app, &ctx), None);
        app.save_state(&ctx);
        let mut reopened = Desktop::new(store)?;
        assert!(reopened.benches[&workspace].list.is_empty());
        assert_eq!(request(&mut reopened, &ctx), None);
        Ok(())
    }

    #[test]
    fn a_dirty_file_and_its_restored_tab_keep_the_workspace() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = project(root.path())?;
        let mut app = Desktop::new(store.clone())?;
        let ctx = egui::Context::default();
        app.next = Some(Navigation::File("notes".into()));
        assert_eq!(request(&mut app, &ctx), None);
        app.finish_navigation(&ctx);
        app.explorer.as_mut().unwrap().documents[0].text.push('!');
        assert_eq!(request(&mut app, &ctx), None);
        assert!(app.has_edits());
        app.save_state(&ctx);
        let mut reopened = Desktop::new(store)?;
        assert!(
            matches!(reopened.front_tab(), Some(Tab::File(path)) if path == Path::new("notes"))
        );
        assert_eq!(request(&mut reopened, &ctx), None);
        assert_eq!(
            fs::read_to_string(root.path().join("project/notes"))?,
            "unchanged"
        );
        Ok(())
    }

    #[test]
    fn an_unreadable_profile_cannot_trigger_a_fresh_shell() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = project(root.path())?;
        fs::write(store.profile_dir().join("desktop.json"), "{")?;
        let mut app = Desktop::new(store)?;
        assert!(app.save_locked);
        assert_eq!(request(&mut app, &egui::Context::default()), None);
        Ok(())
    }

    #[test]
    fn a_missing_configured_shell_is_reported_once() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Desktop::new(project(root.path())?)?;
        let ctx = egui::Context::default();
        let missing = root.path().join("no-such-shell").display().to_string();
        app.settings.terminal_shell = missing.clone();
        app.activate_initial_terminal(&ctx, Desktop::start_terminal);
        assert_eq!(
            app.error.take(),
            Some(format!("Shell not found: {missing}"))
        );
        assert!(app.session_starts.is_empty());
        assert_eq!(request(&mut app, &ctx), None);
        Ok(())
    }
}
