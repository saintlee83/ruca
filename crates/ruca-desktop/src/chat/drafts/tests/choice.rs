//! A new chat that was not sent comes back as it was set up.
use super::*;
use crate::{
    chat::{
        Pending,
        choice::{AGENT_GONE, FOR_ANOTHER, UNREAD},
    },
    job::Job,
};
use ruca_sessions::chat::codex::Selection;

const MODE: &str = "accept-edits";

fn window(root: &Path) -> io::Result<App> {
    let mut h = crate::tests::window(root)?;
    without_agents(h.state_mut());
    for pane in h.state_mut().chat_panes.values_mut() {
        pane.providers = Some(vec![]);
    }
    Ok(h)
}

/// The same profile in another window, after `change` to what is kept for the new chat `id`.
fn rewritten(h: App, id: Uuid, change: impl FnOnce(&mut Vec<Piece>)) -> io::Result<App> {
    let profile = h.state().store.profile_dir().to_owned();
    h.state().snapshot(&h.ctx).store(&profile)?;
    let key = Key::new(&path(&h), None, Some(id), None);
    drop(h);
    let mut db = Database::start(&profile, false).unwrap();
    let kept = db.read(key).unwrap();
    let mut draft = kept.draft.unwrap();
    change(&mut draft.pieces);
    db.change(key, kept.version.as_deref(), Some(&draft))
        .unwrap();
    let mut h = opened(profile)?;
    known(&mut h);
    flush(&mut h);
    Ok(h)
}

/// A new chat in a tab of its own, set up before anything is written.
fn set_up(
    h: &mut App,
    agent: Provider,
    model: &str,
    effort: &str,
    more: impl FnOnce(&mut Chat, &ruca_sessions::Store),
) -> io::Result<Uuid> {
    let cwd = path(h);
    let sessions = h.state().sessions.clone();
    let chat = h.state_mut().open_chat_draft(cwd);
    chat.start_with(agent, None, Some(MODE.into()), String::new());
    chat.change_model(&sessions, agent, Some(Some(model.into())), None)?;
    let effort = Selection {
        model: Some(model.into()),
        effort: Some(effort.into()),
        fast: agent == Provider::Claude,
    };
    chat.change_model(&sessions, agent, None, Some(effort))?;
    more(chat, &sessions);
    known(h);
    flush(h);
    let Some(Tab::Draft(id)) = h.state().front_tab() else {
        panic!("missing draft tab")
    };
    Ok(*id)
}

fn claude(h: &mut App) -> io::Result<Uuid> {
    set_up(h, Provider::Claude, "sonnet", "high", |chat, sessions| {
        assert!(chat.set_plan_mode(sessions, true));
    })
}

fn is_claude(chat: &Chat) -> bool {
    chat.provider == Provider::Claude
        && chat.model.as_deref() == Some("sonnet")
        && chat.reasoning.effort.as_deref() == Some("high")
        && chat.reasoning.fast
        && chat.permission.as_deref() == Some(MODE)
        && chat.plan_mode(Provider::Claude) == Some(true)
        && !chat.goal_mode
}

fn show(h: &mut App, id: Uuid) {
    let cwd = path(h);
    let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
    tabs.reveal(Tab::Draft(id));
    h.run_steps(1);
    known(h);
    flush(h);
}

fn stored(h: &App, part: &str) -> bool {
    written(h.state());
    let file = h.state().store.profile_dir().join(db::DIRECTORY);
    let bytes = fs::read(file.join(db::FILE)).unwrap();
    String::from_utf8_lossy(&bytes).contains(part)
}

