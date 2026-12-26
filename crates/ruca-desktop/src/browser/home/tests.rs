use super::*;
use crate::{Desktop, Store, settings::Pane, shortcuts::Command, tests::window};
use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use std::io;
use url::Url;

const HOME: &str = "http://localhost:3000/";
const REFUSED: &str = "Not saved. Enter a web address, without a user name or password in it.";

fn front(app: &Desktop) -> &Browser {
    let tabs = &app.benches[app.workspace.as_ref().unwrap()];
    match tabs.front() {
        Some(Tab::BrowserPage(id)) => &tabs.browser_pages.open[id],
        _ => panic!("expected a browser tab"),
    }
}

/// At the page, or, where it opens in a window of its own, one Enter away from it.
fn at_home(browser: &Browser) -> bool {
    let address = cfg!(target_os = "macos").then_some(HOME);
    browser.url == HOME && browser.address() == address && browser.windows.is_empty()
}

fn blank(browser: &Browser) -> bool {
    browser.url.is_empty() && browser.address().is_none()
}

#[test]
fn only_what_the_address_bar_opens_is_a_home_page() {
    for (typed, page) in [
        ("localhost:3000", HOME),
        (" example.org/start ", "https://example.org/start"),
        ("https://example.org/a?b=c#d", "https://example.org/a?b=c#d"),
    ] {
        assert_eq!(named_address(typed).as_ref().map(Url::as_str), Some(page));
        assert!(matches!(
            Tabs::default().new_browser(typed),
            Tab::BrowserPage(_)
        ));
    }
    for bad in [
        "",
        "  ",
        "my start page",
        "start",
        "file:///etc/hosts",
        "javascript:alert(1)",
        "data:text/html,hello",
        "about:blank",
        "ruca-file://workspace/a.html",
        "https://user:secret@example.org/",
        "https://user@example.org/",
        "ftp://example.org/",
    ] {
        assert_eq!(named_address(bad), None, "{bad}");
        // Also when it was put into the profile by hand.
        let mut tabs = Tabs::default();
        let tab = tabs.new_browser(bad);
        assert!(tabs.browser_pages.open.is_empty(), "{bad} {}", tab.key());
    }
}

#[test]
fn every_new_tab_starts_at_the_home_page_and_a_tab_with_a_past_does_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().settings.browser_home_page = HOME.into();
    let ctx = h.ctx.clone();
    h.get_by_label("New tab").click();
    h.run_steps(2);
    h.get_by_label("New Browser Tab").click();
    h.run_steps(3);
    assert!(at_home(front(h.state())));
    // The page of a workspace without tabs.
    h.state_mut().benches.get_mut(&path).unwrap().list.clear();
    h.state_mut().landing_query = "Browser".into();
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(at_home(front(h.state())));
    for command in [Command::NewBrowser, Command::NewBrowserSplitRight] {
        h.state_mut().run_command(&ctx, command);
        h.run_steps(3);
        assert!(at_home(front(h.state())), "{command:?}");
    }
    // Typing replaces the address, as in an empty tab.
    let text = egui::Event::Text("elsewhere".into());
    h.input_mut().events.push(text);
    h.run_steps(2);
    assert_eq!(front(h.state()).url, "elsewhere");

    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let empty = tabs.browser_pages.restore(Uuid::new_v4(), None);
    tabs.reveal(Tab::BrowserPage(empty));
    h.run_steps(3);
    assert!(blank(front(h.state())));
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let key = Tab::BrowserPage(empty).key();
    tabs.duplicate_browser(&key, &Browser::default());
    h.run_steps(3);
    assert!(blank(front(h.state())));
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let link = tabs
        .browser_pages
        .restore(Uuid::new_v4(), Some("https://example.org/link"));
    tabs.reveal(Tab::BrowserPage(link));
    h.run_steps(3);
    assert_eq!(front(h.state()).url, "https://example.org/link");

    h.state_mut().settings.browser_home_page.clear();
    h.state_mut().run_command(&ctx, Command::NewBrowser);
    h.run_steps(3);
    assert!(blank(front(h.state())));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_selected_home_page_address_follows_a_redirect_and_typed_words_stay() -> io::Result<()> {
    use super::super::Told;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let tab = tabs.new_browser(HOME);
    let Tab::BrowserPage(id) = tab else {
        panic!("expected the home page")
    };
    tabs.reveal(tab);
    h.run_steps(3);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let page = &mut tabs.browser_pages.open(id).page;
    page.wanted = None;
    page.told = Some(rx);
    page.shown = page.place;
    let field = front(h.state()).address_input.unwrap();
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    tx.send(Told::Started("http://localhost:3000/login".into()))
        .unwrap();
    h.run_steps(3);
    assert_eq!(front(h.state()).url, "http://localhost:3000/login");
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    // All of it is still selected.
    let text = egui::Event::Text("other".into());
    h.input_mut().events.push(text);
    h.run_steps(2);
    assert_eq!(front(h.state()).url, "other");
    tx.send(Told::Started("http://localhost:3000/more".into()))
        .unwrap();
    h.run_steps(3);
    assert_eq!(front(h.state()).url, "other");
    Ok(())
}

