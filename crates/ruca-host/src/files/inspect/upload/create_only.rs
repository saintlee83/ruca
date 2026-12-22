//! Authorization and publication for new binary files. The same no-replace
//! operation serves legacy create-only saves, inline creates and staged uploads.
use super::*;
use crate::{files::edit::bytes, shares::Shares};
use ruca_workspace::{Project, Store};
use std::collections::BTreeMap;

pub(crate) struct Registrations(BTreeMap<String, (Project, String)>);

impl Registrations {
    pub(crate) fn open(store: &Store, uploads: &Shares) -> anyhow::Result<Self> {
        let mut grants = BTreeMap::new();
        for share in &uploads.0 {
            let project = store.get(&share.project)?;
            let registration = match store.repo_settings_registration(&project)? {
                Some(existing) => existing,
                None => store.grant_repo_settings(&project)?,
            };
            grants.insert(share.id.clone(), (project, registration));
        }
        Ok(Self(grants))
    }

    pub(super) fn hold(&self, store: &Store, id: &str) -> Result<File, Fault> {
        let (project, registration) = self.0.get(id).ok_or(DENIED)?;
        store
            .hold_repo_settings_grant(project, registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)
    }
}

impl Upload {
    pub(super) fn verified_digest(&self, params: &Value) -> Result<String, Fault> {
        if self.received != self.size
            || self.file.metadata().map_err(|_| UNREADABLE)?.len() != self.size
        {
            return Err(INCOMPLETE);
        }
        let digest: String = self
            .hash
            .clone()
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if let Some(expected) = params.get("expectedSha256") {
            let expected = expected
                .as_str()
                .filter(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
                .ok_or(INVALID)?;
            if expected != digest {
                return Err(HASH);
            }
        }
        Ok(digest)
    }

    pub(super) fn create_new(&self, host: &Host, digest: &str) -> Result<Value, Fault> {
        if self.original.is_some() {
            return Err(create::creation_fault(io::ErrorKind::AlreadyExists.into()));
        }
        let share = host
            .uploads
            .0
            .iter()
            .find(|s| s.id == self.share_id)
            .ok_or(DENIED)?;
        let _guard = host
            .upload_registrations
            .hold(&host.store, &self.share_id)?;
        let names = parts(&self.path)?;
        if names.iter().any(|part| part.starts_with('.')) {
            return Err(DENIED);
        }
        let (leaf, parents) = names.split_last().ok_or(INVALID)?;
        let recheck = || scope(host, share, false)?.validate_dir(parents, &self.parent);
        recheck()?;
        let published = self.publish_bytes(leaf, digest, recheck)?;
        // The name might already have moved. A missing receipt must never
        // lead us to remove or replace an entry at that name.
        let confirmed = || -> Result<(), Fault> {
            recheck()?;
            let actual = super::super::single_file(&self.parent, leaf)?.into_std();
            if published != bytes::key(&actual).map_err(|_| UNREADABLE)?
                || actual.metadata().map_err(|_| UNREADABLE)?.len() != self.size
            {
                return Err(DENIED);
            }
            Ok(())
        };
        confirmed().map_err(|_| LOCATION_CHANGED)?;
        Ok(json!({"ok":true,"bytesWritten":self.size,"sha256":digest}))
    }

    pub(super) fn publish_bytes(
        &self,
        leaf: &str,
        digest: &str,
        recheck: impl FnOnce() -> Result<(), Fault>,
    ) -> Result<bytes::Key, Fault> {
        // Verify the contents of the anonymous stage as they reach the
        // synced publication inode. A short, extended or changed stage cannot
        // create the destination even if the accepted chunk count was correct.
        let mut published = None;
        let mut corrupt = false;
        let outcome = create::publish(
            &self.parent,
            leaf,
            |file| {
                let copy =
                    super::super::transfer::snapshot_limit(&self.file, file, false, self.size)?;
                if !copy.matches(&format!("sha256:{digest}")) {
                    corrupt = true;
                    return Err(io::Error::other("Staged bytes changed"));
                }
                published = Some(bytes::key(file)?);
                Ok(())
            },
            recheck,
        );
        if corrupt {
            return Err(HASH);
        }
        outcome?;
        published.ok_or(LOCATION_CHANGED)
    }
}
