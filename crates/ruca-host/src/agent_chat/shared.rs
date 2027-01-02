//! Read only the personal chats already approved by their owner. Never use
//! agent.list or chat history here: those can inspect terminals or reconcile
//! an interrupted provider. MCP reports require an additional exact grant.
use super::*;
use ruca_sessions::chat::find::shared::{Message, Read};

fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => DENIED,
        io::ErrorKind::InvalidInput => INVALID,
        _ => UNAVAILABLE,
    }
}

impl Grants {
    pub(super) fn shared_chats(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if params != json!({}) {
            return Err(INVALID);
        }
        if self.searches.is_empty() && self.slots.is_empty() {
            return Err(DENIED);
        }
        // There are at most 128 selected chats and slots in total. Check a
        // distinct workspace once even when all 128 are from the same repo.
        let mut groups = BTreeMap::new();
        for id in self.shared_ids() {
            if let Ok(target) = self.native_target(id) {
                groups
                    .entry(target.workspace())
                    .or_insert_with(Vec::new)
                    .push((id, target));
            }
        }
        let mut held = Vec::new();
        let mut selected = Vec::new();
        for scope in &self.scopes {
            let Some(group) = groups.remove(scope.share.session_cwd.as_path()) else {
                continue;
            };
            let Ok(guard) = scope.hold_registration(store) else {
                continue;
            };
            if scope.active(store).is_err() {
                continue;
            }
            held.push(guard);
            let worktree = crate::agents::workspace_id(&scope.share);
            let chats = self.db.lock(UNAVAILABLE)?;
            for (id, target) in group {
                if self.require_account(&chats, id).is_err() {
                    continue;
                }
                match target.shared_snapshot(&chats, Read::Summary) {
                    Ok(mut row) => {
                        row.value["worktreeId"] = json!(worktree);
                        selected.push((id, target, scope, row));
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                        ) => {}
                    Err(_) => return Err(UNAVAILABLE),
                }
            }
        }
        // Discard just the revoked entries. No fallback to a different
        // conversation, terminal, import, or workspace-wide inventory.
        let chats = self.db.lock(UNAVAILABLE)?;
        let mut checked = BTreeMap::new();
        let mut rows = Vec::new();
        for (id, target, scope, row) in selected {
            if *checked
                .entry(target.workspace())
                .or_insert_with(|| crate::files::check_root(&scope.share).is_ok())
                && self.require_account(&chats, id).is_ok()
                && target.confirm_snapshot(&chats, &row).is_ok()
            {
                rows.push(row.value);
            }
        }
        rows.sort_by_key(|r| {
            std::cmp::Reverse((r["latest"]["turn"].as_u64(), r["createdMs"].as_u64()))
        });
        Ok(json!({"chats":rows}))
    }

    pub(super) fn shared_read(
        &self,
        store: &Store,
        id: Uuid,
        command: Command,
    ) -> Result<Value, Fault> {
        let result = self.read_current(store, id, command);
        if result.is_err() {
            self.shared_messages.clear();
        }
        result
    }

    fn read_current(&self, store: &Store, id: Uuid, command: Command) -> Result<Value, Fault> {
        let target = self.native_target(id).map_err(fault)?;
        let read = match &command {
            HandoffStatus {} => Read::Status,
            McpStatus { .. } if self.mcp_status.contains(&id) => Read::Servers,
            ReadTurn {
                turn,
                part,
                version,
                content_version,
                offset,
            } => Read::Message(Message {
                turn: *turn,
                answer: matches!(part, Part::Answer),
                version,
                content_version: content_version.as_deref(),
                offset: *offset,
            }),
            _ => return Err(DENIED),
        };
        let scope = self
            .scopes
            .iter()
            .find(|s| s.share.session_cwd == target.workspace())
            .ok_or(DENIED)?;
        let _guard = scope.hold_registration(store).map_err(|_| DENIED)?;
        scope.active(store)?;
        let snapshot = {
            let chats = self.db.lock(UNAVAILABLE)?;
            self.require_account(&chats, id)?;
            self.shared_messages
                .snapshot(target, &chats, read)
                .map_err(fault)?
        };
        // Reopen the path check and reject a different owner, workspace,
        // account, context or original worker before releasing any text.
        let chats = self.db.lock(UNAVAILABLE)?;
        self.require_account(&chats, id)?;
        target.confirm_snapshot(&chats, &snapshot).map_err(fault)?;
        crate::files::check_root(&scope.share)?;
        self.shared_messages.remember(&snapshot);
        let mut row = snapshot.value;
        row["worktreeId"] = json!(crate::agents::workspace_id(&scope.share));
        if matches!(read, Read::Status) {
            // Ownership of the journal is independent of process liveness.
            // Ruca never transfers this record to a different provider.
            row["owner"] = json!("native");
            row["direction"] = Value::Null;
            row["phase"] = json!("idle");
            row["stage"] = Value::Null;
            row["operationId"] = Value::Null;
            row["mcpStatus"] = json!(self.mcp_status.contains(&id));
            row["canSkipAsyncQuestions"] = json!(self.async_questions.contains_key(&id));
        }
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use ruca_workspace::ProjectKind;

    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        options: ChatOptions,
    }

