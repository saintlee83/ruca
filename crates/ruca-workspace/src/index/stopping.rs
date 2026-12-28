//! What a stop of a local Git command leaves: nothing that runs, no lock, no changes of the user
//! that only Git's own files know of, and a sentence about how the repository stands, read from it.
use super::online::Online;
use std::{fmt, io, path::Path};

#[cfg(unix)]
mod group;
#[cfg(unix)]
pub(super) use group::{end, ended};

/// The error of a command that was stopped: how things are now.
#[derive(Debug)]
pub struct Stopped {
    pub text: String,
    /// The commit that was asked for was made all the same.
    pub committed: bool,
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Stopped {}

/// Whether the commit that `error` stopped was made all the same.
pub fn made(error: &io::Error) -> bool {
    let stopped = error
        .get_ref()
        .and_then(|why| why.downcast_ref::<Stopped>());
    stopped.is_some_and(|stopped| stopped.committed)
}

/// What a command was to do.
#[derive(Clone, Copy)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) enum Doing<'a> {
    /// With this message.
    Commit(&'a str),
    Switch,
    /// By the word of Git's command, and the one for what is done then.
    Bring(&'static str, &'static str),
    /// Goes on with what Git stopped in the middle of, leaves a step out or takes it back.
    GoOn,
}

/// Runs `change`, which gives `online` its commands. If that is stopped, what it left is settled
/// and the error is a [`Stopped`].
#[cfg_attr(not(unix), allow(unused_variables))]
pub(super) fn watched<T>(
    worktree: &Path,
    online: Option<&Online>,
    doing: Doing,
    change: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    // Only a process group can be stopped as a whole.
    #[cfg(unix)]
    if let Some(online) = online {
        return group::watched(worktree, online, doing, change);
    }
    change()
}

#[cfg(all(test, unix))]
mod tests;
