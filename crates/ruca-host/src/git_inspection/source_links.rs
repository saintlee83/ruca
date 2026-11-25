//! Produce web links from the selected checkout's direct fetch origin.
use super::{Answer, BAD, DENIED, Fault, Grants, INVALID, LARGE, current, head_id, oid, path};
use cap_std::fs::Dir;
use git2::{ConfigLevel, Oid, Repository};
use ruca_workspace::index::hosted::{self, Remote};
use ruca_workspace::{Store, repo_hooks::read_single_config};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

// Include files and global config belong to the Git user's other contexts.
fn direct_entries(
    repo: &Repository,
    common: &Dir,
    pattern: &str,
    mut read: impl FnMut(&str, &str) -> Result<(), Fault>,
) -> Result<(), Fault> {
    let snapshot = || {
        read_single_config(common, "config", 1024 * 1024)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)
    };
    let before = snapshot()?;
    let config = repo
        .config()
        .and_then(|cfg| cfg.open_level(ConfigLevel::Local))
        .map_err(|_| DENIED)?;
    let mut entries = config.entries(Some(pattern)).map_err(|_| DENIED)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|_| DENIED)?;
        if entry.include_depth() == 0 {
            let key = std::str::from_utf8(entry.name_bytes()).map_err(|_| DENIED)?;
            let value = std::str::from_utf8(entry.value_bytes()).map_err(|_| DENIED)?;
            read(key, value)?;
        }
    }
    if before != snapshot()? {
        return Err(DENIED);
    }
    Ok(())
}

pub(crate) fn direct_origin(repo: &Repository, common: &Dir) -> Result<Option<String>, Fault> {
    remote_url(repo, common, "^remote\\.origin\\.url$")
}
pub(crate) fn direct_upstream(repo: &Repository, common: &Dir) -> Result<Option<String>, Fault> {
    remote_url(repo, common, "^remote\\.upstream\\.url$")
}
fn remote_url(repo: &Repository, common: &Dir, pattern: &str) -> Result<Option<String>, Fault> {
    let mut url = None;
    direct_entries(repo, common, pattern, |_, value| {
        if url.replace(value.to_owned()).is_some() {
            return Err(DENIED);
        }
        Ok(())
    })?;
    Ok(url)
}

