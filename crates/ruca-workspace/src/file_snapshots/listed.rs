//! What putting a snapshot back does to the files, as the user is shown it before.
use std::{error::Error, fmt, io};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Additional {
    pub path: String,
    /// The exact gitlink crossed. None means Git ignores this file.
    pub module: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    /// It gets its earlier content.
    PutBack,
    /// It was not there then.
    Deleted,
    /// It is gone by now.
    BroughtBack,
}

#[derive(Clone, Debug)]
pub struct Listed {
    pub path: String,
    pub does: Does,
    /// When its content was last written, and when anything about it last changed, in Unix
    /// milliseconds. None for one that is gone.
    pub touched: Option<[u64; 2]>,
    /// Somebody changed it since who is not part of what is undone.
    pub foreign: bool,
}

/// The files are not as the user was shown them any more, so nothing was done.
#[derive(Debug)]
pub struct Changed;

impl Changed {
    pub fn is(error: &io::Error) -> bool {
        error.get_ref().is_some_and(|error| error.is::<Self>())
    }
}

impl fmt::Display for Changed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "The files in this workspace changed since you were asked. Nothing was changed.",
        )
    }
}

impl Error for Changed {}
