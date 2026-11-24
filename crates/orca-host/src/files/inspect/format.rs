//! A runtime may supply unsaved text and a path hint. Only the profile owner selects executable code.
use super::{
    DENIED, Fault, INVALID, Scope, UNREADABLE, nested, parts, single_file, validate_edits,
};
use crate::shares::{Share, Shares};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;

use orca_workspace::{
    Project, Store,
    formatter::{Formatter, Include},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use tokio::sync::Semaphore;
mod process;
#[cfg(windows)]
pub(crate) use process::run_worker;

// Allow an encrypted, base64-encoded frame containing up to the normal 4 MiB text payload.
pub(crate) const FRAME: usize = 6 * 1024 * 1024;
const INPUT_UNITS: usize = 2 * 1024 * 1024;

struct Program {
    config: Formatter,
    include: Include,
    executable: Executable,
}
enum Executable {
    Snapshot {
        path: PathBuf,
        _private: TempDir,
    },
    #[cfg(target_os = "macos")]
    System {
        path: PathBuf,
        identity: Handle,
    },
}
#[cfg(target_os = "macos")]
fn readonly_system_program(path: &Path, file: &fs::File) -> io::Result<bool> {
    use rustix::fs::{StatVfsMountFlags, fstatvfs};
    if !matches!(
        path.parent().and_then(Path::to_str),
        Some("/usr/bin" | "/bin")
    ) {
        return Ok(false);
    }
    if !fstatvfs(file)?.f_flag.contains(StatVfsMountFlags::RDONLY) {
        return Ok(false);
    }
    for parent in path.ancestors().skip(1) {
        if !fstatvfs(&fs::File::open(parent)?)?
            .f_flag
            .contains(StatVfsMountFlags::RDONLY)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
impl Executable {
    fn path(&self) -> Result<&Path, Fault> {
        match self {
            Self::Snapshot { path, .. } => Ok(path),
            #[cfg(target_os = "macos")]
            Self::System { path, identity } => {
                let current = Handle::from_path(path).map_err(|_| DENIED)?;
                if &current != identity
                    || !readonly_system_program(path, current.as_file()).map_err(|_| DENIED)?
                {
                    return Err(DENIED);
                }
                Ok(path)
            }
        }
    }
}
impl Program {
    fn open(config: Formatter, profile: &Path, worktrees: &[&Share]) -> Result<Self> {
        let include = Include::compile(&config.include)?;
        let original = fs::canonicalize(&config.program)?;
        for share in worktrees {
            for parent in original.ancestors().skip(1) {
                ensure!(
                    !same_file::is_same_file(parent, &share.path)?,
                    "Choose a formatter installed outside shared worktrees"
                );
            }
        }
        // Execute the bytes selected by the owner even if the installation path is replaced.
        let source = fs::File::open(&original)?;
        ensure!(
            source.metadata()?.is_file(),
            "Choose a regular formatter executable"
        );
        // Some macOS platform-signed programs can only execute in their sealed system location.
        #[cfg(target_os = "macos")]
        if readonly_system_program(&original, &source)? {
            ensure!(
                Formatter::hash(&source)? == config.sha256,
                "Formatter changed since selection. Select its installed version again"
            );
            let executable = Executable::System {
                path: original,
                identity: Handle::from_file(source)?,
            };
            return Ok(Self {
                config,
                include,
                executable,
            });
        }
        let private = tempfile::Builder::new()
            .prefix("formatter-program-")
            .tempdir_in(profile)?;
        let executable = private.path().join(
            original
                .file_name()
                .context("Invalid formatter executable")?,
        );
        let mut snapshot = fs::File::create_new(&executable)?;
        ensure!(
            io::copy(&mut source.take(256 * 1024 * 1024 + 1), &mut snapshot)? <= 256 * 1024 * 1024,
            "Formatter executable exceeds its limit"
        );
        drop(snapshot);
        ensure!(
            Formatter::hash(&fs::File::open(&executable)?)? == config.sha256,
            "Formatter changed since selection. Select its installed version again"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o500))?;
        }
        Ok(Self {
            config,
            include,
            executable: Executable::Snapshot {
                path: executable,
                _private: private,
            },
        })
    }
}

struct Grant {
    share: Share,
    project: Project,
    registration: String,
    program: Option<Program>,
}
pub(crate) struct Grants {
    list: Vec<Grant>,
    protected: Vec<Handle>,
    slots: Semaphore,
}

fn leaf_identity(parent: &Dir, leaf: &str) -> Result<Option<Handle>, Fault> {
    match parent.symlink_metadata(leaf) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_file() => {
            let file = single_file(parent, leaf)?;
            super::super::read_baseline::pin(parent, leaf, &file).map(Some)
        }
        _ => Err(UNREADABLE),
    }
}