fn file_target(repo: &Repository, common: &Dir) -> Result<Option<(Remote, String)>, Fault> {
    let current_branch = current(repo)?;
    let branch = current_branch.as_ref().map(|s| format!("branch.{s}."));
    let (mut tracking_remote, mut tracking_branch) = (String::new(), String::new());
    let mut settings = BTreeMap::<String, (Option<String>, Vec<String>)>::new();
    direct_entries(
        repo,
        common,
        r"^(remote\..*\.(url|fetch)|branch\..*\.(merge|remote))$",
        |key, value| {
            if let Some((name, field)) =
                key.strip_prefix("remote.").and_then(|s| s.rsplit_once('.'))
            {
                if name.len() > 1024 || value.len() > 8192 {
                    return Err(LARGE);
                }
                let (url, specs) = settings.entry(name.to_owned()).or_default();
                match field {
                    "url" if url.replace(value.to_owned()).is_some() => return Err(DENIED),
                    "fetch" if specs.len() >= 128 => return Err(LARGE),
                    "fetch" => specs.push(value.to_owned()),
                    _ => (),
                }
                if settings.len() > 64 {
                    return Err(LARGE);
                }
            } else if let Some(setting) =
                branch.as_ref().and_then(|prefix| key.strip_prefix(prefix))
            {
                match setting {
                    "remote" => tracking_remote = value.to_owned(),
                    "merge" => tracking_branch = value.to_owned(),
                    _ => (),
                }
            }
            Ok(())
        },
    )?;
    let remotes: Vec<_> = settings
        .into_iter()
        .map(|(name, (url, specs))| Remote::new(name, url.as_deref().unwrap_or(""), specs))
        .collect();
    let head = head_id(repo)?;
    let mut refs = BTreeMap::new();
    let mut containing = Vec::new();
    let mut cached = HashMap::<Oid, bool>::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut walked = 0;
    for entry in repo.references().map_err(|_| BAD)? {
        if refs.len() >= 5000 || Instant::now() > deadline {
            return Err(LARGE);
        }
        let entry = entry.map_err(|_| BAD)?;
        let name = entry.name().map_err(|_| BAD)?;
        let sym = entry.symbolic_target().map_err(|_| BAD)?;
        refs.insert(name.to_owned(), sym.map(str::to_owned));
        if sym.is_some() || hosted::source(&remotes, name).is_none() {
            continue;
        }
        let Some(head) = head else {
            continue;
        };
        let Ok(tip) = entry.peel_to_commit() else {
            continue;
        };
        let tip = tip.id();
        let found = if let Some(found) = cached.get(&tip) {
            *found
        } else if tip == head {
            true
        } else {
            let mut walk = repo.revwalk().map_err(|_| BAD)?;
            walk.push(tip).map_err(|_| BAD)?;
            let mut found = false;
            for oid in walk {
                walked += 1;
                if walked > 50000 || Instant::now() > deadline {
                    return Err(LARGE);
                }
                let id = oid.map_err(|_| BAD)?;
                if id == head || cached.get(&id) == Some(&true) {
                    found = true;
                    break;
                }
            }
            found
        };
        cached.insert(tip, found);
        if found {
            containing.push(name.to_owned());
        }
    }
    let tracking = if let Some(branch) = &current_branch {
        repo.branch_upstream_name(&format!("refs/heads/{branch}"))
            .ok()
            .and_then(|buf| buf.as_str().ok().map(str::to_owned))
            .filter(|name| {
                hosted::source(&remotes, name).is_some_and(|(r, b)| {
                    r.name == tracking_remote
                        && tracking_branch.strip_prefix("refs/heads/") == Some(b.as_str())
                })
            })
    } else {
        None
    };
    if head != head_id(repo)? || current_branch != current(repo)? {
        return Err(BAD);
    }
    let head = head.map(|id| id.to_string());
    Ok(hosted::select_file_target(
        remotes,
        (tracking.as_deref().unwrap_or(""), &tracking_remote),
        head.as_deref(),
        &containing,
        |name| {
            refs.get(name).is_some_and(|target| {
                target
                    .as_ref()
                    .is_none_or(|target| refs.contains_key(target))
            })
        },
        |name| {
            refs.get(&format!("refs/remotes/{name}/HEAD"))
                .cloned()
                .flatten()
        },
    ))
}

impl Grants {
    pub fn source_link(&self, store: &Store, method: &str, params: &Value) -> Answer {
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let pin = self
            .0
            .iter()
            .find(|pin| pin.share.matches(selector))
            .ok_or(DENIED)?;
        pin.share.active(store)?;
        let repo = pin.repository()?;
        let common = Dir::from_std_file(pin.common.as_file().try_clone().map_err(|_| BAD)?);
        let result = if method == "git.remoteCommitUrl" {
            let sha = params["sha"].as_str().ok_or(INVALID)?;
            oid(&repo, sha)?;
            let origin = direct_origin(&repo, &common)?;
            hosted::format_commit_url(origin.as_deref(), sha).map_err(|_| INVALID)?
        } else {
            let relative = params["relativePath"]
                .as_str()
                .ok_or(INVALID)?
                .replace('\\', "/");
            path(&relative)?;
            if relative.chars().any(char::is_control) {
                return Err(INVALID);
            }
            let number = |v: &Value| {
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or(INVALID)
            };
            let line = number(&params["line"])?;
            let end = params.get("endLine").map(number).transpose()?;
            let target = file_target(&repo, &common)?;
            hosted::file_url_with_target(&relative, line, end, || Ok(target))
                .map_err(|_| INVALID)?
        };
        pin.share.active(store)?;
        pin.repository()?;
        Ok(json!(result))
    }
}

pub(crate) fn origin_upstream(
    repo: &Repository,
    common: &Dir,
    branch: &str,
) -> Result<bool, Fault> {
    // Branch names may contain regular expression syntax. Only compare full config keys literally.
    let mut remote = None;
    let mut merge = None;
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    direct_entries(repo, common, "^branch\\..*\\.(remote|merge)$", |k, v| {
        if k == remote_key && remote.replace(v.to_owned()).is_some()
            || k == merge_key && merge.replace(v.to_owned()).is_some()
        {
            return Err(DENIED);
        }
        Ok(())
    })?;
    Ok(remote.as_deref() == Some("origin")
        && merge.as_deref() == Some(&format!("refs/heads/{branch}")))
}
