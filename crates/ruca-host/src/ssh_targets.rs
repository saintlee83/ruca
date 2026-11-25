//! Reuse pinned runtime tunnels only for SSH destinations chosen by the host owner.
pub mod add;
pub mod move_address;
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use ruca_remote::{
    Offer,
    ssh::{Inventory, RuntimeSession},
};
use ruca_workspace::{Environment, Store};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

/// Compare the complete wire projection. Orca accepts an omitted false remote-control flag.
fn exact_editable(input: &Value, address: &str, label: &str) -> Option<Value> {
    if label.len() > 800 {
        return None;
    } // At most 200 UTF-16 code units in an editable label.
    let mut expected = ruca_remote::ssh::editable_fields(address, label)?;
    if input.get("allowRemoteCliControl").is_none() {
        expected.as_object_mut()?.remove("allowRemoteCliControl");
    }
    if &expected != input {
        return None;
    }
    expected["allowRemoteCliControl"] = false.into();
    Some(expected)
}

pub struct Targets {
    connections: BTreeMap<String, Arc<Target>>,
    removals: BTreeMap<String, (String, Environment)>,
    labels: BTreeMap<String, (String, Environment)>,
}

#[derive(Clone, Copy)]
enum Status {
    Disconnected,
    Connecting,
    Connected(&'static str),
    AuthFailed,
    Error,
}

struct Target {
    name: String,
    saved: (String, Environment),
    store: Store,
    browse: bool,
    status: Mutex<Status>,
    connection: tokio::sync::Mutex<Option<RuntimeSession>>,
}

impl Target {
    async fn active(&self) -> bool {
        let store = self.store.clone();
        let name = self.name.clone();
        tokio::task::spawn_blocking(move || {
            store
                .pinned_ssh_environments()
                .map(|mut all| all.remove(&name))
        })
        .await
        .is_ok_and(|r| r.is_ok_and(|current| current.as_ref() == Some(&self.saved)))
    }

    fn disconnect(&self, connection: &mut Option<RuntimeSession>) {
        *connection = None;
        *self.status.lock().unwrap() = Status::Disconnected;
    }

    fn snapshot(&self) -> Value {
        let state = *self.status.lock().unwrap();
        let mut result = json!({"targetId":self.name,"reconnectAttempt":0,"error":null,"supportsFolderDownload":false});
        result["status"] = match state {
            Status::Disconnected => "disconnected",
            Status::Connecting => "connecting",
            Status::Connected(platform) => {
                result["remotePlatform"] = platform.into();
                "connected"
            }
            Status::AuthFailed => {
                result["error"] = "SSH authentication failed".into();
                "auth-failed"
            }
            Status::Error => {
                result["error"] = "SSH connection unavailable".into();
                "error"
            }
        }
        .into();
        result
    }

    async fn refresh(&self, connection: &mut Option<RuntimeSession>) -> bool {
        if let Some(link) = connection {
            if let Ok(Ok(platform)) = timeout(Duration::from_secs(3), link.platform()).await {
                *self.status.lock().unwrap() = Status::Connected(platform);
                return true;
            }
            self.disconnect(connection);
        }
        false
    }

    async fn maintain(&self) {
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let mut link = self.connection.lock().await;
            if link.is_some() {
                if self.active().await {
                    self.refresh(&mut link).await;
                } else {
                    self.disconnect(&mut link);
                }
            }
        }
    }

    async fn connect(&self) -> Result<(), Fault> {
        let mut connection = timeout(Duration::from_secs(10), self.connection.lock())
            .await
            .map_err(|_| {
                (
                    "ssh_connection_busy",
                    "An SSH connection check is already in progress",
                )
            })?;
        if !self.active().await {
            self.disconnect(&mut connection);
            return Err(DENIED);
        }
        if self.refresh(&mut connection).await {
            if self.active().await {
                return Ok(());
            }
            self.disconnect(&mut connection);
            return Err(DENIED);
        }
        *self.status.lock().unwrap() = Status::Connecting;
        let saved = self.saved.1.clone();
        let opened = timeout(Duration::from_secs(9), async {
            let offer =
                tokio::task::spawn_blocking(move || Offer::read_environment(&saved)).await??;
            let mut link =
                RuntimeSession::open(self.saved.1.ssh.as_deref().unwrap(), offer).await?;
            let platform = link.platform().await?;
            anyhow::Ok((link, platform))
        })
        .await;
        if !self.active().await {
            *self.status.lock().unwrap() = Status::Disconnected;
            return Err(DENIED);
        }
        if let Ok(Ok((link, platform))) = opened {
            *connection = Some(link);
            *self.status.lock().unwrap() = Status::Connected(platform);
            Ok(())
        } else if matches!(opened, Ok(Err(ref error)) if error.is::<ruca_remote::ssh::AuthenticationFailed>())
        {
            *self.status.lock().unwrap() = Status::AuthFailed;
            Err(("ssh_authentication_failed", "SSH authentication failed"))
        } else {
            *self.status.lock().unwrap() = Status::Error;
            Err(("ssh_connection_unavailable", "SSH connection unavailable"))
        }
    }
}

