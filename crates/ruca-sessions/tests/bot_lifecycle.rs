use ruca_sessions::{
    Store, Uuid,
    chat::{
        Provider,
        bots::{Role, settings::Settings},
    },
};
use std::{fs, io};

fn role(name: &str) -> Role {
    Role {
        name: name.into(),
        purpose: "review".into(),
        watches: None,
        does: None,
        reports: None,
    }
}

#[test]
fn only_unused_dedicated_chats_are_reused_and_old_requests_keep_the_original_chat() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let bot = chats.register_bot(root.path(), Provider::Codex, role("owner"))?;
    let other = chats.register_bot(root.path(), Provider::Codex, role("other"))?;
    let home = chats.open_bot_thread(bot, "home")?;
    let first = chats.start_bot_session(bot, Uuid::new_v4())?;
    assert!(first.created && !first.replayed);
    assert_ne!(first.session_id, home);
    assert!(chats.start_bot_session(other, first.request_id).is_err());
    assert_eq!(
        chats.start_bot_session(bot, Uuid::new_v4())?.session_id,
        first.session_id
    );
    chats.queue_add(first.session_id, "pending".into())?;
    let second = chats.start_bot_session(bot, Uuid::new_v4())?;
    assert_ne!(first.session_id, second.session_id);
    chats.attachment_start(second.session_id, "work.png", 100, None)?;
    let third = chats.start_bot_session(bot, Uuid::new_v4())?;
    assert_ne!(second.session_id, third.session_id);
    let version = chats.queue_review(third.session_id)?.delivery.version;
    chats.set_queue_paused(third.session_id, true, &version)?;
    let fourth = chats.start_bot_session(bot, Uuid::new_v4())?;
    assert_ne!(third.session_id, fourth.session_id);
    assert!(chats.history(fourth.session_id, None, 10)?.is_empty());
    let replay = store.chats()?.start_bot_session(bot, first.request_id)?;
    assert!(replay.replayed && !replay.created);
    assert_eq!(replay.session_id, first.session_id);
    assert_eq!(chats.bot_threads(bot, None, 20)?.len(), 5);
    assert!(!chats.review_bot_removal(bot)?.empty);
    Ok(())
}

#[test]
fn an_untouched_chat_is_reused_as_long_as_it_has_what_the_bot_s_settings_give() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let bot = chats.register_bot(root.path(), Provider::Claude, role("owner"))?;
    let start = || io::Result::Ok(chats.start_bot_session(bot, Uuid::new_v4())?.session_id);
    let set = |model: Option<&str>, permission: Option<&str>| {
        let settings = Settings {
            model: model.map(Into::into),
            permission: permission.map(Into::into),
            ..Default::default()
        };
        chats.set_bot_settings(bot, &settings)
    };
    let plain = start()?;
    set(Some("opus"), Some("ask"))?;
    // The plain one would start without the settings.
    let opus = start()?;
    assert_ne!(opus, plain);
    assert_eq!(start()?, opus);
    // The user's own choice in a chat makes it theirs.
    chats.options(opus, Some(Some("sonnet".into())), None)?;
    let next = start()?;
    assert_ne!(next, opus);
    assert_eq!(start()?, next);
    // Not given to a new chat, so it does not tell them apart.
    set(Some("opus"), Some("accept-edits"))?;
    let edits = start()?;
    assert_ne!(edits, next);
    set(Some("opus"), None)?;
    assert_eq!(start()?, edits);
    Ok(())
}

#[test]
fn simultaneous_blank_requests_publish_one_thread() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let bot = store
        .chats()?
        .register_bot(root.path(), Provider::Codex, role("review"))?;
    let settings = Settings {
        permission: Some("ask".into()),
        ..Default::default()
    };
    store.chats()?.set_bot_settings(bot, &settings)?;
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let handles = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let db = store.chats()?;
                    barrier.wait();
                    db.start_bot_session(bot, Uuid::new_v4())
                })
            })
            .collect::<Vec<_>>();
        let all = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<io::Result<Vec<_>>>()?;
        assert_eq!(all.iter().filter(|s| s.created).count(), 1);
        assert!(all.iter().all(|s| s.session_id == all[0].session_id));
        Ok(())
    })
}

#[test]
fn removing_only_unused_registrations_protects_old_writers_and_keeps_the_folder()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let store = Store::at(&profile)?;
    let chats = store.chats()?;
    let old = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let schema = || old.pragma_query_value(None, "user_version", |r| r.get::<_, u64>(0));
    let previous = schema()?;
    let add = |name| chats.register_bot(root.path(), Provider::Claude, role(name));
    let remove = add("unused")?;
    let review = chats.review_bot_removal(remove)?;
    assert!(review.empty);
    fs::write(root.path().join("keep"), "local work")?;
    chats.rename_bot(remove, "new name")?;
    assert!(chats.remove_empty_bot(remove, &review.revision).is_err());
    let fresh = chats.review_bot_removal(remove)?;
    assert!(chats.remove_empty_bot(remove, &fresh.revision)?);
    assert!(!store.chats()?.remove_empty_bot(remove, &fresh.revision)?);
    assert_eq!(
        chats.bot(remove).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(fs::read_to_string(root.path().join("keep"))?, "local work");
    assert!(
        old.execute(
            "INSERT INTO bot_prompts(bot,name,prompt) VALUES(?,'stale','ignored')",
            [remove.to_string()]
        )
        .is_err()
    );
    let prompt = add("prompt")?;
    chats.save_prompt(prompt, "a", "do work")?;
    let fact = add("fact")?;
    chats.edit_memory(fact, None, Some("a fact"), None)?;
    let tool = add("tool")?;
    chats.set_composio_tools(tool, "owner", vec!["GITHUB_LIST_REPOS".into()])?;
    let thread = add("thread")?;
    chats.open_bot_thread(thread, "empty")?;
    let sender = add("from")?;
    let recipient = add("to")?;
    chats.allow_handoff(sender, recipient)?;
    let member = add("group")?;
    chats.create_group("team", &[member, thread])?;
    for id in [prompt, fact, tool, thread, sender, recipient, member] {
        let check = chats.review_bot_removal(id)?;
        assert!(!check.empty);
        assert!(chats.remove_empty_bot(id, &check.revision).is_err());
        assert!(chats.bot(id).is_ok());
    }
    let slot = Uuid::new_v4();
    let create =
        || chats.register_bot_once(slot, root.path(), "fixture", Provider::Codex, role("new"));
    let bot = create()?;
    assert!(chats.remove_empty_bot(bot, &chats.review_bot_removal(bot)?.revision)?);
    assert!(create().is_err());
    assert_eq!(schema()?, previous);
    Ok(())
}
