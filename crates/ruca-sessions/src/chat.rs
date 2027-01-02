//! User-initiated local provider turns. A resumed turn uses the provider's own native thread ID.
pub mod accounts;
pub mod activity;
pub mod agent_delivery;
pub mod approvals;
pub mod archive_script;
pub mod asks;
pub mod attachments;
pub mod bots;
pub mod claude;
pub mod codex;
mod codex_rollout;
mod codex_server;
mod completion;
pub use completion::CompletionReader;
pub mod config;
pub mod context_usage;
mod continuation;
pub mod copies;
mod copilot;
mod database;
pub use continuation::InterruptedTurn;
use database::db_err;
pub use database::{CHATS_UNUSABLE, ChatTrouble, chat_troubles_met};
pub mod decided;
pub mod delegation;
pub mod edits;
pub mod events;
pub mod external;
pub mod files;
pub mod find;
pub use find::async_questions;
pub mod gates;
mod gemini_acp;
pub mod groups;
mod idle_compaction;
pub(crate) mod images;
pub mod import;
pub mod items;
pub mod kept;
pub mod limits;
pub mod live;
pub mod mailbox;
pub mod marks;
pub mod mcp_servers;
pub mod memory;
pub mod mentions;
pub mod model_list;
mod opencode;
mod opencode_server;
pub mod opencode_store;
mod opened_pulls;
pub mod options;
pub mod outputs;
mod paired;
mod plans;
pub mod questions;
pub mod queued;
pub mod quick;
pub mod reconnect;
mod references;
pub mod reply;
pub mod retries;
pub mod rewind;
pub mod webhooks;
pub use references::ReferenceWorkers;
pub mod runs;
pub mod said;
pub mod schedule;
mod sent_drafts;
pub mod shell_env;
pub mod signed_out;
pub mod sleep;
pub mod steps;
pub mod stopped;
pub mod subagents;
pub mod timing;
pub mod titles;
pub mod usage;
pub mod vault;
pub mod vault_titles;
mod wire;
use super::*;
use ruca_terminal::agents::installed;
use std::io::{BufRead, BufReader, Seek, Write};

const TURN_WORKER: &str = "__orca_chat_turn_v1";

/// Native Claude choices shared by the desktop and host model selectors.
pub const CLAUDE_MODELS: &[(&str, &str)] = &[
    ("fable", "Fable"),
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
];
/// Orca's Gemini choices. Without one, Gemini's own routing chooses.
pub const GEMINI_MODELS: &[(&str, &str)] = &[
    ("gemini-3.1-pro-preview", "Gemini 3.1 Pro Preview"),
    ("gemini-3.8-flash", "Gemini 3.8 Flash"),
    ("gemini-3-flash-preview", "Gemini 3 Flash Preview"),
    ("gemini-2.5-pro", "Gemini 2.5 Pro"),
    ("gemini-3.5-flash-lite", "Gemini 3.5 Flash Lite"),
];
/// The slash commands of its own that `claude --print` carries out, with Orca's words for them.
/// The runs of Codex and OpenCode read any command as text.
pub const CLAUDE_COMMANDS: &[(&str, &str)] = &[
    ("compact", "Summarize and compact the conversation"),
    ("init", "Initialize a CLAUDE.md"),
    ("review", "Review the current changes"),
    ("context", "Show context usage"),
];

/// Whether the message is a command that goes without the goal: of Claude's own, or any where the
/// goal could only stand in front of it, so that the agent would read it as text.
fn runs_command(provider: Provider, prompt: &str) -> bool {
    let Some(rest) = prompt.strip_prefix('/') else {
        return false;
    };
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    match provider {
        Provider::Claude => CLAUDE_COMMANDS.iter().any(|(known, _)| *known == name),
        // With another `/` it is a path.
        Provider::Copilot | Provider::Gemini => !name.is_empty() && !name.contains('/'),
        _ => false,
    }
}

/// Where a command for Claude begins in `prompt`, when something was put in front of the `message`
/// it begins, or 0.
fn command_at(provider: Provider, prompt: &str, message: &str) -> usize {
    let command = provider == Provider::Claude && message.starts_with('/');
    let front = prompt.strip_suffix(message).filter(|_| command);
    front.map_or(0, str::len)
}

const PROMPT_LIMIT: usize = 128 * 1024;
const RESULT_LIMIT: usize = 1024 * 1024;
const WORKER_DIED: &str = "Session ended before the provider completed";
const OWNER_STOPPED: &str = "Session stopped by owner";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
    Gemini,
    #[value(name = "opencode", alias = "opencode2")]
    OpenCode,
    Copilot,
    /// A saved conversation of an agent that only a later Ruca can run.
    #[value(skip)]
    #[serde(skip_deserializing)]
    Unsupported,
}
impl Provider {
    /// Whether a chat with it can be forked, and so have side chats.
    pub fn forks(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::OpenCode => "opencode",
            Self::Copilot => "copilot",
            Self::Unsupported => "unsupported",
        }
    }
    pub(super) fn parse(value: &str) -> io::Result<Self> {
        match value {
            "codex" => Ok(Self::Codex),
            "claude" => Ok(Self::Claude),
            "gemini" => Ok(Self::Gemini),
            "opencode" | "opencode2" => Ok(Self::OpenCode),
            "copilot" => Ok(Self::Copilot),
            _ => Err(invalid("unsupported chat provider")),
        }
    }
    /// The provider a saved row names. One this version does not know must not hide the rest.
    fn stored(value: &str) -> Self {
        Self::parse(value).unwrap_or(Self::Unsupported)
    }
    pub fn executable(self) -> io::Result<PathBuf> {
        Ok(self.installed()?.executable)
    }
    /// The agent that works for this provider, with the arguments it always takes.
    fn installed(self) -> io::Result<ruca_terminal::agents::Agent> {
        if self == Self::Unsupported {
            return Err(invalid(&format!(
                "This version of Ruca cannot run this conversation's agent. {}",
                ruca_workspace::program::update_to("continue it")
            )));
        }
        let find = || {
            let agents = installed();
            let named = |id: &str| agents.iter().find(|a| a.id == id);
            (self == Self::OpenCode)
                .then(|| named("opencode2"))
                .flatten()
                .or_else(|| named(self.name()))
                .cloned()
        };
        find()
            // It may be on the PATH that is just being read.
            .or_else(|| shell_env::settle().then(find).flatten())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} is unavailable on PATH", self.name()),
                )
            })
    }
    fn valid_session(self, id: &str) -> bool {
        match self {
            Self::OpenCode => opencode::session_id(id),
            _ => id.parse::<Uuid>().is_ok(),
        }
    }
}
#[derive(Debug, Serialize, Clone)]
pub struct Conversation {
    pub id: Uuid,
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<accounts::Binding>,
    pub provider: Provider,
    #[serde(serialize_with = "crate::serialize_path")]
    pub cwd: PathBuf,
    pub created_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<import::Source>,
}
#[derive(Debug, Serialize, Clone)]
pub struct Turn {
    pub number: u64,
    pub session: Uuid,
    pub state: String,
    /// As the agent got it. `mentions::shown` is what the user sees, and what is printed.
    #[serde(serialize_with = "mentions::serialize")]
    pub prompt: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub image_attachments: Vec<Uuid>,
    pub answer: String,
    pub error: Option<String>,
    pub created_ms: u64,
    /// The tool calls the provider reported, in order.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "mentions::serialize_steps"
    )]
    pub steps: Vec<steps::Step>,
    /// When the turn completed or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
    /// The next turn began with a fresh context: it was cleared once this one was over.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub context_cleared: bool,
}
enum Admission {
    Queued(Uuid, u32),
    Manual,
    /// Goes on with this turn, which was cut short.
    Continues(Uuid),
    InteractiveApprovals,
    InteractiveQuestions,
    /// A claimed run, sent in its own chat or in the conversation it continues.
    Schedule {
        schedule: Uuid,
        run: Uuid,
    },
    Event,
}
/// Asks, under the write lock, whether the turn to continue is still the one that was offered.
type StillCurrent<'a> = &'a dyn Fn(&Connection) -> io::Result<bool>;
pub struct Chats {
    store: Store,
    db: Connection,
    observe_pressure: bool,
    attended: bool,
    /// The IDs a window kept the message under that is sent with this.
    draft: Vec<Uuid>,
    scheduler_run: std::cell::RefCell<Option<schedule::guard::Lease>>,
    before_terminal: Option<schedule::Prepare>,
}

const DATABASE: &str = "chats.sqlite3";

fn current_wal_schema(db: &Connection) -> io::Result<bool> {
    let form = || -> rusqlite::Result<(i64, bool)> {
        let version = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let mode = |r: &rusqlite::Row<'_>| Ok(r.get::<_, String>(0)? == "wal");
        Ok((version, db.pragma_query_value(None, "journal_mode", mode)?))
    };
    match form() {
        Ok((version, wal)) => {
            database::refuse_newer(db, version)?;
            Ok(wal && version == CHAT_SCHEMA_VERSION)
        }
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => Ok(false),
        Err(e) => Err(db_err(e)),
    }
}

/// Older clients may still hold a read lock while trying to switch to WAL.
/// SQLite can return BUSY immediately during that upgrade, bypassing busy_timeout.
fn patiently<T>(step: impl Fn() -> rusqlite::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match step() {
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20))
            }
            done => return done.map_err(db_err),
        }
    }
}

fn prepare_chat_database(db: &mut Connection) -> io::Result<()> {
    patiently(|| db.execute_batch("PRAGMA journal_mode=WAL;"))?;
    initialize_schema(db)
}

