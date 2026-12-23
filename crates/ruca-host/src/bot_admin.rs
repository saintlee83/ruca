//! Administration grants are independent of board, memory and chat grants.
use crate::{
    chat_store::Pinned,
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use anyhow::{Context, Result, ensure};
use ruca_remote::bot_admin::Command::{self, *};
use ruca_sessions::chat::{
    Provider,
    bots::{Bot, Role},
    groups::Group,
};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Share one complete bot role without messages or workspace paths.
    #[arg(long, value_name = "BOT_UUID")]
    share_bot_profile: Vec<Uuid>,
    /// Also allow changes to this bot's role and future instructions.
    #[arg(long, value_name = "BOT_UUID")]
    edit_bot_profile: Vec<Uuid>,
    /// Approve registering one bot for this provider and worktree.
    #[arg(long,num_args=3,value_names=["SLOT_UUID","PROVIDER","WORKTREE"],action=clap::ArgAction::Append)]
    create_bot: Vec<String>,
    /// Allow removing this unused bot at the reviewed role revision, preserving its folder.
    #[arg(long,num_args=2,value_names=["BOT_UUID","REVISION"],action=clap::ArgAction::Append)]
    delete_empty_bot: Vec<String>,
    /// Add a required member to this new group slot. Repeat for the full roster.
    #[arg(long,num_args=2,value_names=["SLOT_UUID","BOT_UUID"],action=clap::ArgAction::Append)]
    create_bot_group: Vec<Uuid>,
    /// Change this group's name, order or membership. Initially only the original members are eligible.
    #[arg(long, value_name = "GROUP_UUID")]
    manage_bot_group: Vec<Uuid>,
    /// Also allow this local bot to join the selected managed group.
    #[arg(long,num_args=2,value_names=["GROUP_UUID","BOT_UUID"],action=clap::ArgAction::Append,requires="manage_bot_group")]
    allow_group_member: Vec<Uuid>,
    /// Remove only this empty group at the exact revision reviewed by the owner.
    #[arg(long,num_args=2,value_names=["GROUP_UUID","REVISION"],action=clap::ArgAction::Append)]
    delete_empty_bot_group: Vec<String>,
    /// Permit stopping selected responses to one post at a time in this group.
    #[arg(long, value_name = "GROUP_UUID")]
    stop_bot_group: Vec<Uuid>,
}
pub(super) struct Grants {
    db: Pinned,
    profiles: BTreeMap<Uuid, bool>,
    groups: BTreeMap<Uuid, BTreeSet<Uuid>>,
    empty_bots: BTreeMap<Uuid, String>,
    empty_groups: BTreeMap<Uuid, u64>,
    stops: BTreeSet<Uuid>,
    slots: BTreeMap<Uuid, (Provider, PathBuf)>,
    group_slots: BTreeMap<Uuid, BTreeSet<Uuid>>,
    scopes: Vec<Grant>,
}
fn role(spec: ruca_remote::bot_admin::Role) -> Role {
    Role {
        name: spec.name,
        purpose: spec.purpose,
        watches: spec.watches,
        does: spec.does,
        reports: spec.reports,
    }
}
fn profile(bot: Bot, edit: bool) -> Result<Value, Fault> {
    let revision = bot.role.revision().map_err(fault)?;
    Ok(
        json!({"botId":bot.id,"provider":bot.provider,"role":bot.role,"revision":revision,"editable":edit}),
    )
}
fn fault(e: io::Error) -> Fault {
    match e.kind() {
        io::ErrorKind::InvalidInput => ("bot_changed", "Check the bot, group, slot or revision"),
        io::ErrorKind::AlreadyExists => (
            "profile_changed",
            "Read the current role before replacing it",
        ),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        _ => UNAVAILABLE,
    }
}
fn current_group(group: &Group, allowed: &BTreeSet<Uuid>) -> bool {
    group
        .members
        .iter()
        .all(|m| m.parse::<Uuid>().is_ok_and(|id| allowed.contains(&id)))
}
const UNAVAILABLE: Fault = (
    "bot_admin_unavailable",
    "Could not verify the approved bot profile or group",
);
pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "bots.roster"
            | "bots.agentChoices"
            | "bots.create"
            | "bots.update"
            | "bots.delete"
            | "bots.groups.create"
            | "bots.groups.update"
            | "bots.groups.reorder"
            | "bots.groups.delete"
            | "bots.groups.stop"
    )
}
impl Grants {
    pub(super) fn open(
        store: &Store,
        options: Options,
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        let mut profiles: BTreeMap<_, _> = options
            .share_bot_profile
            .into_iter()
            .map(|id| (id, false))
            .collect();
        for id in options.edit_bot_profile {
            profiles.insert(id, true);
        }
        let mut slots = BTreeMap::new();
        let mut paths = BTreeSet::new();
        for spec in options.create_bot.chunks_exact(3) {
            let slot: Uuid = spec[0].parse()?;
            let provider: Provider = serde_json::from_value(json!(spec[1]))
                .context("Select codex, claude, gemini, opencode or copilot")?;
            let cwd = Path::new(&spec[2]).canonicalize()?;
            paths.insert(cwd.clone());
            ensure!(
                !slot.is_nil() && slots.insert(slot, (provider, cwd)).is_none(),
                "Choose a unique slot UUID per bot"
            );
        }
        let mut group_slots = BTreeMap::<Uuid, BTreeSet<Uuid>>::new();
        for pair in options.create_bot_group.chunks_exact(2) {
            ensure!(
                !pair[0].is_nil()
                    && !slots.contains_key(&pair[0])
                    && group_slots.entry(pair[0]).or_default().insert(pair[1]),
                "Select distinct local members for each group slot"
            );
        }
        let stops: BTreeSet<_> = options.stop_bot_group.into_iter().collect();
        let total = profiles.len()
            + slots.len()
            + group_slots.len()
            + stops.len()
            + options.manage_bot_group.len()
            + options.delete_empty_bot.len() / 2
            + options.delete_empty_bot_group.len() / 2;
        if total == 0 {
            return Ok(None);
        }
        ensure!(
            total <= 128,
            "Select up to 128 bot or group administration grants"
        );
        let scopes = Grant::capture(
            store,
            &paths.into_iter().collect::<Vec<_>>(),
            credentials,
            true,
        )?;
        if !slots.is_empty() {
            ruca_sessions::Store::at(store.profile_dir())?.chats()?;
        }
        let mut db = Pinned::open(store.profile_dir())?;
        let chats = db.initial();
        for id in profiles.keys() {
            chats.bot(*id)?;
        }
        for members in group_slots.values() {
            ensure!(members.len() <= 32, "Choose up to 32 local members");
            for id in members {
                chats.bot(*id)?;
            }
        }
        let mut groups = BTreeMap::new();
        for group in options.manage_bot_group {
            let members = chats
                .group(group)?
                .members
                .into_iter()
                .map(|id| id.parse())
                .collect::<Result<BTreeSet<Uuid>, _>>()?;
            groups.insert(group, members);
        }
        for pair in options.allow_group_member.chunks_exact(2) {
            chats.bot(pair[1])?;
            let members = groups
                .get_mut(&pair[0])
                .context("Select a managed group before approving additional members")?;
            members.insert(pair[1]);
            ensure!(
                members.len() <= 128,
                "Choose at most 128 eligible members per group"
            );
        }
        let mut empty_bots = BTreeMap::new();
        for row in options.delete_empty_bot.chunks_exact(2) {
            let id = row[0].parse::<Uuid>()?;
            let review = chats.review_bot_removal(id)?;
            ensure!(
                review.empty
                    && review.revision == row[1]
                    && empty_bots.insert(id, row[1].clone()).is_none(),
                "Choose one reviewed revision per unused bot"
            );
        }
        let mut empty_groups = BTreeMap::new();
        for row in options.delete_empty_bot_group.chunks_exact(2) {
            let id = row[0].parse::<Uuid>()?;
            let revision = row[1].parse::<u64>()?;
            ensure!(
                revision > 0 && empty_groups.insert(id, revision).is_none(),
                "Choose one reviewed revision per empty group"
            );
            chats.check_empty_group(id, revision)?;
        }
        for group in &stops {
            chats.group(*group)?;
        }
        Ok(Some(Self {
            db,
            profiles,
            groups,
            empty_groups,
            empty_bots,
            stops,
            slots,
            group_slots,
            scopes,
        }))
    }
    pub(super) fn can_remove_bots(&self) -> bool {
        !self.empty_bots.is_empty()
    }
    pub(super) fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let chats = self.db.lock(UNAVAILABLE)?;
        let scope = |cwd: &Path| {
            self.scopes
                .iter()
                .find(|g| g.share.session_cwd == cwd)
                .ok_or(DENIED)
        };
        Ok(match cmd {
            Choices {} => {
                let mut bots = vec![];
                for (key, (provider, cwd)) in &self.slots {
                    let g = scope(cwd)?;
                    if g.active(store).is_ok() {
                        bots.push(json!({"slot":key,"provider":provider,"worktreeId":crate::agents::workspace_id(&g.share)}));
                    }
                }
                let groups = self
                    .group_slots
                    .iter()
                    .map(|(slot, members)| json!({"slot":slot,"members":members}))
                    .collect::<Vec<_>>();
                json!({"bots":bots,"groups":groups})
            }
            Roster {} => {
                let mut bots = vec![];
                for (id, edit) in &self.profiles {
                    let bot = match chats.bot(*id) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        row => row.map_err(fault)?,
                    };
                    let mut row = profile(bot, *edit)?;
                    if let Some(version) = self.empty_bots.get(id) {
                        row["canDeleteEmpty"] = chats
                            .review_bot_removal(*id)
                            .is_ok_and(|r| r.empty && r.revision == *version)
                            .into();
                    }
                    bots.push(row);
                }
                let mut groups = vec![];
                for (id, allowed) in &self.groups {
                    let group = match chats.group(*id) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        result => result.map_err(fault)?,
                    };
                    if current_group(&group, allowed) {
                        groups.push(json!({"group":group,"eligible":allowed,
                            "canDeleteEmpty":self.empty_groups.get(id)==Some(&group.revision)&&chats.check_empty_group(*id,group.revision).is_ok()}));
                    }
                }
                groups.sort_by_key(|v| v["group"]["sidebarOrder"].as_u64().unwrap_or(u64::MAX));
                json!({"bots":bots,"groups":groups})
            }
            Create { slot, role: spec } => {
                let (provider, cwd) = self.slots.get(&slot).ok_or(DENIED)?;
                let g = scope(cwd)?;
                let _hold = g.hold_registration(store).map_err(|_| DENIED)?;
                g.active(store)?;
                let epoch = store
                    .repo_settings_registration(&g.project)
                    .map_err(fault)?
                    .ok_or(DENIED)?;
                let id = chats
                    .register_bot_once(slot, cwd, &epoch, *provider, role(spec))
                    .map_err(fault)?;
                g.active(store)?;
                json!({"botId":id,"slot":slot,"provider":provider})
            }
            Update {
                bot_id,
                revision,
                role: spec,
            } => {
                if self.profiles.get(&bot_id) != Some(&true) {
                    return Err(DENIED);
                }
                profile(
                    chats
                        .update_bot_role(bot_id, &revision, role(spec))
                        .map_err(fault)?,
                    true,
                )?
            }
            DeleteEmptyBot { bot_id, revision } => {
                if self.empty_bots.get(&bot_id) != Some(&revision) {
                    return Err(DENIED);
                }
                let removed = chats.remove_empty_bot(bot_id, &revision).map_err(fault)?;
                json!({"botId":bot_id,"deleted":true,"folderDeleted":false,"replayed":!removed})
            }
            CreateGroup { slot, name } => {
                let members = self
                    .group_slots
                    .get(&slot)
                    .ok_or(DENIED)?
                    .iter()
                    .copied()
                    .collect::<Vec<_>>();
                json!(
                    chats
                        .create_group_once(Some(slot), &name, &members)
                        .map_err(fault)?
                )
            }
            UpdateGroup {
                group_id,
                revision,
                name,
                members,
            } => {
                let eligible = self.groups.get(&group_id).ok_or(DENIED)?;
                let group = chats.group(group_id).map_err(fault)?;
                if !current_group(&group, eligible)
                    || members.iter().any(|id| !eligible.contains(id))
                {
                    return Err(DENIED);
                }
                json!(
                    chats
                        .update_group(group_id, revision, name.as_deref(), &members)
                        .map_err(fault)?
                )
            }
            ReorderGroup {
                group_id,
                revision,
                sidebar_order,
            } => {
                let allowed = self.groups.get(&group_id).ok_or(DENIED)?;
                if !current_group(&chats.group(group_id).map_err(fault)?, allowed) {
                    return Err(DENIED);
                }
                json!(
                    chats
                        .reorder_group(group_id, revision, sidebar_order)
                        .map_err(fault)?
                )
            }
            DeleteEmptyGroup { group_id, revision } => {
                if self.empty_groups.get(&group_id) != Some(&revision) {
                    return Err(DENIED);
                }
                chats
                    .delete_empty_group(group_id, revision)
                    .map_err(fault)?;
                json!({"deleted":group_id,"revision":revision})
            }
            StopGroup {
                group_id,
                thread,
                post,
                bot,
            } => {
                if !self.stops.contains(&group_id) {
                    return Err(DENIED);
                }
                if !(1..=9_007_199_254_740_991).contains(&post) {
                    return Err(INVALID);
                }
                json!({"stopped":chats.stop_group_post(group_id,thread,post,bot).map_err(fault)?})
            }
        })
    }
}
