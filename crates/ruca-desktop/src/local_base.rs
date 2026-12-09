//! Orca's card for the local base branch a new workspace could not update: one-click Sync for
//! commits only the local branch has, its Undo, and Stop checking, which turns Keep local main
//! up to date off. The Git runs off the UI thread, one operation at a time. While the setting
//! is off, Orca's suggestion to turn it on, for a branch only behind.

use crate::{job::Job, toast};
use eframe::egui;
use ruca_workspace::local_base::{self, Failure, Outcome, Reason, Report, Status};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The card's key, the key of Stop checking and Disable, and that of the word that the check
/// is off.
const CARD: &str = "local-base-ref";
const STOP: &str = "local-base-ref-stop-checking";
const OFF: &str = "local-base-ref-off";
/// How long Orca keeps what Undo needs after a Sync starts.
const UNDO_FOR: Duration = Duration::from_secs(60 * 60);
/// The suggestion's key, which its Keep up to date answers under too, and the keys of its
/// Not now, its close button and its confirmation's Settings link.
const SUGGESTION: &str = "local-base-ref-update-suggestion";
const NOT_NOW: &str = "local-base-ref-update-suggestion-not-now";
const CLOSED: &str = "local-base-ref-update-suggestion-closed";
pub const SETTINGS: &str = "local-base-ref-update-suggestion-settings";
/// How long Orca's confirmation stays, in seconds.
const CONFIRMED_FOR: f64 = 6.0;

/// The card on show, as Orca keeps one per repository and branch: one at a time here.
#[derive(Default)]
pub struct LocalBase {
    card: Option<Card>,
    /// A new workspace's report, until the card on show has taken what its buttons asked:
    /// every card answers to the same toast, so a click must reach the card it was made on.
    waiting: Option<(PathBuf, Report)>,
    /// The branch the suggestion on show names, until it is answered.
    asking: Option<String>,
}

struct Card {
    repo: PathBuf,
    report: Report,
    phase: Phase,
    /// Orca runs Undo at most once and within the hour after Sync started: a restore, or an
    /// outcome it cannot tell, uses it up.
    undo_used: bool,
    synced_at: Option<Instant>,
    job: Option<(Running, Job<Outcome>)>,
}

enum Phase {
    Rest,
    Synced {
        backup: String,
        checked_out_after: bool,
    },
    Restored {
        backup: String,
        checked_out_after: bool,
    },
    SyncFailed(Failure),
    SyncUncertain {
        backup: String,
    },
    UndoFailed {
        backup: String,
        failure: Failure,
    },
    UndoUncertain {
        backup: String,
    },
}

/// What the running Git is: Sync, Undo of the sync onto a backup, or a second look at one.
enum Running {
    Sync,
    Undo(String),
    Check(String),
}

impl LocalBase {
    /// A new workspace's report, shown by the next [`Self::poll`] once the card that is up
    /// has had its say.
    pub fn report(&mut self, ctx: &egui::Context, repo: PathBuf, report: Report) {
        self.waiting = Some((repo, report));
        ctx.request_repaint();
    }

    /// The report that waited becomes the card, unless one that runs Git or names a new
    /// branch is up: a newer report must not take its place. One of a branch only behind
    /// asks the suggestion instead, unless it was `answered` in the meantime.
    fn admit(&mut self, ctx: &egui::Context, answered: bool) {
        let Some((repo, report)) = self.waiting.take() else {
            return;
        };
        if let Status::Behind { commits } = report.status {
            if !answered {
                self.ask(ctx, report.branch, commits);
            }
            return;
        }
        if self.card.as_ref().is_some_and(|card| card.pinned(ctx)) {
            return;
        }
        let card = Card {
            repo,
            report,
            phase: Phase::Rest,
            undo_used: false,
            synced_at: None,
            job: None,
        };
        card.show(ctx);
        self.card = Some(card);
    }

    /// Orca's one-time prompt, which stays until it is answered.
    fn ask(&mut self, ctx: &egui::Context, branch: String, commits: u64) {
        let s = if commits == 1 { "" } else { "s" };
        let more = toast::Card {
            quiet: Some(("Not now".to_owned(), NOT_NOW)),
            closed: Some(CLOSED),
            ..Default::default()
        };
        toast::card(
            ctx,
            SUGGESTION,
            format!("Keep {branch} up to date?"),
            format!(
                "Local {branch} is {commits} commit{s} behind. Ruca can sync it so AI diffs stay accurate."
            ),
            Some(("Keep up to date".to_owned(), SUGGESTION)),
            more,
            f64::INFINITY,
        );
        self.asking = Some(branch);
    }

