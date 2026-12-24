//! Putting a snapshot back. Every file it replaces or deletes is copied first, and goes back when
//! something fails on the way.
use super::*;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};

const RULED: &str = "Files made in this folder get access rules for other accounts, which Rewind can't keep. Use the chat alone, or restore the files with Git.";

/// The files as they are on disk, by what other names could reach them: on some systems a name in
/// other letters is the same file.
pub(super) struct OtherNames(BTreeSet<Vec<u8>>);

#[cfg(unix)]
fn known_by(dir: &Dir, path: &[u8]) -> Option<Vec<u8>> {
    use cap_std::fs::MetadataExt;
    let meta = dir.symlink_metadata(local(path).ok()?).ok()?;
    // Hard links are files of their own here.
    (meta.nlink() == 1).then(|| format!("{}:{}", meta.dev(), meta.ino()).into())
}

#[cfg(not(unix))]
fn known_by(dir: &Dir, path: &[u8]) -> Option<Vec<u8>> {
    let path = local(path).ok()?;
    dir.symlink_metadata(path).ok()?;
    Some(path.to_str()?.to_lowercase().into())
}

impl OtherNames {
    pub fn of<'a>(dir: &Dir, paths: impl Iterator<Item = &'a [u8]>) -> Self {
        Self(paths.filter_map(|path| known_by(dir, path)).collect())
    }

    pub fn has(&self, dir: &Dir, path: &[u8]) -> bool {
        known_by(dir, path).is_some_and(|name| self.0.contains(&name))
    }
}

fn name(path: &[u8]) -> io::Result<&Path> {
    Ok(local(path)?.file_name().unwrap_or_default().as_ref())
}

/// Opens a folder in the one it is in, which leads through no link.
fn step(at: &Dir, folder: &[u8]) -> io::Result<Dir> {
    let name = name(folder)?;
    at.open_dir_nofollow(name)
        .map_err(|e| match at.symlink_metadata(name) {
            Ok(meta) if !meta.is_dir() => invalid(format!(
                "{} is no longer a folder",
                String::from_utf8_lossy(folder)
            )),
            _ => e,
        })
}

/// The workspace and the folders in it that a path is in, the outermost first. What is done there
/// is done in the folders that were looked at, also when others move them meanwhile.
fn way(dir: &Dir, path: &[u8]) -> io::Result<Vec<Dir>> {
    let mut way = vec![dir.try_clone()?];
    for folder in parents(path) {
        way.push(step(way.last().unwrap(), folder)?);
    }
    Ok(way)
}

fn delete(dir: &Dir, path: &[u8]) -> io::Result<()> {
    let mut way = match way(dir, path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        way => way?,
    };
    let (at, name_in) = (way.last().unwrap(), name(path)?);
    // Not the file that was meant: undoing comes here for one that never got into its place.
    if at.symlink_metadata(name_in).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    match at.remove_file(name_in) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    // Git knows no empty folders. One that holds something stays.
    let mut folders: Vec<_> = parents(path).collect();
    while let Some(folder) = folders.pop() {
        way.pop();
        if way.last().unwrap().remove_dir(name(folder)?).is_err() {
            break;
        }
    }
    Ok(())
}

/// A new file that nobody else can read until it gets its own permissions.
pub(super) fn create(dir: &Dir, at: &Path) -> io::Result<cap_std::fs::File> {
    let mut options = cap_std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    dir.open_with(at, &options)
}

/// Never with setuid, setgid and sticky: they were given to a file, not to what Ruca writes.
fn only(allowed: u32, permissions: cap_std::fs::Permissions) -> cap_std::fs::Permissions {
    #[cfg(unix)]
    let permissions = {
        use cap_std::fs::PermissionsExt;
        cap_std::fs::Permissions::from_mode(permissions.mode() & allowed & 0o777)
    };
    #[cfg(not(unix))]
    let _ = allowed;
    permissions
}

/// Gives a folder of Ruca's own the permissions that the one in the workspace has to get. The
/// owner can always get in, or nothing could be put there.
#[cfg(unix)]
fn admit(folder: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(folder, fs::Permissions::from_mode(mode & 0o777 | 0o700))
}

