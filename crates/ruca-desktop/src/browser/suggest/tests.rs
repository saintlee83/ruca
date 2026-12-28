use super::*;
use crate::{controls::spoken::tests::heard, tests::window};
use egui::{ImeEvent, PointerButton};
use egui_kittest::{Harness, kittest::Queryable};
use std::{io, path::PathBuf, time::Duration};
use unicode_normalization::UnicodeNormalization;

type Window = Harness<'static, Desktop>;

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn visit(address: &str, title: &str, count: u32, hours: u64, now: Instant) -> Visit {
    Visit {
        count,
        at: Some(now - Duration::from_secs(hours * 3600)),
        ..Visit::new(url(address), title)
    }
}

fn lines(rows: &[Row]) -> Vec<(&str, &str)> {
    rows.iter().map(|row| (&*row.title, &*row.detail)).collect()
}

/// A window with a browser tab at `address` in front, and the keyboard in its address bar.
fn browser(root: &Path, address: &str) -> io::Result<(Window, PathBuf, Uuid)> {
    let mut h = window(root)?;
    let path = h.state().workspace.clone().unwrap();
    let id = another(&mut h, &path, address);
    h.run_steps(3);
    page(&mut h, &path, id).focus_address = true;
    h.run_steps(2);
    Ok((h, path, id))
}

fn another(h: &mut Window, path: &Path, address: &str) -> Uuid {
    let tabs = h.state_mut().benches.get_mut(path).unwrap();
    let id = tabs.browser_pages.restore(Uuid::new_v4(), Some(address));
    tabs.reveal(Tab::BrowserPage(id));
    id
}

fn page<'a>(h: &'a mut Window, path: &Path, id: Uuid) -> &'a mut Browser {
    h.state_mut()
        .benches
        .get_mut(path)
        .unwrap()
        .browser_pages
        .open(id)
}

fn shown(h: &Window, path: &Path, id: Uuid) -> String {
    h.state().benches[path].browser_pages.open[&id].url.clone()
}

fn focused(h: &Window, path: &Path, id: Uuid) -> bool {
    let field = h.state().benches[path].browser_pages.open[&id].address_input;
    h.ctx.memory(|m| m.focused()) == field
}

fn write(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(3);
}

fn paste(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Paste(text.into()));
    h.run_steps(3);
}

