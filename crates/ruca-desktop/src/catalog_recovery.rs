//! The way out when the file with the registered projects cannot be read: say so, and let
//! the user restore its backup or start with an empty list.
use crate::{Desktop, controls, egui, job::Job, navigation::Navigation, offered, toast};
use ruca_workspace::{CatalogTrouble, CatalogVersion, UNREADABLE_CATALOG, program::RESTART};
use std::path::PathBuf;

const NOTICE: &str = "project-list-unreadable";
const REVIEW: &str = "Review recovery";

#[derive(Default)]
pub(crate) struct Recovery {
    trouble: Option<CatalogTrouble>,
    looking: Option<Job<Option<CatalogTrouble>>>,
    repairing: Option<Job<PathBuf>>,
    open: bool,
    /// Restore this backup, or start empty.
    choice: Option<Option<CatalogVersion>>,
    failed: Option<String>,
}

impl Recovery {
    pub(crate) fn unreadable(&self) -> bool {
        self.trouble.is_some()
    }

    /// Look at the file again and open the dialog on what is there now.
    pub(crate) fn review(&mut self, ctx: &egui::Context, store: &ruca_workspace::Store) {
        self.open = true;
        self.failed = None;
        self.look(ctx, store);
    }

    fn look(&mut self, ctx: &egui::Context, store: &ruca_workspace::Store) {
        if self.looking.is_none() && self.repairing.is_none() {
            let store = store.clone();
            self.looking = Some(Job::start(ctx, move || Ok(store.catalog_trouble())));
        }
    }
}

impl Desktop {
    pub(crate) fn catalog_recovery(&mut self, ctx: &egui::Context) {
        // A form shows its own error. Any other failed read or save of the list ends here.
        if self.form.is_none()
            && self.prompt.is_none()
            && self
                .error
                .as_ref()
                .is_some_and(|e| e.contains(UNREADABLE_CATALOG))
        {
            self.error = None;
            self.catalog_recovery.look(ctx, &self.store);
        }
        if toast::acted(ctx, NOTICE) {
            self.catalog_recovery.review(ctx, &self.store);
        }
        if let Some(done) = self.catalog_recovery.repairing.as_ref().and_then(Job::poll) {
            self.catalog_recovery.repairing = None;
            match done {
                Ok(kept) => {
                    let name = kept.file_name().unwrap_or_default().display();
                    toast::info(
                        ctx,
                        format!("Project list repaired. The unreadable file was kept as {name}."),
                    );
                }
                Err(e) => self.catalog_recovery.failed = Some(e.to_string()),
            }
            self.catalog_recovery.look(ctx, &self.store);
        }
        // Reading the list again waits for a navigation that is under way.
        if self.next.is_none()
            && let Some(Ok(found)) = self.catalog_recovery.looking.as_ref().and_then(Job::poll)
        {
            self.catalog_recovery.looking = None;
            self.catalog_recovery.choice = None;
            self.catalog_recovery.trouble = found;
            if self.catalog_recovery.unreadable() {
                toast::card(
                    ctx,
                    NOTICE,
                    "Ruca cannot read its project list",
                    "Your project folders, worktrees and chats are not affected.",
                    Some((REVIEW.into(), NOTICE)),
                    toast::Card::default(),
                    f64::INFINITY,
                );
            } else {
                toast::dismiss(ctx, NOTICE);
                if let Some(failed) = self.catalog_recovery.failed.take() {
                    toast::info(ctx, format!("{failed} The list can be read again."));
                }
                self.catalog_recovery.open = false;
                self.reload_catalog();
            }
        }
        self.catalog_dialog(ctx);
    }

    /// Take up everything the window reads from the catalog when it opens.
    fn reload_catalog(&mut self) {
        self.agent_preferences = self.store.agent_preferences().unwrap_or_default();
        self.agents = offered(&self.installed_agents, &self.agent_preferences);
        self.appearance = None;
        if self.workspace.is_none() {
            self.open_selected();
        } else {
            // Asks about unsaved files first.
            self.next = Some(Navigation::Refresh);
        }
    }

