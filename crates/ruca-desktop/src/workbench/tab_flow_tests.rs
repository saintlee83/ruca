//! Drive split strips through the same mouse and keyboard paths as the desktop.

use super::*;
use crate::{configure_style, controls::spoken::tests::heard, tabs::Tabs};
use egui::{Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

type Window = Harness<'static, Desktop>;

pub(super) fn split(root: &Path, down: bool, before: bool) -> io::Result<(Window, PathBuf)> {
    let project = root.join("project");
    std::fs::create_dir(&project)?;
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.preview_tabs = false;
    app.settings.tab_order_recent = false;
    let mut tabs = Tabs::default();
    let e = app.explorer.as_mut().unwrap();
    for file in ["one.txt", "two.txt", "three.txt", "four.txt", "five.txt"] {
        std::fs::write(path.join(file), file)?;
        e.preview(file.into())?;
        tabs.reveal(Tab::File(file.into()));
    }
    tabs.move_to_group(2, true, down, before);
    tabs.move_to_group(3, true, down, before);
    tabs.move_to_group(4, true, down, before);
    tabs.focus(1);
    tabs.focus(3);
    app.benches.insert(path.clone(), tabs);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(4);
    Ok((h, path))
}

fn shown(h: &Window) -> (String, String, String) {
    let app = h.state();
    let tabs = &app.benches[app.workspace.as_ref().unwrap()];
    let (a, b) = tabs.group_fronts().expect("both groups should still exist");
    (tabs.title(a), tabs.title(b), tabs.title(tabs.front))
}

fn send(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

#[test]
fn numbered_step_and_switch_keys_follow_the_active_strip() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _) = split(temp.path(), false, false)?;
    let number = if cfg!(target_os = "macos") {
        Modifiers::CTRL
    } else {
        Modifiers::ALT
    };
    assert_eq!(shown(&h).2, "four.txt");
    send(&mut h, number, Key::Num1);
    assert_eq!(shown(&h).2, "three.txt");
    send(&mut h, number, Key::Num4);
    assert_eq!(shown(&h).2, "three.txt");
    send(
        &mut h,
        Modifiers::COMMAND | Modifiers::SHIFT,
        Key::OpenBracket,
    );
    assert_eq!(shown(&h).2, "five.txt");
    send(&mut h, Modifiers::CTRL, Key::Tab);
    assert_eq!(shown(&h).2, "three.txt");
    send(&mut h, Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(shown(&h).2, "five.txt");
    assert_eq!(shown(&h).0, "two.txt");
    h.state_mut().settings.tab_order_recent = true;
    send(&mut h, number, Key::Num2);
    send(&mut h, Modifiers::CTRL, Key::Tab);
    assert_eq!(shown(&h).2, "five.txt");
    Ok(())
}

#[test]
fn close_from_an_inactive_strip_targets_the_file_and_cancel_preserves_the_other_selection()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), true, true)?;
    let original = shown(&h);
    h.state_mut().settings.final_newline = false;
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .push_str("-edited");
    h.get_by_label("Close one.txt").click();
    h.run_steps(4);
    h.get_by_label("Unsaved Changes");
    assert_eq!(shown(&h), original);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(shown(&h), original);
    assert!(h.state().has_edits());
    h.get_by_label("Close one.txt").click();
    h.run_steps(4);
    h.get_all_by_label("Save")
        .find(|node| !egui_kittest::kittest::NodeT::accesskit_node(node).is_disabled())
        .unwrap()
        .click();
    h.run_steps(4);
    assert_eq!(
        std::fs::read_to_string(path.join("one.txt"))?,
        "one.txt-edited"
    );
    assert_eq!(std::fs::read_to_string(path.join("four.txt"))?, "four.txt");
    assert_eq!(shown(&h), original);
    assert_eq!(h.state().benches[&path].list.len(), 4);
    send(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
    assert_eq!(shown(&h).2, "one.txt");
    assert_eq!(h.state().benches[&path].front, 0);
    assert_eq!(shown(&h).1, "four.txt");
    Ok(())
}

#[test]
fn context_bulk_closes_use_the_clicked_strip_and_leave_pinned_tabs_in_place() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, true)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.pin(2);
    tabs.focus(tabs.index_of("file:two.txt").unwrap());
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "four.txt")
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Close to the Right").click();
    h.run_steps(3);
    assert_eq!(shown(&h).2, "two.txt");
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.group_indices(false).len(), 2);
    assert_eq!(tabs.group_indices(true).len(), 2);
    assert!(tabs.index_of("file:five.txt").is_none());
    h.get_by_role_and_label(egui::accesskit::Role::Button, "four.txt")
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Close All Editor Tabs").click();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.group_indices(false).len(), 2);
    assert_eq!(tabs.group_indices(true), [0]);
    assert_eq!(tabs.title(0), "three.txt");
    assert_eq!(tabs.pinned, 1);
    Ok(())
}

