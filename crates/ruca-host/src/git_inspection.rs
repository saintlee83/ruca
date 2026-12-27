//! Runtime-scoped Git inspection. No network transports, external diff tools or filters are registered.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod archive_worktree;
pub(crate) mod auto_name;
mod branch_create;
mod branch_switch;
pub(crate) mod task_folder;
pub(crate) use branch_switch::action::Grant as CommitAction;
pub(crate) use branch_switch::advance::Approvals as BranchAdvances;
pub(crate) mod new_worktree;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod retire_worktree;
pub(crate) use branch_create::{BRANCH_EXISTS, BranchWrites};
pub(crate) mod cleanup;
pub(crate) mod commit;
mod compare;
pub(crate) mod conflict;
pub(crate) mod discard;
pub(crate) mod drafts;
pub(crate) mod fetch;
mod history;
mod index_edit;
mod local;
pub(crate) mod local_base_sync;
mod lockfile;
mod objects;
pub(crate) mod sequence;
pub(crate) mod source_links;
mod status;
mod upstream;
use crate::shares::{DENIED, Fault, INVALID, Share, Shares};
use anyhow::{Result, ensure};
use git2::{BranchType, Oid, Repository, RepositoryOpenFlags};
use history::{Snapshot, history};
use objects::{blame, commit_diff};
use ruca_workspace::{ProjectKind, Store, canonical_path};
use same_file::Handle;
use serde_json::{Map, Value, json};
use status::status;
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
};

const BAD: Fault = (
    "git_unavailable",
    "Could not inspect the shared Git repository",
);
const LARGE: Fault = (
    "result_too_large",
    "Git inspection exceeds the remote size limit",
);
const MAX_BLOB: usize = ruca_workspace::index::committed::MAX_BLOB;
const MAX_ROWS: usize = 2000;
const MAX_REFS: usize = 1000;
type Answer = Result<Value, Fault>;
pub(super) struct Pinned {
    pub(super) share: Share,
    admin: Handle,
    common: Handle,
    objects: Handle,
    snapshots: std::sync::Mutex<VecDeque<Snapshot>>,
    submodules: Vec<local::Submodule>,
    reads: std::sync::OnceLock<Box<ruca_workspace::index::status::lines::Cache>>,
}
pub(super) struct Grants(Vec<Pinned>);

