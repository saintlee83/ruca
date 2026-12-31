//! Workspace creation runs outside the frame loop.
pub(crate) mod base_fetch;
mod composer;
pub(crate) mod file_drop;
mod issue_command;
mod lookup;
pub(crate) mod naming;
pub(crate) use lookup::Lookup;
pub(crate) use lookup::pull_number;
mod setup;
pub(crate) use composer::Composer;
pub(crate) use setup::{Opening, Waiting, chat_by_default, setup_rows};
mod source;
pub(crate) use source::{Source, jira_name};
mod progress;
use crate::{
    Creation, Desktop, NewWorktree, Project, REOPEN_DRAFT, Workspace, controls, egui, job,
    navigation::Navigation, theme, toast,
};
use progress::Phase;
pub(crate) use progress::Progress;
use ruca_workspace::lineage::Checkout;
use std::ffi::OsString;

/// The worktree, and what Orca's Keep local main up to date found to tell.
pub(crate) type Made = (Workspace, Option<ruca_workspace::local_base::Report>);

pub(crate) struct Created {
    /// What is open at its path belongs to a workspace whose folder was gone.
    replaces: bool,
    project: Project,
    workspace: Workspace,
    checkout: Option<Checkout>,
    opening: Opening,
    argv: Vec<OsString>,
    title: Option<String>,
}

/// Setup can outlive the current project selection. Keep the checkout
/// identity until the queued messages are handed to the chat store.
pub(crate) struct Target {
    store: crate::Store,
    project: Project,
    workspace: Workspace,
    checkout: Option<Checkout>,
}

impl Target {
    /// Fails while the disk does not answer, which says nothing about the checkout.
    fn matches(&self) -> std::io::Result<bool> {
        let project = &self.project;
        let path = &self.workspace.path;
        let rows = match self.store.workspaces(project, false) {
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Err(e),
            rows => rows.unwrap_or_default(),
        };
        Ok(!self.workspace.is_main
            && rows.contains(&self.workspace)
            && self
                .store
                .get(&project.path)
                .is_ok_and(|p| p.kind == project.kind && p.path == project.path)
            && self
                .checkout
                .as_ref()
                .is_none_or(|pin| Checkout::read(&project.path, path).as_ref().ok() == Some(pin)))
    }

    pub(crate) fn delivery_path(self) -> std::io::Result<std::path::PathBuf> {
        let path = &self.workspace.path;
        if self.checkout.is_none()
            || !self.matches()?
            || ruca_workspace::canonical_path(path)? != ruca_workspace::simplified_path(path)
        {
            return Err(std::io::Error::other(
                "Could not verify the original checkout. Review the messages in your draft.",
            ));
        }
        Ok(self.workspace.path)
    }
}

