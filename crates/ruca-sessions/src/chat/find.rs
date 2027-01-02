//! Find over a single native transcript. Only settled prompt and answer
//! columns enter the scanner. No attachment, approval, step or queued draft is
//! read. Find returns positions and counts. Separate reads on the same
//! target locate queued operations and prepare a visible-text excerpt.
pub mod async_questions;
pub mod completions;
mod excerpt;
mod operations;
pub mod shared;
#[cfg(test)]
mod tests;
mod text;

use super::{Chats, Conversation, Provider, Uuid, accounts, db_err, invalid, io, mentions, params};
use serde_json::{Value, json};
use std::{
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

const MAX_QUERY: usize = 2048;
const MAX_PAGE: u16 = 100;
const MAX_SEQUENCE: u64 = 9_007_199_254_740_991;
const SETTLED: &str =
    "state IN ('completed','failed','interrupted','canceled','cancelled','stopped')";

#[derive(clap::Args, Default)]
pub struct Request {
    /// Literal text to find, up to 2 KiB.
    pub query: String,
    /// Include counts for these visible turns, in transcript order.
    #[arg(long,value_name="FROM:TO",value_parser=parse_range)]
    pub range: Option<RangeInclusive<u64>>,
    /// Start at or after this turn and wrap to the beginning.
    #[arg(long)]
    pub anchor: Option<u64>,
    /// Select a zero-based occurrence in the whole conversation.
    #[arg(long)]
    pub index: Option<u64>,
    /// Return the first hit without counting the transcript.
    #[arg(long)]
    pub first_only: bool,
    /// Match quote variants and both lowercase forms of Greek sigma.
    #[arg(long)]
    pub fold_search_variants: bool,
    /// Page backwards through covered turns using nextBefore.
    #[arg(long)]
    pub before: Option<u64>,
    /// Return counts for up to 1–100 turns. The match count stays global.
    #[arg(long)]
    pub limit: Option<u16>,
}

fn parse_range(input: &str) -> Result<RangeInclusive<u64>, &'static str> {
    let invalid = "Use an inclusive FROM:TO range of turn numbers";
    let (from, to) = input.split_once(':').ok_or(invalid)?;
    let (from, to) = (
        from.parse().map_err(|_| invalid)?,
        to.parse().map_err(|_| invalid)?,
    );
    if from > to {
        return Err(invalid);
    }
    Ok(from..=to)
}

impl Request {
    fn validate(&self) -> io::Result<()> {
        if self.query.is_empty() || self.query.len() > MAX_QUERY {
            return Err(invalid("Use a search query of 1–2048 UTF-8 bytes"));
        }
        if self.limit.is_some_and(|n| !(1..=MAX_PAGE).contains(&n))
            || self.before.is_some_and(|n| n == 0 || n > MAX_SEQUENCE)
            || self.anchor.is_some_and(|n| n > MAX_SEQUENCE)
            || self.index.is_some_and(|n| n > MAX_SEQUENCE)
            || self
                .range
                .as_ref()
                .is_some_and(|r| r.is_empty() || *r.end() > MAX_SEQUENCE)
        {
            return Err(invalid(
                "Check the search range, occurrence and page size (1–100 turns)",
            ));
        }
        Ok(())
    }
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Choose the original shared native conversation and active account",
    )
}

/// An owner-issued read grant pins the original workspace, provider, account
/// registration and account home. A matching title or account name is insufficient.
pub struct Target {
    id: Uuid,
    cwd: PathBuf,
    created: u64,
    provider: Provider,
    account: Option<accounts::Selection>,
}

impl Target {
    pub fn capture(chats: &Chats, id: Uuid) -> io::Result<Self> {
        let info = chats.info(id).map_err(|_| denied())?;
        let account = info
            .account
            .as_ref()
            .map(|a| chats.select_agent_account(info.provider, &a.name))
            .transpose()
            .map_err(|_| denied())?;
        let target = Self {
            id,
            cwd: info.cwd,
            created: info.created_ms,
            provider: info.provider,
            account,
        };
        target.validate(chats)?;
        Ok(target)
    }

    /// Recheck the owner-selected chat, provider, account and directory.
    pub fn validate(&self, chats: &Chats) -> io::Result<()> {
        self.verified(chats).map(drop)
    }

