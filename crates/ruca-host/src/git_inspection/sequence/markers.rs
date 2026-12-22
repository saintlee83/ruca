//! Allow only Git's single-operation markers. Do not run a broad cleanup_state()
//! that could discard an unapproved sequencer, autostash or a newer merge.
use super::{Approval, BAD, CHANGED, Fault, Kind, LOCAL, Oid, Repository, oid};
use crate::{files, git_inspection::lockfile::GitLock};
use cap_std::fs::Dir;
use git2::RepositoryState;
use ruca_workspace::file_import::publish::move_new;
use same_file::Handle;
use std::io::{self, Read};

pub(super) const BUSY: Fault = ("git_sequence_busy", "A Git operation file is locked.");
const HEADS: [&str; 3] = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"];
const OTHER: [&str; 3] = ["MERGE_MSG", "MERGE_MODE", "AUTO_MERGE"];

#[derive(PartialEq)]
struct Marker {
    name: &'static str,
    text: String,
    file: Handle,
}

#[derive(PartialEq)]
pub(super) struct Markers(Vec<Marker>);

pub(in crate::git_inspection) struct Hold<'a> {
    locks: Vec<GitLock<'a>>,
    sources: Vec<Handle>,
}

pub(super) fn absent(admin: &Dir, name: &str) -> Result<bool, Fault> {
    match admin.symlink_metadata(name) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(_) => Err(CHANGED),
    }
}

fn unsupported(admin: &Dir) -> Result<(), Fault> {
    for name in [
        "sequencer",
        "rebase-merge",
        "rebase-apply",
        "REBASE_HEAD",
        "BISECT_LOG",
        "BISECT_START",
        "MERGE_AUTOSTASH",
        "MERGE_RR",
        "SQUASH_MSG",
    ] {
        if !absent(admin, name)? {
            return Err(LOCAL);
        }
    }
    Ok(())
}

pub(in crate::git_inspection) fn finished(repo: &Repository, admin: &Dir) -> Result<(), Fault> {
    unsupported(admin)?;
    if repo.state() != RepositoryState::Clean {
        return Err(CHANGED);
    }
    for name in HEADS.into_iter().chain(OTHER) {
        if !absent(admin, name)? {
            return Err(CHANGED);
        }
    }
    Ok(())
}

impl Marker {
    fn read(admin: &Dir, name: &'static str, path: &str) -> Result<Self, Fault> {
        let mut file = files::single_regular(admin, path, false)?;
        let len = file.metadata().map_err(|_| CHANGED)?.len();
        if len > 65536 || (name != "MERGE_MSG" && len > 128) {
            return Err(LOCAL);
        }
        let mut text = String::new();
        file.by_ref()
            .take(len + 1)
            .read_to_string(&mut text)
            .map_err(|_| LOCAL)?;
        if text.len() as u64 != len {
            return Err(CHANGED);
        }
        let file = Handle::from_file(file.into_std()).map_err(|_| BAD)?;
        Ok(Self { name, text, file })
    }

    fn oid(&self, repo: &Repository) -> Result<Oid, Fault> {
        // An octopus merge contains more than one line.
        oid(repo, self.text.strip_suffix('\n').unwrap_or(&self.text)).map_err(|_| LOCAL)
    }
}

impl Markers {
    pub(super) fn read(kind: Kind, repo: &Repository, admin: &Dir) -> Result<Self, Fault> {
        let (required, state) = match kind {
            Kind::Merge => ("MERGE_HEAD", RepositoryState::Merge),
            Kind::CherryPick => ("CHERRY_PICK_HEAD", RepositoryState::CherryPick),
            Kind::Revert => ("REVERT_HEAD", RepositoryState::Revert),
        };
        unsupported(admin)?;
        if repo.state() != state {
            return Err(CHANGED);
        }
        for name in HEADS {
            if name != required && !absent(admin, name)? {
                return Err(CHANGED);
            }
        }
        let mut markers = vec![
            Marker::read(admin, required, required)?,
            Marker::read(admin, "MERGE_MSG", "MERGE_MSG")?,
        ];
        if !absent(admin, "MERGE_MODE")? {
            let mode = Marker::read(admin, "MERGE_MODE", "MERGE_MODE")?;
            if kind != Kind::Merge || !matches!(mode.text.as_str(), "" | "no-ff") {
                return Err(LOCAL);
            }
            markers.push(mode);
        }
        if !absent(admin, "AUTO_MERGE")? {
            let auto = Marker::read(admin, "AUTO_MERGE", "AUTO_MERGE")?;
            repo.find_tree(auto.oid(repo)?).map_err(|_| LOCAL)?;
            markers.push(auto);
        }
        Ok(Self(markers))
    }

    pub(super) fn source(&self, repo: &Repository) -> Result<Oid, Fault> {
        self.0[0].oid(repo)
    }

    pub(super) fn message(&self, repo: &Repository, source: Oid) -> Result<String, Fault> {
        if self.source(repo)? != source {
            return Err(CHANGED);
        }
        let raw = &self.0[1].text;
        if raw
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(LOCAL);
        }
        let message = git2::message_prettify(raw.as_str(), Some(b'#')).map_err(|_| LOCAL)?;
        ruca_workspace::index::validate_commit_message(&message).map_err(|_| LOCAL)?;
        Ok(message)
    }
}

impl Approval {
    pub(in crate::git_inspection) fn lock<'a>(&self, admin: &'a Dir) -> Result<Hold<'a>, Fault> {
        let locks = HEADS
            .into_iter()
            .chain(OTHER)
            .map(|name| GitLock::acquire(admin, format!("{name}.lock"), BUSY))
            .collect::<Result<Vec<_>, _>>()?;
        let mut sources = Vec::new();
        for marker in &self.markers.0 {
            let source = files::source_handle(admin, marker.name, true)?;
            if source != marker.file {
                return Err(CHANGED);
            }
            sources.push(source);
        }
        Ok(Hold { locks, sources })
    }

    pub(super) fn verify_markers(
        &self,
        repo: &Repository,
        admin: &Dir,
        hold: &Hold<'_>,
    ) -> Result<(), Fault> {
        if !hold
            .locks
            .iter()
            .all(|lock| lock.owns_name().unwrap_or(false))
            || Markers::read(self.kind, repo, admin)? != self.markers
        {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(in crate::git_inspection) fn finish(
        &self,
        repo: &Repository,
        admin: &Dir,
        hold: Hold<'_>,
    ) -> Result<(), Fault> {
        self.verify_markers(repo, admin, &hold)?;
        // Git's branch is already published. Retire the operation head first to
        // prevent a second commit. A racing replacement must survive for inspection.
        for (marker, source) in self.markers.0.iter().zip(hold.sources) {
            if Marker::read(admin, marker.name, marker.name)? != *marker {
                return Err(CHANGED);
            }
            let saved = format!("ruca-recovery-{}-{}", uuid::Uuid::new_v4(), marker.name);
            move_new(source.as_file(), admin, marker.name, admin, &saved).map_err(|_| CHANGED)?;
            if Marker::read(admin, marker.name, &saved)? != *marker {
                return Err(CHANGED);
            }
            drop(source);
            admin.remove_file(&saved).map_err(|_| BAD)?;
        }
        finished(repo, admin)
    }
}
