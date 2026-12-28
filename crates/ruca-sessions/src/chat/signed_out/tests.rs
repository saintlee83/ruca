use super::*;
use crate::{Store, chat::events::EventTarget};
use serde_json::json;

/// Frames as Claude 2.1.358, Codex 0.180.0 and OpenCode 1.19.6 print them, cut to what is read.
#[test]
fn only_a_missing_sign_in_is_taken_for_one() {
    let found = |provider, frames: &[Value]| {
        let mut detector = Detector::default();
        for frame in frames {
            detector.observe(provider, frame);
        }
        is(&detector.explain(io::Error::other("why")))
    };
    let claude = |kind: &str, cause: Value, status: Value, said: &str| {
        let told = json!({"type":"assistant","error":kind,"api_error":cause});
        let end = json!({"type":"result","subtype":"success","is_error":true,"api_error":cause,
            "api_error_status":status,"result":said});
        found(Provider::Claude, &[told, end])
    };
    let none = Value::Null;
    let auth = "authentication_failed";
    let out = "Not logged in · Please run /login";
    for (cause, status, said) in [
        (json!("no_credential"), none.clone(), out),
        // Versions that do not name the cause.
        (none.clone(), none.clone(), out),
        (
            json!("token_revoked"),
            json!(403),
            "Failed to authenticate: OAuth token revoked. Set CLAUDE_CODE_OAUTH_TOKEN",
        ),
        (
            none.clone(),
            none.clone(),
            "Login expired · Please run /login",
        ),
        (
            none.clone(),
            json!(401),
            "Failed to authenticate. API Error: 401 OAuth token has expired. Please obtain a new token or refresh your existing token.",
        ),
        (
            none.clone(),
            json!(401),
            "Failed to authenticate. API Error: 401 Invalid bearer token",
        ),
    ] {
        assert!(claude(auth, cause, status, said), "{said}");
    }
    for (kind, cause, status, said) in [
        (
            auth,
            none.clone(),
            json!(401),
            "Invalid API key · Fix external API key",
        ),
        // The token of a variable, or a proxy that answers.
        (auth, none.clone(), json!(401), out),
        (
            auth,
            none.clone(),
            json!(401),
            "Failed to authenticate. API Error: 401 Missing bearer or basic authentication in header",
        ),
        (
            "oauth_org_not_allowed",
            none.clone(),
            json!(403),
            "Your organization does not have access to Claude",
        ),
        (
            "invalid_request",
            json!("org_disabled_credential"),
            json!(400),
            "This organization has been disabled.",
        ),
        (
            "server_error",
            json!("connection_failed"),
            none.clone(),
            "API Error: Connection error.",
        ),
        (
            "rate_limit",
            none.clone(),
            json!(429),
            "You've hit your session limit",
        ),
        // Only words, as of an agent that writes about it.
        ("server_error", none.clone(), none.clone(), out),
    ] {
        assert!(!claude(kind, cause, status, said), "{said}");
    }
    let inside = json!({"type":"assistant","error":auth,"parent_tool_use_id":"a"});
    let end = json!({"type":"result","is_error":true,"api_error_status":null,"result":out});
    assert!(!found(Provider::Claude, &[inside, end.clone()]));
    let own = json!({"type":"assistant","error":auth});
    let well = json!({"type":"result","is_error":false,"result":"done"});
    assert!(!found(Provider::Claude, &[own, end, well]));

    let codex = |info: Value, said: &str| {
        let error = json!({"message":said,"info":info});
        found(
            Provider::Codex,
            &[json!({"type":"turn.failed","error":error})],
        )
    };
    let expired = "Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.";
    assert!(codex(json!("unauthorized"), "any words"));
    assert!(codex(none.clone(), expired));
    for (info, said) in [
        (
            json!({"httpConnectionFailed":{"httpStatusCode":401}}),
            "unexpected status 401 Unauthorized: Incorrect API key provided",
        ),
        (json!("other"), "Failed to refresh token: 503 busy"),
        (
            json!("usageLimitExceeded"),
            "You've hit your usage limit. Try again later.",
        ),
    ] {
        assert!(!codex(info, said), "{said}");
    }

    let open_code =
        |error: Value| found(Provider::OpenCode, &[json!({"type":"error","error":error})]);
    assert!(open_code(
        json!({"name":"ProviderAuthError","data":{"providerID":"openai"}})
    ));
    assert!(open_code(json!({"type":"provider.auth","message":"x"})));
    for error in [
        json!({"name":"APIError","data":{"statusCode":401,"message":"Incorrect API key provided"}}),
        json!({"type":"provider.auth","status":401}),
        json!({"type":"provider.quota","status":402}),
        json!({"name":"UnknownError","data":{"message":"Unexpected server error"}}),
    ] {
        assert!(!open_code(error.clone()), "{error}");
    }

    let codex = "Error: Not logged in. Run `codex login` or set CODEX_API_KEY.";
    let log = format!("WARN a line of a log\n{codex}\n");
    assert_eq!(printed(Provider::Codex, Some(1), &log), Some(codex));
    assert!(printed(Provider::Codex, Some(1), "Error: No such model").is_none());
    let unset = "Please set an Auth method";
    assert_eq!(printed(Provider::Gemini, Some(41), unset), Some(unset));
    let enforced = "The enforced authentication type is 'a', but the current type is 'b'.";
    assert!(printed(Provider::Gemini, Some(41), enforced).is_none());
    assert!(printed(Provider::Gemini, Some(1), "No quota left").is_none());
}

