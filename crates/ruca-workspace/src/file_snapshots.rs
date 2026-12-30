//! Snapshots of a folder's files, for Rewind to put back.
//!
//! They live in a Git repository of Ruca's own in the profile, with its own index, objects and
//! refs, and hold each file's bytes as they are on disk. The user's repository is only read: it
//! says which files there are, and lends its objects, so that what Git has already is not kept
//! twice. An object it no longer has, or that is not what its name says, makes a snapshot
//! unavailable, and is noticed before a file is touched.
//!
//! Only what no other account can change is kept and put back: see `access.rs`.
use crate::{comparison, git, index::activity, invalid};
#[cfg(unix)]
use cap_fs_ext::MetadataExt;
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::Dir;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, BufRead, BufReader, ErrorKind, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

#[cfg(unix)]
pub(crate) mod access;
#[cfg(windows)]
#[path = "file_snapshots/windows.rs"]
mod access;
#[cfg(windows)]
use access::{directory, folder_in, git_in, local, note_rights, passes, pin, store, touched};
mod extra;
mod listed;
mod restore;
#[cfg(any(windows, test))]
mod windows_path;
use access::Rights;
pub use listed::{Additional, Changed, Does, Listed};
pub use restore::Restored;

/// A larger file is neither kept nor touched.
pub const FILE_LIMIT: u64 = 10 * 1024 * 1024;
/// In a larger folder, looking at each file alone would hold up every message.
const FILES: usize = 100_000;
/// New files are kept in steps, so that a large folder gets further with each message.
const STEP: (usize, u64) = (5_000, 128 * 1024 * 1024);
/// How long the files that a rewind replaced stay in the profile.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// In the profile, with a folder for each workspace.
pub const FOLDER: &str = "rewind-files";
const REFS: &str = "refs/ruca/";
const UNFINISHED: &str = ".unfinished";
/// Its bytes as they are on disk, whatever the project's own attributes say.
const ATTRIBUTES: &str = "* -text -ident -filter -working-tree-encoding\n";
pub const GONE: &str = "The file snapshot for this message is no longer available.";
#[cfg(unix)]
const LINK: &str = "120000";
const RULED: &str = "Other accounts can change this folder or have access rules of their own there, so Rewind can't restore its files safely. Use the chat alone, or restore the files with Git.";

/// A folder's snapshots, for one caller at a time.
pub struct Snapshots {
    folder: PathBuf,
    /// The folder itself: Git and a restore stay in it, also when its path leads elsewhere.
    dir: Dir,
    /// The top of the user's checkout.
    pub top: PathBuf,
    /// The data of the user's Git that was looked at, and its checkout, both from the folder.
    data: PathBuf,
    checkout: PathBuf,
    index_lock: PathBuf,
    place: PathBuf,
    until: Instant,
    _lock: File,
    additional: BTreeSet<Additional>,
}

/// A file's kind and content, as Git names them.
type Content = (String, String);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    path: Vec<u8>,
    now: Option<Content>,
    then: Option<Content>,
    #[cfg(windows)]
    then_access: Option<String>,
    #[cfg(windows)]
    now_access: Option<String>,
}

/// What putting a snapshot back does to the files as they are now.
#[derive(Clone, Debug)]
pub struct Plan {
    /// All files as they are now, what is there but was not kept, and the permissions.
    now: String,
    left_now: Vec<u8>,
    modes_now: Vec<u8>,
    changes: Vec<Change>,
    /// The changes as the user is shown them.
    pub files: Vec<Listed>,
    /// Only explicit per-chat choices that are still granted.
    additional: BTreeSet<Additional>,
    /// The permissions of the snapshot. An older one has none.
    modes: Option<Vec<u8>>,
    /// Files of the snapshot that can't be put back: too large by now, behind a link, in a
    /// repository of their own, or open to other accounts.
    pub left: usize,
    /// The files from before a rewind that Ruca was ended in.
    pub unfinished: Option<PathBuf>,
}

impl Plan {
    /// Files that get their earlier content, or come back.
    pub fn put_back(&self) -> usize {
        self.changes.len() - self.deleted()
    }

    /// Files that were not there then.
    pub fn deleted(&self) -> usize {
        self.changes.iter().filter(|c| c.then.is_none()).count()
    }

    /// Require a separate confirmation for every changed, non-default file.
    pub fn additional_changes(&self) -> impl Iterator<Item = &Listed> {
        self.files
            .iter()
            .filter(|file| self.additional.iter().any(|extra| extra.path == file.path))
    }

    /// The immutable change set determines which confirmations are required,
    /// even if a caller filters the display list.
    pub fn requires_confirmation(&self) -> impl Iterator<Item = &str> {
        self.additional.iter().filter_map(|file| {
            self.changes
                .iter()
                .any(|change| change.path == file.path.as_bytes())
                .then_some(file.path.as_str())
        })
    }

    /// Whether both do the same to the same files. What the others are like is no matter.
    fn same(&self, other: &Self) -> bool {
        self.changes == other.changes && self.additional == other.additional
    }
}

