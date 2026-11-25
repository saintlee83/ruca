//! The runtime keeps its selected database connection and exact registrations until restart.
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use orca_sessions::chat::{
    Chats,
    webhooks::{SharedAction, WebhookRegistration},
};
use same_file::Handle;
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
}

pub(super) struct Grants {
    path: PathBuf,
    identity: Handle,
    chats: Mutex<Chats>,
    selected: BTreeMap<String, Selected>,
}

const UNAVAILABLE: Fault = (
    "webhooks_unavailable",
    "The local webhook store is unavailable",
);

fn store_error(error: std::io::Error) -> Fault {
    if error.kind() == std::io::ErrorKind::NotFound {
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
    pub(super) fn open(profile: &Path, read: &[String], pause: &[String]) -> Result<Option<Self>> {
        if read.is_empty() && pause.is_empty() {
            return Ok(None);
        }
        ensure!(
            read.len() + pause.len() <= 64,
            "Select at most 64 webhook grants"
        );
        let path = profile.join("sessions/chats.sqlite3");
        let identity = Handle::from_path(&path).context("Choose a registered local webhook")?;
        let chats = orca_sessions::Store::at(profile)?.chats()?;
        ensure!(
            identity == Handle::from_path(&path)?,
            "The chat database changed"
        );
        let mut selected = BTreeMap::new();
        for hook in read.iter().chain(pause) {
            ensure!(valid_hook(hook), "Choose a registered wh_ identifier");
            if !selected.contains_key(hook) {
                selected.insert(
                    hook.clone(),
                    Selected {
                        registration: chats.webhook_registration(hook)?,
                        read: read.contains(hook),
                        pause: pause.contains(hook),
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
        caps
    }

    pub(super) fn query(&self, method: &str, params: &Value) -> Result<Value, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        let chats = self.chats.lock().map_err(|_| UNAVAILABLE)?;
        if self.identity != Handle::from_path(&self.path).map_err(|_| DENIED)? {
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
                hooks.push(
                    chats
                        .shared_webhook(&grant.registration, SharedAction::Card)
                        .map_err(store_error)?,
                );
            }
            return Ok(json!({"hooks":hooks}));
        }
        let hook = params["hookId"]
            .as_str()
            .filter(|s| valid_hook(s))
            .ok_or(INVALID)?;
        let grant = self.selected.get(hook).ok_or(DENIED)?;
        let action = match method {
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
            .map_err(store_error)
    }
}
