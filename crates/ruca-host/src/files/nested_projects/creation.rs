//! Create one exact destination under its owner's captured parent directory.
mod clone;
use super::{Grants, Scope, discovery};
#[cfg(any(windows, test))]
use crate::files::edit::bytes;
use crate::{
    files,
    shares::{DENIED, Fault, INVALID},
};
use anyhow::{Context, Result, ensure};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
pub(crate) use clone::Connection as CloneConnection;
pub(crate) use clone::{Clones, Source as ApprovedSource};
use ruca_workspace::{PreparedProject, ProjectKind, Store, repo_registration::Registration};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(PartialEq)]
struct Checkout {
    dir: Handle,
    git: Option<Handle>,
}

// The catalog lock may become available long after Git verified the
// origin. Bind the parsed bytes to the same file and marker across it.
#[derive(PartialEq)]
struct VerifiedClone {
    pin: Checkout,
    config: (String, Handle),
}

impl VerifiedClone {
    fn capture(dir: &Dir, private: &[Handle]) -> io::Result<Self> {
        let pin = checkout(dir, ProjectKind::Git, private)?;
        let config = Self::config(dir, &pin)?;
        Ok(Self { pin, config })
    }

    fn config(dir: &Dir, pin: &Checkout) -> io::Result<(String, Handle)> {
        let admin = child(dir, ".git")?.ok_or_else(denied)?;
        if pin.git.as_ref() != Some(&identity(&admin)?) {
            return Err(denied());
        }
        discovery::small(&admin, "config", 64 * 1024).map_err(|_| denied())
    }

    fn check(&self, dir: &Dir) -> io::Result<()> {
        if identity(dir)? != self.pin.dir || Self::config(dir, &self.pin)? != self.config {
            return Err(denied());
        }
        Ok(())
    }
}

// Windows forbids renaming a directory with an open descendant, even a
// metadata-only handle sharing deletion. Keep the project pin live and
// bridge just the rename with the marker's volume, file ID and birth time.
#[cfg(any(windows, test))]
impl Checkout {
    fn release_marker(&mut self) -> io::Result<Option<bytes::Key>> {
        self.git
            .take()
            .map(|git| bytes::key(git.as_file()))
            .transpose()
    }

    fn repin_marker(
        &mut self,
        dir: &Dir,
        private: &[Handle],
        expected: bytes::Key,
    ) -> io::Result<()> {
        if identity(dir)? != self.dir {
            return Err(denied());
        }
        let git = discovery::primary_marker(dir, private).map_err(|_| denied())?;
        if bytes::key(git.as_file())? != expected {
            return Err(denied());
        }
        self.git = Some(git);
        Ok(())
    }
}

