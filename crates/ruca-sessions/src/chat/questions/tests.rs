use super::*;
use serde_json::{Value, json};

fn input() -> Value {
    json!({"questions":[{"question":"Which language?","header":"Language","multiSelect":false,
        "options":[{"label":"English"},{"label":"한국어","description":"한글로 작성"}]}]})
}

#[test]
fn only_reviewed_single_choice_cards_have_a_routable_answer() {
    let base = input();
    let card = protocol::card(&base).unwrap();
    let offer = Offer {
        session_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        turn: 4,
        revision: 1,
        expires_ms: now() + 1000,
        header: card.header,
        question: card.question,
        options: card.options,
    };
    let reply = protocol::reply("req", "ask-9", base.clone(), &offer, "q1:choice-2").unwrap();
    assert_eq!(
        reply["response"]["response"]["updatedInput"]["answers"],
        json!({"Which language?":"한국어 — 한글로 작성"})
    );
    assert!(
        reply["response"]["response"]
            .get("updatedPermissions")
            .is_none()
    );
    for choice in [
        "allow",
        "always",
        "q1:choice-3",
        "q2:choice-2",
        "custom text",
    ] {
        assert!(protocol::reply("req", "ask-9", base.clone(), &offer, choice).is_none());
    }
    for (pointer, value) in [
        ("/questions/0/multiSelect", json!(true)),
        ("/questions/0/question", json!("hidden\u{202e}text")),
        ("/questions/0/header", json!("x".repeat(129))),
        ("/questions/0/options/0/label", json!("한국어")),
        ("/questions/0/options/1/description", json!("")),
        ("/questions/0/options", json!([{"label":"single"}])),
        (
            "/questions",
            json!([base["questions"][0], base["questions"][0]]),
        ),
    ] {
        let mut altered = base.clone();
        *altered.pointer_mut(pointer).unwrap() = value;
        assert!(protocol::card(&altered).is_none(), "{pointer}");
    }
    let mut replaced = base.clone();
    replaced["questions"][0]["options"][0]["label"] = "Replaced".into();
    assert!(protocol::reply("req", "ask-9", replaced, &offer, "q1:choice-1").is_none());
    let mut extra = base.clone();
    extra["command"] = "never return".into();
    assert!(protocol::card(&extra).is_none());
    let mut request = json!({"request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion"}});
    assert!(protocol::allowed_request(&request));
    for key in ["agent_id", "mcp_server", "plugin", "parent_tool_use_id"] {
        let mut delegated = request.clone();
        delegated["request"][key] = "subagent".into();
        assert!(!protocol::allowed_request(&delegated));
    }
    request["request"]["tool_name"] = "Bash".into();
    assert!(!protocol::allowed_request(&request));
}

#[test]
fn only_a_matching_successful_root_result_confirms_an_answer() {
    let answers = json!({"Language":"한국어"});
    let mut response = json!({"type":"user","message":{"role":"user","content":[
        {"type":"tool_result","tool_use_id":"expected","is_error":false}
    ]},"tool_use_result":{"answers":answers}});
    assert_eq!(
        protocol::confirmation(&response, "expected", &answers),
        Some(true)
    );
    assert_eq!(protocol::confirmation(&response, "other", &answers), None);
    assert_eq!(
        protocol::confirmation(&response, "expected", &json!({})),
        Some(false)
    );
    response["message"]["content"][0]["is_error"] = true.into();
    assert_eq!(
        protocol::confirmation(&response, "expected", &answers),
        Some(false)
    );
    response["parent_tool_use_id"] = "subagent".into();
    assert_eq!(
        protocol::confirmation(&response, "expected", &answers),
        None
    );
}

#[test]
fn admission_requires_an_independent_personal_default_mode_text_turn() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    for (provider, permission, image) in [
        (Provider::Codex, None, false),
        (Provider::Gemini, None, false),
        (Provider::Claude, Some("full-access"), false),
        (Provider::Claude, Some("accept-edits"), false),
        (Provider::Claude, None, true),
        (Provider::Claude, Some("ask"), false),
    ] {
        let chat = chats.create(temp.path(), provider)?;
        chats.set_permission(chat, permission)?;
        let sid = Uuid::new_v4();
        let ids = if image {
            json!([Uuid::new_v4()])
        } else {
            json!([])
        };
        tx.execute("INSERT INTO turns(chat,session,prompt,state,created,image_ids) VALUES(?,?,'hello','queued',1,?)",
            params![chat.to_string(),sid.to_string(),ids.to_string()]).map_err(db_err)?;
        let allowed = permission == Some("ask");
        assert_eq!(chats.enable_turn_questions(chat, sid).is_ok(), allowed);
        assert_eq!(chats.turn_questions_enabled(sid)?, allowed);
        tx.execute(
            "UPDATE turns SET state='canceled' WHERE session=?",
            [sid.to_string()],
        )
        .map_err(db_err)?;
        assert!(!chats.turn_questions_enabled(sid)?);
    }
    Ok(())
}
