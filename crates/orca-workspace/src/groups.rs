mod import_request;
pub mod policy;
use super::{Catalog, Project, ProjectKind, Store, directory, git, invalid, project_index};
pub use import_request::{ImportMode, ImportRequest, MAX_IMPORT_REQUEST};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    #[serde(serialize_with = "write_order")]
    pub tab_order: f64,
    pub color: Option<String>,
    pub projects: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_settings: Option<policy::HookSettings>,
    #[serde(default)]
    pub created_from: CreatedFrom,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_project_order: Option<f64>,
}

impl Group {
    pub fn sidebar_order(&self, other: &Self) -> std::cmp::Ordering {
        self.tab_order
            .total_cmp(&other.tab_order)
            .then_with(|| (&self.name, &self.id).cmp(&(&other.name, &other.id)))
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CreatedFrom {
    #[default]
    Manual,
    FolderScan,
    Migration,
}

fn write_order<S: serde::Serializer>(order: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if order.fract() == 0.0 && order.abs() <= 9_007_199_254_740_991.0 {
        serializer.serialize_i64(*order as i64)
    } else {
        serializer.serialize_f64(*order)
    }
}

fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    pub group_id: String,
    pub name: Option<String>,
    pub is_collapsed: Option<bool>,
    pub tab_order: Option<f64>,
    /// Empty text clears the group color.
    pub color: Option<String>,
    pub hook_settings: Option<policy::HookSettings>,
    #[serde(default, deserialize_with = "order_patch")]
    pub root_project_order: Option<Option<f64>>,
}

fn order_patch<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Option<f64>>, D::Error> {
    Option::<f64>::deserialize(input).map(Some)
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
    created_from: CreatedFrom,
) -> io::Result<Group> {
    if parent.as_ref().is_some_and(|p| !c.groups.contains_key(p)) {
        return Err(invalid("Unknown parent group"));
    }
    let now = timestamp();
    let group = Group {
        id: Uuid::new_v4().to_string(),
        name: label(name)?,
        parent_group_id: parent,
        parent_path: path,
        is_collapsed: false,
        tab_order: c.groups.values().map(|g| g.tab_order).fold(-1.0, f64::max) + 1.0,
        color: None,
        projects: Vec::new(),
        hook_settings: None,
        created_from,
        created_at: now,
        updated_at: now,
        root_project_order: None,
    };
    c.groups.insert(group.id.clone(), group.clone());
    Ok(group)
}

impl Store {
    pub fn group_catalog(&self) -> io::Result<BTreeMap<String, Group>> {
        Ok(self.catalog()?.groups)
    }

    pub fn groups(&self) -> io::Result<Vec<Group>> {
        let mut groups: Vec<_> = self.group_catalog()?.into_values().collect();
        groups.sort_by(Group::sidebar_order);
        Ok(groups)
    }
    pub fn create_group(
        &self,
        name: &str,
        parent: Option<String>,
        path: Option<&Path>,
    ) -> io::Result<Group> {
        self.create_group_checked(name, parent, CreatedFrom::Manual, |_| {
            path.map(directory).transpose()
        })
    }

    pub fn create_group_checked(
        &self,
        name: &str,
        parent: Option<String>,
        origin: CreatedFrom,
        checked_path: impl FnOnce(&BTreeMap<String, Group>) -> io::Result<Option<PathBuf>>,
    ) -> io::Result<Group> {
        self.change_catalog(|c| {
            let root = checked_path(&c.groups)?;
            create(c, name, parent, root, origin)
        })
    }
    pub fn update_groups(&self, changes: Vec<Update>) -> io::Result<Vec<Group>> {
        self.update_groups_checked(changes, |_, _| true)
    }

    /// Recheck group identity inside the catalog's write lock before applying any changes.
    pub fn update_groups_checked(
        &self,
        changes: Vec<Update>,
        allowed: impl Fn(&BTreeMap<String, Group>, &str) -> bool,
    ) -> io::Result<Vec<Group>> {
        self.change_catalog(|c| {
            changes
                .into_iter()
                .map(|u| {
                    if !allowed(&c.groups, &u.group_id) {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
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
                        if !v.is_finite() {
                            return Err(invalid("Expected a finite group order"));
                        }
                        g.tab_order = v;
                    }
                    if let Some(s) = u.color {
                        g.color = if s.is_empty() { None } else { Some(label(&s)?) };
                    }
                    if let Some(settings) = u.hook_settings {
                        settings.validate()?;
                        g.hook_settings = Some(settings);
                    }
                    if let Some(order) = u.root_project_order {
                        if order.is_some_and(|v| !v.is_finite()) {
                            return Err(invalid("Expected a finite group order"));
                        }
                        g.root_project_order = order;
                    }
                    g.updated_at = timestamp().max(g.updated_at);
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
        if self.delete_group_checked(id, |_| true)? {
            Ok(())
        } else {
            Err(invalid("Unknown group"))
        }
    }

    pub fn delete_group_checked(
        &self,
        id: &str,
        allowed: impl FnOnce(&BTreeMap<String, Group>) -> bool,
    ) -> io::Result<bool> {
        self.change_catalog(|c| {
            if !allowed(&c.groups) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if !c.groups.contains_key(id) {
                return Ok(false);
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
            Ok(true)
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
                    None => {
                        Some(create(c, &name, None, Some(scan.root), CreatedFrom::FolderScan)?.id)
                    }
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
