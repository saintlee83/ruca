//! Owner-managed work items and persistent named conversations for each local bot.
mod assignment;
pub use assignment::Assignee;
pub(in crate::chat) use assignment::suggestion_filter;
pub(in crate::chat) mod guard;
mod marks;
mod owner;
use super::*;
use rusqlite::{Row, Transaction};

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS bot_threads(bot TEXT NOT NULL,name TEXT NOT NULL,chat TEXT NOT NULL UNIQUE,
            created INTEGER NOT NULL, PRIMARY KEY(bot,name));
        CREATE TABLE IF NOT EXISTS bot_items(number INTEGER PRIMARY KEY,bot TEXT NOT NULL,chat TEXT NOT NULL,
            title TEXT NOT NULL,description TEXT NOT NULL,done_means TEXT NOT NULL,status TEXT NOT NULL,
            revision INTEGER NOT NULL,created INTEGER NOT NULL,updated INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS bot_items_owner ON bot_items(bot,number);
        CREATE TABLE IF NOT EXISTS bot_item_snoozes(item INTEGER PRIMARY KEY,until INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS bot_item_links(item INTEGER NOT NULL,kind TEXT NOT NULL,reference TEXT NOT NULL,PRIMARY KEY(item,kind,reference));
        CREATE TABLE IF NOT EXISTS bot_item_events(item INTEGER NOT NULL,revision INTEGER NOT NULL,bot TEXT NOT NULL,
            request TEXT NOT NULL UNIQUE,operation TEXT NOT NULL,at INTEGER NOT NULL,PRIMARY KEY(item,revision));")
}

fn field(s: &str, max: usize, line: bool, required: bool) -> io::Result<()> {
    if (required && s.trim().is_empty())
        || s.encode_utf16().count() > max
        || s.chars()
            .any(|c| c.is_control() && (line || !matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(invalid(&format!(
            "Invalid item text (limit {max} UTF-16 units)"
        )));
    }
    Ok(())
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Planned,
    #[value(alias = "in-progress")]
    Working,
    Waiting,
    #[value(alias = "needs_you")]
    NeedsYou,
    Done,
    Canceled,
}
impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::NeedsYou => "needs_you",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Add {
        chat: Option<Uuid>,
        title: String,
        description: String,
        done_means: String,
        status: Status,
    },
    Set {
        number: u64,
        title: Option<String>,
        description: Option<String>,
        done_means: Option<String>,
        status: Option<Status>,
        note: Option<String>,
        reason: Option<String>,
    },
    Snooze {
        number: u64,
        until: Option<u64>,
    },
    Link {
        number: u64,
        #[serde(rename = "link_kind")]
        kind: LinkKind,
        reference: String,
    },
    OwnerComment {
        number: u64,
        text: String,
    },
    Comment {
        number: u64,
        text: String,
    },
}

#[derive(Copy, Clone, clap::ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Task,
    Schedule,
    Url,
    File,
}
#[derive(Serialize)]
pub struct Link {
    pub kind: String,
    pub reference: String,
    pub state: Option<String>,
}

#[derive(Serialize)]
pub struct Receipt {
    pub number: u64,
    pub revision: u64,
    pub request_id: Uuid,
}

#[derive(Serialize)]
pub struct Item {
    pub number: u64,
    pub bot: String,
    pub assignee: Assignee,
    pub chat: String,
    pub title: String,
    pub description: String,
    pub done_means: String,
    pub status: String,
    pub revision: u64,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub snoozed_until_ms: Option<u64>,
}

fn read_item(r: &Row<'_>) -> rusqlite::Result<Item> {
    let bot: String = r.get(1)?;
    let id = bot
        .parse::<Uuid>()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(Item {
        number: r.get(0)?,
        bot,
        assignee: Assignee::current(id, r.get(11)?),
        chat: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        done_means: r.get(5)?,
        status: r.get(6)?,
        revision: r.get(7)?,
        created_ms: r.get(8)?,
        updated_ms: r.get(9)?,
        snoozed_until_ms: r.get(10)?,
    })
}

#[derive(Serialize)]
pub struct ItemEvent {
    pub revision: u64,
    pub request_id: String,
    pub at_ms: u64,
    pub operation: serde_json::Value,
    /// Local previews do not grant file access to paired board readers.
    #[serde(skip)]
    pub files: Vec<super::copies::Saved>,
}

