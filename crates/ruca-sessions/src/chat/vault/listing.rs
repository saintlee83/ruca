//! History rows from the owner's native chats and explicitly imported archives.
use super::{runtime_search::stamp, *};
use crate::chat::vault_titles::{display_text, display_title};
use rusqlite::named_params;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    limit: Option<usize>,
    #[serde(default)]
    unlimited: bool,
    after_fingerprint: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    scope_paths: Vec<String>,
    #[serde(default)]
    scope_only: bool,
    execution_host_id: Option<String>,
}

const LIST: &str = "
SELECT c.id,c.provider,coalesce(i.provider_id,c.thread,i.source_id,c.id),c.cwd,c.created,
       :updated AS updated,
       coalesce(:native_title,nullif(i.title,''),(SELECT title FROM bot_work WHERE chat=c.id),
              (SELECT name FROM bot_threads WHERE chat=c.id)),o.model,(i.chat IS NOT NULL OR EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=c.id
                    UNION ALL SELECT 1 FROM run_workers WHERE chat=c.id))
FROM chats c LEFT JOIN chat_imports i ON i.chat=c.id LEFT JOIN chat_options o ON o.chat=c.id
WHERE (:grants IS NULL OR c.id IN (SELECT value FROM json_each(:grants)))
  AND c.id NOT IN (SELECT chat FROM ended_unstarted_runs)
ORDER BY updated DESC,c.id";