#[derive(Clone, Copy)]
enum Found {
    /// With its size.
    Take(u64, Rights),
    Gone,
    Leave,
}

fn paths(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    list.split(|b| *b == 0).filter(|path| !path.is_empty())
}

fn joined<'a>(paths: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut list = vec![];
    for path in paths {
        list.extend(path);
        list.push(0);
    }
    list
}

#[cfg(unix)]
fn local(path: &[u8]) -> &Path {
    use std::os::unix::ffi::OsStrExt;
    Path::new(std::ffi::OsStr::from_bytes(path))
}

fn name(path: &[u8]) -> &Path {
    local(path).file_name().unwrap_or_default().as_ref()
}

/// The workspace itself, where the others are named from it.
const ROOT: &[u8] = b".";

/// The folders a path is in, the outermost first.
fn parents(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter()
        .enumerate()
        .filter(|(at, b)| **b == b'/' && at + 1 < path.len())
        .map(|(at, _)| &path[..at])
}

/// Whether one of these files or folders is the path or holds it.
fn covered(by: &BTreeSet<Vec<u8>>, path: &[u8]) -> bool {
    by.contains(path)
        || parents(path)
            .any(|folder| by.contains(folder) || by.contains(&[folder, b"/".as_slice()].concat()))
}

fn output(command: &mut Command, input: &[u8], until: Instant) -> io::Result<(File, bool)> {
    // Files, not pipes: Git can then be waited for, and ended, without reading along.
    let (mut give, mut out, mut err) = (
        tempfile::tempfile()?,
        tempfile::tempfile()?,
        tempfile::tempfile()?,
    );
    give.write_all(input)?;
    give.rewind()?;
    let mut child = command
        .stdin(Stdio::from(give))
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    out.rewind()?;
    let mut stderr = vec![];
    err.rewind()?;
    err.read_to_end(&mut stderr)?;
    // Git goes on, but leaves out the files in there. Later a rewind would take them for new.
    let closed = String::from_utf8_lossy(&stderr)
        .lines()
        .find_map(|line| line.strip_prefix("warning: could not open directory "))
        .map(str::to_owned);
    if let Some(closed) = closed {
        return Err(invalid(format!(
            "Git can't open a folder of this workspace ({closed}), so Ruca can't tell which files are new. Make the folder readable, delete it or let Git ignore it.",
        )));
    }
    if !status.success() && status.code() != Some(1) {
        git::checked(std::process::Output {
            status,
            stdout: vec![],
            stderr,
        })?;
    }
    Ok((out, status.success()))
}

fn run(command: &mut Command, input: &[u8], until: Instant) -> io::Result<Vec<u8>> {
    let (mut out, done) = output(command, input, until)?;
    if !done {
        return Err(io::Error::other("Git found nothing"));
    }
    let mut bytes = vec![];
    out.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What Git names an object of this size by, up to its content. The name is as long as `id`.
fn naming(id: &str, kind: &str, size: u64) -> ring::digest::Context {
    let mut digest = ring::digest::Context::new(if id.len() == 40 {
        &ring::digest::SHA1_FOR_LEGACY_USE_ONLY
    } else {
        &ring::digest::SHA256
    });
    digest.update(format!("{kind} {size}\0").as_bytes());
    digest
}

/// An object as `cat-file --batch` gives it. Git does not look whether its content belongs to its
/// name, and an agent can replace what the user's repository lends.
struct Object<'a, R> {
    from: io::Take<&'a mut R>,
    id: &'a str,
    digest: ring::digest::Context,
}

impl<'a, R: BufRead> Object<'a, R> {
    fn next(from: &'a mut R, id: &'a str, kind: &str) -> io::Result<Self> {
        let mut head = String::new();
        from.read_line(&mut head)?;
        let size = head
            .trim_end()
            .strip_prefix(&format!("{id} {kind} "))
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or_else(|| invalid(GONE))?;
        Ok(Self {
            from: from.take(size),
            id,
            digest: naming(id, kind, size),
        })
    }

    /// Once it was read: whether that was all, and what its name says.
    fn end(self) -> io::Result<()> {
        if self.from.limit() > 0 || hex(self.digest.finish().as_ref()) != self.id {
            return Err(invalid(GONE));
        }
        self.from.into_inner().read_exact(&mut [0])
    }

    fn all(mut self) -> io::Result<Vec<u8>> {
        let mut bytes = vec![];
        self.read_to_end(&mut bytes)?;
        self.end()?;
        Ok(bytes)
    }
}

impl<R: BufRead> Read for Object<'_, R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let read = self.from.read(into)?;
        self.digest.update(&into[..read]);
        Ok(read)
    }
}

#[cfg(unix)]
fn directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700).recursive(true).create(path)
}

fn lock(place: &Path, until: Instant) -> io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(place.join("lock"))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::Error(e)) => return Err(e),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(fs::TryLockError::WouldBlock) => return Err(ErrorKind::TimedOut.into()),
        }
    }
}

