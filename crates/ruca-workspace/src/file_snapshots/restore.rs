//! Putting a snapshot back. Every file it replaces or deletes is copied first, and goes back when
//! something fails on the way.
use super::*;
#[cfg(windows)]
#[path = "restore_windows.rs"]
mod windows;
#[cfg(windows)]
use windows::{known_by, put};

/// The files as they are on disk, by what other names could reach them: on some systems a name in
/// other letters is the same file.
pub(super) struct OtherNames(BTreeSet<Vec<u8>>);

#[cfg(unix)]
fn known_by(dir: &Dir, path: &[u8]) -> Option<Vec<u8>> {
    let meta = dir.symlink_metadata(local(path)).ok()?;
    // Hard links are files of their own here.
    (meta.nlink() == 1).then(|| format!("{}:{}", meta.dev(), meta.ino()).into())
}

impl OtherNames {
    pub fn of<'a>(dir: &Dir, paths: impl Iterator<Item = &'a [u8]>) -> Self {
        Self(paths.filter_map(|path| known_by(dir, path)).collect())
    }

    pub fn has(&self, dir: &Dir, path: &[u8]) -> bool {
        known_by(dir, path).is_some_and(|name| self.0.contains(&name))
    }
}

/// Opens a folder in the one it is in, which leads through no link.
fn step(at: &Dir, folder: &[u8]) -> io::Result<Dir> {
    let name = name(folder);
    folder_in(at, name).map_err(|e| match at.symlink_metadata(name) {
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

/// Fails if something else is in the place of this file than what its change takes away: what
/// somebody writes while the others are replaced is in no list and in no copy. Where nothing is,
/// nothing can be lost.
// shortcut: a program that writes between this and the rename or deletion goes unseen, exchange
// the two files and look at the old one if that is ever reported.
fn check(at: &Dir, change: &Change) -> io::Result<()> {
    let name = name(&change.path);
    let meta = match at.symlink_metadata(name) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        meta => meta?,
    };
    let content = match &change.now {
        #[cfg(unix)]
        Some((kind, _)) if meta.is_symlink() && kind == LINK => {
            use std::os::unix::ffi::OsStringExt;
            Some(at.read_link_contents(name)?.into_os_string().into_vec())
        }
        Some((kind, _)) if meta.is_file() && kind != "120000" => {
            let mut content = vec![];
            let file = access::open(at, name)?;
            #[cfg(windows)]
            if change.now_access.as_ref() != Some(&Rights::of(&file)?.fingerprint()) {
                return Err(invalid("A file’s access rules changed."));
            }
            file.take(FILE_LIMIT + 1).read_to_end(&mut content)?;
            Some(content)
        }
        _ => None,
    };
    let same = content
        .zip(change.now.as_ref())
        .is_some_and(|(content, (_, id))| {
            let mut digest = naming(id, "blob", content.len() as u64);
            digest.update(&content);
            hex(digest.finish().as_ref()) == *id
        });
    if same {
        Ok(())
    } else {
        Err(invalid("somebody changed it at this moment"))
    }
}

fn delete(dir: &Dir, change: &Change) -> io::Result<()> {
    let path = &change.path;
    let way = match way(dir, path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        way => way?,
    };
    let (at, name_in) = (way.last().unwrap(), name(path));
    // Not the file that was meant: undoing comes here for one that never got into its place.
    if at.symlink_metadata(name_in).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    check(at, change)?;
    match at.remove_file(name_in) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    #[cfg(unix)]
    leave(&mut { way }, path);
    Ok(())
}

/// Git knows no empty folders. One that holds something stays.
#[cfg(unix)]
fn leave(way: &mut Vec<Dir>, path: &[u8]) {
    let mut folders: Vec<_> = parents(path).collect();
    while let Some(folder) = folders.pop() {
        way.pop();
        if way.last().unwrap().remove_dir(name(folder)).is_err() {
            break;
        }
    }
}

/// A new file that nobody else can read until it gets its own permissions.
#[cfg(unix)]
pub(super) fn create(dir: &Dir, at: &Path) -> io::Result<File> {
    use cap_std::fs::OpenOptionsExt;
    let mut options = cap_std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    Ok(dir.open_with(at, &options)?.into_std())
}

/// Gives a folder of Ruca's own the permissions that the one in the workspace has to get. The
/// owner can always get in, or nothing could be put there.
#[cfg(unix)]
fn admit(folder: &Path, mut rights: Rights) -> io::Result<()> {
    rights.mode |= 0o700;
    rights.give(&File::open(folder)?)
}

/// The permission bits a file may have in a folder that had `then`. Where that keeps out fewer by
/// now, the file has to do it, and can't tell those from the others that it lets in.
#[cfg(unix)]
fn allowed(dir: &File, then: Rights) -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    let meta = dir.metadata()?;
    let then = then.mode_in(meta.gid());
    // SAFETY: only asks for a number.
    let own = meta.uid() == unsafe { libc::geteuid() };
    // Its owner can change it at any time.
    let now = if own { meta.mode() } else { 0o777 };
    let more = now & !then & 0o011 != 0;
    Ok(if more { 0o700 } else { 0o777 })
}

/// Opens the folder a file goes to, see [`way`]. Those that are missing are made, with the
/// permissions they have below `from`. Gives also the permission bits that the file may have.
#[cfg(unix)]
fn enter(dir: &Dir, path: &[u8], from: &Path) -> io::Result<(Dir, u32)> {
    let mut at = dir.try_clone()?;
    let mut private = cap_std::fs::DirBuilder::new();
    cap_std::fs::DirBuilderExt::mode(&mut private, 0o700);
    let file = |dir: &Dir| dir.try_clone().map(Dir::into_std_file);
    let mut bits = allowed(&file(&at)?, Rights::of(&File::open(from)?)?)?;
    for folder in parents(path) {
        let made = match at.create_dir_with(name(folder), &private) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => false,
            done => done.map(|()| true)?,
        };
        at = step(&at, folder)?;
        let mut then = Rights::of(&File::open(from.join(local(folder)))?)?;
        let file = file(&at)?;
        if made {
            use std::os::unix::fs::MetadataExt;
            // A folder can have got its group's bit from the one it is in.
            then.mode |= file.metadata()?.mode() & 0o7000;
            then.give(&file)?;
        } else {
            bits &= allowed(&file, then)?;
        }
    }
    Ok((at, bits))
}

