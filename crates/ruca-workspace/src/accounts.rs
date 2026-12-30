//! Named references to environment variables. Credential values stay in the calling process.
mod gh_login;
mod gh_selection;
pub mod gh_sign_in;
#[cfg(windows)]
pub(crate) mod others;
use crate::{Project, ProjectKind, Store, git, invalid, project_index, workspaces};
pub use gh_login::GhLogin;
pub use gh_selection::GhLoginChoices;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, io,
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    #[serde(rename = "azure-devops")]
    AzureDevOps,
    Bitbucket,
    Gitea,
    Github,
    Gitlab,
    Linear,
    Jira,
}

impl FromStr for Service {
    type Err = io::Error;
    fn from_str(s: &str) -> io::Result<Self> {
        match s {
            "azure-devops" => Ok(Self::AzureDevOps),
            "gitea" => Ok(Self::Gitea),
            "bitbucket" => Ok(Self::Bitbucket),
            "github" => Ok(Self::Github),
            "gitlab" => Ok(Self::Gitlab),
            "linear" => Ok(Self::Linear),
            "jira" => Ok(Self::Jira),
            _ => Err(invalid(
                "Expected azure-devops, bitbucket, gitea, github, gitlab, linear or jira",
            )),
        }
    }
}

#[derive(Clone, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct References {
    /// Exact HTTPS authority for GitHub checks. An absent host selects GitHub.com.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_host: Option<String>,
    /// One optional HTTPS authority allowed for signed Enterprise Actions log downloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_log_host: Option<String>,
    /// HTTPS authority for a GitLab account. Legacy or omitted values select GitLab.com.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitlab_host: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_env: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_login: Option<GhLogin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_id_env: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub azure_bearer: bool,
    /// Explicit fixed Jira Data Center HTTPS instance, including any context path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jira_server: Option<String>,
}
impl References {
    fn of_login(login: GhLogin) -> Self {
        Self {
            github_host: Some(login.host.clone()),
            github_login: Some(login),
            github_log_host: None,
            gitlab_host: None,
            token_env: String::new(),
            site_env: None,
            email_env: None,
            cloud_id_env: None,
            azure_bearer: false,
            jira_server: None,
        }
    }
    fn validate(&self, service: Service) -> io::Result<()> {
        if self.github_host.is_some() || self.github_log_host.is_some() {
            if service != Service::Github {
                return Err(invalid("GitHub hosts are only valid for a GitHub account"));
            }
            let host =
                crate::api::https_authority(self.github_host.as_deref().unwrap_or("github.com"))?;
            if let Some(log) = &self.github_log_host {
                if host.as_str() == "https://github.com/" {
                    return Err(invalid(
                        "Set an Enterprise GitHub host before selecting its log storage",
                    ));
                }
                crate::api::https_authority(log)?;
            }
        }
        if self.azure_bearer && service != Service::AzureDevOps {
            return Err(invalid(
                "Azure bearer authentication requires an Azure DevOps account",
            ));
        }
        if let Some(host) = &self.gitlab_host {
            if service != Service::Gitlab {
                return Err(invalid("A GitLab host can only be set on a GitLab account"));
            }
            crate::gitlab::instance_origin(host)?;
        }
        if let Some(site) = &self.jira_server {
            if service != Service::Jira
                || self.site_env.is_some()
                || self.email_env.is_some()
                || self.cloud_id_env.is_some()
            {
                return Err(invalid(
                    "Use --jira-server and --token-env for a Jira Server account",
                ));
            }
            crate::jira::server_site(site)?;
        } else if service == Service::Jira {
            if self.site_env.is_none() || self.email_env.is_none() {
                return Err(invalid(
                    "A Jira account requires --site-env and --email-env",
                ));
            }
        } else if matches!(service, Service::AzureDevOps | Service::Gitea) {
            if self.site_env.is_none() || self.email_env.is_some() || self.cloud_id_env.is_some() {
                return Err(invalid(
                    "Azure DevOps and Gitea require --site-env for their HTTPS site and --token-env",
                ));
            }
        } else if self.site_env.is_some()
            || (self.email_env.is_some() && service != Service::Bitbucket)
            || self.cloud_id_env.is_some()
        {
            return Err(invalid(
                "Site and cloud ID references require Jira. Email is available for Jira and Bitbucket API tokens",
            ));
        }
        if let Some(login) = &self.github_login {
            login.validate()?;
            if service != Service::Github
                || !self.token_env.is_empty()
                || self.github_host.as_deref() != Some(&login.host)
            {
                return Err(invalid(
                    "A bound GitHub CLI login requires its own matching GitHub host",
                ));
            }
        }
        for key in std::iter::once(&self.token_env)
            .filter(|_| self.github_login.is_none())
            .chain(self.site_env.iter())
            .chain(self.email_env.iter())
            .chain(self.cloud_id_env.iter())
        {
            if !(1..=128).contains(&key.len())
                || !key.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit())
                })
            {
                return Err(invalid(
                    "Supply environment variable names using letters, digits and underscores",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Accounts {
    pub selected: Option<String>,
    /// Linear's aggregate view keeps a concrete active account for single-workspace operations.
    #[serde(
        default,
        rename = "allWorkspaces",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub all_workspaces: bool,
    pub names: BTreeMap<String, References>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repositories: BTreeMap<PathBuf, String>,
}

impl Store {
    pub fn accounts(&self) -> io::Result<BTreeMap<Service, Accounts>> {
        Ok(self.catalog()?.accounts)
    }
    pub fn set_account(&self, service: Service, name: &str, refs: References) -> io::Result<()> {
        if !(1..=64).contains(&name.len())
            || !name.bytes().enumerate().all(|(i, b)| {
                b.is_ascii_alphanumeric() || (i != 0 && matches!(b, b'_' | b'-' | b'.'))
            })
        {
            return Err(invalid(
                "Use an account name of 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit",
            ));
        }
        refs.validate(service)?;
        self.change_catalog(|c| {
            let accounts = c.accounts.entry(service).or_default();
            if service == Service::Linear
                && accounts
                    .names
                    .get(name)
                    .is_none_or(|r| r.token_env != refs.token_env)
            {
                c.linear_grant_ids.remove(name);
            }
            if service == Service::Gitlab
                && accounts.selected.as_deref() == Some(name)
                && accounts.names.get(name) != Some(&refs)
            {
                c.gitlab_quota_grant = None;
            }
            if let Some(login) = &refs.github_login {
                if accounts.selected.as_deref() == Some(name) {
                    login.for_profile()?;
                }
                for (root, selected) in &accounts.repositories {
                    if selected == name {
                        login.for_project(root)?;
                    }
                }
            }
            accounts.names.insert(name.to_owned(), refs);
            Ok(())
        })
    }
    pub fn select_account(&self, service: Service, name: Option<&str>) -> io::Result<()> {
        self.select_account_for(service, name, None)
    }
    pub fn select_account_for(
        &self,
        service: Service,
        name: Option<&str>,
        repo: Option<&Path>,
    ) -> io::Result<()> {
        self.select_checked(service, name, repo, GhLogin::confirm)
    }
    fn select_checked(
        &self,
        service: Service,
        name: Option<&str>,
        repo: Option<&Path>,
        confirm: impl Fn(&GhLogin) -> io::Result<()>,
    ) -> io::Result<()> {
        // Check this login before changing the profile. The transaction below rejects a
        // concurrently replaced definition rather than selecting credentials we did not check.
        let checked_login = if service == Service::Github
            && let Some(name) = name
        {
            let c = self.catalog()?;
            let login = c
                .accounts
                .get(&service)
                .and_then(|a| a.names.get(name))
                .and_then(|r| r.github_login.clone());
            if let Some(login) = &login {
                if let Some(path) = repo {
                    let project = &c.projects[project_index(&c.projects, path)?];
                    if project.kind != ProjectKind::Git {
                        return Err(invalid("Select a registered Git project"));
                    }
                    login.for_project(&project.path)?;
                } else {
                    login.for_profile()?;
                }
                confirm(login)?;
            }
            login
        } else {
            None
        };
        self.change_catalog(|c| {
            let accounts = c.accounts.entry(service).or_default();
            if let Some(name) = name
                && !accounts.names.contains_key(name)
            {
                return Err(invalid("Unknown account for this service"));
            }
            if service == Service::Github
                && name
                    .and_then(|n| accounts.names.get(n))
                    .and_then(|r| r.github_login.as_ref())
                    != checked_login.as_ref()
            {
                return Err(invalid(
                    "The GitHub account definition changed during selection",
                ));
            }
            if service == Service::Gitlab && repo.is_none() && accounts.selected.as_deref() != name
            {
                c.gitlab_quota_grant = None;
            }
            if let Some(repo) = repo {
                let project = &c.projects[project_index(&c.projects, repo)?];
                if project.kind != ProjectKind::Git {
                    return Err(invalid(
                        "Repository account selection requires a registered Git project",
                    ));
                }
                if let Some(name) = name {
                    if let Some(login) = accounts
                        .names
                        .get(name)
                        .and_then(|r| r.github_login.as_ref())
                    {
                        login.for_project(&project.path)?;
                    }
                    accounts
                        .repositories
                        .insert(project.path.clone(), name.to_owned());
                } else {
                    accounts.repositories.remove(&project.path);
                }
            } else {
                accounts.selected = name.map(str::to_owned);
                accounts.all_workspaces = false;
            }
            Ok(())
        })
    }
    /// Choose a concrete Linear account or the aggregate view. Paired grants must match the
    /// current variable bindings inside the same transaction which changes the selection.
    pub fn select_linear_workspaces(
        &self,
        selected: Option<&str>,
        approved: Option<&BTreeMap<String, uuid::Uuid>>,
    ) -> io::Result<()> {
        self.change_catalog(|c| {
            let accounts = c
                .accounts
                .get_mut(&Service::Linear)
                .filter(|a| !a.names.is_empty())
                .ok_or_else(|| invalid("No named Linear accounts are registered"))?;
            if let Some(name) = selected
                && !accounts.names.contains_key(name)
            {
                return Err(invalid("Unknown Linear account"));
            }
            if let Some(approved) = approved {
                for name in accounts.names.keys() {
                    if selected.is_none_or(|s| s == name)
                        && approved
                            .get(name)
                            .is_none_or(|id| c.linear_grant_ids.get(name) != Some(id))
                    {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                }
            }
            if let Some(name) = selected {
                accounts.selected = Some(name.into());
            } else if accounts
                .selected
                .as_ref()
                .is_none_or(|s| !accounts.names.contains_key(s))
            {
                accounts.selected = accounts.names.keys().next().cloned();
            }
            accounts.all_workspaces = selected.is_none();
            Ok(())
        })
    }
    pub fn remove_account(&self, service: Service, name: &str) -> io::Result<()> {
        self.change_catalog(|c| {
            let accounts = c
                .accounts
                .get_mut(&service)
                .ok_or_else(|| invalid("Unknown account for this service"))?;
            if accounts.selected.as_deref() == Some(name) {
                return Err(invalid(
                    "Select another account or --default before removing the active account",
                ));
            }
            if accounts.repositories.values().any(|bound| bound == name) {
                return Err(invalid(
                    "Clear the repository's selection before removing its account",
                ));
            }
            accounts
                .names
                .remove(name)
                .ok_or_else(|| invalid("Unknown account for this service"))?;
            if service == Service::Linear {
                c.linear_grant_ids.remove(name);
            }
            if accounts.names.is_empty() {
                c.accounts.remove(&service);
            }
            Ok(())
        })
    }
}

impl Accounts {
    fn repository_selection(
        &self,
        path: &Path,
        projects: &[Project],
    ) -> io::Result<Option<&String>> {
        if self.repositories.is_empty() {
            return Ok(None);
        }
        let path = crate::canonical_path(path)?;
        // A bare repository is no checkout of its own to look for.
        if let Some(bare) = projects.iter().find(|p| p.path == path && p.is_bare()) {
            return Ok(self.repositories.get(&bare.path));
        }
        let Some(root) = git::root(&path)? else {
            return Ok(None);
        };
        if !path.starts_with(&root) {
            return Err(invalid(
                "The selected directory is outside its Git checkout",
            ));
        }
        if let Some(project) = projects
            .iter()
            .find(|p| p.path == root && p.kind == ProjectKind::Git)
        {
            return Ok(self.repositories.get(&project.path));
        }
        if !root.join(".git").is_file() {
            return Ok(None);
        }
        // Linked worktrees can live outside the primary checkout. Verify membership with the
        // registered owner instead of trusting the caller's .git pointer or a directory prefix.
        let primary = git::primary_root(root.clone()).ok();
        let mut found = None;
        for project in projects.iter().filter(|p| {
            p.kind == ProjectKind::Git && primary.as_ref().is_none_or(|owner| *owner == p.path)
        }) {
            let Some(name) = self.repositories.get(&project.path) else {
                continue;
            };
            if crate::reach::there(&project.path)?
                && workspaces(project)?.iter().any(|w| w.path == root)
            {
                if found.is_some() {
                    return Err(invalid(
                        "Multiple registered repositories own this worktree",
                    ));
                }
                found = Some(name);
            }
        }
        if found.is_none()
            && primary
                .as_ref()
                .is_some_and(|owner| self.repositories.contains_key(owner))
        {
            return Err(invalid(
                "The registered repository does not own this linked worktree",
            ));
        }
        Ok(found)
    }
}

/// Only for an already pinned primary checkout; account lookups on paired requests never invoke Git.
pub(crate) fn github_primary_binding(
    store: &Store,
    project: &Project,
) -> io::Result<Option<(String, References)>> {
    primary_binding(Service::Github, store, project)
}
pub(crate) fn primary_binding(
    service: Service,
    store: &Store,
    project: &Project,
) -> io::Result<Option<(String, References)>> {
    let catalog = store.catalog()?;
    if !catalog
        .projects
        .iter()
        .any(|p| p.kind == ProjectKind::Git && p.path == project.path)
    {
        return Err(invalid("Unknown primary Git project"));
    }
    let Some(accounts) = catalog.accounts.get(&service) else {
        return Ok(None);
    };
    // The user's own login, chosen for all projects, is no approval for a paired device: that is
    // given for one project.
    let of_profile = accounts.selected.as_ref().filter(|name| {
        let refs = accounts.names.get(*name);
        refs.is_none_or(|refs| refs.github_login.is_none())
    });
    let Some(name) = accounts.repositories.get(&project.path).or(of_profile) else {
        return Ok(None);
    };
    let refs = accounts
        .names
        .get(name)
        .ok_or_else(|| invalid("Selected account no longer exists"))?;
    refs.validate(service)?;
    Ok(Some((name.clone(), refs.clone())))
}

pub(crate) fn selected(service: Service, path: &Path) -> io::Result<Option<References>> {
    Ok(selected_with_name(service, path)?.map(|(_, refs)| refs))
}
pub(crate) fn selected_with_name(
    service: Service,
    path: &Path,
) -> io::Result<Option<(String, References)>> {
    Store::open_default()?.selected_with_name(service, path)
}

impl Store {
    fn selected_with_name(
        &self,
        service: Service,
        path: &Path,
    ) -> io::Result<Option<(String, References)>> {
        let catalog = self.catalog()?;
        let Some(accounts) = catalog.accounts.get(&service) else {
            return Ok(None);
        };
        let name = accounts
            .repository_selection(path, &catalog.projects)?
            .or(accounts.selected.as_ref());
        let Some(name) = name else { return Ok(None) };
        let refs = accounts
            .names
            .get(name)
            .ok_or_else(|| invalid("Selected account no longer exists"))?;
        refs.validate(service)?;
        Ok(Some((name.clone(), refs.clone())))
    }

    /// The selected account name and a fingerprint of the references the user
    /// reviewed. This reads neither credentials nor remote services. A changed
    /// origin invalidates an earlier decision to share project task titles.
    pub fn task_account(&self, service: Service, path: &Path) -> io::Result<(String, [u8; 32])> {
        use sha2::{Digest, Sha256};
        let (name, refs) = self
            .selected_with_name(service, path)?
            .ok_or_else(|| invalid("Select a named account in Settings → Integrations first."))?;
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(service, &name, &refs))?);
        // Jira can identify a different site or owner under the exact same
        // variable names. Include those resolved identifiers, never a token.
        if service == Service::Jira {
            for key in [&refs.site_env, &refs.email_env, &refs.cloud_id_env] {
                let value = key.as_deref().map(required).transpose()?;
                hash.update(serde_json::to_vec(&value)?);
            }
        }
        if service == Service::Linear {
            let grant = self.catalog()?.linear_grant_ids.get(&name).copied();
            hash.update(serde_json::to_vec(&grant)?);
        }
        if matches!(service, Service::Github | Service::Gitlab) {
            let origin = git::git(&crate::canonical_path(path)?)
                .args(["remote", "get-url", "--all", "origin"])
                .output()?;
            if !origin.status.success() || origin.stdout.is_empty() {
                return Err(invalid(
                    "This workspace needs a Git origin to read its tasks.",
                ));
            }
            hash.update(&origin.stdout);
        }
        Ok((name, hash.finalize().into()))
    }
}

pub(crate) fn required(key: &str) -> io::Result<String> {
    let value =
        env::var(key).map_err(|_| invalid(format!("Set {key} for the selected account")))?;
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(invalid(format!("Invalid value for account variable {key}")));
    }
    Ok(value)
}

/// An account and its token read together. A write compares the whole value
/// with the one behind the page the user reviewed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub(crate) account: Option<(String, References)>,
    pub(crate) token: Option<String>,
}

