//! The operator selects one executable and argv at host startup; only its workspace and a retry ID cross the wire.
use super::{DENIED, Fault, INVALID, Sessions, Share, Shares, State, Store, Uuid};
use anyhow::{Context, Result, ensure};
use orca_sessions::LaunchApproval;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct Grant {
    workspace: Share,
    argv: Vec<OsString>,
    approval: LaunchApproval,
    // Keep the approved inode alive across requests and prevent Windows replacement.
    _program: fs::File,
}

impl Grant {
    pub fn open(
        store: &Store,
        worktree: Option<PathBuf>,
        program: Option<PathBuf>,
        args: Vec<OsString>,
        writes: [&Shares; 4],
        credentials: [Option<&Path>; 4],
    ) -> Result<Option<Self>> {
        let Some(worktree) = worktree else {
            return Ok(None);
        };
        let program = program.context("Choose --terminal-program for the approved PTY")?;
        ensure!(
            program.is_absolute(),
            "--terminal-program must be an absolute executable path"
        );
        let program = fs::canonicalize(program)?;
        let workspace = Shares::open(store, &[worktree])?
            .0
            .pop()
            .context("Missing registered terminal worktree")?;
        crate::files::validate_edits(std::slice::from_ref(&workspace), store, credentials)?;
        for shared in std::iter::once(&workspace).chain(writes.into_iter().flat_map(|g| &g.0)) {
            for parent in program.ancestors().skip(1) {
                ensure!(
                    !same_file::is_same_file(parent, &shared.path)?,
                    "Install the approved executable outside worktrees with terminal-start or file-write grants"
                );
            }
        }
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            options.share_mode(FILE_SHARE_READ);
            ensure!(
                program
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("exe")),
                "Approve a Windows .exe file"
            );
        }
        let file = options.open(&program)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file(), "Approved executable must be a regular file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                meta.permissions().mode() & 0o111 != 0,
                "Approved program is not executable"
            );
        }
        let approval = LaunchApproval::capture(
            &workspace.project,
            &workspace.path,
            workspace.directory(),
            &file,
        )?;
        let mut argv = vec![program.into_os_string()];
        argv.extend(args);
        Ok(Some(Self {
            workspace,
            argv,
            approval,
            _program: file,
        }))
    }

    pub fn create(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        if fields
            .keys()
            .any(|s| !matches!(s.as_str(), "worktree" | "clientMutationId"))
        {
            return Err(INVALID);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        if !self.workspace.matches(selector) {
            return Err(DENIED);
        }
        self.workspace.active(store)?;
        let id = params["clientMutationId"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
            .filter(|id| !id.is_nil())
            .ok_or(INVALID)?;
        let worker = std::env::current_exe().map_err(|_| UNAVAILABLE)?;
        let session = Sessions::at(store.profile_dir())
            .map_err(|_| UNAVAILABLE)?
            .start_approved(
                id,
                &self.workspace.session_cwd,
                &self.argv,
                &worker,
                &self.approval,
            )
            .map_err(|err| match err.kind() {
                io::ErrorKind::AlreadyExists => (
                    "terminal_request_conflict",
                    "The request UUID belongs to a different launch",
                ),
                io::ErrorKind::WouldBlock => (
                    "terminal_capacity",
                    "Configured terminal capacity was reached",
                ),
                io::ErrorKind::PermissionDenied => DENIED,
                _ => UNAVAILABLE,
            })?;
        let state = session.info().map_err(|_| UNAVAILABLE)?.state;
        if matches!(state, State::Failed | State::Lost) {
            return Err(UNAVAILABLE);
        }
        Ok(json!({"terminal":id, "ptyId":id, "state":state}))
    }
}

const UNAVAILABLE: Fault = (
    "terminal_start_failed",
    "Could not confirm the approved terminal launch. Retry with the same request UUID",
);
