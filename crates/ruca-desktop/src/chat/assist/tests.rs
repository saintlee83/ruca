use super::*;
use egui_kittest::{Harness, kittest::Queryable};

fn turn(number: u64, prompt: &str, answer: &str) -> Turn {
    Turn {
        number,
        session: Uuid::new_v4(),
        state: "completed".into(),
        prompt: prompt.into(),
        image_attachments: vec![],
        answer: answer.into(),
        error: None,
        created_ms: 0,
        steps: vec![],
        finished_ms: Some(2),
        context_cleared: false,
    }
}

#[test]
fn only_a_receipt_for_this_message_can_request_a_draft() {
    let mut a = Assist::default();
    let behavior = Behavior {
        suggested_prompts: true,
        ..Default::default()
    };
    let chat = Uuid::new_v4();
    let mut sent = turn(23, "hello", "hi");
    assert!(a.arm(Default::default(), false).is_none());
    assert!(a.arm(behavior, true).is_none());
    a.sent(chat, Some("hello"));
    assert!(!a.belongs(chat, &sent));
    let got = a.arm(behavior, false).unwrap();
    got.set((chat, 23)).unwrap();
    a.sent(chat, Some("hello"));
    assert!(a.belongs(chat, &sent));
    assert!(!a.belongs(Uuid::nil(), &sent));
    assert!(!a.belongs(chat, &turn(22, "hello", "hi")));
    sent.context_cleared = true;
    assert!(!a.belongs(chat, &sent));
}

#[test]
fn compaction_obeys_the_context_boundary_and_limits_the_transcript() {
    let mut cleared = turn(1, "Out of scope", "also hidden");
    cleared.context_cleared = true;
    let latest = turn(2, "hello", &"안녕".repeat(18_000));
    assert!(!long(std::slice::from_ref(&latest), None));
    let turns = [cleared, latest];
    assert!(long(&turns, None));
    let summary = request(Task::Summary, &turns);
    assert!(!summary.contains("Out of scope"));
    assert!(summary.contains("hello") && summary.len() < 50_000);
    assert!(request(Task::Prompt, &turns).len() < 6500);
    for invalid in [
        "/clear",
        "@another",
        "!cmd",
        "first\nsecond",
        "\u{202e}/clear",
    ] {
        assert!(clean(Task::Prompt, invalid).is_err());
    }
    assert_eq!(
        clean(Task::Prompt, " What comes next? ").unwrap(),
        "What comes next?"
    );
}

#[test]
fn tab_only_inserts_a_suggestion_into_an_empty_focused_draft() {
    let mut a = Assist::default();
    a.prompt.draft = Some("Which tests ran?".into());
    let field = egui::Id::new("draft");
    let mut h = Harness::new_ui_state(
        move |ui, (assist, text): &mut (Assist, String)| {
            assist.show(ui, field, text, true);
            ui.add(egui::TextEdit::multiline(text).id(field));
        },
        (a, String::new()),
    );
    h.run_steps(2);
    h.get_by_label("Which tests ran?");
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(1);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert_eq!(h.state().1, "Which tests ran?");
    assert!(h.state().0.prompt.draft.is_none());
    h.state_mut().0.prompt.draft = Some("Keep the existing draft.".into());
    h.run_steps(1);
    assert!(h.query_by_label("Keep the existing draft.").is_none());
}

#[test]
fn recognized_secrets_are_removed_before_clipping_and_again_on_return() {
    let secret = "synthetic-example";
    let prompt = format!("TOKEN={secret}\nWhat happened?");
    let reply = format!("{}password={secret}", "a".repeat(6000));
    let message = turn(1, &prompt, &reply);
    for task in [Task::Prompt, Task::Summary] {
        let input = request(task, std::slice::from_ref(&message));
        assert!(!input.contains(secret));
        let draft = clean(task, &format!("Which API_KEY={secret} was used?")).unwrap();
        assert!(!draft.contains(secret));
    }
}

#[test]
fn a_large_handover_leaves_room_for_the_next_question_and_masks_secrets() {
    let message = turn(
        1,
        &"a".repeat(50_000),
        &format!("token=demo-private\n{}", "안녕하세요".repeat(10000)),
    );
    let draft = handover(&"x".repeat(16 * 1024), &message);
    assert!(!draft.contains("demo-private"));
    assert!(draft.len() < 100 * 1024);
    assert_eq!(draft.matches("Excerpt ends here").count(), 2);
}

#[cfg(unix)]
#[test]
fn an_opted_in_reply_spends_one_request_and_never_sends_the_draft() -> io::Result<()> {
    use crate::chat::Chat;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let root = tempfile::tempdir()?;
    let bin = root.path().join("providers");
    fs::create_dir(&bin)?;
    let script = bin.join("claude");
    fs::write(
        &script,
        r#"#!/bin/sh
printf '%s\n' "$@" >options
/bin/cat >request
echo called >>requests
echo 'Which part needs a test?'
"#,
    )?;
    crate::program::executable(&script)?;
    let mut h = crate::tests::window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let cwd = app.workspace.clone().unwrap();
    let chats = app.sessions.chats()?;
    let id = chats.create(&cwd, Provider::Claude)?;
    let mut chat = Chat::of(id);
    chat.list = vec![chats.info(id)?];
    chat.turns = vec![turn(1, "Inspect this", "TOKEN=private-test-data\nDone")];
    app.agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    assert!(
        app.agents
            .iter()
            .any(|agent| agent.id == "claude" && agent.executable == script)
    );
    let behavior = Behavior {
        suggested_prompts: true,
        ..Default::default()
    };
    let receipt = chat.assist.arm(behavior, false).unwrap();
    receipt.set((id, 1)).unwrap();
    chat.assist.sent(id, Some("Inspect this"));
    app.settings.chat_behavior = behavior;
    app.conversations.insert(id, chat);
    let end = Instant::now() + Duration::from_secs(45);
    loop {
        app.assist_chats(&ctx);
        let offer = &app.conversations[&id].assist.prompt;
        assert!(!offer.failed && Instant::now() < end);
        if let Some(draft) = &offer.draft {
            assert_eq!(draft, "Which part needs a test?");
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    for _ in 0..4 {
        app.assist_chats(&ctx);
    }
    assert_eq!(fs::read_to_string(cwd.join("requests"))?, "called\n");
    let sent = fs::read_to_string(cwd.join("request"))?;
    assert!(sent.contains("Inspect this") && !sent.contains("private-test-data"));
    assert!(fs::read_to_string(cwd.join("options"))?.contains("--no-session-persistence"));
    assert!(chats.history(id, None, 5)?.is_empty());
    assert!(app.conversations[&id].composer().is_empty());
    Ok(())
}
