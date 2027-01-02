//! Exact conversation grants. An open desktop can dispatch pending prompts, so
//! even edits to a queue require full send permission.
mod accounts;
mod async_questions;
mod completions;
pub(super) use completions::{Completions, TurnNotice};
mod delivery;
mod find;
mod questions;
mod recovery;
mod requests;
mod shared;
use crate::{
    chat_store::Pinned,
    executable::Executable,
    shares::{DENIED, Fault, INVALID, Shares},
    worktree_ps::Grant,
};
use anyhow::{Context, Result, ensure};
use ruca_remote::agent_chat::{
    CAPABILITY,
    Command::{self, *},
    Part,
};
use ruca_sessions::chat::{Chats, Provider, Turn, mentions::shown};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct ChatOptions {
    #[command(flatten)]
    accounts: accounts::Options,
    /// Read this conversation's prompts, answers, queue and model settings.
    #[arg(long, value_name = "CHAT_UUID")]
    share_agent_chat: Vec<Uuid>,
    /// Also share anonymized statuses already reported in this shared personal Claude or Codex chat.
    #[arg(long, value_name = "CHAT_UUID")]
    share_chat_mcp_status: Vec<Uuid>,
    /// Inspect and answer one-time decisions only on locally opted-in Gemini image turns.
    #[arg(long, value_name = "CHAT_UUID")]
    answer_agent_approval: Vec<Uuid>,
    /// Read and answer single-choice questions only on opted-in personal Claude turns.
    #[arg(long, value_name = "CHAT_UUID")]
    answer_agent_question: Vec<Uuid>,
    /// Also review and skip asynchronous Codex questions on this shared personal chat.
    #[arg(long, value_name = "CHAT_UUID")]
    allow_skip_async_questions: Vec<Uuid>,
    /// Permit one context reset on a separately shared chat at its approved version.
    #[arg(long,num_args=2,value_names=["CHAT_UUID","VERSION"],action=clap::ArgAction::Append)]
    allow_chat_clear: Vec<String>,
    /// Read, send prompts, edit the live queue, close or cancel turns and set model or goal.
    #[arg(long, value_name = "CHAT_UUID", requires = "chat_session_worker")]
    control_agent_chat: Vec<Uuid>,
    /// Allow one new controlled conversation per slot on this registered worktree.
    #[arg(long,num_args=3,value_names=["SLOT_UUID","PROVIDER","WORKTREE"],action=clap::ArgAction::Append,requires="chat_session_worker")]
    create_agent_chat: Vec<String>,
    /// Installed ruca-session for controlled or newly created chats. Use an absolute path.
    #[arg(long, value_name = "PATH")]
    chat_session_worker: Option<PathBuf>,
}

struct Slot {
    cwd: PathBuf,
    provider: Provider,
    opened: OnceLock<Uuid>,
    search: OnceLock<Option<find::Target>>,
}

#[derive(PartialEq)]
struct ApprovalTarget {
    cwd: PathBuf,
    created_ms: u64,
    account: Option<String>,
}
impl ApprovalTarget {
    fn capture(chat: &ruca_sessions::chat::Conversation) -> Option<Self> {
        (chat.provider == Provider::Gemini
            && chat.imported.is_none()
            && chat.account.as_ref().is_none_or(|a| a.active))
        .then(|| Self {
            cwd: chat.cwd.clone(),
            created_ms: chat.created_ms,
            account: chat.account.as_ref().map(|a| a.name.clone()),
        })
    }
}
pub(super) struct Grants {
    accounts: accounts::Accounts,
    slots: BTreeMap<Uuid, Slot>,
    offers: recovery::Offers,
    db: Pinned,
    scopes: Vec<Grant>,
    ids: BTreeSet<Uuid>,
    searches: BTreeMap<Uuid, find::Target>,
    mcp_status: BTreeSet<Uuid>,
    shared_messages: ruca_sessions::chat::find::shared::MessageCache,
    control: Vec<Uuid>,
    copies: BTreeSet<Uuid>,
    clears: BTreeMap<Uuid, String>,
    approvals: BTreeMap<Uuid, ApprovalTarget>,
    questions: BTreeMap<Uuid, Vec<u8>>,
    async_questions: BTreeMap<Uuid, Mutex<Option<String>>>,
    worker: Option<Executable>,
}

const UNAVAILABLE: Fault = (
    "chat_unavailable",
    "Could not access the selected conversation",
);
fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "accounts.list"
            | "accounts.selectCodex"
            | "accounts.selectClaude"
            | "accounts.renameCodex"
            | "accounts.renameClaude"
            | "accounts.removeCodex"
            | "accounts.removeClaude"
            | "agentSession.createSupport"
            | "agentSession.create"
            | "agentSession.ensure"
            | "ruca.agentSession.sharedChats"
            | "ruca.agentSession.readTurn"
            | "agentSession.handoffStatus"
            | "agentSession.mcp"
            | "agentSession.hold"
            | "agentSession.release"
            | "agentSession.restartResume"
            | "agentSession.commands"
            | "agentSession.conversationCommand"
            | "agentSession.close"
            | "agentSession.rename"
            | "agentSession.regenerateName"
            | "agentSession.continueInterrupted"
            | "agentSession.restartResumable"
            | "agentSession.restartResumableDismiss"
            | "agentSession.restartContinue"
            | "ruca.agentSession.setEffort"
            | "agentSession.history"
            | "agentSession.continuationContext"
            | "agentSession.sendRecorded"
            | "agentSession.earlierOperations"
            | "agentSession.currentRequests"
            | "agentSession.find"
            | "ruca.agentSession.approvals"
            | "agentSession.respondToApproval"
            | "ruca.agentSession.questions"
            | "ruca.agentSession.asyncQuestions"
            | "agentSession.skipAsyncQuestions"
            | "agentSession.respondToQuestion"
            | "agentSession.conversationOutline"
            | "agentSession.item"
            | "agentSession.modelCatalog"
            | "agentSession.options"
            | "agentSession.setOption"
            | "agentSession.threadGoal"
            | "agentSession.send"
            | "ruca.agentSession.queue"
            | "ruca.agentSession.queuePause"
            | "agentSession.queuedMessagesResume"
            | "ruca.agentSession.enqueue"
            | "agentSession.queuedMessageEditHold"
            | "agentSession.queuedMessageUpdate"
            | "agentSession.queuedMessageMove"
            | "agentSession.queuedMessageDelete"
            | "agentSession.queuedMessageSend"
            | "agentSession.queuedMessagesSendAll"
            | "agentSession.cancel"
    )
}

