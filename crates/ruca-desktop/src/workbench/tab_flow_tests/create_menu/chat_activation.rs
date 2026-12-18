//! Enter text without clicking the composer or setting focus from the test.
use super::*;
use egui::{Event, accesskit::Role};
use ruca_sessions::Uuid;

fn text(h: &mut Window, value: &str) {
    h.input_mut().events.push(Event::Text(value.into()));
    h.run_steps(2);
}

fn create(h: &mut Window, path: &Path, second: bool, name: &str) -> Uuid {
    menu(h, second);
    h.get_by_label("Chat").click();
    h.run_steps(4);
    let tabs = h.state_mut().benches.get_mut(path).unwrap();
    let Some(Tab::Draft(id)) = tabs.front() else {
        panic!("missing chat")
    };
    let id = *id;
    tabs.titles.insert(Tab::Draft(id).key(), name.to_owned());
    h.run_steps(2);
    id
}

fn pair(root: &Path, down: bool) -> io::Result<(Window, PathBuf, Uuid, Uuid)> {
    let (mut h, path) = split(root, down, false)?;
    let a = create(&mut h, &path, true, "Alpha focus");
    text(&mut h, "abc");
    send(&mut h, Modifiers::NONE, Key::ArrowLeft);
    assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "abc");
    let b = create(&mut h, &path, true, "Bravo focus");
    text(&mut h, "untouched");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&b].composer(),
        "untouched"
    );
    Ok((h, path, a, b))
}

fn check(h: &mut Window, path: &Path, a: Uuid, b: Uuid) {
    assert_eq!(shown(h).2, "Alpha focus");
    assert_eq!(shown(h).0, "two.txt");
    text(h, "한");
    let tabs = &h.state().benches[path];
    assert_eq!(tabs.chat_drafts[&a].composer(), "ab한c");
    assert_eq!(tabs.chat_drafts[&b].composer(), "untouched");
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        tabs.chat_drafts[&a].composer_input
    );
}

#[test]
fn chat_activation_returns_to_the_same_draft_cursor_after_command_w() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    send(&mut h, Modifiers::COMMAND, Key::W);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn chat_activation_search_from_another_group_restores_the_selected_composer() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), true)?;
    menu(&mut h, false);
    type_query(&mut h, "Alpha focus");
    send(&mut h, Modifiers::NONE, Key::Enter);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn chat_activation_clicking_a_retained_tab_preserves_both_drafts() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    h.get_by_role_and_label(Role::Button, "Alpha focus").click();
    h.run_steps(4);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn chat_activation_keyboard_switches_and_switcher_commit_use_the_selected_group() -> io::Result<()>
{
    for (modifiers, key) in [
        (Modifiers::COMMAND | Modifiers::SHIFT, Key::OpenBracket),
        (Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
    ] {
        let temp = tempfile::tempdir()?;
        let (mut h, path, a, b) = pair(temp.path(), true)?;
        send(&mut h, modifiers, key);
        check(&mut h, &path, a, b);
    }
    Ok(())
}

#[test]
fn chat_activation_return_survives_two_settings_requests_and_keeps_the_secondary_draft()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    h.get_by_label("Close Bravo focus").click();
    h.run_steps(4);
    let ctx = h.ctx.clone();
    for _ in 0..2 {
        h.state_mut().open_settings(&ctx, None);
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Settings);
    }
    h.get_by_label("Back to app").click();
    h.run_steps(4);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn chat_activation_menu_escape_and_ime_commit_cannot_activate_or_edit_the_wrong_chat()
