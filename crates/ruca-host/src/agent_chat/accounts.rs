//! A slot that has account restrictions cannot fall back to the ambient
//! provider home. Display names authorize no paths or credential reads.
use super::*;
use ruca_remote::agent_accounts::Command as Action;
use ruca_sessions::chat::accounts::Selection;

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Offer this named local account for one new chat slot. May be repeated.
    #[arg(long,num_args=2,value_names=["SLOT_UUID","NAME"],action=clap::ArgAction::Append,requires="create_agent_chat")]
    allow_chat_account: Vec<String>,
    /// Share the selected account's display name and provider, without home paths.
    #[arg(long,num_args=2,value_names=["PROVIDER","NAME"],action=clap::ArgAction::Append)]
    share_agent_account: Vec<String>,
    /// Let a runtime client rename this exact registered provider account.
    #[arg(long,num_args=2,value_names=["PROVIDER","NAME"],action=clap::ArgAction::Append)]
    rename_agent_account: Vec<String>,
    /// Let a runtime client revoke future use of this account, retaining its files.
    #[arg(long,num_args=2,value_names=["PROVIDER","NAME"],action=clap::ArgAction::Append)]
    revoke_agent_account: Vec<String>,
}
impl Options {
    pub(super) fn enabled(&self) -> bool {
        !self.allow_chat_account.is_empty()
            || !self.share_agent_account.is_empty()
            || !self.rename_agent_account.is_empty()
            || !self.revoke_agent_account.is_empty()
    }
}
struct Entry {
    handle: Uuid,
    selection: Selection,
    slots: BTreeSet<Uuid>,
    listed: bool,
    rename: bool,
    revoke: bool,
}
pub(super) struct Accounts(Vec<Entry>);
impl Accounts {
    pub(super) fn open(opt: &Options, chats: &Chats, slots: &BTreeMap<Uuid, Slot>) -> Result<Self> {
        let mut entries = Vec::<Entry>::new();
        for (values, role) in [
            (&opt.allow_chat_account, "slot"),
            (&opt.share_agent_account, "list"),
            (&opt.rename_agent_account, "rename"),
            (&opt.revoke_agent_account, "revoke"),
        ] {
            ensure!(
                values.len() <= 256,
                "Choose at most 128 provider account grants per role"
            );
            for pair in values.chunks_exact(2) {
                let (provider, slot) = if role == "slot" {
                    let id = pair[0].parse::<Uuid>()?;
                    (
                        slots
                            .get(&id)
                            .context("Choose a declared chat creation slot")?
                            .provider,
                        Some(id),
                    )
                } else {
                    (
                        serde_json::from_value(json!(pair[0])).context("Select codex or claude")?,
                        None,
                    )
                };
                let name = &pair[1];
                let entry = if let Some(i) = entries
                    .iter()
                    .position(|e| e.selection.name() == name && e.selection.provider() == provider)
                {
                    &mut entries[i]
                } else {
                    entries.push(Entry {
                        handle: Uuid::new_v4(),
                        selection: chats.select_agent_account(provider, name)?,
                        slots: BTreeSet::new(),
                        listed: false,
                        rename: false,
                        revoke: false,
                    });
                    entries.last_mut().unwrap()
                };
                if let Some(id) = slot {
                    entry.slots.insert(id);
                } else {
                    entry.listed = true;
                    entry.rename |= role == "rename";
                    entry.revoke |= role == "revoke";
                }
            }
        }
        ensure!(
            entries.len() <= 128,
            "Select at most 128 distinct agent accounts"
        );
        Ok(Self(entries))
    }

    pub(super) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub(super) fn select(
        &self,
        slot: Uuid,
        requested: Option<Uuid>,
    ) -> Result<Option<&Selection>, Fault> {
        let mut candidates = self.0.iter().filter(|e| e.slots.contains(&slot));
        if let Some(handle) = requested {
            return candidates
                .find(|e| e.handle == handle)
                .map(|e| Some(&e.selection))
                .ok_or(DENIED);
        }
        let first = candidates.next();
        if candidates.next().is_some() {
            return Err((
                "account_required",
                "Select one approved account for the slot",
            ));
        }
        Ok(first.map(|e| &e.selection))
    }
    pub(super) fn available(&self, chats: &Chats, slot: Uuid, id: Option<Uuid>) -> bool {
        let mut choices = self.0.iter().filter(|e| e.slots.contains(&slot)).peekable();
        choices.peek().is_none()
            || choices.any(|e| match id {
                Some(id) => matches!(e.selection.bound(chats, id), Ok(true)),
                None => e.selection.active(chats).is_ok(),
            })
    }
}

