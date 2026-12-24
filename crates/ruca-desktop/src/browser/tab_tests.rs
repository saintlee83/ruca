use super::*;
use crate::{Desktop, Tab, shortcuts::Command, tests::window};
use egui_kittest::kittest::Queryable;

fn front_id(app: &Desktop) -> Uuid {
    let Some(Tab::BrowserPage(id)) = app.front_tab() else {
        panic!("expected a user-created browser tab")
    };
    *id
}

#[test]
fn the_menu_and_shortcut_open_fresh_focused_browsers() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut harness = window(root.path())?;
    let workspace = harness.state().workspace.clone().unwrap();
    harness
        .state_mut()
        .browser
        .restore("https://links.example/");

    harness.get_by_label("New tab").click();
    harness.run_steps(2);
    harness.get_by_label("New Browser Tab").click();
    harness.run_steps(3);
    let first = front_id(harness.state());
    harness
        .input_mut()
        .events
        .push(egui::Event::Text("first draft".into()));
    harness.run_steps(2);
    assert_eq!(
        harness.state().benches[&workspace].browser_pages.open[&first].url,
        "first draft"
    );

    harness.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::B,
    );
    harness.run_steps(3);
    let second = front_id(harness.state());
    assert_ne!(first, second);
    harness
        .input_mut()
        .events
        .push(egui::Event::Text("second draft".into()));
    harness.run_steps(2);
    let app = harness.state();
    let tabs = &app.benches[&workspace];
    assert_eq!(tabs.browser_pages.open[&first].url, "first draft");
    assert_eq!(tabs.browser_pages.open[&second].url, "second draft");
    assert_eq!(app.browser.address(), Some("https://links.example/"));
    assert!(tabs.list.iter().any(|tab| matches!(tab, Tab::Chat)));
    assert!(
        !app.snapshot(&harness.ctx).workspaces[workspace.to_str().unwrap()]
            .tabs
            .iter()
            .any(|tab| matches!(tab, crate::state::SavedTab::BrowserPage(_, Some(_))))
    );

    let ctx = harness.ctx.clone();
    harness.state_mut().run_command(&ctx, Command::NextSameType);
    assert!(matches!(harness.state().front_tab(), Some(Tab::Browser)));
    harness.state_mut().run_command(&ctx, Command::NextSameType);
    assert_eq!(front_id(harness.state()), first);
    harness.run_steps(2);
    assert_eq!(
        harness.state().benches[&workspace].browser_pages.open[&first].url,
        "first draft"
    );
    Ok(())
}

#[test]
fn browser_groups_show_distinct_pages_and_restore_their_ids_and_addresses() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut harness = window(root.path())?;
    let workspace = harness.state().workspace.clone().unwrap();
    let one = "https://first.example/a";
    let two = "http://localhost:3001/b";
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    let tabs = harness.state_mut().benches.get_mut(&workspace).unwrap();
    for (id, url) in [(first, one), (second, two)] {
        tabs.reveal(Tab::BrowserPage(id));
        tabs.browser_pages.open(id).restore(url);
    }
    tabs.move_to_group(tabs.front, true, false, false);
    tabs.reveal(Tab::BrowserPage(first));
    assert_eq!(tabs.browser_pages.open.len(), 2);
    assert_eq!(
        tabs.list
            .iter()
            .filter(|t| matches!(t, Tab::BrowserPage(_)))
            .count(),
        2
    );
    harness.run_steps(3);
    let fields: Vec<_> = harness
        .get_all_by_role(egui::accesskit::Role::TextInput)
        .filter_map(|field| field.value().map(|value| (value.to_owned(), field.rect())))
        .collect();
    let rect = |url: &str| fields.iter().find(|(value, _)| value == url).unwrap().1;
    assert!(rect(one).right() < rect(two).left());
    harness.get_by_label("first.example");
    harness.get_by_label("localhost:3001");

    let saved = harness.state().snapshot(&harness.ctx);
    let store = harness.state().store.clone();
    saved.store(store.profile_dir())?;
    let restored = Desktop::new(store)?;
    let tabs = &restored.benches[&workspace];
    assert_eq!(front_id(&restored), first);
    let (left, right) = tabs.group_fronts().unwrap();
    assert!(matches!(tabs.list[left], Tab::BrowserPage(id) if id == first));
    assert!(matches!(tabs.list[right], Tab::BrowserPage(id) if id == second));
    assert_eq!(tabs.browser_pages.saved_address(first), Some(one));
    assert_eq!(tabs.browser_pages.saved_address(second), Some(two));
    assert!(tabs.list.iter().any(|tab| matches!(tab, Tab::Browser)));

    harness.get_by_label("Close first.example").click();
    harness.run_steps(3);
    let pages = &harness.state().benches[&workspace].browser_pages;
    assert!(!pages.open.contains_key(&first));
    assert_eq!(pages.open[&second].address(), Some(two));
    harness.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::T,
    );
    harness.run_steps(3);
    assert_eq!(front_id(harness.state()), first);
    let pages = &harness.state().benches[&workspace].browser_pages;
    assert_eq!(pages.open[&first].address(), Some(one));
    assert_eq!(pages.open[&second].address(), Some(two));

    // Creating one more from the right group keeps the left page visible.
    harness.get_by_label("localhost:3001").click();
    harness.run_steps(2);
    harness.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::B,
    );
    harness.run_steps(3);
    let app = harness.state();
    let tabs = &app.benches[&workspace];
    let (left, right) = tabs.group_fronts().unwrap();
    assert!(matches!(tabs.list[left], Tab::BrowserPage(id) if id == first));
    assert_eq!(tabs.front, right);
    assert!(![first, second].contains(&front_id(app)));
    Ok(())
}

