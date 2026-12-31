use super::super::{Key, Modifiers, current, name};
use super::*;
#[test]
fn platform_overrides_common_but_other_platforms_survive() {
    let initial = serde_json::json!({
        "version":1,
        "keybindings":{"view.tasks":"F6","tab.newTerminal":"Mod+J"},
        "platforms":{(document::PLATFORM):{"view.tasks":"F8"},"other":{"view.tasks":"F5"}}
    });
    let original = Document::parse(initial.to_string().as_bytes()).unwrap();
    assert_eq!(current(&original.chords, Command::OpenTasks)[0].key, "F8");
    assert_eq!(current(&original.chords, Command::NewTerminal)[0].key, "J");
    assert_eq!(original.warnings.len(), 1);
    let edited = original.edited(Some((Command::OpenTasks, None))).unwrap();
    let doc = Document::parse(&edited).unwrap();
    assert_eq!(current(&doc.chords, Command::OpenTasks)[0].key, "F6");
    let tree: serde_json::Value = serde_json::from_slice(&edited).unwrap();
    assert_eq!(tree["platforms"]["other"], initial["platforms"]["other"]);
    assert_eq!(tree["keybindings"], initial["keybindings"]);
}
#[test]
fn keys_ruca_uses_for_something_else_are_taken_with_a_warning() {
    let file = serde_json::json!({"keybindings":{"sidebar.left.toggle":"Mod+S"}});
    let doc = Document::parse(file.to_string().as_bytes()).unwrap();
    assert_eq!(current(&doc.chords, Command::ToggleSidebar)[0].key, "S");
    assert!(doc.warnings[0].contains("Save file"), "{:?}", doc.warnings);
}
#[test]
fn keys_a_file_had_before_a_command_came_stay_and_names_of_a_newer_ruca_survive() {
    // Every usual key of the commands that came later, each on another command.
    let replace = if cfg!(target_os = "macos") {
        "Mod+Alt+F"
    } else {
        "Mod+H"
    };
    let file = serde_json::json!({"version": 1, "keybindings": {
        "view.tasks": "Mod+Shift+J",
        "tab.newMarkdown": ["Alt+Z", "Mod+Alt+C", replace, "F12", "Shift+F12"],
        "workspace.openBoard": ["Mod+Shift+F11", "Mod+Shift+Y"],
        "sidebar.sleepingWorkspaces.toggle": "Mod+Shift+Period",
        "sourceControl.sendReviewNotes": "Mod+Shift+Backspace",
        "terminal.clear": "F6",
        "tab.newAgent.claude": "F2",
        // Of a newer Ruca, one on a key that is taken here.
        "terminal.futureThing": "Mod+B",
        "tab.newAgent.future": {"keys": 1}
    }});
    let doc = Document::parse(file.to_string().as_bytes()).unwrap();
    assert_eq!(doc.warnings.len(), 2, "{:?}", doc.warnings);
    assert_eq!(current(&doc.chords, Command::OpenTasks)[0].key, "J");
    assert_eq!(current(&doc.chords, Command::ToggleBoard).len(), 2);
    assert_eq!(current(&doc.chords, Command::ClearTerminal)[0].key, "F6");
    let claude = Command::NewAgentTab("claude");
    assert_eq!(current(&doc.chords, claude)[0].key, "F2");
    for command in [
        Command::SwitchChat,
        Command::DeleteWorkspace,
        Command::ToggleDotfiles,
        Command::OpenPlugins,
        Command::ReplaceInEditor,
        Command::ToggleWordWrap,
        Command::CopyContext,
        Command::GoToDefinition,
        Command::SymbolBack,
    ] {
        assert!(current(&doc.chords, command).is_empty(), "{command:?}");
    }
    // A change made here leaves the names it does not know where they are.
    let keys = [Chord::of(claude, Modifiers::NONE, Key::F8).unwrap()];
    let edited = doc.edited(Some((claude, Some(&keys)))).unwrap();
    let tree: serde_json::Value = serde_json::from_slice(&edited).unwrap();
    assert_eq!(tree["keybindings"], file["keybindings"]);
    let here = &tree["platforms"][document::PLATFORM];
    assert_eq!(here["tab.newAgent.claude"], serde_json::json!(["F8"]));
}
#[test]
fn what_a_file_had_for_a_command_before_it_came_never_costs_the_rest_of_the_file() {
    let file = serde_json::json!({
        "view.tasks": ["F6", "Mod+Shift+J"],
        // Taken: by a chosen key, by the usual one of Jump, and by another of these.
        "terminal.toggleNativeChat": ["Mod+Shift+J", "F9"],
        "terminal.clear": "Mod+K",
        "tab.moveLeft": "F8",
        "tab.moveRight": "F8",
        // Not keys at all.
        "workspace.delete": {"keys": "F2"},
        "tab.newAgent.claude": "Mod+Nonsense"
    });
    let doc = Document::parse(file.to_string().as_bytes()).unwrap();
    let keys = |command| {
        let keys = current(&doc.chords, command);
        keys.into_iter().map(|chord| chord.key).collect::<Vec<_>>()
    };
    assert_eq!(keys(Command::OpenTasks), ["J", "F6"]);
    assert_eq!(keys(Command::JumpPalette), ["K"]);
    assert_eq!(keys(Command::SwitchChat), ["F9"]);
    assert!(keys(Command::ClearTerminal).is_empty());
    assert_eq!(keys(Command::MoveTabLeft), ["F8"]);
    assert!(keys(Command::MoveTabRight).is_empty());
    assert_eq!(keys(Command::DeleteWorkspace), ["Backspace"]);
    assert_eq!(doc.warnings.len(), 5, "{:?}", doc.warnings);
    let clear = |w: &String| w.contains("worktree.palette, so terminal.clear");
    assert!(doc.warnings.iter().any(clear), "{:?}", doc.warnings);
    // Between two that were there before, it is still an error.
    let both = br#"{"view.tasks":"F6","tab.newTerminal":"F6"}"#;
    assert!(Document::parse(both).is_err());
}
#[test]
fn initial_writes_restore_on_startup() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let cmd = Command::OpenTasks;
    let chord = Chord::of(cmd, Modifiers::NONE, Key::F9).unwrap();
    let mut keys = Chords::from([(name(cmd), chord.clone().into())]);
    let file = Keybindings::open(temp.path(), &mut keys);
    assert!(file.problem.is_none(), "{:?}", file.problem);
    assert_eq!(current(&keys, cmd), std::slice::from_ref(&chord));
    keys.clear();
    let file = Keybindings::open(temp.path(), &mut keys);
    assert!(file.problem.is_none());
    assert_eq!(current(&keys, cmd), [chord]);
    Ok(())
}