#[test]
fn each_new_chat_comes_back_as_it_was_set_up_after_a_crash_and_after_quitting() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let one = claude(&mut h)?;
    type_text(&mut h, "for Claude");
    let two = set_up(&mut h, Provider::Codex, "gpt-5.5", "low", |_, _| {})?;
    type_text(&mut h, "for Codex");
    h.get_by_label("Goal").click();
    flush(&mut h);
    // What another chat of the profile picks since is not for this one.
    let sol = Selection {
        model: Some("gpt-5.6-sol".into()),
        ..Default::default()
    };
    h.state().sessions.chats()?.pick_codex(None, &sol)?;

    let check = |h: &mut App| {
        show(h, one);
        assert_eq!(current(h).composer(), "for Claude");
        assert!(is_claude(current(h)));
        h.get_by_label(RESTORED);
        show(h, two);
        let chat = current(h);
        assert_eq!(chat.composer(), "for Codex");
        assert_eq!(chat.provider, Provider::Codex);
        assert_eq!(chat.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(chat.reasoning.effort.as_deref(), Some("low"));
        assert!(chat.reasoning.explicit && chat.goal_mode);
        assert_eq!(chat.permission.as_deref(), Some(MODE));
        assert!(!chat.plan.new_chat && !chat.loses_words());
        assert_eq!(h.state().error, None);
    };
    // No frame of the first window says that it ends.
    let mut crashed = second(&h)?;
    check(&mut crashed);
    drop(crashed);
    let mut h = restart(h)?;
    check(&mut h);
    // It is all sent by what is shown.
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn a_chat_that_follows_the_settings_still_does_when_it_comes_back() -> io::Result<()> {
    use crate::chat::behavior::Behavior;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let cwd = path(&h);
    let chat = h.state_mut().open_chat_draft(cwd);
    chat.start_new(Provider::Codex);
    flush(&mut h);
    type_text(&mut h, "as set in Settings");
    flush(&mut h);
    let sol = Selection {
        model: Some("gpt-5.6-sol".into()),
        ..Default::default()
    };
    h.state().sessions.chats()?.pick_codex(None, &sol)?;
    let ask = r#"{"permission":"ask"}"#;
    let ask: Behavior = serde_json::from_str(ask)?;
    h.state_mut().settings.chat_behavior.permission = ask.permission;
    let mut h = restart(h)?;
    known(&mut h);
    flush(&mut h);
    let chat = current(&h);
    assert_eq!(chat.composer(), "as set in Settings");
    assert_eq!(chat.model.as_deref(), Some("gpt-5.6-sol"));
    assert_eq!(chat.permission.as_deref(), Some("ask"));
    Ok(())
}

#[test]
fn a_choice_without_words_comes_back_and_goes_with_the_words_that_follow() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    claude(&mut h)?;
    assert!(stored(&h, MODE));
    assert!(!current(&h).loses_words());
    let mut h = restart(h)?;
    known(&mut h);
    flush(&mut h);
    assert!(is_claude(current(&h)) && current(&h).composer().is_empty());
    assert!(h.query_by_label(RESTORED).is_none(), "nothing was written");
    let mut h = restart(h)?;
    known(&mut h);
    flush(&mut h);
    assert!(is_claude(current(&h)), "it stays until it is used");
    type_text(&mut h, "words");
    flush(&mut h);
    clear(&mut h);
    assert!(!stored(&h, MODE));
    assert!(is_claude(current(&h)), "the pane still shows it");
    let mut h = restart(h)?;
    known(&mut h);
    flush(&mut h);
    assert!(current(&h).model.is_none() && !current(&h).plan.new_chat);
    Ok(())
}

