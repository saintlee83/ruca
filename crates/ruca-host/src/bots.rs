//! Exact local bot and group grants for desktop runtime callers.
mod resend;

use crate::{
    chat_store::Pinned,
    shares::{DENIED, Fault, INVALID, Shares},
};
use anyhow::{Result, ensure};
use ruca_remote::bots::{
    Command::{self, *},
    Link as Reference, Status,
};
use ruca_sessions::chat::{
    Chats as ChatStore,
    bots::inbox::{Filter, TreeQuery},
    groups,
    items::{self, Change, LinkKind},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct BotOptions {
    /// Share a bot's board, named chat list and task titles and states.
    #[arg(long, value_name = "BOT_UUID")]
    share_bot_board: Vec<Uuid>,
    /// Share this bot's chat tree. A handoff requires a tree grant for both bots.
    #[arg(long, value_name = "BOT_UUID")]
    share_bot_tree: Vec<Uuid>,
    /// Share and edit a bot's board and open named chats. Never launches tasks.
    #[arg(long, value_name = "BOT_UUID")]
    edit_bot_board: Vec<Uuid>,
    /// Share and change this shared board's owner Activity marks only.
    #[arg(long, value_name = "BOT_UUID")]
    mark_bot_items: Vec<Uuid>,
    /// Also let the owner reassign items of this editable board. Moving one to another bot needs both bots.
    #[arg(long, value_name = "BOT_UUID", requires = "edit_bot_board")]
    reassign_bot_items: Vec<Uuid>,
    /// Permit one send of this unstarted time slot in its original bot chat.
    #[arg(long, num_args=3, value_names=["BOT_UUID","SESSION_UUID","RUN_UUID"],
          action=clap::ArgAction::Append, requires="bot_run_worker")]
    send_bot_run_again: Vec<Uuid>,
    /// Installed ruca-session for approved bot run recovery.
    #[arg(long, value_name = "PATH", requires = "send_bot_run_again")]
    bot_run_worker: Option<PathBuf>,
    /// Share this bot's uploaded PNG and avatar version.
    #[arg(long, value_name = "BOT_UUID")]
    share_bot_avatar: Vec<Uuid>,
    /// Also allow a replacement or clear at the observed version.
    #[arg(long, value_name = "BOT_UUID")]
    edit_bot_avatar: Vec<Uuid>,
    /// Share current facts and retained change history for a bot.
    #[arg(long, value_name = "BOT_UUID")]
    share_bot_memory: Vec<Uuid>,
    /// Share and change facts included in this bot's future prompts.
    #[arg(long, value_name = "BOT_UUID")]
    edit_bot_memory: Vec<Uuid>,
    /// Share a group's roster, threads, posts and replies.
    #[arg(long, value_name = "GROUP_UUID")]
    share_bot_group: Vec<Uuid>,
    /// Also let runtime clients create threads and append owner notes in this group.
    #[arg(long, value_name = "GROUP_UUID")]
    annotate_bot_group: Vec<Uuid>,
    /// Also share member operation IDs and full reply text in this shared group.
    #[arg(long, value_name = "GROUP_UUID")]
    share_bot_group_turns: Vec<Uuid>,
    /// Allow a separate title change in this thread of an annotated group.
    #[arg(long,num_args=2,value_names=["GROUP_UUID","THREAD_UUID"],action=clap::ArgAction::Append,requires="annotate_bot_group")]
    rename_bot_group_thread: Vec<Uuid>,
}

pub(super) struct Grants {
    store: std::sync::Arc<Pinned>,
    options: BotOptions,
    bots: BTreeSet<Uuid>,
    groups: BTreeSet<Uuid>,
    titles: BTreeMap<(Uuid, Uuid), u64>,
    resends: Option<resend::Access>,
}

