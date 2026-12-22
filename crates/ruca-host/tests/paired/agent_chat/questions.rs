use super::*;
use ruca_sessions::Store as Sessions;

const LIST: &str = "ruca.agentSession.questions";
const REPLY: &str = "agentSession.respondToQuestion";

#[tokio::test]
async fn question_grants_are_separate_from_approvals_history_and_control() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = Sessions::at(&profile)?.chats()?;
    let chat = chats.create(&root, Provider::Claude)?;
    let read = chats.create(&root, Provider::Claude)?;
    let approve = chats.create(&root, Provider::Gemini)?;
    let link = profile.join("link");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--answer-agent-question", Path::new(&chat.to_string())),
            ("--answer-agent-approval", Path::new(&approve.to_string())),
            ("--share-agent-chat", Path::new(&read.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let base = json!({"sessionId":chat});
    let answer = json!({"sessionId":chat,"turnId":Uuid::new_v4(),"itemId":Uuid::new_v4(),
        "requestId":Uuid::new_v4(),"expectedRevision":1,"optionId":"q1:choice-1"});
    let list = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::Chat(Box::new(Request {
            chat,
            command: Chat::Questions {},
        })),
    )
    .await?;
    assert_eq!(list["result"], json!({"sessionId":chat,"questions":[]}));
    for (name, body) in [
        (LIST, json!({"sessionId":read})),
        (LIST, json!({"sessionId":approve})),
        ("ruca.agentSession.approvals", base.clone()),
        ("agentSession.ensure", base.clone()),
        ("agentSession.history", base.clone()),
        ("agentSession.cancel", base.clone()),
        (REPLY, answer.clone()),
    ] {
        assert_eq!(
            peer.call(name, body).await?["error"]["code"],
            "permission_denied",
            "{name}"
        );
    }
    for (name, body) in [(LIST, base.clone()), (REPLY, answer.clone())] {
        assert_eq!(
            phone.call(name, body).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut unreviewed = answer;
    unreviewed["updatedInput"] = json!({"custom":"not accepted"});
    assert_eq!(
        peer.call(REPLY, unreviewed).await?["error"]["code"],
        "invalid_params"
    );
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(LIST, base).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

// A separate test process owns the temporary PATH. No environment variable
// in the test runner points other tests at the fixture provider.
#[cfg(unix)]
#[test]
#[ignore = "invoked only by the isolated Claude fixture"]
fn launch_personal_turn() -> Result<()> {
    let home = std::env::var_os("RUCA_QUESTION_TEST_PROFILE").unwrap();
    let chat = std::env::var("RUCA_QUESTION_TEST_CHAT")?.parse()?;
    Sessions::at(Path::new(&home))?
        .chats()?
        .send_with_interactive_questions(chat, "paired", &std::env::current_exe()?)?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn only_a_provider_confirmed_choice_can_return_a_paired_receipt() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("work");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    fs::create_dir(&bin)?;
    let cli = bin.join("claude");
    fs::write(
        &cli,
        include_bytes!("../../../../ruca-sessions/tests/fixtures/question-provider.py"),
    )?;
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700))?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = Sessions::at(&profile)?.chats()?;
    let chat = chats.create(&root, Provider::Claude)?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--answer-agent-question", Path::new(&chat.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let path = std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])?;
    let child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "agent_chat::questions::launch_personal_turn",
            "--ignored",
        ])
        .env("PATH", path)
        .env("HOME", tmp.path())
        .env("RUCA_HOME", &profile)
        .env("RUCA_QUESTION_TEST_PROFILE", &profile)
        .env("RUCA_QUESTION_TEST_CHAT", chat.to_string())
        .output()?;
    anyhow::ensure!(child.status.success(), "{child:?}");
    let deadline = Instant::now() + Duration::from_secs(15);
    let item = loop {
        let data = result(&mut peer, LIST, json!({"sessionId":chat})).await?;
        if let Some(offer) = data["questions"].as_array().unwrap().first() {
            assert!(!data.to_string().contains("provider-private-sentinel"));
            break offer.clone();
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "No Claude question {:?}",
            chats.history(chat, None, 1)?
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let request_id = Uuid::new_v4();
    let invoke = || {
        RuntimeRequest::Chat(Box::new(Request {
            chat,
            command: Chat::RespondToQuestion {
                turn_id: serde_json::from_value(item["turnId"].clone()).unwrap(),
                item_id: serde_json::from_value(item["itemId"].clone()).unwrap(),
                expected_revision: 1,
                option_id: "q1:choice-2".into(),
                request_id,
            },
        }))
    };
    for replayed in [false, true] {
        let receipt = inspect(Offer::read_file(&link)?, invoke()).await?;
        assert_eq!(receipt["result"]["status"], "confirmed", "{receipt}");
        assert_eq!(receipt["result"]["replayed"], replayed);
        assert_eq!(receipt["result"]["itemId"], item["itemId"]);
    }
    assert_eq!(
        fs::read_to_string(root.join("choices.jsonl"))?
            .lines()
            .count(),
        1
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let turn = chats.history(chat, None, 1)?.pop().unwrap();
        if turn.state == "completed" {
            assert_eq!(turn.answer, "provider reply");
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline && turn.state == "running",
            "{turn:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}