#[test]
fn nothing_of_the_choice_stays_once_its_message_is_gone() -> io::Result<()> {
    type End = fn(&mut App, Uuid) -> io::Result<()>;
    let ends: [(&str, End); 5] = [
        ("emptied", |h, _| {
            clear(h);
            Ok(())
        }),
        ("closed", |h, id| {
            let cwd = path(h);
            let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
            let index = tabs.index_of(&Tab::Draft(id).key()).unwrap();
            h.state_mut().commit_tab_close(&cwd, index, true);
            h.run_steps(3);
            Ok(())
        }),
        ("switched off", |h, _| {
            switch_off(h);
            Ok(())
        }),
        ("workspace deleted", |h, _| {
            let cwd = path(h);
            h.state_mut().let_go(&cwd);
            Ok(())
        }),
        ("sent", |h, id| {
            let (cwd, ctx) = (path(h), h.ctx.clone());
            // No agent is started.
            let sent = h.state().sessions.chats()?;
            let sent = sent.create(&cwd, Provider::Claude)?;
            let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
            let chat = tabs.chat_drafts.get_mut(&id).unwrap();
            let receipt = chat.recovery.ticket().unwrap();
            chat.recovery.sends();
            chat.pending = Some(Pending {
                conversation: None,
                typed: Some(chat.prompt.clone()),
                reply: None,
                request: Job::start(&ctx, move || {
                    receipt.accepted();
                    Ok(sent)
                }),
            });
            let until = std::time::Instant::now() + LONG;
            while !h.state().conversations.contains_key(&sent) {
                assert!(std::time::Instant::now() < until);
                h.run_steps(1);
                thread::sleep(Duration::from_millis(5));
            }
            flush(h);
            Ok(())
        }),
    ];
    for (how, end) in ends {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let id = claude(&mut h)?;
        type_text(&mut h, "words for Claude");
        flush(&mut h);
        assert!(stored(&h, MODE) && stored(&h, "words for Claude"), "{how}");
        end(&mut h, id)?;
        if h.state().settings.remember_chat_text {
            written(h.state());
        }
        let file = h.state().store.profile_dir().join(db::DIRECTORY);
        let raw = fs::read(file.join(db::FILE))?;
        let raw = String::from_utf8_lossy(&raw);
        assert!(!raw.contains(MODE) && !raw.contains("sonnet"), "{how}");
        assert!(!raw.contains("words for Claude"), "{how}");
        // Nor beside the chats, where an earlier Ruca kept Plan mode.
        let chats = h.state().store.profile_dir().join("sessions/chats.sqlite3");
        let db = rusqlite::Connection::open(chats).unwrap();
        let plans = "SELECT count(*) FROM chat_plans";
        let plans: i64 = db.query_row(plans, [], |r| r.get(0)).unwrap();
        assert_eq!(plans, 0, "{how}");
    }
    Ok(())
}

#[test]
fn a_new_chat_asks_first_where_it_is_not_known_what_its_agent_was_allowed() -> io::Result<()> {
    for (unread, note) in [(true, UNREAD), (false, AGENT_GONE)] {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let id = claude(&mut h)?;
        type_text(&mut h, "words");
        flush(&mut h);
        let file = path(&h).join("notes").to_str().unwrap().to_owned();
        let mut h = rewritten(h, id, |pieces| {
            *pieces = vec![
                About::File {
                    path: file,
                    way: None,
                }
                .piece(Uuid::new_v4(), None),
            ];
            pieces.push(match unread {
                true => Piece {
                    id: Uuid::nil(),
                    about: r#"{"later":{"permission":"ask"}}"#.into(),
                    bytes: None,
                },
                // A bot that is deleted by now.
                false => About::Bot.piece(Uuid::new_v4(), None),
            });
        })?;
        assert_eq!(current(&h).composer(), "words");
        assert!(current(&h).bot.is_none() && !current(&h).default_permission);
        assert_eq!(current(&h).permission.as_deref(), Some("ask"));
        assert!(!current(&h).documents.is_empty(), "its file stays");
        assert!(h.query_by_label_contains("could not be attached").is_none());
        h.run_steps(30);
        h.get_by_label(note);
        // Until the user chooses.
        h.get_by_label("Goal").click();
        h.run_steps(3);
        assert!(h.query_by_label(note).is_none());
        assert_eq!(current(&h).permission.as_deref(), Some("ask"));
    }
    Ok(())
}

