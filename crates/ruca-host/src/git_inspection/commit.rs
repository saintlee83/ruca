//! Commit a single approved staged tree on its original branch without checking out working files.
pub(super) mod policy;
use self::policy::{Git, Policy};
use super::{
    Answer, BAD, DENIED, Fault, INVALID, Pinned,
    branch_create::{dir_id, directory},
    branch_switch::current,
    lockfile::GitLock,
    sequence,
};
use anyhow::{Result, ensure};
use cap_std::fs::Dir;
use git2::{Oid, Repository};
use ruca_workspace::{Project, ProjectKind, Store, hook_inspection::source::refs};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const LOCAL: Fault = (
    "git_commit_local_required",
    "Use local Git for this hook, signing policy, identity, index, repository sharing mode, ref format or in-progress operation.",
);
const STALE: Fault = (
    "git_commit_changed",
    "The approved branch, parent, staged tree or commit decision changed.",
);
const BUSY: Fault = (
    "git_commit_busy",
    "A local Git operation holds the required lock.",
);
const INVALID_LOG: Fault = (
    "git_commit_recovery_required",
    "Inspect the branch and reflogs or retry the same approved message.",
);
pub(super) struct Entry {
    pub(super) pin: Pinned,
    pub(super) sequence: Option<sequence::Approval>,
    project: Project,
    generation: String,
    protected: Vec<Handle>,
    branch: String,
    parent: Option<Oid>,
    tree: Oid,
    git: Git,
    policy: Policy,
    candidate: Mutex<Option<Candidate>>,
}
struct Candidate {
    message: String,
    id: Oid,
    line: String,
    publication: Publication,
}
enum Publication {
    Prepared,
    Updated,
    Complete,
}
pub(crate) struct Grants(Vec<Entry>);

fn target(repo: &Repository, common: &Dir, branch: &str) -> Result<Option<Oid>, Fault> {
    let refs = refs::Refs::open(repo.object_format(), common.try_clone().map_err(|_| BAD)?)
        .map_err(|_| DENIED)?;
    refs.read(&format!("refs/heads/{branch}"))
        .map_err(|_| DENIED)?
        .map(|s| refs.oid(&s).ok_or(LOCAL))
        .transpose()
}
fn staged(repo: &Repository, admin: &Dir) -> Result<Oid, Fault> {
    staged_index(repo, admin)?
        .write_tree_to(repo)
        .map_err(|_| LOCAL)
}
pub(super) fn staged_index(repo: &Repository, admin: &Dir) -> Result<git2::Index, Fault> {
    if repo.state() != git2::RepositoryState::Clean {
        return Err(LOCAL);
    }
    for name in ["SQUASH_MSG", "MERGE_AUTOSTASH", "AUTO_MERGE", "sequencer"] {
        match admin.symlink_metadata(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(LOCAL),
        }
    }
    resolved_index(repo, admin)
}
pub(super) fn resolved_index(repo: &Repository, admin: &Dir) -> Result<git2::Index, Fault> {
    let index = index_copy(repo, admin)?;
    if index.has_conflicts() || index.iter().any(|e| e.flags_extended != 0) {
        return Err(LOCAL);
    }
    Ok(index)
}
pub(super) fn index_copy(repo: &Repository, admin: &Dir) -> Result<git2::Index, Fault> {
    let file = crate::files::single_regular(admin, "index", false)?;
    let size = file.metadata().map_err(|_| BAD)?.len();
    if size > 64 * 1024 * 1024 {
        return Err(LOCAL);
    }
    let mut copy = tempfile::NamedTempFile::new().map_err(|_| BAD)?;
    if io::copy(&mut file.take(size + 1), &mut copy).map_err(|_| BAD)? != size {
        return Err(STALE);
    }
    git2::Index::open_ext(copy.path(), repo.object_format()).map_err(|_| LOCAL)
}
fn location(
    root: &Dir,
    parts: &[&str],
    enabled: bool,
    protected: &[Handle],
) -> Result<Option<Dir>, Fault> {
    if enabled {
        return directory(root, parts, true, protected).map(Some);
    }
    let mut d = root.try_clone().map_err(|_| BAD)?;
    for part in parts {
        let Some(child) = refs::subdir(&d, part).map_err(|_| DENIED)? else {
            return Ok(None);
        };
        d = child;
        if protected.contains(&dir_id(&d)?) {
            return Err(DENIED);
        }
    }
    Ok(Some(d))
}
fn log_lock<'a>(
    dir: Option<&'a Dir>,
    leaf: &str,
    enabled: bool,
    line: &str,
) -> Result<Option<GitLock<'a>>, Fault> {
    let Some(d) = dir else { return Ok(None) };
    let mut lock = GitLock::acquire(d, format!("{leaf}.lock"), BUSY)?;
    let original = match d.symlink_metadata(leaf) {
        Ok(_) => Some(crate::files::single_regular(d, leaf, false)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound && enabled => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(DENIED),
    };
    let mut prior = Vec::new();
    if let Some(file) = original {
        let meta = file.metadata().map_err(|_| BAD)?;
        if meta.len() > 16 * 1024 * 1024 {
            return Err(LOCAL);
        }
        file.take(meta.len() + 1)
            .read_to_end(&mut prior)
            .map_err(|_| BAD)?;
        if prior.len() as u64 != meta.len() || (!prior.is_empty() && !prior.ends_with(b"\n")) {
            return Err(INVALID_LOG);
        }
        lock.file
            .set_permissions(meta.permissions())
            .map_err(|_| BAD)?;
        lock.file.write_all(&prior).map_err(|_| BAD)?;
    }
    // An earlier publication may have installed one complete log before a ref lock was recovered.
    if !prior
        .strip_suffix(line.as_bytes())
        .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with(b"\n"))
    {
        lock.file.write_all(line.as_bytes()).map_err(|_| BAD)?;
    }
    lock.file.sync_all().map_err(|_| BAD)?;
    Ok(Some(lock))
}

