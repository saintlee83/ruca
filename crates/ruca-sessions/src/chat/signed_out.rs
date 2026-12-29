//! A turn that failed because its agent is not signed in: what the user can do about it, the one
//! more time its message goes, and what starts by itself in the meantime. Only what an agent
//! reports itself counts. A refused API key, a blocked organisation, a quota and a lost connection
//! are other failures, which no sign-in ends.
use super::{
    Admission, Chats, Connection, OptionalExtension, Provider, Uuid, accounts, codex::has_table,
    db_err, limits, now, params, shell_env,
};
use ruca_workspace::redact;
use serde_json::Value;
use std::{ffi::OsString, fmt, io, path::Path};

/// How long nothing starts by itself for an agent that is not signed in. A sign-in outside Ruca is
/// only seen by trying.
const PAUSE_MS: u64 = 60 * 60 * 1000;
/// How long a turn that tries again holds back the others. A missing sign-in shows long before,
/// and one that goes on for longer works, or waits for the user.
const TRY_MS: u64 = 10 * 60 * 1000;
/// The most characters kept of what an agent said.
const SAID: usize = 1000;

/// The latest turn of a chat, while a missing sign-in is what ended it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedOut {
    pub chat: Uuid,
    session: Uuid,
    /// The agent's own words, without secrets.
    pub said: String,
    /// The message can be sent again from here.
    pub resendable: bool,
}

impl SignedOut {
    /// Whether this is the turn that failed.
    pub fn ended(&self, turn: Uuid) -> bool {
        self.session == turn
    }
}

/// An agent's own sign-in, to run in a terminal of the user's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignIn {
    pub argv: Vec<OsString>,
    /// Where the agent of the chat keeps its login, if not in its usual place.
    pub variables: Vec<(OsString, OsString)>,
}

/// Marks an error on its way to the turn.
#[derive(Debug)]
struct Lost(String);

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Lost {}

/// The failure of an agent that is not signed in, in its own words.
pub(super) fn error(said: &str) -> io::Error {
    io::Error::other(Lost(kept(said)))
}

/// Without secrets, what follows an address, which can be the code of a login, and e-mail addresses.
fn kept(said: &str) -> String {
    let said = redact::shown(said);
    let words = said.split_inclusive(char::is_whitespace).map(|word| {
        let text = word.trim_end();
        let blank = &word[text.len()..];
        match text.split_once("://") {
            Some((_, rest)) => {
                let cut = rest.find(['?', '#']).map_or(0, |at| rest.len() - at);
                format!("{}{blank}", &text[..text.len() - cut])
            }
            None if has_mail(text) => format!("[removed]{blank}"),
            None => word.to_owned(),
        }
    });
    let words = words.collect::<String>();
    words.chars().take(SAID).collect()
}

/// Not the version in `package@1.2.3`.
fn has_mail(word: &str) -> bool {
    word.split_once('@').is_some_and(|(user, host)| {
        let host = host.split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-'));
        let host = host.map(|host| host.trim_end_matches('.')).next();
        user.ends_with(char::is_alphanumeric)
            && host
                .and_then(|host| host.rsplit_once('.'))
                .is_some_and(|(_, end)| end.starts_with(char::is_alphabetic))
    })
}

pub(super) fn is(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Lost>())
}

/// The agent's own sign-in command, by the name of its program. Gemini asks once it starts.
fn login(program: &str) -> &'static [&'static str] {
    match program {
        "claude" | "opencode" | "opencode2" => &["auth", "login"],
        "codex" | "copilot" => &["login"],
        _ => &[],
    }
}

/// Follows one turn's stream for the agent's own account of a missing sign-in.
#[derive(Default)]
pub(super) struct Detector {
    /// Claude's newest response was refused for its credentials.
    refused: bool,
    found: bool,
}

impl Detector {
    pub(super) fn observe(&mut self, provider: Provider, e: &Value) {
        let error = &e["error"];
        self.found = match (provider, e["type"].as_str().unwrap_or("")) {
            // A subagent's failure does not end the turn.
            (Provider::Claude, _) if e["parent_tool_use_id"].is_string() => return,
            (Provider::Claude, "assistant") => {
                self.refused = *error == "authentication_failed";
                return;
            }
            (Provider::Claude, "result") => e["is_error"] == true && self.claude(e),
            (Provider::Codex, "turn.failed") => {
                error["info"] == "unauthorized" || codex(error["message"].as_str().unwrap_or(""))
            }
            // A server that refuses a login is `APIError` in version 1. Version 2 calls that
            // `provider.auth` too, but with the answer's status, and no other cause can be told.
            (Provider::OpenCode, "error") => {
                error["name"] == "ProviderAuthError"
                    || error["type"] == "provider.auth" && error["status"].is_null()
            }
            (Provider::Gemini, "result") => error["type"] == "FatalAuthenticationError",
            _ => return,
        };
    }