fn press(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

#[test]
fn a_site_comes_before_a_title_and_a_path_and_often_or_lately_seen_pages_first() {
    let now = Instant::now() + Duration::from_secs(200 * 3600);
    let visits = [
        visit("https://example.org/docs-of-a", "", 50, 0, now),
        visit("https://blog.example/", "All the docs", 50, 0, now),
        visit("https://my-docs.example/", "", 50, 0, now),
        visit("https://docs.example/rare", "", 1, 90, now),
        visit("https://www.docs.example/often", "", 9, 90, now),
        visit("https://docs.example/today", "", 1, 2, now),
    ];
    let (found, _) = rows("DOCS", "google", &visits, &[], &[], false, now);
    let order: Vec<_> = found[1..].iter().map(|row| row.url.as_str()).collect();
    assert_eq!(
        order,
        [
            "https://docs.example/today",
            "https://www.docs.example/often",
            "https://docs.example/rare",
            "https://my-docs.example/",
            "https://blog.example/",
            "https://example.org/docs-of-a",
        ]
    );
    // With its www., only the site that has one starts like the text.
    let (found, _) = rows("www.docs", "google", &visits, &[], &[], false, now);
    assert_eq!(found[1].url.as_str(), "https://www.docs.example/often");
    // A Korean title is found however its syllables are stored.
    let apart: String = "회의록".nfd().collect();
    assert_ne!(apart, "회의록");
    let visits = [visit("https://a.example/", &apart, 1, 0, now)];
    let (found, _) = rows("회의", "google", &visits, &[], &[], false, now);
    assert_eq!(lines(&found)[1], (&*apart, "https://a.example/"));
    // The list has room for eight.
    let many: Vec<_> = (0..1000)
        .map(|n| visit(&format!("https://site{n}.example/"), "", 1, 0, now))
        .collect();
    for text in ["", "site", "example"] {
        let (found, _) = rows(text, "google", &many, &[], &[3000], false, now);
        assert_eq!(found.len(), ROWS);
    }
}

#[test]
fn the_first_row_says_where_enter_goes_and_tabs_and_servers_follow() {
    let now = Instant::now();
    let tabs = [(url("https://open.example/a"), "browser:1".to_owned())];
    let of = |text: &str, engine: &str| rows(text, engine, &[], &tabs, &[3000], true, now).0;
    let found = of("open the door", "duckduckgo");
    assert_eq!(lines(&found), [("open the door", "DuckDuckGo Search")]);
    assert!(found[0].own);
    let found = of("open", "bing");
    assert_eq!(
        lines(&found),
        [("open", "Bing Search"), ("https://open.example/a", "")]
    );
    // Only the embedded page is in its tab.
    let tab = cfg!(target_os = "macos").then_some("browser:1");
    assert_eq!(found[1].tab.as_deref(), tab);
    let server = ("Dev server", "http://localhost:3000/");
    assert_eq!(
        lines(&of("3000", "google")),
        [("3000", "Google Search"), server]
    );
    assert_eq!(
        lines(&of("dev", "google")),
        [("dev", "Google Search"), server]
    );
    // An address that is offered already is not offered twice.
    assert_eq!(
        lines(&of("localhost:3000", "google")),
        [("localhost:3000", "")]
    );
    let open = of("open.example/a", "google");
    assert_eq!(lines(&open), [("open.example/a", "")]);
    assert_eq!(open[0].tab.as_deref(), tab);
    // Without a text the pages alone are listed.
    assert_eq!(
        lines(&of(" ", "google")),
        [server, ("https://open.example/a", "")]
    );
    // The list stays while an address is typed as far as its scheme or before its port.
    let page = ("https://open.example/a", "");
    assert_eq!(lines(&of("https:", "google")), [page, server]);
    assert_eq!(lines(&of("http:/", "google")), [server, page]);
    assert_eq!(lines(&of("example.org:", "google")), [server, page]);
    assert_eq!(lines(&of("the end:", "google")).len(), 1);
    // What Enter refuses has no row to press either.
    for text in ["javascript:alert(1)", "https://me:secret@open.example/"] {
        assert!(of(text, "google").is_empty(), "{text}");
    }
    assert!(of(&"a".repeat(LONGEST + 1), "google").is_empty());
}

#[test]
fn a_server_found_late_joins_at_the_end() {
    let now = Instant::now();
    let visits = [visit("https://my.localhost.example/", "", 1, 0, now)];
    let (rows, _) = rows("localhost", "google", &visits, &[], &[], false, now);
    let mut suggest = Suggest {
        rows,
        pick: Some(1),
        ..Suggest::default()
    };
    let before = [("localhost", ""), ("https://my.localhost.example/", "")];
    assert_eq!(lines(&suggest.rows), before);
    suggest.join("localhost", &[3000, 5173], "google");
    let after = [
        before[0],
        before[1],
        ("Dev server", "http://localhost:3000/"),
        ("Dev server", "http://localhost:5173/"),
    ];
    assert_eq!(lines(&suggest.rows), after);
    // One that stopped keeps its row, and nothing is there twice.
    suggest.join("localhost", &[5173], "google");
    assert_eq!(lines(&suggest.rows), after);
    let many: Vec<u16> = (4000..4020).collect();
    suggest.join("localhost", &many, "google");
    assert_eq!(suggest.rows.len(), ROWS);
    assert_eq!(suggest.pick, Some(1));
}

#[test]
fn no_name_password_token_or_signed_link_is_kept_of_an_address() {
    for (address, wanted) in [
        ("https://example.org/a?tab=2&page=3#top", None),
        ("https://www.google.com/search?q=token+ring", None),
        ("https://example.org/watch?v=dQw4w9WgXcQ", None),
        (
            "http://localhost:8888/tree?token=0123abcd",
            Some("http://localhost:8888/tree"),
        ),
        (
            "https://app.example/back?state=1&code=abc",
            Some("https://app.example/back"),
        ),
        (
            "https://app.example/#access_token=abc&token_type=bearer",
            Some("https://app.example/"),
        ),
        (
            "https://app.example/#/reset?token=abc",
            Some("https://app.example/"),
        ),
        (
            "https://bucket.example/f.pdf?X-Amz-Credential=me&X-Amz-Expires=60",
            Some("https://bucket.example/f.pdf"),
        ),
        (
            "https://files.example/f?sig=abc",
            Some("https://files.example/f"),
        ),
        (
            "https://a.example/?next=https%3A%2F%2Fb.example%2F%3Fapi_key%3Dabc",
            Some("https://a.example/"),
        ),
        (
            "https://a.example/?x=eyJhbGciOiJIUzI1NiJ9.e30.abc",
            Some("https://a.example/"),
        ),
        (
            "https://a.example/action?mode=resetPassword&oobCode=abc",
            Some("https://a.example/action"),
        ),
        (
            "https://a.example/join?passcode=1234",
            Some("https://a.example/join"),
        ),
        (
            "https://a.example/#/invite/550e8400-e29b-41d4-a716-446655440000",
            Some("https://a.example/"),
        ),
        ("https://a.example/docs/reset-password/overview", None),
        (
            "https://a.example/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74/edit",
            None,
        ),
    ] {
        let kept = kept(&url(address)).unwrap();
        assert_eq!(kept.as_str(), wanted.unwrap_or(address));
    }
    for address in [
        "https://me:secret@example.org/",
        "https://me@example.org/",
        "https://example.org/ghp_0123456789abcdef",
        "https://example.org/reset-password/9f86d081884c7d659a2feaa0c55ad015",
        "https://example.org/verify/eyJhbGciOiJIUzI1NiJ9.e30.abc",
        "https://example.org/page;jsessionid=0123ABCD",
        "ruca-file://workspace/index.html",
        "blob:https://example.org/1234",
        "about:blank",
        "file:///tmp/a.html",
    ] {
        assert!(kept(&url(address)).is_none(), "{address}");
    }
}

#[test]
fn pages_are_counted_once_named_by_their_title_and_forgotten_after_a_thousand() {
    let ctx = Context::default();
    let kept = |ctx: &Context| {
        ctx.data(|data| data.get_temp::<Vec<Visit>>(visits()))
            .unwrap_or_default()
    };
    remember(&ctx, &url("https://a.example/"), Some("Never shown"));
    assert!(kept(&ctx).is_empty());
    for _ in 0..2 {
        remember(&ctx, &url("https://a.example/"), None);
        remember(&ctx, &url("https://b.example/"), None);
    }
    remember(&ctx, &url("https://a.example/"), Some("A page"));
    for copied in ["https://a.example/?token=0123abcd", "a.example/?code=0123"] {
        remember(&ctx, &url("https://a.example/"), Some(copied));
    }
    remember(&ctx, &url("https://a.example/"), None);
    let pages = kept(&ctx);
    let seen: Vec<_> = pages.iter().map(|v| (&*v.title, v.count)).collect();
    assert_eq!(seen, [("", 2), ("A page", 3)]);
    for n in 0..PAGES - 1 {
        remember(&ctx, &url(&format!("https://{n}.site.example/")), None);
    }
    let pages = kept(&ctx);
    assert_eq!(pages.len(), PAGES);
    assert_eq!(pages[0].title, "A page");
    // Another window starts with none.
    assert!(kept(&Context::default()).is_empty());
}

#[test]
fn the_field_is_completed_to_a_visited_site_or_path_and_to_nothing_else() {
    let full =
        |text: &str, page: &str| completion(text, &url(page), "google").map(|(full, _)| full);
    let docs = "https://www.example.org/Docs/a?b=1";
    for (text, page, wanted) in [
        // The site alone, however deep the visited page is.
        ("exa", docs, Some("example.org")),
        ("Exa", docs, Some("Example.org")),
        ("www.e", docs, Some("www.example.org")),
        ("https://www", docs, Some("https://www.example.org")),
        ("loc", "http://localhost:3000/x", Some("localhost:3000")),
        // Past the site, the whole address, letter by letter.
        (
            "www.example.org/D",
            docs,
            Some("www.example.org/Docs/a?b=1"),
        ),
        ("www.example.org/d", docs, None),
        // `example.org/Docs` is not the page that was visited.
        ("example.org/D", docs, None),
        ("example.org ", docs, None),
        ("exa mple", docs, None),
        ("xam", docs, None),
        ("h", docs, None),
        ("예", docs, None),
        ("", docs, None),
        // Enter takes `localhost:3000` for HTTP, and a single name for a search.
        ("loc", "https://localhost:3000/", None),
        ("intra", "http://intranet/", None),
    ] {
        assert_eq!(full(text, page).as_deref(), wanted, "{text}");
    }
    let now = Instant::now();
    let visits = [
        visit("https://example.org/", "Example", 1, 0, now),
        visit("https://example.org/docs", "Docs", 9, 0, now),
    ];
    let of = |text: &str, complete| rows(text, "google", &visits, &[], &[8080], complete, now);
    let (found, completed) = of("exam", true);
    assert_eq!(completed.as_deref(), Some("example.org"));
    assert_eq!(
        lines(&found),
        [
            ("example.org", ""),
            ("Docs", "https://example.org/docs"),
            ("exam", "Google Search"),
        ]
    );
    assert_eq!(found[0].url.as_str(), "https://example.org/");
    assert!(of("exam", false).1.is_none());
    // The address of a page stays what it is, however often a longer one was visited.
    assert!(of("example.org/", true).1.is_none());
    // Words that were searched once are completed as before.
    let search = search_address("exam", "google");
    let searched = [visits[0].clone(), visit(search.as_str(), "", 1, 0, now)];
    let (_, completed) = rows("exam", "google", &searched, &[], &[], true, now);
    assert_eq!(completed.as_deref(), Some("example.org"));
    // A server that nobody opened yet is a row, and never the field's text.
    assert!(of("local", true).1.is_none());
}

#[test]
fn the_arrow_keys_fill_the_field_and_escape_closes_the_list_before_it_leaves_the_field()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
    for (address, title) in [("one", "First page"), ("two", "Second page")] {
        let address = url(&format!("https://{address}.example/a"));
        remember(&h.ctx, &address, None);
        remember(&h.ctx, &address, Some(title));
    }
    // The keyboard in the field alone covers nothing.
    assert!(h.query_by_label_contains("First page").is_none());
    write(&mut h, "page");
    h.get_by_label("page, Google Search");
    let row = "Second page, https://two.example/a";
    let list = h.get_by_label(row).rect();
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(shown(&h, &path, id), "https://two.example/a");
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(shown(&h, &path, id), "https://one.example/a");
    // A letter that comes with an arrow key belongs to the text the list was for.
    press(&mut h, Modifiers::NONE, Key::Escape);
    write(&mut h, " ");
    h.input_mut().events.push(Event::Text("t".into()));
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(shown(&h, &path, id), "page t");
    press(&mut h, Modifiers::COMMAND, Key::A);
    write(&mut h, "page");
    for _ in 0..2 {
        press(&mut h, Modifiers::NONE, Key::ArrowDown);
    }
    // Past the last row is the text again, and Up goes back.
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(shown(&h, &path, id), "page");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    assert_eq!(shown(&h, &path, id), "https://one.example/a");
    assert_eq!(h.get_by_label(row).rect(), list);
    // Home and End move in the field, and typing goes on from what it shows.
    press(&mut h, Modifiers::NONE, Key::Home);
    write(&mut h, "x");
    assert_eq!(shown(&h, &path, id), "xhttps://one.example/a");
    press(&mut h, Modifiers::COMMAND, Key::A);
    write(&mut h, "page");
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(shown(&h, &path, id), "page");
    assert!(h.query_by_label(row).is_none());
    assert!(focused(&h, &path, id));
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!focused(&h, &path, id));
    Ok(())
}

