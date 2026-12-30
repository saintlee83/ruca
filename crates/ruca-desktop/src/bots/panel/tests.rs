//! The bot panel in the real window, on scratch profiles. No agent starts.
use super::*;
use crate::unsent::tests::asked;
use crate::{
    bots::{
        HOME, Visit,
        tests::{Window, needs_item, pressed, pressed_at_once, question, setup, wait},
    },
    shortcuts::Command,
    tabs::Tab,
};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::chat::{
    Provider,
    items::{Change, Status},
};

fn visit(h: &mut Window, bot: Uuid, folder: &std::path::Path) -> io::Result<()> {
    h.state_mut().right_sidebar_open = true;
    h.state_mut()
        .request_bot(Visit::home(bot, folder.canonicalize()?));
    wait(h, |h| h.state().bot_list.panel.bot == Some(bot));
    Ok(())
}

fn button(h: &mut Window, label: &str) {
    wait(h, |h| {
        h.query_by_role_and_label(Role::Button, label).is_some()
    });
    h.get_by_role_and_label(Role::Button, label)
        .click_accesskit();
    h.run_steps(3);
}

fn write(h: &mut Window, text: &str) {
    wait(h, |h| h.query_by_label("Your reply").is_some());
    reply(h).focus();
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
}

fn reply(h: &Window) -> egui_kittest::Node<'_> {
    h.get_by_role_and_label(Role::MultilineTextInput, "Your reply")
}

#[test]
fn a_bot_chat_brings_its_tabs_and_other_tabs_bring_back_the_panel_before() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let plain = h
        .state()
        .sessions
        .chats()?
        .create(&a.canonicalize()?, Provider::Codex)?;
    h.state_mut().activity = Activity::Ports;
    visit(&mut h, one, &a)?;
    assert!(h.state().activity == Activity::BotHome);
    pressed(&mut h, "Chats");
    assert!(h.state().activity == Activity::BotChats);
    assert!(h.state().workspace_activity() == Activity::Ports);

    let front = |h: &mut Window, tab: Tab| {
        h.state_mut().benches.get_mut(&a).unwrap().reveal(tab);
        h.run_steps(3);
    };
    front(&mut h, Tab::Conversation(plain, "Plain".into()));
    wait(&mut h, |h| h.state().bot_list.panel.bot.is_none());
    assert!(h.state().activity == Activity::Ports);
    assert!(h.query_by_label("Chats").is_none());

    visit(&mut h, one, &a)?;
    assert!(h.state().activity == Activity::BotChats);
    // A workspace panel picked beside the bot is the user's choice for the other tabs too,
    // also when the bot's own tab was looked at once more.
    for again in [false, true] {
        pressed(&mut h, "Explorer");
        if again {
            pressed(&mut h, "Chats");
        }
        front(&mut h, Tab::Conversation(plain, "Plain".into()));
        wait(&mut h, |h| h.state().bot_list.panel.bot.is_none());
        assert!(h.state().activity == Activity::Explorer);
        h.state_mut().activity = Activity::Ports;
        visit(&mut h, one, &a)?;
    }
    Ok(())
}

#[test]
fn a_failed_reply_stays_with_its_item_and_bot_and_is_saved_once_reloaded() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, b, one, two) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let ask = needs_item(&chats, one)?;
    let number = ask.number;
    visit(&mut h, one, &a)?;
    button(&mut h, "#1 · Confirm platform");
    write(&mut h, "Ship macOS");
    assert_eq!(asked(&h), ["Bot’s item #1"]);
    let other = chats.change_item(
        one,
        Uuid::new_v4(),
        Some(ask.revision),
        Change::Comment {
            number,
            text: "Windows is ready.".into(),
        },
    )?;
    button(&mut h, "Save reply");
    wait(&mut h, |h| {
        h.query_by_label("Item revision changed").is_some()
    });
    assert_eq!(
        chats.item_detail(one, number, 0, 20)?.item.revision,
        other.revision
    );

    visit(&mut h, two, &b)?;
    wait(&mut h, |h| {
        h.query_by_label_contains("No items yet. When Alpine")
            .is_some()
    });
    assert!(h.query_by_label("Your reply").is_none());
    visit(&mut h, one, &a)?;
    button(&mut h, "Back");
    button(&mut h, "#1 · Confirm platform · Draft");
    // The command does what the button does, and has nothing to do in the list.
    let ctx = h.ctx.clone();
    assert!(h.state().acts(Command::BotItemBack));
    h.state_mut().run_command(&ctx, Command::BotItemBack);
    h.run_steps(3);
    assert!(!h.state().acts(Command::BotItemBack));
    button(&mut h, "#1 · Confirm platform · Draft");
    h.get_by_label("Item revision changed");
    button(&mut h, "Reload item");
    wait(&mut h, |h| h.query_by_label("Your reply").is_some());
    assert_eq!(reply(&h).value().as_deref(), Some("Ship macOS"));
    button(&mut h, "Save reply");
    wait(&mut h, |h| {
        h.query_by_label("Your reply").is_some() && reply(h).value().unwrap_or_default().is_empty()
    });
    let detail = chats.item_detail(one, number, 0, 20)?;
    assert_eq!(detail.item.revision, other.revision + 1);
    assert!(asked(&h).is_empty(), "it is saved");
    let last = &detail.events.last().unwrap().operation["change"];
    assert_eq!(last["text"], "Ship macOS");
    Ok(())
}

