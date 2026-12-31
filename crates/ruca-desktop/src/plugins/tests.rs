use super::*;
use crate::Page;
use crate::settings::Pane;
use eframe::egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ruca_plugins::Action;
use serde_json::json;
use std::path::Path;

type Window = Harness<'static, Desktop>;

const CODE: &str = "export default o => { o.commands.register('go', async () => {
    if ((await o.settings.get('mode')) === 'last') throw Error('no'); return 'went'; }); }";

fn write(folder: &Path, code: &str) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let manifest = json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
    "id":"counter","publisher":"acme","name":"Counter\u{202e}","version":"1.2","main":"main.mjs",
    "description":"Counts [things](https://example.invalid)",
    "capabilities":[{"kind":"settings:own"},{"kind":"workspace:read"}],
    "contributes":{"commands":[{"id":"go","title":"Go"}],
        "events":[{"on":"workspace.created"},{"on":"agent.status.changed"}],
        "keybindings":[{"command":"go","key":"Mod+G"}],"skills":[{"path":"skills/a"}],
        "sidebarCards":[{"id":"card\u{202e}"}],"panels":[],"settings":[
        {"key":"count","title":"Count","type":"integer","default":1,"maximum":9,
         "description":"How many\nto count"},
        {"key":"loud","title":"Loud","type":"boolean","default":false},
        {"key":"quiet","title":"Quiet","type":"boolean"},
        {"key":"mode","title":"Order","type":"string","enum":["first","last"],
         "enumLabels":["First","Last"],"default":"first"},
        {"key":"token","title":"Token","type":"string","secret":true},
        {"key":"notes","title":"Notes","type":"string","multiline":true,"placeholder":"Anything"}
    ]}});
    std::fs::write(folder.join("orca-plugin.json"), manifest.to_string())?;
    std::fs::write(folder.join("main.mjs"), code)
}

/// The Plugins page of a profile with the worker installed, and turned on when `enabled`.
fn window(root: &Path, enabled: bool) -> io::Result<Window> {
    let mut h = crate::tests::window(root)?;
    // Tall enough for a whole page: a row out of view takes no click.
    h.set_size(egui::vec2(1200.0, 1600.0));
    write(&root.join("plugin"), CODE)?;
    let store = h.state().store.clone();
    ruca_plugins::install_folder(&store, &root.join("plugin"))?;
    if enabled {
        enable(&store)?;
    }
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, Some(Pane::Plugins));
    until(&mut h, |h| h.query_by_label("Counter").is_some());
    Ok(h)
}

fn enable(store: &Store) -> io::Result<()> {
    let kind = Some(Kind::Worker);
    let now = ruca_plugins::status(store, "acme.counter", kind)?;
    let approval = now["approvalFingerprint"].as_str();
    ruca_plugins::manage(store, "acme.counter", kind, Some(true), approval).map(drop)
}

fn setting(store: &Store, key: &str, value: Option<Value>) -> io::Result<Value> {
    let action = Action::Setting {
        plugin: "acme.counter".into(),
        key: Some(key.into()),
        value: value.map(|v| v.to_string()),
        reset: false,
    };
    ruca_plugins::run(store, action)
}

fn go(store: &Store) -> io::Result<Value> {
    let action = Action::Run {
        plugin: "acme.counter".into(),
        command: "go".into(),
        args: "null".into(),
    };
    ruca_plugins::run(store, action)
}

