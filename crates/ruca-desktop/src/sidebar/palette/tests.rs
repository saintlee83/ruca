use super::*;
use crate::sidebar::Listing;
use crate::tabs::Tabs;
use crate::tests::window;
use eframe::egui::{Event, ImeEvent, Key};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::{Store, Workspace, workspace_meta::Metadata};
use std::path::Path;
use std::{fs, io};
use unicode_normalization::UnicodeNormalization;

/// A project with its workspaces: a folder, the name it was given and a branch.
type Listed<'a> = (&'a str, &'a [(&'a str, &'a str, &'a str)]);

/// A window that is never drawn, with these projects.
fn app(root: &Path, projects: &[Listed]) -> io::Result<Desktop> {
    let mut app = Desktop::new(Store::new(root.join("profile")))?;
    for (name, workspaces) in projects {
        let path = Path::new("/projects").join(name);
        let mut listing = Listing::default();
        for (at, (folder, title, branch)) in workspaces.iter().enumerate() {
            let path = path.join(folder);
            listing.workspaces.push(Workspace {
                path: path.clone(),
                branch: Some((*branch).to_owned()),
                head: None,
                is_main: at == 0,
            });
            let name = (!title.is_empty()).then(|| (*title).to_owned());
            let mut named = Metadata::default();
            named.name = name;
            listing.metadata.insert(path, named);
        }
        app.listings.insert(path.clone(), listing);
        app.projects.push(Project {
            path,
            name: (*name).to_owned(),
            kind: ProjectKind::Git,
        });
    }
    Ok(app)
}

fn found(app: &Desktop, typed: &str, only: &[&str]) -> Vec<Row> {
    let only = only.iter().map(|name| Path::new("/projects").join(name));
    let mut index = Index::default();
    index.refresh(&app.projects, |project| app.listed(project));
    let ctx = egui::Context::default();
    // On macOS the keys of a command are looked up in the fonts, which a first frame loads.
    let _ = ctx.run(Default::default(), |_| {});
    app.palette_rows(
        &ctx,
        typed,
        &mut index,
        &only.collect(),
        &mut Default::default(),
    )
}

/// The titles of the rows in one section.
fn titles(rows: &[Row], section: &str) -> Vec<String> {
    let rows = rows.iter().filter(|(_, row)| row.section == Some(section));
    rows.map(|(_, row)| row.title.clone()).collect()
}

const SHOP: Listed = (
    "shop",
    &[
        ("main", "", "main"),
        ("a", "Checkout page", "feature/payment"),
        ("b", "Paying", "fix/login"),
    ],
);

#[test]
fn words_are_found_in_any_order_in_the_project_the_workspace_and_its_branch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // As macOS can store it.
    let stored: String = "한글 도구".nfd().collect();
    let renamed: String = "Résumé".nfd().collect();
    let app = app(
        root.path(),
        &[
            SHOP,
            (&stored, &[("main", "", "main"), ("c", &renamed, "cv")]),
        ],
    )?;
    for (typed, title) in [
        ("shop checkout", "Checkout page"),
        ("checkout shop", "Checkout page"),
        ("PAYMENT page shop", "Checkout page"),
        ("login shop", "Paying"),
        ("도구 résumé", renamed.as_str()),
        ("résu", renamed.as_str()),
    ] {
        let rows = found(&app, typed, &[]);
        assert_eq!(titles(&rows, "Workspaces"), [title], "{typed}");
        assert!(matches!(rows[0].0, Jump::Workspace(..)), "{typed}");
    }
    let rows = found(&app, "한글 도구", &[]);
    assert_eq!(titles(&rows, "Workspaces").len(), 2);
    assert_eq!(titles(&rows, "Projects"), [format!("Go to {stored}")]);
    // The title counts more than the branch, and what matched there is shown.
    let rows = found(&app, "pay", &[]);
    assert_eq!(titles(&rows, "Workspaces"), ["Paying", "Checkout page"]);
    assert_eq!(rows[1].1.detail, "shop · feature/payment");
    assert!(titles(&found(&app, "shop zebra", &[]), "Workspaces").is_empty());
    Ok(())
}

