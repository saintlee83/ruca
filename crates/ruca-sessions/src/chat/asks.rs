//! What an agent asks while a turn runs that the user sent from the desktop: leave to use a tool,
//! or its questions. Claude's are here, what its MCP servers ask for in `asks/claude_mcp.rs`,
//! Codex's in `asks/codex.rs`, Copilot's and Gemini's in
//! `asks/acp.rs`, and OpenCode 1's in `asks/opencode.rs`. The worker writes each request down and waits, however long it takes; any window
//! of the profile can answer it, also one opened later. Without an answer nothing runs.
//! [`super::questions`] is the narrower way for remote callers.
use super::{
    Chats, Connection, PROMPT_LIMIT, Provider, Store, Uuid, codex_server, db_err,
    files::{self, Attached},
    images, invalid, now, params, plans,
    queued::{Steerable, steers},
    subagents::stops,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    io::{self, Write},
    process::ChildStdin,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) mod acp;
mod claude_mcp;
pub(super) mod codex;
pub mod form;
pub(super) mod opencode;

const POLL: Duration = Duration::from_millis(200);
/// How long Claude has to say, after something in the background ended, that it is idle or goes on
/// with another reply. It takes milliseconds, but not every version and not every end tells.
const SETTLE: Duration = Duration::from_secs(5);
/// A card has to show all of what would run.
const REQUEST_LIMIT: usize = 512 * 1024;
const MOST_WAITING: usize = 32;
/// The tool that shows a plan and, once allowed, ends Plan mode.
const PLANNED: &str = "ExitPlanMode";

/// `chat_ask_turns`: the turns somebody can answer. `chat_asks`: a request is `pending`, then
/// `answered`, then `done` once its worker took the answer, or `closed` if that never came.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_ask_turns(session TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS chat_asks(
            item TEXT PRIMARY KEY,chat TEXT NOT NULL,session TEXT NOT NULL,created INTEGER NOT NULL,
            label TEXT NOT NULL,request TEXT,state TEXT NOT NULL,answer TEXT,said TEXT);
         CREATE INDEX IF NOT EXISTS chat_asks_of ON chat_asks(chat);
         CREATE INDEX IF NOT EXISTS chat_asks_session ON chat_asks(session);
         CREATE INDEX IF NOT EXISTS chat_asks_pending ON chat_asks(session) WHERE state='pending';
         CREATE TRIGGER IF NOT EXISTS close_chat_asks AFTER UPDATE OF state ON turns
            WHEN NEW.state NOT IN ('queued','running')
         BEGIN
            UPDATE chat_asks SET state='closed',request=NULL
                WHERE session=NEW.session AND state IN ('pending','answered');
            DELETE FROM chat_ask_turns WHERE session=NEW.session;
         END;
         -- What a user typed is kept only until the worker took it.
         CREATE TRIGGER IF NOT EXISTS forget_chat_answers AFTER UPDATE OF state ON chat_asks
            WHEN NEW.state IN ('done','closed') AND NEW.answer IS NOT NULL
         BEGIN
            UPDATE chat_asks SET answer=NULL WHERE item=NEW.item;
         END;",
    )
    .map_err(db_err)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    pub description: Option<String>,
    pub preview: Option<String>,
}

