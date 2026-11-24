//! Scope browser input to a writable terminal listed by the current authenticated runtime.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Terminals {
    worktree: String,
    entries: BTreeMap<String, Grant>,
}
struct Grant {
    incarnation: String,
    writable: bool,
}
pub(super) enum Operation {
    List(String),
    Read(String),
    Send {
        handle: String,
        request_id: String,
        bytes: usize,
    },
}

fn identifier(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .ok_or("Invalid terminal identifier.")
}
fn operation_id(value: &Value) -> Result<String> {
    let id = value.as_str().ok_or("Missing terminal input receipt.")?;
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    {
        return Err("Invalid terminal input receipt.");
    }
    Ok(id.to_owned())
}
impl Terminals {
    pub(super) fn command(&mut self, input: &str) -> Result<(Operation, &'static str, Value)> {
        let p: Value = serde_json::from_str(input).map_err(|_| "Invalid terminal action.")?;
        let worktree = p["worktree"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 8192)
            .ok_or("Select a worktree.")?;
        if p["action"] == "list" {
            self.entries.clear();
            self.worktree.clear();
            return Ok((
                Operation::List(worktree.to_string()),
                "terminal.list",
                json!({"worktree":worktree,"limit":200,"includePreview":false}),
            ));
        }
        let handle = identifier(&p["terminal"])?;
        let grant = self
            .entries
            .get(handle)
            .filter(|_| self.worktree == worktree)
            .ok_or("Select a terminal listed for this worktree.")?;
        match p["action"].as_str() {
            Some("read") => {
                let mut params = json!({"worktree":worktree,"terminal":handle,"expectedIncarnationId":grant.incarnation,"limit":120});
                if p["screen"].as_bool().unwrap_or(false) {
                    params["screen"] = json!(true)
                }
                Ok((Operation::Read(handle.to_string()), "terminal.read", params))
            }
            Some("send") => {
                if !grant.writable {
                    return Err("This terminal is read-only.");
                }
                let text = p["text"].as_str().ok_or("Enter terminal text.")?;
                let enter = p["enter"].as_bool().ok_or("Choose an input mode.")?;
                let bytes = text.len() + usize::from(enter);
                if bytes == 0 || bytes > 4096 || text.chars().any(char::is_control) {
                    return Err("Use a single line of terminal input up to 4096 bytes.");
                }
                let request_id = operation_id(&p["requestId"])?;
                Ok((
                    Operation::Send {
                        handle: handle.to_string(),
                        request_id,
                        bytes,
                    },
                    "terminal.send",
                    json!({"terminal":handle,"expectedIncarnationId":grant.incarnation,"text":text,"enter":enter}),
                ))
            }
            _ => Err("Unknown terminal action."),
        }
    }

    pub(super) fn reply(&mut self, op: Operation, reply: &Value) -> Result<Value> {
        if reply["ok"] != true {
            let code = reply["error"]["code"].as_str().unwrap_or("");
            let uncertain = code == "terminal_delivery_unconfirmed";
            if matches!(
                code,
                "forbidden"
                    | "not_authorized"
                    | "terminal_not_writable"
                    | "permission_denied"
                    | "unauthorized"
            ) && let Operation::Send { ref handle, .. } = op
                && let Some(grant) = self.entries.get_mut(handle)
            {
                grant.writable = false
            }
            let writable = match &op {
                Operation::Send { handle, .. } => {
                    self.entries.get(handle).is_some_and(|g| g.writable)
                }
                _ => false,
            };
            return Ok(
                json!({"message":reply["error"]["message"].as_str().unwrap_or("Terminal access declined."),
                "retry":uncertain,"writable":writable}),
            );
        }
        let data = &reply["result"];
        match op {
            Operation::List(worktree) => {
                let entries = data["terminals"]
                    .as_array()
                    .filter(|a| a.len() <= 200)
                    .ok_or(BAD_FRAME)?;
                let mut rows = Vec::new();
                let mut grants = BTreeMap::new();
                for t in entries {
                    if t["worktreePath"] != worktree && t["worktreeId"] != worktree {
                        return Err(BAD_FRAME);
                    }
                    let handle = identifier(&t["handle"])?;
                    let incarnation = identifier(&t["incarnationId"])?;
                    let writable = t["connected"] == true && t["writable"] == true;
                    if grants
                        .insert(
                            handle.to_owned(),
                            Grant {
                                incarnation: incarnation.to_string(),
                                writable,
                            },
                        )
                        .is_some()
                    {
                        return Err(BAD_FRAME);
                    }
                    let title = t["title"]
                        .as_str()
                        .unwrap_or("Terminal")
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(128)
                        .collect::<String>();
                    rows.push(json!({"handle":handle,"title":title,"writable":writable,"connected":t["connected"]==true}));
                }
                self.worktree = worktree;
                self.entries = grants;
                Ok(
                    json!({"entries":rows,"truncated":data["truncated"]==true,"total":data["totalCount"]}),
                )
            }
            Operation::Read(handle) => {
                let t = &data["terminal"];
                if t["handle"] != handle {
                    return Err(BAD_FRAME);
                }
                let tail = t["tail"]
                    .as_array()
                    .filter(|a| a.len() <= 120)
                    .ok_or(BAD_FRAME)?;
                let mut size = 0;
                for line in tail {
                    size += line.as_str().ok_or(BAD_FRAME)?.len();
                }
                if size > 256 * 1024 {
                    return Err(BAD_FRAME);
                }
                let running = t["status"] == "running";
                let grant = self.entries.get_mut(&handle).ok_or(BAD_FRAME)?;
                grant.writable &= running;
                Ok(
                    json!({"tail":tail,"running":running,"writable":grant.writable,"limited":t["limited"]==true||t["truncated"]==true,"source":t["source"]}),
                )
            }
            Operation::Send { handle, bytes, .. } => {
                let r = &data["send"];
                if r["handle"] != handle
                    || r["accepted"] != true
                    || r["bytesWritten"].as_u64() != Some(bytes as u64)
                {
                    return Err(BAD_FRAME);
                }
                Ok(json!({"accepted":true}))
            }
        }
    }
}
