//! Collect local evidence using the already pinned Git repository and file capabilities.
use super::*;
use orca_workspace::index::{local_files::at_risk_entries, status::rows};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
pub(super) struct Evidence {
    pub data: Value,
    pub clean: Option<bool>,
    pub reasons: Vec<&'static str>,
    pub blockers: Vec<&'static str>,
}
impl Evidence {
    pub fn absent() -> Self {
        Self {
            data: json!({"clean":null,"upstreamAhead":null,"upstreamBehind":null,"checkedAt":null}),
            clean: None,
            reasons: Vec::new(),
            blockers: Vec::new(),
        }
    }
}
fn base(repo: &Repository, store: &Store, p: &Project) -> Option<git2::Oid> {
    let configured = store.repo_settings(&p.path).ok()?.base_ref;
    let exact = |name: &str| {
        repo.find_reference(name)
            .ok()?
            .peel_to_commit()
            .ok()
            .map(|c| c.id())
    };
    if let Some(name) = configured {
        if name.starts_with("refs/") {
            return exact(&name);
        }
        return exact(&format!("refs/heads/{name}"))
            .or_else(|| exact(&format!("refs/remotes/{name}")));
    }
    exact("refs/remotes/origin/HEAD")
        .or_else(|| exact("refs/heads/main"))
        .or_else(|| exact("refs/heads/master"))
}
// The checkout's HEAD reflog records local use independently of the shared commit author date.
pub(super) fn lifetime(pin: &Pinned) -> Option<(u64, u64)> {
    let repo = pin.repository().ok()?;
    let log = repo.reflog("HEAD").ok()?;
    let stamp = |i| {
        log.get(i)
            .map(|r| (r.committer().when().seconds().max(0) as u64).saturating_mul(1000))
    };
    Some((stamp(log.len().checked_sub(1)?)?, stamp(0)?))
}
pub(super) fn git(
    grants: &Grants,
    choice: &Choice,
    pin: &Pinned,
    store: &Store,
    nested: &[PathBuf],
    at: u64,
) -> Result<Evidence, Fault> {
    let repo = pin.repository()?;
    let mut e = Evidence::absent();
    let mut restricted = nested
        .iter()
        .map(|p| super::super::identity(p))
        .collect::<Result<Vec<_>, _>>()?;
    let whole = grants
        .list
        .iter()
        .find(|g| g.share().path == choice.project.path && g.share().path != pin.share.path);
    let other = if let Some(main) = whole {
        let (_, _, excluded) = main.current(store)?;
        for path in excluded {
            restricted.push(super::super::identity(&path)?);
        }
        Some((&*main.share().path, &main.share().root))
    } else {
        None
    };
    let visible = |name: &str| {
        super::super::status::visible(
            &pin.share.path,
            name,
            nested,
            &restricted,
            &grants.protected,
        )
    };
    let info = rows(&repo, true, visible).map_err(|_| BAD)?;
    let head = repo
        .head()
        .map_err(|_| BAD)?
        .peel_to_commit()
        .map_err(|_| BAD)?
        .id();
    if info["head"].as_str() != Some(&head.to_string()) {
        return Err(BAD);
    }
    let unknown = info["readError"].is_string()
        || info["didHitLimit"] == true
        || !nested.is_empty()
        || repo
            .index()
            .map_err(|_| BAD)?
            .iter()
            .any(|entry| entry.mode == 0o160000);
    let dirty = !info["entries"].as_array().ok_or(BAD)?.is_empty()
        || repo.state() != git2::RepositoryState::Clean;
    e.clean = if unknown { None } else { Some(!dirty) };
    if dirty {
        e.blockers.push("dirty-files");
    }
    if unknown {
        e.blockers.push("git-status-error");
    }
    let tracking = &info["upstreamStatus"];
    let (ahead, behind) = if tracking["hasUpstream"] == true {
        (tracking["ahead"].as_u64(), tracking["behind"].as_u64())
    } else {
        (None, None)
    };
    e.data = json!({"clean":e.clean,"checkedAt":at,"upstreamAhead":ahead,"upstreamBehind":behind});
    let branch_base = base(&repo, store, &choice.project);
    if let Some(base) = branch_base {
        let (unique, _) = repo.graph_ahead_behind(head, base).map_err(|_| BAD)?;
        let landed = unique == 0 || super::super::upstream::landed(&repo, head, base)?;
        e.data["merge"] = json!({"aheadOfDefault":unique,"headInDefaultBranch":landed});
        if unique == 0 {
            e.reasons.push("unchanged");
        } else if landed {
            e.reasons.push("merged");
        }
        if !landed && (ahead.unwrap_or(1) > 0) {
            e.blockers.push("unpushed-commits");
        }
    } else {
        e.blockers.push("unknown-base");
        if ahead.is_some_and(|n| n > 0) {
            e.blockers.push("unpushed-commits");
        }
    }
    let paths = info["ignoredPaths"].as_array().ok_or(BAD)?;
    let allowed = |dir: &cap_std::fs::Dir| {
        let id = Handle::from_file(dir.try_clone()?.into_std_file())?;
        Ok(!restricted.contains(&id) && !grants.protected.contains(&id))
    };
    let risk = at_risk_entries(
        (&pin.share.path, &pin.share.root),
        other,
        paths.iter().filter_map(Value::as_str),
        !unknown,
        &allowed,
    )
    .map_err(|_| BAD)?;
    if !risk.complete || risk.count > 0 {
        e.blockers.push("ignored-files");
    }
    e.data["atRiskLocalFiles"] = json!({"count":risk.count,"samplePaths":risk.sample_paths.into_iter().take(3).collect::<Vec<_>>(),"complete":risk.complete});
    if pin
        .repository()?
        .head()
        .map_err(|_| BAD)?
        .peel_to_commit()
        .map_err(|_| BAD)?
        .id()
        != head
    {
        return Err(BAD);
    }
    if let Some(main) = whole {
        main.current(store)?;
    }
    Ok(e)
}