impl Access {
    /// Whether requests carry a sign-in, for which GitHub allows far more of them.
    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }
}

/// Without the token.
impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Access")
    }
}

pub(crate) fn token(
    service: Service,
    path: &Path,
    default_keys: &[&str],
) -> io::Result<Option<String>> {
    Ok(access(service, path, default_keys)?.token)
}

pub(crate) fn access(service: Service, path: &Path, default_keys: &[&str]) -> io::Result<Access> {
    let account = selected_with_name(service, path)?;
    let token = selected_token(
        service,
        path,
        default_keys,
        account.as_ref().map(|(_, r)| r),
    )?;
    Ok(Access { account, token })
}

fn selected_token(
    service: Service,
    path: &Path,
    default_keys: &[&str],
    account: Option<&References>,
) -> io::Result<Option<String>> {
    if let Some(refs) = account {
        // Every caller of this generic GitHub path uses a fixed GitHub.com endpoint.
        if service == Service::Github
            && refs
                .github_host
                .as_deref()
                .map(crate::api::https_authority)
                .transpose()?
                .is_some_and(|host| host.as_str() != "https://github.com/")
        {
            return Err(invalid(
                "This GitHub.com operation cannot use an Enterprise account",
            ));
        }
        if let Some(login) = &refs.github_login {
            login.outside(path)?;
            return login.token().map(Some);
        }
        return required(&refs.token_env).map(Some);
    }
    if service == Service::Github {
        return Ok(gh_sign_in::token());
    }
    Ok(default_keys
        .iter()
        .find_map(|key| env::var(key).ok().filter(|v| !v.is_empty())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_the_linear_selection_checks_registrations_and_preserves_the_active_account()
    -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned());
        let set = |name: &str, token: &str| {
            store.set_account(
                Service::Linear,
                name,
                serde_json::from_value(serde_json::json!({"tokenEnv":token}))?,
            )
        };
        set("one", "ONE")?;
        set("two", "TWO")?;
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        let grants = BTreeMap::from([("one".to_owned(), first), ("two".to_owned(), second)]);
        store.change_catalog(|c| {
            c.linear_grant_ids = grants.clone();
            Ok(())
        })?;
        store.select_linear_workspaces(Some("two"), Some(&grants))?;
        store.select_linear_workspaces(None, Some(&grants))?;
        let accounts = store.accounts()?;
        assert_eq!(accounts[&Service::Linear].selected.as_deref(), Some("two"));
        assert!(accounts[&Service::Linear].all_workspaces);
        set("private", "PRIVATE")?;
        assert!(store.select_linear_workspaces(None, Some(&grants)).is_err());
        store.select_account(Service::Linear, Some("one"))?;
        assert!(!store.accounts()?[&Service::Linear].all_workspaces);
        store.remove_account(Service::Linear, "two")?;
        set("two", "TWO")?;
        assert!(
            store
                .select_linear_workspaces(Some("two"), Some(&grants))
                .is_err()
        );
        set("one", "ONE")?;
        store.select_linear_workspaces(Some("one"), Some(&grants))?;
        set("one", "CHANGED")?;
        set("one", "ONE")?;
        assert!(
            store
                .select_linear_workspaces(Some("one"), Some(&grants))
                .is_err()
        );
        assert_eq!(
            store.accounts()?[&Service::Linear].selected.as_deref(),
            Some("one")
        );
        Ok(())
    }
}
