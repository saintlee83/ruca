mod import_request;
use super::{Catalog, Project, ProjectKind, Store, directory, git, invalid, project_index};
pub use import_request::{ImportMode, ImportRequest, MAX_IMPORT_REQUEST};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub name: String,
    pub parent_group_id: Option<String>,
    pub parent_path: Option<PathBuf>,
    pub is_collapsed: bool,
    pub tab_order: i64,
    pub color: Option<String>,
    pub projects: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    pub group_id: String,
    pub name: Option<String>,
    pub is_collapsed: Option<bool>,
    pub tab_order: Option<i64>,
    /// Empty text clears the group color.
    pub color: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Scan {
    pub root: PathBuf,
    pub repositories: Vec<PathBuf>,
    pub truncated: bool,
}

pub(crate) fn label(s: &str) -> io::Result<String> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 128 || s.chars().any(char::is_control) {
        return Err(invalid("Expected a group label of 1 to 128 characters"));
    }
    Ok(s.to_owned())
}

fn create(
    c: &mut Catalog,
    name: &str,
    parent: Option<String>,
    path: Option<PathBuf>,
) -> io::Result<Group> {
    if parent.as_ref().is_some_and(|p| !c.groups.contains_key(p)) {
        return Err(invalid("Unknown parent group"));
    }
    let group = Group {
        id: Uuid::new_v4().to_string(),
        name: label(name)?,
        parent_group_id: parent,
        parent_path: path,
        is_collapsed: false,
        tab_order: c
            .groups
            .values()
            .map(|g| g.tab_order)
            .max()
            .unwrap_or(-1)
            .saturating_add(1),
        color: None,
        projects: Vec::new(),
    };
    c.groups.insert(group.id.clone(), group.clone());
    Ok(group)
}

