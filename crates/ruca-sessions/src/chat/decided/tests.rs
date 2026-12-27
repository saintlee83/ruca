use super::*;
use serde_json::json;

fn told(provider: Provider, events: &[Value]) -> Vec<(Option<Notice>, String)> {
    let db = Connection::open_in_memory().unwrap();
    let turn = Uuid::nil();
    let mut steps = vec![];
    for event in events {
        Tracker { db: &db, turn }.observe(&mut steps, provider, event, 0);
    }
    steps
        .iter()
        .map(|step| (step.notice, words(step)))
        .collect()
}

fn informational(said: &str, outcome: Value) -> Value {
    json!({"type":"system","subtype":"informational","content":said,"level":"warning",
        "prevent_continuation":true,"prompt_submit_outcome":outcome})
}

fn result(said: &str, ending: Value) -> Value {
    json!({"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":said,
        "prompt_ending":ending})
}

const SENTENCE: &str = "UserPromptSubmit operation blocked by hook:\n[KEY=abc check]: Deploys are frozen\n\n\nOriginal prompt: ship it";

#[test]
fn a_message_claude_did_not_get_is_told_once_without_the_hooks_command() {
    let held = |said: &str| vec![(Some(Notice::Held), said.to_owned())];
    let outcome =
        json!({"kind":"blocked_by_hook","prompt_kept":false,"reason":"Deploys are frozen"});
    let now = informational(SENTENCE, outcome);
    let end = result(SENTENCE, json!({"kind":"blocked_by_hook"}));
    let said = "Blocked by hook: Deploys are frozen";
    assert_eq!(
        told(Provider::Claude, &[now.clone(), end.clone()]),
        held(said)
    );
    assert!(is_held(&end));
    // An older one only has the words, or only the result.
    let before = informational(SENTENCE, Value::Null);
    assert_eq!(told(Provider::Claude, &[before]), held(said));
    let before = result(SENTENCE, Value::Null);
    assert_eq!(
        told(Provider::Claude, std::slice::from_ref(&before)),
        held(said)
    );
    assert!(is_held(&before));
    let stopped = "Operation stopped by hook: Not on Fridays";
    let outcome = json!({"kind":"stopped_by_hook","prompt_kept":true,"reason":"Not on Fridays"});
    let events = [
        informational(stopped, outcome),
        result(stopped, json!({"kind":"stopped_by_hook"})),
    ];
    assert_eq!(
        told(Provider::Claude, &events),
        held("Hook stopped: Not on Fridays")
    );
    let silent = "UserPromptSubmit operation blocked by hook:\n\n\nOriginal prompt: ship it";
    assert_eq!(
        told(Provider::Claude, &[result(silent, Value::Null)]),
        held("Blocked by hook.")
    );
    let unsure = "A hook gave no usable answer, so your message was not sent.";
    let events = [informational(unsure, json!({"kind":"no_verdict"}))];
    assert_eq!(
        told(Provider::Claude, &events),
        held(&format!("Claude stopped: {unsure}"))
    );
    // A reply that quotes it, and what a command printed.
    let mut reply = result(SENTENCE, Value::Null);
    reply["num_turns"] = 1.into();
    for other in [reply, result("Total cost: $0", Value::Null)] {
        assert!(!is_held(&other));
        assert_eq!(told(Provider::Claude, &[other]), []);
    }
}

