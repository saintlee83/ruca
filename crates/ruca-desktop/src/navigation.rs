use super::{Desktop, Project, Tab, controls, egui};
use ruca_workspace::reach;
use std::{io, path::PathBuf};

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
    /// A session of the Agents list: the terminal that has it, or a new one to resume it in.
    AgentSession(PathBuf, crate::agent_list::transcripts::resume::Visit),
    Activity(PathBuf, Option<crate::activity::ThreadKey>),
    ChatActivity(PathBuf, ChatTarget),
    Bot(crate::bots::Visit),
    OpenTab(crate::sidebar::TabTarget),
    /// A workspace of any project.
    Open(Project, PathBuf),
    /// What the window opens first: the workspace that was open last, or a project's main one.
    Start(Project, Option<PathBuf>),
    Directory(PathBuf),
    File(PathBuf),
    TerminalFile {
        workspace: PathBuf,
        second: bool,
        file: crate::terminal::Source,
    },
    /// A symbol in an already open recovery tab without a file on disk.
    RecoveredSymbol {
        workspace: PathBuf,
        file: crate::terminal::Source,
        document: u64,
        stamp: u64,
    },
    /// Where a path printed in a terminal leads, besides a file of the pane's workspace.
    Place(crate::terminal::LinkedPlace),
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
    /// What Command-Q asks for. Elsewhere closing the window ends Ruca.
    Quit,
    /// Resolve edits before stopping exactly the terminals the user confirmed.
    QuitAll(Vec<crate::quit_all::Terminal>),
    /// Only after the user reviewed the verified release.
    InstallUpdate,
    Restart,
    Reconnect(Box<crate::reconnect::Request>),
    Recover(crate::state::Repair),
}

/// Orca's Default Markdown view, for a Markdown file opened afresh.
pub(crate) fn opens_rendered(settings: &crate::state::Settings, path: &std::path::Path) -> bool {
    settings.markdown_view == "preview"
        && crate::diff::preview_of(path) == Some(crate::diff::Preview::Markdown)
}

/// The end of what is said of a file whose save the window did not wait for.
pub(crate) const NOT_YET: &str = "The file is not saved yet. Your edits stay in this window.";

fn not_saved(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::TimedOut => format!("{error} {NOT_YET}"),
        _ => error.to_string(),
    }
}