/// See [`Listed::touched`].
#[cfg(unix)]
fn touched(dir: &Dir, path: &[u8]) -> Option<[u64; 2]> {
    use cap_std::fs::MetadataExt as _;
    let meta = dir.symlink_metadata(local(path)).ok()?;
    let ms = |s: i64, ns: i64| s.max(0) as u64 * 1000 + ns as u64 / 1_000_000;
    Some([
        ms(meta.mtime(), meta.mtime_nsec()),
        ms(meta.ctime(), meta.ctime_nsec()),
    ])
}

/// Opens the folder that a canonical path names: one with a link in it leads elsewhere by now.
#[cfg(target_os = "linux")]
fn pin(folder: &Path) -> io::Result<Dir> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let only = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // Those above it may only let the user through. `openat2` does it in one step, but not on
    // older kernels and not in every container.
    let mut at = open("/", OFlags::PATH | only, Mode::empty())?;
    for part in folder.components().skip(1) {
        at = openat(&at, part.as_os_str(), OFlags::PATH | only, Mode::empty())?;
    }
    let opened = openat(&at, ".", OFlags::RDONLY | only, Mode::empty())?;
    Ok(Dir::from_std_file(opened.into()))
}

#[cfg(target_os = "macos")]
fn pin(folder: &Path) -> io::Result<Dir> {
    use std::os::unix::fs::OpenOptionsExt;
    let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY;
    let mut options = File::options();
    let opened = options.read(true).custom_flags(flags).open(folder)?;
    Ok(Dir::from_std_file(opened))
}

/// Opens a folder in the one it is in, which leads through no link.
#[cfg(unix)]
fn folder_in(dir: &Dir, name: &Path) -> io::Result<Dir> {
    use rustix::fs::{Mode, OFlags, openat};
    // What cap-std opens on Linux only leads on, and can't be asked for its access rules.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = openat(dir, name, flags, Mode::empty())?;
    Ok(Dir::from_std_file(opened.into()))
}

/// Git in this folder, wherever its path leads by now. That was `folder`.
#[cfg(unix)]
fn git_in(dir: &Dir, folder: &Path) -> io::Result<Command> {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let mut command = comparison::quiet(git::git_at(folder, Path::new(".")));
    let dir = dir.try_clone()?.into_std_file();
    // SAFETY: one system call, on a folder that stays open as long as the command is there.
    unsafe {
        command.pre_exec(move || match libc::fchdir(dir.as_raw_fd()) {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        })
    };
    Ok(command)
}

/// The store of this very folder. Another one that got its path has none of the snapshots.
#[cfg(unix)]
fn store(dir: &Dir, folder: &Path) -> io::Result<String> {
    let id = dir.dir_metadata()?.ino();
    Ok(activity::hashed(&folder.join(id.to_string())))
}

/// Whether the way to `path`, with its links followed, goes through `folder`. Who may write there
/// can lead it anywhere, so where it ends now says nothing.
#[cfg(unix)]
fn passes(path: &Path, folder: &Path) -> io::Result<bool> {
    let folder = folder.metadata()?;
    let (mut at, mut links) = (PathBuf::new(), 0);
    let mut ways = vec![std::path::absolute(path)?];
    while let Some(way) = ways.pop() {
        let mut parts = way.components();
        let Some(part) = parts.next() else { continue };
        ways.push(parts.as_path().to_owned());
        match part {
            Component::CurDir => continue,
            Component::ParentDir => {
                at.pop();
                continue;
            }
            _ => at.push(part),
        }
        let meta = at.symlink_metadata()?;
        if meta.is_symlink() {
            links += 1;
            if links > 40 {
                return Err(invalid("Too many links lead to Ruca's own data."));
            }
            ways.push(at.read_link()?);
            at.pop();
        } else if (meta.dev(), meta.ino()) == (folder.dev(), folder.ino()) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(unix)]
fn note_rights(modes: &mut Vec<u8>, path: &[u8], rights: Rights) {
    let mark = if rights.downloaded { "d" } else { "" };
    modes.extend(format!("{:03o}{}{mark} ", rights.mode, rights.group).bytes());
    modes.extend(path);
    modes.push(0);
}

/// Looks at one path after the other, in their order, from the folder that was opened.
struct Walk<'a> {
    dir: &'a Dir,
    /// The folders that the last path is in, the outermost first.
    way: Vec<(Vec<u8>, Dir)>,
    folders: BTreeMap<Vec<u8>, Found>,
    until: Instant,
    module: Option<&'a [u8]>,
}