use crate::{Page, Store, settings::Pane};
use egui_kittest::kittest::Queryable;
use std::fs;

#[test]
fn all_assignable_defaults_round_trip_by_action_id() {
    let mut mapping = serde_json::Map::new();
    for (command, chords) in crate::shortcuts::listed(&Chords::new()) {
        let list: Vec<_> = chords
            .iter()
            .map(|chord| super::chord::format_binding(chord).unwrap())
            .collect();
        assert!(
            mapping
                .insert(command.action().into(), serde_json::json!(list))
                .is_none()
        );
    }
    let data = serde_json::json!({"keybindings":mapping});
    let doc = Document::parse(data.to_string().as_bytes()).unwrap();
    assert!(doc.warnings.is_empty());
    for (command, modifiers, key) in crate::shortcuts::defaults() {
        let keys = current(&doc.chords, command);
        let expected = Chord::of(command, modifiers, key).unwrap();
        assert!(
            keys.iter().any(|chord| chord.same_as(&expected)),
            "{command:?}"
        );
    }
}

#[test]
fn disables_aliases_double_taps_punctuation_and_numbered_ranges() {
    let data = br#"{
        "tab.newTerminal":null, "tab.newBrowser":false, "terminal.search":[],
        "view.tasks":["Mod+T, Mod++", "mod+t", "DoubleTap+Shift", "F6"],
        "sidebar.left.toggle":"Mod+,",
        "terminal.switchInputSource": "Shift+Space",
        "workspace.selectByIndex": ["Mod+Shift+3","Mod+Shift+7"],
        "TabFromAnotherVersion":"F5","app.settings":[],
        "tab.selectByIndex":[]
    }"#;
    let doc = Document::parse(data).unwrap();
    let keys = |command| current(&doc.chords, command);
    for command in [Command::NewTerminal, Command::NewBrowser, Command::Find] {
        assert!(keys(command).is_empty());
    }
    let tasks = keys(Command::OpenTasks);
    assert_eq!(tasks.len(), 4);
    assert_eq!(tasks[0].key, "T");
    assert_eq!(tasks[1].key, "Plus");
    assert!(tasks[2].double_tap && tasks[2].shift);
    assert_eq!(tasks[3].key, "F6");
    assert_eq!(keys(Command::ToggleSidebar)[0].key, "Comma");
    assert_eq!(keys(Command::SwitchInputSource)[0].key, "Space");
    for i in 1..=9 {
        assert!(keys(Command::SelectTab(i)).is_empty());
        let group = keys(Command::SelectWorkspace(i));
        assert_eq!(group.len(), 1);
        assert_eq!(group[0].key, i.to_string());
        assert!(group[0].shift && group[0].command);
    }
    assert!(doc.warnings[0].contains("TabFromAnotherVersion"));
}

