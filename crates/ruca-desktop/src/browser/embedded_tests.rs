//! Native callbacks cross a channel into an otherwise normal frame. Exercise
//! that channel without loading a web page or opening an external browser.
use super::*;
use crate::{
    Desktop, Tab,
    shortcuts::{self, Command},
    tests::window,
};
use egui::{Event, ImeEvent, Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};

pub(super) type Window = Harness<'static, Desktop>;

pub(super) fn page(h: &mut Window, url: &str) -> (PathBuf, Uuid, mpsc::Sender<Told>) {
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let id = tabs.browser_pages.restore(Uuid::new_v4(), Some(url));
    tabs.reveal(Tab::BrowserPage(id));
    h.run_steps(3);
    let page = &mut h
        .state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .browser_pages
        .open(id)
        .page;
    let (tx, rx) = mpsc::channel();
    page.wanted = None;
    page.told = Some(rx);
    page.shown = page.place;
    (path, id, tx)
}

fn browser<'a>(h: &'a Window, path: &Path, id: Uuid) -> &'a Browser {
    &h.state().benches[path].browser_pages.open[&id]
}

fn press(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

#[test]
fn guest_links_open_next_to_the_origin_in_its_own_group_and_leave_its_page_alive() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, original, tx) = page(&mut h, "https://example.org/home");
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.move_to_group(tabs.front, true, false, false);
    let (left, _) = tabs.group_fronts().unwrap();
    let left_key = tabs.list[left].key();
    tabs.focus(left);
    h.run_steps(3);
    let count = h.state().benches[&path].list.len();
    for bad in [
        "javascript:alert(1)",
        "https://user:pass@example.org/",
        "file:///private/path",
        "ruca-file://workspace/a.html",
        "about:blank",
    ] {
        tx.send(Told::Window(bad.into())).unwrap();
    }
    h.run_steps(2);
    assert_eq!(h.state().benches[&path].list.len(), count);
    tx.send(Told::Title("  Docs\n\u{202e}한글  ".into()))
        .unwrap();
    tx.send(Told::Window("https://other.example/help".into()))
        .unwrap();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), count + 1);
    let (left, right) = tabs.group_fronts().unwrap();
    assert_eq!(tabs.list[left].key(), left_key);
    assert_eq!(tabs.front, right);
    assert!(matches!(&tabs.list[right-1],Tab::BrowserPage(id) if *id==original));
    let Tab::BrowserPage(new) = tabs.list[right] else {
        panic!("expected a browser")
    };
    assert_ne!(new, original);
    assert_eq!(
        tabs.browser_pages.saved_address(new),
        Some("https://other.example/help")
    );
    assert_eq!(
        tabs.browser_pages.saved_address(original),
        Some("https://example.org/home")
    );
    assert_eq!(
        tabs.browser_pages.title(original).as_deref(),
        Some("Docs 한글")
    );
    assert!(tabs.browser_pages.open[&new].local_root.is_none());
    assert!(tabs.browser_pages.open[&original].page.told.is_some());
    Ok(())
}

#[test]
fn a_chosen_link_opens_behind_its_page_and_a_search_in_front() -> io::Result<()> {
    use egui::OutputCommand::{CopyText, OpenUrl};
    use page_menu::Choice;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, original, tx) = page(&mut h, "https://example.org/home");
    let count = h.state().benches[&path].list.len();
    let open = |url: &str, front| {
        let url = url.to_owned();
        tx.send(Told::Chosen(Choice::Open { url, front })).unwrap();
    };
    open("ruca-file://workspace/a.html", true);
    h.run_steps(2);
    assert_eq!(h.state().benches[&path].list.len(), count);
    open("https://other.example/link", false);
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), count + 1);
    assert!(matches!(tabs.front(), Some(Tab::BrowserPage(id)) if *id == original));
    let Tab::BrowserPage(behind) = tabs.list[tabs.front + 1] else {
        panic!("expected a browser beside its origin")
    };
    let saved = |h: &Window, id| {
        let pages = &h.state().benches[&path].browser_pages;
        pages.saved_address(id).map(str::to_owned)
    };
    assert_eq!(
        saved(&h, behind).as_deref(),
        Some("https://other.example/link")
    );
    for (choice, command) in [
        (
            Choice::Copy("https://a.example/".into(), "link address"),
            CopyText("https://a.example/".into()),
        ),
        (
            Choice::External("https://b.example/".into()),
            OpenUrl(egui::OpenUrl::new_tab("https://b.example/")),
        ),
    ] {
        tx.send(Told::Chosen(choice)).unwrap();
        h.step();
        assert!(h.output().platform_output.commands.contains(&command));
    }
    open("https://search.example/?q=a", true);
    h.run_steps(3);
    let Some(Tab::BrowserPage(front)) = h.state().front_tab() else {
        panic!("expected the search in front")
    };
    assert_eq!(
        saved(&h, *front).as_deref(),
        Some("https://search.example/?q=a")
    );
    Ok(())
}