const UNAVAILABLE: Fault = ("bots_unavailable", "The selected bot store is unavailable");

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "bots.list"
            | "bots.avatar.read"
            | "bots.avatar.upload"
            | "ruca.bots.avatar.clear"
            | "bots.chats"
            | "bots.chats.open"
            | "bots.chatTree"
            | "bots.session.start"
            | "bots.activity"
            | "bots.chats.own"
            | "bots.chats.search"
            | "bots.chats.seen"
            | "bots.chats.unseen"
            | "bots.lookAround.lookNow"
            | "ruca.bots.upNext.list"
            | "bots.upNext.unseen"
            | "bots.upNext.seen"
            | "bots.suggestions.start"
            | "bots.suggestions.dismiss"
            | "bots.chat.open"
            | "bots.work.list"
            | "bots.sendRunAgain"
            | "bots.items.owner.list"
            | "bots.items.owner.show"
            | "bots.items.owner.opened"
            | "bots.items.owner.mark"
            | "bots.items.owner.reassign"
            | "bots.items.owner.comment"
            | "bots.items.owner.status"
            | "bots.items.done"
            | "bots.items.cancel"
            | "bots.items.list"
            | "bots.items.show"
            | "bots.items.add"
            | "bots.items.set"
            | "bots.items.comment"
            | "bots.items.link"
            | "bots.items.owner.snooze"
            | "ruca.bots.memory.list"
            | "bots.memory.history"
            | "bots.tidyUp.get"
            | "bots.memory.edit"
            | "bots.memory.forget"
            | "bots.memory.undo"
            | "bots.groups.list"
            | "ruca.bots.groups.threads"
            | "bots.groups.read"
            | "bots.groups.newThread"
            | "bots.groups.renameThread"
            | "bots.groups.turnRows"
            | "bots.groups.send"
    )
}

impl Grants {
    pub(super) fn open(
        catalog: &ruca_workspace::Store,
        options: BotOptions,
        credentials: &[Option<&Path>],
        writes: [&Shares; 4],
    ) -> Result<Option<Self>> {
        let bots = options
            .share_bot_board
            .iter()
            .chain(&options.edit_bot_board)
            .chain(&options.share_bot_avatar)
            .chain(&options.edit_bot_avatar)
            .chain(&options.share_bot_memory)
            .chain(&options.edit_bot_memory)
            .copied()
            .collect::<BTreeSet<_>>();
        let groups = options
            .share_bot_group
            .iter()
            .chain(&options.annotate_bot_group)
            .copied()
            .collect::<BTreeSet<_>>();
        ensure!(
            options.mark_bot_items.len() <= 128
                && options
                    .mark_bot_items
                    .iter()
                    .all(|id| options.share_bot_board.contains(id)
                        || options.edit_bot_board.contains(id)),
            "Share the same bot board before granting access to its Activity marks"
        );
        ensure!(
            options.reassign_bot_items.len() <= 128
                && options
                    .reassign_bot_items
                    .iter()
                    .all(|id| options.edit_bot_board.contains(id)),
            "Enable edits on the same bot board before approving reassignment"
        );
        if bots.is_empty()
            && groups.is_empty()
            && options.send_bot_run_again.is_empty()
            && options.share_bot_tree.is_empty()
            && options.share_bot_group_turns.is_empty()
            && options.rename_bot_group_thread.is_empty()
        {
            return Ok(None);
        }
        ensure!(
            bots.len()
                + groups.len()
                + options.send_bot_run_again.len() / 3
                + options.share_bot_tree.len()
                + options.rename_bot_group_thread.len() / 2
                <= 128
                && options.share_bot_group_turns.len() <= 128,
            "Select at most 128 bot, group, tree, title and run grants"
        );
        ensure!(
            options
                .share_bot_group_turns
                .iter()
                .all(|id| groups.contains(id)),
            "Share or annotate the same group before sharing its full replies"
        );
        let mut store = Pinned::open(catalog.profile_dir())?;
        let chats = store.initial();
        for id in bots.iter().chain(&options.share_bot_tree) {
            chats.bot(*id)?;
        }
        for id in &groups {
            chats.group(*id)?;
        }
        let mut titles = BTreeMap::new();
        for pair in options.rename_bot_group_thread.chunks_exact(2) {
            let (group, thread) = (pair[0], pair[1]);
            ensure!(
                options.annotate_bot_group.contains(&group),
                "Annotate the same group before approving a thread rename"
            );
            let version = chats
                .group_thread(group, thread)?
                .revision
                .ok_or_else(|| anyhow::anyhow!("Select a non-main group thread"))?;
            ensure!(
                titles.insert((group, thread), version).is_none(),
                "Select each thread once"
            );
        }
        let resends = resend::Access::open(catalog, chats, &options, credentials, writes)?;
        Ok(Some(Self {
            store: std::sync::Arc::new(store),
            options,
            bots,
            groups,
            titles,
            resends,
        }))
    }

    pub(super) fn accepts_avatar(&self) -> bool {
        !self.options.edit_bot_avatar.is_empty()
    }

