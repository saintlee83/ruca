//! A dispatch may send questions and receive their replies through its
//! existing mailbox. Relay acknowledgments track durable delivery to the
//! other host. They never consume a user's inbox or launch a provider.
use super::{
    Approval, Connection, OptionalExtension, Runs, SHA256, Uuid, Value, db_err, denied, digest,
    invalid, io, json, params,
};
use crate::chat::{Chats, mailbox::storage};
use rusqlite::{Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

mod home;
mod worker;
pub use home::Home;
#[cfg(test)]
mod tests;

const MAX_SEQUENCE: u64 = i64::MAX as u64;
const MAX_PAGE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    pub run: Uuid,
    pub dispatch: Uuid,
    pub session: Uuid,
}

impl Address {
    fn valid(self) -> bool {
        !self.run.is_nil() && !self.dispatch.is_nil() && !self.session.is_nil()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Question {
    pub sequence: u64,
    pub message_id: Uuid,
    pub body: String,
    pub options: Vec<String>,
    pub created_at: u64,
}

fn text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 8192 && !value.contains('\0')
}

impl Question {
    fn check(&self) -> io::Result<()> {
        if self.message_id.is_nil()
            || !text(&self.body)
            || self.options.len() > 16
            || self.options.iter().any(|s| !text(s) || s.len() > 256)
            || self.options.iter().map(String::len).sum::<usize>() > 2048
        {
            return Err(invalid("Invalid relay question"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Page {
    pub dispatch_id: Uuid,
    pub run_id: Uuid,
    pub session_id: Uuid,
    pub after_sequence: u64,
    pub acknowledged_through: u64,
    pub has_more: bool,
    pub items: Vec<Question>,
}

impl Page {
    fn address(&self) -> Address {
        Address {
            dispatch: self.dispatch_id,
            run: self.run_id,
            session: self.session_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub sequence: u64,
    pub question: Uuid,
    pub message_id: Uuid,
    pub body: String,
}

impl Reply {
    fn check(&self) -> io::Result<()> {
        if !(1..=MAX_SEQUENCE).contains(&self.sequence)
            || self.question.is_nil()
            || self.message_id.is_nil()
            || self.message_id == self.question
            || !text(&self.body)
        {
            return Err(invalid("Invalid relay answer"));
        }
        Ok(())
    }
}