#[test]
fn a_link_opened_behind_a_page_keeps_it_beside_the_front_tab() -> io::Result<()> {
    use page_menu::Choice;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, original, tx) = page(&mut h, "https://example.org/home");
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.show_beside(tabs.front);
    let front = tabs.front().unwrap().key();
    h.run_steps(3);
    let count = h.state().benches[&path].list.len();
    let url = "https://other.example/link".to_owned();
    tx.send(Told::Chosen(Choice::Open { url, front: false }))
        .unwrap();
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), count + 1);
    assert_eq!(tabs.front().unwrap().key(), front);
    let beside = tabs.beside().map(|at| &tabs.list[at]);
    assert!(matches!(beside, Some(Tab::BrowserPage(id)) if *id == original));
    Ok(())
}

#[test]
fn local_hidden_and_moved_views_cannot_request_a_new_tab_or_steal_find() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("readme.html");
    std::fs::write(&source, "<p>page</p>")?;
    let ctx = egui::Context::default();
    let mut b = Browser::default();
    b.open_file(root.path(), &source, &ctx)?;
    b.page.owner = Some(root.path().to_owned());
    b.page.shown = Some(egui::Rect::EVERYTHING);
    let (tx, rx) = mpsc::channel();
    b.page.told = Some(rx);
    let request = || {
        tx.send(Told::Window("https://example.org/".into()))
            .unwrap()
    };
    request();
    tx.send(Told::Finished("https://other.example/".into()))
        .unwrap();
    assert_eq!(b.receive(&ctx, Some(root.path())), (false, None));
    assert!(b.saved_address().is_none());
    assert_eq!(b.address(), Some("ruca-file://workspace/readme.html"));
    b.local_root = None;
    b.restore("https://example.org/");
    request();
    tx.send(Told::Shortcut(Action::Find)).unwrap();
    assert_eq!(b.receive(&ctx, Some(Path::new("other"))), (false, None));
    assert!(!b.find.open);
    b.page.shown = None;
    request();
    assert_eq!(b.receive(&ctx, Some(root.path())), (false, None));
    Ok(())
}