#[test]
fn claude_tells_of_another_model_of_failed_hooks_and_of_warnings() {
    let block = json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[
        {"type":"fallback","from":{"model":"claude-fable-5-2"},"to":{"model":"claude-opus-5-6"}}]}});
    let mut inside = block.clone();
    inside["parent_tool_use_id"] = "toolu_1".into();
    let system = |subtype: &str, scope: Value, to: &str| {
        json!({"type":"system","subtype":subtype,"trigger":"refusal","scope":scope,
            "original_model":"claude-opus-5-6","fallback_model":to})
    };
    let failed = json!({"type":"system","subtype":"hook_response","hook_name":"SessionStart:startup",
        "hook_event":"SessionStart","output":"broken\n","stdout":"","exit_code":1,"outcome":"error",
        "stderr":"\u{1b}[31mbroken\u{1b}[0m at https://user:pass@example.com/x?token=abc\u{202e}\n"});
    let mut fine = failed.clone();
    fine["outcome"] = "success".into();
    let unsure = "A hook gave no usable answer, so it didn't check this action.";
    let warning =
        json!({"type":"system","subtype":"informational","level":"warning","content":unsure});
    let mut less = warning.clone();
    less["level"] = "notice".into();
    let feedback = json!({"type":"user","isSynthetic":true,"parent_tool_use_id":null,
        "message":{"content":[{"type":"text","text":"Stop hook feedback:\n[make check]: Verify it\n"}]}});
    let mut typed = feedback.clone();
    typed["isSynthetic"] = Value::Null;
    let mut long = feedback.clone();
    long["message"]["content"][0]["text"] =
        "Stop hook feedback:\n[KEY=abc \\\n  check]: Tests fail\n[make check]: Verify it".into();
    let events = [
        failed.clone(),
        failed,
        fine,
        inside,
        block.clone(),
        block,
        system("model_fallback", Value::Null, "claude-sonnet-5-6"),
        system(
            "model_refusal_fallback",
            "session".into(),
            "claude-opus-4-8",
        ),
        system("model_refusal_fallback", "local".into(), "claude-haiku-5"),
        system("model_fallback", Value::Null, "claude-opus-5-6"),
        warning,
        less,
        typed,
        feedback,
        long,
    ];
    let told = told(Provider::Claude, &events);
    let warned = Some(Notice::Warned);
    let decided = Some(Notice::Decided);
    let said = |kind, said: &str| (kind, said.to_owned());
    assert_eq!(
        told,
        [
            said(
                warned,
                "Claude SessionStart:startup hook failed (exit code 1): broken at https://example.com"
            ),
            said(
                decided,
                "Claude switched models: claude-fable-5-2 → claude-opus-5-6"
            ),
            said(
                decided,
                "Claude switched models: claude-opus-5-6 → claude-sonnet-5-6"
            ),
            said(
                decided,
                "Claude switched models: claude-opus-5-6 → claude-opus-4-8"
            ),
            said(warned, &format!("Claude warning: {unsure}")),
            said(decided, "Stop hook feedback: Verify it"),
            said(decided, "Stop hook feedback: Tests fail Verify it"),
        ]
    );
}

#[test]
fn codex_tells_the_same_over_both_of_its_ways() {
    let item = |said: &str| {
        json!({"type":"item.completed","item":{"id":"item_0","type":"error","message":said,
            "severity":"warning"}})
    };
    let hook = |event: &str, status: &str, kind: &str, said: &str| {
        json!({"type":HOOK,"run":{"eventName":event,"status":status,
            "entries":[{"kind":"context","text":"for the model"},{"kind":kind,"text":said}]}})
    };
    let events = [
        item("Codex is ignoring 1 unrecognized setting.\n  user (/x/config.toml): `y` is ignored."),
        item("Codex is ignoring 1 unrecognized setting.\n  user (/x/config.toml): `y` is ignored."),
        item("model rerouted: gpt-5.6 -> gpt-5.2 (HighRiskCyberActivity)"),
        item("model rerouted: gpt-5.6 -> gpt-5.6"),
        hook(
            "userPromptSubmit",
            "failed",
            "error",
            "hook exited with code 1",
        ),
        hook("userPromptSubmit", "completed", "warning", "Heads up"),
        hook("preToolUse", "blocked", "feedback", "no shell"),
        hook("stop", "blocked", "feedback", "Verify it"),
        hook("userPromptSubmit", "blocked", "feedback", "one"),
        hook("userPromptSubmit", "blocked", "feedback", "two"),
        hook("sessionStart", "stopped", "stop", "Not here"),
        json!({"type":"error","message":"Reconnecting... 1/5"}),
    ];
    let told: Vec<_> = told(Provider::Codex, &events)
        .into_iter()
        .map(|told| told.1)
        .collect();
    assert_eq!(
        told,
        [
            "Codex warning: Codex is ignoring 1 unrecognized setting. user (/x/config.toml): `y` is ignored.",
            "Codex switched models: gpt-5.6 → gpt-5.2",
            "Codex UserPromptSubmit hook failed: hook exited with code 1",
            "Stop hook feedback: Verify it",
            "Blocked by hook: one",
            "Blocked by hook: two",
            "Hook stopped: Not here",
        ]
    );
    assert_eq!(super::codex(&item(" ")), None);
}

#[test]
fn a_hook_that_fails_during_a_compaction_does_not_end_it() {
    let db = Connection::open_in_memory().unwrap();
    let turn = Uuid::nil();
    let mut steps = vec![steps::step(COMPACTING, "")];
    let item = json!({"type":"item.completed","item":{"type":"error","message":"Old"}});
    assert!(Tracker { db: &db, turn }.observe(&mut steps, Provider::Codex, &item, 0));
    let told: Vec<_> = steps.iter().map(|step| &*step.action).collect();
    assert_eq!(told, ["Codex warning", COMPACTING]);
}

