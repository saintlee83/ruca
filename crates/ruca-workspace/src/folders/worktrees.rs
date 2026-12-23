//! Folder workspaces can collect explicitly chosen Git checkouts. The Git
//! graph, checkout permissions and filesystem layout remain independent.
use super::*;
use crate::{Catalog, Workspace, lineage::Checkout, project_index};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize)]
pub(crate) struct Attachment {
    pub(crate) checkout: Checkout,
    pub(crate) folder_id: String,
    pub(crate) at: u64,
}

#[derive(Clone)]
pub struct AttachedWorktree {
    pub project: Project,
    pub workspace: Workspace,
    pub name: String,
    pub attached_at: Option<u64>,
    checkout: Checkout,
}

#[derive(Default)]
pub struct WorktreeList {
    pub attached: Vec<AttachedWorktree>,
    pub available: Vec<AttachedWorktree>,
    pub projects: Vec<Project>,
    pub failures: Vec<(PathBuf, String)>,
    /// The attached checkouts behind these failures, each with its reason.
    pub missing: Vec<(Project, PathBuf, String)>,
}

impl AttachedWorktree {
    /// Whether both are one attachment of the same checkout, whatever its branch is now.
    pub fn same_attachment(&self, other: &Self) -> bool {
        self.workspace.path == other.workspace.path
            && self.attached_at == other.attached_at
            && self.checkout == other.checkout
    }
}

impl FolderRegistration {
    fn active<'a>(&self, c: &'a Catalog) -> io::Result<&'a Project> {
        let p = c
            .projects
            .iter()
            .find(|p| {
                p.kind == ProjectKind::Folder
                    && self.current(&c.folder_id(p), &p.path, &c.folder_removal_ids)
            })
            .ok_or_else(|| invalid("The folder registration changed. Reopen the folder."))?;
        if c.archived
            .get(&p.path)
            .is_some_and(|paths| paths.contains(&p.path))
            || crate::canonical_path(&p.path)? != p.path
            || !p.path.is_dir()
        {
            return Err(invalid("Choose an active local folder workspace."));
        }
        Ok(p)
    }
}

fn eligible(catalog: &Catalog, owner: &Project, project: &Project) -> bool {
    project.kind == ProjectKind::Git
        && (project.path.starts_with(&owner.path)
            || catalog.groups.values().any(|group| {
                group.projects.contains(&owner.path) && group.projects.contains(&project.path)
            }))
}

impl Store {
    /// Whether this folder has saved attachments to inspect even after it
    /// leaves a group. This is only a catalog hint for showing the panel.
    /// Listing and acting on a checkout still require its live identity.
    pub fn folder_has_attachments(&self, folder: &FolderRegistration) -> io::Result<bool> {
        let c = self.catalog()?;
        folder.active(&c)?;
        Ok(c.projects.iter().any(|project| {
            project.kind == ProjectKind::Git
                && c.worktree_lineage
                    .get(&project.path)
                    .is_some_and(|registry| {
                        registry.folders.iter().any(|(path, link)| {
                            link.folder_id == folder.folder_workspace_id
                                && !c
                                    .archived
                                    .get(&project.path)
                                    .is_some_and(|set| set.contains(path))
                        })
                    })
        }))
    }

