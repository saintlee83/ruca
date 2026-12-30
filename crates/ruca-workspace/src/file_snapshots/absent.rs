//! Chat-only rewind for platforms without a snapshot backend.
use std::{
    collections::BTreeSet,
    convert::Infallible,
    io,
    path::{Path, PathBuf},
    time::Instant,
};
use uuid::Uuid;

mod listed;
pub use listed::{Additional, Changed, Does, Listed};

/// In the profile, with a folder for each workspace.
pub const FOLDER: &str = "rewind-files";
pub const GONE: &str = "The file snapshot for this message is no longer available.";

pub struct Snapshots {
    pub top: PathBuf,
    never: Infallible,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub files: Vec<Listed>,
    pub left: usize,
    pub unfinished: Option<PathBuf>,
    never: Infallible,
}

pub struct Restored(Infallible);

impl Snapshots {
    pub fn open(_: &Path, _: &Path, _: Instant) -> io::Result<Self> {
        Err(crate::invalid(
            "File rewind is unavailable on this platform. The chat can still go back alone.",
        ))
    }

    pub fn review_file(&self, _: &Path) -> io::Result<Additional> {
        match self.never {}
    }

    pub fn include(&mut self, _: &[Additional]) -> io::Result<()> {
        match self.never {}
    }

    pub fn take(&self, _: Uuid) -> io::Result<()> {
        match self.never {}
    }

    pub fn plan(&self, _: Uuid) -> io::Result<Plan> {
        match self.never {}
    }

    pub fn restore(&self, _: Uuid, _: &Plan, _: Option<Uuid>) -> io::Result<Restored> {
        match self.never {}
    }

    pub fn tidy(&self, _: &BTreeSet<Uuid>) -> io::Result<()> {
        match self.never {}
    }
}

impl Plan {
    pub fn additional_changes(&self) -> impl Iterator<Item = &Listed> {
        std::iter::empty()
    }

    pub fn requires_confirmation(&self) -> impl Iterator<Item = &str> {
        std::iter::empty()
    }

    pub fn put_back(&self) -> usize {
        match self.never {}
    }

    pub fn deleted(&self) -> usize {
        match self.never {}
    }
}

impl Restored {
    pub fn undo(self) -> io::Result<()> {
        match self.0 {}
    }

    pub fn finish(self) -> Option<PathBuf> {
        match self.0 {}
    }
}
