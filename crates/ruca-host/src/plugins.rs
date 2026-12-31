//! Runtime worker grants are additive per installed plugin. Execution,
//! lifecycle changes, removal, logs and catalog exposure are independent.
mod catalogs;
mod panels;
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use ruca_plugins::paired::{Call, Candidate, Worker};
use ruca_remote::plugins::{
    Command::{self, *},
    Decision,
};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    #[command(flatten)]
    catalogs: Box<catalogs::Options>,
    /// Permit installing an exact reviewed local package as a disabled worker.
    #[arg(long,num_args=2,value_names=["FOLDER","FINGERPRINT"],action=clap::ArgAction::Append)]
    install_plugin_source: Vec<String>,
    /// Permit replacing the installed snapshot with one exact package from its original folder.
    #[arg(long,num_args=3,value_names=["PLUGIN","INSTALLED_FINGERPRINT","NEW_FINGERPRINT"],action=clap::ArgAction::Append)]
    update_plugin_source: Vec<String>,
    /// Show only the selected worker's public declarations and approval fingerprint.
    #[arg(long, value_name = "PLUGIN")]
    share_plugin: Vec<String>,
    /// Share only this installed static panel. Repeat for each approved panel.
    #[arg(long,num_args=3,value_names=["PLUGIN","FINGERPRINT","PANEL"],action=clap::ArgAction::Append)]
    share_plugin_panel: Vec<String>,
    /// Also show this worker's redacted invocation log.
    #[arg(long, value_name = "PLUGIN")]
    share_plugin_logs: Vec<String>,
    /// Allow enabling and disabling this exact installed worker snapshot.
    #[arg(long,num_args=2,value_names=["PLUGIN","FINGERPRINT"],action=clap::ArgAction::Append)]
    manage_plugin: Vec<String>,
    /// Permit deleting this exact installed worker and its private state.
    #[arg(long,num_args=2,value_names=["PLUGIN","FINGERPRINT"],action=clap::ArgAction::Append)]
    uninstall_plugin: Vec<String>,
    /// Allow one declared command on the selected snapshot.
    #[arg(long,num_args=3,value_names=["PLUGIN","FINGERPRINT","COMMAND"],action=clap::ArgAction::Append)]
    allow_plugin_command: Vec<String>,
    /// Allow one declared event on the selected snapshot.
    #[arg(long,num_args=3,value_names=["PLUGIN","FINGERPRINT","EVENT"],action=clap::ArgAction::Append)]
    allow_plugin_event: Vec<String>,
    /// Permit approved calls on this snapshot to use workspace:read, including local paths.
    #[arg(long,num_args=2,value_names=["PLUGIN","FINGERPRINT"],action=clap::ArgAction::Append)]
    allow_plugin_workspaces: Vec<String>,
    /// Permit changing the host profile's global worker and theme switch.
    #[arg(long)]
    control_plugin_system: bool,
}
#[derive(Default)]
struct Rights {
    logs: bool,
    manage: bool,
    remove: bool,
    workspaces: bool,
    commands: BTreeSet<String>,
    events: BTreeSet<String>,
    fingerprint: Option<String>,
}
pub(super) struct Grants {
    catalogs: catalogs::Catalogs,
    panels: panels::Panels,
    sources: BTreeMap<String, Candidate>,
    workers: BTreeMap<String, (Worker, Rights)>,
    system: bool,
    slots: tokio::sync::Semaphore,
}
fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::AlreadyExists => (
            "plugin_conflict",
            "Review the current plugin state or request UUID",
        ),
        _ => (
            "plugin_failed",
            "Could not complete the selected worker operation",
        ),
    }
}
pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "plugins.catalogList"
            | "plugins.catalogAdd"
            | "plugins.catalogRemove"
            | "plugins.list"
            | "plugins.refresh"
            | "plugins.install"
            | "plugins.update"
            | "plugins.devInspect"
            | "plugins.readPanelEntry"
            | "plugins.getLogs"
            | "plugins.invokeCommand"
            | "plugins.devEmit"
            | "plugins.setEnabled"
            | "plugins.consent"
            | "plugins.uninstall"
            | "plugins.setSystemEnabled"
    )
}
impl Grants {
    pub fn open(store: &Store, o: Options) -> Result<Self> {
        let mut sources = BTreeMap::new();
        ensure!(
            o.install_plugin_source.len() / 2
                + o.update_plugin_source.len() / 3
                + o.catalogs.install_catalog_worker.len() / 3
                <= 32,
            "Select up to 32 local plugin sources"
        );
        for pair in o.install_plugin_source.chunks_exact(2) {
            let entry = Candidate::new_install(std::path::Path::new(&pair[0]), &pair[1])?;
            ensure!(
                sources.insert(entry.id().to_string(), entry).is_none(),
                "Select a single source per plugin"
            );
        }
        for row in o.update_plugin_source.chunks_exact(3) {
            let entry = Candidate::update(store, &row[0], &row[1], &row[2])?;
            ensure!(
                sources.insert(entry.id().to_string(), entry).is_none(),
                "Select a single source per plugin"
            );
        }
        let catalogs = catalogs::Catalogs::open(store, &o.catalogs, &mut sources)?;
        let mut rights = BTreeMap::<String, Rights>::new();
        for (args, n, what) in [
            (o.share_plugin, 1, "show"),
            (o.share_plugin_logs, 1, "logs"),
            (o.manage_plugin, 2, "manage"),
            (o.uninstall_plugin, 2, "remove"),
            (o.allow_plugin_workspaces, 2, "catalog"),
            (o.allow_plugin_command, 3, "command"),
            (o.allow_plugin_event, 3, "event"),
        ] {
            ensure!(
                args.len() <= 128 * n,
                "Choose at most 128 worker permissions of each type"
            );
            for row in args.chunks_exact(n) {
                let grant = rights.entry(row[0].clone()).or_default();
                if let Some(sha) = row.get(1) {
                    ensure!(
                        grant.fingerprint.get_or_insert_with(|| sha.clone()) == sha,
                        "Conflicting plugin snapshots"
                    );
                }
                match what {
                    "show" => {}
                    "logs" => grant.logs = true,
                    "manage" => grant.manage = true,
                    "remove" => grant.remove = true,
                    "catalog" => grant.workspaces = true,
                    "command" => {
                        grant.commands.insert(row[2].clone());
                    }
                    "event" => {
                        grant.events.insert(row[2].clone());
                    }
                    _ => unreachable!(),
                }
            }
        }
        ensure!(rights.len() <= 64, "Choose at most 64 plugins");
        let mut workers = BTreeMap::new();
        for (id, access) in rights {
            let pin = Worker::capture(store, &id)?;
            ensure!(
                access
                    .fingerprint
                    .as_ref()
                    .is_none_or(|s| s == pin.fingerprint()),
                "Review the selected plugin fingerprint"
            );
            let row = pin.inspect(store)?;
            let declared = |key: &str| row[key].as_array().expect("typed worker summary");
            ensure!(
                access
                    .commands
                    .iter()
                    .all(|name| declared("commands").iter().any(|cmd| cmd["id"] == *name))
                    && access
                        .events
                        .iter()
                        .all(|name| declared("events").iter().any(|event| event == name)),
                "Choose a declared worker command or event"
            );
            if !access.commands.is_empty() || !access.events.is_empty() {
                ensure!(
                    access.workspaces
                        || !declared("capabilities").contains(&json!("workspace:read")),
                    "Review workspace:read access before sharing this worker's execution"
                );
            }
            workers.insert(id, (pin, access));
        }
        Ok(Self {
            catalogs,
            panels: panels::Panels::open(store, &o.share_plugin_panel)?,
            sources,
            workers,
            system: o.control_plugin_system,
            slots: tokio::sync::Semaphore::new(2),
        })
    }
    pub fn catalogs_enabled(&self) -> bool {
        self.catalogs.enabled()
    }
    pub fn panels_enabled(&self) -> bool {
        self.panels.enabled()
    }
    pub fn enabled(&self) -> bool {
        self.system || !self.workers.is_empty() || !self.sources.is_empty()
    }
    pub fn large(&self, method: Option<&str>) -> bool {
        self.workers.values().any(|(_, r)| {
            !r.commands.is_empty() && method.is_none_or(|m| m == "plugins.invokeCommand")
                || !r.events.is_empty() && method.is_none_or(|m| m == "plugins.devEmit")
        })
    }
    pub fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        let catalog = matches!(
            method,
            "plugins.catalogList" | "plugins.catalogAdd" | "plugins.catalogRemove"
        );
        let permitted = if method == "plugins.readPanelEntry" {
            self.panels_enabled()
        } else if catalog {
            self.catalogs.enabled()
        } else {
            self.enabled()
        };
        if !permitted {
            return Err(DENIED);
        }
        if method == "plugins.readPanelEntry" && !params.is_object() {
            return Err(INVALID);
        }
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("plugin_busy", "Too many worker operations"))?;
        let lookup = |key: &str| self.workers.get(key).ok_or(DENIED);
        let result = match cmd {
            CatalogList { .. } | CatalogAdd { .. } | CatalogRemove { .. } => {
                self.catalogs.query(store, cmd)?
            }
            List {} => {
                let mut entries = vec![];
                for (key, (pin, rights)) in &self.workers {
                    let Ok(info) = pin.inspect(store) else {
                        continue;
                    };
                    entries.push(json!({"pluginKey":key,"name":info["name"],"version":info["version"],"enabled":info["enabled"],
                        "approvalFingerprint":pin.fingerprint(),"commands":rights.commands,"events":rights.events,
                        "logs":rights.logs,"canManage":rights.manage,"canRemove":rights.remove}));
                }
                json!({"plugins":entries,"sources":self.sources.values().filter_map(Candidate::metadata).collect::<Vec<_>>(),"systemEnabled":store.plugin_system_enabled().map_err(fault)?,"canManageSystem":self.system})
            }
            Refresh { plugin_key } => self
                .sources
                .get(&plugin_key)
                .ok_or(DENIED)?
                .refresh(store)
                .map_err(fault)?,
            Install {
                plugin_key,
                approval_fingerprint,
            }
            | Update {
                plugin_key,
                approval_fingerprint,
            } => self
                .sources
                .get(&plugin_key)
                .ok_or(DENIED)?
                .apply(store, method == "plugins.update", &approval_fingerprint)
                .map_err(fault)?,
            Inspect { plugin_key } => lookup(&plugin_key)?.0.inspect(store).map_err(fault)?,
            Panel {
                plugin_key,
                panel_id,
            } => self.panels.read(store, &plugin_key, &panel_id)?,
            Logs { plugin_key, after } => {
                let (pin, r) = lookup(&plugin_key)?;
                if !r.logs {
                    return Err(DENIED);
                }
                pin.logs(store, after.as_deref()).map_err(fault)?
            }
            Run {
                plugin_key,
                command,
                request_id,
                args,
            }
            | Emit {
                plugin_key,
                event: command,
                request_id,
                payload: args,
            } => {
                let event = method == "plugins.devEmit";
                let (pin, r) = lookup(&plugin_key)?;
                let names = if event { &r.events } else { &r.commands };
                if !names.contains(&command) {
                    return Err(DENIED);
                }
                if request_id.is_nil() {
                    return Err(INVALID);
                }
                pin.invoke(
                    store,
                    Call {
                        event,
                        name: &command,
                        payload: args,
                        request_id: &request_id.to_string(),
                        allow_catalog: r.workspaces,
                    },
                )
                .map_err(fault)?
            }
            SetEnabled {
                plugin_key,
                enabled,
                approval_fingerprint,
            } => {
                let (pin, r) = lookup(&plugin_key)?;
                if !r.manage {
                    return Err(DENIED);
                }
                pin.set_enabled(store, enabled, &approval_fingerprint)
                    .map_err(fault)?
            }
            Consent {
                plugin_key,
                decision,
                approval_fingerprint,
            } => {
                let (pin, r) = lookup(&plugin_key)?;
                if !r.manage {
                    return Err(DENIED);
                }
                pin.set_enabled(
                    store,
                    matches!(decision, Decision::Enable),
                    &approval_fingerprint,
                )
                .map_err(fault)?
            }
            Uninstall {
                plugin_key,
                approval_fingerprint,
            } => {
                let (pin, r) = lookup(&plugin_key)?;
                if !r.remove {
                    return Err(DENIED);
                }
                pin.uninstall(store, &approval_fingerprint).map_err(fault)?
            }
            System { enabled, expected } => {
                if !self.system {
                    return Err(DENIED);
                }
                store
                    .set_plugin_system_enabled_if(expected, enabled)
                    .map_err(fault)?;
                json!({"systemEnabled":enabled})
            }
        };
        if serde_json::to_vec(&result).map_err(|_| INVALID)?.len() > 1024 * 1024 {
            return Err((
                "plugin_result_too_large",
                "The declared plugin metadata exceeds the response limit",
            ));
        }
        Ok(result)
    }
}