impl Walk<'_> {
    fn at(&self) -> &Dir {
        self.way.last().map_or(self.dir, |(_, dir)| dir)
    }

    fn enter(&mut self, folder: &[u8]) -> io::Result<Found> {
        let (at, name) = (self.at(), name(folder));
        let dir = match folder_in(at, name) {
            Ok(dir) => dir,
            Err(e) => {
                return match at.symlink_metadata(name) {
                    Ok(meta) if !meta.is_dir() => Ok(Found::Gone),
                    Ok(_) if e.kind() == ErrorKind::PermissionDenied => Ok(Found::Leave),
                    Err(e) if e.kind() == ErrorKind::NotFound => Ok(Found::Gone),
                    _ => Err(e),
                };
            }
        };
        let repository = dir.symlink_metadata(".git").is_ok();
        let dir = dir.into_std_file();
        // Only the one tracked gitlink named by an explicit selection may be crossed.
        if repository != (self.module == Some(folder)) || access::open_to_others(&dir, self.until) {
            return Ok(Found::Leave);
        }
        let rights = Rights::of(&dir)?;
        self.way.push((folder.to_vec(), Dir::from_std_file(dir)));
        Ok(Found::Take(0, rights))
    }

    /// Whether a path can be kept. What is in a repository of its own, or behind a link, is not
    /// this folder's.
    fn look(&mut self, path: &[u8]) -> io::Result<Found> {
        if path.ends_with(b"/") {
            return Ok(Found::Leave);
        }
        let holds = |(folder, _): &&(Vec<u8>, Dir)| {
            let rest = path.strip_prefix(folder.as_slice());
            rest.is_some_and(|rest| rest.starts_with(b"/"))
        };
        let open = self.way.iter().take_while(holds).count();
        self.way.truncate(open);
        for folder in parents(path).skip(open) {
            let found = match self.folders.get(folder) {
                Some(found @ (Found::Gone | Found::Leave)) => *found,
                _ => self.enter(folder)?,
            };
            self.folders.insert(folder.to_vec(), found);
            if !matches!(found, Found::Take(..)) {
                return Ok(found);
            }
        }
        let (at, name) = (self.at(), name(path));
        let gone =
            |e: &io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        let meta = match at.symlink_metadata(name) {
            Err(e) if gone(&e) => return Ok(Found::Gone),
            meta => meta?,
        };
        if meta.is_dir() {
            // A plain folder is where a file was.
            let repository = at.symlink_metadata(name.join(".git")).is_ok();
            return Ok(if repository {
                Found::Leave
            } else {
                Found::Gone
            });
        }
        if meta.is_symlink() {
            #[cfg(unix)]
            return Ok(Found::Take(meta.len(), Rights::USUAL));
            #[cfg(windows)]
            return Ok(Found::Leave);
        }
        if !meta.is_file() {
            return Ok(Found::Leave);
        }
        let file = match access::open(at, name) {
            Err(e) if gone(&e) => return Ok(Found::Gone),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => return Ok(Found::Leave),
            file => file?,
        };
        let meta = file.metadata()?;
        let rights = Rights::of(&file)?;
        let small = meta.is_file() && meta.len() <= FILE_LIMIT;
        Ok(
            if small && rights.mode & 0o444 != 0 && !access::open_to_others(&file, self.until) {
                Found::Take(meta.len(), rights)
            } else {
                Found::Leave
            },
        )
    }
}

