//! Submission context belongs to a worktree. Keep it separate from the message
//! currently in the editor and from the next stage of Commit & Push / Sync.
use super::{Entry, Icon, Job, Op, Operation, Resolution, Status, Ui, Uuid, controls, egui};
use crate::{Desktop, Page, right_sidebar::Activity};
use regex::Regex;
use ruca_workspace::{
    index::conflict::markers::Left,
    index::{
        online::Online,
        remote::{self, Destination},
    },
    redact,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
};

pub(super) type Files = Vec<(String, String)>;

pub(super) fn files(list: &[Entry]) -> Files {
    list.iter()
        .map(|e| (e.path.clone(), e.code.to_string()))
        .collect()
}

enum Attempt {
    Commit(String, Files),
    Push(String, Files),
}

pub(super) struct Context {
    pub branch: Option<String>,
    commit: Option<Attempt>,
    push: Option<Attempt>,
    /// Git changes files for it, and would leave them half done if the window took its pipes away.
    settles: bool,
    /// The conflict that cannot be settled unasked, and what is left of it.
    pub asks: Option<(Resolution, Box<Left>)>,
    /// The task whose push waits for an answer, and where it goes.
    pub pushes: Option<(Op, Destination)>,
    /// The branch that was checked out.
    on: String,
    pub online: Arc<Online>,
}

impl Context {
    pub fn capture(op: &Op, message: &str, status: Option<&Status>) -> Self {
        let branch = match op {
            Op::Switch(target) => Some(target.name().to_owned()),
            _ => None,
        };
        let commits = matches!(
            op,
            Op::Commit | Op::CommitThen(_) | Op::ForcePush(_, Some(_))
        );
        let commit = commits.then(|| {
            Attempt::Commit(
                message.to_owned(),
                status.map(|s| files(&s.staged)).unwrap_or_default(),
            )
        });
        let pushes = match op {
            Op::Remote(then) | Op::CommitThen(then) => {
                then.iter().any(|op| matches!(op, Operation::Push { .. }))
            }
            Op::ForcePush(..) => true,
            _ => false,
        };
        let push = pushes.then(|| {
            Attempt::Push(
                status.map(|s| s.branch.clone()).unwrap_or_default(),
                status
                    .map(|s| [files(&s.staged), files(&s.unstaged)].concat())
                    .unwrap_or_default(),
            )
        });
        Self {
            branch,
            commit,
            push,
            settles: match op {
                Op::Remote(then) | Op::CommitThen(then) => {
                    then.iter().any(|op| matches!(op, Operation::Update(_)))
                }
                Op::Resolve(..)
                | Op::RebaseFromBase(_)
                | Op::Merge(..)
                | Op::Rebase(..)
                | Op::Continue(_)
                | Op::Leave(_) => true,
                _ => false,
            },
            asks: None,
            pushes: None,
            on: status.map(|s| s.branch.clone()).unwrap_or_default(),
            online: Arc::default(),
        }
    }
}

/// A remote failure is distinct from an error producing the local commit.
/// Only a failed push may use the push-recovery recipe.
pub(super) enum Outcome {
    Done(String),
    RemoteError(Operation, io::Error),
    /// The user stopped a transfer, which is no failure to fix.
    Stopped(String),
    /// The user stopped what works in the checkout. Whether the commit was made all the same.
    Halted(String, bool),
    /// Nothing was done, as the file may still have conflict markers.
    Asks(Resolution, Box<Left>),
    /// Nothing was done, as the branch would be pushed to another place than usual.
    AsksPush(Box<Op>, Destination),
}

#[derive(Default)]
pub(super) struct Actions {
    pub message: String,
    pub drafting: Option<(String, Job<String>)>,
    pending: Option<(Context, Job<Outcome>)>,
    latest: Option<Result<String, String>>,
    committed_before_error: bool,
    /// The branch of the pull that failed, and whether a push was to follow.
    on: String,
    pushes: bool,
    failure: Option<Failure>,
    details: bool,
    fix: bool,
}

impl Actions {
    pub fn written(&self) -> bool {
        !self.message.trim().is_empty()
    }

