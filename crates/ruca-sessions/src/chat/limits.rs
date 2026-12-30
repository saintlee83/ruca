//! A turn the provider's usage limit ended, and the one continuation its chat can ask for at the
//! reset. Only what the provider reports as a failure counts, never what an agent wrote.
use super::{
    Admission, Chats, Connection, OptionalExtension, Provider, Uuid, codex::has_table, db_err,
    idle_compaction, invalid, now, params,
};
use jiff::{SignedDuration, Span, Timestamp, Zoned, civil, tz::TimeZone};
use serde_json::Value;

mod structured;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

pub(super) const MESSAGE: &str = "Continue where you left off. Retry with the same models you were using, including for subagents.";
/// Orca's rule: a reset missed by more than a day is left to the person.
const MAX_OVERDUE_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_WAIT_MS: u64 = 31 * 24 * 60 * 60 * 1000;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// The latest turn of a chat, while a usage limit is what ended it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLimit {
    pub chat: Uuid,
    session: Uuid,
    pub resets_ms: Option<u64>,
    /// The person asked for this chat to continue by itself at the reset.
    pub scheduled: bool,
    /// Nobody chose for this chat, so the setting for every chat decides.
    unchosen: bool,
    /// The automatic continuation could not be started.
    pub failed: bool,
    /// The provider's conversation can be continued. What is queued goes after that.
    pub resumable: bool,
}

impl UsageLimit {
    pub fn ready(&self, now: u64) -> bool {
        self.resets_ms.is_some_and(|at| at <= now)
    }

    /// Whether the chat continues by itself, with the setting for every chat on or off.
    pub fn continues(&self, every: bool, now: u64) -> bool {
        self.scheduled
            || every
                && self.unchosen
                && self.resumable
                && self
                    .resets_ms
                    .is_some_and(|at| now.saturating_sub(at) <= MAX_OVERDUE_MS)
    }
}

const LIMITED: &str = "FROM chat_usage_limits l JOIN turns t ON t.session=l.session
    JOIN chats c ON c.id=t.chat LEFT JOIN chat_account_homes a ON a.chat=c.id
    WHERE t.state='failed' AND t.number=(SELECT max(number) FROM turns WHERE chat=t.chat)";
/// Nothing goes on by itself in a paused bot's chats. Its owner can still continue one.
pub(super) const UNPAUSED: &str = "NOT EXISTS(SELECT 1 FROM paused_bots WHERE bot IN (
    SELECT bot FROM bot_work WHERE chat=c.id UNION ALL SELECT bot FROM bot_threads WHERE chat=c.id))";
fn resumable() -> String {
    // A compaction leaves no work to continue.
    format!("({RESUMABLE} AND NOT {})", idle_compaction::COMMAND)
}
const RESUMABLE: &str = "(c.thread IS NOT NULL AND coalesce(a.active,1)=1
    AND NOT EXISTS(SELECT 1 FROM chat_imports WHERE chat=c.id)
    AND NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=c.id)
    AND NOT EXISTS(SELECT 1 FROM run_workers WHERE chat=c.id))";

/// Follows one turn's stream for the provider's own account of a usage limit.
#[derive(Default)]
pub(super) struct Detector {
    /// Claude's newest response was refused by its rate limiter.
    refused: bool,
    /// Claude's typed cause of that refusal: whether it is the usage limit.
    typed: Option<bool>,
    /// The windows Claude reports as spent, and when each resets.
    spent: BTreeMap<String, Option<u64>>,
    /// The provider ended the turn with an error that can be a usage limit.
    failed: bool,
    /// OpenCode's error, whose type, wait and provider's answer tell a limit.
    open_code: Option<Value>,
    /// Gemini only gives a typed error on the failing result.
    gemini: Option<Value>,
}

impl Detector {
    pub(super) fn observe(&mut self, provider: Provider, e: &Value) {
        let kind = e["type"].as_str().unwrap_or("");
        match (provider, kind) {
            (Provider::Codex, "turn.failed") => self.failed = true,
            (Provider::Gemini, "result") if e["status"] == "error" => {
                self.failed = true;
                self.gemini = Some(e["error"].clone());
            }
            (Provider::OpenCode, "error") => {
                self.failed = true;
                self.open_code = Some(e["error"].clone());
            }
            // A subagent's refusal does not end the turn.
            (Provider::Claude, _) if e["parent_tool_use_id"].is_string() => {}
            (Provider::Claude, "rate_limit_event") => self.window(&e["rate_limit_info"]),
            (Provider::Claude, "assistant") => {
                self.refused = e["error"] == "rate_limit";
                self.typed = e["api_error"].as_str().map(|e| e == "usage_limit_reached");
            }
            (Provider::Claude, "result") => {
                let status = &e["api_error_status"];
                self.failed = e["is_error"] == true && (status.is_null() || *status == 429);
            }
            _ => {}
        }
    }

