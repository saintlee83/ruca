use super::*;

#[test]
fn only_the_selected_group_can_accept_send_in_the_close_frame() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let capture = egui::Id::new("capture-chat-submission");
    h.ctx
        .data_mut(|d| d.insert_temp(capture, Vec::<egui::Id>::new()));
    let right = create(&mut h, &path, true, "Right");
    text(&mut h, "must stay here");
    let left = create(&mut h, &path, false, "Left");
    text(&mut h, "chosen");
    let expected = h.state().benches[&path].chat_drafts[&left]
        .composer_input
        .unwrap();
    create(&mut h, &path, false, "Close this");
    handoff(&mut h, Modifiers::COMMAND, Key::W);
    handoff(&mut h, Modifiers::COMMAND, Key::Enter);
    h.step();
    assert_eq!(shown(&h).2, "Left");
    assert_eq!(
        h.state().benches[&path].chat_drafts[&right].composer(),
        "must stay here"
    );
    assert_eq!(
        h.ctx
            .data(|d| d.get_temp::<Vec<egui::Id>>(capture))
            .unwrap(),
        [expected]
    );
    Ok(())
}

#[test]
fn alt_digits_do_not_replace_an_existing_selection_and_preserve_later_text() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    let select = Command::SelectTab(4);
    let binding = shortcuts::Chord::of(select, Modifiers::ALT, Key::Num4).unwrap();
    h.state_mut()
        .settings
        .shortcuts
        .insert(shortcuts::name(select), binding.into());
    handoff(&mut h, Modifiers::ALT, Key::Num4);
    h.input_mut().events.extend([
        Event::Text("4".into()),
        Event::Text("한".into()),
        Event::Paste("!".into()),
    ]);
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
    assert_eq!(shown(&h).2, "Alpha focus");
    let drafts = &h.state().benches[&path].chat_drafts;
    assert_eq!(drafts[&a].composer(), "ab한!c");
    assert_eq!(drafts[&b].composer(), "untouched");
    Ok(())
}

#[test]
fn text_and_paste_before_the_shortcut_stay_in_the_source_and_later_text_follows_it()
-> io::Result<()> {
    for prior in [Event::Paste("before".into()), Event::Text("before".into())] {
        let temp = tempfile::tempdir()?;
        let (mut h, path, a, b) = pair(temp.path(), false)?;
        h.input_mut().events.push(prior);
        handoff(
            &mut h,
            Modifiers::COMMAND | Modifiers::SHIFT,
            Key::OpenBracket,
        );
        h.input_mut().events.push(Event::Text("after".into()));
        h.step();
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(4);
        assert_eq!(shown(&h).2, "Alpha focus");
        let drafts = &h.state().benches[&path].chat_drafts;
        assert_eq!(drafts[&a].composer(), "abafterc");
        assert_eq!(drafts[&b].composer(), "untouchedbefore");
    }
    Ok(())
}

#[test]
fn the_departing_file_owns_its_delayed_candidate() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let id = create(&mut h, &path, true, "Empty");
    menu(&mut h, true);
    type_query(&mut h, "five.txt");
    send(&mut h, Modifiers::NONE, Key::Enter);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    assert!(
        h.state().explorer.as_ref().unwrap().documents[4]
            .text
            .contains('ㅎ')
    );
    send(
        &mut h,
        Modifiers::COMMAND | Modifiers::SHIFT,
        Key::CloseBracket,
    );
    assert_eq!(shown(&h).2, "Empty");
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    h.run_steps(3);
    text(&mut h, "next");
    assert_eq!(h.state().benches[&path].chat_drafts[&id].composer(), "next");
    Ok(())
}

#[test]
fn the_first_dirty_file_can_yield_to_chat_before_a_batch_finishes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), true, false)?;
    let a = create(&mut h, &path, true, "Return here");
    text(&mut h, "kept");
    h.state_mut().settings.autosave = false;
    menu(&mut h, true);
    type_query(&mut h, "five.txt");
    send(&mut h, Modifiers::NONE, Key::Enter);
    text(&mut h, "edit");
    assert_eq!(shown(&h).2, "five.txt");
    send(&mut h, Modifiers::COMMAND | Modifiers::ALT, Key::W);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Don't Save").click();
    h.run_steps(7);
    assert!(h.state().closing.is_none() && h.state().next.is_none());
    assert!(matches!(h.state().front_tab(),Some(Tab::Draft(id)) if *id==a));
    text(&mut h, "!");
    assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "kept!");
    Ok(())
}

#[test]
fn repeated_backward_traversal_before_releasing_control_selects_the_target_draft() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    create(&mut h, &path, true, "Third");
    for _ in 0..2 {
        handoff(&mut h, Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
        h.step();
        h.input_mut().modifiers = Modifiers::CTRL;
        h.input_mut().events.push(Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::CTRL,
        });
        h.run_steps(3);
    }
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(5);
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn switching_from_chat_find_or_the_address_bar_returns_the_keyboard_to_chat() -> io::Result<()> {
    for browser in [false, true] {
        let temp = tempfile::tempdir()?;
        let (mut h, path) = split(temp.path(), false, false)?;
        let a = create(&mut h, &path, true, "Alpha");
        text(&mut h, "kept");
        if browser {
            menu(&mut h, true);
            h.get_by_label("New Browser Tab").click();
            h.run_steps(3);
        } else {
            create(&mut h, &path, true, "Bravo");
            send(&mut h, Modifiers::COMMAND, Key::F);
        }
        assert!(h.ctx.memory(|m| m.focused()).is_some());
        send(&mut h, Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
        assert_eq!(shown(&h).2, "Alpha");
        text(&mut h, "!");
        assert_eq!(h.state().benches[&path].chat_drafts[&a].composer(), "kept!");
    }
    Ok(())
}

#[test]
fn palette_previous_tab_hands_off_after_the_initiating_modal_closes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, a, b) = pair(temp.path(), false)?;
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::JumpPalette);
    h.run_steps(3);
    text(&mut h, "Previous tab");
    send(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state().palette.is_none());
    check(&mut h, &path, a, b);
    Ok(())
}

#[test]
fn alt_number_alone_cannot_replace_a_selected_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let id = create(&mut h, &path, true, "Selected");
    text(&mut h, "keep this");
    send(&mut h, Modifiers::COMMAND, Key::A);
    create(&mut h, &path, true, "Next");
    let select = Command::SelectTab(4);
    let binding = shortcuts::Chord::of(select, Modifiers::ALT, Key::Num4).unwrap();
    h.state_mut()
        .settings
        .shortcuts
        .insert(shortcuts::name(select), binding.into());
    handoff(&mut h, Modifiers::ALT, Key::Num4);
    h.input_mut().events.push(Event::Text("4".into()));
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
    let chat = &h.state().benches[&path].chat_drafts[&id];
    assert_eq!(chat.composer(), "keep this");
    let cursor = egui::TextEdit::load_state(&h.ctx, chat.composer_input.unwrap())
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert_eq!(cursor.as_sorted_char_range(), 0..9);
    Ok(())
}
