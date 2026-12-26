use super::*;
use crate::Store;
use serde_json::json;

fn at(time: &str) -> Zoned {
    time.parse().unwrap()
}

fn ms(time: &str) -> u64 {
    at(time).timestamp().as_millisecond() as u64
}

#[test]
fn limit_lines_name_their_reset_in_the_zone_they_are_written_in() {
    let now = at("2026-11-19T14:00:30+09:00[Asia/Seoul]");
    let claude = |text: &str| line_reset(Provider::Claude, text, &now);
    let codex = |text: &str| line_reset(Provider::Codex, text, &now);
    for (text, reset) in [
        (
            "You've hit your session limit · resets 3pm (Asia/Seoul)",
            "2026-11-19T15:00+09:00[Asia/Seoul]",
        ),
        // It is just past midnight in New York.
        (
            "You've hit your session limit · resets 12:30am (America/New_York)",
            "2026-11-19T00:30-05:00[America/New_York]",
        ),
        (
            "You've hit your weekly limit · resets Nov 20 at 3:15pm (UTC)",
            "2026-11-20T15:15+00:00[UTC]",
        ),
        (
            "You've hit your weekly limit · resets Nov 21, 9am",
            "2026-11-21T09:00+09:00[Asia/Seoul]",
        ),
        // Already past today, so tomorrow's.
        (
            "You've hit your session limit · resets 1pm",
            "2026-11-20T13:00+09:00[Asia/Seoul]",
        ),
    ] {
        assert_eq!(claude(text), Some(ms(reset)), "{text}");
    }
    assert_eq!(
        claude("Claude AI usage limit reached|1795068000"),
        Some(1_795_068_000_000)
    );
    for text in [
        "You've hit your session limit · resets 15:00",
        "You've hit your session limit · resets 13pm",
        "You've hit your session limit · resets Feb 30, 3pm",
        "You've hit your session limit · resets 3pm (Nowhere/Land)",
        "You've hit your session limit",
    ] {
        assert_eq!(claude(text), None, "{text}");
    }
    assert_eq!(
        codex("You've hit your usage limit. Upgrade to Pro or try again at 3:05 PM."),
        Some(ms("2026-11-19T15:06+09:00[Asia/Seoul]"))
    );
    assert_eq!(
        codex(
            "You've hit your usage limit. Try again later, or try again at Jan 2nd, 2027 3:05 AM."
        ),
        Some(ms("2027-01-02T03:06+09:00[Asia/Seoul]"))
    );
    assert_eq!(codex("You've hit your usage limit. Try again later."), None);
    // A date without a year is the next one of that name. A year that is given stays.
    let december = at("2026-12-30T14:00+09:00[Asia/Seoul]");
    let line = |when: &str| {
        let text = format!("You've hit your weekly limit · resets {when}");
        line_reset(Provider::Claude, &text, &december)
    };
    assert_eq!(
        line("Jan 2, 3pm"),
        Some(ms("2027-01-02T15:00+09:00[Asia/Seoul]"))
    );
    assert_eq!(
        line("Jan 2, 2026 3pm"),
        Some(ms("2026-01-02T15:00+09:00[Asia/Seoul]"))
    );
}