#[test]
fn a_bot_that_is_deleted_meanwhile_leaves_the_message_and_none_of_its_limits() -> io::Result<()> {
    use ruca_sessions::chat::bots::Role;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (cwd, chats) = (path(&h), h.state().sessions.chats()?);
    let role = Role {
        name: "Careful".into(),
        purpose: "Reads".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(&cwd, Provider::Claude, role)?;
    h.state_mut()
        .open_chat_draft(cwd.clone())
        .start_with_bot(bot);
    known(&mut h);
    type_text(&mut h, "for the bot");
    flush(&mut h);
    let Some(Tab::Draft(id)) = h.state().front_tab() else {
        panic!("missing draft tab")
    };
    let id = *id;
    let file = cwd.join("notes").to_str().unwrap().to_owned();
    let mut h = rewritten(h, id, |pieces| {
        pieces.push(
            About::File {
                path: file,
                way: None,
            }
            .piece(Uuid::new_v4(), None),
        );
    })?;
    assert_eq!(current(&h).bot, Some(bot));
    assert_eq!(current(&h).permission.as_deref(), Some("full-access"));
    chats.delete_bot(bot, &chats.review_bot_deletion(bot)?)?;
    let until = std::time::Instant::now() + LONG;
    while current(&h).bot.is_some() {
        assert!(std::time::Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert_eq!(current(&h).composer(), "for the bot");
    assert_eq!(current(&h).permission.as_deref(), Some("ask"));
    assert!(!current(&h).documents.is_empty(), "its file stays");
    h.get_by_label(AGENT_GONE);
    Ok(())
}

#[test]
fn a_model_is_gone_only_if_the_agent_always_lists_all_it_has() -> io::Result<()> {
    use crate::chat::model_lists::{Offer, Source};
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(root.path())?;
    let offer = |model: &str| Offer {
        models: vec![(model.to_owned(), model.to_owned())].into(),
        asking: false,
        told: true,
    };
    for (provider, stays) in [(Provider::OpenCode, false), (Provider::Gemini, true)] {
        let source = Source {
            provider,
            program: None,
            bound: None,
            effort_of: None,
        };
        let mut chat = Chat {
            provider,
            model: Some("chosen".into()),
            ..Chat::default()
        };
        for listed in ["chosen", "other"] {
            assert_eq!(chat.model.as_deref(), Some("chosen"));
            chat.check_model(&Context::default(), &sessions, &source, &offer(listed));
        }
        assert_eq!(chat.model.is_some(), stays);
    }
    Ok(())
}

#[test]
fn a_choice_that_comes_late_still_limits_what_was_chosen_meanwhile() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = claude(&mut h)?;
    type_text(&mut h, "kept");
    flush(&mut h);
    // As if this window had just opened, and was used before the disk answered.
    let cwd = path(&h);
    let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
    let chat = tabs.chat_drafts.get_mut(&id).unwrap();
    chat.recovery = Slot::default();
    chat.start_new(Provider::Codex);
    (chat.prompt, chat.goal_mode, chat.plan.new_chat) = ("typed".into(), true, false);
    known(&mut h);
    flush(&mut h);
    let chat = current(&h);
    assert_eq!(chat.composer(), "kept\n\ntyped");
    assert!(chat.provider == Provider::Codex && chat.goal_mode);
    assert_eq!(chat.permission.as_deref(), Some(MODE));
    assert!(chat.plan.new_chat);
    Ok(())
}

#[test]
fn what_comes_late_and_is_not_known_or_was_for_another_agent_still_asks_first() -> io::Result<()> {
    let unread = |pieces: &mut Vec<Piece>| {
        *pieces = vec![Piece {
            id: Uuid::nil(),
            about: r#"{"later":{"permission":"ask"}}"#.into(),
            bytes: None,
        }];
    };
    let deleted_bot = |pieces: &mut Vec<Piece>| {
        *pieces = vec![About::Bot.piece(Uuid::new_v4(), None)];
    };
    let own_settings = |_: &mut Vec<Piece>| {};
    type Change = fn(&mut Vec<Piece>);
    let cases: [(Change, &str); 3] = [
        (unread, UNREAD),
        (deleted_bot, FOR_ANOTHER),
        (own_settings, FOR_ANOTHER),
    ];
    for (change, note) in cases {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let id = set_up(&mut h, Provider::Claude, "sonnet", "high", |chat, _| {
            chat.permission = None;
        })?;
        type_text(&mut h, "kept");
        flush(&mut h);
        let mut h = rewritten(h, id, change)?;
        for chosen in [None, Some("full-access")] {
            let cwd = path(&h);
            let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
            let chat = tabs.chat_drafts.get_mut(&id).unwrap();
            chat.recovery = Slot::default();
            chat.prompt.clear();
            match chosen {
                None => chat.start_new(Provider::Codex),
                Some(mode) => {
                    chat.start_with(Provider::Codex, None, Some(mode.into()), String::new());
                }
            }
            known(&mut h);
            flush(&mut h);
            h.run_steps(3);
            let chat = current(&h);
            assert_eq!(chat.composer(), "kept", "{note}");
            assert_eq!(chat.provider, Provider::Codex);
            assert_eq!(chat.permission.as_deref(), chosen.or(Some("ask")), "{note}");
            assert_eq!(h.query_by_label(note).is_some(), chosen.is_none(), "{note}");
        }
    }
    Ok(())
}

#[test]
fn a_new_chat_keeps_its_choice_while_its_pane_shows_another_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (cwd, sessions) = (path(&h), h.state().sessions.clone());
    let pane = h.state_mut().chat_panes.get_mut(&cwd).unwrap();
    let words = "words of the pane".to_owned();
    pane.start_with(Provider::Claude, Some("sonnet".into()), None, words);
    flush(&mut h);
    let other = sessions.chats()?.create(&cwd, Provider::Codex)?;
    let pane = h.state_mut().chat_panes.get_mut(&cwd).unwrap();
    pane.open(other);
    flush(&mut h);
    let pane = h.state_mut().chat_panes.get_mut(&cwd).unwrap();
    assert!(pane.model.is_none());
    pane.keep_parked(None);
    assert!(!pane.loses_words());
    assert!(stored(&h, "sonnet"));
    Ok(())
}

#[test]
fn two_views_of_one_new_chat_show_the_same_choice() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = claude(&mut h)?;
    type_text(&mut h, "words");
    flush(&mut h);
    let mut other = second(&h)?;
    show(&mut other, id);
    assert!(is_claude(current(&other)));
    // The other window changes the model, and this one does not take it back.
    let sessions = other.state().sessions.clone();
    let cwd = path(&other);
    let tabs = other.state_mut().benches.get_mut(&cwd).unwrap();
    let chat = tabs.chat_drafts.get_mut(&id).unwrap();
    chat.change_model(
        &sessions,
        Provider::Claude,
        Some(Some("haiku".into())),
        None,
    )?;
    flush(&mut other);
    assert!(stored(&other, "haiku"));
    type_text(&mut h, " more");
    flush(&mut h);
    assert!(current(&h).loses_words());
    assert!(stored(&h, "haiku") && !stored(&h, "words more"));
    Ok(())
}

