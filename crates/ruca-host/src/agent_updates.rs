//! Updates for host-selected installations. RPC arguments select a provider, never a program or arguments.
mod policy;
mod process;
mod providers;
mod releases;
pub(super) use policy::{PolicyOptions, handles_policy};

use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use futures_util::future::join_all;
use providers::{AGENTS, Plan, Source};
use same_file::Handle;
use semver::Version;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};

struct Installation {
    agent: &'static str,
    supplied: PathBuf,
    path: PathBuf,
    parent: Handle,
    write: bool,
    state: AsyncMutex<Option<Stamp>>,
    last_probe: Mutex<Option<(std::time::Instant, Option<Version>)>>,
    flight: Mutex<Option<watch::Receiver<Option<Value>>>>,
}
struct Stamp {
    handle: Handle,
    size: u64,
    modified: SystemTime,
}
impl PartialEq for Stamp {
    fn eq(&self, rhs: &Self) -> bool {
        self.handle == rhs.handle && self.size == rhs.size && self.modified == rhs.modified
    }
}
impl Installation {
    fn current(&self) -> Result<Stamp> {
        ensure!(
            ruca_workspace::canonical_path(&self.supplied)? == self.path,
            "The selected installation moved"
        );
        ensure!(
            Handle::from_path(self.path.parent().unwrap())? == self.parent,
            "Installation directory changed"
        );
        ruca_sessions::approved_installation(&self.path)?;
        let handle = Handle::from_path(&self.path)?;
        let m = handle.as_file().metadata()?;
        Ok(Stamp {
            handle,
            size: m.len(),
            modified: m.modified()?,
        })
    }
    async fn version(&self) -> Option<Version> {
        let args: &[&str] = if self.agent == "hermes" {
            &["acp", "--version"]
        } else {
            &["--version"]
        };
        providers::installed(
            self.agent,
            &process::invoke(self.agent, &self.path, args, true)
                .await
                .ok()?,
        )
    }
    fn verified(&self, stamp: &Option<Stamp>) -> bool {
        self.current()
            .ok()
            .zip(stamp.as_ref())
            .is_some_and(|(current, old)| &current == old)
    }
}

pub(super) struct Service {
    installs: BTreeMap<&'static str, Installation>,
    releases: releases::Releases,
    channel: &'static str,
    finished: broadcast::Sender<&'static str>,
    operations: tokio::sync::RwLock<()>,
    profile: PathBuf,
    policy: Option<policy::Policy>,
}
impl Service {
    pub(super) fn open<const N: usize>(
        read: &[String],
        write: &[String],
        profile: &Path,
        writes: [&Vec<PathBuf>; N],
        policy: PolicyOptions,
    ) -> Result<Option<Arc<Self>>> {
        Self::open_with(read, write, profile, writes, policy, None)
    }

