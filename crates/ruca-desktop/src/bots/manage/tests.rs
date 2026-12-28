//! Item management in the real window, on scratch profiles. No agent starts.
use super::*;
use crate::bots::{
    Visit,
    tests::{Window, needs_item, pressed, setup, wait},
};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::chat::{
    Chats,
    items::{Assignee, Item, LinkKind},
};
use std::io;

fn at(text: &str) -> Zoned {
    text.parse().unwrap()
}

#[test]
fn snooze_times_follow_the_local_calendar() {
    let names = |now: &str| {
        let now = at(now);
        presets(&now)
            .iter()
            .map(|(name, at)| format!("{name} {}", at.strftime("%Y-%m-%d %H:%M")))
            .collect::<Vec<_>>()
    };
    // The clocks go forward in New York on the night before this Sunday morning.
    assert_eq!(
        names("2026-03-07T10:20[America/New_York]"),
        [
            "Later today 2026-03-07 18:00",
            "Tomorrow 2026-03-08 09:00",
            "Monday 2026-03-09 09:00",
            "In a week 2026-03-14 09:00"
        ]
    );
    assert_eq!(
        names("2026-01-04T22:30[UTC]"),
        [
            "In 3 hours 2026-01-05 01:30",
            "Tomorrow 2026-01-05 09:00",
            "In a week 2026-01-11 09:00"
        ]
    );
    assert_eq!(names("2026-01-05T08:00[UTC]").len(), 3);

    let now = at("2026-01-05T08:00[Asia/Tokyo]");
    let soon = at("2026-01-05T08:01[Asia/Tokyo]").timestamp();
    let soon = soon.as_millisecond() as u64;
    assert_eq!(picked_time(" 2026-01-05 08:01 ", &now), Ok(soon));
    for refused in ["2026-01-05 08:00", "2027-02-01 09:00", "tomorrow", ""] {
        assert!(picked_time(refused, &now).is_err(), "{refused}");
    }
    assert_eq!(wake_time(soon, &now), "08:01");
    assert_eq!(wake_time(soon + 25 * 3_600_000, &now), "Tue 09:01");
}

pub(super) fn visit(h: &mut Window, bot: Uuid, folder: &std::path::Path) -> io::Result<()> {
    h.state_mut().right_sidebar_open = true;
    h.state_mut()
        .request_bot(Visit::home(bot, folder.canonicalize()?));
    Ok(())
}

fn shown(h: &mut Window, label: &str) {
    wait(h, |h| h.query_by_label(label).is_some());
}

fn click(h: &mut Window, label: &str) {
    wait(h, |h| {
        h.query_by_role_and_label(Role::Button, label).is_some()
    });
    h.get_by_role_and_label(Role::Button, label)
        .click_accesskit();
    h.run_steps(3);
}

/// Puts `text` in place of what the field holds.
fn retype(h: &mut Window, role: Role, label: &str, text: &str) {
    wait(h, |h| h.query_by_role_and_label(role, label).is_some());
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
}

fn add(chats: &Chats, bot: Uuid, title: &str) -> io::Result<u64> {
    let add = Change::Add {
        chat: None,
        title: title.into(),
        description: String::new(),
        done_means: String::new(),
        status: Status::Working,
    };
    Ok(chats.change_item(bot, Uuid::new_v4(), None, add)?.number)
}

fn item(chats: &Chats, bot: Uuid, number: u64) -> Item {
    chats.item_detail(bot, number, 0, 20).unwrap().item
}

#[test]
fn an_item_is_snoozed_woken_moved_and_edited_without_losing_the_reply() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let number = needs_item(&chats, one)?.number;
    visit(&mut h, one, &a)?;
    click(&mut h, "#1 · Confirm platform");
    retype(&mut h, Role::MultilineTextInput, "Your reply", "The vendor");

    click(&mut h, "Snooze");
    click(&mut h, "Pick a time…");
    retype(&mut h, Role::TextInput, "Snooze until", "soon");
    let set = h.get_by_label("Set snooze");
    assert!(set.accesskit_node().is_disabled());
    let time = Zoned::now().saturating_add(2.days());
    let time = time.strftime("%Y-%m-%d 09:30").to_string();
    retype(&mut h, Role::TextInput, "Snooze until", &time);
    click(&mut h, "Set snooze");
    wait(&mut h, |h| {
        h.query_by_label_contains("Needs you · Zebra · Snoozed until")
            .is_some()
    });
    let until = item(&chats, one, number).snoozed_until_ms;
    assert_eq!(until, picked_time(&time, &Zoned::now()).ok());
    click(&mut h, "Snooze");
    click(&mut h, "Unsnooze");
    wait(&mut h, |h| {
        h.query_by_label_contains("Snoozed until").is_none()
            && h.query_by_label("Your reply").is_some()
    });
    assert_eq!(item(&chats, one, number).snoozed_until_ms, None);

    // The reply was kept, and says what the item waits on.
    click(&mut h, "Move to");
    click(&mut h, "Waiting");
    wait(&mut h, |_| item(&chats, one, number).status == "waiting");
    shown(&mut h, "The vendor");

    click(&mut h, "Edit");
    retype(&mut h, Role::TextInput, "Title", "Pick platform");
    // Someone else changes another field meanwhile.
    let other = Change::Set {
        number,
        title: None,
        description: Some("Theirs".into()),
        done_means: None,
        status: None,
        note: None,
        reason: None,
    };
    chats.change_item(one, Uuid::new_v4(), None, other)?;
    click(&mut h, "Save changes");
    shown(&mut h, "Item revision changed");
    assert_eq!(item(&chats, one, number).title, "Confirm platform");
    click(&mut h, "Reload item");
    shown(&mut h, "Theirs");
    click(&mut h, "Save changes");
    shown(&mut h, "#1 · Pick platform");
    let saved = item(&chats, one, number);
    assert_eq!(
        (saved.title.as_str(), saved.description.as_str()),
        ("Pick platform", "Theirs")
    );
    assert_eq!(saved.done_means, "Choose a platform.");
    // Two to make it, then snooze, wake, wait, their edit and ours: each was written once.
    assert_eq!(saved.revision, 7);
    Ok(())
}

