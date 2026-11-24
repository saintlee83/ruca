//! Worktree-local inspection. Submodule objects and main-checkout file comparisons have distinct grants.
use super::{
    Answer, BAD, DENIED, Grants, INVALID, Pinned, compare, directory, head_id, identity, local_odb,
    open, path, reject_link, status,
};
use crate::{
    files::SearchGrants,
    shares::{Fault, Shares},
};
use anyhow::{anyhow, ensure};
use git2::{ObjectType, Oid, Repository, StatusOptions};
use orca_workspace::{Store, canonical_path, index::local_files::at_risk_entries};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

pub(super) fn risk(
    store: &Store,
    pin: &Pinned,
    repo: &Repository,
    p: &Value,
    files: [&Shares; 2],
    search: &SearchGrants,
) -> Answer {
    if p.as_object().is_none_or(|o| o.len() != 1) {
        return Err(INVALID);
    }
    let approved = |path: &Path| {
        files
            .iter()
            .flat_map(|g| &g.0)
            .find(|s| s.path == path && search.allowed.contains(&s.id))
            .ok_or(DENIED)
    };
    let work = approved(&pin.share.path)?;
    let main = approved(&pin.share.project)?;
    let blocked = || {
        let mut roots = work.active(store)?.1;
        if main.path != work.path {
            roots.extend(main.active(store)?.1);
        }
        roots.sort();
        roots.dedup();
        roots
            .iter()
            .map(|p| identity(p))
            .collect::<Result<Vec<_>, _>>()
    };
    let restricted = blocked()?;
    let allowed = |dir: &cap_std::fs::Dir| {
        let id = Handle::from_file(dir.try_clone()?.into_std_file())?;
        Ok(!restricted.contains(&id) && !search.protected.contains(&id))
    };
    let mut options = StatusOptions::new();
    options
        .include_ignored(true)
        .recurse_ignored_dirs(false)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .exclude_submodules(true)
        .update_index(false);
    let statuses = repo.statuses(Some(&mut options)).map_err(|_| BAD)?;
    let mut paths = Vec::new();
    let mut complete = true;
    for entry in statuses.iter().filter(|row| row.status().is_ignored()) {
        if paths.len() >= 5000 {
            complete = false;
            break;
        }
        match entry.path() {
            Ok(path) => paths.push(path.to_owned()),
            Err(_) => complete = false,
        }
    }
    let result = at_risk_entries(
        (&work.path, &work.root),
        (work.path != main.path).then_some((&main.path, &main.root)),
        paths.iter().map(String::as_str),
        complete,
        &allowed,
    )
    .map_err(|_| BAD)?;
    if blocked()? != restricted {
        return Err(DENIED);
    }
    Ok(json!(result))
}

pub(super) struct Submodule {
    relative: PathBuf,
    work: Handle,
    admin: Handle,
    objects: Handle,
    protected: Vec<Handle>,
}

fn gitlinks(repo: &Repository, path: &Path) -> Result<(Option<Oid>, Option<Oid>), Fault> {
    let index = repo
        .index()
        .map_err(|_| BAD)?
        .get_path(path, 0)
        .filter(|e| e.mode == 0o160000)
        .map(|e| e.id);
    let head = head_id(repo)?
        .map(|oid| repo.find_commit(oid).and_then(|c| c.tree()))
        .transpose()
        .map_err(|_| BAD)?;
    let committed = match head.as_ref().map(|t| t.get_path(path)) {
        Some(Ok(e)) if e.kind() == Some(ObjectType::Commit) => Some(e.id()),
        Some(Err(e)) if e.code() != git2::ErrorCode::NotFound => return Err(BAD),
        _ => None,
    };
    if index.is_none() && committed.is_none() {
        return Err(DENIED);
    }
    Ok((committed, index))
}

