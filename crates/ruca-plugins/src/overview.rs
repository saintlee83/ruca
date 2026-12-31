//! What the desktop lists of the installed workers. One that no longer loads is listed with
//! the reason, so that it can still be seen and removed.
use super::{Manifest, bundle, database, lifecycle, settings};
use ruca_workspace::{Store, plugin::contributed};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::{collections::BTreeMap, io};

/// Why an installed worker cannot be loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Its manifest is for another version of the plugin interface.
    Incompatible,
    /// Its manifest is not valid.
    Invalid,
    /// A file of its installed copy is missing or damaged.
    Files,
}

/// Why a worker that is off needs its owner's consent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    /// It was never approved.
    New,
    /// It is not the code that was approved.
    Changed,
}

/// An installed worker. Its text is the plugin's own, as written.
#[derive(Default)]
pub struct Overview {
    pub key: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub enabled: bool,
    pub review: Option<Review>,
    pub problem: Option<Problem>,
    /// The capabilities it asks for, and the fingerprint its consent names.
    pub capabilities: Vec<String>,
    pub fingerprint: Option<String>,
    /// When its last run failed, in milliseconds since the epoch, unless one worked since.
    pub failed_at: Option<i64>,
    pub settings: Vec<super::Setting>,
    /// The commands it adds, as their IDs and titles, and the events it runs on.
    pub commands: Vec<(String, String)>,
    pub events: Vec<String>,
    /// Validated static previews from the same package as the fingerprint.
    pub panels: Vec<super::panels::Panel>,
    /// What else it contributes, which Ruca has no use for: names by kind.
    pub unsupported: BTreeMap<String, Vec<String>>,
}

/// The installed workers, by key.
pub fn overview(store: &Store) -> io::Result<Vec<Overview>> {
    if !store
        .profile_dir()
        .join("plugin-workers.sqlite3")
        .try_exists()?
    {
        return Ok(vec![]);
    }
    let db = database(store.profile_dir())?;
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    let rows = {
        let mut query = tx
            .prepare("SELECT id,manifest,source FROM workers ORDER BY id")
            .map_err(io::Error::other)?;
        query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(io::Error::other)?
            .collect::<rusqlite::Result<Vec<(String, String, String)>>>()
            .map_err(io::Error::other)?
    };
    rows.into_iter()
        .map(|(id, manifest, source)| read(&tx, id, &manifest, source))
        .collect()
}

fn read(db: &Connection, id: String, manifest: &str, source: String) -> io::Result<Overview> {
    let mut raw: Value = serde_json::from_str(manifest).unwrap_or_default();
    let text = |key: &str| raw[key].as_str().unwrap_or_default().to_owned();
    let mut shown = Overview {
        name: Some(text("name"))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| id.clone()),
        version: text("version"),
        publisher: text("publisher"),
        description: text("description"),
        enabled: !lifecycle::disabled(db, &id)?,
        failed_at: failed_at(db, &id)?,
        key: id,
        ..Default::default()
    };
    let Ok(parsed) = Manifest::parse(&raw) else {
        let current = raw["manifestVersion"] == 2 && raw["pluginApi"] == 1;
        shown.problem = Some(if raw.is_object() && !current {
            Problem::Incompatible
        } else {
            Problem::Invalid
        });
        return Ok(shown);
    };
    shown.capabilities = parsed.capabilities.iter().map(|c| c.kind.clone()).collect();
    let adds = &parsed.contributes;
    let commands = adds.commands.iter();
    shown.commands = commands.map(|c| (c.id.clone(), c.title.clone())).collect();
    shown.events = adds.events.iter().map(|e| e.on.clone()).collect();
    match bundle(db, &shown.key, manifest, &parsed, source) {
        Ok((_, sources, fingerprint)) => {
            shown.review = review(db, &shown, &fingerprint)?;
            shown.fingerprint = Some(fingerprint);
            if super::plugin_key(&raw).is_ok_and(|key| key == shown.key) {
                shown.panels = super::panels::available(&parsed, &sources);
                if !shown.panels.is_empty()
                    && let Some(entries) = raw["contributes"]["panels"].as_array_mut()
                {
                    entries.retain(|entry| !shown.panels.iter().any(|p| entry["id"] == p.panel_id));
                }
            }
        }
        // The database's own errors say nothing about the plugin.
        Err(e) if e.kind() == io::ErrorKind::Other => return Err(e),
        Err(_) => shown.problem = Some(Problem::Files),
    }
    shown.unsupported = contributed(&raw, &["commands", "events", "settings"]);
    shown.settings = settings::shown(db, &shown.key, parsed.contributes.settings)?;
    Ok(shown)
}

