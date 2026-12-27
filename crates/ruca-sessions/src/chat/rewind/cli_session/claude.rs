//! What was said in a session of Claude Code, from its own file.
//!
//! The file is a tree: each record names the one before it, and what the user took back stays in
//! it on a branch of its own. A fork starts from the branch that `claude --resume` would open, so
//! that is the one to show.
use super::{
    PROMPT_LIMIT, Provider, RESULT_LIMIT, Said, Stop, Talk, add, invalid, lines, missing, moment,
    time,
};
use crate::chat::rewind::{Before, Point};
use crate::chat::{steps::sizes_said, wire};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::HashMap,
    fs::{self, File},
    io::{self, BufReader, Seek, SeekFrom},
    path::Path,
};
use uuid::Uuid;

/// The part of a record that says where it stands.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    subtype: Option<Cow<'a, str>>,
    uuid: Option<Uuid>,
    parent_uuid: Option<Uuid>,
    logical_parent_uuid: Option<Uuid>,
    leaf_uuid: Option<Uuid>,
    #[serde(borrow)]
    permission_mode: Option<Cow<'a, str>>,
    is_sidechain: Option<bool>,
    #[serde(borrow)]
    timestamp: Option<Cow<'a, str>>,
    tool_use_result: Option<IgnoredAny>,
}

struct Record {
    line: usize,
    id: Uuid,
    before: Option<usize>,
    /// A message of the conversation itself, not of a subagent.
    message: bool,
    /// When it was written, if it is one of the user's: a prompt, or what a tool gave back.
    said: Option<u64>,
    /// What a tool gave back.
    result: bool,
    /// Claude summarized all before it.
    summary: bool,
    /// It names one before it, and there is none.
    orphan: bool,
}

/// The records of the branch that Claude goes on with, in order.
struct Branch {
    records: Vec<Record>,
    plan: bool,
}

fn branch(file: &File) -> io::Result<Branch> {
    branch_to(file, None)
}

/// The branch that ends with the record `end`, or else the one that Claude goes on with. It is
/// empty without that record.
fn branch_to(file: &File, end: Option<&str>) -> io::Result<Branch> {
    let mut all: Vec<Record> = Vec::new();
    let mut known: HashMap<Uuid, usize> = HashMap::new();
    // The last record outside of subagents, the place Claude noted last, and what came by then.
    let (mut main, mut pinned) = (None, None);
    let (mut line, mut plan) = (0, false);
    lines(BufReader::new(file), |text| {
        line += 1;
        // Claude passes over a line it cannot read too.
        let Ok(link) = serde_json::from_slice::<Link>(text) else {
            return Ok(());
        };
        if let Some(mode) = &link.permission_mode {
            plan = mode == "plan";
        }
        if let Some(leaf) = link.leaf_uuid.filter(|_| link.kind == "last-prompt") {
            pinned = Some((leaf, all.len()));
        }
        let Some(id) = link.uuid else {
            return Ok(());
        };
        let summary = link.kind == "system" && link.subtype.as_deref() == Some("compact_boundary");
        let named = link.parent_uuid.or(link.logical_parent_uuid);
        let before = match named {
            // As Claude does, over one that is missing to what was written before.
            Some(before) => known.get(&before).copied().or(main),
            None if summary => main,
            None => None,
        };
        let side = link.is_sidechain == Some(true);
        let user = !side && link.kind == "user";
        let at = link.timestamp.filter(|_| user);
        all.push(Record {
            line,
            id,
            before,
            message: user || !side && link.kind == "assistant",
            said: at.and_then(|at| moment(&at)),
            result: link.tool_use_result.is_some(),
            summary,
            orphan: named.is_some() && before.is_none(),
        });
        known.insert(id, all.len() - 1);
        if !side {
            main = Some(all.len() - 1);
        }
        Ok(())
    })?;
    let pinned = pinned.and_then(|(leaf, since)| Some((*known.get(&leaf)?, since)));
    let mut last = match (end, pinned) {
        (Some(end), _) => all.iter().position(|record| record.id.to_string() == end),
        // The newest that goes on from there.
        (None, Some((leaf, since))) => {
            let mut after = vec![false; all.len()];
            after[leaf] = true;
            for at in leaf + 1..all.len() {
                after[at] = all[at].before.is_some_and(|before| after[before]);
            }
            let newest = (since..all.len()).rfind(|at| after[*at] && all[*at].message);
            Some(newest.unwrap_or(leaf))
        }
        (None, None) => all.iter().rposition(|record| record.message),
    };
    let mut on = vec![false; all.len()];
    while let Some(at) = last {
        on[at] = true;
        last = all[at].before;
    }
    let mut on = on.into_iter();
    all.retain(|_| on.next() == Some(true));
    Ok(Branch { records: all, plan })
}

