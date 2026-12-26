//! What `codex exec --json` leaves out and Codex's own session file has: how full the context
//! window is after each response, when the conversation was compacted, and the pictures the agent
//! made and opened.
//!
//! Codex appends to `sessions/YYYY/MM/DD/rollout-<time>-<thread>.jsonl` in its home, by the local
//! day the thread began. It is only read, from where the turn began, and a file that cannot be
//! found or read costs the turn nothing. It does not say that a compaction started or failed.
use super::{
    Chats, Conversation, Provider,
    context_usage::{ContextUsage, Tracker},
    steps::{self, Step},
    usage::count,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use url::Url;
use uuid::Uuid;

mod whole;
pub(super) use whole::whole;

/// A longer record is passed over. A picture the agent made is in one record.
const RECORD_LIMIT: usize = super::codex_server::FRAME_LIMIT;

pub(super) struct Rollout {
    home: Option<PathBuf>,
    /// Records already in the file belong to earlier turns.
    resumed: bool,
    file: Option<BufReader<File>>,
    line: Vec<u8>,
    long: bool,
    /// The tokens spent by, and in the context after, the newest response.
    last: Option<(u64, u64)>,
    /// The size a compaction left, told just before the compaction itself.
    left: Option<u64>,
    /// The turn that began last, for `began`.
    turn: Option<String>,
}

/// The folder of the day a thread began, and its neighbours for a clock near midnight.
/// Codex's ids are UUIDv7, which start with that time.
pub(super) fn days(home: &Path, thread: &str) -> Vec<PathBuf> {
    let Ok(id) = thread.parse::<Uuid>() else {
        return vec![];
    };
    if id.get_version_num() != 7 {
        return vec![];
    }
    let ms = (id.as_u128() >> 80) as i64;
    let Ok(began) = jiff::Timestamp::from_millisecond(ms) else {
        return vec![];
    };
    let day = began.to_zoned(jiff::tz::TimeZone::system()).date();
    let near = [Ok(day), day.yesterday(), day.tomorrow()];
    near.into_iter()
        .flatten()
        .map(|day| {
            home.join("sessions")
                .join(format!("{:04}", day.year()))
                .join(format!("{:02}", day.month()))
                .join(format!("{:02}", day.day()))
        })
        .collect()
}

pub(super) fn find(home: &Path, thread: &str) -> Option<File> {
    let end = format!("-{thread}.jsonl");
    let folders = days(home, thread).into_iter();
    let mut entries = folders
        .filter_map(|day| fs::read_dir(day).ok())
        .flat_map(|day| day.flatten());
    let entry = entries.find(|entry| {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or("");
        name.starts_with("rollout-")
            && name.ends_with(&end)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
    })?;
    File::open(entry.path()).ok()
}

impl Rollout {
    pub(super) fn of(chats: &Chats, chat: &Conversation, previous: Option<&str>) -> Self {
        let home = (chat.provider == Provider::Codex).then(|| chats.codex_home(chat.id));
        Self::at(home.flatten(), previous)
    }

    fn at(home: Option<PathBuf>, previous: Option<&str>) -> Self {
        let mut rollout = Self {
            home,
            resumed: previous.is_some(),
            file: None,
            line: vec![],
            long: false,
            last: None,
            left: None,
            turn: None,
        };
        if let Some(thread) = previous {
            rollout.open(thread);
        }
        rollout
    }

    fn open(&mut self, thread: &str) {
        if self.file.is_none()
            && let Some(home) = &self.home
            && let Some(mut file) = find(home, thread)
            && (!self.resumed || file.seek(SeekFrom::End(0)).is_ok())
        {
            self.file = Some(BufReader::new(file));
        }
    }

    /// Takes what Codex wrote since the last call. Reports whether the steps changed.
    pub(super) fn follow(
        &mut self,
        thread: Option<&str>,
        context: &mut Tracker,
        kept: &mut Vec<Step>,
    ) -> bool {
        let Some(thread) = thread.filter(|_| self.home.is_some()) else {
            return false;
        };
        self.open(thread);
        let mut changed = false;
        while let Some(record) = self.next() {
            let told = &record["payload"];
            if record["type"] != "event_msg" {
                continue;
            }
            match told["type"].as_str() {
                Some("task_started") => self.turn = told["turn_id"].as_str().map(str::to_owned),
                Some("token_count") => self.measure(&told["info"], context),
                // One word for each of the two ways Codex keeps a thread's history.
                Some("context_compacted") => changed |= self.compacted(kept),
                Some("item_completed") if told["item"]["type"] == "ContextCompaction" => {
                    changed |= self.compacted(kept);
                }
                _ => changed |= pictured(told, kept),
            }
        }
        changed
    }

    /// The turn that began since the last call, by Codex's own id, and the home of its session file.
    pub(super) fn began(&mut self) -> Option<(String, PathBuf)> {
        Some((self.turn.take()?, self.home.clone()?))
    }

    fn measure(&mut self, info: &Value, context: &mut Tracker) {
        let used = count(&info["last_token_usage"]["total_tokens"]).filter(|used| *used > 0);
        let Some(used) = used else {
            return;
        };
        let spent = count(&info["total_token_usage"]["total_tokens"]).unwrap_or(0);
        // A new size that spent nothing is what a compaction left.
        self.left = match self.last {
            Some((before, size)) if before == spent && size == used => self.left,
            Some((before, _)) if before == spent => Some(used),
            _ => None,
        };
        self.last = Some((spent, used));
        if let Some(window) = count(&info["model_context_window"]) {
            context.measured(ContextUsage { used, window }, None);
        }
    }

    fn compacted(&mut self, kept: &mut Vec<Step>) -> bool {
        // The size before is not told apart from the summary's own request, so it is not claimed.
        let left = self.left.take().map_or(Value::Null, |left| json!(left));
        let said = steps::sizes_said(&Value::Null, &left);
        steps::merge(kept, vec![steps::step(steps::COMPACTED, &said)])
    }

    /// The next whole record, if Codex has written one.
    fn next(&mut self) -> Option<Value> {
        let file = self.file.as_mut()?;
        loop {
            let room = (RECORD_LIMIT - self.line.len()) as u64;
            let read = file.by_ref().take(room).read_until(b'\n', &mut self.line);
            if !matches!(read, Ok(1..)) {
                return None;
            }
            let whole = self.line.ends_with(b"\n");
            if !whole && self.line.len() < RECORD_LIMIT {
                return None;
            }
            let long = std::mem::replace(&mut self.long, !whole);
            let record = (whole && !long).then(|| serde_json::from_slice(&self.line).ok());
            self.line.clear();
            if let Some(record) = record.flatten() {
                return Some(record);
            }
        }
    }
}

/// Keeps a picture the agent made or opened, unless the turn's own events told of it.
fn pictured(told: &Value, kept: &mut Vec<Step>) -> bool {
    let item = &told["item"];
    let item = match told["type"].as_str() {
        Some("item_completed") if item["kind"] == "image_gen.generation" => {
            json!({"type":"image_generation","id":item["id"],"status":item["status"],
                "failure":item["failure"],"result":item["result"],"saved_path":item["savedPath"]})
        }
        Some("item_completed") if item["type"] == "ImageView" => {
            let path = item["path"].as_str().unwrap_or("");
            let file = Url::parse(path)
                .ok()
                .and_then(|url| url.to_file_path().ok());
            let path = file.as_deref().and_then(Path::to_str).unwrap_or(path);
            json!({"type":"image_view","id":item["id"],"path":path})
        }
        // The word for it in an older history, which does not tell of one that was opened.
        Some("image_generation_end") => {
            json!({"type":"image_generation","id":told["call_id"],"status":told["status"],
                "failure":told["failure"],"result":told["result"],"saved_path":told["saved_path"]})
        }
        _ => return false,
    };
    if kept
        .iter()
        .any(|step| step.id.is_some() && step.id.as_deref() == item["id"].as_str())
    {
        return false;
    }
    let event = json!({"type":"item.completed","item":item});
    steps::observe(kept, Provider::Codex, &event, crate::now())
}

#[cfg(test)]
mod tests;
