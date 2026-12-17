//! Connection-owned observations of metadata under a pinned, explicitly granted directory.
use super::{Dir, Fault, Scope, Shares, Store, create, dir_id, nested, parts, validate_edits};
use crate::shares::{DENIED, INVALID};
use anyhow::{Result, ensure};
use cap_fs_ext::MetadataExt;
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    task::JoinHandle,
};

mod native;

const LIMIT: Fault = (
    "watch_limit",
    "File watch limit reached; choose a smaller directory or retry later",
);
const LOST: Fault = (
    "watch_unavailable",
    "The selected watch directory is unavailable",
);
const PERIOD: Duration = Duration::from_millis(750);

struct Directory {
    parts: Vec<String>,
    path: PathBuf,
    identity: Handle,
}

pub(crate) struct Grants {
    roots: Shares,
    directories: Vec<Directory>,
    protected: Vec<Handle>,
    slots: Arc<Semaphore>,
    starts: Mutex<VecDeque<Instant>>,
}

fn visible(name: &str) -> bool {
    super::valid_edit_name(name)
        && !name.starts_with('.')
        && !matches!(name, "target" | "node_modules" | "__pycache__")
}

impl Grants {
    pub fn open(store: &Store, pairs: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            pairs.len().is_multiple_of(2) && pairs.len() <= 32,
            "Choose at most 16 worktree/directory pairs"
        );
        let paths: Vec<_> = pairs.iter().step_by(2).cloned().collect();
        let roots = Shares::open(store, &paths)?;
        let protected = validate_edits(&roots.0, store, credentials)?;
        let mut directories = Vec::new();
        for (i, (root, relative)) in roots
            .0
            .iter()
            .zip(pairs.iter().skip(1).step_by(2))
            .enumerate()
        {
            ensure!(
                !roots.0[..i].iter().any(|s| s.id == root.id),
                "Select one directory per worktree"
            );
            let raw = relative
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Expected a UTF-8 directory"))?;
            let names = if raw == "." {
                Vec::new()
            } else {
                parts(raw).map_err(|_| {
                    anyhow::anyhow!("Choose a relative directory inside the worktree")
                })?
            };
            ensure!(
                names.iter().all(|s| visible(s)),
                "Choose a visible project directory"
            );
            let find = || -> Result<Handle, Fault> {
                create::check_root(root)?;
                let scope = Scope {
                    share: root,
                    nested: nested(root, store)?,
                    protected: &protected,
                };
                // Each snapshot reopens the selection through the grant. Keep only its identity.
                crate::files::pin_directory(&scope.directory(&names)?.ok_or(DENIED)?)
            };
            let pin = find().map_err(|_| {
                anyhow::anyhow!(
                    "Watch directory must be accessible without links or nested worktrees"
                )
            })?;
            directories.push(Directory {
                path: names.iter().fold(root.path.clone(), |path, n| path.join(n)),
                parts: names.into_iter().map(str::to_owned).collect(),
                identity: pin,
            });
        }
        Ok(Self {
            roots,
            directories,
            protected,
            slots: Arc::new(Semaphore::new(4)),
            starts: Mutex::default(),
        })
    }
    pub fn enabled(&self) -> bool {
        !self.roots.is_empty()
    }

    fn snapshot(&self, idx: usize, store: &Store) -> Result<Snapshot, Fault> {
        let root = &self.roots.0[idx];
        create::check_root(root)?;
        let scope = Scope {
            share: root,
            nested: nested(root, store)?,
            protected: &self.protected,
        };
        let selection = &self.directories[idx];
        let parts: Vec<&str> = selection.parts.iter().map(String::as_str).collect();
        let dir = scope.directory(&parts)?.ok_or(DENIED)?;
        if dir_id(&dir)? != selection.identity {
            return Err(DENIED);
        }
        let mut scan = Scan {
            entries: BTreeMap::new(),
            directories: BTreeMap::new(),
            excluded: BTreeSet::new(),
            visited: 0,
            bytes: 0,
            deadline: Instant::now() + Duration::from_secs(2),
        };
        scan.walk(&scope, &dir, &parts, &selection.path)?;
        create::check_root(root)?;
        let now = nested(root, store)?;
        if scope.nested != now {
            return Err(DENIED);
        }
        Ok(Snapshot {
            entries: scan.entries,
            directories: scan.directories,
            excluded: scan.excluded,
            nested: now,
        })
    }
}