#[track_caller]
fn until(h: &mut Window, met: impl Fn(&Window) -> bool) {
    for _ in 0..3_000 {
        h.run_steps(2);
        if met(h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the window never got there");
}

fn press(h: &mut Window, at: egui::Pos2) {
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
}

fn open(h: &mut Window) {
    h.get_by_label("Counter").click();
    until(h, |h| h.query_by_label("No logs yet").is_some());
}

/// Everything typed over what the field holds.
fn fill(h: &mut Window, role: Role, label: &str, text: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(2);
}

#[test]
fn a_new_worker_needs_review_and_is_enabled_after_its_consent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), false)?;
    h.get_by_label("Needs review");
    open(&mut h);
    // Its own header takes the place of the pane's, and its text is only text.
    assert!(
        h.query_by_label("The plugin interface may change. Expect nuances.")
            .is_none()
    );
    h.get_by_label("acme · v1.2 · Local folder");
    h.get_by_label("Counts [things](https://example.invalid)");
    h.get_by_label("Read and change its own settings");
    h.get_by_label("Review").click();
    h.run_steps(3);
    let at = h.get_by_label("Enable plugin").rect().center();
    press(&mut h, at);
    until(&mut h, |h| h.query_by_label("Disable Counter").is_some());
    h.get_by_label("On");
    assert_eq!(h.state().error, None);
    // Another window takes in new code, which is off until it is reviewed again.
    write(&root.path().join("plugin"), &format!("{CODE}\n// new"))?;
    ruca_plugins::install_folder(&h.state().store, &root.path().join("plugin"))?;
    h.state_mut().plugins.outdated();
    until(&mut h, |h| {
        h.query_by_label_contains("changed since you enabled it")
            .is_some()
    });
    h.get_by_label("Back to Plugins").click();
    h.run_steps(3);
    h.get_by_label("Installed");
    Ok(())
}

#[test]
fn the_page_names_what_a_worker_adds_and_runs_its_command_once_it_is_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), false)?;
    let store = h.state().store.clone();
    open(&mut h);
    h.get_by_label("Adds to Ruca");
    h.get_by_label("When the ruca command creates a workspace");
    h.get_by_label("agent.status.changed");
    h.get_by_label("Event · Not supported in Ruca");
    h.get_by_label("Keyboard shortcut");
    h.get_by_label("Not supported in Ruca · Mod+G");
    h.get_by_label("Agent skill");
    h.get_by_label("sidebarCards");
    h.get_by_label("Not supported in Ruca · card");
    assert!(h.query_by_label("Sidebar panel").is_none());
    // Nothing to run before its review.
    h.get_by_label("Go");
    assert!(h.query_by_label("Run Go").is_none());
    enable(&store)?;
    h.state_mut().plugins.outdated();
    until(&mut h, |h| h.query_by_label("Run Go").is_some());
    h.get_by_label("Run Go").click();
    until(&mut h, |h| h.query_by_label("Ran Go").is_some());
    h.get_by_label("went");
    until(&mut h, |h| h.query_by_label("Last 1 lines").is_some());
    setting(&store, "mode", Some("last".into()))?;
    h.get_by_label("Run Go").click();
    until(&mut h, |h| h.state().error.is_some());
    let error = h.state().error.clone().unwrap();
    assert!(error.starts_with("Go failed: "), "{error}");
    // Turned off in another window: the run is refused even from a page that is behind.
    let kind = Some(Kind::Worker);
    ruca_plugins::manage(&store, "acme.counter", kind, Some(false), None)?;
    h.state_mut().error = None;
    until(&mut h, |h| h.query_by_label("Run Go").is_none());
    let command = ("go".to_owned(), "Go".to_owned());
    let run = adds::Run::start(&h.ctx, &store, "acme.counter".into(), command);
    h.state_mut().plugins.running = Some(run);
    until(&mut h, |h| h.state().error.is_some());
    assert!(h.state().error.as_ref().unwrap().contains("disabled"));
    Ok(())
}

