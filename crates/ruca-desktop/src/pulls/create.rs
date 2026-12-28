//! Create a pull request from Source Control. The branch is pushed first when GitHub does
//! not have its commit, and one confirmation covers both steps.
mod stack;
mod write;

use super::{Draft, Pulls, Reply};
use crate::{controls, job::Job};
use eframe::egui;
use ruca_workspace::github::push_create::{self, Fields, Plan, Repository, Start, Submitted};
pub(super) use stack::Offer;
use std::{io, path::Path};
pub(super) use write::Writer;
pub(crate) use write::Writing;

pub(super) struct Pushed {
    plan: Plan,
    /// In a project with an upstream, the repositories to choose from. Upstream goes first.
    choices: Vec<String>,
    /// Why upstream is not one of them.
    unread: Option<String>,
    /// The keyboard was on the choice that the form was read again for.
    refocus: bool,
    /// The open pull request found for the branch instead of creating another.
    open: Option<u64>,
    /// The pull request the last submission was to be stacked on, and that one's branch.
    above: Option<(u64, String)>,
}

pub(super) type Submission = Job<Result<Submitted, push_create::Failed>>;

fn origin(path: &Path) -> io::Result<Repository> {
    Repository::origin(path).map(here)
}

/// Origin or upstream, whichever is `repo`.
fn named(path: &Path, repo: &str) -> io::Result<Repository> {
    Repository::named(path, repo).map(here)
}

#[cfg(not(test))]
fn here(repository: Repository) -> Repository {
    repository
}

/// The same repository on the server of a test, if that has one.
#[cfg(test)]
fn here(mut repository: Repository) -> Repository {
    if let Some(server) = tests::SERVER.get() {
        for url in std::iter::once(&mut repository.url).chain(&mut repository.fork) {
            *url = url.replacen("https://api.github.com", server, 1);
        }
        repository.token = Some("test".into());
    }
    repository
}

/// The form for a pull request of the checked-out branch, or the one that is open for it.
pub(super) fn begin(path: &Path) -> io::Result<Reply> {
    let upstream = Repository::upstream(path).map(|found| found.map(here));
    let begun = push_create::begin(path, &origin(path)?, upstream)?;
    Ok(match begun.start {
        Start::Open(number) => Reply::Open(begun.repo, number),
        Start::Ready(plan) => Reply::Draft(Box::new(form(path, plan, begun.choices, begun.unread))),
    })
}

fn form(path: &Path, plan: Plan, choices: Vec<String>, unread: Option<String>) -> Draft {
    Draft {
        head: plan.branch.clone(),
        base: plan.base.clone(),
        title: plan.title.clone(),
        offer: Offer::beside(&plan.base),
        pushed: Some(Pushed {
            choices,
            unread,
            refocus: false,
            open: None,
            above: None,
            plan: plan.clone(),
        }),
        ..Draft::opening(path, plan.base_remote(), &plan.base)
    }
}

impl Pulls {
    /// Starts a pull request for the checked-out branch.
    pub(crate) fn compose(path: &Path, ctx: &egui::Context) -> Self {
        let owner = path.to_owned();
        Self {
            path: path.to_owned(),
            list_stale: true,
            pending: Some(Job::start(ctx, move || begin(&owner))),
            ..Self::default()
        }
    }

    /// Reads what the pull request starts from in the other repository. The form names that one
    /// only once it is read.
    pub(super) fn go_into(&mut self, repo: String, ctx: &egui::Context) {
        let pushed = self.draft.as_ref().and_then(|draft| draft.pushed.as_ref());
        let Some(choices) = pushed.map(|pushed| pushed.choices.clone()) else {
            return;
        };
        self.error = None;
        self.read = None;
        let path = self.path.clone();
        self.pending = Some(Job::start(ctx, move || {
            match push_create::prepare(&path, &named(&path, &repo)?)? {
                Start::Open(number) => Err(io::Error::other(format!(
                    "The branch already has an open pull request in {repo}, #{number}."
                ))),
                Start::Ready(plan) if !plan.repo.eq_ignore_ascii_case(&repo) => {
                    Err(io::Error::other(format!(
                        "{repo} is neither origin nor upstream of this project now."
                    )))
                }
                Start::Ready(plan) => Ok(Reply::Into(Box::new(form(&path, plan, choices, None)))),
            }
        }));
    }