#[derive(PartialEq, Eq)]
struct Mark {
    directory: bool,
    modified: Option<SystemTime>,
    len: u64,
    identity: (u64, u64),
}

struct Snapshot {
    entries: BTreeMap<String, Mark>,
    directories: BTreeMap<PathBuf, Arc<Handle>>,
    excluded: BTreeSet<PathBuf>,
    nested: Vec<Handle>,
}

struct Scan {
    entries: BTreeMap<String, Mark>,
    directories: BTreeMap<PathBuf, Arc<Handle>>,
    excluded: BTreeSet<PathBuf>,
    visited: usize,
    bytes: usize,
    deadline: Instant,
}
impl Scan {
    fn walk(
        &mut self,
        scope: &Scope<'_>,
        dir: &Dir,
        parts: &[&str],
        absolute: &Path,
    ) -> Result<(), Fault> {
        if self.directories.len() < native::MAX_DIRECTORIES
            && let Ok(pin) = crate::files::pin_directory(dir)
        {
            self.directories.insert(absolute.to_owned(), Arc::new(pin));
        }
        for item in dir.entries().map_err(|_| LOST)? {
            self.visited += 1;
            if self.visited > 4096 || parts.len() >= 48 || Instant::now() > self.deadline {
                return Err(LIMIT);
            }
            let entry = item.map_err(|_| LOST)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !visible(&name) {
                continue;
            }
            let path = absolute.join(&name);
            let path_str = path.to_str().ok_or(LOST)?;
            self.bytes += path_str.len();
            if self.bytes > 512 * 1024 {
                return Err(LIMIT);
            }
            let meta = match dir.symlink_metadata(&name) {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(_) => return Err(LOST),
            };
            #[cfg(windows)]
            if cap_std::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                self.excluded.insert(path);
                continue;
            }
            let mark = if meta.is_dir() {
                let child = match scope.child(dir, &name) {
                    Ok(Some(child)) => child,
                    Ok(None) | Err(DENIED) => {
                        self.excluded.insert(path);
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                let mut next = parts.to_vec();
                next.push(&name);
                self.walk(scope, &child, &next, &path)?;
                let meta = child.dir_metadata().map_err(|_| LOST)?;
                Mark {
                    directory: true,
                    modified: None,
                    len: 0,
                    identity: (meta.dev(), meta.ino()),
                }
            } else if meta.is_file() {
                // By-handle metadata supplies stable identity and link count on Windows as well.
                let file = match super::single_file(dir, &name) {
                    Ok(f) => f,
                    Err(DENIED) | Err(super::UNREADABLE) => {
                        self.excluded.insert(path);
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                let meta = file.metadata().map_err(|_| LOST)?;
                Mark {
                    directory: false,
                    modified: Some(meta.modified().map_err(|_| LOST)?.into_std()),
                    len: meta.len(),
                    identity: (meta.dev(), meta.ino()),
                }
            } else {
                self.excluded.insert(path);
                continue;
            };
            self.entries.insert(path_str.to_owned(), mark);
        }
        scope.validate_dir(parts, dir)
    }
}

fn differences(before: &Snapshot, after: &Snapshot, base: &Path) -> Result<Vec<Value>, Fault> {
    if before.nested != after.nested {
        return Err(DENIED);
    }
    let mut events = Vec::new();
    let mut bytes = 0;
    let changes = after
        .entries
        .iter()
        .filter_map(|(path, mark)| {
            let kind = match before.entries.get(path) {
                Some(prev) if prev == mark => return None,
                Some(_) => "update",
                None => "create",
            };
            Some((path, mark, kind))
        })
        .chain(
            before
                .entries
                .iter()
                .filter(|(p, _)| !after.entries.contains_key(*p))
                .map(|(p, m)| (p, m, "delete")),
        );
    for (path, mark, kind) in changes {
        bytes += path.len() + 64;
        if events.len() >= 128 || bytes > 32 * 1024 {
            return Ok(vec![json!({"kind":"overflow","absolutePath":base})]);
        }
        events.push(json!({"kind":kind,"absolutePath":path,"isDirectory":mark.directory}));
    }
    Ok(events)
}

pub(crate) struct Watch {
    pub request: String,
    pub subscription: String,
    rx: mpsc::Receiver<Value>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Watch {
    pub fn start(host: Arc<crate::Host>, request: &str, params: &Value) -> Result<Self, Fault> {
        let selector = params["worktree"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or(INVALID)?;
        let idx = host
            .watches
            .roots
            .0
            .iter()
            .position(|s| s.matches(selector))
            .ok_or(DENIED)?;
        let permit = host
            .watches
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| LIMIT)?;
        {
            let mut starts = host.watches.starts.lock().map_err(|_| LOST)?;
            let now = Instant::now();
            starts.retain(|at| now.duration_since(*at) < PERIOD);
            if starts.len() >= 4 {
                return Err(LIMIT);
            }
            starts.push_back(now);
        }
        let interval = params["batchCadence"] == "interval";
        let subscription = format!("files-watch-{}", uuid::Uuid::new_v4());
        let (tx, rx) = mpsc::channel(1);
        let (stop, stopped) = oneshot::channel();
        let selector = selector.to_owned();
        let key = subscription.clone();
        let task = tokio::spawn(async move {
            // Keep the host slot until any in-flight blocking snapshot has returned.
            let _permit = permit;
            let result = Self::observe(host, idx, selector, &key, interval, &tx, stopped).await;
            if let Err((_, msg)) = result {
                let _ = tx.send(json!({"type":"error","message":msg})).await;
            }
            let _ = tx.send(json!({"type":"end"})).await;
        });
        Ok(Self {
            request: request.to_owned(),
            subscription,
            rx,
            stop,
            task,
        })
    }
    pub async fn unsubscribe(mut self) -> Result<String> {
        self.rx.close();
        let _ = self.stop.send(());
        self.task.await?;
        Ok(self.request)
    }
    pub async fn next(&mut self) -> Value {
        self.rx
            .recv()
            .await
            .unwrap_or_else(|| json!({"type":"end"}))
    }
    async fn observe(
        host: Arc<crate::Host>,
        idx: usize,
        selector: String,
        key: &str,
        interval: bool,
        tx: &mpsc::Sender<Value>,
        mut stopped: oneshot::Receiver<()>,
    ) -> Result<(), Fault> {
        let observe = |listener: Option<native::Native>| {
            let host = Arc::clone(&host);
            tokio::task::spawn_blocking(move || -> Result<_, Fault> {
                let mut current = host.watches.snapshot(idx, &host.store)?;
                let mut hints = listener
                    .as_ref()
                    .map(native::Native::take)
                    .unwrap_or_default();
                let listener = match listener {
                    Some(existing) if existing.matches(&current.directories) => existing,
                    previous => {
                        let next = native::Native::new(&current.directories);
                        // Re-resolve the grant after attaching OS watches by pathname.
                        current = host.watches.snapshot(idx, &host.store)?;
                        if let Some(previous) = previous {
                            hints.merge(previous.take());
                        }
                        next
                    }
                };
                Ok((current, listener, hints))
            })
        };
        let (mut previous, mut listener, mut hints) = observe(None).await.map_err(|_| LOST)??;
        tx.send(json!({"type":"ready","subscriptionId":key}))
            .await
            .map_err(|_| LOST)?;
        let base = &host.watches.directories[idx].path;
        let mut pending = None;
        let mut deferred = 0;
        loop {
            tokio::select! {
                _ = &mut stopped => {
                    tokio::task::spawn_blocking(move || drop(listener)).await.map_err(|_|LOST)?;
                    return Ok(());
                },
                _ = tokio::time::sleep(PERIOD) => {}
            }
            let (current, next, observed) = observe(Some(listener)).await.map_err(|_| LOST)??;
            listener = next;
            hints.merge(observed);
            let mut events = differences(&previous, &current, base)?;
            hints.augment(&previous, &current, base, &mut events);
            if !events.is_empty() {
                host.directory_pages
                    .forget_workspace(&host.watches.roots.0[idx].id);
            }
            if !events.is_empty() && !interval && deferred < 3 && pending.as_ref() != Some(&events)
            {
                pending = Some(events);
                deferred += 1;
                continue;
            }
            if !events.is_empty() {
                tx.send(json!({"type":"changed","worktree":selector,"events":events}))
                    .await
                    .map_err(|_| LOST)?;
            }
            pending = None;
            deferred = 0;
            previous = current;
            hints = native::Hints::default();
        }
    }
}