#[test]
fn static_panel_previews_keep_the_worker_off_and_reject_interactive_entries() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), false)?;
    let package = root.path().join("plugin");
    let manifest = package.join("orca-plugin.json");
    let mut raw: Value = serde_json::from_slice(&std::fs::read(&manifest)?)?;
    raw["contributes"]["panels"] = json!([
        {"id":"checklist","title":"Build checklist","ui":"components","entry":"check.js"},
        {"id":"actions","title":"Action panel","ui":"components","entry":"actions.js"}
    ]);
    std::fs::write(manifest, raw.to_string())?;
    std::fs::write(
        package.join("check.js"),
        r#"import { h } from "orca";
        export default () => h("Stack",null,
          h("Card",{title:"Preflight",description:"Local checks"},
            h("Heading",null,"Pending work"),
            h("Text",null,"Check the release"),
            h("Badge",{tone:"success"},"Available")),
          h("List",{label:"Steps"},h("ListItem",{title:"Collect reports",description:"Start here"})),
          h("Progress",{label:"Reviewed",value:75}));"#,
    )?;
    std::fs::write(
        package.join("actions.js"),
        r#"import { h } from "orca";
        export default () => h("Button",{onPress:() => {}},"Do not render");"#,
    )?;
    ruca_plugins::install_folder(&h.state().store, &package)?;
    h.state_mut().plugins.outdated();
    open(&mut h);
    until(&mut h, |h| h.query_by_label("Panel previews").is_some());
    h.get_by_label("Not supported in Ruca · Action panel");
    assert!(h.query_by_label("Do not render").is_none());
    h.get_by_label("Build checklist").click();
    until(&mut h, |h| h.query_by_label("Reviewed · 75%").is_some());
    for label in [
        "Panel ID · checklist",
        "Preflight",
        "Local checks",
        "Pending work",
        "Check the release",
        "Available",
        "Steps",
        "Collect reports",
        "Start here",
        "No logs yet",
        "Review what it can access before you enable it.",
    ] {
        h.get_by_label(label);
    }
    assert!(h.query_by_label("Run Go").is_none());
    assert!(!ruca_plugins::overview(&h.state().store)?.remove(0).enabled);
    Ok(())
}

#[test]
fn a_bundled_theme_is_used_from_its_page_and_its_pack_is_only_turned_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    h.state_mut().settings.appearance = "dark".into();
    h.get_by_label("GitHub Themes").click();
    until(&mut h, |h| {
        h.query_by_label("v1.0.0 · Bundled with Ruca").is_some()
    });
    h.get_by_label("Use for light: GitHub Light Default");
    h.get_by_label("Use now: GitHub Dark Dimmed").click();
    until(&mut h, |h| h.query_by_label("Your dark theme").is_some());
    let app = h.state();
    assert_eq!(
        app.settings.dark_theme,
        "ruca.github-themes/github-dark-dimmed"
    );
    assert_eq!(
        theme::palette(&h.ctx).background,
        egui::Color32::from_rgb(0x22, 0x27, 0x2e)
    );
    h.get_by_label("Use for light: GitHub Light Default")
        .click();
    until(&mut h, |h| {
        h.query_by_label("GitHub Light Default set as your light theme")
            .is_some()
    });
    h.get_by_label("More actions for GitHub Themes").click();
    h.run_steps(2);
    h.get_by_label("Copy plugin ID");
    assert!(h.query_by_label("Remove…").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.get_by_label("Disable GitHub Themes").click();
    until(&mut h, |h| {
        h.query_by_label("Enable GitHub Themes").is_some()
            && theme::palette(&h.ctx).background != egui::Color32::from_rgb(0x22, 0x27, 0x2e)
    });
    assert!(h.query_by_label("Your dark theme").is_none());
    Ok(())
}

#[test]
fn a_failed_run_marks_the_card_and_shows_on_the_page_with_the_log() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    h.get_by_label("Disable Counter");
    let store = h.state().store.clone();
    setting(&store, "mode", Some("last".into()))?;
    assert!(go(&store).is_err());
    h.state_mut().plugins.outdated();
    until(&mut h, |h| h.query_by_label("Last run failed").is_some());
    h.get_by_label("More actions for Counter").click();
    h.run_steps(2);
    h.get_by_label("View logs").click();
    until(&mut h, |h| h.query_by_label("Last 1 lines").is_some());
    h.get_by_label("Stopped after an error");
    h.get_by_label_contains("error command go failed");
    h.get_by_label("Copy");
    // One that works again clears the mark.
    setting(&store, "mode", Some("first".into()))?;
    go(&store)?;
    h.state_mut().plugins.outdated();
    until(&mut h, |h| {
        h.query_by_label("Stopped after an error").is_none()
    });
    h.get_by_label("Last 2 lines");
    Ok(())
}