    fn verified(&self, chats: &Chats) -> io::Result<Conversation> {
        let info = chats.info(self.id).map_err(|_| denied())?;
        if self.id.is_nil()
            || info.imported.is_some()
            || info.cwd != self.cwd
            || info.provider != self.provider
            || info.created_ms != self.created
        {
            return Err(denied());
        }
        let (managed, bound): (bool, bool) = chats
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_work WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?1
                UNION ALL SELECT 1 FROM run_workers WHERE chat=?1),
             EXISTS(SELECT 1 FROM chat_provider_accounts WHERE chat=?1)",
                [self.id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)?;
        if managed
            || bound != self.account.is_some()
            || self
                .account
                .as_ref()
                .is_some_and(|a| !matches!(a.bound(chats, self.id), Ok(true)))
        {
            return Err(denied());
        }
        Ok(info)
    }

    /// Match the captured folder before opening a transaction on the chat database.
    pub fn workspace(&self) -> &Path {
        &self.cwd
    }

    fn personal(&self, chats: &Chats) -> io::Result<Conversation> {
        let info = self.verified(chats)?;
        if self.provider == Provider::Unsupported
            || chats
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM scheduled_work WHERE chat=?)",
                    [self.id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Err(denied());
        }
        Ok(info)
    }

    fn boundary(&self, chats: &Chats) -> io::Result<u64> {
        if !chats
            .db
            .table_exists(None, "chat_context_clears")
            .map_err(db_err)?
        {
            return Ok(0);
        }
        chats
            .db
            .query_row(
                "SELECT coalesce(max(after_turn),0) FROM chat_context_clears WHERE chat=?",
                [self.id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// Revalidate inside the snapshot, then check revocation and /clear again
    /// before releasing a potentially long scan to a paired reader.
    pub fn find(&self, chats: &Chats, request: &Request) -> io::Result<Value> {
        request.validate()?;
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        self.validate(chats)?;
        let boundary = self.boundary(chats)?;
        let key = self.id.to_string();
        // Never claim complete counts if a stored item cannot be addressed
        // losslessly by a JavaScript client using historyBefore.
        if tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND number>=?)",
                params![key, MAX_SEQUENCE],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Err(io::Error::other(
                "Conversation exceeds the supported sequence range",
            ));
        }
        let floor = boundary.saturating_add(1);
        let coverage = Coverage::page(chats, &key, request, floor)?;
        let mut scan = Scan::new(request, coverage);
        let anchor = request.anchor.unwrap_or(0).max(floor);
        // The quick response scans from the anchor, then wraps once. Full
        // counts always follow transcript order, independent of pagination.
        let ranges = if request.first_only {
            [(anchor, MAX_SEQUENCE), (floor, anchor - 1)]
        } else {
            [(floor, MAX_SEQUENCE), (1, 0)]
        };
        let mut query = tx
            .prepare(&format!(
                "SELECT number,prompt,answer FROM turns
            WHERE chat=? AND number BETWEEN ? AND ? AND {SETTLED} ORDER BY number"
            ))
            .map_err(db_err)?;
        'scan: for (from, to) in ranges {
            if from > to {
                continue;
            }
            let mut rows = query.query(params![key, from, to]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let turn = row.get(0).map_err(db_err)?;
                for (column, part) in [(1, Part::Prompt), (2, Part::Answer)] {
                    let body = row
                        .get_ref(column)
                        .map_err(db_err)?
                        .as_str()
                        .map_err(io::Error::other)?;
                    let body = match part {
                        Part::Prompt => mentions::shown(body),
                        Part::Answer => body.into(),
                    };
                    if scan.message(turn, part, &body) {
                        break 'scan;
                    }
                }
            }
        }
        drop(query);
        tx.commit().map_err(db_err)?;
        self.validate(chats)?;
        if self.boundary(chats)? != boundary {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Conversation cleared during search",
            ));
        }
        Ok(scan.finish())
    }
}

impl Chats {
    pub fn find_messages(&self, id: Uuid, request: &Request) -> io::Result<Value> {
        Target::capture(self, id)?.find(self, request)
    }
}

