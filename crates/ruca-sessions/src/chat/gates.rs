//! Explicit owner decisions before a local saved task starts.
use super::*;
use rusqlite::Transaction;
use std::collections::BTreeMap;

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS bot_gates(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL UNIQUE,bot TEXT NOT NULL,
        parent TEXT,question TEXT NOT NULL,choices TEXT NOT NULL,created INTEGER NOT NULL,deadline INTEGER,status TEXT NOT NULL,
        resolution TEXT,chat TEXT UNIQUE,turn INTEGER UNIQUE);CREATE INDEX IF NOT EXISTS bot_gate_pages ON bot_gates(bot,seq);")
}
/// What a desktop approval would authorize. Keep values out of the link, and bind the review
/// to the complete tool definitions, including argument order and environment references.
#[derive(PartialEq, Eq)]
pub struct ReviewedBot {
    pub target: schedule::local::BotTarget,
    pub tools: Vec<bots::own_tools::Tool>,
    pub skills: Vec<String>,
    pub folders: Vec<PathBuf>,
    pub settings: bots::settings::Settings,
    pub paused: bool,
}

impl Chats {
    pub fn review_gate_bot(&self, id: Uuid) -> io::Result<ReviewedBot> {
        let bot = self.bot(id)?;
        Ok(ReviewedBot {
            target: schedule::local::BotTarget::capture(&bot)?,
            tools: self.bot_tools(id)?,
            skills: self.bot_skill_names(id)?,
            folders: self.linked_skill_folders(None, Some(id))?,
            settings: bot.settings,
            paused: bot.paused,
        })
    }
}

#[derive(Copy, Clone, clap::ValueEnum)]
pub enum Status {
    Pending,
    Resolved,
    Rejected,
    Timeout,
}
impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Resolved => "resolved",
            Self::Rejected => "rejected",
            Self::Timeout => "timeout",
        }
    }
}
#[derive(Serialize)]
pub struct Gate {
    pub sequence: u64,
    pub id: String,
    pub bot: String,
    pub parent: Option<String>,
    pub question: String,
    pub created_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub status: String,
    pub resolution: Option<String>,
    pub chat: Option<String>,
    pub turn: Option<u64>,
    pub state: Option<String>,
}
#[derive(Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub gate: Gate,
    pub saved_prompts: BTreeMap<String, String>,
    pub answer: Option<String>,
}

