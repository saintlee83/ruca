#[cfg(target_os = "macos")]
use super::super::Told;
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
    // Its search field takes the keyboard first.
    h.run_steps(2);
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

/// A new tab at the home page, whose address is selected, and what its page tells.
#[cfg(target_os = "macos")]
fn opened(h: &mut Harness<'static, Desktop>) -> (Uuid, std::sync::mpsc::Sender<Told>) {
    let path = h.state().workspace.clone().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let tab = tabs.new_browser(HOME);
    let Tab::BrowserPage(id) = tab else {
        panic!("expected the home page")
    };
    tabs.reveal(tab);
    h.run_steps(3);
    let page = &mut browser(h, id).page;
    page.wanted = None;
    page.told = Some(rx);
    page.shown = page.place;
    assert!(focused(h));
    (id, tx)
}

#[cfg(target_os = "macos")]
fn browser<'a>(h: &'a mut Harness<'static, Desktop>, id: Uuid) -> &'a mut Browser {
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.browser_pages.open(id)
}

#[cfg(target_os = "macos")]
fn focused(h: &Harness<'static, Desktop>) -> bool {
    let field = front(h.state()).address_input.unwrap();
    h.ctx.memory(|m| m.has_focus(field))
}

#[cfg(target_os = "macos")]
#[test]
fn a_selected_home_page_address_follows_a_redirect_and_typed_words_stay() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (_, tx) = opened(&mut h);
    let go = |h: &mut Harness<'static, Desktop>, to: &str| {
        tx.send(Told::Started(format!("{HOME}{to}"))).unwrap();
        h.run_steps(3);
    };
    go(&mut h, "login");
    assert_eq!(front(h.state()).url, "http://localhost:3000/login");
    assert!(focused(&h));
    // All of it is still selected.
    let text = egui::Event::Text("other".into());
    h.input_mut().events.push(text);
    h.run_steps(2);
    assert_eq!(front(h.state()).url, "other");
    go(&mut h, "more");
    assert_eq!(front(h.state()).url, "other");

    // A part that is marked to be copied stays, and so does the mark.
    let (_, tx) = opened(&mut h);
    let field = front(h.state()).address_input.unwrap();
    super::super::suggest::select(&h.ctx, field, 7, HOME);
    let marked = |h: &Harness<'static, Desktop>| {
        let state = TextEdit::load_state(&h.ctx, field).unwrap();
        state
            .cursor
            .char_range()
            .map(|range| range.as_sorted_char_range())
    };
    let mark = marked(&h);
    tx.send(Told::Started("http://localhost:3000/login".into()))
        .unwrap();
    h.run_steps(3);
    assert_eq!(front(h.state()).url, HOME);
    assert_eq!(marked(&h), mark);
    assert_eq!(
        front(h.state()).address(),
        Some("http://localhost:3000/login")
    );
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn hangul_typed_at_once_replaces_the_home_page_s_address_while_the_page_comes() -> io::Result<()> {
    use egui::{Event::Ime, ImeEvent};
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (_, tx) = opened(&mut h);
    h.input_mut().events.push(Ime(ImeEvent::Enabled));
    h.step();
    tx.send(Told::Started("http://localhost:3000/login".into()))
        .unwrap();
    h.input_mut()
        .events
        .push(Ime(ImeEvent::Preedit("ㅎ".into())));
    h.run_steps(2);
    tx.send(Told::Finished("http://localhost:3000/login".into()))
        .unwrap();
    h.input_mut()
        .events
        .push(Ime(ImeEvent::Preedit("하".into())));
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Ime(ImeEvent::Commit("한".into())));
    h.run_steps(2);
    assert_eq!(front(h.state()).url, "한");
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_home_page_opens_once_its_server_runs_unless_the_user_types() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    for typing in [false, true] {
        let (id, tx) = opened(&mut h);
        tx.send(Told::Failed {
            url: Some(HOME.into()),
            domain: "NSURLErrorDomain".into(),
            code: -1004,
            shown: None,
        })
        .unwrap();
        if typing {
            let text = egui::Event::Text("other".into());
            h.input_mut().events.push(text);
        }
        h.run_steps(3);
        h.get_by_label("Waiting for this workspace’s server on port 3000…");
        assert!(focused(&h));
        let browser = browser(&mut h, id);
        browser.servers = vec![3000];
        browser.servers_updated(&ctx, Some(std::time::Instant::now()));
        assert_eq!(browser.page.wanted.is_none(), typing);
    }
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
