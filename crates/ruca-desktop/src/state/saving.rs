//! Save the tab layout and desktop preferences as one file. Failed writes
//! leave both the previous version and the live window available for Retry.
use super::{FILE, Saved, SavedTab};
mod recovery;
pub(crate) use recovery::Repair;
mod salvage;
#[cfg(test)]
mod tests;
use crate::{Desktop, egui};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant},
};

const LOCK: &str = "desktop.json.lock";
/// How long the time a workspace was last active may wait, and what was read in the chats. The one
/// moves every second while a program prints, the other with each turn, and each write waits for
/// the disk on the UI thread. After a crash an answer that was read is unread again. What is unread
/// is written at once: without its mark it would count as read.
const ACTIVITY: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct WindowWrites {
    // Exact input, including fields unknown to this build. A retry must
    // never replace another window's newer snapshot.
    last: Option<Vec<u8>>,
    /// Values that cannot be read were left out: the next save keeps a copy of the file.
    dropped: bool,
    /// `Desktop::saved` holds a tab that the file does not.
    ahead: bool,
    stored: Option<Instant>,
    stopped: Option<&'static str>,
    exit_context: Option<egui::Context>,
    recovery: recovery::Recovery,
}

struct WindowLock(fs::File);

impl Drop for WindowLock {
    fn drop(&mut self) {
        // A concurrent launch can inherit the open file description
        // between fork and exec. Closing our descriptor alone would leave
        // the layout locked until the child released its copy.
        let _ = self.0.unlock();
    }
}

fn lock(profile: &Path) -> io::Result<WindowLock> {
    let file = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(profile.join(LOCK))?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(WindowLock(file))
}

pub(super) fn replace(profile: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut partial = tempfile::NamedTempFile::new_in(profile)?;
    partial.write_all(bytes)?;
    partial.as_file().sync_all()?;
    partial.persist(profile.join(FILE))?;
    Ok(())
}

impl WindowWrites {
    pub(crate) fn load(profile: &Path) -> (Saved, bool, Self) {
        let mut writes = Self::default();
        match fs::read(profile.join(FILE)) {
            Ok(bytes) => {
                let state = serde_json::from_slice(&bytes).ok().or_else(|| {
                    writes.dropped = true;
                    salvage::read(&bytes)
                });
                if let Some(mut state) = state {
                    state.window = state.window.sanitized();
                    writes.last = Some(bytes);
                    return (state, false, writes);
                }
                writes.recovery.unreadable(&bytes);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return (Saved::default(), false, writes);
            }
            Err(_) => {}
        }
        (Saved::default(), true, writes)
    }

    pub(crate) fn remember_context(&mut self, ctx: &egui::Context) {
        self.exit_context.get_or_insert_with(|| ctx.clone());
    }

    fn store(&mut self, profile: &Path, state: &Saved) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(state)?;
        // Serialize the check and rename across Ruca windows. Never wait on
        // another process from the UI thread.
        let _guard = lock(profile)?;
        let path = profile.join(FILE);
        let current = match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                let limit = self.last.as_ref().map_or(0, Vec::len).max(bytes.len());
                let mut current = Vec::new();
                fs::File::open(path)?
                    .take(limit as u64 + 1)
                    .read_to_end(&mut current)?;
                Some(current)
            }
            Ok(_) => return Err(io::Error::other("Invalid desktop state file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if current.as_ref() != Some(&bytes) {
            if current != self.last {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Desktop state changed",
                ));
            }
            if let Some(before) = self.last.as_ref().filter(|_| self.dropped) {
                recovery::archive(profile, before)?;
                self.dropped = false;
            }
            replace(profile, &bytes)?;
        }
        self.last = Some(bytes);
        self.stored = Some(Instant::now());
        Ok(())
    }

    /// Whether nothing but the times of activity moved since a recent write.
    fn can_wait(&self, saved: &Saved, now: &Saved) -> bool {
        if self.ahead || self.stored.is_none_or(|at| at.elapsed() >= ACTIVITY) {
            return false;
        }
        let mut still = now.clone();
        for (chat, read) in &mut still.chats_read {
            if let Some(before @ Some(_)) = saved.chats_read.get(chat)
                && *before < *read
            {
                *read = *before;
            }
        }
        for (key, strip) in &mut still.workspaces {
            if let Some(old) = saved.workspaces.get(key) {
                strip.last_activity_at = old.last_activity_at;
            }
        }
        still == *saved
    }
}

impl Desktop {
    pub(crate) fn save_state(&mut self, ctx: &egui::Context) {
        if self.save_locked || self.window_writes.stopped.is_some() {
            return;
        }
        self.persist_window(ctx, false);
    }