impl Grants {
    pub(crate) fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(paths.len() <= 16, "Select at most sixteen staged worktrees");
        let mut entries: Vec<Entry> = Vec::new();
        for share in crate::shares::Shares::open(store, paths)?.0 {
            ensure!(
                !entries.iter().any(|e| e.pin.share.id == share.id),
                "Choose distinct registered Git worktrees"
            );
            entries.push(Entry::open(store, share, credentials, None)?);
        }
        Ok(Self(entries))
    }
    pub(crate) fn apply(&self, store: &Store, p: &Value) -> Answer {
        if p.as_object().is_none_or(|o| o.len() != 2) {
            return Err(INVALID);
        }
        let selector = p["worktree"].as_str().ok_or(INVALID)?;
        let message = p["message"].as_str().ok_or(INVALID)?;
        ruca_workspace::index::validate_commit_message(message).map_err(|_| INVALID)?;
        if message
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(INVALID);
        }
        let e = self
            .0
            .iter()
            .find(|e| e.pin.share.matches(selector))
            .ok_or(DENIED)?;
        match e.commit(store, message) {
            Ok(()) => Ok(json!({"success":true})),
            Err(fault) if fault == DENIED => Err(fault),
            Err((_, reason)) => Ok(json!({"success":false,"error":reason})),
        }
    }
}
impl Entry {
    pub(super) fn open(
        store: &Store,
        share: crate::shares::Share,
        credentials: &[Option<&Path>],
        request: Option<sequence::Request<'_>>,
    ) -> Result<Self> {
        let project = store.get(&share.project)?;
        ensure!(
            project.kind == ProjectKind::Git,
            "Choose a registered Git worktree"
        );
        let protected =
            crate::files::validate_edits(std::slice::from_ref(&share), store, credentials)?;
        let pin = Pinned::open(share)?;
        let capture = || -> Result<_, Fault> {
            let repo = pin.repository()?;
            let common = pin.common_dir()?;
            let admin = pin.admin_dir()?;
            let git = Git::open(&pin)?;
            let policy = git.commit_policy(&pin, &common, request.is_some(), &[])?;
            let branch = current(&admin)?;
            let parent = target(&repo, &common, &branch)?;
            let _lock = GitLock::acquire(&admin, "index.lock".into(), BUSY)?;
            if let Some(request) = request {
                let sequence = request.capture(store, &pin, &protected, &branch, parent)?;
                return Ok((branch, parent, sequence.tree, git, policy, Some(sequence)));
            }
            let tree = staged(&repo, &admin)?;
            if parent
                .map(|p| repo.find_commit(p).map(|c| c.tree_id()))
                .transpose()
                .map_err(|_| LOCAL)?
                == Some(tree)
                || parent.is_none() && repo.find_tree(tree).map_err(|_| LOCAL)?.is_empty()
            {
                return Err((
                    "nothing_staged",
                    "Stage changes before approving this commit.",
                ));
            }
            Ok((branch, parent, tree, git, policy, None))
        };
        let (branch, parent, tree, git, policy, sequence) =
            capture().map_err(|(_, msg)| anyhow::anyhow!("{msg}"))?;
        let generation = store.grant_repo_settings(&project)?;
        Ok(Self {
            sequence,
            pin,
            project,
            generation,
            protected,
            branch,
            parent,
            tree,
            git,
            policy,
            candidate: Mutex::new(None),
        })
    }
    pub(super) fn commit(&self, store: &Store, message: &str) -> Result<(), Fault> {
        let _catalog = store
            .hold_repo_settings_grant(&self.project, &self.generation)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        self.pin.share.active(store)?;
        let mut saved = self.candidate.lock().map_err(|_| BAD)?;
        let repo = self.pin.repository()?;
        let common = self.pin.common_dir()?;
        let admin = self.pin.admin_dir()?;
        if current(&admin)? != self.branch {
            return Err(STALE);
        }
        let prior = target(&repo, &common, &self.branch)?;
        if let Some(c) = saved.as_ref() {
            if c.message != message {
                return Err(STALE);
            }
            if self.sequence.is_some() && matches!(c.publication, Publication::Updated) {
                return Err(sequence::RECOVERY);
            }
            if prior == Some(c.id) {
                if self.sequence.is_some() {
                    if !matches!(c.publication, Publication::Complete) {
                        return Err(sequence::RECOVERY);
                    }
                    sequence::finished(&repo, &admin)?;
                }
                return Ok(());
            }
            if matches!(c.publication, Publication::Complete) && self.sequence.is_some() {
                return Err(STALE);
            }
        }
        if prior != self.parent {
            return Err(STALE);
        }
        let mut parts = vec!["refs", "heads"];
        parts.extend(self.branch.split('/'));
        let leaf = parts.pop().ok_or(INVALID)?;
        let refdir = directory(&common, &parts, true, &self.protected)?;
        let mut rlock = GitLock::acquire(&refdir, format!("{leaf}.lock"), BUSY)?;
        if let Ok(attr) = refdir.symlink_metadata(leaf) {
            let file = crate::files::single_regular(&refdir, leaf, false)?;
            rlock
                .file
                .set_permissions(attr.permissions())
                .map_err(|_| BAD)?;
            drop(file);
        }
        let hlock = GitLock::acquire(&admin, "HEAD.lock".into(), BUSY)?;
        let ilock = GitLock::acquire(&admin, "index.lock".into(), BUSY)?;
        let hold = self.sequence.as_ref().map(|s| s.lock(&admin)).transpose()?;
        let ready = || {
            self.pin.repository()?;
            if current(&admin)? != self.branch
                || target(&repo, &common, &self.branch)? != self.parent
                || self
                    .git
                    .commit_policy(&self.pin, &common, self.sequence.is_some(), &[])?
                    != self.policy
                || dir_id(&refdir)? != dir_id(&directory(&common, &parts, false, &self.protected)?)?
                || !hlock.owns_name().unwrap_or(false)
                || !ilock.owns_name().unwrap_or(false)
            {
                return Err(STALE);
            }
            if let (Some(sequence), Some(hold)) = (&self.sequence, &hold) {
                sequence.verify(store, &self.pin, &self.protected, hold)?;
            } else if staged(&repo, &admin)? != self.tree {
                return Err(STALE);
            }
            Ok(())
        };
        ready()?;
        let _activity =
            ruca_workspace::index::activity::begin_in(store.profile_dir(), &self.pin.share.path)
                .map_err(|_| BAD)?;
        if saved.is_none() {
            let sig =
                git2::Signature::now(&self.policy.name, &self.policy.email).map_err(|_| LOCAL)?;
            let msg = git2::message_prettify(message, None).map_err(|_| INVALID)?;
            let tree = repo.find_tree(self.tree).map_err(|_| BAD)?;
            let parents = self
                .parent
                .map(|p| repo.find_commit(p))
                .transpose()
                .map_err(|_| BAD)?;
            let commit = if let Some(sequence) = &self.sequence {
                sequence.write_commit(&repo, parents.as_ref().ok_or(STALE)?, &tree, &sig)?
            } else {
                repo.commit(
                    None,
                    &sig,
                    &sig,
                    &msg,
                    &tree,
                    &parents.iter().collect::<Vec<_>>(),
                )
                .map_err(|_| BAD)?
            };
            let old = self
                .parent
                .map_or_else(|| "0".repeat(commit.to_string().len()), |p| p.to_string());
            let offset = sig.when().offset_minutes();
            let tz = format!(
                "{}{:02}{:02}",
                if offset < 0 { '-' } else { '+' },
                offset.abs() / 60,
                offset.abs() % 60
            );
            let title = msg
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let kind = if let Some(sequence) = &self.sequence {
                sequence.reflog_action()
            } else if self.parent.is_none() {
                "commit (initial)"
            } else {
                "commit"
            };
            let line = format!(
                "{old} {commit} {} <{}> {} {tz}\t{kind}: {title}\n",
                self.policy.name,
                self.policy.email,
                sig.when().seconds()
            );
            *saved = Some(Candidate {
                message: message.to_owned(),
                id: commit,
                line,
                publication: Publication::Prepared,
            });
        }
        let c = saved.as_mut().ok_or(BAD)?;
        writeln!(rlock.file, "{}", c.id)
            .and_then(|_| rlock.file.sync_all())
            .map_err(|_| BAD)?;
        let mut logparts = vec!["logs"];
        logparts.extend_from_slice(&parts);
        let hdir = location(&admin, &["logs"], self.policy.log, &self.protected)?;
        let bdir = location(&common, &logparts, self.policy.log, &self.protected)?;
        let mut branch = log_lock(bdir.as_ref(), leaf, self.policy.log, &c.line)?;
        let mut head = log_lock(hdir.as_ref(), "HEAD", self.policy.log, &c.line)?;
        ready()?;
        for (d, base, paths) in [
            (&bdir, &common, logparts.as_slice()),
            (&hdir, &admin, &["logs"][..]),
        ] {
            if let Some(d) = d
                && dir_id(d)? != dir_id(&directory(base, paths, false, &self.protected)?)?
            {
                return Err(STALE);
            }
        }
        if !rlock.owns_name().unwrap_or(false) {
            return Err(BUSY);
        }
        if let Some(l) = branch.as_mut() {
            l.publish(leaf)?;
        }
        if let Some(l) = head.as_mut() {
            l.publish("HEAD").map_err(|_| INVALID_LOG)?;
        }
        rlock.publish(leaf).map_err(|_| INVALID_LOG)?;
        c.publication = Publication::Updated;
        if let (Some(sequence), Some(hold)) = (&self.sequence, hold) {
            let finish = || {
                self.pin.repository()?;
                if current(&admin)? != self.branch
                    || target(&repo, &common, &self.branch)? != Some(c.id)
                    || !hlock.owns_name().unwrap_or(false)
                    || !ilock.owns_name().unwrap_or(false)
                {
                    return Err(STALE);
                }
                sequence.finish(&repo, &admin, hold)
            };
            finish().map_err(|_| sequence::RECOVERY)?;
        }
        c.publication = Publication::Complete;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn reflog_retry_appends_once_and_cannot_follow_an_external_entry() -> anyhow::Result<()> {
        let t = tempfile::tempdir()?;
        let root = Dir::open_ambient_dir(t.path(), cap_std::ambient_authority())?;
        root.write("HEAD", "previous\n")?;
        for _ in 0..2 {
            let mut lock = log_lock(Some(&root), "HEAD", true, "candidate\n")
                .unwrap()
                .unwrap();
            lock.publish("HEAD").unwrap();
        }
        assert_eq!(root.read("HEAD")?, b"previous\ncandidate\n");
        root.remove_file("HEAD")?;
        let outsider = t.path().join("elsewhere");
        std::fs::write(&outsider, "unrelated")?;
        std::os::unix::fs::symlink(&outsider, t.path().join("HEAD"))?;
        assert!(log_lock(Some(&root), "HEAD", true, "wrong\n").is_err());
        root.remove_file("HEAD")?;
        std::fs::hard_link(&outsider, t.path().join("HEAD"))?;
        assert!(log_lock(Some(&root), "HEAD", true, "wrong\n").is_err());
        assert_eq!(std::fs::read(outsider)?, b"unrelated");
        Ok(())
    }
}