#[test]
fn down_offers_the_last_pages_without_a_text_and_typing_over_them_starts_anew() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let start = "https://start.example/";
    let (mut h, path, id) = browser(root.path(), start)?;
    remember(&h.ctx, &url("https://one.example/"), None);
    remember(&h.ctx, &url("https://two.example/"), None);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(shown(&h, &path, id), start);
    let rect = |h: &Window, label: &str| h.get_by_label(label).rect();
    let two = rect(&h, "https://two.example/");
    assert!(two.bottom() <= rect(&h, "https://one.example/").top());
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(shown(&h, &path, id), "https://two.example/");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    assert_eq!(shown(&h, &path, id), start);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("https://two.example/").is_none());
    assert_eq!(shown(&h, &path, id), start);
    Ok(())
}

#[test]
fn the_marked_suggestion_is_said_as_the_arrows_go_through_the_list() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _) = browser(root.path(), "https://start.example/")?;
    for name in ["one", "two"] {
        let address = url(&format!("https://{name}.example/a"));
        remember(&h.ctx, &address, None);
        remember(&h.ctx, &address, Some("A page"));
    }
    heard(&mut h, 4);
    h.input_mut().events.push(Event::Text("page".into()));
    assert_eq!(heard(&mut h, 8), ["page, Google Search, 1 of 3"]);
    for said in [
        "A page, https://two.example/a, 2 of 3",
        "A page, https://one.example/a, 3 of 3",
    ] {
        h.key_press(Key::ArrowDown);
        assert_eq!(heard(&mut h, 8), [said]);
    }
    Ok(())
}

