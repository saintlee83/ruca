//! Host-selected pairs of registered folders and attached Git checkouts.
//! Each permission is independent of ordinary Git and file sharing.
mod diff;
mod review;

use super::{Answer, BAD, DENIED, Fault, INVALID, LARGE, Pinned, Share, identity, path};
use crate::{files, shares::guard_wsl};
use anyhow::{Result, ensure};
use ring::hmac;
use ruca_workspace::{
    Project, ProjectKind, Store, canonical_path,
    folders::{AttachedWorktree, FolderRegistration},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const CHANGED: Fault = (
    "task_folder_changed",
    "This member changed. Refresh the folder status before reading the diff.",
);
const STATUS: &str = "git.taskFolderStatus";
const DIFF: &str = "git.taskFolderMemberDiff";

pub(crate) struct Grants {
    members: Vec<Member>,
    key: hmac::Key,
    slot: Mutex<()>,
}

struct Member {
    owner: Project,
    folder: Share,
    registration: FolderRegistration,
    folder_generation: String,
    attachment: AttachedWorktree,
    member_generation: String,
    pin: Pinned,
    protected: Vec<Handle>,
    status: bool,
    diff: bool,
}

fn directory(input: &Path) -> Result<PathBuf> {
    let input = std::path::absolute(input)?;
    guard_wsl(&input).map_err(|_| anyhow::anyhow!("Start the selected WSL distribution first"))?;
    ensure!(
        input.symlink_metadata()?.is_dir(),
        "Select a real directory"
    );
    let path = canonical_path(&input)?;
    ensure!(
        path.to_str()
            .is_some_and(|s| s.len() <= 4096 && !s.chars().any(char::is_control)),
        "Select a folder and member with short UTF-8 paths"
    );
    Ok(path)
}

impl Member {
    fn open(
        store: &Store,
        folder_path: &Path,
        checkout: &Path,
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let folder = Share::primary(store, folder_path)?;
        let owner = store.get(&folder.path)?;
        ensure!(
            owner.kind == ProjectKind::Folder,
            "Select a registered folder workspace"
        );
        let registration = store.folder_registration(&owner.path)?;
        let attachment = store.attached_worktree(&registration, checkout)?;
        let share = Share::open(
            checkout.to_owned(),
            checkout.to_owned(),
            attachment.project.clone(),
        )?;
        files::validate_edits(std::slice::from_ref(&folder), store, credentials)?;
        let protected = files::validate_edits(std::slice::from_ref(&share), store, credentials)?;
        let pin = Pinned::open(share)?;
        let folder_generation = store.grant_repo_settings(&owner)?;
        let member_generation = store.grant_repo_settings(&attachment.project)?;
        let member = Self {
            owner,
            folder,
            registration,
            attachment,
            pin,
            protected,
            folder_generation,
            member_generation,
            status: false,
            diff: false,
        };
        member
            .current(store)
            .map_err(|_| anyhow::anyhow!("The selected folder or checkout changed"))?;
        Ok(member)
    }
    fn matches(&self, selector: &str) -> bool {
        self.folder.matches(selector)
            || selector.strip_prefix("id:").unwrap_or(selector)
                == self.registration.folder_workspace_id
    }
    fn current(&self, store: &Store) -> Result<Vec<PathBuf>, Fault> {
        if !store
            .repo_settings_grant_active(&self.owner, &self.folder_generation)
            .map_err(|_| DENIED)?
            || !store
                .repo_settings_grant_active(&self.attachment.project, &self.member_generation)
                .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        files::check_root(&self.folder)?;
        files::check_root(&self.pin.share)?;
        store
            .verify_attachment(&self.registration, &self.attachment)
            .map_err(|_| DENIED)?;
        self.pin.repository()?;
        Ok(self.pin.share.active(store)?.1)
    }
    fn describe(&self) -> Value {
        let root = &self.pin.share.path;
        // Group members may live outside the folder. Use a display label
        // there instead of a path containing parent traversal.
        let relative = root
            .strip_prefix(&self.folder.path)
            .ok()
            .and_then(Path::to_str)
            .map(|s| s.replace('\\', "/"))
            .unwrap_or_else(|| self.attachment.project.name.clone());
        json!({"rootPath":root,"relativePath":relative,"displayName":self.attachment.name,
            "memberId":self.pin.share.id})
    }
}

impl Grants {
    pub(crate) fn open(
        store: &Store,
        statuses: &[PathBuf],
        diffs: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut members: Vec<Member> = Vec::new();
        for (pairs, status) in [(statuses, true), (diffs, false)] {
            ensure!(
                pairs.len().is_multiple_of(2) && pairs.len() <= 64,
                "Choose up to 32 folder and Git member pairs per permission"
            );
            for pair in pairs.chunks_exact(2) {
                let folder = directory(&pair[0])?;
                let checkout = directory(&pair[1])?;
                let index = match members
                    .iter()
                    .position(|m| m.folder.path == folder && m.pin.share.path == checkout)
                {
                    Some(index) => index,
                    None => {
                        members.push(Member::open(store, &folder, &checkout, credentials)?);
                        members.len() - 1
                    }
                };
                if status {
                    members[index].status = true
                } else {
                    members[index].diff = true
                }
            }
        }
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &ring::rand::SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("Could not initialize folder status tokens"))?;
        Ok(Self {
            members,
            key,
            slot: Mutex::new(()),
        })
    }
    pub(crate) fn status_enabled(&self) -> bool {
        self.members.iter().any(|m| m.status)
    }
    pub(crate) fn diff_enabled(&self) -> bool {
        self.members.iter().any(|m| m.diff)
    }
    pub(crate) fn query(&self, store: &Store, method: &str, p: &Value) -> Answer {
        let selector = p["worktree"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 8192)
            .ok_or(INVALID)?;
        let members: Vec<_> = self
            .members
            .iter()
            .filter(|m| {
                (method == STATUS && m.status || method == DIFF && m.diff) && m.matches(selector)
            })
            .collect();
        let first = members.first().ok_or(DENIED)?;
        if members.iter().any(|m| m.folder.path != first.folder.path) {
            return Err(DENIED);
        }
        let _slot = self
            .slot
            .try_lock()
            .map_err(|_| ("git_busy", "Another folder inspection is in progress"))?;
        let _guard = store
            .hold_repo_settings_grant(&first.owner, &first.folder_generation)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        if method == DIFF {
            let request = diff::Request::parse(p)?;
            // Never resolve a caller's path on disk. Match a host pin first.
            let member = members
                .iter()
                .find(|m| m.pin.share.path.to_str() == Some(request.member_root_path.as_str()))
                .ok_or(DENIED)?;
            let before = member.current(store)?;
            let result = member.diff(&before, &self.key, request)?;
            if before != member.current(store)? {
                return Err(DENIED);
            }
            return Ok(result);
        }
        if p.as_object().is_none_or(|fields| fields.len() != 1) {
            return Err(INVALID);
        }
        let mut rows = Vec::new();
        let mut count = 0;
        let mut size = 0;
        let mut checked = Vec::new();
        for member in &members {
            let before = member.current(store)?;
            let row = match member.review(&before, &self.key, None) {
                Ok(review) => review.row,
                Err(DENIED) => return Err(DENIED),
                Err(_) => {
                    let mut item = member.describe();
                    let error = json!({"branch":null, "upstream":null,"ahead":0,"behind":0,"changes":[],
                        "error":"The checkout changed or its status could not be reviewed within the limit."});
                    item.as_object_mut()
                        .ok_or(BAD)?
                        .extend(error.as_object().ok_or(BAD)?.clone());
                    item
                }
            };
            count += row["changes"].as_array().ok_or(BAD)?.len();
            size += serde_json::to_vec(&row).map_err(|_| BAD)?.len();
            if size > 1024 * 1024 - 8192 {
                return Err(LARGE);
            }
            checked.push(before);
            rows.push(row);
        }
        for (member, before) in members.iter().zip(checked) {
            if before != member.current(store)? {
                return Err(DENIED);
            }
        }
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| BAD)?
            .as_millis() as u64;
        Ok(
            json!({"workspaceRoot":first.folder.path,"repositories":rows,"totalChangedFiles":count,"scannedAt":at}),
        )
    }
}