#[test]
fn find_address_and_page_zoom_are_scoped_to_one_browser_and_keep_unicode_drafts() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, _tx) = page(&mut h, "https://example.org/docs");
    let initial = h.state().right_sidebar_open;
    let scale = h.ctx.zoom_factor();
    press(&mut h, Modifiers::COMMAND, Key::L);
    let input = browser(&h, &path, id).address_input.unwrap();
    assert!(h.ctx.memory(|m| m.has_focus(input)));
    assert_eq!(h.state().right_sidebar_open, initial);
    h.input_mut().events.push(Event::Text("미제출".into()));
    h.run_steps(3);
    assert_eq!(browser(&h, &path, id).url, "미제출");
    let before = browser(&h, &path, id).page.place.unwrap();
    press(&mut h, Modifiers::COMMAND, Key::F);
    let find = input.with("page-find");
    assert!(h.ctx.memory(|m| m.has_focus(find)));
    assert!(browser(&h, &path, id).page.place.unwrap().top() > before.top());
    h.input_mut().events.push(Event::Text("검색".into()));
    h.run_steps(3);
    press(&mut h, Modifiers::NONE, Key::Enter);
    press(&mut h, Modifiers::SHIFT, Key::Enter);
    assert!(h.ctx.memory(|m| m.has_focus(find)));
    h.get_by_label("Previous match");
    h.get_by_label("Next match");
    h.get_by_label("Match case");
    press(&mut h, Modifiers::COMMAND, Key::Equals);
    assert_eq!(h.ctx.zoom_factor(), scale);
    assert_eq!(browser(&h, &path, id).zoom(&h.ctx), 1.1);
    press(&mut h, Modifiers::COMMAND, Key::Num0);
    assert_eq!(browser(&h, &path, id).zoom(&h.ctx), 1.);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("Close Find").is_none());
    assert_eq!(browser(&h, &path, id).url, "미제출");
    press(&mut h, Modifiers::COMMAND, Key::F);
    assert!(
        h.get_all_by_role(egui::accesskit::Role::TextInput)
            .any(|field| field.value().as_deref() == Some("검색"))
    );
    h.get_by_label("Close Find").click();
    h.run_steps(3);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(Tab::Chat);
    h.run_steps(3);
    press(&mut h, Modifiers::COMMAND, Key::L);
    assert_ne!(h.state().right_sidebar_open, initial);
    assert!(!browser(&h, &path, id).find.open);
    Ok(())
}

#[test]
fn ime_commits_cannot_advance_or_close_find_and_repeated_find_reselects_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/");
    tx.send(Told::Shortcut(Action::Find)).unwrap();
    h.run_steps(3);
    let field = browser(&h, &path, id)
        .address_input
        .unwrap()
        .with("page-find");
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    h.input_mut().events.push(Event::Ime(ImeEvent::Enabled));
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Preedit("ㅎ".into())));
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    h.input_mut().events.push(Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(2);
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    assert_eq!(
        browser(&h, &path, id).address(),
        Some("https://example.org/")
    );
    press(&mut h, Modifiers::COMMAND, Key::F);
    h.input_mut().events.push(Event::Text("새".into()));
    h.run_steps(3);
    assert!(
        h.get_all_by_role(egui::accesskit::Role::TextInput)
            .any(|f| f.value().as_deref() == Some("새"))
    );
    tx.send(Told::Shortcut(Action::CloseFind)).unwrap();
    h.run_steps(2);
    assert!(!browser(&h, &path, id).find.open);
    Ok(())
}

#[test]
fn explicit_keybindings_and_an_open_dialog_override_browser_chords() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (_, _, tx) = page(&mut h, "https://example.org/");
    let initial = h.state().right_sidebar_open;
    let command = Command::ToggleSidebar;
    let chord = shortcuts::Chord::of(command, Modifiers::COMMAND, Key::L).unwrap();
    let bindings = &mut h.state_mut().settings.shortcuts;
    bindings.insert(shortcuts::name(command), chord.into());
    bindings.insert(
        shortcuts::name(Command::ToggleRightSidebar),
        shortcuts::Bound::Many(vec![]),
    );
    let left = h.state().sidebar_open;
    press(&mut h, Modifiers::COMMAND, Key::L);
    assert_ne!(h.state().sidebar_open, left);
    assert_eq!(h.state().right_sidebar_open, initial);
    h.state_mut().palette = Some(String::new());
    let before = h.state().benches[h.state().workspace.as_ref().unwrap()]
        .list
        .len();
    tx.send(Told::Shortcut(Action::Find)).unwrap();
    tx.send(Told::Window("https://example.org/popup".into()))
        .unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Close Find").is_none());
    assert_eq!(
        h.state().benches[h.state().workspace.as_ref().unwrap()]
            .list
            .len(),
        before
    );
    Ok(())
}

