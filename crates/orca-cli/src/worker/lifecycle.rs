use super::{Manifest, bundle, database, engine, invalid, package};
use clap::ValueEnum;
use orca_workspace::{
    Store, ThemePack,
    plugin::{PluginFolder, plugin_key},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};
use std::{io, path::Path};

#[derive(Copy, Clone, Eq, PartialEq, ValueEnum)]
pub enum Kind {
    Worker,
    Theme,
}

pub(super) fn disabled(db: &Connection, plugin: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM disabled_workers WHERE worker_id=?1)",
        [plugin],
        |r| r.get(0),
    )
    .map_err(io::Error::other)
}

fn metadata(id: &str, raw: &Value, fingerprint: &str, modules: usize) -> Value {
    json!({"pluginKey":id,"name":raw["name"],"version":raw["version"],"execution":"trusted-worker",
        "approvalFingerprint":fingerprint,"approvalRequired":true,"moduleCount":modules,
        "capabilities":raw.get("capabilities").cloned().unwrap_or_else(|| json!([])),
        "contributes":raw.get("contributes").cloned().unwrap_or_else(|| json!({}))})
}

fn theme(id: &str, pack: &ThemePack) -> Value {
    json!({"pluginKey":id,"name":pack.name,"version":pack.version,"execution":"data","approvalRequired":false,
        "capabilities":[],"contributes":{"themes":pack.themes.iter().map(|(id,t)|json!({"id":id,"title":t.title})).collect::<Vec<_>>()}})
}

fn inspect_folder(path: &Path, kind: Option<Kind>) -> io::Result<Value> {
    let (_, folder) = PluginFolder::open_worker(path)?;
    let raw = folder.worker_manifest()?;
    let id = plugin_key(&raw)?;
    let mut entry = match raw["execution"].as_str() {
        Some("data") if kind != Some(Kind::Worker) => {
            let (id, pack) = Store::inspect_theme_pack(&folder)?;
            theme(&id, &pack)
        }
        Some("trusted-worker") if kind != Some(Kind::Theme) => {
            let m = Manifest::parse(&raw)?;
            let sources = folder.worker_sources()?;
            let main = package::entry(&m.main, &sources)?;
            engine::validate(main, &sources)?;
            metadata(
                &id,
                &raw,
                &package::snapshot_id(&raw.to_string(), &sources),
                sources.len(),
            )
        }
        _ => return Err(invalid("Unsupported execution type for this package")),
    };
    entry["source"] = "directory".into();
    Ok(entry)
}

fn worker(
    db: &mut Connection,
    id: &str,
    change: Option<bool>,
    approval: Option<&str>,
) -> io::Result<Value> {
    // Runs and delivered workspace events hold the same transaction mode until their state is
    // committed. A successful disable therefore bars future activations across CLI processes.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let (raw, source): (String, String) = tx
        .query_row(
            "SELECT manifest,source FROM workers WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("Unknown worker"))?;
    let was_disabled = disabled(&tx, id)?;
    let mut entry = if change == Some(false) {
        tx.execute(
            "INSERT OR IGNORE INTO disabled_workers(worker_id) VALUES(?1)",
            [id],
        )
        .map_err(io::Error::other)?;
        json!({"pluginKey":id,"execution":"trusted-worker"})
    } else {
        let manifest: Value = serde_json::from_str(&raw)?;
        let parsed = Manifest::parse(&manifest)?;
        let (_, sources, fingerprint) = bundle(&tx, id, &raw, &parsed, source)?;
        if change == Some(true) && was_disabled {
            if approval != Some(fingerprint.as_str()) {
                return Err(invalid(
                    "Re-enabling worker code requires --approve with its installed approvalFingerprint from ruca plugin inspect",
                ));
            }
            tx.execute("DELETE FROM disabled_workers WHERE worker_id=?1", [id])
                .map_err(io::Error::other)?;
        }
        metadata(id, &manifest, &fingerprint, sources.len())
    };
    entry["enabled"] = change.unwrap_or(!was_disabled).into();
    entry["source"] = "installed".into();
    tx.commit().map_err(io::Error::other)?;
    Ok(entry)
}

fn resolve(
    allow_folder: bool,
    store: &Store,
    target: &str,
    kind: Option<Kind>,
    change: Option<bool>,
    approval: Option<&str>,
) -> io::Result<Value> {
    let directory = allow_folder && change.is_none() && Path::new(target).is_dir();
    if directory && (target.contains(['/', '\\']) || matches!(target, "." | "..")) {
        return inspect_folder(Path::new(target), kind);
    }
    let theme_pack = if kind != Some(Kind::Worker) {
        store.installed_theme_packs()?.remove(target)
    } else {
        None
    };
    let mut worker_db = None;
    if kind != Some(Kind::Theme)
        && store
            .profile_dir()
            .join("plugin-workers.sqlite3")
            .try_exists()?
    {
        let db = database(store.profile_dir())?;
        let present: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM workers WHERE id=?1)",
                [target],
                |r| r.get(0),
            )
            .map_err(io::Error::other)?;
        if present {
            worker_db = Some(db);
        }
    }
    match (worker_db, theme_pack) {
        (Some(_), Some(_)) => Err(invalid(
            "Both a worker and a theme pack use this key; supply --kind worker or --kind theme",
        )),
        (Some(mut db), None) => worker(&mut db, target, change, approval),
        (None, Some(pack)) => {
            let pack = match change {
                Some(enabled) => store.set_theme_pack_enabled(target, enabled)?,
                None => pack,
            };
            let mut entry = theme(target, &pack);
            entry["enabled"] = change.unwrap_or(pack.enabled).into();
            entry["source"] = "installed".into();
            Ok(entry)
        }
        (None, None) if directory => inspect_folder(Path::new(target), kind),
        (None, None) => Err(invalid("Unknown installed plugin")),
    }
}

pub fn manage(
    store: &Store,
    target: &str,
    kind: Option<Kind>,
    change: Option<bool>,
    approval: Option<&str>,
    json_output: bool,
) -> io::Result<()> {
    let result = resolve(true, store, target, kind, change, approval)?;
    super::super::print(
        json_output,
        "plugin",
        &result,
        [serde_json::to_string_pretty(&result)?],
    )
}

pub fn status(store: &Store, id: &str, kind: Option<Kind>, json_output: bool) -> io::Result<()> {
    let result = resolve(false, store, id, kind, None, None)?;
    super::super::print(
        json_output,
        "plugin",
        &result,
        [serde_json::to_string_pretty(&result)?],
    )
}