#[test]
fn plan_mode_of_a_draft_from_an_earlier_ruca_is_taken_over_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = claude(&mut h)?;
    let key = Key::new(&path(&h), None, Some(id), None);
    let scope = current(&h).recovery.scope().unwrap();
    let chats = h.state().sessions.chats()?;
    let profile = h.state().store.profile_dir().to_owned();
    h.state().snapshot(&h.ctx).store(&profile)?;
    drop(h);
    let mut db = Database::start(&profile, false).unwrap();
    let version = db.read(key).unwrap().version;
    db.change(key, version.as_deref(), draft("from before").as_ref())
        .unwrap();
    chats.set_draft_plan_mode(&scope, true)?;
    let mut h = opened(profile)?;
    known(&mut h);
    flush(&mut h);
    assert_eq!(current(&h).composer(), "from before");
    assert!(current(&h).plan.new_chat);
    assert!(current(&h).model.is_none());
    assert!(chats.draft_plan_mode(&scope)?);
    // From here on it is kept with the draft.
    type_text(&mut h, " and now");
    flush(&mut h);
    let mut h = restart(h)?;
    known(&mut h);
    flush(&mut h);
    assert!(current(&h).plan.new_chat);
    assert!(!chats.draft_plan_mode(&scope)?);
    Ok(())
}

#[cfg(unix)]
mod gone {
    use super::*;
    use crate::chat::{
        choice::MODEL_GONE,
        model_lists::{self, tests::agent},
    };
    use crate::tabs::Tabs;
    use egui::accesskit::Role;
    use std::cell::Cell;