#[test]
fn restoring_a_browser_rejects_local_grants_and_duplicate_id_aliasing() {
    let mut pages = Pages::default();
    let id = Uuid::new_v4();
    pages.restore(id, Some("https://first.example/"));
    let other = pages.restore(id, Some("https://second.example/"));
    assert_ne!(id, other);
    assert_eq!(pages.saved_address(id), Some("https://first.example/"));
    assert_eq!(pages.saved_address(other), Some("https://second.example/"));
    for invalid in [
        "ruca-file://workspace/page.html",
        "file:///tmp/page",
        "https://user:pass@example.org/",
    ] {
        let page = pages.restore(Uuid::new_v4(), Some(invalid));
        assert!(pages.saved_address(page).is_none());
        assert!(pages.open[&page].local_root.is_none());
    }
    pages.open(id).url = "https://unsubmitted.example/".into();
    pages.close(id);
    assert_eq!(pages.open(id).url, "https://first.example/");
}

// Only the embedded browser can submit real addresses in a windowless harness.
// Platforms using a child window would start a process.
#[cfg(target_os = "macos")]
#[test]
fn plus_urls_and_searches_queue_separate_pages_without_replacing_a_local_link() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut harness = window(root.path())?;
    let workspace = harness.state().workspace.clone().unwrap();
    let file = workspace.join("index.html");
    std::fs::write(&file, "<p>local</p>")?;
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .browser
        .open_file(&workspace, &file, &ctx)?;
    harness.state_mut().settings.search_engine = "duckduckgo".into();
    harness.run_steps(3);
    for (input, wanted) in [
        ("localhost:8080/page", "http://localhost:8080/page"),
        ("one & two", "https://duckduckgo.com/?q=one+%26+two"),
    ] {
        harness.get_by_label("New tab").click();
        harness.run_steps(3);
        harness
            .input_mut()
            .events
            .push(egui::Event::Text(input.into()));
        harness.run_steps(2);
        // An unqualified address may be a local file. Wait until the menu
        // offers network navigation before submitting that selected result.
        for _ in 0..150 {
            if harness
                .state()
                .plus_files
                .as_ref()
                .is_some_and(|f| !f.loading())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            harness.step();
        }
        assert!(
            harness
                .state()
                .plus_files
                .as_ref()
                .is_some_and(|f| !f.loading())
        );
        harness.key_press(egui::Key::Enter);
        harness.run_steps(3);
        let app = harness.state();
        let page = &app.benches[&workspace].browser_pages.open[&front_id(app)];
        assert_eq!(page.page.wanted.as_ref().map(Url::as_str), Some(wanted));
        assert!(page.local_root.is_none());
        assert_eq!(
            app.browser.address(),
            Some("ruca-file://workspace/index.html")
        );
        assert!(app.browser.saved_address().is_none());
        assert!(app.browser.local_root.is_some());
    }
    assert_eq!(
        harness.state().benches[&workspace].browser_pages.open.len(),
        2
    );
    let pages: Vec<_> = harness.state().benches[&workspace]
        .list
        .iter()
        .enumerate()
        .filter_map(|(index, tab)| matches!(tab, Tab::BrowserPage(_)).then_some(index))
        .collect();
    assert_eq!(pages.len(), 2);
    for index in pages.into_iter().rev() {
        harness.state_mut().close_or_ask(&workspace, index);
        harness.run_steps(2);
    }
    assert!(
        harness.state().benches[&workspace]
            .list
            .iter()
            .any(|tab| matches!(tab, Tab::Browser))
    );
    assert!(
        harness.state().benches[&workspace]
            .browser_pages
            .open
            .is_empty()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn browser_settings_returns_to_the_tab_that_opened_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut harness = window(root.path())?;
    let workspace = harness.state().workspace.clone().unwrap();
    for tab in [Tab::Browser, Tab::new_browser()] {
        let key = tab.key();
        let tabs = harness.state_mut().benches.get_mut(&workspace).unwrap();
        tabs.reveal(tab);
        let before = tabs.list.len();
        harness.run_steps(3);
        harness.get_by_label("Browser menu").click();
        harness.run_steps(2);
        harness.get_by_label("Browser Settings…").click();
        harness.run_steps(3);
        assert_eq!(harness.state().page, crate::Page::Settings);
        harness.get_by_label("Back to app").click();
        harness.run_steps(3);
        assert_eq!(harness.state().page, crate::Page::Workbench);
        assert_eq!(harness.state().front_tab().unwrap().key(), key);
        assert_eq!(harness.state().benches[&workspace].list.len(), before);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn the_closed_link_tab_loads_its_web_address_again_and_gives_up_a_preview() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("page.html");
    std::fs::write(&file, "<p>page</p>")?;
    let ctx = egui::Context::default();
    let mut browser = Browser::default();
    let url = "https://links.example/a";
    browser.restore(url);
    // Its page was loaded before the tab closed. `embed` ends a closed tab on every frame.
    browser.page.wanted = None;
    browser.end();
    browser.end();
    assert_eq!(browser.page.wanted.as_ref().map(Url::as_str), Some(url));
    browser.open_file(root.path(), &file, &ctx)?;
    assert!(browser.wants_front());
    browser.end();
    assert!(browser.address().is_none() && browser.local_root.is_none());
    assert!(browser.url.is_empty() && browser.page.wanted.is_none());
    Ok(())
}
