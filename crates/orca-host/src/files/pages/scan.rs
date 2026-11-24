//! Preserve full snapshots within the cache budget. For larger folders retain only a cursor window.
use super::*;

pub(super) enum ResultSet {
    Snapshot(Vec<Entry>, usize),
    Page(Value),
}

fn entry(
    _dir: &Dir,
    item: cap_std::fs::DirEntry,
    links: Option<&mut Links<'_>>,
) -> Result<Option<Entry>, Fault> {
    let Ok(name) = item.file_name().into_string() else {
        return Ok(None);
    };
    if !safe_component(&name) {
        return Ok(None);
    }
    let typ = item.file_type().map_err(|_| UNREADABLE)?;
    #[cfg(not(windows))]
    let is_symlink = typ.is_symlink();
    #[cfg(windows)]
    let is_symlink = if links.is_some() {
        super::super::link_dirs::is_link(&_dir.symlink_metadata(&name).map_err(|_| UNREADABLE)?)
    } else {
        typ.is_symlink()
    };
    let is_directory = if is_symlink {
        match links {
            Some(check) => check.directory(&name)?,
            None => false,
        }
    } else {
        typ.is_dir()
    };

    Ok(Some(Entry {
        name,
        is_directory,
        is_symlink,
    }))
}

pub(super) fn collect(
    dir: &Dir,
    mut links: Option<&mut Links<'_>>,
    limit: Option<usize>,
    after: Option<&Entry>,
    compare: &impl Fn(&Entry, &Entry) -> Ordering,
    budget: usize,
) -> Result<ResultSet, Fault> {
    let mut items = dir.entries().map_err(|_| UNREADABLE)?.filter_map(|result| {
        result
            .map_err(|_| UNREADABLE)
            .and_then(|item| entry(dir, item, links.as_deref_mut()))
            .transpose()
    });
    let mut entries: Vec<Entry> = Vec::new();
    let mut names = 0;
    while let Some(item) = items.next() {
        let item = item?;
        if limit.is_none() && entries.len() == MAX_PAGE {
            return Err(LARGE);
        }
        let extra = if entries.len() == entries.capacity() {
            entries.capacity().clamp(32, 4096)
        } else {
            0
        };
        let capacity = entries.capacity() + extra;
        names += item.name.capacity();
        if capacity * size_of::<Entry>() + names > budget {
            let limit = limit.ok_or(LARGE)?;
            return window(
                entries,
                std::iter::once(Ok(item)).chain(items),
                limit,
                after,
                compare,
            );
        }
        if extra > 0 {
            entries.reserve_exact(extra);
        }
        entries.push(item);
    }
    let bytes = entries.capacity() * size_of::<Entry>() + names;
    Ok(ResultSet::Snapshot(entries, bytes))
}

fn window(
    mut entries: Vec<Entry>,
    remaining: impl Iterator<Item = Result<Entry, Fault>>,
    limit: usize,
    after: Option<&Entry>,
    compare: &impl Fn(&Entry, &Entry) -> Ordering,
) -> Result<ResultSet, Fault> {
    let eligible = |e: &Entry| after.is_none_or(|cursor| compare(e, cursor).is_gt());
    let trim = |entries: &mut Vec<Entry>| {
        if entries.len() > limit {
            entries.select_nth_unstable_by(limit, compare);
            entries.truncate(limit);
        }
    };
    let mut total = entries.len();
    entries.retain(eligible);
    let mut eligible_count = entries.len();
    trim(&mut entries);
    entries.shrink_to(2 * limit);
    for item in remaining {
        let item = item?;
        total += 1;
        if eligible(&item) {
            eligible_count += 1;
            entries.push(item);
            if entries.len() >= 2 * limit {
                trim(&mut entries);
            }
        }
    }
    trim(&mut entries);
    entries.sort_unstable_by(compare);
    Ok(ResultSet::Page(
        json!({"entries":entries,"total":total,"hasMore":eligible_count > limit}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn numbered(n: usize) -> Entry {
        Entry {
            name: format!("f{n:07}"),
            is_directory: false,
            is_symlink: false,
        }
    }

    #[test]
    fn directory_pages_stream_beyond_a_million_entries_without_a_full_snapshot() {
        let count = 1_000_017;
        let compare = |a: &Entry, b: &Entry| a.name.cmp(&b.name);
        let mut prefix: Vec<_> = (0..64).map(numbered).collect();
        prefix.reverse();
        let rest = (64..count).rev().map(|n| Ok(numbered(n)));
        let ResultSet::Page(page) =
            window(prefix, rest, 3, Some(&numbered(count - 4)), &compare).unwrap()
        else {
            panic!("expected a single page")
        };
        assert_eq!(page["total"], count);
        assert_eq!(page["hasMore"], false);
        assert_eq!(
            page["entries"],
            json!([
                numbered(count - 3),
                numbered(count - 2),
                numbered(count - 1)
            ])
        );
    }

    #[test]
    fn directory_pages_rescan_past_the_memory_budget_and_respect_a_deleted_cursor()
    -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
        for n in (0..256).rev() {
            dir.create(numbered(n).name)?;
        }
        dir.remove_file(numbered(180).name)?;
        let compare = |a: &Entry, b: &Entry| a.name.cmp(&b.name);
        // 2 KiB forces a transition after the scan has already accumulated some entries.
        for (start, limit, expected, more) in [
            (180, 3, vec![181, 182, 183], true),
            (253, 8, vec![254, 255], false),
            (255, 12, vec![], false),
        ] {
            let ResultSet::Page(page) = collect(
                &dir,
                None,
                Some(limit),
                Some(&numbered(start)),
                &compare,
                2048,
            )
            .unwrap() else {
                panic!("expected a single page")
            };
            assert_eq!(page["total"], 255);
            assert_eq!(page["hasMore"], more);
            assert_eq!(
                page["entries"],
                json!(expected.into_iter().map(numbered).collect::<Vec<_>>())
            );
        }
        Ok(())
    }
}