#[test]
fn a_completion_gives_way_to_what_is_typed_and_does_not_return_after_a_deletion() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
    remember(&h.ctx, &url("https://example.org/docs"), None);
    // The frame that takes the letter shows the completion, so Enter never goes elsewhere.
    h.input_mut().events.push(Event::Text("e".into()));
    h.step();
    let field = egui::accesskit::Role::TextInput;
    assert!(
        h.get_all_by_role(field)
            .any(|field| field.value().as_deref() == Some("example.org"))
    );
    h.run_steps(2);
    assert_eq!(shown(&h, &path, id), "example.org");
    write(&mut h, "x");
    assert_eq!(shown(&h, &path, id), "example.org");
    // Another letter than the completion has.
    write(&mut h, "i");
    assert_eq!(shown(&h, &path, id), "exi");
    press(&mut h, Modifiers::NONE, Key::Backspace);
    assert_eq!(shown(&h, &path, id), "ex");
    write(&mut h, "a");
    assert_eq!(shown(&h, &path, id), "example.org");
    press(&mut h, Modifiers::NONE, Key::Backspace);
    assert_eq!(shown(&h, &path, id), "exa");
    // Neither does it when a slow frame brings the letter and its deletion together.
    h.input_mut().events.push(Event::Text("m".into()));
    h.key_press(Key::Backspace);
    h.run_steps(3);
    assert_eq!(shown(&h, &path, id), "exa");
    write(&mut h, "m");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(shown(&h, &path, id), "exam");
    // A letter before the others completes nothing.
    press(&mut h, Modifiers::COMMAND, Key::A);
    paste(&mut h, "xam");
    press(&mut h, Modifiers::NONE, Key::Home);
    write(&mut h, "e");
    assert_eq!(shown(&h, &path, id), "exam");
    press(&mut h, Modifiers::NONE, Key::End);
    // End takes it for typed.
    write(&mut h, "p");
    press(&mut h, Modifiers::NONE, Key::End);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(shown(&h, &path, id), "example.org");
    press(&mut h, Modifiers::COMMAND, Key::A);
    paste(&mut h, "exa");
    assert_eq!(shown(&h, &path, id), "exa");
    Ok(())
}