impl Targets {
    pub fn open(
        store: &Store,
        names: Vec<String>,
        remove: Vec<String>,
        browse: Vec<String>,
        labels: Vec<String>,
    ) -> Result<Self> {
        let pin = |names: Vec<String>| -> Result<BTreeMap<_, _>> {
            ensure!(
                names.len() <= 8,
                "Choose at most eight SSH targets per grant"
            );
            let mut approved = BTreeMap::new();
            for name in names {
                ensure!(
                    !approved.contains_key(&name),
                    "Choose each target once per grant"
                );
                let registration = store.pin_ssh_environment(&name)?;
                approved.insert(name, registration);
            }
            Ok(approved)
        };
        let removals = pin(remove)?;
        let labels = pin(labels)?;
        ensure!(names.len() <= 8, "Choose at most eight SSH targets");
        ensure!(
            browse.len() <= 8 && browse.iter().all(|name| names.contains(name)),
            "Choose a --connect-ssh-target for each approved directory browser"
        );
        let mut targets = BTreeMap::new();
        for name in names {
            ensure!(
                !targets.contains_key(&name),
                "Choose each SSH target only once"
            );
            let (id, env) = store.pin_ssh_environment(&name)?;
            ensure!(
                env.ssh
                    .as_deref()
                    .is_some_and(ruca_remote::ssh::valid_alias),
                "Choose a registered SSH environment"
            );
            Offer::read_environment(&env).context("Check the saved pinned runtime pairing")?;
            let target = Arc::new(Target {
                name: name.clone(),
                browse: browse.contains(&name),
                saved: (id, env),
                store: store.clone(),
                status: Mutex::new(Status::Disconnected),
                connection: Default::default(),
            });
            targets.insert(name, target);
        }
        for target in targets.values() {
            let target = Arc::clone(target);
            tokio::spawn(async move {
                target.maintain().await;
            });
        }
        Ok(Self {
            connections: targets,
            removals,
            labels,
        })
    }

    /// Once the catalog changes, an in-flight dial performs its own epoch check before returning.
    pub async fn connected_after_move(&self, id: &str) -> bool {
        if let Some(target) = self.connections.get(id) {
            let mut connection = target.connection.lock().await;
            if !target.active().await {
                target.disconnect(&mut connection);
            }
            return matches!(*target.status.lock().unwrap(), Status::Connected(_));
        }
        false
    }
    pub fn can_connect(&self) -> bool {
        !self.connections.is_empty()
    }

    pub fn can_browse(&self) -> bool {
        self.connections.values().any(|target| target.browse)
    }

    pub fn can_remove(&self) -> bool {
        !self.removals.is_empty()
    }

    pub fn can_label(&self) -> bool {
        !self.labels.is_empty()
    }