    pub fn park(&mut self) {
        self.details = false;
        self.fix = false;
        self.drafting = None;
        self.latest = None;
        self.committed_before_error = false;
        // A completed switch can refresh its owner's status, but must never
        // navigate from a workspace the user visited in the meantime.
        if let Some((context, _)) = &mut self.pending {
            context.branch = None;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.message.is_empty() && self.pending.is_none() && self.failure.is_none()
    }

    pub fn has_dialog(&self) -> bool {
        self.details
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Clears the last attempt, as another one begins in its place.
    pub fn forget_failure(&mut self) {
        self.latest = None;
        self.committed_before_error = false;
        self.failure = None;
        self.details = false;
    }

    /// A commit with `message` failed that was not started from here.
    pub fn commit_failed(&mut self, message: String, staged: Files, error: &str) {
        self.forget_failure();
        let attempt = Attempt::Commit(message, staged);
        self.failure = Some(Failure::new(attempt, error, None, false));
    }

    pub fn finish_resolving(&self) {
        if let Some((of, job)) = self.pending.as_ref().filter(|(of, _)| of.settles) {
            // It is not to wait for a server first.
            of.online.leave();
            job.settle(std::time::Duration::from_secs(10));
        }
    }

    pub fn start(&mut self, context: Context, job: Job<Outcome>) {
        self.latest = None;
        self.committed_before_error = false;
        self.details = false;
        self.fix = false;
        if context.commit.is_some() || context.push.is_some() || context.branch.is_some() {
            self.failure = None;
        }
        self.drafting = None;
        self.pending = Some((context, job));
    }

    pub fn poll_draft(&mut self) {
        if let Some((initial, job)) = &self.drafting
            && let Some(result) = job.poll()
        {
            if &self.message == initial {
                match result {
                    Ok(message) => self.message = message,
                    Err(e) => self.latest = Some(Err(e.to_string())),
                }
            }
            self.drafting = None;
        }
    }

    pub fn poll(&mut self) -> Option<Context> {
        let result = self.pending.as_ref()?.1.poll()?;
        let (mut context, _) = self.pending.take()?;
        let committed = context.commit.is_some()
            && match &result {
                Ok(Outcome::Halted(_, made)) => *made,
                Ok(Outcome::Asks(..) | Outcome::AsksPush(..)) | Err(_) => false,
                Ok(_) => true,
            };
        // A successful commit owns only the draft submitted with it. A
        // subsequent failed transfer must not encourage a duplicate commit.
        if committed
            && let Some(Attempt::Commit(submitted, _)) = &context.commit
            && submitted == &self.message
        {
            self.message.clear();
        }
        let (attempt, error) = match result {
            Ok(Outcome::Done(text)) => {
                self.latest = Some(Ok(text));
                return Some(context);
            }
            Ok(Outcome::Asks(resolution, left)) => {
                context.asks = Some((resolution, left));
                return Some(context);
            }
            Ok(Outcome::AsksPush(op, to)) => {
                context.pushes = Some((*op, to));
                return Some(context);
            }
            Ok(Outcome::Halted(text, _)) => {
                context.branch = None;
                self.latest = Some(Ok(text));
                return Some(context);
            }
            Ok(Outcome::Stopped(text)) => {
                self.committed_before_error = committed;
                self.latest = Some(Ok(text));
                return Some(context);
            }
            Ok(Outcome::RemoteError(op, error)) => {
                let push = matches!(op, Operation::Push { .. });
                self.pushes = !push && context.push.is_some();
                self.on = std::mem::take(&mut context.on);
                (context.push.take().filter(|_| push), error)
            }
            Err(error) => (context.commit.take(), error),
        };
        context.branch = None;
        let (text, why) = (error.to_string(), remote::why(&error));
        if let Some(attempt) = attempt {
            self.failure = Some(Failure::new(attempt, &text, why, committed));
        } else {
            self.committed_before_error = committed;
            self.latest = Some(Err(text));
        }
        Some(context)
    }

    /// What the last attempt said, and what the user then chose to do about it. A pull is offered
    /// for `on`, the branch that is free for one, and not for another than it was asked for.
    pub fn notice(&mut self, ui: &mut Ui, worktree: &Path, on: Option<&str>) -> Option<Op> {
        let mut chosen = None;
        if self.committed_before_error {
            ui.label("The commit succeeded locally.");
        }
        match &self.latest {
            Some(Ok(text)) if !text.is_empty() => {
                ui.label(egui::RichText::new(text).size(12.0).weak());
            }
            Some(Err(error))
                if [remote::PULL_DIVERGED, remote::PULL_REWRITTEN].contains(&error.as_str()) =>
            {
                let rewritten = error == remote::PULL_REWRITTEN;
                let here = on == Some(self.on.as_str());
                let how = here
                    .then(|| super::pull_policy::show(ui, worktree, rewritten, self.pushes))
                    .flatten();
                let push = self.pushes.then_some(super::remote_actions::PUSH);
                chosen = how.map(|how| {
                    Op::Remote([Operation::Update(how)].into_iter().chain(push).collect())
                });
            }
            Some(Err(error)) => said(ui, error),
            _ => {}
        }
        let Some(failure) = &self.failure else {
            return chosen;
        };
        let mut dismiss = false;
        ui.push_id(failure.id, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, failure.title());
                if let Some(kind) = failure.kind {
                    ui.weak(kind);
                }
                dismiss = controls::small_icon_button(ui, Icon::Close, "Dismiss failure").clicked();
            });
            if failure.committed {
                ui.label("The commit succeeded locally.");
            }
            ui.add(
                egui::Label::new(egui::RichText::new(&failure.summary).monospace().size(12.0))
                    .wrap(),
            );
            ui.horizontal_wrapped(|ui| {
                self.fix = controls::ghost_button(ui, true, "AI Fix").clicked();
                let draft_changed = matches!(&failure.attempt, Attempt::Commit(original, _) if original != &self.message);
                if failure.expanded || draft_changed {
                    self.details |= controls::ghost_button(ui, true, "Details").clicked();
                } else {
                    failure.copy(ui);
                }
            });
        });
        if dismiss {
            self.failure = None;
            self.details = false;
        }
        chosen
    }
}

