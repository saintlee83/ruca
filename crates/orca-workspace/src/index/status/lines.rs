//! Optional, bounded numstat projection. Working bytes always come from the caller's scoped reader.
use super::{MAX_ROWS, current, head_id, rows};
use crate::{Store, index::local_files, invalid};
use cap_std::fs::Dir;
use git2::{DiffFindOptions, DiffOptions, ErrorCode, Index, ObjectType, Oid, Repository};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const FILE_LIMIT: usize = 2 * 1024 * 1024;
#[derive(Clone)]
pub enum Input {
    Bytes(Arc<[u8]>),
    Missing,
    Symlink,
    Large,
    Unavailable,
}
impl Input {
    fn data(&self) -> Option<&[u8]> {
        match self {
            Self::Missing => Some(&[]),
            Self::Bytes(v) => Some(v),
            _ => None,
        }
    }
}
/// Inspect one literal file anchored to a directory handle, skipping linked prefixes, nested
/// repositories, special files and aliases into a protected directory. Never follows the leaf.
pub fn working(root: &Dir, path: &str, remaining: usize, allowed: &dyn Fn(&Dir) -> bool) -> Input {
    fn read(
        root: &Dir,
        path: &Path,
        remaining: usize,
        allowed: &dyn Fn(&Dir) -> bool,
    ) -> io::Result<Input> {
        let parts = local_files::components(path)?;
        let (leaf, parents) = parts
            .split_last()
            .ok_or_else(|| invalid("Missing Git path"))?;
        let mut dir = root.try_clone()?;
        for name in parents {
            dir = local_files::real_dir(&dir, name)?;
            if !allowed(&dir) || local_files::child_root(&dir)? {
                return Ok(Input::Unavailable);
            }
        }
        let m = dir.symlink_metadata(leaf)?;
        if local_files::link(&m) {
            return Ok(Input::Symlink);
        }
        if !m.is_file() || cap_fs_ext::MetadataExt::nlink(&m) != 1 {
            return Ok(Input::Unavailable);
        }
        if m.len() > FILE_LIMIT as u64 {
            return Ok(Input::Large);
        }
        if m.len() > remaining as u64 {
            return Ok(Input::Unavailable);
        }
        Ok(Input::Bytes(
            local_files::small_file(&dir, leaf, m.len())?.into(),
        ))
    }
    match read(root, Path::new(path), remaining, allowed) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Input::Missing,
        Err(_) => Input::Unavailable,
    }
}

