use super::*;
use serde_json::json;
use std::time::Instant;

fn frame(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// One line of Claude's stream, for the block at `index` of the message `id`.
fn claude(kind: &str, index: u64, more: Value) -> Value {
    let mut event = json!({"type":kind,"index":index});
    for (key, value) in more.as_object().unwrap() {
        event[key] = value.clone();
    }
    json!({"type":"stream_event","parent_tool_use_id":null,"event":event})
}

fn begins(id: &str) -> Value {
    claude("message_start", 0, json!({"message":{"id":id}}))
}

fn text(index: u64, more: &str) -> Value {
    let delta = json!({"type":"text_delta","text":more});
    claude("content_block_delta", index, json!({ "delta": delta }))
}

fn block(index: u64, kind: &str) -> Value {
    let block = json!({"type":kind,"text":""});
    claude(
        "content_block_start",
        index,
        json!({ "content_block": block }),
    )
}

fn whole(id: &str, content: Value) -> Value {
    json!({"type":"assistant","parent_tool_use_id":null,"message":{"id":id,"content":content}})
}

/// The worker's loop, as far as it matters here.
struct Turn {
    live: Writer,
    answer: String,
    steps: Vec<Step>,
    now: u64,
}

impl Turn {
    fn new(dir: &Path, provider: Provider) -> Self {
        let mut live = Writer::at(dir, provider);
        live.thread = "own".into();
        Self {
            live,
            answer: String::new(),
            steps: vec![],
            now: 1000,
        }
    }

    /// What a window shows after the event.
    fn hears(&mut self, event: &Value) -> String {
        self.now += 1;
        if !self.live.hears(event) {
            steps::observe(&mut self.steps, self.live.provider, event, self.now);
            let said = match self.live.provider {
                Provider::Claude => claude_said(event)
                    .filter(|_| event["type"] == "assistant")
                    .or_else(|| self.live.left(event)),
                Provider::Codex if event["method"] == "item/completed" => {
                    let own = event["params"]["threadId"] == "own";
                    let text = event["params"]["item"]["text"].as_str();
                    text.filter(|_| own).map(str::to_owned)
                }
                _ => event["part"]["text"].as_str().map(str::to_owned),
            };
            if let Some(said) = said {
                if !(self.live.glued() || self.answer.is_empty()) {
                    let gap = self.live.shared.state().live.gap.clone();
                    self.answer.push_str(&gap);
                }
                self.answer.push_str(&said);
            }
            self.live.settle(self.answer.len(), &self.steps);
        }
        self.shown()
    }

    fn shown(&self) -> String {
        let state = self.live.shared.state();
        let live = &state.live;
        live.reply(&self.answer).unwrap_or(self.answer.clone())
    }

    fn thought(&self) -> Option<String> {
        let state = self.live.shared.state();
        let live = &state.live;
        let step = self.steps.iter().find_map(|step| live.step(step));
        step.or_else(|| live.thinking(&self.steps))?.detail
    }

    fn printed(&self, id: &str) -> Option<String> {
        let step = Step {
            id: Some(id.into()),
            ..steps::step("Ran", "make")
        };
        self.live.shared.state().live.step(&step)?.output
    }
}

#[test]
fn claudes_messages_grow_and_each_is_there_once_when_it_is_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Claude);
    turn.hears(&begins("m1"));
    turn.hears(&block(0, "thinking"));
    let think = |words: &str| {
        let delta = json!({"type":"thinking_delta","thinking":words});
        claude("content_block_delta", 0, json!({ "delta": delta }))
    };
    turn.hears(&think("Let me "));
    turn.hears(&think("see"));
    assert_eq!(turn.thought().as_deref(), Some("Let me see"));
    turn.hears(&whole(
        "m1",
        json!([{"type":"thinking","thinking":"Let me see."}]),
    ));
    assert_eq!(turn.thought(), None);
    assert_eq!(turn.steps[0].detail.as_deref(), Some("Let me see."));
    turn.hears(&claude("content_block_stop", 0, json!({})));
    turn.hears(&block(1, "text"));
    assert_eq!(turn.hears(&text(1, "안")), "안");
    assert_eq!(turn.hears(&text(1, "녕\n")), "안녕\n");
    // A subagent streams beside it.
    let mut other = text(1, "aside");
    other["parent_tool_use_id"] = "toolu_1".into();
    assert_eq!(turn.hears(&other), "안녕\n");
    let mut other = whole("m9", json!([{"type":"text","text":"aside"}]));
    other["parent_tool_use_id"] = "toolu_1".into();
    assert_eq!(turn.hears(&other), "안녕\n");
    let said = json!([{"type":"text","text":"안녕\n"}]);
    assert_eq!(turn.hears(&whole("m1", said)), "안녕\n");
    assert_eq!(turn.answer, "안녕\n");
    turn.hears(&claude("content_block_stop", 1, json!({})));
    // An empty block never comes whole, and is not said to be the next one.
    turn.hears(&block(2, "text"));
    assert_eq!(turn.hears(&text(2, " ")), "안녕\n");
    turn.hears(&block(3, "text"));
    assert_eq!(turn.hears(&text(3, "Two")), "안녕\n\n\nTwo");
    turn.hears(&block(4, "text"));
    assert_eq!(turn.hears(&text(4, "Three")), "안녕\n\n\nTwo\n\nThree");
    let two = whole("m1", json!([{"type":"text","text":"Two"}]));
    assert_eq!(turn.hears(&two), "안녕\n\n\nTwo\n\nThree");
    let three = whole("m1", json!([{"type":"text","text":"Three"}]));
    assert_eq!(turn.hears(&three), "안녕\n\n\nTwo\n\nThree");
    assert_eq!(turn.answer, "안녕\n\n\nTwo\n\nThree");
    turn.hears(&begins("m2"));
    assert_eq!(turn.live.shared.state().live.messages, []);
}