#[test]
fn no_secret_of_the_agents_words_is_kept() {
    let said = error("OAuth token has expired. Key sk-ant-REDACTED").to_string();
    assert!(said.contains("OAuth token has expired"), "{said}");
    assert!(!said.contains("abcdefgh"), "{said}");
    let said = "Open\nhttps://accounts.google.com/o/auth?state=abc&code_challenge=x\nas me.too@example.com, \
        {\"mail\":\"a@b.org\"} with codex@0.180.0 and @openai/codex.";
    assert_eq!(
        error(said).to_string(),
        "Open\nhttps://accounts.google.com/o/auth\nas [removed] [removed] with codex@0.180.0 and @openai/codex."
    );
    assert_eq!(error(&"x ".repeat(9999)).to_string().len(), SAID);
}

struct Fixture {
    _root: tempfile::TempDir,
    chats: Chats,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        Ok(Self { _root: root, chats })
    }

    fn turn(&self, chat: Uuid, state: &str, finished: u64) -> Uuid {
        let sid = Uuid::new_v4();
        let sql =
            "INSERT INTO turns(chat,session,prompt,state,created,finished) VALUES(?,?,'go',?,?,?)";
        let values = params![
            chat.to_string(),
            sid.to_string(),
            state,
            finished - 1,
            finished
        ];
        self.chats.db.execute(sql, values).unwrap();
        sid
    }

    fn lost(&self, chat: Uuid, finished: u64) -> String {
        let sid = self.turn(chat, "running", finished);
        let said = self
            .chats
            .lost_sign_in(sid, &error("Not logged in · Please run /login"));
        let sql = "UPDATE turns SET state='failed',error=? WHERE session=?";
        self.chats
            .db
            .execute(sql, params![said, sid.to_string()])
            .unwrap();
        said
    }
}

#[test]
fn the_latest_turn_tells_of_it_until_something_is_sent() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.chats.create(f._root.path(), Provider::Claude)?;
    assert_eq!(f.chats.signed_out(chat)?, None);
    let row = f.lost(chat, now());
    assert_eq!(
        row,
        "Claude is not signed in. Run `claude auth login` in a terminal, then send the message again.\nNot logged in · Please run /login"
    );
    let lost = f.chats.signed_out(chat)?.unwrap();
    assert_eq!(lost.said, "Not logged in · Please run /login");
    assert!(lost.resendable);
    f.turn(chat, "failed", now());
    assert_eq!(f.chats.signed_out(chat)?, None);
    // The click came too late.
    let worker = std::env::current_exe()?;
    assert_eq!(f.chats.send_after_sign_in(&lost, &worker)?, None);
    assert_eq!(f.chats.history(chat, None, 5)?.len(), 2);
    Ok(())
}

