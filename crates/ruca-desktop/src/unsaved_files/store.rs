//! The folder with the kept texts, and the thread that writes there. A text is one file: a line of
//! JSON that says what it belongs to, then the text as it is, so that it can be read without Ruca.
use crate::document::kept::{Format, Kept, digest};
use eframe::egui::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const FORMAT: u64 = 1;
const ENDING: &str = ".txt";
/// A text that is being written. It gets its name once it is whole.
const NEW: &str = ".new-";
/// Says that nothing is to be kept. It lies beside the texts and not with the settings, so that
/// neither a layout from the recovery copy nor another window turns it on again.
const OFF: &str = "off";
/// How long what could not be written waits for the next try, unless there is something new.
const RETRY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

#[derive(Serialize, Deserialize)]
struct Header {
    format: u64,
    workspace: String,
    path: String,
    text: Format,
    base: Option<String>,
    replaces: Vec<String>,
    written_ms: u64,
    sha256: String,
}

/// A name for a text that no file has.
pub(super) fn name() -> String {
    format!("{}{ENDING}", ruca_sessions::Uuid::new_v4())
}

#[derive(Default)]
pub(super) struct Found {
    /// The newest first.
    pub kept: Vec<Arc<Kept>>,
    /// Texts that are taken up in newer ones. Ruca ended before it could delete them.
    pub old: Vec<String>,
    /// Files that are damaged, or were written by a newer Ruca.
    pub odd: usize,
    pub off: bool,
}

/// The names of the kept texts in the folder, and of those that were not finished.
fn names(folder: &Path) -> io::Result<Vec<String>> {
    let mut names = vec![];
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if (name.ends_with(ENDING) || name.starts_with(NEW)) && entry.file_type()?.is_file() {
            names.push(name);
        }
    }
    Ok(names)
}

pub(super) fn read(folder: &Path) -> io::Result<Found> {
    let mut found = Found::default();
    if fs::symlink_metadata(folder).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Ok(found);
    }
    let folder = ruca_sessions::owner_directory(folder)?;
    found.off = folder.join(OFF).try_exists()?;
    let names = names(&folder)?;
    let mut replaced = BTreeSet::new();
    for name in &names {
        if name.starts_with(NEW) {
            found.old.push(name.clone());
            continue;
        }
        let bytes = fs::read(folder.join(name)).ok();
        let Some(mut kept) = bytes.and_then(|bytes| parse(name, &bytes)) else {
            found.odd += 1;
            continue;
        };
        kept.replaces.retain(|old| names.contains(old));
        replaced.extend(kept.replaces.iter().cloned());
        found.kept.push(Arc::new(kept));
    }
    found.kept.retain(|kept| !replaced.contains(&kept.name));
    found.old.extend(replaced);
    found
        .kept
        .sort_by_key(|kept| std::cmp::Reverse(kept.written_ms));
    Ok(found)
}

fn parse(name: &str, bytes: &[u8]) -> Option<Kept> {
    let end = bytes.iter().position(|b| *b == b'\n')?;
    let header: Header = serde_json::from_slice(&bytes[..end]).ok()?;
    let text = &bytes[end + 1..];
    let inside = |path: &str| {
        let mut parts = Path::new(path).components();
        !path.is_empty() && parts.all(|part| matches!(part, Component::Normal(_)))
    };
    if header.format != FORMAT || digest(text) != header.sha256 || !inside(&header.path) {
        return None;
    }
    Some(Kept {
        name: name.to_owned(),
        replaces: header.replaces,
        workspace: header.workspace,
        path: header.path,
        format: header.text,
        base: header.base,
        written_ms: header.written_ms,
        text: std::str::from_utf8(text).ok()?.into(),
    })
}

