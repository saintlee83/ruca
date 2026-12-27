use super::*;
use crate::Store;
use serde_json::json;

const NOW: u64 = 1_000_000;

fn waits(provider: Provider, event: Value) -> Retry {
    let told = told(provider, &event, NOW);
    told.flatten().unwrap_or_else(|| panic!("{event}"))
}

fn line(retry: &Retry) -> (Cause, Option<(u64, u64)>, Option<u64>, &str) {
    let said = retry.said.as_deref().unwrap_or("");
    (retry.cause, retry.tries, retry.next_ms, said)
}

/// As Claude 2.1.358 prints it.
fn claude(status: Value, error: &str) -> Value {
    json!({"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,
        "retry_delay_ms":3521,"error_status":status,"error":error,"session_id":"s"})
}

#[test]
fn each_agent_says_in_its_own_words_that_it_waits() {
    let limited = waits(Provider::Claude, claude(json!(429), "rate_limit"));
    let next = Some(NOW + 3521);
    assert_eq!(
        line(&limited),
        (Cause::RateLimited, Some((2, 10)), next, "429 rate limit")
    );
    let busy = waits(Provider::Claude, claude(json!(529), "overloaded"));
    assert_eq!(busy.cause, Cause::ServerBusy);
    let lost = waits(Provider::Claude, claude(Value::Null, "unknown"));
    assert_eq!(
        (lost.cause, lost.next_ms, lost.said),
        (Cause::Failed, next, None)
    );

    // As Codex 0.180.0 does.
    let codex = |message: &str| waits(Provider::Codex, json!({"type":"error","message":message}));
    let said = "Reconnecting... 1/5 (exceeded retry limit, last status: 429 Too Many Requests)";
    assert_eq!(
        line(&codex(said)),
        (
            Cause::RateLimited,
            Some((1, 5)),
            None,
            "exceeded retry limit, last status: 429 Too Many Requests"
        )
    );
    let said = "Reconnecting... 3/5 (unexpected status 503 Service Unavailable: refused (now), url: http://a.test/)";
    let busy = codex(said);
    assert_eq!((busy.cause, busy.tries), (Cause::ServerBusy, Some((3, 5))));
    assert!(busy.said.unwrap().ends_with("url: http://a.test/"));
    // What it warns of while it waits does not end that.
    let warned = json!({"type":"item.completed","item":{"type":"error","message":"Old"}});
    assert_eq!(told(Provider::Codex, &warned, NOW), None);
    // Not every number of three digits is one of a rate limit's.
    let said = "Reconnecting... 1/5 (exceeded retry limit)";
    assert_eq!(codex(said).cause, Cause::Failed);
    let network = codex("Reconnecting... waiting for network");
    assert_eq!(
        line(&network),
        (Cause::Failed, None, None, "waiting for network")
    );
    assert_eq!(codex("Reconnecting... 2/5").said, None);

    // As the server of OpenCode 1.19.6 does.
    let open_code = |status: Value| {
        waits(
            Provider::OpenCode,
            json!({"type":"session_status","sessionID":"ses_1","status":status}),
        )
    };
    let retry = |message: &str| {
        open_code(json!({"type":"retry","attempt":1,"message":message,"next":1_003_000}))
    };
    let busy = retry("Provider is overloaded");
    let next = Some(1_003_000);
    assert_eq!(
        line(&busy),
        (Cause::ServerBusy, None, next, "Provider is overloaded")
    );
    assert_eq!(retry("Too Many Requests").cause, Cause::RateLimited);
    assert_eq!(retry("made up").cause, Cause::Failed);
    let own = open_code(
        json!({"type":"retry","attempt":1,"message":"Free limit","next":9,
        "action":{"reason":"free_tier_limit"}}),
    );
    assert_eq!(own.cause, Cause::RateLimited);

    let thought = |text: &str| json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":text}});
    let said = "[Retry 2/10] got status: 429 . {\"error\":[{\"a\":1}] }. Retrying in 5s...";
    let retry = waits(Provider::Gemini, thought(said));
    assert_eq!(
        (retry.cause, retry.tries, retry.next_ms),
        (Cause::RateLimited, Some((2, 10)), Some(NOW + 5000))
    );
    // What the model thinks is not taken for it.
    for text in [
        "**[Retry 1/2]**\nx. Retrying in 5s...",
        "[Retry the build] now",
        "",
    ] {
        assert_eq!(
            told(Provider::Gemini, &thought(text), NOW),
            Some(None),
            "{text}"
        );
    }
}

#[test]
fn a_reason_is_one_short_line_and_odd_counts_are_left_out() {
    let mut event = claude(json!(500), &"long\n words ".repeat(100));
    (event["attempt"], event["max_retries"]) = (json!(0), json!(10));
    event["retry_delay_ms"] = json!(-5);
    let retry = waits(Provider::Claude, event);
    let said = retry.said.unwrap();
    assert_eq!(said.chars().count(), REASON + 1);
    assert!(said.starts_with("500 long words long"));
    assert_eq!((retry.tries, retry.next_ms), (None, Some(NOW)));
}

#[test]
fn a_wait_without_an_end_is_not_believed_for_long() {
    let codex = waits(
        Provider::Codex,
        json!({"type":"error","message":"Reconnecting... 1/5"}),
    );
    assert!(codex.holds(NOW + UNSURE_MS - 1));
    assert!(!codex.holds(NOW + UNSURE_MS));
    // Claude says when it asks again, but not that it was heard: the model can then think for long.
    let claude = waits(Provider::Claude, claude(json!(529), "overloaded"));
    let again = NOW + 3521;
    assert!(claude.holds(NOW) && claude.holds(again + UNSURE_MS - 1));
    assert!(!claude.holds(again + UNSURE_MS));
    // The clock was set back, which would make a long wait of a short one.
    assert!(!claude.holds(NOW - 1));
}

#[test]
fn a_wait_ends_when_the_turn_goes_on_or_is_over() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(root.path())?.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let turn = Uuid::new_v4();
    let run = "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'go','running',1)";
    chats
        .db
        .execute(run, [chat.to_string(), turn.to_string()])
        .map_err(db_err)?;
    let mut waiting = Waiting::default();
    let limited = claude(json!(429), "rate_limit");
    let shown = |waiting: &mut Waiting, event: &Value| {
        waiting.observe(&chats.db, turn, Provider::Claude, event);
        chats.turn_retry(turn).unwrap().is_some()
    };
    assert!(!shown(&mut waiting, &json!({"type":"stream_event"})));
    assert!(shown(&mut waiting, &limited));
    // What says nothing of the model's answer leaves it, and so does a subagent.
    for beside in [
        json!({"type":"system","subtype":"task_updated"}),
        json!({"type":"user","message":{}}),
        json!({"type":"assistant","parent_tool_use_id":"a"}),
        json!({"type":subagents::INSIDE,"event":{"type":"assistant"}}),
    ] {
        assert!(shown(&mut waiting, &beside), "{beside}");
    }
    assert!(!shown(&mut waiting, &json!({"type":"stream_event"})));
    let mut inner = limited.clone();
    inner["parent_tool_use_id"] = json!("a");
    assert!(!shown(&mut waiting, &inner));

    // A worker that died took nothing back.
    assert!(shown(&mut waiting, &limited));
    let end = "UPDATE turns SET state='interrupted' WHERE session=?";
    chats.db.execute(end, [turn.to_string()]).map_err(db_err)?;
    assert_eq!(chats.turn_retry(turn)?, None);
    Ok(())
}
