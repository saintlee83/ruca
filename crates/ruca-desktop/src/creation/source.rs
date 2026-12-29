//! The worktree dialog keeps the task link separate from the checkout base.
//! Only an explicit review or refresh request, or Keep local main up to date, performs any
//! network work. For the last two it begins while the dialog is open.
use crate::{
    Project, SetupChoice, Store, egui,
    issues::{Start, workspaces::Task},
    pulls::{Taken, actions::Logs},
};
use ruca_workspace::{
    Workspace,
    github::{pull_details::Header, pull_fork::Fork},
    gitlab::GitLab,
    index::remote::{Online, brief},
    lineage::Checkout,
};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

#[derive(Clone)]
pub(super) struct Proposal {
    branch: String,
    existing: bool,
    prompt: String,
    from_issue: bool,
    task: Option<Task>,
    review_head: bool,
    skip_link: bool,
    taken: Option<Taken>,
}

#[derive(Clone, Default)]
pub(crate) struct Source {
    pub task: Option<Task>,
    pub review_head: bool,
    pub refresh: bool,
    pub skip_link: bool,
    pub chat: Option<bool>,
    pub board_status: Option<String>,
    pub folder: Option<(ruca_workspace::folders::FolderRegistration, String)>,
    pub skip_attach: bool,
    /// The chosen comments of a pull request that the prompt quotes.
    pub taken: Option<Taken>,
    /// The logs of failed checks that the prompt quotes.
    pub logs: Logs,
    /// The prompt as the task gave it.
    pub began: String,
    /// The project's issue command as it was read with the dialog, and what to do with it.
    pub issue_command: Option<SetupChoice>,
    pub(super) outside_folder: bool,
    pub(super) proposals: BTreeMap<PathBuf, Proposal>,
    pub(super) setup_before_review: Option<(bool, bool)>,
    pub(super) fetches: Vec<Arc<super::base_fetch::Fetch>>,
    /// Where the pull request this is created from can be changed, or why it cannot.
    pub(super) fork: OnceLock<Result<Fork, String>>,
}

impl crate::Desktop {
    /// Reload project-specific settings and checkout defaults, but keep the
    /// user's work. A suggestion from another repository stays parked there.
    pub(crate) fn switch_worktree_project(&mut self, project: Project) {
        use crate::Form;
        if project.kind != crate::ProjectKind::Git
            || !matches!(self.form, Some(Form::Worktree { .. }))
        {
            return;
        }
        let Some(Form::Worktree {
            project: previous,
            name,
            note,
            agent,
            prompt,
            branch,
            full_access,
            from_issue,
            source: mut old,
            existing_branch,
            ..
        }) = self.form.take()
        else {
            return;
        };
        let status = self.create_status.take();
        self.open_worktree_form_in(Some(project));
        self.create_status = status;
        let Some(Form::Worktree {
            project,
            name: next_name,
            note: next_note,
            agent: next_agent,
            prompt: next_prompt,
            branch: next_branch,
            full_access: permission,
            from_issue: imported,
            setup,
            source,
            existing_branch: existing,
            ..
        }) = &mut self.form
        else {
            return;
        };
        (*next_name, *next_note, *next_agent) = (name, note, agent);
        source.chat = old.chat;
        source.board_status = old.board_status;
        source.began = old.began;
        source.logs = old.logs;
        source.fetches = old.fetches;
        source.folder = old.folder;
        source.skip_attach = old.skip_attach;
        source.outside_folder = source.folder.as_ref().is_some_and(|(folder, _)| {
            !self
                .store
                .can_attach_project(folder, project)
                .unwrap_or(false)
        });
        *permission = full_access && !from_issue;
        if let Some(saved) = old.proposals.remove(&project.path) {
            *next_prompt = saved.prompt;
            *next_branch = saved.branch;
            *existing = saved.existing;
            *imported = saved.from_issue;
            *permission &= !saved.from_issue;
            source.task = saved.task;
            source.skip_link = saved.skip_link;
            source.taken = saved.taken;
            source.select_review(saved.review_head, setup);
        } else if !from_issue {
            next_prompt.clone_from(&prompt);
        }
        old.proposals.insert(
            previous.path,
            Proposal {
                branch,
                existing: existing_branch,
                prompt,
                from_issue,
                task: old.task,
                review_head: old.review_head,
                skip_link: old.skip_link,
                taken: old.taken,
            },
        );
        source.proposals = old.proposals;
    }
}

