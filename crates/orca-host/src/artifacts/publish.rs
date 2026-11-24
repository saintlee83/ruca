use crate::{
    files,
    shares::{DENIED, Fault, INVALID, Share, Shares},
};
use anyhow::{Context, Result, ensure};
use orca_artifacts::{
    Artifacts, Document, PublicOrigin, Publication, PublicationAction, PublicationView,
};
use orca_workspace::{Project, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) const WRITE: [&str; 3] = ["artifacts.publish", "artifacts.share", "artifacts.update"];
pub(crate) fn managed(method: &str) -> bool {
    WRITE.contains(&method)
        || matches!(
            method,
            "artifacts.getPublishedLink" | "artifacts.unshare" | "artifacts.delete"
        )
}
struct Grant {
    share: Share,
    project: Project,
    registration: String,
    source: String,
    publication: Publication,
}
impl Grant {
    fn active(&self, store: &Store) -> Result<(), Fault> {
        files::check_root(&self.share)?;
        self.share.active(store)?;
        if !store
            .repo_settings_grant_active(&self.project, &self.registration)
            .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        Ok(())
    }
}
pub(crate) struct Grants(Vec<Grant>);
impl Grants {
    pub(crate) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            args.len().is_multiple_of(4) && args.len() <= 4 * 32,
            "Choose up to 32 artifact publishing grants"
        );
        let mut grants = Vec::<Grant>::new();
        for fields in args.chunks_exact(4) {
            let [path, source, origin, seconds] = fields else {
                unreachable!()
            };
            ensure!(
                !grants.iter().any(|g| g.source == *source),
                "Each publisher source key must be unique on this host"
            );
            let origin = PublicOrigin::parse(origin)?;
            let seconds = seconds
                .parse::<u32>()
                .context("Choose a positive link lifetime in seconds")?;
            let shares = Shares::open(store, &[PathBuf::from(path)])?;
            files::validate_edits(&shares.0, store, credentials)?;
            let share = shares
                .0
                .into_iter()
                .next()
                .context("Choose one registered artifact worktree")?;
            let project = store.get(&share.project)?;
            let registration = store.grant_repo_settings(&project)?;
            let publication = Publication::open(
                Artifacts::with_directory(store.profile_dir(), &share.path, share.directory())?,
                source,
                &registration,
                origin,
                seconds,
            )?;
            grants.push(Grant {
                share,
                project,
                registration,
                source: source.clone(),
                publication,
            });
        }
        Ok(Self(grants))
    }
    pub(crate) fn dispatch(
        &self,
        store: &Store,
        method: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: Request = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        let write = WRITE.contains(&method);
        if !p.shape(method, write)
            || (write && serde_json::to_vec(params).map_err(|_| INVALID)?.len() > 800 * 1024)
        {
            return Err(INVALID);
        }
        let mut eligible = self.0.iter().filter(|g| {
            p.worktree.as_ref().is_none_or(|w| g.share.matches(w))
                && p.source_key.as_ref().is_none_or(|k| k == &g.source)
        });
        let grant = if method == "artifacts.delete"
            && let Some(id) = p.id.as_deref()
        {
            eligible.find(|g| {
                g.active(store).is_ok()
                    && g.publication
                        .status(Some(id))
                        .ok()
                        .and_then(|v| v.metadata)
                        .is_some_and(|m| m.slug == id)
            })
        } else {
            eligible.next()
        }
        .ok_or(DENIED)?;
        grant.active(store)?;
        let (created, v) = if method == "artifacts.getPublishedLink" {
            (
                false,
                grant
                    .publication
                    .status(p.id.as_deref())
                    .map_err(super::fault)?,
            )
        } else {
            let action = match method {
                "artifacts.publish" => PublicationAction::Publish(p.doc()?),
                "artifacts.share" => PublicationAction::Share(p.doc()?),
                "artifacts.update" => PublicationAction::Update(p.doc()?),
                "artifacts.unshare" => PublicationAction::Unshare,
                "artifacts.delete" => PublicationAction::Delete(p.id.as_deref().ok_or(INVALID)?),
                _ => return Err(DENIED),
            };
            grant
                .publication
                .apply(action, p.if_match.as_deref(), || {
                    grant
                        .active(store)
                        .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))
                })
                .map_err(super::fault)?
        };
        grant.active(store)?;
        reply(method, created, v)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Request {
    worktree: Option<String>,
    source_key: Option<String>,
    id: Option<String>,
    if_match: Option<String>,
    content: Option<String>,
    content_type: Option<String>,
    file_name: Option<String>,
    title: Option<String>,
}
impl Request {
    fn shape(&self, method: &str, write: bool) -> bool {
        if self
            .if_match
            .as_ref()
            .is_some_and(|c| c.len() != 64 || !c.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return false;
        }
        let delete = method == "artifacts.delete";
        (delete && self.id.is_some()
            || method == "artifacts.getPublishedLink"
            || !delete && self.id.is_none())
            && (delete || self.source_key.is_some())
            && (write
                || (self.content.is_none()
                    && self.content_type.is_none()
                    && self.file_name.is_none()
                    && self.title.is_none()))
            && (method != "artifacts.getPublishedLink" || self.if_match.is_none())
    }
    fn doc(&self) -> Result<Document<'_>, Fault> {
        Ok(Document {
            filename: self.file_name.as_deref().ok_or(INVALID)?,
            mime: self.content_type.as_deref().ok_or(INVALID)?,
            content: self.content.as_deref().ok_or(INVALID)?,
            title: self.title.as_deref(),
        })
    }
}
fn reply(method: &str, created: bool, v: PublicationView) -> Result<Value, Fault> {
    let receipt = json!({"ifMatch":v.condition,"slug":v.metadata.as_ref().map(|m|&m.slug),"revision":v.metadata.as_ref().map(|m|m.revision),"shareId":v.link.as_ref().map(|l|&l.share_id)});
    let mut result = json!({"status":"ok","rucaPublication":receipt});
    if method == "artifacts.getPublishedLink" {
        result["value"] = v
            .link
            .map_or(Value::Null, |link| json!({"shareUrl":link.share_url}));
    } else if WRITE.contains(&method) {
        let m = v.metadata.ok_or(super::INVALID)?;
        let l = v.link.ok_or(super::INVALID)?;
        let item = json!({"shareUrl":l.share_url,"artifact":{"version":1,"slug":m.slug,"title":m.title,"originalFileName":m.file_name,"sourceContentType":m.content_type,"renderedContentType":"text/html","createdAt":m.created_at,"updatedAt":m.updated_at,"expiresAt":l.expires_at,"byteSize":m.byte_size,"deletedAt":null}});
        result["value"] = if method == "artifacts.publish" {
            json!({"change":if created{"created"}else{"updated"},"item":item})
        } else {
            item
        };
    }
    Ok(result)
}