/// Only change the owner in the header. Preserve the baseline, recovery
/// identifiers, content digest and all bytes of the actual unsaved text.
pub(crate) fn reconnect_files(
    profile: &Path,
    paths: &[ruca_workspace::reconnect::WorkspaceMove],
    recovering: bool,
) -> io::Result<Vec<crate::reconnect::Edit>> {
    let folder = profile.join(super::FOLDER);
    let mut changes = vec![];
    if !folder.try_exists()? {
        return Ok(changes);
    }
    let folder = ruca_sessions::owner_directory(&folder)?;
    if folder.join(OFF).try_exists()? {
        return Ok(changes);
    }
    for name in names(&folder)? {
        if !name.ends_with(ENDING) {
            continue;
        }
        let file = folder.join(&name);
        let before = crate::reconnect::regular(&file)?;
        let Some(kept) = parse(&name, &before) else {
            continue;
        };
        let path = ruca_workspace::simplified_path(Path::new(&kept.workspace));
        if !recovering && paths.iter().any(|pair| pair.new_path() == path) {
            return Err(io::Error::other(
                "The destination already has unsaved files.",
            ));
        }
        let Some(pair) = paths
            .iter()
            .find(|pair| path == pair.old() || path == pair.new_path())
        else {
            continue;
        };
        let to = pair.new_path();
        if super::secret(&to.join(&kept.path)) {
            return Err(io::Error::other(
                "Unsaved text cannot move into a private folder.",
            ));
        }
        let line = before.iter().position(|b| *b == b'\n').unwrap();
        let mut header: serde_json::Value = serde_json::from_slice(&before[..line])?;
        header["workspace"] = serde_json::to_value(to)?;
        let mut after = serde_json::to_vec(&header)?;
        after.extend_from_slice(&before[line..]);
        changes.push(crate::reconnect::Edit::new(file, before, after));
    }
    Ok(changes)
}

fn write(folder: &Path, kept: &Kept) -> io::Result<()> {
    let folder = ruca_sessions::owner_directory(folder)?;
    if folder.join(OFF).try_exists()? {
        return Err(io::Error::other("it was switched off in another window"));
    }
    let text = kept.text.as_bytes();
    let mut bytes = serde_json::to_vec(&Header {
        format: FORMAT,
        workspace: kept.workspace.clone(),
        path: kept.path.clone(),
        text: kept.format,
        base: kept.base.clone(),
        replaces: kept.replaces.clone(),
        written_ms: kept.written_ms,
        sha256: digest(text),
    })?;
    bytes.push(b'\n');
    bytes.extend_from_slice(text);
    // Only the user can read it, as it is made by `tempfile`.
    let mut file = tempfile::Builder::new().prefix(NEW).tempfile_in(&folder)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(folder.join(&kept.name))?;
    sync(&folder)?;
    for old in &kept.replaces {
        remove(&folder, old)?;
    }
    Ok(())
}

fn sync(folder: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(folder)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}

fn remove(folder: &Path, name: &str) -> io::Result<()> {
    use io::ErrorKind::{NotADirectory, NotFound};
    match fs::remove_file(folder.join(name)) {
        // Without the folder there is no text either.
        Err(e) if !matches!(e.kind(), NotFound | NotADirectory) => Err(e),
        _ => Ok(()),
    }
}

fn switch(folder: &Path, on: bool, delete: bool) -> io::Result<()> {
    let folder = ruca_sessions::owner_directory(folder)?;
    if !on {
        fs::File::create(folder.join(OFF))?.sync_all()?;
    }
    if delete {
        for name in names(&folder)? {
            remove(&folder, &name)?;
        }
    }
    if on {
        remove(&folder, OFF)?;
    }
    sync(&folder)
}

#[derive(Clone)]
enum Order {
    Write(Arc<Kept>),
    Remove,
    Switch { on: bool, delete: bool },
}

/// What went wrong last.
#[derive(Clone, PartialEq)]
pub(super) struct Failed {
    /// Text is only in the window for now. Otherwise it is still in the folder.
    pub writing: bool,
    pub why: String,
}

/// The switch comes before all files.
const SWITCH: &str = "";

#[derive(Default)]
struct Queue {
    /// By the name of the file: only the last one counts.
    orders: BTreeMap<String, Order>,
    /// Something was added since the thread looked last.
    news: bool,
    running: bool,
    busy: bool,
    closing: bool,
    failed: Option<Failed>,
    ctx: Option<Context>,
}

