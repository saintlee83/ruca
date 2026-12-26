use super::{
    catalog::{Show, Sort},
    notifications::Notifications,
};
use crate::chat::room::Replies;
use ruca_sessions::{Uuid, chat::Provider};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Permission {
    Ask,
    AcceptEdits,
    FullAccess,
    #[default]
    #[serde(other)]
    Inherit,
}

impl Permission {
    pub(super) fn mode(self) -> Option<&'static str> {
        match self {
            Self::Inherit => None,
            Self::Ask => Some("ask"),
            Self::AcceptEdits => Some("accept-edits"),
            Self::FullAccess => Some("full-access"),
        }
    }

    pub(super) fn label(self) -> &'static str {
        crate::chat::PERMISSIONS
            .iter()
            .find(|(mode, _, _)| Some(*mode) == self.mode())
            .map_or("Agent settings", |(_, label, _)| label)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub enabled: bool,
    pub above_projects: bool,
    pub(super) skip_intro: bool,
    pub(super) sort: Sort,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) order: Vec<Uuid>,
    pub(super) show: Show,
    pub(super) workspace_only: bool,
    pub(super) hide_paused: bool,
    #[serde(deserialize_with = "known_provider")]
    pub(super) provider: Option<Provider>,
    pub(super) permission: Permission,
    /// Who answers an owner's message in each group that names nobody.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) group_replies: BTreeMap<Uuid, Replies>,
    /// Bots with a notification switched off.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) notifications: BTreeMap<Uuid, Notifications>,
}

impl Preferences {
    /// How many of the sidebar's filters leave bots out.
    pub(super) fn filters(&self) -> usize {
        [
            self.show != Show::All,
            self.workspace_only,
            self.hide_paused,
        ]
        .into_iter()
        .filter(|on| *on)
        .count()
    }
}

fn known_provider<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Option<Provider>, D::Error> {
    let value = serde_json::Value::deserialize(data)?;
    Ok(serde_json::from_value(value).ok())
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: true,
            above_projects: false,
            skip_intro: false,
            sort: Sort::default(),
            order: vec![],
            show: Show::default(),
            workspace_only: false,
            hide_paused: false,
            provider: None,
            permission: Permission::Inherit,
            group_replies: BTreeMap::new(),
            notifications: BTreeMap::new(),
        }
    }
}