#[test]
fn what_claude_said_before_a_connection_broke_stays_and_the_rest_goes_on_from_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Claude);
    let resume = json!({"type":"user","isSynthetic":true,"parent_tool_use_id":null,
        "message":{"role":"user","content":[{"type":"text","text":"Your response was cut off."}]}});
    for (id, more) in [("m1", "One wo"), ("m2", "rd and an"), ("m3", "other")] {
        turn.hears(&begins(id));
        turn.hears(&block(0, "text"));
        turn.hears(&text(0, more));
        if id != "m3" {
            let before = turn.shown();
            assert_eq!(turn.hears(&resume), before);
            assert_eq!(turn.answer, before);
        }
    }
    assert_eq!(turn.shown(), "One word and another");
    turn.hears(&whole("m3", json!([{"type":"text","text":"other"}])));
    assert_eq!(turn.answer, "One word and another");
    // The next message is one of its own.
    turn.hears(&begins("m4"));
    turn.hears(&block(0, "text"));
    assert_eq!(turn.hears(&text(0, "Next")), "One word and another\n\nNext");
    // The same words of a skill or a tool say nothing about a message that is whole.
    turn.hears(&whole("m4", json!([{"type":"text","text":"Next"}])));
    turn.hears(&resume);
    turn.hears(&begins("m5"));
    turn.hears(&block(0, "text"));
    assert_eq!(
        turn.hears(&text(0, "Last")),
        "One word and another\n\nNext\n\nLast"
    );
}

#[test]
fn a_request_that_is_made_again_says_it_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Claude);
    turn.hears(&begins("m1"));
    turn.hears(&block(0, "text"));
    assert_eq!(turn.hears(&text(0, "Half")), "Half");
    assert_eq!(turn.hears(&begins("m2")), "");
    turn.hears(&block(0, "text"));
    turn.hears(&text(0, "Half"));
    // One that does not stream, in place of the one that did.
    let all = whole("m3", json!([{"type":"text","text":"Half and all"}]));
    assert_eq!(turn.hears(&all), "Half and all");
    assert!(turn.live.shared.state().live.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Codex);
    turn.hears(&codex("item/agentMessage/delta", "own", "m", "Half"));
    turn.hears(&codex("item/reasoning/summaryTextDelta", "own", "r", "Hm"));
    let error = json!({"method":"error","params":{"threadId":"own","willRetry":true}});
    assert_eq!(turn.hears(&error), "");
    assert_eq!(turn.thought(), None);
    assert_eq!(
        turn.hears(&codex("item/agentMessage/delta", "own", "m", "All")),
        "All"
    );
}