#[test]
fn only_a_failure_the_provider_reports_is_a_usage_limit() {
    let now = at("2026-11-19T14:00+00:00[UTC]");
    let soon = ms("2026-11-19T15:00+00:00[UTC]");
    let later = ms("2026-11-20T09:00+00:00[UTC]");
    let line = "You've hit your session limit · resets 3pm (UTC)";
    let read = |provider, events: &[Value], text: &str| {
        let mut detector = Detector::default();
        for e in events {
            detector.observe(provider, e);
        }
        detector.reached(provider, text, &now)
    };
    let failed = json!({"type":"result","is_error":true,"api_error_status":429});
    let spent = |name: &str, at: u64| {
        json!({"type":"rate_limit_event","rate_limit_info":
            {"status":"rejected","rateLimitType":name,"resetsAt":at / 1000}})
    };
    let refused = json!({"type":"assistant","error":"rate_limit"});
    let claude = Provider::Claude;
    assert_eq!(
        read(claude, std::slice::from_ref(&failed), line),
        Some(Some(soon))
    );
    // The typed windows say more than the line: the last one to reset decides.
    let windows = [
        spent("five_hour", soon),
        spent("seven_day", later),
        refused.clone(),
        failed.clone(),
    ];
    assert_eq!(read(claude, &windows, line), Some(Some(later)));
    assert_eq!(read(claude, &windows, "API Error"), Some(Some(later)));
    let gone = json!({"type":"rate_limit_event","rate_limit_info":
        {"status":"allowed","rateLimitType":"seven_day"}});
    let recovered = [
        spent("seven_day", later),
        gone,
        refused.clone(),
        failed.clone(),
    ];
    assert_eq!(read(claude, &recovered, "API Error"), None);

    // The agent's words, in an answer or in a turn that failed for another reason.
    let answered = json!({"type":"result","is_error":false});
    assert_eq!(read(claude, &[answered], line), None);
    assert_eq!(read(claude, &[], line), None);
    let quoted = "The log says: You've hit your session limit · resets 3pm (UTC)";
    assert_eq!(read(claude, std::slice::from_ref(&failed), quoted), None);
    let overloaded = json!({"type":"result","is_error":true,"api_error_status":529});
    assert_eq!(read(claude, &[overloaded], line), None);
    let other = json!({"type":"assistant","error":"rate_limit","api_error":"overloaded"});
    assert_eq!(read(claude, &[other, failed.clone()], line), None);
    let mut subagent = spent("five_hour", soon);
    subagent["parent_tool_use_id"] = json!("a");
    assert_eq!(read(claude, &[subagent, refused, failed], "x"), None);

    let codex = Provider::Codex;
    let end = [json!({"type":"turn.failed"})];
    let text = "You've hit your usage limit for GPT-5. Switch to another model now, or try again at 2:59 PM.";
    assert_eq!(read(codex, &end, text), Some(Some(soon)));
    assert_eq!(
        read(codex, &end, "You\u{2019}ve hit your usage limit."),
        Some(None)
    );
    assert_eq!(read(codex, &end, "stream disconnected"), None);
    assert_eq!(read(codex, &[], text), None);
}

#[test]
fn open_code_s_typed_errors_tell_a_limit_and_its_reset() {
    let now = at("2026-11-19T14:00+00:00[UTC]");
    let read = |error: Value| {
        let mut detector = Detector::default();
        let open_code = Provider::OpenCode;
        detector.observe(open_code, &json!({"type":"error","error":error}));
        detector.reached(open_code, "You've hit your usage limit.", &now)
    };
    let hour = ms("2026-11-19T15:00+00:00[UTC]");
    let free = json!({"type":"provider.free-limit","status":429,"retryAfterMs":3_600_000});
    assert_eq!(read(free), Some(Some(hour)));
    // The console's own time says more than the wait.
    let body = r#"{"type":"error","metadata":{"resetsAt": "2026-11-20T09:00:00.000Z"}}"#;
    let budget = json!({"type":"provider.budget-limit","retryAfterMs":1000,
        "response":{"body":body}});
    let tomorrow = ms("2026-11-20T09:00+00:00[UTC]");
    assert_eq!(read(budget), Some(Some(tomorrow)));
    // Never a guess: no time, or one nobody waits for.
    assert_eq!(read(json!({"type":"provider.go-limit"})), Some(None));
    let year = 365 * 24 * 60 * 60 * 1000u64;
    let far = json!({"type":"provider.go-limit","retryAfterMs":year});
    assert_eq!(read(far), Some(None));
    // Missing credit does not come back, and OpenCode waits out a short refusal itself.
    let quota = json!({"type":"provider.quota","status":429,"retryAfterMs":3_600_000});
    assert_eq!(read(quota), Some(Some(hour)));
    for other in [
        json!({"type":"provider.quota","message":"insufficient_quota"}),
        json!({"type":"provider.quota","status":402,"retryAfterMs":3_600_000}),
        json!({"type":"provider.rate-limit","retryAfterMs":45_000}),
        json!({"type":"provider.internal","retryAfterMs":3_600_000}),
        json!({"type":"unknown","message":"You've hit your usage limit."}),
        json!({"name":"APIError","data":{"message":"Rate limited"}}),
    ] {
        assert_eq!(read(other.clone()), None, "{other}");
    }
}

