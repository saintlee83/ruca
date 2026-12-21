//! Walk only directory handles beneath the granted root. Never open a file
//! body, dereference a link or collect a path for an excluded entry.
use super::{CANCELLED, Fault, Root, UNAVAILABLE};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::{Dir, Metadata};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const DEPTH: usize = 48;
const ENTRIES: usize = 200_000;
const MAX_ITEMS: usize = 48;
const MAX_ROW_ITEMS_BYTES: usize = 32 * 1024;
const MAX_SIZE: u64 = 9_007_199_254_740_991;

pub(super) struct Budget {
    remaining: usize,
    end: Instant,
}
impl Budget {
    pub(super) fn new() -> Self {
        Self {
            remaining: ENTRIES,
            end: Instant::now() + Duration::from_secs(10),
        }
    }
    pub(super) fn exhausted(&self) -> bool {
        self.remaining == 0 || Instant::now() >= self.end
    }
}

type Identity = (u64, u64);
fn identity(m: &Metadata) -> Identity {
    (m.dev(), m.ino())
}
fn link(m: &Metadata) -> bool {
    #[cfg(unix)]
    {
        m.is_symlink()
    }
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
}
fn size(m: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        cap_std::fs::MetadataExt::blocks(m).saturating_mul(512)
    }
    #[cfg(windows)]
    {
        m.len()
    }
}
#[cfg(unix)]
fn regular(_dir: &Dir, _name: &str, m: &Metadata) -> Option<(Identity, u64, u64)> {
    Some((identity(m), m.nlink(), size(m)))
}
#[cfg(windows)]
fn regular(dir: &Dir, name: &str, _m: &Metadata) -> Option<(Identity, u64, u64)> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::fs::{OpenOptions, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    let mut opts = OpenOptions::new();
    opts.access_mode(FILE_READ_ATTRIBUTES)
        .follow(FollowSymlinks::No);
    let actual = dir.open_with(name, &opts).ok()?.metadata().ok()?;
    (actual.is_file() && !link(&actual)).then(|| (identity(&actual), actual.nlink(), size(&actual)))
}

// A Linux bind mount may point at a different root on the same device.
#[cfg(target_os = "linux")]
fn mount(dir: &Dir, name: &str) -> Option<u64> {
    use rustix::fs::{AtFlags, StatxFlags, statx};
    let m = statx(
        dir,
        name,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::MNT_ID,
    )
    .ok()?;
    (m.stx_mask & StatxFlags::MNT_ID.bits() != 0).then_some(m.stx_mnt_id)
}

struct Item {
    name: String,
    kind: &'static str,
    bytes: u64,
}

#[derive(Default)]
pub(super) struct Usage {
    pub size: u64,
    pub skipped: u64,
    pub excluded: u64,
    pub limited: bool,
    top: Vec<Item>,
    total_count: u64,
    total_bytes: u64,
}
impl Usage {
    fn item(&mut self, name: String, kind: &'static str, bytes: u64) {
        self.total_count += 1;
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        let position = self
            .top
            .partition_point(|i| i.bytes > bytes || i.bytes == bytes && i.name < name);
        if position < MAX_ITEMS {
            self.top.insert(position, Item { name, kind, bytes });
            self.top.truncate(MAX_ITEMS);
        }
    }
    pub(super) fn complete(&self) -> bool {
        !self.limited && self.skipped == 0
    }
    pub(super) fn summary(&self, root: &std::path::Path) -> Result<Value, Fault> {
        let mut items = Vec::new();
        let mut bytes = 0usize;
        let mut shown = 0;
        let keep = if self.total_count > MAX_ITEMS as u64 {
            MAX_ITEMS - 1
        } else {
            MAX_ITEMS
        };
        for item in self.top.iter().take(keep) {
            let row = json!({"name":item.name,"kind":item.kind,"path":root.join(&item.name),"sizeBytes":item.bytes});
            bytes += serde_json::to_vec(&row).map_err(|_| UNAVAILABLE)?.len();
            if bytes > MAX_ROW_ITEMS_BYTES {
                break;
            }
            shown += item.bytes;
            items.push(row);
        }
        let omitted = self.total_count - items.len() as u64;
        let omitted_size = self.total_bytes.saturating_sub(shown);
        if omitted > 0 {
            items.push(json!({"kind":"other","name":"Other","path":"","sizeBytes":omitted_size}));
        }
        Ok(
            json!({"topLevelItems":items,"omittedTopLevelItemCount":omitted,
            "omittedTopLevelSizeBytes":omitted_size,"sizeBytes":self.size,
            "skippedEntryCount":self.skipped,"excludedEntryCount":self.excluded,"complete":self.complete(),
            "limitReached":self.limited}),
        )
    }
}

struct Walk<'a> {
    nested: &'a [Handle],
    protected: &'a [Handle],
    device: u64,
    #[cfg(target_os = "linux")]
    mount: u64,
    seen: HashSet<Identity>,
    budget: &'a mut Budget,
    stop: &'a AtomicBool,
    usage: Usage,
}

