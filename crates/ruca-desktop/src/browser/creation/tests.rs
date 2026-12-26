use super::*;
use crate::{
    Desktop,
    shortcuts::{self, Command},
    tests::window,
};
use eframe::egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

type Window = Harness<'static, Desktop>;

fn front(app: &Desktop) -> Uuid {
    match app.front_tab() {
        Some(Tab::BrowserPage(id)) => *id,
        _ => panic!("expected a fresh browser page"),
    }
}

fn split_shortcut(h: &mut Window) {
    let modifiers = Modifiers::COMMAND | Modifiers::ALT;
    let key = if cfg!(target_os = "macos") {
        Key::B
    } else {
        // Unbound by default on platforms with AltGr.
        let command = Command::NewBrowserSplitRight;
        let chord = shortcuts::Chord::of(command, modifiers, Key::Y).unwrap();
        h.state_mut()
            .settings
            .shortcuts
            .insert(shortcuts::name(command), chord.into());
        Key::Y
    };
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn duplicate(h: &mut Window, title: &str) -> Uuid {
    h.get_by_role_and_label(Role::Button, title)
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Duplicate").click();
    h.run_steps(3);
    front(h.state())
}

fn add(tabs: &mut Tabs, url: &str) -> Uuid {
    let id = tabs.browser_pages.restore(Uuid::new_v4(), Some(url));
    tabs.reveal(Tab::BrowserPage(id));
    id
}

#[test]
fn keyboard_opens_and_reuses_the_right_strip_with_its_own_address_bar() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let original = h.state().front_tab().unwrap().key();
    let count = h.state().benches[&path].list.len();
    split_shortcut(&mut h);
    let first = front(h.state());
    h.input_mut().events.push(Event::Text("first draft".into()));
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    let (left, right) = tabs.group_fronts().unwrap();
    assert_eq!(tabs.list[left].key(), original);
    assert_eq!(tabs.front, right);
    assert_eq!(tabs.list.len(), count + 1);
    assert_eq!(tabs.browser_pages.open[&first].url, "first draft");
    split_shortcut(&mut h);
    let second = front(h.state());
    assert_ne!(first, second);
    h.input_mut()
        .events
        .push(Event::Text("second draft".into()));
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    let (left, right) = tabs.group_fronts().unwrap();
    assert_eq!(tabs.list[left].key(), original);
    assert_eq!(tabs.front, right);
    assert_eq!(tabs.group_indices(true).len(), 2);
    assert_eq!(tabs.browser_pages.open[&first].url, "first draft");
    assert_eq!(tabs.browser_pages.open[&second].url, "second draft");
    Ok(())
}

#[test]
fn palette_targets_the_physical_right_strip_when_the_second_strip_is_on_the_left() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let current = tabs.front;
    let original = tabs.list[current].key();
    tabs.move_to_group(current, true, false, true);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run_steps(3);
    let title = Command::NewBrowserSplitRight.title();
    h.input_mut().events.push(Event::Text(title.into()));
    h.run_steps(12);
    h.get_by_label(title).click();
    h.run_steps(4);
    let tabs = &h.state().benches[&path];
    let (right, left) = tabs.group_fronts().unwrap();
    assert_eq!(tabs.list[left].key(), original);
    assert_eq!(tabs.front, right);
    assert!(tabs.group.as_ref().unwrap().before);
    assert!(matches!(tabs.front(), Some(Tab::BrowserPage(_))));
    Ok(())
}

#[test]
fn duplicate_uses_the_clicked_browser_and_ignores_unsubmitted_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    let url = "https://links.example/docs#hello";
    app.browser.restore(url);
    app.browser.url = "unsubmitted".into();
    let tabs = app.benches.get_mut(&path).unwrap();
    let neighbour = add(tabs, "https://other.example/");
    h.run_steps(3);
    let copy = duplicate(&mut h, "Browser");
    let app = h.state();
    let tabs = &app.benches[&path];
    let source = tabs.index_of(&Tab::Browser.key()).unwrap();
    assert!(tabs.group.is_none());
    assert_eq!(tabs.front, source + 1);
    assert_eq!(
        tabs.index_of(&Tab::BrowserPage(neighbour).key()),
        Some(source + 2)
    );
    let page = &tabs.browser_pages.open[&copy];
    assert_eq!(page.url, url);
    assert!(page.local_root.is_none() && page.windows.is_empty());
    assert_eq!(app.browser.url, "unsubmitted");
    assert_eq!(app.browser.address(), Some(url));
    Ok(())
}