fn review(db: &Connection, worker: &Overview, fingerprint: &str) -> io::Result<Option<Review>> {
    if worker.enabled {
        return Ok(None);
    }
    // One turned off before approvals were kept has none, and is only off.
    let approved: Option<String> = db
        .query_row(
            "SELECT snapshot_id FROM worker_approvals WHERE worker_id=?1",
            [&worker.key],
            |r| r.get(0),
        )
        .optional()
        .map_err(io::Error::other)?;
    Ok(match approved.as_deref() {
        Some("") => Some(Review::New),
        Some(approved) if approved != fingerprint => Some(Review::Changed),
        _ => None,
    })
}

fn failed_at(db: &Connection, id: &str) -> io::Result<Option<i64>> {
    // A run refused while off, or of a command the plugin does not have, is not its failure:
    // the log names only what it declares.
    let last: Option<(i64, String)> = db
        .query_row(
            "SELECT ts,level FROM worker_logs WHERE worker_id=?1 AND level<>'warn'
             AND line NOT IN ('command failed','event failed') ORDER BY seq DESC LIMIT 1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(io::Error::other)?;
    Ok(last.filter(|(_, level)| level == "error").map(|(ts, _)| ts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Kind, install_folder, manage, remove, run};
    use serde_json::json;
    use std::{fs, path::Path};

    fn write(folder: &Path, settings: Value, code: &str) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let manifest = json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
            "id":"counter","publisher":"acme","name":"Counter","version":"1.0","main":"main.mjs",
            "capabilities":[{"kind":"settings:own"}],
            "contributes":{"commands":[{"id":"go","title":"Go"}],"settings":settings}});
        fs::write(folder.join("orca-plugin.json"), manifest.to_string())?;
        fs::write(folder.join("main.mjs"), code)
    }

    fn only(store: &Store) -> io::Result<Overview> {
        let mut all = overview(store)?;
        assert_eq!(all.len(), 1);
        Ok(all.remove(0))
    }

    fn turn(store: &Store, on: bool) -> io::Result<Value> {
        let approval = only(store)?.fingerprint;
        let kind = Some(Kind::Worker);
        manage(store, "acme.counter", kind, Some(on), approval.as_deref())
    }

    fn go(store: &Store, command: &str) -> io::Result<Value> {
        run(
            store,
            Action::Run {
                plugin: "acme.counter".into(),
                command: command.into(),
                args: "null".into(),
            },
        )
    }

    fn set(store: &Store, key: &str, value: Option<Value>) -> io::Result<Value> {
        run(
            store,
            Action::Setting {
                plugin: "acme.counter".into(),
                key: Some(key.into()),
                reset: value.is_none(),
                value: value.map(|v| v.to_string()),
            },
        )
    }

    const WORKS: &str = "export default o => { o.commands.register('go', () => 1); }";

    #[test]
    fn a_worker_needs_review_until_approved_and_again_once_its_code_changes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("plugin");
        let store = Store::new(temp.path().join("profile"));
        assert!(overview(&store)?.is_empty());
        write(&folder, json!([]), WORKS)?;
        install_folder(&store, &folder)?;
        assert_eq!(only(&store)?.review, Some(Review::New));
        turn(&store, true)?;
        assert_eq!(only(&store)?.review, None);
        write(&folder, json!([]), &format!("{WORKS}\n// update"))?;
        install_folder(&store, &folder)?;
        assert_eq!(only(&store)?.review, Some(Review::Changed));
        turn(&store, true)?;
        // Turned off by its owner, and added again as it was: the approval stands.
        turn(&store, false)?;
        assert_eq!(only(&store)?.review, None);
        turn(&store, true)?;
        install_folder(&store, &folder)?;
        let same = only(&store)?;
        assert!(!same.enabled && same.review.is_none());
        write(&folder, json!([]), &format!("{WORKS}\n// new"))?;
        install_folder(&store, &folder)?;
        assert_eq!(only(&store)?.review, Some(Review::Changed));
        turn(&store, true)?;
        assert_eq!(only(&store)?.review, None);
        Ok(())
    }

    #[test]
    fn the_list_and_logs_are_read_while_a_plugin_runs() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("plugin");
        let store = Store::new(temp.path().join("profile"));
        write(&folder, json!([]), WORKS)?;
        install_folder(&store, &folder)?;
        // What a run holds until its changes are saved.
        let db = Connection::open(store.profile_dir().join("plugin-workers.sqlite3")).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(only(&store)?.name, "Counter");
        crate::owner_logs(&store, "acme.counter", None, false)?;
        Ok(())
    }

    #[test]
    fn a_failed_run_shows_until_one_works() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("plugin");
        let store = Store::new(temp.path().join("profile"));
        let code = "export default o => { o.commands.register('go', async () => {
            if (await o.settings.get('broken')) throw Error('no'); }); }";
        let broken = json!([{"key":"broken","title":"Broken","type":"boolean"}]);
        write(&folder, broken, code)?;
        install_folder(&store, &folder)?;
        turn(&store, true)?;
        assert!(go(&store, "missing").is_err());
        assert_eq!(only(&store)?.failed_at, None);
        set(&store, "broken", Some(true.into()))?;
        assert!(go(&store, "go").is_err());
        assert!(only(&store)?.failed_at.is_some());
        set(&store, "broken", None)?;
        go(&store, "go")?;
        assert_eq!(only(&store)?.failed_at, None);
        Ok(())
    }

    #[test]
    fn settings_keep_secrets_back_and_flag_a_value_an_update_no_longer_takes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("plugin");
        let store = Store::new(temp.path().join("profile"));
        let declared = |maximum: u32| {
            json!([
                {"key":"count","title":"Count","type":"integer","default":1,"maximum":maximum},
                {"key":"token","title":"Token","type":"string","secret":true,"description":7}
            ])
        };
        write(&folder, declared(9), WORKS)?;
        install_folder(&store, &folder)?;
        let error = set(&store, "count", Some(10.into())).unwrap_err();
        assert_eq!(error.to_string(), "Count must be at most 9.");
        set(&store, "count", Some(8.into()))?;
        assert_eq!(set(&store, "token", Some("hunter2".into()))?, Value::Null);
        let leaked = set(&store, "token", Some(json!(["hunter2"]))).unwrap_err();
        assert!(!leaked.to_string().contains("hunter2"));
        let settings = only(&store)?.settings;
        assert_eq!(settings[0].value, Some(8.into()));
        assert!(settings[0].changed && !settings[0].invalid);
        assert!(settings[1].secret && settings[1].changed && settings[1].value.is_none());
        let all = Action::Setting {
            plugin: "acme.counter".into(),
            key: None,
            value: None,
            reset: false,
        };
        assert_eq!(run(&store, all)?, json!({"count":8}));
        write(&folder, declared(5), WORKS)?;
        install_folder(&store, &folder)?;
        let settings = only(&store)?.settings;
        assert!(settings[0].invalid && settings[0].value.is_none());
        set(&store, "count", None)?;
        assert_eq!(only(&store)?.settings[0].value, Some(1.into()));
        Ok(())
    }

    #[test]
    fn a_worker_that_cannot_load_is_listed_with_the_reason_and_can_be_removed() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("plugin");
        let store = Store::new(temp.path().join("profile"));
        write(&folder, json!([]), WORKS)?;
        install_folder(&store, &folder)?;
        let db = Connection::open(store.profile_dir().join("plugin-workers.sqlite3")).unwrap();
        let broken = |sql: &str| {
            db.execute_batch(sql).unwrap();
            only(&store).map(|w| w.problem)
        };
        let damaged = broken("UPDATE workers SET source='changed'")?;
        assert_eq!(damaged, Some(Problem::Files));
        let newer = broken("UPDATE workers SET manifest=json_set(manifest,'$.pluginApi',9)")?;
        assert_eq!(newer, Some(Problem::Incompatible));
        assert_eq!(only(&store)?.name, "Counter");
        let unreadable = broken("UPDATE workers SET manifest='{'")?;
        assert_eq!(unreadable, Some(Problem::Invalid));
        assert_eq!(only(&store)?.name, "acme.counter");
        remove(&store, "acme.counter")?;
        assert!(overview(&store)?.is_empty());
        Ok(())
    }
}
