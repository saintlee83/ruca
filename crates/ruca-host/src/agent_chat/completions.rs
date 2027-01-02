//! A connection follows only the native chats already shared at subscription
//! time. Approval-only and question-only grants cannot open this feed.
use super::*;
use ruca_sessions::chat::find::completions::{Completion, Cursor};
use ruca_workspace::ProjectKind;
use std::collections::VecDeque;

pub(crate) struct Completions {
    pub(crate) selected: Option<Uuid>,
    ids: Vec<Uuid>,
    cursor: Cursor,
    queued: VecDeque<Completion>,
    ready: bool,
}

fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        io::ErrorKind::WouldBlock => (
            "subscription_lagged",
            "Too many turns changed. Read history and start a new watch.",
        ),
        _ => UNAVAILABLE,
    }
}

impl Grants {
    pub(super) fn has_completions(&self) -> bool {
        !self.searches.is_empty() || self.opened().any(|id| self.native_target(*id).is_ok())
    }

    pub(crate) fn completions(&self, params: &Value) -> Result<Completions, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        if fields
            .keys()
            .any(|k| !matches!(k.as_str(), "sessionId" | "includePrompts" | "ready"))
            || fields.get("includePrompts").is_some_and(|v| v != false)
            || fields.get("ready").is_some_and(|v| !v.is_boolean())
        {
            return Err(INVALID);
        }
        let selected = fields
            .get("sessionId")
            .map(|id| {
                id.as_str()
                    .and_then(|s| s.parse::<Uuid>().ok())
                    .filter(|id| !id.is_nil())
                    .ok_or(INVALID)
            })
            .transpose()?;
        let ids: Vec<_> = self
            .shared_ids()
            .into_iter()
            .filter(|id| selected.is_none_or(|n| n == *id) && self.native_target(*id).is_ok())
            .collect();
        if ids.is_empty() {
            return Err(DENIED);
        }
        Ok(Completions {
            selected,
            ids,
            cursor: Cursor::default(),
            queued: VecDeque::new(),
            ready: params["ready"] == true,
        })
    }

    fn completion_scope(&self, id: Uuid) -> Result<(&find::Target, &Grant), Fault> {
        let target = self.native_target(id).map_err(|_| DENIED)?;
        let scope = self
            .scopes
            .iter()
            .find(|s| s.share.session_cwd == target.workspace())
            .ok_or(DENIED)?;
        Ok((target, scope))
    }

    fn poll_completions(
        &self,
        store: &Store,
        ids: &[Uuid],
        cursor: &mut Cursor,
    ) -> Result<Vec<Completion>, Fault> {
        let mut targets = Vec::with_capacity(ids.len());
        let mut active = BTreeSet::new();
        let mut holds = vec![];
        // Verify each distinct checkout once, outside the chat database lock.
        for &id in ids {
            let (target, scope) = self.completion_scope(id)?;
            if active.insert(target.workspace()) {
                holds.push(scope.hold_registration(store).map_err(|_| DENIED)?);
                scope.active(store)?;
            }
            targets.push(target);
        }
        let chats = self.db.lock(UNAVAILABLE)?;
        for &id in ids {
            self.require_account(&chats, id)?;
        }
        cursor.poll(&chats, &targets).map_err(fault)
    }

    pub(crate) fn completion(&self, store: &Store, edge: Completion) -> Result<Value, Fault> {
        let (target, scope) = self.completion_scope(edge.chat)?;
        let _hold = scope.hold_registration(store).map_err(|_| DENIED)?;
        scope.active(store)?;
        let chats = self.db.lock(UNAVAILABLE)?;
        self.require_account(&chats, edge.chat)?;
        edge.validate(&chats, target).map_err(fault)?;
        let kind = match scope.project.kind {
            ProjectKind::Git => "git-worktree",
            ProjectKind::Folder => "folder",
        };
        // The public turn number matches history. Never send the PTY ID,
        // a provider thread, a local path, a message or failure text.
        Ok(json!({"type":"completion","completion":{
            "scope":{"executionHostId":"local","wslDistro":null,
                     "workspaceId":crate::agents::workspace_id(&scope.share),"workspaceKind":kind},
            "sessionId":edge.chat,"turnId":edge.number.to_string(),
            "outcome":edge.outcome,"completedAt":edge.finished_ms
        }}))
    }
}

pub(crate) enum TurnNotice {
    Ready,
    Finished(Completion),
}

impl Completions {
    // Drain a burst before polling again. Do not coalesce distinct turns, or
    // queue a ready-to-send result while waiting for the previous one to leave.
    pub(crate) fn next(
        &mut self,
        grants: &Grants,
        store: &Store,
    ) -> Result<Option<TurnNotice>, Fault> {
        if self.queued.is_empty() {
            self.queued = grants
                .poll_completions(store, &self.ids, &mut self.cursor)?
                .into();
            if std::mem::take(&mut self.ready) {
                return Ok(Some(TurnNotice::Ready));
            }
        }
        Ok(self.queued.pop_front().map(TurnNotice::Finished))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        options: ChatOptions,
    }

    #[test]
    fn a_completion_waiting_for_the_socket_cannot_survive_a_replaced_account() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("profile");
        let work = tmp.path().join("work");
        std::fs::create_dir(&work)?;
        let store = Store::new(profile.clone());
        store.add_as(&work, ProjectKind::Folder)?;
        let chats = ruca_sessions::Store::at(&profile)?.chats()?;
        chats.add_account(Provider::Codex, "Original", None)?;
        let id = chats.create_with_account(&work, Provider::Codex, Some("Original"))?;
        let opts = Args::try_parse_from(["host", "--share-agent-chat", &id.to_string()])?.options;
        let shares = Shares(vec![]);
        let grants = Grants::open(&store, opts, &[], &[], [&shares; 4])?.unwrap();
        let mut watch = grants.completions(&json!({"sessionId":id})).unwrap();
        assert!(watch.next(&grants, &store).unwrap().is_none());
        let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
        db.execute(
            "INSERT INTO turns(chat,session,state,prompt,answer,error,created,finished)
             VALUES(?,?,'completed','','','',1,2)",
            [id.to_string(), Uuid::new_v4().to_string()],
        )?;
        let Some(TurnNotice::Finished(edge)) = watch.next(&grants, &store).unwrap() else {
            panic!("missing queued completion")
        };
        chats.remove_account(Provider::Codex, "Original")?;
        chats.add_account(Provider::Codex, "Original", None)?;
        assert_eq!(grants.completion(&store, edge).unwrap_err(), DENIED);
        Ok(())
    }
}