    fn persist_window(&mut self, ctx: &egui::Context, retry: bool) {
        let mut now = self.snapshot(ctx);
        // The keybindings file owns the active map. Keep only an unmigrated
        // legacy map in desktop.json, even if an external edit is invalid.
        now.settings.shortcuts.clone_from(&self.keybindings.legacy);
        if !retry && now == self.saved && !self.window_writes.ahead {
            return;
        }
        if !retry && self.window_writes.can_wait(&self.saved, &now) {
            return;
        }
        match self.window_writes.store(self.store.profile_dir(), &now) {
            Ok(()) => {
                self.saved = now;
                self.window_writes.ahead = false;
                self.window_writes.stopped = None;
                if retry {
                    crate::toast::info(ctx, "Desktop settings and tabs saved.");
                }
            }
            Err(error) => {
                self.window_writes.stopped = Some(match error.kind() {
                    io::ErrorKind::AlreadyExists => {
                        "Desktop state changed on disk. Reopen Ruca to load the other version."
                    }
                    io::ErrorKind::WouldBlock => {
                        "Another window is saving. Retry to save these settings and tabs."
                    }
                    io::ErrorKind::StorageFull => "Free disk space to save settings and tabs.",
                    io::ErrorKind::PermissionDenied => {
                        "Check profile permissions to save settings and tabs."
                    }
                    _ => {
                        "Ruca could not save settings and tabs. Check the profile folder and disk space."
                    }
                });
                ctx.request_repaint();
            }
        }
    }

    /// Add a tab to a workspace this window has not opened yet, for its first visit.
    pub(crate) fn save_tab(&mut self, workspace: &Path, tab: SavedTab) -> io::Result<()> {
        let key = self.saved.workspace_key(workspace).or(workspace.to_str());
        let key = key.ok_or(io::ErrorKind::InvalidFilename)?.to_owned();
        let strip = self.saved.workspaces.entry(key).or_default();
        if !strip.tabs.contains(&tab) {
            strip.tabs.push(tab);
            self.window_writes.ahead = true;
        }
        Ok(())
    }

    /// Drop what is remembered of a workspace that is gone. A new one made at its path must not
    /// open with the other's tabs, terminals and notes.
    pub(crate) fn forget_workspace(&mut self, workspace: &Path) {
        if let Some(key) = self.saved.workspace_key(workspace).map(str::to_owned) {
            self.saved.workspaces.remove(&key);
            self.window_writes.ahead = true;
        }
        self.review.forget(workspace);
        self.graphs.remove(workspace);
        self.conflict_reviews.remove(workspace);
        if let Some(key) = workspace.to_str() {
            self.settings.muted_workspaces.retain(|muted| muted != key);
            self.legacy_pane_owners.retain(|_, owner| owner != key);
        }
    }

    /// Write the state at once, and say why when that is not possible. The file is compared
    /// with the one this window knows even when there is nothing new to write.
    pub(crate) fn save_now(&mut self, ctx: &egui::Context) -> Result<(), &'static str> {
        if self.save_locked {
            return Err("Ruca could not read its saved tabs. Look at its window.");
        }
        self.window_writes.ahead = true;
        self.save_state(ctx);
        self.window_writes.stopped.map_or(Ok(()), Err)
    }

    /// Take the strips and pane names of `now` for workspaces this window has not opened.
    pub(crate) fn keep_strips(
        &mut self,
        ctx: &egui::Context,
        now: Saved,
    ) -> Result<(), &'static str> {
        self.saved.workspaces = now.workspaces;
        self.saved.pane_names = now.pane_names;
        self.save_now(ctx)
    }

    pub(crate) fn saving_notice(&mut self, ctx: &egui::Context) {
        let Some(detail) = self.window_writes.stopped else {
            return;
        };
        egui::TopBottomPanel::bottom("desktop-saving-stopped").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Saving stopped");
                ui.label(detail);
                if ui.button("Retry saving").clicked() && !self.save_locked {
                    self.persist_window(ctx, true);
                }
            });
        });
    }

    /// Command-Q can reach on_exit before the periodic save and without
    /// another update or a close_requested event.
    pub(crate) fn finish_window_writes(&mut self) {
        if let Some(ctx) = self.window_writes.exit_context.take() {
            self.take_imported_themes(&ctx, std::time::Duration::from_secs(2));
            // The times of activity that were waiting go with it. What stopped saving may be over,
            // and a newer file is still not written over.
            self.window_writes.ahead = true;
            self.window_writes.stopped = None;
            self.save_state(&ctx);
        }
    }
}