fn codex(method: &str, thread: &str, item: &str, delta: &str) -> Value {
    json!({"method":method,"params":{"threadId":thread,"itemId":item,"delta":delta}})
}

fn codex_whole(thread: &str, item: Value) -> Value {
    json!({"method":"item/completed","params":{"threadId":thread,"item":item}})
}

#[test]
fn codex_tells_of_several_at_once_and_of_its_subagents() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Codex);
    turn.hears(&codex(
        "item/reasoning/summaryTextDelta",
        "own",
        "r",
        "**Plan**",
    ));
    let part = json!({"method":"item/reasoning/summaryPartAdded","params":{
        "threadId":"own","itemId":"r","summaryIndex":1}});
    turn.hears(&part);
    turn.hears(&codex(
        "item/reasoning/summaryTextDelta",
        "own",
        "r",
        "Do it",
    ));
    assert_eq!(turn.thought().as_deref(), Some("**Plan**\nDo it"));
    turn.hears(&codex_whole("own", json!({"id":"r","type":"reasoning"})));
    assert_eq!(turn.thought(), None);

    let said = |id, more| codex("item/agentMessage/delta", "own", id, more);
    turn.hears(&said("a", "One"));
    turn.hears(&said("b", "Two"));
    turn.hears(&codex("item/agentMessage/delta", "helper", "c", "aside"));
    assert_eq!(turn.hears(&said("a", "!")), "One!\n\nTwo");
    turn.hears(&codex_whole(
        "own",
        json!({"id":"a","type":"agentMessage","text":"One!"}),
    ));
    assert_eq!(
        (turn.shown().as_str(), turn.answer.as_str()),
        ("One!\n\nTwo", "One!")
    );

    let ran = |thread, more| codex("item/commandExecution/outputDelta", thread, "x", more);
    turn.hears(&ran("helper", "\u{1b}[31mred"));
    turn.hears(&ran("helper", "\u{1b}["));
    assert_eq!(turn.printed("x").as_deref(), Some("red"));
    // A character in two halves.
    turn.hears(&ran("helper", "0m\r\nblue \u{fffd}"));
    assert_eq!(turn.printed("x").as_deref(), Some("red\nblue"));
    turn.hears(&codex_whole(
        "helper",
        json!({"id":"x","type":"commandExecution"}),
    ));
    assert_eq!(turn.printed("x"), None);
}

#[test]
fn open_codes_parts_and_what_its_command_prints() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::OpenCode);
    let part = |kind: &str, part: Value| json!({"type":kind,"sessionID":"ses_1","part":part});
    turn.hears(&part(
        "text_part",
        json!({"id":"p1","type":"text","text":""}),
    ));
    let more = |id: &str, more: &str| part("text_delta", json!({"id":id,"delta":more}));
    turn.hears(&more("p1", "One"));
    // Those of a thought are told the same way.
    turn.hears(&more("p0", "Hm"));
    assert_eq!(turn.shown(), "One");
    let so_far = json!({"id":"p1","type":"text","text":"One t"});
    assert_eq!(turn.hears(&part("text_part", so_far)), "One t");
    let printing = |all: &str| {
        let state = json!({"status":"running","metadata":{"output":all}});
        part(
            "tool_output",
            json!({"id":"p2","type":"tool","tool":"bash","state":state}),
        )
    };
    turn.hears(&printing("a\n"));
    turn.hears(&printing("a\nb\n"));
    assert_eq!(turn.printed("p2").as_deref(), Some("a\nb"));
    // Of a long one it tells only the end.
    turn.hears(&printing("...\n\nb\nc"));
    assert_eq!(turn.printed("p2").as_deref(), Some("...\n\nb\nc"));
    let all = json!({"id":"p1","type":"text","text":"One two"});
    assert_eq!(turn.hears(&part("text", all)), "One two");
    turn.hears(&part(
        "text_part",
        json!({"id":"p3","type":"text","text":"Three"}),
    ));
    assert_eq!(turn.shown(), "One two\nThree");
    let retry = json!({"type":"session_status","sessionID":"ses_1","status":{"type":"retry"}});
    assert_eq!(turn.hears(&retry), "One two");
}