fn child(
    parent: &Pinned,
    rel: &Path,
    nested: &[PathBuf],
    protected: &[Handle],
) -> Result<(Repository, Handle, Handle, Handle), Fault> {
    let parent_repo = parent.repository()?;
    gitlinks(&parent_repo, rel)?;
    let blocked = nested
        .iter()
        .map(|p| identity(p))
        .collect::<Result<Vec<_>, _>>()?;
    let _dir =
        orca_workspace::index::status::gitlinks::select_dir(&parent.share.root, rel, |dir| {
            dir.try_clone()
                .ok()
                .and_then(|d| Handle::from_file(d.into_std_file()).ok())
                .is_some_and(|id| !blocked.contains(&id) && !protected.contains(&id))
        })
        .map_err(|_| DENIED)?;
    let root = parent.share.path.join(rel);
    if canonical_path(&root).map_err(|_| DENIED)? != root {
        return Err(DENIED);
    }
    let marker = root.join(".git");
    let meta = fs::symlink_metadata(&marker).map_err(|_| DENIED)?;
    if !(meta.is_dir() || meta.is_file()) {
        return Err(DENIED);
    }
    reject_link(&marker)?;
    let repo = open(&root)?;
    let work = directory(&root)?;
    if directory(repo.workdir().ok_or(DENIED)?)? != work {
        return Err(DENIED);
    }
    let admin_path = canonical_path(repo.path()).map_err(|_| DENIED)?;
    if admin_path != repo.path()
        || canonical_path(repo.commondir()).map_err(|_| DENIED)? != admin_path
        || !(admin_path == marker
            || [parent_repo.path(), parent_repo.commondir()]
                .iter()
                .any(|a| admin_path.starts_with(a.join("modules"))))
    {
        return Err(DENIED);
    }
    let admin = directory(&admin_path)?;
    for name in [
        "HEAD",
        "index",
        "config",
        "config.worktree",
        "commondir",
        "gitdir",
        "packed-refs",
        "refs",
    ] {
        reject_link(&admin_path.join(name))?;
    }
    let objects = admin_path.join("objects");
    let odb = directory(&objects)?;
    local_odb(&objects)?;
    Ok((repo, work, admin, odb))
}

