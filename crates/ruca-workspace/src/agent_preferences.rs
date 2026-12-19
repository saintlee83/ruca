//! User-selected defaults and hidden entries for the terminal agent picker.
use crate::{Store, invalid};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, io};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub default_tui_agent: Option<String>,
    pub disabled_tui_agents: BTreeSet<String>,
}

impl Preferences {
    /// Content revision of the launch picker alone. An unrelated catalog
    /// edit does not invalidate a reviewed preference change.
    pub fn revision(&self) -> String {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(self).expect("Serializable agent preference strings");
        format!("{:x}", Sha256::digest(bytes))
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.default_tui_agent.is_none() && self.disabled_tui_agents.is_empty()
    }
}

impl Store {
    pub fn agent_preferences(&self) -> io::Result<Preferences> {
        Ok(self.catalog()?.agent_preferences)
    }

    pub fn update_agent_preferences(
        &self,
        default: Option<&str>,
        enable: &[String],
        disable: &[String],
        supported: impl Fn(&str) -> bool,
    ) -> io::Result<Preferences> {
        self.update_agent_preferences_if(None, default, enable, disable, supported)
    }

    pub fn update_agent_preferences_if(
        &self,
        revision: Option<&str>,
        default: Option<&str>,
        enable: &[String],
        disable: &[String],
        supported: impl Fn(&str) -> bool,
    ) -> io::Result<Preferences> {
        if enable.iter().chain(disable).any(|id| !supported(id))
            || default.is_some_and(|id| !matches!(id, "auto" | "blank") && !supported(id))
            || enable.iter().any(|id| disable.contains(id))
        {
            return Err(invalid(
                "Choose known agents and one enabled state per agent",
            ));
        }
        self.change_catalog_if(|catalog| {
            let saved = &mut catalog.agent_preferences;
            if revision.is_some_and(|v| saved.revision() != v) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Agent preferences changed",
                ));
            }
            let mut next = saved.clone();
            for id in enable {
                next.disabled_tui_agents.remove(id);
            }
            next.disabled_tui_agents.extend(disable.iter().cloned());
            if let Some(id) = default {
                if next.disabled_tui_agents.contains(id) {
                    return Err(invalid("Enable the selected default agent first"));
                }
                next.default_tui_agent = (id != "auto").then(|| id.to_owned());
            } else if next
                .default_tui_agent
                .as_ref()
                .is_some_and(|id| next.disabled_tui_agents.contains(id))
            {
                next.default_tui_agent = None;
            }
            let changed = *saved != next;
            *saved = next.clone();
            Ok((next, changed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_defaults_preserves_enabled_state_and_rejects_conflicts_atomically() -> io::Result<()>
    {
        let home = tempfile::tempdir()?;
        let store = Store::new(home.path().to_owned());
        let known = |id: &str| matches!(id, "codex" | "claude");
        assert!(store.agent_preferences()?.is_empty());
        store.update_agent_preferences(Some("codex"), &[], &[], known)?;
        let saved = store.update_agent_preferences(None, &[], &["codex".into()], known)?;
        assert!(saved.default_tui_agent.is_none());
        assert!(
            store
                .update_agent_preferences(Some("codex"), &[], &["claude".into()], known)
                .is_err()
        );
        assert_eq!(
            Store::new(home.path().to_owned()).agent_preferences()?,
            saved
        );
        assert!(
            store
                .update_agent_preferences(Some("invalid"), &[], &[], known)
                .is_err()
        );
        let prefs = store.update_agent_preferences(Some("blank"), &["codex".into()], &[], known)?;
        assert!(prefs.disabled_tui_agents.is_empty());
        assert_eq!(prefs.default_tui_agent.as_deref(), Some("blank"));
        assert!(
            store
                .update_agent_preferences(Some("auto"), &[], &[], known)?
                .is_empty()
        );
        Ok(())
    }
}