#[test]
fn a_window_has_what_the_worker_has_however_it_came_and_whenever_it_looks() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Writer::at(dir.path(), Provider::Codex);
    let mut reader = Reader::at(dir.path());
    let mut dice = 7u64;
    for _ in 0..2000 {
        dice = (dice.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
        let roll = (dice >> 33) as usize;
        let id = format!("i{}", roll % 5);
        let more = "가 b\n\"".repeat(roll % 40);
        writer.shared.tell(match roll % 11 {
            0..4 => Op::Message(id, more),
            4 => Op::Thought(Thought {
                id: "t".into(),
                after: roll % 3,
                started_ms: 1,
                words: more,
            }),
            5..9 => Op::Printed {
                id,
                text: more.repeat(roll % 9),
                anew: roll.is_multiple_of(7),
            },
            _ => Op::Kept {
                gone: vec![id, "t".into()],
                after: roll,
                glued: roll.is_multiple_of(2),
            },
        });
        reader.read();
        thread::sleep(Duration::from_millis(1));
    }
    let live = writer.shared.state().live.clone();
    drop(writer);
    let mut late = Reader::at(dir.path());
    assert!(late.read());
    reader.read();
    assert_eq!(late.live(), &live);
    assert_eq!(reader.live(), &live);
    assert!(live.kept > 100);
}

#[test]
fn a_window_reads_on_where_it_was_and_only_whole_lines() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let mut reader = Reader::at(dir.path());
    let mut other = Reader::at(dir.path());
    let add = |text: &str| {
        let mut options = OpenOptions::new();
        let mut file = options.append(true).create(true).open(&file).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    };
    add("ruca-live-1 one");
    assert!(!reader.read());
    add("\n{\"Message\":[\"a\",\"Hel\"]}\n{\"Message\":[\"a\",\"lo");
    assert!(reader.read());
    assert_eq!(reader.live().reply("").as_deref(), Some("Hel"));
    assert!(!reader.read());
    // What a later Ruca adds is passed over.
    add("\"]}\n{\"Sung\":1}\n");
    assert!(reader.read() && other.read());
    assert_eq!(reader.live().reply("").as_deref(), Some("Hello"));
    assert_eq!(reader.live(), other.live());
    // The answer moved on, so this is older.
    assert_eq!(reader.live().reply("Hello"), None);

    fs::write(&file, "ruca-live-1 two\n{\"Message\":[\"b\",\"New\"]}\n").unwrap();
    assert!(reader.read());
    assert_eq!(reader.live().reply("").as_deref(), Some("HelloNew"));
    fs::write(&file, "ruca-live-2 x\n{\"Message\":[\"b\",\"New\"]}\n").unwrap();
    assert!(reader.read());
    assert!(reader.live().is_empty());
    assert!(!reader.read());
    fs::remove_file(&file).unwrap();
    assert!(!reader.read());
}

/// As one window reads the file while the worker replaces it, and another once the turn is over.
#[test]
fn a_file_that_someone_reads_is_started_anew_and_removed() {
    let root = tempfile::tempdir().unwrap();
    let turn = Uuid::new_v4().to_string();
    let dir = root.path().join(&turn);
    fs::create_dir(&dir).unwrap();
    let writer = Writer::at(&dir, Provider::Claude);
    let mut reader = Reader::at(&dir);
    let mut until = |shown: &str| {
        let end = Instant::now() + Duration::from_secs(20);
        while reader.live().reply("").as_deref() != Some(shown) {
            assert!(Instant::now() < end, "still {:?}", reader.live());
            thread::sleep(Duration::from_millis(5));
            reader.read();
        }
    };
    writer.message("a", "One");
    until("One");
    let mut held = File::open(dir.join(FILE)).unwrap();
    let before = fs::read(dir.join(FILE)).unwrap();
    writer.shared.state().whole = true;
    writer.message("a", " two");
    until("One two");
    assert!(!fs::read(dir.join(FILE)).unwrap().starts_with(&before));
    // Whoever still has the old one reads that to its end.
    let mut old = Vec::new();
    held.read_to_end(&mut old).unwrap();
    assert_eq!(old, before);
    writer.message("a", " three");
    until("One two three");

    let held = File::open(dir.join(FILE)).unwrap();
    drop(writer);
    forget(root.path(), &turn);
    assert!(!dir.join(FILE).exists());
    drop(held);
    assert!(!dir.join("live.next").exists());
    assert!(reader.read() && reader.live().is_empty());
}