/// What a message of the user's says, in the words of its text parts.
pub(super) fn words(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let parts = content.as_array().into_iter().flatten();
    // An editor adds parts of its own to what the user types there.
    let own = |text: &str| {
        ["<ide_", "<system-reminder"]
            .iter()
            .any(|own| text.starts_with(own))
    };
    let texts = parts
        .clone()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .filter(|text| !own(text.trim_start()));
    let mut said = texts.collect::<Vec<_>>().join("\n");
    if said.trim().is_empty() && parts.into_iter().any(|part| part["type"] == "image") {
        said = "[Image]".to_owned();
    }
    said
}

pub(super) fn between<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    let (inner, _) = rest.split_once(&format!("</{tag}>"))?;
    Some(inner.trim()).filter(|inner| !inner.is_empty())
}

/// What the user typed, and whether it is a command. None for what Claude Code itself put into
/// the conversation as the user's.
pub(super) fn typed(text: &str) -> Option<(String, bool)> {
    const OWN: [&str; 8] = [
        "<local-command-",
        "<bash-stdout",
        "<bash-stderr",
        "<task-notification",
        "<system-reminder",
        "<teammate-message",
        "<agent-message",
        "<user-prompt-submit-hook",
    ];
    let start = text.trim_start();
    if start.starts_with("<command-") {
        let name = between(start, "command-name")?;
        let arguments = between(start, "command-args").unwrap_or_default();
        return Some((format!("{name} {arguments}").trim_end().to_owned(), true));
    }
    if start.starts_with("<bash-input>") {
        return Some((format!("!{}", between(start, "bash-input")?), true));
    }
    let own = start.is_empty() || OWN.iter().any(|own| start.starts_with(own));
    (!own).then(|| (text.to_owned(), false))
}

fn is_human(origin: &Value) -> bool {
    origin["kind"].as_str().is_none_or(|kind| kind == "human")
}

impl Talk {
    pub(super) fn claude(&mut self, record: &Value) {
        let last = self.turns.back().map_or(0, |turn| turn.until);
        let at = time(&record["timestamp"]).unwrap_or(last);
        let content = &record["message"]["content"];
        let has = |kind: &str| {
            let mut parts = content.as_array().into_iter().flatten();
            parts.any(|part| part["type"] == kind)
        };
        match record["type"].as_str() {
            Some("system") => {
                let sizes = &record["compactMetadata"];
                self.compacted(&sizes_said(&sizes["preTokens"], &sizes["postTokens"]), at);
                return;
            }
            Some("attachment") => {
                let queued = &record["attachment"];
                if queued["type"] == "queued_command"
                    && queued["commandMode"] == "prompt"
                    && is_human(&queued["origin"])
                    && let Some((message, _)) = typed(&words(&queued["prompt"]))
                {
                    self.steer(&message, at);
                }
                return;
            }
            Some("assistant") => {
                // What Claude Code says itself, for an error or an interruption, is no answer.
                let own = record["message"]["model"] == "<synthetic>";
                if !own && record["isApiErrorMessage"] != true {
                    let turn = self.turn(at);
                    let parts = content.as_array().into_iter().flatten();
                    for text in parts.filter(|part| part["type"] == "text") {
                        let text = text["text"].as_str().unwrap_or_default();
                        add(&mut turn.answer, text, RESULT_LIMIT);
                    }
                    turn.over = !has("tool_use");
                    turn.stop = match record["message"]["stop_reason"].as_str() {
                        Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
                            if turn.over =>
                        {
                            Stop::Done
                        }
                        _ => Stop::Open,
                    };
                } else if record["isApiErrorMessage"] == true
                    && let Some(turn) = self.turns.back_mut()
                {
                    turn.stop = Stop::Failed(words(content));
                }
            }
            _ if has("tool_result") => self.turn(at).over = false,
            _ => {
                let own = record["isMeta"] == true
                    || record["isCompactSummary"] == true
                    || !is_human(&record["origin"]);
                let said = words(content);
                if said.starts_with("[Request interrupted by user") {
                    let turn = self.turn(at);
                    (turn.over, turn.stop) = (false, Stop::Interrupted);
                } else if !own && let Some((message, command)) = typed(&said) {
                    let mut prompt = String::new();
                    add(&mut prompt, &message, PROMPT_LIMIT);
                    self.begin(Said {
                        prompt,
                        command,
                        began: at,
                        until: at,
                        ..Said::default()
                    });
                }
            }
        }
        if let (Some(turn), Some(id)) = (self.turns.back_mut(), record["uuid"].as_str()) {
            turn.end = id.to_owned();
        }
    }
}

