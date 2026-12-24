//! What an MCP server asks for through Claude: the control request `elicitation`. The cards and
//! their answers are those of [`form`]; only the names of the fields differ from MCP's.
use super::*;

pub(super) fn asked(request: &Value) -> bool {
    request["subtype"] == "elicitation"
}

pub(super) fn read(request: &Value) -> Result<Wants, &'static str> {
    let params = json!({"mode":request["mode"],"message":request["message"],
        "url":request["url"],"completed":request["completed"],
        "requestedSchema":request["requested_schema"],"propertyOrder":request["property_order"]});
    form::read(&request["mcp_server_name"], &params)
}

pub(super) fn refusal() -> Value {
    json!({"action":"decline"})
}

pub(super) fn decision(request: &Value, answer: &Answer) -> Value {
    let wants = read(request).ok();
    let Some(wants) = wants.filter(|wants| wants.said(answer).is_some()) else {
        return refusal();
    };
    let mut reply = form::reply(&wants, answer);
    if let Some(reply) = reply.as_object_mut() {
        // Claude takes a reply whose content is null for a `cancel`.
        reply.retain(|_, value| !value.is_null());
    }
    reply
}

/// A page the user went to, whose server can still say that it is done.
pub(super) struct Opened {
    item: Uuid,
    request: Value,
}

impl Desk {
    pub(super) fn keep_opened(&mut self, asked: &Waiting, decision: &Value) {
        let request = &asked.frame["request"];
        if asked_page(request) && decision["action"] == "accept" {
            self.opened.push(Opened {
                item: asked.item,
                request: request.clone(),
            });
        }
    }

    /// `notice` is Claude's `elicitation_complete`. It ends no request: one that waits still needs
    /// the user's answer, and the server's word alone is no yes.
    pub(super) fn page_done(&mut self, chats: &Chats, notice: &Value) {
        let done = |request: &Value| {
            asked_page(request)
                && text(&notice["elicitation_id"]).is_some()
                && ["mcp_server_name", "elicitation_id"]
                    .iter()
                    .all(|key| request[key] == notice[key])
        };
        for asked in &mut self.waiting {
            let mut request = asked.frame["request"].clone();
            if done(&request) {
                request["completed"] = true.into();
                // The answer counts only for the request as the database has it.
                if chats.page_done(asked.item, Some(&request)).unwrap_or(false) {
                    asked.frame["request"] = request;
                }
            }
        }
        for page in self.opened.extract_if(.., |page| done(&page.request)) {
            let _ = chats.page_done(page.item, None);
        }
    }
}

fn asked_page(request: &Value) -> bool {
    asked(request) && request["mode"] == "url"
}

impl Chats {
    /// With the `request` as it reads from now on, if it still waits.
    fn page_done(&self, item: Uuid, request: Option<&Value>) -> io::Result<bool> {
        let item = item.to_string();
        let changed = match request {
            Some(request) => self.db.execute(
                "UPDATE chat_asks SET request=? WHERE item=? AND state='pending'",
                params![request.to_string(), item],
            ),
            None => self.db.execute(
                "UPDATE chat_asks SET said=said||' · The server says it is done' WHERE item=?",
                [item],
            ),
        };
        Ok(changed.map_err(db_err)? == 1)
    }
}

#[cfg(test)]
mod tests;
