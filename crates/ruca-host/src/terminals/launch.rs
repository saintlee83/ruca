//! The operator selects one executable and argv at host startup; only its workspace and a retry ID cross the wire.
use super::{DENIED, Fault, INVALID, Sessions, Share, Shares, State, Store, Uuid};
use anyhow::{Context, Result, ensure};
use ruca_sessions::{LaunchApproval, legacy_restore::Restore};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct Grant {
    workspace: Share,
    registration: Option<String>,
    argv: Vec<OsString>,
    approval: LaunchApproval,
    pub(crate) restore: Option<Restore>,
    // Keep the approved inode alive across requests and prevent Windows replacement.
    _program: fs::File,
}

impl Grant {
    pub fn open(
        store: &Store,
        worktree: Option<PathBuf>,
        program: Option<PathBuf>,
        args: Vec<OsString>,
        restore_source: Option<Uuid>,
        writes: [&Shares; 4],
        credentials: &[Option<&Path>],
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
        let restore = restore_source
            .map(|source| -> Result<Restore> {
                Ok(Restore::capture(
                    &Sessions::at(store.profile_dir())?,
                    source,
                    &workspace.session_cwd,
                    &workspace.id,
                    &argv,
                    &approval,
                )?)
            })
            .transpose()?;
        let registration = if restore.is_none()
            && argv
                .first()
                .and_then(|p| ruca_terminal::agents::agent_id(p))
                .is_some()
        {
            Some(store.grant_repo_settings(&store.get(&workspace.project)?)?)
        } else {
            None
        };
        Ok(Some(Self {
            registration,
            restore,
            workspace,
            argv,
            approval,
            _program: file,
        }))
    }

    pub fn agent(&self) -> Option<&'static str> {
        self.registration.as_ref()?;
        ruca_terminal::agents::agent_id(self.argv.first()?)
    }
    pub fn launch_agent(
        &self,
        store: &Store,
        agent: &str,
        worktree: &str,
        operation: Uuid,
        replay_only: bool,
    ) -> Result<Value, Fault> {
        if self.agent() != Some(agent) || !crate::agents::matches(&self.workspace, worktree) {
            return Err(DENIED);
        }
        let registration = self.registration.as_deref().ok_or(DENIED)?;
        let project = store.get(&self.workspace.project).map_err(|_| DENIED)?;
        let _active = store
            .hold_repo_settings_grant(&project, registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        self.workspace.active(store)?;
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        sessions
            .bind_agent_operation(
                operation,
                registration,
                ruca_sessions::agent_launch::Target::Terminal {
                    cwd: &self.workspace.session_cwd,
                    argv: &self.argv,
                    approval: &self.approval,
                },
                replay_only,
            )
            .map_err(crate::agents::operation_error)?;
        let descriptor = if replay_only {
            let found = sessions
                .replay_approved_terminal(
                    operation,
                    &self.workspace.session_cwd,
                    &self.argv,
                    &self.approval,
                )
                .map_err(|_| crate::agents::MISSING)?;
            json!({"terminal":found.id(),"state":found.info().map_err(|_|UNAVAILABLE)?.state})
        } else {
            self.create(
                store,
                "",
                &json!({"worktree":self.workspace.id,"clientMutationId":operation}),
            )?
        };
        Ok(
            json!({"orcaSessionId":operation,"kind":"terminal","agent":agent,"state":descriptor["state"],"operationId":operation}),
        )
    }

    pub fn records(&self, store: &Store, runtime: &str) -> Result<Value, Fault> {
        self.workspace.active(store)?;
        let restore = self.restore.as_ref().ok_or(DENIED)?;
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        let records = restore
            .records(&sessions, runtime.parse().map_err(|_| UNAVAILABLE)?)
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
                _ => UNAVAILABLE,
            })?;
        Ok(json!(records))
    }

    pub fn retry(&self, store: &Store, runtime: &str) -> Result<Value, Fault> {
        self.workspace.active(store)?;
        let restore = self.restore.as_ref().ok_or(DENIED)?;
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        let worker = ruca_workspace::program::path().map_err(|_| UNAVAILABLE)?;
        let child=restore.start(&sessions,runtime.parse().map_err(|_|UNAVAILABLE)?,&self.workspace.session_cwd,&self.argv,&worker,&self.approval).map_err(|e|match e.kind(){
            io::ErrorKind::WouldBlock => ("terminal_restore_retryable","The restore was refused. Inspect automatic-work status and retry this source after capacity or pressure allows it"),
            io::ErrorKind::Interrupted => ("automatic_work_paused","Automatic work is paused"),
            io::ErrorKind::PermissionDenied => DENIED,
            _=>UNAVAILABLE
        })?;
        let state = child.info().map_err(|_| UNAVAILABLE)?.state;
        Ok(
            json!({"terminal":child.id(),"ptyId":child.id(),"state":state,"rucaRestoreSource":restore.source}),
        )
    }

    pub fn create(&self, store: &Store, runtime: &str, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        if let Some(restore) = &self.restore {
            if fields.len() != 2 || fields.get("rucaRestoreSource").is_none() {
                return Err(DENIED);
            }
            let workspace = fields
                .get("worktree")
                .and_then(Value::as_str)
                .ok_or(INVALID)?;
            let source = fields["rucaRestoreSource"]
                .as_str()
                .and_then(|v| v.parse::<Uuid>().ok())
                .ok_or(INVALID)?;
            if source != restore.source || !self.workspace.matches(workspace) {
                return Err(DENIED);
            }
            return self.retry(store, runtime);
        }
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
        let worker = ruca_workspace::program::path().map_err(|_| UNAVAILABLE)?;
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
