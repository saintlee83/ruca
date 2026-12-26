//! Fetch an exact branch or review head using a private Git directory. Only
//! the object store is shared. Publish one checked reference under a Git lock.
use super::{
    Answer, BAD, DENIED, Fault, INVALID, Pinned, ProjectKind, Repository, Shares, Store,
    branch_create::{dir_id, directory, logs_enabled},
    branch_switch::{valid_name, view::StableDir},
    lockfile::GitLock,
    source_links::direct_origin,
};
use crate::{catalog::repo_matches, child_tree, files::nested_projects::creation::ApprovedSource};
use anyhow::{Context, Result, ensure};
use git2::Oid;
use ruca_workspace::{Project, hook_inspection::source::refs::Refs, index::remote};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

const BUSY: Fault = (
    "git_fetch_busy",
    "Another fetch or reference update is in progress",
);
const STALE: Fault = (
    "git_fetch_changed",
    "The selected origin or tracking reference changed",
);
const FAILED: Fault = (
    "git_fetch_failed",
    "Could not fetch the approved head. Verify the origin and advertised reference.",
);

/// More than a server says to a quiet fetch.
const SAID: u64 = 1024 * 1024;

#[derive(Eq, PartialEq)]
enum Kind {
    Branch(String),
    Pr(u32),
    Mr(u32),
}
impl Kind {
    fn refs(&self, origin: &str) -> (String, String) {
        if let Self::Branch(name) = self {
            return (
                format!("refs/heads/{name}"),
                format!("refs/remotes/origin/{name}"),
            );
        }
        let (collection, n) = match self {
            Self::Pr(n) => ("pull", n),
            Self::Mr(n) => ("merge-requests", n),
            _ => unreachable!(),
        };
        let key = ring::digest::digest(
            &ring::digest::SHA256,
            format!("origin\0{origin}").as_bytes(),
        );
        let key: String = key
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        (
            format!("refs/{collection}/{n}/head"),
            format!("refs/ruca/reviews/{key}/{collection}/{n}"),
        )
    }
}
struct Entry {
    pin: Pinned,
    project: Project,
    registration: String,
    source: ApprovedSource,
    origin: String,
    kind: Kind,
    protected: Vec<Handle>,
    running: Mutex<()>,
}
pub(crate) struct Grants(Vec<Entry>);
impl Grants {
    pub(crate) fn open(
        store: &Store,
        branches: &[String],
        reviews: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            branches.len() / 3 + reviews.len() / 4 <= 32,
            "Select at most 32 branch and review fetches"
        );
        let mut out = Vec::new();
        for args in branches.chunks_exact(3).chain(reviews.chunks_exact(4)) {
            let kind = if args.len() == 3 {
                ensure!(
                    valid_name(&args[2])
                        && args[2].is_ascii()
                        && !args[2].eq_ignore_ascii_case("HEAD"),
                    "Select an ordinary origin branch"
                );
                Kind::Branch(args[2].clone())
            } else {
                let n = args[3].parse::<std::num::NonZeroU32>()?.get();
                match args[2].as_str() {
                    "pr" => Kind::Pr(n),
                    "mr" => Kind::Mr(n),
                    _ => anyhow::bail!("Choose pr or mr for the review source"),
                }
            };
            let mut shares = Shares::open(store, &[PathBuf::from(&args[0])])?;
            let protected = crate::files::validate_edits(&shares.0, store, credentials)?;
            let share = shares.0.pop().context("Select an active checkout")?;
            let project = store.get(&share.project)?;
            ensure!(
                project.kind == ProjectKind::Git && share.path == project.path,
                "Select a primary Git project"
            );
            ensure!(
                !out.iter()
                    .any(|e: &Entry| e.project.path == project.path && e.kind == kind),
                "Duplicate fetch permission"
            );
            let pin = Pinned::open(share)?;
            let origin = args[1].clone();
            let source = ApprovedSource::capture(origin.clone(), &project.path, &protected)?;
            let registration = store.grant_repo_settings(&project)?;
            let entry = Entry {
                pin,
                project,
                registration,
                source,
                origin,
                kind,
                protected,
                running: Mutex::new(()),
            };
            entry
                .check(store)
                .map_err(|_| anyhow::anyhow!("Choose the checkout's exact direct origin URL"))?;
            out.push(entry);
        }
        Ok(Self(out))
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub(crate) fn query(&self, store: &Store, method: &str, p: &Value) -> Answer {
        if !self.enabled() {
            return Err(DENIED);
        }
        let fields = p.as_object().filter(|o| o.len() == 2).ok_or(INVALID)?;
        let number = |key: &str| {
            p[key]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or(INVALID)
        };
        let kind = match method {
            "worktree.resolvePrBase" => Kind::Pr(number("prNumber")?),
            "worktree.resolveMrBase" => Kind::Mr(number("mrIid")?),
            "worktree.prefetchCreateBase" => Kind::Branch(
                p["baseBranch"]
                    .as_str()
                    .and_then(|s| {
                        s.strip_prefix("refs/remotes/origin/")
                            .or_else(|| s.strip_prefix("origin/"))
                    })
                    .ok_or(INVALID)?
                    .into(),
            ),
            "git.fetch" => {
                let target = p["pushTarget"]
                    .as_object()
                    .filter(|t| t.len() == 2)
                    .ok_or(INVALID)?;
                if p["pushTarget"]["remoteName"] != "origin" {
                    return Err(INVALID);
                }
                Kind::Branch(
                    target
                        .get("branchName")
                        .and_then(Value::as_str)
                        .ok_or(INVALID)?
                        .into(),
                )
            }
            _ => return Err(INVALID),
        };
        let key = fields
            .get(if method == "git.fetch" {
                "worktree"
            } else {
                "repo"
            })
            .and_then(Value::as_str)
            .ok_or(INVALID)?;
        let mut matches = self.0.iter().filter(|e| {
            e.kind == kind && (e.pin.share.matches(key) || repo_matches(&e.project, key))
        });
        let entry = matches.next().ok_or(DENIED)?;
        if matches.next().is_some() {
            return Err(INVALID);
        }
        entry.fetch(store, None)
    }
    pub(crate) fn fetch_expected(
        &self,
        store: &Store,
        project: &Path,
        branch: &str,
        expected: Oid,
    ) -> Answer {
        let entry = self
            .0
            .iter()
            .find(|entry| {
                entry.project.path == project
                    && matches!(&entry.kind,Kind::Branch(name) if name==branch)
            })
            .ok_or(DENIED)?;
        entry.fetch(store, Some(expected))
    }
}

