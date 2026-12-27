use super::*;
use crate::bots::tests::{Window, pressed, setup, wait};
use egui_kittest::kittest::Queryable;

pub(in crate::bots) fn secondary(h: &mut Window, label: &str) {
    h.run_steps(2);
    let pos = h.get_all_by_label(label).next().unwrap().rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(3);
}

fn write(h: &mut Window, text: &str) {
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
}

fn front(h: &Window) -> (Uuid, Uuid, String) {
    match h.state().front_tab() {
        Some(Tab::Room(group, room, title)) => (*group, *room, title.clone()),
        _ => panic!("no room in front, error {:?}", h.state().error),
    }
}

fn settled(h: &Window) -> bool {
    h.state().bot_list.groups.change.is_none()
}

#[test]
fn a_group_is_made_renamed_and_given_other_members_from_the_sidebar() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    pressed(&mut h, "New bot or group");
    pressed(&mut h, "New group");
    h.get_by_label("Pick 2 or more bots");
    let boxes = egui::accesskit::Role::CheckBox;
    assert!(
        h.query_by_role_and_label(boxes, crate::bots::AUTOMATIONS)
            .is_none()
    );
    for bot in ["Zebra", "Alpine"] {
        let at = h.get_by_role_and_label(boxes, bot).rect().center();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerMoved(at));
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
    }
    pressed(&mut h, "Use “Zebra & Alpine”");
    pressed(&mut h, "Create");
    wait(&mut h, |h| {
        matches!(h.state().front_tab(), Some(Tab::Room(..)))
    });
    let (group, room, title) = front(&h);
    assert_eq!((group, title.as_str()), (room, "Zebra & Alpine"));
    // Its first pick answers, as in Orca.
    assert_eq!(
        h.state().settings.bots.group_replies[&group],
        Replies::Bot(zebra)
    );
    let chats = h.state().sessions.chats()?;
    assert_eq!(chats.group(group)?.members.len(), 2);
    assert!(chats.group_history(group, None, None, 1)?.is_empty());

    wait(&mut h, |h| h.state().bot_list.groups.rows.len() == 1);
    let ctx = h.ctx.clone();
    let revision = chats.group(group)?.revision;
    let target = Target {
        group,
        room,
        revision,
    };
    h.state_mut().bot_list.groups.renaming = Some((target, "Night".into()));
    h.run_steps(3);
    write(&mut h, " shift");
    crate::tests::end_syllable(&mut h);
    assert!(h.state().bot_list.groups.renaming.is_some());
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    wait(&mut h, |h| settled(h) && front(h).2 == "Night shift한");
    assert!(h.state().bot_list.groups.renaming.is_none());
    assert_eq!(chats.group(group)?.name, "Night shift한");

    wait(&mut h, |h| {
        h.state()
            .bot_list
            .groups
            .row(group)
            .is_some_and(|row| row.group.name == "Night shift한")
    });
    h.state_mut().group_action(&ctx, Ask::Members(group));
    h.run_steps(3);
    let editor = h.state_mut().bot_list.groups.editor.as_mut().unwrap();
    editor.members.retain(|id| *id == alpine);
    // Someone else changes the group first: nothing is written over it.
    let now = chats.group(group)?;
    chats.update_group(group, now.revision, Some("Theirs"), &[])?;
    pressed(&mut h, "Save");
    wait(&mut h, settled);
    h.get_by_label("The group changed. Close this and try again.");
    assert_eq!(chats.group(group)?.members.len(), 2);
    pressed(&mut h, "Cancel");
    wait(&mut h, |h| {
        h.state()
            .bot_list
            .groups
            .row(group)
            .is_some_and(|row| row.group.name == "Theirs")
    });
    h.state_mut().group_action(&ctx, Ask::Members(group));
    h.run_steps(3);
    let editor = h.state_mut().bot_list.groups.editor.as_mut().unwrap();
    editor.members.retain(|id| *id == alpine);
    pressed(&mut h, "Save");
    wait(&mut h, |h| {
        settled(h) && h.state().bot_list.groups.editor.is_none()
    });
    assert_eq!(chats.group(group)?.members, [alpine.to_string()]);
    assert_eq!(h.state().workspace.as_ref(), Some(&a));
    assert!(chats.list()?.is_empty());
    Ok(())
}