impl Grants {
    pub(crate) fn allow_submodules(
        &mut self,
        store: &Store,
        selected: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<()> {
        for requested in selected {
            let root = canonical_path(requested)?;
            let parent = self
                .0
                .iter_mut()
                .filter(|g| root != g.share.path && root.starts_with(&g.share.path))
                .max_by_key(|g| g.share.path.components().count())
                .ok_or_else(|| anyhow!("A submodule needs its registered --share-git parent"))?;
            let protected = crate::files::validate_edits(
                std::slice::from_ref(&parent.share),
                store,
                credentials,
            )?;
            let relative = root.strip_prefix(&parent.share.path)?.to_path_buf();
            let name = relative
                .to_str()
                .ok_or_else(|| anyhow!("Expected a UTF-8 submodule path"))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            ensure!(
                !name.starts_with('-') && path(&name).is_ok(),
                "Choose a literal submodule path"
            );
            let nested = parent
                .share
                .active(store)
                .map_err(|_| anyhow!("Inactive submodule parent"))?
                .1;
            let (_, work, admin, objects) =
                child(parent, &relative, &nested, &protected).map_err(|_| {
                    anyhow!("Choose an initialized local gitlink with its own object database")
                })?;
            parent.submodules.push(Submodule {
                relative,
                work,
                admin,
                objects,
                protected,
            });
        }
        Ok(())
    }
}

impl Submodule {
    fn open(&self, parent: &Pinned, store: &Store) -> Result<(Repository, Vec<PathBuf>), Fault> {
        let nested = parent.share.active(store)?.1;
        let (repo, work, admin, objects) = child(parent, &self.relative, &nested, &self.protected)?;
        if work != self.work || admin != self.admin || objects != self.objects {
            return Err(DENIED);
        }
        Ok((repo, nested))
    }
}

pub(super) fn parent_rows(
    store: &Store,
    parent: &Pinned,
    repo: &Repository,
    view: &mut Value,
    stats: bool,
    base: Option<&str>,
) -> Result<(), Fault> {
    use orca_workspace::index::status::gitlinks as links;
    if parent.submodules.is_empty() || view["didHitLimit"] == true {
        return Ok(());
    }
    let mut rules = None;
    let mut additional = Vec::new();
    let mut seen = HashSet::new();
    let mut observed = Vec::new();
    for grant in &parent.submodules {
        if !seen.insert(&grant.relative) {
            continue;
        }
        let (module, nested) = match grant.open(parent, store) {
            Ok(v) => v,
            Err(DENIED) => continue,
            Err(e) => return Err(e),
        };
        let name = grant
            .relative
            .to_str()
            .ok_or(BAD)?
            .replace(std::path::MAIN_SEPARATOR, "/");
        let root = module.workdir().ok_or(DENIED)?;
        let blocked = nested
            .iter()
            .map(|p| identity(p))
            .collect::<Result<Vec<_>, _>>()?;
        let visible = |name: &str| status::visible(root, name, &nested, &blocked, &grant.protected);
        let before = links::pointers(repo, &grant.relative).map_err(|_| BAD)?;
        let tip = head_id(&module)?;
        let policy = rules
            .get_or_insert_with(|| links::Rules::read(&parent.share.root, repo))
            .as_ref()
            .map_err(|_| BAD)?;
        let rows = links::entries(repo, &name, &module, policy, before, visible, stats)
            .map_err(|_| BAD)?;
        observed.push((grant, before, tip, nested));
        additional.extend(rows);
    }
    for (grant, before, tip, nested) in observed {
        let (after, now) = grant.open(parent, store)?;
        if nested != now
            || tip != head_id(&after)?
            || before != links::pointers(&parent.repository()?, &grant.relative).map_err(|_| BAD)?
        {
            return Err(DENIED);
        }
    }
    links::append(repo, view, additional, base).map_err(|_| BAD)
}

pub(super) fn submodule(store: &Store, parent: &Pinned, repo: &Repository, p: &Value) -> Answer {
    if p.as_object().is_none_or(|o| {
        o.keys()
            .any(|k| !matches!(k.as_str(), "worktree" | "submodulePath" | "area"))
    }) {
        return Err(INVALID);
    }
    let name = p["submodulePath"]
        .as_str()
        .filter(|s| !s.starts_with('-'))
        .ok_or(INVALID)?;
    let rel = path(name)?;
    let staged = match p.get("area") {
        None => false,
        Some(v) if v == "staged" => true,
        Some(v) if v == "unstaged" || v == "untracked" => false,
        _ => return Err(INVALID),
    };
    let grant = parent
        .submodules
        .iter()
        .find(|g| g.relative == rel)
        .ok_or(DENIED)?;
    let (module, nested) = grant.open(parent, store)?;
    let root = module.workdir().ok_or(DENIED)?;
    let (committed, index) = gitlinks(repo, rel)?;
    let (from, to) = if staged {
        (committed, index)
    } else {
        (index.or(committed), head_id(&module)?)
    };
    let mut result = if staged {
        json!({"entries":[],"conflictOperation":"unknown","didHitLimit":false,"statusLength":0})
    } else {
        status::status(&module, &json!({}), root, &nested, &grant.protected)?
    };
    if let (Some(a), Some(b)) = (from, to)
        && a != b
    {
        let blocked = nested
            .iter()
            .map(|p| identity(p))
            .collect::<Result<Vec<_>, _>>()?;
        let visible = |v: &Value| {
            v.as_str()
                .is_some_and(|s| status::visible(root, s, &nested, &blocked, &grant.protected))
        };
        let mut range = compare::entries(&module, Some(a), b)?;
        range.retain(|r| {
            visible(&r["path"]) && (!r["oldPath"].is_string() || visible(&r["oldPath"]))
        });
        for entry in &mut range {
            entry["area"] = "unstaged".into();
        }
        let previous = result["statusLength"].as_u64().unwrap_or_default() as usize;
        let original = result["entries"].as_array_mut().ok_or(BAD)?;
        let covered = range
            .iter()
            .filter_map(|r| r["path"].as_str().map(str::to_owned))
            .collect::<HashSet<_>>();
        original.retain(|r| r["path"].as_str().is_some_and(|p| !covered.contains(p)));
        range.append(original);
        result["statusLength"] = json!(previous.max(range.len()));
        result["entries"] = range.into();
    }
    // The upstream submodule RPC defaults to 1,000 entries and reports a limit only when reached.
    const SUBMODULE_LIMIT: usize = 1000;
    let previous_hit = result["didHitLimit"] == true;
    let rows = result["entries"].as_array_mut().ok_or(BAD)?;
    if previous_hit || rows.len() > SUBMODULE_LIMIT {
        rows.truncate(SUBMODULE_LIMIT);
        result["didHitLimit"] = true.into();
    } else if let Some(o) = result.as_object_mut() {
        o.remove("didHitLimit");
        o.remove("statusLength");
    }
    let (current, after) = grant.open(parent, store)?;
    if nested != after
        || gitlinks(&parent.repository()?, rel)? != (committed, index)
        || (!staged && head_id(&current)? != to)
    {
        return Err(DENIED);
    }
    Ok(result)
}