#[test]
fn errors_keep_the_entire_previous_map_and_never_rewrite_the_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join(NAME);
    fs::write(&path, br#"{"view.tasks":"F12"}"#)?;
    let mut chords = Chords::new();
    let mut file = Keybindings::open(temp.path(), &mut chords);
    let working = chords.clone();
    assert!(!working.is_empty());
    for invalid in [
        r#"{"keybindings":{"view.tasks":false,"view.tasks":"F8"}}"#,
        r#"{"version":2}"#,
        r#"{"view.tasks":"Q"}"#,
        r#"{"view.tasks":"Ctrl+Mod+Q"}"#,
        r#"{"view.tasks":"Alt+Shift+DoubleTap"}"#,
        r#"{"view.tasks":"Shift+Space"}"#,
        r#"{"view.tasks":true}"#,
        r#"{"view.tasks":"F6","OpenTasks":"F7"}"#,
        r#"{"view.tasks":"Mod+B"}"#,
        r#"{"view.tasks":"F6","tab.newTerminal":"F6"}"#,
        r#"{"view.tasks":"Alt+Unknown"}"#,
        r#"{"tab.selectByIndex":"Alt+K"}"#,
        r#"{"platforms":false}"#,
        r#"{"keybindings":null}"#,
        r#"["F6"]"#,
        r#"{"view.tasks":"F6""#,
    ] {
        fs::write(&path, invalid)?;
        assert!(!file.reload(&mut chords), "{invalid}");
        assert!(file.problem.is_some(), "{invalid}");
        assert_eq!(chords, working, "{invalid}");
        assert!(file.modify(&mut chords, None).is_err());
        assert_eq!(fs::read_to_string(&path)?, invalid);
    }
    fs::write(&path, "\u{feff}{\"view.tasks\": \"F5\"}")?;
    assert!(file.reload(&mut chords));
    assert_eq!(current(&chords, Command::OpenTasks)[0].key, "F5");
    assert!(file.problem.is_none());
    fs::remove_file(&path)?;
    assert!(file.reload(&mut chords));
    assert!(chords.is_empty());
    Ok(())
}

#[test]
fn stale_writers_cannot_overwrite_a_new_binding_or_a_removed_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join(NAME);
    let (mut a, mut b) = (Chords::new(), Chords::new());
    let mut first = Keybindings::open(temp.path(), &mut a);
    let mut second = Keybindings::open(temp.path(), &mut b);
    let keys = [Chord::of(Command::OpenTasks, Modifiers::NONE, Key::F9).unwrap()];
    first
        .modify(&mut a, Some((Command::OpenTasks, Some(&keys))))
        .unwrap();
    let original = fs::read(&path)?;
    assert!(second.modify(&mut b, None).is_err());
    assert_eq!(fs::read(&path)?, original);
    assert!(b.is_empty());
    assert!(second.reload(&mut b));
    assert_eq!(a, b);
    fs::remove_file(&path)?;
    assert!(first.modify(&mut a, None).is_err());
    assert!(!path.exists());
    assert_eq!(a, b);
    Ok(())
}