#[test]
fn of_workspaces_that_match_alike_the_one_used_last_leads() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let list = [
        ("a", "Login one", "a"),
        ("b", "Login two", "b"),
        ("c", "Relogin", "c"),
    ];
    let mut app = app(root.path(), &[("shop", &list)])?;
    let used = |app: &mut Desktop, name: &str, ago: u64| {
        let mut tabs = Tabs::default();
        tabs.last_activity_at = Some(crate::sidebar::now_ms() - ago);
        app.benches
            .insert(Path::new("/projects/shop").join(name), tabs);
    };
    used(&mut app, "b", 1000);
    used(&mut app, "c", 0);
    let rows = found(&app, "login", &[]);
    assert_eq!(
        titles(&rows, "Workspaces"),
        ["Login two", "Login one", "Relogin"]
    );
    Ok(())
}

#[test]
fn the_filter_leaves_only_what_is_of_its_projects() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = app(root.path(), &[SHOP, ("tools", &[("main", "", "main")])])?;
    app.project = app.projects.first().cloned();
    let listing = app.listings.remove(Path::new("/projects/shop")).unwrap();
    (app.workspaces, app.metadata) = (listing.workspaces, listing.metadata);
    let rows = found(&app, "main", &[]);
    assert_eq!(titles(&rows, "Workspaces").len(), 2);
    let rows = found(&app, "main", &["tools"]);
    let paths: Vec<_> = rows
        .iter()
        .filter_map(|(jump, _)| match jump {
            Jump::Workspace(_, path) => Some(path.as_path()),
            _ => None,
        })
        .collect();
    assert_eq!(paths, [Path::new("/projects/tools/main")]);
    // A new worktree is of the project that is looked at.
    let made = rows.iter().find_map(|(jump, _)| match jump {
        Jump::Create(project, name) => Some((project.name.as_str(), name.as_str())),
        _ => None,
    });
    assert_eq!(made, Some(("tools", "main")));
    let rows = found(&app, "shop", &["tools"]);
    assert!(titles(&rows, "Projects").is_empty());
    // Settings are of no project.
    let rows = found(&app, "font size", &["tools"]);
    assert_eq!(titles(&rows, ACTIONS)[0], "Font size");
    let rows = found(&app, "", &["tools"]);
    assert_eq!(rows.len(), 1);
    Ok(())
}

#[test]
fn a_web_address_is_offered_by_the_rules_of_the_address_bar() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = app(
        root.path(),
        &[SHOP, ("example.org", &[("main", "", "main")])],
    )?;
    let address = |app: &Desktop, typed: &str| {
        let rows = found(app, typed, &[]);
        let at = rows
            .iter()
            .position(|(jump, _)| matches!(jump, Jump::Address(_)));
        at.map(|at| match &rows[at].0 {
            Jump::Address(url) => (at, url.to_string()),
            _ => unreachable!(),
        })
    };
    // There is no workspace to open it in.
    assert_eq!(address(&app, "https://example.com"), None);
    app.workspace = Some("/projects/shop/main".into());
    for (typed, url) in [
        ("https://example.com/a", "https://example.com/a"),
        (" example.com ", "https://example.com/"),
        ("localhost:3000/x", "http://localhost:3000/x"),
        ("devbox:8080", "http://devbox:8080/"),
    ] {
        assert_eq!(address(&app, typed), Some((0, url.to_owned())), "{typed}");
    }
    for typed in [
        "react hooks",
        "fix/login",
        "setup.py",
        "javascript:alert(1)",
        "file:///etc/hosts",
        "https://name:word@example.com",
        "name@example.com",
        "2.5",
        "",
    ] {
        assert_eq!(address(&app, typed), None, "{typed}");
    }
    // Letters that look alike and a number for an address: the row names the site that opens.
    for (typed, site) in [
        ("example.com/a", "https://example.com"),
        ("https://\u{430}pple.com/a", "https://xn--pple-43d.com"),
        ("http://0x7f.1:3000", "http://127.0.0.1:3000"),
    ] {
        let rows = found(&app, typed, &[]);
        assert_eq!(rows[0].1.title, format!("Go to {typed}"));
        let detail = format!("Open {site} in a new browser tab");
        assert_eq!(rows[0].1.detail, detail);
    }
    // What goes by the name of a place is that place, and the page can still be chosen.
    let listing = app.listings.get_mut(Path::new("/projects/shop")).unwrap();
    listing.workspaces[2].branch = Some("notes.app".into());
    assert!(address(&app, "notes.app").unwrap().0 > 0);
    assert!(address(&app, "notes.ap").unwrap().0 > 0);
    // Also a project whose workspaces are not read yet.
    app.listings.remove(Path::new("/projects/example.org"));
    assert!(address(&app, "example.org").unwrap().0 > 0);
    assert_eq!(address(&app, "https://notes.app").unwrap().0, 0);
    Ok(())
}

