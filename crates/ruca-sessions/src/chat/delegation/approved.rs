//! A paired client can name a pre-authorized handoff, never supply the
//! provider prompt or choose a new sender, recipient, workspace or grant.
use super::*;
use ring::digest::{SHA256, digest};

pub struct Target {
    pub request: Uuid,
    pub sender: Uuid,
    pub parent: Uuid,
    pub recipient: Uuid,
    pub saved: String,
}
pub struct Approval {
    target: Target,
    directory: PathBuf,
    generation: String,
    fingerprint: [u8; 32],
    context: Option<ring::digest::Digest>,
    launch: bool,
}
fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}
impl Target {
    fn workspace(&self, chats: &Chats) -> io::Result<PathBuf> {
        let sender = chats.bot(self.sender)?;
        let target = chats.bot(self.recipient)?;
        if self.request.is_nil()
            || sender.cwd != target.cwd
            || chats.info(self.parent)?.cwd != sender.cwd
        {
            return Err(denied());
        }
        let eligible: bool = chats
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_work WHERE chat=?1 AND bot=?2)
              AND EXISTS(SELECT 1 FROM turns WHERE chat=?1)
              AND NOT EXISTS(SELECT 1 FROM bot_handoffs WHERE child=?1)",
                params![self.parent.to_string(), self.sender.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !eligible {
            return Err(denied());
        }
        Ok(sender.cwd)
    }
    fn current_generation(&self, chats: &Chats) -> io::Result<String> {
        chats
            .db
            .query_row(
                "SELECT generation FROM bot_handoff_grants WHERE sender=? AND target=?",
                params![self.sender.to_string(), self.recipient.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)
    }
    fn context(&self, chats: &Chats) -> io::Result<ring::digest::Digest> {
        let bot = chats.bot(self.recipient)?;
        let facts = chats.memory_context(&self.recipient.to_string())?;
        Ok(digest(
            &SHA256,
            &serde_json::to_vec(&(bot.provider, bot.role, facts))?,
        ))
    }
    /// If a receipt already exists, authorize only its original task prompt.
    /// Subsequent changes to the bot's saved template cannot alter a receipt.
    fn snapshot(&self, chats: &Chats, generation: &str) -> io::Result<([u8; 32], bool)> {
        let existing:Option<(bool,String)>=chats.db.query_row(
            "SELECT h.sender=?2 AND h.parent=?3 AND h.target=?4 AND h.saved=?5 AND h.grant_generation=?6,
                t.prompt FROM bot_handoffs h JOIN turns t ON t.number=h.turn AND t.chat=h.child WHERE h.id=?1",
             params![self.request.to_string(),self.sender.to_string(),self.parent.to_string(),self.recipient.to_string(),self.saved,generation],
            |r|Ok((r.get(0)?,r.get(1)?))
        ).optional().map_err(db_err)?;
        let (text, admitted) = match existing {
            Some((true, text)) => (text, true),
            Some((false, _)) => return Err(denied()),
            None => (chats.saved_prompt(self.recipient, &self.saved)?, false),
        };
        Ok((
            digest(&SHA256, text.as_bytes())
                .as_ref()
                .try_into()
                .expect("SHA256"),
            admitted,
        ))
    }
}

impl Approval {
    /// Select a runnable slot for an existing owner-granted direction.
    pub fn reserve(chats: &Chats, target: Target) -> io::Result<Self> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        let value = Self::capture(chats, target, true)?;
        tx.commit().map_err(db_err)?;
        Ok(value)
    }
    /// An existing request can be shared without granting worker execution.
    pub fn existing(chats: &Chats, request: Uuid) -> io::Result<Self> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        let (from, parent, to, saved): (String, String, String, String) = tx
            .query_row(
                "SELECT sender,parent,target,saved FROM bot_handoffs WHERE id=?",
                [request.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?;
        let value = Self::capture(
            chats,
            Target {
                request,
                sender: from.parse().map_err(io::Error::other)?,
                parent: parent.parse().map_err(io::Error::other)?,
                recipient: to.parse().map_err(io::Error::other)?,
                saved,
            },
            false,
        )?;
        tx.commit().map_err(db_err)?;
        Ok(value)
    }
    fn capture(chats: &Chats, target: Target, launch: bool) -> io::Result<Self> {
        let directory = target.workspace(chats)?;
        let generation = target.current_generation(chats)?;
        let (fingerprint, admitted) = target.snapshot(chats, &generation)?;
        if !launch && !admitted {
            return Err(denied());
        }
        let context = (!admitted).then(|| target.context(chats)).transpose()?;
        Ok(Self {
            context,
            target,
            directory,
            generation,
            fingerprint,
            launch,
        })
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn can_launch(&self) -> bool {
        self.launch
    }
    // The dispatch path invokes this under the same immediate transaction
    // which reserves the provider turn, after all host-side permission checks.
    pub(super) fn validate(&self, chats: &Chats) -> io::Result<bool> {
        if self.target.current_generation(chats)? != self.generation
            || self.target.workspace(chats)? != self.directory
        {
            return Err(denied());
        }
        let (fingerprint, admitted) = self.target.snapshot(chats, &self.generation)?;
        if fingerprint != self.fingerprint || (!self.launch && !admitted) {
            return Err(denied());
        }
        if !admitted
            && self.context.as_ref().map(|v| v.as_ref())
                != Some(self.target.context(chats)?.as_ref())
        {
            return Err(denied());
        }
        Ok(admitted)
    }
    pub fn status(&self, chats: &Chats, answer: bool) -> io::Result<Option<Handoff>> {
        if !self.validate(chats)? {
            return Ok(None);
        }
        let value = chats.read_handoff(&self.target.request.to_string(), answer)?;
        if !self.validate(chats)? {
            return Err(denied());
        }
        Ok(Some(value))
    }
    pub fn dispatch(&self, chats: &Chats, worker: &Path) -> io::Result<Handoff> {
        if !self.launch {
            return Err(denied());
        }
        chats.dispatch_bound(&self.target, worker, Some(self))
    }
}