pub(super) fn read(log: &Path) -> io::Result<Talk> {
    let mut file = File::open(log).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => missing(Provider::Claude),
        _ => e,
    })?;
    let branch = branch(&file)?;
    let mut talk = Talk {
        plan: branch.plan,
        ..Talk::default()
    };
    let mut records = branch.records.iter().peekable();
    let changed = || {
        invalid("Claude changed this session while it was read. Nothing was made of it. Try again.")
    };
    file.seek(SeekFrom::Start(0))?;
    let mut line = 0;
    lines(BufReader::new(&file), |text| {
        line += 1;
        let Some(link) = records.next_if(|record| record.line == line) else {
            return Ok(());
        };
        let record = wire::parse(text).map_err(|_| changed())?;
        let id: Option<Uuid> = record["uuid"].as_str().and_then(|id| id.parse().ok());
        if id != Some(link.id) {
            return Err(changed());
        }
        if link.message || link.summary || record["type"] == "attachment" {
            talk.claude(&record);
        }
        Ok(())
    })?;
    if records.next().is_some() {
        return Err(changed());
    }
    talk.unshown.earlier |= branch.records.first().is_some_and(|first| first.orphan);
    Ok(talk)
}

/// The files with this name in Claude's folders for workspaces.
fn files(home: &Path, session: &str) -> impl Iterator<Item = File> {
    let name = format!("{session}.jsonl");
    let folders = fs::read_dir(home.join("projects")).into_iter().flatten();
    folders
        .flatten()
        .filter_map(move |folder| File::open(folder.path().join(&name)).ok())
}

/// What stands before the message that was sent at `sent`, in the conversation that ends with the
/// record `end`, or else goes on after the last one.
///
/// Claude writes a prompt down before it asks the model, also one that is stopped then, and adds
/// words of its own after that as it goes on: so what it does not say itself is read there.
pub(in crate::chat::rewind) fn before(
    home: &Path,
    session: &str,
    end: Option<&str>,
    sent: u64,
) -> io::Result<Before> {
    for file in files(home, session) {
        let records = branch_to(&file, end)?.records;
        let first = records
            .iter()
            .position(|record| record.said.is_some_and(|at| at >= sent));
        let last = match first {
            // It is the message's own, which was written down earlier by a clock that went back.
            Some(at) if records[at].result => None,
            Some(0) if !records[0].orphan => return Ok(Before::Start),
            Some(at) => at.checked_sub(1).map(|at| &records[at]),
            // Without the message there is nothing to stand before, unless none came by there.
            None if end.is_some() => None,
            None => records.last(),
        };
        if let Some(record) = last {
            return Ok(Before::At(Point {
                thread: session.to_owned(),
                message: record.id.to_string(),
                home: home.to_owned(),
            }));
        }
    }
    Ok(Before::Unknown)
}

/// Whether Claude, resuming the session, comes by the message and has not summarized it since.
pub(super) fn leads_to(home: &Path, session: &str, message: &str) -> io::Result<bool> {
    let mut leads = None;
    for file in files(home, session) {
        let records = branch(&file)?.records;
        let mut known = records.iter().rev().take_while(|record| !record.summary);
        leads = Some(known.any(|record| record.id.to_string() == message));
        if leads == Some(true) {
            break;
        }
    }
    leads.ok_or_else(|| missing(Provider::Claude))
}
