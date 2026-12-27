//! Stage only files within the pinned checkout; never walk through another project or a link.
use super::*;
use git2::{Index, Repository};
use std::collections::BTreeSet;

pub(crate) struct IndexFiles<'a>(Scope<'a>);
impl<'a> IndexFiles<'a> {
    pub(crate) fn open(
        store: &Store,
        share: &'a Share,
        protected: &'a [Handle],
    ) -> Result<Self, Fault> {
        super::super::check_root(share)?;
        Ok(Self(Scope {
            share,
            nested: nested(share, store)?,
            protected,
        }))
    }
    pub(crate) fn recheck(&self, store: &Store) -> Result<(), Fault> {
        super::super::check_root(self.0.share)?;
        let now = nested(self.0.share, store)?;
        if now.len() != self.0.nested.len() || now.iter().any(|d| !self.0.nested.contains(d)) {
            return Err(DENIED);
        }
        Ok(())
    }
    pub(crate) fn file(&self, path: &str) -> Result<Option<File>, Fault> {
        let parts = parts(path)?;
        let (name, parents) = parts.split_last().ok_or(INVALID)?;
        let Some(parent) = self.0.directory(parents)? else {
            return Ok(None);
        };
        let file = match parent.symlink_metadata(name) {
            Ok(_) => Some(single_file(&parent, name)?),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(_) => return Err(UNREADABLE),
        };
        self.0.validate_dir(parents, &parent)?;
        Ok(file)
    }

    pub(crate) fn parent(&self, path: &str) -> Result<Dir, Fault> {
        let names = parts(path)?;
        self.0.directory(&names[..names.len() - 1])?.ok_or(DENIED)
    }
    pub(crate) fn untracked(
        &self,
        repo: &Repository,
        index: &Index,
        shared: &BTreeSet<String>,
    ) -> Result<Vec<String>, Fault> {
        let mut scan = Untracked {
            repo,
            index,
            shared,
            visited: 0,
            paths: Vec::new(),
        };
        scan.walk(&self.0, &self.0.share.root, "")?;
        Ok(scan.paths)
    }
}

struct Untracked<'a> {
    repo: &'a Repository,
    index: &'a Index,
    shared: &'a BTreeSet<String>,
    visited: usize,
    paths: Vec<String>,
}
impl Untracked<'_> {
    fn walk(&mut self, scope: &Scope<'_>, dir: &Dir, prefix: &str) -> Result<(), Fault> {
        for entry in dir.entries().map_err(|_| UNREADABLE)? {
            self.visited += 1;
            if self.visited > 100_000 {
                return Err((
                    "git_index_scope_limit",
                    "Too many worktree entries for a scoped stage",
                ));
            }
            let entry = entry.map_err(|_| UNREADABLE)?;
            let name = entry.file_name().into_string().map_err(|_| INVALID)?;
            if ruca_workspace::spelling::is_git(name.as_ref()) {
                continue;
            }
            let full = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if full.len() > 4096 || full.matches('/').count() >= 64 {
                return Err(INVALID);
            }
            let relative = Path::new(&full);
            if (0..=3).any(|s| self.index.get_path(relative, s).is_some())
                || self
                    .repo
                    .status_should_ignore(relative)
                    .map_err(|_| UNREADABLE)?
            {
                continue;
            }
            if !valid_edit_name(&name) {
                return Err(INVALID);
            }
            let metadata = dir.symlink_metadata(&name).map_err(|_| UNREADABLE)?;
            if metadata.is_symlink() && self.shared.contains(&full) {
                continue;
            }
            if metadata.is_dir() {
                let child = scope.child(dir, &name)?.ok_or(UNREADABLE)?;
                self.walk(scope, &child, &full)?;
            } else {
                if self.paths.len() >= 16_384 {
                    return Err((
                        "git_index_scope_limit",
                        "Too many changes for a scoped stage",
                    ));
                }
                self.paths.push(full);
            }
        }
        Ok(())
    }
}