#[derive(Clone, Copy, Default)]
struct Counts {
    add: usize,
    remove: usize,
}
#[derive(Default)]
pub struct Cache {
    counts: Mutex<VecDeque<([u8; 32], Counts)>>,
    queue: Mutex<Queue>,
    ready: std::sync::Condvar,
}
#[derive(Default)]
struct Queue {
    active: bool,
    pending: [usize; 3],
}
pub struct Admission<'a>(&'a Cache);
impl Drop for Admission<'_> {
    fn drop(&mut self) {
        self.0
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active = false;
        self.0.ready.notify_all();
    }
}
impl Cache {
    pub fn admit(&self, tier: Option<&str>) -> io::Result<Admission<'_>> {
        let index = match tier {
            Some("interactive") => 0,
            Some("background") => 2,
            _ => 1,
        };
        let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
        if q.pending.iter().sum::<usize>() >= 4 {
            return Err(io::Error::other("Git read queue is full"));
        }
        q.pending[index] += 1;
        let blocked = |q: &mut Queue| q.active || q.pending[..index].iter().any(|n| *n > 0);
        let (mut q, _) = self
            .ready
            .wait_timeout_while(q, Duration::from_secs(6), blocked)
            .unwrap_or_else(|p| p.into_inner());
        q.pending[index] -= 1;
        if blocked(&mut q) {
            self.ready.notify_all();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Git read queue timed out",
            ));
        }
        q.active = true;
        Ok(Admission(self))
    }
}
struct Inputs<'a> {
    repo: &'a Repository,
    read: &'a dyn Fn(&str, usize) -> Input,
    cache: Option<&'a Cache>,
    files: BTreeMap<String, Input>,
    objects: BTreeMap<Oid, Input>,
    remaining: usize,
    deadline: Instant,
}
impl Inputs<'_> {
    fn accept(&mut self, data: Input) -> Input {
        if let Input::Bytes(ref v) = data {
            if v.len() > self.remaining {
                return Input::Unavailable;
            }
            self.remaining -= v.len();
        }
        data
    }
    fn work(&mut self, name: &str) -> Input {
        if let Some(v) = self.files.get(name) {
            return v.clone();
        }
        if self.remaining == 0 || Instant::now() >= self.deadline {
            return Input::Unavailable;
        }
        let v = self.accept((self.read)(name, self.remaining));
        self.files.insert(name.into(), v.clone());
        v
    }
    fn object(&mut self, id: Option<(Oid, u32)>) -> Input {
        let Some((id, mode)) = id else {
            return Input::Missing;
        };
        if !matches!(mode, 0o100644 | 0o100755 | 0o120000) {
            return Input::Unavailable;
        }
        if let Some(v) = self.objects.get(&id) {
            return v.clone();
        }
        if self.remaining == 0 || Instant::now() >= self.deadline {
            return Input::Unavailable;
        }
        let value = match self.repo.odb().and_then(|odb| odb.read_header(id)) {
            Ok((size, ObjectType::Blob)) if size > FILE_LIMIT => Input::Large,
            Ok((size, ObjectType::Blob)) if size <= self.remaining => self
                .repo
                .find_blob(id)
                .map(|b| Input::Bytes(Arc::from(b.content())))
                .unwrap_or(Input::Unavailable),
            _ => Input::Unavailable,
        };
        let value = self.accept(value);
        self.objects.insert(id, value.clone());
        value
    }
    fn compare(
        &self,
        path: &str,
        old: &Input,
        new: &Input,
        working: bool,
    ) -> Result<Option<Counts>, ()> {
        use git2::{AttrCheckFlags, AttrValue};
        let a = old.data().ok_or(())?;
        let b = new.data().ok_or(())?;
        // A staged-only read can rely on the granted index without reading working attributes.
        let flags = if working {
            AttrCheckFlags::FILE_THEN_INDEX
        } else {
            AttrCheckFlags::INDEX_ONLY
        } | AttrCheckFlags::NO_SYSTEM;
        let attr = |name| {
            self.repo
                .get_attr_bytes(Path::new(path), name, flags)
                .map(AttrValue::from_bytes)
                .map_err(|_| ())
        };
        let diff = attr("diff")?;
        if diff == AttrValue::False {
            return Ok(None);
        }
        let custom = |v| matches!(v, AttrValue::String(_) | AttrValue::Bytes(_));
        if custom(diff)
            || (working
                && (custom(attr("filter")?)
                    || custom(attr("working-tree-encoding")?)
                    || attr("ident")? == AttrValue::True))
        {
            return Err(());
        }
        if diff != AttrValue::True && (binary(a) || binary(b)) {
            return Ok(None);
        }
        let cleaned;
        let b = if working && b.windows(2).any(|pair| pair == b"\r\n") {
            let text = attr("text")?;
            let eol = attr("eol")?;
            let config = self.repo.config().map_err(|_| ())?;
            let autocrlf = match config.get_string("core.autocrlf") {
                Ok(v) => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "true" | "on" | "yes" | "1" | "input"
                ),
                Err(e) if e.code() == ErrorCode::NotFound => false,
                Err(_) => return Err(()),
            };
            let explicit = text == AttrValue::True
                || (matches!(eol, AttrValue::String("lf" | "crlf"))
                    && text == AttrValue::Unspecified);
            let auto =
                text == AttrValue::String("auto") || (text == AttrValue::Unspecified && autocrlf);
            if !explicit
                && auto
                && (binary(b)
                    || a.windows(2).any(|pair| pair == b"\r\n")
                    || b.split(|x| *x == b'\n')
                        .any(|line| line.strip_suffix(b"\r").unwrap_or(line).contains(&b'\r')))
            {
                // Git's auto classification also depends on the index version; avoid guessing.
                return Err(());
            }
            if explicit || auto {
                cleaned = b
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| {
                        (*c != b'\r' || b.get(i + 1) != Some(&b'\n')).then_some(*c)
                    })
                    .collect::<Vec<_>>();
                &cleaned
            } else {
                b
            }
        } else {
            b
        };
        if a == b {
            return Ok(Some(Counts::default()));
        }
        let key = self.cache.map(|_| {
            let mut h = Sha256::new();
            h.update((a.len() as u64).to_be_bytes());
            h.update(a);
            h.update(b);
            <[u8; 32]>::from(h.finalize())
        });
        if let (Some(cache), Some(key)) = (self.cache, key)
            && let Some((_, n)) = cache
                .counts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|(k, _)| *k == key)
        {
            return Ok(Some(*n));
        }
        let mut opts = DiffOptions::new();
        opts.force_text(diff == AttrValue::True);
        let patch = git2::Patch::from_buffers(a, None, b, None, Some(&mut opts)).map_err(|_| ())?;
        let (_, add, remove) = patch.line_stats().map_err(|_| ())?;
        let n = Counts { add, remove };
        if let (Some(cache), Some(key)) = (self.cache, key) {
            let mut c = cache.counts.lock().unwrap_or_else(|e| e.into_inner());
            if c.len() >= 256 {
                c.pop_front();
            }
            c.push_back((key, n));
        }
        Ok(Some(n))
    }
}
fn binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}
fn untracked(file: &Input) -> Result<Option<usize>, ()> {
    match file {
        Input::Symlink => Ok(Some(1)),
        Input::Large => Ok(None),
        Input::Bytes(b) if binary(b) => Ok(None),
        Input::Bytes(b) => Ok(Some(
            b.iter().filter(|b| **b == b'\n').count()
                + usize::from(!b.is_empty() && b.last() != Some(&b'\n')),
        )),
        _ => Err(()),
    }
}
pub(super) fn tree_file(
    tree: Option<&git2::Tree<'_>>,
    path: &str,
) -> Result<Option<(Oid, u32)>, ()> {
    match tree.map(|t| t.get_path(Path::new(path))) {
        Some(Ok(e)) => Ok(Some((e.id(), e.filemode() as u32))),
        Some(Err(e)) if e.code() != ErrorCode::NotFound => Err(()),
        _ => Ok(None),
    }
}
fn index_file(index: &Index, path: &str) -> Option<(Oid, u32)> {
    index.get_path(Path::new(path), 0).map(|e| (e.id, e.mode))
}
fn index_state(repo: &Repository) -> io::Result<(Index, [u8; 32])> {
    let mut idx = repo.index().map_err(io::Error::other)?;
    idx.read(true).map_err(io::Error::other)?;
    if idx.len() > 250000 {
        return Err(invalid("Git index exceeds the status statistics limit"));
    }
    let mut h = Sha256::new();
    for e in idx.iter() {
        h.update((e.path.len() as u64).to_be_bytes());
        h.update(&e.path);
        h.update(e.id.as_bytes());
        h.update(e.mode.to_be_bytes());
        h.update(e.flags.to_be_bytes());
        h.update(e.flags_extended.to_be_bytes());
    }
    Ok((idx, h.finalize().into()))
}
pub fn snapshot(repo: &Repository) -> io::Result<(Option<Oid>, Option<String>, [u8; 32])> {
    Ok((
        head_id(repo).map_err(io::Error::other)?,
        current(repo).map_err(io::Error::other)?,
        index_state(repo)?.1,
    ))
}
pub fn valid_base(s: &str) -> bool {
    (7..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub struct Options<'a> {
    pub ignored: bool,
    pub base: Option<&'a str>,
    pub reuse: bool,
}
pub fn report(
    repo: &Repository,
    opt: Options<'_>,
    visible: &dyn Fn(&str) -> bool,
    read: &dyn Fn(&str, usize) -> Input,
    cache: Option<&Cache>,
) -> io::Result<Value> {
    if opt.base.is_some_and(|b| !valid_base(b)) {
        return Err(invalid("Expected a 7-64 digit lowercase Git object name"));
    }
    let initial = (|| -> io::Result<_> {
        Ok((
            head_id(repo).map_err(io::Error::other)?,
            current(repo).map_err(io::Error::other)?,
            index_state(repo)?,
        ))
    })();
    let mut result = rows(repo, opt.ignored, visible).map_err(io::Error::other)?;
    if result["readError"].is_string() || result["didHitLimit"] == true {
        return Ok(result);
    }
    let (head, branch, (index, stamp)) = initial?;
    let from = head
        .map(|id| repo.find_commit(id).and_then(|c| c.tree()))
        .transpose()
        .map_err(io::Error::other)?;
    let mut inputs = Inputs {
        repo,
        read,
        cache: if opt.reuse { cache } else { None },
        files: BTreeMap::new(),
        objects: BTreeMap::new(),
        remaining: 32 * 1024 * 1024,
        deadline: Instant::now() + Duration::from_secs(6),
    };
    let entries = result["entries"]
        .as_array_mut()
        .ok_or_else(|| invalid("Missing Git status rows"))?;
    for row in entries.iter_mut() {
        let name = row["path"].as_str().unwrap_or_default();
        if row["conflictKind"].is_string()
            || (row["status"] == "renamed" && !row["oldPath"].is_string())
        {
            continue;
        }
        if row["area"] == "untracked" {
            if let Ok(Some(n)) = untracked(&inputs.work(name)) {
                row["added"] = n.into();
            }
            continue;
        }
        let staged = row["area"] == "staged";
        let old = row["oldPath"].as_str().unwrap_or(name);
        let left = if staged {
            let Ok(id) = tree_file(from.as_ref(), old) else {
                continue;
            };
            inputs.object(id)
        } else {
            inputs.object(index_file(&index, old))
        };
        let right = if staged {
            inputs.object(index_file(&index, name))
        } else {
            inputs.work(name)
        };
        if let Ok(Some(n)) = inputs.compare(name, &left, &right, !staged) {
            row["added"] = n.add.into();
            row["removed"] = n.remove.into();
        }
    }
    if let Some(base) = opt.base {
        match total(&mut inputs, &index, entries, visible, base) {
            Ok(sum) => result["branchLineTotal"] = sum,
            Err(()) => result["branchLineTotalUnavailable"] = base.into(),
        }
    }
    if head_id(repo).map_err(io::Error::other)? != head
        || current(repo).map_err(io::Error::other)? != branch
        || index_state(repo)?.1 != stamp
    {
        return Err(io::Error::other(
            "Git HEAD or index changed during status statistics",
        ));
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct Total {
    all: Counts,
    test: Counts,
    generated: Counts,
}
impl Total {
    pub(super) fn pointer(&mut self, path: &str, old: bool, new: bool) {
        self.add(
            path,
            Counts {
                add: usize::from(new),
                remove: usize::from(old),
            },
        );
    }
    pub(super) fn merge(self, report: &mut Value) {
        fn add(target: &mut Value, n: Counts) {
            target["added"] = (target["added"].as_u64().unwrap_or(0) + n.add as u64).into();
            target["removed"] = (target["removed"].as_u64().unwrap_or(0) + n.remove as u64).into();
        }
        add(report, self.all);
        add(&mut report["test"], self.test);
        add(&mut report["generated"], self.generated);
    }
    fn add(&mut self, path: &str, n: Counts) {
        self.all.add += n.add;
        self.all.remove += n.remove;
        let lower = path.to_ascii_lowercase();
        let parts = lower.split('/').collect::<Vec<_>>();
        let (name, dirs) = parts.split_last().unwrap();
        let name = *name;
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        let generated = dirs.iter().any(|p| {
            matches!(
                *p,
                "__generated__"
                    | "__pycache__"
                    | ".next"
                    | ".nuxt"
                    | "coverage"
                    | "dist"
                    | "generated"
                    | "node_modules"
                    | "vendor"
            )
        }) || matches!(
            name,
            "bun.lock"
                | "bun.lockb"
                | "cargo.lock"
                | "composer.lock"
                | "flake.lock"
                | "gemfile.lock"
                | "go.sum"
                | "gradle.lockfile"
                | "mix.lock"
                | "npm-shrinkwrap.json"
                | "package-lock.json"
                | "packages.lock.json"
                | "pipfile.lock"
                | "pnpm-lock.yaml"
                | "poetry.lock"
                | "pubspec.lock"
                | "uv.lock"
                | "yarn.lock"
        ) || (!ext.is_empty()
            && [".generated", ".designer", ".gen", "_gen", "_generated"]
                .iter()
                .any(|s| stem.ends_with(s)))
            || [".pb.", "_pb.", ".pb2.", "_pb2.", ".pb2_grpc.", "_pb2_grpc."]
                .iter()
                .any(|s| name.contains(s))
            || [
                ".g.dart",
                ".freezed.dart",
                ".min.js",
                ".min.css",
                ".min.mjs",
                ".js.map",
                ".css.map",
                ".mjs.map",
                ".snap",
            ]
            .iter()
            .any(|s| name.ends_with(s));
        let basename = path.rsplit('/').next().unwrap_or(path);
        let java_suffix = basename.rsplit_once('.').is_some_and(|(n, e)| {
            matches!(
                e,
                "java" | "kt" | "kts" | "scala" | "groovy" | "cs" | "swift" | "php" | "rb"
            ) && ["Test", "Tests", "Spec"].iter().any(|s| n.ends_with(s))
        });
        let test = dirs.iter().any(|p| {
            matches!(
                *p,
                "__mocks__"
                    | "__snapshots__"
                    | "__tests__"
                    | "cypress"
                    | "e2e"
                    | "spec"
                    | "test"
                    | "tests"
                    | "testdata"
            )
        }) || java_suffix
            || (!ext.is_empty()
                && [
                    ".test", ".spec", "-test", "_test", "-tests", "_tests", "-spec", "_spec",
                    "-specs", "_specs",
                ]
                .iter()
                .any(|s| stem.ends_with(s)))
            || name == "conftest.py"
            || (name.starts_with("test_") && name.ends_with(".py"));
        let bucket = if generated {
            &mut self.generated
        } else if test {
            &mut self.test
        } else {
            return;
        };
        bucket.add += n.add;
        bucket.remove += n.remove;
    }
}
pub(super) fn base_tree<'r>(repo: &'r Repository, base: &str) -> Result<git2::Tree<'r>, ()> {
    let partial = Oid::from_str_ext(base, repo.object_format()).map_err(|_| ())?;
    let oid = repo
        .odb()
        .and_then(|odb| odb.exists_prefix(partial, base.len()))
        .map_err(|_| ())?;
    repo.find_commit(oid).and_then(|c| c.tree()).map_err(|_| ())
}
fn total(
    inputs: &mut Inputs<'_>,
    index: &Index,
    entries: &[Value],
    visible: &dyn Fn(&str) -> bool,
    base: &str,
) -> Result<Value, ()> {
    let repo = inputs.repo;
    let tree = base_tree(repo, base)?;
    let mut opts = DiffOptions::new();
    opts.include_typechange(true).max_size(FILE_LIMIT as i64);
    let mut diff = repo
        .diff_tree_to_index(Some(&tree), Some(index), Some(&mut opts))
        .map_err(|_| ())?;
    if diff.deltas().len() > MAX_ROWS {
        return Err(());
    }
    let mut added_link = false;
    let mut removed_link = false;
    for d in diff.deltas() {
        let a = d.old_file();
        let b = d.new_file();
        let old = a.mode() == git2::FileMode::Commit;
        let new = b.mode() == git2::FileMode::Commit;
        if old != new {
            if !a.id().is_zero() && !b.id().is_zero() {
                return Err(());
            }
            added_link |= new;
            removed_link |= old;
        }
    }
    // A whole-link move may be represented as a zero-line rename by Git -M.
    if added_link && removed_link {
        return Err(());
    }
    let mut rename_bytes = 0usize;
    let odb = repo.odb().map_err(|_| ())?;
    for f in diff.deltas().flat_map(|d| [d.old_file(), d.new_file()]) {
        if f.id().is_zero() || f.mode() == git2::FileMode::Commit {
            continue;
        }
        let (size, _) = odb.read_header(f.id()).map_err(|_| ())?;
        rename_bytes = rename_bytes.saturating_add(size);
        if rename_bytes > 32 * 1024 * 1024 || size > FILE_LIMIT {
            return Err(());
        }
    }
    let mut find = DiffFindOptions::new();
    find.renames(true).rename_limit(512);
    diff.find_similar(Some(&mut find)).map_err(|_| ())?;
    let mut originals = BTreeMap::new();
    let mut removed = HashSet::new();
    let mut dirty = HashSet::new();
    let mut new = Vec::new();
    for delta in diff.deltas() {
        let a = delta.old_file();
        let b = delta.new_file();
        if a.mode() == git2::FileMode::Commit || b.mode() == git2::FileMode::Commit {
            if delta.status() == git2::Delta::Renamed {
                return Err(());
            }
            continue;
        }
        let name = b
            .path()
            .or_else(|| a.path())
            .and_then(Path::to_str)
            .ok_or(())?;
        let before = a.path().and_then(Path::to_str).unwrap_or(name);
        if visible(name) != visible(before) {
            return Err(());
        }
        if !visible(name) {
            continue;
        }
        let original = (!a.id().is_zero()).then_some((a.id(), u32::from(a.mode())));
        originals.insert(name.to_owned(), original);
        if delta.status() == git2::Delta::Renamed {
            removed.insert(before.to_owned());
        }
    }
    for e in entries {
        let name = e["path"].as_str().ok_or(())?;
        if e["conflictKind"].is_string() {
            return Err(());
        }
        if e["area"] == "untracked" {
            new.push(name);
            continue;
        }
        if e["area"] == "unstaged" {
            dirty.insert(name);
            if !originals.contains_key(name) {
                let before = e["oldPath"].as_str().unwrap_or(name);
                originals.insert(name.to_owned(), tree_file(Some(&tree), before)?);
            }
        }
    }
    let mut sum = Total::default();
    for name in new {
        if originals.contains_key(name) || removed.contains(name) {
            return Err(());
        }
        if let Some(add) = untracked(&inputs.work(name))? {
            sum.add(name, Counts { add, remove: 0 });
        }
    }
    for (name, oid) in originals {
        if Instant::now() >= inputs.deadline {
            return Err(());
        }
        let old = inputs.object(oid);
        let new = if dirty.contains(name.as_str()) {
            inputs.work(&name)
        } else {
            inputs.object(index_file(index, &name))
        };
        if let Some(n) = inputs.compare(&name, &old, &new, dirty.contains(name.as_str()))? {
            sum.add(&name, n);
        }
    }
    Ok(
        json!({"mergeBase":base,"added":sum.all.add,"removed":sum.all.remove,"test":{"added":sum.test.add,"removed":sum.test.remove},"generated":{"added":sum.generated.add,"removed":sum.generated.remove}}),
    )
}

pub fn owner(
    store: &Store,
    worktree: &Path,
    measure: bool,
    selected: &[std::path::PathBuf],
    opt: Options<'_>,
) -> io::Result<Value> {
    let repo = Repository::open_ext(
        worktree,
        git2::RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&Path>(),
    )
    .map_err(io::Error::other)?;
    if repo
        .workdir()
        .map(crate::canonical_path)
        .transpose()?
        .as_ref()
        != Some(&crate::canonical_path(worktree)?)
    {
        return Err(invalid("Select a Git worktree root"));
    }
    let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let protected = local_files::Protected::load(&root, store)?;
    let allowed = |d: &Dir| protected.allows(d);
    let visible = |base: &Dir, name: &str| {
        let Ok(parts) = local_files::components(Path::new(name.trim_end_matches('/'))) else {
            return false;
        };
        let Ok(mut dir) = base.try_clone() else {
            return false;
        };
        for part in parts {
            match local_files::real_dir(&dir, part) {
                Ok(child)
                    if !allowed(&child) || local_files::child_root(&child).unwrap_or(true) =>
                {
                    return false;
                }
                Ok(child) => dir = child,
                Err(_) => break,
            }
        }
        true
    };
    let show = |name: &str| visible(&root, name);
    let prior = (!selected.is_empty()).then(|| snapshot(&repo));
    let mut view = if measure {
        report(
            &repo,
            opt,
            &show,
            &|name, remaining| working(&root, name, remaining, &allowed),
            None,
        )?
    } else {
        rows(&repo, opt.ignored, show).map_err(io::Error::other)?
    };
    if view["readError"].is_string() {
        if protected != local_files::Protected::load(&root, store)? {
            return Err(invalid("Project selection changed during status"));
        }
        return Ok(view);
    }
    if !selected.is_empty() && view["didHitLimit"] != true {
        let rules = super::gitlinks::Rules::read(&root, &repo)?;
        let mut added = Vec::new();
        let mut baseline = super::gitlinks::Baseline::from_view(&repo, &view);
        let mut seen = HashSet::new();
        for rel in selected {
            if !seen.insert(rel) {
                continue;
            }
            let name = local_files::components(rel)?.join("/");
            let open = || super::gitlinks::owner_child(&repo, &root, rel, &allowed);
            let (child, dir, ids) = open()?;
            let first = super::gitlinks::pointers(&repo, rel)?;
            let head = head_id(&child).map_err(io::Error::other)?;
            added.extend(super::gitlinks::entries(
                &repo,
                &name,
                &child,
                &rules,
                first,
                |n| visible(&dir, n),
                super::gitlinks::Measurement {
                    counts: measure,
                    baseline: &mut baseline,
                },
            )?);
            let (last, _, after) = open()?;
            if first != super::gitlinks::pointers(&repo, rel)?
                || ids != after
                || head != head_id(&last).map_err(io::Error::other)?
            {
                return Err(invalid("Selected submodule changed during status"));
            }
        }
        if protected != local_files::Protected::load(&root, store)? {
            return Err(invalid("Project selection changed during status"));
        }
        super::gitlinks::append(&repo, &mut view, added, baseline)?;
    }
    if prior
        .transpose()?
        .is_some_and(|expected| snapshot(&repo).ok() != Some(expected))
    {
        return Err(invalid("Parent Git state changed during status"));
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_git_reads_take_interactive_then_status_then_background_slots() {
        let cache = Cache::default();
        let initial = cache.admit(None).unwrap();
        std::thread::scope(|scope| {
            let (send, recv) = std::sync::mpsc::channel();
            for tier in ["background", "status", "interactive"] {
                let tx = send.clone();
                let c = &cache;
                scope.spawn(move || {
                    let _slot = c.admit(Some(tier)).unwrap();
                    tx.send(tier).unwrap();
                });
            }
            let end = Instant::now() + Duration::from_secs(4);
            while cache.queue.lock().unwrap().pending != [1, 1, 1] {
                assert!(
                    Instant::now() < end,
                    "readers did not reach the shared admission queue"
                );
                std::thread::yield_now();
            }
            drop(initial);
            for wanted in ["interactive", "status", "background"] {
                assert_eq!(recv.recv_timeout(Duration::from_secs(4)).unwrap(), wanted);
            }
        });
    }
    #[test]
    fn a_concurrent_index_write_invalidates_the_entire_measured_reply()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let repo = Repository::init(tmp.path())?;
        std::fs::write(tmp.path().join("doc"), b"staged\n")?;
        let mut writer = repo.index()?;
        writer.add_path(Path::new("doc"))?;
        writer.write()?;
        std::fs::write(tmp.path().join("doc"), b"working\n")?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        assert!(matches!(
            working(&dir, "doc", 2, &|_| true),
            Input::Unavailable
        ));
        let read = |name: &str, remaining: usize| {
            let mut writer = repo.index().unwrap();
            writer.add_path(Path::new("doc")).unwrap();
            writer.write().unwrap();
            working(&dir, name, remaining, &|_| true)
        };
        let result = report(
            &repo,
            Options {
                ignored: false,
                base: None,
                reuse: false,
            },
            &|_| true,
            &read,
            None,
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("HEAD or index changed")
        );
        let fresh = repo.index()?.get_path(Path::new("doc"), 0).unwrap();
        assert_eq!(repo.find_blob(fresh.id)?.content(), b"working\n");
        Ok(())
    }
}
