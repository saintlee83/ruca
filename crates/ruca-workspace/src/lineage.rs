pub mod archive;
pub mod branch;
pub mod cleanup;
mod first_push;
pub mod force;
mod made;
mod origins;
mod records;
pub mod registration;
pub mod submodules;
pub use origins::{Creation, CreationSource, WorkspaceDetails, WorkspaceIdentity};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod recovery;
use crate::{
    Catalog, Project, ProjectKind, Store, Workspace, git, invalid, project_index, workspaces,
};
pub use records::{CallerParent, Checkout, CreateParent, ParentSource};
pub(crate) use records::{FileId, Registry};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use std::{io::Read, process::Stdio};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    pub workspace: Workspace,
    pub nested: Vec<PathBuf>,
    pub children: Vec<PathBuf>,
    pub dirty_or_ignored: bool,
    pub removable: bool,
    /// Removable once its children are gone or detached: nothing else holds it.
    pub removable_without_children: bool,
    pub locked: bool,
    pub pinned: bool,
    /// What it has of submodules, which go with it. Not looked for in one that is dirty.
    pub submodules: Vec<submodules::Submodule>,
    /// Why one of them could not be judged.
    pub submodules_unread: Option<String>,
    /// Git removes no worktree with a submodule that is, or was, checked out. Ruca then does.
    #[serde(skip)]
    git_refuses: bool,
    /// Commits that only its own log still has. They go with it, and only a caller that says so
    /// may remove it.
    pub only_logged: u64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedCheckout {
    path: PathBuf,
    head: String,
    branch: String,
    is_bare: bool,
    is_main_worktree: bool,
}
impl Removal {
    /// What of its submodules keeps it from being removed.
    fn submodules_hold(&self) -> Option<String> {
        if let Some(why) = &self.submodules_unread {
            return Some(format!("Its submodules cannot be checked: {why}."));
        }
        let lines = self.submodules.iter().flat_map(|module| {
            let made: Vec<_> = module.made().collect();
            let made =
                (!made.is_empty()).then(|| format!("Build output: {}", force::some_of(&made)));
            module.losses().into_iter().chain(made)
        });
        let lines: Vec<_> = lines.collect();
        (!lines.is_empty()).then(|| {
            format!(
                "This would be lost. {}. To let it go, force delete the workspace in the desktop app, which asks first.",
                lines.join(". ")
            )
        })
    }
}

