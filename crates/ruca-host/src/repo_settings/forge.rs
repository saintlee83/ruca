//! Separate grants for provider detection and GitHub issue routing. These
//! queries use the named primary checkout and require no forge account.
mod remote;
use super::{DENIED, Fault, Grant, Grants, INVALID, Root, State};
use anyhow::{Result, ensure};
use git2::ConfigLevel;
use ring::digest::{SHA256, digest};
use ruca_workspace::{Store, repo_hooks::read_single_config};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const AMBIGUOUS: Fault = (
    "forge_remote_unavailable",
    "Choose direct, unambiguous fetch URLs in the registered repository",
);
const CONFIG_LIMIT: usize = 1024 * 1024;
const KEYS: &str = concat!(
    r"^(remote\..*\.(url|vcs|pushurl|fetch)|include\.path|includeif\..*\.path|",
    r"url\..*\.(insteadof|pushinsteadof)|extensions\.worktreeconfig)$",
);

// Bind the interpreted identities as well as the raw file. A temporary config
// change during libgit2's read must not return a different project's name.
struct Approval {
    config: [u8; 32],
    identities: Result<remote::Sources, Fault>,
}

struct Selection {
    projects: Grants,
    approved: BTreeMap<PathBuf, Approval>,
}

pub(crate) struct Access {
    providers: Selection,
    issues: Selection,
}

fn fingerprint(grant: &Grant) -> Result<[u8; 32], Fault> {
    let Root::Git(pin) = &grant.root else {
        return Err(DENIED);
    };
    let admin = pin.admin_dir()?;
    let raw = read_single_config(&admin, "config", CONFIG_LIMIT)
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    digest(&SHA256, raw.as_bytes())
        .as_ref()
        .try_into()
        .map_err(|_| DENIED)
}

fn sources(grant: &Grant, store: &Store) -> Result<remote::Sources, Fault> {
    let (State::Ready(Some(repo)), Root::Git(pin)) = (grant.active(store)?, &grant.root) else {
        return Err(DENIED);
    };
    let admin = pin.admin_dir()?;
    if !matches!(admin.symlink_metadata("config.worktree"), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(AMBIGUOUS);
    }
    let local = repo
        .config()
        .and_then(|cfg| cfg.open_level(ConfigLevel::Local))
        .map_err(|_| AMBIGUOUS)?;
    let mut entries = local.entries(Some(KEYS)).map_err(|_| AMBIGUOUS)?;
    let mut remotes: BTreeMap<String, Option<String>> = BTreeMap::new();
    while let Some(entry) = entries.next() {
        let item = entry.map_err(|_| AMBIGUOUS)?;
        let key = std::str::from_utf8(item.name_bytes()).map_err(|_| AMBIGUOUS)?;
        let (name, field) = key
            .strip_prefix("remote.")
            .and_then(|k| k.rsplit_once('.'))
            .ok_or(AMBIGUOUS)?;
        if item.include_depth() != 0
            || field == "vcs"
            || name.is_empty()
            || name.len() > 256
            || name.chars().any(|c| c.is_control() || c.is_whitespace())
            || remotes.len() >= 64 && !remotes.contains_key(name)
        {
            return Err(AMBIGUOUS);
        }
        let target = remotes.entry(name.to_owned()).or_default();
        if field == "url" {
            let url = std::str::from_utf8(item.value_bytes()).map_err(|_| AMBIGUOUS)?;
            if url.is_empty() || url.len() > 8192 || target.replace(url.to_owned()).is_some() {
                return Err(AMBIGUOUS);
            }
        }
    }
    // A push destination never supplies the fetch identity.
    let direct = remotes
        .into_iter()
        .map(|(name, url)| Ok((name, url.ok_or(AMBIGUOUS)?)))
        .collect::<Result<_, Fault>>()?;
    remote::Sources::read(direct)
}

fn snapshot(grant: &Grant, store: &Store, previous: Option<&Approval>) -> Result<Approval, Fault> {
    let config = fingerprint(grant)?;
    if previous.is_some_and(|p| p.config != config) {
        return Err(DENIED);
    }
    let identities = sources(grant, store);
    if matches!(identities, Err(DENIED))
        || previous.is_some_and(|p| p.identities != identities)
        || !matches!(grant.active(store)?, State::Ready(Some(_)))
        || fingerprint(grant)? != config
    {
        return Err(DENIED);
    }
    Ok(Approval { config, identities })
}

impl Selection {
    fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            paths.len() <= 128,
            "Share at most 128 repositories per forge lookup"
        );
        let projects = Grants::open(store, paths, credentials)?;
        ensure!(
            projects.only_git(),
            "Choose a registered primary Git repository"
        );
        let mut approved = BTreeMap::new();
        for grant in &projects.0 {
            let binding = snapshot(grant, store, None).map_err(|_| {
                anyhow::anyhow!("Choose a repository with a regular local Git configuration")
            })?;
            approved.insert(grant.project.path.clone(), binding);
        }
        Ok(Self { projects, approved })
    }
    fn read(&self, store: &Store, p: &Value) -> Result<remote::Sources, Fault> {
        let grant = self.projects.select(store, p)?;
        let _guard = store
            .hold_repo_settings_grant(&grant.project, &grant.registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let binding = self.approved.get(&grant.project.path).ok_or(DENIED)?;
        snapshot(grant, store, Some(binding))?.identities
    }
}

impl Access {
    pub(crate) fn open(
        store: &Store,
        providers: &[PathBuf],
        issues: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        Ok(Self {
            providers: Selection::open(store, providers, credentials)?,
            issues: Selection::open(store, issues, credentials)?,
        })
    }
    pub(crate) fn providers_enabled(&self) -> bool {
        self.providers.projects.is_enabled()
    }
    pub(crate) fn issues_enabled(&self) -> bool {
        self.issues.projects.is_enabled()
    }
    pub(crate) fn query(&self, store: &Store, method: &str, p: &Value) -> Result<Value, Fault> {
        let fields = p.as_object().ok_or(INVALID)?;
        if !fields.get("repo").is_some_and(Value::is_string) {
            return Err(INVALID);
        }
        match method {
            "hostedReview.detectProvider" if fields.len() == 1 => {
                Ok(self.providers.read(store, p)?.provider())
            }
            "github.repoIssueSource" => {
                if fields
                    .keys()
                    .any(|k| !matches!(k.as_str(), "repo" | "repoHostId" | "preference"))
                {
                    return Err(INVALID);
                }
                if fields.get("repoHostId").is_some_and(|host| host != "local") {
                    return Err(DENIED);
                }
                let preference = match fields.get("preference") {
                    None => "auto",
                    Some(value) => value
                        .as_str()
                        .filter(|v| matches!(*v, "auto" | "origin" | "upstream"))
                        .ok_or(INVALID)?,
                };
                Ok(self.issues.read(store, p)?.issues(preference))
            }
            _ => Err(INVALID),
        }
    }
}
