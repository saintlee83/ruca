//! An exact directory transfer using an approved source tree and two held parent capabilities.
use super::{Bounds, Problem, id, name_ok, present, stage, tree};
use cap_std::fs::{Dir, Metadata};
use std::{collections::BTreeSet, fs::File, io, path::Path};

mod removal;
pub use removal::Removal;

pub enum Publication {
    Verified,
    PathsChanged,
}

pub struct ApprovedDirectory {
    name: String,
    destination: String,
    parents: (super::Id, super::Id),
    source: tree::Tree,
    allowed: fn(&str) -> bool,
}

pub type DirectoryCopy = ApprovedDirectory;

fn bounds<'a>(protected: impl Iterator<Item = &'a File>) -> io::Result<Bounds> {
    let ids = protected
        .map(|f| Metadata::from_file(f).map(|m| id(&m)))
        .collect::<io::Result<BTreeSet<_>>>()?;
    Ok(Bounds {
        paths: vec![],
        ids,
        upload: false,
    })
}

fn failed(error: Problem) -> io::Error {
    match error {
        Problem::Skip(_) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Protected or unsupported directory entry",
        ),
        Problem::Failed(error) => error,
    }
}
fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Approved source or destination changed",
    )
}

impl ApprovedDirectory {
    pub fn approve<'a>(
        source: (&Dir, &str),
        destination: (&Dir, &str),
        protected: impl Iterator<Item = &'a File>,
        allowed: fn(&str) -> bool,
    ) -> io::Result<Self> {
        let (parent, name) = source;
        let (dest, to) = destination;
        if !allowed(name) || !allowed(to) || !name_ok(to.as_ref()) || present(dest, to)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Select a directory and an unused destination",
            ));
        }
        let source = tree::scan_for(
            parent,
            name.as_ref(),
            &bounds(protected)?,
            None,
            Some(allowed),
            None,
        )
        .map_err(failed)?;
        let dest_id = id(&dest.dir_metadata()?);
        if !source.get(Path::new("")).is_some_and(|s| s.directory)
            || source.values().any(|s| s.directory && s.id == dest_id)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Select a destination outside the source tree",
            ));
        }
        Ok(Self {
            name: name.to_owned(),
            destination: to.to_owned(),
            parents: (id(&parent.dir_metadata()?), dest_id),
            source,
            allowed,
        })
    }

    /// Move the captured directory to an unused name, preserving its inode and contents.
    /// After the kernel accepts a rename any verification failure is a completed operation.
    pub fn rename<'a>(
        &self,
        parent: &Dir,
        dest: &Dir,
        protected: impl Iterator<Item = &'a File>,
        check_parents: impl Fn() -> io::Result<()>,
    ) -> io::Result<Publication> {
        if self.parents != (id(&parent.dir_metadata()?), id(&dest.dir_metadata()?)) {
            return Err(changed());
        }
        let expected = self.source[Path::new("")].id;
        let bounds = bounds(protected)?;
        let scan = |d: &Dir, name: &str| {
            tree::scan_for(
                d,
                name.as_ref(),
                &bounds,
                None,
                Some(self.allowed),
                Some(&self.source),
            )
            .map_err(failed)
        };
        check_parents()?;
        if present(dest, &self.destination)? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if scan(parent, &self.name)? != self.source {
            return Err(changed());
        }
        let pin = stage::rename_source(parent, &self.name, expected)?;
        check_parents()?;
        stage::published(parent, &self.name, true, expected)?;
        super::publish::move_new(&pin, parent, &self.name, dest, &self.destination)?;
        // Do not attempt a second rename after publication. Either name may now belong to a local editor.
        // The metadata witness stays open through verification while compatible Windows readers reopen the tree.
        let verify = || -> io::Result<()> {
            let _witness = stage::published(dest, &self.destination, true, expected)?;
            drop(pin);
            check_parents()?;
            if present(parent, &self.name)? || scan(dest, &self.destination)? != self.source {
                return Err(changed());
            }
            check_parents()?;
            stage::published(dest, &self.destination, true, expected)?;
            Ok(())
        };
        Ok(if verify().is_ok() {
            Publication::Verified
        } else {
            Publication::PathsChanged
        })
    }

    pub fn publish<'a>(
        &self,
        parent: &Dir,
        destination: (&Dir, &str),
        protected: impl Iterator<Item = &'a File>,
        private_stage: Option<&Dir>,
        recheck: impl Fn() -> io::Result<()>,
    ) -> io::Result<Publication> {
        let (dest, to) = destination;
        if self.destination != to
            || self.parents != (id(&parent.dir_metadata()?), id(&dest.dir_metadata()?))
            || cfg!(windows) && private_stage.is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid directory copy destination",
            ));
        }
        if present(dest, to)? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let bounds = bounds(protected)?;
        let mut staged = stage::Stage::new(private_stage.unwrap_or(dest))?;
        let scan = |stage: Option<&mut stage::Stage<'_>>| {
            tree::scan_for(
                parent,
                self.name.as_ref(),
                &bounds,
                stage,
                Some(self.allowed),
                Some(&self.source),
            )
            .map_err(failed)
        };
        if scan(Some(&mut staged))? != self.source {
            return Err(changed());
        }
        recheck()?;
        if scan(None)? != self.source {
            return Err(changed());
        }
        let pin = staged.publish_source()?;
        let expected = id(&Metadata::from_file(&pin)?);
        recheck()?;
        staged.commit(&pin, dest, to)?;
        // After publication, protect whatever currently occupies the destination name.
        if recheck()
            .and_then(|_| stage::published(dest, to, true, expected))
            .is_err()
        {
            return Ok(Publication::PathsChanged);
        }
        Ok(Publication::Verified)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, os::unix::fs::symlink};
    #[test]
    fn directory_rename_preserves_replaced_source_and_changes_after_publication() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let d = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        d.create_dir("source")?;
        d.write("source/value", "approved")?;
        let approve = || {
            ApprovedDirectory::approve((&d, "source"), (&d, "dest"), std::iter::empty(), |_| true)
        };
        let plan = approve()?;
        let calls = Cell::new(0);
        let result = plan.rename(&d, &d, std::iter::empty(), || {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                d.rename("source", &d, "original")?;
                d.create_dir("source")?;
                d.write("source/value", "replacement")?;
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(!d.exists("dest"));
        assert_eq!(d.read("source/value")?, b"replacement");
        assert_eq!(d.read("original/value")?, b"approved");
        let plan = approve()?;
        assert!(matches!(
            plan.rename(&d, &d, std::iter::empty(), || {
                if d.exists("dest") && !d.exists("source") {
                    d.write("source", "new local file")?;
                    d.write("dest/value", "local edit")?;
                }
                Ok(())
            })?,
            Publication::PathsChanged
        ));
        assert_eq!(d.read("source")?, b"new local file");
        assert_eq!(d.read("dest/value")?, b"local edit");
        Ok(())
    }

    #[test]
    fn staged_tree_rechecks_changed_bytes_and_competing_publication_without_partial_output()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        let src = temp.path().join("tree");
        fs::create_dir_all(src.join("empty"))?;
        fs::write(src.join("leaf"), b"original")?;
        let approve = || {
            ApprovedDirectory::approve((&dir, "tree"), (&dir, "new"), std::iter::empty(), |_| true)
        };
        let plan = approve()?;
        let touched = Cell::new(false);
        assert!(
            plan.publish(&dir, (&dir, "new"), std::iter::empty(), None, || {
                if !touched.replace(true) {
                    fs::write(src.join("leaf"), b"changed!")?;
                }
                Ok(())
            })
            .is_err()
        );
        assert_eq!(fs::read_dir(temp.path())?.count(), 1);
        let plan = approve()?;
        let once = Cell::new(false);
        assert!(
            matches!(plan.publish(&dir,(&dir,"new"),std::iter::empty(),None,||{
            if !once.replace(true) { fs::create_dir(temp.path().join("new"))?; } Ok(())
        }),Err(e) if e.kind()==io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read_dir(temp.path().join("new"))?.count(), 0);
        fs::remove_dir(temp.path().join("new"))?;
        let child = dir.open_dir("tree")?;
        assert!(
            ApprovedDirectory::approve(
                (&dir, "tree"),
                (&child, "inside"),
                std::iter::empty(),
                |_| true
            )
            .is_err()
        );
        symlink(temp.path(), src.join("link"))?;
        assert!(approve().is_err());
        fs::remove_file(src.join("link"))?;
        fs::hard_link(src.join("leaf"), src.join("duplicate"))?;
        assert!(approve().is_err());
        fs::remove_file(src.join("duplicate"))?;
        let plan = approve()?;
        assert!(matches!(
            plan.publish(&dir, (&dir, "new"), std::iter::empty(), None, || {
                if temp.path().join("new").exists() {
                    fs::rename(temp.path().join("new"), temp.path().join("moved-copy"))?;
                    fs::write(temp.path().join("new"), "another occupant")?;
                }
                Ok(())
            })?,
            Publication::PathsChanged
        ));
        assert_eq!(fs::read(temp.path().join("new"))?, b"another occupant");
        assert_eq!(fs::read(temp.path().join("moved-copy/leaf"))?, b"changed!");
        Ok(())
    }
}