    fn catalog_dialog(&mut self, ctx: &egui::Context) {
        let recovery = &mut self.catalog_recovery;
        let Some(trouble) = recovery.trouble.as_ref().filter(|_| recovery.open) else {
            return;
        };
        let busy = recovery.repairing.is_some() || recovery.looking.is_some();
        let (mut close, mut again, mut repair, mut restart) = (false, false, None, false);
        let modal = egui::Modal::new("project-list-recovery".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ui.ctx().screen_rect().width() - 64.).clamp(200., 470.));
                ui.heading("Ruca cannot read its project list");
                let choice = &mut recovery.choice;
                controls::dialog_body(ui, 135., |ui| {
                    ui.monospace(trouble.path.display().to_string());
                    ui.label(&trouble.reason);
                    ui.label("Your project folders, worktrees and chats are not affected.");
                    if let Some(failed) = &recovery.failed {
                        ui.colored_label(ui.visuals().error_fg_color, failed);
                    }
                    ui.add_space(8.);
                    if trouble.damaged.is_some() {
                        ui.add_enabled_ui(!busy, |ui| {
                            if let Some(backup) = &trouble.backup {
                                let zone = jiff::tz::TimeZone::system();
                                let at = jiff::Timestamp::try_from(backup.replaced_at)
                                    .map(|at| at.to_zoned(zone).strftime("%b %-d, %Y, %H:%M"))
                                    .map_or_else(|_| "an unknown time".into(), |at| at.to_string());
                                let count = match backup.projects {
                                    1 => "1 project".to_owned(),
                                    n => format!("{n} projects"),
                                };
                                ui.radio_value(
                                    choice,
                                    Some(Some(backup.version)),
                                    format!("Restore the backup from {at} ({count})"),
                                );
                                ui.weak("Changes made after that are missing from it.");
                            } else {
                                ui.weak("No readable backup is available.");
                            }
                            ui.radio_value(choice, Some(None), "Start with an empty list");
                            ui.weak("Groups, project settings, remote hosts, account names and agent preferences are in this file too and start over. Plugins start turned off. The next change you make replaces the backup.");
                            ui.add_space(4.);
                            ui.label("The unreadable file stays beside the new one under another name.");
                        });
                    }
                });
                ui.add_space(8.);
                ui.horizontal_wrapped(|ui| {
                    close = ui.button("Cancel").clicked();
                    again = ui
                        .add_enabled(!busy, egui::Button::new("Check again"))
                        .clicked();
                    if let Some(damaged) = trouble.damaged
                        && ui
                            .add_enabled(
                                !busy && choice.is_some(),
                                egui::Button::new("Repair project list"),
                            )
                            .clicked()
                    {
                        repair = choice.map(|backup| (damaged, backup));
                    }
                    restart = trouble.reason.contains(RESTART)
                        && controls::primary_button(ui, !busy, RESTART).clicked();
                });
            });
        if let Some((damaged, backup)) = repair {
            recovery.failed = None;
            let store = self.store.clone();
            recovery.repairing = Some(Job::start(ctx, move || {
                store.repair_catalog(damaged, backup)
            }));
        } else if again {
            recovery.review(ctx, &self.store);
        } else if close || restart || modal.should_close() {
            recovery.open = false;
        }
        if restart && self.next.is_none() {
            self.next = Some(Navigation::Restart);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, tests::window};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::{fs, io, path::Path};

    type Window = Harness<'static, Desktop>;

    fn wait(h: &mut Window, done: impl Fn(&Window) -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while !done(h) {
            assert!(
                std::time::Instant::now() < until,
                "the window never got there"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.run_steps(2);
        }
        h.run_steps(3);
    }

    fn click(h: &mut Window, label: &str) {
        // The buttons wait for the look at the list.
        crate::job::calm::settle(h);
        let at = h.get_by_label(label).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.run_steps(1);
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
        h.run_steps(2);
    }

    /// A window that opens on a profile whose list was replaced by `list`.
    fn opened_on(root: &Path, list: &[u8]) -> io::Result<Window> {
        let folder = root.join("project");
        fs::create_dir(&folder)?;
        fs::write(folder.join("notes"), "local-only")?;
        let store = Store::new(root.join("state"));
        store.add(&folder)?;
        // The second save keeps the first as the backup.
        store.set_plugin_system_enabled(false)?;
        fs::write(root.join("state/projects.json"), list)?;
        let app = Desktop::new(store)?;
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        wait(&mut h, |h| h.state().catalog_recovery.unreadable());
        Ok(h)
    }

    #[test]
    fn a_damaged_list_is_restored_from_its_backup_without_a_restart() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = opened_on(tmp.path(), b"broken")?;
        assert!(h.state().projects.is_empty() && h.state().error.is_none());
        assert!(h.query_by_label("No projects yet.").is_none());
        h.state_mut().catalog_recovery.open = true;
        h.run_steps(3);
        click(&mut h, "Repair project list");
        assert!(h.state().catalog_recovery.repairing.is_none());
        let backup = h.state().catalog_recovery.trouble.as_ref().unwrap();
        assert_eq!(backup.backup.as_ref().unwrap().projects, 1);
        let label = h
            .get_by_label_contains("Restore the backup from")
            .rect()
            .center();
        assert!(h.ctx.screen_rect().contains(label));
        h.get_by_label_contains("Restore the backup from").click();
        h.run_steps(3);
        click(&mut h, "Repair project list");
        wait(&mut h, |h| h.state().workspace.is_some());
        assert_eq!(h.state().projects.len(), 1);
        assert!(!h.state().catalog_recovery.unreadable());
        assert!(!toast::showing(&h.ctx, NOTICE));
        let notes = tmp.path().join("project/notes");
        assert_eq!(fs::read_to_string(notes)?, "local-only");
        Ok(())
    }

    #[test]
    fn a_list_repaired_elsewhere_during_the_review_is_left_alone() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = opened_on(tmp.path(), b"broken")?;
        let state = tmp.path().join("state");
        h.state_mut().catalog_recovery.open = true;
        h.run_steps(3);
        click(&mut h, "Start with an empty list");
        let good = fs::read(state.join("projects.backup.json"))?;
        fs::write(state.join("projects.json"), &good)?;
        click(&mut h, "Repair project list");
        wait(&mut h, |h| h.state().workspace.is_some());
        assert_eq!(h.state().projects.len(), 1);
        assert!(h.query_by_label_contains("Nothing was replaced").is_some());
        assert_eq!(h.state().store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_list_from_a_newer_ruca_offers_no_repair() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let newer = br#"{"version": 2, "projects": []}"#;
        let mut h = opened_on(tmp.path(), newer)?;
        h.state_mut().catalog_recovery.open = true;
        h.run_steps(3);
        assert!(h.query_by_label_contains("Update Ruca").is_some());
        assert!(h.query_by_label("Start with an empty list").is_none());
        assert!(h.query_by_label("Repair project list").is_none());
        assert_eq!(fs::read(tmp.path().join("state/projects.json"))?, newer);

        // The newer Ruca is installed already.
        assert!(h.query_by_label(RESTART).is_none());
        let trouble = h.state_mut().catalog_recovery.trouble.as_mut().unwrap();
        trouble.reason = "Ruca was updated while it was open. Restart Ruca to open it.".into();
        h.run_steps(2);
        let at = h.get_by_label(RESTART).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.run_steps(1);
        let mut closes = false;
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
            let mut output = h.output().viewport_output.values();
            closes |= output.any(|o| o.commands.contains(&egui::ViewportCommand::Close));
        }
        assert!(closes && !h.state().catalog_recovery.open);
        Ok(())
    }

    #[test]
    fn a_list_that_breaks_while_the_window_is_open_keeps_unsaved_edits() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut h = window(tmp.path())?;
        h.state_mut().settings.autosave = false;
        h.state_mut().next = Some(Navigation::File("notes".into()));
        h.run_steps(4);
        h.state_mut().explorer.as_mut().unwrap().documents[0].text = "unsaved".into();
        let list = tmp.path().join("state/projects.json");
        let good = fs::read(&list)?;
        fs::write(&list, b"broken")?;
        let workspace = h.state().workspace.clone().unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().add_project(&ctx, workspace);
        wait(&mut h, |h| h.state().catalog_recovery.unreadable());
        assert_eq!(h.state().projects.len(), 1);
        fs::write(&list, good)?;
        click(&mut h, REVIEW);
        wait(&mut h, |h| !h.state().catalog_recovery.unreadable());
        h.get_by_label("Unsaved Changes");
        assert!(h.state().has_edits());
        Ok(())
    }
}