#[test]
fn a_change_to_several_items_names_the_ones_that_failed_and_keeps_them_checked() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    for title in ["First", "Second", "Third"] {
        add(&chats, one, title)?;
    }
    visit(&mut h, one, &a)?;
    shown(&mut h, "Select #1");
    for label in ["Select #1", "Select #2"] {
        pressed(&mut h, label);
    }
    shown(&mut h, "2 selected");
    let asked = crate::unsent::tests::asked;
    assert!(asked(&h).is_empty());
    let homes = &mut h.state_mut().bot_list.panel.homes;
    homes
        .values_mut()
        .for_each(|home| home.bulk.note = "Later".into());
    assert_eq!(asked(&h), ["Note on a bot’s items"]);
    let homes = &mut h.state_mut().bot_list.panel.homes;
    homes.values_mut().for_each(|home| home.bulk.note.clear());
    click(&mut h, "Move to");
    let waiting = h.get_by_role_and_label(Role::Button, "Waiting");
    assert!(waiting.accesskit_node().is_disabled());
    // The second item closes elsewhere before the list is read again.
    chats.change_item(one, Uuid::new_v4(), None, set_status(2, Status::Done, ""))?;
    click(&mut h, "Needs you");
    shown(&mut h, "Changed 1 of 2 items.");
    assert!(h.query_by_label_contains("#2: ").is_some());
    shown(&mut h, "1 selected");
    assert_eq!(item(&chats, one, 1).status, "needs_you");
    assert_eq!(item(&chats, one, 2).status, "done");
    let third = item(&chats, one, 3);
    assert_eq!((third.status.as_str(), third.revision), ("working", 1));
    Ok(())
}

#[test]
fn an_item_goes_to_the_owner_and_to_another_bot_with_the_typed_note() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, two) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let number = needs_item(&chats, one)?.number;
    visit(&mut h, one, &a)?;
    click(&mut h, "#1 · Confirm platform");
    click(&mut h, "Assign");
    click(&mut h, "You");
    shown(&mut h, "Needs you · You");
    assert_eq!(item(&chats, one, number).assignee, Assignee::Owner {});
    retype(
        &mut h,
        Role::MultilineTextInput,
        "Your reply",
        "Over to you",
    );
    click(&mut h, "Assign");
    let alpine = h
        .get_all_by_role_and_label(Role::Button, "Alpine")
        .max_by_key(|node| node.rect().left() as i32)
        .unwrap();
    alpine.click_accesskit();
    wait(&mut h, |h| {
        h.query_by_label_contains("No items yet. When Zebra")
            .is_some()
    });
    let detail = chats.item_detail(two, number, 0, 20)?;
    assert_eq!(detail.item.assignee, Assignee::Bot { bot_id: two });
    let last = &detail.events.last().unwrap().operation["change"];
    assert_eq!(last["note"], "Over to you");
    Ok(())
}

#[test]
fn an_item_with_an_active_wait_says_why_it_stays_open_and_keeps_the_note() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let number = add(&chats, one, "Watch the build")?;
    chats.save_prompt(one, "Nightly check", "Check the build")?;
    let schedule = chats.schedule(one, "Nightly check", 7 * 86_400, false, true)?;
    let link = Change::Link {
        number,
        kind: LinkKind::Schedule,
        reference: schedule.to_string(),
    };
    chats.change_item(one, Uuid::new_v4(), None, link)?;
    visit(&mut h, one, &a)?;
    click(&mut h, "#1 · Watch the build");
    retype(&mut h, Role::MultilineTextInput, "Your reply", "Shipped");
    click(&mut h, "Mark done");
    wait(&mut h, |h| {
        h.query_by_label_contains("Active wait: Nightly check")
            .is_some()
    });
    assert_eq!(item(&chats, one, number).status, "working");
    chats.set_schedule_enabled(schedule, false)?;
    click(&mut h, "Mark done");
    shown(&mut h, "Reopen");
    shown(&mut h, "Shipped");
    Ok(())
}