#[test]
fn nothing_starts_by_itself_until_the_agent_answers_or_a_while_has_passed() -> io::Result<()> {
    let f = Fixture::new()?;
    let folder = f._root.path();
    let chat = f.chats.create(folder, Provider::Claude)?;
    let out = || f.chats.signed_out_agents().unwrap();
    assert!(out().is_empty());
    let long_ago = now() - PAUSE_MS - 60_000;
    f.lost(chat, long_ago);
    assert!(out().is_empty(), "one may try again");
    let other = f.chats.create(folder, Provider::Claude)?;
    let trying = f.turn(other, "running", now());
    assert_eq!(out(), [Provider::Claude], "and the others wait for it");
    let end = "UPDATE turns SET state='completed',finished=? WHERE session=?";
    f.chats
        .db
        .execute(end, params![now() - 5_000, trying.to_string()])
        .unwrap();
    assert!(out().is_empty(), "signed in");

    f.lost(chat, now());
    assert_eq!(out(), [Provider::Claude]);
    let codex = f.chats.create(folder, Provider::Codex)?;
    f.turn(codex, "completed", now() + 1);
    assert_eq!(out(), [Provider::Claude], "another agent says nothing");
    f.turn(other, "failed", now() + 1);
    assert_eq!(out(), [Provider::Claude], "nor does another failure");
    f.turn(other, "completed", now() + 1);
    assert!(out().is_empty());

    // Set back, the clock says that the answer came before.
    let copilot = f.chats.create(folder, Provider::Copilot)?;
    f.lost(copilot, now() - 60_000);
    assert_eq!(out(), [Provider::Copilot]);
    f.turn(copilot, "completed", now() - 120_000);
    assert!(out().is_empty());

    // One that works for long, or waits for an answer of the user, holds nothing back.
    let gemini = f.chats.create(folder, Provider::Gemini)?;
    f.lost(gemini, long_ago);
    let working = f.turn(f.chats.create(folder, Provider::Gemini)?, "running", now());
    assert_eq!(out(), [Provider::Gemini]);
    let begun = "UPDATE turns SET created=? WHERE session=?";
    f.chats
        .db
        .execute(begun, params![now() - TRY_MS - 5_000, working.to_string()])
        .unwrap();
    assert!(out().is_empty());

    // Of several model providers, one that is missing says nothing of the others.
    f.lost(f.chats.create(folder, Provider::OpenCode)?, now());
    assert!(out().is_empty());
    Ok(())
}

#[test]
fn an_event_waits_and_keeps_its_place_while_others_go() -> io::Result<()> {
    let f = Fixture::new()?;
    let worker = std::env::current_exe()?;
    let bot = |provider, name: &str| -> io::Result<(Uuid, Uuid)> {
        let role = crate::chat::bots::Role {
            name: name.into(),
            purpose: "Watch".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = f.chats.register_bot(f._root.path(), provider, role)?;
        f.chats.save_prompt(bot, "notes", "Read the notes")?;
        let on = "github.pr_opened";
        let trigger = f
            .chats
            .register_event_trigger(bot, "notes", on, None, true)?;
        let target = EventTarget::Trigger(trigger);
        f.chats
            .accept_routed_event(target, "github", "pr_opened", "one", None, None)?;
        Ok((bot, trigger))
    };
    let (scout, _) = bot(Provider::Claude, "Scout")?;
    for n in 0..8 {
        bot(Provider::Claude, &format!("Bot {n}"))?;
    }
    // Their tasks go on with the agent that they had.
    let switch = "UPDATE bots SET provider='codex'";
    f.chats.db.execute(switch, []).unwrap();
    f.lost(f.chats.create(f._root.path(), Provider::Claude)?, now());
    assert!(f.chats.dispatch_pending_events(&worker)?.is_empty());
    let task = f.chats.work(scout, 5)?.remove(0);
    assert_eq!(task.state, "queued");
    assert!(task.error.unwrap().contains("Claude is not signed in"));
    let waiting = || {
        let sql = "SELECT count(*) FROM bot_event_queue";
        f.chats
            .db
            .query_row(sql, [], |r| r.get::<_, u64>(0))
            .unwrap()
    };
    assert_eq!(waiting(), 9);
    // There is no Gemini here, so its event is told as one that could not start.
    let (_, trigger) = bot(Provider::Gemini, "Helper")?;
    if Provider::Gemini.installed().is_err() {
        let sent = f.chats.dispatch_pending_events(&worker)?;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].schedule, trigger);
        assert_eq!(waiting(), 9);
    }
    Ok(())
}
