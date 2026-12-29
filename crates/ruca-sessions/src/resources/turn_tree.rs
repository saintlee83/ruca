//! What a chat turn started. Agents give a command a process group or session of its own, so the
//! signals that end an agent do not reach it, and once its parent is gone nothing says whose it
//! was. So these processes are written down while the turn runs, each with its start time.
use super::{birth, children::with_children, native};
use signal_hook::{consts::SIGHUP, flag};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    os::unix::process::parent_id,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// shortcut: a program that detaches fully (its session and its parent both gone) between two
/// looks is missed; Linux could adopt such orphans with PR_SET_CHILD_SUBREAPER.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Between two looks at all processes while the turn's keep starting others.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// Between asking a process to end and forcing it.
const ASKING: Duration = Duration::from_secs(1);
/// `Session::stop` is waited for 6 seconds, of which an agent's own end can take 3.
const FORCING: Duration = Duration::from_secs(1);

/// The processes below `root`, which dropping it ends. `root` itself is left alone.
pub(crate) struct TurnTree {
    root: (u32, u64),
    /// The group `root` runs in if it was made outside, so that others can be in it.
    outside: Option<u32>,
    known: BTreeMap<u32, u64>,
    /// Those of them whose program could not be told at the last look. They are left alone, but
    /// stay known: with the parent gone, nothing else would lead to them again.
    unclear: HashSet<u32>,
    /// The children these had at the last look, also those that are not the turn's.
    children: HashSet<u32>,
    looked: Option<Instant>,
}

impl TurnTree {
    pub fn below(root: u32) -> io::Result<Self> {
        let row = native::read(root)?;
        Ok(Self {
            root: (root, row.born),
            outside: (row.group != root).then_some(row.group),
            known: BTreeMap::new(),
            unclear: HashSet::new(),
            children: HashSet::new(),
            looked: None,
        })
    }

    pub fn look(&mut self) {
        self.looked = Some(Instant::now());
        let Ok(pids) = all() else { return };
        let mut rows: BTreeMap<_, _> = pids
            .into_iter()
            .filter_map(|pid| Some((pid, native::read(pid).ok()?)))
            .collect();
        // A process that has the number of an earlier one was born at another time.
        self.known
            .retain(|pid, born| rows.get(pid).is_some_and(|row| row.born == *born));
        let mut stack: Vec<u32> = self.known.keys().copied().collect();
        if rows.get(&self.root.0).map(|row| row.born) == Some(self.root.1) {
            stack.push(self.root.0);
        }
        let mut groups = HashSet::new();
        self.unclear.clear();
        while let Some(pid) = stack.pop() {
            let Some(row) = rows.remove(&pid) else {
                continue;
            };
            if pid != self.root.0 {
                let alone = (row.group == pid).then(|| stands_alone(pid));
                if let Some(Ok(true)) = alone {
                    self.known.remove(&pid);
                    continue;
                }
                self.known.insert(pid, row.born);
                if let Some(Err(_)) = alone {
                    self.unclear.insert(pid);
                    continue;
                }
            }
            // Only what this one started can be in a group it is in, also when the parent is gone.
            let group =
                (Some(row.group) != self.outside && groups.insert(row.group)).then_some(row.group);
            stack.extend(
                rows.iter()
                    .filter(|(_, row)| row.parent == Some(pid) || Some(row.group) == group)
                    .map(|(pid, _)| *pid),
            );
        }
    }

    /// Looks again if a process has started another, or the last time is a while ago.
    pub fn follow(&mut self) {
        let waited = self.looked.map_or(LOOK_EVERY, |at| at.elapsed());
        if waited < LOOK_AGAIN {
            return;
        }
        let mut children = HashSet::new();
        let _ = with_children(|of| {
            for pid in self.known.keys().chain([&self.root.0]) {
                children.extend(of(*pid)?);
            }
            Ok(())
        });
        if waited >= LOOK_EVERY || !children.is_subset(&self.children) {
            self.children = children;
            self.look();
        }
    }

    /// The turn came to its own end. What its agent left running then was meant to.
    pub fn leave(mut self) {
        self.known.clear();
    }
}