#[test]
fn single_settings_are_found_and_named_with_their_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path(), &[])?;
    let first = |typed: &str| {
        let mut rows = found(&app, typed, &[]);
        let (jump, row) = rows.remove(0);
        let Jump::Settings(pane, name) = jump else {
            panic!("{typed}: {}", row.title);
        };
        (pane.title(), name, row.detail)
    };
    let size = (
        "Terminal",
        Some("Font size"),
        "Settings: Terminal".to_owned(),
    );
    for typed in [
        "font size",
        "size font",
        "terminal font size",
        "Font size settings",
    ] {
        assert_eq!(first(typed), size, "{typed}");
    }
    for (typed, page) in [
        ("terminal settings", "Terminal"),
        ("hotkeys", "Shortcuts"),
        ("terminal", "Terminal"),
        ("settings terminal", "Terminal"),
        ("settings: agents", "Agents"),
    ] {
        let (pane, name, _) = first(typed);
        assert_eq!((pane, name), (page, None), "{typed}");
    }
    // The name of a page brings the page, and none of its settings for that alone.
    let rows = titles(&found(&app, "input & editing", &[]), ACTIONS);
    assert_eq!(rows, ["Settings: Input & Editing"]);
    // By a word that only the search of the settings knows.
    let (pane, name, _) = first("kagi");
    assert_eq!((pane, name), ("General", Some("Default search engine")));
    Ok(())
}

#[test]
fn thousands_of_workspaces_are_compared_once_for_a_text_and_drawn_in_part() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = app(root.path(), &[SHOP])?;
    let path = Path::new("/projects/shop");
    let listing = app.listings.get_mut(path).unwrap();
    listing.workspaces.extend((0..5000).map(|at| Workspace {
        path: path.join(format!("w{at}")),
        branch: Some(format!("feature/login-{at}")),
        head: None,
        is_main: false,
    }));
    let count = std::cell::Cell::new(0);
    let used = |_: &Path| {
        count.set(count.get() + 1);
        None
    };
    let (mut index, none) = (Index::default(), BTreeSet::new());
    let mut ask = |app: &Desktop, typed: &str| {
        index.refresh(&app.projects, |project| app.listed(project));
        index.find(&Query::of(typed).unwrap(), &none, used).len()
    };
    assert_eq!(ask(&app, "login"), 5001);
    assert_eq!(ask(&app, "login"), 5001);
    assert_eq!(count.get(), 5001);
    // A name that changes is taken in at once.
    let listing = app.listings.get_mut(path).unwrap();
    listing.workspaces[4000].branch = Some("other".into());
    assert_eq!(ask(&app, "login"), 5000);
    listing_drops(&mut app, path);
    assert_eq!(ask(&app, "login"), 4999);

    let rows = found(&app, "login", &[]);
    assert_eq!(titles(&rows, "Workspaces").len(), ROWS + 1);
    assert!(rows.len() < 40, "{}", rows.len());
    Ok(())
}

fn listing_drops(app: &mut Desktop, project: &Path) {
    let listing = app.listings.get_mut(project).unwrap();
    listing.workspaces.pop();
}

type Window = Harness<'static, Desktop>;

