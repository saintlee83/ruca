//! Short-lived directory snapshots owned by one authenticated socket and one granted folder.
use super::link_dirs::Links;
use super::{Dir, Fault, Handle, INVALID, UNREADABLE, safe_component};
use icu_collator::{Collator, CollatorPreferences, preferences::CollationNumericOrdering};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_ENTRIES: usize = 10_000;
const MAX_PAGE: usize = 5_000;
const MAX_LISTINGS: usize = 8;
const CACHE_BYTES: usize = 16 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(30);
const LARGE: Fault = (
    "result_too_large",
    "This folder has too many to list over a remote connection.",
);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    is_directory: bool,
    #[serde(default)]
    is_symlink: bool,
}

struct Listing {
    connection: Uuid,
    workspace: String,
    selector: String,
    relative: String,
    directory: Handle,
    follow: bool,
    listed: Instant,
    entries: Vec<Entry>,
    bytes: usize,
}

#[derive(Default)]
struct State {
    held: VecDeque<Listing>,
    watch_generations: BTreeMap<String, u64>,
}
impl State {
    fn expire(&mut self, now: Instant) {
        self.held.retain(|s| now.duration_since(s.listed) < TTL);
    }
    fn remember(&mut self, listing: Listing) {
        if listing.bytes > CACHE_BYTES || listing.listed.elapsed() >= TTL {
            return;
        }
        let mut bytes = listing.bytes + self.held.iter().map(|s| s.bytes).sum::<usize>();
        while self.held.len() >= MAX_LISTINGS || bytes > CACHE_BYTES {
            bytes -= self.held.pop_front().unwrap().bytes;
        }
        self.held.push_back(listing);
    }
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<State>);
impl Cache {
    pub fn new(enabled: bool) -> Arc<Self> {
        let cache = Arc::new(Self::default());
        if !enabled {
            return cache;
        }
        let weak = Arc::downgrade(&cache);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(cache) = weak.upgrade() else { return };
                cache.0.lock().unwrap().expire(Instant::now());
            }
        });
        cache
    }
    pub fn connection(self: &Arc<Self>) -> Arc<Connection> {
        Arc::new(Connection {
            cache: self.clone(),
            id: Uuid::new_v4(),
        })
    }
    pub fn forget_workspace(&self, workspace: &str) {
        let mut state = self.0.lock().unwrap();
        state.held.retain(|s| s.workspace != workspace);
        // A directory scan already in progress must not restore an invalidated snapshot.
        // Only preapproved watch roots enter this map (at most 16 per host).
        let generation = state
            .watch_generations
            .entry(workspace.to_owned())
            .or_default();
        *generation = generation.wrapping_add(1);
    }
}

pub(crate) struct Connection {
    cache: Arc<Cache>,
    id: Uuid,
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.cache
            .0
            .lock()
            .unwrap()
            .held
            .retain(|s| s.connection != self.id);
    }
}

/// The cache pins identity, but an idle page must not keep a Windows directory rename-locked.
fn cached_directory(dir: &Dir) -> Result<Handle, Fault> {
    #[cfg(windows)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::{OpenOptions, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let mut options = OpenOptions::new();
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .follow(FollowSymlinks::No);
        // A literal dot opens this directory relative to its existing handle.
        let opened = dir.open_with(".", &options).map_err(|_| UNREADABLE)?;
        Handle::from_file(opened.into_std()).map_err(|_| UNREADABLE)
    }
    #[cfg(not(windows))]
    {
        super::dir_id(dir)
    }
}

fn collect(dir: &Dir, mut links: Option<&mut Links<'_>>) -> Result<Vec<Entry>, Fault> {
    let mut entries = Vec::new();
    for (i, item) in dir.entries().map_err(|_| UNREADABLE)?.enumerate() {
        if i >= MAX_ENTRIES {
            return Err((
                "result_too_large",
                "Directory exceeds the shared listing limit",
            ));
        }
        let item = item.map_err(|_| UNREADABLE)?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if !safe_component(&name) {
            continue;
        }
        let typ = item.file_type().map_err(|_| UNREADABLE)?;
        #[cfg(not(windows))]
        let is_symlink = typ.is_symlink();
        #[cfg(windows)]
        let is_symlink = if links.is_some() {
            super::link_dirs::is_link(&dir.symlink_metadata(&name).map_err(|_| UNREADABLE)?)
        } else {
            typ.is_symlink()
        };
        let is_directory = if is_symlink {
            match links.as_deref_mut() {
                Some(check) => check.directory(&name)?,
                None => false,
            }
        } else {
            typ.is_dir()
        };
        entries.push(Entry {
            name,
            is_directory,
            is_symlink,
        });
    }
    Ok(entries)
}

fn bounded(value: Value, request_id: &str) -> Result<Value, Fault> {
    let budget =
        4 * 1024 * 1024 - 4096 - serde_json::to_vec(request_id).map_err(|_| INVALID)?.len();
    if serde_json::to_vec(&value).map_err(|_| INVALID)?.len() > budget {
        return Err(LARGE);
    }
    Ok(value)
}