#[test]
fn the_last_write_bounds_messages_and_thoughts_even_if_the_writer_was_busy() {
    let dir = tempfile::tempdir().unwrap();
    let shared = Shared::default();
    let thought = |id: &str, size| {
        Op::Thought(Thought {
            id: id.to_owned(),
            words: "x".repeat(size),
            ..Default::default()
        })
    };
    // Queue a whole final batch before letting its writer run.
    shared.tell(thought("first", 2 * THOUGHTS));
    assert_eq!(
        shared.state().live.thought.as_ref().unwrap().words.len(),
        THOUGHTS
    );
    for _ in 0..128 {
        shared.tell(Op::Message("answer".into(), "한".repeat(100)));
        shared.tell(thought("last", 4096));
    }
    let expected = {
        let mut state = shared.state();
        assert!(state.whole && state.new.is_empty());
        state.over = true;
        state.live.clone()
    };
    write(&shared, &dir.path().join(FILE));
    let mut reader = Reader::at(dir.path());
    assert!(reader.read());
    assert_eq!(reader.live(), &expected);
    assert_eq!(reader.live().reply("").unwrap(), "한".repeat(12800));
    assert!(fs::metadata(dir.path().join(FILE)).unwrap().len() < LONG);
}

#[test]
fn nothing_grows_without_an_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Codex);
    let ran = |more: &str| codex("item/commandExecution/outputDelta", "own", "x", more);
    let line = "가나다라 the same line again and again\n".repeat(100);
    for _ in 0..2000 {
        turn.hears(&ran(&line));
    }
    turn.hears(&ran("the end\n"));
    for _ in 0..1200 {
        turn.hears(&codex(
            "item/agentMessage/delta",
            "own",
            "m",
            &"가".repeat(400),
        ));
        turn.hears(&codex("item/reasoning/summaryTextDelta", "own", "r", &line));
    }
    let printed = turn.printed("x").unwrap();
    assert!(printed.len() <= PRINTED && printed.len() > PRINTED_END / 2);
    assert!(printed.starts_with("…\n가나다라 the") && printed.ends_with("again\nthe end"));
    let shown = turn.shown();
    assert!(shown.len() <= RESULT_LIMIT && shown.len() > RESULT_LIMIT - 4);
    assert!(turn.thought().unwrap().chars().count() <= 8 * 1024 + 1);
    let live = turn.live.shared.state().live.clone();
    drop(turn);
    // 9 MB came. All of it that is left is there, and not much more was kept of the rest.
    let mut reader = Reader::at(dir.path());
    assert!(reader.read());
    assert_eq!(reader.live(), &live);
    let long = fs::metadata(dir.path().join(FILE)).unwrap().len();
    assert!(long < 6 * RESULT_LIMIT as u64, "{long}");
}

#[test]
fn a_reply_is_written_at_a_steady_pace_and_nothing_when_nothing_comes() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Codex);
    let file = dir.path().join(FILE);
    let begun = Instant::now();
    let (mut sizes, mut last) = (0, 0);
    // 100 KB in 1 second, 5,000 parts.
    for _ in 0..5000 {
        turn.hears(&codex(
            "item/agentMessage/delta",
            "own",
            "m",
            "twenty bytes or so. ",
        ));
        let now = fs::metadata(&file).map_or(0, |file| file.len());
        sizes += u32::from(now != last);
        last = now;
        thread::sleep(Duration::from_micros(200));
    }
    // The look can come in the middle of a write, and then sees two.
    let most = 2 * (begun.elapsed().as_millis() / PACE.as_millis() + 2);
    assert!(u128::from(sizes) <= most, "{sizes} writes, not {most}");
    thread::sleep(3 * PACE);
    let long = fs::metadata(&file).unwrap().len();
    assert!((100_000..130_000).contains(&long), "{long}");
    thread::sleep(3 * PACE);
    assert_eq!(fs::metadata(&file).unwrap().len(), long);
}

