//! Move an existing registration to a fixed address without granting a connection to the new location.
use super::add::{checked_path, credential};
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use ruca_remote::ssh::editable_fields;
use ruca_workspace::{SshAddressMove, Store};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub struct Moves(BTreeMap<String, SshAddressMove>);
impl Moves {
    pub fn open<'a>(
        store: &Store,
        args: &[String],
        outputs: &[Option<&Path>],
        readable: impl Iterator<Item = &'a PathBuf>,
    ) -> Result<Self> {
        let mut all = BTreeMap::new();
        if args.is_empty() {
            return Ok(Self(all));
        }
        ensure!(
            args.len().is_multiple_of(2) && args.len() <= 16,
            "Choose up to eight SSH registration ID and new address pairs"
        );
        let roots = readable
            .map(same_file::Handle::from_path)
            .collect::<std::io::Result<Vec<_>>>()?;
        for pair in args.chunks_exact(2) {
            let (id, address) = (&pair[0], &pair[1]);
            ensure!(
                !all.contains_key(id) && editable_fields(address, id).is_some(),
                "Choose each registration once and a valid SSH address"
            );
            let saved = store.pin_ssh_environment(id)?;
            let file = checked_path(&saved.1.pairing_file, outputs, &roots)?;
            let (key, hash) = credential(&file)?;
            ensure!(
                key == saved.1.host_key,
                "The saved runtime credential does not match its pinned key"
            );
            all.insert(
                id.clone(),
                SshAddressMove::new(id.clone(), saved, address.clone(), hash)?,
            );
        }
        Ok(Self(all))
    }
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn credentials(&self) -> impl Iterator<Item = &Path> {
        self.0
            .values()
            .map(|g| g.destination().pairing_file.as_path())
    }
    fn target(&self, params: &Value) -> Option<(&SshAddressMove, Value)> {
        if params.as_object()?.len() != 2 {
            return None;
        }
        let grant = self.0.get(params["targetId"].as_str()?)?;
        let input = &params["target"];
        Some((
            grant,
            super::exact_editable(
                input,
                grant.destination().ssh.as_deref()?,
                input["label"].as_str()?,
            )?,
        ))
    }
    pub fn matches(&self, params: &Value) -> bool {
        self.target(params).is_some()
    }
    /// None denotes a different label on a verified registration. A separate owner grant may allow it.
    pub fn apply(&self, store: &Store, params: &Value) -> Result<Option<Value>, Fault> {
        if params.as_object().is_none_or(|p| p.len() != 2) {
            return Err(INVALID);
        }
        let (grant, mut target) = self.target(params).ok_or(DENIED)?;
        let id = params["targetId"].as_str().ok_or(INVALID)?;
        let label = target["label"].as_str().ok_or(INVALID)?;
        let (key, hash) = credential(&grant.destination().pairing_file).map_err(|_| DENIED)?;
        if key != grant.destination().host_key {
            return Err(DENIED);
        }
        match store.apply_ssh_move(grant, label, &hash) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => return Ok(None),
            Err(_) => return Err(DENIED),
        }
        target["id"] = id.into();
        target["source"] = "manual".into();
        target["connected"] = false.into();
        Ok(Some(json!({"target":target})))
    }
}