enum State {
    Missing,
    /// Never start another transfer while an earlier stop or cleanup
    /// could not be confirmed. A fresh host recaptures the destination.
    CloneUnconfirmed,
    Existing(Handle),
    Conflict(&'static str),
    Published(Checkout),
}
struct Selected {
    kind: ProjectKind,
    registration: Registration,
    state: Mutex<State>,
}
pub(crate) struct Creations {
    roots: Grants,
    selected: BTreeMap<PathBuf, Selected>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    parent_path: String,
    name: String,
    kind: Option<ProjectKind>,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
#[derive(Debug)]
struct Failure(&'static str);
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Failure {}
fn fail(code: &'static str) -> io::Error {
    io::Error::other(Failure(code))
}
fn failure(code: &str, name: &str) -> Value {
    let text = match code {
        "nameEmpty" => "Name cannot be empty".to_owned(),
        "nameInvalid" => "Choose one valid project directory name".to_owned(),
        "parentRequired" => "Parent directory is required".to_owned(),
        "parentNotAbsolute" => "Parent directory must be an absolute path".to_owned(),
        "targetNotFolder" => format!("'{name}' already exists and is not a folder."),
        "targetNotEmpty" => format!("'{name}' already exists and is not empty."),
        "gitIdentityMissing" => "Configure a Git author name and email on the destination host.".to_owned(),
        "gitInitFailed" => "Could not initialize Git on the destination host.".to_owned(),
        "initialCommitFailed" => "Could not create the initial Git commit on the destination host.".to_owned(),
        _ => "Could not finish creating the project. Inspect the exact destination; any published files were preserved. A complete project can be registered with repo add.".to_owned(),
    };
    let mut result = json!({"errorCode":code,"error":text});
    if matches!(code, "targetNotEmpty" | "targetNotFolder") {
        result["errorParams"] = json!({"name":name});
    }
    result
}
fn child(parent: &Dir, name: &str) -> io::Result<Option<Dir>> {
    match parent.symlink_metadata(name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_dir() && !m.is_symlink() => {
            let d = parent.open_dir_nofollow(name).map_err(|_| denied())?;
            #[cfg(windows)]
            files::create::reject_reparse(&d).map_err(|_| denied())?;
            Ok(Some(d))
        }
        Ok(_) => Err(fail("targetNotFolder")),
        Err(e) => Err(e),
    }
}
fn empty(d: &Dir) -> io::Result<bool> {
    Ok(d.entries()?.next().transpose()?.is_none())
}
fn identity(d: &Dir) -> io::Result<Handle> {
    files::pin_directory(d).map_err(|_| denied())
}
fn checkout(d: &Dir, kind: ProjectKind, private: &[Handle]) -> io::Result<Checkout> {
    let git = if kind == ProjectKind::Git {
        Some(discovery::primary_marker(d, private).map_err(|_| denied())?)
    } else {
        match d.symlink_metadata(".git") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            _ => return Err(denied()),
        }
    };
    Ok(Checkout {
        dir: identity(d)?,
        git,
    })
}
fn root(scope: &Scope) -> io::Result<Dir> {
    scope.root.checked_root().map_err(|_| denied())
}
fn name_ok(s: &str) -> bool {
    s.len() <= 255 && !s.starts_with('.') && files::valid_edit_name(s)
}

impl Creations {
    pub fn open(store: &Store, args: &[String], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            args.len() <= 24,
            "Choose at most eight exact project creations"
        );
        if !args.is_empty() {
            std::fs::create_dir_all(store.profile_dir())?;
        }
        let paths = args
            .chunks_exact(3)
            .map(|a| PathBuf::from(&a[1]))
            .collect::<Vec<_>>();
        let roots = Grants::open(store, &paths, &[], credentials)?;
        let mut selected = BTreeMap::new();
        for a in args.chunks_exact(3) {
            let kind = match a[0].as_str() {
                "git" => ProjectKind::Git,
                "folder" => ProjectKind::Folder,
                _ => anyhow::bail!("Choose git or folder for --allow-create-repo"),
            };
            let name = &a[2];
            ensure!(
                name_ok(name) && name == name.trim(),
                "Choose one public project directory name"
            );
            let parent = ruca_workspace::canonical_path(Path::new(&a[1]))?;
            let scope = roots
                .scopes
                .get(&parent)
                .context("Unapproved project parent")?;
            let target = parent.join(name);
            ensure!(
                !selected.contains_key(&target),
                "Duplicate project creation permission"
            );
            let registration = Registration::capture(store, &target, kind)?;
            let held = root(scope)?;
            let state = match child(&held, name) {
                Ok(Some(d)) if registration.is_registered()? => {
                    State::Published(checkout(&d, kind, &roots.private)?)
                }
                _ if registration.is_registered()? => {
                    anyhow::bail!("The registered destination changed")
                }
                Ok(None) => State::Missing,
                Ok(Some(d)) => State::Existing(identity(&d)?),
                Err(e) if e.get_ref().is_some_and(|v| v.is::<Failure>()) => {
                    State::Conflict("targetNotFolder")
                }
                Err(e) => return Err(e.into()),
            };
            selected.insert(
                target,
                Selected {
                    kind,
                    registration,
                    state: Mutex::new(state),
                },
            );
        }
        Ok(Self { roots, selected })
    }
    pub fn enabled(&self) -> bool {
        !self.selected.is_empty()
    }
    pub fn create(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let r: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let name = r.name.trim();
        let parent = Path::new(r.parent_path.trim());
        if let Some(code) = if name.is_empty() {
            Some("nameEmpty")
        } else if !name_ok(name) {
            Some("nameInvalid")
        } else if parent.as_os_str().is_empty() {
            Some("parentRequired")
        } else if !parent.is_absolute() {
            Some("parentNotAbsolute")
        } else {
            None
        } {
            return Ok(failure(code, name));
        }
        let scope = self.roots.scopes.get(parent).ok_or(DENIED)?;
        let s = self
            .selected
            .get(&parent.join(name))
            .filter(|s| s.kind == r.kind.unwrap_or(ProjectKind::Git))
            .ok_or(DENIED)?;
        let mut state = s.state.lock().map_err(|_| DENIED)?;
        let result = s.registration.register_with(store, None, |registered| {
            s.create_or_verify(
                || PreparedProject::new(store, s.kind).map(|prepared| (prepared, None)),
                scope,
                &self.roots.private,
                name,
                &mut state,
                registered,
            )
        });
        match result {
            Ok(p) => Ok(json!({"repo":crate::catalog::repository(&p)})),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                let detail = "The private project staging directory and destination must be on the same filesystem";
                Ok(
                    json!({"errorCode":"prepareDirectoryFailed","error":detail,"errorDetail":detail}),
                )
            }
            Err(e) => Ok(failure(
                e.get_ref()
                    .and_then(|e| e.downcast_ref::<Failure>())
                    .map_or("prepareDirectoryFailed", |e| e.0),
                name,
            )),
        }
    }
}