struct Shared {
    folder: PathBuf,
    queue: Mutex<Queue>,
    turn: Condvar,
}

/// Has the texts written and deleted beside the frames. What fails is tried again.
pub(super) struct Worker(Arc<Shared>);

impl Worker {
    pub fn new(folder: PathBuf) -> Self {
        Self(Arc::new(Shared {
            folder,
            queue: Mutex::default(),
            turn: Condvar::new(),
        }))
    }

    pub fn folder(&self) -> &Path {
        &self.0.folder
    }

    /// The window is drawn again when it begins or ends to fail.
    pub fn wakes(&self, ctx: &Context) {
        self.0.queue().ctx.get_or_insert_with(|| ctx.clone());
    }

    pub fn write(&self, kept: Arc<Kept>) {
        self.order(|orders| {
            for old in &kept.replaces {
                orders.remove(old);
            }
            orders.insert(kept.name.clone(), Order::Write(kept));
        });
    }

    pub fn remove(&self, names: impl IntoIterator<Item = String>) {
        self.order(|orders| orders.extend(names.into_iter().map(|name| (name, Order::Remove))));
    }

    /// What was to be written before counts no more.
    pub fn switch(&self, on: bool) {
        self.order(|orders| turn(orders, on));
    }

    fn order(&self, give: impl FnOnce(&mut BTreeMap<String, Order>)) {
        let mut queue = self.0.queue();
        give(&mut queue.orders);
        queue.news = true;
        if !queue.running {
            let shared = self.0.clone();
            let thread = std::thread::Builder::new().name("ruca-unsaved-files".into());
            match thread.spawn(move || shared.run()) {
                Ok(_) => queue.running = true,
                Err(e) => {
                    let why = format!("{e}.");
                    queue.failed = Some(Failed { writing: true, why });
                }
            }
        }
        self.0.turn.notify_all();
    }

    pub fn failed(&self) -> Option<Failed> {
        self.0.queue().failed.clone()
    }

    /// Lets the thread do what it has to do once more, and end. For a while only: a disk may not
    /// answer.
    pub fn finish(&self, limit: Duration) {
        let mut queue = self.0.queue();
        // One wait in vain is enough.
        if std::mem::replace(&mut queue.closing, true) {
            return;
        }
        self.0.turn.notify_all();
        let until = Instant::now() + limit;
        while queue.running {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let turn = self.0.turn.wait_timeout(queue, left);
            queue = turn.unwrap_or_else(PoisonError::into_inner).0;
        }
        queue.closing = false;
    }