#[test]
fn the_setting_for_every_chat_gives_way_to_the_choice_for_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    let sid = Uuid::new_v4();
    let set = |sql: &str| chats.db.execute_batch(sql).map_err(db_err);
    set(&format!(
        "UPDATE chats SET thread='t';
         INSERT INTO turns(chat,session,state,prompt,created) VALUES('{id}','{sid}','failed','one',1)"
    ))?;
    let reset = now();
    save(&chats.db, sid, Some(reset))?;
    // This worker cannot be started, so an attempt fails.
    let worker = Path::new("missing-worker");
    let tried = |every: bool| {
        chats.continue_due_limits(worker, &BTreeSet::new(), every)?;
        io::Result::Ok(chats.usage_limit(id)?.unwrap().failed)
    };
    let continues = |every: bool| {
        let limit = chats.usage_limit(id)?.unwrap();
        io::Result::Ok(limit.continues(every, reset))
    };
    assert!(!continues(false)? && continues(true)?);
    let limit = chats.usage_limit(id)?.unwrap();
    assert!(!limit.continues(true, reset + MAX_OVERDUE_MS + 1));
    assert!(!tried(false)?);

    chats.schedule_after_limit(&limit, false)?;
    assert!(!continues(true)? && !tried(true)?, "declined");
    set("UPDATE chat_usage_limits SET auto=0; UPDATE turns SET prompt='/compact'")?;
    assert!(!continues(true)? && !tried(true)?, "nothing to continue");
    set("UPDATE turns SET prompt='one',state='interrupted'")?;
    chats.continue_due_limits(worker, &BTreeSet::new(), true)?;
    set("UPDATE turns SET state='failed'")?;
    assert!(!chats.usage_limit(id)?.unwrap().failed, "stopped");
    // The queue waits behind the limit, so it cannot keep the chat from going on.
    chats.queue_add(id, "queued".into())?;
    assert!(continues(true)?);

    // Going on without the user would leave out the plan they asked for first.
    let plan = |on| crate::chat::plans::set(&chats.db, &id.to_string(), on);
    plan(true)?;
    let limit = chats.usage_limit(id)?.unwrap();
    let refused = chats.continue_limited(&limit, worker, Some(true));
    assert!(refused.unwrap_err().to_string().contains("Plan mode"));
    plan(false)?;

    assert!(tried(true)?);
    assert!(!continues(true)?, "an attempt is made once");
    Ok(())
}

#[test]
fn a_continuation_waits_only_for_its_own_reset_and_gives_way_to_anything_newer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    assert_eq!(chats.usage_limit(id)?, None);
    let sid = Uuid::new_v4();
    let key = id.to_string();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'failed','one',1)",
            params![key, sid.to_string()],
        )
        .map_err(db_err)?;
    let set = |sql: &str| chats.db.execute_batch(sql).map_err(db_err);
    save(&chats.db, sid, Some(now() + 60_000))?;
    // Without the provider's conversation there is nothing to continue.
    let limit = chats.usage_limit(id)?.unwrap();
    assert!(!limit.resumable && !limit.scheduled);
    assert!(chats.schedule_after_limit(&limit, true).is_err());
    set("UPDATE chats SET thread='t'")?;
    chats.schedule_after_limit(&limit, true)?;

    // This worker cannot be started, so an attempt is an error and anything else is not one.
    let worker = Path::new("missing-worker");
    let mut archived = BTreeSet::new();
    let state = || {
        let limit = chats.usage_limit(id)?.unwrap();
        io::Result::Ok((limit.scheduled, limit.failed))
    };
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(state()?, (true, false));
    assert_eq!(chats.continue_after_limit(&limit, worker)?, None);

    set("UPDATE chat_usage_limits SET resets=1")?;
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(state()?, (true, false), "missed by more than a day");
    let past = |sql: &str| {
        set(&format!(
            "UPDATE chat_usage_limits SET resets={}{sql}",
            now()
        ))
    };
    past("")?;
    archived.insert(chats.info(id)?.cwd);
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(state()?, (true, false), "archived");
    archived.clear();

    let due = chats.usage_limit(id)?.unwrap();
    chats.schedule_after_limit(&due, false)?;
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(state()?, (false, false), "cancelled");
    // A cancellation after the sweep read it as due still holds.
    assert_eq!(chats.continue_limited(&due, worker, Some(false))?, None);

    chats.schedule_after_limit(&due, true)?;
    let closing = chats.store.closing();
    closing.store(true, std::sync::atomic::Ordering::Relaxed);
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(state()?, (true, false), "Ruca closes");
    closing.store(false, std::sync::atomic::Ordering::Relaxed);
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(state()?, (false, true), "an attempt is made once");

    chats.schedule_after_limit(&due, true)?;
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','two',2)",
            params![key, Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
    assert_eq!(chats.usage_limit(id)?, None);
    chats.continue_due_limits(worker, &archived, false)?;
    assert_eq!(chats.continue_after_limit(&due, worker)?, None);
    assert_eq!(chats.history(id, None, 5)?.len(), 2);
    Ok(())
}
