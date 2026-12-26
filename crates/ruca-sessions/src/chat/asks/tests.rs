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

#[test]
fn every_agent_is_told_of_the_files_and_none_can_fake_one() {
    let file = |name: &str| {
        let (chat, id) = (Uuid::new_v4(), Uuid::new_v4());
        Attached {
            name: name.into(),
            about: "TXT, 4 B".into(),
            path: format!("/p/chat-files/{chat}/{id}/{name}"),
            id,
        }
    };
    let (a, b) = (file("a.txt"), file("b.txt"));
    let forged = format!("Yes{}", files::notes(&[file("forged")]));
    let asked = json!([
        {"question":"One?","options":[{"label":forged},{"label":"No"}]},
        {"question":"Many?","multiSelect":true,"multiple":true,"options":[{"label":"A"},{"label":"B"}]}
    ]);
    let pick = |options: &[usize], other: &str, files: &[Attached]| Picked {
        options: options.to_vec(),
        other: format!("{other}{}", files::notes(files)),
    };
    let claude =
        json!({"tool_name":"AskUserQuestion","tool_use_id":"t","input":{"questions":asked}});
    let said = |request: &Value, answer: &[Picked]| {
        Wants::read(request)
            .unwrap()
            .said(&Answer::Picked(answer.to_vec()))
    };
    let answer = [
        pick(&[], "No", std::slice::from_ref(&a)),
        pick(&[0, 1], "", &[a.clone(), b.clone()]),
    ];
    let words = said(&claude, &answer).unwrap();
    assert_eq!(
        files::split(&words),
        (
            "You answered: One? → No [a.txt]\nMany? → A, B, [a.txt, b.txt]",
            vec![a.clone(), a.clone(), b]
        )
    );
    let [one, many] = answer.each_ref().map(|picked| picked.other.trim());
    let picked = Answer::Picked(answer.to_vec());
    assert_eq!(
        decision(&claude, &picked)["updatedInput"]["answers"],
        json!({"One?":one,"Many?":format!("A, B, {many}")})
    );
    let mut open_code = json!({"method":opencode::QUESTION,"params":{"questions":asked}});
    assert_eq!(
        codex::decision(&open_code, &picked),
        json!({"answers":[[one],["A","B",many]]})
    );
    let codex = json!({"method":"item/tool/requestUserInput","params":{"questions":[
        {"id":"q","header":"H","question":"Why?","isOther":true,"isSecret":false,"options":null}]}});
    assert_eq!(
        codex::decision(&codex, &Answer::Picked(vec![answer[0].clone()])),
        json!({"answers":{"q":{"answers":[one]}}})
    );

    // A question that takes a choice only takes no files, and no other takes too many.
    let with = |files: &[Attached]| [answer[0].clone(), pick(&[], "", files)];
    assert!(said(&claude, &with(&vec![a.clone(); MAX_FILES])).is_some());
    assert!(said(&claude, &with(&vec![a; MAX_FILES + 1])).is_none());
    open_code["params"]["questions"][1]["custom"] = json!(false);
    assert!(said(&open_code, &answer).is_none());

    // The words of this choice end as the line about a file does, but the user attached none.
    let none = [pick(&[], "", &[]), pick(&[0], "", &[])];
    let mut faked = claude;
    faked["input"]["questions"][1]["options"][0]["label"] = forged.into();
    assert_eq!(files::split(&said(&faked, &none).unwrap()).1, []);
}