#[test]
fn duplicating_an_inactive_browser_joins_its_group_directly_after_the_source() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let url = "https://source.example/one";
    let source = add(tabs, url);
    let after = add(tabs, "https://after.example/");
    for id in [source, after] {
        let i = tabs.index_of(&Tab::BrowserPage(id).key()).unwrap();
        tabs.move_to_group(i, true, false, false);
    }
    tabs.focus(tabs.index_of(&Tab::Chat.key()).unwrap());
    h.run_steps(4);
    let copy = duplicate(&mut h, "source.example");
    assert_ne!(copy, source);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let (left, right) = tabs.group_fronts().unwrap();
    assert!(matches!(tabs.list[left], Tab::Chat));
    assert_eq!(tabs.front, right);
    let order: Vec<_> = tabs
        .group_indices(true)
        .iter()
        .map(|&i| tabs.list[i].key())
        .collect();
    assert_eq!(
        order,
        [source, copy, after].map(|id| Tab::BrowserPage(id).key())
    );
    assert_eq!(tabs.browser_pages.saved_address(copy), Some(url));
    tabs.browser_pages
        .open(copy)
        .restore("https://copy.example/");
    assert_eq!(tabs.browser_pages.saved_address(source), Some(url));
    tabs.close(right);
    assert_eq!(tabs.browser_pages.saved_address(source), Some(url));
    assert!(!tabs.browser_pages.open.contains_key(&copy));
    Ok(())
}

#[test]
fn split_preserves_stacked_and_beside_layouts_and_never_leaves_an_empty_group() {
    for before in [false, true] {
        let mut tabs = Tabs::new(vec![Tab::Chat, Tab::Browser], 0);
        tabs.move_to_group(1, true, true, before);
        tabs.new_browser_split_right("");
        let (first, second) = tabs.group_fronts().unwrap();
        assert_eq!(tabs.front, first);
        assert!(matches!(tabs.list[second], Tab::Browser));
        let group = tabs.group.as_ref().unwrap();
        assert!(group.down);
        assert_eq!(group.before, before);
    }
    let mut tabs = Tabs::new(vec![Tab::Chat, Tab::Browser], 0);
    tabs.show_beside(1);
    tabs.new_browser_split_right("");
    assert_eq!(tabs.group_fronts(), Some((0, 2)));
    assert_eq!(tabs.group_indices(true), [1, 2]);
    let mut tabs = Tabs::default();
    tabs.new_browser_split_right("");
    assert!(tabs.group.is_none());
    assert_eq!(tabs.list.len(), 1);
}

#[test]
fn a_copy_cannot_inherit_credentials_or_local_file_grants_or_follow_an_expired_source() {
    let mut tabs = Tabs::new(vec![Tab::Browser, Tab::Chat], 1);
    let key = Tab::Browser.key();
    for address in [
        "ruca-file://workspace/file.html",
        "https://user:password@example.invalid/",
    ] {
        let links = Browser {
            committed: Some(url::Url::parse(address).unwrap()),
            local_root: Some(crate::browser::preview::Root::open(&std::env::temp_dir()).unwrap()),
            ..Default::default()
        };
        tabs.duplicate_browser(&key, &links);
        let Some(Tab::BrowserPage(id)) = tabs.front() else {
            panic!("expected an independent blank page")
        };
        let page = tabs.browser_pages.open(*id);
        assert!(page.address().is_none());
        assert!(page.local_root.is_none());
        assert!(page.windows.is_empty());
        assert!(page.url.is_empty());
    }
    tabs.close(tabs.index_of(&key).unwrap());
    let len = tabs.list.len();
    tabs.duplicate_browser(&key, &Browser::default());
    assert_eq!(tabs.list.len(), len);
}