    /// The window of a computer that has these agents, of which `off` is switched off.
    fn with(profile: PathBuf, agents: &[&str], off: Option<&str>) -> io::Result<App> {
        let bin = profile.join(format!("bin-{}", agents.join("-")));
        fs::create_dir_all(&bin)?;
        for name in agents {
            agent(&bin.join(name), "exit 1")?;
        }
        let installed = ruca_terminal::agents::installed_on(bin.as_os_str());
        let off = off.map(str::to_owned);
        let first = Cell::new(true);
        opened_as(profile, move |_, app| {
            if first.replace(false) {
                let preferences = &mut app.agent_preferences;
                preferences.disabled_tui_agents.extend(off.clone());
                app.installed_agents = installed.clone();
                app.agents = crate::offered(&app.installed_agents, &app.agent_preferences);
            }
        })
    }

    #[test]
    fn words_for_an_agent_that_is_gone_or_switched_off_come_back_and_can_be_sent() -> io::Result<()>
    {
        for (agents, off) in [
            (&["codex"][..], None),
            (&["codex", "claude"][..], Some("claude")),
        ] {
            let root = tempfile::tempdir()?;
            let h = window(root.path())?;
            let profile = h.state().store.profile_dir().to_owned();
            drop(h);
            let mut h = with(profile.clone(), &["codex", "claude"], None)?;
            claude(&mut h)?;
            type_text(&mut h, "for Claude");
            flush(&mut h);
            h.state().snapshot(&h.ctx).store(&profile)?;
            drop(h);
            let mut h = with(profile.clone(), agents, off)?;
            known(&mut h);
            flush(&mut h);
            let chat = current(&h);
            assert_eq!(chat.composer(), "for Claude");
            assert_eq!(chat.provider, Provider::Codex);
            assert!(chat.model.is_none() && chat.reasoning.effort.is_none());
            assert_eq!(chat.permission.as_deref(), Some(MODE));
            assert!(chat.error.is_none() && !chat.loses_words());
            assert!(chat.pending.is_none());
            h.get_by_label(AGENT_GONE);
            // Nothing is stored anew, so that all is back with the agent.
            assert!(stored(&h, "sonnet"));
            drop(h);
            let mut h = with(profile, &["codex", "claude"], None)?;
            let preferences = &mut h.state_mut().agent_preferences;
            assert!(preferences.disabled_tui_agents.is_empty());
            flush(&mut h);
            assert!(is_claude(current(&h)));
        }
        Ok(())
    }

    #[test]
    fn an_agent_is_not_gone_while_the_login_shell_is_still_read() -> io::Result<()> {
        for comes in [true, false] {
            let root = tempfile::tempdir()?;
            let h = window(root.path())?;
            let profile = h.state().store.profile_dir().to_owned();
            drop(h);
            let mut h = with(profile.clone(), &["codex", "claude"], None)?;
            let found = h.state().installed_agents.clone();
            claude(&mut h)?;
            type_text(&mut h, "for Claude");
            flush(&mut h);
            h.state().snapshot(&h.ctx).store(&profile)?;
            drop(h);
            let codex: Vec<_> = found.iter().filter(|a| a.id == "codex").cloned().collect();
            assert_eq!((codex.len(), found.len()), (1, 2));
            let reading = std::rc::Rc::new(Cell::new(true));
            let (still, some) = (reading.clone(), codex.clone());
            let mut h = opened_as(profile, move |_, app| {
                app.chat_text.reading = still.get();
                if still.get() {
                    (app.installed_agents, app.agents) = (some.clone(), some.clone());
                }
            })?;
            known(&mut h);
            flush(&mut h);
            h.run_steps(5);
            assert!(is_claude(current(&h)));
            assert!(h.query_by_label(AGENT_GONE).is_none());

            let now = if comes { found } else { codex };
            let ids: Vec<_> = now.iter().map(|agent| agent.id).collect();
            let app = h.state_mut();
            (app.installed_agents, app.agents) = (now.clone(), now);
            for tabs in app.benches.values_mut() {
                for chat in tabs.chat_drafts.values_mut() {
                    chat.providers = Some(crate::chat::available(&ids));
                }
            }
            reading.set(false);
            flush(&mut h);
            assert_eq!(is_claude(current(&h)), comes);
            assert_eq!(h.query_by_label(AGENT_GONE).is_none(), comes);
            assert_eq!(current(&h).permission.as_deref(), Some(MODE));
            assert_eq!(current(&h).composer(), "for Claude");
            // It is back if the next start finds the agent.
            assert!(stored(&h, "sonnet"));
        }
        Ok(())
    }

