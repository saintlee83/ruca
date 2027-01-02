//! A status report for the current turn, not a probe of servers or users.
//! The query does not return even a scrubbed name, source or failure text.
use super::*;

impl Target {
    pub(super) fn saved_servers(
        &self,
        chats: &Chats,
        head: &Head,
        result: &mut Value,
    ) -> io::Result<()> {
        if !matches!(self.provider, Provider::Codex | Provider::Claude) {
            return Err(denied());
        }
        let mut servers = Vec::new();
        let mut reported = false;
        if let Some((_, session, _)) = &head.latest
            && chats
                .db
                .table_exists(None, "chat_mcp_servers")
                .map_err(db_err)?
        {
            let count: Option<usize> = chats
                .db
                .query_row(
                    "SELECT CASE WHEN octet_length(servers)<=1048576 AND json_type(servers)='array'
                THEN json_array_length(servers) END FROM chat_mcp_servers WHERE chat=? AND turn=?",
                    params![self.id.to_string(), session],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if let Some(count) = count {
                if count > 256 {
                    return Err(denied());
                }
                let mut statement = chats
                    .db
                    .prepare_cached(
                        "SELECT json_extract(s.value,'$.status')
                     FROM chat_mcp_servers m, json_each(m.servers) s
                     WHERE m.chat=? AND m.turn=? AND s.type='object' ORDER BY s.key",
                    )
                    .map_err(db_err)?;
                let mut rows = statement
                    .query(params![self.id.to_string(), session])
                    .map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    let status = row
                        .get_ref(0)
                        .map_err(db_err)?
                        .as_str()
                        .map_err(io::Error::other)?;
                    let state = match status {
                        "Connected" => "connected",
                        "Connecting" => "pending",
                        "NeedsSignIn" => "needs-auth",
                        "Failed" => "failed",
                        "Disabled" => "disabled",
                        _ => "unreported",
                    };
                    servers.push(json!({
                        "name":format!("Server {}",servers.len()+1),"status":state,"used":status=="Used",
                        "source":null,"error":null,"toolCount":null,
                        "canSignIn":false,"canReconnect":false,"canToggle":false
                    }));
                }
                if servers.len() != count {
                    return Err(denied());
                }
                reported = true;
            }
        }
        result["status"] = json!("ok");
        result["runtimeChecked"] = json!(false);
        result["reported"] = json!(reported);
        result["servers"] = Value::Array(servers);
        Ok(())
    }
}
