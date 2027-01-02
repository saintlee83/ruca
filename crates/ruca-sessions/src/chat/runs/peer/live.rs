//! Only the current assistant reply of an approved, running structured worker.
//! A cursor covers the consumed prefix, so an append preserves it and a
//! correction, truncation or a different launch requires a fresh read.
use super::relay::Address;
use super::{Approval, Runs, SHA256, State, Uuid, control, db_err, denied, invalid, io, params};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::digest::Context;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

// 60 KiB of escaped JSON text plus identifiers and envelope framing fits
// the 96 KiB base64 response limit. Limit characters independently.
const PAGE: u16 = 60 * 1024;

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LivePage {
    dispatch_id: Uuid,
    run_id: Uuid,
    session_id: Uuid,
    offset: usize,
    text: String,
    more: bool,
    next_cursor: String,
}

fn offset(cursor: &str) -> Option<usize> {
    // Four bytes for a UTF-8 offset followed by a SHA-256 digest.
    if cursor.len() != 48 {
        return None;
    }
    let token = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    Some(u32::from_be_bytes(token.get(..4)?.try_into().ok()?) as usize)
}

impl LivePage {
    pub fn valid_request(target: Address, cursor: Option<&str>, limit: u16) -> bool {
        !target.dispatch.is_nil()
            && !target.run.is_nil()
            && !target.session.is_nil()
            && (1..=PAGE).contains(&limit)
            && cursor.is_none_or(|c| offset(c).is_some())
    }

    /// Validate the sealed receipt against the exact request before displaying any text.
    pub fn matches(&self, target: Address, cursor: Option<&str>, limit: u16) -> bool {
        self.dispatch_id == target.dispatch
            && self.run_id == target.run
            && self.session_id == target.session
            && Some(self.offset) == cursor.map_or(Some(0), offset)
            && page_end(&self.text, limit) == self.text.len()
            && (!self.more || !self.text.is_empty())
            && self
                .offset
                .checked_add(self.text.len())
                .is_some_and(|end| offset(&self.next_cursor) == Some(end))
    }
}

/// Reused only by one dispatch grant and its pinned Chats connection. This
/// cache never authorizes a read. Both checks consult the current database.
pub struct LiveReader {
    target: Address,
    source: Vec<u8>,
    version: Version,
    answer: String,
    draft: crate::chat::live::Reader,
    visible: Option<String>,
    changed: bool,
    checkpoint: Option<(String, Context)>,
}

// data_version moves for other connections, total_changes for this one.
// A different host connection starts with a fresh reader.
type Version = (i64, u64);

fn version(runs: &Runs<'_>) -> io::Result<Version> {
    let db = runs.db();
    let other = db
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .map_err(db_err)?;
    Ok((other, db.total_changes()))
}

impl Approval {
    fn active(&self, runs: &Runs<'_>, target: Address, host: &[u8; 32]) -> io::Result<Vec<u8>> {
        if target.run != self.run
            || target.dispatch != self.task
            || !crate::chat::bots::inbox::has(runs.db(), "run_peer_launch_hosts")?
        {
            return Err(denied());
        }
        // The view joins the original task, bot, workspace, chat and turn.
        // Validate metadata alone, even for a very large answer.
        let (request,chat,turn,provider): (String,String,u64,String) = runs.db().query_row(
            "SELECT p.request,p.chat,p.turn,b.provider
             FROM run_peer_workers p
             JOIN run_peer_launch_hosts h USING(session)
             JOIN run_bound_workers b USING(run,task,session,chat,turn)
             WHERE p.run=? AND p.task=? AND p.session=? AND p.scope=? AND h.host=?
               AND b.workspace=? AND b.run_state='active' AND b.turn_state='running'
               AND b.state IN ('active','user_requested') AND b.deadline IS NULL AND b.finished IS NULL",
            params![self.run.to_string(),self.task.to_string(),target.session.to_string(),
                self.scope.as_slice(),host.as_slice(),runs.workspace],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
        ).optional().map_err(db_err)?.ok_or_else(denied)?;
        let worker = runs.chats.store.open(target.session)?;
        let info = worker.info()?;
        if info.state != State::Running
            || info.cwd != runs.cwd
            || info.title != provider
            || worker.stop_requested()?
            || !matches!(
                worker.activity_binding(&control::open_directory(&runs.cwd)?)?,
                Some((false, _))
            )
        {
            return Err(denied());
        }
        Ok(serde_json::to_vec(&(
            "ruca.peer-live.v1",
            self.scope,
            host,
            target.session,
            request,
            chat,
            turn,
            info.created_ms,
        ))?)
    }