// Earlier releases created chat tables without setting user_version.
pub(crate) const CHAT_SCHEMA_VERSION: i64 = 8;
fn initialize_schema(db: &mut Connection) -> io::Result<()> {
    let version = |db: &Connection| {
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .map_err(db_err)
    };
    if version(db)? == CHAT_SCHEMA_VERSION {
        return Ok(());
    }
    let schema = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    match version(&schema)? {
        CHAT_SCHEMA_VERSION => return Ok(()),
        7 => return finish_queue_images(schema),
        6 => return finish_webhook_minutes(schema),
        5 => return finish_retention_schema(schema),
        4 => return finish_webhook_schema(schema),
        3 => return finish_pressure_schema(schema),
        2 => return finish_scheduler_schema(schema),
        1 => return finish_image_schema(schema),
        0 => (),
        _ => return Err(database::newer()),
    }
    schema.execute_batch("
          CREATE TABLE IF NOT EXISTS chats(id TEXT PRIMARY KEY, cwd BLOB NOT NULL, provider TEXT NOT NULL, thread TEXT, created INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS turns(number INTEGER PRIMARY KEY, chat TEXT NOT NULL, session TEXT NOT NULL UNIQUE, prompt TEXT NOT NULL,
          state TEXT NOT NULL, answer TEXT NOT NULL DEFAULT '', error TEXT, created INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS chat_imports(chat TEXT PRIMARY KEY,format TEXT NOT NULL,source_id TEXT NOT NULL,provider_id TEXT,title TEXT,
              UNIQUE(format,source_id));
          CREATE TABLE IF NOT EXISTS chat_import_lineage(chat TEXT PRIMARY KEY,lineage TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS bots(id TEXT PRIMARY KEY, cwd BLOB NOT NULL, provider TEXT NOT NULL, role TEXT NOT NULL, created INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS bot_composio_tools(bot TEXT NOT NULL,user_id TEXT NOT NULL,tools TEXT NOT NULL,PRIMARY KEY(bot,user_id));
          CREATE TABLE IF NOT EXISTS bot_prompts(bot TEXT NOT NULL,name TEXT NOT NULL,prompt TEXT NOT NULL,PRIMARY KEY(bot,name));
          CREATE TABLE IF NOT EXISTS bot_work(chat TEXT PRIMARY KEY,bot TEXT NOT NULL,title TEXT NOT NULL,created INTEGER NOT NULL,error TEXT);
          CREATE TABLE IF NOT EXISTS bot_handoff_grants(sender TEXT NOT NULL,target TEXT NOT NULL,generation TEXT NOT NULL,
              PRIMARY KEY(sender,target),CHECK(sender!=target));
          CREATE TABLE IF NOT EXISTS bot_handoffs(id TEXT PRIMARY KEY,sender TEXT NOT NULL,target TEXT NOT NULL,grant_generation TEXT NOT NULL,
              parent TEXT NOT NULL,child TEXT NOT NULL UNIQUE,turn INTEGER NOT NULL UNIQUE,saved TEXT NOT NULL);
          CREATE INDEX IF NOT EXISTS bot_handoffs_parent ON bot_handoffs(parent,turn);
          CREATE TABLE IF NOT EXISTS scheduled_work(schedule TEXT NOT NULL,slot INTEGER NOT NULL,chat TEXT NOT NULL UNIQUE,PRIMARY KEY(schedule,slot));
          CREATE TABLE IF NOT EXISTS bot_event_triggers(id TEXT PRIMARY KEY,bot TEXT NOT NULL,name TEXT NOT NULL,prompt TEXT NOT NULL,
              source TEXT NOT NULL,event TEXT NOT NULL,subject TEXT,enabled INTEGER NOT NULL,created INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS bot_external_scopes(scope TEXT PRIMARY KEY,trigger_id TEXT);
          CREATE TABLE IF NOT EXISTS bot_external_work(chat TEXT PRIMARY KEY,scope TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS bot_external_seen(scope TEXT NOT NULL,key TEXT NOT NULL,chat TEXT NOT NULL,
              PRIMARY KEY(scope,key));
          CREATE TABLE IF NOT EXISTS bot_events(trigger_id TEXT NOT NULL,key TEXT NOT NULL,subject TEXT,occurred INTEGER NOT NULL,
              chat TEXT NOT NULL,PRIMARY KEY(trigger_id,key));
          CREATE TABLE IF NOT EXISTS bot_event_queue(chat TEXT PRIMARY KEY,trigger_id TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS scheduler_pause(id INTEGER PRIMARY KEY CHECK(id=1),since_ms INTEGER NOT NULL);
          CREATE TRIGGER IF NOT EXISTS dequeue_bot_event AFTER INSERT ON turns
              BEGIN DELETE FROM bot_event_queue WHERE chat=NEW.chat; END;
          CREATE INDEX IF NOT EXISTS bot_events_chat ON bot_events(chat);
          CREATE INDEX IF NOT EXISTS bot_events_subject ON bot_events(trigger_id,subject,occurred);
          CREATE INDEX IF NOT EXISTS bot_tasks ON bot_work(bot,created);
          CREATE INDEX IF NOT EXISTS chat_turns ON turns(chat,number);
          CREATE UNIQUE INDEX IF NOT EXISTS single_turn ON turns(chat) WHERE state IN ('queued','running');").map_err(db_err)?;
    accounts::initialize(&schema).map_err(db_err)?;
    schedule::initialize(&schema).map_err(db_err)?;
    config::initialize(&schema).map_err(db_err)?;
    groups::initialize(&schema).map_err(db_err)?;
    gates::initialize(&schema).map_err(db_err)?;
    runs::initialize(&schema).map_err(db_err)?;
    items::initialize(&schema).map_err(db_err)?;
    memory::initialize(&schema).map_err(db_err)?;
    attachments::schema(&schema)?;
    queued::schema(&schema)?;
    options::schema(&schema)?;
    finish_image_schema(schema)
}
fn finish_image_schema(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    let present: bool = schema
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('turns') WHERE name='image_ids')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if !present {
        schema
            .execute_batch("ALTER TABLE turns ADD COLUMN image_ids TEXT NOT NULL DEFAULT '[]'")
            .map_err(db_err)?;
    }
    let stepped: bool = schema
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('turns') WHERE name='steps')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if !stepped {
        schema
            .execute_batch(
                "ALTER TABLE turns ADD COLUMN steps TEXT NOT NULL DEFAULT '[]';
                 ALTER TABLE turns ADD COLUMN finished INTEGER;",
            )
            .map_err(db_err)?;
    }
    finish_scheduler_schema(schema)
}
fn finish_scheduler_schema(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    let has_reason: bool = schema
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('scheduler_pause') WHERE name='reason')",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if !has_reason {
        schema.execute_batch("ALTER TABLE scheduler_pause ADD COLUMN reason TEXT NOT NULL DEFAULT 'operator' CHECK(reason IN ('operator','unclean_host_death'))").map_err(db_err)?;
    }
    schema.execute_batch("CREATE TABLE IF NOT EXISTS scheduler_runs(slot INTEGER PRIMARY KEY CHECK(slot>=0),token TEXT NOT NULL,boot TEXT NOT NULL)").map_err(db_err)?;
    finish_pressure_schema(schema)
}
fn finish_pressure_schema(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    schedule::pressure::schema(&schema)?;
    finish_webhook_schema(schema)
}
fn finish_webhook_schema(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    webhooks::schema(&schema)?;
    finish_retention_schema(schema)
}
fn finish_retention_schema(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    webhooks::inspection::schema(&schema)?;
    finish_webhook_minutes(schema)
}
fn finish_webhook_minutes(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    webhooks::minutes::schema(&schema)?;
    finish_queue_images(schema)
}
fn finish_queue_images(schema: rusqlite::Transaction<'_>) -> io::Result<()> {
    let present: bool = schema
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('chat_prompts') WHERE name='image_ids')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    if !present {
        schema
            .execute_batch(
                "ALTER TABLE chat_prompts ADD COLUMN image_ids TEXT NOT NULL DEFAULT '[]'",
            )
            .map_err(db_err)?;
    }
    schema
        .pragma_update(None, "user_version", CHAT_SCHEMA_VERSION)
        .map_err(db_err)?;
    schema.commit().map_err(db_err)
}
/// What [`read_turn`] reads, before whether the context was cleared.
const TURN: &str = "number,session,state,prompt,answer,error,created,image_ids,steps,finished";
fn read_turn(row: &rusqlite::Row<'_>) -> io::Result<Turn> {
    let state: String = row.get(2).map_err(db_err)?;
    let mut steps: Vec<steps::Step> =
        serde_json::from_str(&row.get::<_, String>(8).map_err(db_err)?)?;
    subagents::ended(&mut steps, &state);
    Ok(Turn {
        number: row.get(0).map_err(db_err)?,
        session: row
            .get::<_, String>(1)
            .map_err(db_err)?
            .parse()
            .map_err(io::Error::other)?,
        state,
        prompt: row.get(3).map_err(db_err)?,
        image_attachments: serde_json::from_str(&row.get::<_, String>(7).map_err(db_err)?)?,
        answer: row.get(4).map_err(db_err)?,
        error: row.get(5).map_err(db_err)?,
        created_ms: row.get(6).map_err(db_err)?,
        steps,
        finished_ms: row.get(9).map_err(db_err)?,
        context_cleared: row.get(10).map_err(db_err)?,
    })
}
/// The newest `limit` turns of a chat, or those `before` one: chat, upper bound and limit.
fn page(id: Uuid, before: Option<u64>, limit: u16) -> impl rusqlite::Params {
    let last = i64::MAX as u64;
    let before = before.unwrap_or(last).min(last);
    (id.to_string(), before, limit.clamp(1, 100))
}
impl Chats {
    pub fn create(&self, cwd: &Path, provider: Provider) -> io::Result<Uuid> {
        self.create_with_account(cwd, provider, None)
    }
    pub fn create_with_account(
        &self,
        cwd: &Path,
        provider: Provider,
        account: Option<&str>,
    ) -> io::Result<Uuid> {
        let cwd = cwd.canonicalize()?;
        if !cwd.is_dir() {
            return Err(invalid("chat workspace must be a directory"));
        }
        match account {
            Some(name) => self.create_bound_chat(&cwd, provider, name),
            None => self.insert_chat(&cwd, provider),
        }
    }
    fn insert_chat(&self, cwd: &Path, provider: Provider) -> io::Result<Uuid> {
        if provider == Provider::Unsupported {
            provider.executable()?;
        }
        let id = Uuid::new_v4();
        self.db
            .execute(
                "INSERT INTO chats(id,cwd,provider,created) VALUES(?,?,?,?)",
                params![
                    id.to_string(),
                    serde_json::to_vec(cwd.as_os_str())?,
                    provider.name(),
                    now()
                ],
            )
            .map_err(db_err)?;
        Ok(id)
    }
    /// Removes a chat that was made for a message which then could not be sent. One that has a
    /// message by now stays.
    pub fn discard_unsent(&self, id: Uuid) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let id = id.to_string();
        let used: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=?1
                 UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1
                 UNION ALL SELECT 1 FROM chat_rewind_undos WHERE of_chat=?1)",
                [&id],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !used {
            plans::set(&tx, &id, false)?;
            bots::delete::release(&tx, &id, None)?;
        }
        tx.commit().map_err(db_err)
    }
    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
        let decode = |field: usize, e: Box<dyn std::error::Error + Send + Sync>| {
            rusqlite::Error::FromSqlConversionFailure(field, rusqlite::types::Type::Text, e)
        };
        let id: String = r.get(0)?;
        let cwd: Vec<u8> = r.get(1)?;
        let provider: String = r.get(2)?;
        Ok(Conversation {
            id: id.parse().map_err(|e| decode(0, Box::new(e)))?,
            cwd: PathBuf::from(
                serde_json::from_slice::<OsString>(&cwd).map_err(|e| decode(1, Box::new(e)))?,
            ),
            provider: Provider::stored(&provider),
            created_ms: r.get(3)?,
            title: r.get(4)?,
            account: match r.get(9)? {
                Some(name) => Some(accounts::Binding {
                    name,
                    active: r.get(10)?,
                }),
                None => None,
            },
            imported: match r.get(5)? {
                Some(format) => Some(import::Source {
                    format,
                    session_id: r.get(6)?,
                    provider_session_id: r.get(7)?,
                    lineage: r
                        .get::<_, Option<String>>(8)?
                        .map(|json| serde_json::from_str(&json))
                        .transpose()
                        .map_err(|e| decode(8, Box::new(e)))?
                        .unwrap_or_default(),
                }),
                None => None,
            },
        })
    }
    pub fn list(&self) -> io::Result<Vec<Conversation>> {
        self.listed(None)
    }
    /// The conversations of one workspace, by its canonical path as they were created with it.
    pub fn list_in(&self, cwd: &Path) -> io::Result<Vec<Conversation>> {
        self.listed(Some(cwd))
    }
    fn listed(&self, cwd: Option<&Path>) -> io::Result<Vec<Conversation>> {
        let cwd = cwd
            .map(|cwd| serde_json::to_vec(cwd.as_os_str()))
            .transpose()?;
        // One query for both could not use the index on the folder.
        let of = if cwd.is_some() {
            "c.cwd=?1"
        } else {
            "?1 IS NULL"
        };
        self.listed_by(of, cwd)
    }
    /// Those of which `of` holds, where `?1` is `cwd`.
    fn listed_by(&self, of: &str, cwd: Option<Vec<u8>>) -> io::Result<Vec<Conversation>> {
        let sql = titles::select(
            &self.db,
            &format!("SELECT id,cwd,c.provider,created,coalesce(:native_title,chat_imports.title,
                (SELECT title FROM bot_work WHERE chat=c.id),
                (SELECT name FROM bot_threads WHERE chat=c.id)),
                format,source_id,provider_id,(SELECT lineage FROM chat_import_lineage WHERE chat=c.id),
                account.name,account.active,
                (SELECT substr(prompt,1,512) FROM turns WHERE chat=c.id ORDER BY number LIMIT 1)
             FROM chats c LEFT JOIN chat_imports ON chat_imports.chat=c.id
             LEFT JOIN chat_account_homes account ON account.chat=c.id
             WHERE {of}
               AND c.id NOT IN (SELECT chat FROM ended_unstarted_runs) ORDER BY created DESC,id"),
        )?;
        let sql = sleep::awake_list(&self.db, sql)?;
        let mut q = self.db.prepare(&sql).map_err(db_err)?;
        q.query_map([cwd], |r| {
            let mut row = Self::row(r)?;
            if row.title.is_none() {
                row.title = r
                    .get::<_, Option<String>>(11)?
                    .as_deref()
                    .and_then(|text| vault_titles::display_text(text, 60));
            }
            Ok(row)
        })
        .map_err(db_err)?
        .map(|r| r.map_err(db_err))
        .collect()
    }
    /// The turns that finished after `after_ms`, oldest first: their conversation, how they
    /// ended, and when.
    pub fn finished_since(&self, after_ms: u64) -> io::Result<Vec<(Uuid, String, u64)>> {
        let mut query = self
            .db
            .prepare(&format!(
                "SELECT chat,state,finished FROM turns t
                 WHERE finished>? AND NOT {} AND chat IN (SELECT id FROM chats) ORDER BY finished",
                rewind::COPIED
            ))
            .map_err(db_err)?;
        let rows = query
            .query_map([after_ms as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(db_err)?;
        rows.map(|row| {
            let (chat, state, at) = row.map_err(db_err)?;
            Ok((chat.parse().map_err(io::Error::other)?, state, at as u64))
        })
        .collect()
    }

    /// The provider's own id for the conversation, once a turn has given one: what its CLI
    /// resumes.
    pub fn thread(&self, id: Uuid) -> io::Result<Option<String>> {
        self.db
            .query_row(
                "SELECT thread FROM chats WHERE id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    pub fn info(&self, id: Uuid) -> io::Result<Conversation> {
        let sql=titles::select(
            &self.db,
            "SELECT id,cwd,c.provider,created,coalesce(:native_title,chat_imports.title),
                format,source_id,provider_id,(SELECT lineage FROM chat_import_lineage WHERE chat=c.id),
                account.name,account.active FROM chats c LEFT JOIN chat_imports ON chat_imports.chat=c.id
                LEFT JOIN chat_account_homes account ON account.chat=c.id WHERE id=?",
        )?;
        self.db
            .query_row(&sql, [id.to_string()], Self::row)
            .map_err(db_err)
    }
    fn reconcile(&self, id: Uuid) -> io::Result<()> {
        let active: Option<(String, u64, bool)> = self
            .db
            .query_row(
                "SELECT session,created,state='queued' FROM turns WHERE chat=? AND state IN ('queued','running')",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((sid, created, queued)) = active {
            let ended = match self.store.open(sid.parse().map_err(io::Error::other)?) {
                Ok(s) => {
                    let ended = !matches!(s.info()?.state, State::Starting | State::Running);
                    if ended && !s.stop_requested()? {
                        stopped::record(&self.db, &sid)?;
                    }
                    ended
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let wait = LATEST_START.as_millis() as u64;
                    // A clock moved back leaves a turn that never started in the future.
                    now().saturating_sub(created) > wait
                        || (queued && created.saturating_sub(now()) > wait)
                }
                Err(e) => return Err(e),
            };
            if ended {
                live::rescue(self, &sid)?;
                self.db.execute("UPDATE turns SET state='interrupted',error=? WHERE session=? AND state IN ('queued','running')",[WORKER_DIED,&sid]).map_err(db_err)?;
                let _ = images::cleanup(&self.store.root.join(sid));
            }
        }
        Ok(())
    }
    /// Visit one conversation's message bodies, newest turn first, from a single
    /// snapshot. A local Find can stop on a changed query without loading the
    /// history's attachments, tool activity or a profile-wide search index.
    /// Between prompt and answer come the messages that went into the turn, the steps that part the
    /// answer, and what the agent program decided by itself.
    /// Return `false` from `visit` to stop before the next turn.
    pub fn visit_messages(
        &self,
        id: Uuid,
        mut visit: impl FnMut(u64, &str, &[steps::Step], &str) -> bool,
    ) -> io::Result<()> {
        self.info(id)?;
        let mut query = self
            .db
            .prepare(
                "SELECT number,prompt,answer,CASE WHEN instr(steps,'\"steer\"')
                    OR instr(steps,'\"after\"') OR instr(steps,'\"notice\"') THEN steps ELSE '[]' END
                 FROM turns WHERE chat=? ORDER BY number DESC",
            )
            .map_err(db_err)?;
        let mut rows = query.query([id.to_string()]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let text = |i: usize| {
                row.get_ref(i)
                    .map_err(db_err)?
                    .as_str()
                    .map_err(io::Error::other)
            };
            let mut steps: Vec<steps::Step> = serde_json::from_str(text(3)?)?;
            steps.retain(|step| step.after().is_some() || step.notice.is_some());
            if !visit(row.get(0).map_err(db_err)?, text(1)?, &steps, text(2)?) {
                break;
            }
        }
        Ok(())
    }

    pub fn history(&self, id: Uuid, before: Option<u64>, limit: u16) -> io::Result<Vec<Turn>> {
        self.info(id)?;
        self.reconcile(id)?;
        let mut q = self
            .db
            .prepare(&format!(
                "SELECT {TURN},{} FROM turns WHERE chat=? AND number<? ORDER BY number DESC LIMIT ?",
                self.cleared()?
            ))
            .map_err(db_err)?;
        let mut rows = q.query(page(id, before, limit)).map_err(db_err)?;
        let mut turns = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            turns.push(read_turn(row)?);
        }
        turns.reverse();
        Ok(turns)
    }
    /// Whether the context was cleared after a turn, as SQL. The table is made by the first clear.
    fn cleared(&self) -> io::Result<&'static str> {
        let there = self.db.table_exists(None, "chat_context_clears");
        Ok(if there.map_err(db_err)? {
            "EXISTS(SELECT 1 FROM chat_context_clears c WHERE c.chat=turns.chat AND c.after_turn=turns.number)"
        } else {
            "0"
        })
    }
    fn stop_owned_turns(&self, turns: &[u64], reason: &str) -> io::Result<usize> {
        let mut stopped = 0;
        let mut sessions = Vec::new();
        for turn in turns {
            // If the worker has not claimed the turn, cancel admission before it can start.
            let changed = self
                .db
                .execute(
                    "UPDATE turns SET state='canceled',error=? WHERE number=? AND state='queued'",
                    params![reason, turn],
                )
                .map_err(db_err)?;
            if changed != 0 {
                stopped += 1;
                continue;
            }
            let sid: Option<String> = self
                .db
                .query_row(
                    "SELECT session FROM turns WHERE number=? AND state='running'",
                    [turn],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if let Some(sid) = sid {
                let session = self.store.open(sid.parse().map_err(io::Error::other)?)?;
                session.stop()?;
                sessions.push(session);
                stopped += 1;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        for session in sessions {
            session.wait_stopped(deadline)?
        }
        Ok(stopped)
    }
    pub fn cancel(&self, id: Uuid) -> io::Result<()> {
        let turn = self
            .history(id, None, 1)?
            .into_iter()
            .next()
            .filter(|t| matches!(t.state.as_str(), "queued" | "running"))
            .ok_or_else(|| invalid("no active chat turn"))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.store.open(turn.session) {
                Ok(session) => {
                    queued::upcoming::stop_asked(&self.db, turn.session)?;
                    return session.stop();
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20))
                }
                Err(e) => return Err(e),
            }
        }
    }
    fn check_manual(&self, id: Uuid) -> io::Result<()> {
        let managed: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=?1 UNION ALL SELECT 1 FROM run_workers WHERE chat=?1)",
            [id.to_string()],|r|r.get(0)).map_err(db_err)?;
        if managed {
            return Err(invalid(
                "Use the owning group or run to start a worker turn",
            ));
        }
        Ok(())
    }
    pub fn send(&self, id: Uuid, prompt: &str, worker_exe: &Path) -> io::Result<u64> {
        self.send_with_images(id, prompt, worker_exe, &[])
    }
    pub fn send_with_images(
        &self,
        id: Uuid,
        prompt: &str,
        worker_exe: &Path,
        images: &[Uuid],
    ) -> io::Result<u64> {
        self.check_manual(id)?;
        self.admit_turn(id, prompt, worker_exe, Admission::Manual, images)
    }
    /// Opt in for a single local Gemini image turn. No session-wide flag
    /// survives this admission or transfers to another queued message.
    pub fn send_with_interactive_approvals(
        &self,
        id: Uuid,
        prompt: &str,
        worker_exe: &Path,
        images: &[Uuid],
    ) -> io::Result<u64> {
        if images.is_empty() || self.info(id)?.provider != Provider::Gemini {
            return Err(invalid("Interactive approvals require a Gemini image turn"));
        }
        self.check_manual(id)?;
        self.admit_turn(
            id,
            prompt,
            worker_exe,
            Admission::InteractiveApprovals,
            images,
        )
    }
    fn send_turn(
        &self,
        id: Uuid,
        prompt: &str,
        worker_exe: &Path,
        admission: Admission,
    ) -> io::Result<u64> {
        self.admit_turn(id, prompt, worker_exe, admission, &[])
    }
    fn admit_turn(
        &self,
        id: Uuid,
        prompt: &str,
        worker_exe: &Path,
        admission: Admission,
        images: &[Uuid],
    ) -> io::Result<u64> {
        self.admit_if_current(id, prompt, worker_exe, admission, images, None)?
            .ok_or_else(|| invalid("turn is no longer current"))
    }

    fn admit_if_current(
        &self,
        id: Uuid,
        prompt: &str,
        worker_exe: &Path,
        admission: Admission,
        images: &[Uuid],
        still_current: Option<StillCurrent<'_>>,
    ) -> io::Result<Option<u64>> {
        if prompt.trim().is_empty() || prompt.len() > PROMPT_LIMIT {
            return Err(invalid("send a nonempty prompt up to 128 KiB"));
        }
        let info = self.info(id)?;
        if info.imported.is_some() {
            return Err(invalid("imported chat history is read-only"));
        }
        if info.account.as_ref().is_some_and(|a| !a.active) {
            return Err(accounts::revoked());
        }
        images::validate(&self.db, id, images)?;
        let image_ids = serde_json::to_string(images)?;
        info.provider.executable()?;
        self.reconcile(id)?;
        let worker = worker_exe.canonicalize()?;
        let (sid, revision) = match admission {
            Admission::Queued(id, rev) => (id, Some(rev)),
            _ => (Uuid::new_v4(), None),
        };
        let (schedule, run) = match admission {
            Admission::Schedule { schedule, run } => (Some(schedule.to_string()), Some(run)),
            _ => (None, None),
        };
        // A suspended scheduler must not submit a stale reservation after a later slot has started.
        let automatic = matches!(admission, Admission::Schedule { .. } | Admission::Event);
        let interactive = matches!(admission, Admission::InteractiveApprovals);
        let questions = matches!(admission, Admission::InteractiveQuestions);
        let by_hand = self.by_hand(id, &admission)?;
        let asks = by_hand && self.may_ask(id, info.provider)?;
        let of_draft = matches!(admission, Admission::Manual) && !self.draft.is_empty();
        let tx = (automatic
            || interactive
            || questions
            || by_hand
            || of_draft
            || still_current.is_some())
        .then(|| rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate))
        .transpose()
        .map_err(db_err)?;
        let db = tx.as_deref().unwrap_or(&self.db);
        let plan = match admission {
            Admission::Queued(..) => plans::on(db, &sid.to_string())?,
            Admission::Manual | Admission::Continues(_) if asks => plans::on(db, &id.to_string())?,
            _ => false,
        };
        if plan && !asks {
            return Err(invalid(
                "This message was written in Plan mode. Send it from its chat in Ruca on the desktop.",
            ));
        }
        // A different client can finish a whole turn between the click and
        // this insert. Check the exact turn to continue under the write lock.
        if let Some(current) = still_current
            && !current(db)?
        {
            return Ok(None);
        }
        let changed=db.execute("INSERT INTO turns(chat,session,prompt,state,created,image_ids)
            SELECT ?1,?2,?3,'queued',?4,?8 WHERE
            NOT EXISTS(SELECT 1 FROM json_each(?8) i WHERE NOT EXISTS(
                SELECT 1 FROM chat_attachments a WHERE a.id=i.value AND a.chat=?1 AND a.ready=1))
            AND NOT EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running'))
            AND (?7 IS NULL OR EXISTS(SELECT 1 FROM chat_prompts WHERE id=?2 AND chat=?1 AND revision=?7 AND prompt=?3 AND image_ids=?8))
            AND (?5 IS NULL OR EXISTS(SELECT 1 FROM scheduled_work sw JOIN schedule_definitions s ON s.id=sw.schedule
                 JOIN bot_work w ON w.chat=sw.chat
                 WHERE sw.chat=?9 AND s.id=?5 AND s.enabled=1 AND s.bot NOT IN (SELECT bot FROM paused_bots) AND s.bot=w.bot AND s.name=w.title AND s.prompt=?3
                   AND sw.rowid=(SELECT max(rowid) FROM scheduled_work WHERE schedule=?5)))
            AND (NOT ?6 OR (NOT EXISTS(SELECT 1 FROM scheduler_blocked) AND NOT EXISTS(SELECT 1 FROM turns WHERE chat=?1)
                 AND EXISTS(SELECT 1 FROM bot_event_queue e JOIN bot_event_triggers t ON e.trigger_id=t.id
                            JOIN bot_work w ON w.chat=e.chat WHERE e.chat=?1 AND t.enabled AND t.bot NOT IN (SELECT bot FROM paused_bots) AND w.error IS NULL)))",
            params![id.to_string(),sid.to_string(),prompt,now(),schedule,matches!(admission,Admission::Event),revision,image_ids,run.map(|r| r.to_string())]).map_err(db_err)?;
        if changed == 0 {
            for &image in images {
                attachments::get(&self.db, id, image)?;
            }
            if revision.is_some()
                && let Some(n) = self.queue_receipt(id, sid)?
            {
                return Ok(Some(n));
            }
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                if !matches!(
                    admission,
                    Admission::Manual
                        | Admission::Continues(_)
                        | Admission::InteractiveApprovals
                        | Admission::InteractiveQuestions
                ) {
                    "triggered work is no longer eligible"
                } else {
                    "conversation already has a running turn"
                },
            ));
        }
        let n = db.last_insert_rowid() as u64;
        let copies = if let Some(run) = run {
            self.record_run_turn(run, id, n)?
        } else {
            files::Publication::default()
        };
        if interactive {
            self.enable_turn_approvals(id, sid)?;
        }
        if questions {
            self.enable_turn_questions(id, sid)?;
        }
        if by_hand {
            bots::by_hand::mark(db, id, sid)?;
        }
        if of_draft {
            self.note_draft(db)?;
        }
        if asks {
            self.enable_asks(sid)?;
        }
        if plan {
            plans::set(db, &sid.to_string(), true)?;
            // Also for a queued message: a turn cut short goes on in the chat's mode.
            plans::set(db, &id.to_string(), true)?;
        }
        if let Some(tx) = tx {
            let lease = if automatic {
                self.prepare_scheduler_lease(&tx)?
            } else {
                None
            };
            copies.commit(tx)?;
            if lease.is_some() {
                *self.scheduler_run.borrow_mut() = lease;
            }
        }
        let child = self.launch_provider_turn(sid, &info.cwd, info.provider, &worker)?;
        if automatic
            && let Some(lease) = self.scheduler_run.borrow_mut().as_mut()
            && let Some(child) = child
        {
            lease.monitor.started(sid, child);
        }
        Ok(Some(n))
    }

    fn start_provider_turn(
        &self,
        sid: Uuid,
        cwd: &Path,
        provider: Provider,
        worker: &Path,
    ) -> io::Result<()> {
        self.launch_provider_turn(sid, cwd, provider, worker)
            .map(|_| ())
    }
    fn launch_provider_turn(
        &self,
        sid: Uuid,
        cwd: &Path,
        provider: Provider,
        worker: &Path,
    ) -> io::Result<Option<crate::WorkerProcess>> {
        let args = [
            worker.as_os_str().to_owned(),
            TURN_WORKER.into(),
            sid.to_string().into(),
        ];
        match self.shell_environment(sid).and_then(|variables| {
            self.store.start_as(
                sid,
                cwd,
                &args,
                worker,
                Some(super::Purpose::Turn(provider.name(), &variables)),
                None,
            )
        }) {
            Ok(session) => Ok(session.worker),
            Err(err) => {
                self.db
                    .execute(
                        "UPDATE turns SET state=?, error=? WHERE session=? AND state='queued'",
                        params![crate::not_started(&err), err.to_string(), sid.to_string()],
                    )
                    .map_err(db_err)?;
                Err(err)
            }
        }
    }
}