impl Store {
    pub fn groups(&self) -> io::Result<Vec<Group>> {
        let mut groups: Vec<_> = self.catalog()?.groups.into_values().collect();
        groups.sort_by(|a, b| (a.tab_order, &a.name, &a.id).cmp(&(b.tab_order, &b.name, &b.id)));
        Ok(groups)
    }
    pub fn create_group(
        &self,
        name: &str,
        parent: Option<String>,
        path: Option<&Path>,
    ) -> io::Result<Group> {
        let root = path.map(directory).transpose()?;
        self.change_catalog(|c| create(c, name, parent, root))
    }
    pub fn update_groups(&self, changes: Vec<Update>) -> io::Result<Vec<Group>> {
        self.change_catalog(|c| {
            changes
                .into_iter()
                .map(|u| {
                    let g = c
                        .groups
                        .get_mut(&u.group_id)
                        .ok_or_else(|| invalid("Unknown group"))?;
                    if let Some(s) = u.name {
                        g.name = label(&s)?;
                    }
                    if let Some(v) = u.is_collapsed {
                        g.is_collapsed = v;
                    }
                    if let Some(v) = u.tab_order {
                        g.tab_order = v;
                    }
                    if let Some(s) = u.color {
                        g.color = if s.is_empty() { None } else { Some(label(&s)?) };
                    }
                    Ok(g.clone())
                })
                .collect()
        })
    }
    pub fn move_group_project(
        &self,
        path: &Path,
        id: Option<&str>,
        position: Option<usize>,
    ) -> io::Result<Project> {
        self.change_catalog(|c| {
            let p = c.projects[project_index(&c.projects, path)?].clone();
            if id.is_some_and(|id| !c.groups.contains_key(id)) {
                return Err(invalid("Unknown group"));
            }
            for g in c.groups.values_mut() {
                g.projects.retain(|path| path != &p.path);
            }
            if let Some(g) = id.and_then(|id| c.groups.get_mut(id)) {
                g.projects.insert(
                    position.unwrap_or(g.projects.len()).min(g.projects.len()),
                    p.path.clone(),
                );
            }
            Ok(p)
        })
    }
    pub fn delete_group(&self, id: &str) -> io::Result<()> {
        self.change_catalog(|c| {
            if !c.groups.contains_key(id) {
                return Err(invalid("Unknown group"));
            }
            let mut remove = BTreeSet::from([id.to_owned()]);
            loop {
                let count = remove.len();
                let children: Vec<_> = c
                    .groups
                    .values()
                    .filter(|g| {
                        g.parent_group_id
                            .as_ref()
                            .is_some_and(|p| remove.contains(p))
                    })
                    .map(|g| g.id.clone())
                    .collect();
                remove.extend(children);
                if count == remove.len() {
                    break;
                }
            }
            c.groups.retain(|id, _| !remove.contains(id));
            Ok(())
        })
    }
    pub fn import_nested(
        &self,
        root: &Path,
        paths: &[PathBuf],
        group_name: Option<&str>,
    ) -> io::Result<Vec<Project>> {
        if paths.is_empty() {
            return Err(invalid("Select at least one repository from the scan"));
        }
        self.import_scanned(scan_nested(root)?, paths, group_name)
    }
    fn import_scanned(
        &self,
        scan: Scan,
        paths: &[PathBuf],
        group_name: Option<&str>,
    ) -> io::Result<Vec<Project>> {
        let discovered: BTreeSet<_> = scan.repositories.into_iter().collect();
        let mut selected = Vec::new();
        for path in paths {
            let path = directory(&scan.root.join(path))?;
            if !discovered.contains(&path) {
                return Err(invalid(format!(
                    "Path was not found in the scan: {}",
                    path.display()
                )));
            }
            let p = Project::from_path(&path, ProjectKind::Git)?;
            if p.path != path {
                return Err(invalid(
                    "Select the primary checkout, not a linked worktree",
                ));
            }
            if !selected.contains(&p) {
                selected.push(p);
            }
        }
        self.change_catalog(|c| {
            let group = if let Some(name) = group_name {
                let name = label(name)?;
                match c
                    .groups
                    .values()
                    .find(|g| g.parent_path.as_ref() == Some(&scan.root) && g.name == name)
                {
                    Some(g) => Some(g.id.clone()),
                    None => Some(create(c, &name, None, Some(scan.root))?.id),
                }
            } else {
                None
            };
            let mut imported = Vec::new();
            for p in selected {
                let p = c.register(p)?;
                if let Some(id) = &group
                    && !c.groups.values().any(|g| g.projects.contains(&p.path))
                {
                    c.groups
                        .get_mut(id)
                        .expect("group created in this transaction")
                        .projects
                        .push(p.path.clone());
                }
                imported.push(p);
            }
            Ok(imported)
        })
    }
}

/// Look only below the owner's chosen root. Stop at a checkout and never descend through a symlink.
pub fn scan_nested(path: &Path) -> io::Result<Scan> {
    let root = directory(path)?;
    let mut scan = Scan {
        root: root.clone(),
        repositories: Vec::new(),
        truncated: false,
    };
    if root.join(".git").try_exists()? {
        return Ok(scan);
    }
    let mut walk = ignore::WalkBuilder::new(&root);
    walk.max_depth(Some(4))
        .follow_links(false)
        .parents(false)
        .require_git(false)
        .git_global(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(move |e| {
            let p = e.path();
            e.depth() == 0
                || (e.file_type().is_some_and(|t| t.is_dir())
                    && !matches!(
                        p.file_name().and_then(|n| n.to_str()),
                        Some(
                            "node_modules"
                                | "dist"
                                | "build"
                                | "target"
                                | "vendor"
                                | "__pycache__"
                                | "CVS"
                        )
                    )
                    && !p
                        .parent()
                        .is_some_and(|parent| parent != root && parent.join(".git").exists()))
        });
    for (i, entry) in walk.build().enumerate() {
        let entry = entry.map_err(io::Error::other)?;
        if i >= 20000 {
            scan.truncated = true;
            break;
        }
        let p = entry.path();
        if entry.depth() == 0
            || !fs::symlink_metadata(p.join(".git")).is_ok_and(|m| m.is_dir() || m.is_file())
        {
            continue;
        }
        if git::root(p)?.as_deref() == Some(p) {
            if scan.repositories.len() == 100 {
                scan.truncated = true;
                break;
            }
            scan.repositories.push(p.to_owned());
        }
    }
    Ok(scan)
}
