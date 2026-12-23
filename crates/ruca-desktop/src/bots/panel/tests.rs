//! The bot panel in the real window, on scratch profiles. No agent starts.
use super::*;
use crate::{
    bots::{
        HOME, Visit,
        tests::{Window, needs_item, pressed, setup, wait},
    },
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
    let edge = h.ctx.screen_rect();
    let narrow = egui::containers::panel::PanelState {
        rect: edge.with_min_x(edge.right() - 220.),
    };
    h.ctx
        .data_mut(|d| d.insert_persisted(egui::Id::new("right-sidebar"), narrow));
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