impl Snapshots {
    /// The snapshots of `folder`, which has to be in a Git checkout. All that is done with them
    /// has to end by `until`.
    pub fn open(profile: &Path, folder: &Path, until: Instant) -> io::Result<Self> {
        let folder = crate::canonical_path(folder)?;
        if git::root(&folder)?.is_none() {
            return Err(invalid("This folder is not in a Git repository."));
        }
        let dir = pin(&folder)?;
        if output(
            git_in(&dir, &folder)?.args(["check-ignore", "-q", "."]),
            &[],
            until,
        )?
        .1
        {
            return Err(invalid("Git ignores this folder."));
        }
        directory(profile)?;
        // An agent that may only write here could make Git run a command of its own, by the
        // configuration of the snapshots.
        if passes(profile, &folder)? {
            return Err(invalid(
                "Ruca keeps its own data in this folder, where an agent can change it.",
            ));
        }
        let said = run(
            git_in(&dir, &folder)?.args([
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
                "--git-path",
                "objects",
                "--git-path",
                "index",
                "--show-object-format",
            ]),
            &[],
            until,
        )?;
        let said: Vec<_> = git::git_line(&said)?.split('\n').collect();
        let [top, data, common, objects, index, format] = said[..] else {
            return Err(invalid(
                "The path of this folder has a line break, so its files have no snapshots.",
            ));
        };
        let top = crate::canonical_path(Path::new(top))?;
        #[cfg(unix)]
        let objects = crate::canonical_path(&folder.join(objects))?;
        #[cfg(windows)]
        let _ = objects;
        // What Git lists says which files are new, and a rewind deletes those.
        let data = crate::canonical_path(Path::new(data))?;
        let common = crate::canonical_path(&folder.join(common))?;
        for said in [
            &top.join(".git"),
            &data,
            &common,
            &common.join("config"),
            &folder.join(index),
        ] {
            #[cfg(unix)]
            let opened = File::open(said);
            #[cfg(windows)]
            let opened = access::metadata_handle(said);
            let file = match opened {
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                file => file?,
            };
            if access::open_to_others(&file, until)
                || !access::stays(&crate::canonical_path(said)?, Some(&folder), until)
            {
                return Err(invalid(
                    "Other accounts can change this repository's Git data, so its files have no snapshots.",
                ));
            }
        }
        let index_lock = folder.join(format!("{index}.lock"));
        let data = match data.strip_prefix(&folder) {
            Ok(inside) => inside.to_owned(),
            Err(_) => data,
        };
        let inner = folder.strip_prefix(&top).map_err(io::Error::other)?;
        let checkout = Path::new(".").join(inner.iter().map(|_| "..").collect::<PathBuf>());

        let profile = crate::canonical_path(profile)?;
        let place = profile.join(FOLDER).join(store(&dir, &folder)?);
        directory(&place)?;
        if !access::private(&place, until)? {
            return Err(invalid(
                "Other accounts have access to the folder of Ruca's own data, so it keeps no snapshots of files there.",
            ));
        }
        let snapshots = Self {
            _lock: lock(&place, until)?,
            additional: BTreeSet::new(),
            folder,
            dir,
            top,
            data,
            checkout,
            index_lock,
            place,
            until,
        };
        let own = snapshots.place.join("git");
        let attributes = own.join("info/attributes");
        // Written last, so it says that the rest is there.
        if !attributes.exists() {
            fs::write(
                snapshots.place.join("folder"),
                serde_json::to_vec(snapshots.folder.as_os_str())?,
            )?;
            snapshots.ask(
                &[
                    "-c",
                    "init.defaultBranch=main",
                    "init",
                    "--quiet",
                    "--template=",
                    &format!("--object-format={format}"),
                ],
                &[],
            )?;
            fs::create_dir_all(own.join("info"))?;
            fs::write(&attributes, ATTRIBUTES)?;
        }
        // Without them a snapshot copies all files into Ruca's own repository.
        #[cfg(unix)]
        let lent = access::keeps_others_out(&objects, until)?
            .then(|| objects.into_os_string().into_encoded_bytes())
            // Git reads one path a line.
            .filter(|lent| !lent.contains(&b'\n'))
            .unwrap_or_default();
        // Never lend an external objects directory to the Windows snapshot store.
        #[cfg(windows)]
        let lent = Vec::<u8>::new();
        let alternates = own.join("objects/info/alternates");
        // The index names objects that were only lent. Without it all files are read again.
        if fs::read(&alternates).is_ok_and(|old| old != lent)
            && let Err(e) = fs::remove_file(own.join("index"))
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
        fs::write(alternates, lent)?;
        // Of a Git that was ended.
        match fs::remove_file(own.join("index.lock")) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(snapshots),
        }
    }

    /// The user's Git, with the data that was looked at, wherever `.git` leads by now.
    fn user(&self) -> io::Result<Command> {
        let mut command = git_in(&self.dir, &self.folder)?;
        command
            .env("GIT_DIR", &self.data)
            .env("GIT_WORK_TREE", &self.checkout);
        Ok(command)
    }

    /// Git with Ruca's own repository and none of the user's settings.
    fn own(&self) -> io::Result<Command> {
        let mut command = git_in(&self.dir, &self.folder)?;
        command
            .env("GIT_DIR", self.place.join("git"))
            // The one it runs in.
            .env("GIT_WORK_TREE", ".")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_CONFIG_COUNT")
            .args(["-c", "core.ignoreStat=false"])
            .args(["-c", "gc.auto=2000", "-c", "gc.pruneExpire=1.hour.ago"]);
        Ok(command)
    }

    fn ask(&self, args: &[&str], input: &[u8]) -> io::Result<Vec<u8>> {
        run(self.own()?.args(args), input, self.until)
    }

    fn line(&self, args: &[&str], input: &[u8]) -> io::Result<String> {
        Ok(git::git_line(&self.ask(args, input)?)?.to_owned())
    }

    /// Everything in a tree, by objects that are what their names say.
    fn files(&self, tree: String) -> io::Result<BTreeMap<Vec<u8>, Content>> {
        let mut files = BTreeMap::new();
        let mut folders = vec![(vec![], tree)];
        while !folders.is_empty() {
            let ids: String = folders.iter().map(|(_, id)| format!("{id}\n")).collect();
            let found = self.ask(&["cat-file", "--batch"], ids.as_bytes())?;
            let (mut found, mut inner) = (&found[..], vec![]);
            for (folder, id) in &folders {
                let tree = Object::next(&mut found, id, "tree")?.all()?;
                let mut rest = &tree[..];
                while !rest.is_empty() {
                    // The mode, a space, the name, a zero and the bytes of the object's own name.
                    let entry = rest.iter().position(|b| *b == 0).and_then(|end| {
                        let (id, next) = rest[end + 1..].split_at_checked(id.len() / 2)?;
                        let space = rest[..end].iter().position(|b| *b == b' ')?;
                        let mode = String::from_utf8_lossy(&rest[..space]).into_owned();
                        let path = [folder, &rest[space + 1..end]].concat();
                        Some((mode, path, hex(id), next))
                    });
                    let (mode, mut path, id, next) = entry.ok_or_else(|| invalid(GONE))?;
                    #[cfg(windows)]
                    windows_path::check(&path)?;
                    rest = next;
                    if mode == "40000" {
                        path.push(b'/');
                        inner.push((path, id));
                    } else {
                        files.insert(path, (mode, id));
                    }
                }
            }
            folders = inner;
        }
        Ok(files)
    }

    /// Keeps all files as they are, and those of `also` that Git ignores by now. Gives them as a
    /// tree, with what is there but was not kept, and the permissions that Git's own modes don't
    /// say: three octal digits, the group's number, `d` for a download, a space and the path for
    /// each such file or folder.
    fn keep(
        &self,
        also: &[u8],
        chosen: &BTreeSet<Additional>,
    ) -> io::Result<(String, BTreeSet<Vec<u8>>, Vec<u8>)> {
        let root = self.dir.try_clone()?.into_std_file();
        if access::open_to_others(&root, self.until) {
            return Err(invalid(RULED));
        }
        let list = |args: &[&str]| {
            run(
                self.user()?
                    .args(["ls-files", "-z", "--exclude-standard"])
                    .args(args),
                &[],
                self.until,
            )
        };
        let listed = list(&["--cached", "--others"])?;
        // A changed ignore rule can put an explicitly chosen file in the
        // ordinary list. Validate its content before writing any blob.
        let listed: BTreeSet<&[u8]> = paths(&listed)
            .chain(paths(also))
            .filter(|path| !chosen.iter().any(|extra| extra.path.as_bytes() == *path))
            .collect();
        if listed.len() > FILES {
            return Err(invalid(
                "This folder has too many files to keep a snapshot of each message.",
            ));
        }
        let had = self.ask(&["ls-files", "-z"], &[])?;
        let mut had: BTreeSet<&[u8]> = paths(&had).collect();
        let mut left = BTreeSet::new();
        let mut walk = Walk {
            dir: &self.dir,
            module: None,
            way: vec![],
            folders: BTreeMap::from([(ROOT.into(), Found::Take(0, Rights::of(&root)?))]),
            until: self.until,
        };
        let (mut again, mut new, mut modes) = (vec![], vec![], vec![]);
        let mut note = |path: &[u8], rights: Rights| note_rights(&mut modes, path, rights);
        for path in listed {
            #[cfg(windows)]
            windows_path::check(path.strip_suffix(b"/").unwrap_or(path))?;
            // No Git runs here that would notice the time.
            if Instant::now() >= self.until {
                return Err(ErrorKind::TimedOut.into());
            }
            match walk.look(path)? {
                Found::Take(size, rights) => {
                    let program = rights.mode & 0o100 != 0;
                    if !rights.plain(if program { 0o755 } else { 0o644 }) {
                        note(path, rights);
                    }
                    if had.remove(path) {
                        again.push(path);
                    } else {
                        new.push((path, size));
                    }
                }
                Found::Leave => {
                    left.insert(path.to_vec());
                }
                Found::Gone => (),
            }
        }
        for (path, found) in &walk.folders {
            if let Found::Take(_, rights) = found
                && !rights.plain(Rights::USUAL.mode)
            {
                note(path, *rights);
            }
        }
        if !had.is_empty() {
            let gone = joined(had.into_iter());
            self.ask(&["update-index", "--force-remove", "-z", "--stdin"], &gone)?;
        }
        const UPDATE: &[&str] = &[
            "update-index",
            "--add",
            "--remove",
            "--replace",
            "-z",
            "--stdin",
        ];
        if let Err(e) = self.ask(UPDATE, &joined(again.into_iter())) {
            // All of them changed. The next time takes them step by step.
            let _ = fs::remove_file(self.place.join("git/index"));
            return Err(e);
        }
        let mut new = new.into_iter().peekable();
        while new.peek().is_some() {
            let (mut step, mut size) = (vec![], 0);
            while let Some((path, more)) = new.next_if(|_| step.len() < STEP.0 && size < STEP.1) {
                step.push(path);
                size += more;
            }
            self.ask(UPDATE, &joined(step.into_iter()))?;
        }
        self.add_selected(chosen, &mut modes)?;
        match self.line(&["write-tree"], &[]) {
            Err(e) if e.kind() != ErrorKind::TimedOut => {
                // The user's repository has given up an object. The next time reads all files.
                let _ = fs::remove_file(self.place.join("git/index"));
                Err(e)
            }
            tree => Ok((tree?, left, modes)),
        }
    }

    /// Keeps the files as they are now under this name.
    pub fn take(&self, name: Uuid) -> io::Result<()> {
        let (files, mut left, modes) = self.keep(&[], &self.additional)?;
        // Those may show up as new later, when Git no longer ignores them.
        let ignored = run(
            self.user()?.args([
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
            ]),
            &[],
            self.until,
        )?;
        let ignored: BTreeSet<&[u8]> = paths(&ignored).collect();
        for path in &ignored {
            // Git also names a folder that only holds ignored files, and then those.
            let holds = path.ends_with(b"/")
                && ignored
                    .range::<[u8], _>((
                        std::ops::Bound::Excluded(*path),
                        std::ops::Bound::Unbounded,
                    ))
                    .next()
                    .is_some_and(|next| next.starts_with(path));
            if !holds {
                left.insert(path.to_vec());
            }
        }
        let left = joined(left.iter().map(Vec::as_slice));
        if self.additional.is_empty() {
            return self.name(name, &files, &[("left", &left), ("modes", &modes)]);
        }
        let extras = serde_json::to_vec(&self.additional)?;
        self.name(
            name,
            &files,
            &[("left", &left), ("modes", &modes), ("extras", &extras)],
        )
    }

    /// Keeps a tree of files under this name, with what else is known of them.
    fn name(&self, name: Uuid, files: &str, parts: &[(&str, &[u8])]) -> io::Result<()> {
        let mut all = format!("040000 tree {files}\tfiles\0");
        for (part, content) in parts {
            let id = self.line(&["hash-object", "-w", "--stdin"], content)?;
            all += &format!("100644 blob {id}\t{part}\0");
        }
        let all = self.line(&["mktree", "-z"], all.as_bytes())?;
        self.ask(&["update-ref", &format!("{REFS}{name}"), &all], &[])?;
        Ok(())
    }

    /// Keeps the files as they were before `now` was carried out, for an undo of that alone:
    /// `after` has the paths it changes, each with the content it gives them.
    fn keep_before(&self, name: Uuid, now: &Plan) -> io::Result<()> {
        let mut after = vec![];
        for change in &now.changes {
            if let Some((_, id)) = &change.then {
                after.extend(id.bytes());
            }
            after.push(b'\t');
            after.extend(&change.path);
            after.push(0);
        }
        let extras = serde_json::to_vec(&now.additional)?;
        let parts: [(&str, &[u8]); 4] = [
            ("extras", &extras),
            ("left", &now.left_now),
            ("modes", &now.modes_now),
            ("after", &after),
        ];
        let parts = if now.additional.is_empty() {
            &parts[1..]
        } else {
            &parts[..]
        };
        self.name(name, &now.now, parts)
    }

    /// What putting this snapshot back would do now.
    pub fn plan(&self, name: Uuid) -> io::Result<Plan> {
        if self.index_lock.exists() {
            return Err(invalid(
                "Git is busy in this workspace (its index.lock is there). Wait for the other Git operation to finish and try again.",
            ));
        }
        let gone = |_| invalid(GONE);
        let kept = format!("{REFS}{name}");
        let kept = self
            .line(&["rev-parse", "--verify", "--quiet", &kept], &[])
            .and_then(|tree| self.files(tree))
            .map_err(gone)?;
        let list = |part: &[u8]| {
            let (_, id) = kept.get(part).ok_or_else(|| invalid(GONE))?;
            let found = self.ask(&["cat-file", "--batch"], format!("{id}\n").as_bytes())?;
            Object::next(&mut &found[..], id, "blob")?.all()
        };
        let before_left = list(b"left").map_err(gone)?;
        let before_left: BTreeSet<Vec<u8>> = paths(&before_left).map(<[u8]>::to_vec).collect();
        let modes = kept.contains_key(b"modes".as_slice());
        let modes = modes.then(|| list(b"modes").map_err(gone)).transpose()?;
        let after = kept.contains_key(b"after".as_slice());
        let after = after.then(|| list(b"after").map_err(gone)).transpose()?;
        let after: Option<BTreeMap<&[u8], &[u8]>> = after.as_deref().map(|list| {
            let entries = paths(list).filter_map(|entry| {
                let tab = entry.iter().position(|b| *b == b'\t')?;
                Some((&entry[tab + 1..], &entry[..tab]))
            });
            entries.collect()
        });
        let files: BTreeMap<&[u8], &Content> = kept
            .iter()
            .filter_map(|(path, content)| Some((path.strip_prefix(b"files/")?, content)))
            .collect();
        let saved: BTreeSet<Additional> = if kept.contains_key(b"extras".as_slice()) {
            serde_json::from_slice(&list(b"extras")?)?
        } else {
            BTreeSet::new()
        };
        let additional: BTreeSet<_> = self.additional.intersection(&saved).cloned().collect();
        let all_extra: BTreeSet<_> = saved.iter().map(|e| e.path.as_bytes()).collect();
        let opted_in = |path: &[u8]| additional.iter().any(|e| e.path.as_bytes() == path);
        let had = joined(
            files
                .keys()
                .copied()
                .filter(|path| !all_extra.contains(path)),
        );
        let (now, now_left, modes_now) = self.keep(&had, &additional)?;
        let index = self.ask(&["ls-files", "--stage", "-z"], &[])?;
        let index: BTreeMap<&[u8], Content> = paths(&index)
            .map(|entry| {
                // The mode, the object, a zero for no conflict, a tab and the path.
                let tab = entry.iter().position(|b| *b == b'\t')?;
                let mut about = std::str::from_utf8(&entry[..tab]).ok()?.split(' ');
                let content = (about.next()?.to_owned(), about.next()?.to_owned());
                Some((&entry[tab + 1..], content))
            })
            .collect::<Option<_>>()
            .ok_or_else(|| io::Error::other("Git gave no list of the files"))?;
        let all: BTreeSet<&[u8]> = index.keys().chain(files.keys()).copied().collect();
        #[cfg(windows)]
        let previous = access::descriptors(modes.as_deref().unwrap_or_default());
        #[cfg(windows)]
        let current = access::descriptors(&modes_now);
        let mut changes: Vec<Change> = all
            .into_iter()
            .filter(|path| after.as_ref().is_none_or(|after| after.contains_key(path)))
            .filter(|path| index.get(path) != files.get(path).copied())
            .map(|path| Change {
                path: path.to_vec(),
                now: index.get(path).cloned(),
                then: files.get(path).copied().cloned(),
                #[cfg(windows)]
                then_access: previous.get(path).cloned(),
                #[cfg(windows)]
                now_access: current.get(path).cloned(),
            })
            .collect();
        let dir = &self.dir;
        // Not new: it was there, and was not kept.
        changes.retain(|c| {
            if all_extra.contains(c.path.as_slice()) {
                opted_in(&c.path)
            } else {
                c.then.is_some() || !covered(&before_left, &c.path)
            }
        });
        if changes.iter().any(|c| c.then.is_none()) {
            let other_names = restore::OtherNames::of(dir, paths(&had));
            changes.retain(|c| c.then.is_some() || !other_names.has(dir, &c.path));
        }
        let goes: BTreeSet<Vec<u8>> = changes
            .iter()
            .filter(|c| c.then.is_none())
            .map(|c| c.path.clone())
            .collect();
        let before = changes.len();
        changes.retain(|c| {
            let in_the_way = |folder: &[u8]| {
                !goes.contains(folder)
                    && dir
                        .symlink_metadata(local(folder))
                        .is_ok_and(|meta| !meta.is_dir())
            };
            c.then.is_none()
                || (opted_in(&c.path) || !covered(&now_left, &c.path))
                    && !parents(&c.path).any(in_the_way)
        });
        let left = before - changes.len();
        let mut needed = String::new();
        for (_, id) in changes.iter().filter_map(|c| c.then.as_ref()) {
            needed += id;
            needed.push('\n');
        }
        let found = self.ask(&["cat-file", "--batch-check"], needed.as_bytes())?;
        if String::from_utf8_lossy(&found)
            .lines()
            .any(|line| !line.contains(" blob "))
        {
            return Err(invalid(GONE));
        }
        let unfinished = match fs::read_dir(self.place.join("before")) {
            Ok(entries) => entries.flatten().map(|entry| entry.path()).find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with(UNFINISHED))
            }),
            Err(_) => None,
        };
        let listed = changes.iter().map(|c| Listed {
            path: String::from_utf8_lossy(&c.path).into_owned(),
            does: match (&c.now, &c.then) {
                (_, None) => Does::Deleted,
                (None, _) => Does::BroughtBack,
                _ => Does::PutBack,
            },
            touched: c.now.as_ref().and_then(|_| touched(dir, &c.path)),
            foreign: after.as_ref().is_some_and(|after| {
                let now = c.now.as_ref().map_or(&[][..], |(_, id)| id.as_bytes());
                after.get(c.path.as_slice()) != Some(&now)
            }),
        });
        Ok(Plan {
            now,
            left_now: joined(now_left.iter().map(Vec::as_slice)),
            modes_now,
            files: listed.collect(),
            additional,
            changes,
            modes,
            left,
            unfinished,
        })
    }

    /// Drops the snapshots under other names, and what is left of folders that are gone.
    pub fn tidy(&self, keep: &BTreeSet<Uuid>) -> io::Result<()> {
        let refs = self.ask(&["for-each-ref", "--format=%(refname)", REFS], &[])?;
        let mut drop = String::new();
        for name in String::from_utf8_lossy(&refs).lines() {
            let kept = name[REFS.len()..]
                .parse()
                .is_ok_and(|id| keep.contains(&id));
            if !kept {
                drop += &format!("delete {name}\n");
            }
        }
        self.ask(&["update-ref", "--stdin"], drop.as_bytes())?;
        for place in fs::read_dir(self.place.parent().unwrap())?.flatten() {
            let place = place.path();
            let before = place.join("before");
            for old in fs::read_dir(&before).into_iter().flatten().flatten() {
                let age = old.metadata().and_then(|meta| meta.modified());
                let age = age.map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
                if age.is_ok_and(|age| age > KEPT) {
                    let _ = fs::remove_dir_all(old.path());
                }
            }
            let _ = fs::remove_dir(&before);
            let gone = fs::read(place.join("folder")).is_ok_and(|folder| {
                serde_json::from_slice::<OsString>(&folder).is_ok_and(|folder| {
                    let folder = Path::new(&folder);
                    match pin(folder).and_then(|dir| store(&dir, folder)) {
                        Ok(store) => !place.ends_with(store),
                        Err(e) => e.kind() == ErrorKind::NotFound,
                    }
                })
            });
            if gone
                && !before.exists()
                && let Ok(_lock) = lock(&place, Instant::now())
            {
                let _ = fs::remove_dir_all(&place);
            }
        }
        self.ask(&["gc", "--auto", "--quiet"], &[]).map(|_| ())
    }
}

#[cfg(all(test, unix))]
mod tests;
