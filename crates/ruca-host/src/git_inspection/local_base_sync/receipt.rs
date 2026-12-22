//! Serialize a single operation across hosts. Record the attempt durably
//! before Git receives "commit". Losing a worker can never authorize a rerun.
use super::{BAD, BUSY, DENIED, Fault, GitLock, Store};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use ruca_workspace::hook_inspection::source::refs;
use same_file::Handle;
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Write, path::PathBuf};
use uuid::Uuid;

#[derive(Serialize, Deserialize, PartialEq, Eq, Copy, Clone)]
pub(super) enum Phase {
    Prepared,
    Synced,
    Restoring,
    Restored,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub binding: [u8; 32],
    pub backup: String,
    pub witness: Uuid,
    pub phase: Phase,
    pub checked_out_after: bool,
}

pub(super) struct Journal {
    dir: Dir,
    path: PathBuf,
    binding: [u8; 32],
}

pub(super) struct Lease<'a> {
    journal: &'a Journal,
    owner: File,
}

impl Journal {
    pub(super) fn open(store: &Store, id: &str, binding: [u8; 32]) -> anyhow::Result<Self> {
        let root =
            ruca_sessions::owner_directory(&store.profile_dir().join("git-local-base-sync"))?;
        let name = super::hash(id.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let path = ruca_sessions::owner_directory(&root.join(name))?;
        let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
        let permission = serde_json::to_vec(&binding)?;
        if !dir.try_exists("owner.lock")? {
            crate::files::publish_new(
                &dir,
                "owner.lock",
                |mut file| file.write_all(&permission),
                || Ok(()),
            )
            .map_err(|_| anyhow::anyhow!("Cannot reserve this local base operation"))?;
        }
        Ok(Self { dir, path, binding })
    }
    pub(super) fn lock(&self) -> Result<Lease<'_>, Fault> {
        let owner = refs::ref_file(&self.dir, "owner.lock", 512)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        if serde_json::from_str::<[u8; 32]>(&owner).map_err(|_| DENIED)? != self.binding {
            return Err(DENIED);
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).follow(FollowSymlinks::No);
        let file = self
            .dir
            .open_with("owner.lock", &opts)
            .map_err(|_| DENIED)?;
        let meta = file.metadata().map_err(|_| DENIED)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(DENIED);
        }
        let owner = file.into_std();
        owner.try_lock().map_err(|_| BUSY)?;
        let lease = Lease {
            journal: self,
            owner,
        };
        lease.check()?;
        Ok(lease)
    }
}

impl Lease<'_> {
    fn check(&self) -> Result<(), Fault> {
        let j = self.journal;
        if Handle::from_path(&j.path).map_err(|_| DENIED)?
            != crate::git_inspection::branch_create::dir_id(&j.dir)?
            || Handle::from_file(self.owner.try_clone().map_err(|_| BAD)?).map_err(|_| BAD)?
                != Handle::from_file(
                    crate::files::single_regular(&j.dir, "owner.lock", false)?.into_std(),
                )
                .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        Ok(())
    }
    pub(super) fn read(&self) -> Result<Option<Receipt>, Fault> {
        self.check()?;
        let load = |name: &str| -> Result<Option<Receipt>, Fault> {
            refs::ref_file(&self.journal.dir, name, 4096)
                .map_err(|_| DENIED)?
                .map(|text| serde_json::from_str(&text).map_err(|_| DENIED))
                .transpose()
        };
        let intent = load("intent.json")?;
        let current = load("receipt.json")?;
        let Some(intent) = intent else {
            return if current.is_some() {
                Err(DENIED)
            } else {
                Ok(None)
            };
        };
        if intent.binding != self.journal.binding || intent.phase != Phase::Prepared {
            return Err(DENIED);
        }
        // Loss of a final receipt cannot grant another mutation. The original
        // intent remains uncertain unless both refs and reflogs prove success.
        let Some(record) = current else {
            return Ok(Some(intent));
        };
        if record.binding != intent.binding
            || record.witness != intent.witness
            || record.backup != intent.backup
        {
            return Err(DENIED);
        }
        Ok(Some(record))
    }
    pub(super) fn refusal(&self) -> Result<Option<Fault>, Fault> {
        let reason = refs::ref_file(&self.journal.dir, "refused", 64).map_err(|_| DENIED)?;
        reason
            .map(|reason| {
                [
                    super::CHECKED_OUT,
                    super::CHANGED,
                    super::INELIGIBLE,
                    super::UNVERIFIABLE,
                ]
                .into_iter()
                .find(|f| f.0 == reason)
                .ok_or(DENIED)
            })
            .transpose()
    }

    // A lost refusal is still the result of this Sync. A later approval
    // uses a new ID instead of turning a retry into a fresh mutation.
    pub(super) fn refuse(&self, error: Fault) -> Result<(), Fault> {
        self.check()?;
        let dir = &self.journal.dir;
        crate::files::publish_new(
            dir,
            "refused",
            |mut file| file.write_all(error.0.as_bytes()),
            || self.check(),
        )?;
        #[cfg(unix)]
        dir.open(".").and_then(|f| f.sync_all()).map_err(|_| BAD)?;
        Ok(())
    }
    pub(super) fn prepare(&self, backup: String) -> Receipt {
        Receipt {
            binding: self.journal.binding,
            backup,
            witness: Uuid::new_v4(),
            phase: Phase::Prepared,
            checked_out_after: false,
        }
    }
    pub(super) fn save(&self, record: &Receipt) -> Result<(), Fault> {
        self.check()?;
        let dir = &self.journal.dir;
        let bytes = serde_json::to_vec(record).map_err(|_| BAD)?;
        if record.phase == Phase::Prepared {
            crate::files::publish_new(
                dir,
                "intent.json",
                |mut file| file.write_all(&bytes),
                || self.check(),
            )?;
        }
        let mut file = GitLock::acquire(dir, format!("{}.lock", Uuid::new_v4()), BUSY)?;
        file.file.write_all(&bytes).map_err(|_| BAD)?;
        file.file.sync_all().map_err(|_| BAD)?;
        self.check()?;
        file.publish("receipt.json")?;
        #[cfg(unix)]
        dir.open(".").and_then(|f| f.sync_all()).map_err(|_| BAD)?;
        Ok(())
    }
}