fn open(path: &Path) -> Result<Repository, Fault> {
    Repository::open_ext(
        path,
        RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&Path>(),
    )
    .map_err(|_| DENIED)
}
fn identity(p: &Path) -> Result<Handle, Fault> {
    Handle::from_path(p).map_err(|_| DENIED)
}
fn directory(p: &Path) -> Result<Handle, Fault> {
    if !fs::symlink_metadata(p).map_err(|_| DENIED)?.is_dir() {
        return Err(DENIED);
    }
    identity(p)
}
fn reject_link(p: &Path) -> Result<(), Fault> {
    match fs::symlink_metadata(p) {
        Ok(m) if !m.is_symlink() => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(DENIED),
    }
}
fn local_odb(objects: &Path) -> Result<(), Fault> {
    // Alternates and symlinked object / pack directories can address a different repository.
    match fs::symlink_metadata(objects.join("info/alternates")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err(DENIED),
    }
    for dir in [objects.to_owned(), objects.join("pack")] {
        let entries = match fs::read_dir(dir) {
            Ok(it) => it,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(DENIED),
        };
        for (i, entry) in entries.enumerate() {
            if i >= 8192 {
                return Err(LARGE);
            }
            if entry
                .and_then(|e| e.file_type())
                .map_err(|_| DENIED)?
                .is_symlink()
            {
                return Err(DENIED);
            }
        }
    }
    Ok(())
}
impl Pinned {
    pub(super) fn open(share: Share) -> Result<Self> {
        let r =
            open(&share.path).map_err(|_| anyhow::anyhow!("Could not open shared Git worktree"))?;
        let admin = r.path().to_owned();
        let common = canonical_path(r.commondir())?;
        ensure!(
            canonical_path(&admin)?.starts_with(&common),
            "Git worktree administration is outside its repository"
        );
        let pin = Pinned {
            admin: Handle::from_path(admin)?,
            common: Handle::from_path(&common)?,
            objects: Handle::from_path(common.join("objects"))?,
            snapshots: Default::default(),
            submodules: Vec::new(),
            reads: Default::default(),
            share,
        };
        pin.repository().map_err(|_| {
            anyhow::anyhow!(
                "Select a local Git repository with its own object database and .git directory"
            )
        })?;
        Ok(pin)
    }
    pub(super) fn common_dir(&self) -> Result<cap_std::fs::Dir, Fault> {
        Ok(cap_std::fs::Dir::from_std_file(
            self.common.as_file().try_clone().map_err(|_| DENIED)?,
        ))
    }
    pub(super) fn admin_dir(&self) -> Result<cap_std::fs::Dir, Fault> {
        Ok(cap_std::fs::Dir::from_std_file(
            self.admin.as_file().try_clone().map_err(|_| DENIED)?,
        ))
    }
    pub(super) fn hook_source(
        &self,
        repo: &Repository,
    ) -> Result<ruca_workspace::hook_inspection::source::LocalGit, Fault> {
        Ok(ruca_workspace::hook_inspection::source::LocalGit {
            admin: self.admin_dir()?,
            objects: cap_std::fs::Dir::from_std_file(
                self.objects.as_file().try_clone().map_err(|_| DENIED)?,
            ),
            format: repo.object_format(),
        })
    }
    pub(super) fn repository(&self) -> Result<Repository, Fault> {
        let r = open(&self.share.path)?;
        let work = r.workdir().ok_or(DENIED)?;
        let objects = r.commondir().join("objects");
        if identity(work)? != identity(&self.share.path)?
            || directory(r.path())? != self.admin
            || directory(r.commondir())? != self.common
            || directory(&ruca_workspace::git_folder(&self.share.project))? != self.common
            || directory(&objects)? != self.objects
        {
            return Err(DENIED);
        }
        for name in ["HEAD", "index", "commondir", "gitdir", "config.worktree"] {
            reject_link(&r.path().join(name))?;
        }
        for name in ["refs", "config", "packed-refs"] {
            reject_link(&r.commondir().join(name))?;
        }
        local_odb(&objects)?;
        Ok(r)
    }
}
impl Grants {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn open(store: &Store, paths: &[PathBuf]) -> Result<Self> {
        Self::from_shares(store, Shares::open(store, paths)?)
    }
    pub fn from_shares(store: &Store, shares: Shares) -> Result<Self> {
        let mut grants = Vec::new();
        for share in shares.0 {
            ensure!(
                store.get(&share.project)?.kind == ProjectKind::Git,
                "Choose a registered Git worktree"
            );
            grants.push(Pinned::open(share)?);
        }
        Ok(Self(grants))
    }
    pub fn query(
        &self,
        store: &Store,
        method: &str,
        p: &Value,
        file_grants: [&Shares; 2],
        search: &crate::files::SearchGrants,
    ) -> Answer {
        let selector = p["worktree"].as_str().ok_or(INVALID)?;
        let pin = self
            .0
            .iter()
            .find(|g| g.share.matches(selector))
            .ok_or(DENIED)?;
        let (_, nested) = pin.share.active(store)?;
        let repo = pin.repository()?;
        let result = match method {
            "git.atRiskLocalFiles" => local::risk(store, pin, &repo, p, file_grants, search),
            "git.submoduleStatus" => local::submodule(store, pin, &repo, p),
            "git.mutationInFlight" => {
                let active = ruca_workspace::index::activity::mutation_in_flight(
                    store.profile_dir(),
                    &pin.share.path,
                )
                .map_err(|_| BAD)?;
                Ok(json!({"inFlight": active}))
            }
            "git.conflictOperation" => Ok(json!(status::conflict_operation(&repo))),
            "git.status" => {
                let boolean = |key: &str| {
                    p.get(key)
                        .map(|v| v.as_bool().ok_or(INVALID))
                        .transpose()
                        .map(|v| v.unwrap_or(false))
                };
                let stats = boolean("includeLineStats")?;
                let reuse = boolean("reuseLineStats")?;
                boolean("includeIgnored")?;
                let refresh_tracking = boolean("bypassEffectiveUpstreamNegativeCache")?;
                let base = p
                    .get("branchLineTotalMergeBase")
                    .map(|v| {
                        v.as_str()
                            .filter(|s| ruca_workspace::index::status::lines::valid_base(s))
                            .ok_or(INVALID)
                    })
                    .transpose()?;
                let measure =
                    stats || ((reuse || base.is_some()) && p.get("includeLineStats").is_none());
                let prior = (!pin.submodules.is_empty())
                    .then(|| ruca_workspace::index::status::lines::snapshot(&repo));
                let mut view = if measure {
                    status::detailed(
                        store,
                        pin,
                        &repo,
                        p,
                        &nested,
                        status::FileScopes {
                            grants: file_grants,
                            search,
                        },
                    )
                } else {
                    status(&repo, p, &pin.share.path, &nested, &[])
                }?;
                if !view["readError"].is_string() {
                    local::parent_rows(store, pin, &repo, &mut view, measure)?;
                    if prior.transpose().map_err(|_| BAD)?.is_some_and(|expected| {
                        ruca_workspace::index::status::lines::snapshot(&repo).ok() != Some(expected)
                    }) {
                        return Err(BAD);
                    }
                    if refresh_tracking
                        && view["didHitLimit"] != true
                        && view["branch"].is_string()
                        && let Ok(live) = upstream::status(&repo, None)
                    {
                        view["upstreamStatus"] = live;
                    }
                }
                if let Some(id) = sequence::run_identity(&repo, &pin.admin_dir()?) {
                    view["operationRunIdentity"] = id.into();
                }
                if pin.share.active(store)?.1 != nested {
                    return Err(DENIED);
                }
                Ok(view)
            }
            "git.upstreamStatus" => upstream::status(&repo, p.get("pushTarget")),
            "git.checkIgnored" => status::check_ignored(&repo, p, &pin.share.path, &nested),
            "git.localBranches" => {
                let mut occupied = Map::new();
                for other in &self.0 {
                    if other.common != pin.common || other.share.path == pin.share.path {
                        continue;
                    }
                    if let Ok((row, _)) = other.share.active(store)
                        && let Some(branch) = row.branch
                        && let Ok(other_repo) = other.repository()
                        && current(&other_repo).ok().flatten().as_ref() == Some(&branch)
                    {
                        occupied.insert(branch, json!(other.share.path));
                    }
                }
                branches(&repo, &pin.share.path, occupied)
            }
            "git.refs" => history::refs(&repo, p),
            "git.branchCompare" => {
                let tier = p["admissionTier"]
                    .as_str()
                    .filter(|v| matches!(*v, "status" | "background"))
                    .unwrap_or("interactive");
                let _slot = pin
                    .reads
                    .get_or_init(Default::default)
                    .admit(Some(tier))
                    .map_err(|_| ("git_busy", "The selected worktree's Git read queue is busy"))?;
                pin.share.active(store)?;
                compare::branch(&pin.repository()?, p)
            }
            "git.commitCompare" => compare::commit(&repo, p),
            "git.history" => history(&repo, p, &pin.snapshots),
            "git.diff" => objects::working_diff(&repo, p, |file| {
                let share = file_grants
                    .iter()
                    .flat_map(|grants| &grants.0)
                    .find(|g| g.path == pin.share.path && g.matches(selector))
                    .ok_or(DENIED)?;
                crate::files::read_diff_file(store, share, file, MAX_BLOB)
            }),
            "git.branchDiff" => objects::branch_diff(&repo, p),
            "git.commitDiff" => commit_diff(&repo, p),
            "git.blame" => blame(&repo, p),
            _ => Err(INVALID),
        }?;
        pin.share.active(store)?;
        pin.repository()?;
        if serde_json::to_vec(&result).map_err(|_| BAD)?.len() > 1024 * 1024 {
            if method == "git.blame" {
                return Ok(json!({"kind":"too-large"}));
            }
            return Err(if method == "git.diff" {
                (
                    "diff_too_large",
                    "This diff is too large to open over a remote connection",
                )
            } else {
                LARGE
            });
        }
        Ok(result)
    }
}