    #[test]
    fn a_model_that_the_agent_does_not_list_any_more_gives_way_to_the_default() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let profile = h.state().store.profile_dir().to_owned();
        let named = |models: &str| {
            let script = format!("for m in {models}; do echo $m; done");
            agent(&root.path().join("opencode"), &script)
        };
        let lists = named("local/one local/two")?;
        h.ctx
            .data_mut(|d| d.insert_temp(model_lists::stand_in(), lists));
        let cwd = path(&h);
        h.state_mut()
            .benches
            .insert(cwd.clone(), Tabs::new(vec![], 0));
        let chat = h.state_mut().open_chat_draft(cwd.clone());
        chat.providers = Some(vec![Provider::OpenCode]);
        chat.start_new(Provider::OpenCode);
        flush(&mut h);
        h.get_by_role_and_label(Role::ComboBox, "Chat model")
            .click();
        let until = std::time::Instant::now() + Duration::from_secs(90);
        while h.query_by_label("local/two").is_none() {
            assert!(std::time::Instant::now() < until);
            h.run_steps(1);
            thread::sleep(Duration::from_millis(20));
        }
        // The menu gets its place first.
        h.run_steps(3);
        h.get_by_label("local/two").click();
        h.run_steps(4);
        assert_eq!(current(&h).model.as_deref(), Some("local/two"));
        type_text(&mut h, "for the local model");
        flush(&mut h);
        h.state().snapshot(&h.ctx).store(&profile)?;
        drop(h);
        for (models, model) in [
            ("local/one local/two", Some("local/two")),
            ("local/one", None),
        ] {
            let lists = named(models)?;
            let installed = ruca_terminal::agents::installed_on(root.path().as_os_str());
            assert_eq!(installed.len(), 1);
            let mut h = opened_as(profile.clone(), move |ctx, app| {
                ctx.data_mut(|d| d.insert_temp(model_lists::stand_in(), lists.clone()));
                app.installed_agents = installed.clone();
                app.agents = installed.clone();
            })?;
            let source = model_lists::Source {
                provider: Provider::OpenCode,
                program: None,
                bound: None,
                effort_of: None,
            };
            let until = std::time::Instant::now() + Duration::from_secs(90);
            while !source.offer(&h.ctx).told {
                assert!(std::time::Instant::now() < until);
                h.run_steps(1);
                thread::sleep(Duration::from_millis(20));
            }
            flush(&mut h);
            let chat = current(&h);
            assert_eq!(chat.composer(), "for the local model");
            assert_eq!(chat.provider, Provider::OpenCode);
            assert_eq!(chat.model.as_deref(), model);
            assert!(chat.error.is_none());
            assert_eq!(h.query_by_label(MODEL_GONE).is_some(), model.is_none());
        }
        Ok(())
    }

    #[test]
    fn an_effort_that_the_model_has_no_more_does_not_block_sending() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let id = set_up(&mut h, Provider::Codex, "gpt-5.5", "low", |_, _| {})?;
        type_text(&mut h, "for Codex");
        flush(&mut h);
        let h = rewritten(h, id, |pieces| {
            for piece in pieces {
                piece.about = piece.about.replace(r#""low""#, r#""ludicrous""#);
            }
        })?;
        let chat = current(&h);
        assert_eq!(chat.composer(), "for Codex");
        assert!(chat.model.is_none() && chat.reasoning.effort.is_none());
        let pick = chat.reasoning.pick(&chat.model).unwrap();
        pick.validate(Provider::Codex)?;
        Ok(())
    }
}