fn type_text(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

fn press(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(4);
}

fn open(h: &mut Window, text: &str) {
    h.state_mut().palette = Some(text.to_owned());
    h.run_steps(4);
}

/// A window with a second folder as a project, whose name is stored decomposed.
fn two(root: &Path) -> io::Result<(Window, String)> {
    let mut h = window(root)?;
    let name: String = "한글 도구".nfd().collect();
    let folder = root.join(&name);
    fs::create_dir(&folder)?;
    let app = h.state_mut();
    app.store.add(&folder)?;
    app.projects = app.store.list()?;
    app.listings_stale = true;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let folder = ruca_workspace::canonical_path(&folder)?;
    while !h.state().listings.contains_key(&folder) {
        assert!(std::time::Instant::now() < until);
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(2);
    Ok((h, name))
}

#[test]
fn the_key_that_ends_a_syllable_opens_nothing_and_the_next_opens_the_workspace() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, name) = two(root.path())?;
    let first = h.state().workspace.clone();
    open(&mut h, "");
    type_text(&mut h, "도구 한");
    for ime in [ImeEvent::Enabled, ImeEvent::Preedit("ㄱ".into())] {
        h.input_mut().events.push(Event::Ime(ime));
    }
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Preedit("글".into())));
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("글".into())));
    press(&mut h, Key::Enter);
    assert_eq!(h.state().palette.as_deref(), Some("도구 한글"));
    assert_eq!(h.state().workspace, first);
    press(&mut h, Key::Enter);
    let open = h.state().workspace.clone().unwrap();
    assert_eq!(open.file_name().unwrap().to_str(), Some(name.as_str()));
    assert!(h.state().palette.is_none());
    Ok(())
}

#[test]
fn a_tab_that_ends_a_syllable_keeps_it_and_opens_no_filter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = two(root.path())?;
    open(&mut h, "");
    for ime in [ImeEvent::Enabled, ImeEvent::Preedit("한".into())] {
        h.input_mut().events.push(Event::Ime(ime));
    }
    h.run_steps(2);
    let commit = ImeEvent::Commit("한".into());
    h.input_mut().events.push(Event::Ime(commit));
    press(&mut h, Key::Tab);
    assert_eq!(h.state().palette.as_deref(), Some("한"));
    assert!(!egui::Popup::is_any_open(&h.ctx));
    let field = Id::new(ID).with("query");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
    press(&mut h, Key::Tab);
    assert!(egui::Popup::is_any_open(&h.ctx));
    // The field has the keyboard back at once: the next letter can come in the next frame.
    h.key_press(Key::Escape);
    h.run_steps(1);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
    // The filter ends with the last project but one, as nothing could end it then.
    let app = h.state_mut();
    let kept = app.projects[0].path.clone();
    app.jump.filter.on.insert(kept);
    app.projects.truncate(1);
    h.run_steps(2);
    assert!(h.state().jump.filter.on.is_empty());
    Ok(())
}

#[test]
fn what_is_found_later_takes_the_mark_from_create_worktree_unless_it_was_chosen() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let tools: Listed = ("tools", &[("main", "Payment tools", "main")]);
    for chosen in [false, true] {
        let mut app = app(root.path(), &[SHOP, tools])?;
        app.project = app.projects.first().cloned();
        let shop = app.listings.remove(Path::new("/projects/shop")).unwrap();
        if chosen {
            app.workspaces = shop.workspaces.clone();
            app.metadata = shop.metadata.clone();
        }
        let tools = app.listings.remove(Path::new("/projects/tools")).unwrap();
        // No command or setting of any system has this word.
        app.palette = Some("payment".into());
        let mut h = Harness::builder()
            .with_size(egui::vec2(1280., 840.))
            .build_state(|ctx, app: &mut Desktop| app.jump_palette(ctx), app);
        crate::configure_style(&h.ctx);
        h.run_steps(4);
        if chosen {
            press(&mut h, Key::ArrowUp);
        }
        // The list of the other project is read as Enter is pressed.
        let app = h.state_mut();
        app.listings.insert("/projects/tools".into(), tools);
        press(&mut h, Key::Enter);
        if chosen {
            assert!(matches!(h.state().form, Some(Form::Worktree { .. })));
            continue;
        }
        let app = h.state();
        assert!(app.palette.is_some() && app.form.is_none() && app.next.is_none());
        h.get_by_label("Payment tools");
        press(&mut h, Key::Enter);
        let app = h.state();
        assert!(app.palette.is_none() && app.form.is_none());
        assert!(matches!(&app.next, Some(Navigation::Open(project, _)) if project.name == "tools"));
    }
    Ok(())
}

