use super::{Desktop, Project, Tab, controls, egui};
use crate::job::Job;
use ruca_workspace::formatter::Formatter;
use std::io;
use std::path::PathBuf;

#[derive(Clone)]
pub(crate) struct FailedOpen {
    pub workspace: PathBuf,
    pub path: PathBuf,
    pub second: bool,
    pub previews: bool,
    pub why: String,
}

pub(crate) enum ChatTarget {
    Conversation(ruca_sessions::Uuid),
    Terminal(ruca_sessions::TerminalChat),
}

pub enum Navigation {
    Refresh,
    AddProject(PathBuf),
    Workspace(PathBuf),
    Created(Box<crate::creation::Created>),
    Attached(Box<crate::right_sidebar::folder::Visit>),
    /// A file handed over by the system, in another workspace.
    Launched(Box<crate::open_files::Found>),
    Linked(Box<(Project, crate::issues::workspaces::OpenTarget)>),
    /// Resume only after any edits in the originating workspace have been settled.
    ResumeConversation(
        PathBuf,
        ruca_sessions::Uuid,
        crate::workbench::agent_drop::SessionTarget,
    ),
    /// A session from an agent's own file: the workspace, the session's folder and command.
    ResumeTranscript(PathBuf, PathBuf, Vec<std::ffi::OsString>),
    Activity(PathBuf, Option<crate::activity::ThreadKey>),
    ChatActivity(PathBuf, ChatTarget),
    Bot(crate::bots::Visit),
    OpenTab(crate::sidebar::TabTarget),
    /// A workspace of any project.
    Open(Project, PathBuf),
    Directory(PathBuf),
    File(PathBuf),
    TerminalFile {
        workspace: PathBuf,
        second: bool,
        file: crate::terminal::Source,
    },
    /// Explicit file opens from a particular strip are permanent, not previews.
    FileInGroup {
        workspace: PathBuf,
        path: PathBuf,
        second: bool,
    },
    Reload,
    CloseFile {
        workspace: PathBuf,
        path: PathBuf,
    },
    Close,
    Restart,
    Recover(crate::state::Repair),
}

/// Orca's Default Markdown view, for a Markdown file opened afresh.
pub(crate) fn opens_rendered(settings: &crate::state::Settings, path: &std::path::Path) -> bool {
    settings.markdown_view == "preview"
        && crate::diff::preview_of(path) == Some(crate::diff::Preview::Markdown)
}