/// The tasks at work in each checkout, whichever page began them.
type Started = Arc<Mutex<Vec<(PathBuf, Weak<Online>)>>>;

fn started(ctx: &egui::Context) -> Started {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Started>("git-at-work".into())
            .clone()
    })
}

/// For the Git commands of a task in `worktree`, which Source Control then shows and can stop for
/// as long as the task has this.
pub(crate) fn at_work(ctx: &egui::Context, worktree: &Path) -> Arc<Online> {
    let shown = ctx.clone();
    let online = Arc::new(Online::waking(move || shown.request_repaint()));
    let started = started(ctx);
    let mut started = started.lock().unwrap_or_else(PoisonError::into_inner);
    started.retain(|(_, task)| task.strong_count() > 0);
    started.push((worktree.to_owned(), Arc::downgrade(&online)));
    online
}

/// A way out of each Git command in `worktree` that takes long, and what it says meanwhile.
pub(super) fn ways_out(ui: &mut Ui, worktree: &Path) {
    let started = started(ui.ctx());
    let tasks: Vec<_> = started
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(at, _)| at == worktree)
        .filter_map(|(_, task)| task.upgrade())
        .collect();
    for (index, online) in tasks.iter().enumerate() {
        ui.push_id(("at-work", index), |ui| way_out(ui, online));
    }
}

pub(super) fn way_out(ui: &mut Ui, online: &Online) {
    let Some(work) = online.work() else {
        return;
    };
    ui.horizontal(|ui| {
        let stopping = online.stopped();
        if work.stops() && controls::ghost_button(ui, !stopping, "Stop").clicked() {
            online.stop();
        }
        let text = if stopping {
            "Stopping…"
        } else if work.server {
            "Waiting for the remote…"
        } else {
            "Git is still at work…"
        };
        ui.label(egui::RichText::new(text).size(12.0).weak());
    });
    if !work.said.is_empty() {
        output(ui, &work.said, true);
    }
}

struct Failure {
    id: Uuid,
    attempt: Attempt,
    summary: String,
    output: String,
    kind: Option<&'static str>,
    expanded: bool,
    committed: bool,
}

/// An error, and in an area of its own what Git said, which can be long.
pub(crate) fn said(ui: &mut Ui, error: &str) {
    let (error, output) = error.split_once("\n\n").unwrap_or((error, ""));
    let color = ui.visuals().error_fg_color;
    ui.colored_label(color, egui::RichText::new(error).size(12.0));
    if !output.is_empty() {
        self::output(ui, output, false);
    }
}

/// What Git and its hooks said. With `grows` its end stays in view.
fn output(ui: &mut Ui, text: &str, grows: bool) {
    egui::ScrollArea::vertical()
        .id_salt("git-said")
        .max_height(120.0)
        .stick_to_bottom(grows)
        .show(ui, |ui| {
            let text = egui::RichText::new(text).monospace().size(12.0);
            ui.add(egui::Label::new(text).wrap().selectable(true));
        });
}

