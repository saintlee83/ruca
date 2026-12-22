//! A narrow files-backend branch rename. Keep the old ref and its original
//! reflog until an exclusive destination exists and the selected worktree's
//! symbolic HEAD has been published. No checkout, index rewrite or Git hook.
use super::{Block, Entry, Publication};
use crate::git_inspection::{
    Pinned,
    branch_create::{dir_id, directory, logs_enabled, packed_collision},
    branch_switch::{current, free, guard, pointer},
    lockfile::GitLock,
};
use crate::shares::Fault;
use cap_fs_ext::MetadataExt;
use cap_std::fs::Dir;
use git2::{Oid, Repository};
use ruca_workspace::{Store, hook_inspection::source::refs};
use same_file::Handle;
use std::{
    io::{self, Write},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
mod tests;

const BUSY: Fault = ("auto_name_busy", "The selected branch is changing");
const LOG_LIMIT: usize = 4 * 1024 * 1024;

fn missing(dir: &Dir, name: &str) -> bool {
    matches!(dir.symlink_metadata(name),Err(e) if e.kind()==io::ErrorKind::NotFound)
}

fn no_tracking(repo: &Repository, old: &str, new: Option<&str>) -> Result<(), Block> {
    let config = repo.config().map_err(|_| Block::Unavailable)?;
    let mut entries = config.entries(None).map_err(|_| Block::Unavailable)?;
    let mut remote_names = std::collections::HashSet::new();
    let mut count = 0;
    let src = format!("branch.{old}.");
    let dst = new.map(|s| format!("branch.{s}."));
    while let Some(entry) = entries.next() {
        count += 1;
        if count > 8192 {
            return Err(Block::Unavailable);
        }
        let entry = entry.map_err(|_| Block::Unavailable)?;
        let key = entry
            .name()
            .map_err(|_| Block::Unavailable)?
            .to_ascii_lowercase();
        if let Some((remote, _)) = key.strip_prefix("remote.").and_then(|k| k.rsplit_once('.')) {
            remote_names.insert(remote.to_owned());
        }
        // Do not move, replace or inherit any per-branch configuration.
        if let Some(field) = key.strip_prefix(&src) {
            return Err(if matches!(field, "remote" | "merge" | "pushremote") {
                Block::Published
            } else {
                Block::Unavailable
            });
        }
        if dst.as_ref().is_some_and(|p| key.starts_with(p.as_str())) {
            return Err(Block::Collision);
        }
        if key == "extensions.worktreeconfig" {
            return Err(Block::Unavailable);
        }
    }
    for (i, entry) in repo
        .references()
        .map_err(|_| Block::Unavailable)?
        .enumerate()
    {
        if i >= 16_384 {
            return Err(Block::Unavailable);
        }
        let entry = entry.map_err(|_| Block::Unavailable)?;
        let name = entry.name().map_err(|_| Block::Unavailable)?;
        // A configured remote like "team/origin" may itself contain a slash.
        // Do not mistake origin/feature/<old> for origin/<old>.
        if let Some((prefix, remote)) = name
            .strip_prefix("refs/remotes/")
            .and_then(|s| s.rsplit_once('/'))
            && (!prefix.contains('/') || remote_names.contains(&prefix.to_ascii_lowercase()))
        {
            if remote.eq_ignore_ascii_case(old) {
                return Err(Block::Published);
            }
            if new.is_some_and(|s| remote.eq_ignore_ascii_case(s)) {
                return Err(Block::Collision);
            }
        }
        if let Some(leaf) = name
            .strip_prefix("refs/heads/")
            .or_else(|| name.strip_prefix("refs/tags/"))
            && new.is_some_and(|s| leaf.eq_ignore_ascii_case(s))
        {
            return Err(Block::Collision);
        }
    }
    Ok(())
}

fn file_handle(dir: &Dir, name: &str) -> Option<Handle> {
    let f = crate::files::single_regular(dir, name, false).ok()?;
    Handle::from_file(f.into_std()).ok()
}

// The exclusive publication helper must be able to unlink the staging name
// on Windows. Do not keep a cloned staging handle past its callback.
fn file_key(file: &std::fs::File) -> io::Result<(u64, u64, Option<cap_std::time::SystemTime>)> {
    let metadata = cap_std::fs::File::from_std(file.try_clone()?).metadata()?;
    Ok((metadata.dev(), metadata.ino(), metadata.created().ok()))
}

/// A user may switch away and back, or delete and recreate a branch at the
/// very same commit. Its spelling and tip alone do not preserve the approval.
pub(super) struct Source {
    tip: Oid,
    head: Handle,
    branch: Handle,
}

impl Source {
    pub(super) fn capture(pin: &Pinned, original: &str, protected: &[Handle]) -> Option<Self> {
        let admin = pin.admin_dir().ok()?;
        let common = pin.common_dir().ok()?;
        let heads = directory(&common, &["refs", "heads"], false, protected).ok()?;
        if current(&admin).ok()? != original {
            return None;
        }
        let tip = super::head_id(&pin.repository().ok()?).ok()??;
        Some(Self {
            tip,
            head: file_handle(&admin, "HEAD")?,
            branch: file_handle(&heads, original)?,
        })
    }
}

struct Original<'a> {
    dir: &'a Dir,
    name: &'a str,
    id: Handle,
    text: String,
}