fn general(root: &std::path::Path) -> io::Result<Harness<'static, Desktop>> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 650.))
        .build_state(
            |ctx, app: &mut Desktop| app.show(ctx),
            Desktop::new(Store::new(root.join("profile")))?,
        );
    crate::configure_style(&h.ctx);
    let ctx = h.ctx.clone();
    h.state_mut().open_setting(&ctx, Pane::General, LABEL);
    h.run_steps(5);
    Ok(h)
}

#[test]
fn the_setting_keeps_a_usable_page_and_says_what_it_refuses() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = general(root.path())?;
    let enter = |h: &mut Harness<'static, Desktop>, text: &str| {
        h.get_by_role_and_label(Role::TextInput, LABEL).focus();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        h.run_steps(1);
        let typed = if text.is_empty() {
            h.key_press(Key::Backspace);
            None
        } else {
            Some(egui::Event::Text(text.into()))
        };
        h.input_mut().events.extend(typed);
        h.run_steps(2);
    };
    let page = |h: &Harness<'static, Desktop>| h.state().settings.browser_home_page.clone();
    assert_eq!(page(&h), "");
    enter(&mut h, "localhost:3000");
    assert_eq!(page(&h), "");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(page(&h), HOME);
    let field = h.get_by_role_and_label(Role::TextInput, LABEL);
    assert_eq!(field.value().as_deref(), Some(HOME));

    for bad in [
        "https://user:secret@example.org/",
        "javascript:alert(1)",
        "words",
    ] {
        enter(&mut h, bad);
        h.get_by_label("Save").click();
        h.run_steps(3);
        h.get_by_label(REFUSED);
        assert_eq!(page(&h), HOME);
    }
    enter(&mut h, "");
    assert!(h.query_by_label(REFUSED).is_none());
    h.get_by_label("Save").click();
    h.run_steps(3);
    assert_eq!(page(&h), "");
    assert!(h.query_by_label(REFUSED).is_none());

    // A profile that something else wrote.
    h.state_mut().settings.browser_home_page = "file:///etc/hosts".into();
    h.run_steps(3);
    h.get_by_label_contains("Ruca does not open this address");
    Ok(())
}

#[test]
fn the_browser_leads_to_its_settings() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::NewBrowser);
    h.run_steps(3);
    if cfg!(target_os = "macos") {
        h.get_by_label("Browser menu").click();
        h.run_steps(3);
    }
    h.get_by_label("Browser Settings…").click();
    h.run_steps(5);
    assert!(h.state().page == crate::Page::Settings);
    assert!(h.state().settings_pane == Pane::General);
    h.get_by_role_and_label(Role::TextInput, LABEL);
    Ok(())
}