    pub async fn update_label(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let id = params["targetId"].as_str().ok_or(INVALID)?;
        let (name, registration) = self.labels.get_key_value(id).ok_or(DENIED)?;
        let label = params["target"]["label"].as_str().ok_or(INVALID)?;
        if params.as_object().is_none_or(|p| p.len() != 2) {
            return Err(INVALID);
        }
        let mut target = exact_editable(
            &params["target"],
            registration.1.ssh.as_deref().ok_or(DENIED)?,
            label,
        )
        .ok_or(INVALID)?;
        let (store, name, label, registration) = (
            store.clone(),
            name.clone(),
            label.to_owned(),
            registration.clone(),
        );
        tokio::task::spawn_blocking(move || store.set_ssh_label(&name, &label, &registration))
            .await
            .map_err(|_| DENIED)?
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::InvalidInput => INVALID,
                _ => DENIED,
            })?;
        target["id"] = id.into();
        target["connected"] = self
            .connections
            .get(id)
            .is_some_and(|t| matches!(*t.status.lock().unwrap(), Status::Connected(_)))
            .into();
        Ok(json!({"target":target}))
    }

    pub async fn remove(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if params.as_object().is_none_or(|p| p.len() != 1) {
            return Err(INVALID);
        }
        let name = params["targetId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        let (name, registration) = self.removals.get_key_value(name).ok_or(DENIED)?;
        let store = store.clone();
        let removed = {
            let name = name.clone();
            let registration = registration.clone();
            tokio::task::spawn_blocking(move || {
                store.remove_pinned_ssh_environment(&name, &registration)
            })
            .await
            .map_err(|_| DENIED)?
            .map_err(|_| DENIED)?
        };
        if !removed {
            return Err(DENIED);
        }
        if let Some(target) = self.connections.get(name) {
            *target.connection.lock().await = None;
            *target.status.lock().unwrap() = Status::Disconnected;
        }
        Ok(json!({"removed":true}))
    }

    pub async fn query(&self, method: &str, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        let connect = method == "ssh.connect";
        if fields
            .iter()
            .any(|(k, v)| k != "targetId" && !(connect && k == "automatic" && v.is_boolean()))
        {
            return Err(INVALID);
        }
        let id = params["targetId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        let target = self.connections.get(id).ok_or(DENIED)?;
        if connect {
            target.connect().await?;
        } else if !target.active().await {
            let mut connection = target.connection.lock().await;
            target.disconnect(&mut connection);
            return Err(DENIED);
        }
        Ok(json!({"state":target.snapshot()}))
    }

    pub async fn inspect(&self, method: &str, params: &Value) -> Result<Value, Fault> {
        let browsing = method == "ssh.browseDir";
        let id = params[if browsing { "targetId" } else { "connectionId" }]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        if params
            .as_object()
            .is_none_or(|p| p.len() != if browsing { 2 } else { 1 })
        {
            return Err(INVALID);
        }
        let target = self.connections.get(id).ok_or(DENIED)?;
        let directory = if browsing {
            if !target.browse {
                return Err(DENIED);
            }
            Some(
                params["dirPath"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.contains('\0'))
                    .ok_or(INVALID)?,
            )
        } else {
            None
        };
        let unavailable = (
            "ssh_connection_unavailable",
            "Connect the approved SSH runtime first",
        );
        let mut connection = timeout(Duration::from_secs(5), target.connection.lock())
            .await
            .map_err(|_| unavailable)?;
        if !target.active().await {
            target.disconnect(&mut connection);
            return Err(DENIED);
        }
        let link = connection.as_mut().ok_or(unavailable)?;
        let probe = async {
            if let Some(path) = directory {
                return link.browse_directory(path).await;
            }
            if method == "preflight.detectRemoteWindowsTerminalCapabilities" {
                return link.terminal_capabilities().await;
            }
            Ok(match link.agents().await? {
                Inventory::Available(ids) => Inventory::Available(json!(ids)),
                Inventory::Denied => Inventory::Denied,
                Inventory::Unsupported => Inventory::Unsupported,
            })
        };
        let result = match timeout(Duration::from_secs(14), probe).await {
            Ok(Ok(Inventory::Available(result))) => result,
            Ok(Ok(Inventory::Denied)) => return Err(DENIED),
            Ok(Ok(Inventory::Unsupported)) if browsing => {
                return Err((
                    "directory_unavailable",
                    "The destination could not list this directory",
                ));
            }
            Ok(Ok(Inventory::Unsupported)) => {
                return Err((
                    "inventory_unavailable",
                    "The destination could not provide the requested diagnostics",
                ));
            }
            _ => {
                target.disconnect(&mut connection);
                return Err(unavailable);
            }
        };
        if !target.active().await {
            target.disconnect(&mut connection);
            return Err(DENIED);
        }
        Ok(result)
    }

    pub fn annotate(&self, store: &Store, rows: &mut Value) -> Result<(), Fault> {
        if !self.can_connect() {
            return Ok(());
        }
        let current = store.pinned_ssh_environments().map_err(|_| DENIED)?;
        for row in rows["targets"].as_array_mut().ok_or(INVALID)? {
            let Some(target) = row["id"].as_str().and_then(|id| self.connections.get(id)) else {
                continue;
            };
            if current.get(&target.name) != Some(&target.saved) {
                continue;
            }
            let state = target.snapshot();
            row["connected"] = (state["status"] == "connected").into();
            row["connectionStatus"] = state["status"].clone();
            if let Some(platform) = state.get("remotePlatform") {
                row["remotePlatform"] = platform.clone();
            }
        }
        Ok(())
    }
}
