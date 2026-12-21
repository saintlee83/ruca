use super::catalog::{Show, Sort};
use ruca_sessions::chat::Provider;
use serde::{Deserialize, Serialize};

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
    pub(super) order: Vec<ruca_sessions::Uuid>,
    pub(super) show: Show,
    pub(super) workspace_only: bool,
    #[serde(deserialize_with = "known_provider")]
    pub(super) provider: Option<Provider>,
    pub(super) permission: Permission,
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
            provider: None,
            permission: Permission::Inherit,
        }
    }
}
