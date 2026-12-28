//! Notices when something under the open workspace changes on disk. The system tells of it,
//! but a busy macOS does so many seconds late, and any system may drop a notice. So the window
//! in front also looks for itself now and then, off the UI thread.

use crate::{explorer::sparse, job::Job};
use eframe::egui;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use ruca_workspace::reach;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

const LOOK_EVERY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
/// The pause after a look is at least this many times as long as the look took, so that a
/// large repository costs little.
const LOOK_REST: u32 = if cfg!(test) { 1 } else { 50 };
/// Git needs minutes for a large repository on a network folder. One that hangs is given up.
const GIT_LIMIT: Duration = Duration::from_secs(600);

/// What was asked of the disk while a frame was drawn, with how many changes were noticed until
/// then. An answer that no frame needs any more is gone with the next one.
type Known = egui::cache::FramePublisher<(&'static str, PathBuf), (usize, bool)>;

fn changes() -> egui::Id {
    egui::Id::new("changes-on-disk")
}

#[cfg(test)]
thread_local!(pub static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// What `ask` says of `path` in the workspace at `root`, asked again only once something changed on
/// disk: a folder on the network can take long to answer, and the window waits for it. One that
/// does not answer leaves it as it was. `what` names the question.
pub fn known(
    ctx: &egui::Context,
    root: &Path,
    what: &'static str,
    path: PathBuf,
    ask: impl FnOnce(&Path) -> bool + Send + 'static,
) -> bool {
    let changes = ctx.data(|d| d.get_temp(changes()).unwrap_or(0));
    let key = (what, path);
    let known = ctx.memory_mut(|m| m.caches.cache::<Known>().get(&key).copied());
    let answer = match known {
        Some((at, answer)) if at == changes => answer,
        _ => {
            #[cfg(test)]
            ASKED.set(ASKED.get() + 1);
            let path = key.1.clone();
            let said = reach::within(root, move || ask(&path));
            said.unwrap_or(known.is_some_and(|(_, before)| before))
        }
    };
    ctx.memory_mut(|m| m.caches.cache::<Known>().set(key, (changes, answer)));
    answer
}

/// Has everything asked again that is [`known`].
pub fn ask_again(ctx: &egui::Context) {
    ctx.data_mut(|d| *d.get_temp_mut_or(changes(), 0usize) += 1);
}

/// Where Git keeps what belongs to a linked worktree outside of it: the directory with its
/// index and HEAD, and the branches of the repository it is linked to. A stage or a commit
/// made in a terminal changes nothing under the worktree itself.
fn git_metadata(root: &Path) -> Vec<PathBuf> {
    // In the main worktree `.git` is a directory under the root, and this read fails.
    let Ok(pointer) = std::fs::read_to_string(root.join(".git")) else {
        return vec![];
    };
    let Some(own) = pointer.trim().strip_prefix("gitdir: ") else {
        return vec![];
    };
    let own = root.join(own);
    let shared = std::fs::read_to_string(own.join("commondir"))
        .map(|common| own.join(common.trim()).join("refs"));
    // The watcher wants the path the system knows a folder by.
    let known = |path: PathBuf| path.canonicalize().ok();
    known(own.clone())
        .into_iter()
        .chain(shared.ok().and_then(known))
        .collect()
}

/// What one look found, to tell from the next whether something changed.
struct Seen {
    at: SystemTime,
    took: Duration,
    /// Git's own list, with the commit, the branch and what the index holds.
    git: Vec<u8>,
    /// The time and size of the changed files and of what is on screen.
    files: BTreeMap<PathBuf, Option<(SystemTime, u64)>>,
}

impl Seen {
    fn look(root: &Path, shown: Vec<PathBuf>) -> Self {
        let (at, started) = (SystemTime::now(), Instant::now());
        // However long the list is: one taken for empty would hide what changes later.
        let git = sparse::comparing(root).and_then(|mut git| {
            git.args([
                "status",
                "--porcelain=v2",
                "--branch",
                "--no-renames",
                "--untracked-files=normal",
                "-z",
            ]);
            ruca_workspace::output_within(&mut git, GIT_LIMIT)
        });
        let git = git.ok().filter(|out| out.status.success());
        let git = git.map_or_else(Vec::new, |out| out.stdout);
        // A file that Git lists as changed can change again without a change in the list.
        let changed = git.split(|b| *b == 0).filter_map(|row| {
            let fields = match *row.first()? {
                b'1' => 8,
                b'u' => 10,
                b'?' => 1,
                _ => return None,
            };
            let path = row.splitn(fields + 1, |b| *b == b' ').nth(fields)?;
            Some(root.join(std::str::from_utf8(path).ok()?))
        });
        let files = changed
            .chain(shown)
            .map(|path| {
                let meta = std::fs::symlink_metadata(&path).ok();
                let stamp = meta.and_then(|meta| Some((meta.modified().ok()?, meta.len())));
                (path, stamp)
            })
            .collect();
        Self {
            at,
            took: started.elapsed(),
            git,
            files,
        }
    }

    fn newest(&self) -> Option<SystemTime> {
        self.files.values().flatten().map(|(at, _)| *at).max()
    }

    fn differs(&self, before: &Self) -> bool {
        self.git != before.git
            || self.files.iter().any(|(path, now)| {
                match before.files.get(path) {
                    Some(then) => then != now,
                    // Only just opened, or a new row of a list that differs anyway.
                    None => now.is_some_and(|(changed, _)| changed > before.at),
                }
            })
    }
}

pub struct Watch {
    root: PathBuf,
    changed: Arc<AtomicBool>,
    /// Holds the watcher once a worker made it: that reads folders. It has none when the system
    /// refused, for example at its inotify limit. Watching stops when this is dropped.
    _watcher: Job<RecommendedWatcher>,
    front: bool,
    looking: Option<Job<Seen>>,
    seen: Option<Seen>,
    next_look: Instant,
    /// What changes after this may have been read too early and told too late.
    since: SystemTime,
}

impl Watch {
    /// Watches `root`, everything under it and what Git keeps for it elsewhere. The window
    /// is woken shortly after a change, not at once: a build writes thousands of files in a
    /// row.
    pub fn start(ctx: &egui::Context, root: &Path) -> Self {
        // The workspace was opened shortly before.
        let since = SystemTime::now() - Duration::from_secs(1);
        let changed = Arc::new(AtomicBool::new(false));
        let (waker, folder, flag) = (ctx.clone(), root.to_owned(), changed.clone());
        let watcher = move || Self::listen(&waker, &folder, flag).map_err(std::io::Error::other);
        Self {
            root: root.to_owned(),
            _watcher: Job::start(ctx, watcher),
            changed,
            front: false,
            looking: None,
            seen: None,
            next_look: Instant::now(),
            since,
        }
    }

    fn listen(
        ctx: &egui::Context,
        root: &Path,
        flag: Arc<AtomicBool>,
    ) -> notify::Result<RecommendedWatcher> {
        let ctx = ctx.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if event.is_ok_and(|event| !event.kind.is_access()) {
                    flag.store(true, Ordering::Relaxed);
                    ctx.request_repaint_after(Duration::from_millis(300));
                }
            })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        for directory in git_metadata(root) {
            // Without it only a look finds these changes.
            let _ = watcher.watch(&directory, RecursiveMode::Recursive);
        }
        Ok(watcher)
    }

    /// Has a window in front look for changes nobody told it of: when it comes to the front
    /// and now and then while it stays there. `shown` are the paths on screen, which Git may
    /// not know.
    pub fn look(&mut self, ctx: &egui::Context, shown: impl FnOnce() -> Vec<PathBuf>) {
        let front = ctx.input(|i| i.focused);
        if front && !self.front {
            self.next_look = Instant::now();
        }
        self.front = front;
        if let Some(job) = &self.looking {
            let Some(seen) = job.poll() else { return };
            self.looking = None;
            let took = seen.as_ref().map_or(Duration::ZERO, |seen| seen.took);
            self.next_look = Instant::now() + LOOK_EVERY.max(took * LOOK_REST);
            if let Ok(seen) = seen {
                let changed = match &self.seen {
                    Some(before) => seen.differs(before),
                    None => seen.newest().is_some_and(|at| at > self.since),
                };
                if changed {
                    self.changed.store(true, Ordering::Relaxed);
                }
                self.seen = Some(seen);
            }
        }
        // The first look is what the later ones are compared with.
        if !front && self.seen.is_some() {
            return;
        }
        let wait = self.next_look.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let (root, shown) = (self.root.clone(), shown());
        self.looking = Some(Job::start(ctx, move || Ok(Seen::look(&root, shown))));
    }

    /// Whether a change is waiting to be taken.
    pub fn pending(&self) -> bool {
        self.changed.load(Ordering::Relaxed)
    }

    /// Whether anything changed since this was last taken.
    pub fn take(&self) -> bool {
        self.changed.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_is_asked_once_for_each_change() {
        let ctx = egui::Context::default();
        let frame = |paths: &[&str], answer: bool| {
            ASKED.set(0);
            let mut said = vec![];
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                let here = Path::new(".");
                let known = |path: &&str| known(ctx, here, "file", path.into(), move |_| answer);
                said = paths.iter().map(known).collect();
            });
            (said, ASKED.get())
        };
        assert_eq!(frame(&["a", "b"], false), (vec![false; 2], 2));
        assert_eq!(frame(&["a", "b"], true), (vec![false; 2], 0));
        ask_again(&ctx);
        assert_eq!(frame(&["a", "b"], true), (vec![true; 2], 2));
        // What nobody asked for in a frame is forgotten, and asked again.
        assert_eq!(frame(&["a"], false), (vec![true], 0));
        assert_eq!(frame(&["a", "b"], false), (vec![true, false], 1));
    }

    /// Whether the system tells of what `change` does. A busy macOS can leave a watch without
    /// any notice for minutes, so a new one gets another chance.
    fn told(root: &Path, mut change: impl FnMut(usize)) -> bool {
        (0..15).any(|attempt| {
            let watch = Watch::start(&egui::Context::default(), root);
            // Events from before the watch started may still arrive; let them pass.
            std::thread::sleep(Duration::from_millis(500));
            watch.take();
            change(attempt);
            (0..400).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                watch.take()
            })
        })
    }

    fn frame(ctx: &egui::Context, watch: &mut Watch, front: bool, shown: &[PathBuf]) {
        ctx.begin_pass(egui::RawInput {
            focused: front,
            ..Default::default()
        });
        watch.look(ctx, || shown.to_vec());
        let _ = ctx.end_pass();
    }

    /// Runs frames until one more look has ended. Returns whether it found a change.
    fn looked(ctx: &egui::Context, watch: &mut Watch, shown: &[PathBuf]) -> bool {
        let before = watch.seen.as_ref().map(|seen| seen.at);
        let until = Instant::now() + Duration::from_secs(120);
        while watch.seen.as_ref().map(|seen| seen.at) == before {
            assert!(Instant::now() < until, "the window never looked");
            frame(ctx, watch, true, shown);
            std::thread::sleep(Duration::from_millis(5));
        }
        watch.take()
    }

    #[test]
    fn a_window_in_front_finds_changes_the_system_never_told_of() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = ruca_workspace::canonical_path(root.path())?;
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .current_dir(&path)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output();
            assert!(done.is_ok_and(|out| out.status.success()), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(path.join(".gitignore"), "ignored\n")?;
        std::fs::write(path.join("a file"), "1")?;
        std::fs::write(path.join("ignored"), "1")?;
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let ctx = egui::Context::default();
        std::fs::write(path.join("ignored"), "0")?;
        let mut watch = Watch::start(&ctx, &path);
        watch._watcher = Job::start(&ctx, || Err(std::io::ErrorKind::Other.into()));
        watch.take();
        let shown = [path.join("ignored")];
        assert!(looked(&ctx, &mut watch, &shown), "a write just before");
        assert!(!looked(&ctx, &mut watch, &shown), "nothing changed");
        std::fs::write(path.join("a file"), "22")?;
        assert!(looked(&ctx, &mut watch, &shown), "a write");
        std::fs::write(path.join("a file"), "333")?;
        assert!(looked(&ctx, &mut watch, &shown), "the same file again");
        git(&["add", "a file"]);
        assert!(looked(&ctx, &mut watch, &shown), "a stage");
        git(&["commit", "-q", "-m", "more"]);
        assert!(looked(&ctx, &mut watch, &shown), "a commit");
        std::fs::write(path.join("ignored"), "22")?;
        assert!(looked(&ctx, &mut watch, &shown), "an open file Git ignores");
        assert!(!looked(&ctx, &mut watch, &shown), "nothing changed");
        // Behind other windows it rests, and it looks at once when it comes back.
        std::fs::write(path.join("new"), "")?;
        frame(&ctx, &mut watch, false, &shown);
        watch.next_look = Instant::now();
        frame(&ctx, &mut watch, false, &shown);
        assert!(watch.looking.is_none());
        watch.next_look = Instant::now() + Duration::from_secs(3600);
        assert!(looked(&ctx, &mut watch, &shown), "a new file");
        Ok(())
    }

    #[test]
    fn a_change_is_seen_however_many_there_are_already() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .output()?;
        assert!(git.status.success());
        // Git lists each of these by its whole name.
        for number in 0..5_900 {
            let name = format!("{number:04}{}", "n".repeat(180));
            std::fs::write(root.path().join(name), "")?;
        }
        let before = Seen::look(root.path(), vec![]);
        assert!(before.git.len() > 1024 * 1024, "{}", before.git.len());
        assert!(!Seen::look(root.path(), vec![]).differs(&before));
        std::fs::write(root.path().join("one more"), "")?;
        assert!(Seen::look(root.path(), vec![]).differs(&before));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_look_starts_no_program_of_the_repository() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let ran = sparse::tests::spied(root.path())?;
        let seen = Seen::look(root.path(), vec![]);
        assert!(seen.files.contains_key(&root.path().join("a")));
        assert!(!ran.exists());
        Ok(())
    }

    #[test]
    fn a_write_under_the_root_is_noticed() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        // The watcher reports the path the system knows the folder by.
        let path = root.path().canonicalize()?;
        std::fs::create_dir(path.join("deep"))?;
        assert!(told(&path, |attempt| {
            std::fs::write(path.join("deep/file"), format!("changed {attempt}")).unwrap();
        }));
        Ok(())
    }

    #[test]
    fn a_linked_worktree_is_watched_where_git_keeps_its_index_and_refs() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().canonicalize()?;
        let git = |directory: &str, args: &[&str]| {
            let done = std::process::Command::new("git")
                .current_dir(path.join(directory))
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output();
            assert!(done.is_ok_and(|out| out.status.success()), "git {args:?}");
        };
        git("", &["init", "-q", "-b", "main", "main"]);
        git("main", &["commit", "-q", "--allow-empty", "-m", "init"]);
        git("main", &["worktree", "add", "-q", "../linked"]);
        std::fs::write(path.join("linked/file"), "new")?;
        // Neither changes a file under the worktree itself.
        let linked = path.join("linked");
        let stage = |attempt| git("linked", &[["add", "reset"][attempt % 2], "file"]);
        assert!(told(&linked, stage), "a stage");
        let branch = |attempt| git("main", &["branch", &format!("other{attempt}")]);
        assert!(told(&linked, branch), "a branch");
        Ok(())
    }
}
