//! Owner-approved new registrations. Peers name an exact editable target and never supply a credential path.
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use orca_remote::{Offer, ssh::editable_fields};
use orca_workspace::{Environment, Store, canonical_path, repo_hooks::read_single_config};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

struct Grant {
    env: Environment,
    hash: Vec<u8>,
    registration: String,
}
pub struct Additions(BTreeMap<String, Grant>);
pub struct Pending(Vec<(String, Environment, Vec<u8>)>);

fn credential(path: &Path) -> Result<(String, Vec<u8>)> {
    let dir = Dir::open_ambient_dir(
        path.parent().context("Missing credential directory")?,
        cap_std::ambient_authority(),
    )?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Choose a UTF-8 runtime pairing filename")?;
    let text = Zeroizing::new(
        read_single_config(&dir, name, 129 * 1024)?
            .context("Choose a regular single-link runtime pairing file")?,
    );
    let key = Offer::read(text.as_bytes())?.pinned_host_key();
    Ok((key, digest(&SHA256, text.as_bytes()).as_ref().to_vec()))
}
impl Pending {
    pub fn open<'a>(
        args: &[OsString],
        outputs: &[Option<&Path>],
        raw_read_roots: impl Iterator<Item = &'a PathBuf>,
    ) -> Result<Self> {
        if args.is_empty() {
            return Ok(Self(Vec::new()));
        }
        ensure!(
            args.len().is_multiple_of(3) && args.len() <= 24,
            "Choose at most eight ID, SSH address and runtime pairing triples"
        );
        let roots = raw_read_roots
            .map(same_file::Handle::from_path)
            .collect::<std::io::Result<Vec<_>>>()?;
        let mut requested = Vec::new();
        for triple in args.chunks_exact(3) {
            let id = triple[0].to_str().context("Choose a UTF-8 target ID")?;
            let address = triple[1].to_str().context("Choose a valid SSH address")?;
            ensure!(
                !requested.iter().any(|(name, _, _)| name == id)
                    && editable_fields(address, id).is_some(),
                "Choose each SSH ID once with a valid SSH address"
            );
            let supplied = PathBuf::from(&triple[2]);
            ensure!(
                std::fs::symlink_metadata(&supplied)?.is_file(),
                "Choose a regular runtime pairing file"
            );
            let path = canonical_path(&supplied)?;
            for out in outputs.iter().flatten() {
                ensure!(
                    canonical_path(out).ok().as_ref() != Some(&path),
                    "Use a separate runtime credential for the SSH destination"
                );
            }
            for parent in path.ancestors().skip(1) {
                ensure!(
                    !roots.contains(&same_file::Handle::from_path(parent)?),
                    "Keep the SSH runtime pairing outside shared file and Git directories"
                );
            }
            let (host_key, hash) = credential(&path)?;
            requested.push((
                id.to_owned(),
                Environment {
                    pairing_file: path,
                    host_key,
                    ssh: Some(address.into()),
                },
                hash,
            ));
        }
        Ok(Self(requested))
    }
    pub fn credentials(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().map(|(_, env, _)| env.pairing_file.as_path())
    }
    pub fn activate(self, store: &Store) -> Result<Additions> {
        let reserved = store.reserve_ssh_adds(&self.0)?;
        Ok(Additions(
            self.0
                .into_iter()
                .zip(reserved)
                .map(|((id, env, hash), registration)| {
                    (
                        id,
                        Grant {
                            env,
                            hash,
                            registration,
                        },
                    )
                })
                .collect(),
        ))
    }
}
impl Additions {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn add(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if params.as_object().is_none_or(|p| p.len() != 1) {
            return Err(INVALID);
        }
        let input = &params["target"];
        let id = input["label"].as_str().ok_or(INVALID)?;
        let grant = self.0.get(id).ok_or(DENIED)?;
        let mut target =
            editable_fields(grant.env.ssh.as_deref().ok_or(DENIED)?, id).ok_or(DENIED)?;
        if input.get("allowRemoteCliControl").is_none() {
            target
                .as_object_mut()
                .unwrap()
                .remove("allowRemoteCliControl");
        }
        if *input != target {
            return Err(DENIED);
        }
        let (key, hash) = credential(&grant.env.pairing_file).map_err(|_| DENIED)?;
        if key != grant.env.host_key || hash != grant.hash {
            return Err(DENIED);
        }
        store
            .add_reserved_ssh(id, &grant.env, &hash, &grant.registration)
            .map_err(|_| DENIED)?;
        target["id"] = id.into();
        target["source"] = "manual".into();
        target["connected"] = false.into();
        target["allowRemoteCliControl"] = false.into();
        Ok(json!({"target":target,"repoReadoptions":[]}))
    }
}
