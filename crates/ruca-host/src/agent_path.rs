//! Refresh the launcher's search path using an owner-selected login shell.
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::RwLock,
    time::Duration,
};
use tokio::io::AsyncReadExt;

struct Shell {
    program: PathBuf,
    mode: Mode,
    identity: Handle,
}
enum Mode {
    Posix,
    Fish,
    Powershell,
}

struct State {
    path: OsString,
    generation: u64,
    last: Value,
}
pub(super) struct Inventory {
    seed: OsString,
    shell: Option<Shell>,
    state: RwLock<State>,
    probe: tokio::sync::Mutex<()>,
}

fn agents(path: &OsStr) -> Vec<&'static str> {
    ruca_terminal::agents::installed_on(path)
        .into_iter()
        .map(|a| a.id)
        .collect()
}

fn path_key(p: &Path) -> OsString {
    #[cfg(windows)]
    {
        p.as_os_str().to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        p.as_os_str().to_owned()
    }
}

impl Inventory {
    pub(super) fn current_path(&self) -> OsString {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .path
            .clone()
    }

    pub fn open(file: Option<&Path>) -> anyhow::Result<Self> {
        let shell = file
            .map(|file| -> anyhow::Result<_> {
                anyhow::ensure!(
                    file.is_absolute(),
                    "Select the absolute path of a login shell"
                );
                let name = file
                    .file_name()
                    .and_then(OsStr::to_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let mode = match name.strip_suffix(".exe").unwrap_or(&name) {
                    "bash" | "sh" | "dash" | "ksh" | "zsh" => Mode::Posix,
                    "fish" => Mode::Fish,
                    "pwsh" | "powershell" => Mode::Powershell,
                    _ => anyhow::bail!("Choose a supported login shell"),
                };
                let program = ruca_workspace::canonical_path(file)?;
                anyhow::ensure!(program.is_file(), "Login shell must be an executable file");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    anyhow::ensure!(
                        program.metadata()?.permissions().mode() & 0o111 != 0,
                        "Login shell must be executable"
                    );
                }
                let identity = Handle::from_path(&program)?;
                Ok(Shell {
                    program,
                    identity,
                    mode,
                })
            })
            .transpose()?;
        let seed = env::var_os("PATH").unwrap_or_default();
        Ok(Self {
            state: RwLock::new(State {
                path: seed.clone(),
                generation: 0,
                last: Value::Null,
            }),
            seed,
            shell,
            probe: Default::default(),
        })
    }
    pub fn ids(&self) -> Vec<&'static str> {
        let path = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .path
            .clone();
        agents(&path)
    }
    pub async fn refresh(&self, cwd: &Path) -> Value {
        let generation = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        let _single = self.probe.lock().await;
        let previous = {
            let state = self.state.read().unwrap_or_else(|e| e.into_inner());
            if state.generation != generation {
                return state.last.clone();
            }
            state.path.clone()
        };
        let capture = match &self.shell {
            Some(shell) => shell.capture(cwd, &self.seed).await,
            None => Err("no_shell"),
        };
        let (path, added, failure) = match capture {
            Ok(segments) => {
                let prior: std::collections::HashSet<_> =
                    env::split_paths(&previous).map(|p| path_key(&p)).collect();
                let mut seen = std::collections::HashSet::new();
                let mut merged = Vec::new();
                let mut added = Vec::new();
                for p in segments {
                    let key = path_key(&p);
                    if seen.insert(key.clone()) {
                        if !prior.contains(&key) {
                            added.push(p.clone())
                        }
                        merged.push(p)
                    }
                }
                merged.extend(
                    env::split_paths(&self.seed)
                        .filter(|p| p.is_absolute() && seen.insert(path_key(p))),
                );
                match env::join_paths(merged) {
                    Ok(path) => (path, added, "none"),
                    Err(_) => (self.seed.clone(), Vec::new(), "empty_path"),
                }
            }
            Err(why) => (self.seed.clone(), Vec::new(), why),
        };
        let ok = failure == "none";
        let result = json!({"agents":agents(&path),"addedPathSegments":added,"shellHydrationOk":ok,
            "pathSource":if ok{"shell_hydrate"}else{"sync_seed_only"},"pathFailureReason":failure});
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        *state = State {
            path,
            generation: generation.wrapping_add(1),
            last: result.clone(),
        };
        result
    }
}

