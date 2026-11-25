//! Explicit account-wide GitHub Project metadata discovery, independent of single-project grants.
use super::{DENIED, Fault, Grant, Grants, INVALID, github::binding};
use anyhow::{Result, ensure};
use ruca_workspace::{
    Store,
    github::{
        checks::details::RuntimeBinding,
        projects::{discovery::Viewer, views},
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) struct Accounts(Vec<Approved>);
struct Approved {
    checkout: Grant,
    binding: RuntimeBinding,
    viewer: Viewer,
    slots: tokio::sync::Semaphore,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    host: Option<String>,
}
impl Accounts {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub async fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            paths.len() <= 32,
            "Choose at most 32 GitHub discovery accounts"
        );
        if paths.is_empty() {
            return Ok(Self(Vec::new()));
        }
        let grants = Grants::open(store, paths, credentials)?;
        let store = store.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for checkout in grants.0 {
                let pin = binding(&checkout, &store).map_err(|_| {
                    anyhow::anyhow!("Choose a registered primary GitHub checkout for project discovery")
                })?;
                ensure!(
                    pin.has_project_account(),
                    "Select a named GitHub account for this checkout before sharing account-wide project discovery"
                );
                ensure!(
                    !out.iter().any(|a: &Approved| a.binding.project_host() == pin.project_host()),
                    "Choose only one discovery account on each GitHub instance"
                );
                let viewer = pin.project_picker_viewer()?;
                ensure!(
                    binding(&checkout, &store).is_ok_and(|v| v == pin),
                    "The selected GitHub account changed during approval"
                );
                out.push(Approved {
                    checkout,
                    binding: pin,
                    viewer,
                    slots: tokio::sync::Semaphore::new(2)
                });
            }
            Ok(Self(out))
        }).await?
    }
    pub fn query(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: Params = serde_json::from_value(params).map_err(|_| INVALID)?;
        let host = p.host.as_deref().filter(|s| !s.is_empty());
        let mut matches = self
            .0
            .iter()
            .filter(|a| host.is_none_or(|h| a.binding.matches_host(h)));
        let a = matches.next().ok_or(DENIED)?;
        if matches.next().is_some() {
            return Err(DENIED);
        }
        let _slot = a.slots.try_acquire().map_err(|_| {
            (
                "github_busy",
                "Project discovery is already busy on this account",
            )
        })?;
        let active = || binding(&a.checkout, store).is_ok_and(|v| v == a.binding);
        if !active() {
            return Err(DENIED);
        }
        let result = a.binding.discover_projects(&a.viewer, active);
        if !active() {
            return Err(DENIED);
        }
        Ok(result.unwrap_or_else(views::failure))
    }
}