#[test]
fn an_item_closes_with_its_note_and_reopens() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let number = needs_item(&chats, one)?.number;
    let status = || -> io::Result<_> { Ok(chats.item_detail(one, number, 0, 20)?.item.status) };
    visit(&mut h, one, &a)?;
    button(&mut h, "#1 · Confirm platform");
    // Without a reason the store refuses to cancel, so the button waits for one.
    wait(&mut h, |h| h.query_by_label("Cancel item").is_some());
    assert!(h.get_by_label("Cancel item").accesskit_node().is_disabled());
    write(&mut h, "Not needed");
    button(&mut h, "Cancel item");
    wait(&mut h, |h| h.query_by_label("Reopen").is_some());
    assert_eq!(status()?, "canceled");
    h.get_by_label("Not needed");
    button(&mut h, "Reopen");
    wait(&mut h, |h| h.query_by_label("Mark done").is_some());
    assert_eq!(status()?, "planned");
    write(&mut h, "Shipped");
    button(&mut h, "Mark done");
    wait(&mut h, |h| h.query_by_label("Reopen").is_some());
    assert_eq!(status()?, "done");
    h.get_by_label("Shipped");
    button(&mut h, "Back");
    wait(&mut h, |h| h.query_by_label("Closed · 1").is_some());
    assert!(h.query_by_label("Needs you · 1").is_none());
    Ok(())
}

#[test]
fn items_are_grouped_and_snoozed_ones_leave_needs_you() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(root.path())?;
    let chats = store.chats()?;
    let bot = chats.register_bot(
        root.path(),
        Provider::Codex,
        ruca_sessions::chat::bots::Role {
            name: "Zebra".into(),
            purpose: "Review".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let ask = needs_item(&chats, bot)?;
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(ask.revision),
        Change::Snooze {
            number: ask.number,
            until: Some(crate::sidebar::now_ms() + 3_600_000),
        },
    )?;
    for title in ["Plan", "Work"] {
        let status = if title == "Plan" {
            Status::Planned
        } else {
            Status::Working
        };
        chats.change_item(
            bot,
            Uuid::new_v4(),
            None,
            Change::Add {
                chat: None,
                title: title.into(),
                description: String::new(),
                done_means: String::new(),
                status,
            },
        )?;
    }
    let groups: Vec<_> = read(&store, bot, [1, 1])?
        .items
        .iter()
        .map(|item| (item.number, item.group))
        .collect();
    assert_eq!(groups, [(3, "In progress"), (2, "Planned"), (1, "Snoozed")]);
    Ok(())
}