    /// Only the changed answer crosses the shared chat-store lock. Read the
    /// live file and construct the page after releasing that lock.
    pub fn open_live(
        &self,
        runs: &Runs<'_>,
        target: Address,
        host: &[u8; 32],
        previous: Option<LiveReader>,
    ) -> io::Result<LiveReader> {
        let stamp = version(runs)?;
        let source = self.active(runs, target, host)?;
        let previous = match previous {
            Some(old) if old.target == target && old.source == source => {
                if old.version == stamp {
                    return Ok(old);
                }
                Some(old)
            }
            _ => None,
        };
        let answer: String = runs.db().query_row(
            "SELECT answer FROM turns WHERE session=? AND state='running' AND octet_length(answer)<=?",
            params![target.session.to_string(), crate::chat::RESULT_LIMIT],
            |row| row.get(0),
        ).optional().map_err(db_err)?.ok_or_else(denied)?;
        if let Some(mut old) = previous {
            old.version = stamp;
            if old.answer != answer {
                old.changed = true;
                old.answer = answer;
                old.checkpoint = None;
            }
            return Ok(old);
        }
        Ok(LiveReader {
            target,
            source,
            version: stamp,
            answer,
            draft: crate::chat::live::Reader::new(&runs.chats.store, target.session),
            visible: None,
            changed: false,
            checkpoint: None,
        })
    }

    /// Called with the grant and store reacquired. A concurrent commit to
    /// another chat is harmless. Never publish a page of a newly settled turn.
    pub fn confirm_live(
        &self,
        runs: &Runs<'_>,
        host: &[u8; 32],
        reader: &LiveReader,
    ) -> io::Result<()> {
        if self.active(runs, reader.target, host)? != reader.source {
            return Err(denied());
        }
        if version(runs)? != reader.version {
            let current:bool = runs.db().query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE session=? AND state='running' AND answer=?)",
                params![reader.target.session.to_string(),reader.answer],|row|row.get(0)
            ).map_err(db_err)?;
            if !current {
                return Err(io::ErrorKind::WouldBlock.into());
            }
        }
        Ok(())
    }
}

impl LiveReader {
    pub fn page(&mut self, cursor: Option<&str>, limit: u16) -> io::Result<LivePage> {
        if !LivePage::valid_request(self.target, cursor, limit) {
            return Err(denied());
        }
        if self.draft.read_peer(self.target.session)? || self.changed {
            self.changed = false;
            self.visible = self.draft.live().reply(&self.answer);
            self.checkpoint = None;
        }
        page(
            &self.source,
            self.target,
            self.visible.as_deref().unwrap_or(&self.answer),
            cursor,
            limit,
            &mut self.checkpoint,
        )
    }
}

fn token(hash: &Context, end: usize) -> io::Result<String> {
    let position = u32::try_from(end).map_err(|_| denied())?.to_be_bytes();
    let mut complete = hash.clone();
    complete.update(&position);
    Ok(URL_SAFE_NO_PAD.encode([position.as_slice(), complete.finish().as_ref()].concat()))
}

fn page_end(text: &str, limit: u16) -> usize {
    let mut left = usize::from(PAGE);
    for (n, (at, c)) in text.char_indices().enumerate() {
        let cost = match c {
            '\0'..='\x1f' => 6,
            '"' | '\\' => 2,
            _ => c.len_utf8(),
        };
        if n == usize::from(limit) || cost > left {
            return at;
        }
        left -= cost;
    }
    text.len()
}

