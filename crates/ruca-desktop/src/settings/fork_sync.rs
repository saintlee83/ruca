//! Orca's Keep fork up to date: the default branch of a fork on GitHub takes the new commits of
//! the repository it was made from. No local branch and no file is touched.
use super::{group, quiet};
use crate::{Project, controls, job::Job, toast};
use eframe::egui::Ui;
use ruca_workspace::index::remote::{self, Fork, ForkSync};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(test)]
mod tests;

/// How long the two servers can take in all, as in Orca.
const LIMIT: Duration = Duration::from_secs(60);

/// The syncs that run, by project: one goes on when the page is left.
pub(crate) type Running = BTreeMap<PathBuf, Job<()>>;

/// What the page of a project knows of its remotes.
#[derive(Default)]
pub(crate) enum Look {
    #[default]
    Unread,
    Reading(Job<Option<Fork>>),
    /// The fork, and whether the sync waits to be confirmed.
    Fork(Fork, bool),
    None,
}

impl Look {
    pub(super) fn show(&mut self, ui: &mut Ui, project: &Project, running: &mut Running) {
        running.retain(|_, sync| sync.poll().is_none());
        let read = match self {
            Self::Unread => {
                let path = project.path.clone();
                *self = Self::Reading(Job::start(ui.ctx(), move || remote::fork(&path)));
                None
            }
            Self::Reading(job) => job.poll(),
            _ => None,
        };
        if let Some(read) = read {
            *self = match read {
                Ok(Some(fork)) => Self::Fork(fork, false),
                _ => Self::None,
            };
        }
        let Self::Fork(fork, asking) = self else {
            return;
        };
        let syncing = running.contains_key(&project.path);
        group(ui, "Keep fork up to date", |ui| {
            quiet(
                ui,
                "Fast-forward the fork’s default branch from upstream unless it has local-only commits or conflicts.",
            );
            quiet(ui, &format!("Fork of {}", fork.upstream));
            let label = if syncing { "Syncing" } else { "Sync now" };
            *asking |= controls::ghost_button(ui, !syncing, label).clicked();
        });
        if !*asking {
            return;
        }
        let body = format!(
            "Ruca fetches the default branch of {} and pushes its new commits to the same branch of {}, your fork.\n\nIf that branch has commits of its own, or the fork has no such branch, nothing is pushed. Your local branches, files and uncommitted changes stay as they are.",
            fork.upstream, fork.origin
        );
        match controls::confirm_always(ui.ctx(), "sync-fork", "Sync fork?", &body, "Sync now") {
            Some(controls::Answer::Confirm { .. }) => {
                *asking = false;
                let (path, fork) = (project.path.clone(), fork.clone());
                let (name, ctx) = (project.name.clone(), ui.ctx().clone());
                let sync = Job::start(ui.ctx(), move || {
                    match sync(&path, &fork) {
                        Ok(done) => toast::info(&ctx, format!("{name}: {done}")),
                        Err(why) => toast::warning(&ctx, format!("{name}: {why}")),
                    }
                    Ok(())
                });
                running.insert(project.path.clone(), sync);
            }
            Some(controls::Answer::Cancel) => *asking = false,
            None => {}
        }
    }
}

/// Syncs the fork that was shown. What came of it, or why the fork is as it was.
fn sync(path: &Path, shown: &Fork) -> Result<String, String> {
    let failed = |e: io::Error| format!("Fork sync failed. {e}");
    if remote::fork(path).map_err(failed)?.as_ref() != Some(shown) {
        return Err(
            "Fork sync failed. The remotes of the project are not the ones shown. Open its settings again.".into(),
        );
    }
    let done = remote::sync_fork(path, &shown.upstream, Some(LIMIT)).map_err(failed)?;
    said(&done)
}

fn said(done: &ForkSync) -> Result<String, String> {
    let branch = done.branch_name.as_deref().unwrap_or("the default branch");
    let commits = |n: u64| format!("{n} commit{}", if n == 1 { "" } else { "s" });
    match done.status {
        "synced" => {
            let behind = commits(done.behind);
            return Ok(format!(
                "Fork updated. Fast-forwarded {branch} by {behind}."
            ));
        }
        "up-to-date" => {
            return Ok(format!(
                "Fork already up to date. {branch} already matches upstream."
            ));
        }
        _ => {}
    }
    let why = match done.reason {
        Some("missing-origin") => "The origin remote is missing.".to_owned(),
        Some("missing-upstream") => "The upstream remote is missing.".to_owned(),
        Some("upstream-mismatch") => "The upstream remote no longer matches this fork.".to_owned(),
        Some("missing-upstream-default-branch") => {
            "The default branch of upstream could not be fetched. Check your connection and your access to it, then try again.".to_owned()
        }
        Some("missing-origin-branch") => format!(
            "{branch}, the default branch of upstream, could not be fetched from origin. The fork may have no branch of that name, or origin could not be reached."
        ),
        Some("diverged") => format!(
            "{branch} of origin has {} that upstream does not have. Merge or rebase them yourself.",
            commits(done.ahead)
        ),
        _ => "Ruca could not fast-forward this fork safely.".to_owned(),
    };
    Err(format!("Fork sync skipped. {why} Nothing was pushed."))
}