const SELECT: &str = "SELECT g.seq,g.id,g.bot,g.parent,g.question,g.created,g.deadline,
    CASE WHEN g.status='pending' AND g.deadline<=?1 THEN 'timeout' ELSE g.status END AS effective,
    g.resolution,g.chat,g.turn,t.state";
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Gate> {
    Ok(Gate {
        sequence: r.get(0)?,
        id: r.get(1)?,
        bot: r.get(2)?,
        parent: r.get(3)?,
        question: r.get(4)?,
        created_ms: r.get(5)?,
        expires_at_ms: r.get(6)?,
        status: r.get(7)?,
        resolution: r.get(8)?,
        chat: r.get(9)?,
        turn: r.get(10)?,
        state: r.get(11)?,
    })
}
impl Chats {
    fn expire_gates(&self, bot: Uuid) -> io::Result<()> {
        self.db.execute("UPDATE bot_gates SET status='timeout' WHERE bot=? AND status='pending' AND deadline<=?",params![bot.to_string(),now()]).map_err(db_err)?;
        Ok(())
    }
    pub fn gates(
        &self,
        bot: Uuid,
        status: Option<Status>,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Vec<Gate>> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Use a page size of 1 to 100"));
        }
        self.bot(bot)?;
        self.expire_gates(bot)?;
        let sql = format!(
            "{SELECT} FROM bot_gates g LEFT JOIN turns t ON t.number=g.turn WHERE g.bot=?2 AND (?3 IS NULL OR effective=?3) AND (?4 IS NULL OR g.seq<?4) ORDER BY g.seq DESC LIMIT ?5"
        );
        // Reconcile only the selected page's active worker records.
        let mut q = self.db.prepare(&sql).map_err(db_err)?;
        let mut list = || {
            q.query_map(
                params![
                    now(),
                    bot.to_string(),
                    status.map(Status::name),
                    before,
                    limit
                ],
                row,
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)
        };
        let first = list()?;
        let active: Vec<_> = first
            .iter()
            .filter(|g| matches!(g.state.as_deref(), Some("running" | "queued")))
            .filter_map(|g| g.chat.as_ref())
            .collect();
        if active.is_empty() {
            return Ok(first);
        }
        for id in active {
            self.reconcile(id.parse().map_err(io::Error::other)?)?
        }
        list()
    }
    fn gate_record(&self, bot: Uuid, id: Uuid) -> io::Result<Detail> {
        let sql = format!(
            "{SELECT},g.choices, CASE WHEN t.state='completed' THEN t.answer END FROM bot_gates g LEFT JOIN turns t ON t.number=g.turn WHERE g.bot=?2 AND g.id=?3"
        );
        let (gate, choices, answer): (Gate, String, Option<String>) = self
            .db
            .query_row(&sql, params![now(), bot.to_string(), id.to_string()], |r| {
                Ok((row(r)?, r.get(12)?, r.get(13)?))
            })
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Unknown gate for the selected bot"))?;
        Ok(Detail {
            gate,
            saved_prompts: serde_json::from_str(&choices)?,
            answer,
        })
    }
    pub fn gate(&self, bot: Uuid, id: Uuid) -> io::Result<Detail> {
        self.expire_gates(bot)?;
        let gate = self.gate_record(bot, id)?;
        if matches!(gate.gate.state.as_deref(), Some("running" | "queued"))
            && let Some(chat) = &gate.gate.chat
        {
            self.reconcile(chat.parse().map_err(io::Error::other)?)?;
            return self.gate_record(bot, id);
        }
        Ok(gate)
    }
    pub fn create_gate(
        &self,
        bot: Uuid,
        id: Uuid,
        parent: Option<Uuid>,
        question: &str,
        choices: &[String],
        deadline: Option<u64>,
    ) -> io::Result<Detail> {
        if question.trim().is_empty()
            || question.len() > 4096
            || question
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        {
            return Err(invalid("Use a question of 1 to 4096 bytes"));
        }
        let mut options = choices.to_owned();
        options.sort();
        if !(1..=8).contains(&options.len()) || options.windows(2).any(|s| s[0] == s[1]) {
            return Err(invalid("Choose 1–8 distinct saved tasks"));
        }
        self.bot(bot)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let owner: Option<String> = tx
            .query_row(
                "SELECT bot FROM bot_gates WHERE id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let parent = parent.map(|v| v.to_string());
        if let Some(owner) = owner {
            if owner != bot.to_string() {
                return Err(invalid("Request ID is already in use"));
            }
            let found = self.gate_record(bot, id)?;
            if found.gate.question != question
                || parent != found.gate.parent
                || deadline != found.gate.expires_at_ms
                || found.saved_prompts.keys().ne(options.iter())
            {
                return Err(invalid("Request ID already belongs to a different gate"));
            }
            return Ok(found);
        }
        if deadline.is_some_and(|d| d <= now() || d > i64::MAX as u64) {
            return Err(invalid("Use a future Unix time in milliseconds"));
        }
        if let Some(parent) = &parent {
            let owned: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_work WHERE bot=? AND chat=?)",
                    params![bot.to_string(), parent],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if !owned {
                return Err(invalid(
                    "Parent must be an existing work chat of the selected bot",
                ));
            }
        }
        let mut saved = BTreeMap::new();
        for label in options {
            let text = self.saved_prompt(bot, &label)?;
            saved.insert(label, text);
        }
        let choices = serde_json::to_string(&saved)?;
        tx.execute("INSERT INTO bot_gates(id,bot,parent,question,choices,created,deadline,status) VALUES(?,?,?,?,?,?,?,'pending')",
            params![id.to_string(),bot.to_string(),parent,question,choices,now(),deadline]).map_err(db_err)?;
        let detail = self.gate_record(bot, id)?;
        tx.commit().map_err(db_err)?;
        Ok(detail)
    }
    pub fn resolve_gate(
        &self,
        bot: Uuid,
        id: Uuid,
        choice: Option<&str>,
        worker: &Path,
    ) -> io::Result<Detail> {
        self.resolve_reviewed_gate(bot, id, choice, worker, None)
    }

    /// Resolve a gate from a desktop review, keeping the same bot and task in the transaction.
    pub fn resolve_reviewed_gate(
        &self,
        bot: Uuid,
        id: Uuid,
        choice: Option<&str>,
        worker: &Path,
        reviewed: Option<(&ReviewedBot, &Detail)>,
    ) -> io::Result<Detail> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.expire_gates(bot)?;
        let detail = self.gate_record(bot, id)?;
        if let Some((target, read)) = reviewed
            && (self.review_gate_bot(bot)? != *target
                || read.gate.id != detail.gate.id
                || read.gate.question != detail.gate.question
                || read.gate.parent != detail.gate.parent
                || read.gate.expires_at_ms != detail.gate.expires_at_ms
                || read.gate.sequence != detail.gate.sequence
                || read.saved_prompts != detail.saved_prompts
                || detail.gate.status != "pending")
        {
            return Err(invalid("The bot or its request changed. Review it again."));
        }
        match detail.gate.status.as_str() {
            "timeout" => {
                tx.commit().map_err(db_err)?;
                return Err(invalid(
                    "This gate has expired. Create a new gate to decide again",
                ));
            }
            "pending" => {}
            _ if choice == detail.gate.resolution.as_deref() => {
                tx.commit().map_err(db_err)?;
                return self.gate(bot, id);
            }
            _ => return Err(invalid("Gate already has a different decision")),
        }
        let Some(label) = choice else {
            tx.execute(
                "UPDATE bot_gates SET status='rejected' WHERE id=?",
                [id.to_string()],
            )
            .map_err(db_err)?;
            let result = self.gate_record(bot, id)?;
            tx.commit().map_err(db_err)?;
            return Ok(result);
        };
        let prompt = detail
            .saved_prompts
            .get(label)
            .ok_or_else(|| invalid("Choose one of the offered saved tasks"))?;
        if self.saved_prompt(bot, label)? != *prompt {
            return Err(invalid(
                "The saved task changed after this gate was created. Review a new gate",
            ));
        }
        let target = self.bot(bot)?;
        target.check_active()?;
        target.provider.executable()?;
        let (chat, sid, turn) = self.reserve_task(&tx, &target, label, prompt)?;
        let changed=tx.execute(
            "UPDATE bot_gates SET status='resolved',resolution=?,chat=?,turn=? WHERE id=? AND status='pending' AND (deadline IS NULL OR deadline>?)",
            params![label, chat.to_string(), turn, id.to_string(),now()],
        ).map_err(db_err)?;
        if changed != 1 {
            return Err(invalid(
                "This gate has expired. Create a new gate to decide again",
            ));
        }
        tx.commit().map_err(db_err)?;
        self.start_provider_turn(sid, &target.cwd, target.provider, worker)?;
        self.gate(bot, id)
    }
}