#[test]
fn a_hook_that_fails_in_ever_other_words_does_not_fill_the_turn() {
    let db = Connection::open_in_memory().unwrap();
    let decided = Tracker {
        db: &db,
        turn: Uuid::nil(),
    };
    let mut steps = vec![];
    for try_ in 0..1000 {
        let said = format!("{try_} {}", "long ".repeat(1000));
        let run = json!({"eventName":"postToolUse","status":"failed",
            "entries":[{"kind":"error","text":said}]});
        decided.observe(
            &mut steps,
            Provider::Codex,
            &json!({"type":HOOK,"run":run}),
            0,
        );
    }
    assert_eq!(steps.len(), MANY);
    assert_eq!(steps[0].told().0.chars().count(), WORDS + 1);
    assert_eq!(steps[0].target.chars().count(), 201);
    // The one that says why nothing was done still has its place.
    let run = json!({"eventName":"userPromptSubmit","status":"blocked","entries":[]});
    decided.observe(
        &mut steps,
        Provider::Codex,
        &json!({"type":HOOK,"run":run}),
        0,
    );
    assert_eq!(refused(&steps, "").unwrap(), "Blocked by hook.");
}

#[test]
fn each_answer_that_a_stop_hook_sent_back_is_marked_whatever_it_says() {
    let db = Connection::open_in_memory().unwrap();
    let decided = Tracker {
        db: &db,
        turn: Uuid::nil(),
    };
    let claude = json!({"type":"user","isSynthetic":true,
        "message":{"content":"Stop hook feedback:\n[check]: Verify it"}});
    let codex = json!({"type":HOOK,"run":{"eventName":"stop","status":"blocked",
        "entries":[{"kind":"feedback","text":"Verify it"}]}});
    for (provider, event) in [(Provider::Claude, claude), (Provider::Codex, codex)] {
        let mut steps = vec![];
        for said in 0..2 * MANY {
            // Told twice, it is still one.
            assert!(decided.observe(&mut steps, provider, &event, said));
            steps::long::place(&mut steps, said);
            assert!(!decided.observe(&mut steps, provider, &event, said));
        }
        let places: Vec<_> = steps.iter().map(|step| step.after().unwrap()).collect();
        assert_eq!(places, (0..2 * MANY).collect::<Vec<_>>());
    }
}

#[test]
fn a_turn_is_refused_only_if_nothing_of_it_ran() {
    let held = notice(Notice::Held, BLOCKED, "Frozen");
    let warned = notice(Notice::Warned, "Codex warning", "Old");
    let steer = Step {
        steer: Some(Default::default()),
        ..steps::step(steps::STEERED, "And this")
    };
    let ran = steps::step("Read", "a");
    let why = Some("Blocked by hook: Frozen".to_owned());
    let of = |steps: &[&Step], answer: &str| {
        let steps: Vec<_> = steps.iter().map(|step| (*step).clone()).collect();
        refused(&steps, answer)
    };
    assert_eq!(of(&[&warned, &held], ""), why);
    assert_eq!(of(&[&held, &steer, &held], "\n"), why);
    assert_eq!(of(&[&held, &steer], ""), None);
    assert_eq!(of(&[&held], "Done"), None);
    assert_eq!(of(&[&ran, &steer, &held], ""), None);
    assert_eq!(of(&[&warned], ""), None);
    assert_eq!(of(&[], ""), None);
}

#[test]
fn a_chat_has_a_warning_once_and_a_switch_in_each_turn() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE turns(chat TEXT,session TEXT,steps TEXT NOT NULL DEFAULT '[]')")
        .unwrap();
    let turn = |chat: &str| {
        let turn = Uuid::new_v4();
        db.execute(
            "INSERT INTO turns(chat,session) VALUES(?,?)",
            params![chat, turn.to_string()],
        )
        .unwrap();
        let decided = Tracker { db: &db, turn };
        let mut steps = vec![steps::step("Codex warning", "Old")];
        let long = format!("{} end", "long ".repeat(60));
        for said in ["Old", &long, "model rerouted: a -> b (Why)"] {
            let item = json!({"type":"item.completed","item":{"type":"error","message":said}});
            decided.observe(&mut steps, Provider::Codex, &item, 0);
        }
        let stored = serde_json::to_string(&steps).unwrap();
        db.execute(
            "UPDATE turns SET steps=? WHERE session=?",
            params![stored, turn.to_string()],
        )
        .unwrap();
        steps.len() - 1
    };
    assert_eq!((turn("one"), turn("one"), turn("two")), (3, 1, 3));
}

#[test]
fn the_reply_of_two_models_is_not_said_twice() {
    assert!(repeats("Before\n\nOne\n\nTwo", "OneTwo"));
    assert!(repeats("One \n", "One"));
    assert!(!repeats("One", "Two"));
}