#[test]
fn a_syllable_that_is_being_composed_keeps_its_keys_and_is_not_completed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
    for address in ["https://a.example/", "https://b.example/"] {
        remember(&h.ctx, &url(address), None);
        remember(&h.ctx, &url(address), Some("한글 문서"));
    }
    let ime = |h: &mut Window, event| {
        h.input_mut().events.push(Event::Ime(event));
        h.run_steps(2);
    };
    ime(&mut h, ImeEvent::Enabled);
    ime(&mut h, ImeEvent::Preedit("하".into()));
    h.get_by_label("하, Google Search");
    ime(&mut h, ImeEvent::Preedit("한".into()));
    h.get_by_label("한글 문서, https://a.example/");
    for key in [Key::ArrowDown, Key::Enter, Key::Escape] {
        press(&mut h, Modifiers::NONE, key);
        assert_eq!(shown(&h, &path, id), "한");
        assert!(focused(&h, &path, id), "{key:?}");
    }
    // The key that ends the syllable is the input method's too.
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert_eq!(shown(&h, &path, id), "한");
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(shown(&h, &path, id), "https://b.example/");
    Ok(())
}

#[test]
fn the_list_stays_in_its_pane_and_closes_when_the_keyboard_leaves() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
    for n in 0..20 {
        remember(&h.ctx, &url(&format!("https://site{n}.example/")), None);
    }
    h.set_size(vec2(1000.0, 330.0));
    h.run_steps(3);
    paste(&mut h, "sit");
    let field = page(&mut h, &path, id).address_input.unwrap();
    let list = |h: &Window| h.ctx.memory(|m| m.area_rect(field.with("suggestions")));
    let place = list(&h).unwrap();
    let field = h.ctx.read_response(field).unwrap().rect;
    assert!(
        place.top() >= field.bottom() && place.bottom() <= 330.0,
        "{place:?}"
    );
    assert!(place.width() <= field.width().max(280.0) + 1.0);
    // The arrow keys bring the row they are at into view.
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    h.run_steps(30);
    let row = shown(&h, &path, id);
    let row = h.get_by_label(&row).rect();
    assert!(place.contains_rect(row), "{row:?} {place:?}");
    // A press elsewhere leaves the field with what it shows.
    let kept = shown(&h, &path, id);
    let away = place.left_top() + vec2(-12.0, 20.0);
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(away));
        h.input_mut().events.push(Event::PointerButton {
            pos: away,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(2);
    }
    assert!(!focused(&h, &path, id));
    assert!(!page(&mut h, &path, id).suggest.open());
    assert_eq!(shown(&h, &path, id), kept);
    // Neither does it come back with the tab.
    page(&mut h, &path, id).focus_address = true;
    h.run_steps(2);
    paste(&mut h, "site");
    assert!(page(&mut h, &path, id).suggest.open());
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(Tab::Chat);
    h.run_steps(3);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(Tab::BrowserPage(id));
    h.run_steps(3);
    assert!(!page(&mut h, &path, id).suggest.open());
    assert_eq!(shown(&h, &path, id), "site");
    Ok(())
}

