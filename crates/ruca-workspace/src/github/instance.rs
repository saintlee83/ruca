//! Select a GitHub API destination only after the HTTPS authority in the selected account matches the checkout.
use super::{remote_slug, slug};
use crate::{
    accounts::{References, Service},
    api::{checkout_remote_path, https_authority},
    canonical_path, git, invalid,
};
use std::{io, path::Path};

pub(super) const PUBLIC: &str = "https://github.com";

#[derive(PartialEq, Eq)]
pub(super) struct Selection {
    pub target: Target,
    pub token: Option<String>,
    account: Option<(String, Credential)>,
}
#[derive(PartialEq, Eq)]
pub(super) struct Target {
    pub base: String,
    pub web: String,
    pub slug: String,
    pub blob: Option<String>,
}
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Credential {
    Variable(String),
    Login(crate::accounts::GhLogin),
}
impl Credential {
    pub(super) fn from_refs(r: &References) -> Self {
        match &r.github_login {
            Some(login) => Self::Login(login.clone()),
            None => Self::Variable(r.token_env.clone()),
        }
    }
}
impl Selection {
    pub(super) fn same_named_account(&self, other: &Self) -> bool {
        self.account.is_some()
            && self.account == other.account
            && self.token == other.token
            && self.target.web == other.target.web
    }
    pub(super) fn pinned(
        store: &crate::Store,
        project: &crate::Project,
        origin: &str,
    ) -> io::Result<Self> {
        let named = crate::accounts::github_primary_binding(store, project)?;
        let account = named.as_ref().map(|(_, r)| r);
        let target = Target::from_origin(origin, account)?;
        let account = named.map(|(name, r)| (name, Credential::from_refs(&r)));
        let token = token(account.as_ref().map(|(_, c)| c))?;
        Ok(Self {
            target,
            token,
            account,
        })
    }
}
impl Target {
    pub fn from_origin(remote: &str, account: Option<&References>) -> io::Result<Self> {
        let origin = https_authority(
            account
                .and_then(|a| a.github_host.as_deref())
                .unwrap_or("github.com"),
        )?;
        let web = origin.origin().ascii_serialization();
        let repo = if web == PUBLIC {
            slug(remote)
        } else {
            checkout_remote_path(&origin, remote).and_then(remote_slug)
        }
        .ok_or_else(|| {
            invalid("The checkout origin must match the selected GitHub host and repository path")
        })?
        .to_ascii_lowercase();
        let api = if web == PUBLIC {
            "https://api.github.com".into()
        } else {
            format!("{web}/api/v3")
        };
        let blob = account
            .and_then(|a| a.github_log_host.as_deref())
            .map(https_authority)
            .transpose()?
            .map(|u| u.origin().ascii_serialization());
        Ok(Self {
            base: format!("{api}/repos/{repo}"),
            web,
            slug: repo,
            blob,
        })
    }
    pub fn select(path: &Path) -> io::Result<(Self, Option<String>)> {
        let selected = Self::selection(path)?;
        Ok((selected.target, selected.token))
    }
    pub fn selection(path: &Path) -> io::Result<Selection> {
        let named = crate::accounts::selected_with_name(Service::Github, path)?;
        let account = named.as_ref().map(|(_, refs)| refs);
        let path = canonical_path(path)?;
        let args: &[&str] = if account
            .as_ref()
            .and_then(|a| a.github_host.as_deref())
            .is_some()
        {
            &[
                "config",
                "--local",
                "--no-includes",
                "--get-all",
                "remote.origin.url",
            ]
        } else {
            &["remote", "get-url", "origin"]
        };
        let output = git::git(&path).args(args).output()?;
        let remote = std::str::from_utf8(&output.stdout)
            .ok()
            .filter(|_| output.status.success())
            .ok_or_else(|| invalid("Choose a checkout with a GitHub origin"))?;
        let target = Self::from_origin(remote.trim_end_matches(['\r', '\n']), account)?;
        let account = named.map(|(name, r)| (name, Credential::from_refs(&r)));
        let token = token(account.as_ref().map(|(_, c)| c))?;
        Ok(Selection {
            target,
            token,
            account,
        })
    }
}
pub(super) fn token(key: Option<&Credential>) -> io::Result<Option<String>> {
    match key {
        Some(Credential::Variable(key)) => crate::accounts::required(key).map(Some),
        Some(Credential::Login(login)) => login.token().map(Some),
        None => Ok(["GH_TOKEN", "GITHUB_TOKEN"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|s| !s.is_empty()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enterprise_account_pins_authority_with_distinct_clone_and_api_ports() {
        let account: References = serde_json::from_value(serde_json::json!({"githubHost":"GHE.example:8443","githubLogHost":"logs.example:9443","tokenEnv":"GH_TEST"})).unwrap();
        for remote in [
            "https://ghe.example:8443/Owner/Test.git",
            "ssh://git@ghe.example:2222/Owner/Test.git",
            "git@ghe.example:Owner/Test.git",
        ] {
            let target = Target::from_origin(remote, Some(&account)).unwrap();
            assert_eq!(target.web, "https://ghe.example:8443");
            assert_eq!(
                target.base,
                "https://ghe.example:8443/api/v3/repos/owner/test"
            );
            assert_eq!(target.blob.as_deref(), Some("https://logs.example:9443"));
            assert!(Target::from_origin(remote, None).is_err());
        }
        for remote in [
            "https://ghe.example/owner/test",
            "https://user@ghe.example:8443/owner/test",
            "https://ghe.example:8443/other/../owner/test",
            "https://ghe.example:8443/owner%2ftest",
            "https://github.com/owner/test",
            "file:///owner/test",
            "git@ghe.example.invalid:owner/test",
        ] {
            assert!(
                Target::from_origin(remote, Some(&account)).is_err(),
                "{remote}"
            );
        }
        let public = Target::from_origin("git@github.com:Owner/Test.git", None).unwrap();
        assert_eq!(public.base, "https://api.github.com/repos/owner/test");
        assert!(public.blob.is_none());
    }
}
