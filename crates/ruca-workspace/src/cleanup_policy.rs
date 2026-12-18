//! Owner-chosen cleanup rules. Evaluation only describes a potential action.
use crate::{Store, invalid, project_index};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, path::Path};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    pub enabled: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Timed {
    pub enabled: bool,
    pub after_days: u16,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Delete,
    Archive,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Inactive {
    pub enabled: bool,
    pub after_days: u16,
    pub action: Action,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum KeepWhen {
    Uncommitted,
    AnyLocalFiles,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Rules {
    pub merged: Toggle,
    pub unchanged: Timed,
    pub inactive: Inactive,
    pub automation_runs: Toggle,
    pub orchestration_workers: Toggle,
    pub keep_when: KeepWhen,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            merged: Toggle { enabled: false },
            unchanged: Timed {
                enabled: false,
                after_days: 1,
            },
            inactive: Inactive {
                enabled: false,
                after_days: 30,
                action: Action::Archive,
            },
            automation_runs: Toggle { enabled: false },
            orchestration_workers: Toggle { enabled: false },
            keep_when: KeepWhen::AnyLocalFiles,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub enum Override {
    Off,
    Custom { rules: Rules },
}
impl Rules {
    pub fn validate(&self) -> io::Result<()> {
        if !(1..=3650).contains(&self.unchanged.after_days)
            || !(1..=3650).contains(&self.inactive.after_days)
        {
            return Err(invalid(
                "Cleanup rule thresholds must be between 1 and 3650 days",
            ));
        }
        Ok(())
    }
    pub fn evaluate(
        &self,
        off: bool,
        reasons: &[&str],
        blockers: &[&str],
        elapsed: u64,
        clean: Option<bool>,
    ) -> Value {
        let keep = |cause: &str| json!({"action":"keep","cause":cause});
        if blockers
            .iter()
            .any(|b| matches!(*b, "main-worktree" | "folder-repo"))
        {
            return keep("not-removable");
        }
        if off {
            return keep("project-off");
        }
        if ![
            self.merged.enabled,
            self.unchanged.enabled,
            self.inactive.enabled,
            self.automation_runs.enabled,
            self.orchestration_workers.enabled,
        ]
        .contains(&true)
        {
            return keep("rules-off");
        }
        if blockers.contains(&"pinned") {
            return keep("pinned");
        }
        let days = elapsed / 86_400_000;
        let mut waiting = None;
        let mut matched = None;
        for (enabled, reason, after) in [
            (self.merged.enabled, "merged", 0),
            (self.automation_runs.enabled, "automation-run", 0),
            (
                self.orchestration_workers.enabled,
                "orchestration-worker",
                0,
            ),
            (
                self.unchanged.enabled,
                "unchanged",
                self.unchanged.after_days,
            ),
            (self.inactive.enabled, "inactive", self.inactive.after_days),
        ] {
            if !enabled || reason != "inactive" && !reasons.contains(&reason) {
                continue;
            }
            if days >= u64::from(after) {
                matched = Some(reason);
                break;
            }
            waiting = Some(waiting.map_or(after, |n: u16| n.min(after)));
        }
        let Some(reason) = matched else {
            return waiting.map_or_else(||keep("no-rule-matched"),|after|json!({"action":"keep","cause":"waiting","waiting":{"elapsedDays":days,"afterDays":after}}));
        };
        let protected = |cause: &str| json!({"action":"keep","cause":cause,"reason":reason});
        if elapsed < 3_600_000 {
            return protected("recently-active");
        }
        for (blocker, cause) in [
            ("active-workspace", "active-workspace"),
            ("live-agent", "agent-running"),
            ("running-terminal", "terminal-running"),
            ("terminal-liveness-unknown", "terminal-unknown"),
            ("dirty-editor-buffer", "unsaved-editor-changes"),
            ("dirty-files", "uncommitted-changes"),
            ("unpushed-commits", "unpushed-commits"),
            ("ignored-files", "ignored-files"),
            ("unknown-base", "git-unknown"),
            ("git-status-error", "git-unknown"),
        ] {
            if blockers.contains(&blocker)
                && (blocker != "ignored-files" || self.keep_when == KeepWhen::AnyLocalFiles)
            {
                return protected(cause);
            }
        }
        match clean {
            None => protected("git-unknown"),
            Some(false) => protected("uncommitted-changes"),
            Some(true) if reason == "inactive" && self.inactive.action == Action::Archive => {
                protected("archive-unavailable")
            }
            Some(true) => json!({"action":"delete","reason":reason}),
        }
    }
}
impl Store {
    pub fn cleanup_policy(&self, project: Option<&Path>) -> io::Result<(Rules, Option<Override>)> {
        let c = self.catalog()?;
        let local = if let Some(p) = project {
            let row = &c.projects[project_index(&c.projects, p)?];
            c.repo_settings
                .get(&row.path)
                .and_then(|r| r.cleanup.clone())
        } else {
            None
        };
        Ok((c.cleanup_rules.unwrap_or_default(), local))
    }
    pub fn set_cleanup_policy(
        &self,
        project: Option<&Path>,
        value: Option<Override>,
    ) -> io::Result<()> {
        if let Some(Override::Custom { rules }) = &value {
            rules.validate()?;
        }
        self.change_catalog(|c| {
            if let Some(p) = project {
                let row = &c.projects[project_index(&c.projects, p)?];
                c.repo_settings.entry(row.path.clone()).or_default().cleanup = value;
            } else {
                c.cleanup_rules = match value {
                    Some(Override::Custom { rules }) => Some(rules),
                    _ => None,
                };
            }
            Ok(())
        })
    }
}

impl Store {
    /// Change visibility only. The runner checks activity, Git evidence and
    /// live editor reports. Verify the catalog snapshot and all rows again
    /// under the catalog writer lock, then publish the whole selection once.
    pub fn archive_inactive_workspaces(
        &self,
        rows: &[(&crate::Project, &crate::Workspace)],
        same_snapshot: impl FnOnce(std::fs::File) -> io::Result<bool>,
    ) -> io::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.change_catalog(|catalog| {
            let changed = || invalid("Review the cleanup candidates again");
            if !same_snapshot(self.catalog_snapshot()?)? {
                return Err(changed());
            }
            for &(p, w) in rows {
                let current = &catalog.projects[project_index(&catalog.projects, &p.path)?];
                let local = catalog
                    .repo_settings
                    .get(&p.path)
                    .and_then(|s| s.cleanup.as_ref());
                let rules = match local {
                    Some(Override::Off) => return Err(changed()),
                    Some(Override::Custom { rules }) => rules,
                    None => catalog.cleanup_rules.as_ref().ok_or_else(changed)?,
                };
                if current != p
                    || p.kind != crate::ProjectKind::Git
                    || w.is_main
                    || !rules.inactive.enabled
                    || rules.inactive.action != Action::Archive
                    || catalog
                        .selected
                        .as_ref()
                        .is_some_and(|(project, path)| project == &p.path && path == &w.path)
                    || catalog
                        .metadata
                        .get(&p.path)
                        .and_then(|m| m.get(&w.path))
                        .is_some_and(|m| m.pinned)
                    || !Self::partition_catalog_workspaces(catalog, p)?
                        .0
                        .contains(w)
                {
                    return Err(changed());
                }
            }
            for &(p, w) in rows {
                catalog.set_archived(&p.path, &w.path, true);
            }
            Ok(())
        })
    }
}
