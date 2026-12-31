//! Durable eligibility for a branch name picked by Ruca's automatic creator.
//! Retired names are a collision registry and cannot prove who chose a name.
mod made_up;
#[cfg(test)]
mod tests;
use crate::{
    Catalog, Project, ProjectKind, Store, Workspace, invalid, lineage::Checkout, retired_names,
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub use made_up::Named;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Pending,
    Failed,
    Dismissed,
    Renamed,
    // Stored before publishing Git metadata. An interrupted publication is
    // deliberately never reissued automatically, even after a host restart.
    Publishing,
}

impl State {
    pub fn eligible(self) -> bool {
        matches!(self, Self::Pending | Self::Failed)
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Record {
    identity: Uuid,
    original: String,
    state: State,
    /// Why no agent named it, as the desktop tells the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<String>,
}

impl Record {
    /// Why a workspace that is on `branch` still waits for a name.
    pub(crate) fn failure(&self, branch: Option<&str>) -> Option<&str> {
        let waits = self.state == State::Failed && branch == Some(&self.original);
        self.failure.as_deref().filter(|_| waits)
    }
}

pub struct Target {
    project: Project,
    path: PathBuf,
    checkout: Checkout,
    /// The sharing grant a paired client acts under. The desktop needs none.
    registration: Option<String>,
    identity: Uuid,
    branch: String,
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Choose the original automatically named linked checkout",
    )
}

/// Called only when finalizing a newly reserved name. A creator that cannot
/// verify the checkout can still finish its work, without granting a rename.
pub(crate) fn remember(
    catalog: &mut Catalog,
    project: &Project,
    workspace: &Workspace,
    pin: &Checkout,
) {
    let Some(branch) = workspace.branch.as_ref() else {
        return;
    };
    let reserved = retired_names::generated_name(branch)
        && workspace.path.file_name().and_then(|s| s.to_str()) == Some(branch);
    if project.kind != ProjectKind::Git
        || workspace.is_main
        || !(reserved || made_up::prefix(branch).is_some())
        || !catalog
            .projects
            .iter()
            .any(|p| p.path == project.path && p.kind == project.kind)
        || !Store::partition_catalog_workspaces(catalog, project)
            .is_ok_and(|(rows, _)| rows.iter().any(|w| w == workspace))
        || Checkout::read(&project.path, &workspace.path).as_ref().ok() != Some(pin)
    {
        return;
    }
    let record = Record {
        identity: Uuid::new_v4(),
        original: branch.clone(),
        state: State::Pending,
        failure: None,
    };
    catalog
        .worktree_lineage
        .entry(project.path.clone())
        .or_default()
        .remember_automatic(&workspace.path, pin, record);
}

impl Target {
    pub fn capture(
        store: &Store,
        project: &Project,
        path: &Path,
        registration: &str,
    ) -> io::Result<Self> {
        if project.kind != ProjectKind::Git
            || path == project.path
            || !store.manages_worktree(project, path)?
            || !store.repo_settings_grant_active(project, registration)?
            || !store
                .workspaces(project, false)?
                .iter()
                .any(|w| !w.is_main && w.path == path)
        {
            return Err(unavailable());
        }
        let checkout = Checkout::read(&project.path, path)?;
        let mut catalog = store.catalog()?;
        let record = catalog
            .worktree_lineage
            .get_mut(&project.path)
            .and_then(|registry| registry.automatic(path, &checkout))
            .ok_or_else(unavailable)?;
        if !retired_names::generated_name(&record.original)
            || path.file_name().and_then(|s| s.to_str()) != Some(record.original.as_str())
        {
            return Err(unavailable());
        }
        let target = Self {
            project: project.clone(),
            path: path.to_owned(),
            checkout,
            registration: Some(registration.to_owned()),
            identity: record.identity,
            branch: record.original.clone(),
        };
        target.record(&mut catalog)?;
        Ok(target)
    }

    pub fn original(&self) -> &str {
        &self.branch
    }