    fn window(&mut self, info: &Value) {
        let Some(name) = info["rateLimitType"].as_str() else {
            return;
        };
        // Paid extra usage carries on past a spent window.
        let overage = info["isUsingOverage"] == true
            || info["overageInUse"] == true
            || matches!(
                info["overageStatus"].as_str(),
                Some("allowed" | "allowed_warning")
            );
        if info["status"] == "rejected" && !overage {
            let at = info["resetsAt"].as_f64().map(|s| (s * 1000.) as u64);
            self.spent.insert(name.to_owned(), at);
        } else {
            self.spent.remove(name);
        }
    }

    /// The limit that ended the turn with `text`, and its reset when that is known.
    fn reached(&self, provider: Provider, text: &str, now: &Zoned) -> Option<Option<u64>> {
        if !self.failed {
            return None;
        }
        let text = text.trim();
        let line = limit_line(provider, text);
        let ms = now.timestamp().as_millisecond() as u64;
        let known = |at: &u64| *at > ms && *at - ms <= MAX_WAIT_MS;
        if provider == Provider::Gemini {
            return structured::limit(provider, self.gemini.as_ref()?, ms);
        }
        if provider == Provider::OpenCode {
            return open_code_limit(self.open_code.as_ref()?, ms, known);
        }
        let written = || line_reset(provider, text, now).filter(known);
        if provider == Provider::Codex {
            return line.then(written);
        }
        let refused = self.refused && !self.spent.is_empty();
        if self.typed == Some(false) || !(line || self.typed == Some(true) || refused) {
            return None;
        }
        // Every spent window has to reset before the agent can go on.
        let windows: Option<Vec<u64>> = self.spent.values().copied().collect();
        let latest = windows.and_then(|all| all.into_iter().max()).filter(known);
        Some(latest.or_else(written))
    }

    /// Best effort: a limit that cannot be kept leaves the turn's own failure to say it.
    pub(super) fn record(&self, chats: &Chats, provider: Provider, sid: Uuid, text: &str) {
        if let Some(resets) = self.reached(provider, text, &Zoned::now()) {
            let _ = save(&chats.db, sid, resets);
        }
    }
}

/// OpenCode 2 types its errors and gives the wait from the failure on. Its console names the
/// reset itself in the answer it refused with.
fn open_code_limit(error: &Value, ms: u64, known: impl Fn(&u64) -> bool) -> Option<Option<u64>> {
    /// The longest OpenCode waits before it tries again by itself.
    const OWN_WAIT_MS: u64 = 15 * 60 * 1000;
    let named = error["response"]["body"].as_str().and_then(console_reset);
    let wait = error["retryAfterMs"].as_u64();
    let reset = named
        .or_else(|| ms.checked_add(wait?))
        .filter(|at| known(at));
    let limit = match error["type"].as_str()?.strip_prefix("provider.")? {
        "free-limit" | "go-limit" | "budget-limit" | "model-budget-limit" | "chatgpt-limit" => true,
        // Also what an account without credit gets, which no wait ends.
        "quota" => reset.is_some() && error["status"] != 402,
        "rate-limit" => reset.is_some_and(|at| at - ms > OWN_WAIT_MS),
        _ => false,
    };
    limit.then_some(reset)
}

/// `"resetsAt":"2026-11-20T09:00:00Z"`, which each protocol's envelope has in another place.
fn console_reset(body: &str) -> Option<u64> {
    let value = body.split_once("\"resetsAt\"")?.1.trim_start();
    let value = value.strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let at: Timestamp = value.split('"').next()?.parse().ok()?;
    u64::try_from(at.as_millisecond()).ok()
}

/// Only a failed prompt response can carry a quota. In particular, a server
/// may say the same words as an answer, tool result or replayed notification.
pub(super) fn prompt_error(chats: &Chats, provider: Provider, sid: Uuid, error: &Value) {
    if let Some(reset) = structured::limit(provider, error, now()) {
        let _ = save(&chats.db, sid, reset);
    }
}

