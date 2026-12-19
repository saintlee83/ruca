//! Condition a local per-user selection update on the exact list which
//! the paired caller reviewed. The host decides which slugs may change.
use super::*;
impl Chats {
    pub fn change_composio_selection(
        &self,
        bot: Uuid,
        user: &str,
        expected: &[String],
        replacement: Vec<String>,
    ) -> io::Result<Vec<String>> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if self.composio_tools(bot, user)? != expected {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let selected = self.set_composio_tools(bot, user, replacement)?;
        tx.commit().map_err(db_err)?;
        Ok(selected)
    }
}
