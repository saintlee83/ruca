//! Orca's trusted-worker plugins: installed from a local folder into the profile's store,
//! turned on and off, and run in an embedded JavaScript engine. The command line prints
//! what these give; the desktop shows it.

pub mod catalogs;
mod engine;
mod lifecycle;
mod logs;
mod overview;
pub use lifecycle::{Kind, manage, status};
pub use logs::owner_logs;
pub use overview::{Overview, Problem, Review, overview};
mod package;
pub mod paired;
pub mod panels;
mod settings;
pub use settings::{Setting, SettingKind};

use ruca_workspace::{
    ProjectKind, Store, canonical_path,
    plugin::{PluginFolder, plugin_key},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg_attr(feature = "cli", derive(clap::Subcommand))]
pub enum Action {
    /// Snapshot a local v2 worker manifest and its package-local ECMAScript modules.
    Install {
        #[cfg_attr(feature = "cli", arg(long))]
        path: PathBuf,
    },
    List,
    /// List static panel previews and the installed approval fingerprint.
    Panels {
        plugin: String,
    },
    /// Preview one static panel from the installed copy without running code.
    Panel {
        plugin: String,
        panel_id: String,
    },
    /// Show a worker's declared commands, events and capabilities.
    Show {
        plugin: String,
        /// Show the installed snapshot ID and module count.
        #[cfg_attr(feature = "cli", arg(long))]
        snapshot: bool,
    },
    /// Invoke one command declared by this plugin.
    Run {
        plugin: String,
        command: String,
        #[cfg_attr(feature = "cli", arg(long, default_value = "null"))]
        args: String,
    },
    /// Deliver one declared event with a JSON payload.
    Emit {
        plugin: String,
        event: String,
        #[cfg_attr(feature = "cli", arg(long, default_value = "null"))]
        payload: String,
    },
    /// Read declared settings, change a JSON value, or restore its default.
    Setting {
        plugin: String,
        key: Option<String>,
        #[cfg_attr(feature = "cli", arg(long, requires = "key", conflicts_with = "reset"))]
        value: Option<String>,
        #[cfg_attr(feature = "cli", arg(long, requires = "key"))]
        reset: bool,
    },
    /// Uninstall a worker and erase its private state.
    Remove {
        plugin: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    manifest_version: u32,
    execution: String,
    plugin_api: u32,
    main: String,
    name: String,
    version: String,
    #[serde(default)]
    capabilities: Vec<Capability>,
    #[serde(default)]
    contributes: Contributions,
}
#[derive(Deserialize)]
struct Capability {
    kind: String,
}
#[derive(Default, Deserialize)]
struct Contributions {
    // Incompatible or interactive panels must not prevent the worker
    // itself from loading. The preview validates individual declarations.
    #[serde(default)]
    panels: Value,
    #[serde(default)]
    commands: Vec<Command>,
    #[serde(default)]
    events: Vec<Event>,
    #[serde(default)]
    settings: Vec<settings::Declaration>,
}
#[derive(Deserialize)]
struct Command {
    id: String,
    title: String,
}
#[derive(Deserialize)]
struct Event {
    on: String,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn check_items<'a>(values: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    values.into_iter().all(|s| {
        s.len() <= 128
            && !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
            && seen.insert(s)
    }) && seen.len() <= 128
}

impl Manifest {
    fn parse(raw: &Value) -> io::Result<Self> {
        let manifest: Self = serde_json::from_value(raw.clone())?;
        let label =
            |s: &str| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
        if manifest.manifest_version != 2
            || manifest.execution != "trusted-worker"
            || manifest.plugin_api != 1
            || !label(&manifest.name)
            || !label(&manifest.version)
            || !manifest.main.ends_with(".mjs") && !manifest.main.ends_with(".js")
            || !check_items(manifest.capabilities.iter().map(|v| v.kind.as_str()))
            || !check_items(manifest.contributes.commands.iter().map(|v| v.id.as_str()))
            || !manifest
                .contributes
                .commands
                .iter()
                .all(|v| label(&v.title))
            || !check_items(manifest.contributes.events.iter().map(|v| v.on.as_str()))
        {
            return Err(invalid("Invalid Orca v2 trusted-worker manifest"));
        }
        settings::validate_declarations(
            &manifest.contributes.settings,
            manifest
                .capabilities
                .iter()
                .any(|c| c.kind == "settings:own"),
        )?;
        Ok(manifest)
    }
}