impl<'a> Original<'a> {
    fn read(dir: &'a Dir, name: &'a str, limit: usize) -> Result<Self, Block> {
        let id = file_handle(dir, name).ok_or(Block::Unavailable)?;
        let text = refs::ref_file(dir, name, limit)
            .map_err(|_| Block::Unavailable)?
            .ok_or(Block::Unavailable)?;
        Ok(Self {
            dir,
            name,
            id,
            text,
        })
    }

    fn unchanged(&self) -> bool {
        file_handle(self.dir, self.name).as_ref() == Some(&self.id)
            && refs::ref_file(self.dir, self.name, self.text.len())
                .ok()
                .flatten()
                .as_deref()
                == Some(&self.text)
    }
}

// A rollback can discard only our own intact, unpublished copies. Leave a
// replaced or modified file for the local operator to inspect.
struct Added<'a> {
    dir: &'a Dir,
    name: &'a str,
    id: Option<Handle>,
    text: &'a str,
    keep: bool,
}
impl<'a> Added<'a> {
    fn new(
        dir: &'a Dir,
        name: &'a str,
        text: &'a str,
        original: &Handle,
        check: impl FnOnce() -> Result<(), Block>,
    ) -> Result<Self, Block> {
        let mut added = Self {
            dir,
            name,
            id: None,
            text,
            keep: false,
        };
        let mut staged = None;
        crate::files::publish_new(
            dir,
            name,
            |mut file| {
                file.set_permissions(original.as_file().metadata()?.permissions())?;
                file.write_all(text.as_bytes())?;
                staged = Some(file_key(file)?);
                Ok(())
            },
            || check().map_err(|_| BUSY),
        )
        .map_err(|_| Block::Interrupted)?;
        let installed = file_handle(dir, name).ok_or(Block::Interrupted)?;
        if Some(file_key(installed.as_file()).map_err(|_| Block::Interrupted)?) != staged {
            return Err(Block::Interrupted);
        }
        added.id = Some(installed);
        if !added.unchanged() {
            return Err(Block::Interrupted);
        }
        Ok(added)
    }
    fn unchanged(&self) -> bool {
        self.id.is_some()
            && file_handle(self.dir, self.name) == self.id
            && refs::ref_file(self.dir, self.name, self.text.len())
                .ok()
                .flatten()
                .as_deref()
                == Some(self.text)
    }
}
impl Drop for Added<'_> {
    fn drop(&mut self) {
        if !self.keep && self.unchanged() {
            let _ = self.dir.remove_file(self.name);
        }
    }
}

/// Publishing HEAD consumes HEAD.lock. Reacquire it before inspecting other
/// worktrees, and compare the HEAD inode *we installed*, not just its spelling.
/// A writer winning that interval must keep both branches and both reflogs.
fn retire_original(
    head: &Original<'_>,
    old_ref: &Original<'_>,
    old_log: &Original<'_>,
    new_ref: &Added<'_>,
    new_log: &Added<'_>,
    inspect: impl Fn() -> Result<(), Block>,
    reservations: impl Fn() -> Result<(), Block>,
) -> Result<(), Block> {
    let lock =
        GitLock::acquire(head.dir, "HEAD.lock".into(), BUSY).map_err(|_| Block::Interrupted)?;
    #[cfg(unix)]
    for dir in [new_log.dir, new_ref.dir, head.dir] {
        dir.open(".")
            .and_then(|f| f.sync_all())
            .map_err(|_| Block::Interrupted)?;
    }
    let checked = |log_present| -> Result<(), Block> {
        // Do the potentially slow worktree walk before the final file checks.
        inspect()?;
        if !new_log.unchanged()
            || (log_present && !old_log.unchanged())
            || (!log_present && !missing(old_log.dir, old_log.name))
            || !new_ref.unchanged()
        {
            return Err(Block::Interrupted);
        }
        reservations()?;
        if !lock.owns_name().unwrap_or(false) || !head.unchanged() || !old_ref.unchanged() {
            return Err(Block::Interrupted);
        }
        Ok(())
    };
    checked(true)?;
    // Remove the old ref last. Its entire history is already present in the
    // new reflog. If interrupted, restore the original log only if still
    // authorized, using exclusive creation so a local writer always wins.
    old_log
        .dir
        .remove_file(old_log.name)
        .map_err(|_| Block::Interrupted)?;
    let retired = checked(false).and_then(|()| {
        old_ref
            .dir
            .remove_file(old_ref.name)
            .map_err(|_| Block::Interrupted)
    });
    if retired.is_err()
        && let Ok(mut restored) = Added::new(
            old_log.dir,
            old_log.name,
            &old_log.text,
            &old_log.id,
            || {
                reservations()?;
                old_ref.unchanged().then_some(()).ok_or(Block::Interrupted)
            },
        )
    {
        restored.keep = true;
    }
    retired
}