#[test]
fn the_narrowest_panel_searches_chats_and_opens_an_automation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    h.state_mut().saved.right_sidebar_width = Some(220.);
    let chats = h.state().sessions.chats()?;
    let number = needs_item(&chats, one)?.number;
    let plan = chats.open_bot_thread(one, "Branch plan")?;
    chats.open_bot_thread(one, "Release notes")?;
    chats.save_prompt(one, "Nightly check", "Check the build")?;
    let schedule = chats.schedule(one, "Nightly check", 7 * 86_400, false, true)?;
    let inside = |h: &Window, labels: &[&str]| {
        let edge = h.ctx.screen_rect().right();
        for label in labels {
            let rect = h.get_by_role_and_label(Role::Button, label).rect();
            assert!(
                rect.left() >= edge - 221. && rect.right() <= edge,
                "{label} at {rect:?}"
            );
        }
    };
    visit(&mut h, one, &a)?;
    button(&mut h, &format!("#{number} · Confirm platform"));
    wait(&mut h, |h| h.query_by_label("Mark done").is_some());
    inside(
        &h,
        &[
            "Save reply",
            "Reload item",
            "Mark done",
            "Cancel item",
            "Move to",
            "Snooze",
            "Edit",
            "Assign",
        ],
    );
    button(&mut h, "Back");

    pressed(&mut h, "Chats");
    let listed = |h: &Window, title: &str| {
        let left = h.ctx.screen_rect().right() - 221.;
        h.query_all_by_label(title).any(|n| n.rect().left() >= left)
    };
    wait(&mut h, |h| listed(h, "Chat · Release notes"));
    inside(&h, &["Search", "Clear", "Previous", "Next"]);
    let field = h
        .get_all_by_role(Role::TextInput)
        .max_by_key(|n| n.rect().left() as i32)
        .unwrap();
    field.focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("branch".into()));
    h.run_steps(2);
    button(&mut h, "Search");
    wait(&mut h, |h| {
        listed(h, "Chat · Branch plan") && !listed(h, "Chat · Release notes")
    });
    let row = h
        .get_all_by_label("Chat · Branch plan")
        .max_by_key(|n| n.rect().left() as i32)
        .unwrap();
    row.click();
    h.run_steps(4);
    assert!(matches!(h.state().front_tab(), Some(Tab::Conversation(id, _)) if *id == plan));
    assert!(h.state().activity == Activity::BotChats);

    pressed(&mut h, "Home · Needs you · 1");
    wait(&mut h, |h| h.query_by_label("Nightly check").is_some());
    h.get_by_label("Next run: in 6d");
    button(&mut h, "Nightly check");
    assert_eq!(h.state().page, crate::Page::Automations);
    wait(&mut h, |h| {
        h.query_by_label("Close automation details").is_some()
    });
    assert_eq!(chats.schedules(Some(one))?[0].id, schedule);
    assert!(
        chats
            .history(chats.open_bot_thread(one, HOME)?, None, 1)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn a_bot_chat_opens_the_sidebar_and_leaving_puts_back_the_workspace_s_own() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, b, one, two) = setup(root.path())?;
    let open = |h: &Window| h.state().right_sidebar_open;
    let own = |h: &mut Window, open: bool| {
        h.state_mut().right_sidebar_open = open;
        h.run_steps(2);
    };
    let bot = |h: &mut Window, bot, folder: &std::path::Path| -> io::Result<()> {
        h.state_mut()
            .request_bot(Visit::home(bot, folder.canonicalize()?));
        wait(h, |h| h.state().bot_list.panel.bot == Some(bot));
        Ok(())
    };
    let leave = |h: &mut Window| {
        let app = h.state_mut();
        let workspace = app.workspace.clone().unwrap();
        app.benches
            .get_mut(&workspace)
            .unwrap()
            .reveal(Tab::NewSession);
        wait(h, |h| h.state().bot_list.panel.bot.is_none());
    };
    own(&mut h, false);
    bot(&mut h, one, &a)?;
    assert!(open(&h) && h.state().activity == Activity::BotHome);
    leave(&mut h);
    assert!(!open(&h));

    // Closed beside one bot: closed there from now on, and nowhere else.
    own(&mut h, true);
    bot(&mut h, one, &a)?;
    pressed(&mut h, "Toggle right sidebar");
    assert!(!open(&h));
    bot(&mut h, two, &b)?;
    assert!(open(&h));
    bot(&mut h, one, &a)?;
    assert!(!open(&h));
    // A row in the chat that shows the panel is no choice for the next visit.
    h.state_mut().right_sidebar_open = true;
    h.run_steps(2);
    leave(&mut h);
    assert!(open(&h));
    bot(&mut h, one, &a)?;
    assert!(!open(&h));

    // Quitting here keeps the workspace's own state and the bot's apart.
    let ctx = h.ctx.clone();
    let saved = h.state().snapshot(&ctx);
    assert!(!saved.right_sidebar_hidden);
    let text = serde_json::to_value(&saved)?;
    let mut again: crate::state::Saved = serde_json::from_value(text.clone())?;
    assert_eq!(again.bot_panels_closed, [one].into());
    let mut old = text;
    old.as_object_mut().unwrap().remove("bot_panels_closed");
    again = serde_json::from_value(old)?;
    assert!(again.bot_panels_closed.is_empty());

    // Opened again by hand, it opens at the next visit too.
    pressed(&mut h, "Toggle right sidebar");
    leave(&mut h);
    own(&mut h, false);
    bot(&mut h, one, &a)?;
    assert!(open(&h));
    Ok(())
}