fn save(db: &Connection, sid: Uuid, resets: Option<u64>) -> io::Result<()> {
    // auto: 0 not chosen, 1 asked for, 2 failed to start, 3 declined.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_usage_limits(
            session TEXT PRIMARY KEY, resets INTEGER, auto INTEGER NOT NULL DEFAULT 0)",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT OR IGNORE INTO chat_usage_limits(session,resets) VALUES(?,?)",
        params![sid.to_string(), resets],
    )
    .map_err(db_err)?;
    Ok(())
}

/// The CLI's own limit line: "You've hit your session limit · resets 3pm (America/New_York)",
/// "You've hit your usage limit. … try again at 3:05 PM." and older "Claude AI usage limit
/// reached|<epoch seconds>".
fn limit_line(provider: Provider, text: &str) -> bool {
    if provider == Provider::Claude && legacy_reset(text).is_some() {
        return true;
    }
    let text = text.replacen('\u{2019}', "'", 1);
    let Some(rest) = text.strip_prefix("You've hit your ") else {
        return false;
    };
    let plain = |word: &&str| {
        word.chars()
            .all(|c| c.is_alphanumeric() || "-_".contains(c))
    };
    rest.split(' ')
        .take(5)
        .map(|word| word.trim_end_matches(['.', ',', ':']))
        .take_while(plain)
        .any(|word| word == "limit")
}

fn legacy_reset(text: &str) -> Option<u64> {
    let seconds = text.strip_prefix("Claude AI usage limit reached|")?;
    seconds.trim().parse::<u32>().ok().map(|s| s as u64 * 1000)
}

fn line_reset(provider: Provider, text: &str, now: &Zoned) -> Option<u64> {
    if provider == Provider::Claude {
        if let Some(at) = legacy_reset(text) {
            return Some(at);
        }
        let when = text.split_once("resets ")?.1;
        let (when, zone) = match when.split_once('(') {
            Some((when, zone)) => (when, TimeZone::get(zone.split_once(')')?.0).ok()?),
            None => (when, now.time_zone().clone()),
        };
        return clock(when, &now.with_time_zone(zone));
    }
    // Codex drops the seconds, so its minute has to be over.
    Some(clock(text.split_once("try again at ")?.1, now)? + 60_000)
}

/// "3pm", "3:05 PM.", "Nov 20, 3pm", "Nov 20 at 3pm" or "Jan 2nd, 2027 3:05 PM.", still to come.
fn clock(text: &str, now: &Zoned) -> Option<u64> {
    let text = text.to_ascii_lowercase();
    let mut words = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| !word.is_empty() && *word != "at")
        .peekable();
    let mut date = now.date();
    // What to add to a time that has passed: a day, or a year to a date without one.
    let mut next = Some(Span::new().days(1));
    let month = MONTHS.iter().position(|m| words.peek() == Some(m));
    if let Some(month) = month {
        words.next();
        let day = words.next()?.trim_end_matches(char::is_alphabetic);
        let mut year = date.year();
        next = Some(Span::new().years(1));
        if let Some(given) = words.peek().filter(|word| word.len() == 4)
            && let Ok(given) = given.parse()
        {
            year = given;
            next = None;
            words.next();
        }
        date = civil::Date::new(year, month as i8 + 1, day.parse().ok()?).ok()?;
    }
    let time = words.next()?;
    let split = time.find(char::is_alphabetic).unwrap_or(time.len());
    let half = if split == time.len() {
        words.next()?
    } else {
        &time[split..]
    };
    let (hour, minute) = time[..split]
        .split_once(':')
        .unwrap_or((&time[..split], "0"));
    let (hour, minute) = (hour.parse::<i8>().ok()?, minute.parse::<i8>().ok()?);
    let afternoon = match half {
        "am" => 0,
        "pm" => 12,
        _ => return None,
    };
    if !(1..=12).contains(&hour) {
        return None;
    }
    let time = civil::Time::new(hour % 12 + afternoon, minute, 0, 0).ok()?;
    let on = |date: civil::Date| {
        let at = date.to_datetime(time).to_zoned(now.time_zone().clone());
        at.ok().map(|at| at.timestamp())
    };
    // The minute that is running counts as today's.
    let running = now.timestamp() - SignedDuration::from_secs(60);
    let mut at: Timestamp = on(date)?;
    if at <= running
        && let Some(next) = next
    {
        at = on(date.checked_add(next).ok()?)?;
    }
    u64::try_from(at.as_millisecond()).ok()
}

