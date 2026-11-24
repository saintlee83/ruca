//! Expose only owner-selected project groups, without their private membership lists.
use crate::shares::{DENIED, Fault, INVALID, guard_wsl};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use orca_workspace::{
    Store,
    groups::{Group, Update, policy},
    repo_hooks::group_directory,
};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

struct Grant {
    path: Option<PathBuf>,
    root: Option<(Dir, Handle)>,
    created_at: u64,
    edit: bool,
}
pub(crate) struct Groups(BTreeMap<String, Grant>);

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
        let (pinned, id) = self.root.as_ref().ok_or(DENIED)?;
        let check = || {
            let live = group_directory(path).map_err(|_| DENIED)?;
            let current = Handle::from_file(live.into_std_file()).map_err(|_| DENIED)?;
            if current == *id { Ok(()) } else { Err(DENIED) }
        };
        check()?;
        let result = policy::inspect(pinned, group.hook_settings.as_ref()).map_err(|_| {
            (
                "group_hooks_unavailable",
                "Could not inspect the group's hook file",
            )
        })?;
        check()?;
        Ok(result)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mutation {
    group_id: String,
    updates: serde_json::Map<String, Value>,
}

impl Groups {
    pub fn open(store: &Store, reads: &[String], edits: &[String]) -> Result<Self> {
        ensure!(
            reads.len() + edits.len() <= 256,
            "Choose at most 256 project groups"
        );
        let mut grants = BTreeMap::new();
        if reads.is_empty() && edits.is_empty() {
            return Ok(Self(grants));
        }
        let rows = store.groups()?;
        for (id, edit) in reads
            .iter()
            .map(|id| (id, false))
            .chain(edits.iter().map(|id| (id, true)))
        {
            let group = rows
                .iter()
                .find(|g| g.id == *id)
                .context("Choose an existing project group ID")?;
            let root = if let Some(path) = group.parent_path.as_deref() {
                ensure!(
                    orca_remote::wsl::blocked_distro_for_path(path).is_none(),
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
                    created_at: group.created_at,
                },
            );
        }
        Ok(Self(grants))
    }
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn editable(&self) -> bool {
        self.0.values().any(|g| g.edit)
    }
    fn project(&self, row: &Group) -> Value {
        let mut view = json!({
            "id": row.id, "name": row.name, "createdFrom": row.created_from,
            "createdAt": row.created_at, "updatedAt": row.updated_at,
            "tabOrder": row.tab_order, "isCollapsed": row.is_collapsed, "color": row.color,
            "parentPath": row.parent_path,
            "parentGroupId": row.parent_group_id.as_ref().filter(|id| self.0.contains_key(*id))
        });
        if let Some(order) = row.root_project_order {
            view["rootProjectOrder"] = order.into();
        }
        if let Some(settings) = &row.hook_settings {
            view["hookSettings"] = json!(settings);
        }
        view
    }
    fn change(&self, value: Value) -> Result<Update, Fault> {
        let Mutation {
            group_id,
            mut updates,
        } = serde_json::from_value(value).map_err(|_| INVALID)?;
        if !self.0.get(&group_id).is_some_and(|g| g.edit) {
            return Err(DENIED);
        }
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
                let rows = store.groups().map_err(|_| unavailable)?;
                Ok(
                    json!({"groups": rows.iter().filter(|g|self.0.get(&g.id).is_some_and(|pin|pin.matches(g))).map(|g|self.project(g)).collect::<Vec<_>>()}),
                )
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
                let grant = self.0.get(id).ok_or(DENIED)?;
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
                    .update_groups_checked(changes, |g| {
                        self.0.get(&g.id).is_some_and(|p| p.edit && p.matches(g))
                    })
                    .map_err(|e| {
                        if e.kind() == std::io::ErrorKind::InvalidInput {
                            INVALID
                        } else {
                            unavailable
                        }
                    })?;
                let rows: Vec<_> = changed.iter().map(|g| self.project(g)).collect();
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