    #[test]
    fn async_questions_require_a_separately_shared_personal_codex_chat() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("profile");
        let work = tmp.path().join("work");
        std::fs::create_dir(&work)?;
        let store = Store::new(home.clone());
        store.add_as(&work, ProjectKind::Folder)?;
        let chats = ruca_sessions::Store::at(&home)?.chats()?;
        let codex = chats.create(&work, Provider::Codex)?.to_string();
        let other = chats.create(&work, Provider::Codex)?.to_string();
        let claude = chats.create(&work, Provider::Claude)?.to_string();
        let shares = Shares(vec![]);
        let open = |args: &[&str]| -> Result<Option<Grants>> {
            let options =
                Args::try_parse_from(std::iter::once("host").chain(args.iter().copied()))?.options;
            Grants::open(&store, options, &[], &[], [&shares; 4])
        };
        let share = "--share-agent-chat";
        let allow = "--allow-skip-async-questions";
        assert!(open(&[allow, &codex]).is_err());
        assert!(open(&[share, &codex, allow, &other]).is_err());
        assert!(open(&[share, &claude, allow, &claude]).is_err());
        assert!(open(&[share, &codex, allow, &codex, allow, &codex]).is_err());
        let ordinary = open(&[share, &codex])?.unwrap();
        let permitted = open(&[share, &codex, allow, &codex])?.unwrap();
        for cap in [
            ruca_remote::agent_chat::ASYNC_QUESTIONS,
            ruca_remote::agent_chat::SKIP_ASYNC_QUESTIONS,
        ] {
            assert!(!ordinary.capabilities().contains(&json!(cap)));
            assert!(permitted.capabilities().contains(&json!(cap)));
        }
        let db = rusqlite::Connection::open(home.join("sessions/chats.sqlite3"))?;
        db.execute(
            "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'codex','external')",
            [&other],
        )?;
        assert!(open(&[share, &other, allow, &other]).is_err());
        Ok(())
    }

    #[test]
    fn mcp_reports_need_a_second_approval_for_the_same_supported_native_chat() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("profile");
        let folder = tmp.path().join("work");
        std::fs::create_dir(&folder)?;
        let store = Store::new(home.clone());
        store.add_as(&folder, ProjectKind::Folder)?;
        let chats = ruca_sessions::Store::at(&home)?.chats()?;
        let allowed = chats.create(&folder, Provider::Claude)?.to_string();
        let unsupported = chats.create(&folder, Provider::Gemini)?.to_string();
        let shares = Shares(vec![]);
        let open = |args: &[&str]| -> Result<Option<Grants>> {
            let options =
                Args::try_parse_from(std::iter::once("host").chain(args.iter().copied()))?.options;
            Grants::open(&store, options, &[], &[], [&shares; 4])
        };
        let share = "--share-agent-chat";
        let mcp = "--share-chat-mcp-status";
        assert!(open(&[mcp, &allowed]).is_err());
        assert!(open(&[share, &unsupported, mcp, &allowed]).is_err());
        assert!(open(&[share, &unsupported, mcp, &unsupported]).is_err());
        assert!(open(&[share, &allowed, mcp, &allowed, mcp, &allowed]).is_err());
        let ordinary = open(&[share, &allowed])?.unwrap();
        let caps = ordinary.capabilities();
        assert!(caps.contains(&json!(ruca_remote::agent_chat::HANDOFF)));
        assert!(caps.contains(&json!(ruca_remote::agent_chat::SHARED)));
        assert!(!caps.contains(&json!(ruca_remote::agent_chat::MCP_STATUS)));
        let approved = open(&[share, &allowed, mcp, &allowed])?.unwrap();
        assert!(
            approved
                .capabilities()
                .contains(&json!(ruca_remote::agent_chat::MCP_STATUS))
        );
        Ok(())
    }

    #[test]
    fn a_full_page_shares_only_the_current_chats_without_visiting_their_messages() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join("profile");
        let work = tmp.path().join("work");
        std::fs::create_dir(&work)?;
        let store = Store::new(profile.clone());
        store.add_as(&work, ProjectKind::Folder)?;
        let chats = ruca_sessions::Store::at(&profile)?.chats()?;
        let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
        let mut args = vec!["host".to_string()];
        for _ in 0..128 {
            let id = chats.create(&work, Provider::Claude)?;
            args.extend(["--share-agent-chat".to_owned(), id.to_string()]);
        }
        let opts = Args::try_parse_from(args.clone())?.options;
        let shares = Shares(vec![]);
        let grants = Grants::open(&store, opts, &[], &[], [&shares; 4])?.unwrap();
        let last = args.last().unwrap();
        // A list reads the indexed owner and latest state. It never decodes
        // arbitrary provider events or pulls in a large message.
        db.execute(
            "INSERT INTO turns(chat,session,state,created,prompt,answer,steps)
            VALUES(?,?,'completed',1,'private request',hex(zeroblob(524288)),'invalid json')",
            [last, &Uuid::new_v4().to_string()],
        )?;
        let list = || grants.shared_chats(&store, json!({})).unwrap();
        let first = list();
        assert_eq!(first["chats"].as_array().unwrap().len(), 128);
        assert_eq!(first["chats"][0]["sessionId"], *last);
        assert!(!first.to_string().contains("private"));
        db.execute("UPDATE chats SET created=created+1 WHERE id=?", [last])?;
        let rest = list();
        assert_eq!(rest["chats"].as_array().unwrap().len(), 127);
        assert!(!rest.to_string().contains(last));
        args.extend([
            "--share-agent-chat".to_owned(),
            chats.create(&work, Provider::Claude)?.to_string(),
        ]);
        let over = Args::try_parse_from(args)?.options;
        assert!(Grants::open(&store, over, &[], &[], [&shares; 4]).is_err());
        Ok(())
    }
}
