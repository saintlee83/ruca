//! An operator binds an authenticated publisher to exactly one source and public origin.
use crate::{
    Artifacts, COLS, Document, Metadata, PublicLink, PublicOrigin, bad, conflict, metadata,
    missing, slug, source_key, sql,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::io;
use uuid::Uuid;

pub struct Publication {
    db: Artifacts,
    source: String,
    registration: String,
    origin: PublicOrigin,
    seconds: u32,
    instance: Uuid,
    initial: Option<String>,
}
pub struct PublicationView {
    pub metadata: Option<Metadata>,
    pub link: Option<PublicLink>,
    pub condition: String,
}
pub enum PublicationAction<'a> {
    Publish(Document<'a>),
    Share(Document<'a>),
    Update(Document<'a>),
    Unshare,
    Delete(&'a str),
}

// The table tracks only source keys explicitly selected by an operator. SQLite triggers
// also observe simultaneous local owner changes, including writes made by older clients.
// An empty source after deletion has a different condition from its original empty state.
fn register_history(c: &Connection, scope: &[u8], source: &str) -> io::Result<bool> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS artifact_publish_history(scope BLOB NOT NULL,source TEXT NOT NULL,stamp BLOB NOT NULL,PRIMARY KEY(scope,source))").map_err(sql)?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS artifact_publish_items(scope BLOB NOT NULL,source TEXT NOT NULL,slug TEXT PRIMARY KEY)").map_err(sql)?;
    for (name, timing, target) in [
        (
            "doc_insert",
            "AFTER INSERT ON artifacts",
            "scope=NEW.scope AND source=NEW.source",
        ),
        (
            "doc_update",
            "AFTER UPDATE ON artifacts",
            "scope=OLD.scope AND source=OLD.source",
        ),
        (
            "link_insert",
            "AFTER INSERT ON artifact_public_links",
            "(scope,source)=(SELECT scope,source FROM artifacts WHERE slug=NEW.slug)",
        ),
        (
            "link_update",
            "AFTER UPDATE ON artifact_public_links",
            "(scope,source)=(SELECT scope,source FROM artifacts WHERE slug=NEW.slug)",
        ),
        (
            "link_delete",
            "AFTER DELETE ON artifact_public_links",
            "(scope,source)=(SELECT scope,source FROM artifacts WHERE slug=OLD.slug)",
        ),
    ] {
        let row = if name == "link_delete" || name == "doc_update" {
            "OLD"
        } else {
            "NEW"
        };
        let archived = format!(
            "(scope,source)=(SELECT scope,source FROM artifact_publish_items WHERE slug={row}.slug)"
        );
        c.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS artifact_publish_{name} {timing} BEGIN UPDATE artifact_publish_history SET stamp=randomblob(16) WHERE ({target}) OR {archived}; END;")).map_err(sql)?;
    }
    c.execute_batch("CREATE TRIGGER IF NOT EXISTS artifact_publish_retire AFTER UPDATE OF source ON artifacts WHEN NEW.source IS NULL BEGIN DELETE FROM artifact_publish_items WHERE slug=NEW.slug; END;").map_err(sql)?;
    let count=c.execute("INSERT OR IGNORE INTO artifact_publish_history(scope,source,stamp) VALUES(?1,?2,randomblob(16))",params![scope,source]).map_err(sql)?;
    Ok(count == 1)
}
impl Publication {
    pub fn open(
        db: Artifacts,
        source: &str,
        registration: &str,
        origin: PublicOrigin,
        seconds: u32,
    ) -> io::Result<Self> {
        source_key(source)?;
        slug(registration)?;
        if seconds == 0 {
            return Err(bad("Choose a positive public link lifetime"));
        }
        let mut conn = db.writer()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let first = register_history(&tx, &db.scope, source)?;
        let mut grant = Self {
            db,
            source: source.into(),
            registration: registration.into(),
            origin,
            seconds,
            instance: Uuid::new_v4(),
            initial: None,
        };
        let initial = grant.view(&tx, None)?.condition;
        if first {
            grant.initial = Some(initial);
        }
        tx.commit().map_err(sql)?;
        Ok(grant)
    }
    fn view(&self, c: &Connection, selected: Option<&str>) -> io::Result<PublicationView> {
        let stamp: Vec<u8> = c
            .query_row(
                "SELECT stamp FROM artifact_publish_history WHERE scope=?1 AND source=?2",
                params![self.db.scope, self.source],
                |row| row.get(0),
            )
            .map_err(sql)?;
        let metadata = c
            .query_row(
                &format!("SELECT {COLS} FROM artifacts WHERE scope=?1 AND source=?2"),
                params![self.db.scope, self.source],
                metadata,
            )
            .optional()
            .map_err(sql)?;
        let metadata = if let Some(id) = selected {
            if metadata.as_ref().is_some_and(|m| m.slug == id) {
                metadata
            } else {
                let allowed:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM artifact_publish_items WHERE scope=?1 AND source=?2 AND slug=?3)",params![self.db.scope,self.source,id],|r|r.get(0)).map_err(sql)?;
                if !allowed {
                    return Err(missing());
                }
                Some(self.db.get(c, id)?)
            }
        } else {
            metadata
        };
        let link = match &metadata {
            Some(m) => self.db.shared_link_id_in(c, &m.slug, &self.registration)?,
            None => None,
        };
        if link.as_ref().is_some_and(|l| {
            l.share_url.rsplit_once("/a/").map(|(origin, _)| origin) != Some(self.origin.as_str())
        }) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The current public link uses a different origin",
            ));
        }
        let mut digest = Sha256::new();
        digest.update(self.instance.as_bytes());
        digest.update(stamp);
        if let Some(m) = &metadata {
            digest.update(m.slug.as_bytes());
            digest.update(m.revision.to_be_bytes());
        }
        if let Some(l) = &link {
            digest.update(l.share_id.as_bytes());
        }
        // Expiry changes visibility without a database write.
        digest.update([u8::from(link.is_some())]);
        Ok(PublicationView {
            metadata,
            link,
            condition: format!("{:x}", digest.finalize()),
        })
    }
    pub fn status(&self, selected: Option<&str>) -> io::Result<PublicationView> {
        let mut c = self.db.reader()?.ok_or_else(missing)?;
        let tx = c.transaction().map_err(sql)?;
        let result = self.view(&tx, selected)?;
        tx.commit().map_err(sql)?;
        Ok(result)
    }
    /// The document, public URL and returned receipt commit together. An unextended client
    /// can mutate only the state the operator approved when starting this host.
    pub fn apply(
        &self,
        action: PublicationAction<'_>,
        condition: Option<&str>,
        active: impl Fn() -> io::Result<()>,
    ) -> io::Result<(bool, PublicationView)> {
        let mut c = self.db.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        active()?;
        let selected = if let PublicationAction::Delete(id) = &action {
            Some(*id)
        } else {
            None
        };
        let prior = self.view(&tx, selected)?;
        if condition.or(self.initial.as_deref()) != Some(prior.condition.as_str()) {
            return Err(conflict());
        }
        let expects_link = matches!(
            action,
            PublicationAction::Publish(_)
                | PublicationAction::Share(_)
                | PublicationAction::Update(_)
        );
        let created = prior.link.is_none();
        let create_new = matches!(action, PublicationAction::Share(_))
            || (created && matches!(action, PublicationAction::Publish(_)));
        match action {
            PublicationAction::Unshare | PublicationAction::Delete(_) => {
                let m = prior.metadata.as_ref().ok_or_else(missing)?;
                match action {
                    PublicationAction::Unshare if prior.link.is_none() => return Err(missing()),
                    PublicationAction::Delete(id) if id != m.slug => return Err(missing()),
                    _ => (),
                }
                self.db.unpublish_in(&tx, &m.slug, m.revision)?;
            }
            PublicationAction::Update(_) if prior.link.is_none() => return Err(missing()),
            PublicationAction::Publish(doc)
            | PublicationAction::Share(doc)
            | PublicationAction::Update(doc) => {
                let m = match prior.metadata {
                    // Explicit share issues a fresh item. The old URL remains useful until expiry
                    // or an authorized deletion by slug. A BLOB source cannot collide with a
                    // client-supplied UTF-8 source key, even when its bytes spell the same slug.
                    Some(old) if create_new => {
                        tx.execute("INSERT INTO artifact_publish_items(scope,source,slug) VALUES(?1,?2,?3)",params![self.db.scope,self.source,old.slug]).map_err(sql)?;
                        tx.execute("UPDATE artifacts SET source=CAST(slug AS BLOB) WHERE scope=?1 AND slug=?2 AND source=?3",params![self.db.scope,old.slug,self.source]).map_err(sql)?;
                        self.db.publish_in(&tx, &self.source, &doc)?
                    }
                    Some(old) => self.db.update_in(&tx, &old.slug, old.revision, &doc)?,
                    None => self.db.publish_in(&tx, &self.source, &doc)?,
                };
                if create_new || created {
                    self.db.share_in(
                        &tx,
                        &m.slug,
                        m.revision,
                        &self.origin,
                        self.seconds,
                        &self.registration,
                    )?;
                }
            }
        }
        active()?;
        let result = self.view(&tx, None)?;
        if expects_link && result.link.is_none() {
            return Err(conflict());
        }
        tx.commit().map_err(sql)?;
        Ok((created, result))
    }
}
