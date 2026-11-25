//! Native notifications supplement the validated metadata scan. Only the scan authorizes names.
use super::{Mark, Snapshot, visible};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) const MAX_DIRECTORIES: usize = 128;
type Pins = BTreeMap<PathBuf, Arc<Handle>>;

#[derive(Default)]
pub(super) struct Hints {
    // Candidate name, identity of its watched parent, whether an in-place update was reported.
    paths: BTreeMap<PathBuf, (Arc<Handle>, bool)>,
    bytes: usize,
    overflow: bool,
}
impl Hints {
    fn add(&mut self, path: PathBuf, pin: Arc<Handle>, modified: bool) {
        if self.overflow {
            return;
        }
        if let Some((previous, change)) = self.paths.get_mut(&path) {
            if *previous != pin {
                self.overflow = true;
            } else {
                *change |= modified;
            }
            return;
        }
        self.bytes += path.as_os_str().as_encoded_bytes().len() + 64;
        if self.paths.len() >= 128 || self.bytes > 32 * 1024 {
            self.overflow = true;
            self.paths.clear();
            return;
        }
        self.paths.insert(path, (pin, modified));
    }
    pub fn merge(&mut self, other: Self) {
        self.overflow |= other.overflow;
        for (p, (pin, modified)) in other.paths {
            self.add(p, pin, modified);
        }
    }
    pub fn augment(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        base: &Path,
        events: &mut Vec<Value>,
    ) {
        let refresh = || vec![json!({"kind":"overflow","absolutePath":base})];
        if self.overflow {
            *events = refresh();
            return;
        }
        if events.first().is_some_and(|e| e["kind"] == "overflow") {
            return;
        }
        for (path, (pin, modified)) in &self.paths {
            let Some(parent) = path.parent() else {
                continue;
            };
            if after.directories.get(parent) != Some(pin)
                || before.directories.get(parent) != Some(pin)
            {
                continue;
            }
            let Some(name) = path.to_str() else {
                continue;
            };
            let previous = before.entries.get(name);
            let current = after.entries.get(name);
            if previous.is_none() && current.is_none() {
                if before.excluded.contains(path) || after.excluded.contains(path) {
                    continue;
                }
                // A transient item has vanished before we could exclude a link or private entry.
                // The client can refresh its granted directory without receiving that name.
                *events = refresh();
                return;
            }
            if *modified && previous == current && current.is_some_and(|m: &Mark| !m.directory) {
                events.push(json!({"kind":"update","absolutePath":path,"isDirectory":false}));
            }
        }
        // The additional verified updates obey the existing per-batch count/byte limits.
        if events.len() > 128
            || events
                .iter()
                .map(|e| e["absolutePath"].as_str().map_or(0, str::len) + 64)
                .sum::<usize>()
                > 32 * 1024
        {
            *events = refresh();
        }
    }
}

pub(super) struct Native {
    pins: Pins,
    _watcher: Option<RecommendedWatcher>,
    hints: Arc<Mutex<Hints>>,
}
impl Native {
    pub fn new(pins: &Pins) -> Self {
        let hints = Arc::new(Mutex::new(Hints::default()));
        let watcher = Self::install(pins, Arc::clone(&hints));
        Self {
            pins: pins.clone(),
            _watcher: watcher,
            hints,
        }
    }
    pub fn matches(&self, pins: &Pins) -> bool {
        &self.pins == pins
    }
    pub fn take(&self) -> Hints {
        std::mem::take(&mut *self.hints.lock().unwrap_or_else(|e| e.into_inner()))
    }
    fn install(pins: &Pins, hints: Arc<Mutex<Hints>>) -> Option<RecommendedWatcher> {
        if pins.is_empty() {
            return None;
        }
        let mut routes = BTreeMap::new();
        for (display, pin) in pins {
            #[cfg(target_os = "linux")]
            let native = {
                use std::os::fd::AsRawFd;
                // inotify registers the directory object held by this capability, even through a rename.
                PathBuf::from(format!("/proc/self/fd/{}", pin.as_file().as_raw_fd()))
            };
            #[cfg(not(target_os = "linux"))]
            let native = display.clone();
            routes.insert(native, (display.clone(), Arc::clone(pin)));
        }
        let subscriptions: Vec<_> = routes
            .iter()
            .map(|(path, (_, pin))| (path.clone(), Arc::clone(pin)))
            .collect();
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                let mut observed = hints.lock().unwrap_or_else(|e| e.into_inner());
                let event = match result {
                    Ok(event) if !event.need_rescan() => event,
                    _ => {
                        observed.overflow = true;
                        return;
                    }
                };
                let modified = matches!(event.kind, EventKind::Modify(_));
                if !modified
                    && !matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Any
                    )
                {
                    return;
                }
                for path in event.paths {
                    let Some((display, pin)) = path.parent().and_then(|p| routes.get(p)) else {
                        continue;
                    };
                    let Some(leaf) = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|n| visible(n))
                    else {
                        continue;
                    };
                    observed.add(display.join(leaf), Arc::clone(pin), modified);
                }
            },
            Config::default().with_follow_symlinks(false),
        )
        .ok()?;
        // Keep Windows from replacing any selected directory while ReadDirectoryChangesW
        // obtains its own path-based handle. Normal moves are permitted again after registration.
        #[cfg(windows)]
        let mut locks = Vec::with_capacity(subscriptions.len());
        let mut paths = watcher.paths_mut();
        for (path, pin) in &subscriptions {
            if Handle::from_path(path).ok().as_ref() != Some(pin.as_ref()) {
                return None;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
                    FILE_SHARE_READ, FILE_SHARE_WRITE,
                };
                let file = std::fs::OpenOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
                    .ok()?;
                let lock = Handle::from_file(file).ok()?;
                if &lock != pin.as_ref() {
                    return None;
                }
                locks.push(lock);
            }
            paths.add(path, RecursiveMode::NonRecursive).ok()?;
        }
        paths.commit().ok()?;
        if subscriptions
            .iter()
            .any(|(path, pin)| Handle::from_path(path).ok().as_ref() != Some(pin.as_ref()))
        {
            return None;
        }
        Some(watcher)
    }
}
