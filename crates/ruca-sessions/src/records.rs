//! The records of a workspace's terminals, which go with the workspace.
use super::*;
mod earlier;
pub use earlier::Earlier;
use ruca_workspace::{canonical_path, simplified_path};

/// Stands before the ID in the name of a record on its way out. Nobody reads one.
pub(super) const GONE: &str = ".gone-";

/// What the confirmation of a deletion names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Records {
    pub ids: Vec<Uuid>,
    pub bytes: u64,
}

impl Store {
    /// The records of the terminals that were started for this workspace, in the folder that is
    /// there now, and that nothing else refers to. `goes` is asked what only the window knows of
    /// one. One that leaves a doubt is not among them.
    pub fn workspace_records(
        &self,
        workspace: &Path,
        goes: impl Fn(&Info) -> bool,
    ) -> io::Result<Records> {
        let root = simplified_path(workspace);
        if canonical_path(workspace)? != root {
            return Ok(Records::default());
        }
        // Linux gives a new folder the number of one that was just deleted.
        let born = root.metadata()?.created()?.duration_since(UNIX_EPOCH);
        let born = born.map_err(io::Error::other)?.as_millis() as u64;
        let mut ids = vec![];
        for (info, owner) in self.list_for_desktop(|_| true)? {
            if owner.is_some_and(|owner| simplified_path(&owner) == root)
                && simplified_path(&info.cwd).starts_with(root)
                && info.created_ms >= born
                && goes(&info)
                && self.is_plain_terminal_of(&info).unwrap_or(false)
            {
                ids.push(info.id);
            }
        }
        if !ids.is_empty() {
            let used = self.chats()?.terminals_in_use(&ids)?;
            ids.retain(|id| !used.contains(id));
        }
        let bytes = ids.iter().map(|id| size(&self.root.join(id.to_string())));
        let bytes = bytes.sum();
        Ok(Records { ids, bytes })
    }

    /// Whether it ran in the folder that is there now, and is no terminal of a chat, an
    /// automation or a paired device.
    fn is_plain_terminal_of(&self, info: &Info) -> io::Result<bool> {
        let session = self.open(info.id)?;
        if !plain(&session)? {
            return Ok(false);
        }
        let folder = control::open_directory(&info.cwd)?;
        let bound = session.activity_binding(&folder)?;
        Ok(bound.is_some_and(|(interactive, _)| interactive))
    }

    /// Deletes these records, once the workspace they were found for is gone. Those that were
    /// only told to stop have until `limit` for it. What cannot go stays whole, and the first
    /// error says why.
    pub fn delete_records(&self, ids: &[Uuid], limit: Duration) -> io::Result<()> {
        let until = Instant::now() + limit;
        let mut trouble = None;
        let mut ended = vec![];
        for id in ids {
            match self.open(*id).and_then(|s| s.wait_stopped(until)) {
                Ok(()) => ended.push(*id),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => drop(trouble.get_or_insert(e)),
            }
        }
        // Nobody can mention one that has ended. A message since the confirmation could.
        let used = self.chats()?.terminals_in_use(&ended)?;
        for id in ended.iter().filter(|id| !used.contains(id)) {
            if let Err(e) = self.delete_record(*id, until, |from, to| fs::rename(from, to)) {
                trouble.get_or_insert(e);
            }
        }
        trouble.map_or(Ok(()), Err)
    }

    fn delete_record(
        &self,
        id: Uuid,
        until: Instant,
        move_away: impl Fn(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let folder = self.root.join(id.to_string());
        private::existing_directory(&folder)?;
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(folder.join("owner.lock"))?;
        // A worker ends a moment after its program, and one that starts can have a copy of
        // another's lock for as long.
        while let Err(e) = owner.try_lock() {
            match e {
                fs::TryLockError::Error(e) => return Err(e),
                fs::TryLockError::WouldBlock if Instant::now() >= until => {
                    let why = "a terminal has not stopped yet";
                    return Err(io::Error::new(io::ErrorKind::TimedOut, why));
                }
                fs::TryLockError::WouldBlock => thread::sleep(Duration::from_millis(20)),
            }
        }
        drop(owner);
        // At once, so that nobody meets half a record.
        let gone = self.root.join(format!("{GONE}{id}"));
        while let Err(e) = move_away(&folder, &gone) {
            // Windows lets no folder go while someone reads a file in it.
            if !cfg!(windows)
                || Instant::now() >= until
                || !matches!(e.raw_os_error(), Some(5 | 32 | 33))
            {
                return Err(e);
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.ended().remove(&id);
        match fs::remove_dir_all(gone) {
            // The start of a session cleared it away.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        }
    }
}

fn plain(session: &Session) -> io::Result<bool> {
    for table in ["terminal_chat", "followed_agent", "approved_start"] {
        if session.db.table_exists(None, table).map_err(db_err)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn size(folder: &Path) -> u64 {
    let files = folder.read_dir().into_iter().flatten().flatten();
    let files = files.filter_map(|file| file.metadata().ok());
    files.map(|file| file.len()).sum()
}

#[cfg(test)]
mod tests;