impl Desktop {
    pub fn has_edits(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|e| e.documents.iter().any(|d| d.dirty()))
    }

    pub fn save_file(&mut self) -> bool {
        if let Some(explorer) = &mut self.explorer
            && let Some(doc) = explorer.documents.get_mut(explorer.active)
            && let Err(error) = doc.check_save(&explorer.root)
        {
            self.error = Some(error.to_string());
            return false;
        }
        if self.request_markdown_name() {
            return false;
        }
        self.save_file_now()
    }

    /// Saves the file in front on its key or button: the window goes on while its project's
    /// formatter runs, and the file is saved after it.
    pub(crate) fn save_by_hand(&mut self, ctx: &egui::Context) {
        let Ok(Some((config, workspace, path, text))) = self.formats_file() else {
            self.save_file();
            return;
        };
        if self.request_markdown_name() {
            return;
        }
        let (root, file, typed) = (workspace.clone(), path.clone(), text.clone());
        let job = Job::start(ctx, move || {
            crate::format::format(&config, &root, &file, &typed)
        });
        self.formatting = Some((workspace, path, text, job));
    }

    pub(crate) fn finish_formatting(&mut self) {
        let Some(formatted) = self.formatting.as_ref().and_then(|(.., job)| job.poll()) else {
            return;
        };
        let Some((workspace, path, asked, _)) = self.formatting.take() else {
            return;
        };
        let Some(explorer) = &mut self.explorer else {
            return;
        };
        let at = explorer.documents.iter().position(|d| d.path == path);
        let Some(at) = at.filter(|_| self.workspace.as_ref() == Some(&workspace)) else {
            return;
        };
        let doc = &mut explorer.documents[at];
        // The answer is for the text the program was given. What was typed since is saved as
        // it is; edits that were let go stay so.
        let formatted = if doc.text == asked {
            formatted
        } else if doc.dirty() {
            Ok(None)
        } else {
            return;
        };
        if let Err(error) = doc.check_save(&explorer.root) {
            self.error = Some(error.to_string());
            return;
        }
        let active = std::mem::replace(&mut explorer.active, at);
        self.save_text(formatted);
        if let Some(explorer) = &mut self.explorer {
            explorer.active = active;
        }
    }

    pub(crate) fn save_file_now(&mut self) -> bool {
        let formatted = self.format_file();
        self.save_text(formatted)
    }

    fn save_text(&mut self, formatted: io::Result<Option<String>>) -> bool {
        let (text, unformatted) = match formatted {
            Ok(text) => (text, None),
            Err(err) => (None, Some(err)),
        };
        let crlf = self.save_line_endings();
        self.error = self
            .explorer
            .as_mut()
            .and_then(|e| e.save(self.settings.final_newline, crlf, text).err())
            .map(|e| e.to_string());
        let saved = self.error.is_none();
        if saved {
            self.review.invalidate();
            // A file its formatter refuses is saved as typed, and the window says why.
            self.error = unformatted.map(|e| format!("Saved without formatting: {e}."));
        }
        saved
    }

    pub(crate) fn save_line_endings(&self) -> Option<bool> {
        match self.settings.line_endings.as_str() {
            "lf" => Some(false),
            "crlf" => Some(true),
            _ => None,
        }
    }

    /// Runs the project's formatter, when it has one, over the file in front. Only a save
    /// by hand does this: text that changes under the cursor while typing is worse than
    /// text that waits for its formatting.
    fn format_file(&self) -> io::Result<Option<String>> {
        let Some((config, workspace, path, text)) = self.formats_file()? else {
            return Ok(None);
        };
        crate::format::format(&config, &workspace, &path, &text)
    }

    /// The project's formatter with the workspace, the path and the text of the file in front.
    fn formats_file(&self) -> io::Result<Option<(Formatter, PathBuf, PathBuf, String)>> {
        if !self.settings.format_on_save {
            return Ok(None);
        }
        let (Some(project), Some(workspace), Some(explorer)) =
            (&self.project, &self.workspace, &self.explorer)
        else {
            return Ok(None);
        };
        let Some(doc) = explorer.documents.get(explorer.active) else {
            return Ok(None);
        };
        let Some(config) = self.store.formatter(&project.path)? else {
            return Ok(None);
        };
        Ok(Some((
            config,
            workspace.clone(),
            doc.path.clone(),
            doc.text.clone(),
        )))
    }

    /// A menu owns the keyboard until its frame ends. Return it to the
    /// selected editor after dismissal, preserving that file's cursor.
    pub(crate) fn focus_opened_file(
        &self,
        ctx: &egui::Context,
        workspace: &std::path::Path,
        path: &std::path::Path,
    ) {
        if let Some(tabs) = self.benches.get(workspace)
            && matches!(tabs.front(),Some(Tab::File(p)) if p == path)
            && !self.previews.contains(path)
        {
            let id = tabs.editor_id(workspace, path);
            ctx.data_mut(|data| data.insert_temp(id.with("resume-source"), true));
            ctx.request_repaint();
        }
    }

    pub(crate) fn request_terminal_file(&mut self, file: crate::terminal::Source) {
        if let Some(workspace) = &self.workspace {
            self.next = Some(Navigation::TerminalFile {
                workspace: workspace.clone(),
                second: self.active_group(workspace),
                file,
            });
        }
    }

    pub(crate) fn open_document_in_group(
        &mut self,
        path: PathBuf,
        second: bool,
        previews: bool,
        read_only: bool,
    ) {
        self.page = crate::Page::Workbench;
        let Some(workspace) = &self.workspace else {
            return;
        };
        let tabs = self.benches.entry(workspace.clone()).or_default();
        // Show Beside has no second strip yet. Promote its visible tab
        // only after an open succeeds, including Retry and Open anyway.
        // An existing tab in the first group still belongs to that group.
        let reveal = |tabs: &mut crate::tabs::Tabs, tab: Tab| {
            if second
                && tabs.group.is_none()
                && let Some(side) = tabs.beside()
                && tabs.index_of(&tab.key()).is_none_or(|at| at == side)
            {
                tabs.move_to_group(side, true, false, false);
            }
            tabs.reveal_in_group(tab, second);
        };
        if crate::workbench::is_picture(&path) {
            reveal(tabs, Tab::Image(path));
            return;
        }
        let Some(e) = self.explorer.as_mut() else {
            return;
        };
        let fresh = !e.documents.iter().any(|d| d.path == path);
        let slot = tabs
            .preview
            .as_ref()
            .filter(|_| previews && fresh)
            .and_then(|old| {
                let index = tabs
                    .list
                    .iter()
                    .position(|tab| matches!(tab, Tab::File(p) if p == old))?;
                (tabs.in_group(index) == second && index >= tabs.pinned).then_some((index, old))
            });
        let opened = e.open_in_slot(path.clone(), slot.map(|(_, old)| old.as_path()), read_only);
        let replaced = matches!(opened, Ok(true));
        // Reusing a preview slot opens a different file, unlike a rename.
        if replaced && let Some((_, old)) = slot {
            tabs.hidden_front_matter.remove(old);
        }
        let slot = slot.map(|(index, _)| index);
        self.error = opened.err().map(|error| error.to_string());
        // Orca's choices for a file the editor refuses to show as text.
        if let Some(why) = self.error.as_ref().filter(|why| {
            !read_only && (why.contains("binary") || why.contains("UTF-") || why.contains("limit"))
        }) {
            // Orca's word for audio and video: played by the default app.
            let media = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                [
                    "mp3", "wav", "m4a", "aac", "flac", "ogg", "mp4", "mov", "m4v", "webm", "mkv",
                    "avi",
                ]
                .contains(&e.to_ascii_lowercase().as_str())
            });
            let why = if media {
                "Audio and video play in your default app.".to_owned()
            } else {
                why.clone()
            };
            self.open_failed = Some(FailedOpen {
                workspace: workspace.clone(),
                path,
                second,
                previews,
                why,
            });
            self.error = None;
        } else if self.error.is_none() {
            if fresh && opens_rendered(&self.settings, &path) {
                self.previews.insert(path.clone());
            }

            // Reuse the tab in place, even if it is the only tab in the strip.
            if previews && fresh {
                if !replaced && let Some(at) = tabs.diff_preview(second) {
                    tabs.replace_tab(at, Tab::File(path.clone()));
                    tabs.focus(at);
                    tabs.preview = Some(path);
                    return;
                }
                if replaced && let Some(at) = slot {
                    tabs.replace_tab(at, Tab::File(path.clone()));
                    tabs.focus(at);
                    tabs.preview = Some(path);
                    return;
                }
                tabs.preview = Some(path.clone());
            } else if !previews && tabs.preview.as_ref() == Some(&path) {
                tabs.preview = None;
            }
            reveal(tabs, Tab::File(path));
        }
    }

    pub fn finish_navigation(&mut self, ctx: &egui::Context) {
        let requested = ctx.input(|i| i.viewport().close_requested());
        // Let the transfer finish or roll back before closing this process or
        // starting its replacement. The queued close re-enters the normal path.
        // One worktree of a cleanup is deleted to its end too, and one being made is finished.
        if self.file_copy.pasting()
            || self.cleanup.deleting()
            || self.deleting_worktree()
            || self.finishes_checkout(ctx, requested)
        {
            if requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !matches!(
                    self.next,
                    Some(Navigation::Restart | Navigation::Recover(_))
                ) {
                    self.next = Some(Navigation::Close);
                }
            }
            if matches!(
                self.next,
                Some(Navigation::Close | Navigation::Restart | Navigation::Recover(_))
            ) {
                return;
            }
        }
        if requested {
            let dirty = self.has_edits();
            #[cfg(target_os = "macos")]
            if !dirty {
                self.window_close.accept(ctx);
            }
            if dirty {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.form = None;
                self.next = Some(Navigation::Close);
            }
        }
        if self.markdown_dialog.is_some() {
            return;
        }
        let Some(nav) = self.next.as_ref() else {
            return;
        };
        if let Navigation::CloseFile { workspace, .. } = nav
            && Some(workspace) != self.workspace.as_ref()
        {
            self.next = None;
            self.closing = None;
            return;
        }
        let discard_index = self.explorer.as_ref().and_then(|e| match nav {
            Navigation::File(_)
            | Navigation::FileInGroup { .. }
            | Navigation::TerminalFile { .. }
            | Navigation::Directory(_)
            | Navigation::Reload => None,
            Navigation::CloseFile { path, .. } => e
                .documents
                .iter()
                .position(|d| &d.path == path && d.dirty()),
            _ => e.documents.iter().position(|d| d.dirty()),
        });
        if let Some(i) = discard_index {
            // An Agents jump and closing a background editor preserve the
            // selected tab while Save addresses the dirty document by index.
            if !matches!(
                nav,
                Navigation::CloseFile { .. }
                    | Navigation::ResumeConversation(..)
                    | Navigation::ResumeTranscript(..)
                    | Navigation::ChatActivity(..)
                    | Navigation::Bot(..)
                    | Navigation::OpenTab(..)
            ) {
                self.explorer.as_mut().unwrap().active = i;
                self.front_active_document();
            }
            let modal = egui::Modal::new("unsaved-changes".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_width(400.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let doc = &self.explorer.as_ref().unwrap().documents[i];
                    ui.heading("Unsaved Changes");
                    ui.label("This file has unsaved changes.");
                    ui.monospace(doc.path.display().to_string());
                    if let Some(error) = &self.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.add_space(8.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 28.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if controls::primary_button(ui, true, "Save").clicked() {
                                let active = self.explorer.as_ref().unwrap().active;
                                self.explorer.as_mut().unwrap().active = i;
                                self.save_file();
                                self.explorer.as_mut().unwrap().active = active;
                            }
                            if ui.button("Don't Save").clicked() {
                                self.explorer.as_mut().unwrap().documents[i].discard();
                            }
                            if controls::ghost_button(ui, true, "Cancel").clicked() {
                                ui.close();
                            }
                        },
                    );
                });
            if modal.should_close() {
                if matches!(self.next, Some(Navigation::Recover(_))) {
                    self.restore_notice = true;
                }
                if matches!(
                    self.next,
                    Some(
                        Navigation::ResumeConversation(..)
                            | Navigation::ResumeTranscript(..)
                            | Navigation::ChatActivity(..)
                            | Navigation::Bot(..)
                            | Navigation::OpenTab(..)
                            | Navigation::CloseFile { .. }
                    )
                ) {
                    self.settings_visit.restore_after_modal();
                    ctx.request_repaint();
                }
                self.closing = None;
                if let Some(Navigation::Created(new)) = self.next.take() {
                    self.cancel_created(ctx, *new);
                }
                return;
            }
            ctx.request_repaint();
            return;
        }
        match self.next.take().unwrap() {
            Navigation::AddProject(path) => self.add_project(ctx, path),
            Navigation::Refresh => self.refresh(None),
            Navigation::Activity(path, thread) => self.visit_activity(path, thread),
            Navigation::ChatActivity(path, ChatTarget::Conversation(id)) => {
                self.visit_chat_thread(path, id)
            }
            Navigation::ChatActivity(path, ChatTarget::Terminal(source)) => {
                self.visit_chat_terminal(ctx, path, source)
            }
            Navigation::Bot(visit) => self.visit_bot(visit),
            Navigation::OpenTab(target) => self.visit_open_tab(target),
            Navigation::ResumeConversation(path, chat, target) => {
                self.visit_agent_session(path, chat, target)
            }
            Navigation::ResumeTranscript(path, cwd, argv) => {
                self.resume_transcript(ctx, path, cwd, argv)
            }
            Navigation::Created(new) => self.open_created(ctx, *new),
            Navigation::Attached(visit) => self.visit_attached(ctx, *visit),
            Navigation::Launched(found) => self.show_file(ctx, *found),
            Navigation::Linked(visit) => self.visit_task_target(ctx, visit.0, visit.1),
            Navigation::Workspace(path) => {
                self.page = crate::Page::Workbench;
                self.select_workspace(path);
                self.wake_workspace(ctx);
            }
            Navigation::Open(project, path) => {
                self.page = crate::Page::Workbench;
                self.select_project(Some(project), Some(path.clone()));
                if self.workspace.as_ref() == Some(&path) {
                    self.wake_workspace(ctx);
                }
            }
            Navigation::Directory(path) => {
                if let Some(e) = &mut self.explorer {
                    self.error = e.toggle(path).err().map(|e| e.to_string());
                }
            }
            Navigation::File(path) => {
                if let Some(workspace) = &self.workspace {
                    let second = self.active_group(workspace);
                    self.open_document_in_group(path, second, self.settings.preview_tabs, false);
                }
            }
            Navigation::TerminalFile {
                workspace,
                second,
                file,
            } => {
                if self.workspace.as_ref() != Some(&workspace) {
                    return;
                }
                if !self
                    .explorer
                    .as_ref()
                    .is_some_and(|e| file.available(&e.root))
                {
                    self.error =
                        Some("The linked file is no longer available in this workspace.".into());
                    return;
                }
                let path = file.path;
                self.open_document_in_group(
                    path.clone(),
                    second,
                    self.settings.preview_tabs,
                    false,
                );
                if let Some(position) = file.position
                    && let Some(tabs) = self.benches.get(&workspace)
                    && matches!(tabs.front(), Some(Tab::File(open)) if *open == path)
                {
                    self.go_to(ctx, &workspace, &path, position);
                }
                self.focus_opened_file(ctx, &workspace, &path);
            }
            Navigation::FileInGroup {
                workspace,
                path,
                second,
            } => {
                if self.workspace.as_ref() == Some(&workspace) {
                    self.open_document_in_group(path.clone(), second, false, false);
                    self.focus_opened_file(ctx, &workspace, &path);
                }
            }
            Navigation::Reload => {
                if let Some(e) = &mut self.explorer {
                    self.error = e.reload().err().map(|e| e.to_string());
                }
                if let (Some(workspace), Some(Tab::File(file))) =
                    (&self.workspace, self.front_tab())
                {
                    self.focus_opened_file(ctx, workspace, file);
                }
            }
            Navigation::CloseFile { workspace, path } => {
                if let Some(tabs) = self.benches.get(&workspace)
                    && let Some(index) = tabs
                        .list
                        .iter()
                        .position(|t| matches!(t, Tab::File(p) if *p == path))
                    && self
                        .explorer
                        .as_ref()
                        .is_some_and(|e| e.documents.iter().any(|d| d.path == path))
                {
                    // A background close keeps the previous input. Closing
                    // the active file instead hands off to its own successor
                    // after the last modal layer has gone away.
                    let background = tabs.front != index;
                    let split = tabs.group.is_some();
                    self.commit_tab_close(&workspace, index, true);
                    if background {
                        if self.closing.is_some()
                            || (split && self.benches[&workspace].group.is_none())
                        {
                            self.settings_visit.restore_after_layout();
                        } else {
                            self.settings_visit.restore_after_modal();
                        }
                    }
                }
            }
            Navigation::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Navigation::Recover(choice) => {
                if let Err(error) = self.repair_desktop(choice).and_then(|_| self.restart(ctx)) {
                    self.error = Some(error.to_string());
                    self.restore_notice = true;
                }
            }
            Navigation::Restart => {
                if let Err(err) = self.restart(ctx) {
                    self.error = Some(err.to_string());
                }
            }
        }
        ctx.request_repaint();
    }

    /// Resolve unsaved documents before launching a replacement. Leave this
    /// process only after the replacement was successfully started.
    fn restart(&mut self, ctx: &egui::Context) -> std::io::Result<()> {
        // The replacement reads the catalog when it opens.
        self.end_saves();
        if !cfg!(test) {
            std::process::Command::new(std::env::current_exe()?).spawn()?;
        }
        #[cfg(target_os = "macos")]
        {
            self.window_close = crate::lifecycle::WindowClose::Exit;
            crate::lifecycle::record(c"restart requested");
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn saving_one_editor_leaves_its_dirty_sibling_and_line_endings_alone() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let store = crate::Store::new(temp.path().join("profile"));
        store.add(&root)?;
        let mut app = Desktop::new(store)?;
        app.settings.final_newline = true;
        app.settings.line_endings = "crlf".into();
        let explorer = app.explorer.as_mut().unwrap();
        for name in ["one", "two", "three"] {
            fs::write(root.join(name), "original\n")?;
            explorer.preview(name.into())?;
            explorer.documents[explorer.active].text = format!("{name}\nedited");
        }
        explorer.active = 1;
        assert!(app.save_file());
        assert_eq!(fs::read(root.join("two"))?, b"two\r\nedited\r\n");
        for (index, name) in [(0, "one"), (2, "three")] {
            let doc = &app.explorer.as_ref().unwrap().documents[index];
            assert!(doc.dirty());
            assert_eq!(doc.text, format!("{name}\nedited"));
            assert_eq!(fs::read(root.join(name))?, b"original\n");
        }
        // Revert the preference before saving another file. Its original line
        // endings must still be intact, even with an intervening explicit save.
        app.settings.line_endings.clear();
        app.settings.final_newline = false;
        app.explorer.as_mut().unwrap().active = 0;
        assert!(app.save_file());
        assert_eq!(fs::read(root.join("one"))?, b"one\nedited");
        app.settings.final_newline = true;
        app.settings.autosave = true;
        app.settings.autosave_delay_ms = 200;
        app.edited_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        app.autosave(&egui::Context::default());
        assert_eq!(app.error, None);
        assert!(!app.has_edits());
        assert_eq!(fs::read(root.join("three"))?, b"three\nedited\n");
        Ok(())
    }

    #[test]
    fn a_late_formatter_never_replaces_what_was_typed_since_or_a_file_elsewhere() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("notes"), "saved")?;
        let store = crate::Store::new(temp.path().join("profile"));
        store.add(&root)?;
        let mut app = Desktop::new(store)?;
        let ctx = egui::Context::default();
        let open = app.workspace.clone().unwrap();
        app.explorer.as_mut().unwrap().preview("notes".into())?;
        let mut answer = |workspace: PathBuf, text: &str, asked: &str| -> io::Result<String> {
            app.explorer.as_mut().unwrap().documents[0].text = text.into();
            let job = Job::start(&ctx, || Ok(Some("FORMATTED".into())));
            app.formatting = Some((workspace, "notes".into(), asked.into(), job));
            while app.formatting.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                app.finish_formatting();
            }
            assert_eq!(app.error, None);
            fs::read_to_string(root.join("notes"))
        };
        let elsewhere = temp.path().join("elsewhere");
        assert_eq!(answer(elsewhere, "asked", "asked")?, "saved");
        assert_eq!(
            answer(open.clone(), "asked, and more", "asked")?,
            "asked, and more"
        );
        assert_eq!(answer(open, "asked", "asked")?, "FORMATTED");
        Ok(())
    }
}
