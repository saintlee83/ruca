//! Ruca's own program on the disk, which an upgrade can replace while it runs.
use std::{
    env, fs, io,
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    thread,
    time::{Duration, SystemTime},
};

/// The way to the version that is installed now, in texts and on buttons.
pub const RESTART: &str = "Restart Ruca";

/// What Linux adds to the path of a program whose file is gone, also when a new one took its place.
const DELETED: &str = " (deleted)";

fn started_as(told: PathBuf) -> PathBuf {
    let kept = told.to_str().and_then(|path| path.strip_suffix(DELETED));
    match kept {
        Some(kept) if cfg!(target_os = "linux") && !told.exists() => kept.into(),
        _ => told,
    }
}

fn there(path: &Path) -> io::Result<PathBuf> {
    if path.is_file() {
        return Ok(path.to_owned());
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "Ruca's own program is not at {} any more. If Ruca is being updated, try again in a \
             moment. If it was moved, quit it and open it from its new place.",
            path.display()
        ),
    ))
}

fn own() -> io::Result<&'static Path> {
    static OWN: OnceLock<PathBuf> = OnceLock::new();
    if let Some(own) = OWN.get() {
        return Ok(own);
    }
    let own = started_as(env::current_exe()?);
    Ok(OWN.get_or_init(|| own))
}

/// The program at `path`, unless another user put it there: in a folder for everybody, as `/tmp`,
/// anyone can take the name once the program is gone. `started` is the file that runs, also a
/// deleted one, whose owner is as good as this user.
#[cfg(target_os = "linux")]
fn ours(path: PathBuf, started: Option<fs::Metadata>) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let this = fs::metadata("/proc/self")?;
    let known = [Some(this.uid()), started.map(|meta| meta.uid()), Some(0)];
    if !belongs(&path, &known)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "The program at {} belongs to another user and is not the one Ruca was started \
                 from. Quit Ruca and install it again.",
                path.display()
            ),
        ));
    }
    Ok(path)
}

/// Whether `file` belongs to one of `known`. A link has to as well: whoever made it chose where it
/// leads.
#[cfg(target_os = "linux")]
fn belongs(file: &Path, known: &[Option<u32>]) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let owners = [fs::symlink_metadata(file)?.uid(), fs::metadata(file)?.uid()];
    Ok(owners.iter().all(|owner| known.contains(&Some(*owner))))
}

/// The program to start for work in the background: the file this process was started from, or what
/// an upgrade put in its place.
pub fn path() -> io::Result<PathBuf> {
    let path = there(own()?)?;
    #[cfg(target_os = "linux")]
    let path = ours(path, fs::metadata("/proc/self/exe").ok())?;
    Ok(path)
}

/// An AppImage runs from a mounted copy of its content, which an upgrade does not reach. The
/// variables also reach a Ruca that another AppImage started, and anybody can set them: only the
/// content of an image has `AppRun` at its top.
fn package(own: &Path, folder: Option<PathBuf>, image: Option<PathBuf>) -> Option<PathBuf> {
    let folder = folder?.canonicalize().ok()?;
    let runs = own.starts_with(&folder) && folder.join("AppRun").is_file();
    image.filter(|image| runs && image.is_absolute())
}

fn installed_at() -> io::Result<PathBuf> {
    let own = own()?;
    let named = |name| env::var_os(name).map(PathBuf::from);
    let package =
        cfg!(target_os = "linux").then(|| package(own, named("APPDIR"), named("APPIMAGE")));
    Ok(package.flatten().unwrap_or_else(|| own.to_owned()))
}

/// The program that a restart starts.
pub fn installed() -> io::Result<PathBuf> {
    let at = installed_at()?;
    if at == own()? {
        return path();
    }
    let image = there(&at)?;
    // What runs is a copy inside the image, whose owner says nothing about the image.
    #[cfg(target_os = "linux")]
    let image = {
        let started = RUNS.get().filter(|started| started.path == image);
        let started = started.and_then(|started| started.runs.file.metadata().ok());
        ours(image, started)?
    };
    Ok(image)
}

/// A new program that did not change for this long is taken for complete.
const SETTLED: Duration = Duration::from_secs(3);

/// What tells one file from another without a look at its content.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    file: (u64, u64),
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            file: (meta.dev(), meta.ino()),
        }
    }
}