    fn record<'a>(&self, catalog: &'a mut Catalog) -> io::Result<&'a mut Record> {
        let project = &self.project.path;
        if !catalog
            .projects
            .iter()
            .any(|p| p.path == *project && p.kind == ProjectKind::Git)
            || self.registration.is_some()
                && catalog
                    .repo_settings
                    .get(project)
                    .and_then(|s| s.sharing_registration.as_ref())
                    != self.registration.as_ref()
            || catalog
                .archived
                .get(project)
                .is_some_and(|paths| paths.contains(project) || paths.contains(&self.path))
            || Checkout::read(project, &self.path).as_ref().ok() != Some(&self.checkout)
        {
            return Err(unavailable());
        }
        catalog
            .worktree_lineage
            .get_mut(project)
            .and_then(|r| r.automatic(&self.path, &self.checkout))
            .filter(|r| r.identity == self.identity && r.original == self.branch)
            .ok_or_else(unavailable)
    }

    fn chosen(&self, catalog: &Catalog) -> bool {
        catalog
            .metadata
            .get(&self.project.path)
            .and_then(|m| m.get(&self.path))
            .is_some_and(|m| m.name.is_some())
    }

    fn current(&self, catalog: &mut Catalog) -> io::Result<State> {
        let state = self.record(catalog)?.state;
        if state.eligible() && self.chosen(catalog) {
            Ok(State::Dismissed)
        } else {
            Ok(state)
        }
    }

    pub fn state(&self, store: &Store) -> io::Result<State> {
        self.current(&mut store.catalog()?)
    }

    /// The catalog lock orders Dismiss with the final admission. The owner
    /// keeping a name while a model is answering always wins before publication.
    pub fn dismiss(&self, store: &Store) -> io::Result<bool> {
        store.change_catalog_if(|catalog| {
            let record = self.record(catalog)?;
            if record.state == State::Renamed {
                return Ok((false, false));
            }
            let changed = record.state != State::Dismissed;
            record.state = State::Dismissed;
            Ok((true, changed))
        })
    }

    pub fn failed(&self, store: &Store) -> io::Result<bool> {
        self.fail(store, None)
    }

    /// The same, and keeps `why` for the user to see until it has a name.
    pub fn failed_because(&self, store: &Store, why: String) -> io::Result<bool> {
        self.fail(store, Some(why))
    }

    fn fail(&self, store: &Store, why: Option<String>) -> io::Result<bool> {
        store.change_catalog_if(|catalog| {
            let current = self.current(catalog)?;
            if !current.eligible() {
                return Ok((false, false));
            }
            let record = self.record(catalog)?;
            let news = why.is_some() && record.failure != why;
            if news {
                record.failure = why;
            }
            record.state = State::Failed;
            Ok((true, news || current != State::Failed))
        })
    }

    /// Enter a durable publication barrier, then hold the catalog stable for
    /// the short, locked ref update only. The callback never runs during model
    /// generation. A failure before touching Git can be retried. An ambiguous
    /// publication keeps the barrier and requires local inspection.
    pub fn publish(
        &self,
        store: &Store,
        name: &str,
        commit: impl FnOnce() -> Publication,
    ) -> io::Result<Option<Publication>> {
        if !valid_slug(name) || name == self.branch {
            return Err(invalid("Choose a distinct generated branch name"));
        }
        let admitted = store.change_catalog_if(|catalog| {
            if !self.current(catalog)?.eligible() {
                return Ok((false, false));
            }
            self.record(catalog)?.state = State::Publishing;
            Ok((true, true))
        })?;
        if !admitted {
            return Ok(None);
        }
        store.change_catalog_if(|catalog| {
            if self.record(catalog)?.state != State::Publishing {
                return Ok((None, false));
            }
            if self.chosen(catalog) {
                self.record(catalog)?.state = State::Dismissed;
                return Ok((None, true));
            }
            let checked_out = |branch: &str| {
                crate::workspaces(&self.project)?
                    .into_iter()
                    .find(|w| {
                        !w.is_main && w.path == self.path && w.branch.as_deref() == Some(branch)
                    })
                    .and_then(|w| w.head)
                    .ok_or_else(unavailable)
            };
            let Ok(original) = checked_out(&self.branch) else {
                self.record(catalog)?.state = State::Failed;
                return Ok((Some(Publication::Unchanged), true));
            };
            let result = commit();
            if result == Publication::Renamed
                && !checked_out(name).is_ok_and(|head| head == original)
            {
                return Ok((Some(Publication::Interrupted), false));
            }
            let state = match result {
                Publication::Renamed => State::Renamed,
                Publication::Unchanged => State::Failed,
                Publication::Interrupted => return Ok((Some(result), false)),
            };
            self.record(catalog)?.state = state;
            if result == Publication::Renamed {
                self.renamed_branch(catalog, name);
                self.show(catalog, title(name));
            }
            Ok((Some(result), true))
        })
    }

    fn renamed_branch(&self, catalog: &mut Catalog, name: &str) {
        if let Some(registry) = catalog.worktree_lineage.get_mut(&self.project.path) {
            registry.renamed_branch(&self.path, &self.checkout, &self.branch, name);
        }
    }

    fn show(&self, catalog: &mut Catalog, title: String) {
        catalog
            .metadata
            .entry(self.project.path.clone())
            .or_default()
            .entry(self.path.clone())
            .or_default()
            .name = Some(title);
    }
}

/// How the lists show a name made for a branch.
fn title(slug: &str) -> String {
    let mut title = slug.replace('-', " ");
    title[..1].make_ascii_uppercase();
    title
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publication {
    Renamed,
    Unchanged,
    Interrupted,
}

/// Accept one short literal leaf only. Neither model instructions, paths,
/// reference syntax, hashes nor another placeholder can be a destination.
pub fn valid_slug(name: &str) -> bool {
    (3..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_lowercase()
        && name.split('-').count() <= 4
        && name.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        && !matches!(
            name,
            "main"
                | "master"
                | "head"
                | "trunk"
                | "develop"
                | "production"
                | "release"
                | "con"
                | "prn"
                | "aux"
                | "nul"
        )
        // Windows keeps these for its ports.
        && !(name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.ends_with(|c: char| c.is_ascii_digit()))
        && !(name.len() >= 7 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        && !retired_names::generated_name(name)
}