pub(super) fn run_turn_if_requested() -> bool {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(TURN_WORKER)) {
        return false;
    }
    let result = (|| -> io::Result<()> {
        let sid = args
            .next()
            .and_then(|s| s.to_str().and_then(|s| s.parse::<Uuid>().ok()))
            .ok_or_else(|| invalid("missing turn id"))?;
        let chats = Store::open_default()?.chats()?;
        let changed = chats
            .db
            .execute(
                "UPDATE turns SET state='running' WHERE session=? AND state='queued'",
                [sid.to_string()],
            )
            .map_err(db_err)?;
        if changed != 1 {
            return Err(invalid("turn already started"));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let over = crate::resources::turn_tree::guard().ok();
        let scrub = bots::own_tools::launch::scrub;
        // Without one the turn goes ahead, and Rewind says that there is none.
        let _ = chats.snapshot_files(sid);
        let _ = chats.hide_files_put_away(sid);
        let result = chats
            .run_provider(sid, true)
            .or_else(|e| match live::unknown(&e) {
                true => chats.run_provider(sid, false),
                false => Err(e),
            })
            .map_err(|e| {
                let said = scrub(&e.to_string());
                match signed_out::is(&e) {
                    true => signed_out::error(&said),
                    false => io::Error::new(e.kind(), said),
                }
            });
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if over.is_some_and(|over| over.load(std::sync::atomic::Ordering::Acquire)) {
            crate::resources::turn_tree::wait_for_end();
        }
        match &result {
            Ok(()) => {
                // A completion reader skips a time that is long past, so each try takes a new one.
                crate::outlast(|| async_questions::complete(&chats.db, sid, now()))?;
                live::forget(&chats.store.root, &sid.to_string());
            }
            Err(e) => {
                // Stopping the PTY can close the provider pipe before
                // the session supervisor writes its terminal state. Keep
                // that intentional stop distinct from a provider failure.
                let stopping = chats
                    .store
                    .open(sid)
                    .and_then(|session| session.stop_requested())
                    .unwrap_or(false);
                let (state, error) = if stopping {
                    ("interrupted", OWNER_STOPPED.to_owned())
                } else if e.kind() == io::ErrorKind::Interrupted {
                    // The turn has to end even if its offer cannot be kept.
                    let _ = stopped::record(&chats.db, &sid.to_string());
                    ("interrupted", WORKER_DIED.to_owned())
                } else if signed_out::is(e) {
                    ("failed", chats.lost_sign_in(sid, e))
                } else {
                    ("failed", e.to_string())
                };
                let sql = "UPDATE turns SET state=?,error=?,finished=? WHERE session=? AND state='running'";
                let end = || {
                    let values = params![state, error, now(), sid.to_string()];
                    chats.db.execute(sql, values)
                };
                crate::outlast(end)?;
            }
        }
        // Only now is it known whether the agent got the message, which ends the undo of a rewind.
        let _ = chats.tidy_undos();
        let _ = chats.tidy_snapshots(sid);
        result
    })();
    if let Err(e) = result {
        eprintln!("ruca-chat: {e}");
        std::process::exit(1)
    }
    true
}

