//! Follow a verified project move between windows. The old window first
//! finishes its normal save/quit path. Only the new profile owner transfers
//! history, before opening tabs or starting draft or unsaved-file workers.
mod form;
pub(crate) use form::Form;

use crate::{Project, Store, chat::drafts, document::kept::digest, state, unsaved_files};
use ruca_sessions::{Store as Sessions, chat::reconnect::Chat};
use ruca_workspace::reconnect::Reconnect;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const REQUEST: &str = "reconnect-project.json";

/// A private, one-use instruction. The receipt covers the *result* of
/// each update, so an interrupted restart can only finish the same move.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    plan: Reconnect,
    chats: Vec<Chat>,
    receipt: Option<String>,
}

pub(crate) struct Edit {
    path: PathBuf,
    before: Vec<u8>,
    after: Vec<u8>,
}

pub(crate) fn regular(path: &Path) -> io::Result<Vec<u8>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other(
            "A profile file is no longer a regular file.",
        ));
    }
    fs::read(path)
}

fn write(path: &Path, bytes: &[u8], expected: Option<&[u8]>) -> io::Result<()> {
    let folder = path.parent().ok_or_else(changed)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    if let Some(known) = expected {
        // Compare again after writing the temporary file, just before replacing.
        if regular(path)? != known {
            return Err(changed());
        }
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    #[cfg(unix)]
    fs::File::open(folder)?.sync_all()?;
    Ok(())
}

fn changed() -> io::Error {
    io::Error::other(
        "The saved data changed during reconnect. No existing history can be replaced.",
    )
}

impl Edit {
    pub(crate) fn new(path: PathBuf, before: Vec<u8>, after: Vec<u8>) -> Self {
        Self {
            path,
            before,
            after,
        }
    }

    fn apply(self) -> io::Result<()> {
        if regular(&self.path)? != self.before {
            return Err(changed());
        }
        if self.before != self.after {
            write(&self.path, &self.after, Some(&self.before))?;
        }
        Ok(())
    }
}

impl Request {
    fn review(store: &Store, project: &Project, destination: &Path) -> io::Result<Self> {
        let plan = store.review_reconnect(project, destination)?;
        let paths = plan.session_paths(store)?;
        let sessions = Sessions::at(store.profile_dir())?;
        let chats = sessions.chats()?.review_moved_chats(&paths)?;
        Ok(Self {
            plan,
            chats,
            receipt: None,
        })
    }

    pub(crate) fn queue(&self, profile: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 15 * 1024 * 1024 {
            return Err(io::Error::other(
                "Too many conversations to reconnect in one restart.",
            ));
        }
        write(&profile.join(REQUEST), &bytes, None)
    }

    pub(crate) fn cancel(&self, profile: &Path) {
        let path = profile.join(REQUEST);
        if let Ok(bytes) = serde_json::to_vec(self)
            && regular(&path).is_ok_and(|current| current == bytes)
        {
            let _ = fs::remove_file(path);
        }
    }

    /// Order the locks consistently. If the process stops after any atomic
    /// write, the catalog remains at the old path until every part commits.
    fn apply(&mut self, store: &Store) -> io::Result<()> {
        if self.plan.completed(store)? {
            return Ok(());
        }
        // Check every disk involved on a bounded read-only job first.
        // A delayed check cannot write after the window reports a timeout.
        let selected = self.plan.clone();
        let checked = store.clone();
        ruca_workspace::reach::within(self.plan.destination(), move || {
            selected.session_paths(&checked).map(drop)
        })??;

        let profile = store.profile_dir();
        let sessions = Sessions::at(profile)?;
        let db = sessions.chats()?;
        let recovering = self.receipt.is_some();
        let queued = serde_json::to_vec(self)?;
        let plan = &self.plan;
        let chats = &self.chats;
        let receipt = &mut self.receipt;
        sessions.with_starts_paused(|| {
            plan.commit(store, |paths, repair| {
                db.reconnect_chats(paths, chats, recovering, || {
                    state::reconnect_layout(
                        profile,
                        plan,
                        paths,
                        chats,
                        recovering,
                        |tabs, layout| {
                            let mut files =
                                unsaved_files::reconnect_files(profile, paths, recovering)?;
                            files.extend(layout);
                            files.sort_by(|a, b| a.path.cmp(&b.path));
                            drafts::reconnect_drafts(
                                profile,
                                paths,
                                &tabs,
                                chats,
                                recovering,
                                |versions| {
                                    install(profile, &queued, receipt, files, versions, repair)
                                },
                            )
                        },
                    )
                })
            })
        })
    }
}

/// A repair that fails before changing profile files can be reviewed again
/// in the old window. Once a profile write starts, only an identical result
/// may be published on retry.
fn install(
    profile: &Path,
    queued: &[u8],
    receipt: &mut Option<String>,
    files: Vec<Edit>,
    versions: &[(Vec<u8>, String)],
    repair: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    let hashes: Vec<_> = files
        .iter()
        .map(|change| (change.path.file_name(), digest(&change.after)))
        .collect();
    let signature = digest(&serde_json::to_vec(&(versions, hashes))?);
    let path = profile.join(REQUEST);
    if regular(&path)? != queued
        || receipt
            .as_ref()
            .is_some_and(|expected| expected != &signature)
    {
        return Err(changed());
    }
    repair()?;
    if receipt.is_none() {
        let mut request: Request = serde_json::from_slice(queued)?;
        request.receipt = Some(signature.clone());
        write(&path, &serde_json::to_vec(&request)?, Some(queued))?;
        *receipt = Some(signature);
    }
    for file in files {
        file.apply()?;
    }
    Ok(())
}

/// Refuse a writable window if an interrupted transfer still needs its
/// original, unmodified input. Reopening retries with the recorded result.
pub(crate) fn before_window(store: &Store, owner: bool) -> io::Result<Option<String>> {
    let request = store.profile_dir().join(REQUEST);
    if !owner {
        return match request.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(io::Error::other(
                "Reopen Ruca as the owner of this profile to finish reconnecting.",
            )),
        };
    }
    match resume(store) {
        Err(e)
            if !request
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Err(io::Error::other(format!(
                "Project reconnect paused. The profile will stay closed to protect saved changes. Restore the verified folder and access to the profile, then reopen Ruca to retry. {e}"
            )))
        }
        Err(e) => Ok(Some(format!("Could not reconnect the project. {e}"))),
        ok => ok,
    }
}

/// Called exactly once on startup, after acquiring the profile lock. Never
/// allow an unguarded process to compete with an existing desktop window.
pub(crate) fn resume(store: &Store) -> io::Result<Option<String>> {
    let profile = store.profile_dir();
    let path = profile.join(REQUEST);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() || meta.len() > 16 * 1024 * 1024 => return Err(changed()),
        Ok(_) => (),
    }
    let mut request: Request = serde_json::from_slice(&regular(&path)?)?;
    let result = request.apply(store);
    // A preflight refusal has touched no user data. A durable in-progress
    // request must remain available if a disk write was interrupted.
    if result.is_ok() || request.receipt.is_none() {
        request.cancel(profile);
    }
    result?;
    Ok(Some(format!(
        "Reconnected {}.",
        request.plan.project().name
    )))
}

#[cfg(test)]
mod tests;