impl Chats {
    /// Every provider session the store has, by agent and the agent's own ID, listed or not.
    pub fn provider_sessions(&self) -> io::Result<std::collections::HashSet<(String, String)>> {
        self.db
            .prepare(
                "SELECT provider,thread FROM chats WHERE thread IS NOT NULL
                 UNION SELECT c.provider,coalesce(i.provider_id,i.source_id)
                 FROM chat_imports i JOIN chats c ON c.id=i.chat",
            )
            .and_then(|mut known| {
                known
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .map_err(db_err)
    }

    /// The chat that has this session of an agent's own, the newest if there are more.
    pub fn chat_with_session(&self, agent: &str, session: &str) -> io::Result<Option<Uuid>> {
        let sql = "SELECT id FROM chats WHERE provider=? AND thread=? ORDER BY created DESC,id";
        let found: Option<String> = self
            .db
            .query_row(sql, [agent, session], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        found
            .map(|id| id.parse().map_err(io::Error::other))
            .transpose()
    }

    pub fn vault_list(&self, args: Value, grants: Option<&[Uuid]>) -> io::Result<Value> {
        Ok(self.vault_page(args, grants, None)?.0)
    }

    /// The owner's list, and how many chats its limit left out. With a `title`, only the chats
    /// that have these words in theirs, in any case of letters.
    pub fn vault_titled(&self, args: Value, title: Option<&str>) -> io::Result<(Value, u64)> {
        self.vault_page(args, None, title)
    }

    fn vault_page(
        &self,
        args: Value,
        grants: Option<&[Uuid]>,
        title: Option<&str>,
    ) -> io::Result<(Value, u64)> {
        let words = title.map(|title| title.trim().to_lowercase());
        let conditional = args.get("afterFingerprint").is_some();
        let req: Request =
            serde_json::from_value(args).map_err(|_| invalid("Invalid history list parameters"))?;
        let limit = req.limit.filter(|n| *n != 0).unwrap_or(1000);
        if (!req.unlimited && limit > 2000)
            || req.scope_paths.len() > 64
            || req
                .scope_paths
                .iter()
                .any(|s| s.is_empty() || s.encode_utf16().count() > 4096)
            || req.after_fingerprint.as_ref().is_some_and(|s| {
                s.len() != 64
                    || !s
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
        {
            return Err(invalid("Invalid history list limits or fingerprint"));
        }
        // A runtime label only identifies rows in the caller's view. It never selects another host.
        if let Some(host) = &req.execution_host_id {
            let suffix = host
                .strip_prefix("runtime:")
                .ok_or_else(|| invalid("Expected a runtime execution host"))?;
            if suffix.is_empty()
                || suffix.len() > 1024
                || suffix.contains('|')
                || percent_encoding::percent_decode_str(suffix)
                    .decode_utf8()
                    .is_err()
                || suffix.chars().any(char::is_control)
                || suffix.as_bytes().iter().enumerate().any(|(i, c)| {
                    *c == b'%'
                        && !suffix
                            .as_bytes()
                            .get(i + 1..i + 3)
                            .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
                })
            {
                return Err(invalid("Invalid runtime execution host"));
            }
        }
        let host = req.execution_host_id.as_deref().unwrap_or("local");
        let scopes = scope_directories(&req.scope_paths);
        let grants = grants.map(serde_json::to_string).transpose()?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let mut list = tx
            .prepare(&titles::select(&tx, &dated(LIST))?)
            .map_err(db_err)?;
        let mut candidates = list
            .query(named_params! {":grants":grants})
            .map_err(db_err)?;
        let mut details = tx
            .prepare(
                // The lengths are known without reading the texts.
                "SELECT coalesce(sum((octet_length(prompt)>0)+(octet_length(answer)>0)),0),
           (SELECT count(*) FROM chat_prompts WHERE chat=?1) FROM turns WHERE chat=?1",
            )
            .map_err(db_err)?;
        let mut first=tx.prepare("SELECT substr(prompt,1,65536) FROM turns WHERE chat=? AND prompt!='' ORDER BY number LIMIT 16").map_err(db_err)?;
        let mut recent=tx.prepare("SELECT substr(prompt,1,65536),substr(answer,1,65536),created FROM turns WHERE chat=? ORDER BY number DESC").map_err(db_err)?;
        let mut sessions = Vec::new();
        let mut outside = 0;
        let session_command = crate::own_programs::session_command().unwrap_or("ruca-session");
        let mut left_out = 0;
        while let Some(r) = candidates.next().map_err(db_err)? {
            let cwd = PathBuf::from(serde_json::from_slice::<OsString>(
                &r.get::<_, Vec<u8>>(3).map_err(db_err)?,
            )?);
            let inside = scopes.iter().any(|s| scope_path(&cwd).starts_with(s));
            if !inside && req.scope_only && !req.scope_paths.is_empty() {
                continue;
            }
            let full = !inside && !req.unlimited && outside >= limit;
            if full && words.is_none() {
                left_out += 1;
                continue;
            }
            let chat: String = r.get(0).map_err(db_err)?;
            let chat_id: Uuid = chat.parse().map_err(io::Error::other)?;
            let agent: String = r.get(1).map_err(db_err)?;
            let native: String = r.get(2).map_err(db_err)?;
            let created = stamp(r.get(4).map_err(db_err)?);
            let updated = stamp(r.get(5).map_err(db_err)?);
            let name = r
                .get::<_, Option<String>>(6)
                .map_err(db_err)?
                .as_deref()
                .and_then(display_title);
            let named = name.is_some();
            let title = match name {
                Some(name) => name,
                None => {
                    let mut prompts = first.query([&chat]).map_err(db_err)?;
                    let mut opening = None;
                    while let Some(row) = prompts.next().map_err(db_err)? {
                        opening = display_title(&row.get::<_, String>(0).map_err(db_err)?);
                        if opening.is_some() {
                            break;
                        }
                    }
                    opening.unwrap_or_else(|| native.clone())
                }
            };
            // As it is shown: a name can come from five places, and a message is cut and cleaned.
            if (words.as_ref()).is_some_and(|words| !title.to_lowercase().contains(words)) {
                continue;
            }
            if full {
                left_out += 1;
                continue;
            }
            outside += usize::from(!inside);
            let (messages, queued): (i64, i64) = details
                .query_row([&chat], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(db_err)?;
            let mut turns = recent.query([&chat]).map_err(db_err)?;
            let mut preview = Vec::new();
            let mut last_prompt = None;
            let mut clipped = false;
            'turns: while let Some(t) = turns.next().map_err(db_err)? {
                let time = stamp(t.get(2).map_err(db_err)?);
                for (column, role) in [(1, "assistant"), (0, "user")] {
                    let raw: String = t.get(column).map_err(db_err)?;
                    if let Some(text) = display_text(&raw, 220) {
                        if role == "user" && last_prompt.is_none() {
                            last_prompt = Some(text.clone());
                        }
                        if preview.len() == 5 {
                            clipped = true;
                            break 'turns;
                        }
                        preview.push(json!({"role":role,"text":text,"timestamp":time}));
                    }
                }
            }
            preview.reverse();
            let file = format!("ruca-session://chat/{chat_id}");
            let managed_or_imported: bool = r.get(8).map_err(db_err)?;
            let mut item = json!({"id":format!("{host}:{agent}:{native}:{file}"),"agent":agent,"executionHostId":host,
                "executionHostPlatform":match std::env::consts::OS {"macos"=>"darwin","windows"=>"win32",platform=>platform},
                "sessionId":native,"title":title,"cwd":cwd.to_str(),"branch":null,"model":r.get::<_,Option<String>>(7).map_err(db_err)?,
                "filePath":file,"codexHome":null,"createdAt":created,"updatedAt":updated,"modifiedAt":updated,
                "messageCount":messages,"queuedMessageCount":queued,"previewMessages":preview,"totalTokens":0,"subagentTranscriptCount":0,
                "subagent":null,"resumeCommand":if managed_or_imported{String::new()}else{format!("{session_command} chat send {chat_id}")}});
            if matches!(agent.as_str(), "codex" | "claude") {
                item["titleKind"] = if named { "named" } else { "fallback" }.into();
            }
            if clipped {
                item["previewMessagesTruncated"] = true.into();
            }
            if let Some(prompt) = last_prompt {
                item["lastUserPrompt"] = prompt.into();
            }
            sessions.push(item);
        }
        let mut result = json!({"sessions":sessions,"issues":[]});
        if conditional {
            let fingerprint = hex::encode(
                ring::digest::digest(&ring::digest::SHA256, &serde_json::to_vec(&result)?).as_ref(),
            );
            if !req.force && req.after_fingerprint.as_ref() == Some(&fingerprint) {
                result["sessions"] = json!([]);
                result["unchanged"] = true.into();
            }
            result["fingerprint"] = fingerprint.into();
        }
        result["scannedAt"] = stamp(now() as i64).into();
        Ok((result, left_out))
    }
}

#[cfg(test)]
mod tests;