#[test]
fn only_a_claude_that_says_so_first_is_started_without_the_option() {
    let said = |said: &str| unknown(&io::Error::other(said.to_owned()));
    let option = "error: unknown option '--include-partial-messages'";
    for status in ["exit status: 1", "exit code: 1"] {
        assert!(said(&format!("claude exited with {status}: {option}")));
    }
    // It ran before it said this, or another agent speaks of it.
    for other in [
        "claude exited with exit status: 1: Done.\n",
        "claude exited with exit status: 1: A hook failed: ",
        "claude exited with exit status: 2: ",
        "codex exited with exit status: 1: ",
        "provider error: ",
    ] {
        assert!(!said(&format!("{other}{option}")), "{other}");
    }
    assert!(!said(
        "claude exited with exit status: 1: error: unknown option '--verbose'"
    ));
}

#[test]
fn a_thought_goes_on_when_the_turn_has_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let mut turn = Turn::new(dir.path(), Provider::Codex);
    let notice = Step {
        notice: Some(crate::chat::decided::Notice::Warned),
        ..steps::step("Codex warning", "Old")
    };
    turn.steps.push(notice.clone());
    turn.live.settle(0, &turn.steps);
    turn.hears(&codex("item/reasoning/summaryTextDelta", "own", "r", "Hm"));
    assert_eq!(turn.thought().as_deref(), Some("Hm"));
    turn.steps.push(notice);
    turn.live.settle(0, &turn.steps);
    assert_eq!(turn.thought().as_deref(), Some("Hm"));
    // What the agent did next stands for it.
    turn.steps.push(steps::step("Ran", "make"));
    assert_eq!(turn.thought(), None);
}

#[test]
fn a_step_shows_live_words_only_while_it_is_at_work() {
    let line = r#"{"printed":[["c1","one\n"]],"thought":{"id":"thought","after":0,"started_ms":1,"words":"Hm"},
        "kept":0,"after":0,"gap":"","glued":false,"messages":[]}"#;
    let live: Live = serde_json::from_value(frame(line)).unwrap();
    let ran = Step {
        id: Some("c1".into()),
        ..steps::step("Ran", "make")
    };
    assert_eq!(live.step(&ran).unwrap().output.as_deref(), Some("one"));
    let ended = |step: &Step| Step {
        ended_ms: Some(1),
        ..step.clone()
    };
    assert!(live.step(&ended(&ran)).is_none());
    let thought = steps::step(THOUGHT, "");
    assert_eq!(live.step(&thought).unwrap().detail.as_deref(), Some("Hm"));
    assert!(live.step(&ended(&thought)).is_none());
    // The step of the thought is there already, or there is none.
    assert!(live.thinking(&[thought]).is_none());
    assert!(live.thinking(&[ran]).is_none());
    assert_eq!(live.thinking(&[]).unwrap().detail.as_deref(), Some("Hm"));
}

#[test]
fn peer_reply_only_reads_assistant_text_of_the_original_session() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(root.path())?;
    let first = Uuid::new_v4();
    let other = Uuid::new_v4();
    let path = |id: Uuid| store.root.join(id.to_string()).join(FILE);
    for id in [first, other] {
        crate::private::directory(path(id).parent().unwrap())?;
    }
    let mut peer = Reader::new(&store, first);
    assert!(!peer.read_peer(first)?);
    let live = Live {
        messages: vec![("part".into(), "preview".into())],
        printed: vec![("tool".into(), "private output".into())],
        thought: Some(Thought {
            words: "private notes".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    drop(begin(&path(first), &live)?);
    let mut desktop = Reader::new(&store, first);
    assert!(desktop.read());
    assert_eq!(desktop.live(), &live);
    assert!(peer.read_peer(first)?);
    assert_eq!(peer.live().reply("").as_deref(), Some("preview"));
    assert!(peer.live().thought.is_none() && peer.live().printed.is_empty());
    assert!(!peer.read_peer(first)?);
    assert!(peer.live().reply("already committed").is_none());
    fs::rename(path(first), path(other))?;
    let mut other_reader = Reader::new(&store, other);
    assert!(other_reader.read_peer(other).is_err());
    assert!(peer.read_peer(first)? && peer.live().is_empty());
    // A legacy file cannot attest its session.
    let legacy = format!(
        "ruca-live-1 {}\n{}\n",
        Uuid::new_v4().simple(),
        serde_json::to_string(&Op::All(live))?
    );
    fs::write(path(other), legacy)?;
    assert!(!other_reader.read_peer(other)?);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(path(other), path(first))?;
        assert!(peer.read_peer(first).is_err());
    }
    Ok(())
}