    pub(super) fn large_request(&self, method: Option<&str>) -> bool {
        (!self.options.edit_bot_board.is_empty()
            && matches!(
                method,
                None | Some(
                    "bots.items.add"
                        | "bots.items.set"
                        | "bots.items.comment"
                        | "bots.items.owner.comment"
                        | "bots.items.owner.status"
                        | "bots.items.done"
                        | "bots.items.cancel"
                )
            ))
            || (!self.options.annotate_bot_group.is_empty()
                && matches!(method, None | Some("bots.groups.send")))
            || (!self.options.mark_bot_items.is_empty()
                && matches!(method, None | Some("bots.items.owner.mark")))
            || (!self.options.reassign_bot_items.is_empty()
                && matches!(method, None | Some("bots.items.owner.reassign")))
    }

    pub(super) fn capabilities(&self) -> Vec<Value> {
        let mut caps = vec![];
        if !self.bots.is_empty() || !self.groups.is_empty() {
            caps.push(json!(ruca_remote::bots::CAPABILITY));
        }
        if self.resends.is_some() {
            caps.push(json!(ruca_remote::bots::SEND_RUN_AGAIN));
        }
        if !self.options.share_bot_tree.is_empty() {
            caps.push(json!(ruca_remote::bots::CHAT_TREE));
        }
        if !self.options.share_bot_group_turns.is_empty() {
            caps.push(json!(ruca_remote::bots::TURN_ROWS));
        }
        if !self.titles.is_empty() {
            caps.push(json!(ruca_remote::bots::RENAME_THREAD));
        }
        let o = &self.options;
        if !o.share_bot_board.is_empty() || !o.edit_bot_board.is_empty() {
            caps.push(json!(ruca_remote::bots::OPEN_CHAT));
        }
        if !o.share_bot_memory.is_empty() || !o.edit_bot_memory.is_empty() {
            caps.push(json!(ruca_remote::bots::TIDY_UP));
        }
        if !o.edit_bot_board.is_empty() {
            caps.push(json!(ruca_remote::bots::START_SESSION));
        }
        if !o.mark_bot_items.is_empty() {
            caps.push(json!(ruca_remote::bots::OWNER_MARK));
        }
        if !o.reassign_bot_items.is_empty() {
            caps.push(json!(ruca_remote::bots::OWNER_REASSIGN));
        }
        for (read, edit, name) in [
            (&o.share_bot_board, &o.edit_bot_board, "board"),
            (&o.share_bot_avatar, &o.edit_bot_avatar, "avatar"),
            (&o.share_bot_memory, &o.edit_bot_memory, "memory"),
            (&o.share_bot_group, &o.annotate_bot_group, "groups"),
        ] {
            if !read.is_empty() || !edit.is_empty() {
                caps.push(json!(format!("ruca.bots.{name}.read.v1")));
            }
            if !edit.is_empty() {
                caps.push(json!(format!("ruca.bots.{name}.write.v1")));
            }
        }
        caps
    }

