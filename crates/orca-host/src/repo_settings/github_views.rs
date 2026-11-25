//! An individual GitHub Project v2 can span many repositories. Its grant names the project explicitly.
use super::{DENIED, Fault, Grant, Grants, INVALID, github::binding};
use anyhow::{Context, Result, ensure};
use orca_workspace::{
    Store,
    github::{
        checks::details::RuntimeBinding,
        projects::views::{self, Identity, Request},
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) struct Projects(Vec<Approved>);
struct Approved {
    checkout: Grant,
    binding: RuntimeBinding,
    key: Request,
    identity: Identity,
    slots: tokio::sync::Semaphore,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Views {
    owner: String,
    owner_type: String,
    project_number: u32,
    host: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolve {
    input: String,
    host: Option<String>,
}
impl Projects {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub async fn open(
        store: &Store,
        values: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        Self::open_grants(store, values, credentials, false).await
    }
    pub async fn for_edits(
        store: &Store,
        values: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        Self::open_grants(store, values, credentials, true).await
    }
    async fn open_grants(
        store: &Store,
        values: &[PathBuf],
        credentials: &[Option<&Path>],
        edit: bool,
    ) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(4) && values.len() <= 4 * 64,
            "Choose at most 64 individual GitHub Projects"
        );
        let mut requests = Vec::new();
        for group in values.chunks_exact(4) {
            let mut checkouts = Grants::open(store, &group[..1], credentials)?;
            let checkout = checkouts
                .0
                .pop()
                .context("Choose a registered primary checkout")?;
            let pin = binding(&checkout, store).map_err(|_| {
                anyhow::anyhow!("Choose a registered checkout on the selected GitHub instance")
            })?;
            let key = Request::list(
                group[2].to_str().unwrap_or(""),
                group[1].to_str().unwrap_or(""),
                group[3].to_str().and_then(|s| s.parse().ok()).unwrap_or(0),
                Some(pin.project_host()),
            )?;
            requests.push((checkout, pin, key));
        }
        if requests.is_empty() {
            return Ok(Self(Vec::new()));
        }
        let store = store.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for (checkout, pin, key) in requests {
                ensure!(
                    !out.iter().any(|a: &Approved| key.matches(&a.key)),
                    "Choose a single account and checkout for each shared GitHub Project"
                );
                let identity = if edit {
                    ensure!(
                        pin.has_project_account(),
                        "Select a named GitHub account before approving field edits"
                    );
                    pin.project_field_identity(&key)?
                } else {
                    pin.project_view_identity(&key)?
                };
                ensure!(
                    binding(&checkout, &store).is_ok_and(|active| active == pin),
                    "The selected GitHub checkout or account changed during approval"
                );
                out.push(Approved {
                    checkout,
                    binding: pin,
                    key,
                    identity,
                    slots: tokio::sync::Semaphore::new(if edit { 1 } else { 2 }),
                });
            }
            Ok(Self(out))
        })
        .await?
    }
    pub fn edit(&self, store: &Store, method: &str, mut params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let value = if method == "github.project.updateItemField" {
            let raw = params
                .as_object_mut()
                .and_then(|m| m.remove("value"))
                .ok_or(INVALID)?;
            let typed = serde_json::from_value::<views::fields::MutationValue>(raw);
            let Ok(typed) = typed else {
                return Ok(
                    serde_json::json!({"ok":false,"error":{"type":"validation_error","message":"Invalid GitHub project field value."}}),
                );
            };
            match typed.checked() {
                Ok(v) => Some(v),
                Err(e) => return Ok(views::failure(e)),
            }
        } else {
            None
        };
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Cell {
            project_id: String,
            item_id: String,
            field_id: String,
            host: Option<String>,
        }
        let p: Cell = serde_json::from_value(params).map_err(|_| INVALID)?;
        let mut grants = self.0.iter().filter(|g| {
            g.identity.project_id() == p.project_id
                && p.host
                    .as_deref()
                    .filter(|h| !h.is_empty())
                    .is_none_or(|host| g.binding.matches_host(host))
        });
        let g = grants.next().ok_or(DENIED)?;
        if grants.next().is_some() {
            return Err(DENIED);
        }
        let _slot = g
            .slots
            .try_acquire()
            .map_err(|_| ("github_busy", "The selected GitHub Project is busy"))?;
        let active = || binding(&g.checkout, store).is_ok_and(|now| now == g.binding);
        if !active() {
            return Err(DENIED);
        }
        let result = g.binding.edit_project_field(
            &g.key,
            &g.identity,
            &p.item_id,
            &p.field_id,
            value.as_ref(),
            active,
        );
        if !active() {
            return Err(DENIED);
        }
        Ok(result.unwrap_or_else(views::failure))
    }
    pub fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let mut params = params;
        let selector = if method == "github.project.viewTable" {
            Some(table_selector(&mut params)?)
        } else {
            None
        };
        let req = match method {
            "github.project.listViews" | "github.project.viewTable" => {
                let p: Views = serde_json::from_value(params).map_err(|_| INVALID)?;
                Request::list(&p.owner, &p.owner_type, p.project_number, p.host.as_deref())
            }
            "github.project.resolveRef" => {
                let p: Resolve = serde_json::from_value(params).map_err(|_| INVALID)?;
                Request::resolve(&p.input, p.host.as_deref())
            }
            _ => return Err(INVALID),
        };
        let req = match req {
            Ok(req) => req,
            Err(e) => return Ok(views::failure(e)),
        };
        let mut matches = self.0.iter().filter(|v| req.matches(&v.key));
        let grant = matches.next().ok_or(DENIED)?;
        if matches.next().is_some() {
            return Err(DENIED);
        }
        let _slot = grant
            .slots
            .try_acquire()
            .map_err(|_| ("github_busy", "The selected GitHub Project is busy"))?;
        let active = || binding(&grant.checkout, store).is_ok_and(|p| p == grant.binding);
        if !active() {
            return Err(DENIED);
        }
        let result =
            grant
                .binding
                .project_view_read(&req, &grant.identity, selector.as_ref(), active);
        if !active() {
            return Err(DENIED);
        }
        Ok(result.unwrap_or_else(views::failure))
    }
}

fn table_selector(params: &mut Value) -> Result<views::table::Selector, Fault> {
    let map = params.as_object_mut().ok_or(INVALID)?;
    let mut options = serde_json::Map::new();
    for k in ["viewId", "viewName", "queryOverride"] {
        // OptionalString in the original RPC drops empty strings and non-string values.
        if let Some(Value::String(s)) = map.remove(k)
            && !s.is_empty()
        {
            options.insert(k.to_owned(), s.into());
        }
    }
    if let Some(number) = map.remove("viewNumber") {
        if number.is_null() {
            return Err(INVALID);
        }
        options.insert("viewNumber".into(), number);
    }
    serde_json::from_value(Value::Object(options)).map_err(|_| INVALID)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn legacy_empty_query_keeps_saved_view_filter_but_explicit_whitespace_clears_it() {
        let mut original = json!({"owner":"Acme","projectNumber":7,"viewId":"","viewName":null,"queryOverride":""});
        let opts = table_selector(&mut original).unwrap();
        assert!(
            opts.view_id.is_none() && opts.view_name.is_none() && opts.query_override.is_none()
        );
        assert_eq!(original, json!({"owner":"Acme","projectNumber":7}));
        assert_eq!(
            table_selector(&mut json!({"queryOverride":" "}))
                .unwrap()
                .query_override
                .as_deref(),
            Some(" ")
        );
        assert!(table_selector(&mut json!({"viewNumber":null})).is_err());
    }
}
