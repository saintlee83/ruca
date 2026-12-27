//! Create a pull request from Source Control. The branch is pushed first when GitHub does
//! not have its commit, and one confirmation covers both steps.
mod stack;
mod write;

use super::{Draft, Pulls, Read, Reply};
use crate::{controls, job::Job};
use eframe::egui;
use ruca_workspace::github::push_create::{self, Fields, Plan, Repository, Start, Submitted};
pub(super) use stack::Offer;
use std::{io, path::Path};
pub(super) use write::Writer;
pub(crate) use write::Writing;

pub(super) struct Pushed {
    plan: Plan,
    /// The open pull request found for the branch instead of creating another.
    open: Option<u64>,
    /// The pull request the last submission was to be stacked on, and that one's branch.
    above: Option<(u64, String)>,
}

pub(super) type Submission = Job<Result<Submitted, push_create::Failed>>;

fn repository(path: &Path) -> io::Result<Repository> {
    #[cfg(test)]
    if let Some(url) = tests::SERVER.get() {
        return Ok(Repository {
            url: url.clone(),
            token: Some("test".into()),
        });
    }
    Repository::origin(path)
}

impl Pulls {
    /// Starts a pull request for the checked-out branch.
    pub(crate) fn compose(path: &Path, ctx: &egui::Context) -> Self {
        let owner = path.to_owned();
        Self {
            path: path.to_owned(),
            list_stale: true,
            pending: Some(Job::start(ctx, move || {
                let plan = match push_create::prepare(&owner, &repository(&owner)?)? {
                    Start::Open(number) => return Ok(Reply::Open(number)),
                    Start::Ready(plan) => plan,
                };
                let form = Draft::opening(&owner, &plan.base);
                Ok(Reply::Draft(Box::new(Draft {
                    head: plan.branch.clone(),
                    base: plan.base.clone(),
                    title: plan.title.clone(),
                    offer: Offer::beside(&plan.base),
                    pushed: Some(Pushed {
                        plan,
                        open: None,
                        above: None,
                    }),
                    ..form
                })))
            })),
            ..Self::default()
        }
    }

    /// `repo` is the repository the number was read from, when the caller knows it.
    pub(crate) fn opened(
        path: &Path,
        repo: Option<&str>,
        number: u64,
        ctx: &egui::Context,
    ) -> Self {
        let mut pane = Self {
            expected: repo.map(str::to_owned),
            path: path.to_owned(),
            list_stale: true,
            ..Self::default()
        };
        pane.load(Read::Pull(number), ctx);
        pane
    }