fn database(profile: &Path) -> io::Result<Connection> {
    fs::create_dir_all(profile)?;
    let file = canonical_path(profile)?.join("plugin-workers.sqlite3");
    // Pre-create with private permissions; SQLite inherits them for its journal.
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Err(e) = opts.open(&file)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let db = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(5))
        .map_err(io::Error::other)?;
    db.execute_batch("PRAGMA foreign_keys=ON;
        CREATE TABLE IF NOT EXISTS workers (id TEXT PRIMARY KEY, origin TEXT NOT NULL, manifest TEXT NOT NULL, source TEXT NOT NULL, state TEXT NOT NULL DEFAULT '{}');
        CREATE TABLE IF NOT EXISTS worker_packages (
            worker_id TEXT PRIMARY KEY REFERENCES workers(id) ON DELETE CASCADE,
            format INTEGER NOT NULL CHECK(format=1), snapshot_id TEXT NOT NULL, dependencies TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS disabled_workers (
            worker_id TEXT PRIMARY KEY REFERENCES workers(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS worker_approvals (
            worker_id TEXT PRIMARY KEY REFERENCES workers(id) ON DELETE CASCADE, snapshot_id TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS worker_settings (
            worker_id TEXT PRIMARY KEY REFERENCES workers(id) ON DELETE CASCADE, overrides TEXT NOT NULL
        );").map_err(io::Error::other)?;
    logs::initialize(&db)?;
    Ok(db)
}

fn saved_manifest(db: &Connection, plugin: &str) -> io::Result<Value> {
    let raw: String = db
        .query_row("SELECT manifest FROM workers WHERE id=?1", [plugin], |r| {
            r.get(0)
        })
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("Unknown worker"))?;
    Ok(serde_json::from_str(&raw)?)
}

/// Saves the worker in `path`; with `off` it is saved turned off in the same transaction, so
/// its code is never committed as on.
fn install(
    db: &mut Connection,
    path: &Path,
    refresh: Option<(&str, Option<&str>)>,
    off: bool,
    candidate: Option<&paired::Candidate>,
) -> io::Result<Value> {
    let (path, folder) = PluginFolder::open_worker(path)?;
    let origin = path
        .to_str()
        .ok_or_else(|| invalid("Worker directory must be UTF-8"))?;
    let raw = folder.worker_manifest()?;
    let id = plugin_key(&raw)?;
    let manifest = Manifest::parse(&raw)?;
    let mut sources = folder.worker_sources()?;
    let main = package::entry(&manifest.main, &sources)?;
    engine::validate(main, &sources)?;
    let raw = raw.to_string();
    let snapshot = package::snapshot_id(&raw, &sources);
    let count = sources.len();
    let source = sources.remove(main).unwrap();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    if let Some(selected) = candidate {
        selected.verify(&tx, &path, &id, &snapshot)?;
    }
    if refresh.is_some_and(|(expected, _)| expected != id) {
        return Err(invalid(
            "The source directory now identifies a different worker",
        ));
    }
    let current: Option<(String, String)> = tx
        .query_row(
            "SELECT manifest,source FROM workers WHERE id=?1 AND origin=?2",
            params![id, origin],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(io::Error::other)?;
    if refresh.is_some() && current.is_none() {
        return Err(invalid("Worker was removed or its source changed"));
    }
    if let Some((previous, source)) = current
        && !off
        && !lifecycle::disabled(&tx, &id)?
        && refresh.and_then(|(_, approval)| approval) != Some(snapshot.as_str())
    {
        // A damaged snapshot counts as changed, so that an approved one can replace it.
        let unchanged = serde_json::from_str(&previous)
            .map_err(io::Error::from)
            .and_then(|old| Manifest::parse(&old))
            .and_then(|old| bundle(&tx, &id, &previous, &old, source))
            .is_ok_and(|(_, _, old)| old == snapshot);
        if !unchanged {
            return Err(invalid(&format!(
                "This plugin is on and the code in its folder is not the installed code, so it was not updated. Review that folder, then run ruca plugin refresh {id} --approve with the approvalFingerprint that ruca plugin inspect shows for that folder"
            )));
        }
    }
    if off {
        // While its approved snapshot is still the installed one.
        lifecycle::turn_off(&tx, &id)?;
    }
    let changed = tx
        .execute(
            "INSERT INTO workers(id,origin,manifest,source) VALUES(?1,?2,?3,?4)
         ON CONFLICT(id) DO UPDATE SET manifest=excluded.manifest,source=excluded.source
         WHERE workers.origin=excluded.origin",
            params![id, origin, raw, source],
        )
        .map_err(io::Error::other)?;
    if changed == 0 {
        return Err(invalid(
            "A plugin with this ID is already installed from another folder. Remove it first, then add this one.",
        ));
    }
    tx.execute(
        "INSERT INTO worker_packages(worker_id,format,snapshot_id,dependencies) VALUES(?1,1,?2,?3)
         ON CONFLICT(worker_id) DO UPDATE SET format=1,snapshot_id=excluded.snapshot_id,
         dependencies=excluded.dependencies",
        params![id, snapshot, serde_json::to_string(&sources)?],
    )
    .map_err(io::Error::other)?;
    if off {
        // No snapshot of a new worker was approved yet.
        tx.execute(
            "INSERT OR IGNORE INTO worker_approvals(worker_id,snapshot_id) VALUES(?1,'')",
            [&id],
        )
        .map_err(io::Error::other)?;
        tx.execute(
            "INSERT OR IGNORE INTO disabled_workers(worker_id) VALUES(?1)",
            [&id],
        )
        .map_err(io::Error::other)?;
    }
    tx.commit().map_err(io::Error::other)?;
    Ok(
        json!({"id":id,"name":manifest.name,"version":manifest.version,"snapshotId":snapshot,"moduleCount":count}),
    )
}

pub fn refresh(store: &Store, plugin: &str, approval: Option<&str>) -> io::Result<Value> {
    let mut db = database(store.profile_dir())?;
    let origin: String = db
        .query_row("SELECT origin FROM workers WHERE id=?1", [plugin], |r| {
            r.get(0)
        })
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("Unknown installed worker"))?;
    install(
        &mut db,
        Path::new(&origin),
        Some((plugin, approval)),
        false,
        None,
    )
}

/// Installs the worker in `path`, or takes in its new version, turned off: it runs only once
/// it is turned on with the consent fingerprint of what it can do.
pub fn install_folder(store: &Store, path: &Path) -> io::Result<Value> {
    install(&mut database(store.profile_dir())?, path, None, true, None)
}

/// The installed workers, by key.
pub fn installed(store: &Store) -> io::Result<Vec<String>> {
    if !store
        .profile_dir()
        .join("plugin-workers.sqlite3")
        .try_exists()?
    {
        return Ok(vec![]);
    }
    let db = database(store.profile_dir())?;
    let mut q = db
        .prepare("SELECT id FROM workers ORDER BY id")
        .map_err(io::Error::other)?;
    q.query_map([], |r| r.get::<_, String>(0))
        .map_err(io::Error::other)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(io::Error::other)
}

/// Uninstalls a worker and erases its private state.
pub fn remove(store: &Store, plugin: &str) -> io::Result<Value> {
    let db = database(store.profile_dir())?;
    if db
        .execute("DELETE FROM workers WHERE id=?1", [plugin])
        .map_err(io::Error::other)?
        == 0
    {
        return Err(invalid("Unknown worker"));
    }
    Ok(json!({"removed":plugin}))
}

fn catalog(store: &Store) -> io::Result<(Value, Value)> {
    let projects = store.list()?;
    let mut repos = Vec::new();
    let mut trees = Vec::new();
    let mut truncated = false;
    for p in projects.iter().take(512) {
        let folder = p.kind == ProjectKind::Folder;
        let id = p
            .path
            .to_str()
            .ok_or_else(|| invalid("Plugin workspace path must be UTF-8"))?;
        repos.push(json!({"id":id,"name":p.name,"kind":p.kind,"hostId":"local","path":p.path}));
        if !p.path.try_exists()? {
            continue;
        }
        for w in store.workspaces(p, false)? {
            if trees.len() == 512 {
                truncated = true;
                break;
            }
            let name = if w.is_main {
                &p.name
            } else {
                w.branch.as_deref().unwrap_or(&p.name)
            };
            trees.push(json!({"id":format!("{id}::{}",w.path.display()), "kind":if folder {"folder"}else{"worktree"},"name":name,"project":p.name,"projectId":id,"path":w.path,"branch":w.branch,"hostId":"local"}));
        }
    }
    Ok((
        json!({"projects":repos,"truncated":projects.len()>512}),
        json!({"workspaces":trees,"truncated":truncated||projects.len()>512}),
    ))
}

fn bundle(
    db: &Connection,
    plugin: &str,
    raw: &str,
    m: &Manifest,
    source: String,
) -> io::Result<(String, package::Sources, String)> {
    let package: Option<(i64, String, String)> = db
        .query_row(
            "SELECT format,snapshot_id,dependencies FROM worker_packages WHERE worker_id=?1",
            [plugin],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(io::Error::other)?;
    if let Some((version, snapshot, dependencies)) = package {
        if version != 1 {
            return Err(invalid("Unsupported worker package format"));
        }
        let mut sources: package::Sources = serde_json::from_str(&dependencies)?;
        let path = m.main.strip_prefix("./").unwrap_or(&m.main);
        sources.insert(path.to_owned(), source);
        let main = package::entry(&m.main, &sources)?;
        if package::snapshot_id(raw, &sources) != snapshot {
            return Err(invalid("Worker package snapshot checksum mismatch"));
        }
        Ok((main.to_owned(), sources, snapshot))
    } else {
        // Original databases stored only the entry, compiled under this virtual name.
        let sources = package::Sources::from([("worker.mjs".into(), source)]);
        let fingerprint = package::snapshot_id(raw, &sources);
        Ok(("worker.mjs".into(), sources, fingerprint))
    }
}

fn invoke(
    db: &mut Connection,
    store: &Store,
    plugin: &str,
    kind: &str,
    name: &str,
    args: &str,
) -> io::Result<Value> {
    store.with_plugins_enabled(|| {
        let mut tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        let reply = {
            let save = tx.savepoint().map_err(io::Error::other)?;
            let reply = activate(&save, store, plugin, kind, name, args);
            if reply.is_ok() {
                save.commit().map_err(io::Error::other)?;
            }
            // Otherwise Drop rolls back every settings or storage write from this activation.
            reply
        };
        logs::record(&tx, plugin, kind, name, &reply)?;
        tx.commit().map_err(io::Error::other)?;
        reply
    })
}

fn activate(
    tx: &Connection,
    store: &Store,
    plugin: &str,
    kind: &str,
    name: &str,
    args: &str,
) -> io::Result<Value> {
    if args.len() > 256 * 1024 {
        return Err(invalid("Worker input exceeds 256 KiB"));
    }
    let args: Value = serde_json::from_str(args)?;
    if lifecycle::disabled(tx, plugin)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Worker is disabled",
        ));
    }
    let (raw, source, stored): (String, String, String) = tx
        .query_row(
            "SELECT manifest,source,state FROM workers WHERE id=?1",
            [plugin],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("Unknown worker"))?;
    let m = Manifest::parse(&serde_json::from_str(&raw)?)?;
    let (main, sources, _) = bundle(tx, plugin, &raw, &m, source)?;
    let commands: Vec<_> = m
        .contributes
        .commands
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    let events: Vec<_> = m.contributes.events.iter().map(|e| e.on.as_str()).collect();
    if !(if kind == "command" {
        &commands
    } else {
        &events
    })
    .contains(&name)
    {
        return Err(invalid("This worker has no such declared command or event"));
    }
    let caps: Vec<_> = m.capabilities.iter().map(|c| c.kind.as_str()).collect();
    if kind == "workspace-event" && !caps.contains(&"workspace:read") {
        return Err(invalid(
            "A workspace event subscription requires workspace:read",
        ));
    }
    let (projects, workspaces) = if caps.contains(&"workspace:read") {
        catalog(store)?
    } else {
        (Value::Null, Value::Null)
    };
    let writable = caps.contains(&"storage:own");
    let settings_access = caps.contains(&"settings:own");
    let overrides = if settings_access {
        settings::read(tx, plugin)?
    } else {
        Default::default()
    };
    let state = if writable {
        serde_json::from_str(&stored)?
    } else {
        json!({})
    };
    let reply = engine::run(
        &main,
        &sources,
        &json!({"commands":commands,"events":events,"capabilities":caps,"projects":projects,"workspaces":workspaces,
            "state":state,"defaults":settings::defaults(&m.contributes.settings),"overrides":overrides,
            "kind":kind,"name":name,"args":args}),
        &m.contributes.settings,
    )?;
    let result = reply
        .get("value")
        .ok_or_else(|| invalid("Malformed worker result"))?;
    if result.to_string().len() > 256 * 1024 {
        return Err(invalid("Worker reply exceeds 256 KiB"));
    }
    if writable {
        let text = settings::bounded_map(&reply["state"])?;
        tx.execute(
            "UPDATE workers SET state=?1 WHERE id=?2",
            params![text, plugin],
        )
        .map_err(io::Error::other)?;
    }
    if settings_access && reply["overrides"].as_object() != Some(&overrides) {
        let changes = reply["overrides"]
            .as_object()
            .ok_or_else(|| invalid("Malformed worker settings"))?;
        for setting in &m.contributes.settings {
            if let Some(v) = changes.get(&setting.key)
                && overrides.get(&setting.key) != Some(v)
            {
                setting.validate(v)?;
            }
        }
        settings::save(tx, plugin, &reply["overrides"])?;
    }
    Ok(json!({"value":result,"logs":reply["logs"]}))
}

pub fn workspace_created(
    store: &Store,
    project: &ruca_workspace::Project,
    worktree: &ruca_workspace::Workspace,
) -> io::Result<()> {
    if !store
        .profile_dir()
        .join("plugin-workers.sqlite3")
        .try_exists()?
        || !store.plugin_system_enabled()?
    {
        return Ok(());
    }
    let mut db = database(store.profile_dir())?;
    let ids = {
        let mut q=db.prepare("SELECT id FROM workers WHERE NOT EXISTS (SELECT 1 FROM disabled_workers d WHERE d.worker_id=workers.id) AND EXISTS (SELECT 1 FROM json_each(manifest,'$.capabilities') WHERE value->>'kind'='workspace:read') AND EXISTS (SELECT 1 FROM json_each(manifest,'$.contributes.events') WHERE value->>'on'='workspace.created') ORDER BY id").map_err(io::Error::other)?;
        q.query_map([], |r| r.get::<_, String>(0))
            .map_err(io::Error::other)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(io::Error::other)?
    };
    let id = format!("{}::{}", project.path.display(), worktree.path.display());
    let payload=json!({"workspaceId":id,"workspaceListId":id,"kind":"worktree","path":worktree.path,"branch":worktree.branch}).to_string();
    for plugin in ids {
        if let Err(e) = invoke(
            &mut db,
            store,
            &plugin,
            "workspace-event",
            "workspace.created",
            &payload,
        ) {
            eprintln!("ruca: workspace.created handler for {plugin}: {e}");
        }
    }
    Ok(())
}

pub fn run(store: &Store, action: Action) -> io::Result<Value> {
    let mut db = database(store.profile_dir())?;
    let result = match action {
        Action::Install { path } => install(&mut db, &path, None, false, None)?,
        Action::List => json!(installed(store)?),
        Action::Panels { plugin } => panels::owner(&db, &plugin, None)?,
        Action::Panel { plugin, panel_id } => panels::owner(&db, &plugin, Some(&panel_id))?,
        Action::Show {
            plugin,
            snapshot: true,
        } => {
            let (id, count): (Option<String>, usize) = db
                .query_row(
                    "SELECT p.snapshot_id, 1 + (SELECT count(*) FROM json_each(p.dependencies))
                 FROM workers w LEFT JOIN worker_packages p ON p.worker_id=w.id WHERE w.id=?1",
                    [&plugin],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(io::Error::other)?
                .ok_or_else(|| invalid("Unknown worker"))?;
            json!({"id":plugin,"snapshotId":id,"moduleCount":count})
        }
        Action::Show {
            plugin,
            snapshot: false,
        } => saved_manifest(&db, &plugin)?,
        Action::Remove { plugin } => remove(store, &plugin)?,
        Action::Run {
            plugin,
            command,
            args,
        } => invoke(&mut db, store, &plugin, "command", &command, &args)?,
        Action::Setting {
            plugin,
            key,
            value,
            reset,
        } => settings::owner(&mut db, &plugin, key.as_deref(), value.as_deref(), reset)?,
        Action::Emit {
            plugin,
            event,
            payload,
        } => invoke(&mut db, store, &plugin, "event", &event, &payload)?,
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_added_from_a_folder_waits_off_for_its_consent() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("plugin");
        fs::create_dir(&folder)?;
        let manifest = json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
            "id":"counter","name":"Counter","version":"1.0","main":"main.mjs",
            "capabilities":[{"kind":"storage:own"}],"contributes":{}});
        fs::write(folder.join("orca-plugin.json"), manifest.to_string())?;
        fs::write(
            folder.join("main.mjs"),
            "export default function activate(orca) {}\n",
        )?;
        let store = Store::new(temp.path().join("profile"));
        let added = install_folder(&store, &folder)?;
        let id = added["id"].as_str().unwrap().to_owned();
        let shown = status(&store, &id, Some(Kind::Worker))?;
        assert_eq!(shown["enabled"], false);
        let fingerprint = shown["approvalFingerprint"].as_str().unwrap().to_owned();
        let on = manage(
            &store,
            &id,
            Some(Kind::Worker),
            Some(true),
            Some(&fingerprint),
        )?;
        assert_eq!(on["enabled"], true);
        Ok(())
    }
}