/// A Jira key names the workspace as well as the branch. A name already typed stays.
pub(crate) fn jira_name(name: &mut String, branch: &mut String, uppercase: bool) {
    if uppercase {
        branch.make_ascii_uppercase();
    }
    if name.trim().is_empty() {
        name.clone_from(branch);
    }
}

impl Source {
    /// A review runs code from a different tree. Approvals for the ordinary
    /// project base and one-off choices for a review must stay independent.
    fn select_review(&mut self, selected: bool, setup: &mut Option<SetupChoice>) {
        self.review_head = selected;
        if let Some(choice) = setup {
            if selected {
                self.setup_before_review
                    .get_or_insert((choice.run, choice.trust));
                (choice.run, choice.trust, choice.seen) = (false, false, false);
            } else if let Some(original) = self.setup_before_review.take() {
                (choice.run, choice.trust) = original;
            }
        }
    }

    pub(crate) fn use_task(
        &mut self,
        ctx: &egui::Context,
        start: Start,
        setup: &mut Option<SetupChoice>,
    ) -> (String, String) {
        let (prompt, removed) = crate::chat::hidden::strip(&start.prompt, None, None);
        if let Some(removed) = removed {
            crate::toast::info(ctx, removed.notice());
        }
        crate::markdown::tell_of_comments(ctx, &prompt);
        self.skip_link = false;
        self.taken = None;
        self.task = start.task;
        let review = self.task.as_ref().and_then(|t| t.review.as_ref());
        self.select_review(review.is_some_and(|r| r.remote.is_some()), setup);
        self.began.clone_from(&prompt);
        (start.branch, prompt)
    }

    pub(crate) fn chat_provider(
        &self,
        id: Option<&str>,
        settings: &crate::state::Settings,
    ) -> Option<ruca_sessions::chat::Provider> {
        let id = id?;
        let provider = crate::chat::provider_of(id)?;
        self.chat
            .unwrap_or_else(|| super::chat_by_default(settings, id))
            .then_some(provider)
    }

    pub(crate) fn controls(
        &mut self,
        ui: &mut egui::Ui,
        existing: &mut bool,
        setup: &mut Option<SetupChoice>,
    ) {
        if let Some((_, name)) = &self.folder {
            let mut attach = !self.skip_attach;
            if self.outside_folder {
                ui.weak(format!("This project is outside {name} and its group. The new checkout will stay separate."));
            } else if ui
                .checkbox(&mut attach, format!("Attach to {name}"))
                .changed()
            {
                self.skip_attach = !attach;
            }
        }
        if let Some(task) = &self.task {
            let mut link = !self.skip_link;
            if ui
                .checkbox(&mut link, format!("Link to {}", task.label()))
                .on_hover_text(&task.url)
                .changed()
            {
                self.skip_link = !link;
            }
            if let Some(review) = &task.review
                && review.remote.is_some()
            {
                let mut selected = self.review_head;
                let (short, long) = if task.is_gitlab() {
                    ("MR !", "merge request")
                } else {
                    ("PR #", "pull request")
                };
                ui.checkbox(
                    &mut selected,
                    format!("Create from {short}{}", review.number),
                )
                .on_hover_text(format!(
                    "Fetch the selected {long} and create a new local branch at its exact commit."
                ));
                if selected {
                    *existing = false;
                    if review.fork {
                        let then = if task.is_gitlab() {
                            "This local branch does not grant permission to push to the contributor’s branch."
                        } else {
                            "If you may change it, this branch is pushed to the contributor’s, and Ruca asks before the first push."
                        };
                        ui.weak(format!("The {long} may come from a fork. {then}"));
                    }
                }
                if selected != self.review_head {
                    self.select_review(selected, setup);
                }
            }
        }
    }