    /// Orca's answers to the suggestion: Keep up to date turns the setting on and says so in
    /// its place; the close button keeps it from being asked again, unless the setting is on
    /// by then; Not now only puts it away, so the next workspace asks again.
    fn answer(&mut self, ctx: &egui::Context, keep_up_to_date: &mut bool, closed: &mut bool) {
        if toast::acted(ctx, SUGGESTION)
            && let Some(branch) = self.asking.take()
        {
            *keep_up_to_date = true;
            let more = toast::Card {
                after: Some(("Settings".to_owned(), SETTINGS)),
                ..Default::default()
            };
            let body = format!("Ruca updates {branch} when you create a workspace.");
            toast::card(
                ctx,
                SUGGESTION,
                "Auto-sync is on",
                body,
                None,
                more,
                CONFIRMED_FOR,
            );
        }
        if toast::acted(ctx, CLOSED) {
            *closed |= !*keep_up_to_date;
            self.asking = None;
        }
        if toast::acted(ctx, NOT_NOW) {
            self.asking = None;
        }
    }

    /// Runs what the card's buttons asked for since the last frame and shows how it went, and
    /// takes the suggestion's answer, which `closed` keeps when it was closed for good.
    pub fn poll(&mut self, ctx: &egui::Context, keep_up_to_date: &mut bool, closed: &mut bool) {
        self.answer(ctx, keep_up_to_date, closed);
        let acted = toast::acted(ctx, CARD);
        if toast::acted(ctx, STOP) {
            *keep_up_to_date = false;
            if let Some(card) = &self.card {
                let branch = &card.report.branch;
                toast::card(
                    ctx,
                    OFF,
                    format!("Ruca will no longer update local {branch}"),
                    "Turn it back on in Settings › Keep local main up to date.",
                    None,
                    toast::Card::default(),
                    toast::STAYS,
                );
            }
        }
        if let Some(card) = &mut self.card {
            if acted {
                if card.job.is_none() {
                    card.act(ctx);
                }
                card.show(ctx);
            }
            if let Some(done) = card.job.as_ref().and_then(|(_, job)| job.poll())
                && let Some((running, _)) = card.job.take()
            {
                card.settle(running, done.unwrap_or_else(|e| Outcome::Failed(e.into())));
                card.show(ctx);
            }
        }
        // Only now: a click made on the card that was up has started its Git, which pins it.
        self.admit(ctx, *keep_up_to_date || *closed);
    }
}

impl Card {
    /// Orca's pin: while Git runs, and while the card says a branch was made or may have been
    /// and is still up.
    fn pinned(&self, ctx: &egui::Context) -> bool {
        let named = matches!(
            self.phase,
            Phase::Synced { .. }
                | Phase::SyncUncertain { .. }
                | Phase::UndoFailed { .. }
                | Phase::UndoUncertain { .. }
        );
        self.job.is_some() || named && toast::showing(ctx, CARD)
    }

    /// The card's button: Sync, Undo or Check again by its phase.
    fn act(&mut self, ctx: &egui::Context) {
        let Status::LocalOnly { request, .. } = &self.report.status else {
            return;
        };
        let (repo, request) = (self.repo.clone(), request.clone());
        self.job = Some(match &self.phase {
            Phase::Rest => {
                self.synced_at = Some(Instant::now());
                (
                    Running::Sync,
                    Job::start(ctx, move || Ok(local_base::sync(&repo, &request))),
                )
            }
            Phase::SyncUncertain { backup } => {
                let backup = backup.clone();
                let check = backup.clone();
                (
                    Running::Check(backup),
                    Job::start(ctx, move || {
                        Ok(local_base::reconcile(&repo, &request, &check))
                    }),
                )
            }
            Phase::Synced { backup, .. }
            | Phase::UndoFailed { backup, .. }
            | Phase::UndoUncertain { backup } => {
                let late = self.synced_at.is_none_or(|at| at.elapsed() > UNDO_FOR);
                if self.undo_used || late {
                    self.phase = Phase::UndoFailed {
                        backup: backup.clone(),
                        failure: Reason::NotEligible.into(),
                    };
                    return;
                }
                let backup = backup.clone();
                let undo = backup.clone();
                (
                    Running::Undo(backup),
                    Job::start(ctx, move || Ok(local_base::undo(&repo, &request, &undo))),
                )
            }
            Phase::Restored { .. } | Phase::SyncFailed(_) => return,
        });
    }

