//! A paired team is bound to an owner-selected tmux pane and one already-attached control client.
mod args;
mod control;
mod dispatch;

use crate::shares::{DENIED, Fault, INVALID, Share, Shares};
use anyhow::{Context, Result, ensure};
use control::Control;
use ruca_workspace::{Project, Store};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Leader,
    Placeholder,
    Worker,
}
#[derive(Clone)]
struct Pane {
    real: String,
    pid: u32,
    role: Role,
}
struct Live {
    real: String,
    active: bool,
    width: u16,
    height: u16,
}
struct State {
    control: Control,
    panes: BTreeMap<u32, Pane>,
    next: u32,
    last: Option<u32>,
    window: String,
}
pub(super) struct Team {
    share: Share,
    project: Project,
    registration: String,
    leader: String,
    id: String,
    token: String,
    worker: Option<(PathBuf, Handle)>,
    write: bool,
    private: tempfile::TempDir,
    state: Mutex<State>,
}
fn pane_id(id: &str) -> bool {
    id.strip_prefix('%')
        .is_some_and(|n| !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()))
}
fn approved(path: &Path) -> Result<(PathBuf, Handle)> {
    ensure!(path.is_absolute(), "Choose an absolute executable");
    let path = fs::canonicalize(path)?;
    ruca_sessions::approved_installation(&path)?;
    let handle = Handle::from_path(&path)?;
    Ok((path, handle))
}
fn at_checkout(pid: u32, share: &Share) -> bool {
    let pid = Pid::from_u32(pid);
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cwd(UpdateKind::Always),
    );
    system
        .process(pid)
        .and_then(|p| p.cwd())
        .is_some_and(|p| same_file::is_same_file(p, &share.path).unwrap_or(false))
}
impl Team {
    pub(super) async fn open(args: &crate::Args, store: &Store) -> Result<Option<Self>> {
        let Some(path) = &args.share_agent_team else {
            return Ok(None);
        };
        let mut shares = Shares::open(store, std::slice::from_ref(path))?;
        let share = shares.0.pop().unwrap();
        let leader = args
            .agent_team_leader
            .as_deref()
            .context("Select the dedicated tmux leader pane")?;
        ensure!(pane_id(leader), "Select a tmux pane ID such as %0");
        let socket = args
            .agent_team_socket
            .as_deref()
            .context("Select the dedicated tmux socket")?;
        ensure!(socket.is_absolute(), "Select an absolute tmux socket");
        let sm = socket.symlink_metadata()?;
        ensure!(
            sm.file_type().is_socket() && sm.uid() == rustix::process::geteuid().as_raw(),
            "Select the owner's existing Unix socket"
        );
        let parent = socket.parent().context("Invalid socket path")?;
        let socket =
            ruca_sessions::existing_owner_directory(parent)?.join(socket.file_name().unwrap());
        let (tmux, _pin) = approved(
            args.agent_team_tmux
                .as_deref()
                .context("Select the installed tmux executable")?,
        )?;
        ensure!(
            tmux.file_name().is_some_and(|n| n == "tmux"),
            "Select the tmux executable"
        );
        let worker = args
            .agent_team_worker
            .as_deref()
            .map(approved)
            .transpose()?;
        if let Some((worker, _)) = &worker {
            ensure!(
                args.agent_team_worker
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .is_some_and(|n| n == "claude")
                    && !worker.starts_with(&share.path),
                "Choose the owner's Claude installation outside the worktree"
            )
        }
        let mut excluded = vec![&share.path];
        excluded.extend(
            args.edit_files
                .iter()
                .chain(&args.create_files)
                .chain(&args.transfer_files)
                .chain(&args.upload_files)
                .chain(&args.resumable_upload_files)
                .chain(&args.replace_upload_files)
                .chain(&args.repository.switch_git_branches),
        );
        let runner = std::env::current_exe()?.canonicalize()?;
        for path in excluded {
            let root = Handle::from_path(path)?;
            for file in std::iter::once(&socket)
                .chain(std::iter::once(&tmux))
                .chain(std::iter::once(&runner))
                .chain(worker.as_ref().map(|w| &w.0))
            {
                ensure!(
                    !file
                        .ancestors()
                        .skip(1)
                        .any(|p| Handle::from_path(p).is_ok_and(|h| h == root)),
                    "Select a socket and programs outside writable worktrees"
                );
            }
        }
        let private = tempfile::Builder::new()
            .prefix("team-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(store.profile_dir())?;
        let mut control = Control::attach(&tmux, &socket, leader, private.path()).await?;
        let now = socket.symlink_metadata()?;
        ensure!(
            sm.dev() == now.dev() && sm.ino() == now.ino(),
            "The selected tmux socket changed"
        );
        let rows = control
            .call(&[
                "display-message",
                "-p",
                "-t",
                leader,
                "#{window_id}|#{pane_id}|#{pane_pid}|#{pane_dead}",
            ])
            .await?;
        let fields: Vec<_> = rows
            .first()
            .context("Selected pane unavailable")?
            .split('|')
            .collect();
        ensure!(
            rows.len() == 1
                && fields.len() == 4
                && fields[0]
                    .strip_prefix('@')
                    .is_some_and(|v| v.parse::<u32>().is_ok())
                && fields[1] == leader
                && fields[3] == "0",
            "Choose a live tmux pane"
        );
        let pid = fields[2].parse()?;
        ensure!(
            at_checkout(pid, &share),
            "The leader must run in the selected registered worktree"
        );
        let mut state = State {
            control,
            panes: BTreeMap::from([(
                1,
                Pane {
                    real: leader.into(),
                    pid,
                    role: Role::Leader,
                },
            )]),
            next: 2,
            last: None,
            window: fields[0].into(),
        };
        state.inventory().await?;
        let project = store.get(&share.project)?;
        let registration = store.grant_repo_settings(&project)?;
        Ok(Some(Self {
            share,
            project,
            registration,
            leader: leader.into(),
            id: format!("team-{}", uuid::Uuid::new_v4()),
            token: crate::random_token(),
            worker,
            write: args.allow_agent_team_panes,
            private,
            state: Mutex::new(state),
        }))
    }
    fn allowed(&self, store: &Store) -> Result<(), Fault> {
        self.share.active(store)?;
        if store
            .repo_settings_grant_active(&self.project, &self.registration)
            .map_err(|_| DENIED)?
        {
            Ok(())
        } else {
            Err(DENIED)
        }
    }
    pub(super) async fn request(
        &self,
        store: &Store,
        method: &str,
        p: &Value,
    ) -> Result<Value, Fault> {
        self.allowed(store)?;
        let object = p.as_object().ok_or(INVALID)?;
        if method == "agentTeams.prepareLaunch" {
            if object
                .keys()
                .any(|k| !matches!(k.as_str(), "paneKey" | "prepareAuth" | "env"))
                || p.get("prepareAuth").is_some_and(|v| !v.is_boolean())
                || p.get("env").is_some_and(|v| {
                    v.as_object()
                        .is_none_or(|m| m.len() > 128 || m.values().any(|v| !v.is_string()))
                })
            {
                return Err(INVALID);
            }
            if p["paneKey"].as_str() != Some(&self.leader) {
                return Err(DENIED);
            }
            let mut state = self.state.lock().await;
            state.inventory().await.map_err(|_| DENIED)?;
            if !at_checkout(state.panes[&1].pid, &self.share) {
                return Err(DENIED);
            }
            self.allowed(store)?;
            return Ok(
                json!({"launch":{"env":{"TMUX":format!("/tmp/ruca-agent-teams/{},0,1",self.id),"TMUX_PANE":"%1","TERM":"screen-256color","COLORTERM":"truecolor","CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS":"1","ORCA_AGENT_TEAMS_TEAM_ID":self.id,"ORCA_AGENT_TEAMS_TOKEN":self.token,"ORCA_AGENT_TEAMS_LEADER_PANE":"%1"}}}),
            );
        }
        if object
            .keys()
            .any(|k| !matches!(k.as_str(), "teamId" | "token" | "envPane" | "cwd" | "argv"))
        {
            return Err(INVALID);
        }
        if p["teamId"] != self.id
            || !p["token"]
                .as_str()
                .is_some_and(|v| libsodium_rs::utils::memcmp(v.as_bytes(), self.token.as_bytes()))
        {
            return Err(DENIED);
        }
        if p.get("cwd")
            .is_some_and(|v| v.as_str().is_none_or(|s| Path::new(s) != self.share.path))
        {
            return Err(DENIED);
        }
        let pane = p["envPane"]
            .as_str()
            .and_then(|s| s.strip_prefix('%'))
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or(INVALID)?;
        let argv = p["argv"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 64)
            .ok_or(INVALID)?
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| s.len() <= 4096 && !s.contains('\0'))
                    .ok_or(INVALID)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if argv.iter().map(|s| s.len()).sum::<usize>() > 8192 {
            return Err(INVALID);
        }
        let mut state = self.state.lock().await;
        let live = state.inventory().await.map_err(|_| DENIED)?;
        if !state.panes.contains_key(&pane) || !at_checkout(state.panes[&1].pid, &self.share) {
            return Err(DENIED);
        }
        self.allowed(store)?;
        let reply = state.dispatch(self, pane, &argv, &live).await;
        self.allowed(store)?;
        Ok(match reply {
            Ok(text) => json!({"tmux":{"ok":true,"stdout":text,"stderr":"","exitCode":0}}),
            Err(message) => {
                json!({"tmux":{"ok":false,"stdout":"","stderr":format!("tmux: {message}\n"),"exitCode":1}})
            }
        })
    }
}
impl State {
    async fn inventory(&mut self) -> Result<Vec<Live>> {
        let target = self.panes[&1].real.clone();
        let windows = self
            .control
            .call(&["list-windows", "-a", "-F", "#{window_id}"])
            .await?;
        ensure!(
            windows == [self.window.as_str()],
            "Choose a dedicated tmux server with one team window"
        );
        let rows=self.control.call(&["list-panes","-t",&target,"-F","#{window_id}|#{pane_id}|#{pane_pid}|#{pane_dead}|#{pane_active}|#{pane_width}|#{pane_height}"]).await?;
        let mut live = Vec::new();
        for row in rows {
            let f: Vec<_> = row.split('|').collect();
            ensure!(
                f.len() == 7 && f[0] == self.window && pane_id(f[1]) && f[3] == "0",
                "Team window changed"
            );
            let pid = f[2].parse::<u32>()?;
            ensure!(
                self.panes.values().any(|p| p.real == f[1] && p.pid == pid),
                "The dedicated window contains an unapproved pane"
            );
            live.push(Live {
                real: f[1].into(),
                active: f[4] == "1",
                width: f[5].parse()?,
                height: f[6].parse()?,
            });
        }
        ensure!(
            live.iter().any(|p| p.real == target),
            "The selected leader stopped"
        );
        self.panes
            .retain(|_, p| live.iter().any(|v| v.real == p.real));
        Ok(live)
    }
}

/// tmux starts this helper with multiple argv elements, so it never interprets the peer's text
/// as a shell command. Check the inherited cwd before running the owner's program.
pub(super) fn worker() -> Result<bool> {
    use std::os::unix::process::CommandExt;
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|a| a != "--ruca-team-worker") {
        return Ok(false);
    }
    let mut number = || {
        args.next()
            .and_then(|a| a.to_str().and_then(|s| s.parse::<u64>().ok()))
            .context("Invalid team-worker identity")
    };
    let cwd = (number()?, number()?);
    let program = (number()?, number()?);
    let exe = PathBuf::from(args.next().context("Missing team-worker program")?);
    let dir = fs::metadata(".")?;
    let bin = fs::metadata(&exe)?;
    ensure!(
        exe.is_absolute() && (dir.dev(), dir.ino()) == cwd && (bin.dev(), bin.ino()) == program,
        "The team grant changed before launch"
    );
    let args: Vec<_> = args.collect();
    ensure!(
        args == ["-u"] || args == ["--teammate-mode", "auto"],
        "Invalid team-worker arguments"
    );
    Err(std::process::Command::new(exe).args(args).exec().into())
}