impl Entry {
    fn check(&self, store: &Store) -> Result<Repository, Fault> {
        if !store
            .repo_settings_grant_active(&self.project, &self.registration)
            .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        self.pin.share.active(store)?;
        let repo = self.pin.repository()?;
        logs_enabled(&repo)?;
        if direct_origin(&repo, &self.pin.common_dir()?)?.as_deref() != Some(&self.origin) {
            return Err(DENIED);
        }
        self.source.check(&self.protected)?;
        Ok(repo)
    }
    fn current(&self, repo: &Repository, target: &str) -> Result<Option<Oid>, Fault> {
        let refs = Refs::open(repo.object_format(), self.pin.common_dir()?).map_err(|_| DENIED)?;
        refs.read(target)
            .map_err(|_| DENIED)?
            .map(|s| refs.oid(&s).ok_or(DENIED))
            .transpose()
    }
    fn fetch(&self, store: &Store, expected: Option<Oid>) -> Answer {
        let _running = self.running.try_lock().map_err(|_| BUSY)?;
        let repo = self.check(store)?;
        let (source, target) = self.kind.refs(&self.origin);
        let before = self.current(&repo, &target)?;
        let _activity =
            ruca_workspace::index::activity::begin_in(store.profile_dir(), &self.project.path)
                .map_err(|_| BAD)?;
        let scratch = tempfile::Builder::new()
            .prefix("fetch-")
            .tempdir_in(store.profile_dir())
            .map_err(|_| FAILED)?;
        let root = scratch.path();
        fs::create_dir_all(root.join("refs/heads")).map_err(|_| FAILED)?;
        fs::create_dir(root.join("objects")).map_err(|_| FAILED)?;
        fs::write(root.join("HEAD"), "ref: refs/heads/unused\n").map_err(|_| FAILED)?;
        let config = match repo.object_format() {
            git2::ObjectFormat::Sha1 => "[core]\nrepositoryformatversion = 0\nbare = true\n",
            git2::ObjectFormat::Sha256 => {
                "[core]\nrepositoryformatversion = 1\nbare = true\n[extensions]\nobjectformat = sha256\n"
            }
        };
        fs::write(root.join("config"), config).map_err(|_| FAILED)?;
        let objects = StableDir::open(
            &repo.commondir().join("objects"),
            self.pin.objects.as_file(),
        )?;
        let mut cmd = self.source.git(root).map_err(|_| FAILED)?;
        cmd.env("GIT_DIR", root)
            .env("GIT_OBJECT_DIRECTORY", &objects.path)
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args([
                "-c",
                "fetch.fsckObjects=true",
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--refmap=",
                "--",
            ])
            .arg(self.source.origin())
            .arg(format!("{source}:refs/heads/incoming"));
        let limit = Duration::from_secs(120);
        let (_, said, ok) = tokio::runtime::Handle::current()
            .block_on(child_tree::capture(cmd, true, SAID, limit))
            .map_err(|_| FAILED)?;
        if !ok {
            // The other device gets a sentence of Ruca's, and no word of the server.
            let why = remote::sentence(&["fetch"], &said);
            return Err((FAILED.0, why.unwrap_or(FAILED.1)));
        }
        let line = fs::read_to_string(root.join("refs/heads/incoming")).map_err(|_| FAILED)?;
        let id = super::oid(&repo, line.trim_end()).map_err(|_| FAILED)?;
        if expected.is_some_and(|head| head != id) {
            return Err(STALE);
        }
        let _guard = store
            .hold_repo_settings_grant(&self.project, &self.registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let repo = self.check(store)?;
        repo.find_commit(id).map_err(|_| FAILED)?;
        if matches!(self.kind, Kind::Branch(_))
            && let Some(old) = before
            && old != id
            && !repo.graph_descendant_of(id, old).map_err(|_| BAD)?
        {
            return Err((
                "git_fetch_diverged",
                "The origin branch moved backwards or diverged. Review it locally.",
            ));
        }
        let common = self.pin.common_dir()?;
        let mut parts = target.split('/').collect::<Vec<_>>();
        let leaf = parts.pop().ok_or(INVALID)?;
        let parent = directory(&common, &parts, true, &self.protected)?;
        let mut lock = GitLock::acquire(&parent, format!("{leaf}.lock"), BUSY)?;
        let current = self.current(&repo, &target)?;
        if current != Some(id) {
            if current != before {
                return Err(STALE);
            }
            writeln!(lock.file, "{id}")
                .and_then(|_| lock.file.sync_all())
                .map_err(|_| BAD)?;
            let repo = self.check(store)?;
            if dir_id(&parent)?
                != dir_id(&directory(
                    &self.pin.common_dir()?,
                    &parts,
                    false,
                    &self.protected,
                )?)?
                || self.current(&repo, &target)? != before
            {
                return Err(STALE);
            }
            lock.publish(leaf)?;
        }
        Ok(
            json!({"ref":target,"baseBranch":target,"commit":id.to_string(),"updated":current!=Some(id)}),
        )
    }
}