#[derive(Serialize)]
pub struct Detail {
    pub item: Item,
    pub links: Vec<Link>,
    pub events: Vec<ItemEvent>,
    pub next_after: Option<u64>,
}

#[derive(Serialize)]
pub struct Items {
    pub items: Vec<Item>,
    pub next_before: Option<u64>,
}

#[derive(Serialize)]
pub struct BotThread {
    pub name: String,
    pub chat: String,
    pub created_ms: u64,
}

fn page_limit(limit: u16) -> io::Result<usize> {
    if !(1..=100).contains(&limit) {
        return Err(invalid("Use a page size between 1 and 100"));
    }
    Ok(usize::from(limit))
}
const COLUMNS: &str = "number,bot,chat,title,description,done_means,status,revision,created,updated,(SELECT until FROM bot_item_snoozes WHERE item=number)";

impl Chats {
    /// Caller holds the write transaction so concurrent opens resolve to the same conversation.
    pub(super) fn find_or_open_thread(&self, bot: Uuid, name: &str) -> io::Result<Uuid> {
        field(name, 200, true, true)?;
        if name != name.trim() {
            return Err(invalid(
                "Use a thread name without leading or trailing whitespace",
            ));
        }
        let bot = self.bot(bot)?;
        let existing: Option<String> = self
            .db
            .query_row(
                "SELECT chat FROM bot_threads WHERE bot=? AND name=?",
                params![bot.id.to_string(), name],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(id) = existing {
            return id.parse().map_err(io::Error::other);
        }
        let chat = self.insert_chat(&bot.cwd, bot.provider)?;
        self.db
            .execute(
                "INSERT INTO bot_threads(bot,name,chat,created) VALUES(?,?,?,?)",
                params![bot.id.to_string(), name, chat.to_string(), now()],
            )
            .map_err(db_err)?;
        self.start_with_settings(chat, &bot)?;
        Ok(chat)
    }
    pub fn open_bot_thread(&self, bot: Uuid, name: &str) -> io::Result<Uuid> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let id = self.find_or_open_thread(bot, name)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }
    pub fn bot_threads(
        &self,
        bot: Uuid,
        after: Option<&str>,
        limit: u16,
    ) -> io::Result<Vec<BotThread>> {
        page_limit(limit)?;
        self.bot(bot)?;
        let mut q=self.db.prepare("SELECT name,chat,created FROM bot_threads WHERE bot=? AND name>? ORDER BY name LIMIT ?").map_err(db_err)?;
        q.query_map(params![bot.to_string(), after.unwrap_or(""), limit], |r| {
            Ok(BotThread {
                name: r.get(0)?,
                chat: r.get(1)?,
                created_ms: r.get(2)?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)
    }
    pub(super) fn require_bot_chat(&self, bot: Uuid, chat: Uuid) -> io::Result<()> {
        let found:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM bot_work WHERE bot=?1 AND chat=?2 UNION ALL SELECT 1 FROM bot_threads WHERE bot=?1 AND chat=?2 UNION ALL SELECT 1 FROM bot_group_chats c JOIN bot_group_members m ON m.g=c.g AND m.bot=c.bot AND m.generation=c.generation WHERE c.bot=?1 AND c.chat=?2)",
            params![bot.to_string(),chat.to_string()],|r|r.get(0)).map_err(db_err)?;
        if !found {
            return Err(invalid("Unknown chat for the selected bot"));
        }
        Ok(())
    }
    fn item(&self, bot: Uuid, n: u64) -> io::Result<Item> {
        let assigned = assignment::owner_column(&self.db, "bot_items")?;
        self.db
            .query_row(
                &format!("SELECT {COLUMNS},{assigned} FROM bot_items WHERE bot=? AND number=?"),
                params![bot.to_string(), n],
                read_item,
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "Unknown item for the selected bot")
            })
    }
    pub fn items(
        &self,
        bot: Uuid,
        chat: Option<Uuid>,
        status: Option<Status>,
        all: bool,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Items> {
        self.items_page(bot, chat, status, all, (before, limit), true)
    }

    /// A peer without an activity grant sees the original board list.
    /// In the owner's Needs you feed, hide clears before pagination.
    pub fn items_page(
        &self,
        bot: Uuid,
        chat: Option<Uuid>,
        status: Option<Status>,
        all: bool,
        page: (Option<u64>, u16),
        activity: bool,
    ) -> io::Result<Items> {
        let (before, limit) = page;
        let limit = page_limit(limit)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.bot(bot)?;
        if let Some(chat) = chat {
            self.require_bot_chat(bot, chat)?
        }
        let visible = if activity && !all && status == Some(Status::NeedsYou) {
            marks::visible_sql(&self.db)?
        } else {
            String::new()
        };
        let assigned = assignment::owner_column(&tx, "bot_items")?;
        let mut q=tx.prepare(&format!("SELECT {COLUMNS},{assigned} FROM bot_items WHERE bot=?1 AND (?2 IS NULL OR chat=?2)
            AND (?3 IS NULL OR status=?3) AND (?4 OR status NOT IN ('done','canceled')) AND (?5 IS NULL OR number<?5)
            AND (?7 OR NOT EXISTS(SELECT 1 FROM bot_item_snoozes WHERE item=number AND until>?8))
            {visible} ORDER BY number DESC LIMIT ?6")).map_err(db_err)?;
        let mut items = q
            .query_map(
                params![
                    bot.to_string(),
                    chat.map(|v| v.to_string()),
                    status.map(Status::name),
                    all || status.is_some(),
                    before,
                    limit + 1,
                    all,
                    now()
                ],
                read_item,
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        let next_before = if items.len() > limit {
            items.pop();
            items.last().map(|i| i.number)
        } else {
            None
        };
        Ok(Items { items, next_before })
    }
    pub fn item_detail(&self, bot: Uuid, n: u64, after: u64, limit: u16) -> io::Result<Detail> {
        self.item_window(bot, n, after, limit, false)
    }
    fn item_window(
        &self,
        bot: Uuid,
        n: u64,
        after: u64,
        limit: u16,
        newest: bool,
    ) -> io::Result<Detail> {
        let limit = page_limit(limit)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let item = self.item(bot, n)?;
        // The events an item had with an earlier bot are still its history.
        let mut q=tx.prepare(if newest{
            "SELECT revision,request,at,operation FROM bot_item_events WHERE item=? AND revision<? ORDER BY revision DESC LIMIT ?"
        }else{
            "SELECT revision,request,at,operation FROM bot_item_events WHERE item=? AND revision>? ORDER BY revision LIMIT ?"
        }).map_err(db_err)?;
        let mut rows = q.query(params![n, after, limit + 1]).map_err(db_err)?;
        let mut events = Vec::new();
        while let Some(r) = rows.next().map_err(db_err)? {
            let operation: String = r.get(3).map_err(db_err)?;
            let request_id: String = r.get(1).map_err(db_err)?;
            let files = super::copies::stored(&tx, "item", &request_id)?;
            events.push(ItemEvent {
                revision: r.get(0).map_err(db_err)?,
                request_id,
                files,
                at_ms: r.get(2).map_err(db_err)?,
                operation: serde_json::from_str(&operation)?,
            });
        }
        let next_after = if events.len() > limit {
            events.pop();
            events.last().map(|e| e.revision)
        } else {
            None
        };
        let mut links=tx.prepare("SELECT kind,reference,CASE kind
            WHEN 'task' THEN (SELECT state FROM turns WHERE chat=reference ORDER BY number DESC LIMIT 1)
            WHEN 'schedule' THEN (SELECT CASE enabled WHEN 1 THEN 'enabled' ELSE 'disabled' END FROM schedule_definitions WHERE id=reference AND bot=?2)
            END FROM bot_item_links WHERE item=?1 ORDER BY kind,reference").map_err(db_err)?;
        let links = links
            .query_map(params![n, bot.to_string()], |r| {
                Ok(Link {
                    kind: r.get(0)?,
                    reference: r.get(1)?,
                    state: r.get(2)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(Detail {
            links,
            item,
            events,
            next_after,
        })
    }
    fn link_item(&self, bot: Uuid, number: u64, kind: LinkKind, value: &str) -> io::Result<()> {
        field(value, 4096, true, true)?;
        let (kind, reference) = match kind {
            LinkKind::Task => {
                let id: Uuid = value
                    .parse()
                    .map_err(|_| invalid("Use the target bot task chat UUID"))?;
                let found: bool = self
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM bot_work WHERE bot=? AND chat=?)",
                        params![bot.to_string(), id.to_string()],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !found {
                    return Err(invalid("Unknown task for the selected bot"));
                }
                ("task", id.to_string())
            }
            LinkKind::Schedule => {
                let id: Uuid = value.parse().map_err(|_| invalid("Use a schedule UUID"))?;
                let found: bool = self
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM bot_schedules WHERE bot=? AND id=?)",
                        params![bot.to_string(), id.to_string()],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !found {
                    return Err(invalid("Unknown schedule for the selected bot"));
                }
                ("schedule", id.to_string())
            }
            LinkKind::Url => {
                let url = url::Url::parse(value).map_err(|_| invalid("Invalid bookmark URL"))?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err(invalid(
                        "Use an HTTP(S) bookmark without embedded credentials",
                    ));
                }
                ("url", url.to_string())
            }
            LinkKind::File => {
                let cwd = self.bot(bot)?.cwd;
                let input = Path::new(value);
                if input.is_absolute() {
                    return Err(invalid("Use a file path relative to this bot's workspace"));
                }
                let path = cwd.join(input).canonicalize()?;
                let relative = path
                    .strip_prefix(&cwd)
                    .ok()
                    .and_then(Path::to_str)
                    .filter(|_| path.is_file())
                    .ok_or_else(|| invalid("Select a file within the bot's workspace"))?;
                ("file", relative.to_owned())
            }
        };
        let count: u64 = self
            .db
            .query_row(
                "SELECT count(*) FROM bot_item_links WHERE item=?",
                [number],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if count >= 50 {
            return Err(invalid("An item can hold up to 50 links"));
        }
        let added = self
            .db
            .execute(
                "INSERT OR IGNORE INTO bot_item_links(item,kind,reference) VALUES(?,?,?)",
                params![number, kind, reference],
            )
            .map_err(db_err)?;
        if added != 1 {
            return Err(invalid("This item already has that link"));
        }
        Ok(())
    }
    pub fn change_item(
        &self,
        bot: Uuid,
        request: Uuid,
        expected: Option<u64>,
        change: Change,
    ) -> io::Result<Receipt> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let result = self.apply_item(&tx, bot, request, expected, change, None)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }

    pub(in crate::chat) fn apply_item(
        &self,
        tx: &Transaction<'_>,
        bot: Uuid,
        request: Uuid,
        expected: Option<u64>,
        change: Change,
        batch: Option<Uuid>,
    ) -> io::Result<Receipt> {
        // Even a no-op assignment reserves its request ID, without
        // manufacturing an event or advancing the item's revision.
        if assignment::reserved(tx, request)? {
            return Err(invalid("Request ID already belongs to an assignment"));
        }
        let mut operation = serde_json::json!({"change":change,"expected_revision":expected});
        if let Some(id) = batch {
            operation["batchRequestId"] = id.to_string().into();
        }
        let operation = serde_json::to_string(&operation)?;
        let recorded: Option<(String, String, u64, u64)> = tx
            .query_row(
                "SELECT bot,operation,item,revision FROM bot_item_events WHERE request=?",
                [request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((owner, original, number, revision)) = recorded {
            if owner != bot.to_string() || original != operation {
                return Err(invalid(
                    "Request ID already belongs to a different operation",
                ));
            }
            return Ok(Receipt {
                number,
                revision,
                request_id: request,
            });
        }
        let at = now();
        let (number, revision) = match change {
            Change::Add {
                chat,
                title,
                description,
                done_means,
                status,
            } => {
                if expected.is_some() {
                    return Err(invalid("A new item cannot have an expected revision"));
                }
                if !matches!(status, Status::Planned | Status::Working) {
                    return Err(invalid("New items must be planned or working"));
                }
                field(&title, 200, true, true)?;
                field(&description, 20000, false, false)?;
                field(&done_means, 2000, false, false)?;
                let chat = if let Some(id) = chat {
                    self.require_bot_chat(bot, id)?;
                    id
                } else {
                    self.find_or_open_thread(bot, "home")?
                };
                tx.execute("INSERT INTO bot_items(bot,chat,title,description,done_means,status,revision,created,updated) VALUES(?,?,?,?,?,?,1,?,?)",
                    params![bot.to_string(),chat.to_string(),title,description,done_means,status.name(),at,at]).map_err(db_err)?;
                (tx.last_insert_rowid() as u64, 1)
            }
            change => {
                let number = match &change {
                    Change::Set { number, .. }
                    | Change::OwnerComment { number, .. }
                    | Change::Comment { number, .. }
                    | Change::Link { number, .. }
                    | Change::Snooze { number, .. } => *number,
                    Change::Add { .. } => unreachable!(),
                };
                let item = self.item(bot, number)?;
                if expected.is_some_and(|n| n != item.revision) {
                    return Err(invalid("Item revision changed"));
                }
                if let Change::Set {
                    title,
                    description,
                    done_means,
                    status,
                    note,
                    reason,
                    ..
                } = change
                {
                    let fields = title.is_some() || description.is_some() || done_means.is_some();
                    if !fields && status.is_none() {
                        return Err(invalid("Select at least one item field to change"));
                    }
                    if matches!(item.status.as_str(), "done" | "canceled")
                        && !matches!(status, Some(Status::Planned | Status::Working))
                    {
                        return Err(invalid(
                            "Reopen a closed item as planned or working before editing",
                        ));
                    }
                    if status == Some(Status::Waiting) {
                        field(note.as_deref().unwrap_or(""), 200, true, true)?;
                    }
                    if status == Some(Status::Canceled) {
                        field(reason.as_deref().unwrap_or(""), 8000, false, true)?;
                    }
                    if let Some(s) = &note {
                        field(s, 8000, false, true)?
                    }
                    if let Some(s) = &reason {
                        field(s, 8000, false, true)?
                    }
                    if let Some(s) = &title {
                        field(s, 200, true, true)?
                    }
                    if let Some(s) = &description {
                        field(s, 20000, false, false)?
                    }
                    if let Some(s) = &done_means {
                        field(s, 2000, false, false)?
                    }
                    if matches!(status, Some(Status::Done | Status::Canceled)) {
                        guard::check(self, number)?;
                        tx.execute("DELETE FROM bot_item_snoozes WHERE item=?", [number])
                            .map_err(db_err)?;
                    }
                    tx.execute("UPDATE bot_items SET title=coalesce(?1,title),description=coalesce(?2,description),done_means=coalesce(?3,done_means),
                        status=coalesce(?4,status) WHERE number=?5",params![title,description,done_means,status.map(Status::name),number]).map_err(db_err)?;
                } else if let Change::Comment { text, .. } | Change::OwnerComment { text, .. } =
                    change
                {
                    field(&text, 8000, false, true)?
                } else if let Change::Snooze { until, .. } = change {
                    if expected.is_none() {
                        return Err(invalid("Snoozing requires the item's current revision"));
                    }
                    if matches!(item.status.as_str(), "done" | "canceled") {
                        return Err(invalid("Select an open item to snooze"));
                    }
                    match until {
                        Some(until) if until > at && until <= i64::MAX as u64 => {
                            tx.execute("INSERT INTO bot_item_snoozes(item,until) VALUES(?,?) ON CONFLICT(item) DO UPDATE SET until=excluded.until",params![number,until]).map_err(db_err)?;
                        }
                        Some(_) => return Err(invalid("Use a future Unix time in milliseconds")),
                        None => {
                            tx.execute("DELETE FROM bot_item_snoozes WHERE item=?", [number])
                                .map_err(db_err)?;
                        }
                    }
                } else if let Change::Link {
                    kind, reference, ..
                } = change
                {
                    self.link_item(bot, number, kind, &reference)?;
                }
                tx.execute(
                    "UPDATE bot_items SET revision=revision+1,updated=? WHERE number=?",
                    params![at, number],
                )
                .map_err(db_err)?;
                (number, item.revision + 1)
            }
        };
        tx.execute("INSERT INTO bot_item_events(item,revision,bot,request,operation,at) VALUES(?,?,?,?,?,?)",
            params![number,revision,bot.to_string(),request.to_string(),operation,at]).map_err(db_err)?;
        Ok(Receipt {
            number,
            revision,
            request_id: request,
        })
    }
}