impl Grants {
    pub fn enabled(&self) -> bool {
        !self.list.is_empty()
    }
    pub fn open(
        store: &Store,
        paths: &[PathBuf],
        writes: [&Shares; 4],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let shares = Shares::open(store, paths)?;
        let protected = validate_edits(&shares.0, store, credentials)?;
        let roots: Vec<_> = shares
            .0
            .iter()
            .chain(writes.into_iter().flat_map(|s| &s.0))
            .collect();
        let programs = shares
            .0
            .iter()
            .map(|s| {
                store
                    .formatter(&s.project)?
                    .filter(|config| !config.include.is_empty())
                    .map(|config| Program::open(config, store.profile_dir(), &roots))
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let mut list = Vec::new();
        for (share, program) in shares.0.into_iter().zip(programs) {
            let project = store.get(&share.project)?;
            let registration = store.grant_repo_settings(&project)?;
            list.push(Grant {
                share,
                project,
                registration,
                program,
            });
        }
        Ok(Self {
            list,
            protected,
            slots: Semaphore::new(2),
        })
    }
    pub async fn request(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let field = params.as_object().ok_or(INVALID)?;
        if field.keys().any(|k| {
            !matches!(
                k.as_str(),
                "worktree" | "relativePath" | "content" | "expectedExecutionHostId"
            )
        }) || field
            .get("expectedExecutionHostId")
            .is_some_and(|v| v != "local")
        {
            return Err(INVALID);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let path = params["relativePath"].as_str().ok_or(INVALID)?;
        let input = params["content"].as_str().ok_or(INVALID)?;
        if input.encode_utf16().count() > INPUT_UNITS {
            return Err(INVALID);
        }
        let grant = self
            .list
            .iter()
            .find(|g| g.share.matches(selector))
            .ok_or(DENIED)?;
        let scope = || {
            if !store
                .repo_settings_grant_active(&grant.project, &grant.registration)
                .map_err(|_| DENIED)?
            {
                return Err(DENIED);
            }
            Ok(Scope {
                share: &grant.share,
                nested: nested(&grant.share, store)?,
                protected: &self.protected,
            })
        };
        let names = parts(path)?;
        let (leaf, parents) = names.split_last().ok_or(INVALID)?;
        let initial = scope()?;
        let selected = || store.formatter(&grant.share.project).map_err(|_| DENIED);
        let Some(config) = selected()?.filter(|cfg| !cfg.include.is_empty()) else {
            return Ok(json!({"kind":"skipped"}));
        };
        let program = grant
            .program
            .as_ref()
            .filter(|p| p.config == config)
            .ok_or(DENIED)?;
        let path = names.join("/");
        if !program.include.matches(&names) {
            return Ok(json!({"kind":"skipped"}));
        }
        let directory = initial.directory(parents)?.ok_or(UNREADABLE)?;
        let identity = leaf_identity(&directory, leaf)?;
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("formatter_busy", "Both formatter slots are in use"))?;
        let private = tempfile::Builder::new()
            .prefix("formatter-input-")
            .tempdir_in(store.profile_dir())
            .map_err(|_| UNREADABLE)?;
        let input_dir = private.path().join("input");
        let home = private.path().join("home");
        let scratch = input_dir.join(&path);
        fs::create_dir_all(scratch.parent().ok_or(INVALID)?).map_err(|_| UNREADABLE)?;
        fs::create_dir(&home).map_err(|_| UNREADABLE)?;
        let verify = || {
            scope()?.validate_dir(parents, &directory)?;
            if selected()?.as_ref() != Some(&program.config)
                || leaf_identity(&directory, leaf)? != identity
            {
                return Err(DENIED);
            }
            Ok(())
        };
        verify()?;
        let relative = if path.starts_with(['-', '@']) {
            format!("./{path}")
        } else {
            path
        };
        let absolute = scratch.to_str().ok_or(INVALID)?;
        let args: Vec<_> = config
            .args
            .iter()
            .map(|arg| arguments(arg, absolute, &relative))
            .collect();
        let text =
            process::run(program.executable.path()?, &input_dir, &home, &args, input).await?;
        program.executable.path()?;
        verify()?;
        Ok(json!({"kind":"formatted","text":text}))
    }
}

// Replace only tokens present in the approved template, never text introduced by the filename.
fn arguments(template: &str, absolute: &str, relative: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(index) = rest.find("${") {
        out.push_str(&rest[..index]);
        rest = &rest[index + 2..];
        if let Some(s) = rest.strip_prefix("file}") {
            out.push_str(absolute);
            rest = s;
        } else if let Some(s) = rest.strip_prefix("relativeFile}") {
            out.push_str(relative);
            rest = s;
        } else {
            out.push_str("${");
        }
    }
    out.push_str(rest);
    out
}
