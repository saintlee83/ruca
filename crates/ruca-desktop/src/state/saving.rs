//! Save the tab layout and desktop preferences as one file. What cannot be written stays in the
//! window and is tried again. What somebody else put into the file is written over only by the
//! user's choice, and is copied first.
use super::{FILE, Saved, SavedTab};
mod recovery;
pub(crate) use recovery::Repair;
mod salvage;
mod stopped;
#[cfg(test)]
mod tests;
use crate::{Desktop, egui};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::{Duration, Instant},
};
use stopped::{Disk, Quit, Trouble};

const LOCK: &str = "desktop.json.lock";
/// How long the time a workspace was last active may wait, and what was read in the chats. The one
/// moves every second while a program prints, the other with each turn, and each write waits for
/// the disk on the UI thread. After a crash an answer that was read is unread again. What is unread
/// is written at once: without its mark it would count as read.
const ACTIVITY: Duration = Duration::from_secs(60);
/// The version a choice did not take, beside the file under the time of the choice.
const COPY: &str = "desktop.replaced-";
const COPIES: usize = 5;

#[derive(Default)]
pub(crate) struct WindowWrites {
    // Exact input, including fields unknown to this build. A retry must
    // never replace another window's newer snapshot.
    last: Option<Vec<u8>>,
    /// Values of the file could not be read, so this window shows defaults in their place.
    left_out: bool,
    /// `Desktop::saved` holds a tab that the file does not.
    ahead: bool,
    stored: Option<Instant>,
    trouble: Option<Trouble>,
    /// Why the last choice about it could not be carried out.
    refused: Option<&'static str>,
    /// The user chose the version on disk, which the next start reads. This window saves into
    /// this copy instead.
    aside: Option<String>,
    quit: Quit,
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

/// A file with `bytes` that only its owner can read and that goes again unless it gets a name.
fn unnamed(profile: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new_in(profile)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn put(profile: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    unnamed(profile, bytes)?.persist(profile.join(name))?;
    Ok(())
}

pub(super) fn replace(profile: &Path, bytes: &[u8]) -> io::Result<()> {
    put(profile, FILE, bytes)
}

/// Keeps `bytes` beside the file, and returns under which name.
fn copy(profile: &Path, bytes: &[u8]) -> io::Result<String> {
    let time = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S-%3f");
    let name = format!("{COPY}{time}.json");
    unnamed(profile, bytes)?.persist_noclobber(profile.join(&name))?;
    Ok(name)
}

/// Whether [`copy`] gives such a name. A file that a person or a sync tool put beside its own is
/// not Ruca's to remove.
fn is_copy(name: &str) -> bool {
    let time = name.strip_prefix(COPY);
    time.and_then(|time| time.strip_suffix(".json"))
        .is_some_and(|time| {
            time.len() == 21 && time.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        })
}

/// Removes the oldest copies, and never `new`, whatever the clock said when it was made.
fn prune(profile: &Path, new: &str) {
    let mut copies: Vec<String> = fs::read_dir(profile)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_copy(name) && name != new)
        .collect();
    copies.sort_unstable();
    for old in copies.iter().rev().skip(COPIES - 1) {
        let _ = fs::remove_file(profile.join(old));
    }
}

/// Whether both hold the same values, however they are laid out.
fn same(one: Option<&[u8]>, other: Option<&[u8]>) -> bool {
    let values = |bytes: Option<&[u8]>| serde_json::from_slice::<serde_json::Value>(bytes?).ok();
    one == other || values(one).is_some_and(|one| Some(one) == values(other))
}

/// Whether nothing moved but the times of activity, what was read since, and which questions the
/// user was told of: after a crash they are told once more.
fn still(saved: &Saved, now: &Saved) -> bool {
    let mut still = now.clone();
    still.waited_told.clone_from(&saved.waited_told);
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

/// Hold the existing layout lock until all local history has followed. Keep
/// unknown settings byte-for-value and touch only exact project keys.
pub(crate) fn reconnect_layout<T>(
    profile: &Path,
    plan: &ruca_workspace::reconnect::Reconnect,
    roots: &[ruca_workspace::reconnect::WorkspaceMove],
    chats: &[ruca_sessions::chat::reconnect::Chat],
    recovering: bool,
    transfer: impl FnOnce(
        Vec<(usize, ruca_sessions::Uuid)>,
        Option<crate::reconnect::Edit>,
    ) -> io::Result<T>,
) -> io::Result<T> {
    use serde_json::Value;

    fn conflict() -> io::Error {
        io::Error::other("The destination already has a saved layout or project settings.")
    }
    fn same(key: &str, path: &str) -> bool {
        ruca_workspace::simplified_path(Path::new(key)) == Path::new(path)
    }
    fn rekey(map: &mut Value, from: &str, to: &str, retry: bool) -> io::Result<()> {
        if let Some(map) = map.as_object_mut() {
            let mut originals = map.keys().filter(|key| same(key, from));
            let source = originals.next().cloned();
            if originals.next().is_some()
                || (map.keys().any(|key| same(key, to)) && (!retry || source.is_some()))
            {
                return Err(conflict());
            }
            if let Some(source) = source
                && let Some(v) = map.remove(&source)
            {
                map.insert(to.to_owned(), v);
            }
        }
        Ok(())
    }
    fn at(value: &Value, path: &str) -> bool {
        value.as_str().is_some_and(|v| same(v, path))
    }
    fn paths(list: &mut Value, from: &str, to: &str, retry: bool) -> io::Result<()> {
        if let Some(list) = list.as_array_mut() {
            if list.iter().any(|v| at(v, to)) && (!retry || list.iter().any(|v| at(v, from))) {
                return Err(conflict());
            }
            for value in list.iter_mut().filter(|v| at(v, from)) {
                *value = Value::String(to.to_owned());
            }
        }
        Ok(())
    }

    let _guard = lock(profile)?;
    let path = profile.join(FILE);
    if !path.try_exists()? {
        return transfer(Vec::new(), None);
    }
    let bytes = crate::reconnect::regular(&path)?;
    let saved: Saved = serde_json::from_slice(&bytes)?;
    let old = plan.project();
    let new = plan.destination();
    let (from, to) = (old.path.to_string_lossy(), new.to_string_lossy());
    let (from, to) = (from.as_ref(), to.as_ref());
    let mut drafts = Vec::new();
    let mut layout: Value = serde_json::from_slice(&bytes)?;
    for (i, root) in roots.iter().enumerate() {
        let (source, target) = (
            root.old().to_string_lossy(),
            root.new_path().to_string_lossy(),
        );
        let (source, target) = (source.as_ref(), target.as_ref());
        let tabs = saved
            .workspaces
            .iter()
            .find_map(|(name, tabs)| (same(name, source) || same(name, target)).then_some(tabs));
        for tab in tabs.into_iter().flat_map(|s| &s.tabs) {
            if let SavedTab::Draft(id) = tab {
                drafts.push((i, *id));
            }
        }
        for field in ["workspaces", "review_notes", "review_comparisons"] {
            if let Some(map) = layout.get_mut(field) {
                rekey(map, source, target, recovering)?;
            }
        }
        if let Some(muted) = layout
            .get_mut("settings")
            .and_then(|v| v.get_mut("muted_workspaces"))
        {
            paths(muted, source, target, recovering)?;
        }
        if let Some(links) = layout
            .get_mut("notification_links")
            .and_then(Value::as_array_mut)
        {
            let ids: std::collections::BTreeSet<_> = chats
                .iter()
                .filter(|c| c.workspace == i)
                .map(|chat| chat.id.to_string())
                .collect();
            for link in links {
                if link["chat"] == true
                    && at(&link["workspace"], source)
                    && link["thread"].as_str().is_some_and(|id| ids.contains(id))
                {
                    link["workspace"] = Value::String(target.to_owned());
                }
            }
        }
    }
    for field in ["collapsed", "task_projects"] {
        if let Some(v) = layout.get_mut(field) {
            paths(v, from, to, recovering)?;
        }
    }
    if let Some(settings) = layout.get_mut("settings") {
        if let Some(commands) = settings
            .get_mut("quick_commands")
            .and_then(Value::as_array_mut)
        {
            for command in commands {
                if at(&command["project"], to) && !recovering {
                    return Err(conflict());
                }
                if at(&command["project"], from) {
                    command["project"] = Value::String(to.to_owned());
                }
            }
        }
        for field in [
            "project_marks",
            "project_rules",
            "external_worktrees",
            "local_setup",
            "local_archive",
        ] {
            if let Some(map) = settings.get_mut(field) {
                rekey(map, from, to, recovering)?;
            }
        }
        for field in [
            "hidden_projects",
            "project_filter",
            "skip_setup",
            "parallel_setup",
        ] {
            if let Some(v) = settings.get_mut(field) {
                paths(v, from, to, recovering)?;
            }
        }
        if let Some(list) = settings
            .get_mut("external_worktrees")
            .and_then(|v| v.get_mut(to))
        {
            for pair in &roots[1..] {
                paths(
                    list,
                    &pair.old().to_string_lossy(),
                    &pair.new_path().to_string_lossy(),
                    recovering,
                )?;
            }
        }
        if let Some(bindings) = settings.get_mut("project_variables") {
            let mut moved = old.clone();
            moved.path = new.to_owned();
            rekey(
                bindings,
                &format!("project:{}", old.runtime_id()),
                &format!("project:{}", moved.runtime_id()),
                recovering,
            )?;
        }
        // Saved command approvals are tied to a path. A fresh confirmation
        // is required at the new location even when the script is unchanged.
        for field in ["setup_scripts", "archive_scripts", "issue_commands"] {
            if let Some(trusted) = settings.get_mut(field).and_then(Value::as_object_mut) {
                if trusted.keys().any(|key| same(key, to)) {
                    return Err(conflict());
                }
                trusted.retain(|key, _| !same(key, from));
            }
        }
    }
    let after = serde_json::to_vec_pretty(&layout)?;
    let _: Saved = serde_json::from_slice(&after)?;
    transfer(
        drafts,
        Some(crate::reconnect::Edit::new(path, bytes, after)),
    )
}

impl WindowWrites {
    pub(crate) fn load(profile: &Path) -> (Saved, bool, Self) {
        let mut writes = Self::default();
        match fs::read(profile.join(FILE)) {
            Ok(bytes) => {
                let whole = serde_json::from_slice(&bytes).ok();
                writes.left_out = whole.is_none();
                if let Some(mut state) = whole.or_else(|| salvage::read(&bytes)) {
                    state.window = state.window.sanitized();
                    if writes.left_out {
                        // Not `last`: a save would take the values that were left out with it.
                        writes.trouble = Some(Trouble::Choice(Disk::LeftOut, Instant::now()));
                    } else {
                        writes.last = Some(bytes);
                    }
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

    /// What the file holds now, or `None` without one.
    fn on_disk(&self, profile: &Path) -> Result<Option<Vec<u8>>, Trouble> {
        let path = profile.join(FILE);
        let most = recovery::LIMIT.max(self.last.as_ref().map_or(0, Vec::len) as u64);
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() => Err(Trouble::failed(
                "desktop.json in the profile folder is a link or a folder, and Ruca writes over neither. Put a file in its place to save settings and tabs.",
            )),
            Ok(meta) if meta.len() > most => Err(Trouble::failed(
                "desktop.json in the profile folder is far larger than what Ruca writes. Move it away to save settings and tabs.",
            )),
            Ok(_) => Ok(Some(fs::read(path)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn look(&self, current: Option<&[u8]>) -> Disk {
        let Some(bytes) = current else {
            return Disk::Gone;
        };
        if serde_json::from_slice::<Saved>(bytes).is_ok() {
            return Disk::Changed;
        }
        match salvage::read(bytes) {
            None => Disk::Unreadable,
            Some(_) if self.left_out => Disk::LeftOut,
            Some(_) => Disk::Changed,
        }
    }

    fn store(&mut self, profile: &Path, state: &Saved) -> Result<(), Trouble> {
        let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::from)?;
        if let Some(name) = &self.aside {
            put(profile, name, &bytes)?;
            self.settled();
            return Ok(());
        }
        // Serialize the check and rename across Ruca windows. Never wait on
        // another process from the UI thread.
        let _guard = lock(profile)?;
        let current = self.on_disk(profile)?;
        if current.as_ref() != Some(&bytes) {
            // With values left out there is no `last`, and a file that is gone looks the same.
            if self.left_out || !same(current.as_deref(), self.last.as_deref()) {
                let disk = self.look(current.as_deref());
                return Err(Trouble::Choice(disk, Instant::now()));
            }
            self.swap(profile, current.as_deref(), &bytes)?;
        }
        self.last = Some(bytes);
        self.settled();
        Ok(())
    }

    /// Puts `bytes` in the place of `known`, which the file held a moment ago. An editor or a sync
    /// tool does not take the lock, and the disk can take long to write, so the file is looked
    /// at once more right before.
    fn swap(&self, profile: &Path, known: Option<&[u8]>, bytes: &[u8]) -> Result<(), Trouble> {
        let new = unnamed(profile, bytes)?;
        let now = self.on_disk(profile)?;
        if now.as_deref() != known {
            let disk = self.look(now.as_deref());
            return Err(Trouble::Choice(disk, Instant::now()));
        }
        new.persist(profile.join(FILE)).map_err(io::Error::from)?;
        Ok(())
    }

    /// Writes `state` over whatever the file holds now, which is copied first. Returns the name
    /// of that copy.
    fn keep(&mut self, profile: &Path, state: &Saved) -> Result<Option<String>, Trouble> {
        let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::from)?;
        let _guard = lock(profile)?;
        let theirs = self.on_disk(profile)?;
        let kept = match &theirs {
            Some(theirs) if *theirs != bytes => Some(copy(profile, theirs)?),
            _ => None,
        };
        let replaced = self.swap(profile, theirs.as_deref(), &bytes);
        if let Some(name) = &kept {
            match replaced {
                Ok(()) => prune(profile, name),
                // A network folder can report a failure after it replaced the file.
                Err(_) if self.on_disk(profile).is_ok_and(|now| now == theirs) => {
                    let _ = fs::remove_file(profile.join(name));
                }
                Err(_) => {}
            }
        }
        replaced?;
        self.last = Some(bytes);
        self.aside = None;
        self.settled();
        Ok(kept)
    }

    /// Leaves the file as it is from now on, and saves into a copy of this window's own.
    fn step_aside(&mut self, profile: &Path, state: &Saved) -> Result<(), Trouble> {
        let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::from)?;
        let name = copy(profile, &bytes)?;
        prune(profile, &name);
        self.aside = Some(name);
        self.settled();
        Ok(())
    }

    fn settled(&mut self) {
        self.stored = Some(Instant::now());
        self.left_out = false;
        self.ahead = false;
        self.trouble = None;
        self.refused = None;
    }

    /// Whether more than what `still` lets go would be lost without another write.
    fn owes(&self, saved: &Saved, now: &Saved) -> bool {
        self.ahead || !still(saved, now)
    }

    /// Whether what moved since a recent write can wait for the next one.
    fn can_wait(&self, saved: &Saved, now: &Saved) -> bool {
        self.stored.is_some_and(|at| at.elapsed() < ACTIVITY) && !self.owes(saved, now)
    }
}

impl Desktop {
    pub(crate) fn save_state(&mut self, ctx: &egui::Context) {
        if self.save_locked {
            return;
        }
        let again = match self.window_writes.trouble {
            Some(trouble) if trouble.waits() => return,
            Some(Trouble::Busy(_)) | None => false,
            // The disk has room again, or the file is what this window knows once more.
            Some(_) => true,
        };
        self.persist_window(ctx, again);
    }

    /// The state as the file gets it. The keybindings file owns the active map. Keep only an
    /// unmigrated legacy map in desktop.json, even if an external edit is invalid.
    fn state_now(&self, ctx: &egui::Context) -> Saved {
        let mut now = self.snapshot(ctx);
        now.settings.shortcuts.clone_from(&self.keybindings.legacy);
        now
    }

    fn persist_window(&mut self, ctx: &egui::Context, retry: bool) {
        let now = self.state_now(ctx);
        let writes = &mut self.window_writes;
        if !retry && !writes.ahead && (now == self.saved || writes.can_wait(&self.saved, &now)) {
            // What waited for the lock was taken back.
            writes.trouble = None;
            return;
        }
        match writes.store(self.store.profile_dir(), &now) {
            Ok(()) => {
                self.saved = now;
                if retry {
                    crate::toast::info(ctx, "Desktop settings and tabs saved.");
                }
            }
            Err(trouble) => {
                writes.trouble = Some(trouble.since(writes.trouble));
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
            return Err("Ruca could not read its saved tabs.");
        }
        self.window_writes.ahead = true;
        if self.window_writes.aside.is_some() {
            return Err(
                "The next start reads other tabs than this window has. Restart Ruca first.",
            );
        }
        self.save_state(ctx);
        let trouble = self.window_writes.trouble;
        trouble.map_or(Ok(()), |trouble| Err(trouble.says()))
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

    /// Command-Q can reach on_exit before the periodic save and without
    /// another update or a close_requested event.
    pub(crate) fn finish_window_writes(&mut self) {
        let Some(ctx) = self.window_writes.exit_context.take() else {
            return;
        };
        self.take_imported_themes(&ctx, Duration::from_secs(2));
        if self.save_locked {
            return;
        }
        let now = self.state_now(&ctx);
        let lost = self.window_writes.owes(&self.saved, &now);
        // The times of activity that were waiting go with it. What stopped saving may be over,
        // and a newer file is still not written over.
        self.window_writes.ahead = true;
        self.window_writes.trouble = None;
        self.save_state(&ctx);
        // Another Ruca has the lock only while it writes.
        let until = Instant::now() + Duration::from_secs(2);
        while matches!(self.window_writes.trouble, Some(Trouble::Busy(_))) && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(20));
            self.save_state(&ctx);
        }
        // It came too late to ask.
        if lost && self.window_writes.trouble.is_some() && self.window_writes.quit != Quit::Discard
        {
            let _ = self
                .window_writes
                .step_aside(self.store.profile_dir(), &now);
        }
    }
}
