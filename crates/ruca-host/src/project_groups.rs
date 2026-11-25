//! Expose only owner-selected project groups, without their private membership lists.
pub(crate) mod movement;
use crate::shares::{DENIED, Fault, INVALID, guard_wsl};
use anyhow::{Context, Result, ensure};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use ruca_workspace::{
    Store,
    groups::{CreatedFrom, Group, Update, policy},
    repo_hooks::group_directory,
};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
};
type Catalog = BTreeMap<String, Group>;

struct Grant {
    path: Option<PathBuf>,
    root: Option<(Dir, Handle)>,
    created_at: u64,
    edit: bool,
    tree: bool,
}
pub(crate) struct Groups {
    grants: BTreeMap<String, Grant>,
    projects: Vec<movement::ProjectGrant>,
}

impl Grant {
    fn matches(&self, group: &Group) -> bool {
        group.parent_path == self.path && group.created_at == self.created_at
    }
    fn hooks(&self, group: &Group) -> Result<Value, Fault> {
        let path = self
            .path
            .as_deref()
            .ok_or(("group_has_no_path", "Choose a folder-backed project group"))?;
        guard_wsl(path)?;
        let (pinned, _) = self.root.as_ref().ok_or(DENIED)?;
        self.verify_root(path).map_err(|_| DENIED)?;
        let result = policy::inspect(pinned, group.hook_settings.as_ref()).map_err(|_| {
            (
                "group_hooks_unavailable",
                "Could not inspect the group's hook file",
            )
        })?;
        self.verify_root(path).map_err(|_| DENIED)?;
        Ok(result)
    }

    fn verify_root(&self, path: &Path) -> io::Result<()> {
        let (_, id) = self.root.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        if Handle::from_file(group_directory(path)?.into_std_file())? != *id {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn child_path(&self, path: &Path) -> io::Result<PathBuf> {
        let denied = io::ErrorKind::PermissionDenied;
        let base = self.path.as_ref().ok_or(denied)?;
        let relative = path.strip_prefix(base).map_err(|_| denied)?;
        guard_wsl(base).map_err(|_| denied)?;
        self.verify_root(base).map_err(|_| denied)?;
        let mut dir = self.root.as_ref().ok_or(denied)?.0.try_clone()?;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(denied.into());
            };
            dir = dir.open_dir_nofollow(name).map_err(|_| denied)?;
        }
        let actual = group_directory(path)
            .and_then(|d| Handle::from_file(d.into_std_file()))
            .map_err(|_| denied)?;
        if actual != Handle::from_file(dir.into_std_file())? {
            return Err(denied.into());
        }
        Ok(base.join(relative))
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mutation {
    group_id: String,
    updates: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    name: String,
    parent_group_id: Option<String>,
    parent_path: Option<PathBuf>,
    connection_id: Option<String>,
    #[serde(default)]
    created_from: CreatedFrom,
}

fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::PermissionDenied => DENIED,
        _ => (
            "group_unavailable",
            "Could not access the project group catalog",
        ),
    }
}

impl Groups {
    pub fn open(
        store: &Store,
        reads: &[String],
        edits: &[String],
        trees: &[String],
        projects: &[PathBuf],
    ) -> Result<Self> {
        ensure!(
            reads.len() + edits.len() + trees.len() <= 256,
            "Choose at most 256 project groups"
        );
        let mut grants = BTreeMap::new();
        ensure!(
            projects.is_empty() || !edits.is_empty() || !trees.is_empty(),
            "Group moves require an editable project group or managed tree"
        );
        if reads.is_empty() && edits.is_empty() && trees.is_empty() {
            return Ok(Self {
                grants,
                projects: Vec::new(),
            });
        }
        let rows = store.group_catalog()?;
        for (id, edit, tree) in reads
            .iter()
            .map(|id| (id, false, false))
            .chain(edits.iter().map(|id| (id, true, false)))
            .chain(trees.iter().map(|id| (id, true, true)))
        {
            let group = rows
                .get(id)
                .context("Choose an existing project group ID")?;
            let root = if let Some(path) = group.parent_path.as_deref() {
                ensure!(
                    ruca_remote::wsl::blocked_distro_for_path(path).is_none(),
                    "Start the selected WSL distribution before sharing it"
                );
                let dir = group_directory(path)?;
                let identity = Handle::from_file(dir.try_clone()?.into_std_file())?;
                Some((dir, identity))
            } else {
                None
            };
            grants.insert(
                id.clone(),
                Grant {
                    path: group.parent_path.clone(),
                    root,
                    edit,
                    tree,
                    created_at: group.created_at,
                },
            );
        }
        Ok(Self {
            grants,
            projects: movement::open(store, projects)?,
        })
    }
    pub fn enabled(&self) -> bool {
        !self.grants.is_empty()
    }
    pub fn editable(&self) -> bool {
        self.grants.values().any(|g| g.edit)
    }
    pub fn manageable(&self) -> bool {
        self.grants.values().any(|grant| grant.tree)
    }

    fn managed(&self, catalog: &Catalog, id: &str) -> Option<&Grant> {
        let mut row = catalog.get(id)?;
        for _ in 0..catalog.len() {
            if let Some(grant) = self
                .grants
                .get(&row.id)
                .filter(|g| g.tree && g.matches(row))
            {
                return Some(grant);
            }
            row = catalog.get(row.parent_group_id.as_deref()?)?;
        }
        None
    }

    fn visible(&self, catalog: &Catalog, id: &str, edit: bool) -> bool {
        self.grants.get(id).is_some_and(|grant| {
            (!edit || grant.edit) && catalog.get(id).is_some_and(|row| grant.matches(row))
        }) || (self.manageable() && self.managed(catalog, id).is_some())
    }