    fn allowed(&self, cmd: &Command) -> bool {
        let o = &self.options;
        match cmd {
            List {} => !self.bots.is_empty(),
            OwnerMark { bot_id, .. } => o.mark_bot_items.contains(bot_id),
            // Handing an item to another bot writes to that bot's board as well.
            OwnerReassign {
                bot_id, assignee, ..
            } => {
                o.reassign_bot_items.contains(bot_id)
                    && serde_json::from_value(assignee.clone()).is_ok_and(|to| match to {
                        items::Assignee::Owner {} => true,
                        items::Assignee::Bot { bot_id } => o.reassign_bot_items.contains(&bot_id),
                    })
            }
            ChatTree { bot_id, .. } => o.share_bot_tree.contains(bot_id),
            TurnRows { group_id, .. } => o.share_bot_group_turns.contains(group_id),
            RenameThread {
                group_id,
                thread_id,
                ..
            } => self.titles.contains_key(&(*group_id, *thread_id)),
            SendRunAgain {
                bot_id,
                session_id,
                run_id,
            } => self
                .resends
                .as_ref()
                .is_some_and(|a| a.contains((*bot_id, *session_id, *run_id))),
            Avatar { bot_id, .. } => {
                o.share_bot_avatar.contains(bot_id) || o.edit_bot_avatar.contains(bot_id)
            }
            SetAvatar { bot_id, .. } | ClearAvatar { bot_id, .. } => {
                o.edit_bot_avatar.contains(bot_id)
            }
            Activity { bot_id, .. }
            | OwnChats { bot_id, .. }
            | Search { bot_id, .. }
            | Unseen { bot_id, .. }
            | UpNext { bot_id }
            | NewSuggestions { bot_id }
            | Chats { bot_id, .. }
            | OpenChat { bot_id, .. }
            | Work { bot_id, .. }
            | Board { bot_id, .. }
            | Recent { bot_id, .. }
            | Items { bot_id, .. }
            | Show { bot_id, .. } => {
                o.share_bot_board.contains(bot_id) || o.edit_bot_board.contains(bot_id)
            }
            Seen { bot_id, .. }
            | LookNow { bot_id }
            | SeenThrough { bot_id, .. }
            | Draft { bot_id, .. }
            | Dismiss { bot_id, .. }
            | NewSession { bot_id, .. }
            | Open { bot_id, .. }
            | BatchStatus { bot_id, .. }
            | BoardOpened { bot_id, .. }
            | OwnerComment { bot_id, .. }
            | Done { bot_id, .. }
            | Cancel { bot_id, .. }
            | Add { bot_id, .. }
            | Set { bot_id, .. }
            | Comment { bot_id, .. }
            | Link { bot_id, .. }
            | Snooze { bot_id, .. } => o.edit_bot_board.contains(bot_id),
            Memory { bot_id, .. } | History { bot_id, .. } | TidyUp { bot_id } => {
                o.share_bot_memory.contains(bot_id) || o.edit_bot_memory.contains(bot_id)
            }
            Remember { bot_id, .. } | Forget { bot_id, .. } | Undo { bot_id, .. } => {
                o.edit_bot_memory.contains(bot_id)
            }
            Groups {} => !self.groups.is_empty(),
            Threads { group_id, .. } | Read { group_id, .. } => {
                o.share_bot_group.contains(group_id) || o.annotate_bot_group.contains(group_id)
            }
            NewThread { group_id, .. } | Note { group_id, .. } => {
                o.annotate_bot_group.contains(group_id)
            }
        }
    }

