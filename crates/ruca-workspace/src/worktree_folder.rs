//! Orca's Worktree location: a folder of the project's own for its new worktrees. Those that
//! exist stay where they are when it changes, and Ruca goes on managing them there.
use crate::{Project, ProjectKind, Store, canonical_path, directory, git, invalid, project_index};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

/// Where the worktrees of `project` go in its own `folder`: directly in one inside the project,
/// and below any other in a folder with the project's name, as other projects can use it too.
/// A relative folder starts at the project.
pub fn worktree_place(project: &Path, folder: &Path) -> io::Result<PathBuf> {
    let mut place = PathBuf::new();
    for part in project.join(folder).components() {
        match part {
            Component::ParentDir => {
                place.pop();
            }
            part => place.push(part),
        }
    }
    if !place.is_absolute() {
        return Err(invalid(format!(
            "Give the whole path of the folder {}",
            folder.display()
        )));
    }
    if !place.starts_with(project) {
        place.push(
            git::folder_name(project).ok_or_else(|| {
                invalid("A filesystem-root checkout needs an explicit destination")
            })?,
        );
    }
    Ok(place)
}

/// The folder that was chosen for what [`worktree_place`] made of it.
fn chosen<'a>(project: &Path, place: &'a Path) -> &'a Path {
    match place.parent() {
        Some(parent) if !place.starts_with(project) => parent,
        _ => place,
    }
}

/// What can happen to worktrees in `place` through no fault of Ruca's, if it is a folder for
/// temporary files or, by its name, one that a cloud service keeps in step.
pub fn worktree_risk(place: &Path) -> Option<&'static str> {
    let named = |part: Component<'_>| {
        let name = part.as_os_str().to_string_lossy().to_lowercase();
        // Such as `OneDrive - Company`.
        let known = |service: &str| {
            name.strip_prefix(service)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        };
        ["mobile documents", "cloudstorage", "icloud drive"].contains(&name.as_str())
            || ["dropbox", "onedrive", "google drive", "iclouddrive"]
                .into_iter()
                .any(known)
    };
    static TEMPORARY: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
        let shared = cfg!(unix).then(|| "/tmp".into());
        let folders = [std::env::temp_dir()].into_iter().chain(shared);
        folders
            .flat_map(|folder| [canonical_path(&folder).unwrap_or_default(), folder])
            .filter(|folder| !folder.as_os_str().is_empty())
            .collect()
    });
    if place.components().any(named) {
        return Some(
            "A cloud service seems to keep this folder in step. It can change or remove files of a worktree while an agent works there.",
        );
    }
    if TEMPORARY.iter().any(|folder| place.starts_with(folder)) {
        return Some(
            "The system clears temporary folders, together with uncommitted work in them.",
        );
    }
    None
}