fn page(
    source: &[u8],
    target: Address,
    text: &str,
    cursor: Option<&str>,
    limit: u16,
    checkpoint: &mut Option<(String, Context)>,
) -> io::Result<LivePage> {
    let changed = || invalid("The live reply changed. Read again without the cursor.");
    let start = cursor.map_or(Some(0), offset).ok_or_else(changed)?;
    let prefix = text.get(..start).ok_or_else(changed)?;
    // Reuse the incremental prefix hash only for the same, unchanged reply.
    // A retry or a reconnect works without the cache by checking the prefix.
    let mut hash = if let Some((_, hash)) = checkpoint
        .take()
        .filter(|(key, _)| Some(key.as_str()) == cursor)
    {
        hash
    } else {
        let mut hash = Context::new(&SHA256);
        hash.update(source);
        hash.update(prefix.as_bytes());
        if let Some(value) = cursor
            && token(&hash, start)? != value
        {
            return Err(changed());
        }
        hash
    };
    let end = start + page_end(&text[start..], limit);
    hash.update(&text.as_bytes()[start..end]);
    let next_cursor = token(&hash, end)?;
    *checkpoint = Some((next_cursor.clone(), hash));
    Ok(LivePage {
        dispatch_id: target.dispatch,
        run_id: target.run,
        session_id: target.session,
        offset: start,
        text: text[start..end].to_owned(),
        more: end < text.len(),
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_live_replies_resume_at_exact_boundaries_with_bounded_escaped_pages() -> io::Result<()>
    {
        let to = Address {
            run: Uuid::new_v4(),
            dispatch: Uuid::new_v4(),
            session: Uuid::new_v4(),
        };
        let ascii = "x".repeat(crate::chat::RESULT_LIMIT);
        let mut cursor = None;
        let mut checkpoint = None;
        let mut read = 0;
        let mut pages = 0;
        loop {
            let chunk = page(
                b"large",
                to,
                &ascii,
                cursor.as_deref(),
                PAGE,
                &mut checkpoint,
            )?;
            assert!(chunk.matches(to, cursor.as_deref(), PAGE));
            assert_eq!(chunk.offset, read);
            read += chunk.text.len();
            pages += 1;
            cursor = Some(chunk.next_cursor);
            if !chunk.more {
                break;
            }
        }
        assert_eq!(read, ascii.len());
        assert_eq!(pages, 18);
        let tail = page(b"large", to, &ascii, cursor.as_deref(), PAGE, &mut None)?;
        assert!(tail.text.is_empty());
        assert_eq!(tail.next_cursor, cursor.unwrap());

        for text in [
            "\0".repeat(12_000),
            "🙂".repeat(18_000),
            "\"\\".repeat(22_000),
        ] {
            let first = page(b"escaped", to, &text, None, PAGE, &mut None)?;
            assert!(first.more && first.matches(to, None, PAGE));
            assert!(serde_json::to_vec(&first)?.len() < usize::from(PAGE) + 512);
            let rest = page(
                b"escaped",
                to,
                &text,
                Some(&first.next_cursor),
                PAGE,
                &mut None,
            )?;
            assert!(!rest.more);
            assert_eq!(first.text + &rest.text, text);
        }
        Ok(())
    }

    #[test]
    fn a_live_cursor_accepts_appends_but_detects_replacements_and_other_launches() -> io::Result<()>
    {
        let to = Address {
            run: Uuid::new_v4(),
            dispatch: Uuid::new_v4(),
            session: Uuid::new_v4(),
        };
        let source = b"original peer and launch";
        let first = page(source, to, "가🙂", None, 1, &mut None)?;
        assert!(first.matches(to, None, 1));
        assert_eq!(first.text, "가");
        assert!(first.more);
        let cursor = Some(first.next_cursor.as_str());
        let next = page(source, to, "가🙂続", cursor, 2, &mut None)?;
        assert!(next.matches(to, cursor, 2));
        assert!(!next.matches(to, cursor, 1));
        assert!(!next.matches(
            Address {
                session: Uuid::new_v4(),
                ..to
            },
            cursor,
            2
        ));
        assert!(!next.matches(to, None, 2));
        assert_eq!(next.text, "🙂続");
        assert!(!next.more);
        assert_eq!(next.offset, "가".len());
        let tail = Some(next.next_cursor.as_str());
        let empty = page(source, to, "가🙂続", tail, 1, &mut None)?;
        assert!(empty.matches(to, tail, 1));
        assert_eq!(empty.next_cursor, next.next_cursor);
        for rewritten in ["", "new", "나🙂", "🙂"] {
            assert!(page(source, to, rewritten, cursor, 1, &mut None).is_err());
        }
        assert!(page(b"another launch", to, "가🙂続", cursor, 1, &mut None).is_err());
        assert!(!LivePage::valid_request(to, Some("3"), 1));
        assert!(!LivePage::valid_request(to, None, 0));
        assert!(!LivePage::valid_request(to, None, PAGE + 1));
        assert!(!LivePage::valid_request(
            Address {
                run: Uuid::nil(),
                ..to
            },
            None,
            1
        ));
        Ok(())
    }
}
