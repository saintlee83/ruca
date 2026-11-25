//! Only the owner may name the credential profiles available to a paired project.
use super::{References, Service};
use crate::{Catalog, Project, ProjectKind, Store, invalid};
use std::{collections::BTreeMap, io};

pub struct GhLoginChoices {
    names: BTreeMap<String, References>,
}
impl GhLoginChoices {
    pub fn pin(
        store: &Store,
        project: &Project,
        origin: &str,
        profiles: &[String],
    ) -> io::Result<Self> {
        let c = store.catalog()?;
        let accounts = c
            .accounts
            .get(&Service::Github)
            .ok_or_else(|| invalid("Configure GitHub login profiles first"))?;
        let mut names = BTreeMap::new();
        let mut logins = std::collections::BTreeSet::new();
        for name in profiles {
            let r = accounts
                .names
                .get(name)
                .ok_or_else(|| invalid("Unknown approved GitHub login profile"))?;
            r.validate(Service::Github)?;
            let login = r
                .github_login
                .as_ref()
                .ok_or_else(|| invalid("Choose GitHub CLI login profiles for this grant"))?;
            crate::github::binding_repository(&login.host, origin)?;
            login.for_project(&project.path)?;
            if !logins.insert((login.host.to_lowercase(), login.user.to_ascii_lowercase())) {
                return Err(invalid("Duplicate approved GitHub login"));
            }
            names.insert(name.clone(), r.clone());
        }
        if names.is_empty() {
            return Err(invalid("Approve at least one GitHub login"));
        }
        let choices = Self { names };
        choices.previous(&c, project)?;
        Ok(choices)
    }
    fn previous(&self, c: &Catalog, p: &Project) -> io::Result<Option<String>> {
        if !c
            .projects
            .iter()
            .any(|v| v.path == p.path && v.kind == ProjectKind::Git)
        {
            return Err(invalid("Registered Git project changed"));
        }
        if c.archived
            .get(&p.path)
            .is_some_and(|paths| paths.contains(&p.path))
        {
            return Err(invalid("The selected project is archived"));
        }
        let accounts = c
            .accounts
            .get(&Service::Github)
            .ok_or_else(|| invalid("Approved login profiles changed"))?;
        if self
            .names
            .iter()
            .any(|(n, r)| accounts.names.get(n) != Some(r))
        {
            return Err(invalid("Approved login profiles changed"));
        }
        let current = accounts.repositories.get(&p.path);
        if current.is_some_and(|n| !self.names.contains_key(n)) {
            return Err(invalid(
                "The project has a different owner-selected credential",
            ));
        }
        Ok(current.cloned())
    }
    pub fn update(
        &self,
        store: &Store,
        p: &Project,
        registration: &str,
        requested: Option<(&str, &str)>,
        guard: impl Fn() -> io::Result<()>,
    ) -> io::Result<Option<(String, String)>> {
        let selected = requested
            .map(|(host, user)| {
                self.names
                    .iter()
                    .find_map(|(n, r)| {
                        let login = r.github_login.as_ref()?;
                        (login.host.eq_ignore_ascii_case(host)
                            && login.user.eq_ignore_ascii_case(user))
                        .then_some((n.clone(), login))
                    })
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "That GitHub login is outside this grant",
                        )
                    })
            })
            .transpose()?;
        let check = |c: &Catalog| {
            if c.repo_settings
                .get(&p.path)
                .and_then(|s| s.sharing_registration.as_deref())
                != Some(registration)
            {
                return Err(invalid("Project registration changed"));
            }
            self.previous(c, p)
        };
        guard()?;
        let before = check(&store.catalog()?)?;
        if let Some((_, login)) = &selected {
            login.confirm()?;
        }
        guard()?;
        let want = selected.as_ref().map(|(n, _)| n);
        store.change_catalog_if(|c| {
            // Recheck the pinned checkout at the commit boundary, while registration
            // and profile changes are excluded by the catalog lock.
            guard()?;
            let actual = check(c)?;
            if actual != before {
                return Err(invalid(
                    "Project GitHub selection changed while validating the login",
                ));
            }
            if actual.as_ref() == want {
                return Ok(((), false));
            }
            let accounts = c
                .accounts
                .get_mut(&Service::Github)
                .ok_or_else(|| invalid("Approved login profiles changed"))?;
            match want {
                Some(n) => {
                    accounts.repositories.insert(p.path.clone(), n.clone());
                }
                None => {
                    accounts.repositories.remove(&p.path);
                }
            }
            Ok(((), true))
        })?;
        guard()?;
        if check(&store.catalog()?)?.as_ref() != want {
            return Err(invalid("Project GitHub selection changed after the update"));
        }
        Ok(selected.map(|(_, v)| (v.host.clone(), v.user.clone())))
    }
}
