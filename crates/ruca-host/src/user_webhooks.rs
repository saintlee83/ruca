//! The runtime keeps its selected database connection and exact registrations until restart.
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use ruca_sessions::chat::{
    Chats,
    webhooks::{SharedAction, WebhookRegistration},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

struct Selected {
    registration: WebhookRegistration,
    read: bool,
    pause: bool,
    bodies: Option<String>,
    sample: bool,
    delete: bool,
}

pub(super) struct Grants {
    path: PathBuf,
    identity: DatabaseId,
    chats: Mutex<Chats>,
    selected: BTreeMap<String, Selected>,
}

// Opening and closing a second descriptor for a live SQLite inode releases the process's POSIX
// record locks. The long-lived SQLite connection pins the inode; use stat alone for comparison.
#[cfg(unix)]
type DatabaseId = (u64, u64);
#[cfg(not(unix))]
type DatabaseId = same_file::Handle;

fn database_id(path: &Path) -> std::io::Result<DatabaseId> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::other(
            "Choose an existing regular chat database",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    same_file::Handle::from_path(path)
}

const UNAVAILABLE: Fault = (
    "webhooks_unavailable",
    "The local webhook store is unavailable",
);

fn store_error(error: std::io::Error) -> Fault {
    if matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    ) {
        DENIED
    } else {
        UNAVAILABLE
    }
}