impl Desktop {
    pub fn has_edits(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|e| e.documents.iter().any(|d| d.dirty()))
    }

    pub fn save_file(&mut self, ctx: &egui::Context) -> bool {
        if let Some(explorer) = &mut self.explorer
            && let Err(error) = explorer.check_save()
        {
            self.error = Some(not_saved(&error));
            return false;
        }
        // The note is asked by its file for its name.
        self.poll_saves();
        if self.request_markdown_name() {
            return false;
        }
        let saved = self.save_file_now();
        if saved
            && let Some(explorer) = &self.explorer
            && let Some(doc) = explorer.documents.get(explorer.active)
        {
            self.format_saved(ctx, &doc.path.clone());
        }
        saved
    }

    /// Writes the file in front as it was typed.
    pub(crate) fn save_file_now(&mut self) -> bool {
        let crlf = self.save_line_endings();
        self.error = self
            .explorer
            .as_mut()
            .and_then(|e| e.save(self.settings.final_newline, crlf, None).err())
            .map(|e| not_saved(&e));
        let saved = self.error.is_none();
        if saved {
            self.review.invalidate();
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

    /// A menu owns the keyboard until its frame ends. Return it to the
    /// selected editor after dismissal, preserving that file's cursor.
    pub(crate) fn focus_opened_file(
        &self,
        ctx: &egui::Context,
        workspace: &std::path::Path,
        path: &std::path::Path,
    ) {
        let Some(tabs) = self.benches.get(workspace) else {
            return;
        };
        let id = match tabs.front() {
            Some(Tab::File(p)) if p == path && !self.previews.contains(path) => {
                Some(tabs.editor_id(workspace, path))
            }
            Some(Tab::Conflicts) => Some(crate::conflicts::editor_id(workspace, path)),
            _ => None,
        };
        if let Some(id) = id {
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

    pub(crate) fn request_symbol_file(&mut self, file: crate::terminal::Source) {
        if let Some(workspace) = &self.workspace
            && let Some(explorer) = &self.explorer
            && let Some(doc) = explorer.documents.iter().find(|d| d.path == file.path)
            && doc.recovered_source()
        {
            self.next = Some(Navigation::RecoveredSymbol {
                workspace: workspace.clone(),
                file,
                document: doc.id,
                stamp: doc.text.stamp(),
            });
        } else {
            self.request_terminal_file(file);
        }
    }

    /// Opens a file told by the tree, Git, a search or an agent, and returns the name that its tab
    /// has.
    pub(crate) fn open_document_in_group(
        &mut self,
        told: PathBuf,
        second: bool,
        previews: bool,
        read_only: bool,
    ) -> PathBuf {
        self.page = crate::Page::Workbench;
        let Some(workspace) = &self.workspace else {
            return told;
        };
        let tabs = self.benches.entry(workspace.clone()).or_default();
        let path = match &self.explorer {
            Some(explorer) => explorer.spelled(&told),
            None => told.clone(),
        };
        if path != told {
            // What was asked for the file before it opens goes to the name it has.
            if self.previews.remove(&told) {
                self.previews.insert(path.clone());
            }
            if let Some(mode) = tabs.changes.remove(&told) {
                tabs.changes.insert(path.clone(), mode);
            }
        }
        self.search.opened(&told, &path);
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
        // A match or a change in the text of an SVG file cannot be shown in its picture.
        if crate::workbench::is_picture(&path)
            && !self.search.waits_for(&path)
            && !tabs.changes.contains_key(&path)
        {
            reveal(tabs, Tab::Image(path.clone()));
            return path;
        }
        let Some(e) = self.explorer.as_mut() else {
            return path;
        };
        let fresh = !e.expects(&path) && !e.documents.iter().any(|d| d.path == path);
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
                path: path.clone(),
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
                    tabs.preview = Some(path.clone());
                    return path;
                }
                if replaced && let Some(at) = slot {
                    tabs.replace_tab(at, Tab::File(path.clone()));
                    tabs.focus(at);
                    tabs.preview = Some(path.clone());
                    return path;
                }
                tabs.preview = Some(path.clone());
            } else if !previews && tabs.preview.as_ref() == Some(&path) {
                tabs.preview = None;
            }
            reveal(tabs, Tab::File(path.clone()));
        }
        path
    }

    pub fn finish_navigation(&mut self, ctx: &egui::Context) {
        let requested = ctx.input(|i| i.viewport().close_requested());
        #[cfg(windows)]
        if requested && self.closes_to_tray() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            return;
        }
        // A frame that egui lays out twice took what was next the first time.
        if !requested && self.next.is_none() && ctx.current_pass_index() == 0 {
            self.stays_open();
        }
        // Let the transfer finish or roll back before closing this process or
        // starting its replacement. The queued close re-enters the normal path.
        // One worktree of a cleanup is deleted to its end too, and one being made is finished.
        // None of it goes on where the disk does not answer.
        let under_way = self.file_copy.pasting()
            || self.note_pictures.saving()
            || self.cleanup.deleting()
            || self.deleting_worktree()
            || self.finishes_checkout(ctx, requested);
        if under_way && !self.silent() {
            if requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !matches!(
                    self.next,
                    Some(
                        Navigation::Quit
                            | Navigation::QuitAll(_)
                            | Navigation::InstallUpdate
                            | Navigation::Restart
                            | Navigation::Reconnect(_)
                            | Navigation::Recover(_)
                    )
                ) {
                    self.next = Some(Navigation::Close);
                }
            }
            if matches!(
                self.next,
                Some(
                    Navigation::Close
                        | Navigation::Quit
                        | Navigation::QuitAll(_)
                        | Navigation::InstallUpdate
                        | Navigation::Restart
                        | Navigation::Reconnect(_)
                        | Navigation::Recover(_)
                )
            ) {
                self.stop_archive_scripts();
                return;
            }
        }
        let ends = |nav: &Navigation| self.ends(nav);
        if requested && ends(&Navigation::Close) || self.next.as_ref().is_some_and(ends) {
            if requested
                && self.floating.dirty()
                && !self.next.as_ref().is_some_and(|nav| self.ends(nav))
            {
                self.next = Some(Navigation::Close);
            }
            if self.floating.before_quit(&mut self.next) {
                if requested {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                self.stays_open();
                self.next = None;
                crate::single_instance::bring_forward(ctx);
                ctx.request_repaint();
                return;
            }
            self.save_boxes();
        }
        if requested {
            let dirty = self.has_edits()
                || self.loses_unsent(ctx, &Navigation::Close)
                || self.closing_quits() && self.saving_holds(ctx);
            #[cfg(target_os = "macos")]
            if !dirty {
                self.window_close.accept(ctx);
            }
            if dirty {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                // A minimized window can be closed too, and would ask where nobody sees it.
                crate::single_instance::bring_forward(ctx);
                self.put_form_aside();
                self.next = Some(Navigation::Close);
            }
        }
        if self.markdown_dialog.is_some() {
            return;
        }
        // Before anything is asked about, or given up, for it.
        self.reached(ctx);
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
        // Before the files, whose changes are gone at once with Don't Save.
        if self.loses_unsent(ctx, nav) {
            match self.ask_about_unsent(ctx) {
                None => {}
                Some(controls::Answer::Confirm { .. }) => {
                    self.unsent_let_go = true;
                    ctx.request_repaint();
                }
                Some(controls::Answer::Cancel) => {
                    self.restore_notice |= matches!(nav, Navigation::Recover(_));
                    self.next = None;
                }
            }
            return;
        }
        let discard_index = self.explorer.as_ref().and_then(|e| match nav {
            Navigation::File(_)
            | Navigation::FileInGroup { .. }
            | Navigation::TerminalFile { .. }
            | Navigation::RecoveredSymbol { .. }
            | Navigation::Directory(_)
            | Navigation::Reload => None,
            Navigation::Place(place) if self.workspace.as_ref() == Some(&place.workspace) => None,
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
                    | Navigation::AgentSession(..)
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
                    controls::dialog_width(ui, 400.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let doc = &self.explorer.as_ref().unwrap().documents[i];
                    ui.heading("Unsaved Changes");
                    controls::dialog_body(ui, 120.0, |ui| {
                        ui.label("This file has unsaved changes.");
                        ui.monospace(doc.path.display().to_string());
                    });
                    if let Some(error) = &self.error {
                        controls::dialog_error(ui, error);
                    }
                    ui.add_space(8.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 28.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if controls::primary_button(ui, true, "Save").clicked() {
                                let active = self.explorer.as_ref().unwrap().active;
                                self.explorer.as_mut().unwrap().active = i;
                                self.save_file(ctx);
                                self.explorer.as_mut().unwrap().active = active;
                            }
                            if ui.button("Don't Save").clicked() {
                                self.give_up_edits(ctx, i);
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
                            | Navigation::AgentSession(..)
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
        if !matches!(nav, Navigation::Recover(_)) && self.ends(nav) {
            if self.saving_holds(ctx) {
                self.saving_dialog(ctx);
                return;
            }
            self.quit_settled();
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
            Navigation::AgentSession(path, visit) => self.visit_session(ctx, path, visit),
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
            Navigation::Start(project, path) => self.start_in(project, path),
            Navigation::Directory(path) => {
                if let Some(e) = &mut self.explorer {
                    self.error = None;
                    e.toggle(&path);
                }
            }
            Navigation::File(path) => {
                if let Some(workspace) = &self.workspace {
                    let second = self.active_group(workspace);
                    self.open_document_in_group(path, second, self.settings.preview_tabs, false);
                }
            }
            Navigation::RecoveredSymbol {
                workspace,
                file,
                document,
                stamp,
            } => {
                if self.workspace.as_ref() != Some(&workspace) {
                    return;
                }
                // Do not call open_document_in_group here. That could open a new
                // file at the old name if the tab was closed during navigation.
                let selected = self.benches.get_mut(&workspace).and_then(|tabs| {
                    let at = tabs
                        .list
                        .iter()
                        .position(|tab| matches!(tab, Tab::File(path) if *path == file.path))?;
                    let explorer = self.explorer.as_mut()?;
                    if explorer.path != workspace || reach::answers(&workspace).is_err() {
                        return None;
                    }
                    let index = explorer.documents.iter().position(|doc| {
                        doc.id == document
                            && doc.path == file.path
                            && doc.text.stamp() == stamp
                            && doc.can_revisit_source(explorer)
                    })?;
                    explorer.active = index;
                    tabs.focus(at);
                    Some(())
                });
                if selected.is_none() {
                    self.error = Some("The recovered editor changed. Review it first.".into());
                    return;
                }
                self.page = crate::Page::Workbench;
                if let Some(position) = file.position {
                    self.go_to(ctx, &workspace, &file.path, position);
                }
                self.focus_opened_file(ctx, &workspace, &file.path);
            }
            Navigation::TerminalFile {
                workspace,
                second,
                file,
            } => {
                if self.workspace.as_ref() != Some(&workspace) {
                    return;
                }
                if let Err(e) = reach::answers(&workspace) {
                    self.error = Some(e.to_string());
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
                let previews = self.settings.preview_tabs;
                let path = self.open_document_in_group(file.path, second, previews, false);
                if let Some(position) = file.position
                    && let Some(tabs) = self.benches.get(&workspace)
                    && matches!(tabs.front(), Some(Tab::File(open)) if *open == path)
                {
                    self.go_to(ctx, &workspace, &path, position);
                }
                self.focus_opened_file(ctx, &workspace, &path);
            }
            Navigation::Place(place) => self.visit_place(ctx, place),
            Navigation::FileInGroup {
                workspace,
                path,
                second,
            } => {
                if self.workspace.as_ref() == Some(&workspace) {
                    let path = self.open_document_in_group(path, second, false, false);
                    self.focus_opened_file(ctx, &workspace, &path);
                }
            }
            Navigation::Reload => {
                if let Some(e) = &mut self.explorer {
                    self.error = e.reload().err().map(|e| e.to_string());
                    self.review.invalidate();
                }
                if let (Some(workspace), Some((file, _))) = (&self.workspace, self.front_editor()) {
                    self.focus_opened_file(ctx, workspace, file);
                }
            }
            Navigation::CloseFile { workspace, path } => {
                // What only the conflict review has closes with that, once none of it is unsaved.
                let review = self.conflict_reviews.get(&workspace);
                let review = review.is_some_and(|review| review.holds(&path));
                if let Some(tabs) = self.benches.get(&workspace)
                    && let Some(index) = tabs.list.iter().position(|t| match t {
                        Tab::File(p) => *p == path,
                        Tab::Conflicts => review,
                        _ => false,
                    })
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
            Navigation::InstallUpdate => self.updates.install(ctx),
            Navigation::QuitAll(reviewed) => self.stop_and_quit(ctx, reviewed),
            Navigation::Quit => {
                #[cfg(windows)]
                {
                    self.tray.quitting = true;
                }
                #[cfg(target_os = "macos")]
                {
                    self.window_close = crate::lifecycle::WindowClose::Exit;
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Navigation::Recover(choice) => {
                if let Err(error) = self.repair_desktop(choice).and_then(|_| self.restart(ctx)) {
                    self.error = Some(error.to_string());
                    self.restore_notice = true;
                }
            }
            Navigation::Reconnect(request) => {
                if let Err(error) = self.restart_for_move(ctx, &request) {
                    self.error = Some(error.to_string());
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

    /// Whether `nav` ends this process.
    pub(crate) fn ends(&self, nav: &Navigation) -> bool {
        match nav {
            Navigation::Quit
            | Navigation::QuitAll(_)
            | Navigation::InstallUpdate
            | Navigation::Restart
            | Navigation::Reconnect(_)
            | Navigation::Recover(_) => true,
            Navigation::Close => self.closing_quits(),
            _ => false,
        }
    }

    /// Whether closing the window ends Ruca, and does not just hide it.
    fn closing_quits(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.window_close == crate::lifecycle::WindowClose::Exit;
        #[cfg(windows)]
        return !self.closes_to_tray();
        #[cfg(not(any(target_os = "macos", windows)))]
        true
    }

    fn restart_for_move(
        &mut self,
        ctx: &egui::Context,
        request: &crate::reconnect::Request,
    ) -> io::Result<()> {
        if self.instance.is_none() {
            return Err(io::Error::other(
                "Reconnect from the window that owns this profile.",
            ));
        }
        self.save_now(ctx).map_err(io::Error::other)?;
        request.queue(self.store.profile_dir())?;
        if let Err(error) = self.restart(ctx) {
            request.cancel(self.store.profile_dir());
            return Err(error);
        }
        Ok(())
    }

    /// Resolve unsaved documents before launching a replacement. Leave this
    /// process only after the replacement was successfully started.
    fn restart(&mut self, ctx: &egui::Context) -> io::Result<()> {
        // The replacement reads the catalog when it opens.
        self.end_saves(crate::sidebar::END_LIMIT);
        if !cfg!(test) {
            std::process::Command::new(ruca_workspace::program::installed()?).spawn()?;
        }
        #[cfg(target_os = "macos")]
        {
            self.window_close = crate::lifecycle::WindowClose::Exit;
            crate::lifecycle::record(c"restart requested");
        }
        #[cfg(windows)]
        {
            self.tray.quitting = true;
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
            explorer.documents[explorer.active].text = format!("{name}\nedited").into();
        }
        explorer.active = 1;
        assert!(app.save_file(&egui::Context::default()));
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
        assert!(app.save_file(&egui::Context::default()));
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
}