impl Chats {
    /// The usage limit that ended the chat's latest turn, until anything is sent after it.
    pub fn usage_limit(&self, chat: Uuid) -> io::Result<Option<UsageLimit>> {
        if !has_table(&self.db, "chat_usage_limits")? {
            return Ok(None);
        }
        let row = self
            .db
            .query_row(
                &format!(
                    "SELECT l.session,l.resets,l.auto,{} {LIMITED} AND c.id=?",
                    resumable()
                ),
                [chat.to_string()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get(1)?,
                        r.get::<_, u8>(2)?,
                        r.get(3)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        row.map(|(session, resets_ms, auto, resumable)| {
            Ok(UsageLimit {
                chat,
                session: session.parse().map_err(io::Error::other)?,
                resets_ms,
                scheduled: auto == 1,
                unchosen: auto == 0,
                failed: auto == 2,
                resumable,
            })
        })
        .transpose()
    }

    /// Ask for, or withdraw, the one automatic continuation of this limit.
    pub fn schedule_after_limit(&self, limit: &UsageLimit, on: bool) -> io::Result<()> {
        let changed = self
            .db
            .execute(
                &format!(
                    "UPDATE chat_usage_limits SET auto=iif(?1,1,3) WHERE session=?2 AND (NOT ?1 OR (
                        resets IS NOT NULL AND EXISTS(SELECT 1 {LIMITED} AND {}
                            AND t.session=?2)))",
                    resumable()
                ),
                params![on, limit.session.to_string()],
            )
            .map_err(db_err)?;
        if changed == 0 {
            return Err(invalid("The chat moved on. Send a message to continue."));
        }
        Ok(())
    }

    /// Continue the limited turn once. None when another turn or a cancellation got there first.
    pub fn continue_after_limit(
        &self,
        limit: &UsageLimit,
        worker: &Path,
    ) -> io::Result<Option<u64>> {
        self.continue_limited(limit, worker, None)
    }

    /// `automatic`: whether chats nobody chose for continue too. None when a person asked now.
    fn continue_limited(
        &self,
        limit: &UsageLimit,
        worker: &Path,
        automatic: Option<bool>,
    ) -> io::Result<Option<u64>> {
        // Runs again under the write lock of the insert, which ends the limit it asks about.
        let current = |db: &Connection| {
            db.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 {LIMITED} AND {}
                        AND l.session=?1 AND c.id=?2 AND l.resets<=?3
                        AND (NOT ?4 OR {UNPAUSED} AND (l.auto=1 OR (?5 AND l.auto=0))))",
                    resumable()
                ),
                params![
                    limit.session.to_string(),
                    limit.chat.to_string(),
                    now(),
                    automatic.is_some(),
                    automatic == Some(true)
                ],
                |r| r.get(0),
            )
            .map_err(db_err)
        };
        if !current(&self.db)? {
            return Ok(None);
        }
        self.check_can_go_on(limit.chat)?;
        self.admit_if_current(
            limit.chat,
            MESSAGE,
            worker,
            Admission::Continues(limit.session),
            &[],
            Some(&current),
        )
    }

    /// Send every continuation whose reset has passed, each at most once: those asked for, and
    /// with `every` also those nobody chose for. Chats of an archived or missing workspace or
    /// of a paused bot wait, and so do those that go on in a terminal.
    pub fn continue_due_limits(
        &self,
        worker: &Path,
        archived: &BTreeSet<PathBuf>,
        every: bool,
    ) -> io::Result<()> {
        if !has_table(&self.db, "chat_usage_limits")? {
            return Ok(());
        }
        let now = now();
        let due: Vec<String> = self
            .db
            .prepare(&format!(
                "SELECT c.id {LIMITED} AND (l.auto=1 OR (?3 AND l.auto=0))
                    AND l.resets<=?1 AND l.resets>=?2 AND {UNPAUSED}"
            ))
            .and_then(|mut q| {
                q.query_map(
                    params![now, now.saturating_sub(MAX_OVERDUE_MS), every],
                    |r| r.get(0),
                )?
                .collect()
            })
            .map_err(db_err)?;
        for chat in due {
            if self.store.is_closing() {
                break;
            }
            let chat = chat.parse().map_err(io::Error::other)?;
            let Some(limit) = self.usage_limit(chat)? else {
                continue;
            };
            let sent = self.info(chat).and_then(|info| {
                if archived.contains(&info.cwd)
                    || !info.cwd.is_dir()
                    || self.linked_cli(chat, &info.cwd).unwrap_or(true)
                {
                    return Ok(None);
                }
                self.continue_limited(&limit, worker, Some(every))
            });
            // Say so in the chat instead of trying again behind the person's back.
            if sent.is_err() {
                self.db
                    .execute(
                        "UPDATE chat_usage_limits SET auto=2 WHERE session=? AND auto IN (0,1)",
                        [limit.session.to_string()],
                    )
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
