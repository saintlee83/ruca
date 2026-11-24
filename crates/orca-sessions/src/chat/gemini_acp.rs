//! Gemini accepts inline images via Agent Client Protocol over its own stdio.
use super::{Chats, Conversation, Provider, RESULT_LIMIT, Uuid, db_err, invalid};
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufWriter, Read, Write},
    process::ChildStdin,
    time::{Duration, Instant},
};

// A reloaded user-message notification can carry a previous 8 MiB image in base64.
const FRAME_LIMIT: usize = 12 * 1024 * 1024;

struct Peer<'a, R> {
    input: BufWriter<ChildStdin>,
    output: &'a mut R,
}
impl<R: BufRead> Peer<'_, R> {
    fn send(&mut self, value: &Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.input, value)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }
    fn request(
        &mut self,
        id: u8,
        method: &str,
        params: Value,
        mut notify: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Value> {
        let mut request = json!({"jsonrpc":"2.0","id":id,"method":method});
        request["params"] = params;
        self.send(&request)?;
        drop(request);
        let mut line = Vec::new();
        loop {
            line.clear();
            self.output
                .by_ref()
                .take((FRAME_LIMIT + 1) as u64)
                .read_until(b'\n', &mut line)?;
            if line.is_empty() {
                return Err(invalid(
                    "Gemini CLI ended before its ACP response. An image-capable Gemini CLI is required",
                ));
            }
            if line.len() > FRAME_LIMIT {
                return Err(invalid("Gemini ACP frame exceeds 12 MiB"));
            }
            let frame: Value = serde_json::from_slice(&line)?;
            if frame["jsonrpc"] != "2.0" {
                return Err(invalid("Invalid Gemini ACP frame"));
            }
            if let Some(method) = frame["method"].as_str() {
                if let Some(server_id) = frame.get("id") {
                    // A headless image turn cannot grant a new interactive permission or expose client tools.
                    let reply = if method == "session/request_permission" {
                        json!({"jsonrpc":"2.0","id":server_id,"result":{"outcome":{"outcome":"cancelled"}}})
                    } else {
                        json!({"jsonrpc":"2.0","id":server_id,"error":{"code":-32601,"message":"Unsupported client method"}})
                    };
                    self.send(&reply)?;
                } else if method == "session/update" {
                    notify(&frame["params"])?;
                }
            } else if frame["id"].as_u64() == Some(id.into()) {
                if let Some(error) = frame.get("error") {
                    return Err(io::Error::other(
                        error["message"]
                            .as_str()
                            .unwrap_or("Gemini ACP request failed"),
                    ));
                }
                return frame
                    .get("result")
                    .cloned()
                    .ok_or_else(|| invalid("Missing Gemini ACP result"));
            } else {
                return Err(invalid("Unexpected Gemini ACP response ID"));
            }
        }
    }
}

impl Chats {
    pub(super) fn gemini_image_turn(
        &self,
        chat: &Conversation,
        sid: Uuid,
        previous: Option<&str>,
        blocks: Vec<Value>,
        input: ChildStdin,
        output: &mut impl BufRead,
    ) -> io::Result<()> {
        let mut peer = Peer {
            input: BufWriter::new(input),
            output,
        };
        let init = peer.request(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
            |_| Ok(()),
        )?;
        let capabilities = &init["agentCapabilities"];
        if init["protocolVersion"] != 1 || capabilities["promptCapabilities"]["image"] != true {
            return Err(invalid(
                "The installed Gemini CLI does not support ACP image input",
            ));
        }
        let cwd = chat
            .cwd
            .to_str()
            .ok_or_else(|| invalid("Gemini ACP requires a UTF-8 workspace path"))?;
        let mut session = json!({"cwd":cwd,"mcpServers":[]});
        let thread = if let Some(previous) = previous {
            if capabilities["loadSession"] != true {
                return Err(invalid(
                    "The installed Gemini CLI cannot load the saved image conversation",
                ));
            }
            session["sessionId"] = previous.into();
            // Loading may replay old assistant messages. Only the new prompt contributes to this turn.
            peer.request(2, "session/load", session, |update| {
                check_session(update, previous)
            })?;
            previous.to_owned()
        } else {
            let new = peer.request(2, "session/new", session, |_| Ok(()))?;
            let thread = new["sessionId"]
                .as_str()
                .filter(|id| Provider::Gemini.valid_session(id))
                .ok_or_else(|| invalid("Invalid Gemini ACP session ID"))?;
            self.db
                .execute(
                    "UPDATE chats SET thread=? WHERE id=?",
                    params![thread, chat.id.to_string()],
                )
                .map_err(db_err)?;
            thread.to_owned()
        };
        let mut answer = String::new();
        let mut last_update: Option<Instant> = None;
        let store = |text: &str| {
            self.db
                .execute(
                    "UPDATE turns SET answer=? WHERE session=?",
                    params![text, sid.to_string()],
                )
                .map_err(db_err)
        };
        let mut prompt = json!({"sessionId":thread});
        prompt["prompt"] = Value::Array(blocks);
        let outcome = peer.request(3, "session/prompt", prompt, |event| {
            check_session(event, &thread)?;
            let update = &event["update"];
            if update["sessionUpdate"] == "agent_message_chunk"
                && update["content"]["type"] == "text"
            {
                let text = update["content"]["text"]
                    .as_str()
                    .ok_or_else(|| invalid("Invalid Gemini ACP text"))?;
                if answer.len() + text.len() > RESULT_LIMIT {
                    return Err(invalid("assistant response exceeds 1 MiB"));
                }
                answer.push_str(text);
                if last_update.is_none_or(|at| at.elapsed() >= Duration::from_millis(200)) {
                    store(&answer)?;
                    last_update = Some(Instant::now());
                }
            }
            Ok(())
        });
        store(&answer)?;
        let result = outcome?;
        if result["stopReason"] != "end_turn" {
            return Err(io::Error::other(format!(
                "Gemini image turn stopped: {}",
                result["stopReason"]
            )));
        }
        Ok(())
    }
}
fn check_session(update: &Value, thread: &str) -> io::Result<()> {
    if update["sessionId"] != thread {
        return Err(invalid("Gemini ACP event has a different session ID"));
    }
    Ok(())
}
