use super::*;
use ruca_workspace::file_import::publish::move_new;
use std::io::Write;

fn root(store: &Store) -> io::Result<PathBuf> {
    ruca_sessions::owner_directory(&store.profile_dir().join("git-discard-recovery"))
}
pub(super) fn pin(store: &Store) -> io::Result<Handle> {
    Handle::from_path(root(store)?)
}
fn sync(dir: &Dir) -> Result<(), Fault> {
    #[cfg(unix)]
    dir.open(".").and_then(|f| f.sync_all()).map_err(|_| BAD)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
fn prepare(
    repo: &Repository,
    journal: &Dir,
    entry: &str,
    id: Oid,
    mode: u32,
) -> Result<Handle, Fault> {
    let blob = repo.find_blob(id).map_err(|_| BAD)?;
    if blob.content().len() > LIMIT as usize
        || Oid::hash_object_ext(ObjectType::Blob, blob.content(), repo.object_format())
            .map_err(|_| BAD)?
            != id
    {
        return Err(UNSUPPORTED);
    }
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.mode(if mode == 0o100755 { 0o700 } else { 0o600 });
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut f = journal.open_with(entry, &opts).map_err(|_| BAD)?;
    f.write_all(blob.content())
        .and_then(|_| f.sync_all())
        .map_err(|_| BAD)?;
    drop(f);
    files::source_handle(journal, entry, true)
}
struct Planned<'a> {
    item: &'a Selected,
    parent: Dir,
    before: Option<Handle>,
    original_name: String,
    stage: Option<Handle>,
    staged_bytes: Option<files::Snapshot>,
    stage_name: String,
    saved: bool,
    published: bool,
}
impl Planned<'_> {
    fn current(&self, scope: &IndexFiles<'_>) -> Result<(), Fault> {
        if dir_id(&scope.parent(&self.item.name)?)? != self.item.parent {
            return Err(STALE);
        }
        Ok(())
    }
    fn backup(&mut self, dir: &Dir) -> Result<(), Fault> {
        if let Some(source) = &self.before {
            move_new(
                source.as_file(),
                &self.parent,
                self.item.leaf(),
                dir,
                &self.original_name,
            )
            .map_err(|_| STALE)?;
            self.saved = true;
            if named(dir, &self.original_name)? != *source {
                return Err(RECOVER);
            }
            let original = self.item.original.as_ref().ok_or(RECOVER)?;
            let stored = files::snapshot_limit(source.as_file(), io::sink(), false, LIMIT)
                .map_err(|_| STALE)?;
            if !stored.same_bytes(&original.bytes) {
                return Err(STALE);
            }
            sync(&self.parent)?;
            sync(dir)?;
        }
        Ok(())
    }
    fn restore_index(&mut self, dir: &Dir) -> Result<(), Fault> {
        if let Some(stage) = &self.stage {
            if named(dir, &self.stage_name)? != *stage {
                return Err(RECOVER);
            }
            move_new(
                stage.as_file(),
                dir,
                &self.stage_name,
                &self.parent,
                self.item.leaf(),
            )
            .map_err(|_| STALE)?;
            self.published = true;
            if named(&self.parent, self.item.leaf())? != *stage {
                return Err(RECOVER);
            }
            sync(&self.parent)?;
            sync(dir)?;
        }
        Ok(())
    }
    fn verify_published(&self, scope: &IndexFiles<'_>) -> Result<(), Fault> {
        self.current(scope)?;
        match (&self.stage, &self.staged_bytes) {
            (Some(stage), Some(expected)) if self.published => {
                let observed = files::snapshot_limit(stage.as_file(), io::sink(), false, LIMIT)
                    .map_err(|_| RECOVER)?;
                if named(&self.parent, self.item.leaf())? != *stage
                    || !observed.same_bytes(expected)
                {
                    return Err(RECOVER);
                }
            }
            (None, None) if scope.file(&self.item.name)?.is_none() => (),
            _ => return Err(RECOVER),
        }
        Ok(())
    }
    fn rollback(&self, scope: &IndexFiles<'_>, dir: &Dir) -> Result<(), Fault> {
        if !self.saved && !self.published {
            return Ok(());
        }
        self.current(scope)?;
        if self.published {
            let stage = self.stage.as_ref().ok_or(RECOVER)?;
            // Never displace a competing edit, even if it kept the same inode.
            self.verify_published(scope)?;
            move_new(
                stage.as_file(),
                &self.parent,
                self.item.leaf(),
                dir,
                &self.stage_name,
            )
            .map_err(|_| RECOVER)?;
        }
        if self.saved {
            let source = self.before.as_ref().ok_or(RECOVER)?;
            if named(dir, &self.original_name)? != *source {
                return Err(RECOVER);
            }
            move_new(
                source.as_file(),
                dir,
                &self.original_name,
                &self.parent,
                self.item.leaf(),
            )
            .map_err(|_| RECOVER)?;
            if named(&self.parent, self.item.leaf())? != *source {
                return Err(RECOVER);
            }
        }
        sync(&self.parent)?;
        sync(dir)
    }
}

