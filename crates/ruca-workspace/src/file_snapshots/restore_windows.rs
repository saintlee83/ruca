//! NTFS staging and replacement. Check the inherited ACL on the new sibling
//! before copying any bytes into it. Its descriptors must match the snapshot.
use super::*;
use crate::file_metadata::verify_windows;

pub(super) fn known_by(_dir: &Dir, path: &[u8]) -> Option<Vec<u8>> {
    Some(std::str::from_utf8(path).ok()?.to_lowercase().into_bytes())
}

fn checked(dir: &Dir, path: &[u8]) -> io::Result<Dir> {
    windows_path::check(path)?;
    let mut at = dir.try_clone()?;
    for part in parents(path) {
        let child = name(part);
        let next = match folder_in(&at, child) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                at.create_dir(child)?;
                folder_in(&at, child)?
            }
            next => next?,
        };
        at = next;
    }
    Ok(at)
}

pub(super) fn put(dir: &Dir, change: &Change, kind: &str, from: &Path) -> io::Result<()> {
    if !matches!(kind, "100644" | "100755") {
        return Err(invalid("Only regular files can be put back on Windows."));
    }
    let at = checked(dir, &change.path)?;
    let target = name(&change.path);
    let scratch = PathBuf::from(format!(".ruca-{}.tmp", Uuid::new_v4()));
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.read(true)
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    let mut fresh = at.open_with(&scratch, &opts)?.into_std();
    let copied = (|| {
        verify_windows(&fresh, &fresh)?;
        if change.then_access.as_ref() != Some(&Rights::of(&fresh)?.fingerprint())
            || access::open_to_others(&fresh, Instant::now())
        {
            return Err(invalid(
                "Ruca cannot restore this file with its original access rules.",
            ));
        }
        let mut original = File::open(from.join(local(&change.path)))?;
        let (_, hash) = change.then.as_ref().ok_or_else(|| invalid(GONE))?;
        let mut digest = naming(hash, "blob", original.metadata()?.len());
        let mut buf = [0u8; 16384];
        loop {
            let read = original.read(&mut buf)?;
            if read == 0 {
                break;
            }
            digest.update(&buf[..read]);
            fresh.write_all(&buf[..read])?;
        }
        if hex(digest.finish().as_ref()) != *hash {
            return Err(invalid(GONE));
        }
        fresh.sync_all()
    })();
    drop(fresh);
    let moved = copied.and_then(|()| {
        check(&at, change)?;
        at.rename(&scratch, &at, target)
    });
    if moved.is_err() {
        let _ = at.remove_file(&scratch);
    }
    moved
}

/// Check both directions for every change before the first deletion. In
/// particular, undo must be able to restore the old ACL even for a deletion.
fn preflight(dir: &Dir, change: &Change) -> io::Result<()> {
    windows_path::check(&change.path)?;
    let dirs = way(dir, &change.path).map_err(|_| {
        invalid("A file's parent folder is missing or changed. Restore the folder first.")
    })?;
    let at = dirs.last().ok_or_else(|| invalid(GONE))?;
    let target = name(&change.path);
    match at.symlink_metadata(target) {
        Ok(meta) if change.now.is_some() && meta.is_file() => check(at, change)?,
        Err(e) if change.now.is_none() && e.kind() == ErrorKind::NotFound => (),
        _ => {
            return Err(invalid(
                "Rewind cannot exchange a folder and a file on Windows.",
            ));
        }
    }
    let test = PathBuf::from(format!(".ruca-check-{}.tmp", Uuid::new_v4()));
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.read(true)
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    let file = at.open_with(&test, &opts)?.into_std();
    let checked = (|| {
        verify_windows(&file, &file)?;
        let acl = Rights::of(&file)?.fingerprint();
        if access::open_to_others(&file, Instant::now())
            || change.now.is_some() && change.now_access.as_ref() != Some(&acl)
            || change.then.is_some() && change.then_access.as_ref() != Some(&acl)
        {
            return Err(invalid(
                "Ruca cannot preserve the access rules for both rewind and undo.",
            ));
        }
        Ok(())
    })();
    drop(file);
    at.remove_file(test)?;
    checked
}

impl Snapshots {
    pub(super) fn stage(&self, dir: &Dir, plan: &Plan, to: &Path) -> io::Result<()> {
        for change in &plan.changes {
            if Instant::now() >= self.until {
                return Err(ErrorKind::TimedOut.into());
            }
            preflight(dir, change)?;
        }
        if plan.modes.is_none() {
            return Err(invalid(GONE));
        }
        let puts: Vec<_> = plan
            .changes
            .iter()
            .filter_map(|c| Some((&c.path, c.then.as_ref()?)))
            .collect();
        let ids: String = puts.iter().map(|(_, (_, id))| format!("{id}\n")).collect();
        let (contents, ok) = output(
            self.own()?.args(["cat-file", "--batch"]),
            ids.as_bytes(),
            self.until,
        )?;
        if !ok {
            return Err(invalid(GONE));
        }
        let mut contents = BufReader::new(contents);
        for (path, (kind, id)) in puts {
            windows_path::check(path)?;
            if !matches!(&**kind, "100644" | "100755") {
                return Err(invalid(GONE));
            }
            let new = to.join(local(path));
            directory(new.parent().ok_or_else(|| invalid(GONE))?)?;
            let mut content = Object::next(&mut contents, id, "blob")?;
            let mut out = File::create_new(&new)?;
            if io::copy(&mut content, &mut out)? > FILE_LIMIT {
                return Err(invalid(GONE));
            }
            content.end()?;
            out.sync_all()?;
        }
        Ok(())
    }

    pub(super) fn copy(&self, dir: &Dir, changes: &[Change], to: &Path) -> io::Result<()> {
        for change in changes.iter().filter(|c| c.now.is_some()) {
            windows_path::check(&change.path)?;
            let dirs = way(dir, &change.path)?;
            let at = dirs.last().ok_or_else(|| invalid(GONE))?;
            check(at, change)?;
            let mut file = access::open(at, name(&change.path))?;
            let new = to.join(local(&change.path));
            directory(new.parent().ok_or_else(|| invalid(GONE))?)?;
            let mut out = File::create_new(&new)?;
            let mut data = vec![];
            (&mut file).take(FILE_LIMIT + 1).read_to_end(&mut data)?;
            let (_, hash) = change.now.as_ref().ok_or_else(|| invalid(GONE))?;
            let mut digest = naming(hash, "blob", data.len() as u64);
            digest.update(&data);
            if data.len() as u64 > FILE_LIMIT || hex(digest.finish().as_ref()) != *hash {
                return Err(io::Error::other(Changed));
            }
            out.write_all(&data)?;
            out.sync_all()?;
        }
        Ok(())
    }
}