    /// Resolve only a previously attached checkout. A paired read of one
    /// member must not have to inspect other repositories in the group.
    pub fn attached_worktree(
        &self,
        folder: &FolderRegistration,
        path: &Path,
    ) -> io::Result<AttachedWorktree> {
        let c = self.catalog()?;
        let owner = folder.active(&c)?;
        let unavailable = || invalid("Choose an active Git member attached to this folder.");
        if c.projects.iter().any(|p| {
            p.kind == ProjectKind::Folder
                && p.path != owner.path
                && c.folder_id(p) == folder.folder_workspace_id
        }) {
            return Err(unavailable());
        }
        let mut matches = c
            .projects
            .iter()
            .filter(|p| p.kind == ProjectKind::Git)
            .filter_map(|project| {
                let link = c.worktree_lineage.get(&project.path)?.folders.get(path)?;
                (link.folder_id == folder.folder_workspace_id).then_some((project, link))
            });
        let (project, link) = matches.next().ok_or_else(unavailable)?;
        if matches.next().is_some() || Checkout::read(&project.path, path)? != link.checkout {
            return Err(unavailable());
        }
        let workspace = Self::partition_catalog_workspaces(&c, project)?
            .0
            .into_iter()
            .find(|w| w.path == path)
            .ok_or_else(unavailable)?;
        let name = c
            .metadata
            .get(&project.path)
            .and_then(|m| m.get(path))
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| project.name.clone());
        Ok(AttachedWorktree {
            project: project.clone(),
            workspace,
            name,
            checkout: link.checkout.clone(),
            attached_at: Some(link.at),
        })
    }

    /// The creation dialog needs only the group relationship when the user
    /// switches repositories. Avoid scanning worktrees or running Git here.
    pub fn can_attach_project(
        &self,
        folder: &FolderRegistration,
        project: &Project,
    ) -> io::Result<bool> {
        let catalog = self.catalog()?;
        let owner = folder.active(&catalog)?;
        let current = &catalog.projects[project_index(&catalog.projects, &project.path)?];
        Ok(current.path == project.path && eligible(&catalog, owner, current))
    }

    /// A single catalog snapshot, with each broken project isolated. In
    /// particular, selecting a folder never implicitly attaches its siblings.
    pub fn folder_worktrees(&self, folder: &FolderRegistration) -> io::Result<WorktreeList> {
        let c = self.catalog()?;
        let owner = folder.active(&c)?;
        let mut list = WorktreeList::default();
        for project in c.projects.iter().filter(|p| p.kind == ProjectKind::Git) {
            let registry = c.worktree_lineage.get(&project.path);
            let eligible = eligible(&c, owner, project);
            // Existing attachments remain detachable after moving a project.
            if !eligible
                && !registry.is_some_and(|r| {
                    r.folders
                        .values()
                        .any(|a| a.folder_id == folder.folder_workspace_id)
                })
            {
                continue;
            }
            if eligible {
                list.projects.push(project.clone());
            }
            let rows = match Self::partition_catalog_workspaces(&c, project) {
                Ok((rows, _)) => rows,
                Err(error) => {
                    let hidden = c.archived.get(&project.path);
                    let links = registry.iter().flat_map(|r| &r.folders);
                    list.missing.extend(
                        links
                            .filter(|(path, link)| {
                                link.folder_id == folder.folder_workspace_id
                                    && !hidden.is_some_and(|set| set.contains(*path))
                            })
                            .map(|(path, _)| (project.clone(), path.clone(), error.to_string())),
                    );
                    list.failures
                        .push((project.path.clone(), error.to_string()));
                    continue;
                }
            };
            let names = c.metadata.get(&project.path);
            for workspace in rows {
                let checkout = match Checkout::read(&project.path, &workspace.path) {
                    Ok(checkout) => checkout,
                    Err(error) => {
                        if registry
                            .and_then(|r| r.folders.get(&workspace.path))
                            .is_some_and(|link| link.folder_id == folder.folder_workspace_id)
                        {
                            list.missing.push((
                                project.clone(),
                                workspace.path.clone(),
                                error.to_string(),
                            ));
                        }
                        list.failures.push((workspace.path, error.to_string()));
                        continue;
                    }
                };
                let linked = registry
                    .and_then(|r| r.folders.get(&workspace.path))
                    .filter(|a| a.checkout == checkout);
                if linked.is_some_and(|a| a.folder_id != folder.folder_workspace_id)
                    || (!eligible && linked.is_none())
                {
                    continue;
                }
                let name = names
                    .and_then(|m| m.get(&workspace.path))
                    .and_then(|m| m.name.clone())
                    .or_else(|| workspace.branch.clone())
                    .unwrap_or_else(|| "Detached HEAD".into());
                let card = AttachedWorktree {
                    project: project.clone(),
                    workspace,
                    name,
                    checkout,
                    attached_at: linked.map(|a| a.at),
                };
                if linked.is_some() {
                    list.attached.push(card);
                } else {
                    list.available.push(card);
                }
            }
        }
        list.attached.sort_by(|a, b| {
            (a.attached_at, &a.workspace.path).cmp(&(b.attached_at, &b.workspace.path))
        });
        Ok(list)
    }

    /// Attach a newly created worktree at the identity captured after checkout.
    pub fn attach_created_worktree(
        &self,
        folder: &FolderRegistration,
        project: &Project,
        workspace: &Workspace,
        pin: &Checkout,
    ) -> io::Result<()> {
        self.set_folder_attachment(
            folder,
            &AttachedWorktree {
                project: project.clone(),
                workspace: workspace.clone(),
                checkout: pin.clone(),
                name: String::new(),
                attached_at: None,
            },
            true,
        )
    }

    pub fn set_folder_attachment(
        &self,
        folder: &FolderRegistration,
        item: &AttachedWorktree,
        attach: bool,
    ) -> io::Result<()> {
        self.change_catalog(|c| {
            let owner = folder.active(c)?;
            let project = &c.projects[project_index(&c.projects, &item.project.path)?];
            if project.path != item.project.path
                || project.kind != ProjectKind::Git
                || (attach && !eligible(c, owner, project))
            {
                return Err(invalid("Choose a repository in the same group or folder."));
            }
            let path = &item.workspace.path;
            if !Self::partition_catalog_workspaces(c, project)?
                .0
                .contains(&item.workspace)
                || Checkout::read(&project.path, path)? != item.checkout
            {
                return Err(invalid(
                    "The checkout changed. Refresh the attached worktrees.",
                ));
            }
            let folders = &mut c
                .worktree_lineage
                .entry(project.path.clone())
                .or_default()
                .folders;
            let current = folders.get(path).filter(|a| a.checkout == item.checkout);
            if current.is_some_and(|a| a.folder_id != folder.folder_workspace_id)
                || current.map(|a| a.at) != item.attached_at
            {
                return Err(invalid(
                    "The attachment changed. Refresh the attached worktrees.",
                ));
            }
            if attach {
                if current.is_none() {
                    let at = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(io::Error::other)?
                        .as_millis()
                        .try_into()
                        .map_err(io::Error::other)?;
                    folders.insert(
                        path.clone(),
                        Attachment {
                            checkout: item.checkout.clone(),
                            folder_id: folder.folder_workspace_id.clone(),
                            at,
                        },
                    );
                }
            } else if current.is_some() {
                folders.remove(path);
            }
            Ok(())
        })
    }

    /// Revalidate a cached selection before opening it from a folder.
    pub fn verify_attachment(
        &self,
        folder: &FolderRegistration,
        item: &AttachedWorktree,
    ) -> io::Result<()> {
        let c = self.catalog()?;
        folder.active(&c)?;
        let path = &item.workspace.path;
        let project = &c.projects[project_index(&c.projects, &item.project.path)?];
        let record = c
            .worktree_lineage
            .get(&project.path)
            .and_then(|r| r.folders.get(path));
        if project.kind != ProjectKind::Git
            || project.path != item.project.path
            || !record.is_some_and(|a| {
                a.folder_id == folder.folder_workspace_id
                    && Some(a.at) == item.attached_at
                    && a.checkout == item.checkout
            })
            || Checkout::read(&project.path, path)? != item.checkout
            || !Self::partition_catalog_workspaces(&c, project)?
                .0
                .iter()
                .any(|w| w.path == *path)
        {
            return Err(invalid(
                "The attached worktree changed. Refresh the workspace.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn git(path: &Path, args: &[&str]) -> io::Result<()> {
        let out = Command::new("git")
            .current_dir(path)
            .args(["-c", "user.name=test", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }

    fn repo(root: &Path, name: &str) -> io::Result<PathBuf> {
        let dir = root.join(name);
        fs::create_dir(&dir)?;
        git(&dir, &["init", "-q", "-b", "main"])?;
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "initial"])?;
        Ok(dir)
    }

    #[test]
    fn folder_bindings_are_explicit_and_survive_restarts_but_not_checkout_replacement()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = crate::canonical_path(tmp.path())?;
        let folder = root.join("collection");
        fs::create_dir(&folder)?;
        let store = Store::new(root.join("state"));
        let group = store.create_group("Group", None, Some(&folder))?;
        let row =
            store.create_folder(Create::local(group.id.clone(), None, Some("Task".into())))?;
        assert_eq!(row.name, "Task");
        let reg = store.folder_registration(&folder)?;
        let repo_path = repo(&folder, "repo")?;
        let project = store.add(&repo_path)?;
        let checkout = store.create_worktree(&project, "topic", Some(&root.join("topic")))?;
        let outside = store.add(&repo(&root, "outside")?)?;
        let list = store.folder_worktrees(&reg)?;
        assert!(list.attached.is_empty());
        assert_eq!(list.available.len(), 2);
        assert_eq!(list.projects, std::slice::from_ref(&project));
        let linked = list
            .available
            .iter()
            .find(|w| w.workspace == checkout)
            .unwrap();
        store.set_folder_attachment(&reg, linked, true)?;
        assert!(store.set_folder_attachment(&reg, linked, true).is_err());
        let store = Store::new(root.join("state"));
        let list = store.folder_worktrees(&reg)?;
        assert_eq!(list.attached.len(), 1);
        let attached = &list.attached[0];
        assert_eq!(attached.workspace, checkout);
        assert_eq!(
            store.attached_worktree(&reg, &checkout.path)?.workspace,
            checkout
        );
        assert!(store.attached_worktree(&reg, &project.path).is_err());
        assert!(store.verify_attachment(&reg, attached).is_ok());
        let second = store.create_worktree(&outside, "second", None)?;
        let pin = Checkout::read(&outside.path, &second.path)?;
        assert!(
            store
                .attach_created_worktree(&reg, &outside, &second, &pin)
                .is_err()
        );
        store.move_group_project(&outside.path, Some(&group.id), None)?;
        store.attach_created_worktree(&reg, &outside, &second, &pin)?;
        assert_eq!(store.folder_worktrees(&reg)?.attached.len(), 2);
        store.set_archived(&project, &checkout.path, true)?;
        assert!(store.attached_worktree(&reg, &checkout.path).is_err());
        assert!(store.verify_attachment(&reg, attached).is_err());
        assert_eq!(store.folder_worktrees(&reg)?.attached.len(), 1);
        // A repository that cannot be read keeps its attachment on the list.
        let (at, away) = (outside.path.join(".git"), outside.path.join("away"));
        fs::rename(&at, &away)?;
        let broken = store.folder_worktrees(&reg)?;
        assert!(broken.attached.is_empty());
        assert_eq!(broken.missing.len(), 1);
        assert_eq!(
            (&broken.missing[0].0, &broken.missing[0].1),
            (&outside, &second.path)
        );
        fs::rename(&away, &at)?;
        store.set_archived(&project, &checkout.path, false)?;
        git(
            &repo_path,
            &["worktree", "remove", checkout.path.to_str().unwrap()],
        )?;
        git(
            &repo_path,
            &[
                "worktree",
                "add",
                "-q",
                checkout.path.to_str().unwrap(),
                "topic",
            ],
        )?;
        assert!(store.verify_attachment(&reg, attached).is_err());
        assert!(store.set_folder_attachment(&reg, attached, false).is_err());
        assert!(store.attached_worktree(&reg, &checkout.path).is_err());
        assert_eq!(store.folder_worktrees(&reg)?.attached.len(), 1);
        Ok(())
    }

    #[test]
    fn detaching_or_unregistering_a_folder_never_removes_files_or_leaks_links_to_a_new_folder()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = crate::canonical_path(tmp.path())?;
        let store = Store::new(root.join("state"));
        let base = root.join("group");
        fs::create_dir(&base)?;
        let group = store.create_group("Group", None, Some(&base))?;
        let repo = store.add(&repo(&base, "repo")?)?;
        let folder = store.create_folder(Create::local(group.id.clone(), None, None))?;
        let reg = store.folder_registration(&folder.folder_path)?;
        let before = store.folder_worktrees(&reg)?.available.remove(0);
        store.set_folder_attachment(&reg, &before, true)?;
        let row = store.folder_worktrees(&reg)?.attached.remove(0);
        fs::write(repo.path.join("untracked"), "unchanged")?;
        store.set_folder_attachment(&reg, &row, false)?;
        assert!(store.folder_worktrees(&reg)?.attached.is_empty());
        store.set_folder_attachment(&reg, &before, true)?;
        store.remove(&base)?;
        store.create_folder(Create::local(group.id, None, None))?;
        assert!(store.folder_worktrees(&reg).is_err());
        assert!(
            store
                .folder_worktrees(&store.folder_registration(&base)?)?
                .attached
                .is_empty()
        );
        assert_eq!(
            fs::read_to_string(repo.path.join("untracked"))?,
            "unchanged"
        );
        assert_eq!(store.workspaces(&repo, false)?.len(), 1);
        Ok(())
    }
}
