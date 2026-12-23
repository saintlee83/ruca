//! Links in the real window, on scratch profiles. No agent starts.
use super::*;
use crate::{
    Tab,
    bots::tests::{Window, setup, wait},
};
use egui_kittest::kittest::Queryable;
use ruca_sessions::chat::Provider;

fn follow(h: &mut Window, bot: Uuid, chat: Option<Uuid>) {
    let ctx = h.ctx.clone();
    h.state_mut().open_bot_link(&ctx, Link::Bot { bot, chat });
    wait(h, |h| h.state().file_launched.is_none());
    h.run_steps(3);
}

fn front(h: &Window) -> Option<Uuid> {
    match h.state().front_tab() {
        Some(Tab::Conversation(id, _)) => Some(*id),
        _ => None,
    }
}

#[test]
fn a_link_shows_an_existing_chat_and_creates_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, b, one, two) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let count = chats.list()?.len();
    let helper = chats
        .bots()?
        .into_iter()
        .find(|bot| !user_bot(bot))
        .unwrap()
        .id;
    let plain = chats.create(&a.canonicalize()?, Provider::Codex)?;
    follow(&mut h, two, None);
    let error = h.state_mut().error.take().unwrap();
    assert!(error.contains("no Home Chat yet"), "{error}");
    for (bot, chat) in [
        (Uuid::new_v4(), None),
        (helper, None),
        (one, Some(plain)),
        (one, Some(Uuid::new_v4())),
    ] {
        follow(&mut h, bot, chat);
        assert_eq!(h.state_mut().error.take().as_deref(), Some(MISSING));
    }
    assert_eq!(chats.list()?.len(), count + 1);
    assert_eq!(h.state().workspace.as_ref(), Some(&a));

    let home = chats.open_bot_thread(two, HOME)?;
    let other = chats.open_bot_thread(two, "other")?;
    // A chat is named only together with its own bot.
    follow(&mut h, one, Some(other));
    assert_eq!(h.state_mut().error.take().as_deref(), Some(MISSING));
    h.state_mut().page = Page::Settings;
    follow(&mut h, two, None);
    assert_eq!(h.state().error, None);
    assert_eq!(h.state().workspace.as_ref(), Some(&b));
    assert_eq!(h.state().page, Page::Workbench);
    assert_eq!(front(&h), Some(home));
    follow(&mut h, two, Some(other));
    assert_eq!(front(&h), Some(other));
    assert_eq!(chats.list()?.len(), count + 3);

    h.state_mut().settings.bots.enabled = false;
    let ctx = h.ctx.clone();
    h.state_mut().open_bot_link(
        &ctx,
        Link::Bot {
            bot: two,
            chat: None,
        },
    );
    assert!(
        h.state()
            .error
            .as_ref()
            .unwrap()
            .starts_with("Bots are off.")
    );
    Ok(())
}

#[test]
fn a_link_does_not_send_what_is_queued() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, b, one, two) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let (home, beside) = (
        chats.open_bot_thread(two, HOME)?,
        chats.open_bot_thread(two, "beside")?,
    );
    // Also a chat that only comes along with the workspace.
    let mut tabs = crate::tabs::Tabs::new(vec![Tab::Conversation(beside, "Beside".into())], 0);
    tabs.reveal(Tab::Conversation(home, "Home".into()));
    tabs.show_beside(0);
    h.state_mut().benches.insert(b.clone(), tabs);
    for chat in [home, beside] {
        chats.queue_add(chat, "Ship it".into())?;
    }
    follow(&mut h, two, Some(home));
    wait(&mut h, |h| {
        h.query_all_by_label("Send queued messages").count() == 2
    });
    for chat in [home, beside] {
        assert_eq!(chats.queue_list(chat)?.len(), 1);
        assert!(chats.history(chat, None, 5)?.is_empty());
    }
    // A chat already on screen keeps the state it has.
    let chat = chats.open_bot_thread(one, HOME)?;
    follow(&mut h, one, None);
    assert_eq!(front(&h), Some(chat));
    let mut shown = Chat::of(chat);
    shown.focus_after_resume();
    h.state_mut().conversations.insert(chat, shown);
    wait(&mut h, |h| h.ctx.memory(|m| m.focused().is_some()));
    follow(&mut h, one, None);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    assert!(!h.state().conversations[&chat].queue_held());
    Ok(())
}
