//! Select a GitHub API destination only after the HTTPS authority in the selected account matches the checkout.
use super::remote::{addresses, name_on};
use crate::{
    accounts::{Access, References, Service},
    api::https_authority,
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
    /// A GitHub.com repository whose address and token were read already.
    pub(super) fn public(base: String, slug: String, token: Option<String>) -> Self {
        let target = Target {
            base,
            web: PUBLIC.into(),
            slug,
            blob: None,
        };
        Self {
            target,
            token,
            account: None,
        }
    }
    /// Whether this was made with the account and token of `access`.
    pub(super) fn used(&self, access: &Access) -> bool {
        let named =
            |(name, refs): &(String, References)| (name.clone(), Credential::from_refs(refs));
        self.account == access.account.as_ref().map(named) && self.token == access.token
    }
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
        let repo = name_on(&origin, remote)
            .ok_or_else(|| {
                invalid(
                    "The checkout remote must match the selected GitHub host and repository path",
                )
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
        Self::for_remote(path, "origin")
    }

    pub(super) fn for_remote(path: &Path, name: &str) -> io::Result<Selection> {
        let named = crate::accounts::selected_with_name(Service::Github, path)?;
        let account = named.as_ref().map(|(_, refs)| refs);
        let target = Self::from_checkout(path, name, account)?;
        let account = named.map(|(name, r)| (name, Credential::from_refs(&r)));
        let token = token(account.as_ref().map(|(_, c)| c))?;
        Ok(Selection {
            target,
            token,
            account,
        })
    }
    pub(super) fn from_checkout(
        path: &Path,
        name: &str,
        account: Option<&References>,
    ) -> io::Result<Self> {
        let path = canonical_path(path)?;
        let missing = || invalid(format!("Choose a checkout with a GitHub {name} remote."));
        if account.is_some_and(|a| a.github_host.is_some()) {
            let mut target = Err(missing());
            for address in addresses(&path, name)? {
                target = Self::from_origin(&address, account);
                if target.is_ok() {
                    break;
                }
            }
            return target;
        }
        let output = git::git(&path).args(["remote", "get-url", name]).output()?;
        let remote = std::str::from_utf8(&output.stdout)
            .ok()
            .filter(|_| output.status.success())
            .ok_or_else(missing)?;
        Self::from_origin(remote.trim_end_matches(['\r', '\n']), account)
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
    #[test]
    fn a_selection_is_only_used_by_the_account_and_token_it_was_made_with() {
        let refs = |key: &str| -> References {
            serde_json::from_value(serde_json::json!({"tokenEnv":key})).unwrap()
        };
        let mut selected = Selection::public(String::new(), String::new(), Some("one".into()));
        selected.account = Some(("work".into(), Credential::from_refs(&refs("GH_WORK"))));
        let access = |name: &str, key: &str, token: &str| Access {
            account: Some((name.into(), refs(key))),
            token: Some(token.into()),
        };
        assert!(selected.used(&access("work", "GH_WORK", "one")));
        for other in [
            access("home", "GH_WORK", "one"),
            access("work", "GH_HOME", "one"),
            access("work", "GH_WORK", "two"),
            Access::default(),
        ] {
            assert!(!selected.used(&other));
        }
    }
    #[test]
    fn remote_selection_uses_the_exact_configured_alias_without_falling_back_to_origin()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let git =
            |args: &[&str]| crate::git::checked(crate::git::git(tmp.path()).args(args).output()?);
        git(&["init", "-q", "-b", "main"])?;
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/owned/app.git",
        ])?;
        let resolve =
            |name: &str| Target::from_checkout(tmp.path(), name, None).map(|target| target.slug);
        assert_eq!(resolve("origin")?, "owned/app");
        assert!(resolve("upstream").is_err());
        git(&["remote", "add", "upstream", "git@github.com:Team/App.git"])?;
        assert_eq!(resolve("upstream")?, "team/app");
        let bound: References = serde_json::from_value(
            serde_json::json!({"githubHost":"github.com","tokenEnv":"TEST_NO_TOKEN_READ"}),
        )?;
        assert_eq!(
            Target::from_checkout(tmp.path(), "upstream", Some(&bound))?.slug,
            "team/app"
        );
        // Also at an address that Git puts another one in place of.
        git(&["config", "url.https://github.com/.insteadOf", "gh:"])?;
        git(&["remote", "set-url", "upstream", "gh:Team/Other.git"])?;
        assert_eq!(resolve("upstream")?, "team/other");
        assert_eq!(
            Target::from_checkout(tmp.path(), "upstream", Some(&bound))?.slug,
            "team/other"
        );
        git(&[
            "remote",
            "set-url",
            "upstream",
            "https://other.example.invalid/project/app",
        ])?;
        assert!(resolve("upstream").is_err());
        assert!(Target::from_checkout(tmp.path(), "upstream", Some(&bound)).is_err());
        assert_eq!(resolve("origin")?, "owned/app");
        Ok(())
    }
}