#[cfg(unix)]
fn folder_mode(dir: &Dir) -> io::Result<u32> {
    use cap_std::fs::PermissionsExt;
    Ok(dir.dir_metadata()?.permissions().mode())
}

/// The permission bits a file may have in a folder that had the mode `then`: where it keeps out
/// fewer by now, the file has to keep them out itself.
#[cfg(unix)]
fn allowed(dir: &Dir, then: u32) -> io::Result<u32> {
    use cap_std::fs::MetadataExt;
    // SAFETY: only asks for a number.
    let own = dir.dir_metadata()?.uid() == unsafe { libc::geteuid() };
    // Its owner can change it at any time.
    let now = if own { folder_mode(dir)? } else { 0o777 };
    Ok([0o070, 0o007]
        .into_iter()
        .filter(|others| now & !then & 0o111 & others != 0)
        .fold(0o777, |allowed, others| allowed & !others))
}

/// Opens the folder a file goes to, see [`way`]. Those that are missing are made, with the
/// permissions they have below `from`. Gives also the permission bits that the file may have.
fn enter(dir: &Dir, path: &[u8], from: &Path) -> io::Result<(Dir, u32)> {
    let mut at = dir.try_clone()?;
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut private = cap_std::fs::DirBuilder::new();
    #[cfg(unix)]
    cap_std::fs::DirBuilderExt::mode(&mut private, 0o700);
    #[cfg(unix)]
    let mut bits = allowed(&at, mode(&from.metadata()?))?;
    #[cfg(not(unix))]
    let (bits, _) = (0o777, from);
    for folder in parents(path) {
        let made = match at.create_dir_with(name(folder)?, &private) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => false,
            done => done.map(|()| true)?,
        };
        at = step(&at, folder)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let then = mode(&from.join(local(folder)?).metadata()?);
            if made {
                // A folder can have got its group's bit from the one it is in.
                let mode = folder_mode(&at)? & 0o7000 | then;
                let file = at.try_clone()?.into_std_file();
                file.set_permissions(fs::Permissions::from_mode(mode))?;
            } else {
                bits &= allowed(&at, then)?;
            }
        }
        #[cfg(not(unix))]
        let _ = made;
    }
    Ok((at, bits))
}

/// Puts the file, or link, that is below `from` in its place, whole or not at all.
fn put(dir: &Dir, path: &[u8], kind: &str, from: &Path) -> io::Result<()> {
    let (dir, allowed) = enter(dir, path, from)?;
    let from = &from.join(local(path)?);
    let at = name(path)?;
    if dir.symlink_metadata(at).is_ok_and(|meta| meta.is_dir()) {
        return Err(invalid(
            "a folder with other files is in its place. Move that folder first",
        ));
    }
    let new = PathBuf::from(format!(".ruca-{}", Uuid::new_v4()));
    let written = (|| {
        if kind == LINK {
            #[cfg(unix)]
            dir.symlink_contents(fs::read_link(from)?, &new)?;
        } else {
            let mut from = File::open(from)?;
            let mut to = create(&dir, &new)?;
            if access::born_ruled(&to)? {
                return Err(invalid(RULED));
            }
            io::copy(&mut from, &mut to)?;
            let permissions = from.metadata()?.permissions();
            let permissions = cap_std::fs::Permissions::from_std(permissions);
            to.set_permissions(only(allowed, permissions))?;
        }
        dir.rename(&new, &dir, at)
    })();
    if written.is_err() {
        let _ = dir.remove_file(&new);
    }
    written
}

/// Deletes first, since a file can be where a folder was.
fn apply(dir: &Dir, changes: &[Change], from: &Path, all: bool) -> io::Result<()> {
    let mut failed = Ok(());
    for puts in [false, true] {
        for change in changes.iter().filter(|c| c.then.is_some() == puts) {
            let done = match &change.then {
                None => delete(dir, &change.path),
                Some((kind, _)) => put(dir, &change.path, kind, from),
            };
            if let Err(e) = done
                && failed.is_ok()
            {
                let path = String::from_utf8_lossy(&change.path);
                failed = Err(io::Error::new(e.kind(), format!("{path}: {e}")));
                if !all {
                    return failed;
                }
            }
        }
    }
    failed
}

