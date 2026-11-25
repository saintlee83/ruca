//! Keep the original worktree names away from unlink. Existing writers can hold directory handles
//! across a rename, so move even the individual entries into owner-private slots before disposal.
use super::{ApprovedDirectory, Publication, changed, failed};
use crate::file_import::{Bounds, Id, child_dir, id, present, publish, stage, tree};
use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};

pub enum Removal {
    Deleted,
    RecoveryRequired,
}

#[cfg(unix)]
fn sync_directory(dir: &Dir) -> io::Result<()> {
    dir.open(".")?.sync_all()
}
#[cfg(not(unix))]
fn sync_directory(_: &Dir) -> io::Result<()> {
    Ok(())
}

struct Journal<'a> {
    parent: &'a Dir,
    name: String,
    dir: Dir,
    id: Id,
    marker: Option<Id>,
}
impl<'a> Journal<'a> {
    fn prepare(
        parent: &'a Dir,
        ticket: &str,
        write: impl FnOnce(&mut cap_std::fs::File) -> io::Result<()>,
    ) -> io::Result<Self> {
        let mode = DirBuilder::new();
        #[cfg(unix)]
        let mode = {
            use cap_std::fs::DirBuilderExt;
            let mut mode = mode;
            mode.mode(0o700);
            mode
        };
        let mut name = format!("{ticket}.journal");
        if let Err(error) = parent.create_dir_with(&name, &mode) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            // A previous attempt may have left an unidentifiable record. Never reuse it.
            name = format!("{ticket}.{}.journal", uuid::Uuid::new_v4());
            parent.create_dir_with(&name, &mode)?;
        }
        let dir = parent.open_dir_nofollow(&name)?;
        let mut journal = Self {
            parent,
            name,
            id: id(&dir.dir_metadata()?),
            dir,
            marker: None,
        };
        let prepare = || -> io::Result<()> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            let mut file = journal.dir.open_with("origin.json", &opts)?;
            journal.marker = Some(id(&file.metadata()?));
            write(&mut file)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            sync_directory(&journal.dir)?;
            sync_directory(journal.parent)?;
            journal.bound()?;
            Ok(())
        };
        if let Err(error) = prepare() {
            let _ = journal.clear();
            return Err(error);
        }
        Ok(journal)
    }
    fn bound(&self) -> io::Result<File> {
        let parent = stage::published(self.parent, &self.name, true, self.id)?;
        if let Some(marker) = self.marker {
            stage::published(&self.dir, "origin.json", false, marker)?;
        }
        Ok(parent)
    }
    // The caller owns the namespace. Only remove the known marker when the journal is otherwise empty.
    fn clear(self) -> io::Result<()> {
        let witness = self.bound()?;
        if let Some(marker) = self.marker {
            let file = stage::published(&self.dir, "origin.json", false, marker)?;
            if self.dir.entries()?.count() != 1 {
                return Err(changed());
            }
            self.dir.remove_file("origin.json")?;
            drop(file);
        }
        drop(self.dir);
        #[cfg(windows)]
        stage::remove_empty_if_same(self.parent, &self.name, &witness)?;
        #[cfg(not(windows))]
        {
            stage::published(self.parent, &self.name, true, self.id)?;
            self.parent.remove_dir(&self.name)?;
        }
        drop(witness);
        sync_directory(self.parent)
    }
}