    pub(super) fn query(&self, method: &str, params: Value) -> Result<Value, Fault> {
        if !params.is_object() {
            return Err(INVALID);
        }
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        if !self.allowed(&cmd) {
            return Err(DENIED);
        }
        let chats = self.store.lock(UNAVAILABLE)?;
        let result = self.execute(&chats, cmd).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists if method == "bots.sendRunAgain" => {
                ("bot_run_already_sent", "This run was already sent again.")
            }
            io::ErrorKind::WouldBlock if method == "bots.sendRunAgain" => {
                ("bot_run_busy", "The schedule is paused or due")
            }
            io::ErrorKind::Other if method == "bots.sendRunAgain" => (
                "bot_run_failed",
                "Could not send this run. Check the original task chat.",
            ),
            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
            io::ErrorKind::ResourceBusy => (
                "bot_item_has_open_work",
                "The item still has a live worker, an active wait or an open pull request",
            ),
            io::ErrorKind::InvalidInput => (
                "bot_change_invalid",
                "Check the selected record, fields and revision",
            ),
            _ => UNAVAILABLE,
        })?;
        // Leave room for the reply envelope within the transport's 4 MiB text frame.
        if serde_json::to_vec(&result).map_err(|_| UNAVAILABLE)?.len() > 3 * 1024 * 1024 {
            return Err(("bot_page_too_large", "Use a smaller page size"));
        }
        Ok(result)
    }

    fn execute(&self, chats: &ChatStore, cmd: Command) -> io::Result<Value> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        Ok(match cmd {
            List {} => {
                let mut rows = Vec::new();
                for id in &self.bots {
                    let bot = match chats.bot(*id) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        row => row?,
                    };
                    rows.push(json!({"botId":id,"name":bot.role.name,"provider":bot.provider,
                        "avatar":access(*id,&self.options.share_bot_avatar,&self.options.edit_bot_avatar),
                        "board":access(*id,&self.options.share_bot_board,&self.options.edit_bot_board),
                        "memory":access(*id,&self.options.share_bot_memory,&self.options.edit_bot_memory)}));
                }
                json!({"bots":rows})
            }
            Chats {
                bot_id,
                after,
                limit,
            } => json!({"chats":chats.bot_threads(bot_id,after.as_deref(),limit)?}),
            OpenChat { bot_id, chat_id } => {
                let mut row = json!(chats.bot_activity_entry(bot_id, chat_id)?);
                row["bot"] = json!(chats.bot(bot_id)?.role.name);
                row["botId"] = json!(bot_id);
                row["chatId"] = json!(chat_id);
                row["focused"] = false.into();
                row
            }
            ChatTree {
                bot_id,
                chat_id,
                after,
                limit,
                finished_after,
                running_after,
            } => chats.bot_chat_tree(
                bot_id,
                TreeQuery {
                    chat_id,
                    after,
                    limit,
                    finished_after: finished_after.map(|v| (v.at, v.key)),
                    running_after,
                },
                Some(&self.options.share_bot_tree),
            )?,
            Avatar { bot_id, .. } => json!(chats.bot_avatar(bot_id)?),
            SetAvatar {
                bot_id,
                version,
                png,
            } => json!({"version":chats.set_bot_avatar(bot_id,version,Some(&png))?}),
            ClearAvatar { bot_id, version } => {
                json!({"version":chats.set_bot_avatar(bot_id,version,None)?})
            }
            Activity {
                bot_id,
                after,
                limit,
            } => json!(chats.bot_activity(bot_id, Filter::All, after, limit)?),
            OwnChats {
                bot_id,
                after,
                limit,
            } => json!(chats.bot_activity(bot_id, Filter::Threads, after, limit)?),
            Search {
                bot_id,
                query,
                after,
                limit,
            } => json!(chats.bot_activity(bot_id, Filter::Search(&query), after, limit)?),
            Unseen {
                bot_id,
                after,
                limit,
            } => json!(chats.bot_activity(bot_id, Filter::Unseen, after, limit)?),
            Seen {
                bot_id,
                session_id,
                version,
            } => {
                chats.mark_bot_chat_seen(bot_id, session_id, &version)?;
                json!({"seen":true})
            }
            LookNow { bot_id } => json!({"suggestions":chats.suggest_board_items(bot_id)?}),
            UpNext { bot_id } => json!({"suggestions":chats.bot_suggestions(bot_id)?}),
            NewSuggestions { bot_id } => {
                json!({"unseen":chats.bot_suggestions(bot_id)?.iter().filter(|s|s.unseen).count()})
            }
            SeenThrough { bot_id, through } => {
                json!({"marked":chats.mark_suggestions_seen(bot_id,through)?})
            }
            Draft {
                bot_id,
                suggestion_id,
            } => json!({"ask":chats.resolve_suggestion(bot_id,suggestion_id,true)?}),
            Dismiss {
                bot_id,
                suggestion_id,
            } => {
                chats.resolve_suggestion(bot_id, suggestion_id, false)?;
                json!({"dismissed":true})
            }
            NewSession { bot_id, request_id } => {
                json!(chats.start_bot_session(bot_id, request_id)?)
            }
            Open { bot_id, name } => json!({"chat":chats.open_bot_thread(bot_id,&name)?}),
            SendRunAgain {
                bot_id,
                session_id,
                run_id,
            } => {
                let access = self.resends.as_ref().ok_or_else(invalid)?;
                let id = access.send(chats, &self.store, (bot_id, session_id, run_id))?;
                json!({"sessionId": id})
            }
            Work { bot_id, limit } => {
                if !(1..=100).contains(&limit) {
                    return Err(invalid());
                }
                let rows = chats
                    .work(bot_id, limit)?
                    .into_iter()
                    .map(|t| {
                        let mut row = json!({
                            "chat":t.chat,"title":t.title,"state":t.state,"createdMs":t.created_ms
                        });
                        if let Some(id) = t.run_id
                            && self
                                .resends
                                .as_ref()
                                .is_some_and(|a| a.contains((bot_id, t.chat, id)))
                        {
                            row["runId"] = json!(id);
                        }
                        row
                    })
                    .collect::<Vec<_>>();
                json!({"work":rows})
            }
            Board {
                bot_id,
                chat_ids,
                closed_only,
                before,
                limit,
            } => chats.owner_board_view(
                bot_id,
                &chat_ids,
                closed_only,
                before,
                limit,
                self.options.mark_bot_items.contains(&bot_id),
            )?,
            Recent {
                bot_id,
                item,
                before,
                limit,
            } => chats.owner_item(bot_id, item, before, limit)?,
            BoardOpened {
                bot_id,
                board_revision,
            } => chats.board_opened(bot_id, board_revision)?,
            OwnerMark {
                bot_id,
                marks,
                prune,
                cleared_through,
            } => chats.mark_owner_items(bot_id, marks, &prune, cleared_through.as_deref())?,
            OwnerReassign {
                bot_id,
                item,
                revision,
                request_id,
                assignee,
                note,
            } => chats.reassign_owner_item(
                bot_id,
                item,
                revision,
                request_id,
                serde_json::from_value(assignee).map_err(|_| invalid())?,
                note,
            )?,
            BatchStatus {
                bot_id,
                request_id,
                items,
                status,
                note,
                reason,
            } => chats.change_item_statuses(
                bot_id,
                request_id,
                &items,
                local_status(status),
                note,
                reason,
            )?,
            OwnerComment {
                bot_id,
                request_id,
                item,
                revision,
                text,
            } => json!(chats.change_item(
                bot_id,
                request_id,
                Some(revision),
                Change::OwnerComment { number: item, text }
            )?),
            Done {
                bot_id,
                request_id,
                item,
                revision,
                note,
            } => json!(chats.change_item(
                bot_id,
                request_id,
                Some(revision),
                Change::Set {
                    number: item,
                    title: None,
                    description: None,
                    done_means: None,
                    status: Some(items::Status::Done),
                    note,
                    reason: None
                }
            )?),
            Cancel {
                bot_id,
                request_id,
                item,
                revision,
                reason,
            } => json!(chats.change_item(
                bot_id,
                request_id,
                Some(revision),
                Change::Set {
                    number: item,
                    title: None,
                    description: None,
                    done_means: None,
                    status: Some(items::Status::Canceled),
                    note: None,
                    reason: Some(reason)
                }
            )?),
            Items {
                bot_id,
                chat,
                status,
                all,
                before,
                limit,
            } => json!(chats.items_page(
                bot_id,
                chat,
                status.map(local_status),
                all,
                (before, limit),
                self.options.mark_bot_items.contains(&bot_id)
            )?),
            Show {
                bot_id,
                item,
                after,
                limit,
            } => json!(chats.item_detail(bot_id, item, after, limit)?),
            Add {
                bot_id,
                request_id,
                chat,
                title,
                description,
                done_means,
                status,
            } => json!(chats.change_item(
                bot_id,
                request_id,
                None,
                Change::Add {
                    chat,
                    title,
                    description,
                    done_means,
                    status: local_status(status.unwrap_or(Status::Planned))
                }
            )?),
            Set {
                bot_id,
                request_id,
                item,
                revision,
                title,
                description,
                done_means,
                status,
                note,
                reason,
            } => json!(chats.change_item(
                bot_id,
                request_id,
                Some(revision),
                Change::Set {
                    number: item,
                    title,
                    description,
                    done_means,
                    status: status.map(local_status),
                    note,
                    reason
                }
            )?),
            Comment {
                bot_id,
                request_id,
                item,
                revision,
                text,
            } => json!(chats.change_item(
                bot_id,
                request_id,
                Some(revision),
                Change::Comment { number: item, text }
            )?),
            Link {
                bot_id,
                request_id,
                item,
                revision,
                kind,
                reference,
            } => {
                let kind = match kind {
                    Reference::Task => LinkKind::Task,
                    Reference::Schedule => LinkKind::Schedule,
                    Reference::Url => LinkKind::Url,
                };
                json!(chats.change_item(
                    bot_id,
                    request_id,
                    Some(revision),
                    Change::Link {
                        number: item,
                        kind,
                        reference
                    }
                )?)
            }
            Snooze {
                bot_id,
                request_id,
                item,
                revision,
                until,
                clear,
            } => {
                if clear == until.is_some() {
                    return Err(invalid());
                }
                json!(chats.change_item(
                    bot_id,
                    request_id,
                    Some(revision),
                    Change::Snooze {
                        number: item,
                        until
                    }
                )?)
            }
            Memory {
                bot_id,
                before,
                limit,
            } => json!({"facts":chats.memory_facts(bot_id,before,limit)?}),
            History {
                bot_id,
                before,
                limit,
            } => json!({"history":chats.memory_history(bot_id,before,limit)?}),
            TidyUp { bot_id } => {
                let status = chats.tidy_up(bot_id)?;
                // Diagnostics may contain local paths or provider output. Keep
                // the summary separate from the paged, retained fact history.
                let last = status.last.map(|run| {
                    let mut added = 0;
                    let mut revised = 0;
                    let mut removed = 0;
                    for entry in run.changes {
                        match (entry.old.is_some(), entry.new.is_some()) {
                            (false, true) => added += 1,
                            (true, true) => revised += 1,
                            (true, false) => removed += 1,
                            (false, false) => (),
                        }
                    }
                    json!({"at":run.at_ms,"rowId":run.first.to_string(),"undone":run.undone,
                        "retainedChanges":{"added":added,"revised":revised,"removed":removed}})
                });
                json!({"tidyUp":{"setting":{"on":status.on,"every":"night","at":"03:00"},
                    "running":status.running,"last":last,
                    "turnedOff":status.gave_up.then_some("Paused after repeated failures"),
                    "error":status.error.map(|_|"Review the last tidy-up on the host")}})
            }
            Remember {
                bot_id,
                fact,
                version,
                text,
            } => {
                if fact.is_some() != version.is_some() {
                    return Err(invalid());
                }
                json!(chats.edit_memory(bot_id, fact.as_deref(), Some(&text), version)?)
            }
            Forget {
                bot_id,
                fact,
                version,
            } => json!(chats.edit_memory(bot_id, Some(&fact), None, Some(version))?),
            Undo { bot_id, sequence } => json!(chats.undo_memory(bot_id, sequence)?),
            Groups {} => {
                let mut groups = Vec::new();
                for id in &self.groups {
                    let mut group = match chats.group(*id) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        row => json!(row?),
                    };
                    group["canAnnotate"] = json!(self.options.annotate_bot_group.contains(id));
                    groups.push(group);
                }
                groups.sort_by_key(|g| g["sidebarOrder"].as_u64().unwrap_or(u64::MAX));
                json!({"groups":groups})
            }
            Threads {
                group_id,
                after,
                limit,
            } => {
                let mut threads = chats.group_rooms(group_id, after, limit)?;
                for thread in &mut threads {
                    if !thread
                        .id
                        .parse::<Uuid>()
                        .is_ok_and(|id| self.titles.contains_key(&(group_id, id)))
                    {
                        thread.revision = None;
                    }
                }
                json!({"threads":threads})
            }
            Read {
                group_id,
                thread,
                before,
                limit,
            } => {
                let mut posts = chats.group_history(group_id, thread, before, limit)?;
                if !self.options.share_bot_group_turns.contains(&group_id) {
                    for reply in posts.iter_mut().flat_map(|post| &mut post.replies) {
                        reply.operation_id = None;
                    }
                }
                json!({"posts":posts})
            }
            TurnRows {
                group_id,
                thread_id,
                operation_id,
                after,
                limit,
            } => chats.group_turn_rows(group_id, thread_id, operation_id, after, limit)?,
            RenameThread {
                group_id,
                thread_id,
                expected_revision,
                title,
            } => {
                let pinned = self
                    .titles
                    .get(&(group_id, thread_id))
                    .ok_or_else(invalid)?;
                json!(chats.rename_group_thread(
                    group_id,
                    thread_id,
                    expected_revision.unwrap_or(*pinned),
                    &title
                )?)
            }
            NewThread { group_id, title } => {
                json!({"thread":chats.new_group_room(group_id,&title)?})
            }
            Note {
                group_id,
                thread,
                request_id,
                revision,
                text,
                reply_to,
            } => {
                // OwnerNote never creates a provider turn. No executable is available here.
                json!(chats.post_group(
                    groups::Message {
                        group: group_id,
                        room: thread,
                        revision,
                        request: request_id,
                        text,
                        audience: groups::Audience::OwnerNote,
                        reply_to
                    },
                    Path::new("")
                )?)
            }
        })
    }
}

fn access(id: Uuid, read: &[Uuid], edit: &[Uuid]) -> Option<&'static str> {
    if edit.contains(&id) {
        Some("write")
    } else if read.contains(&id) {
        Some("read")
    } else {
        None
    }
}
fn local_status(s: Status) -> items::Status {
    match s {
        Status::Planned => items::Status::Planned,
        Status::Working => items::Status::Working,
        Status::Waiting => items::Status::Waiting,
        Status::NeedsYou => items::Status::NeedsYou,
        Status::Done => items::Status::Done,
        Status::Canceled => items::Status::Canceled,
    }
}
