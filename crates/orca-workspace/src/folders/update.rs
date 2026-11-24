use super::{Folder, task::LinkedTask};
use crate::{ProjectKind, Store, invalid, workspace_meta::Patch};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value};
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Fields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) created_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) linked_task: Option<Box<LinkedTask>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sort_order: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) manual_order: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) last_activity_at: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) updated_at: Option<u64>,
}
impl Fields {
    pub(crate) fn primary_reference(&self) -> Option<crate::references::Reference> {
        self.linked_task.as_ref()?.reference()
    }

    pub(crate) fn touch(&mut self) -> io::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis() as u64;
        self.updated_at = Some(now.max(self.updated_at.unwrap_or_default()));
        Ok(())
    }
    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    pub folder_workspace_id: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub require_unique_id: Option<bool>,
    pub updates: Changes,
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
fn optional_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) if !s.is_empty() => Some(s),
        _ => None,
    })
}
fn optional_number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Number>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => Some(n),
        _ => None,
    })
}

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Changes {
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    linked_task: Option<Option<Box<LinkedTask>>>,
    #[serde(
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    name: Option<String>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
    #[serde(
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    workspace_status: Option<String>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    is_archived: Option<bool>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    is_unread: Option<bool>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    is_pinned: Option<bool>,
    #[serde(
        deserialize_with = "optional_number",
        skip_serializing_if = "Option::is_none"
    )]
    sort_order: Option<Number>,
    #[serde(
        deserialize_with = "optional_number",
        skip_serializing_if = "Option::is_none"
    )]
    manual_order: Option<Number>,
    #[serde(
        deserialize_with = "optional_number",
        skip_serializing_if = "Option::is_none"
    )]
    last_activity_at: Option<Number>,
}

impl Store {
    /// Match the current registration and its write grant inside the same transaction as the patch.
    pub fn update_folder(
        &self,
        req: Update,
        permitted: impl FnOnce(&Path) -> bool,
    ) -> io::Result<Folder> {
        if req.folder_workspace_id.is_empty() {
            return Err(invalid("Missing folder workspace ID"));
        }
        let mut changes = req.updates;
        if let Some(Some(task)) = &mut changes.linked_task {
            task.normalize()?;
        }
        let changed = changes != Changes::default();
        let patch = Patch {
            name: changes.name,
            comment: changes.comment,
            status: changes.workspace_status,
            unread: changes.is_unread,
            pinned: changes.is_pinned,
            order: changes.sort_order.as_ref().and_then(Number::as_i64),
        };
        patch.validate()?;
        self.change_catalog(|c| {
            let mut matching = c.projects.iter().filter(|p| {
                p.kind == ProjectKind::Folder && Folder::id(p) == req.folder_workspace_id
            });
            let denied = || {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Folder is not uniquely registered and shared for editing",
                )
            };
            let p = matching.next().cloned().ok_or_else(denied)?;
            if matching.next().is_some() || !permitted(&p.path) {
                return Err(denied());
            }
            if let Some(archived) = changes.is_archived {
                c.set_archived(&p.path, &p.path, archived);
            }
            let archived = c.archived.get(&p.path).is_some_and(|s| s.contains(&p.path));
            let group = c.groups.values().rev().find_map(|g| {
                g.projects
                    .iter()
                    .position(|path| path == &p.path)
                    .map(|i| (g.id.clone(), i as i64))
            });
            if !changed {
                let m = c
                    .metadata
                    .get(&p.path)
                    .and_then(|rows| rows.get(&p.path))
                    .cloned()
                    .unwrap_or_default();
                return Ok(Folder::from_record(&p, &m, group, archived));
            }
            let m = c
                .metadata
                .entry(p.path.clone())
                .or_default()
                .entry(p.path.clone())
                .or_default();
            patch.apply(m);
            if let Some(selected) = changes.linked_task {
                m.folder.linked_task = selected;
            }
            if let Some(order) = changes.sort_order
                && order.as_i64().is_none()
            {
                m.order = None;
                m.folder.sort_order = Some(order);
            }
            if changes.manual_order.is_some() {
                m.folder.manual_order = changes.manual_order;
            }
            if changes.last_activity_at.is_some() {
                m.folder.last_activity_at = changes.last_activity_at;
            }
            m.folder.touch()?;
            Ok(Folder::from_record(&p, m, group, archived))
        })
    }
}