#[test]
fn tab_opens_the_filter_whose_keys_are_its_own_and_which_ends_with_the_palette() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, name) = two(root.path())?;
    let first = h.state().workspace.clone();
    open(&mut h, "");
    press(&mut h, Key::Tab);
    assert!(egui::Popup::is_id_open(&h.ctx, Id::new(filter::MENU)));
    // Typed there, it is no text of the palette, and Enter opens no workspace.
    type_text(&mut h, "도구");
    assert_eq!(h.state().palette.as_deref(), Some(""));
    press(&mut h, Key::Enter);
    press(&mut h, Key::ArrowDown);
    assert!(h.state().palette.is_some() && h.state().workspace == first);
    let boxes = |h: &Window| {
        let all = h.query_all_by_role(egui::accesskit::Role::CheckBox);
        all.count()
    };
    assert_eq!(boxes(&h), 1);
    h.get_by_role(egui::accesskit::Role::CheckBox).click();
    h.run_steps(3);
    let on = |h: &Window| h.state().jump.filter.on.len();
    assert_eq!(on(&h), 1);
    // Escape closes the menu only.
    press(&mut h, Key::Escape);
    assert!(!egui::Popup::is_any_open(&h.ctx) && h.state().palette.is_some());
    // The button is beside the field, which keeps the rest of the row.
    let button = h.get_by_label("Filter (1)").rect();
    let fields = h.get_all_by_role(egui::accesskit::Role::TextInput);
    let fields: Vec<_> = fields.map(|field| field.rect()).collect();
    assert!(fields.iter().any(|field| field.width() > 300.0
        && field.right() <= button.left()
        && (field.center().y - button.center().y).abs() < 2.0));
    type_text(&mut h, "notes");
    assert_eq!(h.state().palette.as_deref(), Some("notes"));
    h.state_mut().palette = Some("project".into());
    h.run_steps(3);
    assert!(h.query_by_label("Go to project").is_none());
    h.get_by_label(&format!("Remove filter {name}")).click();
    h.run_steps(3);
    assert_eq!(on(&h), 0);
    h.get_by_label("Go to project");
    // It starts empty the next time.
    let project = h.state().projects[0].path.clone();
    h.state_mut().jump.filter.on.insert(project);
    h.run_steps(2);
    assert_eq!(on(&h), 1);
    press(&mut h, Key::Escape);
    assert!(h.state().palette.is_none());
    open(&mut h, "");
    assert_eq!(on(&h), 0);
    Ok(())
}

#[test]
fn a_single_setting_opens_its_page_where_it_is() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    open(&mut h, "color overrides");
    press(&mut h, Key::Enter);
    h.run_steps(20);
    let app = h.state();
    assert!(app.page == Page::Settings && app.settings_pane == Pane::Terminal);
    // Far down on its page, and in view.
    let rows = h.query_all_by_label("Color overrides");
    let tops: Vec<f32> = rows.map(|node| node.rect().top()).collect();
    assert!(
        tops.iter().any(|top| (0.0..800.0).contains(top)),
        "{tops:?}"
    );
    // One on a page under its page.
    h.state_mut().page = Page::Workbench;
    open(&mut h, "folder per project");
    press(&mut h, Key::Enter);
    let sub = h.state().settings_sub;
    assert_eq!(sub, Some(crate::settings::WORKSPACE_FOLDER));
    Ok(())
}