#[test]
fn migration_moves_legacy_bindings_out_of_desktop_only_after_a_successful_write() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let profile = temp.path();
    let desktop_path = profile.join("desktop.json");
    let file = profile.join(NAME);
    let old = serde_json::json!({"settings":{
        "shortcuts":{"OpenTasks":{"key":"F6"},"NewTerminal":[]},
        "sidebar_tinted":true
    }});
    fs::write(&desktop_path, old.to_string())?;
    fs::write(&file, "{")?;
    let ctx = egui::Context::default();
    let mut app = Desktop::new(Store::new(profile.to_owned()))?;
    assert!(app.keybindings.problem.is_some());
    assert!(app.settings.sidebar_tinted);
    assert_eq!(
        current(&app.settings.shortcuts, Command::OpenTasks)[0].key,
        "F6"
    );
    app.settings.terminal_first = true;
    app.save_state(&ctx);
    let still: serde_json::Value = serde_json::from_slice(&fs::read(&desktop_path)?)?;
    assert_eq!(still["settings"]["shortcuts"]["OpenTasks"]["key"], "F6");
    assert_eq!(fs::read_to_string(&file)?, "{");
    fs::remove_file(&file)?;
    assert!(app.keybindings.reload(&mut app.settings.shortcuts));
    app.save_state(&ctx);
    let updated: serde_json::Value = serde_json::from_slice(&fs::read(&desktop_path)?)?;
    assert!(updated["settings"].get("shortcuts").is_none());
    drop(app);
    let next = Desktop::new(Store::new(profile.to_owned()))?;
    assert!(next.settings.terminal_first && next.settings.sidebar_tinted);
    assert!(current(&next.settings.shortcuts, Command::NewTerminal).is_empty());
    assert_eq!(
        current(&next.settings.shortcuts, Command::OpenTasks)[0].key,
        "F6"
    );
    Ok(())
}

#[test]
fn symlinks_and_oversized_inputs_are_never_replaced() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join(NAME);
    fs::write(&file, vec![b' '; LIMIT + 1])?;
    let mut chords = Chords::new();
    let mut config = Keybindings::open(temp.path(), &mut chords);
    assert!(config.problem.is_some());
    assert!(config.modify(&mut chords, None).is_err());
    assert_eq!(file.metadata()?.len(), (LIMIT + 1) as u64);
    #[cfg(unix)]
    {
        let other = temp.path().join("elsewhere");
        fs::rename(&file, &other)?;
        fs::write(&other, br#"{"view.tasks":"F8"}"#)?;
        std::os::unix::fs::symlink(&other, &file)?;
        assert!(!config.reload(&mut chords));
        assert!(config.modify(&mut chords, None).is_err());
        assert!(file.is_symlink());
        assert!(chords.is_empty());
    }
    Ok(())
}