/// The files are back. Until this is finished, they can still be as they were before.
pub struct Restored<'a> {
    snapshots: &'a Snapshots,
    changes: Vec<Change>,
    before: PathBuf,
}

impl Restored<'_> {
    /// Leaves the files as they were before the snapshot was put back.
    pub fn undo(self) -> io::Result<()> {
        let back: Vec<_> = self
            .changes
            .into_iter()
            .map(|c| Change {
                path: c.path,
                now: c.then,
                then: c.now,
            })
            .collect();
        match apply(&self.snapshots.dir, &back, &self.before, true) {
            Ok(()) => {
                let _ = fs::remove_dir_all(&self.before);
                Ok(())
            }
            Err(e) => Err(io::Error::other(format!(
                "Not all files could be put back as they were ({e}). Copies of them are in {}.",
                self.before.display()
            ))),
        }
    }

    /// Where the replaced and deleted files stay for 30 days, if there were any.
    pub fn finish(self) -> Option<PathBuf> {
        if self.changes.iter().all(|c| c.now.is_none()) {
            let _ = fs::remove_dir_all(&self.before);
            return None;
        }
        let kept = self.before.with_extension("");
        Some(match fs::rename(&self.before, &kept) {
            Ok(()) => kept,
            Err(_) => self.before,
        })
    }
}

impl Snapshots {
    /// The new content of every file, ready to be moved into its place.
    fn stage(&self, name: Uuid, dir: &Dir, changes: &[Change], to: &Path) -> io::Result<()> {
        #[cfg(unix)]
        let modes = self
            .ask(&["cat-file", "blob", &format!("{REFS}{name}:modes")], &[])
            .ok();
        #[cfg(unix)]
        let modes: Option<BTreeMap<&[u8], u32>> = modes.as_deref().map(|list| {
            paths(list)
                .filter_map(|entry| {
                    let (mode, path) = entry.split_at_checked(3)?;
                    let mode = std::str::from_utf8(mode).ok()?;
                    Some((path, u32::from_str_radix(mode, 8).ok()?))
                })
                .collect()
        });
        let staged = Dir::open_ambient_dir(to, cap_std::ambient_authority())?;
        let mut ids = String::new();
        let puts: Vec<_> = changes
            .iter()
            .filter_map(|c| Some((&c.path, c.then.as_ref()?)))
            .collect();
        for (_, (_, id)) in &puts {
            ids += id;
            ids.push('\n');
        }
        let (contents, _) = output(
            self.own()?.args(["cat-file", "--batch"]),
            ids.as_bytes(),
            self.until,
        )?;
        let mut contents = BufReader::new(contents);
        for (path, (kind, id)) in &puts {
            let mut head = String::new();
            contents.read_line(&mut head)?;
            let size = head
                .trim_end()
                .strip_prefix(&format!("{id} blob "))
                .and_then(|size| size.parse::<u64>().ok())
                .ok_or_else(|| invalid(GONE))?;
            let at = local(path)?;
            let new = to.join(at);
            directory(new.parent().unwrap())?;
            let mut content = contents.by_ref().take(size);
            if kind == LINK {
                #[cfg(unix)]
                {
                    let mut target = vec![];
                    content.read_to_end(&mut target)?;
                    std::os::unix::fs::symlink(local(&target)?, &new)?;
                }
            } else {
                let mut file = create(&staged, at)?;
                if io::copy(&mut content, &mut file)? != size {
                    return Err(ErrorKind::UnexpectedEof.into());
                }
                #[cfg(unix)]
                {
                    use cap_std::fs::PermissionsExt;
                    let then = match &modes {
                        Some(modes) => modes.get(path.as_slice()).copied().unwrap_or(0o755),
                        // An older snapshot doesn't say who else could read the file.
                        None => 0o700,
                    };
                    // Nobody gets to read or write it who could not both then and now.
                    let now = match dir.symlink_metadata(at) {
                        Ok(now) if now.is_file() => now.permissions().mode(),
                        _ => 0o777,
                    };
                    let mut mode = then & now & 0o666;
                    if kind == "100755" {
                        mode |= then & (now & 0o444) >> 2;
                    }
                    file.set_permissions(cap_std::fs::Permissions::from_mode(mode))?;
                }
            }
            contents.read_exact(&mut [0])?;
        }
        #[cfg(unix)]
        for folder in puts
            .iter()
            .flat_map(|(path, _)| std::iter::once(ROOT).chain(parents(path)))
        {
            let then = match &modes {
                Some(modes) => modes.get(folder).copied().unwrap_or(0o755),
                None => 0o700,
            };
            admit(&to.join(local(folder)?), then)?;
        }
        #[cfg(not(unix))]
        let _ = (name, dir);
        Ok(())
    }