impl Connection {
    pub fn forget(&self, params: &Value) {
        if let Some(selector) = params["worktree"].as_str() {
            let relative = params["relativePath"].as_str().unwrap_or("");
            self.cache.0.lock().unwrap().held.retain(|s| {
                !(s.connection == self.id && s.selector == selector && s.relative == relative)
            });
        }
    }
    pub(super) fn read(
        &self,
        dir: &Dir,
        workspace: &str,
        params: &Value,
        request_id: &str,
        mut links: Option<&mut Links<'_>>,
    ) -> Result<Value, Fault> {
        let limit = params
            .get("limit")
            .map(|v| {
                v.as_u64()
                    .filter(|n| (1..=MAX_PAGE as u64).contains(n))
                    .ok_or(INVALID)
            })
            .transpose()?;
        let after: Option<Entry> = params
            .get("after")
            .map(|v| serde_json::from_value(v.clone()).map_err(|_| INVALID))
            .transpose()?;
        if after
            .as_ref()
            .is_some_and(|v| v.name.len() > 4096 || !safe_component(&v.name))
        {
            return Err(INVALID);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let relative = params["relativePath"].as_str().unwrap_or("");
        let paged = limit.is_some() || after.is_some();
        let follow = links.is_some();
        let directory = cached_directory(dir)?;
        let (cached, generation) = {
            let mut state = self.cache.0.lock().unwrap();
            state.expire(Instant::now());
            let old = if paged {
                state
                    .held
                    .iter()
                    .position(|s| {
                        s.connection == self.id
                            && s.selector == selector
                            && s.relative == relative
                            && s.follow == follow
                    })
                    .and_then(|i| state.held.remove(i))
            } else {
                None
            };
            (
                old.filter(|s| {
                    after.is_some() && s.directory == directory && s.workspace == workspace
                }),
                state.watch_generations.get(workspace).copied().unwrap_or(0),
            )
        };
        let mut prefs = CollatorPreferences::from(icu_locale_core::locale!("en"));
        prefs.numeric_ordering = Some(CollationNumericOrdering::True);
        let col = Collator::try_new(prefs, Default::default())
            .map_err(|_| ("internal_error", "File collation unavailable"))?;
        let compare = |a: &Entry, b: &Entry| {
            b.is_directory
                .cmp(&a.is_directory)
                .then_with(|| col.compare(&a.name, &b.name))
                .then_with(|| a.name.encode_utf16().cmp(b.name.encode_utf16()))
        };
        // A saved positive classification cannot outlive a link that now points outside its grant.
        let mut cached = cached;
        if let (Some(previous), Some(check)) = (&cached, links.as_deref_mut()) {
            for entry in previous
                .entries
                .iter()
                .filter(|e| e.is_symlink && e.is_directory)
            {
                if !check.directory(&entry.name)? {
                    cached = None;
                    break;
                }
            }
        }
        let listing = if let Some(cached) = cached {
            cached
        } else {
            let mut entries = collect(dir, links)?;
            entries.sort_unstable_by(compare);
            let bytes = entries.capacity() * size_of::<Entry>()
                + entries.iter().map(|e| e.name.capacity()).sum::<usize>();
            Listing {
                connection: self.id,
                workspace: workspace.into(),
                selector: selector.into(),
                relative: relative.into(),
                directory,
                follow,
                listed: Instant::now(),
                entries,
                bytes,
            }
        };
        let total = listing.entries.len();
        if !paged {
            if total > MAX_PAGE {
                return Err(("result_too_large", "Request a directory page with a limit"));
            }
            return bounded(json!(listing.entries), request_id);
        }
        let start = after.map_or(0, |cursor| {
            listing
                .entries
                .partition_point(|e| compare(e, &cursor) != Ordering::Greater)
        });
        let end = (start + limit.unwrap_or(MAX_PAGE as u64) as usize).min(total);
        let page = bounded(
            json!({"entries":listing.entries[start..end],"total":total,"hasMore":end<total}),
            request_id,
        )?;
        if end < total {
            let mut state = self.cache.0.lock().unwrap();
            if state.watch_generations.get(workspace).copied().unwrap_or(0) == generation {
                state.remember(listing);
            }
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_pages_bound_snapshots_by_age_bytes_folder_count_and_connection()
    -> anyhow::Result<()> {
        let file = tempfile::tempfile()?;
        let cache = Arc::new(Cache::default());
        let a = cache.connection();
        let b = cache.connection();
        let listing = |id, bytes| -> anyhow::Result<Listing> {
            Ok(Listing {
                connection: id,
                workspace: "w".into(),
                selector: "s".into(),
                relative: "p".into(),
                directory: Handle::from_file(file.try_clone()?)?,
                follow: false,
                listed: Instant::now(),
                entries: vec![],
                bytes,
            })
        };
        {
            let mut state = cache.0.lock().unwrap();
            for _ in 0..10 {
                state.remember(listing(a.id, 1)?);
            }
            assert_eq!(state.held.len(), MAX_LISTINGS);
            state.remember(listing(b.id, CACHE_BYTES)?);
            assert_eq!(state.held.len(), 1);
            state.remember(listing(a.id, CACHE_BYTES + 1)?);
            assert_eq!(state.held[0].connection, b.id);
            let now = state.held[0].listed;
            state.expire(now + TTL);
            assert!(state.held.is_empty());
            state.remember(listing(a.id, 1)?);
            state.remember(listing(b.id, 1)?);
        }
        drop(a);
        assert_eq!(cache.0.lock().unwrap().held.len(), 1);
        drop(b);
        assert!(cache.0.lock().unwrap().held.is_empty());
        Ok(())
    }
}