    /// Waits until all is done, or something failed.
    #[cfg(test)]
    pub fn settle(&self) {
        let until = Instant::now() + Duration::from_secs(60);
        let mut queue = self.0.queue();
        while queue.busy || queue.news || !queue.orders.is_empty() && queue.failed.is_none() {
            assert!(Instant::now() < until, "the kept texts were never written");
            let turn = self.0.turn.wait_timeout(queue, Duration::from_millis(50));
            queue = turn.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl Shared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self) {
        let mut queue = self.queue();
        loop {
            if queue.orders.is_empty() && queue.closing {
                queue.running = false;
                self.turn.notify_all();
                return;
            }
            if !queue.news && !queue.closing {
                // What is left has failed.
                queue = if queue.orders.is_empty() {
                    let turn = self.turn.wait(queue);
                    turn.unwrap_or_else(PoisonError::into_inner)
                } else {
                    let turn = self.turn.wait_timeout(queue, RETRY);
                    let (mut queue, waited) = turn.unwrap_or_else(PoisonError::into_inner);
                    queue.news |= waited.timed_out();
                    queue
                };
                continue;
            }
            queue.news = false;
            queue.busy = true;
            let orders = std::mem::take(&mut queue.orders);
            drop(queue);
            let mut failed = None::<Failed>;
            let mut left = vec![];
            for (name, order) in orders {
                if let Err(e) = self.carry_out(&name, &order) {
                    let writing = matches!(order, Order::Write(_));
                    if writing || failed.is_none() {
                        let why = e.to_string();
                        let why = format!("{}.", why.trim_end_matches('.'));
                        failed = Some(Failed { writing, why });
                    }
                    left.push((name, order));
                }
            }
            queue = self.queue();
            queue.busy = false;
            if !queue.closing {
                for (name, order) in left {
                    queue.put_back(name, order);
                }
            }
            if queue.failed != failed {
                queue.failed = failed;
                if let Some(ctx) = queue.ctx.clone() {
                    drop(queue);
                    ctx.request_repaint();
                    queue = self.queue();
                }
            }
            self.turn.notify_all();
        }
    }

    fn carry_out(&self, name: &str, order: &Order) -> io::Result<()> {
        match order {
            Order::Write(kept) => write(&self.folder, kept),
            Order::Remove => remove(&self.folder, name),
            Order::Switch { on, delete } => switch(&self.folder, *on, *delete),
        }
    }
}

/// A deletion that was asked for stays, also when it is turned on again before that is done.
fn turn(orders: &mut BTreeMap<String, Order>, on: bool) {
    let last = orders.get(SWITCH);
    let delete = !on || matches!(last, Some(Order::Switch { delete: true, .. }));
    orders.clear();
    orders.insert(SWITCH.to_owned(), Order::Switch { on, delete });
}

impl Queue {
    /// Unless something newer was ordered while it failed.
    fn put_back(&mut self, name: String, order: Order) {
        let newer = self.orders.values().any(|order| match order {
            Order::Write(kept) => kept.replaces.contains(&name),
            Order::Switch { .. } => true,
            Order::Remove => false,
        });
        if !newer {
            self.orders.entry(name).or_insert(order);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(name: &str, replaces: &[&str]) -> Order {
        Order::Write(Arc::new(Kept {
            name: name.into(),
            replaces: replaces.iter().map(|name| (*name).to_owned()).collect(),
            workspace: String::new(),
            path: "file".into(),
            format: Format::default(),
            base: None,
            written_ms: 0,
            text: name.into(),
        }))
    }

    /// What failed while something newer was ordered is not written after that.
    #[test]
    fn an_older_text_is_not_tried_again_after_a_newer_one() {
        let mut queue = Queue::default();
        queue.put_back("one".into(), kept("one", &[]));
        assert!(matches!(queue.orders["one"], Order::Write(_)));
        queue.orders.insert("one".into(), Order::Remove);
        queue.put_back("one".into(), kept("one", &[]));
        assert!(matches!(queue.orders["one"], Order::Remove));
        for newer in [
            ("two", kept("two", &["one"])),
            (
                SWITCH,
                Order::Switch {
                    on: false,
                    delete: true,
                },
            ),
        ] {
            queue.orders = [(newer.0.to_owned(), newer.1)].into();
            queue.put_back("one".into(), kept("one", &[]));
            assert_eq!(queue.orders.len(), 1);
        }
    }

    #[test]
    fn a_disk_that_does_not_answer_is_waited_for_once() {
        let worker = Worker::new(PathBuf::new());
        // As a thread that hangs in a write.
        worker.0.queue().running = true;
        let limit = Duration::from_millis(50);
        let began = Instant::now();
        worker.finish(limit);
        assert!(began.elapsed() >= limit);
        worker.finish(Duration::from_secs(3600));
    }

    #[test]
    fn turned_off_and_on_at_once_it_still_deletes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root = ruca_sessions::owner_directory(&root.path().join("state"))?;
        let mut orders = BTreeMap::from([("one".to_owned(), kept("one", &[]))]);
        turn(&mut orders, false);
        turn(&mut orders, true);
        assert_eq!(orders.len(), 1);
        fs::write(root.join("one.txt"), "")?;
        fs::write(root.join("mine"), "")?;
        let Order::Switch { on, delete } = orders[SWITCH] else {
            panic!("not a switch")
        };
        switch(&root, on, delete)?;
        assert!(!root.join("one.txt").exists() && !root.join(OFF).exists());
        assert!(root.join("mine").exists());
        // On again by itself deletes nothing.
        orders.clear();
        turn(&mut orders, true);
        assert!(matches!(
            orders[SWITCH],
            Order::Switch { delete: false, .. }
        ));
        Ok(())
    }
}