/// Stage every replacement and sync the recovery map before the first
/// move. On failure, roll back in reverse order without clobbering any
/// file a local editor created while the original was out of the way.
pub(super) fn restore(
    store: &Store,
    pin: &Pinned,
    repo: &Repository,
    scope: &IndexFiles<'_>,
    items: &[&Selected],
    recovery: &Handle,
    verify: impl Fn() -> Result<(), Fault>,
) -> Result<Uuid, Fault> {
    let root_path = root(store).map_err(|_| DENIED)?;
    if Handle::from_path(&root_path).map_err(|_| DENIED)? != *recovery {
        return Err(DENIED);
    }
    let id = Uuid::new_v4();
    let tmp = tempfile::Builder::new()
        .prefix(&id.to_string())
        .rand_bytes(0)
        .tempdir_in(&root_path)
        .map_err(|_| BAD)?;
    let journal =
        Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority()).map_err(|_| BAD)?;
    let pinned = dir_id(&journal)?;
    let stable = || {
        if Handle::from_path(&root_path).map_err(|_| DENIED)? != *recovery
            || Handle::from_path(root_path.join(id.to_string())).map_err(|_| DENIED)? != pinned
        {
            return Err(RECOVER);
        }
        Ok(())
    };
    let mut steps = Vec::new();
    let mut rows = Vec::new();
    for (i, &item) in items.iter().enumerate() {
        let parent = scope.parent(&item.name)?;
        let before = item
            .original
            .as_ref()
            .map(|_| files::source_handle(&parent, item.leaf(), true))
            .transpose()?;
        item.confirm(scope, repo, before.as_ref())?;
        let original_name = format!("original-{i}");
        let stage_name = format!("index-{i}");
        let stage = item
            .indexed
            .map(|(id, mode)| prepare(repo, &journal, &stage_name, id, mode))
            .transpose()?;
        rows.push(json!({"path":item.name,"original":before.as_ref().map(|_|&original_name),"indexBlob":item.indexed.map(|v|v.0.to_string())}));
        let staged_bytes = stage
            .as_ref()
            .map(|f| files::snapshot_limit(f.as_file(), io::sink(), false, LIMIT))
            .transpose()
            .map_err(|_| BAD)?;
        steps.push(Planned {
            staged_bytes,
            item,
            parent,
            before,
            original_name,
            stage,
            stage_name,
            saved: false,
            published: false,
        });
    }
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    let mut record = journal.open_with("origin.json", &opts).map_err(|_| BAD)?;
    serde_json::to_writer(
        &mut record,
        &json!({"worktree":pin.share.path,"files":rows}),
    )
    .map_err(|_| BAD)?;
    record.sync_all().map_err(|_| BAD)?;
    drop(record);
    sync(&journal)?;
    #[cfg(unix)]
    for path in [root_path.as_path(), store.profile_dir()] {
        std::fs::File::open(path)
            .and_then(|f| f.sync_all())
            .map_err(|_| BAD)?;
    }
    stable()?;
    verify()?;
    // No code after this point cleans a recovery tree automatically.
    let _retained = tmp.keep();
    let result = (|| {
        for step in &mut steps {
            stable()?;
            step.item.confirm(scope, repo, step.before.as_ref())?;
            step.backup(&journal)?;
        }
        verify()?;
        for step in &mut steps {
            stable()?;
            step.current(scope)?;
            if scope.file(&step.item.name)?.is_some() {
                return Err(STALE);
            }
            step.restore_index(&journal)?;
        }
        stable()?;
        verify()?;
        for step in &steps {
            step.verify_published(scope)?;
        }
        Ok(())
    })();
    if let Err(fault) = result {
        let mut recovered = true;
        for step in steps.iter().rev() {
            if step.rollback(scope, &journal).is_err() {
                recovered = false;
            }
        }
        if !recovered || fault == RECOVER {
            eprintln!("Inspect git-discard-recovery/{id}/origin.json before retrying");
            return Err(RECOVER);
        }
        return Err(fault);
    }
    Ok(id)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, process::Command};
    #[test]
    fn failure_during_publication_never_overwrites_a_racing_local_edit() -> anyhow::Result<()> {
        for phase in [0, 1, 2] {
            let tmp = tempfile::tempdir()?;
            let path = tmp.path().join("repo");
            fs::create_dir(&path)?;
            let git = |args: &[&str]| -> anyhow::Result<()> {
                let status = Command::new("git")
                    .args([
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=test@example.invalid",
                    ])
                    .args(args)
                    .current_dir(&path)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .status()?;
                anyhow::ensure!(status.success(), "fixture Git failed");
                Ok(())
            };
            git(&["init", "-b", "main", "--quiet"])?;
            git(&["config", "core.autocrlf", "false"])?;
            for file in ["a", "b"] {
                fs::write(path.join(file), "base")?;
            }
            git(&["add", "."])?;
            git(&["commit", "-qm", "base"])?;
            for file in ["a", "b"] {
                fs::write(path.join(file), "owner changes")?;
            }
            let store = Store::new(tmp.path().join("profile"));
            store.add(&path)?;
            let shares = crate::shares::Shares::open(&store, std::slice::from_ref(&path))?;
            let pinned = Pinned::open(shares.0.into_iter().next().unwrap())?;
            let repo = pinned.repository().unwrap();
            let scope = IndexFiles::open(&store, &pinned.share, &[]).unwrap();
            let files =
                ["a", "b"].map(|name| Selected::capture(&repo, &scope, name, "tracked").unwrap());
            let count = Cell::new(0usize);
            let result = restore(
                &store,
                &pinned,
                &repo,
                &scope,
                &[&files[0], &files[1]],
                &pin(&store)?,
                || {
                    count.set(count.get() + 1);
                    if count.get() == 2 && phase == 1 {
                        fs::write(path.join("b"), "new local file").unwrap();
                    }
                    if count.get() == 3 {
                        if phase == 2 {
                            fs::write(path.join("b"), "new local file").unwrap();
                        }
                        return Err(STALE);
                    }
                    Ok(())
                },
            );
            assert_eq!(
                result.unwrap_err(),
                if phase == 0 { STALE } else { RECOVER }
            );
            assert_eq!(fs::read_to_string(path.join("a"))?, "owner changes");
            if phase == 0 {
                assert_eq!(fs::read_to_string(path.join("b"))?, "owner changes");
            } else {
                assert_eq!(fs::read_to_string(path.join("b"))?, "new local file");
                let journal = root(&store)?.read_dir()?.next().unwrap()?.path();
                assert_eq!(
                    fs::read_to_string(journal.join("original-1"))?,
                    "owner changes"
                );
            }
        }
        Ok(())
    }
}
