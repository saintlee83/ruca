use super::*;
use egui::ImeEvent;

fn handoff(h: &mut Window, mods: Modifiers, key: Key) {
    h.input_mut().modifiers = mods;
    h.input_mut().events.push(Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: mods,
    });
}

#[test]
fn a_delayed_ime_commit_is_never_inserted_into_the_new_draft() -> io::Result<()> {
    for gap in [0, 2] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), false, false)?;
        let a = create(&mut h, &path, true, "Empty successor");
        create(&mut h, &path, true, "Leaving");
        handoff(&mut h, Modifiers::COMMAND, Key::W);
        h.input_mut().events.extend([
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Preedit("ㅎ".into())),
        ]);
        h.step();
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(gap);
        h.input_mut()
            .events
            .push(Event::Ime(ImeEvent::Commit("한".into())));
        h.run_steps(3);
        assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "");
        text(&mut h, "next");
        assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "next");
    }
    Ok(())
}

#[test]
fn reopening_into_the_other_group_routes_this_frames_text_and_paste_exactly_once() -> io::Result<()>
{
    for event in [Event::Text("한".into()), Event::Paste("한".into())] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), false, false)?;
        let a = create(&mut h, &path, false, "Reopen me");
        text(&mut h, "left");
        send(&mut h, Modifiers::COMMAND, Key::W);
        let b = create(&mut h, &path, true, "Do not edit");
        text(&mut h, "right");
        handoff(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        h.input_mut().events.push(event);
        h.step();
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(3);
        assert_eq!(shown(&h).0, "Reopen me");
        assert_eq!(shown(&h).1, "Do not edit");
        let drafts = &h.state().benches[&path].chat_drafts;
        assert_eq!(drafts[&a].composer(), "left한");
        assert_eq!(drafts[&b].composer(), "right");
    }
    Ok(())
}

#[test]
fn explorer_search_takes_priority_over_a_held_switcher() -> io::Result<()> {
    for forward in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut h, path, a, b) = pair(root.path(), false)?;
        if forward {
            h.get_by_role_and_label(Role::Button, "Alpha focus").click();
            h.run_steps(3);
        }
        handoff(
            &mut h,
            if forward {
                Modifiers::CTRL
            } else {
                Modifiers::CTRL | Modifiers::SHIFT
            },
            Key::Tab,
        );
        h.step();
        h.get_by_label("Switch Tab");
        // Windows/Linux report physical Ctrl as both ctrl and command. On macOS those are two
        // keys, so there the test gives the search both.
        let held = Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT;
        let search = crate::shortcuts::Command::Search;
        let chord = crate::shortcuts::Chord::of(search, held, Key::F).unwrap();
        let name = crate::shortcuts::name(search);
        h.state_mut().settings.shortcuts.insert(name, chord.into());
        handoff(&mut h, held, Key::F);
        h.step();
        h.input_mut().modifiers = Modifiers::CTRL;
        h.run_steps(4);
        assert!(h.state().search.owns_focus(&h.ctx));
        let query = h.ctx.memory(|m| m.focused());
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(4);
        text(&mut h, "query");
        assert_eq!(h.ctx.memory(|m| m.focused()), query);
        assert_eq!(
            shown(&h).2,
            if forward {
                "Bravo focus"
            } else {
                "Alpha focus"
            }
        );
        let drafts = &h.state().benches[&path].chat_drafts;
        assert_eq!(drafts[&a].composer(), "abc");
        assert_eq!(drafts[&b].composer(), "untouched");
    }
    Ok(())
}

#[test]
fn closing_a_browser_with_its_address_focused_returns_to_the_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let id = create(&mut h, &path, true, "Draft");
    text(&mut h, "kept");
    menu(&mut h, true);
    h.get_by_label("New Browser Tab").click();
    h.run_steps(4);
    assert!(matches!(h.state().front_tab(), Some(Tab::BrowserPage(_))));
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    send(&mut h, Modifiers::COMMAND, Key::W);
    text(&mut h, "!");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&id].composer(),
        "kept!"
    );
    Ok(())
}