#[test]
fn from_a_narrow_pane_the_list_reaches_over_its_neighbour_and_not_out_of_the_window()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
    let other = another(&mut h, &path, "https://other.example/");
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.move_to_group(tabs.front, true, false, false);
    h.state_mut().right_sidebar_open = false;
    h.set_size(vec2(700.0, 420.0));
    h.run_steps(3);
    for (tab, text) in [(id, "other"), (other, "start")] {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.reveal(Tab::BrowserPage(tab));
        h.run_steps(2);
        page(&mut h, &path, tab).focus_address = true;
        h.run_steps(2);
        write(&mut h, text);
        let field = page(&mut h, &path, tab).address_input.unwrap();
        let place = h.ctx.memory(|m| m.area_rect(field.with("suggestions")));
        let place = place.unwrap();
        let field = h.ctx.read_response(field).unwrap().rect;
        assert!(field.width() < 200.0, "{field:?}");
        assert!(place.width() >= 279.0, "{place:?}");
        assert!(h.ctx.screen_rect().contains_rect(place), "{place:?}");
        let row = format!("https://{text}.example/");
        let row = h.get_by_label(&row).rect();
        assert!(place.contains_rect(row), "{row:?} {place:?}");
        if cfg!(target_os = "macos") {
            let button = format!("Switch to tab: https://{text}.example/");
            let button = h.get_by_label(&button).rect();
            assert!(row.contains_rect(button), "{row:?} {button:?}");
        }
        // The other pane's list closed when the keyboard went here.
        let open = [id, other].map(|id| page(&mut h, &path, id).suggest.open());
        assert_eq!(open, [tab == id, tab == other]);
    }
    Ok(())
}

// Only the embedded browser goes to an address in a windowless harness. Elsewhere it would
// start a process.
#[cfg(target_os = "macos")]
mod embedded {
    use super::super::super::{Told, covered};
    use super::*;
    use std::sync::mpsc;

    fn wanted(h: &Window, path: &Path, id: Uuid) -> Option<String> {
        let page = &h.state().benches[path].browser_pages.open[&id].page;
        page.wanted.as_ref().map(Url::to_string)
    }

    /// Forgets the load that the tab began with.
    fn loaded(h: &mut Window, path: &Path, id: Uuid) {
        page(h, path, id).page.wanted = None;
    }