impl Selected {
    fn create_or_verify(
        &self,
        prepare: impl FnOnce() -> io::Result<(PreparedProject, Option<VerifiedClone>)>,
        scope: &Scope,
        private: &[Handle],
        name: &str,
        state: &mut State,
        registered: bool,
    ) -> io::Result<()> {
        let parent = root(scope)?;
        let next = child(&parent, name)?;
        if let State::Published(pin) = state {
            let current = checkout(&next.ok_or_else(denied)?, self.kind, private)?;
            return if current == *pin {
                Ok(())
            } else {
                Err(denied())
            };
        }
        if registered {
            return Err(denied());
        }
        let existing = match (&*state, next) {
            (State::Conflict(code), _) => return Err(fail(code)),
            (State::Missing, None) => None,
            (State::Missing, Some(dir)) if !empty(&dir)? => return Err(fail("targetNotEmpty")),
            (State::Existing(pin), Some(dir)) if identity(&dir)? == *pin => {
                if !empty(&dir)? {
                    return Err(fail("targetNotEmpty"));
                }
                Some(dir)
            }
            _ => return Err(denied()),
        };
        if self.kind == ProjectKind::Folder
            && let Some(dir) = &existing
        {
            let candidate = checkout(dir, self.kind, private)?;
            let current = child(&root(scope)?, name)?.ok_or_else(denied)?;
            if candidate.dir != identity(&current)? || !empty(&current)? {
                return Err(denied());
            }
            *state = State::Published(candidate);
            return Ok(());
        }
        let (prepared, verified) = prepare().map_err(|error| {
            PreparedProject::failure_code(&error)
                .map(fail)
                .unwrap_or(error)
        })?;
        // Never adopt a new Git marker while waiting for the catalog. Drop
        // the earlier witness before the Windows rename releases the marker.
        let mut pin = if let Some(expected) = verified {
            let candidate = prepared
                .directory()
                .and_then(|d| VerifiedClone::capture(&d, private))
                .map_err(|_| fail("cloneStageChanged"))?;
            if candidate != expected {
                return Err(fail("cloneStageChanged"));
            }
            candidate.pin
        } else {
            checkout(&prepared.directory()?, self.kind, private)?
        };
        let parent = root(scope)?;
        if let Some(dir) = existing {
            let current = child(&parent, name)?.ok_or_else(denied)?;
            if identity(&current)? != identity(&dir)? {
                return Err(denied());
            }
            if !empty(&current)? {
                return Err(fail("targetNotEmpty"));
            }
            pin.dir = identity(&dir)?;
            let actual = Handle::from_file(prepared.publish(&dir, name, true)?)?;
            if pin.git.as_ref() != Some(&actual) {
                return Err(fail("prepareDirectoryFailed"));
            }
        } else {
            #[cfg(windows)]
            let marker = pin.release_marker()?;
            let actual = Handle::from_file(prepared.publish(&parent, name, false)?)?;
            if pin.dir != actual {
                return Err(fail("prepareDirectoryFailed"));
            }
            #[cfg(windows)]
            if let Some(expected) = marker {
                let published = child(&root(scope)?, name)?.ok_or_else(denied)?;
                pin.repin_marker(&published, private, expected)?;
            }
        }
        // Registration persistence can fail after exclusive publication. A live retry still owns these pins.
        *state = State::Published(pin);
        let verify = || {
            let current = child(&root(scope)?, name)?.ok_or_else(denied)?;
            let now = checkout(&current, self.kind, private)?;
            Ok::<_, io::Error>(matches!(&*state, State::Published(p) if *p == now))
        };
        if !verify().unwrap_or(false) {
            return Err(fail("prepareDirectoryFailed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(dir: &Dir) -> io::Result<()> {
        dir.create_dir_all(".git/objects")?;
        dir.create_dir(".git/refs")?;
        dir.write(".git/HEAD", "ref: refs/heads/main\n")
    }

    #[test]
    fn project_rename_repins_only_the_original_marker_under_the_original_project() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let parent = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        parent.create_dir("staged")?;
        let staged = parent.open_dir_nofollow("staged")?;
        marker(&staged)?;
        let mut pin = checkout(&staged, ProjectKind::Git, &[])?;
        drop(staged);
        let expected = pin.release_marker()?.unwrap();
        assert!(pin.git.is_none());
        parent.rename("staged", &parent, "published")?;
        let published = parent.open_dir_nofollow("published")?;
        pin.repin_marker(&published, &[], expected)?;
        assert!(pin == checkout(&published, ProjectKind::Git, &[])?);

        // A valid Git layout alone is insufficient, even if only the marker moved.
        let expected = pin.release_marker()?.unwrap();
        parent.create_dir("other")?;
        let other = parent.open_dir_nofollow("other")?;
        published.rename(".git", &other, ".git")?;
        marker(&published)?;
        for dir in [&published, &other] {
            assert_eq!(
                pin.repin_marker(dir, &[], expected).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            assert!(pin.git.is_none());
        }
        Ok(())
    }
}