impl Grants {
    pub(super) fn open(
        store: &Store,
        o: ChatOptions,
        receives: &[Uuid],
        credentials: &[Option<&Path>],
        writes: [&Shares; 4],
    ) -> Result<Option<Self>> {
        let ids = o
            .share_agent_chat
            .iter()
            .chain(&o.control_agent_chat)
            .copied()
            .collect::<BTreeSet<_>>();
        ensure!(
            o.chat_session_worker.is_none()
                || !o.control_agent_chat.is_empty()
                || !o.create_agent_chat.is_empty(),
            "Select a chat to control or create with this session worker"
        );
        ensure!(
            o.allow_chat_clear.len() <= 256
                && o.allow_chat_clear
                    .chunks_exact(2)
                    .all(|pair| pair[0].parse::<Uuid>().is_ok_and(|id| ids.contains(&id))),
            "Share or control the same chat before approving a context reset"
        );
        let mut mcp_status = BTreeSet::new();
        let mut async_questions = BTreeMap::new();
        for &id in &o.allow_skip_async_questions {
            ensure!(
                !id.is_nil()
                    && ids.contains(&id)
                    && async_questions.insert(id, Mutex::new(None)).is_none(),
                "Share or control this chat first and approve its asynchronous questions only once"
            );
        }
        for &id in &o.share_chat_mcp_status {
            ensure!(
                ids.contains(&id) && mcp_status.insert(id),
                "Share or control this chat first and select each saved MCP report only once"
            );
        }
        if ids.is_empty()
            && o.answer_agent_approval.is_empty()
            && o.answer_agent_question.is_empty()
            && o.create_agent_chat.is_empty()
            && !o.accounts.enabled()
        {
            return Ok(None);
        }
        ensure!(
            ids.len()
                + o.answer_agent_approval.len()
                + o.answer_agent_question.len()
                + o.create_agent_chat.len() / 3
                <= 128,
            "Select at most 128 agent conversations and slots"
        );
        let mut slots = BTreeMap::new();
        let mut paths = BTreeSet::new();
        for spec in o.create_agent_chat.chunks_exact(3) {
            let slot: Uuid = spec[0]
                .parse()
                .context("Choose a UUID for each conversation slot")?;
            let provider: Provider = serde_json::from_value(json!(spec[1]))
                .context("Choose codex, claude, gemini, opencode or copilot")?;
            let cwd = Path::new(&spec[2]).canonicalize()?;
            paths.insert(cwd.clone());
            ensure!(
                !slot.is_nil()
                    && slots
                        .insert(
                            slot,
                            Slot {
                                cwd,
                                provider,
                                opened: OnceLock::new(),
                                search: OnceLock::new()
                            }
                        )
                        .is_none(),
                "Choose a distinct, nonzero UUID for each conversation slot"
            );
        }
        // A first creation grant may initialize the local store. Read grants
        // still require an existing database and conversation.
        if ids.is_empty()
            && o.answer_agent_approval.is_empty()
            && o.answer_agent_question.is_empty()
        {
            ruca_sessions::Store::at(store.profile_dir())?.chats()?;
        }
        let mut db = Pinned::open(store.profile_dir())?;
        let mut searches = BTreeMap::new();
        for chat in &ids {
            let info = db.initial().info(*chat)?;
            ensure!(
                info.imported.is_none() || !o.control_agent_chat.contains(chat),
                "Imported conversations are read-only"
            );
            paths.insert(info.cwd);
            // Existing grants can read imported transcripts. Only native,
            // account-verified conversations support structured Find.
            if let Ok(target) = find::Target::capture(db.initial(), *chat) {
                searches.insert(*chat, target);
            }
        }
        for id in async_questions.keys() {
            ensure!(
                searches.get(id).is_some_and(|target| target
                    .allows_async_questions(db.initial())
                    .unwrap_or(false)),
                "Select an active personal Codex conversation for asynchronous questions"
            );
        }
        for id in &mcp_status {
            ensure!(
                searches
                    .get(id)
                    .is_some_and(|t| t.allows_saved_servers(db.initial()).unwrap_or(false)),
                "Choose an active personal Claude or Codex chat to share MCP status"
            );
        }
        let mut approvals = BTreeMap::new();
        let mut questions = BTreeMap::new();
        for id in o.answer_agent_question {
            let target = db.initial().question_target(id)?;
            ensure!(
                questions.insert(id, target).is_none(),
                "Choose each question chat only once"
            );
            paths.insert(db.initial().info(id)?.cwd);
        }
        for id in o.answer_agent_approval {
            let entry = ApprovalTarget::capture(&db.initial().info(id)?)
                .context("Choose a local Gemini conversation for interactive approvals")?;
            paths.insert(entry.cwd.clone());
            approvals.insert(id, entry);
        }
        let worker = o
            .chat_session_worker
            .as_ref()
            .map(|p| Executable::open(p, paths.iter().map(|p| p.as_path()), writes))
            .transpose()?;
        let scopes = Grant::capture(
            store,
            &paths.into_iter().collect::<Vec<_>>(),
            credentials,
            true,
        )?;
        let accounts = accounts::Accounts::open(&o.accounts, db.initial(), &slots)?;
        let mut clears = BTreeMap::new();
        for pair in o.allow_chat_clear.chunks_exact(2) {
            let id = pair[0].parse()?;
            let current = db.initial().chat_context(id)?;
            ensure!(
                current.version.as_ref() == Some(&pair[1])
                    && clears.insert(id, pair[1].clone()).is_none(),
                "Select the current version of one idle native conversation"
            );
        }
        let offers = recovery::Offers::capture(db.initial(), &o.control_agent_chat)?;
        Ok(Some(Self {
            accounts,
            offers,
            slots,
            db,
            scopes,
            ids,
            searches,
            mcp_status,
            shared_messages: Default::default(),
            copies: o
                .control_agent_chat
                .iter()
                .copied()
                .filter(|id| receives.contains(id))
                .collect(),
            control: o.control_agent_chat,
            clears,
            approvals,
            questions,
            async_questions,
            worker,
        }))
    }

