use super::*;

#[test]
fn ime_navigation_escape_cancels_composition_before_the_create_menu() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let initial = shown(&h);
    menu(&mut h, false);
    h.input_mut().events.extend([
        egui::Event::Ime(egui::ImeEvent::Enabled),
        egui::Event::Ime(egui::ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    assert_eq!(h.state().plus_query, "ㅎ");
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert_eq!(h.state().plus_target, Some((path, false)));
    assert_eq!(shown(&h), initial);
    h.input_mut()
        .events
        .push(egui::Event::Ime(egui::ImeEvent::Commit("한".into())));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.state().plus_target.is_some());
    assert_eq!(h.state().plus_query, "한");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().plus_target.is_none());
    assert_eq!(shown(&h), initial);
    Ok(())
}

#[test]
fn ime_navigation_settings_keeps_the_filter_until_the_next_escape() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = split(root.path(), true, false)?;
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    send(&mut h, Modifiers::COMMAND, Key::F);
    h.input_mut().events.extend([
        egui::Event::Ime(egui::ImeEvent::Enabled),
        egui::Event::Ime(egui::ImeEvent::Preedit("한".into())),
    ]);
    h.run_steps(2);
    assert_eq!(h.state().settings_search, "한");
    let input = h.ctx.memory(|m| m.focused()).unwrap();
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert_eq!(h.state().settings_search, "한");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert_eq!(h.state().page, Page::Settings);
    h.input_mut()
        .events
        .push(egui::Event::Ime(egui::ImeEvent::Commit("한".into())));
    h.run_steps(2);
    send(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.state().page, Page::Settings);
    assert!(h.state().settings_search.is_empty());
    send(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.state().page, Page::Workbench);
    Ok(())
}
