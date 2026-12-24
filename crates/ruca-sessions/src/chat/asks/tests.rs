use super::*;

#[test]
fn only_the_users_own_messages_to_an_unmanaged_chat_may_ask() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    let chats = store.chats()?.attended();
    let claude = |chats: &Chats| chats.create(temp.path(), Provider::Claude);
    let own = claude(&chats)?;
    let may = |chats: &Chats, chat, admission| chats.may_ask(chat, Provider::Claude, &admission);
    assert!(may(&chats, own, Admission::Manual)?);
    assert!(may(&chats, own, Admission::Queued(Uuid::new_v4(), 1))?);
    assert!(!may(&store.chats()?, own, Admission::Manual)?);
    for (provider, mode, asks) in [
        (Provider::Codex, None, false),
        (Provider::Codex, Some("ask"), true),
        (Provider::Codex, Some("accept-edits"), true),
        (Provider::Codex, Some("full-access"), false),
        (Provider::Copilot, None, true),
        (Provider::Copilot, Some("ask"), true),
        (Provider::Copilot, Some("full-access"), false),
        (Provider::Gemini, Some("accept-edits"), true),
        (Provider::Gemini, Some("full-access"), false),
        (Provider::OpenCode, None, true),
        (Provider::OpenCode, Some("full-access"), true),
    ] {
        let chat = chats.create(temp.path(), provider)?;
        chats.set_permission(chat, mode)?;
        let may = chats.may_ask(chat, provider, &Admission::Manual)?;
        assert_eq!(may, asks, "{provider:?} {mode:?}");
    }
    let run = Admission::Schedule {
        schedule: Uuid::new_v4(),
        run: Uuid::new_v4(),
    };
    for admission in [
        run,
        Admission::Event,
        Admission::InteractiveQuestions,
        Admission::InteractiveApprovals,
    ] {
        assert!(!may(&chats, own, admission)?);
    }
    for managed in [
        "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,'b','t',1)",
        "INSERT INTO scheduled_work(schedule,slot,chat) VALUES('s',1,?)",
    ] {
        let chat = claude(&chats)?;
        chats
            .db
            .execute(managed, [chat.to_string()])
            .map_err(db_err)?;
        assert!(!may(&chats, chat, Admission::Manual)?, "{managed}");
    }
    Ok(())
}

#[test]
fn a_rule_is_offered_only_in_words_that_cover_all_of_it() {
    let turn = |suggestions: Value| {
        let request = json!({"tool_name":"Edit","tool_use_id":"t","input":{},
            "permission_suggestions":suggestions});
        match Wants::read(&request) {
            Ok(Wants::Tool(tool)) => (
                tool.turn,
                decision(&request, &Answer::Turn)["behavior"].clone(),
            ),
            other => panic!("{other:?}"),
        }
    };
    let edits = json!({"type":"setMode","mode":"acceptEdits","destination":"session"});
    let folder = json!({"type":"addDirectories","directories":["/work"],"destination":"session"});
    let (said, behavior) = turn(json!([edits, folder]));
    assert_eq!(
        said,
        ["every file edit in this chat's folders", "the folder /work"]
    );
    assert_eq!(behavior, "allow");
    for unsaid in [
        json!({"type":"setMode","mode":"bypassPermissions"}),
        json!({"type":"addRules","behavior":"allow","rules":[{"toolName":"Edit","ruleContent":7}]}),
        json!({"type":"later"}),
    ] {
        let (said, behavior) = turn(json!([edits, unsaid]));
        assert!(said.is_empty());
        assert_eq!(behavior, "deny");
    }
}