#[test]
fn a_command_of_the_workspace_goes_there_and_one_with_nothing_in_front_is_not_listed()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let listed = |h: &Window, title: &str| {
        let rows = found(h.state(), title, &[]);
        titles(&rows, ACTIONS).iter().any(|row| row == title)
    };
    let in_front = [
        "Close pane or tab",
        "Rename active tab",
        "Toggle right sidebar",
    ];
    let anywhere = [
        "New terminal tab",
        "New browser tab",
        "Go to file",
        "Show Explorer",
    ];
    for page in [
        Page::Tasks,
        Page::Automations,
        Page::Skills,
        Page::Artifacts,
    ] {
        h.state_mut().page = page;
        for title in in_front {
            assert!(!listed(&h, title), "{title}");
        }
        for title in anywhere {
            assert!(listed(&h, title), "{title}");
        }
        open(&mut h, "go to file");
        press(&mut h, Key::Enter);
        let app = h.state_mut();
        assert!(app.page == Page::Workbench && app.quick_open.take().is_some());
    }
    for title in in_front.into_iter().chain(anywhere) {
        assert!(listed(&h, title), "{title}");
    }
    // The settings, which are many, do not hide it.
    let rows = titles(&found(h.state(), "terminal", &[]), ACTIONS);
    let at = |title: &str| rows.iter().position(|row| row == title).unwrap();
    assert_eq!(at("Settings: Terminal"), 0);
    assert!(at("New terminal tab") < at("Terminal shell"));
    let count = h.state().benches[&path].list.len();
    h.state_mut().page = Page::Tasks;
    open(&mut h, "new browser tab");
    press(&mut h, Key::Enter);
    let app = h.state();
    assert!(app.page == Page::Workbench);
    assert_eq!(app.benches[&path].list.len(), count + 1);
    assert!(matches!(app.front_tab(), Some(Tab::BrowserPage(_))));
    // It says Show: hidden behind the other page, the Explorer is not closed by it.
    h.state_mut().right_sidebar_open = true;
    h.state_mut().activity = crate::right_sidebar::Activity::Explorer;
    h.state_mut().page = Page::Automations;
    open(&mut h, "show explorer");
    press(&mut h, Key::Enter);
    let app = h.state();
    assert!(app.page == Page::Workbench && app.right_sidebar_open);
    // The open workspace, from a page beside it.
    h.state_mut().page = Page::Skills;
    open(&mut h, "project");
    press(&mut h, Key::Enter);
    assert!(h.state().page == Page::Workbench);
    // The palette is open already, and no row says which tab or workspace is meant.
    for title in [
        "Jump to workspace",
        "Go to tab by number",
        "Select workspace 1–9",
    ] {
        assert!(!listed(&h, title), "{title}");
    }
    h.state_mut().projects[0].kind = ProjectKind::Git;
    assert!(listed(&h, "Open tasks"));
    h.state_mut().page = Page::Tasks;
    assert!(!listed(&h, "Open tasks"));
    // Without a workspace there is nowhere to open a tab.
    h.state_mut().workspace = None;
    for title in anywhere {
        assert!(!listed(&h, title), "{title}");
    }
    Ok(())
}

#[test]
fn nothing_opens_from_a_typed_address_until_it_is_chosen() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let count = h.state().benches[&path].list.len();
    h.state_mut().page = Page::Tasks;
    open(&mut h, "");
    type_text(&mut h, "http://127.0.0.1:9/a");
    h.get_by_label("Go to http://127.0.0.1:9/a");
    h.run_steps(4);
    assert_eq!(h.state().benches[&path].list.len(), count);
    press(&mut h, Key::Escape);
    let app = h.state();
    assert!(app.palette.is_none() && app.page == Page::Tasks);
    assert_eq!(app.benches[&path].list.len(), count);
    // Elsewhere a page opens in a window of its own, which is a program this test cannot start.
    #[cfg(target_os = "macos")]
    {
        open(&mut h, "http://127.0.0.1:9/a");
        press(&mut h, Key::Enter);
        let app = h.state();
        assert!(app.page == Page::Workbench);
        let Some(Tab::BrowserPage(id)) = app.front_tab() else {
            panic!("no page");
        };
        let pages = &app.benches[&path].browser_pages;
        assert_eq!(pages.saved_address(*id), Some("http://127.0.0.1:9/a"));
    }
    Ok(())
}

#[test]
fn a_setting_of_the_open_project_s_page_is_found_after_the_general_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = app(root.path(), &[SHOP, ("other", &[("main", "", "main")])])?;
    let pages = |app: &Desktop, typed: &str| {
        let rows = found(app, typed, &[]);
        let rows = rows.into_iter().filter_map(|(jump, row)| match jump {
            Jump::Settings(..) | Jump::ProjectSetting(..) => Some((row.title, row.detail)),
            _ => None,
        });
        rows.collect::<Vec<_>>()
    };
    let row = |title: &str, page: &str| (title.to_owned(), format!("Settings: {page}"));
    let general = row("Draft by default", "Git & Source Control");
    assert_eq!(pages(&app, "draft default"), std::slice::from_ref(&general));
    app.project = Some(app.projects[0].clone());
    let own = row("Draft by default", "shop");
    assert_eq!(pages(&app, "draft default"), [general, own]);
    assert_eq!(
        pages(&app, "issue command"),
        [row("Custom GitHub issue command", "shop")]
    );
    Ok(())
}