struct Coverage {
    from: u64,
    to: u64,
    next_before: Option<u64>,
}

impl Coverage {
    // Select only the visible interval; this cheap keyset lookup never reads
    // message bodies. Neither page cursors nor a range truncate the total.
    fn page(chats: &Chats, key: &str, request: &Request, floor: u64) -> io::Result<Option<Self>> {
        if request.first_only
            || (request.before.is_none() && request.limit.is_none() && request.range.is_none())
        {
            return Ok(None);
        }
        let range = request.range.clone().unwrap_or(0..=MAX_SEQUENCE);
        let from = (*range.start()).max(floor);
        let to = (*range.end()).min(request.before.map_or(MAX_SEQUENCE, |v| v - 1));
        let limit = request.limit.unwrap_or(MAX_PAGE);
        let mut q = chats
            .db
            .prepare(&format!(
                "SELECT number FROM turns WHERE chat=? AND number BETWEEN ? AND ?
            AND {SETTLED} ORDER BY number DESC LIMIT ?"
            ))
            .map_err(db_err)?;
        let page = q
            .query_map(params![key, from, to, limit + 1], |r| r.get::<_, u64>(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let next_before = (page.len() > usize::from(limit)).then(|| page[usize::from(limit) - 1]);
        Ok(Some(Self {
            from: next_before.unwrap_or(from),
            to,
            next_before,
        }))
    }
}

#[derive(Clone, Copy)]
enum Part {
    Prompt,
    Answer,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Answer => "answer",
        }
    }
}

pub fn item_id(turn: u64, answer: bool) -> String {
    format!("turn:{turn}:{}", if answer { "answer" } else { "prompt" })
}

struct Scan<'a> {
    request: &'a Request,
    query: String,
    coverage: Option<Coverage>,
    entries: Vec<Value>,
    total: u64,
    before: u64,
    hit: Option<Value>,
    wrapped: Option<Value>,
}

impl<'a> Scan<'a> {
    fn new(request: &'a Request, coverage: Option<Coverage>) -> Self {
        Self {
            request,
            query: text::fold(&request.query, request.fold_search_variants),
            coverage,
            entries: vec![],
            total: 0,
            before: 0,
            hit: None,
            wrapped: None,
        }
    }

    fn message(&mut self, turn: u64, part: Part, body: &str) -> bool {
        if body.trim().is_empty() {
            return false;
        }
        let req = self.request;
        let earlier = turn < req.anchor.unwrap_or_default();
        let sought = if req.first_only {
            Some(0)
        } else if self.hit.is_some() {
            None
        } else if let Some(index) = req.index {
            index.checked_sub(self.total)
        } else if !earlier || self.wrapped.is_none() {
            Some(0)
        } else {
            None
        };
        let found = text::search(
            body,
            part,
            &self.query,
            req.fold_search_variants,
            sought,
            req.first_only,
        );
        let id = || item_id(turn, matches!(part, Part::Answer));
        if let Some(location) = found.location {
            let occurrence = sought.unwrap_or_default();
            let index = if req.first_only {
                -1
            } else {
                (self.total + occurrence) as i64
            };
            let mut hit = json!({"itemId":id(),"sequence":turn,"occurrence":occurrence,"index":index,
                "turn":turn,"part":part.name(),"historyBefore":turn+1});
            location.attach(&mut hit);
            if req.index.is_none() && earlier && !req.first_only {
                self.wrapped = Some(hit);
            } else {
                self.hit = Some(hit);
            }
        }
        if req.first_only {
            return self.hit.is_some();
        }
        if let Some(page) = &self.coverage {
            if turn < page.from {
                self.before += found.count;
            } else if turn <= page.to {
                self.entries.push(
                    json!({"itemId":id(),"sequence":turn,"turn":turn,"part":part.name(),
                    "count":found.count,"startIndex":self.total}),
                );
            }
        }
        self.total += found.count;
        false
    }

    fn finish(self) -> Value {
        json!({"totalMatches":self.total,"complete":!self.request.first_only,
            "match":self.hit.or(self.wrapped),"before":self.before,"covered":self.entries,
            "nextBefore":self.coverage.and_then(|page|page.next_before)})
    }
}