impl ApprovedDirectory {
    /// `private` is the owner-private directory chosen at approval, on the source volume.
    /// Before any unlink there is a durable origin record and a complete manifest linking
    /// every numbered recovery slot to its original relative path.
    pub fn remove<'a>(
        &self,
        locations: (&Dir, &Dir),
        origin: (&Path, &str),
        protected: impl Iterator<Item = &'a File>,
        check_parents: impl Fn() -> io::Result<()>,
        release_source: impl FnOnce(),
    ) -> io::Result<Removal> {
        let (parent, private) = locations;
        let (worktree, relative) = origin;
        if self.parents != (id(&parent.dir_metadata()?), id(&private.dir_metadata()?)) {
            return Err(changed());
        }
        let journal = Journal::prepare(private, &self.destination, |origin| {
            let entries = self.source.iter().rev().enumerate().map(|(slot,(path,stamp))| {
                json!({"slot":slot,"relativePath":path,"directory":stamp.directory})
            }).collect::<Vec<_>>();
            serde_json::to_writer(
                origin,
                &json!({"worktree":worktree,"relativePath":relative,"tree":self.destination,"entries":entries}),
            )?;
            Ok(())
        })?;
        let protected: Vec<_> = protected.collect();
        match self.rename(parent, private, protected.iter().copied(), || {
            check_parents()?;
            journal.bound()?;
            Ok(())
        }) {
            Ok(Publication::Verified) => release_source(),
            Ok(Publication::PathsChanged) => return Ok(Removal::RecoveryRequired),
            Err(error) => {
                let _ = journal.clear();
                return Err(error);
            }
        }
        // From here on a crash or failure preserves the journal. No automatic recursive cleanup.
        let finish = || -> io::Result<()> {
            sync_directory(parent)?;
            sync_directory(private)?;
            check_parents()?;
            let bounds = super::bounds(protected.into_iter())?;
            for (slot, (path, stamp)) in self.source.iter().rev().enumerate() {
                journal.bound()?;
                let (from, name) = self.quarantined_parent(private, path)?;
                let handle = stage::rename_source(&from, name, stamp.id)?;
                let slot = slot.to_string();
                publish::move_new(&handle, &from, name, &journal.dir, &slot)?;
                stage::published(&journal.dir, &slot, stamp.directory, stamp.id)?;
                drop(handle);
                self.verify_removal_slot(&journal.dir, &slot, stamp, &bounds)?;
            }
            sync_directory(&journal.dir)?;
            sync_directory(private)?;
            check_parents()?;
            if present(parent, &self.name)? {
                return Err(changed());
            }
            // Validate the entire isolated set before destroying its first entry.
            for (slot, stamp) in self.source.values().rev().enumerate() {
                self.verify_removal_slot(&journal.dir, &slot.to_string(), stamp, &bounds)?;
            }
            for (slot, stamp) in self.source.values().rev().enumerate() {
                journal.bound()?;
                let slot = slot.to_string();
                self.verify_removal_slot(&journal.dir, &slot, stamp, &bounds)?;
                if stamp.directory {
                    journal.dir.remove_dir(&slot)?;
                } else {
                    journal.dir.remove_file(&slot)?;
                }
            }
            sync_directory(&journal.dir)
        };
        if finish().is_err() {
            return Ok(Removal::RecoveryRequired);
        }
        // Erasure has committed even if the underlying filesystem retains an empty record.
        let _ = journal.clear();
        Ok(Removal::Deleted)
    }

    fn quarantined_parent<'a>(
        &'a self,
        private: &Dir,
        path: &'a Path,
    ) -> io::Result<(Dir, &'a str)> {
        let Some(leaf) = path.file_name() else {
            return Ok((private.try_clone()?, &self.destination));
        };
        let mut dir = child_dir(private, self.destination.as_ref())?;
        let mut walked = std::path::PathBuf::new();
        if id(&dir.dir_metadata()?) != self.source[Path::new("")].id {
            return Err(changed());
        }
        for part in path.parent().unwrap_or(Path::new("")) {
            walked.push(part);
            dir = child_dir(&dir, part)?;
            let actual = id(&dir.dir_metadata()?);
            if self
                .source
                .get(&walked)
                .is_none_or(|stamp| !stamp.directory || stamp.id != actual)
            {
                return Err(changed());
            }
        }
        Ok((dir, leaf.to_str().ok_or_else(changed)?))
    }

    fn verify_removal_slot(
        &self,
        journal: &Dir,
        name: &str,
        stamp: &tree::Stamp,
        bounds: &Bounds,
    ) -> io::Result<()> {
        let _pin = stage::published(journal, name, stamp.directory, stamp.id)?;
        if stamp.directory {
            let dir = child_dir(journal, name.as_ref())?;
            if id(&dir.dir_metadata()?) != stamp.id || dir.entries()?.next().transpose()?.is_some()
            {
                return Err(changed());
            }
        } else {
            let seen = tree::scan_for(
                journal,
                name.as_ref(),
                bounds,
                None,
                Some(self.allowed),
                None,
            )
            .map_err(failed)?;
            if seen.get(Path::new("")) != Some(stamp) {
                return Err(changed());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scratch() -> io::Result<(tempfile::TempDir, Dir, Dir)> {
        let tmp = tempfile::tempdir()?;
        let d = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        d.create_dir("profile")?;
        d.create_dir_all("src/deep/empty")?;
        d.write("src/deep/value", [255, 0, 1])?;
        let private = d.open_dir("profile")?;
        Ok((tmp, d, private))
    }
    fn approve(d: &Dir, private: &Dir) -> io::Result<ApprovedDirectory> {
        ApprovedDirectory::approve((d, "src"), (private, "ticket"), std::iter::empty(), |_| {
            true
        })
    }
    #[test]
    fn removes_the_verified_original_contents_and_clears_private_records() -> io::Result<()> {
        let (tmp, d, private) = scratch()?;
        let plan = approve(&d, &private)?;
        assert!(matches!(
            plan.remove(
                (&d, &private),
                (tmp.path(), "src"),
                std::iter::empty(),
                || Ok(()),
                || {}
            )?,
            Removal::Deleted
        ));
        assert!(!d.exists("src"));
        assert!(private.entries()?.next().is_none());
        Ok(())
    }

    #[test]
    fn preserves_unapproved_children_and_the_complete_manifest_without_unlinking() -> io::Result<()>
    {
        let (tmp, d, private) = scratch()?;
        let plan = approve(&d, &private)?;
        let outcome = plan.remove(
            (&d, &private),
            (tmp.path(), "src"),
            std::iter::empty(),
            || Ok(()),
            || {
                private
                    .write("ticket/deep/foreign", b"local addition")
                    .unwrap();
            },
        )?;
        assert!(matches!(outcome, Removal::RecoveryRequired));
        let manifest: serde_json::Value =
            serde_json::from_slice(&private.read("ticket.journal/origin.json")?)?;
        let entries = manifest["entries"].as_array().unwrap();
        let slot = |path: &str| {
            entries
                .iter()
                .find(|r| {
                    r["relativePath"]
                        .as_str()
                        .is_some_and(|p| Path::new(p) == Path::new(path))
                })
                .unwrap()["slot"]
                .as_u64()
                .unwrap()
        };
        assert_eq!(
            private.read(format!("ticket.journal/{}", slot("deep/value")))?,
            [255, 0, 1]
        );
        assert_eq!(
            private.read(format!("ticket.journal/{}/foreign", slot("deep")))?,
            b"local addition"
        );
        assert!(private.is_dir(format!("ticket.journal/{}", slot("deep/empty"))));
        assert!(!d.exists("src"));
        Ok(())
    }

    #[test]
    fn a_substituted_directory_in_quarantine_is_never_purged() -> io::Result<()> {
        let (tmp, d, private) = scratch()?;
        let plan = approve(&d, &private)?;
        let outcome = plan.remove(
            (&d, &private),
            (tmp.path(), "src"),
            std::iter::empty(),
            || Ok(()),
            || {
                private
                    .rename("ticket/deep", &private, "retained-by-editor")
                    .unwrap();
                private.create_dir_all("ticket/deep/empty").unwrap();
                private
                    .write("ticket/deep/value", b"replacement tree")
                    .unwrap();
            },
        )?;
        assert!(matches!(outcome, Removal::RecoveryRequired));
        assert_eq!(private.read("ticket/deep/value")?, b"replacement tree");
        assert_eq!(private.read("retained-by-editor/value")?, [255, 0, 1]);
        assert!(private.is_file("ticket.journal/origin.json"));
        Ok(())
    }

    #[test]
    fn a_partial_origin_write_can_retry_with_the_same_approval() -> io::Result<()> {
        let (tmp, d, private) = scratch()?;
        let plan = approve(&d, &private)?;
        assert!(
            Journal::prepare(&private, "ticket", |file| {
                file.write_all(b"partial origin")?;
                Err(io::Error::other(
                    "injected storage failure before quarantine",
                ))
            })
            .is_err()
        );
        assert!(private.entries()?.next().is_none());
        assert_eq!(d.read("src/deep/value")?, [255, 0, 1]);
        assert!(matches!(
            plan.remove(
                (&d, &private),
                (tmp.path(), "src"),
                std::iter::empty(),
                || Ok(()),
                || {}
            )?,
            Removal::Deleted
        ));
        assert!(private.entries()?.next().is_none());
        Ok(())
    }
    #[test]
    fn an_unexpected_journal_occupant_is_preserved_on_failure_and_retry() -> io::Result<()> {
        let (tmp, d, private) = scratch()?;
        let plan = approve(&d, &private)?;
        assert!(
            Journal::prepare(&private, "ticket", |file| {
                file.write_all(b"partial origin")?;
                private.write("ticket.journal/local", b"unrelated")?;
                Err(io::Error::other("injected storage failure"))
            })
            .is_err()
        );
        assert_eq!(private.read("ticket.journal/local")?, b"unrelated");
        assert!(matches!(
            plan.remove(
                (&d, &private),
                (tmp.path(), "src"),
                std::iter::empty(),
                || Ok(()),
                || {}
            )?,
            Removal::Deleted
        ));
        assert_eq!(private.read("ticket.journal/local")?, b"unrelated");
        assert_eq!(
            private.read("ticket.journal/origin.json")?,
            b"partial origin"
        );
        assert_eq!(private.entries()?.count(), 1);
        Ok(())
    }

    #[test]
    fn cleanup_never_unlinks_a_replaced_origin_record() -> io::Result<()> {
        let (_tmp, _source, private) = scratch()?;
        let journal = Journal::prepare(&private, "ticket", |file| file.write_all(b"ours"))?;
        journal
            .dir
            .rename("origin.json", &private, "original-record")?;
        journal.dir.write("origin.json", b"other owner record")?;
        assert!(journal.bound().is_err());
        assert!(journal.clear().is_err());
        assert_eq!(
            private.read("ticket.journal/origin.json")?,
            b"other owner record"
        );
        assert_eq!(private.read("original-record")?, b"ours");
        Ok(())
    }

    #[test]
    fn changed_contents_before_request_preserve_the_source_and_use_no_journal() -> io::Result<()> {
        let (tmp, d, private) = scratch()?;
        let plan = approve(&d, &private)?;
        d.write("src/deep/value", b"changed")?;
        assert!(
            plan.remove(
                (&d, &private),
                (tmp.path(), "src"),
                std::iter::empty(),
                || Ok(()),
                || {}
            )
            .is_err()
        );
        assert_eq!(d.read("src/deep/value")?, b"changed");
        assert!(private.entries()?.next().is_none());
        Ok(())
    }
}