impl Drop for TurnTree {
    fn drop(&mut self) {
        let began = Instant::now();
        let mut asked = HashSet::new();
        while began.elapsed() < ASKING + FORCING {
            self.look();
            if self.known.is_empty() {
                break;
            }
            let force = began.elapsed() >= ASKING;
            for (&pid, &born) in &self.known {
                if self.unclear.contains(&pid) {
                    continue;
                }
                if (force || asked.insert((pid, born))) && birth(pid) == Some(born) {
                    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
                    // SAFETY: a signal to one process, which was just seen to be the one known.
                    unsafe { libc::kill(pid as i32, signal) };
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Whether the leader of a group is not the turn's although its agent started it: the worker of
/// another chat or terminal, which has its own Stop, the app, or a server that Codex or Claude
/// starts in the background for all its windows. A turn's own Codex server leads no group.
fn stands_alone(pid: u32) -> io::Result<bool> {
    #[cfg(test)]
    if tests::UNREADABLE.get() == Some(pid) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let [program, first] = start_of_argv(pid)?;
    Ok(match program.rsplit(|b| *b == b'/').next() {
        Some(b"ruca-desktop") => true,
        Some(b"codex") if first == b"app-server" => true,
        Some(b"claude") if first == b"daemon" => true,
        _ => first == crate::WORKER.as_bytes(),
    })
}

/// Whether the process is a session's worker.
pub(super) fn is_worker(pid: u32) -> io::Result<bool> {
    Ok(start_of_argv(pid)?[1] == crate::WORKER.as_bytes())
}

#[cfg(target_os = "linux")]
fn all() -> io::Result<Vec<u32>> {
    Ok(std::fs::read_dir("/proc")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect())
}

/// The program as it was called and its first argument, empty where there is none.
#[cfg(target_os = "linux")]
pub(super) fn start_of_argv(pid: u32) -> io::Result<[Vec<u8>; 2]> {
    let argv = std::fs::read(format!("/proc/{pid}/cmdline"))?;
    // For a moment while a process turns into another program, and once it has ended.
    if argv.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut argv = argv.split(|b| *b == 0).map(<[u8]>::to_vec);
    Ok([(); 2].map(|()| argv.next().unwrap_or_default()))
}

#[cfg(target_os = "macos")]
fn all() -> io::Result<Vec<u32>> {
    let mut ids = vec![0u32; 4096];
    loop {
        let capacity = size_of_val(ids.as_slice()) as i32;
        // SAFETY: the kernel writes at most `capacity` bytes and gives the count of IDs.
        let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), capacity) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if (count as usize) < ids.len() {
            ids.truncate(count as usize);
            return Ok(ids);
        }
        ids.resize(ids.len() * 2, 0);
    }
}

/// The program as it was called and its first argument, empty where there is none.
#[cfg(target_os = "macos")]
pub(super) fn start_of_argv(pid: u32) -> io::Result<[Vec<u8>; 2]> {
    // The most the kernel keeps. A smaller buffer gets the end of it.
    let mut bytes = vec![0u8; 1024 * 1024];
    let mut len = bytes.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
    // SAFETY: the kernel writes at most `len` bytes and stores how many.
    let failed = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            name.len() as u32,
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if failed != 0 {
        return Err(io::Error::last_os_error());
    }
    // A count, the program's path, zeros up to a boundary, then the arguments.
    let rest = bytes[..len].get(4..).ok_or(io::ErrorKind::InvalidData)?;
    let path = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
    let rest = &rest[path..];
    let argv = rest.iter().position(|b| *b != 0).unwrap_or(rest.len());
    let count = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let mut argv = rest[argv..].split(|b| *b == 0).take(count);
    Ok([(); 2].map(|()| argv.next().unwrap_or_default().to_vec()))
}

/// In the turn's own process: ends what the turn started if the worker above it dies, as that
/// can no longer do so. Then, or when the worker is ending the turn, the flag is set and what
/// comes of the turn is not this process's to write down.
pub(crate) fn guard() -> io::Result<Arc<AtomicBool>> {
    let over = Arc::new(AtomicBool::new(false));
    // The terminal hangs up with the worker.
    flag::register(SIGHUP, over.clone())?;
    let worker = parent_id();
    let mut tree = TurnTree::below(std::process::id())?;
    let hung_up = over.clone();
    thread::Builder::new()
        .name("ruca-turn-guard".into())
        .spawn(move || {
            while parent_id() == worker {
                tree.follow();
                thread::sleep(Duration::from_millis(50));
            }
            hung_up.store(true, Ordering::Release);
            drop(tree);
            std::process::exit(1)
        })?;
    Ok(over)
}

/// Leaves the end of the turn to the worker, or to `guard` when that is gone.
pub(crate) fn wait_for_end() -> ! {
    thread::sleep(ASKING + FORCING + Duration::from_secs(1));
    std::process::exit(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    thread_local! {
        /// As a process is for a moment while it turns into another program.
        pub static UNREADABLE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    struct Running(Child);
    impl Running {
        fn new(command: &mut Command) -> Self {
            let running = Self(command.spawn().unwrap());
            let end = Instant::now() + Duration::from_secs(60);
            // Linux lets a spawn return a moment before the new program's arguments take the
            // place of this one's, which can also happen in the middle of reading them.
            let own = start_of_argv(std::process::id()).unwrap();
            let read = || {
                start_of_argv(running.0.id())
                    .ok()
                    .filter(|argv| *argv != own)
            };
            while read().is_none_or(|argv| read() != Some(argv)) {
                assert!(Instant::now() < end, "it has no arguments yet");
                thread::yield_now();
            }
            running
        }

        /// Whether it ends within a minute. A Mac no longer tells of a process that ends a moment
        /// before its parent can collect it.
        fn ends(&mut self) -> bool {
            let end = Instant::now() + Duration::from_secs(60);
            while self.0.try_wait().unwrap().is_none() {
                if Instant::now() > end {
                    return false;
                }
                thread::sleep(Duration::from_millis(5));
            }
            true
        }
    }
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_process_with_the_number_of_an_earlier_one_is_left_alone() {
        let root = Running::new(Command::new("sleep").arg("300"));
        let mut other = Running::new(Command::new("sleep").arg("300"));
        let mut same = Running::new(Command::new("sleep").arg("300"));
        let mut tree = TurnTree::below(root.0.id()).unwrap();
        let born = birth(other.0.id()).unwrap();
        tree.known.insert(other.0.id(), born - 1);
        tree.known.insert(same.0.id(), birth(same.0.id()).unwrap());
        // Its root's number went to another process too, whose children are not the turn's.
        tree.root = (std::process::id(), 1);
        drop(tree);
        assert!(other.0.try_wait().unwrap().is_none());
        assert!(same.ends());
    }

    #[test]
    fn a_process_that_cannot_be_told_yet_stays_known_and_is_left_alone() {
        use std::os::unix::process::CommandExt;
        let root = Running::new(Command::new("sleep").arg("300"));
        let mut other = Running::new(Command::new("sleep").arg("300").process_group(0));
        let mut tree = TurnTree::below(root.0.id()).unwrap();
        let pid = other.0.id();
        tree.known.insert(pid, birth(pid).unwrap());
        UNREADABLE.set(Some(pid));
        tree.look();
        assert!(tree.known.contains_key(&pid) && tree.unclear.contains(&pid));
        drop(tree);
        assert!(other.0.try_wait().unwrap().is_none());

        let mut tree = TurnTree::below(root.0.id()).unwrap();
        tree.known.insert(pid, birth(pid).unwrap());
        tree.look();
        UNREADABLE.set(None);
        drop(tree);
        assert!(other.ends());
    }

    #[test]
    fn another_session_and_the_app_stand_alone() {
        use std::os::unix::process::CommandExt;
        let temp = tempfile::tempdir().unwrap();
        for (program, first, alone) in [
            ("/bin/ruca-session", crate::WORKER, true),
            ("/bin/codex", "app-server", true),
            ("/bin/codex", "exec", false),
            ("claude", "daemon", true),
            ("claude", "app-server", false),
        ] {
            // A shell under that name, which reads its first argument as a script and waits.
            std::fs::write(temp.path().join(first), "read line").unwrap();
            let mut command = Command::new("/bin/sh");
            command.arg0(program).arg(first).current_dir(temp.path());
            let running = Running::new(command.stdin(std::process::Stdio::piped()));
            let found = stands_alone(running.0.id()).unwrap();
            assert_eq!(found, alone, "{program} {first}");
        }
        let ran = |name| Running::new(Command::new("tail").arg0(name).args(["-f", "/dev/null"]));
        assert!(stands_alone(ran("/opt/ruca/ruca-desktop").0.id()).unwrap());
        let other = ran("tail");
        assert!(!stands_alone(other.0.id()).unwrap());
        assert_eq!(
            start_of_argv(other.0.id()).unwrap(),
            [b"tail".to_vec(), b"-f".to_vec()]
        );
    }
}