-> io::Result<()> {
    use egui::ImeEvent;
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    menu(&mut h, false);
    type_query(&mut h, "Alpha focus");
    send(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(shown(&h).2, "Bravo focus");
    assert!(h.get_all_by_label("New tab").any(|node| node.is_focused()));
    menu(&mut h, false);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("Alpha focus".into())));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().plus_query, "Alpha focus");
    assert!(h.state().plus_target.is_some());
    assert_eq!(shown(&h).2, "Bravo focus");
    send(&mut h, Modifiers::NONE, Key::Enter);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn chat_activation_ignores_the_departing_composers_ime_commit() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    let current = h.state().benches[&path].front;
    h.state_mut().close_or_ask(&path, current);
    h.input_mut().events.extend([
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Commit("old".into())),
    ]);
    h.run_steps(3);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn chat_activation_background_close_and_a_new_palette_never_redirect_input() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), true)?;
    let sibling = create(&mut h, &path, false, "Sibling draft");
    text(&mut h, "Other");
    h.get_by_role_and_label(Role::Button, "Bravo focus").click();
    h.run_steps(3);
    let index = h.state().benches[&path]
        .index_of(&Tab::Draft(sibling).key())
        .unwrap();
    h.state_mut().close_or_ask(&path, index);
    h.run_steps(2);
    text(&mut h, "!");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&b].composer(),
        "untouched!"
    );
    let current = h.state().benches[&path].front;
    h.state_mut().close_or_ask(&path, current);
    h.state_mut().palette = Some(String::new());
    h.run_steps(3);
    text(&mut h, "find");
    assert_eq!(h.state().palette.as_deref(), Some("find"));
    assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "abc");
    assert!(h.state().return_input.is_none());
    Ok(())
}

#[test]
fn chat_activation_keeps_a_mounted_conversation_in_the_other_group_editable() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, true)?;
    let id = h
        .state()
        .sessions
        .chats()?
        .create(&path, ruca_sessions::chat::Provider::Codex)?;
    let mut pane = crate::chat::Chat::of(id);
    pane.add_to_composer("Existing ");
    h.state_mut().conversations.insert(id, pane);
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .reveal_in_group(Tab::Conversation(id, "Existing session".into()), false);
    h.run_steps(4);
    let b = create(&mut h, &path, true, "Other group");
    text(&mut h, "stay");
    menu(&mut h, true);
    type_query(&mut h, "Existing session");
    send(&mut h, Modifiers::NONE, Key::Enter);
    text(&mut h, "한");
    assert_eq!(shown(&h).2, "Existing session");
    let pane = &h.state().conversations[&id];
    assert_eq!(pane.composer(), "Existing 한");
    assert_eq!(h.state().benches[&path].chat_drafts[&b].composer(), "stay");
    assert_eq!(h.ctx.memory(|m| m.focused()), pane.composer_input);
    Ok(())
}

#[test]
fn chat_activation_after_closing_a_new_markdown_or_chat_restores_the_correct_input()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let a = create(&mut h, &path, true, "Alpha focus");
    text(&mut h, "draft");
    menu(&mut h, true);
    h.get_by_label("New Markdown").click();
    h.run_steps(4);
    assert_eq!(shown(&h).2, "untitled.md");
    send(&mut h, Modifiers::COMMAND, Key::W);
    text(&mut h, "!");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&a].composer(),
        "draft!"
    );
    send(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(shown(&h).2, "four.txt");
    text(&mut h, "한");
    assert!(
        h.state().explorer.as_ref().unwrap().documents[3]
            .text
            .contains('한')
    );
    Ok(())
}

#[test]
fn chat_activation_switches_to_a_restored_conversation_before_its_first_paint() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let id = h
        .state()
        .sessions
        .chats()?
        .create(&path, ruca_sessions::chat::Provider::Codex)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.list
        .push(Tab::Conversation(id, "Restored chat".into()));
    h.run_steps(3);
    assert!(!h.state().conversations.contains_key(&id));
    menu(&mut h, false);
    type_query(&mut h, "Restored chat");
    send(&mut h, Modifiers::NONE, Key::Enter);
    text(&mut h, "restored");
    assert_eq!(h.state().conversations[&id].composer(), "restored");
    Ok(())
}

