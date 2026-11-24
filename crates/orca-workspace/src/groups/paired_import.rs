//! Register only candidates revalidated by the destination host with the catalog lock held.
use super::{Catalog, CreatedFrom, Group, Project, ProjectKind, Store, create, label, timestamp};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

pub enum Candidate {
    OutsideScan,
    Invalid,
    Checkout(PathBuf),
}
fn failure(path: &Path, code: &str) -> Value {
    let message = match code {
        "not_in_scan" => "Repository was not found in the nested repo scan result",
        "not_git_repository" => "Not a valid git repository",
        _ => "Repository could not be imported",
    };
    json!({"path":path,"status":"failed","errorCode":code,"error":message})
}
fn scopes(root: &Path, selected: &[(PathBuf, Candidate)]) -> BTreeSet<PathBuf> {
    let mut counts: BTreeMap<PathBuf, (usize, usize)> = BTreeMap::new();
    for (path, candidate) in selected {
        if !matches!(candidate, Candidate::Checkout(_)) {
            continue;
        }
        let Some(folder) = path.parent() else {
            continue;
        };
        for dir in folder
            .ancestors()
            .take_while(|p| p.starts_with(root) && *p != root)
        {
            let (direct, total) = counts.entry(dir.to_owned()).or_default();
            *direct += usize::from(dir == folder);
            *total += 1;
        }
    }
    counts
        .into_iter()
        .filter_map(|(p, (d, t))| (d >= 2 || (d > 0 && t > d)).then_some(p))
        .collect()
}
fn group(
    c: &mut Catalog,
    path: &Path,
    name: &str,
    parent: Option<String>,
    changed: &mut bool,
) -> io::Result<Group> {
    if let Some(g) = c.groups.values_mut().find(|g| {
        g.parent_path.as_deref() == Some(path)
            && matches!(g.created_from, CreatedFrom::FolderScan)
            && g.parent_group_id == parent
    }) {
        // Folder-backed groups are stable across repeat imports.
        if g.name != name {
            *changed = true;
            g.name = label(name)?;
            g.updated_at = timestamp();
        }
        return Ok(g.clone());
    }
    *changed = true;
    create(
        c,
        name,
        parent,
        Some(path.to_owned()),
        CreatedFrom::FolderScan,
    )
}
impl Store {
    pub fn import_scoped_candidates(
        &self,
        root: &Path,
        name: Option<&str>,
        rows: &[(PathBuf, Candidate)],
        check: impl Fn(&Path) -> io::Result<()>,
        check_root: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        let name = name.map(label).transpose()?;
        let sparse = scopes(root, rows);
        self.change_catalog_if(|catalog| {
            check_root()?;
            let mut projects = Vec::new();
            let mut admitted = Vec::new();
            let mut project_ids = BTreeMap::new();
            let mut root_group: Option<Group> = None;
            let mut group_ids = BTreeMap::new();
            let mut imported = 0;
            let mut known = 0;
            let mut changed = false;

            for (shown, candidate) in rows {
                let path = match candidate {
                    Candidate::OutsideScan => {
                        projects.push(failure(shown, "not_in_scan"));
                        continue;
                    }
                    Candidate::Invalid => {
                        projects.push(failure(shown, "not_git_repository"));
                        continue;
                    }
                    Candidate::Checkout(path) => path,
                };
                if !path.starts_with(root) || !shown.starts_with(root) || check(shown).is_err() {
                    projects.push(failure(shown, "import_failed"));
                    continue;
                }
                if let Some(id) = project_ids.get(path) {
                    known += 1;
                    projects.push(json!({"path":shown,"projectId":id,"status":"already-known"}));
                    admitted.push(shown.as_path());
                    continue;
                }
                let existing = catalog
                    .projects
                    .iter()
                    .find(|project| project.path == *path);
                let foreign_membership = name.is_some()
                    && catalog.groups.values().any(|group| {
                        group.projects.contains(path)
                            && !group
                                .parent_path
                                .as_ref()
                                .is_some_and(|parent| parent.starts_with(root))
                    });
                if existing.is_some_and(|project| project.kind != ProjectKind::Git)
                    || foreign_membership
                {
                    projects.push(failure(shown, "import_failed"));
                    continue;
                }
                let existed = existing.is_some();
                let repo = catalog.register(Project::local(path.clone(), ProjectKind::Git)?)?;

                if let Some(name) = &name {
                    let top = match &root_group {
                        Some(group) => group,
                        None => root_group.insert(group(catalog, root, name, None, &mut changed)?),
                    };
                    let mut target = top.id.clone();
                    let ancestors: Vec<_> = shown
                        .ancestors()
                        .skip(1)
                        .take_while(|dir| *dir != root)
                        .filter(|dir| sparse.contains(*dir))
                        .collect();
                    for dir in ancestors.into_iter().rev() {
                        if !group_ids.contains_key(dir) {
                            let title = dir
                                .file_name()
                                .and_then(|part| part.to_str())
                                .ok_or_else(|| super::invalid("Invalid group path"))?;
                            let row =
                                group(catalog, dir, title, Some(target.clone()), &mut changed)?;
                            group_ids.insert(dir.to_owned(), row.id);
                        }
                        target = group_ids[dir].clone();
                    }
                    for other in catalog
                        .groups
                        .values_mut()
                        .filter(|g| g.id != target && g.projects.contains(path))
                    {
                        other.projects.retain(|p| p != path);
                        changed = true;
                    }
                    let members = &mut catalog
                        .groups
                        .get_mut(&target)
                        .expect("resolved folder group")
                        .projects;
                    if !members.contains(path) {
                        members.push(path.clone());
                        changed = true;
                    }
                }
                project_ids.insert(path.clone(), repo.runtime_id());
                admitted.push(shown.as_path());
                let status = if existed {
                    known += 1;
                    "already-known"
                } else {
                    imported += 1;
                    changed = true;
                    "imported"
                };
                projects.push(json!({"path":shown,"projectId":repo.runtime_id(),"status":status}));
            }
            // Changing a directory after selection discards the pending catalog transaction.
            for path in admitted {
                check(path)?;
            }
            check_root()?;
            let mut result = json!({
                "projects":projects,"importedCount":imported,"alreadyKnownCount":known,
                "failedCount":projects.len()-(imported+known)
            });
            if let Some(group) = root_group {
                let mut public = serde_json::to_value(group)?;
                let fields = public.as_object_mut().unwrap();
                fields.remove("projects");
                fields.remove("hookSettings");
                result["group"] = public;
            }
            Ok((result, changed))
        })
    }
}
