use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

fn window(
    sessions: &Store,
    root: &Path,
    mut chat: Chat,
    provider: Provider,
) -> Harness<'static, Chat> {
    let (store, cwd) = (sessions.clone(), root.to_owned());
    chat.providers = Some(vec![provider]);
    chat.provider = provider;
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 700.0))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                chat.show(ui, &store, &cwd, &mut width, None);
            },
            chat,
        );
    h.run_steps(4);
    h
}

#[test]
fn plan_is_a_choice_of_a_claude_chat_that_queued_messages_take_along() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = Store::at(&root.path().join("profile"))?;
    let codex = sessions.chats()?.create(root.path(), Provider::Codex)?;
    let h = window(&sessions, root.path(), Chat::of(codex), Provider::Codex);
    assert!(h.query_by_label("Plan").is_none());

    let id = sessions.chats()?.create(root.path(), Provider::Claude)?;
    let mut h = window(&sessions, root.path(), Chat::of(id), Provider::Claude);
    h.get_by_label("Plan").click();
    h.run_steps(2);
    // Any window, and Ruca after a restart, reads it from there.
    assert_eq!(sessions.chats()?.plan_mode(id)?, Some(true));
    h.state_mut().prompt = "Move the parser".into();
    h.state_mut().enqueue(&sessions, None)?;
    h.state_mut().prompt = "/plan then the lexer".into();
    h.state_mut().set_plan_mode(&sessions, false);
    let ctx = h.ctx.clone();
    let sent = |chat: &mut Chat| !chat.run_command(&ctx, &sessions, Provider::Claude, true, true);
    assert!(sent(h.state_mut()));
    assert_eq!(h.state().composer(), "then the lexer");
    assert_eq!(sessions.chats()?.plan_mode(id)?, Some(true));
    h.state_mut().set_plan_mode(&sessions, false);
    h.state_mut().prompt = "Do this now".into();
    h.state_mut().enqueue(&sessions, None)?;
    let queue = sessions.chats()?.queue_list(id)?;
    assert_eq!(
        queue.iter().map(|row| row.plan).collect::<Vec<_>>(),
        [true, false]
    );
    h.run_steps(4);
    // The mark of the first row, and the switch.
    assert!(h.query_all_by_value("Plan").next().is_some());
    Ok(())
}

#[test]
fn a_new_chat_for_a_bot_has_no_plan_mode() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = Store::at(&root.path().join("profile"))?;
    let mut chat = Chat::default();
    assert!(chat.set_plan_mode(&sessions, true));
    assert_eq!(chat.plan_mode(Provider::Claude), Some(true));
    assert_eq!(chat.plan_mode(Provider::Codex), None);
    chat.bot = Some(ruca_sessions::Uuid::new_v4());
    assert_eq!(chat.plan_mode(Provider::Claude), None);
    assert!(!chat.set_plan_mode(&sessions, true));
    assert!(chat.error.is_some());
    Ok(())
}