impl Store {
    pub fn lineage(&self, project: &Project) -> io::Result<BTreeMap<PathBuf, PathBuf>> {
        let rows = self.listed_workspace_metadata(project, true)?;
        let present: BTreeSet<_> = rows.iter().map(|(w, _, _)| w.path.clone()).collect();
        Ok(rows
            .into_iter()
            .filter_map(|(w, m, _)| {
                m.parent
                    .filter(|p| present.contains(p))
                    .map(|p| (w.path, p))
            })
            .collect())
    }
    pub fn set_parent(&self, p: &Project, child: &Path, parent: Option<&Path>) -> io::Result<()> {
        // Not under the lock, which others wait for.
        let rows = workspaces(p)?;
        self.change_catalog(|c| {
            project_index(&c.projects, &p.path)?;
            if !rows.iter().any(|w| !w.is_main && w.path == child) {
                return Err(invalid("Select a linked child worktree"));
            }
            if let Some(parent) = parent {
                if !rows.iter().any(|w| w.path == parent) {
                    return Err(invalid("Parent must belong to the same project"));
                }
                Self::check_lineage_cycle(c, p, &rows, child, parent)?;
            }
            c.worktree_lineage
                .entry(p.path.clone())
                .or_default()
                .set(&p.path, child, parent)?;
            c.metadata
                .entry(p.path.clone())
                .or_default()
                .entry(child.to_owned())
                .or_default()
                .parent = parent.map(Path::to_owned);
            Ok(())
        })
    }
    fn check_lineage_cycle(
        c: &Catalog,
        p: &Project,
        rows: &[Workspace],
        child: &Path,
        parent: &Path,
    ) -> io::Result<()> {
        let registry = c.worktree_lineage.get(&p.path);
        let ids = registry
            .map(|r| r.current_ids(&p.path, rows.iter().map(|w| &w.path)))
            .unwrap_or_default();
        let metadata = c.metadata.get(&p.path);
        let mut seen = BTreeSet::from([child]);
        let mut cursor = Some(parent);
        while let Some(path) = cursor {
            if !seen.insert(path) {
                return Err(invalid("Worktree parent would create a cycle"));
            }
            let raw = metadata
                .and_then(|m| m.get(path))
                .and_then(|m| m.parent.as_deref());
            cursor = match registry {
                Some(r) => r.parent(&ids, path, raw),
                None => raw,
            };
        }
        Ok(())
    }
    fn removal(
        &self,
        c: &Catalog,
        p: &Project,
        path: &Path,
        dirty: Option<bool>,
    ) -> io::Result<Removal> {
        let p = &c.projects[project_index(&c.projects, &p.path)?];
        if p.kind != ProjectKind::Git {
            return Err(invalid("Select a Git project"));
        }
        let rows = workspaces(p)?;
        let ws = rows
            .iter()
            .find(|w| w.path == path)
            .ok_or_else(|| invalid("Unknown worktree"))?
            .clone();
        let registry = c.worktree_lineage.get(&p.path);
        let ids = registry
            .map(|r| r.current_ids(&p.path, rows.iter().map(|w| &w.path)))
            .unwrap_or_default();
        let children: Vec<_> = rows
            .iter()
            .filter(|w| {
                let raw = c
                    .metadata
                    .get(&p.path)
                    .and_then(|m| m.get(&w.path))
                    .and_then(|m| m.parent.as_deref());
                (match registry {
                    Some(r) => r.parent(&ids, &w.path, raw),
                    None => raw,
                }) == Some(path)
            })
            .map(|w| w.path.clone())
            .collect();
        let mut nested = BTreeSet::new();
        for project in &c.projects {
            if project.path != p.path && project.path.starts_with(path) {
                nested.insert(project.path.clone());
            }
            if crate::reach::there(&project.path)? {
                for row in workspaces_around(project, path)? {
                    if row.path != path && row.path.starts_with(path) {
                        nested.insert(row.path);
                    }
                }
            }
        }
        let profile = crate::canonical_path(self.profile_dir())?;
        let index = match dirty {
            Some(_) => None,
            None => clean_index(path)?,
        };
        let dirty_or_ignored = dirty.unwrap_or(index.is_none());
        let (mut submodules, mut submodules_unread, mut git_refuses) = (vec![], None, false);
        if let Some(index) = index.filter(|_| !ws.is_main) {
            // What `git worktree remove` looks for.
            git_refuses = in_git_dir(path, "modules")?
                || submodules::listed(&index).any(|name| path.join(name).join(".git").exists());
            if git_refuses || submodules::listed(&index).next().is_some() {
                match submodules::read(path, &index, &BTreeSet::new()) {
                    Ok(found) => submodules = found,
                    Err(e) => submodules_unread = Some(e.to_string()),
                }
            }
        }
        let only_logged = match &ws.head {
            Some(head) if dirty.is_none() && !ws.is_main => {
                branch::only_in_own_log(&p.path, path, Some(head))?
            }
            _ => 0,
        };
        let locked = locked(path)?;
        let pinned = c
            .metadata
            .get(&p.path)
            .and_then(|rows| rows.get(path))
            .is_some_and(|m| m.pinned);
        let removable_without_children = !ws.is_main
            && !locked
            && !pinned
            && ws.branch.is_some()
            && !dirty_or_ignored
            && submodules_unread.is_none()
            && !submodules.iter().any(submodules::Submodule::loses)
            && nested.is_empty()
            && !profile.starts_with(path);
        let removable = removable_without_children && children.is_empty();
        Ok(Removal {
            workspace: ws,
            locked,
            pinned,
            submodules,
            submodules_unread,
            git_refuses,
            only_logged,
            nested: nested.into_iter().collect(),
            children,
            dirty_or_ignored,
            removable,
            removable_without_children,
        })
    }
    pub fn preview_removal(&self, p: &Project, path: &Path) -> io::Result<Removal> {
        self.removal(&self.catalog()?, p, path, None)
    }
    /// Physical Git registrations under the selected linked checkout, deepest first.
    pub fn preview_nested_removal(
        &self,
        project: &Project,
        path: &Path,
    ) -> io::Result<Vec<NestedCheckout>> {
        let catalog = self.catalog()?;
        let p = &catalog.projects[project_index(&catalog.projects, &project.path)?];
        let path = crate::canonical_path(path)?;
        if p.kind != ProjectKind::Git
            || p.path.starts_with(&path)
            || crate::canonical_path(self.profile_dir())?.starts_with(&path)
            || dirs::home_dir()
                .and_then(|p| crate::canonical_path(&p).ok())
                .is_none_or(|home| home.starts_with(&path))
            || catalog
                .projects
                .iter()
                .any(|other| other.path.starts_with(&path))
        {
            return Err(invalid(
                "Choose a linked Git worktree outside protected directories",
            ));
        }
        let mut rows: Vec<_> = workspaces_around(p, &path)?
            .into_iter()
            .filter(|w| w.path.starts_with(&path))
            .collect();
        if !rows.iter().any(|w| w.path == path) || rows.len() > 256 {
            return Err(invalid(
                "Choose a registered worktree with at most 255 nested worktrees",
            ));
        }
        for row in &rows {
            if row.is_main
                || git::root(&row.path)?
                    .and_then(|r| git::primary_root(r).ok())
                    .as_ref()
                    != Some(&p.path)
                || locked(&row.path)?
            {
                return Err(invalid(
                    "The plan includes a locked or unavailable worktree",
                ));
            }
        }
        rows.sort_by(|a, b| {
            b.path
                .components()
                .count()
                .cmp(&a.path.components().count())
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(rows
            .into_iter()
            .map(|row| NestedCheckout {
                path: row.path,
                head: row.head.unwrap_or_default(),
                branch: row
                    .branch
                    .map(|b| format!("refs/heads/{b}"))
                    .unwrap_or_default(),
                is_bare: false,
                is_main_worktree: false,
            })
            .collect())
    }
    /// At most `logged` commits that only its own log has may go with it.
    pub fn remove_linked_worktree(
        &self,
        p: &Project,
        path: &Path,
        head: &str,
        logged: u64,
    ) -> io::Result<Removal> {
        let plan = self.change_catalog_if(|c| {
            let plan = self.removal(c, p, path, None)?;
            if let Some(why) = plan.submodules_hold() {
                return Err(invalid(format!("Removal refused. {why}")));
            }
            if !plan.removable || plan.workspace.head.as_deref() != Some(head) {
                return Err(invalid(
                    "Removal refused. Review the current plan and full HEAD with preview-removal.",
                ));
            }
            if plan.only_logged > logged {
                return Err(invalid(format!(
                    "{} To let them go, delete the workspace in the desktop app, which asks first.",
                    only_logged(path, plan.only_logged)
                )));
            }
            if plan.git_refuses {
                return Ok((plan, false));
            }
            let removed = git::checked(
                git::git(&p.path)
                    .args(["worktree", "remove", "--"])
                    .arg(path)
                    .output()?,
            );
            if let Err(e) = removed
                && !(cfg!(windows) && only_folder_left(p, path)?)
            {
                return Err(e);
            }
            Self::forget_removed(c, p, path);
            Ok((plan, true))
        })?;
        if plan.git_refuses {
            // Not `git worktree remove --force`, which looks at nothing before it deletes.
            let now = self.preview_force_removal(p, path)?;
            if now.head != head
                || now.branch != plan.workspace.branch
                || now.only_logged > logged
                || !now.children.is_empty()
                || now.loses_files()
            {
                return Err(invalid(
                    "Removal refused: it was changed meanwhile. Review the current plan with preview-removal.",
                ));
            }
            if let Some(why) = self.force_remove_worktree(p, &now, || Ok(()))? {
                return Err(io::Error::other(format!(
                    "{} is deleted, but Ruca could not record it: {why}",
                    path.display()
                )));
            }
        }
        Ok(plan)
    }
    /// A new checkout does not take over the name, notes, pin or archive mark of one that was
    /// at its path before and was removed outside Ruca.
    pub(crate) fn forget_previous(&self, p: &Project, path: &Path) -> io::Result<()> {
        self.change_catalog_if(|c| {
            // An archived checkout still comes back to its path.
            let returns = c
                .checkout_archives
                .get(&p.path)
                .is_some_and(|rows| rows.contains_key(path));
            let known = !returns
                && (c
                    .metadata
                    .get(&p.path)
                    .is_some_and(|rows| rows.contains_key(path))
                    || c.archived
                        .get(&p.path)
                        .is_some_and(|rows| rows.contains(path)));
            if known {
                Self::forget_removed(c, p, path);
            }
            Ok(((), known))
        })
    }
    fn forget_removed(c: &mut Catalog, p: &Project, path: &Path) {
        if let Some(entries) = c.checkout_archives.get_mut(&p.path) {
            entries.remove(path);
        }
        if let Some(entries) = c.metadata.get_mut(&p.path) {
            entries.remove(path);
        }
        if let Some(registry) = c.worktree_lineage.get_mut(&p.path) {
            registry.forget(path);
        }
        if let Some(entries) = c.references.get_mut(&p.path) {
            entries.remove(path);
        }
        if let Some(entries) = c.archived.get_mut(&p.path) {
            entries.remove(path);
        }
        if c.selected
            .as_ref()
            .is_some_and(|(repo, w)| repo == &p.path && w == path)
        {
            c.selected = None;
        }
    }
}

/// Whether Git removed all of the worktree but its folder. Windows keeps one that a program runs
/// in, such as a Git that just read it. It gets a moment more, and may then stay, empty.
fn only_folder_left(p: &Project, path: &Path) -> io::Result<bool> {
    if !path.read_dir().is_ok_and(|mut rows| rows.next().is_none())
        || workspaces(p)?.iter().any(|w| w.path == path)
    {
        return Ok(false);
    }
    for _ in 0..20 {
        if std::fs::remove_dir(path).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(true)
}

fn only_logged(path: &Path, commits: u64) -> String {
    format!(
        "Commits found only in the log of {}, which goes with it: {commits}. Run git log -g there \
         to see them, and git branch <name> <commit> to keep one.",
        path.display()
    )
}

/// A removal of `path` must not take along a worktree that no plan can name.
fn workspaces_around(project: &Project, path: &Path) -> io::Result<Vec<Workspace>> {
    let (rows, unnamed, _) = git::checkouts(project)?;
    if let Some(inner) = unnamed.iter().find(|inner| inner.starts_with(path)) {
        return Err(invalid(format!(
            "{} contains the worktree {}, whose path is not valid UTF-8. Move that one with \
             `git worktree move` first.",
            path.display(),
            inner.display()
        )));
    }
    Ok(rows)
}

fn locked(path: &Path) -> io::Result<bool> {
    in_git_dir(path, "locked")
}

/// Whether `name` is among Git's own files for this worktree.
fn in_git_dir(path: &Path, name: &str) -> io::Result<bool> {
    let file = git::checked(
        git::git(path)
            .args(["rev-parse", "--git-path", name])
            .output()?,
    )?;
    path.join(git::git_line(&file)?).try_exists()
}

/// What its index lists, or None when it holds files that go with it.
fn clean_index(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut child = git::git(path)
        .args([
            "status",
            "--porcelain=v1",
            "--ignored",
            "--untracked-files=normal",
            // Whether one is at another commit. Its files are looked at apart, as this would start
            // what its own configuration names.
            "--ignore-submodules=dirty",
            "-z",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let n = child
        .stdout
        .take()
        .expect("piped Git output")
        .read(&mut [0]);
    if !matches!(n, Ok(0)) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    match n? {
        0 if !status.success() => Err(io::Error::other("Could not check worktree status")),
        0 => {
            // Neither this status nor `git worktree remove` looks at what is marked
            // assume-unchanged or skip-worktree.
            let index = git::checked(
                git::git(path)
                    .args(["ls-files", "--stage", "-v", "-z"])
                    .output()?,
            )?;
            Ok(force::hidden(path, &index).is_empty().then_some(index))
        }
        _ => Ok(None),
    }
}
