//! Public read tokens have a lifetime and registration independent of the paired artifact ID.
use super::{Artifacts, bad, conflict, slug, source_key, sql};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use url::{Host, Url};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicOrigin(String);
impl PublicOrigin {
    pub fn parse(s: &str) -> io::Result<Self> {
        let u = Url::parse(s).map_err(|_| bad("Supply an HTTPS origin or loopback HTTP origin"))?;
        let local = matches!(u.host(), Some(Host::Ipv4(ip)) if ip.is_loopback())
            || matches!(u.host(), Some(Host::Ipv6(ip)) if ip.is_loopback())
            || u.host_str() == Some("localhost");
        if u.host().is_none()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.path() != "/"
            || u.query().is_some()
            || u.fragment().is_some()
            || !(u.scheme() == "https" || (u.scheme() == "http" && local))
        {
            return Err(bad(
                "Supply an HTTPS origin or loopback HTTP origin without credentials, path, query or fragment",
            ));
        }
        Ok(Self(u.origin().ascii_serialization()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn matches_authority(&self, value: &str) -> bool {
        let scheme = self.0.split_once("://").unwrap().0;
        !value.contains(['/', '?', '#', '@', '\\'])
            && Self::parse(&format!("{scheme}://{value}")).is_ok_and(|u| u == *self)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicLink {
    pub share_url: String,
    pub share_id: String,
    pub expires_at: String,
    pub revision: u64,
}
pub struct PublicDocument {
    pub content_type: String,
    pub body: Vec<u8>,
}
fn now_ms() -> io::Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis()
        .try_into()
        .map_err(io::Error::other)
}

const SELECT_LINK:&str="SELECT l.origin || '/a/' || l.token, strftime('%Y-%m-%dT%H:%M:%fZ', l.expires_ms / 1000.0, 'unixepoch'), a.revision, l.token
    FROM artifact_public_links l JOIN artifacts a ON a.slug=l.slug
    WHERE a.scope=?1 AND a.source IS NOT NULL AND l.registration=?2 AND l.expires_ms>?3";

fn share_id(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}
fn link(r: &rusqlite::Row<'_>) -> rusqlite::Result<PublicLink> {
    Ok(PublicLink {
        share_url: r.get(0)?,
        share_id: share_id(&r.get::<_, String>(3)?),
        expires_at: r.get(1)?,
        revision: r.get(2)?,
    })
}

/// An owner-selected publication. All identifiers must still match when
/// preparing the response, even if the workspace scan took a long time.
pub struct LinkSelection<'a> {
    pub folder: &'a Artifacts,
    pub id: &'a str,
    pub registration: &'a str,
    pub share_id: &'a str,
}

impl Artifacts {
    /// A single read-only snapshot across all selected folders in one profile.
    /// Fail the whole page on a withdrawal. The caller holds the project
    /// registrations, so do not wait on a contended database.
    pub fn confirm_links(
        selections: &[LinkSelection<'_>],
    ) -> io::Result<Vec<(super::Metadata, PublicLink)>> {
        let Some(first) = selections.first() else {
            return Ok(Vec::new());
        };
        let mut db = first
            .folder
            .reader_with_timeout(std::time::Duration::ZERO)?
            .ok_or_else(super::missing)?;
        let tx = db.transaction().map_err(sql)?;
        selections
            .iter()
            .map(|s| {
                if s.folder.database != first.folder.database {
                    return Err(conflict());
                }
                let id = slug(s.id)?;
                let link = s
                    .folder
                    .shared_link_id_in(&tx, id, s.registration)?
                    .filter(|link| link.share_id == s.share_id)
                    .ok_or_else(super::missing)?;
                let meta = s.folder.get(&tx, id)?;
                Ok((meta, link))
            })
            .collect()
    }

    /// The long-lived HTTP server keeps the original directory open to detect path substitution.
    pub fn directory_is_current(&self, path: &Path) -> io::Result<bool> {
        Ok(std::fs::canonicalize(path)? == self.worktree
            && same_file::Handle::from_path(path)?
                == same_file::Handle::from_file(self.directory.try_clone()?)?)
    }
    fn link_reader(&self) -> io::Result<Option<Connection>> {
        let Some(c) = self.reader()? else {
            return Ok(None);
        };
        let present:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='artifact_public_links' AND type='table')",[],|r|r.get(0)).map_err(sql)?;
        Ok(present.then_some(c))
    }
    pub fn share(
        &self,
        id: &str,
        revision: u64,
        origin: &PublicOrigin,
        seconds: u32,
        registration: &str,
    ) -> io::Result<PublicLink> {
        let mut c = self.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let result = self.share_in(&tx, id, revision, origin, seconds, registration)?;
        tx.commit().map_err(sql)?;
        Ok(result)
    }
    pub(super) fn share_in(
        &self,
        tx: &Connection,
        id: &str,
        revision: u64,
        origin: &PublicOrigin,
        seconds: u32,
        registration: &str,
    ) -> io::Result<PublicLink> {
        if slug(registration).is_err() {
            return Err(bad("A current project registration is required"));
        }
        if seconds == 0 {
            return Err(bad("Supply a positive link lifetime in seconds"));
        }
        let id = slug(id)?;
        let actual = self.get(tx, id)?.revision;
        if revision != actual {
            return Err(conflict());
        }
        let now = now_ms()?;
        let live:Option<String>=tx.query_row("SELECT origin FROM artifact_public_links WHERE slug=?1 AND registration=?2 AND expires_ms>?3",params![id,registration,now],|r|r.get(0)).optional().map_err(sql)?;
        match live {
            Some(s) if s != origin.as_str() => {
                return Err(bad(
                    "Revoke the active public link before changing its origin",
                ));
            }
            Some(_) => (),
            None => {
                let end = now
                    .checked_add(i64::from(seconds) * 1000)
                    .ok_or_else(|| bad("Link lifetime is too long"))?;
                tx.execute("INSERT INTO artifact_public_links(slug,token,origin,registration,expires_ms) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(slug) DO UPDATE SET token=excluded.token,origin=excluded.origin,registration=excluded.registration,expires_ms=excluded.expires_ms",
                    params![id,Uuid::new_v4().to_string(),origin.as_str(),registration,end]).map_err(sql)?;
            }
        }
        let result = tx
            .query_row(
                &format!("{SELECT_LINK} AND a.slug=?4"),
                params![self.scope, registration, now, id],
                link,
            )
            .map_err(sql)?;
        Ok(result)
    }
    pub fn shared_link(&self, source: &str, registration: &str) -> io::Result<Option<PublicLink>> {
        let source = source_key(source)?;
        let Some(c) = self.link_reader()? else {
            return Ok(None);
        };
        self.shared_link_in(&c, source, registration)
    }
    pub(super) fn shared_link_in(
        &self,
        c: &Connection,
        source: &str,
        registration: &str,
    ) -> io::Result<Option<PublicLink>> {
        c.query_row(
            &format!("{SELECT_LINK} AND a.source=?4"),
            params![self.scope, registration, now_ms()?, source],
            link,
        )
        .optional()
        .map_err(sql)
    }
    pub(super) fn shared_link_id_in(
        &self,
        c: &Connection,
        id: &str,
        registration: &str,
    ) -> io::Result<Option<PublicLink>> {
        c.query_row(
            &format!("{SELECT_LINK} AND a.slug=?4"),
            params![self.scope, registration, now_ms()?, id],
            link,
        )
        .optional()
        .map_err(sql)
    }
    /// Read the current version and its unexpired publication from the same
    /// database snapshot. This never creates a sharing link.
    pub fn linked_revision(
        &self,
        id: &str,
        registration: &str,
    ) -> io::Result<Option<(super::Metadata, PublicLink)>> {
        let id = slug(id)?;
        let Some(mut db) = self.link_reader()? else {
            return Ok(None);
        };
        let tx = db.transaction().map_err(sql)?;
        let Some(link) = self.shared_link_id_in(&tx, id, registration)? else {
            return Ok(None);
        };
        let metadata = self.get(&tx, id)?;
        Ok(Some((metadata, link)))
    }

    pub fn unshare(
        &self,
        id: &str,
        revision: u64,
        expected_share: &str,
        registration: &str,
    ) -> io::Result<bool> {
        if expected_share.len() != 64
            || !expected_share
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad("Supply the share ID returned with the public link"));
        }
        let id = slug(id)?;
        let mut c = self.writer()?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let actual = self.get(&tx, id)?.revision;
        if revision != actual {
            return Err(conflict());
        }
        let token: Option<String> = tx
            .query_row(
                "SELECT token FROM artifact_public_links WHERE slug=?1 AND registration=?2",
                params![id, registration],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let count = match token {
            Some(token) if share_id(&token) == expected_share => tx
                .execute(
                    "DELETE FROM artifact_public_links WHERE slug=?1 AND token=?2",
                    params![id, token],
                )
                .map_err(sql)?,
            Some(_) => return Err(conflict()),
            None => 0,
        };
        tx.commit().map_err(sql)?;
        Ok(count == 1)
    }
    /// Validate the token before running the registered-worktree check, then recheck it in
    /// the statement that reads the current live revision. Revocation never serves a new request from a cache.
    pub fn public_document(
        &self,
        token: &str,
        origin: &PublicOrigin,
        registration: &str,
        active: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<Option<PublicDocument>> {
        if slug(token).is_err() {
            return Ok(None);
        }
        let Some(c) = self.link_reader()? else {
            return Ok(None);
        };
        let clause = " FROM artifact_public_links l JOIN artifacts a ON l.slug=a.slug WHERE l.token=?1 AND l.origin=?2 AND l.registration=?3 AND a.scope=?4 AND l.expires_ms>?5 AND a.source IS NOT NULL AND a.bytes BETWEEN 1 AND 10485760 AND length(a.content)=a.bytes";
        let allowed: bool = c
            .query_row(
                &format!("SELECT EXISTS(SELECT 1{clause})"),
                params![token, origin.as_str(), registration, self.scope, now_ms()?],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if !allowed || !active()? {
            return Ok(None);
        }
        c.query_row(
            &format!("SELECT a.mime,a.content{clause}"),
            params![token, origin.as_str(), registration, self.scope, now_ms()?],
            |r| {
                Ok(PublicDocument {
                    content_type: r.get(0)?,
                    body: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(sql)
    }
}