    pub(super) fn has_chats(&self) -> bool {
        !self.slots.is_empty() || !self.ids.is_empty()
    }
    pub(super) fn has_accounts(&self) -> bool {
        self.accounts.enabled()
    }
    pub(super) fn can_create(&self) -> bool {
        !self.slots.is_empty()
    }
    pub(super) fn shared_ids(&self) -> BTreeSet<Uuid> {
        self.ids.iter().chain(self.opened()).copied().collect()
    }
    pub(super) fn agent_record(
        &self,
        store: &Store,
        id: Uuid,
        limit: Option<u16>,
    ) -> Result<Value, Fault> {
        if !self.ids.contains(&id) && !self.opened().any(|other| *other == id) {
            return Err(DENIED);
        }
        let chats = self.db.lock(UNAVAILABLE)?;
        self.require_account(&chats, id)?;
        let info = chats.info(id).map_err(|_| DENIED)?;
        let scope = self
            .scopes
            .iter()
            .find(|grant| grant.share.session_cwd == info.cwd)
            .ok_or(DENIED)?;
        let _hold = scope.hold_registration(store).map_err(|_| DENIED)?;
        scope.active(store)?;
        let turns = chats
            .paired_messages(id, limit.map_or(1, |v| v + 1))
            .map_err(|_| UNAVAILABLE)?;
        let state = match turns.first().map(|t| t.state.as_str()) {
            Some("running" | "queued") => "working",
            Some("completed") => "done",
            Some("failed" | "interrupted") => "blocked",
            Some("canceled") | None => "waiting",
            _ => "unknown",
        };
        let updated = turns.first().map_or(info.created_ms, |t| t.updated);
        if let Some(limit) = limit {
            let mut entries = Vec::new();
            let mut limited = false;
            let mut budget = 384 * 1024usize;
            'turns: for turn in turns {
                for (role, text) in [("assistant", turn.answer), ("user", turn.prompt)] {
                    if text.is_empty() {
                        continue;
                    }
                    if entries.len() >= usize::from(limit) {
                        limited = true;
                        break 'turns;
                    }
                    let end = text.floor_char_boundary(4096);
                    let shortened = end < text.len();
                    limited |= shortened;
                    let row = json!({"kind":"message","turn":turn.number,"role":role,"text":&text[..end],"shortened":shortened});
                    let size = serde_json::to_vec(&row).map_err(|_| UNAVAILABLE)?.len();
                    if size > budget {
                        limited = true;
                        break 'turns;
                    }
                    budget -= size;
                    entries.push(row);
                }
            }
            entries.reverse();
            return Ok(
                json!({"orcaSessionId":id,"kind":"chat","source":"chat","agent":info.provider,"state":state,
                "limited":limited,"entries":entries}),
            );
        }
        let last = turns
            .first()
            .filter(|t| !t.answer.is_empty())
            .map(|t| &t.answer[..t.answer.floor_char_boundary(512)]);
        let title = info
            .title
            .as_deref()
            .map(|t| &t[..t.floor_char_boundary(256)]);
        Ok(
            json!({"orcaSessionId":id,"kind":"chat","agent":info.provider,"state":state,"title":title,
            "lastAssistantMessage":last,"updatedAt":updated,"worktreeId":crate::agents::workspace_id(&scope.share)}),
        )
    }
    pub(super) fn large_request(&self, method: Option<&str>) -> bool {
        self.worker.is_some()
            && matches!(
                method,
                None | Some(
                    "agentSession.send"
                        | "agent.send"
                        | "agentSession.queuedMessagesSendAll"
                        | "ruca.agentSession.enqueue"
                        | "agentSession.queuedMessageEditHold"
                        | "agentSession.queuedMessageUpdate"
                        | "agentSession.threadGoal"
                )
            )
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = vec![];
        if self.has_chats() {
            caps.push(json!(CAPABILITY));
            caps.push(json!(ruca_remote::agent_chat::CONTEXT));
        }
        if !self.mcp_status.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::MCP_STATUS));
        }
        if self.has_completions() {
            caps.push(json!(ruca_remote::agent_chat::COMPLETIONS));
        }
        if !self.searches.is_empty() || !self.slots.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::SHARED));
            caps.push(json!(ruca_remote::agent_chat::HANDOFF));
            caps.push(json!(ruca_remote::agent_chat::EXCERPT));
            caps.push(json!(ruca_remote::agent_chat::OPERATIONS));
            caps.push(json!(ruca_remote::agent_chat::FIND));
            caps.push(json!(ruca_remote::agent_chat::FIND_VARIANTS));
        }
        if self.has_accounts() {
            caps.push(json!(ruca_remote::agent_accounts::CAPABILITY));
            caps.push(json!(ruca_remote::agent_accounts::WATCH));
        }
        if !self.approvals.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::APPROVALS));
        }
        if !self.questions.is_empty() || !self.approvals.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::CURRENT_REQUESTS));
        }
        if !self.questions.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::QUESTIONS));
        }
        if !self.async_questions.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::ASYNC_QUESTIONS));
            caps.push(json!(ruca_remote::agent_chat::SKIP_ASYNC_QUESTIONS));
        }
        if !self.slots.is_empty() {
            caps.push(json!(ruca_remote::agent_chat::CREATE));
        }
        if self.worker.is_some() {
            caps.push(json!("ruca.agentChat.control.v1"));
            caps.push(json!(ruca_remote::agent_chat::CONTINUE));
            caps.push(json!(ruca_remote::agent_chat::CLOSE));
            caps.push(json!(ruca_remote::agent_chat::QUEUE_HOLD));
            caps.push(json!(ruca_remote::agent_chat::QUEUE_DELIVERY));
            caps.push(json!(ruca_remote::agent_chat::QUEUE_BATCH));
            caps.push(json!(ruca_remote::agent_chat::TITLE));
            if !self.copies.is_empty() {
                caps.push(json!(ruca_remote::agent_chat::FILES));
            }
        }
        caps
    }

    fn opened(&self) -> impl Iterator<Item = &Uuid> {
        self.slots.values().filter_map(|slot| slot.opened.get())
    }

    fn create(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if self.slots.is_empty() {
            return Err(DENIED);
        }
        if method == "agentSession.createSupport" {
            if params != json!({}) {
                return Err(INVALID);
            }
            let chats = self.db.lock(UNAVAILABLE)?;
            let mut rows = Vec::new();
            for (key, slot) in &self.slots {
                if !self
                    .accounts
                    .available(&chats, *key, slot.opened.get().copied())
                {
                    continue;
                }
                if let Some(scope) = self
                    .scopes
                    .iter()
                    .find(|g| g.share.session_cwd == slot.cwd && g.active(store).is_ok())
                {
                    rows.push(
                        json!({"slot":key,"provider":slot.provider,"sessionId":slot.opened.get(),
                           "worktreeId":crate::agents::workspace_id(&scope.share)}),
                    );
                }
            }
            return Ok(json!({"slots":rows}));
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selection {
            slot: Uuid,
        }
        let choice: Selection = serde_json::from_value(params).map_err(|_| INVALID)?;
        self.open_slot(store, choice.slot, None, false, None)
    }

    pub(super) fn open_slot(
        &self,
        store: &Store,
        key: Uuid,
        requested: Option<(&str, &str)>,
        replay_only: bool,
        account_id: Option<Uuid>,
    ) -> Result<Value, Fault> {
        let slot = self.slots.get(&key).ok_or(DENIED)?;
        self.worker.as_ref().ok_or(DENIED)?.check()?;
        let chats = self.db.lock(UNAVAILABLE)?;
        let grant = self
            .scopes
            .iter()
            .find(|g| g.share.session_cwd == slot.cwd)
            .ok_or(DENIED)?;
        let _hold = grant.hold_registration(store).map_err(|_| DENIED)?;
        grant.active(store)?;
        let registration = store
            .repo_settings_registration(&grant.project)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        if let Some((agent, worktree)) = requested
            && (json!(slot.provider) != agent || !crate::agents::matches(&grant.share, worktree))
        {
            return Err(DENIED);
        }
        let account = self.accounts.select(key, account_id)?;
        if let Some(pin) = account {
            pin.active(&chats).map_err(|_| DENIED)?;
        }
        let sessions = ruca_sessions::Store::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        sessions
            .bind_agent_operation(
                key,
                &registration,
                match account {
                    Some(account) => ruca_sessions::agent_launch::Target::NamedChat {
                        cwd: &slot.cwd,
                        account,
                    },
                    None => ruca_sessions::agent_launch::Target::Chat {
                        cwd: &slot.cwd,
                        provider: slot.provider,
                    },
                },
                replay_only,
            )
            .map_err(|err| {
                if requested.is_none() && err.kind() == io::ErrorKind::AlreadyExists {
                    DENIED
                } else {
                    crate::agents::operation_error(err)
                }
            })?;
        let (id, replayed) = chats
            .paired_slot_account(
                key,
                &slot.cwd,
                &registration,
                slot.provider,
                replay_only,
                account,
            )
            .map_err(|e| match e.kind() {
                io::ErrorKind::InvalidInput => DENIED,
                io::ErrorKind::NotFound => crate::agents::MISSING,
                _ => UNAVAILABLE,
            })?;
        grant.active(store)?;
        if *slot.opened.get_or_init(|| id) != id {
            return Err(DENIED);
        }
        slot.search
            .get_or_init(|| find::Target::capture(&chats, id).ok());
        Ok(json!({"sessionId":id,"provider":slot.provider,"writable":true,"replayed":replayed}))
    }

    pub(super) fn observe(&self, store: &Store, selected: Option<Uuid>) -> Result<Value, Fault> {
        if !self.has_chats() {
            return Err(DENIED);
        }
        if let Some(id) = selected {
            if !self.ids.contains(&id) && !self.opened().any(|other| *other == id) {
                return Err(DENIED);
            }
            let chats = self.db.lock(UNAVAILABLE)?;
            self.require_account(&chats, id)?;
            let info = chats.info(id).map_err(|_| DENIED)?;
            let scope = self
                .scopes
                .iter()
                .find(|s| s.share.session_cwd == info.cwd)
                .ok_or(DENIED)?;
            let _guard = scope.hold_registration(store).map_err(|_| DENIED)?;
            scope.active(store)?;
            let latest = chats
                .history(id, None, 1)
                .map_err(|_| UNAVAILABLE)?
                .pop()
                .map(|t| summary(t, false));
            let queue = chats.queue_revisions(id).map_err(|_| UNAVAILABLE)?;
            let holds = chats.queue_holds(id).map_err(|_| UNAVAILABLE)?;
            let paused = chats.queue_delivery_paused(id).map_err(|_| UNAVAILABLE)?;
            let title = chats.chat_title(id).map_err(|_| UNAVAILABLE)?;
            let options = chats.options(id, None, None).map_err(|_| UNAVAILABLE)?;
            return Ok(
                json!({"sessionId":id,"provider":info.provider,"latest":latest,"queue":queue,"holds":holds,"queuePaused":paused,"title":title.title,"titleRevision":title.revision,"options":options,"reasoningEffort":options.reasoning_effort}),
            );
        }
        let chats = self.db.lock(UNAVAILABLE)?;
        let mut rows = Vec::new();
        let mut active = std::collections::BTreeSet::new();
        for grant in &self.scopes {
            if grant.active(store).is_ok() {
                active.insert(&grant.share.session_cwd);
            }
        }
        for id in self
            .ids
            .iter()
            .chain(self.opened())
            .collect::<BTreeSet<_>>()
        {
            if self.require_account(&chats, *id).is_err() {
                continue;
            }
            let info = chats.info(*id).map_err(|_| DENIED)?;
            if active.contains(&info.cwd)
                && let Some(status) = chats
                    .activity_snapshot(*id, &info.cwd)
                    .map_err(|_| UNAVAILABLE)?
            {
                rows.push(json!({"sessionId":id,"turn":status.turn,"state":status.state,"provider":status.provider,"finishedMs":status.finished_ms}));
            }
        }
        Ok(json!({"sessions":rows}))
    }

    pub(super) fn query(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        if method == "ruca.agentSession.sharedChats" {
            return self.shared_chats(store, params);
        }
        if method.starts_with("accounts.") {
            return self.account_query(store, method, params);
        }
        // Legacy reattach-only requests never submit a prompt. Shipped
        // clients use restartContinue for a reviewed continuation.
        if method == "agentSession.restartResume" {
            if !self.has_chats() {
                return Err(DENIED);
            }
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields, rename_all = "camelCase")]
            struct Legacy {
                #[serde(default)]
                session_ids: Vec<Uuid>,
            }
            if !params.is_object() {
                return Err(INVALID);
            }
            let q: Legacy = serde_json::from_value(params).map_err(|_| INVALID)?;
            if q.session_ids.len() > 128 {
                return Err(INVALID);
            }
            let shared = self.shared_ids();
            if !q.session_ids.iter().all(|id| shared.contains(id)) {
                return Err(DENIED);
            }
            let chats = self.db.lock(UNAVAILABLE)?;
            let mut checked = BTreeSet::new();
            for id in q.session_ids {
                self.require_account(&chats, id)?;
                let info = chats.info(id).map_err(|_| DENIED)?;
                if checked.insert(info.cwd.clone()) {
                    let grant = self
                        .scopes
                        .iter()
                        .find(|g| g.share.session_cwd == info.cwd)
                        .ok_or(DENIED)?;
                    let _hold = grant.hold_registration(store).map_err(|_| DENIED)?;
                    grant.active(store)?;
                }
            }
            return Ok(json!({"results":[]}));
        }
        if method == "agentSession.restartResumable" {
            return self.recovery_list(store, params);
        }
        if matches!(method, "agentSession.create" | "agentSession.createSupport") {
            return self.create(store, method, params);
        }
        let id: Uuid = serde_json::from_value(
            params
                .as_object_mut()
                .and_then(|p| p.remove("sessionId"))
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        if matches!(
            method,
            "agentSession.currentRequests" | "agentSession.earlierOperations" | "agentSession.find"
        ) && params
            .as_object()
            .is_some_and(|fields| fields.values().any(Value::is_null))
        {
            return Err(INVALID);
        }
        if matches!(
            method,
            "ruca.agentSession.questions" | "agentSession.respondToQuestion"
        ) || (method == "agentSession.currentRequests" && self.questions.contains_key(&id))
        {
            return self.question_request(store, id, method, params);
        }
        // Control of the prompt and queue grants no right to answer an
        // approval. The approval grant alone cannot inspect history either.
        let approval = matches!(
            method,
            "ruca.agentSession.approvals"
                | "agentSession.respondToApproval"
                | "agentSession.currentRequests"
        );
        if approval {
            if !self.approvals.contains_key(&id) {
                return Err(DENIED);
            }
        } else if !self.ids.contains(&id) && !self.opened().any(|other| *other == id) {
            return Err(DENIED);
        }
        if method == "agentSession.mcp" && params != json!({"operation":{"action":"status"}}) {
            return Err(INVALID);
        }
        let surface = matches!(method, "agentSession.hold" | "agentSession.release");
        let cmd: Command = if surface {
            let holder = params["holderId"].as_str().ok_or(INVALID)?;
            if params.as_object().is_none_or(|p| p.len() != 1)
                || holder.trim().is_empty()
                || holder.len() > 512
                || holder.chars().any(char::is_control)
            {
                return Err(INVALID);
            }
            Info {}
        } else {
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?
        };
        if matches!(cmd, HandoffStatus {} | McpStatus { .. } | ReadTurn { .. }) {
            return self.shared_read(store, id, cmd);
        }
        if matches!(cmd, AsyncQuestions {} | SkipAsyncQuestions { .. }) {
            return self.async_question_request(store, id, cmd);
        }
        if cmd.has_files() && !self.copies.contains(&id) {
            return Err(DENIED);
        }
        let control = self.control.contains(&id) || self.opened().any(|other| *other == id);
        let read = matches!(
            cmd,
            Info {}
                | History { .. }
                | ContinuationContext { .. }
                | SendRecorded { .. }
                | EarlierOperations { .. }
                | Find { .. }
                | Outline { .. }
                | Item { .. }
                | Options {}
                | Models {}
                | Queue { .. }
                | Commands {}
        );
        if let ClearContext {
            command, version, ..
        } = &cmd
        {
            if command != "clear" {
                return Err(INVALID);
            }
            if self.clears.get(&id) != Some(version) {
                return Err(DENIED);
            }
        } else if !read && !control && !approval {
            return Err(DENIED);
        }
        let chats = self.db.lock(UNAVAILABLE)?;
        self.require_account(&chats, id)?;
        let info = chats.info(id).map_err(|_| DENIED)?;
        if approval && ApprovalTarget::capture(&info).as_ref() != self.approvals.get(&id) {
            return Err(DENIED);
        }
        let grant = self
            .scopes
            .iter()
            .find(|g| g.share.session_cwd == info.cwd)
            .ok_or(DENIED)?;
        let _guard = grant.hold_registration(store).map_err(|_| DENIED)?;
        grant.active(store)?;
        if let ContinuationContext { workspace_id, .. } = &cmd
            && *workspace_id != crate::agents::workspace_id(&grant.share)
        {
            return Err(DENIED);
        }
        if surface {
            // Match the upstream compatibility handshake. These messages
            // confer no worker lifetime, edit hold or dispatch permission.
            return Ok(if method == "agentSession.hold" {
                json!({"held":true})
            } else {
                json!({"released":true})
            });
        }
        let worker = if matches!(
            cmd,
            Send { .. } | Submit { .. } | SendAll { .. } | Continue { .. } | Resume { .. }
        ) {
            Some(self.worker.as_ref().ok_or(DENIED)?.check()?)
        } else {
            None
        };
        let mut response =
            execute(&chats, store, id, cmd, worker, control, self).map_err(|err| {
                match err.kind() {
                    _ if ruca_sessions::chat::queued::is_delivery_paused(&err) => (
                        "chat_queue_paused",
                        "Review and resume the queue before submitting a saved message",
                    ),
                    _ if ruca_sessions::chat::queued::is_edit_held(&err) => (
                        "chat_edit_held",
                        "Wait for this edit hold to end before retrying",
                    ),
                    io::ErrorKind::InvalidInput
                        if matches!(
                            method,
                            "agentSession.find"
                                | "agentSession.currentRequests"
                                | "agentSession.earlierOperations"
                                | "agentSession.sendRecorded"
                                | "agentSession.continuationContext"
                        ) =>
                    {
                        INVALID
                    }
                    io::ErrorKind::InvalidInput => (
                        "chat_changed",
                        "Check the chat, queue revision, request UUID and turn state",
                    ),
                    io::ErrorKind::WouldBlock => (
                        "chat_busy",
                        "Read the queue and active turn before retrying",
                    ),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
                    _ => UNAVAILABLE,
                }
            })?;
        if matches!(
            method,
            "agentSession.find" | "agentSession.continuationContext"
        ) {
            // A long scan can overlap replacement of the profile path.
            // Reacquire in the usual database -> registration order.
            drop(_guard);
            drop(chats);
            let chats = self.db.lock(UNAVAILABLE)?;
            self.require_account(&chats, id)?;
            let _guard = grant.hold_registration(store).map_err(|_| DENIED)?;
            grant.active(store)?;
        } else if method == "agentSession.commands" {
            if let Ok(cursor) = self
                .native_target(id)
                .and_then(|target| target.continuation_cursor(&chats))
            {
                response["continuation"] = json!({
                    "workspaceId":crate::agents::workspace_id(&grant.share),
                    "expectedCursor":cursor
                });
            }
            let enabled = self
                .clears
                .get(&id)
                .is_some_and(|v| response["context"]["version"] == *v);
            response["commands"] = if enabled { json!(["clear"]) } else { json!([]) };
        }
        Ok(response)
    }
}