#[test]
fn a_failed_page_retries_the_attempted_address_and_replaces_a_dead_view() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/original");
    tx.send(Told::Provisional(
        Some("https://example.org/next".into()),
        false,
    ))
    .unwrap();
    tx.send(Told::Failed {
        url: Some("https://example.org/next".into()),
        domain: "NSURLErrorDomain".into(),
        code: -1003,
        shown: None,
    })
    .unwrap();
    h.run_steps(3);
    h.get_by_label("The server name could not be resolved.");
    h.get_by_label("Retry").click();
    h.run_steps(3);
    let b = browser(&h, &path, id);
    assert!(b.failure.is_none());
    assert_eq!(
        b.page.wanted.as_ref().map(Url::as_str),
        Some("https://example.org/next")
    );
    tx.send(Told::Crashed).unwrap();
    h.run_steps(3);
    h.get_by_label("The page process stopped unexpectedly.");
    assert!(browser(&h, &path, id).page.told.is_none());
    press(&mut h, Modifiers::COMMAND, Key::R);
    assert!(browser(&h, &path, id).failure.is_none());
    assert_eq!(
        browser(&h, &path, id).page.wanted.as_ref().map(Url::as_str),
        Some("https://example.org/next")
    );
    Ok(())
}

#[test]
fn narrow_find_bar_reserves_native_bounds_and_a_browser_menu_can_open_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/");
    h.get_by_label("Browser menu").click();
    h.run_steps(3);
    h.get_by_label_contains("Find in page…").click();
    h.run_steps(3);
    let find = h
        .get_by_role_and_label(egui::accesskit::Role::TextInput, "Find in page")
        .rect();
    let page = browser(&h, &path, id).page.place.unwrap();
    assert!(find.bottom() <= page.top());
    assert!(page.width() > 0. && page.height() > 0.);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.move_to_group(tabs.front, true, false, false);
    h.set_size(egui::vec2(960., 680.));
    h.run_steps(3);
    let field = h
        .get_by_role_and_label(egui::accesskit::Role::TextInput, "Find in page")
        .rect();
    let close = h.get_by_label("Close Find").rect();
    let place = browser(&h, &path, id).page.place.unwrap();
    assert!(close.left() > field.right());
    assert!(close.right() <= place.right() + 1., "{close:?} {place:?}");
    tx.send(Told::Provisional(
        Some("https://example.org/next".into()),
        false,
    ))
    .unwrap();
    h.run_steps(3);
    let loading = browser(&h, &path, id).page.place.unwrap();
    h.get_by_label("Stop");
    assert!(loading.top() > place.top());
    tx.send(Told::Failed {
        domain: "NSURLErrorDomain".into(),
        code: -999,
        url: None,
        shown: None,
    })
    .unwrap();
    h.run_steps(3);
    assert!(!browser(&h, &path, id).loading);
    assert!(browser(&h, &path, id).failure.is_none());
    Ok(())
}

#[test]
fn the_keys_go_back_to_a_page_once_nothing_covers_it_or_has_them() {
    let ctx = egui::Context::default();
    let field = egui::Id::new("field");
    let shown = Some(egui::Rect::EVERYTHING);
    let covered = || Page {
        keys: true,
        ..Page::default()
    };
    // While it is covered, in the frame it comes back, and in the one after.
    let mut page = covered();
    assert!(!page.gets_keys(&ctx, true, false));
    page.shown = shown;
    assert!(!page.gets_keys(&ctx, true, false));
    assert!(page.gets_keys(&ctx, true, true));
    assert!(!page.gets_keys(&ctx, true, true));
    // What the user chose in the menu has the keyboard.
    let mut page = covered();
    page.shown = shown;
    ctx.memory_mut(|m| m.request_focus(field));
    assert!(!page.gets_keys(&ctx, true, true));
    ctx.memory_mut(|m| m.surrender_focus(field));
    assert!(!page.gets_keys(&ctx, true, true));
    // The user went to another tab and came back.
    let mut page = covered();
    assert!(!page.gets_keys(&ctx, false, false));
    page.shown = shown;
    assert!(!page.gets_keys(&ctx, true, true));
}