fn valid_hook(s: &str) -> bool {
    s.strip_prefix("wh_")
        .is_some_and(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
}

impl Grants {
    pub(super) fn open(
        profile: &Path,
        read: &[String],
        pause: &[String],
        bodies: &[String],
        sample: &[String],
        delete: &[String],
    ) -> Result<Option<Self>> {
        if read.is_empty()
            && pause.is_empty()
            && bodies.is_empty()
            && sample.is_empty()
            && delete.is_empty()
        {
            return Ok(None);
        }
        ensure!(
            read.len() + pause.len() + bodies.len() + sample.len() + delete.len() <= 64,
            "Select at most 64 webhook grants"
        );
        let path = profile.join("sessions/chats.sqlite3");
        let identity = database_id(&path).context("Choose a registered local webhook")?;
        let chats = ruca_sessions::Store::at(profile)?.chats()?;
        ensure!(identity == database_id(&path)?, "The chat database changed");
        let mut selected = BTreeMap::new();
        for hook in read
            .iter()
            .chain(pause)
            .chain(bodies)
            .chain(sample)
            .chain(delete)
        {
            ensure!(valid_hook(hook), "Choose a registered wh_ identifier");
            if !selected.contains_key(hook) {
                selected.insert(
                    hook.clone(),
                    Selected {
                        registration: chats.webhook_registration(hook)?,
                        read: read.contains(hook),
                        pause: pause.contains(hook),
                        sample: sample.contains(hook),
                        delete: delete.contains(hook),
                        bodies: if bodies.contains(hook) {
                            Some(
                                chats.webhook_retention_epoch(hook).context(
                                    "Enable bounded retention for this exact webhook first",
                                )?,
                            )
                        } else {
                            None
                        },
                    },
                );
            }
        }
        Ok(Some(Self {
            path,
            identity,
            chats: Mutex::new(chats),
            selected,
        }))
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = Vec::new();
        if self.selected.values().any(|g| g.read) {
            caps.extend([
                json!("webhooks.list.v1"),
                json!("webhooks.card.v1"),
                json!("webhooks.calls.v1"),
            ]);
        }
        if self.selected.values().any(|g| g.pause) {
            caps.push(json!("webhooks.pause.v1"));
        }
        if self.selected.values().any(|g| g.bodies.is_some()) {
            caps.extend([json!("webhooks.call.v1"), json!("webhooks.check.v1")]);
        }
        if self.selected.values().any(|g| g.delete) {
            caps.push(json!("webhooks.delete.v1"));
        }
        if self.selected.values().any(|g| g.sample) {
            caps.push(json!("webhooks.sample.v1"));
        }
        caps
    }

    pub(super) fn query(&self, method: &str, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        let chats = self.chats.lock().map_err(|_| UNAVAILABLE)?;
        if self.identity != database_id(&self.path).map_err(|_| DENIED)? {
            return Err(DENIED);
        }
        if method == "webhooks.list" {
            if !self.selected.values().any(|g| g.read) {
                return Err(DENIED);
            }
            let bot: Uuid = params["botId"]
                .as_str()
                .ok_or(INVALID)?
                .parse()
                .map_err(|_| INVALID)?;
            if fields.len() != 1 {
                return Err(INVALID);
            }
            let mut hooks = Vec::new();
            for grant in self
                .selected
                .values()
                .filter(|g| g.read && g.registration.bot == bot)
            {
                match chats.shared_webhook(&grant.registration, SharedAction::Card) {
                    Ok(card) => hooks.push(card),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(store_error(e)),
                }
            }
            return Ok(json!({"hooks":hooks}));
        }
        let hook = params["hookId"]
            .as_str()
            .filter(|s| valid_hook(s))
            .ok_or(INVALID)?;
        let grant = self.selected.get(hook).ok_or(DENIED)?;
        if method == "webhooks.delete" && grant.delete {
            if fields.len() != 1 {
                return Err(INVALID);
            }
            return chats
                .delete_webhook(&grant.registration.hook, Some(&grant.registration))
                .map_err(store_error);
        }
        let action = match method {
            "webhooks.sample" if grant.sample => {
                let op = params["operationId"]
                    .as_str()
                    .filter(|s| ruca_sessions::chat::webhooks::valid_operation(s))
                    .ok_or(INVALID)?;
                if fields.len() != 2 {
                    return Err(INVALID);
                }
                SharedAction::Sample(op.to_owned())
            }
            "webhooks.call" => {
                let epoch = grant.bodies.clone().ok_or(DENIED)?;
                let call = params["callId"]
                    .as_str()
                    .filter(|s| ruca_sessions::chat::webhooks::inspection::valid_call(s))
                    .ok_or(INVALID)?;
                if fields.len() != 2 {
                    return Err(INVALID);
                }
                SharedAction::Call {
                    epoch,
                    call: call.to_owned(),
                }
            }
            "webhooks.check" => {
                let epoch = grant.bodies.clone().ok_or(DENIED)?;
                if fields.keys().any(|k| k != "hookId" && k != "filters") {
                    return Err(INVALID);
                }
                let filters: ruca_sessions::chat::webhooks::inspection::Check =
                    match fields.get("filters") {
                        Some(v) => serde_json::from_value(v.clone()).map_err(|_| INVALID)?,
                        None => Default::default(),
                    };
                filters.validate().map_err(|_| INVALID)?;
                SharedAction::Check { epoch, filters }
            }
            "webhooks.pause" if grant.pause => {
                if fields.len() != 2 {
                    return Err(INVALID);
                }
                SharedAction::Pause(params["paused"].as_bool().ok_or(INVALID)?)
            }
            "webhooks.card" | "webhooks.calls" if grant.read => {
                if fields.len() != 1 {
                    return Err(INVALID);
                }
                if method == "webhooks.card" {
                    SharedAction::Card
                } else {
                    SharedAction::Calls
                }
            }
            _ => return Err(DENIED),
        };
        chats
            .shared_webhook(&grant.registration, action)
            .map_err(|e| {
                if method == "webhooks.sample" && e.kind() == std::io::ErrorKind::WouldBlock {
                    ("over_budget", "Webhook hourly run limit reached")
                } else if method == "webhooks.sample"
                    && e.kind() == std::io::ErrorKind::NotConnected
                {
                    (
                        "webhook_paused",
                        "Resume the webhook before starting a sample",
                    )
                } else if method == "webhooks.call" && e.kind() == std::io::ErrorKind::NotFound {
                    (
                        "webhook_not_found",
                        "No retained body is available for this hook and call",
                    )
                } else {
                    store_error(e)
                }
            })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rusqlite::{Connection, ErrorCode};
    use std::{env, process::Command, time::Duration};

    #[test]
    fn inspecting_the_file_keeps_another_connection_in_this_process_locked() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("lock.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch(
            "CREATE TABLE value(n INTEGER); BEGIN IMMEDIATE; INSERT INTO value VALUES(1)",
        )?;
        let first = database_id(&file)?;
        assert_eq!(first, database_id(&file)?);
        let child = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "user_webhooks::tests::external_writer",
                "--ignored",
                "--nocapture",
            ])
            .env("RUCA_TEST_WEBHOOK_DB_LOCK", &file)
            .output()?;
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        db.execute_batch("COMMIT")?;
        Ok(())
    }

    #[test]
    #[ignore = "subprocess for the disposable SQLite lock fixture"]
    fn external_writer() -> Result<()> {
        let file = env::var_os("RUCA_TEST_WEBHOOK_DB_LOCK").context("fixture path required")?;
        let db = Connection::open(file)?;
        db.busy_timeout(Duration::ZERO)?;
        assert_eq!(
            db.execute_batch("BEGIN IMMEDIATE")
                .unwrap_err()
                .sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy)
        );
        Ok(())
    }
}