    fn claude(&self, e: &Value) -> bool {
        match e["api_error"].as_str() {
            Some(cause) => matches!(cause, "no_credential" | "token_revoked"),
            None => {
                let said = e["result"].as_str().unwrap_or("").trim();
                self.refused && claude(said, e["api_error_status"].is_null())
            }
        }
    }

    /// The failure that ended the turn, marked if it was this one.
    pub(super) fn explain(&self, error: io::Error) -> io::Error {
        match self.found {
            true => self::error(&error.to_string()),
            false => error,
        }
    }
}

/// Claude's own words, as in the program of version 2.1.358. A refused API key has others.
/// `unasked`: no server gave a status.
fn claude(said: &str, unasked: bool) -> bool {
    const LOST: [&str; 7] = [
        "Login expired",
        "Login reached its time limit",
        "Session expired. Please run /login",
        "OAuth token revoked",
        "Failed to authenticate: this login reached its time limit",
        "Failed to authenticate: your claude.ai login expired",
        "Failed to authenticate: OAuth token revoked",
    ];
    // What the server says to a login and not to a key.
    const REFUSED: [&str; 4] = [
        "OAuth token has expired",
        "OAuth token has been revoked",
        "OAuth access token is invalid",
        "Invalid bearer token",
    ];
    // It says "Not logged in" too when a server refuses the token of a variable.
    unasked && said.starts_with("Not logged in")
        || LOST.iter().any(|words| said.starts_with(words))
        || said
            .strip_prefix("Failed to authenticate. API Error: 401 ")
            .is_some_and(|why| REFUSED.iter().any(|words| why.contains(words)))
}

/// `codex exec` has only the words for what its app-server types.
fn codex(said: &str) -> bool {
    let lost = [
        "Your access token could not be refreshed",
        "Your authentication session could not be refreshed",
    ];
    lost.iter().any(|words| said.starts_with(words)) && said.contains("sign in again")
}

/// What an agent that ended with this code said of a sign-in it did not have to begin with.
pub(super) fn printed(provider: Provider, code: Option<i32>, stderr: &str) -> Option<&str> {
    match provider {
        Provider::Codex => stderr
            .lines()
            .find(|line| line.starts_with("Error: Not logged in")),
        // Its code for a failed sign-in, which it also has where a company allows only another one.
        Provider::Gemini => (code == Some(41) && !stderr.contains("enforced")).then_some(stderr),
        _ => None,
    }
}

const LATEST: &str = "FROM chat_signed_out s JOIN turns t ON t.session=s.session
    JOIN chats c ON c.id=t.chat LEFT JOIN chat_account_homes a ON a.chat=c.id
    WHERE t.state='failed' AND t.number=(SELECT max(number) FROM turns WHERE chat=t.chat)";
const RESENDABLE: &str = "(coalesce(a.active,1)=1
    AND NOT EXISTS(SELECT 1 FROM chat_imports WHERE chat=c.id)
    AND NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=c.id)
    AND NOT EXISTS(SELECT 1 FROM run_workers WHERE chat=c.id))";

impl Chats {
    /// Keeps that the turn failed for this, and gives what its row says: what to do, and then the
    /// agent's own words. Best effort: without the record the words are still there.
    pub(super) fn lost_sign_in(&self, sid: Uuid, error: &io::Error) -> String {
        let _ = self
            .db
            .execute_batch("CREATE TABLE IF NOT EXISTS chat_signed_out(session TEXT PRIMARY KEY)")
            .and_then(|()| {
                let sql = "INSERT OR IGNORE INTO chat_signed_out(session) VALUES(?)";
                self.db.execute(sql, [sid.to_string()])
            });
        let of = self.db.query_row(
            "SELECT c.provider,EXISTS(SELECT 1 FROM chat_account_homes WHERE chat=c.id)
             FROM turns t JOIN chats c ON c.id=t.chat WHERE t.session=?",
            [sid.to_string()],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        );
        let Ok((provider, account)) = of else {
            return error.to_string();
        };
        let provider = Provider::stored(&provider);
        let program = provider
            .installed()
            .map_or(provider.name(), |found| found.id);
        let command = [&[program], login(program)].concat().join(" ");
        let place = match accounts::variable(provider) {
            Ok(home) if account => format!(", with {home} set to the folder of the chat's account"),
            _ => String::new(),
        };
        format!(
            "{provider:?} is not signed in. Run `{command}` in a terminal{place}, then send the message again.\n{error}"
        )
    }