impl Entry {
    fn source<'a>(&'a self, store: &Store) -> Result<(&'a Pinned, Repository, Oid), Block> {
        let (pin, project, registration) = self
            .writes
            .get(store, &self.id)
            .map_err(|_| Block::Unavailable)?;
        guard(store, pin, project, registration, &self.writes.protected)
            .map_err(|_| Block::Interrupted)?;
        let repo = pin.repository().map_err(|_| Block::Unavailable)?;
        if repo.state() != git2::RepositoryState::Clean
            || !logs_enabled(&repo).map_err(|_| Block::Unavailable)?
        {
            return Err(Block::Unavailable);
        }
        let old = self.target.original();
        if current(&pin.admin_dir().map_err(|_| Block::Unavailable)?).map_err(|_| Block::Changed)?
            != old
        {
            return Err(Block::Changed);
        }
        let common = pin.common_dir().map_err(|_| Block::Unavailable)?;
        let branch = format!("refs/heads/{old}");
        let oid = pointer(&repo, &common, &branch).map_err(|_| Block::Changed)?;
        let approved = self.source.as_ref().ok_or(Block::Changed)?;
        let heads = directory(&common, &["refs", "heads"], false, &self.writes.protected)
            .map_err(|_| Block::Unavailable)?;
        let admin = pin.admin_dir().map_err(|_| Block::Unavailable)?;
        if approved.tip != oid
            || oid.is_zero()
            || file_handle(&admin, "HEAD").as_ref() != Some(&approved.head)
            || file_handle(&heads, old).as_ref() != Some(&approved.branch)
        {
            return Err(Block::Changed);
        }
        packed_collision(&common, &branch).map_err(|_| Block::Unavailable)?;
        free(&common, pin, &branch).map_err(|_| Block::Interrupted)?;
        Ok((pin, repo, oid))
    }

    pub(super) fn eligible(&self, store: &Store, name: Option<&str>) -> Result<(), Block> {
        let (pin, repo, _) = self.source(store)?;
        let old = self.target.original();
        no_tracking(&repo, old, name)?;
        if let Some(new) = name {
            let common = pin.common_dir().map_err(|_| Block::Unavailable)?;
            let branch = format!("refs/heads/{new}");
            packed_collision(&common, &branch).map_err(|_| Block::Collision)?;
            free(&common, pin, &branch).map_err(|_| Block::Collision)?;
            for parts in [&["refs", "heads"][..], &["logs", "refs", "heads"]] {
                let d = directory(&common, parts, false, &self.writes.protected)
                    .map_err(|_| Block::Unavailable)?;
                if !missing(&d, new) {
                    return Err(Block::Collision);
                }
            }
        }
        Ok(())
    }

    pub(super) fn rename(&self, store: &Store, name: &str) -> Result<(), (Publication, Block)> {
        let mut phase = Publication::Unchanged;
        self.publish(store, name, &mut phase)
            .map_err(|error| (phase, error))
    }

    fn publish(&self, store: &Store, new: &str, phase: &mut Publication) -> Result<(), Block> {
        self.eligible(store, Some(new))?;
        let (pin, repo, oid) = self.source(store)?;
        let old = self.target.original();
        let common = pin.common_dir().map_err(|_| Block::Unavailable)?;
        let admin = pin.admin_dir().map_err(|_| Block::Unavailable)?;
        let open = |path: &[&str]| {
            directory(&common, path, false, &self.writes.protected).map_err(|_| Block::Unavailable)
        };
        let names = ["refs", "heads"];
        let logs = ["logs", "refs", "heads"];
        let heads = open(&names)?;
        let history = open(&logs)?;
        let old_ref = Original::read(&heads, old, 256)?;
        let old_log = Original::read(&history, old, LOG_LIMIT)?;
        let old_head = Original::read(&admin, "HEAD", 2048)?;
        if old_ref.text != format!("{oid}\n")
            || old_head.text != format!("ref: refs/heads/{old}\n")
            || !old_log.text.ends_with('\n')
            || old_log
                .text
                .lines()
                .next_back()
                .and_then(|line| line.split_whitespace().nth(1))
                != Some(oid.to_string().as_str())
        {
            return Err(Block::Unavailable);
        }
        let reservations = [
            (&common, "config.lock".to_owned()),
            (&common, "packed-refs.lock".to_owned()),
            (&heads, format!("{old}.lock")),
            (&heads, format!("{new}.lock")),
            (&history, format!("{old}.lock")),
            (&history, format!("{new}.lock")),
            (&admin, "index.lock".to_owned()),
        ]
        .into_iter()
        .map(|(dir, key)| GitLock::acquire(dir, key, BUSY).map_err(|_| Block::Interrupted))
        .collect::<Result<Vec<_>, _>>()?;
        let mut head =
            GitLock::acquire(&admin, "HEAD.lock".into(), BUSY).map_err(|_| Block::Interrupted)?;
        head.file
            .set_permissions(
                crate::files::single_regular(&admin, "HEAD", false)
                    .map_err(|_| Block::Unavailable)?
                    .metadata()
                    .map_err(|_| Block::Unavailable)?
                    .permissions(),
            )
            .map_err(|_| Block::Interrupted)?;
        writeln!(head.file, "ref: refs/heads/{new}").map_err(|_| Block::Interrupted)?;
        head.file.sync_all().map_err(|_| Block::Interrupted)?;
        let stable = || -> Result<(), Block> {
            if reservations
                .iter()
                .any(|lock| !lock.owns_name().unwrap_or(false))
                || dir_id(&open(&names)?).map_err(|_| Block::Unavailable)?
                    != dir_id(&heads).map_err(|_| Block::Unavailable)?
                || dir_id(&open(&logs)?).map_err(|_| Block::Unavailable)?
                    != dir_id(&history).map_err(|_| Block::Unavailable)?
            {
                return Err(Block::Interrupted);
            }
            Ok(())
        };
        let ready = || -> Result<(), Block> {
            let (_, current_repo, _) = self.source(store)?;
            no_tracking(&current_repo, old, None)?;
            free(&common, pin, &format!("refs/heads/{new}")).map_err(|_| Block::Collision)?;
            stable()?;
            if !old_log.unchanged()
                || !old_ref.unchanged()
                || !old_head.unchanged()
                || !head.owns_name().unwrap_or(false)
            {
                return Err(Block::Changed);
            }
            Ok(())
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Block::Unavailable)?
            .as_secs();
        let next_log = format!(
            "{}{oid} {oid} Ruca <ruca@localhost> {now} +0000\tBranch: renamed refs/heads/{old} to refs/heads/{new}\n",
            old_log.text
        );
        // publish_new can fail after creating the destination (for example
        // when reopening it for verification). Never mark such an attempt
        // retryable unless the entire operation is known to be untouched.
        let mut new_log = Added::new(&history, new, &next_log, &old_log.id, || {
            ready()?;
            no_tracking(&repo, old, Some(new))?;
            *phase = Publication::Interrupted;
            Ok(())
        })?;
        let mut new_ref = Added::new(&heads, new, &old_ref.text, &old_ref.id, || {
            ready()?;
            if !new_log.unchanged() {
                return Err(Block::Interrupted);
            }
            no_tracking(&repo, old, Some(new))
        })
        .inspect_err(|_| {
            if !missing(&heads, new) {
                new_log.keep = true;
            }
        })?;
        // The new ref is visible to other worktrees now. In particular, a
        // subsequent failure of free() must not remove a selected branch.
        new_ref.keep = true;
        new_log.keep = true;
        ready()?;
        if !new_ref.unchanged() || !new_log.unchanged() {
            return Err(Block::Interrupted);
        }
        let installed = Original {
            dir: &admin,
            name: "HEAD",
            id: Handle::from_file(
                head.file
                    .try_clone()
                    .map_err(|_| Block::Interrupted)?
                    .into_std(),
            )
            .map_err(|_| Block::Interrupted)?,
            text: format!("ref: refs/heads/{new}\n"),
        };
        head.publish("HEAD").map_err(|_| Block::Interrupted)?;
        retire_original(
            &installed,
            &old_ref,
            &old_log,
            &new_ref,
            &new_log,
            || {
                pin.repository().map_err(|_| Block::Unavailable)?;
                free(&common, pin, &format!("refs/heads/{old}")).map_err(|_| Block::Interrupted)
            },
            stable,
        )
    }
}