    /// Orca's outcome of each operation. Undo stays usable after a refusal Git proved.
    fn settle(&mut self, running: Running, outcome: Outcome) {
        self.phase = match (running, outcome) {
            (
                Running::Undo(_),
                Outcome::Done {
                    backup,
                    checked_out_after,
                },
            ) => {
                self.undo_used = true;
                Phase::Restored {
                    backup,
                    checked_out_after,
                }
            }
            (Running::Undo(_), Outcome::Uncertain { backup }) => {
                self.undo_used = true;
                Phase::UndoUncertain { backup }
            }
            (Running::Undo(backup), Outcome::Failed(failure)) => {
                Phase::UndoFailed { backup, failure }
            }
            (
                _,
                Outcome::Done {
                    backup,
                    checked_out_after,
                },
            ) => Phase::Synced {
                backup,
                checked_out_after,
            },
            (_, Outcome::Uncertain { backup }) | (Running::Check(backup), Outcome::Failed(_)) => {
                Phase::SyncUncertain { backup }
            }
            (Running::Sync, Outcome::Failed(failure)) => Phase::SyncFailed(failure),
        };
    }

    /// Orca's card of each phase, with Orca's words.
    fn show(&self, ctx: &egui::Context) {
        let Status::LocalOnly { commits, .. } = self.report.status else {
            return not_updated(ctx, &self.report);
        };
        let (branch, remote) = (&self.report.branch, &self.report.remote);
        let s = if commits == 1 { "" } else { "s" };
        let running = self.job.as_ref().map(|(running, _)| running);
        // A running action keeps its place, disabled, under its running label.
        let busy = |idle: &'static str, running_label| {
            if running.is_some() {
                running_label
            } else {
                idle
            }
        };
        let mut more = toast::Card {
            running: running.is_some(),
            ..Default::default()
        };
        let (title, reason, label) = match (running, &self.phase) {
            (Some(Running::Sync), _) | (None, Phase::Rest) => {
                if running.is_none() {
                    more.tip =
                        format!("Move {commits} commit{s} to a new branch, then match {remote}");
                }
                more.link = Some((format!("Stop checking {branch}"), STOP));
                let reason = format!("{commits} commit{s} only on local {branch}.");
                (
                    format!("{branch} not updated"),
                    reason,
                    Some(busy("Sync", "Syncing…")),
                )
            }
            (Some(Running::Undo(backup)), _) | (None, Phase::Synced { backup, .. }) => {
                more.details.push(format!("{branch} now matches {remote}."));
                if let (
                    None,
                    Phase::Synced {
                        checked_out_after: true,
                        ..
                    },
                ) = (running, &self.phase)
                {
                    let line = format!("Files in the open {branch} checkout weren’t changed.");
                    more.details.push(line);
                    more.open = true;
                }
                let reason = format!("New branch {backup} has your {commits} commit{s}");
                (
                    format!("{branch} synced"),
                    reason,
                    Some(busy("Undo", "Undoing…")),
                )
            }
            (Some(Running::Check(backup)), _) | (None, Phase::SyncUncertain { backup }) => {
                let reason = format!("{backup} may have your commits");
                more.details.push(reason.clone());
                let label = busy("Check again", "Checking…");
                (format!("{branch} sync unconfirmed"), reason, Some(label))
            }
            (
                None,
                Phase::Restored {
                    backup,
                    checked_out_after,
                },
            ) => {
                // Beyond Orca, whose Undo says nothing of it: a checkout that claimed the
                // branch as it went back is told as Sync tells one.
                if *checked_out_after {
                    let line = format!("Files in the open {branch} checkout weren’t changed.");
                    more.details.push(line);
                    more.open = true;
                }
                let reason = format!("Your commits stay on {backup}");
                (format!("{branch} restored"), reason, None)
            }
            (None, Phase::SyncFailed(failure)) => {
                more.details.extend(failure.output.clone());
                let reason = failed(failure.reason, branch, false);
                (format!("{branch} not synced"), reason, None)
            }
            (None, Phase::UndoFailed { backup, failure }) => {
                more.details
                    .push(format!("Your commits are still on {backup}."));
                more.details.extend(failure.output.clone());
                // A refusal Git proved left Undo usable, so the card offers it again.
                let retry = matches!(
                    failure.reason,
                    Reason::CheckedOut | Reason::Unverifiable | Reason::Error
                );
                let reason = failed(failure.reason, branch, true);
                (
                    format!("{branch} not restored"),
                    reason,
                    retry.then_some("Undo"),
                )
            }
            (None, Phase::UndoUncertain { backup }) => {
                more.details
                    .push(format!("Your commits are still on {backup}."));
                let reason = format!("{backup} still has your commits");
                (
                    format!("{branch} restore unconfirmed"),
                    reason,
                    Some("Undo"),
                )
            }
        };
        // A restore only confirms what was asked and leaves on its own, unless it has a
        // checkout to tell of; every other card waits to be closed, as one says a branch
        // was made.
        let restored = matches!(
            (running, &self.phase),
            (
                None,
                Phase::Restored {
                    checked_out_after: false,
                    ..
                }
            )
        );
        let stays = if restored {
            toast::STAYS
        } else {
            f64::INFINITY
        };
        let action = label.map(|label| (label.to_owned(), CARD));
        toast::card(ctx, CARD, title, reason, action, more, stays);
    }
}