impl Grants {
    pub(super) fn account_query(
        &self,
        store: &Store,
        method: &str,
        params: Value,
    ) -> Result<Value, Fault> {
        if !self.accounts.enabled() {
            return Err(DENIED);
        }
        let cmd: Action = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let lookup = |id| {
            self.accounts
                .0
                .iter()
                .find(|e| e.handle == id)
                .ok_or(DENIED)
        };
        match cmd {
            Action::List {} => {
                // A grant check can run Git. Check only the directories
                // named by account slots, once per list or watch sample,
                // before taking the chat lock. Keep no results across reads.
                let mut eligible = self
                    .accounts
                    .0
                    .iter()
                    .flat_map(|entry| &entry.slots)
                    .filter_map(|id| self.slots.get(id))
                    .map(|slot| slot.cwd.as_path())
                    .collect::<BTreeSet<_>>();
                eligible.retain(|cwd| {
                    self.scopes
                        .iter()
                        .any(|grant| grant.share.session_cwd == *cwd && grant.active(store).is_ok())
                });
                let chats = self.db.lock(UNAVAILABLE)?;
                let mut rows = Vec::new();
                for entry in &self.accounts.0 {
                    let account = &entry.selection;
                    if account.active(&chats).is_err() {
                        continue;
                    }
                    let mut active = vec![];
                    for key in &entry.slots {
                        let Some(slot) = self.slots.get(key) else {
                            continue;
                        };
                        if eligible.contains(slot.cwd.as_path())
                            && slot
                                .opened
                                .get()
                                .is_none_or(|id| matches!(account.bound(&chats, *id), Ok(true)))
                        {
                            active.push(*key);
                        }
                    }
                    if active.is_empty() && !entry.listed {
                        continue;
                    }
                    rows.push(json!({"accountId":entry.handle,"provider":account.provider(),"name":account.name(),
                        "slots":active,"rename":entry.rename,"revoke":entry.revoke}));
                }
                Ok(json!({"accounts":rows}))
            }
            Action::SelectCodex {
                slot,
                account_id,
                replay_only,
            }
            | Action::SelectClaude {
                slot,
                account_id,
                replay_only,
            } => {
                let entry = lookup(account_id)?;
                let provider = if matches!(cmd, Action::SelectCodex { .. }) {
                    Provider::Codex
                } else {
                    Provider::Claude
                };
                if entry.selection.provider() != provider || !entry.slots.contains(&slot) {
                    return Err(DENIED);
                }
                self.open_slot(store, slot, None, replay_only, Some(account_id))
            }
            Action::RenameCodex {
                account_id,
                ref name,
            }
            | Action::RenameClaude {
                account_id,
                ref name,
            } => {
                let entry = lookup(account_id)?;
                let provider = if matches!(cmd, Action::RenameCodex { .. }) {
                    Provider::Codex
                } else {
                    Provider::Claude
                };
                if !entry.rename || entry.selection.provider() != provider {
                    return Err(DENIED);
                }
                let chats = self.db.lock(UNAVAILABLE)?;
                entry.selection.rename(&chats, name).map_err(|_| {
                    (
                        "account_changed",
                        "Check the registered account and new name",
                    )
                })?;
                Ok(json!({"renamed":true}))
            }
            Action::RemoveCodex { account_id } | Action::RemoveClaude { account_id } => {
                let entry = lookup(account_id)?;
                let provider = if matches!(cmd, Action::RemoveCodex { .. }) {
                    Provider::Codex
                } else {
                    Provider::Claude
                };
                if !entry.revoke || entry.selection.provider() != provider {
                    return Err(DENIED);
                }
                let chats = self.db.lock(UNAVAILABLE)?;
                entry.selection.revoke(&chats).map_err(|_| DENIED)?;
                Ok(json!({"revoked":true}))
            }
        }
    }

    pub(super) fn require_account(&self, chats: &Chats, id: Uuid) -> Result<(), Fault> {
        if let Some((key, _)) = self
            .slots
            .iter()
            .find(|(_, slot)| slot.opened.get() == Some(&id))
            && !self.accounts.available(chats, *key, Some(id))
        {
            return Err(DENIED);
        }
        Ok(())
    }
}