/// By now files are only half in their places, so what is left of the time doesn't count.
#[cfg(unix)]
const LOOKUP: Duration = Duration::from_secs(5);

/// Puts the file, or link, that is below `from` in its place, whole or not at all.
#[cfg(unix)]
fn put(top: &Dir, change: &Change, kind: &str, from: &Path) -> io::Result<()> {
    let path = &change.path;
    let (dir, allowed) = enter(top, path, from)?;
    let from = &from.join(local(path));
    let at = name(path);
    if dir.symlink_metadata(at).is_ok_and(|meta| meta.is_dir()) {
        return Err(invalid(
            "a folder with other files is in its place. Move that folder first",
        ));
    }
    let new = PathBuf::from(format!(".ruca-{}", Uuid::new_v4()));
    let written = (|| {
        if kind == LINK {
            dir.symlink_contents(fs::read_link(from)?, &new)?;
        } else {
            let mut from = File::open(from)?;
            let mut to = create(&dir, &new)?;
            if access::open_to_others(&to, Instant::now() + LOOKUP) {
                return Err(invalid(RULED));
            }
            io::copy(&mut from, &mut to)?;
            let mut rights = Rights::of(&from)?;
            rights.mode &= allowed;
            rights.give(&to)?;
        }
        check(&dir, change)?;
        dir.rename(&new, &dir, at)
    })();
    if written.is_err() {
        let _ = dir.remove_file(&new);
        if let Ok(mut way) = way(top, path) {
            leave(&mut way, path);
        }
    }
    written
}

/// Deletes first, since a file can be where a folder was. Gives the changes that were made, and why
/// the others were not. After the first of those it only goes on if `all` are to be tried.
pub(super) fn apply(
    dir: &Dir,
    mut changes: Vec<Change>,
    from: &Path,
    all: bool,
) -> (Vec<Change>, Vec<String>) {
    changes.sort_by_key(|change| change.then.is_some());
    let (mut made, mut failed) = (vec![], vec![]);
    for change in changes {
        let done = match &change.then {
            None => delete(dir, &change),
            Some((kind, _)) => put(dir, &change, kind, from),
        };
        let Err(e) = done else {
            made.push(change);
            continue;
        };
        let path = String::from_utf8_lossy(&change.path);
        failed.push(format!("{path}: {e}"));
        if !all {
            break;
        }
    }
    (made, failed)
}

/// The files that a message names one by one.
const NAMED: usize = 8;

/// The files are back. Until this is finished, they can still be as they were before.
pub struct Restored<'a> {
    snapshots: &'a Snapshots,
    changes: Vec<Change>,
    before: PathBuf,
}