#[test]
fn a_restart_beside_a_bot_keeps_the_workspace_s_sidebar_and_the_bot_s_choice() -> io::Result<()> {
    for closed in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut h, a, _, one, _) = setup(root.path())?;
        // The workspace's own state is the opposite of the bot's.
        h.state_mut().right_sidebar_open = closed;
        h.run_steps(2);
        h.state_mut()
            .request_bot(Visit::home(one, a.canonicalize()?));
        wait(&mut h, |h| h.state().bot_list.panel.bot == Some(one));
        if closed {
            pressed(&mut h, "Toggle right sidebar");
        }
        let ctx = h.ctx.clone();
        h.state_mut().save_state(&ctx);
        drop(h);
        let mut h = crate::bots::tests::paint(Desktop::new(ruca_workspace::Store::new(
            root.path().join("profile"),
        ))?);
        wait(&mut h, |h| h.state().bot_list.panel.bot == Some(one));
        assert_eq!(h.state().right_sidebar_open, !closed);
        h.state_mut()
            .benches
            .get_mut(&a)
            .unwrap()
            .reveal(Tab::NewSession);
        wait(&mut h, |h| h.state().bot_list.panel.bot.is_none());
        assert_eq!(h.state().right_sidebar_open, closed);
    }
    Ok(())
}

#[test]
fn a_narrow_window_keeps_its_room_for_the_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    h.set_size(egui::vec2(760., 480.));
    h.state_mut().right_sidebar_open = false;
    h.run_steps(2);
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    wait(&mut h, |h| h.state().bot_list.panel.bot == Some(one));
    assert!(!h.state().right_sidebar_open);
    // Not opening it there is no choice of the user's: it is there once there is room, and the
    // workspace keeps its own.
    assert!(h.state().bot_list.panel.closed.is_empty());
    assert!(h.state().snapshot(&h.ctx).right_sidebar_hidden);
    h.set_size(egui::vec2(1280., 800.));
    h.run_steps(3);
    assert!(h.state().right_sidebar_open);
    assert!(h.state().snapshot(&h.ctx).right_sidebar_hidden);
    Ok(())
}

#[test]
fn closing_the_sidebar_while_the_bot_is_looked_up_is_remembered() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    wait(&mut h, |h| h.state().bot_list.panel.bot == Some(one));
    let ctx = h.ctx.clone();
    // Another chat of the same bot, or the first one, while the answer takes its time.
    let (answer, answered) = std::sync::mpsc::channel::<()>();
    h.state_mut().bot_list.panel.looking = Some(Job::start(&ctx, move || {
        let _ = answered.recv();
        Ok(Some(one))
    }));
    h.state_mut().right_sidebar_open = true;
    h.run_steps(2);
    pressed_at_once(&mut h, "Toggle right sidebar");
    assert!(h.state().bot_list.panel.closed.is_empty());
    drop(answer);
    wait(&mut h, |h| h.state().bot_list.panel.looking.is_none());
    assert!(h.state().bot_list.panel.closed.contains(&one));
    assert!(!h.state().right_sidebar_open);
    Ok(())
}

#[test]
fn a_paused_bot_s_chat_says_so_and_resumes_it() -> io::Result<()> {
    const BANNER: &str = "Paused. Nothing runs for you until you turn it back on.";
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let plain = chats.create(&a.canonicalize()?, Provider::Codex)?;
    chats.save_prompt(one, "Nightly check", "Check it")?;
    chats.schedule(one, "Nightly check", 3600, true, true)?;
    visit(&mut h, one, &a)?;
    wait(&mut h, |h| h.query_by_label("Nightly check").is_some());
    assert!(h.query_by_label(BANNER).is_none() && h.query_by_label("Bot paused").is_none());

    chats.pause_bot(one, true)?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| {
        h.query_by_label(BANNER).is_some() && h.query_by_label("Bot paused").is_some()
    });
    let show = |h: &mut Window, tab| h.state_mut().benches.get_mut(&a).unwrap().reveal(tab);
    show(&mut h, Tab::Conversation(plain, "Plain".into()));
    wait(&mut h, |h| h.query_by_label(BANNER).is_none());
    let home = chats.open_bot_thread(one, HOME)?;
    show(&mut h, Tab::Conversation(home, "Home".into()));
    wait(&mut h, |h| h.query_by_label(BANNER).is_some());
    pressed(&mut h, "Resume");
    wait(&mut h, |h| {
        h.query_by_label(BANNER).is_none() && h.query_by_label("Bot paused").is_none()
    });
    assert!(!chats.bot(one)?.paused);
    Ok(())
}