    fn open_with<const N: usize>(
        read: &[String],
        write: &[String],
        profile: &Path,
        writes: [&Vec<PathBuf>; N],
        options: PolicyOptions,
        environment: Option<policy::Environment>,
    ) -> Result<Option<Arc<Self>>> {
        if read.is_empty() && write.is_empty() {
            ensure!(
                !options.enabled(),
                "Select a Claude installation before approving update policy"
            );
            return Ok(None);
        }
        ensure!(
            read.len() + write.len() <= 2 * AGENTS.len(),
            "Too many agent installations"
        );
        let mut restricted = Vec::new();
        if profile.try_exists()? {
            restricted.push(Handle::from_path(profile)?);
        }
        for path in writes.into_iter().flatten() {
            crate::shares::guard_wsl(path)
                .map_err(|_| anyhow::anyhow!("A selected worktree is unavailable"))?;
            restricted.push(Handle::from_path(path)?);
        }
        let mut installs: BTreeMap<&'static str, Installation> = BTreeMap::new();
        for (spec, allow) in read
            .iter()
            .map(|s| (s, false))
            .chain(write.iter().map(|s| (s, true)))
        {
            let (id, p) = spec
                .split_once('=')
                .context("Choose AGENT=ABSOLUTE_EXECUTABLE")?;
            let agent = *AGENTS
                .iter()
                .find(|a| **a == id)
                .context("Unknown update provider")?;
            let supplied = PathBuf::from(p);
            let leaf = supplied.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let expected = format!(
                "{}{}",
                providers::launcher(agent),
                std::env::consts::EXE_SUFFIX
            );
            ensure!(
                supplied.is_absolute()
                    && if cfg!(windows) {
                        leaf.eq_ignore_ascii_case(&expected)
                    } else {
                        leaf == expected
                    },
                "Choose the provider's own absolute executable"
            );
            #[cfg(windows)]
            ensure!(!p.starts_with(r"\\"), "Choose a local Windows installation");
            ensure!(
                !matches!(p.strip_prefix("/mnt/").map(str::as_bytes), Some([drive,b'/', ..]) if drive.is_ascii_alphabetic()),
                "Choose a host-native installation"
            );
            let path = ruca_workspace::canonical_path(&supplied)?;
            let parent = path.parent().context("Missing installation directory")?;
            ensure!(
                !path
                    .components()
                    .any(|c| ruca_workspace::spelling::is_git(c.as_os_str())
                        || c.as_os_str().eq_ignore_ascii_case("agent-runtimes")),
                "Choose a user installation outside application-managed runtimes"
            );
            for a in parent.ancestors() {
                ensure!(
                    !restricted.contains(&Handle::from_path(a)?),
                    "Choose an installation outside shared writes and profile data"
                );
            }
            if let Some(existing) = installs.get_mut(agent) {
                ensure!(
                    existing.path == path
                        && allow
                        && !existing.write
                        && (agent != "claude"
                            || options.allow_agent_cli_auto_update.is_none()
                            || existing.supplied == supplied),
                    "Choose one installation per provider"
                );
                existing.write = true;
                continue;
            }
            let mut install = Installation {
                agent,
                supplied,
                parent: Handle::from_path(parent)?,
                path,
                write: allow,
                state: Default::default(),
                flight: Default::default(),
                last_probe: Default::default(),
            };
            *install.state.get_mut() = Some(install.current()?);
            installs.insert(agent, install);
        }
        let channel = if environment.is_some() {
            "latest"
        } else if installs.contains_key("claude") {
            releases::claude_channel()
        } else {
            "latest"
        };
        let policy = policy::Policy::open(profile, &installs, channel, options, environment)?;
        Ok(Some(Arc::new(Self {
            installs,
            releases: releases::Releases::new()?,
            channel,
            finished: broadcast::channel(64).0,
            operations: Default::default(),
            profile: profile.to_owned(),
            policy,
        })))
    }
    pub(super) fn subscribe(&self) -> broadcast::Receiver<&'static str> {
        self.finished.subscribe()
    }
    async fn check_one(&self, install: &Installation) -> Option<Value> {
        let state = install.state.lock().await;
        if !install.verified(&state) {
            return None;
        }
        let last = install.last_probe.lock().unwrap().clone();
        let v = if let Some((at, v)) = last
            && at.elapsed() < std::time::Duration::from_secs(10)
        {
            v
        } else {
            let v = install.version().await;
            *install.last_probe.lock().unwrap() = Some((std::time::Instant::now(), v.clone()));
            v
        }?;
        let latest = self
            .releases
            .latest(Source::for_agent(install.agent, &v, self.channel))
            .await?;
        if !v.cmp_precedence(&latest).is_lt() || !install.verified(&state) {
            return None;
        }
        let plan = providers::plan(install.agent, &v, &install.path);
        let mut update = json!({"agent":install.agent,"installedVersion":v.to_string(),"latestVersion":latest.to_string(),"command":plan.display(install.agent),"runnable":install.write && matches!(plan, Plan::Run(_))});
        let models = providers::models(install.agent, &v, &latest);
        if !models.is_empty() {
            update["models"] = json!(models)
        }
        Some(update)
    }
    pub(super) async fn check(&self, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        let mut selected = vec![];
        if let Some(items) = fields.get("agents") {
            let items = items.as_array().filter(|s| s.len() <= 64).ok_or(INVALID)?;
            for item in items {
                let name = item.as_str().ok_or(INVALID)?;
                if !selected.contains(&name) {
                    selected.push(name)
                }
            }
        } else {
            selected.extend(["claude", "codex"])
        }
        let _gate = self.operations.write().await;
        let rows = join_all(
            selected
                .into_iter()
                .filter_map(|s| self.installs.get(s))
                .map(|i| self.check_one(i)),
        )
        .await;
        Ok(json!({"updates":rows.into_iter().flatten().collect::<Vec<_>>()}))
    }
    pub(super) async fn run(self: &Arc<Self>, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().filter(|m| m.len() == 1).ok_or(INVALID)?;
        let name = fields.get("agent").and_then(Value::as_str).ok_or(INVALID)?;
        if !AGENTS.contains(&name) {
            return Err(INVALID);
        }
        let i = self.installs.get(name).filter(|i| i.write).ok_or(DENIED)?;
        let mut receiver = {
            let mut flight = i.flight.lock().unwrap();
            if i.agent == "claude" && self.policy.as_ref().is_some_and(policy::Policy::busy) {
                return Err(("agent_update_busy", "A supervised update is in progress"));
            }
            if let Some(existing) = flight.as_ref() {
                existing.clone()
            } else {
                let (send, receive) = watch::channel(None);
                *flight = Some(receive.clone());
                let service = self.clone();
                let name = i.agent;
                tokio::spawn(async move {
                    let gate = service.operations.read().await;
                    let i = &service.installs[name];
                    let result = service.update(i).await;
                    let mut flight = i.flight.lock().unwrap();
                    send.send_replace(Some(result));
                    flight.take();
                    let _ = service.finished.send(name);
                    drop(gate);
                });
                receive
            }
        };
        let result = receiver
            .wait_for(|v| v.is_some())
            .await
            .map_err(|_| DENIED)?
            .clone();
        Ok(result.unwrap())
    }
    async fn update(&self, i: &Installation) -> Value {
        let fail = |message: &str| json!({"ok":false,"output":message});
        // A separate host with the same profile must not update this tool
        // while a supervised attempt is running.
        let _lease = if i.agent == "claude" {
            match policy::operation_lock(&self.profile) {
                Ok(lease) => Some(lease),
                Err(_) => return fail("Another update is running or its lock is unavailable."),
            }
        } else {
            None
        };
        let mut state = i.state.lock().await;
        i.last_probe.lock().unwrap().take();
        if !i.verified(&state) {
            return fail("Installation changed. Ask the owner to select it again.");
        }
        let Some(before) = i.version().await else {
            return fail("The installed version could not be verified.");
        };
        let plan = providers::plan(i.agent, &before, &i.path);
        let command = plan.display(i.agent);
        let Plan::Run(args) = plan else {
            return fail(&format!("Run this to update:\n{command}"));
        };
        let Some(latest) = self
            .releases
            .latest(Source::for_agent(i.agent, &before, self.channel))
            .await
        else {
            return fail("The provider release could not be verified.");
        };
        if !i.verified(&state) {
            return fail("Installation changed. Ask the owner to select it again.");
        }
        if !before.cmp_precedence(&latest).is_lt() {
            return json!({"ok":true});
        }
        // Some updaters replace the running executable. Release the identity handle only while
        // the approved updater owns the operation. Never re-enrol after an unsuccessful exit.
        let previous = state.take().unwrap();
        drop(previous);
        let result = process::invoke(i.agent, &i.path, args, false).await;
        let failed = |message: &str| json!({"ok":false,"command":command,"output":message});
        if result.is_err() {
            return failed(
                "The approved update did not complete. Check the installation and restart the host.",
            );
        }
        let Ok(new) = i.current() else {
            return failed("The installation moved. Ask the owner to approve its new path.");
        };
        let after = i.version().await;
        if !i.current().is_ok_and(|current| current == new) {
            return failed("The installation changed during verification.");
        }
        let Some(after) = after else {
            return failed("The updated version could not be verified.");
        };
        *state = Some(new);
        if after.cmp_precedence(&latest).is_lt() {
            return failed("The installed version remains below the provider release.");
        }
        json!({"ok":true})
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[tokio::test]
    async fn concurrent_requests_join_one_verified_update_and_signal_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = tempfile::tempdir()?;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
        fs::set_permissions(profile.path(), fs::Permissions::from_mode(0o700))?;
        let exe = dir.path().join("codex");
        let version = dir.path().join("v");
        fs::write(&version, "0.126.0")?;
        fs::write(
            &exe,
            r#"#!/bin/sh
set -eu
root=${0%/*}
test "$#" -eq 1
case "$1" in
--version) printf 'codex-cli '; cat "$root/v";;
update) echo once >> "$root/runs"
    if test -e "$root/fail"; then echo 'PRIVATE_PROVIDER_OUTPUT' >&2; exit 1; fi
    dd if=/dev/zero bs=65536 count=2 2>/dev/null
    sleep 0.2; echo '0.170.0' > "$root/v";;
*) exit 13;;
esac
"#,
        )?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
        let empty = vec![];
        let service = Service::open(
            &[],
            &[format!("codex={}", exe.display())],
            profile.path(),
            [&empty; 8],
            PolicyOptions::default(),
        )?
        .unwrap();
        service.releases.seed(
            Source::Github("openai/codex", "rust-v"),
            Version::new(0, 170, 0),
        );
        let checks = service
            .check(&json!({"agents":["future","codex","codex"]}))
            .await
            .unwrap();
        assert_eq!(checks["updates"].as_array().unwrap().len(), 1);
        assert_eq!(checks["updates"][0]["runnable"], true);
        assert_eq!(checks["updates"][0]["command"], "codex update");
        assert_eq!(checks["updates"][0]["models"].as_array().unwrap().len(), 4);
        let mut events = service.subscribe();
        let params = json!({"agent":"codex"});
        let (a, b) = tokio::join!(service.run(&params), service.run(&params));
        assert_eq!(a.unwrap(), json!({"ok":true}));
        assert_eq!(b.unwrap(), json!({"ok":true}));
        assert_eq!(events.recv().await?, "codex");
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(
            service.check(&json!({})).await.unwrap(),
            json!({"updates":[]})
        );
        assert_eq!(fs::read_to_string(dir.path().join("runs"))?, "once\n");
        fs::write(dir.path().join("fail"), "1")?;
        fs::write(version, "0.126.0")?;
        let failed = service.run(&params).await.unwrap();
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["command"], "codex update");
        assert!(!failed.to_string().contains("PRIVATE_PROVIDER_OUTPUT"));
        assert_eq!(events.recv().await?, "codex");
        assert!(
            service.run(&params).await.unwrap()["output"]
                .as_str()
                .unwrap()
                .contains("changed")
        );
        Ok(())
    }
}