impl Restored<'_> {
    /// Leaves the files as they were before the snapshot was put back. One that somebody changed
    /// since stays as it is.
    pub fn undo(self) -> io::Result<()> {
        let back: Vec<_> = self
            .changes
            .into_iter()
            .map(|c| Change {
                path: c.path,
                now: c.then,
                then: c.now,
                #[cfg(windows)]
                now_access: c.then_access,
                #[cfg(windows)]
                then_access: c.now_access,
            })
            .collect();
        let all = back.len();
        let (made, failed) = apply(&self.snapshots.dir, back, &self.before, true);
        if failed.is_empty() {
            let _ = fs::remove_dir_all(&self.before);
            return Ok(());
        }
        let mut names = failed[..failed.len().min(NAMED)].join("; ");
        if failed.len() > NAMED {
            names += &format!("; and {} more", failed.len() - NAMED);
        }
        Err(io::Error::other(format!(
            "{} of the {all} changed files are as they were again. The others are not: {names}. How they were is kept in {}.",
            made.len(),
            self.before.display()
        )))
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
    #[cfg(unix)]
    fn stage(&self, dir: &Dir, plan: &Plan, to: &Path) -> io::Result<()> {
        let modes: Option<BTreeMap<&[u8], Rights>> = plan.modes.as_deref().map(|list| {
            paths(list)
                .filter_map(|entry| {
                    let end = entry.iter().position(|byte| *byte == b' ')?;
                    let (rights, path) = (entry.get(..end)?, entry.get(end + 1..)?);
                    let (mode, group) = std::str::from_utf8(rights).ok()?.split_at_checked(3)?;
                    let plain = group.trim_end_matches('d');
                    let rights = Rights {
                        mode: u32::from_str_radix(mode, 8).ok()?,
                        group: plain.parse().ok()?,
                        downloaded: plain != group,
                    };
                    Some((path, rights))
                })
                .collect()
        });
        let then = |path: &[u8]| match &modes {
            Some(modes) => modes.get(path).copied().unwrap_or(Rights::USUAL),
            // An older snapshot doesn't say who else could get at it.
            None => Rights {
                mode: 0o700,
                ..Rights::USUAL
            },
        };
        let staged = Dir::open_ambient_dir(to, cap_std::ambient_authority())?;
        let mut ids = String::new();
        let puts: Vec<_> = plan
            .changes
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
            let mut content = Object::next(&mut contents, id, "blob")?;
            let at = local(path);
            let new = to.join(at);
            directory(new.parent().unwrap())?;
            if kind == LINK {
                let target = content.all()?;
                std::os::unix::fs::symlink(local(&target), &new)?;
            } else {
                let mut file = create(&staged, at)?;
                io::copy(&mut content, &mut file)?;
                content.end()?;
                let mut rights = then(path);
                let mut now = 0o777;
                // Nobody gets to read or write it who could not both then and now.
                if let Ok(meta) = dir.symlink_metadata(at)
                    && meta.is_file()
                {
                    use cap_std::fs::MetadataExt as _;
                    now = meta.mode();
                    rights.mode = rights.mode_in(meta.gid());
                    rights.group = meta.gid();
                }
                let runs = if kind == "100755" {
                    (now & 0o444) >> 2
                } else {
                    0
                };
                rights.mode &= now & 0o666 | runs;
                rights.give(&file)?;
            }
        }
        for folder in puts
            .iter()
            .flat_map(|(path, _)| std::iter::once(ROOT).chain(parents(path)))
        {
            admit(&to.join(local(folder)), then(folder))?;
        }
        Ok(())
    }

    /// Copies of the files that get replaced or deleted.
    #[cfg(unix)]
    fn copy(&self, dir: &Dir, changes: &[Change], to: &Path) -> io::Result<()> {
        let copies = Dir::open_ambient_dir(to, cap_std::ambient_authority())?;
        for change in changes {
            let Some((kind, _)) = &change.now else {
                continue;
            };
            let at = local(&change.path);
            let (way, name) = (way(dir, &change.path)?, name(&change.path));
            let from = way.last().unwrap();
            directory(to.join(at).parent().unwrap())?;
            if kind == LINK {
                copies.symlink_contents(from.read_link_contents(name)?, at)?;
            } else {
                let mut options = cap_std::fs::OpenOptions::new();
                options.read(true).follow(FollowSymlinks::No);
                let mut from = from.open_with(name, &options)?.into_std();
                let mut to = create(&copies, at)?;
                io::copy(&mut from, &mut to)?;
                Rights::of(&from)?.give(&to)?;
            }
            for (folder, dir) in std::iter::once(ROOT).chain(parents(&change.path)).zip(&way) {
                let rights = Rights::of(&dir.try_clone()?.into_std_file())?;
                admit(&to.join(local(folder)), rights)?;
            }
        }
        Ok(())
    }

    /// Puts the snapshot back as `shown`, all of it or nothing. With `undo`, the files as they are
    /// before stay under that name: putting it back changes only those files again.
    pub fn restore(
        &self,
        name: Uuid,
        shown: &Plan,
        undo: Option<Uuid>,
    ) -> io::Result<Restored<'_>> {
        let dir = &self.dir;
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
            self.stage(dir, shown, &staged)?;
            self.copy(dir, &shown.changes, &before)
        })();
        // Also when that failed, since a file that is gone is a reason.
        let ready = match self.plan(name) {
            Ok(now) if !now.same(shown) => Err(io::Error::other(Changed)),
            Ok(now) => ready.and_then(|()| match undo {
                Some(undo) => self.keep_before(undo, &now),
                None => Ok(()),
            }),
            Err(e) => Err(e),
        };
        if let Err(e) = ready {
            let _ = fs::remove_dir_all(&before);
            let _ = fs::remove_dir_all(&staged);
            return Err(e);
        }
        let (changes, applied) = apply(dir, shown.changes.clone(), &staged, false);
        let _ = fs::remove_dir_all(&staged);
        let restored = Restored {
            snapshots: self,
            changes,
            before,
        };
        let [e] = applied.as_slice() else {
            return Ok(restored);
        };
        let failed = format!("The files could not be put back ({e}).");
        Err(io::Error::other(match restored.undo() {
            Ok(()) => format!("{failed} Nothing was changed."),
            Err(undo) => format!("{failed} {undo}"),
        }))
    }
}