#[test]
fn only_a_bot_s_empty_chat_greets_as_the_bot() -> io::Result<()> {
    const PLAIN: &str = "Send a message to start a conversation in this workspace.";
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let plain = chats.create(&a.canonicalize()?, Provider::Codex)?;
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    wait(&mut h, |h| {
        h.query_by_label("Start a chat with Zebra").is_some()
    });
    h.get_by_label("Maintain Zebra");
    assert!(h.query_by_label(PLAIN).is_none());
    // A first message ends the greeting. Nothing runs it here.
    let home = chats.open_bot_thread(one, HOME)?;
    rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .and_then(|db| {
            db.execute(
                "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'Hello','Hi','completed',1)",
                [home.to_string(), Uuid::new_v4().to_string()],
            )
        })
        .map_err(io::Error::other)?;
    wait(&mut h, |h| {
        h.query_by_label("Start a chat with Zebra").is_none()
    });
    h.state_mut()
        .benches
        .get_mut(&a)
        .unwrap()
        .reveal(Tab::Conversation(plain, "Plain".into()));
    wait(&mut h, |h| h.query_by_label(PLAIN).is_some());
    assert!(h.query_by_label("Start a chat with Zebra").is_none());
    Ok(())
}

#[test]
fn needs_you_only_leaves_what_waits_for_the_owner_and_drops_hidden_picks() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let add = |title: &str| {
        let add = Change::Add {
            chat: None,
            title: title.into(),
            description: String::new(),
            done_means: String::new(),
            status: Status::Working,
        };
        chats.change_item(one, Uuid::new_v4(), None, add)
    };
    add("Build it")?;
    visit(&mut h, one, &a)?;
    wait(&mut h, |h| h.query_by_label("#1 · Build it").is_some());
    pressed(&mut h, "Select #1");
    h.get_by_label("1 selected");
    pressed(&mut h, "Needs you only · 0");
    h.get_by_label("No items match.");
    // What is out of the list is not changed with it.
    assert!(h.query_by_label("1 selected").is_none());
    assert!(h.query_by_label("#1 · Build it").is_none());
    // A question of a chat is no item, and still waits for the owner.
    question(root.path(), chats.open_bot_thread(one, "Ship it")?)?;
    h.state_mut().bot_list.invalidate();
    let label = "Ship it waits for you · Which ⟨U+202E⟩platform?";
    wait(&mut h, |h| h.query_by_label(label).is_some());
    assert!(h.query_by_label("No items match.").is_none());
    needs_item(&chats, one)?;
    h.state_mut()
        .bot_list
        .panel
        .homes
        .get_mut(&one)
        .unwrap()
        .read = None;
    wait(&mut h, |h| {
        h.query_by_label("#2 · Confirm platform").is_some()
    });
    assert!(h.query_by_label("#1 · Build it").is_none());
    pressed(&mut h, "Needs you only · 1");
    h.get_by_label("#1 · Build it");
    assert!(h.query_by_label("1 selected").is_none());
    Ok(())
}

#[test]
fn needs_you_only_says_that_more_items_can_be_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    needs_item(&chats, one)?;
    for n in 0..PAGE {
        let add = Change::Add {
            chat: None,
            title: format!("Later {n}"),
            description: String::new(),
            done_means: String::new(),
            status: Status::Working,
        };
        chats.change_item(one, Uuid::new_v4(), None, add)?;
    }
    visit(&mut h, one, &a)?;
    wait(&mut h, |h| {
        h.query_by_label("Needs you only · 0+").is_some()
    });
    pressed(&mut h, "Needs you only · 0+");
    h.get_by_label("No items match among those read so far.");
    pressed(&mut h, "Show more items");
    wait(&mut h, |h| h.query_by_label("Needs you only · 1").is_some());
    h.get_by_label("#1 · Confirm platform");
    Ok(())
}

#[test]
fn an_item_reply_can_save_a_file_without_starting_the_bot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let item = needs_item(&chats, one)?;
    let path = root.path().join("draft.txt");
    std::fs::write(&path, "old")?;
    visit(&mut h, one, &a)?;
    button(&mut h, "#1 · Confirm platform");
    button(&mut h, "Attach files to this reply");
    let ctx = h.ctx.clone();
    h.state_mut().mock_selected_files(&ctx, vec![path.clone()]);
    wait(&mut h, |h| h.query_by_label("draft.txt · 3 B").is_some());
    assert_eq!(asked(&h), ["Bot’s item #1"]);
    button(&mut h, "Save reply");
    wait(&mut h, |h| h.query_by_label("Attached files").is_some());
    std::fs::write(&path, "different")?;
    let detail = chats.item_detail(one, item.number, 0, 5)?;
    let file = &detail.events.last().unwrap().files[0];
    assert_eq!(chats.read_copy(file)?, b"old");
    assert!(asked(&h).is_empty());
    assert_eq!(detail.item.status, "needs_you");
    Ok(())
}