impl Choice {
    /// A pick goes back with its description, so the agent knows what it meant.
    pub fn in_words(&self) -> String {
        match &self.description {
            Some(about) => format!("{} — {about}", self.label),
            None => self.label.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    /// Several choices can be picked.
    pub many: bool,
    /// The user's own words are taken too.
    pub other: bool,
    pub options: Vec<Choice>,
}

impl Question {
    /// The labels the user picked, and their own words.
    fn said<'a>(&'a self, picked: &'a Picked) -> Vec<&'a str> {
        let options = picked.options.iter();
        let mut said: Vec<_> = options
            .filter_map(|&option| Some(self.options.get(option)?.label.as_str()))
            .collect();
        said.extend(Some(picked.other.trim()).filter(|other| !other.is_empty()));
        said
    }
}

/// A tool call as it would run, in the provider's own words. None of it is cleaned for display.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub title: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub reason: Option<String>,
    pub path: Option<String>,
    /// Every argument, what it acts on first.
    pub input: Vec<(String, String)>,
    /// What [`Answer::Turn`] allows besides, if the provider offers it.
    pub turn: Vec<String>,
    /// Whether [`Answer::Once`] is offered. Some permissions come only for the whole turn.
    pub once: bool,
    /// Whether [`Answer::Deny`] can say what to do instead.
    pub words: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Wants {
    Tool(Tool),
    Questions(Vec<Question>),
    Plan(Plan),
    Form(form::Form),
    Page(form::Page),
}

/// The plan Claude would go on with. [`Answer::Once`] approves it, [`Answer::Deny`] keeps it
/// planning.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Markdown.
    pub text: String,
    pub file: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picked {
    pub options: Vec<usize>,
    /// Their own words, with [`files::notes`] about what they attached at the end. No agent's
    /// reply carries a file. Of one pick and files, the pick stands here too, in its own words.
    pub other: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Once,
    /// Also what [`Tool::turn`] lists, until the turn ends.
    Turn,
    /// With what to do instead, if the user said so. Codex, Copilot and Gemini take no words with
    /// a no and get them as the user's next message.
    Deny(Option<String>),
    /// One for each question; an empty one is skipped.
    Picked(Vec<Picked>),
    /// One for each field of a form.
    Filled(Vec<form::Entry>),
    /// Closed without an answer.
    Dismiss,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub item: Uuid,
    pub turn: u64,
    pub at_ms: u64,
    pub subagent: bool,
    /// None once it was answered or its turn ended.
    pub waiting: Option<Wants>,
    /// The plan it showed, kept to read later.
    pub plan: Option<String>,
    /// What became of it.
    pub said: String,
    /// What the user attached to the answer, and which of it are pictures that can be shown.
    pub files: Vec<Attached>,
    pub pictures: Vec<Uuid>,
}

const ANSWERED: &str = "You answered: ";
/// How many files the answer to one question takes, as in Orca.
pub const MAX_FILES: usize = 10;

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

/// What a rule the provider suggests would allow. One this version cannot put in words is None.
fn covers(rule: &Value) -> Option<Vec<String>> {
    match rule["type"].as_str()? {
        "addRules" if rule["behavior"] == "allow" => rule["rules"]
            .as_array()?
            .iter()
            .map(|rule| {
                let tool = text(&rule["toolName"])?;
                Some(match &rule["ruleContent"] {
                    Value::Null => format!("every use of {tool}"),
                    content => format!("{tool}({})", text(content)?),
                })
            })
            .collect(),
        "setMode" if rule["mode"] == "acceptEdits" => {
            Some(vec!["every file edit in this chat's folders".to_owned()])
        }
        "addDirectories" => rule["directories"]
            .as_array()?
            .iter()
            .map(|path| Some(format!("the folder {}", text(path)?)))
            .collect(),
        _ => None,
    }
}

/// Review cards have the same order in the CLI and in a desktop workspace build.
/// The diagram renderer enables serde_json's insertion-ordered maps. Only the presentation
/// copy is normalized. The original request value is never modified.
fn for_review(request: &Value) -> Value {
    let mut card = request.clone();
    card.sort_all_objects();
    card
}

/// Every argument of a call. What it acts on is the first thing to read.
fn arguments(input: &Map<String, Value>) -> Vec<(String, String)> {
    let first = [
        "command",
        "file_path",
        "fileName",
        "notebook_path",
        "path",
        "url",
    ];
    let mut keys: Vec<&String> = input.keys().collect();
    keys.sort_unstable();
    keys.sort_by_key(|key| first.iter().position(|f| f == key).unwrap_or(first.len()));
    let said = |key: &String| match &input[key] {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    };
    keys.into_iter()
        .map(|key| (key.clone(), said(key)))
        .collect()
}

impl Wants {
    /// Reads a request, or says why it cannot be shown.
    fn read(request: &Value) -> Result<Self, &'static str> {
        if codex::asked(request) {
            return codex::read(request);
        }
        if claude_mcp::asked(request) {
            return claude_mcp::read(request);
        }
        let request = &for_review(request);
        const UNREADABLE: &str = "Ruca could not read this permission request, so it was refused.";
        let name = text(&request["tool_name"]).ok_or(UNREADABLE)?;
        let input = request["input"].as_object().ok_or(UNREADABLE)?;
        text(&request["tool_use_id"]).ok_or(UNREADABLE)?;
        if name == "AskUserQuestion" {
            return questions(&request["input"]).map(Self::Questions).ok_or(
                "Ruca could not show these questions. Ask them in your reply, and end your turn.",
            );
        }
        if name == PLANNED {
            let plan = text(&request["input"]["plan"]).ok_or(
                "Ruca could not show this plan, so nobody approved it. Write the whole plan and call ExitPlanMode again.",
            )?;
            if plan.len() > PROMPT_LIMIT {
                return Err(
                    "This plan is too long to show the user in full. Shorten it and call ExitPlanMode again.",
                );
            }
            let file = text(&request["input"]["planFilePath"]);
            return Ok(Self::Plan(Plan { text: plan, file }));
        }
        let rules = request["permission_suggestions"].as_array();
        let turn = rules
            .filter(|_| request["suppress_always_allow_rule"] != true)
            .and_then(|rules| rules.iter().map(covers).collect::<Option<Vec<_>>>())
            .map(|lines| lines.concat())
            .unwrap_or_default();
        Ok(Self::Tool(Tool {
            title: text(&request["title"]),
            description: text(&request["description"]),
            reason: text(&request["decision_reason"]),
            path: text(&request["blocked_path"]),
            input: arguments(input),
            turn,
            once: true,
            words: true,
            name,
        }))
    }

    fn label(&self) -> String {
        match self {
            Self::Tool(tool) => tool.name.clone(),
            Self::Questions(asked) => {
                let asked: Vec<_> = asked.iter().map(|q| q.text.as_str()).collect();
                asked.join(" · ")
            }
            Self::Plan(_) => "Claude's plan".to_owned(),
            Self::Form(form::Form { server, .. }) | Self::Page(form::Page { server, .. }) => {
                format!("a request from the MCP server {server}")
            }
        }
    }

    /// What `answer` says in the conversation. None if this request does not offer it.
    fn said(&self, answer: &Answer) -> Option<String> {
        Some(match (self, answer) {
            (Self::Tool(tool), Answer::Once) if tool.once => format!("You allowed {}", tool.name),
            (Self::Tool(tool), Answer::Turn) if !tool.turn.is_empty() => {
                format!("You allowed {} for the rest of the turn", tool.name)
            }
            (Self::Tool(tool), Answer::Deny(None)) => format!("You denied {}", tool.name),
            (Self::Tool(tool), Answer::Deny(Some(words)))
                if tool.words && words.len() <= PROMPT_LIMIT =>
            {
                format!("You denied {}: {words}", tool.name)
            }
            (Self::Plan(_), Answer::Once) => "You approved the plan".to_owned(),
            (Self::Plan(_), Answer::Deny(None)) => "You asked Claude to keep planning".to_owned(),
            (Self::Plan(_), Answer::Deny(Some(words))) if words.len() <= PROMPT_LIMIT => {
                format!("You asked Claude to keep planning: {words}")
            }
            (Self::Questions(asked), Answer::Picked(picked)) => {
                answers(asked, picked)?;
                let mut attached = vec![];
                let named = picked.iter().map(|picked| {
                    let (typed, files) = files::split(picked.other.trim());
                    let mut other = typed.to_owned();
                    if !files.is_empty() {
                        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
                        let gap = if typed.is_empty() { "" } else { " " };
                        other += &format!("{gap}[{}]", names.join(", "));
                    }
                    attached.extend(files);
                    let options = picked.options.clone();
                    Picked { options, other }
                });
                let answers = answers(asked, &named.collect::<Vec<_>>())?;
                let said = asked.iter().filter_map(|q| {
                    let answer = answers.get(&q.text)?.as_str()?;
                    Some(format!("{} → {answer}", q.text))
                });
                let mut said = format!("{ANSWERED}{}", said.collect::<Vec<_>>().join("\n"));
                if attached.is_empty() && !files::split(&said).1.is_empty() {
                    // An agent's own words of a choice must not pass for the user's files.
                    said.push('.');
                }
                said + &files::notes(&attached)
            }
            (Self::Questions(_), Answer::Dismiss) => format!("You dismissed: {}", self.label()),
            _ => return form::said(self, answer),
        })
    }
}

fn questions(input: &Value) -> Option<Vec<Question>> {
    let asked = input["questions"]
        .as_array()?
        .iter()
        .map(|question| {
            let options = match &question["options"] {
                Value::Null => vec![],
                options => options
                    .as_array()?
                    .iter()
                    .map(|option| {
                        Some(Choice {
                            label: text(&option["label"])?,
                            description: text(&option["description"]),
                            preview: text(&option["preview"]),
                        })
                    })
                    .collect::<Option<_>>()?,
            };
            Some(Question {
                text: text(&question["question"])?,
                // OpenCode names it the second way.
                many: question["multiSelect"] == true || question["multiple"] == true,
                other: question["custom"] != false,
                options,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    // The answers go back by the question's words.
    let distinct: BTreeSet<_> = asked.iter().map(|q| &q.text).collect();
    (!asked.is_empty() && distinct.len() == asked.len()).then_some(asked)
}

fn answers(asked: &[Question], picked: &[Picked]) -> Option<Map<String, Value>> {
    if asked.len() != picked.len() {
        return None;
    }
    let mut answers = Map::new();
    for (question, picked) in asked.iter().zip(picked) {
        let options: BTreeSet<_> = picked.options.iter().collect();
        let mut said = options
            .into_iter()
            .map(|&index| {
                let choice = question.options.get(index)?;
                Some(if question.many {
                    choice.label.clone()
                } else {
                    choice.in_words()
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let other = picked.other.trim();
        if !other.is_empty() {
            if !question.other || files::split(other).1.len() > MAX_FILES {
                return None;
            }
            said.push(other.to_owned());
        }
        if other.len() > PROMPT_LIMIT || (!question.many && said.len() > 1) {
            return None;
        }
        if !said.is_empty() {
            answers.insert(question.text.clone(), said.join(", ").into());
        }
    }
    (!answers.is_empty()).then_some(answers)
}

fn denial(message: &str) -> Value {
    json!({"behavior":"deny","message":message})
}

/// What Claude is told. Only an answer this request offers lets the call run, and only as asked.
fn decision(request: &Value, answer: &Answer) -> Value {
    if codex::asked(request) {
        return codex::decision(request, answer);
    }
    if claude_mcp::asked(request) {
        return claude_mcp::decision(request, answer);
    }
    let Some(wants) = Wants::read(request)
        .ok()
        .filter(|wants| wants.said(answer).is_some())
    else {
        return denial("The answer did not fit this request, so it was refused.");
    };
    let mut allowed = json!({"behavior":"allow","updatedInput":request["input"]});
    match (wants, answer) {
        (Wants::Questions(asked), Answer::Picked(picked)) => {
            allowed["updatedInput"]["answers"] = answers(&asked, picked).into();
        }
        (_, Answer::Once) => {}
        (_, Answer::Turn) => {
            let mut rules = request["permission_suggestions"].clone();
            for rule in rules.as_array_mut().into_iter().flatten() {
                // Never the settings file Claude suggests to keep it in.
                rule["destination"] = "session".into();
            }
            allowed["updatedPermissions"] = rules;
        }
        (Wants::Plan(_), Answer::Deny(Some(words))) => {
            return denial(&format!(
                "The user asked you to keep planning and said:\n{words}"
            ));
        }
        (Wants::Plan(_), Answer::Deny(None)) => {
            return denial(
                "The user asked you to keep planning. Revise the plan and call ExitPlanMode again.",
            );
        }
        (_, Answer::Deny(Some(words))) => {
            return denial(&format!("The user denied this action and said:\n{words}"));
        }
        (_, Answer::Dismiss) => {
            return denial(
                "The user dismissed these questions without answering. End your turn and wait for them.",
            );
        }
        _ => return denial("User denied this action."),
    }
    allowed
}

fn respond(frame: &Value, mut decision: Value) -> Value {
    let (id, request) = (&frame["request_id"], &frame["request"]);
    if request["subtype"] != "can_use_tool" && !claude_mcp::asked(request) {
        return json!({"type":"control_response","response":{
            "subtype":"error","request_id":id,"error":"Ruca does not support this request"}});
    }
    if let Some(call) = request["tool_use_id"].as_str() {
        decision["toolUseID"] = call.into();
    }
    json!({"type":"control_response","response":{
        "subtype":"success","request_id":id,"response":decision}})
}

/// Claude's input for a turn that can ask, held open until its result.
pub(super) struct Asker(Sender<Said>);

enum Said {
    Asked(Value),
    Withdrawn(Value),
    /// An MCP server says that a page it wanted opened is done.
    PageDone(Value),
    /// Claude is in Plan mode from now on, or no longer; and whether it tells what it reads.
    Planning(bool, bool),
    /// The same, as a reply begins.
    Begun(bool, bool),
    /// Claude has nothing more to do until something in the background ends.
    Idle,
    /// A message written during the turn was read, or taken back unread.
    Steered(Value, bool),
    /// The subagents and commands that run in the background now, by Claude's ids for them.
    Behind(Vec<String>),
    /// One of them is a monitor.
    Watches(String),
    /// What Claude answered to a request to stop a subagent.
    Stopped(Value),
    Over,
}

impl Asker {
    /// Sends the prompt, then the answers. The thread gives back whether the prompt was sent.
    /// `mode`: whether the chat has full access, and whether this turn starts in Plan mode.
    pub fn start(
        store: Store,
        turn: (Uuid, Uuid),
        mode: (bool, bool),
        input: ChildStdin,
        prompt: String,
    ) -> (Self, JoinHandle<io::Result<()>>) {
        let (sender, frames) = mpsc::channel();
        let work = move || {
            let mut desk = Desk {
                store,
                turn,
                full_access: mode.0,
                planned: mode.1,
                approved: false,
                planning: mode.1,
                input,
                waiting: vec![],
                opened: vec![],
                steerable: false,
                behind: vec![],
                settling: None,
                idle: false,
                monitors: vec![],
                unread: vec![],
            };
            let sent = desk.input.write_all(prompt.as_bytes());
            desk.run(&frames);
            sent
        };
        (Self(sender), thread::spawn(work))
    }

    /// Whether the frame was a request to the user, or the end of one, and nothing else.
    pub fn takes(&self, frame: &Value) -> io::Result<bool> {
        let (said, taken) = match frame["type"].as_str() {
            Some("control_request") => {
                if text(&frame["request_id"]).is_none() {
                    return Err(invalid(
                        "Claude sent a request that cannot be answered, so the turn was ended",
                    ));
                }
                (Said::Asked(frame.clone()), true)
            }
            Some("control_cancel_request") => (Said::Withdrawn(frame["request_id"].clone()), true),
            Some("system") if frame["subtype"] == "elicitation_complete" => {
                (Said::PageDone(frame.clone()), true)
            }
            Some("system") if frame["permissionMode"].is_string() => {
                let planning = frame["permissionMode"] == "plan";
                let said = if frame["subtype"] == "init" {
                    Said::Begun
                } else {
                    Said::Planning
                };
                (said(planning, steers::told(frame)), false)
            }
            Some("system") if frame["subtype"] == "session_state_changed" => {
                if frame["state"] != "idle" {
                    return Ok(false);
                }
                (Said::Idle, false)
            }
            Some("system") if frame["subtype"] == "background_tasks_changed" => {
                (Said::Behind(stops::behind(frame)), false)
            }
            Some("user") if stops::monitor(frame).is_some() => (
                Said::Watches(stops::monitor(frame).unwrap_or_default()),
                false,
            ),
            Some("control_response") if stops::answers(&frame["response"]["request_id"]) => {
                (Said::Stopped(frame["response"].clone()), true)
            }
            Some("command_lifecycle") => {
                let read = frame["state"] == "started";
                if !read && frame["state"] != "cancelled" {
                    return Ok(false);
                }
                (Said::Steered(frame["command_uuid"].clone(), read), false)
            }
            // What still waits belongs to a subagent; without any, without anything in the
            // background, without a reply that follows from its end and without a message Claude
            // has yet to read, its input ends here.
            Some("result") => (Said::Over, false),
            _ => return Ok(false),
        };
        // The desk is closed after the result: Claude itself refuses what it can no longer ask.
        let _ = self.0.send(said);
        Ok(taken)
    }
}

struct Waiting {
    item: Uuid,
    frame: Value,
}

struct Desk {
    store: Store,
    /// The chat and the turn's session.
    turn: (Uuid, Uuid),
    full_access: bool,
    /// This turn started in Plan mode, and whether the user has approved a plan since.
    planned: bool,
    approved: bool,
    /// Claude is in Plan mode now.
    planning: bool,
    input: ChildStdin,
    waiting: Vec<Waiting>,
    opened: Vec<claude_mcp::Opened>,
    /// Claude says which messages it read, so the user can send some into the turn.
    steerable: bool,
    /// What runs in the background. The user can stop it only while the input is open.
    behind: Vec<String>,
    /// The monitors among them.
    monitors: Vec<String>,
    /// Once something ran there: when that last changed or a reply last ended, and whether Claude
    /// has been idle since.
    settling: Option<Instant>,
    idle: bool,
    /// The messages it has yet to read, and whether each was written in Plan mode.
    unread: Vec<(Uuid, bool)>,
}

impl Desk {
    fn run(&mut self, frames: &Receiver<Said>) {
        let mut chats = None;
        let mut over = false;
        while !(over
            && self.waiting.is_empty()
            && self.unread.is_empty()
            && !(self.steerable && (self.held() || self.settles())))
        {
            let said = if self.waiting.is_empty() && !self.steerable {
                frames.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                frames.recv_timeout(POLL)
            };
            if chats.is_none() {
                chats = self.store.chats().ok();
            }
            match said {
                Ok(Said::Over) => {
                    over = true;
                    if self.settling.is_some() {
                        self.changed();
                    }
                }
                Ok(Said::Idle) => {
                    self.idle = true;
                    over |= self.settling.is_some();
                }
                Ok(said @ (Said::Planning(on, told) | Said::Begun(on, told))) => {
                    // The end of what ran in the background gets a reply of its own.
                    over &= !(matches!(said, Said::Begun(..)) && self.settling.is_some());
                    // Whatever mode it reports, a planned turn waits for the approval.
                    self.planning = on || (self.planned && !self.approved);
                    self.steerable |= told;
                    if let Some(chats) = chats.as_ref().filter(|_| self.steerable) {
                        let _ = chats.open_steers(self.turn.1, self.planning);
                    }
                }
                Ok(Said::Steered(id, read)) => {
                    let known = self.unread.len();
                    self.unread.retain(|(unread, _)| id != unread.to_string());
                    // Read after a reply, it gets one of its own.
                    over &= !(read && self.unread.len() < known);
                }
                Ok(Said::Behind(behind)) => {
                    self.behind = behind;
                    self.changed();
                }
                Ok(Said::Watches(monitor)) => self.monitors.push(monitor),
                Ok(Said::Stopped(response)) => {
                    if let Some(chats) = &chats {
                        let _ =
                            chats.subagent_stop_answered(self.turn.1, Provider::Claude, &response);
                    }
                }
                Ok(Said::Withdrawn(id)) => {
                    if let Some(at) = self.at(&id) {
                        let gone = self.waiting.remove(at);
                        if let Some(chats) = &chats {
                            let _ = chats.close_ask(gone.item);
                        }
                    }
                }
                Ok(Said::PageDone(notice)) => {
                    if let Some(chats) = &chats {
                        self.page_done(chats, &notice);
                    }
                }
                // Asked again, it keeps the card it has.
                Ok(Said::Asked(frame)) if self.at(&frame["request_id"]).is_some() => {}
                Ok(Said::Asked(mut frame)) => {
                    if self.planning
                        && let Some(request) = frame["request"].as_object_mut()
                    {
                        // Leave for more than one call can end Plan mode.
                        request.remove("permission_suggestions");
                    }
                    if let Some(decision) = self.settled(&frame["request"]) {
                        self.write(&respond(&frame, decision));
                        continue;
                    }
                    match self.open(chats.as_ref(), &frame) {
                        Ok(item) => self.waiting.push(Waiting { item, frame }),
                        Err(why) if claude_mcp::asked(&frame["request"]) => {
                            // A refusal has no words for Claude, so the user reads them.
                            if let Some(chats) = &chats {
                                let _ = chats.note_refused(self.turn, Provider::Claude, &why);
                            }
                            self.write(&respond(&frame, claude_mcp::refusal()));
                        }
                        Err(why) => self.write(&respond(&frame, denial(&why))),
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let Some(chats) = &chats else { continue };
            if self.steerable {
                self.steer(chats);
                if let Ok(Some((id, task))) = chats.take_subagent_stop(self.turn.1) {
                    self.write(&stops::request(&id, &task));
                }
            }
            for asked in std::mem::take(&mut self.waiting) {
                // A failed read is tried again: it is no answer.
                match chats.take_answer(asked.item, &asked.frame["request"]) {
                    Ok(None) | Err(_) => self.waiting.push(asked),
                    Ok(Some(decision)) => {
                        let request = &asked.frame["request"];
                        if decision["behavior"] == "allow"
                            && request["tool_name"] == PLANNED
                            && request["agent_id"].is_null()
                        {
                            self.leave_plan(chats);
                        }
                        self.keep_opened(&asked, &decision);
                        self.write(&respond(&asked.frame, decision));
                    }
                }
            }
        }
        if let Some(chats) = chats.filter(|_| self.steerable) {
            // Should it fail, the end of the turn does the same.
            let _ = chats.close_steers(self.turn.1);
        }
    }

    /// Writes the next message the user sent into the turn. It answers no card, a plan's neither.
    /// One for each look, so that whatever the store says, the desk sees Claude's end.
    fn steer(&mut self, chats: &Chats) {
        let (chat, session) = self.turn;
        if let Ok(Some(message)) = chats.take_steer(session) {
            // The plan can have been approved since it was sent.
            let turn = Steerable {
                session,
                provider: Provider::Claude,
                plan: self.planning,
            };
            let fits = turn.waits(&message.prompt, message.plan).is_none();
            match chats.steer_line(chat, &message).ok().filter(|_| fits) {
                Some(line) => {
                    self.unread.push((message.id, message.plan));
                    self.send(&line);
                }
                None => {
                    let _ = chats.return_steer(session, &message.id.to_string());
                }
            }
        }
    }

    /// Whether something runs that Claude waits for without end, its input closed or not: closed,
    /// the user could no longer stop it. Monitors it stops by itself ten minutes after its last
    /// reply, but only once the input is closed.
    fn held(&self) -> bool {
        self.behind.iter().any(|task| !self.monitors.contains(task))
    }

    fn changed(&mut self) {
        self.settling = Some(Instant::now());
        self.idle = false;
    }

    /// Whether another reply can still follow from an end in the background, which Claude may
    /// have been told of during the last reply.
    fn settles(&self) -> bool {
        !self.idle && self.settling.is_some_and(|since| since.elapsed() < SETTLE)
    }

    fn at(&self, id: &Value) -> Option<usize> {
        self.waiting
            .iter()
            .position(|asked| asked.frame["request_id"] == *id)
    }

    fn write(&mut self, frame: &Value) {
        self.send(&format!("{frame}\n"));
    }

    fn send(&mut self, line: &str) {
        // It fails only once Claude is gone, which its reader sees too.
        let _ = self
            .input
            .write_all(line.as_bytes())
            .and_then(|()| self.input.flush());
    }

    /// What is decided without the user: no edit while planning, and full access otherwise.
    fn settled(&self, request: &Value) -> Option<Value> {
        let tool = request["tool_name"].as_str()?;
        let why = request["decision_reason_type"].as_str();
        if ["AskUserQuestion", PLANNED].contains(&tool) || !request["input"].is_object() {
            return None;
        }
        if self.planning {
            // Claude's own reason, or an edit for a version that gives none.
            let edits = ["Write", "Edit", "MultiEdit", "NotebookEdit"].contains(&tool);
            return (why == Some("mode") || edits).then(|| {
                denial("You are in Plan mode: change nothing yet. Put it in your plan and call ExitPlanMode to show the plan to the user.")
            });
        }
        if !self.full_access || request["requires_user_interaction"] == true {
            return None;
        }
        // A turn that started in full access asks only for what the user's own rules say to ask.
        let ruled = why == Some("rule") || !request["matched_ask_rule"].is_null();
        Some(if self.approved && !ruled {
            json!({"behavior":"allow","updatedInput":request["input"]})
        } else {
            denial(
                "This chat runs with full access, where Ruca does not ask the user. Tell them what needs their approval: they can choose Ask for approval and send a message.",
            )
        })
    }

    /// The user approved the plan: the turn goes on with what the chat permits by now.
    fn leave_plan(&mut self, chats: &Chats) {
        self.planning = false;
        // Written in Plan mode, they must not be read by a turn that no longer plans.
        for (id, _) in self.unread.clone().iter().filter(|(_, plan)| *plan) {
            self.write(
                &json!({"type":"control_request","request_id":format!("take-back-{id}"),
                "request":{"subtype":"cancel_async_message","message_uuid":id}}),
            );
        }
        if !self.planned || self.approved {
            // Claude went into Plan mode by itself, and goes back to its mode by itself.
            return;
        }
        let (chat, _) = self.turn;
        let options = chats.stored_options(chat).unwrap_or_default();
        let permission = options.permission.as_deref();
        self.full_access = permission == Some("full-access");
        self.approved = true;
        // Left on, the next message is planned again.
        let _ = chats.set_plan_mode(chat, false);
        // With full access Claude asks and the desk allows: a Claude started with leave to skip
        // permissions could use it while planning.
        let mode = if permission == Some("accept-edits") {
            "acceptEdits"
        } else {
            "default"
        };
        self.write(
            &json!({"type":"control_request","request_id":"leave-plan-mode",
            "request":{"subtype":"set_permission_mode","mode":mode}}),
        );
    }

    fn open(&self, chats: Option<&Chats>, frame: &Value) -> Result<Uuid, String> {
        let request = &frame["request"];
        let wants = Wants::read(request)?;
        if self.waiting.len() >= MOST_WAITING {
            return Err("Too many requests wait for the user. Try again later.".to_owned());
        }
        let body = request.to_string();
        if body.len() > REQUEST_LIMIT {
            return Err(
                "This request is too long to show the user in full. Split it into smaller steps."
                    .to_owned(),
            );
        }
        const UNSHOWN: &str = "Ruca could not show this request to the user, so it was refused.";
        chats
            .ok_or(UNSHOWN)?
            .add_ask(self.turn, &wants, &body)
            .map_err(|_| UNSHOWN.to_owned())
    }
}

impl Chats {
    /// Somebody is at the desktop: what the user sends with this handle may ask them.
    pub fn attended(mut self) -> Self {
        self.attended = true;
        self
    }

    /// Whether a turn that the user started by hand can ask them.
    pub(super) fn may_ask(&self, chat: Uuid, provider: Provider) -> io::Result<bool> {
        let able = match provider {
            Provider::Claude => true,
            Provider::Codex => {
                let options = self.stored_options(chat)?;
                codex_server::mode(options.permission.as_deref()).is_some_and(|(_, asks)| asks)
            }
            Provider::Copilot | Provider::Gemini => {
                self.stored_options(chat)?.permission.as_deref() != Some("full-access")
            }
            // It has no permission mode here and asks by its own settings. Version 2 does not ask.
            Provider::OpenCode => true,
            Provider::Unsupported => false,
        };
        Ok(able && !self.keeps_to_its_run(chat, provider)?)
    }

    /// Caller holds the transaction that admits the turn.
    pub(super) fn enable_asks(&self, session: Uuid) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO chat_ask_turns(session) VALUES(?)",
                [session.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub(super) fn asks_enabled(&self, session: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_ask_turns WHERE session=?)",
                [session.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    fn add_ask(&self, turn: (Uuid, Uuid), wants: &Wants, request: &str) -> io::Result<Uuid> {
        let item = Uuid::new_v4();
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let added = tx
            .execute(
                "INSERT INTO chat_asks(item,chat,session,created,label,request,state)
                 SELECT ?1,chat,session,?4,?5,?6,'pending' FROM turns
                 WHERE chat=?2 AND session=?3 AND state='running'",
                params![
                    item.to_string(),
                    turn.0.to_string(),
                    turn.1.to_string(),
                    now(),
                    wants.label(),
                    request
                ],
            )
            .map_err(db_err)?;
        if added != 1 {
            return Err(invalid("The turn has ended"));
        }
        if let Wants::Plan(plan) = wants {
            plans::keep(&tx, item, &plan.text)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(item)
    }

    fn close_ask(&self, item: Uuid) -> io::Result<()> {
        self.db
            .execute(
                "UPDATE chat_asks SET state='closed',request=NULL
                 WHERE item=? AND state IN ('pending','answered')",
                [item.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The decision for the request, taken once. None while nobody answered.
    fn take_answer(&self, item: Uuid, request: &Value) -> io::Result<Option<Value>> {
        let row: Option<(String, Option<String>)> = self
            .db
            .query_row(
                "SELECT state,answer FROM chat_asks WHERE item=?",
                [item.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let refused = if codex::asked(request) {
            codex::refusal(request)
        } else if claude_mcp::asked(request) {
            claude_mcp::refusal()
        } else {
            denial("This request ended without an answer from the user.")
        };
        let answer = match row {
            Some((state, _)) if state == "pending" => return Ok(None),
            Some((state, Some(answer))) if state == "answered" => answer,
            _ => return Ok(Some(refused)),
        };
        // Freed space in the file must not keep what was typed.
        let _ = self.db.pragma_update(None, "secure_delete", true);
        // Only for the very request the user was shown.
        let taken = self
            .db
            .execute(
                "UPDATE chat_asks SET state='done',request=NULL
                 WHERE item=? AND state='answered' AND request=? AND answer=?",
                params![item.to_string(), request.to_string(), answer],
            )
            .map_err(db_err)?;
        Ok(Some(match serde_json::from_str(&answer) {
            Ok(answer) if taken == 1 => decision(request, &answer),
            _ => refused,
        }))
    }

    /// Answers a request that waits. False when it no longer does: another window answered it,
    /// or its turn ended.
    pub fn answer_ask(&self, chat: Uuid, item: Uuid, answer: &Answer) -> io::Result<bool> {
        self.reconcile(chat)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let request: Option<(String, String)> = tx
            .query_row(
                "SELECT a.request,a.session FROM chat_asks a JOIN turns t ON t.session=a.session
                 WHERE a.item=? AND a.chat=? AND a.state='pending' AND t.state='running'",
                params![item.to_string(), chat.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((request, session)) = request else {
            return Ok(false);
        };
        let request = serde_json::from_str(&request)?;
        let wants = Wants::read(&request).map_err(invalid)?;
        let unfit = || invalid("Choose one of the answers shown");
        let mut said = wants.said(answer).ok_or_else(unfit)?;
        let mut stored = serde_json::to_string(answer)?;
        if let Answer::Deny(Some(words)) = answer
            && codex::hears_apart(&request)
        {
            // With the answer or not at all, so that they neither get lost nor go twice.
            let session = session.parse().map_err(io::Error::other)?;
            self.say_next(&tx, (chat, session), item, words)?;
            said = wants.said(&Answer::Deny(None)).ok_or_else(unfit)?;
            stored = serde_json::to_string(&Answer::Deny(None))?;
        }
        tx.execute(
            "UPDATE chat_asks SET state='answered',answer=?,said=? WHERE item=?",
            params![stored, said, item.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(true)
    }

    /// The requests of the turns `shown`, and every one that waits, oldest first.
    pub fn asks(
        &self,
        chat: Uuid,
        shown: Option<std::ops::RangeInclusive<u64>>,
    ) -> io::Result<Vec<Ask>> {
        let (first, last) = shown.map_or((1, 0), |shown| (*shown.start(), *shown.end()));
        let mut query = self
            .db
            .prepare_cached(
                "SELECT a.item,t.number,a.created,a.label,a.request,a.state,a.said,p.plan
                 FROM chat_asks a JOIN turns t ON t.session=a.session
                 LEFT JOIN chat_plans p ON p.id=a.item
                 WHERE a.chat=?1 AND (a.state='pending' OR t.number BETWEEN ?2 AND ?3)
                 ORDER BY a.rowid",
            )
            .map_err(db_err)?;
        let mut rows = query
            .query(params![chat.to_string(), first, last])
            .map_err(db_err)?;
        let mut asks = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let label: String = row.get(3).map_err(db_err)?;
            let state: String = row.get(5).map_err(db_err)?;
            let said: Option<String> = row.get(6).map_err(db_err)?;
            let request: Option<String> = row.get(4).map_err(db_err)?;
            let request = request.filter(|_| state == "pending");
            let request: Value = request.map_or(Ok(Value::Null), |r| serde_json::from_str(&r))?;
            let (said, files) = match &said {
                Some(said) if said.starts_with(ANSWERED) => {
                    let (said, files) = files::split(said);
                    (Some(said), files)
                }
                said => (said.as_deref(), vec![]),
            };
            asks.push(Ask {
                item: (row.get::<_, String>(0).map_err(db_err)?)
                    .parse()
                    .map_err(io::Error::other)?,
                turn: row.get(1).map_err(db_err)?,
                at_ms: row.get(2).map_err(db_err)?,
                subagent: text(&request["agent_id"]).is_some(),
                waiting: Wants::read(&request).ok(),
                plan: row.get(7).map_err(db_err)?,
                said: match said {
                    Some(said) if state == "closed" => {
                        format!("{said} · The turn ended before the agent got this answer")
                    }
                    Some(said) => said.to_owned(),
                    None => format!("Ended without an answer: {label}"),
                },
                pictures: images::shown(&self.db, chat, &files)?,
                files,
            });
        }
        Ok(asks)
    }
}

#[cfg(test)]
mod tests;
