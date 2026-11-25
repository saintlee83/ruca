//! Resolve exactly one operator-selected conflict version without invoking Git commands or filters.
use super::{Answer, BAD, DENIED, Fault, INVALID, Pinned, head_id, index_edit};
use crate::{
    files::{self, IndexFiles},
    shares::Shares,
};
use anyhow::{Result, ensure};
use cap_std::fs::Dir;
use git2::{Index, Oid, RepositoryState};
use ruca_workspace::{Project, ProjectKind, Store, index::conflict::Resolution};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const CHANGED: Fault = (
    "git_conflict_changed",
    "The approved conflict changed. Refresh its status and approval.",
);
const LIMIT: u64 = 4 * 1024 * 1024;
type Stages = [Option<(Oid, u32)>; 3];
struct File {
    handle: Handle,
    bytes: files::Snapshot,
    mode: u32,
}
struct Entry {
    pin: Pinned,
    project: Project,
    generation: String,
    protected: Vec<Handle>,
    path: String,
    parent: Handle,
    resolution: Resolution,
    head: Option<Oid>,
    state: RepositoryState,
    stages: Stages,
    file: Option<File>,
    used: Mutex<bool>,
}
pub(crate) struct Grants(Vec<Entry>);

fn directory_id(dir: &Dir) -> Result<Handle, Fault> {
    Handle::from_file(dir.try_clone().map_err(|_| DENIED)?.into_std_file()).map_err(|_| DENIED)
}
fn stages(index: &Index, path: &str) -> Result<Stages, Fault> {
    index_edit::check_entries(index, path)?;
    if index.get_path(Path::new(path), 0).is_some() {
        return Err(CHANGED);
    }
    Ok([1, 2, 3].map(|stage| {
        index
            .get_path(Path::new(path), stage)
            .map(|e| (e.id, e.mode))
    }))
}
fn status(stages: &Stages) -> Result<&'static str, Fault> {
    match stages.map(|e| e.is_some()) {
        [true, false, false] => Ok("DD"),
        [false, true, false] => Ok("AU"),
        [true, true, false] => Ok("UD"),
        [false, false, true] => Ok("UA"),
        [true, false, true] => Ok("DU"),
        [false, true, true] => Ok("AA"),
        [true, true, true] => Ok("UU"),
        _ => Err(CHANGED),
    }
}
fn fallback(stages: &Stages) -> u32 {
    stages[1]
        .or(stages[2])
        .or(stages[0])
        .map_or(0o100644, |(_, mode)| mode)
}
impl Grants {
    pub(crate) fn open(
        store: &Store,
        values: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(3) && values.len() <= 48,
            "Choose up to sixteen exact conflict resolutions"
        );
        let mut entries: Vec<Entry> = Vec::new();
        for v in values.chunks_exact(3) {
            let share = Shares::open(store, &[PathBuf::from(&v[0])])?
                .0
                .pop()
                .unwrap();
            let project = store.get(&share.project)?;
            ensure!(
                project.kind == ProjectKind::Git,
                "Choose an active Git worktree"
            );
            let protected =
                files::validate_edits(std::slice::from_ref(&share), store, credentials)?;
            let pin = Pinned::open(share)?;
            let resolution = Resolution::from_wire(&v[2]).ok_or_else(|| {
                anyhow::anyhow!("Choose mark_resolved, keep_file or keep_deletion")
            })?;
            let path = &v[1];
            ensure!(
                !entries.iter().any(|e| e.pin.share.id == pin.share.id
                    && e.path == *path
                    && e.resolution == resolution),
                "Repeated conflict approval"
            );
            let capture = || -> Result<_, Fault> {
                super::path(path)?;
                let repo = pin.repository()?;
                let index = repo.index().map_err(|_| BAD)?;
                let stages = stages(&index, path)?;
                let scope = IndexFiles::open(store, &pin.share, &protected)?;
                let parent = directory_id(&scope.parent(path)?)?;
                let file = scope
                    .file(path)?
                    .map(|f| -> Result<_, Fault> {
                        let mode = index_edit::file_mode(
                            &repo,
                            &f.metadata().map_err(|_| CHANGED)?,
                            fallback(&stages),
                        )?;
                        let handle = Handle::from_file(f.into_std()).map_err(|_| CHANGED)?;
                        let bytes =
                            files::snapshot_limit(handle.as_file(), io::sink(), false, LIMIT)
                                .map_err(|_| CHANGED)?;
                        Ok(File {
                            handle,
                            bytes,
                            mode,
                        })
                    })
                    .transpose()?;
                if !resolution.allowed_for(status(&stages)?, file.is_some()) {
                    return Err(CHANGED);
                }
                if resolution != Resolution::KeepDeletion
                    && index_edit::custom_filter(&repo, Path::new(path))?
                {
                    return Err(DENIED);
                }
                Ok((head_id(&repo)?, repo.state(), stages, parent, file))
            };
            let (head, state, stages, parent, file) =
                capture().map_err(|(_, m)| anyhow::anyhow!("{m}"))?;
            let generation = store.grant_repo_settings(&project)?;
            entries.push(Entry {
                pin,
                project,
                generation,
                protected,
                path: path.clone(),
                parent,
                resolution,
                head,
                state,
                stages,
                file,
                used: Mutex::new(false),
            });
        }
        Ok(Self(entries))
    }
    pub(crate) fn apply(&self, store: &Store, p: &Value) -> Answer {
        if p.as_object().is_none_or(|o| o.len() != 3) {
            return Err(INVALID);
        }
        let work = p["worktree"].as_str().ok_or(INVALID)?;
        let path = p["filePath"].as_str().ok_or(INVALID)?;
        let resolution = p["resolution"]
            .as_str()
            .and_then(Resolution::from_wire)
            .ok_or(INVALID)?;
        let entry = self
            .0
            .iter()
            .find(|e| e.pin.share.matches(work) && e.path == path && e.resolution == resolution)
            .ok_or(DENIED)?;
        entry.apply(store)?;
        Ok(json!({"ok":true}))
    }
}
impl Entry {
    fn apply(&self, store: &Store) -> Result<(), Fault> {
        let mut used = self.used.lock().map_err(|_| CHANGED)?;
        let _catalog = store
            .hold_repo_settings_grant(&self.project, &self.generation)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        self.pin.share.active(store)?;
        if *used {
            return Err(CHANGED);
        }
        let scope = IndexFiles::open(store, &self.pin.share, &self.protected)?;
        let repo = self.pin.repository()?;
        let path = &self.path;
        let parent = scope.parent(path)?;
        let leaf = path.rsplit('/').next().ok_or(INVALID)?;
        let check_parent = || {
            scope.recheck(store)?;
            if directory_id(&scope.parent(path)?)? != self.parent
                || head_id(&self.pin.repository()?)? != self.head
                || repo.state() != self.state
            {
                return Err(CHANGED);
            }
            Ok(())
        };
        check_parent()?;
        let deleting = self.resolution == Resolution::KeepDeletion;
        // On Windows the temporary source handle denies write/delete sharing; on Unix the
        // checks at publication also catch local editors which do not honor advisory locks.
        let source = self
            .file
            .as_ref()
            .map(|_| files::source_handle(&parent, leaf, deleting))
            .transpose()?;
        let verify = |mut output: Option<&mut Vec<u8>>| -> Result<(), Fault> {
            check_parent()?;
            match (&self.file, &source, scope.file(path)?) {
                (None, None, None) => Ok(()),
                (Some(b), Some(src), Some(named)) => {
                    let meta = named.metadata().map_err(|_| CHANGED)?;
                    if b.handle != *src
                        || Handle::from_file(named.into_std()).map_err(|_| CHANGED)? != *src
                        || index_edit::file_mode(&repo, &meta, fallback(&self.stages))? != b.mode
                    {
                        return Err(CHANGED);
                    }
                    let snapshot = match output.as_mut() {
                        Some(buf) => files::snapshot_limit(src.as_file(), buf, false, LIMIT),
                        None => files::snapshot_limit(src.as_file(), io::sink(), false, LIMIT),
                    }
                    .map_err(|_| CHANGED)?;
                    if b.bytes.same_bytes(&snapshot) {
                        Ok(())
                    } else {
                        Err(CHANGED)
                    }
                }
                _ => Err(CHANGED),
            }
        };
        let _activity =
            ruca_workspace::index::activity::begin_in(store.profile_dir(), &self.pin.share.path)
                .map_err(|_| BAD)?;
        index_edit::edit_and_publish(
            &self.pin,
            &repo,
            |index| {
                if stages(index, path)? != self.stages {
                    return Err(CHANGED);
                }
                let mut bytes = Vec::new();
                verify((!deleting).then_some(&mut bytes))?;
                let entry = if deleting {
                    None
                } else {
                    if index_edit::custom_filter(&repo, Path::new(path))? {
                        return Err(DENIED);
                    }
                    let mut writer = repo.blob_writer(Some(Path::new(path))).map_err(|_| BAD)?;
                    writer.write_all(&bytes).map_err(|_| BAD)?;
                    Some((
                        writer.commit().map_err(|_| BAD)?,
                        self.file.as_ref().ok_or(CHANGED)?.mode,
                    ))
                };
                index_edit::set_entry(index, path, true, entry)
            },
            |lock| {
                verify(None)?;
                if deleting && let (Some(source), Some(file)) = (&source, &self.file) {
                    return keep_deletion(
                        store,
                        &self.pin.share.path,
                        path,
                        &parent,
                        source,
                        file,
                        || {
                            check_parent()?;
                            if scope.file(path)?.is_some() {
                                return Err(CHANGED);
                            }
                            lock.publish("index")
                        },
                        check_parent,
                    );
                }
                lock.publish("index")
            },
        )?;
        *used = true;
        Ok(())
    }
}

