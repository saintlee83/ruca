//! Resolve checks only after the HTTPS authority in the selected account matches the checkout.
use super::super::{remote_slug, slug};
use crate::{
    accounts::{References, Service},
    api::https_authority,
    canonical_path, git, invalid,
};
use std::{io, path::Path};

pub(super) const PUBLIC: &str = "https://github.com";

#[derive(PartialEq, Eq)]
pub(super) struct Target {
    pub base: String,
    pub web: String,
    pub slug: String,
    pub blob: Option<String>,
}
impl Target {
    pub fn from_origin(remote: &str, account: Option<&References>) -> io::Result<Self> {
        let web = https_authority(
            account
                .and_then(|a| a.github_host.as_deref())
                .unwrap_or("github.com"),
        )?
        .origin()
        .ascii_serialization();
        let repo = if web == PUBLIC {
            slug(remote)
        } else {
            remote
                .strip_prefix("https://")
                .and_then(|s| s.split_once('/'))
                .and_then(|(authority, path)| {
                    (https_authority(authority)
                        .ok()?
                        .origin()
                        .ascii_serialization()
                        == web)
                        .then(|| remote_slug(path))
                        .flatten()
                })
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
        let account = crate::accounts::selected(Service::Github, path)?;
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
        let target = Self::from_origin(remote.trim_end_matches(['\r', '\n']), account.as_ref())?;
        let token = token(account.as_ref().map(|a| a.token_env.as_str()))?;
        Ok((target, token))
    }
}
pub(super) fn token(key: Option<&str>) -> io::Result<Option<String>> {
    match key {
        Some(key) => crate::accounts::required(key).map(Some),
        None => Ok(["GH_TOKEN", "GITHUB_TOKEN"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|s| !s.is_empty()))),
    }
}