impl Shell {
    async fn capture(&self, cwd: &Path, seed: &OsStr) -> Result<Vec<PathBuf>, &'static str> {
        if !Handle::from_path(&self.program).is_ok_and(|h| h == self.identity) {
            return Err("spawn_error");
        }
        let mut command = crate::child_tree::command(&self.program).map_err(|_| "spawn_error")?;
        match self.mode {
            Mode::Posix=>command.args(["-lic",r#"printf '\000RUCA_PATH\000%s\000' "$PATH""#]),
            Mode::Fish=>command.args(["-l","-i","-c",r#"printf '\000RUCA_PATH\000%s\000' (string join ':' -- $PATH)"#]),
            Mode::Powershell=>command.args(["-NoLogo","-NonInteractive","-Command",r#"[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);[Console]::Write(([string][char]0)+'RUCA_PATH'+[char]0+$env:Path+[char]0)"#]),
        };
        // A newly paired host can have an empty profile before its first catalog write.
        let cwd = if cwd.is_dir() {
            cwd
        } else {
            self.program.parent().ok_or("spawn_error")?
        };
        let mut child = command
            .current_dir(cwd)
            .env("PATH", seed)
            .env("RUCA_SHELL_PATH_PROBE", "1")
            .env("ORCA_SHELL_PATH_PROBE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "spawn_error")?;
        let pipe = child.stdout.take().ok_or("spawn_error")?;
        let mut bytes = Vec::new();
        const CAP: u64 = 128 * 1024;
        let read = async {
            pipe.take(CAP + 1).read_to_end(&mut bytes).await?;
            if bytes.len() as u64 > CAP {
                return Err(io::Error::other("Shell output limit exceeded"));
            }
            Ok(())
        };
        #[cfg(unix)]
        let group = crate::child_tree::Group::of(&child).map_err(|_| "spawn_error")?;
        #[cfg(unix)]
        let exit = group.exit();
        #[cfg(windows)]
        let exit = async { child.wait().await.map(|s| s.success()) };
        let out = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(read, exit)
        })
        .await;
        #[cfg(unix)]
        group.stop();
        #[cfg(windows)]
        let _ = child.start_kill();
        let _ = child.wait().await;
        if !out.map_err(|_| "timeout")?.map_err(|_| "spawn_error")?.1 {
            return Err("spawn_error");
        }
        const MARK: &[u8] = b"\0RUCA_PATH\0";
        let offset = bytes
            .windows(MARK.len())
            .position(|w| w == MARK)
            .ok_or("empty_path")?
            + MARK.len();
        let data = &bytes[offset..];
        let end = data.iter().position(|b| *b == 0).ok_or("empty_path")?;
        let path = std::str::from_utf8(&data[..end]).map_err(|_| "empty_path")?;
        let segments: Vec<_> = env::split_paths(OsStr::new(path))
            .filter(|p| p.is_absolute())
            .collect();
        if segments.is_empty() {
            Err("empty_path")
        } else {
            Ok(segments)
        }
    }
}

pub(super) async fn query(
    host: &std::sync::Arc<crate::Host>,
    mut params: Value,
) -> Result<Value, crate::shares::Fault> {
    use crate::shares::{DENIED, INVALID};
    let fields = params.as_object_mut().ok_or(INVALID)?;
    if fields
        .remove("userInitiated")
        .is_some_and(|v| !v.is_boolean())
    {
        return Err(INVALID);
    }
    let report = fields
        .remove("includePathReport")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(!fields.is_empty());
    let scope = || {
        let host = host.clone();
        let params = params.clone();
        tokio::task::spawn_blocking(move || {
            host.diagnostics
                .agent_scope(&host.store, &params)
                .map(|s| s.map(|s| s.id.clone()))
        })
    };
    let before = scope().await.map_err(|_| DENIED)??;
    let result = host.agent_path.refresh(host.store.profile_dir()).await;
    if before != scope().await.map_err(|_| DENIED)?? {
        return Err(DENIED);
    }
    if report {
        Ok(result)
    } else {
        Ok(result["agents"].clone())
    }
}