/// A file that stays readable after another one took its place.
struct Version {
    file: fs::File,
    stamp: Mutex<Stamp>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Version {
    fn open(path: &Path) -> io::Result<Self> {
        let file = fs::File::open(path)?;
        let stamp = Mutex::new(Stamp::of(&file.metadata()?));
        Ok(Self { file, stamp })
    }

    /// Whether both are the same build. A copy of it is not read a second time.
    fn is(&self, other: &Self) -> io::Result<bool> {
        let now = *lock(&other.stamp);
        let known = *lock(&self.stamp);
        if known == now {
            return Ok(true);
        }
        if known.len != now.len || !same_content(&self.file, &other.file)? {
            return Ok(false);
        }
        *lock(&self.stamp) = now;
        Ok(true)
    }
}

fn same_content(mut one: &fs::File, mut other: &fs::File) -> io::Result<bool> {
    one.rewind()?;
    other.rewind()?;
    let (mut a, mut b) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let read = one.read(&mut a)?;
        if read == 0 {
            return Ok(true);
        }
        other.read_exact(&mut b[..read])?;
        if a[..read] != b[..read] {
            return Ok(false);
        }
    }
}

/// The installed program as it was when this process started, to tell when another one takes its
/// place.
pub struct Installed {
    path: PathBuf,
    runs: Version,
    told: Mutex<Option<Version>>,
}

impl Installed {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            runs: Version::open(&path)?,
            path,
            told: Mutex::default(),
        })
    }

    /// Whether another build took the place of the one that runs, which is said once of each. Reads
    /// both files when they look different, and waits until the new one is not written to any more,
    /// so this is for a worker. Fails while there is no file, as in the middle of an upgrade.
    pub fn newly_replaced(&self) -> io::Result<bool> {
        self.look(|| thread::sleep(SETTLED))
    }

    fn look(&self, mut wait: impl FnMut()) -> io::Result<bool> {
        let mut told = lock(&self.told);
        let mut now = Version::open(&self.path)?;
        if *lock(&now.stamp) == *lock(&self.runs.stamp) {
            return Ok(false);
        }
        loop {
            wait();
            let later = Version::open(&self.path)?;
            let rests = *lock(&later.stamp) == *lock(&now.stamp);
            now = later;
            if rests {
                break;
            }
        }
        if self.runs.is(&now)? {
            return Ok(false);
        }
        if let Some(told) = &*told
            && told.is(&now)?
        {
            return Ok(false);
        }
        *told = Some(now);
        Ok(true)
    }

    /// A quick answer for a text: whether another file is there now.
    fn differs(&self) -> bool {
        fs::metadata(&self.path).is_ok_and(|meta| Stamp::of(&meta) != *lock(&self.runs.stamp))
    }
}

static RUNS: OnceLock<Installed> = OnceLock::new();

/// Remembers which program runs. For the start of a window, before an upgrade can replace it.
pub fn remember() -> io::Result<&'static Installed> {
    if let Some(known) = RUNS.get() {
        return Ok(known);
    }
    let installed = Installed::open(installed_at()?)?;
    Ok(RUNS.get_or_init(|| installed))
}

/// Whether another program is installed now than the one this window was started from.
pub fn replaced() -> bool {
    RUNS.get().is_some_and(Installed::differs)
}

/// What to do about something that only a newer Ruca can `what`: "Update Ruca to open it", or a
/// restart when an update was installed already.
pub fn update_to(what: &str) -> String {
    way(replaced(), what)
}