// A crash between moving the selected working file and publishing the index must not lose
// the owner's version. Keep the verified original and its origin in a private recovery journal.
#[allow(clippy::too_many_arguments)]
fn keep_deletion(
    store: &Store,
    worktree: &Path,
    path: &str,
    parent: &Dir,
    source: &Handle,
    file: &File,
    publish: impl FnOnce() -> Result<(), Fault>,
    can_restore: impl FnOnce() -> Result<(), Fault>,
) -> Result<(), Fault> {
    use ruca_workspace::file_import::publish::move_new;
    let leaf = path.rsplit('/').next().ok_or(INVALID)?;
    let root = ruca_sessions::owner_directory(&store.profile_dir().join("git-conflict-recovery"))
        .map_err(|_| BAD)?;
    let journal_path = root.join(uuid::Uuid::new_v4().to_string());
    let journal = ruca_sessions::owner_directory(&journal_path)
        .and_then(|p| Dir::open_ambient_dir(p, cap_std::ambient_authority()))
        .map_err(|_| BAD)?;
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    let mut record = journal.open_with("origin.json", &opts).map_err(|_| BAD)?;
    serde_json::to_writer(&mut record, &json!({"worktree":worktree,"filePath":path}))
        .map_err(|_| BAD)?;
    record.sync_all().map_err(|_| BAD)?;
    drop(record);
    #[cfg(unix)]
    {
        journal
            .open(".")
            .and_then(|f| f.sync_all())
            .map_err(|_| BAD)?;
        std::fs::File::open(&root)
            .and_then(|f| f.sync_all())
            .map_err(|_| BAD)?;
        std::fs::File::open(store.profile_dir())
            .and_then(|f| f.sync_all())
            .map_err(|_| BAD)?;
    }
    let clear = || {
        let _ = journal.remove_file("origin.json");
        let _ = journal.try_clone().and_then(Dir::remove_open_dir);
    };
    if move_new(source.as_file(), parent, leaf, &journal, "entry").is_err() {
        clear();
        return Err(CHANGED);
    }
    let result = (|| {
        #[cfg(unix)]
        {
            journal
                .open(".")
                .and_then(|f| f.sync_all())
                .map_err(|_| BAD)?;
            parent
                .open(".")
                .and_then(|f| f.sync_all())
                .map_err(|_| BAD)?;
        }
        let named = files::single_regular(&journal, "entry", false)?;
        let named = Handle::from_file(named.into_std()).map_err(|_| CHANGED)?;
        if named != file.handle {
            return Err(CHANGED);
        }
        let bytes = files::snapshot_limit(named.as_file(), io::sink(), false, LIMIT)
            .map_err(|_| CHANGED)?;
        if !bytes.same_bytes(&file.bytes) {
            return Err(CHANGED);
        }
        publish()
    })();
    if let Err(fault) = result {
        if can_restore().is_err()
            || move_new(source.as_file(), &journal, "entry", parent, leaf).is_err()
        {
            return Err((
                "git_conflict_recovery_required",
                "Inspect the retained working entry in git-conflict-recovery before retrying.",
            ));
        }
        clear();
        return Err(fault);
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[test]
    fn failed_conflict_publication_restores_without_replacing_a_competing_file()
    -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().canonicalize()?.join("profile");
        fs::create_dir(&profile)?;
        fs::set_permissions(&profile, fs::Permissions::from_mode(0o700))?;
        let store = Store::new(profile.clone());
        let path = tmp.path().join("work");
        fs::create_dir(&path)?;
        let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
        let leaf = "selected";
        fs::write(path.join(leaf), "approved")?;
        let handle = Handle::from_path(path.join(leaf))?;
        let bytes = files::snapshot_limit(handle.as_file(), io::sink(), false, LIMIT)?;
        let file = File {
            handle,
            bytes,
            mode: 0o100644,
        };
        assert_eq!(
            keep_deletion(
                &store,
                &path,
                leaf,
                &dir,
                &file.handle,
                &file,
                || Err(BAD),
                || Ok(())
            ),
            Err(BAD)
        );
        assert_eq!(dir.read(leaf)?, b"approved");
        fs::rename(path.join(leaf), path.join("original"))?;
        fs::write(path.join(leaf), "substituted")?;
        assert_eq!(
            keep_deletion(
                &store,
                &path,
                leaf,
                &dir,
                &file.handle,
                &file,
                || panic!("wrong object reached publication"),
                || Ok(())
            ),
            Err(CHANGED)
        );
        assert_eq!(dir.read(leaf)?, b"substituted");
        fs::remove_file(path.join(leaf))?;
        fs::rename(path.join("original"), path.join(leaf))?;
        let reply = keep_deletion(
            &store,
            &path,
            leaf,
            &dir,
            &file.handle,
            &file,
            || {
                dir.write(leaf, b"new entry").unwrap();
                Err(BAD)
            },
            || Ok(()),
        );
        assert_eq!(reply.unwrap_err().0, "git_conflict_recovery_required");
        assert_eq!(dir.read(leaf)?, b"new entry");
        let records =
            fs::read_dir(profile.join("git-conflict-recovery"))?.collect::<io::Result<Vec<_>>>()?;
        assert_eq!(records.len(), 1);
        assert_eq!(fs::read(records[0].path().join("entry"))?, b"approved");
        Ok(())
    }
}
