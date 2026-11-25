//! An approval names one physical incarnation and one local commit. Each catalog phase
//! rechecks the same registration, including when a host resumes a previously archived row.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Archive,
    Restore,
}

pub struct Approval {
    pub project: Project,
    pub path: PathBuf,
    action: Action,
    epoch: String,
    primary: Checkout,
    original: Checkout,
    pub instance: String,
    branch: String,
    pub head: String,
}
fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The approved checkout, registration or branch changed",
    )
}
impl Approval {
    pub fn open(
        store: &Store,
        p: &Project,
        input: &Path,
        head: &str,
        instance: &str,
        action: Action,
    ) -> io::Result<Self> {
        if uuid::Uuid::parse_str(instance)
            .ok()
            .is_none_or(|id| id.to_string() != instance)
        {
            return Err(denied());
        }
        let path = normalize(input)?;
        check_project(store, p, &path)?;
        let epoch = store.grant_repo_settings(p)?;
        let c = store.catalog()?;
        let record = c
            .checkout_archives
            .get(&p.path)
            .and_then(|rows| rows.get(&path));
        let registry = c.worktree_lineage.get(&p.path).ok_or_else(denied)?;
        let from_record = record.filter(|r| {
            r.phase != Phase::Restored
                || (action == Action::Restore && r.archived_instance.as_deref() == Some(instance))
        });
        let (original, branch) = if let Some(r) = from_record {
            if r.archived_instance.as_deref() != Some(instance)
                && !registry.owns(&path, instance, &r.original)
            {
                return Err(denied());
            }
            (r.original.clone(), r.branch.clone())
        } else {
            let row = workspace(p, &path)?;
            let bound = Checkout::read(&p.path, &path)?;
            if !registry.owns(&path, instance, &bound) {
                return Err(denied());
            }
            (bound, row.branch.ok_or_else(denied)?)
        };
        let grant = Self {
            project: p.clone(),
            path,
            action,
            epoch,
            primary: Checkout::read(&p.path, &p.path)?,
            original,
            instance: instance.into(),
            branch,
            head: head.into(),
        };
        grant.check_state(&c, true)?;
        Ok(grant)
    }
    pub(super) fn check(&self, c: &Catalog) -> io::Result<()> {
        self.check_state(c, false)
    }
    pub fn has_original_checkout(&self) -> bool {
        Checkout::read(&self.project.path, &self.path).is_ok_and(|pin| pin == self.original)
    }
    fn check_state(&self, c: &Catalog, arming: bool) -> io::Result<()> {
        let p = &self.project;
        if c.repo_settings
            .get(&p.path)
            .and_then(|v| v.sharing_registration.as_ref())
            != Some(&self.epoch)
            || !c
                .projects
                .iter()
                .any(|v| v.path == p.path && v.kind == p.kind)
            || Checkout::read(&p.path, &p.path)? != self.primary
        {
            return Err(denied());
        }
        let tip = line(command(&p.path).args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("refs/heads/{}^{{commit}}", self.branch),
        ]))?;
        if tip != self.head {
            return Err(denied());
        }
        let registry = c.worktree_lineage.get(&p.path).ok_or_else(denied)?;
        let current = c
            .checkout_archives
            .get(&p.path)
            .and_then(|rows| rows.get(&self.path));
        if let Some(r) = current
            && (r.phase != Phase::Restored
                || (self.action == Action::Restore && (!arming || r.original == self.original)))
        {
            if (self.action == Action::Archive && r.head != self.head)
                || r.original != self.original
                || r.branch != self.branch
                || r.primary != self.primary
                || (r.archived_instance.as_ref() != Some(&self.instance)
                    && !registry.owns(&self.path, &self.instance, &r.original))
            {
                return Err(denied());
            }
            return Ok(());
        }
        if !registry.owns(&self.path, &self.instance, &self.original)
            || Checkout::read(&p.path, &self.path)? != self.original
            || workspace(p, &self.path)?.branch.as_ref() != Some(&self.branch)
        {
            return Err(denied());
        }
        Ok(())
    }
    /// Confirm a restore reply still describes this grant after loading the selected annotation.
    pub fn verify_restored(&self, store: &Store, row: &Workspace) -> io::Result<()> {
        let catalog = store.catalog()?;
        self.check(&catalog)?;
        let record = snapshot(&catalog, &self.project, &self.path)?;
        if self.action != Action::Restore
            || record.phase != Phase::Restored
            || record
                .stage
                .as_ref()
                .and_then(|stage| stage.checkout.as_ref())
                != Some(&Checkout::read(&self.project.path, &self.path)?)
            || row.path != self.path
            || row.head.as_ref() != Some(&self.head)
            || row.branch.as_ref() != Some(&self.branch)
            || workspace(&self.project, &self.path)? != *row
        {
            return Err(denied());
        }
        Ok(())
    }
    pub fn execute(&self, store: &Store) -> io::Result<Workspace> {
        match self.action {
            Action::Archive => {
                store.archive_checked(&self.project, &self.path, &self.head, Some(self))
            }
            Action::Restore => store.restore_checked(&self.project, &self.path, Some(self)),
        }
    }
}