impl Walk<'_> {
    fn directory(&mut self, dir: &Dir, depth: usize) -> Result<u64, Fault> {
        let meta = dir.dir_metadata().map_err(|_| UNAVAILABLE)?;
        let mut total = size(&meta);
        let entries = dir.entries().map_err(|_| UNAVAILABLE)?;
        for entry in entries {
            if self.stop.load(Ordering::Acquire) {
                return Err(CANCELLED);
            }
            if self.budget.exhausted() {
                self.usage.limited = true;
                self.usage.skipped += 1;
                break;
            }
            self.budget.remaining -= 1;
            let Some(name) = entry.ok().and_then(|e| e.file_name().into_string().ok()) else {
                self.usage.skipped += 1;
                continue;
            };
            if !crate::files::valid_edit_name(&name) || name.chars().any(char::is_control) {
                self.usage.excluded += 1;
                continue;
            }
            let outcome = match self.entry(dir, &name, depth) {
                Ok(o) => o,
                Err(CANCELLED) => return Err(CANCELLED),
                Err(_) => {
                    self.usage.skipped += 1;
                    continue;
                }
            };
            let Some((kind, bytes)) = outcome else {
                self.usage.excluded += 1;
                continue;
            };
            if total.saturating_add(bytes) > MAX_SIZE {
                self.usage.limited = true;
                self.usage.skipped += 1;
                break;
            }
            total += bytes;
            if depth == 0 {
                self.usage.item(name, kind, bytes)
            }
        }
        Ok(total)
    }

    fn entry(
        &mut self,
        parent: &Dir,
        name: &str,
        depth: usize,
    ) -> Result<Option<(&'static str, u64)>, Fault> {
        #[cfg(target_os = "linux")]
        if mount(parent, name).ok_or(UNAVAILABLE)? != self.mount {
            return Ok(None);
        }
        let m = parent.symlink_metadata(name).map_err(|_| UNAVAILABLE)?;
        if link(&m) {
            #[cfg(windows)]
            return Ok(None);
            #[cfg(unix)]
            return Ok(Some(("symlink", size(&m))));
        }
        if m.is_file() {
            let (id, links, bytes) = regular(parent, name, &m).ok_or(UNAVAILABLE)?;
            if links != 1 || id.0 != self.device {
                return Ok(None);
            }
            return Ok(Some(("file", bytes)));
        }
        if !m.is_dir() {
            return Ok(None);
        }
        if depth >= DEPTH {
            self.usage.limited = true;
            return Err(UNAVAILABLE);
        }
        #[cfg(unix)]
        if m.dev() != self.device {
            return Ok(None);
        }
        let child = parent.open_dir_nofollow(name).map_err(|_| UNAVAILABLE)?;
        let actual = child.dir_metadata().map_err(|_| UNAVAILABLE)?;
        #[cfg(target_os = "linux")]
        if mount(&child, ".").ok_or(UNAVAILABLE)? != self.mount {
            return Ok(None);
        }
        let id = identity(&actual);
        if link(&actual) || id.0 != self.device || !self.seen.insert(id) {
            return Ok(None);
        }
        #[cfg(unix)]
        if identity(&m) != id {
            return Err(UNAVAILABLE);
        }
        if crate::files::check_child(&child, self.nested, self.protected).is_err() {
            return Ok(None);
        }
        let bytes = self.directory(&child, depth + 1)?;
        let current = parent
            .open_dir_nofollow(name)
            .and_then(|d| d.dir_metadata())
            .map_err(|_| UNAVAILABLE)?;
        if link(&current) || identity(&current) != id {
            return Err(UNAVAILABLE);
        }
        Ok(Some(("directory", bytes)))
    }
}

pub(super) fn measure(
    root: &Root,
    protected: &[Handle],
    budget: &mut Budget,
    stop: &AtomicBool,
) -> Result<Usage, Fault> {
    walk(
        &root.grant.share.root,
        &root.nested,
        protected,
        budget,
        stop,
    )
}
fn walk(
    dir: &Dir,
    nested: &[Handle],
    protected: &[Handle],
    budget: &mut Budget,
    stop: &AtomicBool,
) -> Result<Usage, Fault> {
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED);
    }
    let meta = dir.dir_metadata().map_err(|_| UNAVAILABLE)?;
    if link(&meta) || budget.exhausted() {
        return Err(UNAVAILABLE);
    }
    let mut walk = Walk {
        nested,
        protected,
        device: meta.dev(),
        #[cfg(target_os = "linux")]
        mount: mount(dir, ".").ok_or(UNAVAILABLE)?,
        seen: HashSet::from([identity(&meta)]),
        budget,
        stop,
        usage: Usage::default(),
    };
    walk.usage.size = walk.directory(dir, 0)?;
    Ok(walk.usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn tight_budgets_and_cancellation_never_describe_a_full_measurement() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        for i in 0..5 {
            fs::write(temp.path().join(format!("file-{i}")), vec![1u8; 8192])?;
        }
        let root = Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())?;
        let stop = AtomicBool::new(false);
        let mut budget = Budget {
            remaining: 2,
            ..Budget::new()
        };
        let usage = walk(&root, &[], &[], &mut budget, &stop).unwrap();
        assert_eq!(usage.total_count, 2);
        assert!(usage.limited && !usage.complete() && usage.skipped > 0);
        assert!(matches!(
            walk(&root, &[], &[], &mut budget, &stop),
            Err(UNAVAILABLE)
        ));
        stop.store(true, Ordering::Release);
        assert!(matches!(
            walk(&root, &[], &[], &mut Budget::new(), &stop),
            Err(CANCELLED)
        ));
        Ok(())
    }

    #[test]
    fn compaction_keeps_the_biggest_entries_and_one_exact_other_bucket() {
        let mut usage = Usage::default();
        for n in 1..=150 {
            usage.item(format!("item-{n}"), "file", n);
        }
        assert_eq!(usage.top.len(), 48);
        let summary = usage.summary(std::path::Path::new("/root")).unwrap();
        let items = summary["topLevelItems"].as_array().unwrap();
        assert_eq!(items.len(), 48);
        assert_eq!(items[0]["sizeBytes"], 150);
        assert_eq!(items[47]["kind"], "other");
        assert_eq!(summary["omittedTopLevelItemCount"], 103);
        assert_eq!(items[47]["sizeBytes"], (1..=103).sum::<u64>());
        assert_eq!(items[47]["sizeBytes"], summary["omittedTopLevelSizeBytes"]);
    }
}