    fn point(h: &mut Window, label: &str, modifiers: Modifiers) {
        let at = h.get_by_label(label).rect().center();
        h.input_mut().modifiers = modifiers;
        h.input_mut().events.push(Event::PointerMoved(at));
        h.run_steps(2);
        for pressed in [true, false] {
            h.input_mut().events.push(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            });
            h.run_steps(2);
        }
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(2);
    }

    #[test]
    fn enter_goes_to_the_text_whatever_is_under_the_pointer() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
        remember(&h.ctx, &url("https://local.example/docs"), None);
        write(&mut h, "docs");
        let row = "https://local.example/docs";
        let at = h.get_by_label(row).rect();
        h.input_mut().events.push(Event::PointerMoved(at.center()));
        h.run_steps(2);
        // The page steps aside for the list, and only while it is open.
        let place = page(&mut h, &path, id).page.place.unwrap();
        assert!(covered(&h.ctx, place));
        loaded(&mut h, &path, id);
        h.key_press(Key::Enter);
        h.run_steps(3);
        let search = "https://www.google.com/search?q=docs";
        assert_eq!(wanted(&h, &path, id).as_deref(), Some(search));
        assert!(h.query_by_label(row).is_none());
        let place = page(&mut h, &path, id).page.place.unwrap();
        assert!(!covered(&h.ctx, place));
        // The row the arrow keys chose is what the field shows, and so where Enter goes.
        page(&mut h, &path, id).focus_address = true;
        h.run_steps(2);
        write(&mut h, "docs");
        press(&mut h, Modifiers::NONE, Key::ArrowDown);
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(wanted(&h, &path, id).as_deref(), Some(row));
        assert_eq!(shown(&h, &path, id), row);
        // A completed address goes where it says.
        page(&mut h, &path, id).focus_address = true;
        h.run_steps(2);
        write(&mut h, "loca");
        assert_eq!(shown(&h, &path, id), "local.example");
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(
            wanted(&h, &path, id).as_deref(),
            Some("https://local.example/")
        );
        Ok(())
    }

    #[test]
    fn a_click_opens_the_page_here_and_with_command_in_a_tab_beside_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
        let address = "https://one.example/a";
        remember(&h.ctx, &url(address), None);
        remember(&h.ctx, &url(address), Some("One"));
        let row = "One, https://one.example/a";
        write(&mut h, "one");
        loaded(&mut h, &path, id);
        let count = h.state().benches[&path].list.len();
        point(&mut h, row, Modifiers::COMMAND);
        let tabs = &h.state().benches[&path];
        assert_eq!(tabs.list.len(), count + 1);
        let Some(Tab::BrowserPage(new)) = tabs.front() else {
            panic!("expected a browser tab in front")
        };
        assert_ne!(*new, id);
        assert_eq!(tabs.browser_pages.saved_address(*new), Some(address));
        assert_eq!(wanted(&h, &path, id), None);
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.reveal(Tab::BrowserPage(id));
        h.run_steps(2);
        page(&mut h, &path, id).focus_address = true;
        h.run_steps(2);
        paste(&mut h, "one");
        point(&mut h, row, Modifiers::NONE);
        assert_eq!(wanted(&h, &path, id).as_deref(), Some(address));
        assert_eq!(h.state().benches[&path].list.len(), count + 1);
        assert!(!focused(&h, &path, id) && !page(&mut h, &path, id).suggest.open());
        Ok(())
    }

    #[test]
    fn the_tab_that_links_open_in_offers_and_is_offered_like_the_others() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
        h.state_mut().browser.restore("https://links.example/");
        write(&mut h, "links");
        point(
            &mut h,
            "Switch to tab: https://links.example/",
            Modifiers::NONE,
        );
        let tabs = &h.state().benches[&path];
        assert!(matches!(tabs.front(), Some(Tab::Browser)));
        h.state_mut().browser.page.wanted = None;
        h.state_mut().browser.focus_address = true;
        h.run_steps(2);
        write(&mut h, "start");
        assert!(h.query_by_label("https://links.example/").is_none());
        h.get_by_label("Switch to tab: https://start.example/");
        point(&mut h, "https://start.example/", Modifiers::NONE);
        let links = &h.state().browser;
        assert_eq!(links.page.wanted, Some(url("https://start.example/")));
        assert_eq!(
            wanted(&h, &path, id).as_deref(),
            Some("https://start.example/")
        );
        assert!(matches!(h.state().front_tab(), Some(Tab::Browser)));
        Ok(())
    }

    #[test]
    fn a_page_open_in_the_other_group_is_switched_to_with_tab_and_enter() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let start = "https://start.example/";
        let (mut h, path, id) = browser(root.path(), start)?;
        // Its address holds a token, which neither the row nor the match needs.
        let other = another(&mut h, &path, "https://other.example/a?token=abc");
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.move_to_group(tabs.front, true, false, false);
        another(&mut h, &path, "https://third.example/");
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        assert_eq!(tabs.group_indices(true).len(), 2);
        tabs.reveal(Tab::BrowserPage(id));
        h.run_steps(3);
        page(&mut h, &path, id).focus_address = true;
        h.run_steps(2);
        let button = "Switch to tab: https://other.example/a";
        let switch = |h: &mut Window| {
            write(h, "other");
            h.get_by_label(button);
            press(h, Modifiers::NONE, Key::ArrowDown);
            assert_eq!(shown(h, &path, id), "https://other.example/a");
            press(h, Modifiers::NONE, Key::Tab);
            assert!(page(h, &path, id).suggest.button);
            // Shift+Tab goes back to the row, and Tab to the button again.
            press(h, Modifiers::SHIFT, Key::Tab);
            assert!(!page(h, &path, id).suggest.button);
            assert!(focused(h, &path, id));
            press(h, Modifiers::NONE, Key::Tab);
        };
        // From the button Tab goes on, and the list closes behind it.
        switch(&mut h);
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert!(!focused(&h, &path, id) && h.query_by_label(button).is_none());
        page(&mut h, &path, id).focus_address = true;
        h.run_steps(2);
        switch(&mut h);
        loaded(&mut h, &path, id);
        press(&mut h, Modifiers::NONE, Key::Enter);
        let front = |h: &Window| h.state().benches[&path].front().unwrap().key();
        assert_eq!(front(&h), Tab::BrowserPage(other).key());
        assert_eq!(wanted(&h, &path, id), None);
        assert_eq!(shown(&h, &path, id), start);
        assert!(!focused(&h, &path, id));
        // The tab goes on to another page, or closes, while the list still offers it. So the
        // page opens here.
        for close in [false, true] {
            let tabs = h.state_mut().benches.get_mut(&path).unwrap();
            tabs.reveal(Tab::BrowserPage(id));
            tabs.browser_pages
                .open(other)
                .restore("https://other.example/a");
            h.run_steps(2);
            page(&mut h, &path, id).focus_address = true;
            h.run_steps(2);
            switch(&mut h);
            let tabs = h.state_mut().benches.get_mut(&path).unwrap();
            if close {
                let at = tabs.index_of(&Tab::BrowserPage(other).key()).unwrap();
                tabs.close(at);
            } else {
                tabs.browser_pages
                    .open(other)
                    .restore("https://other.example/b");
            }
            loaded(&mut h, &path, id);
            h.key_press(Key::Enter);
            h.run_steps(3);
            assert_eq!(front(&h), Tab::BrowserPage(id).key());
            assert_eq!(
                wanted(&h, &path, id).as_deref(),
                Some("https://other.example/a")
            );
        }
        Ok(())
    }

    #[test]
    fn a_choice_in_the_tab_beside_another_leaves_the_two_where_they_are() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path, id) = browser(root.path(), "https://start.example/")?;
        remember(&h.ctx, &url("https://one.example/"), None);
        h.state_mut().browser.restore("https://links.example/");
        // Never in view, and right behind the tab that is shown beside the last one.
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let unseen = tabs
            .browser_pages
            .restore(Uuid::new_v4(), Some("https://unseen.example/"));
        tabs.insert_behind(Tab::BrowserPage(unseen));
        let front = another(&mut h, &path, "https://front.example/");
        let beside = |h: &mut Window, tab: Tab| {
            let tabs = h.state_mut().benches.get_mut(&path).unwrap();
            tabs.show_beside(tabs.index_of(&tab.key()).unwrap());
            h.run_steps(3);
            let tabs = &h.state().benches[&path];
            let field = match tab {
                Tab::BrowserPage(id) => tabs.browser_pages.address_input(id),
                _ => h.state().browser.address_input,
            };
            h.ctx.memory_mut(|m| m.request_focus(field.unwrap()));
            h.run_steps(2);
            press(h, Modifiers::COMMAND, Key::A);
            paste(h, "one");
        };
        let sides = |h: &Window| {
            let tabs = &h.state().benches[&path];
            let side = tabs.beside().map(|at| tabs.list[at].key());
            (tabs.front().unwrap().key(), side)
        };
        beside(&mut h, Tab::Browser);
        point(&mut h, "https://one.example/", Modifiers::NONE);
        let links = &h.state().browser;
        assert_eq!(links.page.wanted, Some(url("https://one.example/")));
        let links = Some(Tab::Browser.key());
        assert_eq!(sides(&h), (Tab::BrowserPage(front).key(), links));
        // A new tab takes the place of the front one. No other tab shows meanwhile.
        beside(&mut h, Tab::BrowserPage(id));
        point(&mut h, "https://one.example/", Modifiers::COMMAND);
        let (new, side) = sides(&h);
        assert!(
            ![id, unseen, front]
                .map(|id| Tab::BrowserPage(id).key())
                .contains(&new)
        );
        assert_eq!(side, Some(Tab::BrowserPage(id).key()));
        let pages = &h.state().benches[&path].browser_pages;
        assert!(pages.address_input(unseen).is_none());
        Ok(())
    }

    #[test]
    fn what_a_page_shows_is_remembered_and_a_preview_or_a_failed_load_is_not() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut tab = Browser::default();
        let (tx, rx) = mpsc::channel();
        tab.restore("https://one.example/");
        tab.page.wanted = None;
        tab.page.told = Some(rx);
        let send = |tab: &mut Browser, events: Vec<Told>| {
            for event in events {
                tx.send(event).unwrap();
            }
            tab.receive(&ctx, None);
        };
        let pages = || -> Vec<(String, String, u32)> {
            let visits = ctx.data(|data| data.get_temp::<Vec<Visit>>(visits()));
            let visits = visits.unwrap_or_default().into_iter();
            visits
                .map(|v| (v.url.to_string(), v.title, v.count))
                .collect()
        };
        let entry = |url: &str, title: &str, count| (url.to_owned(), title.to_owned(), count);
        let one = "https://one.example/";
        // Asked for, and not shown yet.
        send(&mut tab, vec![Told::Provisional(Some(one.into()), false)]);
        assert!(pages().is_empty());
        let title = |text: &str| Told::Title(text.into());
        send(
            &mut tab,
            vec![
                Told::Started(one.into()),
                title("One"),
                Told::Finished(one.into()),
                // A heading, then a page of the same site without a load.
                Told::Moved("https://one.example/#top".into()),
                Told::Moved("https://one.example/next".into()),
                title("Next"),
            ],
        );
        let next = "https://one.example/next";
        let seen = [entry(one, "One", 1), entry(next, "Next", 1)];
        assert_eq!(pages(), seen);
        // The page that is left still changes its title while the next one is on its way.
        send(
            &mut tab,
            vec![
                Told::Provisional(Some(one.into()), false),
                title("(1) Next"),
                Told::Failed {
                    url: Some("https://gone.example/".into()),
                    domain: "NSURLErrorDomain".into(),
                    code: -1003,
                    shown: None,
                },
                title("(2) Next"),
            ],
        );
        assert_eq!(pages(), seen);
        // A page of the workspace's files stays out, with its title.
        let file = root.path().join("page.html");
        std::fs::write(&file, "<p>page</p>")?;
        tab.open_file(root.path(), &file, &ctx)?;
        tab.page.wanted = None;
        let local = "ruca-file://workspace/page.html";
        send(
            &mut tab,
            vec![
                Told::Started(local.into()),
                title("Secret plan"),
                Told::Finished(local.into()),
            ],
        );
        assert_eq!(tab.address(), Some(local));
        assert_eq!(pages(), seen);
        Ok(())
    }
}