impl Chats {
    fn store_steps(&self, sid: Uuid, taken: &mut [steps::Step]) -> io::Result<()> {
        images::keep(&self.db, sid, taken);
        steps::long::bound(taken);
        outputs::keep(&self.db, sid, taken);
        let taken = serde_json::to_string(taken)?;
        let store = "UPDATE turns SET steps=? WHERE session=?";
        self.keep(store, params![taken, sid.to_string()])
    }

    /// A write of the turn that runs. Its agent waits at a full pipe meanwhile, and stopping the
    /// session ends this process too.
    fn keep(&self, sql: &str, values: &[&dyn rusqlite::ToSql]) -> io::Result<()> {
        crate::outlast(|| self.db.execute(sql, values)).map(drop)
    }

    /// `parts`: whether Claude is asked for its messages while it writes them.
    fn run_provider(&self, sid: Uuid, parts: bool) -> io::Result<()> {
        let (id, prompt, previous, handoff, image_ids): (String, String, Option<String>, bool, String) = self.db.query_row(
            "SELECT chat,prompt,thread,EXISTS(SELECT 1 FROM bot_handoffs WHERE turn=turns.number), turns.image_ids
             FROM turns JOIN chats ON chats.id=turns.chat WHERE session=?",
            [sid.to_string()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))
        ).map_err(db_err)?;
        let info = self.info(id.parse().map_err(io::Error::other)?)?;
        let message = prompt.clone();
        let prompt = if previous.is_none() {
            self.bot_context(&id, prompt)?
        } else {
            prompt
        };
        let options = self.stored_options(info.id)?;
        let (prompt, look) =
            self.look_around_input(sid, info.provider, options.permission.as_deref(), prompt)?;
        self.check_queue_batch_target(sid, &info, previous.as_deref(), &options)?;
        self.check_coordinator_input(
            sid,
            &info,
            &prompt,
            previous.is_some(),
            &options,
            &image_ids,
        )?;
        // An agent runs a command only when it starts the message.
        let goal = options
            .goal
            .as_ref()
            .filter(|_| !runs_command(info.provider, &prompt));
        let prompt = if let Some(goal) = goal {
            format!("Conversation goal:\n{goal}\n\nMessage:\n{prompt}")
        } else {
            prompt
        };
        let provider = info.provider;
        let command = command_at(provider, &prompt, &message);
        let mut extra = self.run_extra_args(&id, provider)?;
        // A setting the owner chose for this conversation wins. Codex refuses a repeated one.
        extra.retain(|arg| match arg.kind {
            schedule::extra_args::Kind::Model => options.model.is_none(),
            schedule::extra_args::Kind::Effort => options.reasoning_effort.is_none(),
            schedule::extra_args::Kind::Directory => look.is_empty(),
        });
        // The reduced environment of a hand-over cannot be read from `cmd` for an app-server.
        let plain = extra.is_empty() && look.is_empty() && !handoff;
        let agent = delegation::Agent {
            exe: provider.executable()?,
            handoff,
        };
        let mut cmd = agent.command();
        cmd.env(bots::made_in::CHAT_ENV, &id);
        // Without it the turn goes ahead, and a run it creates names no chat.
        let _ = self.prove_turn(sid, &mut cmd);
        // The detached worker has already entered the approved launch directory.
        cmd.current_dir(".")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if previous
            .as_deref()
            .is_some_and(|id| !provider.valid_session(id))
        {
            return Err(invalid("invalid saved provider session ID"));
        }
        let image_ids: Vec<Uuid> = serde_json::from_str(&image_ids)?;
        let mut context = context_usage::Tracker::new(&self.db, info.id);
        let mut mcp = mcp_servers::Tracker::new(&self.db, info.id, sid);
        let plan = plans::on(&self.db, &sid.to_string())?;
        if provider == Provider::Claude {
            claude::apply(&mut cmd, &options, plan, agent.command());
        }
        if self.turn_questions_enabled(sid)? {
            let texts = images::texts(&prompt, command);
            return self.claude_question_turn(&info, sid, previous.as_deref(), texts, cmd);
        }
        let asks = self.asks_enabled(sid)?;
        let (mut prompt, files) = images::input(
            &self.db,
            info.id,
            provider,
            &image_ids,
            (prompt, command),
            &self.store.root.join(sid.to_string()),
        )?;
        let previous = match (previous, provider) {
            (None, Provider::Codex) => self.codex_fork(&info, &cmd)?,
            (None, Provider::OpenCode | Provider::Copilot) => self.session_fork(&info, &agent)?,
            (previous, _) => previous,
        };
        let mut copilot = None;
        let mut open_code_1 = false;
        let mut password = None;
        let mut tools = match look {
            [] => self.tools_of_turn(sid)?,
            _ => Default::default(),
        };
        let codex_tools = match provider {
            Provider::Codex => self.codex_tools(&info, &agent, &mut cmd, &mut tools)?,
            _ => vec![],
        };
        mcp.leave_out(std::mem::take(&mut tools.left_out));
        if look.is_empty() {
            self.grant_files(&mut cmd, provider, info.id);
        }
        match provider {
            Provider::Copilot => {
                copilot = Some(copilot::command(&agent, &mut cmd)?);
                if let Some(skills) = &tools.skills {
                    cmd.arg("--plugin-dir").arg(skills);
                }
            }
            // `executable` has refused it.
            Provider::Unsupported => {}
            Provider::OpenCode => {
                let serves;
                (open_code_1, serves) = opencode::is_first(&agent)?;
                context.open_code(&agent, open_code_1);
                if serves && asks {
                    password = Some(opencode_server::command(&mut cmd));
                } else {
                    let (cwd, previous) = (Path::new("."), previous.as_deref());
                    opencode::command(&agent, &mut cmd, open_code_1, cwd, previous)?;
                    if let Some(model) = &options.model {
                        cmd.arg("--model").arg(model);
                    }
                    if let Some(files) = &files {
                        files.add_args(&mut cmd, "--file");
                    }
                }
                tools.open_code(&agent, &mut cmd, open_code_1)?;
                if open_code_1 && look.is_empty() {
                    self.grant_open_code(&mut cmd, info.id, || opencode::config(&agent));
                }
            }
            Provider::Codex => {
                cmd.arg("exec");
                if let Some(effort) = &options.reasoning_effort {
                    cmd.arg("--config")
                        .arg(format!("model_reasoning_effort=\"{effort}\""));
                }
                // As above, configuration belongs to `exec`, before its `resume` command.
                let (config, extra): (Vec<_>, Vec<_>) = extra
                    .into_iter()
                    .partition(|arg| arg.kind == schedule::extra_args::Kind::Effort);
                cmd.args(config.iter().flat_map(|arg| &arg.argv));
                cmd.args(&codex_tools);
                // `resume` knows no `--sandbox` of its own.
                cmd.args(options::permission_args(
                    provider,
                    options.permission.as_deref(),
                ));
                if previous.is_some() {
                    cmd.arg("resume");
                }
                if let Some(files) = &files {
                    files.add_args(&mut cmd, "--image");
                }
                cmd.args(["--json", "--skip-git-repo-check"]);
                cmd.args(look);
                if let Some(model) = &options.model {
                    cmd.arg("--model").arg(model);
                }
                cmd.args(extra.iter().flat_map(|arg| &arg.argv));
                if let Some(id) = &previous {
                    cmd.arg(id);
                }
                cmd.arg("-");
            }
            Provider::Claude => {
                cmd.arg("--print");
                // Streamed, so the tool calls arrive as steps and the answer grows with each
                // message. The partial messages are what `live` shows until then.
                cmd.args(["--output-format", "stream-json", "--verbose"]);
                if parts {
                    cmd.arg("--include-partial-messages");
                }
                // What subagents say between their steps. An older Claude ignores the variable,
                // where the flag for it would end the turn.
                cmd.env("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1");
                if asks || !image_ids.is_empty() || command > 0 {
                    cmd.args(["--input-format", "stream-json"]);
                }
                if asks {
                    cmd.args(["--permission-prompt-tool", "stdio"]);
                    // Says when it is idle, so whether another reply follows. Others ignore it.
                    cmd.env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1");
                }
                cmd.args(if plan {
                    &plans::ARGS
                } else {
                    options::permission_args(provider, options.permission.as_deref())
                });
                tools.claude(&mut cmd)?;
                if !look.is_empty() {
                    schedule::look_around::check_claude(&agent.exe)?;
                    cmd.args(look);
                }
                if let Some(model) = &options.model {
                    cmd.arg("--model").arg(model);
                }
                cmd.args(extra.iter().flat_map(|arg| &arg.argv));
                cmd.args(self.claude_resume(info.id, previous.as_deref())?);
            }
            Provider::Gemini => {
                cmd.env("NO_BROWSER", "true");
                let approval = if self.turn_approvals_enabled(sid)? {
                    "default"
                } else {
                    match options::permission_args(provider, options.permission.as_deref()) {
                        [_, mode] => *mode,
                        _ => "default",
                    }
                };
                let retold = match &previous {
                    None => self.retold(info.id)?,
                    Some(_) => None,
                };
                if retold.is_some() && gemini_acp::is_command(&prompt) {
                    return Err(invalid(
                        "Gemini takes a message that begins with `/` or `$` for a command, and the next message of this chat also has to tell it what was said before. Send another message first, then this one.",
                    ));
                }
                let turn = (&info, sid);
                let chosen = (approval, options.model.as_deref());
                let resumed = previous.as_deref();
                if let Some(opened) =
                    self.gemini_open(turn, resumed, &prompt, chosen, (&agent, &cmd), tools.acp()?)?
                {
                    return self.gemini_turn(turn, opened, prompt, retold);
                }
                if let (Some(retold), images::Message::Stdin(text)) = (retold, &mut prompt) {
                    // Here it would read the files again that are named with `@` there.
                    text.insert_str(0, &retold.replace('@', "\\@"));
                }
                cmd.args([
                    "--output-format",
                    "stream-json",
                    "--approval-mode",
                    approval,
                ]);
                if let Some(id) = &previous {
                    cmd.args(["--resume", id]);
                }
                if let Some(model) = &options.model {
                    cmd.arg("--model").arg(model);
                }
            }
        }
        let mut rollout = codex_rollout::Rollout::of(self, &info, previous.as_deref());
        let (permission, model) = (options.permission.as_deref(), options.model.as_deref());
        // Full access asks nobody, so nobody has to be there.
        let skills = (provider == Provider::Codex)
            .then_some(tools.skills.as_deref())
            .flatten();
        let serves = asks || plain && (permission == Some("full-access") || skills.is_some());
        let served = if serves && provider == Provider::Codex {
            codex_server::open(
                self,
                &info,
                &cmd,
                &codex_tools,
                previous.as_deref(),
                (permission, model),
                (skills, asks),
            )?
        } else {
            None
        };
        if skills.is_some() && served.is_none() {
            return Err(invalid(
                "Codex could not open a dedicated app-server with this bot’s skills and permissions. Update Codex or remove the skill. No message was sent.",
            ));
        }
        let (mut child, pipes, served) = match served {
            Some(opened) => {
                let served = ((opened.thread, opened.asks), opened.early);
                let pipes = (opened.pipes, opened.stderr);
                (opened.child, Some(pipes), Some(served))
            }
            None if info.account.is_some() => {
                let child = self.spawn_with_account(info.id, provider, &mut cmd)?;
                (child, None, None)
            }
            None => (cmd.spawn()?, None, None),
        };
        // An account's folder is only set as its Claude starts.
        let claude = (provider == Provider::Claude)
            .then(|| rewind::claude_home(&cmd, &info.cwd))
            .flatten();
        // Until the model of OpenCode answers the message.
        let mut unread = (provider == Provider::OpenCode)
            .then(|| rewind::session_home(provider, &cmd, &info.cwd))
            .flatten();
        let put = outputs::folder(provider, &cmd, &info.cwd);
        let (pipes, stderr) = pipes.unzip();
        let (mut input, events) = pipes.unwrap_or_else(|| {
            (
                child.stdin.take().unwrap(),
                BufReader::new(child.stdout.take().unwrap()),
            )
        });
        let diagnostics = stderr.unwrap_or_else(|| last_words(child.stderr.take().unwrap()));
        if let Some(version) = copilot {
            let turn = self.copilot_turn(
                &info,
                sid,
                (&agent, previous.as_deref()),
                (&options, version, tools.acp()?),
                prompt,
                (input, events),
            );
            return copilot::end(child, turn, diagnostics);
        }
        let prompt = match prompt {
            images::Message::Stdin(text) => text,
            // Both agents that get one have had it.
            images::Message::Gemini(_) => return Err(invalid("The message was not sent")),
        };
        let mut open_code_server = None;
        let mut events: Box<dyn BufRead> = if let Some(password) = password {
            let paths = files.as_ref().map_or(&[][..], |files| files.paths());
            let started = opencode_server::message(&prompt, paths, options.model.as_deref())
                .and_then(|message| {
                    let server = (events.into_inner(), password);
                    let turn = (info.id, sid);
                    let previous = previous.as_deref();
                    opencode_server::Server::start(&self.store, turn, server, previous, &message)
                });
            match started {
                Ok((server, events)) => {
                    open_code_server = Some(server);
                    Box::new(BufReader::new(events))
                }
                Err(error) => {
                    let _ = child.kill();
                    child.wait()?;
                    let stderr = diagnostics.join().unwrap_or_default();
                    return Err(match stderr.trim() {
                        "" => error,
                        said => io::Error::other(format!("{error} ({said})")),
                    });
                }
            }
        } else {
            Box::new(events)
        };
        let mut questions = served.as_ref().and_then(|((thread, _), _)| {
            async_questions::Recorder::open(self, info.id, sid, thread).ok()
        });
        let mut server = None;
        // With pictures it is a line already.
        let streamed = |prompt: String| match image_ids.is_empty() {
            true => images::user_message(images::texts(&prompt, command).into()),
            false => prompt,
        };
        let mut live = live::Writer::new(&self.store, sid, provider);
        let mut taken: Vec<steps::Step> = Vec::new();
        let decided = decided::Tracker {
            db: &self.db,
            turn: sid,
        };
        let (asker, writing) = if let Some((thread, early)) = served {
            live.thread.clone_from(&thread.0);
            let (mut started, writing) = codex_server::Server::start(
                self.store.clone(),
                (info.id, sid),
                thread,
                input,
                &prompt,
                files.as_ref().map_or(&[], |files| files.paths()),
                options.reasoning_effort.as_deref(),
            );
            for frame in early {
                if let Ok(Some(e)) = started.event(&frame, None) {
                    mcp.observe(provider, &e);
                    if decided.observe(&mut taken, provider, &e, 0) {
                        steps::long::place(&mut taken, 0);
                        let _ = self.store_steps(sid, &mut taken);
                    }
                }
            }
            server = Some(started);
            (None, writing)
        } else if asks && provider == Provider::Claude {
            let prompt = streamed(prompt);
            let full_access = options.permission.as_deref() == Some("full-access");
            let turn = (info.id, sid);
            let (asker, writing) =
                asks::Asker::start(self.store.clone(), turn, (full_access, plan), input, prompt);
            (Some(asker), writing)
        } else if open_code_server.is_some() {
            (None, thread::spawn(|| Ok(())))
        } else {
            let prompt = if command > 0 {
                streamed(prompt)
            } else {
                prompt
            };
            let writing = thread::spawn(move || input.write_all(prompt.as_bytes()));
            (None, writing)
        };
        let mut completed = false;
        let mut thread_id = previous.clone();
        let mut begun: Option<String> = None;
        let mut answer = String::new();
        let mut answer_dirty = false;
        let mut token_usage = usage::Capture::default();
        let mut limit = limits::Detector::default();
        let mut signed_out = signed_out::Detector::default();
        let mut open_code = opencode::Parts::default();
        let mut reader = subagents::Reader::default();
        let mut open_code_mcp = None;
        let mut waiting = retries::Waiting::default();
        // The reply Claude failed at, while it still has a message to read.
        let mut failed: Option<String> = None;
        // Where the answer to what came after Claude's last result begins.
        let mut settled = 0;
        let steers = asks || server.is_some();
        // Whether the agent said all it had to say of the messages it was sent.
        let mut read_out = false;
        let store_answer = |answer: &str| {
            let store = "UPDATE turns SET answer=? WHERE session=?";
            self.keep(store, params![answer, sid.to_string()])
        };
        let parsed = (|| -> io::Result<()> {
            let mut line = Vec::new();
            // An app-server stays once its turn is over.
            while !server.as_ref().is_some_and(|server| server.over) {
                let e = if let Some(waited) = server.as_mut().and_then(|server| server.waited()) {
                    waited
                } else {
                    line.clear();
                    // A picture a tool gave back comes in one line too.
                    let most = codex_server::FRAME_LIMIT;
                    events
                        .by_ref()
                        .take((most + 1) as u64)
                        .read_until(b'\n', &mut line)?;
                    if line.is_empty() {
                        break;
                    }
                    if line.len() > most {
                        if server.is_some()
                            && let Some(ended) = codex_server::step_ended(&line)
                        {
                            if !line.ends_with(b"\n") {
                                events.skip_until(b'\n')?;
                            }
                            if ended {
                                let _ = self.note((info.id, sid), codex_server::TOO_LONG);
                            }
                            continue;
                        }
                        let most = most / (1024 * 1024);
                        return Err(invalid(&format!("provider event exceeds {most} MiB")));
                    }
                    if !wire::event(&line) {
                        continue;
                    }
                    wire::parse(&line)?
                };
                // What another turn of its thread says is not of this reply.
                let apart = server.as_ref().is_some_and(|server| server.apart(&e));
                if !apart && live.hears(&e) {
                    continue;
                }
                let e = match &mut server {
                    Some(server) => {
                        match server.event(&e, questions.as_mut().map(|q| (self, q)))? {
                            Some(e) => e,
                            None => continue,
                        }
                    }
                    // A log can be JSON too.
                    None if !e["type"].is_string() => continue,
                    None => e,
                };
                if let Some(asker) = &asker
                    && asker.takes(&e)?
                {
                    continue;
                }
                if steers && e["type"] == "command_lifecycle" {
                    if self.steer_reported(sid, &e, &mut taken, answer.len())? {
                        // The reply before it does not answer it.
                        completed = false;
                    }
                    continue;
                }
                token_usage.observe(provider, &e);
                context.observe(provider, &e);
                mcp.observe(provider, &e);
                limit.observe(provider, &e);
                signed_out.observe(provider, &e);
                waiting.observe(&self.db, sid, provider, &e);
                let told = taken.len();
                let mut changed = decided.observe(&mut taken, provider, &e, answer.len());
                changed |= reader.observe(&mut taken, provider, &e, crate::now());
                if provider == Provider::OpenCode
                    && e["type"] == "tool_use"
                    && e["part"]["tool"]
                        .as_str()
                        .is_some_and(|name| name.contains('_'))
                    && let Some(id) = steps::opencode::id(&e["part"])
                    && let Some(step) = taken.iter_mut().rev().find(|s| s.id.as_deref() == Some(id))
                    && step.server.is_none()
                    && step.action.contains('_')
                {
                    let servers = open_code_mcp.get_or_insert_with(|| {
                        open_code_server
                            .as_ref()
                            .and_then(opencode_server::Server::mcp_names)
                            .unwrap_or_else(|| tools.server_names())
                    });
                    steps::opencode::identify(step, servers);
                }
                changed |= outputs::saved(&mut taken, provider, &e, put.as_deref());
                if changed {
                    steps::long::place(&mut taken, answer.len());
                    self.store_steps(sid, &mut taken)?;
                }
                if provider == Provider::Claude {
                    self.turn_reached(sid, &e, claude.as_deref())?;
                }
                let ty = e["type"].as_str().unwrap_or("");
                let said;
                let (new_id, text) = match (provider, ty) {
                    (_, subagents::INSIDE) => (None, None),
                    (Provider::OpenCode, _) => {
                        let session = e["sessionID"].as_str().filter(|id| !id.is_empty());
                        if ty != "error" && session.is_none() {
                            return Err(invalid("OpenCode event has no session ID"));
                        }
                        if let Some(part_session) = e["part"]["sessionID"].as_str()
                            && Some(part_session) != session
                        {
                            return Err(invalid("OpenCode event has a different session ID"));
                        }
                        (session, None)
                    }
                    (Provider::Codex, "thread.started") => {
                        // Codex can go on for its goal, and then reads what is sent to it.
                        (completed, read_out) = (false, false);
                        (e["thread_id"].as_str(), None)
                    }
                    (Provider::Codex, "item.completed") if e["item"]["type"] == "agent_message" => {
                        (None, e["item"]["text"].as_str())
                    }
                    (Provider::Codex, "turn.completed") => {
                        completed = true;
                        read_out = true;
                        (None, None)
                    }
                    (Provider::Codex, "turn.failed") => {
                        read_out = true;
                        return Err(io::Error::other(
                            e["error"]["message"]
                                .as_str()
                                .unwrap_or("Codex turn failed"),
                        ));
                    }
                    // Kept from the first response, so that a turn cut short can be continued.
                    (Provider::Claude, "assistant") => {
                        said = claude_said(&e);
                        (e["session_id"].as_str(), said.as_deref())
                    }
                    // It goes on after a broken connection, and tells of what it had said no more.
                    (Provider::Claude, "user") => {
                        said = live.left(&e);
                        (None, said.as_deref())
                    }
                    (Provider::Claude, "result") => {
                        if e["is_error"] != false || e["subtype"] != "success" {
                            // A session it can't go on with is only told in the second.
                            let error = e["result"].as_str().or(e["errors"][0].as_str());
                            let error = error.unwrap_or("Claude turn failed");
                            if asker.is_none() || !self.has_unread_steers(sid)? {
                                return Err(io::Error::other(error));
                            }
                            failed = Some(error.to_owned());
                        } else {
                            failed = None;
                            completed = true;
                        }
                        // It repeats the last message, but a command's output comes only here.
                        let result = e["result"].as_str().filter(|text| {
                            !decided::is_held(&e) && !decided::repeats(&answer[settled..], text)
                        });
                        (e["session_id"].as_str(), result)
                    }
                    (Provider::Gemini, "init") => {
                        begun = e["session_id"].as_str().map(str::to_owned);
                        // A session ends the wait of a chat that went back, whose history has to be
                        // told again if the model does not reply.
                        let waits = previous.is_none() && self.pending_fork(info.id)?.is_some();
                        (begun.as_deref().filter(|_| !waits), None)
                    }
                    (Provider::Gemini, "message") if e["role"] == "assistant" => {
                        (begun.as_deref(), e["content"].as_str())
                    }
                    (Provider::Gemini, "tool_use") => (begun.as_deref(), None),
                    (Provider::Gemini, "result") => {
                        if e["status"] != "success" {
                            // It takes the message back then, and finds no session without one.
                            if previous.is_none() && answer.is_empty() && taken.is_empty() {
                                self.keep("UPDATE chats SET thread=NULL WHERE id=?", params![id])?;
                            }
                            return Err(io::Error::other(
                                e["error"]["message"]
                                    .as_str()
                                    .unwrap_or("Gemini turn failed"),
                            ));
                        }
                        completed = true;
                        (begun.as_deref(), None)
                    }
                    _ => (None, None),
                };
                if let Some(t) = new_id {
                    if !provider.valid_session(t) {
                        return Err(invalid("invalid provider session ID"));
                    }
                    if thread_id.as_deref().is_some_and(|s| s != t) {
                        return Err(invalid("provider resumed a different conversation"));
                    }
                    if thread_id.is_none() {
                        self.keep("UPDATE chats SET thread=? WHERE id=?", params![t, id])?;
                        thread_id = Some(t.into());
                    }
                    let answered = !matches!(ty, "session_status" | "error");
                    if let Some(home) = unread.take_if(|_| answered) {
                        self.session_reached(sid, t, &home)?;
                    }
                }
                if rollout.follow(thread_id.as_deref(), &mut context, &mut taken) {
                    steps::long::place(&mut taken, answer.len());
                    self.store_steps(sid, &mut taken)?;
                }
                self.codex_turn_reached(sid, thread_id.as_deref(), &mut rollout)?;
                if provider == Provider::OpenCode {
                    let new = open_code.update(&e, &mut answer, &mut completed, &mut taken)?;
                    answer_dirty |= new.is_some();
                    if new == Some(true) {
                        self.store_steps(sid, &mut taken)?;
                    }
                }
                if let Some(text) = text {
                    let glued = live.glued() || provider == Provider::Gemini;
                    let separator = if glued || answer.is_empty() {
                        ""
                    } else {
                        "\n\n"
                    };
                    if answer.len() + text.len() + separator.len() > RESULT_LIMIT {
                        return Err(invalid("assistant response exceeds 1 MiB"));
                    }
                    answer.push_str(separator);
                    answer.push_str(text);
                    answer_dirty = true;
                    if ty == "assistant"
                        && let Some(new) = taken.get_mut(told..)
                        && steps::long::behind(new, answer.len())
                    {
                        self.store_steps(sid, &mut taken)?;
                    }
                }
                if ty == "result" {
                    settled = answer.len();
                }
                // Gemini's message is whole once it does something else.
                if answer_dirty
                    && (provider != Provider::Gemini || matches!(ty, "tool_use" | "result"))
                {
                    store_answer(&answer)?;
                    answer_dirty = false;
                }
                // Only now, so that it is never in neither.
                if !answer_dirty {
                    live.settle(answer.len(), &taken);
                }
            }
            // A Codex that died may have read a message without saying so.
            read_out |= server.is_none();
            failed.map_or(Ok(()), |error| Err(io::Error::other(error)))
        })();
        if let Err(error) = &parsed {
            limit.record(self, provider, sid, &error.to_string());
        }
        // Claude waits for its input to end.
        drop(asker);
        let mut over = server.is_some_and(|server| server.over);
        if over {
            codex_server::end(&mut child);
        }
        if let Some(server) = open_code_server {
            over = server.end(&mut child);
            if over && server.denied() {
                completed = true;
                if parsed.is_ok() {
                    let _ = self.note((info.id, sid), opencode_server::DENIED);
                }
            }
        }
        let (status, cut) = stopped::end(&mut child, &parsed)?;
        let stderr = diagnostics.join().unwrap_or_default();
        let wrote = writing
            .join()
            .map_err(|_| io::Error::other("prompt sender ended"))?;
        if steers && read_out {
            // The turn is over and nothing was said of them, so they were not read.
            self.return_unread_steers(sid)?;
        }
        if answer_dirty {
            store_answer(&answer)?;
        }
        if cut && !over {
            return Err(stopped::died());
        }
        parsed.map_err(|error| signed_out.explain(error))?;
        if open_code_1
            && !(status.success() && completed)
            && let Some(error) = opencode::ended(&stderr)
        {
            return Err(error);
        }
        if !status.success() && !over {
            if let Some(said) = signed_out::printed(provider, status.code(), &stderr) {
                return Err(signed_out::error(said));
            }
            return Err(io::Error::other(format!(
                "{} exited with {status}: {}",
                provider.name(),
                stderr.trim()
            )));
        }
        wrote?;
        if !completed || thread_id.is_none() {
            return Err(io::Error::other(
                "provider ended before confirming the turn and session ID",
            ));
        }
        // Codex writes the last of its session file as it ends.
        if rollout.follow(thread_id.as_deref(), &mut context, &mut taken) {
            steps::long::place(&mut taken, answer.len());
            self.store_steps(sid, &mut taken)?;
        }
        self.codex_turn_reached(sid, thread_id.as_deref(), &mut rollout)?;
        context.finish(provider);
        let _ = token_usage.save(&self.db, sid);
        // Not before the limits, which read what an agent failed with.
        decided::refused(&taken, &answer).map_or(Ok(()), |why| Err(io::Error::other(why)))
    }
}