#[test]
fn an_editor_save_the_system_never_told_of_is_found() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut keys = Chords::new();
    let mut config = Keybindings::open(temp.path(), &mut keys);
    config.poll(&ctx, &mut keys);
    // The watcher runs, but its notices no longer arrive.
    config.changed = Default::default();
    let until = Instant::now() + Duration::from_secs(60);
    while config.next_read.is_some_and(|at| at <= Instant::now()) || config.reading.is_some() {
        assert!(Instant::now() < until, "the first read never ended");
        config.poll(&ctx, &mut keys);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(temp.path())?;
    tmp.write_all(br#"{"view.tasks":"F6"}"#)?;
    tmp.persist(temp.path().join(NAME))?;
    while keys.is_empty() {
        assert!(Instant::now() < until, "no reload");
        config.poll(&ctx, &mut keys);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(current(&keys, Command::OpenTasks)[0].key, "F6");
    Ok(())
}

#[test]
fn watching_a_profile_detects_an_atomic_editor_save_and_deletion_between_visits() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let target = profile.join(NAME);
    let ctx = egui::Context::default();
    let mut keys = Chords::new();
    let mut config = Keybindings::open(&profile, &mut keys);
    let wait = |config: &mut Keybindings, keys: &mut Chords, expected: Option<&str>| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            config.poll(&ctx, keys);
            if current(keys, Command::OpenTasks)
                .first()
                .map(|chord| chord.key.as_str())
                == expected
            {
                return;
            }
            assert!(
                Instant::now() < until,
                "no reload, error {:?}",
                config.problem
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    config.poll(&ctx, &mut keys);
    let replace = |data: &[u8]| -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(&profile)?;
        tmp.write_all(data)?;
        tmp.persist(&target)?;
        Ok(())
    };
    replace(br#"{"view.tasks":"F6"}"#)?;
    wait(&mut config, &mut keys, Some("F6"));
    replace(br#"{"view.tasks":"F8"}"#)?;
    wait(&mut config, &mut keys, Some("F8"));
    fs::remove_file(target)?;
    wait(&mut config, &mut keys, None);
    Ok(())
}

fn replace(h: &mut egui_kittest::Harness<'_, Desktop>, text: &str) {
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Paste(text.into()));
    h.run_steps(3);
}

fn editor_text(h: &egui_kittest::Harness<'_, Desktop>) -> String {
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .value()
        .unwrap_or_default()
}

#[test]
fn editor_saves_and_reloads_in_place_and_stale_drafts_do_not_erase_external_edits() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    let file = h.state().store.profile_dir().join(NAME);
    h.state_mut().page = Page::Settings;
    h.state_mut().settings_pane = Pane::Shortcuts;
    h.run_steps(4);
    h.get_by_label("Edit file in Ruca").click();
    h.run_steps(4);
    h.get_by_label("Edit keybindings.json");
    let editor = h
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .rect();
    let save = h.get_by_label("Save keybindings").rect();
    assert!(editor.bottom() <= save.top() && save.top() - editor.bottom() < 24.);
    let asked = crate::unsent::tests::asked;
    assert!(asked(&h).is_empty(), "nothing is changed");
    replace(&mut h, r#"{"sidebar.left.toggle":"Mod+L"}"#);
    assert_eq!(asked(&h), ["Keyboard shortcuts in keybindings.json"]);
    h.get_by_label("Save keybindings").click();
    h.run_steps(4);
    h.get_by_label_contains("is assigned to both");
    assert!(!file.exists());
    assert!(h.state().settings.shortcuts.is_empty());
    replace(&mut h, r#"{"sidebar.left.toggle":"F9"}"#);
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(4);
    assert!(h.query_by_label("Edit keybindings.json").is_none());
    assert_eq!(
        fs::read_to_string(&file)?,
        r#"{"sidebar.left.toggle":"F9"}"#
    );
    assert_eq!(
        current(&h.state().settings.shortcuts, Command::ToggleSidebar)[0].key,
        "F9"
    );
    h.get_by_label("Edit file in Ruca").click();
    h.run_steps(4);
    replace(&mut h, r#"{"sidebar.left.toggle":"F8"}"#);
    fs::write(&file, r#"{"sidebar.left.toggle":"F6"}"#)?;
    h.get_by_label("Save keybindings").click();
    h.run_steps(4);
    h.get_by_label_contains("changed on disk");
    assert_eq!(
        fs::read_to_string(&file)?,
        r#"{"sidebar.left.toggle":"F6"}"#
    );
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    h.get_by_label("Keep editing").click();
    h.run_steps(4);
    assert_eq!(editor_text(&h), r#"{"sidebar.left.toggle":"F8"}"#);
    h.get_by_label("Copy draft").click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(
                r#"{"sidebar.left.toggle":"F8"}"#.into()
            ))
    );
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    h.get_by_label("Discard changes").click();
    h.run_steps(4);
    h.get_by_label("Reload from disk").click();
    h.run_steps(4);
    assert!(h.state().sidebar_open);
    h.key_press(Key::F9);
    h.run_steps(2);
    assert!(h.state().sidebar_open);
    h.key_press(Key::F6);
    h.run_steps(2);
    assert!(!h.state().sidebar_open);
    h.key_press(Key::F6);
    h.run_steps(2);
    assert!(h.state().sidebar_open);
    Ok(())
}

#[test]
fn escape_backdrop_and_reload_never_drop_an_unconfirmed_edit() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    let path = h.state().store.profile_dir().join(NAME);
    h.state_mut().page = Page::Settings;
    h.state_mut().settings_pane = Pane::Shortcuts;
    h.run_steps(4);
    h.get_by_label("Edit file in Ruca").click();
    h.run_steps(4);
    let draft = r#"{"view.tasks":"F7"}"#;
    replace(&mut h, draft);
    h.key_press(Key::Escape);
    h.run_steps(4);
    h.get_by_label("Discard unsaved keybindings?");
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert_eq!(editor_text(&h), draft);
    let pos = egui::pos2(22., 700.);
    for pressed in [true, false] {
        h.input_mut().events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.step();
    }
    h.run_steps(4);
    h.get_by_label("Keep editing").click();
    h.run_steps(4);
    assert_eq!(editor_text(&h), draft);
    assert!(!path.exists());
    let external = r#"{"view.tasks":"F5"}"#;
    fs::write(&path, external)?;
    h.get_by_label("Reload editor").click();
    h.run_steps(4);
    h.get_by_label("Keep editing").click();
    h.run_steps(4);
    assert_eq!(editor_text(&h), draft);
    h.get_by_label("Reload editor").click();
    h.run_steps(4);
    h.get_by_label("Discard and reload").click();
    h.run_steps(5);
    assert_eq!(editor_text(&h), external);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(editor_text(&h), external);
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(h.query_by_label("Discard unsaved keybindings?").is_none());
    assert!(h.query_by_label("Edit keybindings.json").is_none());
    assert_eq!(fs::read_to_string(path)?, external);
    Ok(())
}
