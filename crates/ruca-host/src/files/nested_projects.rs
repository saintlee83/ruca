//! Scan and register checkout names only below owner-selected, live directory handles.
mod clone_target;
pub(crate) mod creation;
mod discovery;
pub(crate) mod registration;
use super::{browse, pin_directory};
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use discovery::Scan;
use ruca_workspace::{
    Store,
    groups::{ImportMode, ImportRequest, paired_import::Candidate},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Component, Path, PathBuf},
};

struct Scope {
    root: browse::Grant,
    path: PathBuf,
    import: bool,
    running: std::sync::Mutex<()>,
}
pub(crate) struct Grants {
    scopes: BTreeMap<PathBuf, Scope>,
    private: Vec<Handle>,
}
fn private_name(name: &str) -> bool {
    [".ssh", ".gnupg", ".aws", ".kube"]
        .iter()
        .any(|p| name.eq_ignore_ascii_case(p))
}
impl Grants {
    pub fn open(
        store: &Store,
        scan: &[PathBuf],
        import: &[PathBuf],
        creds: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            scan.len() + import.len() <= 8,
            "Choose at most eight scan or import roots"
        );
        let mut scopes = BTreeMap::<PathBuf, Scope>::new();
        if scan.is_empty() && import.is_empty() {
            return Ok(Self {
                scopes,
                private: vec![],
            });
        }
        let profile = ruca_workspace::canonical_path(store.profile_dir())?;
        let mut protected = vec![profile.clone()];
        for file in creds.iter().flatten() {
            let abs = std::path::absolute(file)?;
            for p in std::iter::once(abs.clone()).chain(
                abs.try_exists()?
                    .then(|| ruca_workspace::canonical_path(&abs))
                    .transpose()?,
            ) {
                protected.push(ruca_workspace::canonical_path(
                    p.parent().context("Invalid credential path")?,
                )?);
            }
        }
        let private = protected
            .iter()
            .map(Handle::from_path)
            .collect::<io::Result<Vec<_>>>()?;
        for (supplied, write) in scan
            .iter()
            .map(|p| (p, false))
            .chain(import.iter().map(|p| (p, true)))
        {
            ensure!(supplied.is_absolute(), "Choose an absolute project root");
            ensure!(
                !supplied
                    .iter()
                    .any(|p| p.to_str().is_some_and(private_name)),
                "Choose a project root outside private credential folders"
            );
            let root = browse::Grant::open(supplied)?;
            let path = ruca_workspace::canonical_path(supplied)?;
            ensure!(
                path.parent().is_some(),
                "Choose a project directory below the volume root"
            );
            let h = pin_directory(
                &root
                    .checked_root()
                    .map_err(|_| anyhow::anyhow!("Project root changed"))?,
            )
            .map_err(|_| anyhow::anyhow!("Could not pin project root"))?;
            let within = |p: &Path, id: &Handle| -> io::Result<bool> {
                for a in p.ancestors() {
                    if Handle::from_path(a)? == *id {
                        return Ok(true);
                    }
                }
                Ok(false)
            };
            ensure!(
                !within(&path, &private[0])?,
                "The private host profile cannot be shared"
            );
            for p in &protected {
                ensure!(
                    !within(p, &h)?,
                    "Move the host profile and credentials outside the selected project root"
                )
            }
            if let Some(old) = scopes.get_mut(&path) {
                let live = old
                    .root
                    .checked_root()
                    .map_err(|_| anyhow::anyhow!("Project root changed"))?;
                ensure!(super::dir_id(&live).ok() == Some(h), "Project root changed");
                old.import |= write;
            } else {
                scopes.insert(
                    path.clone(),
                    Scope {
                        root,
                        path,
                        import: write,
                        running: std::sync::Mutex::new(()),
                    },
                );
            }
        }
        Ok(Self { scopes, private })
    }
    pub fn enabled(&self) -> bool {
        !self.scopes.is_empty()
    }
    pub fn imports(&self) -> bool {
        self.scopes.values().any(|s| s.import)
    }
    pub fn query(&self, store: &Store, method: &str, p: &Value) -> Result<Value, Fault> {
        let import = method == "projectGroup.importNested";
        let req = if import {
            let r: ImportRequest = serde_json::from_value(p.clone()).map_err(|_| INVALID)?;
            if r.project_paths.is_empty() {
                if r.group_name.len() > 4096 {
                    return Err(INVALID);
                }
            } else {
                r.validate().map_err(|_| INVALID)?;
            }
            Some(r)
        } else {
            if !p
                .as_object()
                .is_some_and(|o| o.len() == 1 && o.contains_key("path"))
            {
                return Err(INVALID);
            }
            None
        };
        let path = req
            .as_ref()
            .map(|r| r.parent_path.as_path())
            .or_else(|| p["path"].as_str().map(Path::new))
            .ok_or(INVALID)?;
        if path.as_os_str().len() > 4096
            || !path.is_absolute()
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err(INVALID);
        }
        let scope = self
            .scopes
            .get(path)
            .filter(|s| !import || s.import)
            .ok_or(DENIED)?;
        let _running = scope.running.try_lock().map_err(|_| {
            (
                "scan_busy",
                "A scan or import is in progress for the selected root",
            )
        })?;
        let scan = Scan::read(scope, &self.private)?;
        let Some(req) = req else {
            return Ok(scan.wire(path));
        };
        let mut seen = BTreeSet::new();
        let mut rejected = Vec::new();
        let mut selected = Vec::new();
        for path in req
            .project_paths
            .into_iter()
            .filter(|p| seen.insert(p.clone()))
        {
            match scan
                .repos
                .iter()
                .find(|r| scope.path.join(&r.relative) == path)
            {
                None => rejected.push((path, Candidate::OutsideScan)),
                Some(r) => {
                    let candidate = scan
                        .validate(scope, &self.private, r)
                        .map(Candidate::Checkout)
                        .unwrap_or(Candidate::Invalid);
                    selected.push((path, candidate));
                }
            }
        }
        rejected.append(&mut selected);
        if rejected.is_empty() {
            return Ok(
                json!({"projects":[],"importedCount":0,"alreadyKnownCount":0,"failedCount":0}),
            );
        }
        let name = match req.mode {
            ImportMode::Separate => None,
            ImportMode::Group => Some(if req.group_name.trim().is_empty() {
                scope
                    .path
                    .file_name()
                    .and_then(|v| v.to_str())
                    .ok_or(INVALID)?
            } else {
                &req.group_name
            }),
        };
        let changed = || io::Error::other("Project root or checkout changed");
        store
            .import_scoped_candidates(
                &scope.path,
                name,
                &rejected,
                |path| {
                    let row = scan
                        .repos
                        .iter()
                        .find(|r| scope.path.join(&r.relative) == path)
                        .ok_or_else(changed)?;
                    let actual = scan
                        .validate(scope, &self.private, row)
                        .map_err(|_| changed())?;
                    if !rejected.iter().any(|(shown, c)| {
                        shown == path && matches!(c,Candidate::Checkout(p) if *p==actual)
                    }) {
                        return Err(changed());
                    }
                    Ok(())
                },
                || scope.root.checked_root().map(drop).map_err(|_| changed()),
            )
            .map_err(|_| {
                (
                    "import_unavailable",
                    "The selected root or project catalog changed during import",
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn nested_checkout_pin_change_discards_the_catalog_transaction() -> anyhow::Result<()> {
        let scratch = tempdir()?;
        let base = ruca_workspace::canonical_path(scratch.path())?;
        let root = base.join("chosen");
        let project = root.join("repo");
        let profile = base.join("profile");
        fs::create_dir_all(&project)?;
        fs::create_dir(&profile)?;
        anyhow::ensure!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .arg(&project)
                .status()?
                .success(),
            "git init"
        );
        let store = Store::new(profile.clone());
        assert!(Grants::open(&store, std::slice::from_ref(&base), &[], &[]).is_err());
        assert!(Grants::open(&store, std::slice::from_ref(&profile), &[], &[]).is_err());
        assert!(
            Grants::open(
                &store,
                std::slice::from_ref(&root),
                &[],
                &[Some(&project.join("pair.link"))]
            )
            .is_err()
        );
        let grants = Grants::open(&store, &[], std::slice::from_ref(&root), &[])?;
        let scope = &grants.scopes[&root];
        let scan = Scan::read(scope, &grants.private).unwrap();
        let entry = &scan.repos[0];
        let initial = scan.validate(scope, &grants.private, entry).unwrap();
        assert_eq!(initial, project);
        let calls = std::cell::Cell::new(0);
        let res = store.import_scoped_candidates(
            &root,
            Some("x"),
            &[(project.clone(), Candidate::Checkout(initial))],
            |_| {
                let n = calls.get();
                calls.set(n + 1);
                if n == 1 {
                    fs::rename(&project, root.join("old"))?;
                    fs::create_dir(&project)?;
                }
                scan.validate(scope, &grants.private, entry)
                    .map(drop)
                    .map_err(|_| io::Error::other("changed"))
            },
            || Ok(()),
        );
        assert!(res.is_err());
        assert!(store.list()?.is_empty());
        assert!(store.groups()?.is_empty());
        Ok(())
    }
}