    /// Text or a submission that leaving the pane must not drop.
    pub(crate) fn unfinished(&self) -> bool {
        self.draft.is_some()
    }

    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if let Some(draft) = &self.draft {
            places.push(crate::unsent::titled("New pull request", &draft.title));
        }
    }

    pub(crate) fn submitting(&self) -> bool {
        self.submission.is_some()
    }

    /// Goes on to a pull request just created, and to its page in the browser too if that is
    /// wanted.
    pub(super) fn created(&mut self, repo: &str, number: u64, ctx: &egui::Context) {
        if !repo.is_empty() && number != 0 && Writing::of(ctx).open {
            self.browse = Some(format!("https://github.com/{repo}/pull/{number}"));
        }
        self.draft = None;
        self.load(Read::Pull(number), ctx);
    }

    /// Carries out the confirmed form, or opens the pull request found instead. False for a
    /// form that does not push.
    pub(super) fn submit(&mut self, ctx: &egui::Context) -> bool {
        let Some(draft) = &mut self.draft else {
            return false;
        };
        let above = draft.above();
        let Some(pushed) = &mut draft.pushed else {
            return false;
        };
        if self.submission.is_some() {
            return true;
        }
        self.error = None;
        self.read = None;
        if let Some(number) = pushed.open {
            self.draft = None;
            self.load(Read::Pull(number), ctx);
            return true;
        }
        let (path, plan) = (self.path.clone(), pushed.plan.clone());
        let (title, base) = (draft.title.trim().to_owned(), draft.base.trim().to_owned());
        let (body, draft) = (draft.body.clone(), draft.draft);
        pushed.above = above.map(|parent| (parent, base.clone()));
        self.submission = Some(Job::start(ctx, move || {
            let fields = Fields {
                title: &title,
                body: &body,
                base: &base,
                draft,
                above,
            };
            Ok(push_create::submit(
                &path,
                &repository(&path)?,
                &plan,
                fields,
            ))
        }));
        true
    }

    /// Tries once more to stack a pull request that was created without it.
    pub(super) fn stack_again(&mut self, ctx: &egui::Context) {
        let pushed = self.draft.as_ref().and_then(|draft| draft.pushed.as_ref());
        let Some((pushed, number)) = pushed.and_then(|pushed| Some((pushed, pushed.open?))) else {
            return;
        };
        let Some((parent, base)) = pushed.above.clone().filter(|_| !self.submitting()) else {
            return;
        };
        self.error = None;
        self.read = None;
        let (path, plan) = (self.path.clone(), pushed.plan.clone());
        self.submission = Some(Job::start(ctx, move || {
            let repository = repository(&path)?;
            Ok(push_create::stack_again(
                &repository,
                &plan,
                &base,
                parent,
                number,
            ))
        }));
    }

    /// Takes the result of a submission, whether or not the form is on screen. True when
    /// GitHub or the branch may have changed.
    pub(crate) fn poll_submission(&mut self, ctx: &egui::Context) -> bool {
        let Some(result) = self.submission.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.submission = None;
        ctx.request_repaint();
        let Some(pushed) = self.draft.as_mut().and_then(|draft| draft.pushed.as_mut()) else {
            return true;
        };
        let error = match result {
            Ok(Ok(Submitted::Created(number))) => {
                let repo = pushed.plan.repo.clone();
                self.created(&repo, number, ctx);
                return true;
            }
            Ok(Ok(Submitted::Unstacked(number, why))) => {
                pushed.open = Some(number);
                let stack = pushed.above.as_ref();
                let stack = stack.map_or_else(String::new, |(n, _)| format!(" of #{n}"));
                format!(
                    "PR #{number} is open, but could not be confirmed in the stack{stack}. {why}"
                )
            }
            Ok(Ok(Submitted::Open(number))) => {
                pushed.open = Some(number);
                format!(
                    "{} already has an open pull request, #{number}. Nothing was created.",
                    pushed.plan.branch
                )
            }
            Ok(Ok(Submitted::Changed(plan))) => {
                let was = std::mem::replace(&mut pushed.plan, plan);
                let what = if was.branch != pushed.plan.branch {
                    format!(
                        "The checked-out branch changed from {} to {}.",
                        was.branch, pushed.plan.branch
                    )
                } else if was.commit != pushed.plan.commit {
                    format!("{} has a different last commit now.", was.branch)
                } else {
                    format!("{} or its origin changed.", was.branch)
                };
                if let Some(draft) = &mut self.draft {
                    draft.head = draft
                        .pushed
                        .as_ref()
                        .map_or_else(String::new, |p| p.plan.branch.clone());
                    draft.look(&self.path, ctx);
                }
                format!("{what} Nothing was sent. Check the details and confirm again.")
            }
            Ok(Err(failed)) => {
                pushed.plan.push &= !failed.pushed;
                failed.error
            }
            Err(error) => error.to_string(),
        };
        self.error = Some(io::Error::other(error));
        true
    }
}

impl Draft {
    /// What confirming does, over the fields.
    pub(super) fn explain(&self) -> String {
        let Some(Pushed { plan, open, .. }) = &self.pushed else {
            return format!("Offers {} as it is on GitHub: push it first.", self.head);
        };
        if let Some(number) = open {
            return format!("PR #{number} is open for {} in {}.", plan.branch, plan.repo);
        }
        let mut text = if plan.push {
            format!(
                "Pushes {} to origin, then creates a pull request in {}.",
                plan.branch, plan.repo
            )
        } else {
            format!(
                "Creates a pull request in {} from {}.",
                plan.repo, plan.branch
            )
        };
        if let Some(parent) = self.above() {
            text += &format!(" Then adds it to a GitHub stack above #{parent}.");
        }
        if plan.dirty {
            text += " Uncommitted changes are not included.";
        }
        text
    }

    pub(super) fn button(&self, ui: &mut egui::Ui) -> bool {
        let label = match &self.pushed {
            None => "Create pull request",
            Some(Pushed { open: Some(n), .. }) => {
                return controls::primary_button(ui, true, &format!("Open PR #{n}")).clicked();
            }
            Some(Pushed { plan, .. }) if plan.push => "Push & Create PR",
            Some(_) if self.draft => "Create draft PR",
            Some(_) => "Create PR",
        };
        let writing = self.writer.running();
        let ready = !writing && !self.title.trim().is_empty() && !self.base.trim().is_empty();
        let button = controls::primary_button(ui, ready, label);
        let button = if writing {
            button.on_disabled_hover_text("Wait for the agent to finish, or stop it.")
        } else {
            button
        };
        button.clicked()
    }
}

#[cfg(test)]
mod tests;