#[test]
fn close_all_shortcut_only_closes_unpinned_editors_and_stops_on_cancel() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let app = h.state_mut();
    app.explorer.as_mut().unwrap().documents[4].text.push('!');
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.pin(0);
    tabs.reveal(Tab::Chat);
    tabs.reveal(Tab::Browser);
    h.run_steps(3);
    let keys = Modifiers::COMMAND | Modifiers::ALT;
    send(&mut h, keys, Key::W);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(h.state().has_edits());
    assert_eq!(h.state().benches[&path].list.len(), 7);
    send(&mut h, keys, Key::W);
    h.get_by_label("Don't Save").click();
    h.run_steps(5);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.pinned, 1);
    assert_eq!(tabs.list.len(), 3);
    assert!(matches!(
        &tabs.list[..],
        [Tab::File(_), Tab::Chat, Tab::Browser]
    ));
    assert_eq!(shown(&h).2, "Browser");
    Ok(())
}

#[test]
fn saving_and_reopening_remembers_both_visible_tabs_in_each_orientation() -> io::Result<()> {
    for (down, before) in [(false, false), (true, true)] {
        let temp = tempfile::tempdir()?;
        let (mut h, path) = split(temp.path(), down, before)?;
        let ctx = h.ctx.clone();
        h.state_mut().save_state(&ctx);
        let app = Desktop::new(ruca_workspace::Store::new(temp.path().join("state")))?;
        let tabs = &app.benches[&path];
        assert_eq!(tabs.group_fronts(), Some((1, 3)));
        assert_eq!(tabs.front, 3);
        assert_eq!(
            tabs.group.as_ref().map(|g| (g.down, g.before)),
            Some((down, before))
        );
    }
    Ok(())
}

#[test]
fn held_switcher_commits_on_release_and_escape_preserves_the_selection() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _) = split(temp.path(), false, false)?;
    let initial = shown(&h);
    for cancel in [true, false] {
        for pressed in [true, false] {
            h.input_mut().modifiers = Modifiers::CTRL;
            h.input_mut().events.push(egui::Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::CTRL,
            });
            h.step();
        }
        h.get_by_label("Switch Tab");
        assert_eq!(shown(&h), initial);
        if cancel {
            h.key_down(Key::Escape);
            h.key_up(Key::Escape);
            h.run_steps(2);
        }
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(3);
        assert!(h.query_by_label("Switch Tab").is_none());
        if cancel {
            assert_eq!(shown(&h), initial);
        } else {
            assert_eq!(shown(&h).2, "five.txt");
        }
    }
    Ok(())
}

#[test]
fn closing_an_inactive_pinned_tab_keeps_the_clicked_identity_across_a_reorder() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), true, false)?;
    let app = h.state_mut();
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.pin(0);
    tabs.pin(1);
    app.close_or_ask(&path, 0);
    h.run_steps(3);
    let prompt = h.get_by_label("Close pinned tab?").rect();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.move_tab(0, 1);
    h.get_all_by_label("Close")
        .find(|n| n.rect().top() > prompt.bottom())
        .unwrap()
        .click();
    h.run_steps(4);
    let tabs = &h.state().benches[&path];
    assert!(tabs.index_of("file:one.txt").is_none());
    assert_eq!(tabs.title(0), "two.txt");
    assert_eq!(shown(&h).2, "four.txt");
    Ok(())
}

#[test]
fn terminal_keys_cycle_native_chats_in_the_current_strip_only() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal_in_group(Tab::new_chat(), false);
    tabs.reveal_in_group(Tab::Chat, true);
    tabs.reveal_in_group(Tab::new_browser(), true);
    tabs.reveal_in_group(Tab::new_chat(), true);
    let draft = tabs.front().unwrap().key();
    h.run_steps(3);
    send(&mut h, Modifiers::CTRL, Key::PageUp);
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    send(&mut h, Modifiers::CTRL, Key::PageDown);
    assert_eq!(h.state().front_tab().unwrap().key(), draft);
    Ok(())
}

mod create_menu;
mod drops;
mod strip_scroll;

mod context_menu;

#[test]
fn the_held_switcher_says_the_tab_it_would_go_to() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, _) = split(temp.path(), false, false)?;
    let mut step = |keys: Modifiers| {
        h.input_mut().modifiers = keys;
        h.input_mut().events.push(egui::Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: keys,
        });
        heard(&mut h, 6)
    };
    assert_eq!(step(Modifiers::CTRL), ["five.txt, 3 of 3"]);
    assert_eq!(step(Modifiers::CTRL), ["three.txt, 1 of 3"]);
    let back = Modifiers::CTRL | Modifiers::SHIFT;
    assert_eq!(step(back), ["five.txt, 3 of 3"]);
    Ok(())
}