#[test]
fn a_setting_is_saved_when_left_refused_with_a_reason_and_reset() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    open(&mut h);
    let store = h.state().store.clone();
    let saved = |key: &str| setting(&store, key, None).unwrap();
    assert!(h.query_by_label("Reset Count to default").is_none());
    fill(&mut h, Role::TextInput, "Count", "12");
    // Another window changes another setting meanwhile.
    setting(&store, "mode", Some("last".into()))?;
    assert_eq!(saved("count"), 1);
    h.key_press(egui::Key::Enter);
    until(&mut h, |h| {
        h.query_by_label("Count must be at most 9.").is_some()
    });
    // What was typed stays to be corrected.
    let count = |h: &Window| h.get_by_role_and_label(Role::TextInput, "Count").value();
    assert_eq!(count(&h).as_deref(), Some("12"));
    assert_eq!(saved("count"), 1);
    fill(&mut h, Role::TextInput, "Count", "7");
    h.key_press(egui::Key::Enter);
    until(&mut h, |_| saved("count") == 7);
    assert!(h.query_by_label("Count must be at most 9.").is_none());
    assert_eq!(saved("mode"), "last");
    h.get_by_role_and_label(Role::CheckBox, "Loud").click();
    until(&mut h, |_| saved("loud") == true);
    // Neither position of a switch without a default is "not set".
    assert!(h.query_by_label("Reset Quiet to default").is_none());
    h.get_by_role_and_label(Role::CheckBox, "Quiet").click();
    until(&mut h, |h| {
        h.query_by_label("Reset Quiet to default").is_some()
    });
    h.get_by_label("Reset Quiet to default").click();
    until(&mut h, |h| {
        h.query_by_label("Reset Quiet to default").is_none()
    });
    h.get_by_label("Reset Count to default").click();
    until(&mut h, |_| saved("count") == 1);
    until(&mut h, |h| {
        count(h).as_deref() == Some("1") && h.query_by_label("Reset Count to default").is_none()
    });
    Ok(())
}

#[test]
fn an_edit_left_behind_is_saved_and_a_secret_is_never_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    open(&mut h);
    let store = h.state().store.clone();
    fill(&mut h, Role::MultilineTextInput, "Notes", "kept");
    // The page goes away with the field still being edited.
    h.state_mut().page = Page::Workbench;
    until(&mut h, |_| {
        setting(&store, "notes", None).unwrap() == "kept"
    });
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, Some(Pane::Plugins));
    h.run_steps(2);
    open(&mut h);
    fill(&mut h, Role::PasswordInput, "Token", "hunter2");
    h.key_press(egui::Key::Enter);
    until(&mut h, |h| {
        h.query_by_label("Reset Token to default").is_some()
    });
    let token = h.get_by_role_and_label(Role::PasswordInput, "Token");
    assert!(token.value().is_none_or(|text| text.is_empty()));
    // The page shows an edit before it is saved.
    until(&mut h, |_| {
        let worker = ruca_plugins::overview(&store).unwrap().remove(0);
        worker
            .settings
            .iter()
            .any(|s| s.key == "token" && s.changed)
    });
    Ok(())
}

#[test]
fn a_worker_that_cannot_load_says_why_and_can_still_be_removed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    let store = h.state().store.clone();
    let db = rusqlite::Connection::open(store.profile_dir().join("plugin-workers.sqlite3"));
    db.unwrap()
        .execute("UPDATE workers SET source='changed'", [])
        .unwrap();
    h.state_mut().plugins.outdated();
    until(&mut h, |h| h.query_by_label("Can’t load").is_some());
    open(&mut h);
    h.get_by_label("Ruca can’t load this plugin");
    h.get_by_label("More actions for Counter").click();
    h.run_steps(2);
    h.get_by_label("Remove…").click();
    h.run_steps(3);
    let at = h.get_by_label("Remove").rect().center();
    press(&mut h, at);
    until(&mut h, |h| {
        h.query_by_label("Installed").is_some() && h.query_by_label("Counter").is_none()
    });
    assert!(ruca_plugins::overview(&store)?.is_empty());
    Ok(())
}

