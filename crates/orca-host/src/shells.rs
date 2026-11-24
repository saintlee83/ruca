//! Local Windows shell diagnostics. Authenticated readers receive only a boolean.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shell {
    Pwsh,
    GitBash,
}

impl Shell {
    pub fn available(self) -> bool {
        #[cfg(windows)]
        return windows::available(self);
        #[cfg(not(windows))]
        false
    }
}

#[cfg(windows)]
mod windows {
    use super::Shell;
    use std::{
        collections::HashSet,
        env,
        ffi::OsStr,
        os::windows::{ffi::OsStrExt, process::CommandExt},
        path::{Component, Path, PathBuf, Prefix},
        process::{Command, Stdio},
        sync::{Condvar, LazyLock, Mutex},
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Storage::FileSystem::GetBinaryTypeW,
        System::{
            Threading::CREATE_NO_WINDOW,
            WindowsProgramming::{SCS_32BIT_BINARY, SCS_64BIT_BINARY},
        },
    };

    const BUDGET: Duration = Duration::from_secs(5);
    const NEGATIVE_TTL: Duration = Duration::from_secs(30);
    #[derive(Default)]
    struct State {
        running: bool,
        generation: u64,
        value: bool,
        cached_at: Option<Instant>,
    }
    type Slot = LazyLock<(Mutex<State>, Condvar)>;
    static PWSH: Slot = LazyLock::new(Default::default);
    static BASH: Slot = LazyLock::new(Default::default);

    pub(super) fn available(shell: Shell) -> bool {
        let (mutex, ready) = match shell {
            Shell::Pwsh => &*PWSH,
            Shell::GitBash => &*BASH,
        };
        let mut state = mutex.lock().unwrap();
        if shell == Shell::Pwsh
            && state
                .cached_at
                .is_some_and(|at| state.value || at.elapsed() < NEGATIVE_TTL)
        {
            return state.value;
        }
        let generation = state.generation;
        if !state.running {
            state.running = true;
            let deadline = Instant::now() + BUDGET;
            // Filesystem and loader calls can stall on redirected directories. Keep at most one
            // worker per shell. Concurrent requests wait for the same result within their budget.
            if thread::Builder::new()
                .spawn(move || {
                    let result = probe(shell, deadline);
                    let mut state = mutex.lock().unwrap();
                    state.value = result.unwrap_or(false);
                    state.cached_at = result.map(|_| Instant::now());
                    state.running = false;
                    state.generation = state.generation.wrapping_add(1);
                    ready.notify_all();
                })
                .is_err()
            {
                state.running = false;
                return false;
            }
        }
        let (state, _) = ready
            .wait_timeout_while(state, BUDGET, |s| s.generation == generation)
            .unwrap();
        state.generation != generation && state.value
    }

    fn local_absolute(path: &Path) -> bool {
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && path.is_absolute()
            && !path.components().any(|p| p == Component::ParentDir)
    }

    fn pe(path: &Path) -> bool {
        if !local_absolute(path) {
            return false;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut kind = u32::MAX;
        // The Windows loader rejects DLLs and identifies PE32/PE32+ executables.
        unsafe {
            GetBinaryTypeW(wide.as_ptr(), &mut kind) != 0
                && matches!(kind, SCS_32BIT_BINARY | SCS_64BIT_BINARY)
        }
    }

    fn named(path: &Path, name: &str) -> bool {
        path.file_name()
            .is_some_and(|leaf| leaf.eq_ignore_ascii_case(OsStr::new(name)))
    }

    fn git_root(path: &Path) -> bool {
        named(path, "Git") || named(path, "PortableGit")
    }
    fn bash_in(root: &Path, candidates: &mut Vec<PathBuf>) {
        candidates.push(root.join("bin").join("bash.exe"));
        candidates.push(root.join("usr").join("bin").join("bash.exe"));
    }

    fn candidates(shell: Shell) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if shell == Shell::GitBash {
            for root in [
                "ProgramFiles",
                "ProgramW6432",
                "ProgramFiles(x86)",
                "LOCALAPPDATA",
            ]
            .into_iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .filter(|p| local_absolute(p))
            {
                bash_in(&root.join("Git"), &mut paths);
                bash_in(&root.join("Programs").join("Git"), &mut paths);
            }
        }
        if let Some(search_path) = env::var_os("PATH") {
            for dir in env::split_paths(&search_path)
                .map(|dir| dir.to_str().map(|s| PathBuf::from(s.trim())).unwrap_or(dir))
                .filter(|dir| local_absolute(dir))
            {
                if shell == Shell::Pwsh {
                    paths.push(dir.join("pwsh.exe"));
                } else if git_root(&dir) {
                    bash_in(&dir, &mut paths);
                } else if let Some(parent) = dir.parent() {
                    if named(&dir, "cmd") && git_root(parent) {
                        bash_in(parent, &mut paths);
                    } else if named(&dir, "bin")
                        && (git_root(parent)
                            || named(parent, "usr") && parent.parent().is_some_and(git_root))
                    {
                        paths.push(dir.join("bash.exe"));
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        paths.retain(|path| seen.insert(path.as_os_str().to_ascii_lowercase()));
        paths
    }

    fn probe(shell: Shell, deadline: Instant) -> Option<bool> {
        for path in candidates(shell) {
            if Instant::now() >= deadline {
                return None;
            }
            if !pe(&path) {
                continue;
            }
            if shell == Shell::GitBash {
                return Some(true);
            }
            if Instant::now() >= deadline {
                return None;
            }
            let Ok(mut child) = Command::new(&path)
                .arg("-Version")
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                return Some(false);
            };
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => return Some(status.success()),
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(25))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                }
            }
        }
        Some(false)
    }
}
