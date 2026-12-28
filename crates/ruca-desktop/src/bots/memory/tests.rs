//! A bot's memory in the real Settings page, on scratch profiles. No agent starts.
use super::*;
use crate::bots::tests::{Window, setup, wait};
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;

fn shown(h: &mut Window, label: &str) {
    wait(h, |h| h.query_by_label(label).is_some());
}

pub(super) fn click(h: &mut Window, label: &str) {
    wait(h, |h| {
        h.query_by_role_and_label(Role::Button, label).is_some()
    });
    h.get_by_role_and_label(Role::Button, label)
        .click_accesskit();
    h.run_steps(3);
}

fn tab(h: &mut Window, label: &str) {
    h.get_by_label(label).click_accesskit();
    h.run_steps(3);
}

fn retype(h: &mut Window, role: Role, label: &str, text: &str) {
    wait(h, |h| h.query_by_role_and_label(role, label).is_some());
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
}

pub(super) fn open(h: &mut Window, bot: Uuid) {
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_settings(&ctx, Some(crate::settings::Pane::Bots));
    // Bots are listed by name in no fixed order: open the one under its own name.
    let name = h
        .state()
        .sessions
        .chats()
        .unwrap()
        .bot(bot)
        .unwrap()
        .role
        .name;
    wait(h, |h| {
        h.query_all_by_label("Memory").count() == 2 && h.query_all_by_label(&name).count() > 0
    });
    let top = h
        .get_all_by_label(&name)
        .map(|node| node.rect())
        .max_by_key(|rect| rect.left() as i32)
        .unwrap()
        .top();
    h.get_all_by_role_and_label(Role::Button, "Memory")
        .filter(|node| node.rect().top() > top)
        .min_by_key(|node| node.rect().top() as i32)
        .unwrap()
        .click_accesskit();
    h.run_steps(3);
}

#[test]
fn facts_are_added_reworded_forgotten_and_every_change_is_undone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, two) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let facts = |bot| -> Vec<String> {
        let facts = chats.memory_facts(bot, None, 20).unwrap();
        facts.into_iter().map(|fact| fact.text).collect()
    };
    chats.edit_memory(two, None, Some("Another bot's fact"), None)?;
    open(&mut h, one);
    shown(&mut h, "No facts saved yet.");
    assert!(h.query_by_label("Another bot's fact").is_none());
    retype(&mut h, Role::TextInput, "Add memory", "Ship on Fridays");
    click(&mut h, "Save memory");
    shown(&mut h, "Ship on Fridays");
    assert_eq!(facts(one), ["Ship on Fridays"]);

    click(&mut h, "Edit Ship on Fridays");
    retype(
        &mut h,
        Role::MultilineTextInput,
        "Reword this fact",
        "Ship on Mondays",
    );
    click(&mut h, "Save");
    shown(&mut h, "Ship on Mondays");
    click(&mut h, "Forget Ship on Mondays");
    shown(&mut h, "No facts saved yet.");

    tab(&mut h, "History");
    shown(&mut h, "Forgot: Ship on Mondays");
    shown(&mut h, "Edited: Ship on Mondays");
    shown(&mut h, "Added: Ship on Fridays");
    // Newest first: this puts the forgotten fact back.
    let undo = h
        .get_all_by_role_and_label(Role::Button, "Undo")
        .min_by_key(|node| node.rect().top() as i32)
        .unwrap();
    undo.click_accesskit();
    wait(&mut h, |h| h.query_by_label("Undone").is_some());
    assert_eq!(facts(one), ["Ship on Mondays"]);
    assert_eq!(facts(two), ["Another bot's fact"]);
    Ok(())
}

#[test]
fn a_fact_reworded_elsewhere_is_shown_before_it_is_replaced() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let fact = chats.edit_memory(one, None, Some("Use tabs"), None)?;
    open(&mut h, one);
    click(&mut h, "Edit Use tabs");
    let asked = crate::unsent::tests::asked;
    assert!(asked(&h).is_empty(), "nothing is changed");
    retype(
        &mut h,
        Role::MultilineTextInput,
        "Reword this fact",
        "Use two spaces",
    );
    assert_eq!(asked(&h), ["Memory of a bot"]);
    chats.edit_memory(
        one,
        Some("Use tabs"),
        Some("Use four spaces"),
        Some(fact.sequence),
    )?;
    click(&mut h, "Save");
    shown(&mut h, "It now reads: Use four spaces");
    assert_eq!(chats.memory_facts(one, None, 5)?[0].text, "Use four spaces");
    click(&mut h, "Replace the new text");
    click(&mut h, "Save");
    shown(&mut h, "Use two spaces");
    assert_eq!(chats.memory_facts(one, None, 5)?[0].text, "Use two spaces");
    Ok(())
}