fn preview(s: &str) -> &str {
    &s[..s.floor_char_boundary(8 * 1024)]
}

fn summary(mut turn: Turn, outline: bool) -> Value {
    turn.prompt = shown(&turn.prompt).into_owned();
    let mut row = json!({"turn":turn.number,"state":turn.state,"createdMs":turn.created_ms,"finishedMs":turn.finished_ms});
    row["promptItemId"] = json!(ruca_sessions::chat::find::item_id(turn.number, false));
    row["answerItemId"] = json!(ruca_sessions::chat::find::item_id(turn.number, true));
    if outline {
        row["title"] = json!(
            turn.prompt
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(160)
                .collect::<String>()
        );
    } else {
        row["prompt"] = json!(preview(&turn.prompt));
        row["answer"] = json!(preview(&turn.answer));
        row["promptBytes"] = json!(turn.prompt.len());
        row["answerBytes"] = json!(turn.answer.len());
        row["images"] = json!(turn.image_attachments);
    }
    row
}

fn execute(
    chats: &Chats,
    store: &Store,
    id: Uuid,
    cmd: Command,
    worker: Option<&Path>,
    control: bool,
    grants: &Grants,
) -> io::Result<Value> {
    let offers = &grants.offers;
    Ok(match cmd {
        Questions {}
        | AsyncQuestions {}
        | SkipAsyncQuestions { .. }
        | RespondToQuestion { .. }
        | HandoffStatus {}
        | McpStatus { .. }
        | ReadTurn { .. } => return Err(invalid()),
        Find { .. } => grants.find(chats, id, cmd)?,
        ContinuationContext {
            expected_cursor, ..
        } => grants.native_target(id)?.continuation_context(
            chats,
            &expected_cursor.epoch,
            expected_cursor.sequence,
        )?,
        SendRecorded { client_message_id } => {
            json!({"recorded":grants.native_target(id)?.send_recorded(chats, client_message_id)?})
        }
        EarlierOperations {
            operation_ids,
            before_sequence,
            epoch,
        } => {
            let earliest = grants.native_target(id)?.earlier_operations(
                chats,
                &operation_ids,
                before_sequence,
                epoch.as_deref(),
            )?;
            json!({"earliestSequence":earliest,"historyBefore":earliest.map(|turn|turn + 1)})
        }
        CurrentRequests { version, cursor } => requests::view(
            id,
            "approval",
            chats.pending_approvals(id)?,
            version,
            cursor,
        )?,
        Approvals {} => json!({"sessionId":id, "approvals":chats.pending_approvals(id)?}),
        RespondToApproval {
            turn_id,
            item_id,
            expected_revision,
            option_id,
            request_id,
        } => json!(chats.respond_to_approval(
            id,
            turn_id,
            item_id,
            expected_revision,
            &option_id,
            request_id
        )?),
        Commands {} => json!({"context":chats.chat_context(id)?}),
        ClearContext {
            version,
            request_id,
            ..
        } => json!(chats.clear_chat_context(id, &version, request_id)?),
        Close { turn } => {
            json!({"turn":turn,"stopped":chats.close_chat_turn(id,turn)?,"closed":true,"ok":true})
        }
        Info {} => {
            let info = chats.info(id)?;
            let latest = chats.history(id, None, 1)?.pop().map(|t| summary(t, true));
            let title = chats.chat_title(id)?;
            let label = if title.editable {
                title.title
            } else {
                info.title
            };
            let mut row = json!({"sessionId":id,"title":label,"titleRevision":title.revision,
                "canRename":control&&title.editable,"provider":info.provider,"createdMs":info.created_ms,"latest":latest,"writable":control});
            if grants.copies.contains(&id) {
                row["canAttachFiles"] = true.into();
            }
            if control {
                let offer = offers.current(chats, id)?;
                if offer.is_object() && row["latest"]["turn"] == offer["turn"] {
                    row["continuation"] = offer;
                }
            }
            row
        }
        Rename {
            revision,
            title,
            clear,
        } => {
            use ruca_sessions::chat::titles::Change;
            let action = match (title, clear) {
                (None, true) => Change::Clear,
                (Some(title), false) => Change::Rename(title),
                _ => return Err(invalid()),
            };
            json!(chats.change_title(id, revision, action)?)
        }
        RegenerateName { revision } => json!(chats.change_title(
            id,
            revision,
            ruca_sessions::chat::titles::Change::Regenerate
        )?),
        Continue { turn_item_id } => offers.apply(
            chats,
            id,
            turn_item_id,
            Some(worker.ok_or_else(invalid)?),
            false,
        )?,
        Resume { turn_item_id } => offers.apply(
            chats,
            id,
            turn_item_id,
            Some(worker.ok_or_else(invalid)?),
            true,
        )?,
        Dismiss { turn_item_id } => offers.apply(chats, id, turn_item_id, None, true)?,
        Effort {
            model,
            effort,
            clear,
        } => {
            if clear == effort.is_some() {
                return Err(invalid());
            }
            chats.set_paired_effort(id, &model, effort.clone())?;
            json!({"model":model,"reasoningEffort":effort})
        }
        History { before, limit } | Outline { before, limit } => {
            if !(1..=20).contains(&limit) {
                return Err(invalid());
            }
            let mut turns = chats.history(id, before, limit + 1)?;
            let next = if turns.len() > usize::from(limit) {
                turns.remove(0);
                Some(turns[0].number)
            } else {
                None
            };
            let outline = matches!(cmd, Outline { .. });
            json!({"turns":turns.into_iter().map(|t|summary(t,outline)).collect::<Vec<_>>(),"nextBefore":next})
        }
        Item { turn, part, offset } => {
            let t = chats
                .history(id, Some(turn.checked_add(1).ok_or_else(invalid)?), 1)?
                .pop()
                .filter(|t| t.number == turn)
                .ok_or_else(invalid)?;
            let text = match part {
                Part::Prompt => shown(&t.prompt).into_owned(),
                Part::Answer => t.answer,
            };
            if !text.is_char_boundary(offset) {
                return Err(invalid());
            }
            let end = text.floor_char_boundary(offset.saturating_add(64 * 1024));
            json!({"turn":turn,"state":t.state,"text":&text[offset..end],"next":end,"more":end<text.len()})
        }
        Models {} => {
            use ruca_sessions::chat::{CLAUDE_MODELS, GEMINI_MODELS, Provider, codex};
            let provider = chats.info(id)?.provider;
            let mut models = Vec::new();
            if provider == Provider::Codex {
                for &(key, name) in codex::MODELS {
                    let levels = codex::efforts(Some(key))
                        .iter()
                        .map(|(value, label)| json!({"id":value,"name":label}))
                        .collect::<Vec<_>>();
                    models.push(json!({"id":key,"name":name,"efforts":levels}));
                }
            } else {
                let listed = match provider {
                    Provider::Claude => CLAUDE_MODELS,
                    Provider::Gemini => GEMINI_MODELS,
                    _ => &[],
                };
                for &(key, name) in listed {
                    models.push(json!({"id":key,"name":name,"efforts":[]}));
                }
            }
            json!({"provider":provider,"source":"built-in","models":models})
        }
        Options {} => {
            let options = chats.options(id, None, None)?;
            let mut result = json!(options);
            result["reasoningEffort"] = json!(options.reasoning_effort);
            result
        }
        Model { model, clear } => {
            if clear == model.is_some() {
                return Err(invalid());
            }
            json!(chats.options(id, Some(model), None)?)
        }
        Goal { goal, clear } => {
            if clear == goal.is_some() {
                return Err(invalid());
            }
            json!(chats.options(id, None, Some(goal))?)
        }
        Queue { after, limit } => {
            if !(1..=4).contains(&limit) {
                return Err(invalid());
            }
            let review = chats.queue_review(id)?;
            let queue = review.queue;
            let start = match after {
                Some(key) => queue.iter().position(|q| q.id == key).ok_or_else(invalid)? + 1,
                None => 0,
            };
            let end = queue.len().min(start + usize::from(limit));
            json!({"queue":&queue[start..end],"holds":review.holds,"delivery":review.delivery,
                "batchVersion":review.batch_version,"pendingRecoveries":review.pending_recoveries,
                "nextAfter":(end<queue.len()).then(||queue[end-1].id)})
        }
        PauseQueue { version } => json!(chats.set_queue_paused(id, true, &version)?),
        ResumeQueue { version } => json!(chats.set_queue_paused(id, false, &version)?),
        Enqueue {
            request_id,
            prompt,
            images,
            files,
        } => json!({"id":chats.queue_once_with_files(id,request_id,prompt,&images,&files)?}),
        Send {
            request_id,
            prompt,
            images,
            files,
        } => {
            let item = chats.queue_once_with_files(id, request_id, prompt, &images, &files)?;
            let (turn, paused) = match chats.queue_send(id, item, 1, worker.ok_or_else(invalid)?) {
                Ok(n) => (Some(n), false),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    (None, ruca_sessions::chat::queued::is_delivery_paused(&e))
                }
                Err(e) => return Err(e),
            };
            let mut result = json!({"id":item,"turn":turn,"queued":turn.is_none()});
            if paused {
                result["queuePaused"] = true.into();
            }
            result
        }
        Hold {
            message_id,
            revision,
            edit_id,
            action,
        } => {
            use ruca_remote::agent_chat::HoldAction;
            use ruca_sessions::chat::queued::EditAction;
            let action = match action {
                HoldAction::Acquire => EditAction::Acquire,
                HoldAction::Renew => EditAction::Renew,
                HoldAction::Release => EditAction::Release,
            };
            let hold = chats.queue_hold(id, message_id, revision, edit_id, action)?;
            json!({"status":if hold.is_some(){"held"}else{"released"},"hold":hold})
        }
        Edit {
            edit_id,
            id: item,
            revision,
            prompt,
        } => {
            if let Some(key) = edit_id {
                chats.queue_edit_held(id, item, revision, key, Some(prompt))?;
            } else {
                chats.queue_edit(id, item, revision, Some(prompt))?;
            }
            json!({"id":item,"revision":u64::from(revision)+1})
        }
        Move {
            id: item,
            revision,
            before,
            end,
        } => {
            if end == before.is_some() {
                return Err(invalid());
            }
            json!({"id":item,"revision":chats.queue_move(id,item,revision,before)?})
        }
        Remove {
            id: item,
            revision,
            edit_id,
        } => {
            if let Some(key) = edit_id {
                chats.queue_edit_held(id, item, revision, key, None)?;
            } else {
                chats.queue_edit(id, item, revision, None)?;
            }
            json!({"removed":item})
        }
        Submit { id: item, revision } => {
            json!({"turn":chats.queue_send(id,item,revision,worker.ok_or_else(invalid)?)?})
        }
        SendAll {
            version,
            request_id,
            items,
        } => {
            if !(2..=128).contains(&items.len()) {
                return Err(invalid());
            }
            let selected: Vec<_> = items
                .into_iter()
                .map(|item| ruca_sessions::chat::queued::BatchItem {
                    id: item.id,
                    revision: item.revision,
                })
                .collect();
            json!(chats.queue_send_all(
                id,
                &version,
                &selected,
                request_id,
                worker.ok_or_else(invalid)?
            )?)
        }
        Cancel { turn } => {
            // Resolve the exact turn once. A concurrent new turn has a different worker UUID.
            let t = chats
                .history(id, None, 1)?
                .pop()
                .filter(|t| t.number == turn && matches!(t.state.as_str(), "queued" | "running"))
                .ok_or_else(invalid)?;
            ruca_sessions::Store::at(store.profile_dir())?
                .open(t.session)?
                .stop()?;
            json!({"stopRequested":turn})
        }
    })
}