fn at(path: &Path) -> impl FnOnce(io::Error) -> io::Error {
    move |e| io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

impl Store {
    /// Chooses the folder and makes it if it is missing. With none, new worktrees go where those
    /// of every project do.
    pub fn set_worktree_folder(&self, path: &Path, folder: Option<&Path>) -> io::Result<()> {
        let project = self.get(path)?;
        if project.kind != ProjectKind::Git {
            return Err(invalid("Select a registered Git project"));
        }
        if let Some(folder) = folder {
            let place = worktree_place(&project.path, folder)?;
            self.checked_place(&project, &place)?;
            let folder = chosen(&project.path, &place);
            fs::create_dir_all(folder).map_err(at(folder))?;
            tempfile::tempdir_in(folder).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("Ruca cannot write to {}: {e}", folder.display()),
                )
            })?;
        }
        self.change_catalog(|c| {
            let project = &c.projects[project_index(&c.projects, &project.path)?];
            c.repo_settings
                .entry(project.path.clone())
                .or_default()
                .settings
                .worktree_folder = folder.map(Path::to_owned);
            Ok(())
        })
    }

    /// The canonical `place` and whether it is in the project's own checkout, or why no
    /// worktrees can go there.
    fn checked_place(&self, project: &Project, place: &Path) -> io::Result<(PathBuf, bool)> {
        let mut there = place;
        while !there.try_exists().map_err(at(there))? {
            there = there
                .parent()
                .ok_or_else(|| invalid("Missing worktree parent directory"))?;
        }
        let around = directory(there)?;
        let mut target = around.clone();
        target.extend(place.strip_prefix(there).map_err(io::Error::other)?);
        if target.to_str().is_none() {
            return Err(invalid("Worktree paths must be valid UTF-8"));
        }
        let refused = |why: String| {
            Err(invalid(format!(
                "New worktrees would go into {}, {why}. Choose another folder.",
                target.display()
            )))
        };
        if target.starts_with(canonical_path(self.profile_dir())?) {
            return refused("among Ruca's own data".into());
        }
        if target
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
            || git::inside_git_dir(&around)?
        {
            return refused("inside Git metadata".into());
        }
        // The folder around a bare repository can lead to it and has no files of it.
        if git::bare_around(&around)?.is_some() {
            return Ok((target, false));
        }
        let Some(checkout) = git::root(&around)? else {
            return Ok((target, false));
        };
        if checkout == target {
            return refused("which is a repository".into());
        }
        if checkout == project.path {
            return Ok((target, true));
        }
        // A home folder can be a repository too. That alone is no reason.
        if checkout.join(".git").is_file() || self.list()?.iter().any(|p| p.path == checkout) {
            return refused(format!("inside the checkout {}", checkout.display()));
        }
        Ok((target, false))
    }

    /// Where the next worktree of a project with a folder of its own goes, made if it is
    /// missing. None without such a folder.
    pub fn own_worktree_root(&self, project: &Project) -> io::Result<Option<PathBuf>> {
        let Some(folder) = self.repo_settings(&project.path)?.worktree_folder else {
            return Ok(None);
        };
        let place = worktree_place(&project.path, &folder)?;
        // It was there when it was chosen. Made again while its disk is away, it would be on
        // another disk and out of sight once the right one is back.
        let there = chosen(&project.path, &place);
        if folder.has_root()
            && !place.starts_with(&project.path)
            && !there.try_exists().map_err(at(there))?
        {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!(
                    "The folder for new worktrees of {}, {}, is not there. Connect its disk or make the folder again, or choose another one in the project's settings.",
                    project.name,
                    there.display()
                ),
            ));
        }
        let (root, _) = self.checked_place(project, &place)?;
        fs::create_dir_all(&root).map_err(at(&root))?;
        // Now that it is there: as the disk spells it, and with nothing else in its place.
        let (root, inside) = self.checked_place(project, &root)?;
        // Without this, staging everything in the project would take its worktrees along.
        if inside && root.read_dir()?.next().is_none() {
            fs::write(root.join(".gitignore"), "*\n").map_err(at(&root))?;
        }
        self.change_catalog_if(|c| {
            let project = &c.projects[project_index(&c.projects, &project.path)?];
            let settings = c.repo_settings.entry(project.path.clone()).or_default();
            Ok(((), settings.worktree_roots.insert(root.clone())))
        })?;
        Ok(Some(root))
    }

    /// The folders chosen for the project so far that Ruca put worktrees in.
    pub fn own_worktree_roots(&self, project: &Project) -> io::Result<BTreeSet<PathBuf>> {
        let settings = self.catalog()?.repo_settings.remove(&project.path);
        Ok(settings.map(|s| s.worktree_roots).unwrap_or_default())
    }

    /// Whether `path` is directly in a folder where Ruca puts worktrees of the project, or did
    /// before another was chosen.
    pub fn manages_worktree(&self, project: &Project, path: &Path) -> io::Result<bool> {
        let Some(parent) = path.parent() else {
            return Ok(false);
        };
        Ok(parent == self.retirement_root(project)?
            || self.own_worktree_roots(project)?.contains(parent))
    }
}

#[cfg(test)]
mod tests;
