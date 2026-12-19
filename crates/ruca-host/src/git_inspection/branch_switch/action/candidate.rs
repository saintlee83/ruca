//! Rehearse one commit in an isolated repository. Only the three bounded,
//! verified snapshots are inputs. The user's refs, index and worktree stay
//! untouched until a caller confirms this exact result.
use super::{BAD, CONFLICT, Fault, Grant, LOCAL, Oid, Pinned, Repository};
use crate::git_inspection::LARGE;
use git2::{ObjectType, Signature};
use ruca_workspace::hook_inspection::source::checkout::CheckoutObjects;
use serde_json::{Value, json};
use std::path::Path;
use uuid::Uuid;

pub(super) struct Candidate {
    pub(super) id: Oid,
    pub(super) approval: Uuid,
    pub(super) preview: Value,
    pub(super) log: String,
    objects: Vec<Oid>,
    scratch: tempfile::TempDir,
}

fn attach(repo: &Repository, verified: &CheckoutObjects) -> Result<(), Fault> {
    for name in verified.paths.keys() {
        crate::git_inspection::path(name)?;
        for component in name.split('/') {
            super::super::portable_component(component)?;
            if component.eq_ignore_ascii_case(".gitattributes") {
                return Err(LOCAL);
            }
        }
    }
    repo.odb()
        .map_err(|_| BAD)?
        .add_disk_alternate(verified.path().to_str().ok_or(LOCAL)?)
        .map_err(|_| LOCAL)
}

fn validate_identity(sig: &Signature<'_>) -> Result<(), Fault> {
    for value in [
        sig.name().map_err(|_| LOCAL)?,
        sig.email().map_err(|_| LOCAL)?,
    ] {
        if value.trim() != value
            || value.is_empty()
            || value.len() > 1024
            || value.contains(['<', '>'])
            || value.chars().any(char::is_control)
        {
            return Err(LOCAL);
        }
    }
    Ok(())
}

impl Grant {
    pub(super) fn build(
        &self,
        profile: &Path,
        pin: &Pinned,
        real: &Repository,
    ) -> Result<Candidate, Fault> {
        let snapshots =
            CheckoutObjects::open(pin.hook_source(real)?, profile, [self.old, self.commit])
                .map_err(|_| LOCAL)?;
        let scratch = tempfile::Builder::new()
            .prefix("commit-preview-")
            .tempdir_in(profile)
            .map_err(|_| BAD)?;
        let mut init = git2::RepositoryInitOptions::new();
        init.bare(true)
            .external_template(false)
            .object_format(real.object_format());
        let repo = Repository::init_opts(scratch.path(), &init).map_err(|_| LOCAL)?;
        attach(&repo, &snapshots)?;
        let source = repo.find_commit(self.commit).map_err(|_| LOCAL)?;
        if source.parent_count() != 1 {
            return Err(LOCAL);
        }
        let parent = source.parent_id(0).map_err(|_| LOCAL)?;
        let ancestor = CheckoutObjects::for_new_worktree(pin.hook_source(real)?, profile, parent)
            .map_err(|_| LOCAL)?;
        attach(&repo, &ancestor)?;
        let head = repo.find_commit(self.old).map_err(|_| LOCAL)?;
        let text = source.message().map_err(|_| LOCAL)?;
        ruca_workspace::index::validate_commit_message(text).map_err(|_| LOCAL)?;
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(LOCAL);
        }
        let mut options = git2::MergeOptions::new();
        options
            .fail_on_conflict(true)
            .find_renames(true)
            .target_limit(200);
        let mut index = if self.revert {
            repo.revert_commit(&source, &head, 0, Some(&options))
        } else {
            repo.cherrypick_commit(&source, &head, 0, Some(&options))
        }
        .map_err(|e| {
            if e.code() == git2::ErrorCode::MergeConflict {
                CONFLICT
            } else {
                LOCAL
            }
        })?;
        if index.has_conflicts() {
            return Err(CONFLICT);
        }
        let tree_id = index.write_tree_to(&repo).map_err(|_| LOCAL)?;
        if tree_id == head.tree_id() {
            return Err((
                "git_action_empty",
                "The change would leave the reviewed tree unchanged",
            ));
        }
        let tree = repo.find_tree(tree_id).map_err(|_| LOCAL)?;
        let old_tree = head.tree().map_err(|_| LOCAL)?;
        let diff = repo
            .diff_tree_to_tree(Some(&old_tree), Some(&tree), None)
            .map_err(|_| LOCAL)?;
        if diff.deltas().len() > 256 {
            return Err(LARGE);
        }
        let mut paths = Vec::new();
        for delta in diff.deltas() {
            let path = delta
                .new_file()
                .path()
                .or_else(|| delta.old_file().path())
                .and_then(Path::to_str)
                .ok_or(LOCAL)?;
            paths.push(path.to_owned());
        }
        let title = source.summary().map_err(|_| LOCAL)?.ok_or(LOCAL)?;
        let message = if self.revert {
            format!(
                "Revert \"{title}\"\n\nThis reverts commit {}.\n",
                self.commit
            )
        } else {
            text.to_owned()
        };
        ruca_workspace::index::validate_commit_message(&message).map_err(|_| LOCAL)?;
        let committer = Signature::now(&self.policy.name, &self.policy.email).map_err(|_| LOCAL)?;
        let original = source.author();
        let author = if self.revert { &committer } else { &original };
        validate_identity(author)?;
        let id = repo
            .commit(None, author, &committer, &message, &tree, &[&head])
            .map_err(|_| LOCAL)?;
        let summary = message
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if summary.len() > 2048 {
            return Err(LARGE);
        }
        let when = committer.when();
        let offset = when.offset_minutes();
        let log = format!(
            "{} {id} {} <{}> {} {}{:02}{:02}\t{}: {summary}\n",
            self.old,
            self.policy.name,
            self.policy.email,
            when.seconds(),
            if offset < 0 { '-' } else { '+' },
            offset.abs() / 60,
            offset.abs() % 60,
            self.operation()
        );
        let approval = Uuid::new_v4();
        let preview = json!({"approval":approval,"operation":self.operation(),"branch":self.branch,
            "expectedHead":self.old.to_string(),"commitId":self.commit.to_string(),"candidate":id.to_string(),
            "tree":tree_id.to_string(),"subject":summary,"paths":paths,"applied":false});
        if serde_json::to_vec(&preview).map_err(|_| BAD)?.len() > 128 * 1024 {
            return Err(LARGE);
        }
        // The alternate snapshots were attached to this process's ODB only.
        // Reopen just the newly generated objects. No packs are copied back.
        let objects = generated(scratch.path(), id)?;
        Ok(Candidate {
            id,
            approval,
            preview,
            log,
            objects,
            scratch,
        })
    }
}