fn way(replaced: bool, what: &str) -> String {
    if replaced {
        format!("Ruca was updated while it was open. {RESTART} to {what}")
    } else {
        format!("Update Ruca to {what}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Puts `content` in the place of the file, as an installer does.
    fn install(path: &Path, content: &str) -> io::Result<()> {
        let new = path.with_extension("new");
        fs::write(&new, content)?;
        // Some disks keep the time to the second.
        let before = fs::metadata(path).and_then(|meta| meta.modified());
        let later = before.unwrap_or_else(|_| SystemTime::now()) + Duration::from_secs(10);
        let file = fs::File::options().write(true).open(&new)?;
        file.set_modified(later)?;
        drop(file);
        if path.exists() {
            // Windows only lets go of the name of a file that is open.
            let count = fs::read_dir(path.parent().unwrap())?.count();
            fs::rename(path, path.with_extension(format!("old-{count}")))?;
        }
        fs::rename(new, path)
    }

    #[test]
    fn only_another_build_counts_as_replaced_and_only_once() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("ruca");
        fs::write(&path, "build 1")?;
        let installed = Installed::open(path.clone())?;
        let look = || installed.look(|| ());
        assert!(!look()? && !installed.differs());

        install(&path, "build 1")?;
        assert!(installed.differs());
        assert!(!look()?, "the same build once more");
        assert!(!installed.differs(), "a copy that was read is known");

        fs::rename(&path, temp.path().join("aside"))?;
        assert_eq!(look().unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!installed.differs(), "it is gone, maybe for a moment");

        install(&path, "build 2")?;
        assert!(look()?);
        assert!(!look()?);
        install(&path, "build 2")?;
        assert!(!look()?);
        assert!(installed.differs(), "it is still not the one that runs");

        install(&path, "build 3, which is longer")?;
        assert!(look()?);
        install(&path, "build 1")?;
        assert!(!look()? && !installed.differs());
        Ok(())
    }

    #[test]
    fn a_program_that_is_still_being_written_is_waited_for() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("ruca");
        fs::write(&path, "build 1")?;
        let installed = Installed::open(path.clone())?;
        install(&path, "bu")?;
        // The rest of it comes in two parts.
        let mut parts = ["build", "build 1"].into_iter();
        let mut waits = 0;
        let replaced = installed.look(|| {
            waits += 1;
            if let Some(part) = parts.next() {
                fs::write(&path, part).unwrap();
            }
        })?;
        assert!(!replaced && waits == 3, "{waits}");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_was_replaced_is_found_at_its_old_place() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("ruca");
        let told = temp.path().join("ruca (deleted)");
        assert_eq!(started_as(told.clone()), path);
        assert!(there(&path).unwrap_err().to_string().contains("updated"));
        fs::write(&path, "")?;
        assert_eq!(there(&started_as(told.clone()))?, path);
        // It may be called that.
        fs::write(&told, "")?;
        assert_eq!(started_as(told.clone()), told);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_another_user_put_there_is_not_started() -> io::Result<()> {
        use std::os::unix::fs::{MetadataExt, symlink};
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("ruca");
        fs::write(&path, "")?;
        if fs::metadata(&path)?.uid() == 0 {
            return Ok(());
        }
        let mine = Some(fs::metadata(&path)?.uid());
        assert!(!belongs(&path, &[Some(0)])?);
        assert!(belongs(&path, &[Some(0), mine])?);
        // Both the link and what it leads to count.
        let link = temp.path().join("link");
        symlink("/proc/version", &link)?;
        assert!(!belongs(&link, &[Some(0)])? && !belongs(&link, &[mine])?);
        assert!(belongs(&link, &[Some(0), mine])?);
        assert_eq!(ours(path.clone(), None)?, path);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    const UPGRADED: &str = "RUCA_TEST_UPGRADED_PROGRAM";

    /// The process of the next test, which was replaced once its input ends.
    #[cfg(target_os = "linux")]
    #[test]
    fn tell_the_own_path_after_an_upgrade() {
        if env::var_os(UPGRADED).is_some() {
            io::stdin().read_to_end(&mut Vec::new()).unwrap();
            println!("\nstarts {}", path().unwrap().display());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_running_program_starts_what_an_upgrade_put_in_its_place() -> io::Result<()> {
        use std::process::{Command, Stdio};
        let test = env::current_exe()?;
        // Beside it, as a link does not reach another disk.
        let temp = tempfile::tempdir_in(test.parent().unwrap())?;
        let own = temp.path().join("ruca");
        fs::hard_link(&test, &own)?;
        let child = Command::new(&own)
            .args([
                "--exact",
                "program::tests::tell_the_own_path_after_an_upgrade",
            ])
            .arg("--nocapture")
            .env(UPGRADED, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let new = temp.path().join("new");
        fs::write(&new, "")?;
        fs::rename(&new, &own)?;
        let output = child.wait_with_output()?;
        let said = String::from_utf8_lossy(&output.stdout);
        let expected = format!("starts {}", own.display());
        assert!(said.lines().any(|line| line == expected), "{said}");
        Ok(())
    }

    #[test]
    fn an_app_image_is_only_the_one_that_ruca_runs_from() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mount = temp.path().canonicalize()?;
        let image = Some(mount.join("Ruca.AppImage"));
        let own = mount.join("usr/lib/ruca/ruca-desktop");
        // A folder above an installed Ruca is no image.
        assert_eq!(package(&own, Some(mount.clone()), image.clone()), None);
        fs::write(mount.join("AppRun"), "")?;
        assert_eq!(package(&own, Some(mount.clone()), image.clone()), image);
        // It would be looked for on the search path.
        let relative = Some(PathBuf::from("Ruca.AppImage"));
        assert_eq!(package(&own, Some(mount.clone()), relative), None);
        assert_eq!(
            package(Path::new("/usr/lib/ruca"), Some(mount), image.clone()),
            None
        );
        assert_eq!(package(&own, None, image), None);
        Ok(())
    }

    #[test]
    fn a_restart_is_what_helps_once_the_update_is_there() {
        assert_eq!(way(false, "open it."), "Update Ruca to open it.");
        assert_eq!(
            way(true, "open it."),
            "Ruca was updated while it was open. Restart Ruca to open it."
        );
    }
}