    fn project(row: &Group, parent_visible: bool) -> Value {
        let mut view = json!({
            "id": row.id, "name": row.name, "createdFrom": row.created_from,
            "createdAt": row.created_at, "updatedAt": row.updated_at,
            "tabOrder": row.tab_order, "isCollapsed": row.is_collapsed, "color": row.color,
            "parentPath": row.parent_path,
            "parentGroupId": row.parent_group_id.as_ref().filter(|_| parent_visible)
        });
        if let Some(order) = row.root_project_order {
            view["rootProjectOrder"] = order.into();
        }
        if let Some(settings) = &row.hook_settings {
            view["hookSettings"] = json!(settings);
        }
        view
    }
    fn view(&self, catalog: &Catalog, group: &Group) -> Value {
        Self::project(
            group,
            group
                .parent_group_id
                .as_ref()
                .is_some_and(|id| self.visible(catalog, id, false)),
        )
    }
    fn change(&self, value: Value) -> Result<Update, Fault> {
        let Mutation {
            group_id,
            mut updates,
        } = serde_json::from_value(value).map_err(|_| INVALID)?;
        if updates.contains_key("groupId")
            || updates
                .iter()
                .any(|(k, v)| v.is_null() && !matches!(k.as_str(), "rootProjectOrder" | "color"))
        {
            return Err(INVALID);
        }
        if updates.get("color").is_some_and(Value::is_null) {
            updates.insert("color".into(), "".into());
        }
        updates.insert("groupId".into(), group_id.into());
        serde_json::from_value(Value::Object(updates)).map_err(|_| INVALID)
    }
    pub fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let unavailable = (
            "group_unavailable",
            "Could not read the project group catalog",
        );
        match method {
            "projectGroup.list" => {
                if !(params.is_null() || params.as_object().is_some_and(|p| p.is_empty())) {
                    return Err(INVALID);
                }
                let catalog = store.group_catalog().map_err(fault)?;
                let mut rows: Vec<_> = catalog
                    .values()
                    .filter(|g| self.visible(&catalog, &g.id, false))
                    .collect();
                rows.sort_by(|a, b| a.sidebar_order(b));
                Ok(
                    json!({"groups":rows.into_iter().map(|g|self.view(&catalog,g)).collect::<Vec<_>>()}),
                )
            }
            "projectGroup.moveProject" => self.move_project(store, params),
            "projectGroup.create" => {
                if !self.manageable() {
                    return Err(DENIED);
                }
                let p: Create = serde_json::from_value(params).map_err(|_| INVALID)?;
                if p.connection_id.is_some() {
                    return Err(DENIED);
                }
                let parent = p.parent_group_id.ok_or(DENIED)?;
                let row = store
                    .create_group_checked(
                        &p.name,
                        Some(parent.clone()),
                        p.created_from,
                        |catalog| {
                            let grant = self
                                .managed(catalog, &parent)
                                .ok_or(io::ErrorKind::PermissionDenied)?;
                            p.parent_path
                                .as_deref()
                                .map(|p| grant.child_path(p))
                                .transpose()
                        },
                    )
                    .map_err(fault)?;
                Ok(json!({"group":Self::project(&row,true)}))
            }
            "projectGroup.delete" => {
                if !self.manageable() {
                    return Err(DENIED);
                }
                let id = params["groupId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(INVALID)?;
                if params.as_object().is_none_or(|p| p.len() != 1) {
                    return Err(INVALID);
                }
                let deleted =
                    match store.delete_group_checked(id, |c| self.managed(c, id).is_some()) {
                        Ok(result) => result,
                        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => false,
                        Err(e) => return Err(fault(e)),
                    };
                Ok(json!({"deleted":deleted}))
            }
            "projectGroup.checkHooks" => {
                let p = params.as_object().ok_or(INVALID)?;
                if p.keys()
                    .any(|k| !matches!(k.as_str(), "groupId" | "background"))
                    || p.get("background").is_some_and(|v| !v.is_boolean())
                {
                    return Err(INVALID);
                }
                let id = params["groupId"].as_str().ok_or(INVALID)?;
                let grant = self.grants.get(id).ok_or(DENIED)?;
                let lookup = || {
                    store
                        .groups()
                        .map_err(|_| unavailable)?
                        .into_iter()
                        .find(|g| g.id == id && grant.matches(g))
                        .ok_or(DENIED)
                };
                let group = lookup()?;
                let result = grant.hooks(&group)?;
                lookup()?;
                Ok(result)
            }
            "projectGroup.update" | "projectGroup.updateMany" => {
                if !self.editable() {
                    return Err(DENIED);
                }
                let many = method == "projectGroup.updateMany";
                let changes = if many {
                    if params.as_object().is_none_or(|p| p.len() != 1) {
                        return Err(INVALID);
                    }
                    let entries = params["mutations"]
                        .as_array()
                        .filter(|v| v.len() <= 256)
                        .ok_or(INVALID)?;
                    entries
                        .iter()
                        .cloned()
                        .map(|m| self.change(m))
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    vec![self.change(params)?]
                };
                let changed = store
                    .update_groups_checked(changes, |c, id| self.visible(c, id, true))
                    .map_err(fault)?;
                let catalog = store.group_catalog().map_err(fault)?;
                let rows: Vec<_> = changed.iter().map(|g| self.view(&catalog, g)).collect();
                Ok(if many {
                    json!({"groups":rows})
                } else {
                    json!({"group":rows.first()})
                })
            }
            _ => Err(INVALID),
        }
    }
}