#[test]
fn log_lines_carry_the_local_time_and_only_plain_text() {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(9));
    let log = json!({"lines":[{"ts":0,"level":"info","line":"a\u{1b}[31m\nb\u{202e}"}]});
    assert_eq!(
        page::log_lines(&log, &zone),
        ["Jan 1 09:00:00 info  a[31m b"]
    );
}

#[test]
fn switching_plugins_off_waits_for_a_run_without_holding_up_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    let store = h.state().store.clone();
    let (started, running) = std::sync::mpsc::channel();
    let (end, ended) = std::sync::mpsc::channel::<()>();
    let held = store.clone();
    let run = std::thread::spawn(move || {
        held.with_plugins_enabled(|| {
            started.send(()).unwrap();
            let _ = ended.recv_timeout(Duration::from_secs(20));
            Ok(())
        })
    });
    running.recv().unwrap();
    h.get_by_role_and_label(Role::CheckBox, "Plugins").click();
    h.run_steps(3);
    // The run goes on, and the page already shows what was asked for.
    assert!(store.plugin_system_enabled()?);
    h.get_by_label("Plugins are off");
    end.send(()).unwrap();
    run.join().unwrap()?;
    until(&mut h, |h| h.state().plugins.acting.is_none());
    assert!(!store.plugin_system_enabled()?);
    h.get_by_label("Plugins are off");
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_list_that_cannot_be_read_says_so_on_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let file = h.state().store.profile_dir().join("plugin-workers.sqlite3");
    std::fs::create_dir_all(file.parent().unwrap())?;
    std::fs::write(
        &file,
        "not a database, but long enough to be looked at as one".repeat(20),
    )?;
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, Some(Pane::Plugins));
    until(&mut h, |h| {
        h.query_by_label_contains("Could not load plugins.")
            .is_some()
    });
    assert!(h.query_by_label("Loading plugins…").is_none());
    assert_eq!(h.state().error, None);
    std::fs::remove_file(&file)?;
    h.state_mut().plugins.outdated();
    until(&mut h, |h| h.query_by_label("GitHub Themes").is_some());
    assert!(h.query_by_label_contains("Could not load").is_none());
    Ok(())
}

#[test]
fn a_folder_that_changed_after_it_was_shown_is_not_added() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), true)?;
    let store = h.state().store.clone();
    let folder = root.path().join("plugin");
    let found = inspect(&store, &folder)?;
    h.state_mut().plugins.asking = Some(Asking::Add(folder.clone(), found));
    h.run_steps(3);
    write(&folder, &format!("{CODE}\n// swapped"))?;
    let at = h.get_by_label("Add plugin").rect().center();
    press(&mut h, at);
    until(&mut h, |h| h.state().error.is_some());
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("changed since you chose it"), "{error}");
    // The version that is installed stays on.
    let worker = ruca_plugins::overview(&store)?.remove(0);
    assert!(worker.enabled && worker.review.is_none());
    Ok(())
}

#[test]
fn the_confirmations_say_what_is_added_and_keep_their_buttons_in_reach() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), false)?;
    h.set_size(egui::vec2(1000.0, 700.0));
    let theme = json!({"name":"Dawn","execution":"data"});
    h.state_mut().plugins.asking = Some(Asking::Add("/pack".into(), theme));
    h.run_steps(3);
    h.get_by_label_contains("This theme is from pack, not Ruca.");
    assert!(h.query_by_label_contains("runs the publisher").is_none());
    let access: Vec<_> = (0..128).map(|n| format!("capability:{n}")).collect();
    let consent = Asking::Enable(
        "acme.counter".into(),
        "Counter".into(),
        access,
        String::new(),
    );
    h.state_mut().plugins.asking = Some(consent);
    h.run_steps(5);
    let button = h.get_by_label("Enable plugin").rect();
    assert!(button.bottom() < 700.0, "{button:?}");
    Ok(())
}