#[test]
fn a_click_elsewhere_saves_a_groups_name_and_escape_gives_it_up() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let crew = id(&chats.create_group("Crew", &[zebra, alpine])?.id)?;
    let spare = id(&chats.create_group("Spare", &[zebra])?.id)?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.rows.len() == 2);
    let type_name = |h: &mut Window, name: &str| {
        let revision = chats.group(crew).unwrap().revision;
        let target = Target {
            group: crew,
            room: crew,
            revision,
        };
        h.state_mut().bot_list.groups.renaming = Some((target, name.into()));
        h.run_steps(3);
        assert!(h.query_by_label("Group name").is_some());
    };
    type_name(&mut h, "Night shift");
    pressed(&mut h, "Spare");
    // The click does what it is for all the same.
    wait(&mut h, |h| {
        settled(h) && matches!(h.state().front_tab(), Some(Tab::Room(..)))
    });
    assert_eq!(front(&h).0, spare);
    assert_eq!(chats.group(crew)?.name, "Night shift");
    let revision = chats.group(crew)?.revision;
    wait(&mut h, |h| h.query_by_label("Night shift").is_some());

    type_name(&mut h, "Not this");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    // Nothing to save.
    type_name(&mut h, "Night shift");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    wait(&mut h, settled);
    assert!(h.state().bot_list.groups.renaming.is_none());
    assert_eq!(chats.group(crew)?.name, "Night shift");
    assert_eq!(chats.group(crew)?.revision, revision);
    Ok(())
}

#[test]
fn threads_open_in_their_own_tabs_keep_their_drafts_and_an_empty_group_is_deleted() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let used = id(&chats.create_group("Crew", &[zebra, alpine])?.id)?;
    let empty = id(&chats.create_group("Spare", &[zebra])?.id)?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.rows.len() == 2);
    pressed(&mut h, "Crew");
    wait(&mut h, |h| h.query_by_label_contains("Replies: ").is_some());
    write(&mut h, "for the main room");
    secondary(&mut h, "Spare");
    pressed(&mut h, "Open group");
    wait(&mut h, |h| front(h).0 == empty);

    let ctx = h.ctx.clone();
    h.state_mut().group_action(&ctx, Ask::NewThread(used));
    wait(&mut h, |h| settled(h) && front(h).2 == NEW_THREAD);
    let (_, thread, _) = front(&h);
    wait(&mut h, |h| h.query_by_label_contains("Replies: ").is_some());
    write(&mut h, "for the thread");
    let draft = |h: &Window, room| h.state().bot_list.rooms[&room].draft().to_owned();
    assert_eq!(draft(&h, used), "for the main room");
    assert_eq!(draft(&h, thread), "for the thread");
    let tabs = h.state_mut().benches.get_mut(&a).unwrap();
    let main = tabs.index_of(&format!("room:{used}")).unwrap();
    tabs.close(main);
    h.run_steps(2);
    h.state_mut().group_action(
        &ctx,
        Ask::Open {
            group: used,
            room: used,
            title: "Crew".into(),
        },
    );
    h.run_steps(3);
    assert_eq!(draft(&h, used), "for the main room");

    // The saved window brings the rooms back as tabs.
    let saved = serde_json::to_string(&crate::state::SavedTab::Room(used, thread, "T".into()))?;
    assert!(matches!(
        serde_json::from_str(&saved)?,
        crate::state::SavedTab::Room(group, room, _) if (group, room) == (used, thread)
    ));

    h.state_mut().group_action(&ctx, Ask::Delete(empty));
    wait(&mut h, |h| {
        h.query_by_label("This deletes 1 thread with 0 messages.")
            .is_some()
    });
    pressed(&mut h, "Delete group");
    wait(&mut h, |h| h.state().bot_list.groups.rows.len() == 1);
    assert!(chats.group(empty).is_err());
    let tabs = &h.state().benches[&a];
    assert!(tabs.index_of(&format!("room:{empty}")).is_none());
    assert!(tabs.index_of(&format!("room:{thread}")).is_some());
    assert_eq!(chats.bots()?.len(), 3);
    Ok(())
}

#[test]
fn groups_follow_the_sidebar_search_and_filters() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, b, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    chats.create_group("Crew", &[zebra])?;
    let night = id(&chats.create_group("Night", &[alpine])?.id)?;
    chats.new_group_room(night, "Release plan")?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.rows.len() == 2);
    let list = &mut h.state_mut().bot_list;
    let shown = |list: &Catalog, prefs: &Preferences, folder: &Path| {
        let mut names: Vec<_> = list
            .shown_groups(prefs, &[], Some(folder))
            .into_iter()
            .map(|at| list.groups.rows[at].group.name.clone())
            .collect();
        names.sort();
        names
    };
    let mut prefs = Preferences::default();
    assert_eq!(shown(list, &prefs, &a), ["Crew", "Night"]);
    for (search, found) in [("cre", "Crew"), ("alpine", "Night"), ("release", "Night")] {
        list.search = Some(search.into());
        assert_eq!(shown(list, &prefs, &a), [found]);
    }
    list.search = None;
    prefs.workspace_only = true;
    assert_eq!(shown(list, &prefs, &a), ["Crew"]);
    assert_eq!(shown(list, &prefs, &b), ["Night"]);
    prefs = Preferences {
        show: Show::Working,
        ..Default::default()
    };
    assert!(shown(list, &prefs, &a).is_empty());
    list.groups.rows[0].working.insert(Uuid::nil());
    assert_eq!(shown(list, &prefs, &a).len(), 1);
    Ok(())
}