    /// `repo` is the repository the number was read from, when the caller knows it.
    pub(crate) fn opened(
        path: &Path,
        repo: Option<&str>,
        number: u64,
        ctx: &egui::Context,
    ) -> Self {
        let mut pane = Self {
            path: path.to_owned(),
            list_stale: true,
            ..Self::default()
        };
        pane.turn_to(repo.map(str::to_owned), number, ctx);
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
        let repo = (!repo.is_empty()).then(|| repo.to_owned());
        self.turn_to(repo, number, ctx);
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
            let repo = pushed.plan.repo.clone();
            self.draft = None;
            self.turn_to(Some(repo), number, ctx);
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
            let repository = named(&path, &plan.repo)?;
            Ok(push_create::submit(&path, &repository, &plan, fields))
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
            let repository = origin(&path)?;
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
                let plan = &pushed.plan;
                // Only origin is left to choose, whatever else is different.
                let gone = was.fork.is_some() && plan.fork.is_none();
                let what = if gone {
                    format!("{} is not upstream of this project now.", was.repo)
                } else if let Some(what) = moved(&was, plan) {
                    what
                } else {
                    format!("{} or its origin changed.", was.branch)
                };
                if let Some(draft) = &mut self.draft
                    && let Some(Pushed { plan, choices, .. }) = &mut draft.pushed
                {
                    draft.head.clone_from(&plan.branch);
                    if gone {
                        draft.base.clone_from(&plan.base);
                        draft.offer = Offer::beside(&plan.base);
                        choices.clear();
                    } else if let Some(own) = choices.last_mut() {
                        own.clone_from(plan.fork.as_ref().unwrap_or(&plan.repo));
                    }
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

/// How the checkout is not as it was.
fn moved(was: &Plan, now: &Plan) -> Option<String> {
    if was.branch != now.branch {
        Some(format!(
            "The checked-out branch changed from {} to {}.",
            was.branch, now.branch
        ))
    } else if was.commit != now.commit {
        Some(format!("{} has a different last commit now.", was.branch))
    } else {
        None
    }
}

impl Draft {
    /// Takes on another repository and keeps the texts. Says what else is different.
    pub(super) fn go_into(&mut self, form: Self) -> Option<String> {
        let was = std::mem::replace(self, form);
        self.title = was.title;
        self.body = was.body;
        self.draft = was.draft;
        self.writer = was.writer.beside(std::mem::take(&mut self.writer));
        let (was, now) = (was.pushed?, self.pushed.as_mut()?);
        now.refocus = was.refocus;
        moved(&was.plan, &now.plan).map(|what| format!("{what} Check the details."))
    }

    /// Where the pull request goes, in a project with an upstream. Returns another choice.
    pub(super) fn repositories(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let pushed = self
            .pushed
            .as_mut()
            .filter(|pushed| pushed.open.is_none())?;
        if let Some(why) = &pushed.unread {
            ui.label(egui::RichText::new(why).size(12.0).weak());
        }
        if pushed.choices.len() < 2 {
            return None;
        }
        let mut chosen = None;
        ui.label(egui::RichText::new("Into repository").size(13.0));
        for (repo, remote) in pushed.choices.iter().zip(["upstream", "origin"]) {
            let on = *repo == pushed.plan.repo;
            let radio = ui.radio(on, format!("{repo} ({remote})"));
            if on && std::mem::take(&mut pushed.refocus) {
                radio.request_focus();
            }
            if radio.clicked() && !on {
                pushed.refocus = radio.has_focus();
                chosen = Some(repo.clone());
            }
        }
        chosen
    }

    /// Says whose issues the description refers to, where that is not the repository at hand.
    pub(super) fn references(&self, ui: &mut egui::Ui) {
        if let Some(pushed) = &self.pushed
            && pushed.plan.fork.is_some()
        {
            let text = format!(
                "#12 here is an issue or pull request of {}.",
                pushed.plan.repo
            );
            ui.label(egui::RichText::new(text).size(12.0).weak());
        }
    }

    /// What confirming does, over the fields.
    pub(super) fn explain(&self) -> String {
        let Some(Pushed { plan, open, .. }) = &self.pushed else {
            return format!("Offers {} as it is on GitHub: push it first.", self.head);
        };
        if let Some(number) = open {
            return format!("PR #{number} is open for {} in {}.", plan.branch, plan.repo);
        }
        let (branch, repo) = (&plan.branch, &plan.repo);
        let mut text = match &plan.fork {
            Some(fork) if plan.push => format!(
                "Pushes {branch} to origin ({fork}), then creates a pull request in {repo}."
            ),
            Some(fork) => format!("Creates a pull request in {repo} from {branch} of {fork}."),
            None if plan.push => {
                format!("Pushes {branch} to origin, then creates a pull request in {repo}.")
            }
            None => format!("Creates a pull request in {repo} from {branch}."),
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
        // With two to choose from it says which one, unless the name is too long for a button.
        let choice = self
            .pushed
            .as_ref()
            .filter(|pushed| pushed.choices.len() > 1);
        let label = match choice.map(|pushed| &pushed.plan.repo) {
            Some(repo) if repo.len() <= 40 => format!("{label} in {repo}"),
            _ => label.to_owned(),
        };
        let button = controls::primary_button(ui, ready, &label);
        let button = if writing {
            button.on_disabled_hover_text("Wait for the agent to finish, or stop it.")
        } else {
            button
        };
        button.clicked()
    }
}

#[cfg(test)]
pub(super) mod tests;
