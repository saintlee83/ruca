use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use orca_workspace::{
    Store,
    accounts::Service,
    linear::shared_views::{Account, Read},
};
use serde_json::{Value, json};
use std::io;

pub(super) struct Grants {
    accounts: Vec<Account>,
    slots: tokio::sync::Semaphore,
}
impl Grants {
    pub async fn open(store: &Store, names: &[String]) -> Result<Self> {
        ensure!(names.len() <= 8, "Choose up to eight Linear accounts");
        let mut accounts: Vec<Account> = vec![];
        for name in names {
            let store = store.clone();
            let name = name.clone();
            let account =
                tokio::task::spawn_blocking(move || Account::capture(&store, &name)).await??;
            ensure!(
                !accounts.iter().any(|a| a.workspace == account.workspace),
                "Choose one Linear account per organization"
            );
            accounts.push(account);
        }
        Ok(Self {
            accounts,
            slots: tokio::sync::Semaphore::new(2),
        })
    }

    pub fn query(&self, store: &Store, method: &str, params: &Value) -> Result<Value, Fault> {
        if self.accounts.is_empty() {
            return Err(DENIED);
        }
        let p = params.as_object().ok_or(INVALID)?;
        let list = method == "linear.listCustomViews";
        let show = method == "linear.getCustomView";
        for k in p.keys() {
            if !match k.as_str() {
                "workspaceId" => p[k]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 128),
                "force" => p[k].is_boolean(),
                "model" => list || show,
                "viewId" => !list,
                "limit" => !show && p[k].is_number(),
                _ => false,
            } {
                return Err(INVALID);
            }
        }
        let model = if list || show {
            p.get("model")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "issue" | "project"))
                .ok_or(INVALID)?
        } else {
            ""
        };
        let limit = params["limit"]
            .as_f64()
            .unwrap_or(20.)
            .clamp(1., 216.)
            .floor() as usize;
        let id = if list {
            ""
        } else {
            params["viewId"]
                .as_str()
                .map(str::trim)
                .filter(|id| uuid::Uuid::parse_str(id).is_ok())
                .ok_or(INVALID)?
        };
        let op = match method {
            "linear.listCustomViews" => Read::List { model, limit },
            "linear.getCustomView" => Read::View { id, model },
            "linear.listCustomViewIssues" => Read::Issues { id, limit },
            "linear.listCustomViewProjects" => Read::Projects { id, limit },
            _ => return Err(INVALID),
        };
        let workspace = params["workspaceId"].as_str().map(str::trim);
        if !list && (workspace.is_none() || workspace == Some("all")) {
            return Err(INVALID);
        }
        let default = if workspace.is_none() && self.accounts.len() > 1 {
            store
                .accounts()
                .map_err(|_| DENIED)?
                .get(&Service::Linear)
                .and_then(|a| a.selected.clone())
        } else {
            None
        };
        let _slot = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear views are currently busy"))?;
        let read = |a: &Account| {
            a.read(store, op).map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => DENIED,
                io::ErrorKind::FileTooLarge => TOO_LARGE,
                _ => (
                    "linear_unavailable",
                    "Could not read the selected Linear view",
                ),
            })
        };
        if workspace != Some("all") {
            let a = self
                .accounts
                .iter()
                .find(|a| match workspace {
                    Some(id) => id == a.workspace,
                    None => self.accounts.len() == 1 || default.as_deref() == Some(a.name.as_str()),
                })
                .ok_or(DENIED)?;
            return bounded(read(a)?);
        }
        let mut items = vec![];
        let mut errors = vec![];
        let mut more = false;
        let mut size = 0;
        let mut queried = vec![];
        for a in &self.accounts {
            if a.check(store).is_err() {
                continue;
            }
            match read(a) {
                Ok(mut result) => {
                    size += result.to_string().len();
                    if size > 3 * 1024 * 1024 {
                        return Err(TOO_LARGE);
                    }
                    more |= result["hasMore"] == true;
                    items.append(result["items"].as_array_mut().ok_or(INVALID)?);
                }
                Err(e) if e == DENIED => continue,
                Err(_) => {
                    errors.push(json!({
                        "workspaceId": a.workspace, "workspaceName": a.label,
                        "type": "unknown", "message": "Could not read the selected Linear workspace"
                    }));
                }
            }
            queried.push(a);
        }
        // An account can be revoked while another account's request is in flight.
        for a in queried {
            a.check(store).map_err(|_| DENIED)?;
        }
        let mut result = json!({"items":items,"hasMore":more});
        if !errors.is_empty() {
            result["errors"] = json!(errors);
        }
        bounded(result)
    }
}
const TOO_LARGE: Fault = ("result_too_large", "Reduce the Linear view limit");
fn bounded(value: Value) -> Result<Value, Fault> {
    if value.to_string().len() > 3 * 1024 * 1024 {
        Err(TOO_LARGE)
    } else {
        Ok(value)
    }
}
