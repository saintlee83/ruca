//! The saved output of a workspace's terminals goes with the workspace: what the confirmations
//! say of it, and its deletion once the workspace is gone.
use super::*;
use crate::{status_bar::megabytes, terminal_owners::Owners, toast};
use ruca_sessions::{Info, records::Records};
use std::time::Duration;

/// How long the terminals that stop with their workspace have for it.
const STOPS: Duration = Duration::from_secs(30);

/// What was found of each workspace that a confirmation is about.
pub(crate) type Found = Vec<(PathBuf, Records)>;

/// Looks for it, off the UI thread.
pub(super) struct Finder {
    sessions: ruca_sessions::Store,
    owners: Owners,
}

impl Finder {
    pub fn of(&self, path: &Path) -> Records {
        let goes = |terminal: &Info| self.owners.only_in(terminal, path);
        // What cannot be read is not named, and stays.
        let found = self.sessions.workspace_records(path, goes);
        found.unwrap_or_default()
    }
}

/// What a confirmation says of them.
pub(super) fn named<'a>(whose: &str, all: impl Iterator<Item = &'a Records>) -> Option<String> {
    let (count, bytes) = all.fold((0, 0), |(count, bytes), records| {
        (count + records.ids.len(), bytes + records.bytes)
    });
    let size = match bytes >> 20 {
        0 => "less than 1 MB".into(),
        _ => megabytes(bytes),
    };
    let terminals = plural(count, "terminal", "terminals");
    (count > 0).then(|| {
        format!("The saved output of {whose} terminals is deleted too: {terminals}, {size}.")
    })
}

impl Desktop {
    pub(super) fn record_finder(&self) -> Finder {
        Finder {
            sessions: self.sessions.clone(),
            owners: self.terminal_owners(),
        }
    }

    /// Deletes what was confirmed to go with those workspaces that are `gone`. They were let go
    /// of, and their terminals told to stop.
    pub(super) fn delete_records(&mut self, ctx: &egui::Context, gone: &[PathBuf], found: Found) {
        let owners = self.terminal_owners();
        for (path, Records { mut ids, .. }) in found {
            // Another workspace may show one by now.
            ids.retain(|id| !owners.placed(*id));
            if ids.is_empty() || !gone.contains(&path) {
                continue;
            }
            let sessions = self.sessions.clone();
            let job = Job::start(ctx, move || sessions.delete_records(&ids, STOPS));
            self.record_deletions.push((path, job));
        }
    }

    pub(super) fn poll_record_deletions(&mut self, ctx: &egui::Context) {
        self.record_deletions.retain(|(path, job)| {
            let Some(ended) = job.poll() else {
                return true;
            };
            if let Err(e) = ended {
                let path = path.display();
                toast::warning(
                    ctx,
                    format!("{path} is deleted, but not all saved output of its terminals: {e}."),
                );
            }
            false
        });
    }

    /// Lets the deletions end when no frame will come any more. What they do not get to stays.
    pub(super) fn finish_record_deletions(&mut self) {
        let until = std::time::Instant::now() + STOPS;
        for (_, job) in self.record_deletions.drain(..) {
            job.settle(until.saturating_duration_since(std::time::Instant::now()));
        }
    }
}

#[cfg(all(test, unix))]
pub(super) mod tests;
