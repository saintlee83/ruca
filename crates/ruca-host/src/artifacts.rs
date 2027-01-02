pub(super) mod mobile;
pub(super) mod publish;
use crate::{
    files,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::Result;
use ruca_artifacts::{Artifacts, MAX_CHUNK};
use ruca_workspace::{Project, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs::File, io, path::PathBuf};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    worktree: String,
    cursor: Option<String>,
    #[serde(default = "default_limit")]
    limit: u32,
}
fn default_limit() -> u32 {
    30
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Show {
    worktree: String,
    slug: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    worktree: String,
    slug: String,
    revision: u64,
    #[serde(default)]
    offset: u64,
    #[serde(default = "chunk")]
    length: u32,
}
fn chunk() -> u32 {
    MAX_CHUNK
}
fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::PermissionDenied => DENIED,
        io::ErrorKind::NotFound => ("not_found", "This artifact is unavailable"),
        io::ErrorKind::AlreadyExists => ("conflict", "The published artifact revision changed"),
        io::ErrorKind::InvalidInput => INVALID,
        _ => ("internal_error", "Could not read published artifacts"),
    }
}
// Both clients must retain the selected directory and the owner's project
// registration. Removing and adding the same directory retires old grants.
struct Folder {
    share: Share,
    project: Project,
    registration: String,
    db: Artifacts,
}

enum Selection {
    Runtime,
    ExistingLink,
}

impl Folder {
    fn open(store: &Store, share: Share, selection: Selection) -> Result<Self> {
        let project = store.get(&share.project)?;
        let registration = match store.repo_settings_registration(&project)? {
            Some(id) => id,
            None => match selection {
                Selection::Runtime => store.grant_repo_settings(&project)?,
                Selection::ExistingLink => {
                    anyhow::bail!("Choose a workspace with an active artifact link")
                }
            },
        };
        let db = Artifacts::with_directory(store.profile_dir(), &share.path, share.directory())?;
        Ok(Self {
            share,
            project,
            registration,
            db,
        })
    }

    fn active(&self, store: &Store) -> Result<(), Fault> {
        files::check_root(&self.share)?;
        self.share.active(store)?;
        if !store
            .repo_settings_grant_active(&self.project, &self.registration)
            .map_err(|_| DENIED)?
            || !self
                .db
                .directory_is_current(&self.share.path)
                .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        Ok(())
    }

    // The catalog lock is shared by all projects in this profile. Check every
    // selected path under the same lock, including archived linked checkouts.
    // Run the slower Git membership checks before acquiring it.
    fn hold<'a>(
        store: &Store,
        folders: impl IntoIterator<Item = &'a Self>,
    ) -> Result<Option<File>, Fault> {
        let mut items = folders.into_iter();
        let Some(first) = items.next() else {
            return Ok(None);
        };
        let guard = store
            .hold_repo_settings_grant(&first.project, &first.registration)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let archived = store.archived_paths().map_err(|_| DENIED)?;
        if archived.contains(&first.share.path) {
            return Err(DENIED);
        }
        let mut held =
            std::collections::BTreeSet::from([(&first.project.path, &first.registration)]);
        for folder in items {
            if archived.contains(&folder.share.path)
                || (held.insert((&folder.project.path, &folder.registration))
                    && !store
                        .repo_settings_grant_active(&folder.project, &folder.registration)
                        .map_err(|_| DENIED)?)
            {
                return Err(DENIED);
            }
        }
        Ok(Some(guard))
    }
}

enum Response {
    List(ruca_artifacts::Page),
    Show(ruca_artifacts::Metadata),
    Read(ruca_artifacts::Chunk),
}

impl Response {
    fn checked(self, db: &Artifacts) -> io::Result<Value> {
        match self {
            Self::List(page) => {
                db.confirm_revisions(page.artifacts.iter().map(|v| (v.slug.as_str(), v.revision)))?;
                Ok(json!({"page":page}))
            }
            Self::Show(artifact) => {
                db.confirm_revisions([(artifact.slug.as_str(), artifact.revision)])?;
                Ok(json!({"artifact":artifact}))
            }
            Self::Read(chunk) => {
                db.confirm_revisions([(chunk.slug.as_str(), chunk.revision)])?;
                Ok(json!({"chunk":chunk}))
            }
        }
    }
}

pub(super) struct Grants(Vec<Folder>);

impl Grants {
    pub(super) fn open(store: &Store, paths: &[PathBuf]) -> Result<Self> {
        Shares::open(store, paths)?
            .0
            .into_iter()
            .map(|s| Folder::open(store, s, Selection::Runtime))
            .collect::<Result<_>>()
            .map(Self)
    }

    fn data(
        &self,
        store: &Store,
        selector: &str,
        read: impl FnOnce(&Artifacts) -> io::Result<Response>,
    ) -> Result<Value, Fault> {
        let folder = self
            .0
            .iter()
            .find(|f| f.share.matches(selector))
            .ok_or(DENIED)?;
        folder.active(store)?;
        let data = read(&folder.db).map_err(fault)?;
        folder.active(store)?;
        let _guard = Folder::hold(store, [folder])?;
        data.checked(&folder.db).map_err(fault)
    }

    pub(super) fn dispatch(
        &self,
        store: &Store,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        match method {
            "artifacts.list" => {
                let p: List = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
                self.data(store, &p.worktree, |db| {
                    db.list(p.cursor.as_deref(), p.limit).map(Response::List)
                })
            }
            "artifacts.show" => {
                let p: Show = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
                self.data(store, &p.worktree, |db| {
                    db.show(&p.slug).map(Response::Show)
                })
            }
            "artifacts.readChunk" => {
                let p: Read = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
                self.data(store, &p.worktree, |db| {
                    db.read(&p.slug, p.revision, p.offset, p.length)
                        .map(Response::Read)
                })
            }
            _ => Err(DENIED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_checkout_archived_after_the_scan_blocks_the_entire_response() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let repo = root.join("repo");
        std::fs::create_dir(&repo)?;
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "base"],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join("empty"))
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_CONFIG_COUNT")
                .env_remove("GIT_CONFIG_PARAMETERS")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()?;
            assert!(output.status.success(), "{output:?}");
        }
        let store = Store::new(root.join("profile"));
        let project = store.add(&repo)?;
        let topic = store.create_worktree(&project, "topic", None)?;
        let grants = Grants::open(&store, &[repo, topic.path.clone()])?;
        for folder in &grants.0 {
            folder.active(&store).unwrap();
        }
        // Simulate a catalog change while a different folder was being read.
        store.set_archived(&project, &topic.path, true)?;
        assert!(Folder::hold(&store, &grants.0[..1]).is_ok());
        assert_eq!(Folder::hold(&store, &grants.0).unwrap_err(), DENIED);
        assert_eq!(Folder::hold(&store, &grants.0[1..]).unwrap_err(), DENIED);
        store.set_archived(&project, &topic.path, false)?;
        assert!(Folder::hold(&store, &grants.0).is_ok());
        Ok(())
    }
}