/// Reads what an agent prints beside its events, so that it never waits at a full pipe, and gives
/// the end of it.
fn last_words(mut stderr: std::process::ChildStderr) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut tail = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            match stderr.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    tail.extend_from_slice(&tmp[..n]);
                    if tail.len() > 8192 {
                        tail.drain(..tail.len() - 8192);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        plain_transcript(&tail)
    })
}

/// What Claude says in a message of the main thread. The ones the CLI writes itself, for an error
/// or a command, are told by the result.
fn claude_said(event: &serde_json::Value) -> Option<String> {
    let message = &event["message"];
    if event["parent_tool_use_id"].is_string()
        || !event["error"].is_null()
        || message["model"] == "<synthetic>"
    {
        return None;
    }
    let blocks = message["content"].as_array()?.iter();
    let texts =
        blocks.filter_map(|block| block["text"].as_str().filter(|_| block["type"] == "text"));
    let texts: Vec<_> = texts.filter(|text| !text.trim().is_empty()).collect();
    (!texts.is_empty()).then(|| texts.join("\n\n"))
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn a_chat_that_never_got_its_message_goes_and_any_other_stays() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let create = || chats.create(root.path(), Provider::Claude);
        let (empty, queued, sent) = (create()?, create()?, create()?);
        chats.set_permission(empty, Some("ask"))?;
        chats.set_plan_mode(empty, true)?;
        chats.attachment_start(empty, "half.png", 9, None)?;
        chats.queue_add(queued, "next".into())?;
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,'s','','failed',1)",
                [sent.to_string()],
            )
            .map_err(db_err)?;
        for id in [empty, queued, sent] {
            chats.discard_unsent(id)?;
        }
        assert!(chats.info(empty).is_err());
        assert_eq!(chats.queue_list(queued)?.len(), 1);
        assert!(chats.info(sent).is_ok());
        for table in ["chat_plans", "chat_attachments", "chat_options"] {
            let left: u64 = chats
                .db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .map_err(db_err)?;
            assert_eq!(left, 0, "{table}");
        }
        Ok(())
    }

    #[test]
    fn only_a_command_claude_runs_goes_without_the_goal() {
        for prompt in ["/compact", "/compact keep the API notes", "/init\n"] {
            assert!(runs_command(Provider::Claude, prompt), "{prompt}");
            assert!(!runs_command(Provider::Codex, prompt), "{prompt}");
        }
        for prompt in ["/compaction", "/src/init", " /compact", "compact", "/", ""] {
            assert!(!runs_command(Provider::Claude, prompt), "{prompt}");
        }
        // Any command of these could only stand behind the goal.
        for agent in [Provider::Copilot, Provider::Gemini] {
            assert!(runs_command(agent, "/ship it\n"));
            for prompt in ["/src/init is slow", " /ship", "Do /ship", "/ now", "/", ""] {
                assert!(!runs_command(agent, prompt), "{prompt}");
            }
        }
    }

    #[test]
    fn a_command_for_claude_begins_a_text_of_its_own() {
        let (claude, message) = (Provider::Claude, "/ship 지금");
        let behind = format!("Conversation goal:\n/ship\n\nMessage:\n{message}");
        let at = command_at(claude, &behind, message);
        let texts = |prompt, at| -> Vec<String> {
            let texts = images::texts(prompt, at).into_iter();
            texts
                .map(|it| it["text"].as_str().unwrap().into())
                .collect()
        };
        let front = "Conversation goal:\n/ship\n\nMessage:";
        assert_eq!(texts(&behind, at), [front, message]);
        assert_eq!(texts("go on", 0), ["go on"]);
        let whole = |prompt: &str, message: &str, provider| {
            assert_eq!(command_at(provider, prompt, message), 0, "{prompt}");
        };
        whole(message, message, claude);
        whole(&behind, message, Provider::Codex);
        whole("Message:\ngo on", "go on", claude);
        // What was put behind it as well is no part of the user's command.
        whole("Role\n\n/ship\n\nOnly read.", "/ship", claude);
    }

    #[test]
    fn message_scan_is_scoped_stoppable_and_independent_of_the_search_index() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let chats = Store::at(temp.path())?.chats()?;
        let chat = chats.create(temp.path(), Provider::Claude)?;
        let other = chats.create(temp.path(), Provider::Claude)?;
        chats.configure_vault_search(false)?;
        for (id, prompt) in [(chat, "first"), (other, "other"), (chat, "last")] {
            chats.db.execute(
                "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,'한','imported',1)",
                params![id.to_string(), Uuid::new_v4().to_string(), prompt],
            ).map_err(db_err)?;
        }
        let mut messages = vec![];
        chats.visit_messages(chat, |number, prompt, _, answer| {
            messages.push((number, prompt.to_owned(), answer.to_owned()));
            true
        })?;
        assert_eq!(
            messages,
            [
                (3, "last".into(), "한".into()),
                (1, "first".into(), "한".into())
            ]
        );
        chats.visit_messages(chat, |number, _, _, _| {
            assert_eq!(number, 3);
            false
        })?;
        assert!(!chats.search_status()?.initialized);
        Ok(())
    }

    #[test]
    fn concurrent_chat_bootstrap_waits_outside_sqlite_and_warm_opens_skip_the_gate() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::at(temp.path()).unwrap();
        let path = store.root.join("chat-schema.lock");
        for cold in [true, false] {
            let gate = private::ownership_file(&path, true).unwrap();
            gate.lock().unwrap();
            thread::scope(|scope| {
                let (entered_tx, entered_rx) = std::sync::mpsc::channel();
                let (tx, rx) = std::sync::mpsc::channel();
                let other = &store;
                scope.spawn(move || {
                    entered_tx.send(()).unwrap();
                    tx.send(other.chats().map(drop)).unwrap();
                });
                entered_rx.recv().unwrap();
                if cold {
                    let first = rx.recv_timeout(Duration::from_millis(150));
                    drop(gate);
                    assert!(matches!(
                        first,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ));
                    rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
                } else {
                    let result = rx.recv_timeout(Duration::from_secs(5));
                    drop(gate);
                    result.unwrap().unwrap();
                }
            });
        }
    }

    #[test]
    fn incomplete_schema_upgrades_roll_back_and_newer_databases_stay_intact() -> io::Result<()> {
        let mut db = Connection::open_in_memory().map_err(db_err)?;
        db.execute_batch("CREATE TABLE turns(unrelated TEXT);")
            .map_err(db_err)?;
        assert!(initialize_schema(&mut db).is_err());
        let chats: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='chats')",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        assert!(!chats);
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .map_err(db_err)?,
            0
        );
        db.pragma_update(None, "user_version", CHAT_SCHEMA_VERSION + 1)
            .map_err(db_err)?;
        assert!(initialize_schema(&mut db).is_err());
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .map_err(db_err)?,
            CHAT_SCHEMA_VERSION + 1
        );
        Ok(())
    }
}