/// What a command wrote, without colors and other control characters.
pub(crate) fn clean(raw: &str) -> String {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?:\x1b\]|\u{9d})[^\x07\x1b\u{9c}]*(?:\x07|\x1b\\|\u{9c}|$)|(?:\x1b\[|\u{9b})[0-?]*[ -/]*[@-~]|\x1b[ -/]*[0-~]"
    ).unwrap()
    });
    ANSI.replace_all(raw, "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

impl Failure {
    /// The words of a failed commit hint at a hook. For a push Git's own say `why`.
    fn new(attempt: Attempt, raw: &str, why: Option<&remote::Failure>, committed: bool) -> Self {
        static LINT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\b(?:eslint|oxlint|lint-staged|lint)\b").unwrap());
        static HOOK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\b(?:pre-commit|precommit|pre-push|husky)\b").unwrap()
        });
        let output = why.map_or_else(|| redact::shown(raw), |why| why.output.clone());
        let commit = matches!(attempt, Attempt::Commit(..));
        let hook = why.is_some_and(remote::Failure::hook);
        let (summary, kind) = if (commit || hook) && LINT.is_match(&output) {
            (
                if commit {
                    "Lint failed during commit."
                } else {
                    "Lint failed during push."
                }
                .to_owned(),
                Some("Lint"),
            )
        } else if hook || commit && HOOK.is_match(&output) {
            (
                if commit {
                    "Pre-commit hook failed."
                } else {
                    "Pre-push hook failed."
                }
                .to_owned(),
                Some("Hook"),
            )
        } else if let Some(why) = why {
            (why.sentence.clone(), None)
        } else {
            let first = output.lines().next().unwrap_or(if commit {
                "Commit failed."
            } else {
                "Push failed."
            });
            let mut compact = first.chars().take(160).collect::<String>();
            if compact.len() < first.len() {
                compact.push('…');
            }
            (compact, None)
        };
        let expanded =
            !output.is_empty() && !output.split_whitespace().eq(summary.split_whitespace());
        Self {
            id: Uuid::new_v4(),
            attempt,
            summary,
            output,
            kind,
            expanded,
            committed,
        }
    }

    fn title(&self) -> &'static str {
        match self.attempt {
            Attempt::Commit(..) => "Commit blocked",
            Attempt::Push(..) => "Push blocked",
        }
    }

    fn copy(&self, ui: &mut Ui) {
        if controls::ghost_button(ui, true, "Copy error").clicked() {
            let text = if self.output.is_empty() {
                &self.summary
            } else {
                &self.output
            };
            crate::toast::copy(ui.ctx(), text, "error");
        }
    }

    fn prompt(&self, path: &Path) -> (&'static str, String) {
        let path = path.display().to_string();
        match &self.attempt {
            Attempt::Commit(message, staged) => (
                "fixCommitFailure",
                crate::recipes::fix_commit(&path, message, staged, &self.summary, &self.output),
            ),
            Attempt::Push(branch, changed) => (
                "fixPushFailure",
                crate::recipes::fix_push(&path, branch, changed, &self.summary, &self.output),
            ),
        }
    }

    fn dialog(&self, ctx: &egui::Context, message: &mut String, fix: &mut bool) -> bool {
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new(("failure", self.id)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.0).clamp(240.0, 640.0));
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.heading(match self.attempt {
                    Attempt::Commit(..) => "Commit Failed",
                    Attempt::Push(..) => "Push Failed",
                });
                ui.label(&self.summary);
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() - 230.0).clamp(60.0, 460.0))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(&self.output).monospace())
                                .wrap()
                                .selectable(true),
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    self.copy(ui);
                    if let Attempt::Commit(original, _) = &self.attempt
                        && original != message
                    {
                        if message.is_empty() {
                            if controls::ghost_button(ui, true, "Restore message").clicked() {
                                message.clone_from(original);
                                close = true;
                            }
                        } else if controls::ghost_button(ui, true, "Copy attempted message")
                            .clicked()
                        {
                            crate::toast::copy(ctx, original, "commit message");
                        }
                    }
                    *fix = controls::primary_button(ui, true, "Fix with AI").clicked();
                    close |= controls::ghost_button(ui, true, "Close").clicked();
                });
            });
        close || modal.should_close()
    }
}

impl super::Review {
    /// The failure's dialog, and the agent request it or the panel's AI Fix made.
    pub(crate) fn recovery(&mut self, ctx: &egui::Context) -> Option<super::Activation> {
        let state = &mut self.actions;
        let (worktree, failure) = (self.worktree.as_ref()?, state.failure.as_ref()?);
        if state.details && failure.dialog(ctx, &mut state.message, &mut state.fix) {
            state.details = false;
        }
        std::mem::take(&mut state.fix).then(|| {
            state.details = false;
            let (action, prompt) = failure.prompt(worktree);
            super::Activation::Agent(action, prompt)
        })
    }
}

impl Desktop {
    /// Process these controls after the agent picker, so the key or click that
    /// asks for AI assistance cannot also confirm an agent launch.
    pub(crate) fn review_recovery_dialog(&mut self, ctx: &egui::Context) {
        if self.page != Page::Workbench
            || !self.right_sidebar_open
            || self.activity != Activity::SourceControl
            || self.workspace != self.review.worktree
        {
            self.review.actions.details = false;
            self.review.actions.fix = false;
            return;
        }
        if let Some(worktree) = self.workspace.clone()
            && let Some(request) = self.review.recovery(ctx)
        {
            self.activate_review(ctx, &worktree, Some(request));
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