fn path(s: &str) -> Result<&Path, Fault> {
    if s.is_empty()
        || s.len() > 4096
        || s.contains(['\\', ':', '\0'])
        || s.split('/')
            .any(|v| matches!(v, "" | "." | "..") || ruca_workspace::spelling::is_git(v.as_ref()))
    {
        return Err(INVALID);
    }
    Ok(Path::new(s))
}
fn oid(repo: &Repository, s: &str) -> Result<Oid, Fault> {
    let format = repo.object_format();
    let length = match format {
        git2::ObjectFormat::Sha1 => 40,
        git2::ObjectFormat::Sha256 => 64,
    };
    if s.len() != length || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID);
    }
    Oid::from_str_ext(s, format).map_err(|_| INVALID)
}

fn current(repo: &Repository) -> Result<Option<String>, Fault> {
    ruca_workspace::index::status::current(repo).map_err(|_| BAD)
}
fn head_id(repo: &Repository) -> Result<Option<Oid>, Fault> {
    ruca_workspace::index::status::head_id(repo).map_err(|_| BAD)
}
fn branches(repo: &Repository, path: &Path, mut occupied: Map<String, Value>) -> Answer {
    let mut current = current(repo)?;
    if let Some(branch) = &current {
        occupied.insert(branch.clone(), json!(path));
        if head_id(repo)?.is_none() {
            current = None;
        }
    }
    let mut names = BTreeSet::new();
    let mut times = Map::new();
    for branch in repo.branches(Some(BranchType::Local)).map_err(|_| BAD)? {
        if names.len() >= MAX_REFS {
            return Err(LARGE);
        }
        let (branch, _) = branch.map_err(|_| BAD)?;
        let name = branch.name().map_err(|_| BAD)?.ok_or(BAD)?.to_owned();
        let time = branch
            .get()
            .peel_to_commit()
            .map_err(|_| BAD)?
            .time()
            .seconds();
        times.insert(name.clone(), json!(time.saturating_mul(1000)));
        names.insert(name);
    }
    let mut branches = Vec::new();
    if let Some(name) = &current {
        names.remove(name);
        branches.push(name.clone());
    }
    branches.extend(names);
    Ok(json!({"current":current,"branches":branches,"committedAt":times,"worktreePaths":occupied}))
}