    /// The missing sign-in that ended the chat's latest turn, until anything is sent after it.
    pub fn signed_out(&self, chat: Uuid) -> io::Result<Option<SignedOut>> {
        if !has_table(&self.db, "chat_signed_out")? {
            return Ok(None);
        }
        let row: Option<(String, String, bool)> = self
            .db
            .query_row(
                &format!("SELECT s.session,coalesce(t.error,''),{RESENDABLE} {LATEST} AND c.id=?"),
                [chat.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        row.map(|(session, error, resendable)| {
            Ok(SignedOut {
                chat,
                session: session.parse().map_err(io::Error::other)?,
                said: error.split_once('\n').map_or("", |(_, said)| said).into(),
                resendable,
            })
        })
        .transpose()
    }

    /// The sign-in of the chat's agent, for the login that the chat uses. It may wait for the login
    /// shell to be read, so not on the thread that draws.
    pub fn sign_in(&self, chat: Uuid) -> io::Result<SignIn> {
        let info = self.info(chat)?;
        let agent = info.provider.installed()?;
        let mut argv = vec![agent.executable.into_os_string()];
        argv.extend(login(agent.id).iter().map(Into::into));
        let mut variables = vec![];
        if let Ok(name) = accounts::variable(info.provider) {
            let home = match info.account {
                Some(account) if !account.active => return Err(accounts::revoked()),
                Some(_) => self.account_home(chat)?.map(Into::into),
                // A terminal has what the shell sets, but the login shell may set more.
                None => shell_env::lent(name),
            };
            variables.extend(home.map(|home| (name.into(), home)));
        }
        Ok(SignIn { argv, variables })
    }

    /// Sends the message of the failed turn once more, or asks to go on if the agent had begun
    /// with it. None when another turn got there first.
    pub fn send_after_sign_in(&self, lost: &SignedOut, worker: &Path) -> io::Result<Option<u64>> {
        let session = lost.session.to_string();
        // Runs again under the write lock of the insert, after which it is no longer the latest.
        let current = |db: &Connection| {
            db.query_row(
                &format!("SELECT EXISTS(SELECT 1 {LATEST} AND {RESENDABLE} AND s.session=?)"),
                [&session],
                |r| r.get(0),
            )
            .map_err(db_err)
        };
        if !current(&self.db)? {
            return Ok(None);
        }
        self.check_can_go_on(lost.chat)?;
        let (prompt, images, begun): (String, String, bool) = self
            .db
            .query_row(
                "SELECT t.prompt,t.image_ids,c.thread IS NOT NULL AND (t.answer<>'' OR t.steps<>'[]')
                 FROM turns t JOIN chats c ON c.id=t.chat WHERE t.session=?",
                [&session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        let images: Vec<Uuid> = serde_json::from_str(&images)?;
        let (prompt, images) = match begun {
            true => (limits::MESSAGE, &[][..]),
            false => (&*prompt, &*images),
        };
        let admission = Admission::Continues(lost.session);
        self.admit_if_current(lost.chat, prompt, worker, admission, images, Some(&current))
    }

    /// The agents for which nothing starts by itself now: the last that was heard of their sign-in
    /// is that it is missing. After a while one turn may try again, and the others wait for it.
    // shortcut: OpenCode has a sign-in for each model provider, so one that is missing says nothing
    // of its other chats and holds nothing back. Compare the providers if its runs fail in rows.
    pub fn signed_out_agents(&self) -> io::Result<Vec<Provider>> {
        if !has_table(&self.db, "chat_signed_out")? {
            return Ok(vec![]);
        }
        let now = now();
        let mut query = self
            .db
            .prepare(
                "SELECT DISTINCT c.provider FROM chat_signed_out s JOIN turns t ON t.session=s.session
                 JOIN chats c ON c.id=t.chat
                 WHERE t.state='failed' AND c.provider<>'opencode'
                 AND NOT EXISTS(SELECT 1 FROM chat_account_homes WHERE chat=c.id)
                 AND NOT EXISTS(SELECT 1 FROM turns d JOIN chats e ON e.id=d.chat
                    WHERE (d.number>t.number OR d.finished>t.finished) AND d.state='completed' AND e.provider=c.provider
                    AND NOT EXISTS(SELECT 1 FROM chat_account_homes WHERE chat=e.id))
                 AND (t.finished BETWEEN ?1 AND ?2 OR EXISTS(
                    SELECT 1 FROM turns d JOIN chats e ON e.id=d.chat
                    WHERE d.state IN ('queued','running') AND d.created BETWEEN ?3 AND ?2
                    AND e.provider=c.provider
                    AND NOT EXISTS(SELECT 1 FROM chat_account_homes WHERE chat=e.id)))",
            )
            .map_err(db_err)?;
        let (pause, tries) = (now.saturating_sub(PAUSE_MS), now.saturating_sub(TRY_MS));
        let agents = query
            .query_map(params![pause, now, tries], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        agents
            .map(|agent| Ok(Provider::stored(&agent.map_err(db_err)?)))
            .collect()
    }
}

#[cfg(test)]
mod tests;
