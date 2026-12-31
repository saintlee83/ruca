//! Descriptive checkout provenance. This is independent of caller identity:
//! recording a creation must never publish a parent or grant access.
use super::*;
use crate::references::Reference;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CreationSource {
    Desktop,
    Cli,
    Paired,
    Automation,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Creation {
    pub source: CreationSource,
    pub created_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Origin {
    pub checkout: Checkout,
    pub creation: Creation,
    /// Only a branch Ruca itself made for this checkout, never a review or an existing branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) first_push_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    automatic: Option<crate::auto_name::Record>,
}

impl Registry {
    pub(crate) fn remember_automatic(
        &mut self,
        path: &Path,
        pin: &Checkout,
        record: crate::auto_name::Record,
    ) {
        if self
            .origins
            .get(path)
            .is_some_and(|prior| prior.checkout == *pin)
        {
            return;
        }
        let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return;
        };
        let Ok(created_at_ms) = elapsed.as_millis().try_into() else {
            return;
        };
        self.origins.insert(
            path.to_owned(),
            Origin {
                checkout: pin.clone(),
                creation: Creation {
                    source: CreationSource::Unknown,
                    created_at_ms,
                },
                first_push_branch: None,
                automatic: Some(record),
            },
        );
    }

    /// Carry the first push along only when Ruca itself verified and renamed the new branch.
    pub(crate) fn renamed_branch(&mut self, path: &Path, pin: &Checkout, from: &str, to: &str) {
        if let Some(origin) = self.origins.get_mut(path)
            && origin.checkout == *pin
            && origin.first_push_branch.as_deref() == Some(from)
        {
            origin.first_push_branch = Some(to.to_owned());
        }
    }

    pub(crate) fn automatic(
        &mut self,
        path: &Path,
        pin: &Checkout,
    ) -> Option<&mut crate::auto_name::Record> {
        self.origins
            .get_mut(path)
            .filter(|o| o.checkout == *pin)?
            .automatic
            .as_mut()
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct WorkspaceDetails {
    pub creation: Option<Creation>,
    pub links: Vec<Reference>,
    pub identity: Option<Arc<WorkspaceIdentity>>,
    /// Why the workspace still has a name that Ruca made up, when no agent could name it.
    pub unnamed: Option<String>,
}

#[derive(PartialEq, Eq)]
pub enum WorkspaceIdentity {
    Git(Checkout),
    Folder(String, Option<String>),
}

impl Catalog {
    pub(crate) fn workspace_identity(
        &self,
        owner: &Project,
        checkout: Option<Checkout>,
    ) -> Option<WorkspaceIdentity> {
        match owner.kind {
            ProjectKind::Git => checkout.map(WorkspaceIdentity::Git),
            ProjectKind::Folder => Some(WorkspaceIdentity::Folder(
                self.folder_id(owner),
                self.folder_removal_ids.get(&owner.path).cloned(),
            )),
        }
    }
}

impl Store {
    /// Called by a creator only after Git has published the linked checkout.
    /// The first source for an instance survives retries and branch changes.
    pub fn record_workspace_creation(
        &self,
        project: &Project,
        workspace: &Workspace,
        checkout: &Checkout,
        source: CreationSource,
    ) -> io::Result<()> {
        self.record_creation(project, workspace, checkout, source, None)
    }

    /// As [`Self::record_workspace_creation`], for a new branch that can be published under
    /// its own name. A review can have a local name of its own and must not take this path.
    pub fn record_new_branch_creation(
        &self,
        project: &Project,
        workspace: &Workspace,
        checkout: &Checkout,
        source: CreationSource,
    ) -> io::Result<()> {
        self.record_creation(
            project,
            workspace,
            checkout,
            source,
            workspace.branch.clone(),
        )
    }

    fn record_creation(
        &self,
        project: &Project,
        workspace: &Workspace,
        checkout: &Checkout,
        source: CreationSource,
        first_push_branch: Option<String>,
    ) -> io::Result<()> {
        if project.kind != ProjectKind::Git
            || workspace.is_main
            || source == CreationSource::Unknown
        {
            return Err(invalid("Expected a newly created linked Git checkout"));
        }
        self.change_catalog(|c| {
            let registered = &c.projects[project_index(&c.projects, &project.path)?];
            if registered.kind != ProjectKind::Git
                || registered.path != project.path
                || !Self::partition_catalog_workspaces(c, registered)?
                    .0
                    .iter()
                    .any(|w| !w.is_main && w.path == workspace.path && w.branch == workspace.branch)
                || Checkout::read(&project.path, &workspace.path)? != *checkout
            {
                return Err(invalid(
                    "The checkout changed before its source was recorded",
                ));
            }
            let records = &mut c
                .worktree_lineage
                .entry(project.path.clone())
                .or_default()
                .origins;
            if let Some(prior) = records
                .get_mut(&workspace.path)
                .filter(|o| &o.checkout == checkout)
            {
                if prior.creation.source == CreationSource::Unknown && prior.automatic.is_some() {
                    prior.creation.source = source;
                    prior.first_push_branch = first_push_branch;
                }
                return Ok(());
            }
            let created_at_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis()
                .try_into()
                .map_err(io::Error::other)?;
            records.insert(
                workspace.path.clone(),
                Origin {
                    checkout: checkout.clone(),
                    first_push_branch,
                    automatic: None,
                    creation: Creation {
                        source,
                        created_at_ms,
                    },
                },
            );
            Ok(())
        })
    }

    /// One catalog read per project, never per frame or per reference. A
    /// reused path has no creation record until its new owner supplies one.
    pub fn workspace_details(
        &self,
        project: &Project,
        workspaces: &[Workspace],
    ) -> io::Result<BTreeMap<PathBuf, WorkspaceDetails>> {
        let catalog = self.catalog()?;
        let owner = &catalog.projects[project_index(&catalog.projects, &project.path)?];
        if owner.path != project.path || owner.kind != project.kind {
            return Err(invalid("The workspace project changed"));
        }
        let records = catalog.worktree_lineage.get(&owner.path);
        Ok(workspaces
            .iter()
            .map(|w| {
                let checkout = (owner.kind == ProjectKind::Git)
                    .then(|| Checkout::for_references(&owner.path, &w.path).ok())
                    .flatten();
                let origin = records
                    .and_then(|r| r.origins.get(&w.path))
                    .filter(|o| !w.is_main && checkout.as_ref() == Some(&o.checkout));
                let creation = origin.map(|o| o.creation);
                let unnamed = origin
                    .and_then(|o| o.automatic.as_ref()?.failure(w.branch.as_deref()))
                    .map(str::to_owned);
                // Keep the sidebar's cache independent of private agent origins
                // and validate the canonical URL before offering it as a link.
                let links = catalog
                    .references_at(&owner.path, &w.path, checkout.as_ref())
                    .iter()
                    .filter_map(|row| {
                        let mut parsed = Reference::parse(&row.url).ok()?;
                        parsed.selected = row.selected;
                        Some(parsed)
                    })
                    .collect();
                let identity = catalog.workspace_identity(owner, checkout).map(Arc::new);
                (
                    w.path.clone(),
                    WorkspaceDetails {
                        creation,
                        links,
                        identity,
                        unnamed,
                    },
                )
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn git(path: &Path, args: &[&str]) -> io::Result<()> {
        let output = Command::new("git")
            .current_dir(path)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=local@example.invalid",
            ])
            .args(args)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[test]
    fn provenance_is_not_publication_and_does_not_follow_a_reused_checkout_path() -> io::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("repo");
        fs::create_dir(&root)?;
        git(&root, &["init", "-q", "-b", "main"])?;
        git(&root, &["commit", "-q", "--allow-empty", "-m", "initial"])?;
        let store = Store::new(tmp.path().join("profile"));
        let project = store.add(&root)?;
        let branch = store.create_worktree(&project, "topic", Some(&tmp.path().join("feature")))?;
        let pin = Checkout::read(&project.path, &branch.path)?;
        let create = |source| store.record_workspace_creation(&project, &branch, &pin, source);
        let details = || {
            store
                .workspace_details(&project, std::slice::from_ref(&branch))
                .map(|mut rows| rows.remove(&branch.path).unwrap())
        };
        assert!(details()?.creation.is_none());
        create(CreationSource::Cli)?;
        let original = details()?.creation.unwrap();
        assert_eq!(original.source, CreationSource::Cli);
        assert!(original.created_at_ms > 0);
        create(CreationSource::Desktop)?;
        assert_eq!(details()?.creation, Some(original));
        assert!(store.published_caller_parent(&branch.path)?.is_none());
        store.link_created_task(
            &project,
            &branch,
            "https://github.com/acme/app/issues/123?token=redacted",
            &pin,
            true,
        )?;
        assert_eq!(
            details()?.links[0].url,
            "https://github.com/acme/app/issues/123"
        );
        git(&branch.path, &["switch", "-q", "-c", "another"])?;
        assert_eq!(details()?.creation, Some(original));
        assert!(details()?.links[0].selected);
        git(&root, &["worktree", "remove", "../feature"])?;
        git(&root, &["worktree", "add", "-q", "../feature", "topic"])?;
        assert!(details()?.creation.is_none());
        assert!(details()?.links.is_empty());
        assert!(store.references(&project.path, &branch.path)?.is_empty());
        let url = "https://github.com/acme/app/issues/456";
        assert!(
            store
                .link_created_task(&project, &branch, url, &pin, true)
                .is_err()
        );
        assert!(create(CreationSource::Cli).is_err());
        let next = Checkout::read(&project.path, &branch.path)?;
        store.record_workspace_creation(&project, &branch, &next, CreationSource::Paired)?;
        assert_eq!(details()?.creation.unwrap().source, CreationSource::Paired);
        store.link_created_task(&project, &branch, url, &next, true)?;
        let current = details()?;
        assert_eq!(current.links.len(), 1);
        assert_eq!(current.links[0].number, 456);
        assert!(current.links[0].selected);
        Ok(())
    }
}