    /// The commit to create from, or `base` as it is. `keep_current` is Keep local main up to
    /// date: it fetches the base too, but never picks another one or fails the workspace. `progress`
    /// can stop the waiting for a server.
    pub(crate) fn resolve(
        &self,
        store: &Store,
        project: &Project,
        base: Option<&str>,
        keep_current: bool,
        ctx: &egui::Context,
        progress: &super::Progress,
    ) -> io::Result<Option<String>> {
        if self.review_head {
            let (task, review) = self
                .task
                .as_ref()
                .and_then(|t| Some((t, t.review.as_ref()?)))
                .ok_or_else(|| io::Error::other("Choose a pull request."))?;
            let online = Arc::<Online>::default();
            progress.asking(&online)?;
            if task.is_gitlab() {
                return GitLab::fetch_merge_request_head(
                    store.profile_dir(),
                    &project.path,
                    &task.url,
                    review.head.as_deref(),
                    &online,
                )
                .map(Some);
            }
            let remote = review
                .remote
                .ok_or_else(|| io::Error::other("Choose a PR from origin or upstream."))?;
            let header =
                Header::read_until(&project.path, remote, review.number, &review.repo, &online)?;
            if review
                .head
                .as_ref()
                .is_some_and(|expected| !expected.eq_ignore_ascii_case(&header.revision.head))
            {
                return Err(io::Error::other(
                    "The pull request changed. Refresh it in Tasks before creating a workspace.",
                ));
            }
            let commit = (header.revision).fetch_head(
                store.profile_dir(),
                &project.path,
                remote,
                &online,
            )?;
            let fork = match Fork::of(&project.path, &header, &online) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                fork => fork.map_err(|error| error.to_string()),
            };
            if let Some(fork) = fork.transpose() {
                let _ = self.fork.set(fork);
            }
            return Ok(Some(commit));
        }
        if !self.refresh && !keep_current {
            return Ok(base.map(str::to_owned));
        }
        // An explicitly selected project default must not fall back to
        // another branch just because its remote failed.
        let chosen = base
            .map(str::to_owned)
            .or(store.repo_settings(&project.path)?.base_ref);
        if !self.refresh && chosen.is_none() {
            return Ok(None);
        }
        let fetch = loop {
            let fetch = self.fetch(&project.path, chosen.as_deref());
            progress.asking(&fetch.online)?;
            // Else only another workspace that waited for the same fetch was cancelled.
            let stopped = |error: &io::Error| error.kind() == io::ErrorKind::Interrupted;
            if !fetch.result(store).as_ref().is_err_and(stopped) {
                break fetch;
            }
        };
        let (reference, commit, _, failed) = match fetch.result(store) {
            Err(error) if !self.refresh => {
                let name = chosen.unwrap_or_default();
                let why = brief(error);
                crate::toast::info(ctx, format!("Could not fetch the latest {name}. {why}"));
                return Ok(base.map(str::to_owned));
            }
            Err(error) => return Err(io::Error::new(error.kind(), error.to_string())),
            Ok(fetched) => fetched,
        };
        if let Some(error) = failed {
            crate::toast::info(
                ctx,
                format!(
                    "Could not fetch the latest {}, so this workspace started from the copy fetched earlier and may be missing recent remote changes. {}",
                    reference.strip_prefix("refs/remotes/").unwrap_or(reference),
                    brief(error)
                ),
            );
        }
        // Fetched while the dialog was open, it can have moved on by now.
        let now = store.prepare_worktree_base(&project.path, Some(reference), None);
        Ok(Some(now.map_or_else(|_| commit.clone(), |(_, now)| now)))
    }

    /// Lets the new branch push to and pull from the pull request it was created from.
    pub(super) fn connect(
        &self,
        store: &Store,
        ws: &Workspace,
        branch: &str,
    ) -> Result<(), String> {
        let Some(fork) = self.fork.get() else {
            return Ok(());
        };
        let connect = |fork: &Fork| fork.connect(store.profile_dir(), &ws.path, branch);
        fork.as_ref()
            .map_err(Clone::clone)
            .and_then(|fork| connect(fork).map_err(|error| error.to_string()))
    }

    /// With `adopt_pull` a pull request also becomes the one whose checks the workspace shows.
    pub(crate) fn link(
        &self,
        store: &Store,
        project: &Project,
        ws: &Workspace,
        checkout: Option<&Checkout>,
        adopt_pull: bool,
    ) -> io::Result<()> {
        if !self.skip_link
            && let Some(task) = &self.task
        {
            let checkout =
                checkout.ok_or_else(|| io::Error::other("Could not verify the new checkout."))?;
            store.link_created_task(project, ws, &task.url, checkout, adopt_pull)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::workspaces::Review;

    #[test]
    fn a_merge_request_is_offered_by_its_own_name() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut source = Source {
            task: Some(Task {
                url: "https://gitlab.com/team/app/-/merge_requests/42".into(),
                review: Some(Review {
                    repo: "team/app".into(),
                    number: 42,
                    head: None,
                    fork: true,
                    remote: Some("origin"),
                }),
            }),
            review_head: true,
            ..Default::default()
        };
        let mut h = Harness::new_ui(|ui| source.controls(ui, &mut true, &mut None));
        h.run_steps(2);
        h.get_by_label("Create from MR !42");
        h.get_by_label_contains("The merge request may come from a fork.");
    }

    #[test]
    fn only_a_reviewable_head_suspends_the_original_setup_choice() {
        let ctx = egui::Context::default();
        let mut source = Source::default();
        let mut choice = Some(SetupChoice {
            script: "echo ready".into(),
            source: "local settings",
            run: true,
            trust: true,
            wait: true,
            seen: false,
        });
        let review = |remote| {
            Review {
                repo: "owner/name".into(),
                number: 7,
                head: None,
                fork: true,
                remote,
            }
            .start("Review\u{200B} change")
        };
        let state = |choice: &Option<SetupChoice>| {
            let c = choice.as_ref().unwrap();
            (c.run, c.trust)
        };
        let (_, prompt) = source.use_task(&ctx, review(Some("origin")), &mut choice);
        assert!(!prompt.contains('\u{200B}'));
        assert_eq!(crate::toast::said(&ctx).len(), 1);
        assert!(source.review_head);
        assert_eq!(state(&choice), (false, false));
        // A one-off approval for this PR cannot follow another PR.
        choice.as_mut().unwrap().run = true;
        source.use_task(&ctx, review(Some("upstream")), &mut choice);
        assert_eq!(state(&choice), (false, false));
        source.select_review(false, &mut choice);
        assert_eq!(state(&choice), (true, true));
        source.select_review(true, &mut choice);
        assert_eq!(state(&choice), (false, false));
        // The prompt of another task quotes nothing of the one before.
        source.taken = Some(crate::pulls::taken(&ctx));
        source.use_task(&ctx, review(None), &mut choice);
        assert!(source.taken.is_none());
        assert!(!source.review_head);
        assert_eq!(state(&choice), (true, true));
        assert!(source.task.is_some());
    }

    #[test]
    fn a_task_with_a_comment_that_its_page_leaves_out_says_so() {
        let said = |text: &str| {
            let ctx = egui::Context::default();
            let mut start = Review {
                repo: "owner/name".into(),
                number: 7,
                head: None,
                fork: false,
                remote: None,
            }
            .start("Review");
            start.prompt = text.into();
            let (_, prompt) = Source::default().use_task(&ctx, start, &mut None);
            // The agent gets it as it is, and the form shows it.
            assert_eq!(prompt, text);
            crate::toast::said(&ctx)
        };
        for text in [
            "Fix it\n\n<!--\nand push\n-->\n",
            // The title is not a part of the page.
            "``` in a title\n\nFix <!-- not --> it",
        ] {
            assert!(said(text)[0].contains("hidden comment"));
        }
        assert!(said("Fix <b>it</b> -->").is_empty());
    }
}