fn generated(path: &Path, commit: Oid) -> Result<Vec<Oid>, Fault> {
    let fresh = Repository::open_bare(path).map_err(|_| BAD)?;
    let db = fresh.odb().map_err(|_| BAD)?;
    let mut ids = Vec::new();
    db.foreach(|oid| {
        ids.push(*oid);
        ids.len() <= 2048
    })
    .map_err(|_| LARGE)?;
    if ids.len() > 2048 || !ids.contains(&commit) {
        return Err(LOCAL);
    }
    let mut left = 64 * 1024 * 1024usize;
    for id in &ids {
        let (len, kind) = db.read_header(*id).map_err(|_| BAD)?;
        if !matches!(kind, ObjectType::Tree | ObjectType::Blob)
            && (*id != commit || kind != ObjectType::Commit)
        {
            return Err(LOCAL);
        }
        left = left.checked_sub(len).ok_or(LARGE)?;
    }
    Ok(ids)
}
impl Candidate {
    pub(super) fn checkout(
        &self,
        pin: &Pinned,
        real: &Repository,
        profile: &Path,
        old: Oid,
    ) -> Result<CheckoutObjects, Fault> {
        let staged = cap_std::fs::Dir::open_ambient_dir(
            self.scratch.path().join("objects"),
            cap_std::ambient_authority(),
        )
        .map_err(|_| BAD)?;
        CheckoutObjects::with_staged(
            pin.hook_source(real)?,
            profile,
            [old, self.id],
            staged,
            &self.objects,
        )
        .map_err(|_| LOCAL)
    }
    pub(super) fn publish(&self, real: &Repository) -> Result<(), Fault> {
        let private = Repository::open_bare(self.scratch.path()).map_err(|_| BAD)?;
        let source = private.odb().map_err(|_| BAD)?;
        let dest = real.odb().map_err(|_| BAD)?;
        for id in &self.objects {
            let obj = source.read(*id).map_err(|_| BAD)?;
            if Oid::hash_object_ext(obj.kind(), obj.data(), real.object_format())
                .map_err(|_| BAD)?
                != *id
                || dest.write(obj.kind(), obj.data()).map_err(|_| BAD)? != *id
                || !dest
                    .read(*id)
                    .is_ok_and(|w| w.kind() == obj.kind() && w.data() == obj.data())
            {
                return Err(BAD);
            }
        }
        Ok(())
    }
}