#[test]
fn chat_activation_keyboard_can_reach_a_never_mounted_conversation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let id = h
        .state()
        .sessions
        .chats()?
        .create(&path, ruca_sessions::chat::Provider::Codex)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.list
        .push(Tab::Conversation(id, "Restored chat".into()));
    tabs.focus(1);
    h.run_steps(3);
    assert!(!h.state().conversations.contains_key(&id));
    send(
        &mut h,
        Modifiers::COMMAND | Modifiers::SHIFT,
        Key::CloseBracket,
    );
    assert_eq!(shown(&h).2, "Restored chat");
    text(&mut h, "restored");
    assert_eq!(h.state().conversations[&id].composer(), "restored");
    Ok(())
}

#[test]
fn chat_activation_forward_tab_switch_returns_to_the_next_visible_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    h.get_by_role_and_label(Role::Button, "Alpha focus").click();
    h.run_steps(3);
    send(&mut h, Modifiers::CTRL, Key::Tab);
    assert_eq!(shown(&h).2, "Bravo focus");
    text(&mut h, "!");
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.chat_drafts[&b].composer(), "untouched!");
    assert_eq!(tabs.chat_drafts[&a].composer(), "abc");
    Ok(())
}

#[test]
fn chat_activation_a_click_in_the_other_editor_wins_over_a_pending_return() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, _) = pair(temp.path(), false)?;
    let current = h.state().benches[&path].front;
    h.state_mut().close_or_ask(&path, current);
    h.get_by_role_and_label(Role::MultilineTextInput, "two.txt")
        .click();
    h.run_steps(4);
    text(&mut h, "한");
    assert_eq!(shown(&h).2, "two.txt");
    assert!(
        h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .contains('한')
    );
    assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "abc");
    assert!(h.state().return_input.is_none());
    Ok(())
}

#[test]
fn chat_activation_canceling_a_held_switcher_discards_the_candidate() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    for pressed in [true, false] {
        h.input_mut().modifiers = Modifiers::CTRL | Modifiers::SHIFT;
        h.input_mut().events.push(Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        });
        h.step();
    }
    h.get_by_label("Switch Tab");
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
    assert!(h.state().return_input.is_none());
    assert_eq!(shown(&h).2, "Bravo focus");
    assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "abc");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&b].composer(),
        "untouched"
    );
    Ok(())
}

mod dirty;

mod focus_review;

#[test]
fn menu_cancel_keeps_both_drafts_and_the_editor_until_a_result_is_selected() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    h.state_mut().settings.autosave = false;
    for (second, query, pick) in [
        (false, "Alpha focus", "two.txt"),
        (true, "Bravo focus", "Alpha focus"),
    ] {
        let previous = shown(&h);
        let before = h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .clone();
        menu(&mut h, second);
        type_query(&mut h, query);
        send(&mut h, Modifiers::NONE, Key::Escape);
        assert!(h.state().plus_target.is_none() && h.state().plus_query.is_empty());
        assert_eq!(shown(&h), previous);
        let trigger = h
            .get_all_by_label("New tab")
            .find(|n| n.is_focused())
            .unwrap();
        assert_eq!(
            trigger.rect().left() > h.ctx.screen_rect().center().x,
            second
        );
        text(&mut h, "not content");
        assert_eq!(
            h.state().explorer.as_ref().unwrap().documents[1].text,
            before
        );
        let drafts = &h.state().benches[&path].chat_drafts;
        assert_eq!(drafts[&a].composer(), "abc");
        assert_eq!(drafts[&b].composer(), "untouched");

        send(&mut h, Modifiers::NONE, Key::Space);
        assert_eq!(h.state().plus_target, Some((path.clone(), second)));
        type_query(&mut h, pick);
        send(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(shown(&h).2, pick);
        if !second {
            text(&mut h, "edit");
            assert!(
                h.state().explorer.as_ref().unwrap().documents[1]
                    .text
                    .contains("edit")
            );
        }
    }
    check(&mut h, &path, a, b);
    Ok(())
}
