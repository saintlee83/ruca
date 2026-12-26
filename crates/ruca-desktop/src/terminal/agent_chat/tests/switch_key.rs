use super::*;
use crate::shortcuts::{Command, current};

#[test]
fn the_usual_keys_switch_the_pane_with_the_keyboard_and_else_stay_with_its_program()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let fixture = Fixture::new(&app, &path)?;
    let pane = fixture.terminal(&app, "Agent")?;
    let old = app.sessions.list()?;
    assert!(app.sessions.start(&path, &[], &path).is_err());
    let new = app.sessions.list()?;
    let new = new.iter().find(|s| !old.iter().any(|o| o.id == s.id));
    let mut plain = Terminal::attach(app.sessions.open(new.unwrap().id)?)?;
    plain.defer_focus();
    let plain_id = plain.id();
    let split = Split::Branch {
        ratio: Default::default(),
        down: false,
        first: Box::new(Split::Leaf(pane)),
        second: Box::new(Split::Leaf(plain)),
    };
    app.benches
        .insert(path.clone(), Tabs::new(vec![Tab::Terminal(split)], 0));
    let mut h = paint(app);
    let keys = current(&h.state().settings.shortcuts, Command::SwitchChat);
    let (modifiers, key) = keys[0].keys().unwrap();
    let press = |h: &mut Window| {
        h.key_press_modifiers(modifiers, key.unwrap());
        h.run_steps(4);
    };
    press(&mut h);
    assert!(fixture.pane(&h).chat_visible());
    // The keyboard is in the message now, a field of the pane's own.
    let input = fixture.pane(&h).input_id();
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    press(&mut h);
    assert!(!fixture.pane(&h).chat_visible());
    assert!(fixture.input().is_empty());

    // The other pane has no chat: nothing switches, and the key is not taken.
    let app = h.state_mut();
    let tabs = app.benches.get_mut(&path).unwrap();
    for leaf in tabs.terminals_mut().next().unwrap().leaves_mut() {
        if leaf.id() == plain_id {
            leaf.grab_focus();
        }
    }
    h.run_steps(3);
    assert!(!h.state().acts(Command::SwitchChat));
    press(&mut h);
    assert!(!fixture.pane(&h).chat_visible());
    assert!(h.state().error.is_none());
    Ok(())
}