    /// Copies of the files that get replaced or deleted.
    fn copy(&self, dir: &Dir, changes: &[Change], to: &Path) -> io::Result<()> {
        let copies = Dir::open_ambient_dir(to, cap_std::ambient_authority())?;
        for change in changes {
            let Some((kind, _)) = &change.now else {
                continue;
            };
            let at = local(&change.path)?;
            let (way, name) = (way(dir, &change.path)?, name(&change.path)?);
            let from = way.last().unwrap();
            directory(to.join(at).parent().unwrap())?;
            if kind == LINK {
                #[cfg(unix)]
                copies.symlink_contents(from.read_link_contents(name)?, at)?;
            } else {
                let mut options = cap_std::fs::OpenOptions::new();
                options.read(true).follow(FollowSymlinks::No);
                let mut from = from.open_with(name, &options)?;
                let mut to = create(&copies, at)?;
                io::copy(&mut from, &mut to)?;
                to.set_permissions(only(0o777, from.metadata()?.permissions()))?;
            }
            #[cfg(unix)]
            for (folder, dir) in std::iter::once(ROOT).chain(parents(&change.path)).zip(&way) {
                admit(&to.join(local(folder)?), folder_mode(dir)?)?;
            }
        }
        Ok(())
    }

    /// Puts the snapshot back as `shown`, all of it or nothing.
    pub fn restore(&self, name: Uuid, shown: &Plan) -> io::Result<Restored<'_>> {
        let dir = &self.dir;
        // Before anything goes: what is then put here could not come back either. A folder in
        // this one with such rules is left alone.
        let probe = PathBuf::from(format!(".ruca-{}", Uuid::new_v4()));
        let ruled = create(dir, &probe).and_then(|file| access::born_ruled(&file));
        let _ = dir.remove_file(&probe);
        if ruled? {
            return Err(invalid(RULED));
        }
        let staged = self.place.join("staged");
        match fs::remove_dir_all(&staged) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => directory(&staged)?,
        }
        let folder = self.folder.file_name().unwrap_or_default();
        // A dot of its own name would be taken for the ending.
        let folder = folder.to_string_lossy().replace('.', "-");
        let before = self
            .place
            .join("before")
            .join(format!("{folder}-{}{UNFINISHED}", Uuid::new_v4()));
        directory(&before)?;
        let ready = (|| {
            self.stage(name, dir, &shown.changes, &staged)?;
            self.copy(dir, &shown.changes, &before)
        })();
        // Also when that failed, since a file that is gone is a reason.
        let same = self.plan(name).map(|now| now.same(shown));
        let ready = match same {
            Ok(false) => Err(invalid(
                "The files in this workspace changed since you were asked. Nothing was changed. Choose Rewind to here again to see what it would do now.",
            )),
            Ok(true) => ready,
            Err(e) => Err(e),
        };
        if let Err(e) = ready {
            let _ = fs::remove_dir_all(&before);
            let _ = fs::remove_dir_all(&staged);
            return Err(e);
        }
        let applied = apply(dir, &shown.changes, &staged, false);
        let _ = fs::remove_dir_all(&staged);
        let restored = Restored {
            snapshots: self,
            changes: shown.changes.clone(),
            before,
        };
        let Err(e) = applied else {
            return Ok(restored);
        };
        let failed = format!("The files could not be put back ({e}).");
        Err(io::Error::other(match restored.undo() {
            Ok(()) => format!("{failed} Nothing was changed."),
            Err(undo) => format!("{failed} {undo}"),
        }))
    }
}