#[test]
fn closing_chat_find_returns_to_the_succeeding_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(root.path(), false)?;
    send(&mut h, Modifiers::COMMAND, Key::F);
    assert_ne!(
        h.ctx.memory(|m| m.focused()),
        h.state().benches[&path].chat_drafts[&b].composer_input
    );
    send(&mut h, Modifiers::COMMAND, Key::W);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn batch_close_keeps_the_composer_after_intermediate_dirty_decisions_or_cancel() -> io::Result<()> {
    for (action, cancel) in [
        ("Save", false),
        ("Don't Save", false),
        ("Save", true),
        ("Don't Save", true),
    ] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), true, false)?;
        let id = create(&mut h, &path, true, "Draft");
        text(&mut h, "held");
        h.state_mut().settings.autosave = false;
        h.state_mut().settings.final_newline = false;
        let docs = &mut h.state_mut().explorer.as_mut().unwrap().documents;
        docs[4].text.push('!');
        if cancel {
            docs[2].text.push('?');
        }
        send(&mut h, Modifiers::COMMAND | Modifiers::ALT, Key::W);
        h.get_by_label("Unsaved Changes");
        let y = h.get_by_label("Cancel").rect().center().y;
        h.get_all_by_label(action)
            .find(|n| (n.rect().center().y - y).abs() < 2.)
            .unwrap()
            .click();
        h.run_steps(5);
        if cancel {
            h.get_by_label("Unsaved Changes");
            h.get_by_label("Cancel").click();
            h.run_steps(4);
        }
        assert!(h.state().closing.is_none() && h.state().next.is_none());
        assert_eq!(h.state().has_edits(), cancel);
        assert_eq!(
            std::fs::read_to_string(path.join("five.txt"))?,
            if action == "Save" {
                "five.txt!"
            } else {
                "five.txt"
            }
        );
        text(&mut h, "!");
        assert_eq!(
            h.state().benches[&path].chat_drafts[&id].composer(),
            "held!"
        );
    }
    Ok(())
}

#[test]
fn missing_tab_and_empty_reopen_cannot_focus_an_unfocused_composer() -> io::Result<()> {
    for command in [Command::SelectTab(9), Command::ReopenClosedTab] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), false, false)?;
        let id = create(&mut h, &path, true, "Unfocused");
        let composer = h.state().benches[&path].chat_drafts[&id]
            .composer_input
            .unwrap();
        h.ctx.memory_mut(|m| m.surrender_focus(composer));
        h.run_steps(2);
        assert_eq!(h.ctx.memory(|m| m.focused()), None);
        let ctx = h.ctx.clone();
        h.state_mut().run_command(&ctx, command);
        h.run_steps(3);
        assert_eq!(h.ctx.memory(|m| m.focused()), None);
        // What is typed goes there all the same, and brings the keyboard along.
        text(&mut h, "kept");
        let chat = &h.state().benches[&path].chat_drafts[&id];
        assert_eq!(chat.composer(), "kept");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(composer));
    }
    Ok(())
}

#[test]
fn holding_the_switcher_across_an_idle_frame_still_activates_the_composer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(root.path(), false)?;
    handoff(&mut h, Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
    h.step();
    h.input_mut().modifiers = Modifiers::CTRL;
    h.run_steps(4);
    h.get_by_label("Switch Tab");
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(4);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn a_preedit_seen_before_close_is_reserved_through_disabled_or_a_delayed_commit() -> io::Result<()>
{
    for finish in [ImeEvent::Disabled, ImeEvent::Commit("old".into())] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), false, false)?;
        let a = create(&mut h, &path, true, "No input");
        create(&mut h, &path, true, "Leaving");
        h.input_mut().events.extend([
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Preedit("ㅎ".into())),
        ]);
        h.run_steps(2);
        let current = h.state().benches[&path].front;
        h.state_mut().close_or_ask(&path, current);
        h.run_steps(3);
        h.input_mut().events.push(Event::Ime(finish));
        h.run_steps(3);
        text(&mut h, "new");
        assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "new");
    }
    Ok(())
}

mod ordered;
