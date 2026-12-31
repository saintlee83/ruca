//! Read a continuation excerpt from a reviewed native chat. Keep the
//! original request and the most recent exchanges. No transcript file,
//! tool arguments, attachment bytes or provider diagnostics are needed.
use super::{
    Chats, MAX_SEQUENCE, SETTLED, Target, Value, db_err, invalid, io, json, mentions, params,
};
use ring::digest::{SHA256, digest};
use rusqlite::OptionalExtension;

const MESSAGE: usize = 8 * 1024;
const BUDGET: usize = 64 * 1024;
const SHORTENED: &str = "\n[… middle omitted …]\n";

fn excerpt(text: &str, truncated: &mut bool) -> String {
    if text.len() <= MESSAGE {
        return text.to_owned();
    }
    *truncated = true;
    let keep = (MESSAGE - SHORTENED.len()) / 2;
    let head = &text[..text.floor_char_boundary(keep)];
    let tail = &text[text.ceil_char_boundary(text.len() - keep)..];
    format!("{head}{SHORTENED}{tail}")
}

impl Target {
    /// Bind a cursor to the actual latest turn and its lifecycle. Completion
    /// changes the text without changing the turn number, and a rewind can
    /// reuse a number with a different worker.
    pub(super) fn position(&self, chats: &Chats) -> io::Result<(u64, String, u64)> {
        let floor = self.boundary(chats)?;
        let latest: Option<(u64, String, String)> = chats
            .db
            .query_row(
                "SELECT number,session,state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [self.id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let epoch = hex::encode(digest(
            &SHA256,
            &serde_json::to_vec(&(self.id, floor, &latest))?,
        ));
        Ok((floor, epoch, latest.map_or(0, |row| row.0)))
    }

    pub fn continuation_cursor(&self, chats: &Chats) -> io::Result<Value> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        self.validate(chats)?;
        let (_, epoch, sequence) = self.position(chats)?;
        tx.commit().map_err(db_err)?;
        Ok(json!({"epoch":epoch,"sequence":sequence}))
    }

    pub fn continuation_context(
        &self,
        chats: &Chats,
        epoch: &str,
        sequence: u64,
    ) -> io::Result<Value> {
        if sequence > MAX_SEQUENCE
            || epoch.is_empty()
            || epoch.len() > 128
            || epoch.chars().any(char::is_control)
        {
            return Err(invalid("Choose a conversation cursor"));
        }
        let superseded = || json!({"status":"superseded"});
        let id = self.id.to_string();
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        self.validate(chats)?;
        let (floor, version, latest) = self.position(chats)?;
        if version != epoch || latest != sequence {
            return Ok(superseded());
        }
        let mut truncated = false;
        let first: Option<(u64, String)> = tx
            .query_row(
                &format!(
                    "SELECT number,prompt FROM turns
                WHERE chat=? AND number>? AND {SETTLED} ORDER BY number LIMIT 1"
                ),
                params![id, floor],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let mut chunks = Vec::new();
        let mut remaining = BUDGET;
        if let Some((start, prompt)) = first {
            // Strip generated mention commands and attachment paths before
            // shortening text. A partial suffix would no longer parse.
            let original = format!(
                "[user] {}",
                excerpt(&mentions::shown(&prompt), &mut truncated)
            );
            remaining -= original.len();
            let mut query = tx
                .prepare(&format!(
                    "SELECT number,prompt,answer FROM turns
                    WHERE chat=? AND number>? AND {SETTLED} ORDER BY number DESC LIMIT 21"
                ))
                .map_err(db_err)?;
            let mut rows = query.query(params![id, floor]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                if chunks.len() == 20 {
                    truncated = true;
                    break;
                }
                let turn: u64 = row.get(0).map_err(db_err)?;
                let mut text = String::new();
                if turn != start {
                    let prompt: String = row.get(1).map_err(db_err)?;
                    text = format!(
                        "[user] {}",
                        excerpt(&mentions::shown(&prompt), &mut truncated)
                    );
                }
                let answer = row
                    .get_ref(2)
                    .map_err(db_err)?
                    .as_str()
                    .map_err(io::Error::other)?;
                if !answer.is_empty() {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str("[assistant] ");
                    text.push_str(&excerpt(answer, &mut truncated));
                }
                if text.len() + 2 > remaining {
                    truncated = true;
                    break;
                }
                if !text.is_empty() {
                    remaining -= text.len() + 2;
                    chunks.push(text);
                }
            }
            chunks.push(original);
        }
        tx.commit().map_err(db_err)?;
        self.validate(chats)?;
        if self.position(chats)? != (floor, version, latest) {
            return Ok(superseded());
        }
        chunks.reverse();
        Ok(json!({"status":"current","capturedText":chunks.join("\n\n"),"truncated":truncated}))
    }
}