/// Orca's reason a Sync or Undo was refused.
fn failed(reason: Reason, branch: &str, undo: bool) -> String {
    match reason {
        Reason::Changed if undo => format!("{branch} moved since the sync."),
        Reason::Changed => format!("Local {branch} changed since this check."),
        Reason::CheckedOut => format!("{branch} is checked out now."),
        Reason::Unverifiable => format!("Ruca couldn’t confirm {branch} is free."),
        Reason::NotEligible if undo => "Undo is no longer available.".to_owned(),
        Reason::NotEligible => format!("Local {branch} no longer qualifies for Sync."),
        Reason::Error => "Git error.".to_owned(),
    }
}

/// Orca's other cards for a branch the check could not update: why, what to do by hand, and
/// Disable, which stops the check.
fn not_updated(ctx: &egui::Context, report: &Report) {
    let branch = &report.branch;
    let mut more = toast::Card {
        tip: format!("Stop checking {branch}"),
        ..Default::default()
    };
    let (title, reason, label) = match report.status {
        Status::Shallow => {
            more.tip = format!(
                "Turns off the Ruca setting Keep local main up to date. Ruca will stop updating local {branch} when you create a workspace, and this warning will stop appearing. New workspaces are unaffected. Turn it back on anytime in Settings › Git."
            );
            let command = match report.remote.strip_suffix(&format!("/{branch}")) {
                Some(remote) if !remote.is_empty() => format!("git fetch --unshallow {remote}"),
                _ => "git fetch --unshallow".to_owned(),
            };
            let reason = format!(
                "Your workspace was created from {} and is unaffected. Ruca could not also update your local {branch} branch because this clone only has recent history, so Git cannot confirm local {branch} is just behind. To fix this for every new workspace, run once: {command}",
                report.remote
            );
            let title = format!("Local {branch} not updated: shallow clone");
            (title, reason, "Disable Check")
        }
        Status::NotFastForward => {
            more.details.push(format!("Local {branch} does not exist or cannot be fast-forwarded cleanly from the remote base. Check for local-only commits before updating it manually."));
            let reason = format!("Local-only commits on {branch}.");
            (format!("{branch} not updated"), reason, "Disable")
        }
        Status::Error | Status::LocalOnly { .. } | Status::Behind { .. } => {
            more.details.push(format!("Git returned an error while updating local {branch}. Check the repo for locked refs or unusual worktree state, then update local {branch} manually."));
            (
                format!("{branch} not updated"),
                "Git error.".to_owned(),
                "Disable",
            )
        }
    };
    let action = Some((label.to_owned(), STOP));
    toast::card(ctx, CARD, title, reason, action, more, f64::INFINITY);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use ruca_workspace::local_base::Request;

    fn report() -> Report {
        Report {
            branch: "main".into(),
            remote: "origin/main".into(),
            status: Status::LocalOnly {
                commits: 2,
                request: Request {
                    branch: "main".into(),
                    local_oid: "1".repeat(40),
                    remote_oid: "2".repeat(40),
                },
            },
        }
    }

    /// The card's button was clicked since the last frame.
    fn click(ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(CARD), true));
    }

    #[test]
    fn a_click_reaches_the_card_it_was_made_on_though_a_new_report_came_first() {
        // Two folders that are no repositories: the Git a click starts fails at once.
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        let mut on = true;

        // Sync is clicked on the first workspace's card, and in the next frame another
        // workspace's report arrives before the click is taken.
        let ctx = egui::Context::default();
        let mut cards = LocalBase::default();
        cards.report(&ctx, first.clone(), report());
        cards.poll(&ctx, &mut on, &mut false);
        click(&ctx);
        cards.report(&ctx, second.clone(), report());
        cards.poll(&ctx, &mut on, &mut false);
        let card = cards.card.as_ref().unwrap();
        assert_eq!(card.repo, first);
        assert!(matches!(card.job, Some((Running::Sync, _))));
        assert!(cards.waiting.is_none());

        // The same for Undo, whose click takes the synced card's toast away with it.
        let ctx = egui::Context::default();
        let mut cards = LocalBase {
            card: Some(Card {
                repo: first.clone(),
                report: report(),
                phase: Phase::Synced {
                    backup: "main-backup".into(),
                    checked_out_after: false,
                },
                undo_used: false,
                synced_at: Some(Instant::now()),
                job: None,
            }),
            waiting: None,
            asking: None,
        };
        click(&ctx);
        cards.report(&ctx, second, report());
        cards.poll(&ctx, &mut on, &mut false);
        let card = cards.card.as_ref().unwrap();
        assert_eq!(card.repo, first);
        assert!(matches!(card.job, Some((Running::Undo(_), _))));
    }

    #[test]
    fn a_restore_tells_of_a_checkout_that_claimed_the_branch_as_it_went_back() {
        let told = "Files in the open main checkout weren’t changed.";
        for caught in [false, true] {
            let mut card = Card {
                repo: PathBuf::new(),
                report: report(),
                phase: Phase::Rest,
                undo_used: false,
                synced_at: None,
                job: None,
            };
            let done = Outcome::Done {
                backup: "main-backup".into(),
                checked_out_after: caught,
            };
            card.settle(Running::Undo("main-backup".into()), done);
            let mut harness = egui_kittest::Harness::new(|ctx| {
                egui::CentralPanel::default().show(ctx, |_| {});
                toast::show(ctx, &mut None, false);
            });
            card.show(&harness.ctx);
            // A toast that leaves on its own keeps the frames coming.
            harness.run_steps(3);
            harness.get_by_label("main restored");
            assert_eq!(harness.query_by_label(told).is_some(), caught);
        }
    }

    #[test]
    fn the_suggestion_is_asked_only_while_the_setting_is_off_and_never_closed() {
        let behind = Report {
            branch: "main".into(),
            remote: "origin/main".into(),
            status: Status::Behind { commits: 3 },
        };
        let press = |ctx: &egui::Context, key: &'static str| {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new(key), true));
        };
        // Asked, then put away with Not now: nothing is kept.
        let (ctx, mut cards) = (egui::Context::default(), LocalBase::default());
        let (mut on, mut closed) = (false, false);
        cards.report(&ctx, PathBuf::new(), behind.clone());
        cards.poll(&ctx, &mut on, &mut closed);
        assert!(toast::showing(&ctx, SUGGESTION));
        assert_eq!(cards.asking.as_deref(), Some("main"));
        press(&ctx, NOT_NOW);
        cards.poll(&ctx, &mut on, &mut closed);
        assert_eq!((on, closed, cards.asking.as_deref()), (false, false, None));
        // Closed after the setting was turned on elsewhere: Orca keeps nothing for good.
        cards.report(&ctx, PathBuf::new(), behind.clone());
        cards.poll(&ctx, &mut on, &mut closed);
        on = true;
        press(&ctx, CLOSED);
        cards.poll(&ctx, &mut on, &mut closed);
        assert_eq!((on, closed, cards.asking.as_deref()), (true, false, None));

        // With the setting on, or the suggestion closed for good, a report is not asked.
        for (on, closed) in [(true, false), (false, true)] {
            let (ctx, mut cards) = (egui::Context::default(), LocalBase::default());
            let (mut on, mut closed) = (on, closed);
            cards.report(&ctx, PathBuf::new(), behind.clone());
            cards.poll(&ctx, &mut on, &mut closed);
            assert!(!toast::showing(&ctx, SUGGESTION));
            assert!(cards.asking.is_none() && cards.card.is_none());
        }
    }
}