impl Desktop {
    pub(super) fn start_creation(&mut self, ctx: &egui::Context, asked: NewWorktree) {
        let NewWorktree {
            project,
            source,
            opening,
            branch,
            path,
            base,
            argv,
            title,
            parent,
            sparse,
            note,
            name,
            made_up,
            existing,
        } = asked;
        // A board lane's New workspace gives the worktree that lane's status.
        let status = self
            .create_status
            .take()
            .or_else(|| source.board_status.clone());
        if let Some(crate::Form::Worktree { source, .. }) = &mut self.last_draft {
            source.board_status.clone_from(&status);
        }
        // Orca's Keep local main up to date looks at the base of a new branch only; while it is
        // off, its suggestion to turn it on counts how far behind that branch is, until closed.
        let refresh = self.settings.refresh_local_base && !existing;
        let suggest = !self.settings.refresh_local_base
            && !self.settings.local_base_suggestion_dismissed
            && !existing;
        // As in the workspace's details: a branch with a pull request of its own keeps showing it.
        let reviews = self.listings.get(&project.path).map(|l| &*l.pulls);
        let adopt_pull = crate::sidebar::workspace_pull(reviews, Some(&branch), None).is_none();
        let store = self.store.clone();
        let shared = crate::workspace_destination(&self.settings, &project, &branch);
        let target = project.clone();
        let notices = ctx.clone();
        let progress = Progress::default();
        toast::dismiss(ctx, REOPEN_DRAFT);
        self.creation_error = None;
        let mut gone: Vec<_> = self.benches.keys().cloned().collect();
        let mut silent = false;
        gone.retain(|path| {
            // Many can be on one disk, and each would be waited for.
            if silent || self.out_of_reach(path) {
                return false;
            }
            let there = ruca_workspace::reach::there(path);
            silent = matches!(&there, Err(e) if e.kind() == std::io::ErrorKind::TimedOut);
            matches!(there, Ok(false))
        });
        self.creation = Some(Creation {
            gone,
            branch: branch.clone(),
            progress: progress.clone(),
            opening,
            project,
            argv,
            title,
            result: job::Job::start(ctx, move || {
                if !existing && (source.review_head || source.refresh || refresh) {
                    progress.begin(Phase::Fetching, &notices)?;
                }
                let resolved = if existing {
                    None
                } else {
                    source.resolve(
                        &store,
                        &target,
                        base.as_deref(),
                        refresh,
                        &notices,
                        &progress,
                    )?
                };
                progress.begin(Phase::CheckingOut, &notices)?;
                // The project's own folder, as it is chosen by now, comes before the workspace
                // directory. The store places what goes there.
                let path = match path {
                    None if store.repo_settings(&target.path)?.worktree_folder.is_none() => shared,
                    path => path,
                };
                if path.as_ref().is_some_and(|p| p.starts_with(&target.path)) && target.is_bare() {
                    return Err(std::io::Error::other(
                        "A bare repository's own folder is no place for a worktree. Type a whole path.",
                    ));
                }
                // The workspace directory of the settings, or the project's folder in it, may
                // not be there yet.
                if let Some(parent) = path.as_deref().and_then(std::path::Path::parent) {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        std::io::Error::new(e.kind(), format!("{}: {e}", parent.display()))
                    })?;
                }
                let workspace = progress.watching(&notices, |watch| {
                    store.create_worktree_watched(
                        &target,
                        &branch,
                        path.as_deref(),
                        resolved.as_deref(),
                        sparse.as_deref(),
                        existing,
                        watch,
                    )
                })?;
                progress.begin(Phase::Saving, &notices)?;
                use ruca_workspace::lineage::{Checkout, CreationSource};
                if let Err(error) = Checkout::read(&target.path, &workspace.path).and_then(|pin| {
                    progress.created(pin.clone());
                    if made_up {
                        store.remember_made_up_name(&target, &workspace, &pin)?;
                    }
                    let record = if existing || source.review_head {
                        crate::Store::record_workspace_creation
                    } else {
                        crate::Store::record_new_branch_creation
                    };
                    record(&store, &target, &workspace, &pin, CreationSource::Desktop)
                }) {
                    crate::toast::warning(
                        &notices,
                        format!("Workspace created. Could not save its source: {error}"),
                    );
                }
                if let Err(why) = source.connect(&store, &workspace, &branch) {
                    toast::info(
                        &notices,
                        format!(
                            "Workspace created. Its branch is not connected to the pull request’s: {why}"
                        ),
                    );
                }
                if let Some((folder, _)) = &source.folder
                    && !source.skip_attach
                    && !source.outside_folder
                    && let Some(pin) = progress.checkout()
                    && let Err(error) =
                        store.attach_created_worktree(folder, &target, &workspace, &pin)
                {
                    toast::warning(
                        &notices,
                        format!("Created worktree. Folder attachment failed: {error}"),
                    );
                }
                let pin = progress.checkout();
                if let Err(error) =
                    source.link(&store, &target, &workspace, pin.as_ref(), adopt_pull)
                {
                    crate::toast::warning(
                        &notices,
                        format!("Workspace created. Could not save the task link: {error}"),
                    );
                }
                if let Some(parent) = parent
                    && let Err(error) = store.set_parent(&target, &workspace.path, Some(&parent))
                {
                    crate::toast::warning(
                        &notices,
                        format!("Workspace created. Could not set its parent: {error}"),
                    );
                }
                // A board lane's status and the dialog's note go on the new workspace.
                let note = Some(note.trim().to_owned()).filter(|n| !n.is_empty());
                let name = Some(name.trim().to_owned()).filter(|n| !n.is_empty());
                if status.is_some() || note.is_some() || name.is_some() {
                    let patch = ruca_workspace::workspace_meta::Patch {
                        status,
                        comment: note,
                        name,
                        ..Default::default()
                    };
                    if let Err(error) = store.workspace_metadata(&target, &workspace, patch) {
                        crate::toast::warning(
                            &notices,
                            format!("Workspace created. Could not save its details: {error}"),
                        );
                    }
                }
                if let Err(error) = ruca_plugins::workspace_created(&store, &target, &workspace) {
                    let text = format!("Workspace created. Could not tell plugins: {error}");
                    toast::info(&notices, text);
                }
                // It never fails the workspace just made.
                if !source.review_head && (refresh || suggest) && !progress.cancelled() {
                    progress.begin(Phase::Updating, &notices)?;
                }
                let report = if source.review_head || progress.cancelled() {
                    None
                } else if refresh {
                    let report = store.refresh_local_base(&target, base.as_deref(), &branch);
                    // Updating the files of a checkout has no time limit, so nothing waits on it.
                    std::thread::spawn(move || {
                        store.fast_forward_checked_out_base(&target, base.as_deref(), &branch)
                    });
                    report
                } else if suggest {
                    store.local_base_behind(&target, base.as_deref())
                } else {
                    None
                };
                progress.begin(Phase::Opening, &notices)?;
                Ok((workspace, report))
            }),
        });
        self.error = None;
        self.form = None;
    }

    pub(super) fn creation_panel(&mut self, ctx: &egui::Context) {
        self.pending_setup_panel(ctx);
        if self.creations().next().is_none() && self.creation_error.is_none() {
            return;
        }
        let p = theme::palette(ctx);
        let several = self.creations().count() > 1;
        egui::TopBottomPanel::top("new-workspace-progress")
            .frame(controls::surface(p.card).inner_margin(egui::Margin::symmetric(14, 8)))
            .show(ctx, |ui| {
                if let Some(job) = &mut self.creation {
                    // What is typed, pressed or undone belongs to this one.
                    ui.push_id(job.progress.id(), |ui| {
                        job.progress.header(ui, &job.branch, several);
                        if !job.progress.cancelled()
                            && let Some(chat) = &mut job.opening.chat
                        {
                            chat.show(ui, &job.project.path, self.workspace.as_deref(), false);
                        }
                    });
                } else if let Some(error) = &self.creation_error {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(p.destructive, "Couldn’t create workspace");
                        if ui.button("Review and retry").clicked() && self.form.is_none() {
                            self.form = self.last_draft.take();
                        }
                        if ui.button("Dismiss").clicked() {
                            self.last_draft = None;
                        }
                    });
                    if self.last_draft.is_some() {
                        // Whole, as it can say what to do, with a command to copy.
                        egui::ScrollArea::vertical()
                            .id_salt("creation-error")
                            .max_height(72.)
                            .show(ui, |ui| ui.label(error));
                    } else {
                        self.creation_error = None;
                    }
                }
                for (job, _) in &self.creations_aside {
                    ui.add_space(6.);
                    ui.push_id(job.progress.id(), |ui| {
                        job.progress.header(ui, &job.branch, several)
                    });
                }
            });
    }

    /// Once the workspace that is being made is open, what is in it can be work of the user or an
    /// agent. So Cancel leaves it there.
    pub(super) fn keep_opened(&self, path: &std::path::Path) {
        let Some((project, row)) = self.listed_owner(path) else {
            return;
        };
        for job in self.creations() {
            if project.path == job.project.path && row.branch.as_ref() == Some(&job.branch) {
                job.progress.keep();
            }
        }
    }

    /// Every workspace that is being made, the one with its message in the panel first.
    pub(crate) fn creations(&self) -> impl Iterator<Item = &Creation> {
        let aside = self.creations_aside.iter().map(|(job, _)| job);
        self.creation.iter().chain(aside)
    }

    /// Makes room for another one. The draft of this one is kept with it.
    pub(super) fn set_creation_aside(&mut self) {
        if let Some(job) = self.creation.take() {
            self.creations_aside.push((job, self.last_draft.take()));
        }
    }

    /// Takes out a creation that has ended, with its draft as the last one.
    fn ended_creation(&mut self) -> Option<(Creation, std::io::Result<Made>)> {
        // The dialog for another one is not to be covered by what opens.
        let busy = matches!(self.form, Some(crate::Form::Worktree { .. }));
        let result = |job: &Creation| {
            let waits = busy && !job.progress.cancelled();
            if waits { None } else { job.result.poll() }
        };
        let front = self.creation.as_ref()?;
        if let Some(result) = result(front) {
            return Some((self.creation.take()?, result));
        }
        // Only one that waits for a server lets the others go first.
        if !front.progress.before_checkout() {
            return None;
        }
        let mut aside = self.creations_aside.iter().enumerate();
        let (at, result) = aside.find_map(|(at, (job, _))| Some((at, result(job)?)))?;
        let (job, draft) = self.creations_aside.remove(at);
        // The first of them is the next in front, so the message in the panel stays the same.
        let front = (self.creation.take()?, self.last_draft.take());
        self.creations_aside.insert(0, front);
        self.last_draft = draft;
        Some((job, result))
    }

    pub(super) fn finish_creation(&mut self, ctx: &egui::Context) {
        self.take_creation_in(ctx, false);
    }

    fn take_creation_in(&mut self, ctx: &egui::Context, closing: bool) {
        self.poll_setups(ctx);
        if toast::acted(ctx, REOPEN_DRAFT) && self.form.is_none() && self.creation.is_none() {
            self.form = self.last_draft.take();
            self.creation_error = None;
        }
        if self.creations().next().is_none() {
            return;
        }
        // An explicit navigation or pending startup keeps its own request.
        if self.next.is_some() || !self.session_starts.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        // The draft of the one before is offered for as long as its notice shows.
        let offered = self.creation_error.is_some() || toast::showing(ctx, REOPEN_DRAFT);
        if self.creation.is_none() && (closing || !offered) {
            let (job, draft) = self.creations_aside.remove(0);
            (self.creation, self.last_draft) = (Some(job), draft);
        }
        let Some((job, result)) = self.ended_creation() else {
            return;
        };
        if let Some(chat) = job.opening.chat.as_ref()
            && let Some(crate::Form::Worktree { prompt, .. }) = self.last_draft.as_mut()
        {
            *prompt = chat.restore();
        }
        self.listings_stale = true;
        let undone = matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::Interrupted);
        if job.progress.cancelled() && (job.progress.before_checkout() || undone) {
            // A list that was read meanwhile has it.
            self.rows_stale = true;
            toast::action(
                ctx,
                "Workspace creation cancelled",
                "No files were kept, and no new branch.",
                "Reopen draft",
                REOPEN_DRAFT,
                8.,
            );
            return;
        }
        let (workspace, report) = match result {
            Ok(made) => made,
            Err(error) => {
                // A hook can fail after Git has already created a checkout.
                // Always refresh and let the user review.
                self.rows_stale = true;
                self.creation_error = Some(error.to_string());
                return;
            }
        };
        if let Some(report) = report {
            self.local_base
                .report(ctx, job.project.path.clone(), report);
        }
        let open = self.project.as_ref() == Some(&job.project);
        let rows = if open {
            Some(&mut self.workspaces)
        } else {
            let listing = self.listings.get_mut(&job.project.path);
            listing.map(|listing| &mut listing.workspaces)
        };
        if let Some(rows) = rows {
            rows.retain(|w| w.path != workspace.path);
            rows.push(workspace.clone());
        }
        if open {
            // A read that began before does not have it.
            self.rows_stale = true;
            self.reload_metadata(&job.project);
        }
        if job.progress.cancelled() {
            toast::action(
                ctx,
                "Workspace kept without launching",
                format!(
                    "{} is ready. Setup and agent launch were cancelled.",
                    workspace.path.display()
                ),
                "Reopen draft",
                REOPEN_DRAFT,
                10.,
            );
            return;
        }
        // Save/Discard/Cancel must resolve before running setup or an agent,
        // including when the selected project is different from the origin.
        self.next = Some(Navigation::Created(Box::new(Created {
            replaces: job.gone.contains(&workspace.path),
            project: job.project,
            workspace,
            checkout: job.progress.checkout(),
            opening: job.opening,
            argv: job.argv,
            title: job.title,
        })));
    }

    /// Whether a window that was asked to close waits for the checkout Git has begun: without
    /// Ruca, Git takes it back and leaves the branch. Nothing is launched then. When closing is
    /// `requested` a second time, it does not wait.
    pub(crate) fn finishes_checkout(&mut self, ctx: &egui::Context, requested: bool) -> bool {
        let waited = matches!(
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
        );
        let begun = |app: &Self| {
            let mut jobs = app.creations();
            jobs.any(|job| !job.progress.before_checkout())
        };
        if !begun(self) || !(requested || waited) {
            return false;
        }
        if requested && waited {
            return false;
        }
        for job in self.creations() {
            if !job.progress.before_checkout() {
                job.progress.cancel();
            }
        }
        // It is taken in as a cancelled one, without opening it over what waits.
        let next = self.next.take();
        self.take_creation_in(ctx, true);
        self.next = next;
        begun(self)
    }

    /// The same when no frame will come any more. A fetch is stopped, for which there is little to
    /// wait.
    pub(crate) fn end_creation(&self) {
        self.creations().for_each(|job| job.progress.cancel());
        for job in self.creations() {
            let begun = !job.progress.before_checkout();
            let limit = if begun { 30 } else { 5 };
            job.result.settle(std::time::Duration::from_secs(limit));
        }
    }

    /// The new workspace has what the form asked for. Returns the chosen comments that its agent
    /// is told of.
    fn finish_draft(&mut self) -> Option<crate::pulls::Taken> {
        match self.last_draft.take()? {
            // Without an agent or a prompt, nobody is told of any.
            crate::Form::Worktree {
                source,
                agent: Some(_),
                prompt,
                ..
            } if !prompt.trim().is_empty() => source.taken,
            _ => None,
        }
    }

    fn recover_launch_draft(&self, ctx: &egui::Context) {
        if let Some(crate::Form::Worktree { prompt, .. }) = &self.last_draft
            && !prompt.is_empty()
        {
            toast::action(
                ctx,
                "Workspace kept without launching",
                "The original workspace request still has unsent text.",
                "Reopen draft",
                REOPEN_DRAFT,
                f64::INFINITY,
            );
        } else {
            toast::info(ctx, "Workspace kept. Setup and agent launch cancelled.");
        }
    }

    /// Cancelling the editor's save prompt leaves the current tab in place.
    /// Unsent text belongs to the new checkout, with delivery disarmed.
    pub(crate) fn cancel_created(&mut self, ctx: &egui::Context, new: Created) {
        if let Some(mut chat) = new.opening.chat {
            chat.keep_draft();
            let target = Target {
                store: self.store.clone(),
                project: new.project,
                workspace: new.workspace,
                checkout: new.checkout,
            };
            if !chat.text.is_empty()
                && target.checkout.is_some()
                && target.matches().unwrap_or(false)
            {
                chat.open(self, ctx, target);
                if let Some(taken) = self.finish_draft() {
                    taken.done();
                }
                toast::info(
                    ctx,
                    "Launch cancelled. Messages are in the new workspace’s chat draft.",
                );
                return;
            }
        }
        self.recover_launch_draft(ctx);
    }

    pub(crate) fn open_created(&mut self, ctx: &egui::Context, new: Created) {
        let Created {
            replaces,
            project,
            workspace,
            checkout,
            mut opening,
            argv,
            title,
        } = new;
        let target = Target {
            store: self.store.clone(),
            project,
            workspace,
            checkout,
        };
        let path = &target.workspace.path;
        let matches = target.matches();
        if !matches!(matches, Ok(true)) {
            let changed = "The new checkout changed.".to_owned();
            self.error = Some(format!(
                "{} Inspect {} before launching.",
                matches.err().map_or(changed, |e| e.to_string()),
                path.display()
            ));
            self.recover_launch_draft(ctx);
            return;
        }
        // An earlier workspace here may have been deleted outside of Ruca.
        if replaces || !self.benches.contains_key(path) {
            self.let_go(path);
        }
        self.select_project(Some(target.project.clone()), Some(path.clone()));
        if self.workspace.as_ref() != Some(path) || self.explorer.is_none() || self.error.is_some()
        {
            self.error.get_or_insert_with(|| {
                "Could not open the new checkout. Setup and agent launch cancelled.".into()
            });
            self.recover_launch_draft(ctx);
            return;
        }
        opening.taken = self.finish_draft();
        self.page = crate::Page::Workbench;
        self.scroll_to_current = true;
        opening.launch(self, ctx, target, argv, title);
        if self.create_more && self.form.is_none() {
            self.open_worktree_form();
        }
    }
}

#[cfg(test)]
mod tests;
