//! agent.send and agent.wait require an explicitly controlled independent
//! native chat. A read grant or a creation slot does not authorize either.
use super::{Chats, DENIED, Fault, Grants, INVALID, Store, UNAVAILABLE, Uuid};
use ruca_sessions::chat::agent_delivery::Access;
use serde_json::Value;
use std::io;

fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        io::ErrorKind::AlreadyExists => (
            "request_conflict",
            "This request ID already identifies another message",
        ),
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::WouldBlock => (
            "agent_busy",
            "Close the linked CLI or check the agent queue",
        ),
        _ => UNAVAILABLE,
    }
}

impl Grants {
    pub(crate) fn has_agent_delivery(&self) -> bool {
        self.control.iter().any(|id| self.searches.contains_key(id))
    }

    fn with_control(
        &self,
        store: &Store,
        chats: &Chats,
        runtime: &str,
        chat: Uuid,
        call: impl FnOnce(Access<'_>) -> Result<Value, Fault>,
    ) -> Result<Value, Fault> {
        if !self.control.contains(&chat) {
            return Err(DENIED);
        }
        let target = self.searches.get(&chat).ok_or(DENIED)?;
        target.validate(chats).map_err(|_| DENIED)?;
        self.require_account(chats, chat)?;
        let info = chats.info(chat).map_err(|_| DENIED)?;
        let scope = self
            .scopes
            .iter()
            .find(|s| s.share.session_cwd == info.cwd)
            .ok_or(DENIED)?;
        let _guard = scope.hold_registration(store).map_err(|_| DENIED)?;
        scope.active(store)?;
        let registration = store
            .repo_settings_registration(&scope.project)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        call(Access {
            chat,
            target,
            runtime,
            registration: &registration,
        })
    }

    pub(crate) fn send_agent_message(
        &self,
        store: &Store,
        runtime: &str,
        chat: Uuid,
        request: Uuid,
        text: &str,
    ) -> Result<Value, Fault> {
        let chats = self.db.lock(UNAVAILABLE)?;
        self.with_control(store, &chats, runtime, chat, |access| {
            let worker = self.worker.as_ref().ok_or(DENIED)?.check()?;
            chats
                .send_agent_message(access, request, text, worker)
                .map_err(fault)
        })
    }

    // No DB lock or worktree registration guard survives a polling interval.
    pub(crate) fn observe_agent_send(
        &self,
        store: &Store,
        runtime: &str,
        request: Uuid,
    ) -> Result<Value, Fault> {
        let chats = self.db.lock(UNAVAILABLE)?;
        let chat = chats.agent_send_chat(runtime, request).map_err(fault)?;
        self.with_control(store, &chats, runtime, chat, |access| {
            chats.observe_agent_send(access, request).map_err(fault)
        })
    }
}
