use super::*;
use crate::{
    shortcuts::{Bound, Chord, name, said},
    split::Ratio,
    tabs::Tabs,
    workbench::{Path, tab_flow_tests::split},
};
use eframe::egui::{self, Event, Key, Modifiers};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use rusqlite::Connection;
use std::{fs, io};

type Window = Harness<'static, Desktop>;

/// A session that runs without a worker: what is typed stays in its queue.
struct Shell {
    db: Connection,
    _owner: fs::File,
}

impl Shell {
    fn start(app: &Desktop, path: &Path) -> io::Result<(Self, Terminal)> {
        let old = app.sessions.list()?;
        // A directory is no worker, so nothing starts.
        assert!(app.sessions.start(path, &[], path).is_err());
        let new = app.sessions.list()?;
        let new = new.iter().find(|info| !old.iter().any(|o| o.id == info.id));
        let id = new.unwrap().id;
        let profile = app.store.profile_dir().join("sessions");
        let dir = profile.join(id.to_string());
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("owner.lock"))?;
        owner.lock()?;
        let db = Connection::open(dir.join("session.sqlite3")).unwrap();
        db.execute("UPDATE session SET state='running', error=NULL, stop=0", [])
            .unwrap();
        let mut terminal = Terminal::attach_with_scrollback(app.sessions.open(id)?, 1000)?;
        // A program that is no shell Ruca knows to redraw its line.
        terminal.title = "cat".into();
        let shell = Self { db, _owner: owner };
        Ok((shell, terminal))
    }

    fn typed(&self) -> Vec<u8> {
        let mut rows = self
            .db
            .prepare("SELECT data FROM input ORDER BY id")
            .unwrap();
        rows.query_map([], |row| row.get::<_, Vec<u8>>(0))
            .unwrap()
            .flat_map(Result::unwrap)
            .collect()
    }
}

/// Two panes side by side, the second with the keyboard.
fn panes(root: &Path) -> io::Result<(Window, [Shell; 2])> {
    let project = root.join("project");
    fs::create_dir(&project)?;
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    (app.sidebar_open, app.right_sidebar_open) = (false, false);
    let path = app.workspace.clone().unwrap();
    let (a, mut first) = Shell::start(&app, &path)?;
    let (b, second) = Shell::start(&app, &path)?;
    first.defer_focus();
    let split = Split::Branch {
        ratio: serde_json::from_str::<Ratio>("0.3")?,
        down: false,
        first: Box::new(Split::Leaf(first)),
        second: Box::new(Split::Leaf(second)),
    };
    app.benches
        .insert(path, Tabs::new(vec![Tab::Terminal(split)], 0));
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok((h, [a, b]))
}

fn front(h: &mut Window) -> &mut Split<Terminal> {
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.benches
        .get_mut(&path)
        .unwrap()
        .terminals_mut()
        .next()
        .unwrap()
}

fn bind(h: &mut Window, command: Command, key: Key) {
    let chord = Chord::of(command, Modifiers::NONE, key).unwrap();
    let keys = &mut h.state_mut().settings.shortcuts;
    keys.insert(name(command), chord.into());
    h.run_steps(2);
}

fn press(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(6);
}

fn double_tap(h: &mut Window, modifier: Modifiers) {
    for held in [modifier, Modifiers::NONE, modifier, Modifiers::NONE] {
        h.input_mut().modifiers = held;
        h.step();
    }
    h.run_steps(5);
}

fn text(h: &mut Window, at: usize) -> String {
    let pane = &mut front(h).leaves_mut().swap_remove(at);
    pane.select_all();
    let text = pane.selected_text().unwrap_or_default();
    text.trim_end().to_owned()
}

#[test]
fn clear_keeps_the_line_of_the_cursor_and_types_only_where_that_redraws_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [other, shell]) = panes(root.path())?;
    bind(&mut h, Command::ClearTerminal, Key::F9);
    let old = "old\r\n".repeat(80);
    for pane in front(&mut h).leaves_mut() {
        pane.seed_find_rows(&format!("{old}$ typed\x1b[2D"));
    }
    press(&mut h, Key::F9);
    // It reads whole lines: Control+L would become a part of one.
    assert_eq!(text(&mut h, 1), "$ typed");
    assert!(shell.typed().is_empty() && other.typed().is_empty());
    assert!(text(&mut h, 0).starts_with("old\nold"));
    // The cursor kept its place in the line.
    front(&mut h).focused_mut().seed_find_rows("ED");
    assert_eq!(text(&mut h, 1), "$ typED");

    // Claude Code draws its screen again on Control+L. Droid changes what its agent may do, and
    // what runs in a shell that cannot be looked into may do anything.
    for (program, typed) in [("droid", 0), ("Shell", 0), ("claude", 1)] {
        let pane = front(&mut h).focused_mut();
        pane.title = program.into();
        pane.seed_find_rows("\x1b[?2004h\r\nold\r\n$ ");
        press(&mut h, Key::F9);
        assert_eq!(text(&mut h, 1), "$", "{program}");
        assert_eq!(shell.typed().len(), typed, "{program}");
    }
    assert_eq!(shell.typed(), b"\x0c");
    assert!(other.typed().is_empty());

    // A full-screen program keeps what it shows, and gets the key itself.
    front(&mut h)
        .focused_mut()
        .seed_find_rows("\x1b[?1049h\x1b[Hprogram");
    assert!(!h.state().acts(Command::ClearTerminal));
    press(&mut h, Key::F9);
    assert_eq!(text(&mut h, 1), "program");
    assert_eq!(shell.typed(), b"\x0c\x1b[20~");
    Ok(())
}

#[cfg(unix)]
#[test]
fn clear_has_a_shell_draw_its_prompt_again_only_while_it_runs_nothing() -> io::Result<()> {
    use std::process::{Command as Process, Stdio};
    let root = tempfile::tempdir()?;
    let (mut h, [_, shell]) = panes(root.path())?;
    shell
        .db
        .execute_batch("CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER)")
        .unwrap();
    let born = |pid| ruca_sessions::resources::birth(pid).unwrap();
    let worker = std::process::id();
    // Each ends with its input, one with a program of its own.
    for (script, busy) in [("cat; :", true), ("exec cat", false)] {
        let mut process = Process::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        shell.db.execute("DELETE FROM resource_root", []).unwrap();
        shell
            .db
            .execute(
                "INSERT INTO resource_root VALUES(?,?,?,?)",
                (worker, born(worker), process.id(), born(process.id())),
            )
            .unwrap();
        let pane = front(&mut h).focused_mut();
        pane.title = "Shell".into();
        let late = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while busy && !pane.runs_command() {
            assert!(std::time::Instant::now() < late);
            std::thread::yield_now();
        }
        pane.seed_find_rows("\x1b[?2004h\r\nold\r\n$ ");
        pane.clear();
        assert_eq!(text(&mut h, 1), "$");
        assert_eq!(shell.typed().is_empty(), busy);
        drop(process.stdin.take());
        process.wait()?;
    }
    assert_eq!(shell.typed(), b"\x0c");
    Ok(())
}

#[test]
fn a_pane_s_title_is_set_and_cleared_by_keys_and_no_letter_reaches_a_shell() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, shells) = panes(root.path())?;
    bind(&mut h, Command::SetPaneTitle, Key::F9);
    bind(&mut h, Command::ClearPaneTitle, Key::F8);
    let input = front(&mut h).focused().input_id();
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    // Without a title there is none to clear, and the program gets the key.
    assert!(!h.state().acts(Command::ClearPaneTitle));
    press(&mut h, Key::F8);
    assert_eq!(shells[1].typed(), b"\x1b[19~");

    press(&mut h, Key::F9);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("build".into()));
    h.run_steps(2);
    // Again, with the field open: what was typed stays.
    press(&mut h, Key::F9);
    press(&mut h, Key::Enter);
    let names = |h: &mut Window| -> Vec<Option<String>> {
        let panes = front(h).leaves();
        panes.iter().map(|pane| pane.name.clone()).collect()
    };
    assert_eq!(names(&mut h), [None, Some("build".to_owned())]);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    // Escape gives up a change, and stays out of the terminal as Enter did.
    press(&mut h, Key::F9);
    h.input_mut().events.push(Event::Text(" two".into()));
    h.run_steps(2);
    press(&mut h, Key::Escape);
    assert_eq!(names(&mut h), [None, Some("build".to_owned())]);
    assert_eq!(shells[1].typed(), b"\x1b[19~");
    press(&mut h, Key::F8);
    assert_eq!(names(&mut h), [None, None]);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert_eq!(shells[1].typed(), b"\x1b[19~");
    assert!(shells[0].typed().is_empty());

    // Typed and entered at once, it all stays with the field.
    press(&mut h, Key::F9);
    h.input_mut().events.push(Event::Text("!".into()));
    press(&mut h, Key::Enter);
    let name = names(&mut h)[1].clone().unwrap();
    assert!(name.ends_with('!'));
    assert_eq!(shells[1].typed(), b"\x1b[19~");
    // So does the key that picks a row of the title's menu.
    h.get_by_label(&format!("Rename pane {name}"))
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Clear Pane Title").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(names(&mut h), [None, None]);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    assert_eq!(shells[1].typed(), b"\x1b[19~");

    // From the palette the field gets the keyboard, too.
    h.state_mut().palette = Some("set title".into());
    h.run_steps(4);
    press(&mut h, Key::Enter);
    assert!(front(&mut h).focused().naming.is_some());
    h.input_mut().events.push(Event::Text("!".into()));
    h.run_steps(2);
    let naming = front(&mut h).focused().naming.clone();
    assert!(naming.unwrap().ends_with('!'));
    Ok(())
}

#[test]
fn pane_sizes_are_equalized_only_while_several_panes_show() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _shells) = panes(root.path())?;
    bind(&mut h, Command::EqualizePanes, Key::F9);
    let even = |h: &mut Window| matches!(front(h), Split::Branch { ratio, .. } if ratio.is_auto());
    front(&mut h).focused_mut().expanded = true;
    h.run_steps(2);
    press(&mut h, Key::F9);
    assert!(!even(&mut h));
    front(&mut h).focused_mut().expanded = false;
    h.run_steps(2);
    press(&mut h, Key::F9);
    assert!(even(&mut h));
    Ok(())
}

#[test]
fn a_text_field_elsewhere_keeps_the_keys_of_a_pane_s_commands() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, shells) = panes(root.path())?;
    bind(&mut h, Command::SetPaneTitle, Key::F9);
    h.state_mut().right_sidebar_open = true;
    h.state_mut().search.find();
    h.run_steps(5);
    let field = h.ctx.memory(|m| m.focused()).unwrap();
    assert!(TextEdit::load_state(&h.ctx, field).is_some());
    press(&mut h, Key::F9);
    assert!(front(&mut h).focused().naming.is_none());
    let plugins = |h: &Window| !h.state().away(&h.ctx).contains(&Command::OpenPlugins);
    assert!(!plugins(&h));
    // The search of the pane itself is a part of it.
    front(&mut h).focused_mut().open_find();
    h.ctx.memory_mut(|m| m.surrender_focus(field));
    h.run_steps(4);
    let find = h.ctx.memory(|m| m.focused()).unwrap();
    assert!(front(&mut h).focused().owns_field(find));
    // Closing it with Escape is nothing the program sees.
    press(&mut h, Key::Escape);
    let pane = front(&mut h).focused_mut();
    assert!(pane.find.is_none());
    pane.open_find();
    h.run_steps(4);
    assert!(shells.iter().all(|shell| shell.typed().is_empty()));
    // In the message of a pane's chat, Open plugins runs as in any chat.
    let message = front(&mut h).focused().input_id();
    TextEdit::store_state(&h.ctx, message, Default::default());
    assert!(!plugins(&h));
    h.ctx.memory_mut(|m| m.request_focus(message));
    assert!(plugins(&h));
    press(&mut h, Key::F9);
    assert!(front(&mut h).focused().naming.is_some());
    Ok(())
}

#[test]
fn keys_move_the_active_tab_inside_its_own_group() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    bind(&mut h, Command::MoveTabRight, Key::F9);
    bind(&mut h, Command::MoveTabLeft, Key::F8);
    let order = |h: &Window, second| -> Vec<String> {
        let tabs = &h.state().benches[&path];
        let strip = tabs.group_indices(second);
        strip.into_iter().map(|i| tabs.title(i)).collect()
    };
    let others = order(&h, false);
    assert_eq!(order(&h, true), ["three.txt", "four.txt", "five.txt"]);
    press(&mut h, Key::F9);
    assert_eq!(order(&h, true), ["three.txt", "five.txt", "four.txt"]);
    // At the end of its strip there is nowhere to go.
    assert!(!h.state().acts(Command::MoveTabRight));
    press(&mut h, Key::F9);
    press(&mut h, Key::F8);
    press(&mut h, Key::F8);
    assert_eq!(order(&h, true), ["four.txt", "three.txt", "five.txt"]);
    assert_eq!(order(&h, false), others);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.title(tabs.front), "four.txt");

    // A held key moves it once.
    for repeat in [false, true, true] {
        h.input_mut().events.push(Event::Key {
            key: Key::F9,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
    assert_eq!(order(&h, true), ["three.txt", "four.txt", "five.txt"]);

    // The tab's menu says the keys.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "four.txt")
        .click_secondary();
    h.run_steps(3);
    let row = h.get_by_label("Move Left");
    let chord = Chord::of(Command::MoveTabLeft, Modifiers::NONE, Key::F8).unwrap();
    assert_eq!(
        row.accesskit_node().data().keyboard_shortcut(),
        Some(said(&h.ctx, &chord).as_str())
    );
    Ok(())
}

#[test]
fn quick_commands_open_in_the_active_strip_by_a_double_tap_and_give_the_keyboard_back()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let tap = Chord::of_binding(Modifiers::SHIFT, None);
    let command = Command::QuickCommands;
    let keys = &mut h.state_mut().settings.shortcuts;
    keys.insert(name(command), Bound::Many(vec![tap]));
    h.run_steps(2);
    // The second strip shows no menu while there is nothing to run.
    assert!(!h.state().acts(command));
    double_tap(&mut h, Modifiers::SHIFT);
    assert!(!egui::Popup::is_any_open(&h.ctx));

    h.state_mut().settings.quick_commands = vec![crate::state::QuickCommand {
        label: "Check".into(),
        text: "echo test".into(),
        ..Default::default()
    }];
    let editor = {
        let tabs = &h.state().benches[&path];
        tabs.editor_id(&path, Path::new("four.txt")).with("source")
    };
    h.ctx.memory_mut(|m| m.request_focus(editor));
    h.run_steps(3);
    double_tap(&mut h, Modifiers::SHIFT);
    assert!(egui::Popup::is_any_open(&h.ctx));
    let menu = h.get_by_label("Add command…").rect();
    // Under the strip of the group with the keyboard, which is on the right.
    assert!(menu.left() > 700., "{menu:?}");
    let focused = h.ctx.memory(|m| m.focused()).unwrap();
    assert_ne!(focused, editor);
    let at = h.ctx.read_response(focused).unwrap().rect;
    assert!(at.top() > 30., "the menu has the keyboard: {at:?}");
    press(&mut h, Key::Escape);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(editor));
    // Opened and closed by the same keys.
    double_tap(&mut h, Modifiers::SHIFT);
    assert!(egui::Popup::is_any_open(&h.ctx));
    double_tap(&mut h, Modifiers::SHIFT);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(editor));
    Ok(())
}

#[test]
fn the_palette_lists_what_has_something_to_act_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, shells) = panes(root.path())?;
    let mut listed = |query: &str, title: &str| {
        h.state_mut().palette = Some(query.into());
        h.run_steps(4);
        let found = h.query_all_by_label_contains(title).next().is_some();
        h.state_mut().palette = None;
        h.run_steps(2);
        found
    };
    assert!(listed("clear active", "Clear active pane"));
    assert!(listed("equalize", "Equalize pane sizes"));
    // No title, no session of an agent, no chat, no second tab, no Git, no agent.
    for (query, title) in [
        ("clear pane", "Clear pane title"),
        ("copy session", "Copy Session ID"),
        ("switch between", "Switch between Chat UI"),
        ("move active", "Move active tab"),
        ("show checks", "Show checks"),
        ("child work", "Toggle child workspaces"),
        ("delete work", "Delete workspace"),
        ("dotfiles", "Toggle dotfiles"),
        ("new gemini", "New gemini tab"),
    ] {
        assert!(!listed(query, title), "{title}");
    }
    // The palette's own keys went to nobody else.
    assert!(shells.iter().all(|shell| shell.typed().is_empty()));
    Ok(())
}

#[test]
fn the_other_commands_act_where_they_have_meaning() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut().right_sidebar_open = false;
    h.run_steps(2);
    // A folder that is no repository has no checks.
    h.state_mut().run_command(&ctx, Command::Checks);
    assert!(!h.state().right_sidebar_open);
    let project = h.state_mut().project.as_mut().unwrap();
    project.kind = ruca_workspace::ProjectKind::Git;
    h.state_mut().run_command(&ctx, Command::Checks);
    assert!(h.state().right_sidebar_open);
    assert!(h.state().activity == Activity::Checks);
    h.state_mut().project.as_mut().unwrap().kind = ruca_workspace::ProjectKind::Folder;

    // The file tree's keys count only while it has the keyboard.
    let both = Modifiers::COMMAND | Modifiers::SHIFT;
    let dotfiles = |h: &mut Window| {
        h.key_press_modifiers(both, Key::Period);
        h.run_steps(3);
        h.state().settings.show_dotfiles
    };
    let app = h.state_mut();
    app.show_activity(Activity::Explorer);
    app.tree_keys = false;
    h.run_steps(3);
    assert!(dotfiles(&mut h));
    h.state_mut().tree_keys = true;
    ctx.memory_mut(|m| m.focused().map(|id| m.surrender_focus(id)));
    h.run_steps(1);
    assert!(!dotfiles(&mut h));
    assert!(dotfiles(&mut h));

    // Delete workspace asks about the card with the list's keyboard, and only then.
    let delete = |h: &mut Window| {
        h.key_press_modifiers(both, Key::Backspace);
        h.step();
        let app = h.state();
        app.removal.is_some() || app.prompt.is_some() || app.error.is_some()
    };
    assert!(!delete(&mut h));
    let card = h.state().card_order[0].clone();
    // Out of sight, the list has no keyboard.
    let hidden: [fn(&mut Desktop, bool); 2] = [
        |app, on| app.sidebar_open = !on,
        |app, on| app.activity_view = on,
    ];
    for hide in hidden {
        h.state_mut().list_cursor = Some(card.clone());
        h.run_steps(1);
        assert!(h.state().acts(Command::DeleteWorkspace));
        hide(h.state_mut(), true);
        assert!(!delete(&mut h));
        hide(h.state_mut(), false);
        h.run_steps(2);
    }
    h.state_mut().list_cursor = Some(card.clone());
    h.run_steps(1);
    assert!(h.state().list_cursor == Some(card.clone()));
    assert!(delete(&mut h));
    assert!(card.1.is_dir());

    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::OpenPlugins);
    assert!(h.state().page == Page::Settings);
    assert!(h.state().settings_pane == crate::settings::Pane::Plugins);
    Ok(())
}

#[test]
fn an_agent_s_command_is_listed_for_an_installed_one_and_starts_no_other() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let bin = root.path().join("bin");
    fs::create_dir(&bin)?;
    let file = bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    fs::write(&file, "fixture only")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    }
    let app = h.state_mut();
    app.agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    app.page = Page::Settings;
    app.settings_pane = crate::settings::Pane::Shortcuts;
    app.shortcut_search = "tab.newagent.".into();
    h.run_steps(4);
    h.get_by_label("New codex tab");
    assert!(h.query_by_label("New gemini tab").is_none());
    // One whose agent went away stays while it has keys, to take them off it.
    let gemini = Command::NewAgentTab("gemini");
    bind(&mut h, gemini, Key::F9);
    h.run_steps(2);
    h.get_by_label("New gemini tab");
    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    assert!(h.state().acts(Command::NewAgentTab("codex")));
    press(&mut h, Key::F9);
    assert!(h.state().session_starts.is_empty());
    Ok(())
}

#[test]
fn the_key_that_picks_a_tab_is_not_for_its_terminal() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, shells) = panes(root.path())?;
    let input = front(&mut h).focused().input_id();
    for key in [Key::Enter, Key::Space] {
        h.get_by_role_and_label(egui::accesskit::Role::Button, "project")
            .focus();
        h.run_steps(2);
        assert_ne!(h.ctx.memory(|m| m.focused()), Some(input));
        if key == Key::Space {
            h.input_mut().events.push(Event::Text(" ".into()));
        }
        press(&mut h, key);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    }
    assert!(shells.iter().all(|shell| shell.typed().is_empty()));
    Ok(())
}

#[test]
fn the_editor_s_keys_are_the_shell_s_in_a_terminal() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [other, shell]) = panes(root.path())?;
    let wrap = h.state().settings.word_wrap;
    press(&mut h, Key::F3);
    assert_eq!(shell.typed(), b"\x1bOR");
    let writes = if cfg!(target_os = "macos") { "Ω" } else { "z" };
    let events = &mut h.input_mut().events;
    events.push(Event::Key {
        key: Key::Z,
        physical_key: Some(Key::Z),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::ALT,
    });
    events.push(Event::Text(writes.into()));
    h.run_steps(4);
    let typed = String::from_utf8(shell.typed()).unwrap();
    assert!(typed.len() > 3 && typed.ends_with(writes), "{typed:?}");
    assert!(other.typed().is_empty());
    assert_eq!(h.state().settings.word_wrap, wrap);
    for command in [
        Command::ReplaceInEditor,
        Command::ToggleWordWrap,
        Command::CopyContext,
    ] {
        assert!(!h.state().palette_lists(&h.ctx, command), "{command:?}");
    }
    Ok(())
}

#[test]
fn the_next_and_the_previous_workspace_open_from_the_other_pages() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::pair(root.path())?;
    crate::tests::visit(&mut h, 0);
    let keys = Modifiers::COMMAND | Modifiers::SHIFT;
    let open = |h: &Window| h.state().project.as_ref().unwrap().name.clone();
    // On these pages the list is not in view: neither in the rail, nor once it is closed.
    h.state_mut().settings.app_rail = true;
    let names = ["beta", "alpha", "beta", "alpha"];
    let pages = [
        Page::Tasks,
        Page::Automations,
        Page::Skills,
        Page::Artifacts,
    ];
    for (page, name) in pages.into_iter().zip(names) {
        h.state_mut().page = page;
        h.state_mut().sidebar_open = page != Page::Skills;
        // As right after the start on such a page.
        h.state_mut().card_order.clear();
        h.run_steps(2);
        assert!(h.state().palette_lists(&h.ctx, Command::NextWorkspace));
        let key = match page {
            Page::Automations => Key::ArrowUp,
            _ => Key::ArrowDown,
        };
        h.key_press_modifiers(keys, key);
        h.run_steps(4);
        assert_eq!(open(&h), name);
        assert!(h.state().page == Page::Workbench);
    }
    // One step from a workspace that the list does not have goes to its end.
    let hidden = h.state().project.as_ref().unwrap().path.clone();
    h.state_mut().settings.hidden_projects = vec![hidden.to_string_lossy().into()];
    assert!(h.state().palette_lists(&h.ctx, Command::PreviousWorkspace));
    h.state_mut().step_workspace(false);
    h.run_steps(3);
    assert_eq!(open(&h), "beta");
    assert!(!h.state().palette_lists(&h.ctx, Command::PreviousWorkspace));

    // The only one stays as it is, with what was typed.
    h.state_mut()
        .explorer
        .as_mut()
        .unwrap()
        .preview("notes".into())?;
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .push('!');
    h.state_mut().page = Page::Tasks;
    h.run_steps(2);
    h.key_press_modifiers(keys, Key::ArrowDown);
    h.run_steps(3);
    assert!(h.state().page == Page::Workbench && h.state().next.is_none());
    assert!(h.state().has_edits());
    // A step away asks, as a click on a card does.
    h.state_mut().settings.hidden_projects.clear();
    h.state_mut().page = Page::Tasks;
    h.key_press_modifiers(keys, Key::ArrowDown);
    h.run_steps(3);
    h.get_by_label("Unsaved Changes");
    assert_eq!(open(&h), "beta");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Unsaved Changes").is_none());
    assert!(h.state().page == Page::Tasks && h.state().has_edits());

    // The number of a card counts too while the list is closed.
    h.state_mut().explorer.as_mut().unwrap().documents[0].discard();
    h.state_mut().page = Page::Workbench;
    h.state_mut().sidebar_open = false;
    h.state_mut().card_order.clear();
    for (number, name) in [(1, "alpha"), (2, "beta")] {
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command(&ctx, Command::SelectWorkspace(number));
        h.run_steps(3);
        assert_eq!(open(&h), name);
    }

    // The list gets the keyboard on its open card, though it was not in view till now.
    h.state_mut().card_order.clear();
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::FocusWorkspaces);
    assert_eq!(h.state().list_position(), Some(1));
    Ok(())
}

#[test]
fn a_terminal_beside_a_diff_keeps_the_keys_of_find() -> io::Result<()> {
    use crate::review::file::{Source, Target, View};
    let root = tempfile::tempdir()?;
    let (mut h, [shell, _other]) = panes(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    // The tab of a diff stays in a project with Git only.
    h.state_mut().project.as_mut().unwrap().kind = ruca_workspace::ProjectKind::Git;
    let target = Target {
        path: "file".into(),
        old_path: None,
        source: Source::Unstaged,
    };
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(Tab::Diff(View::new(target, false)));
    let at = tabs.front;
    tabs.show_beside(0);
    h.run_steps(4);
    // As it is when the shell gets the keyboard and its tab is not in front yet.
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.focus(at);
    tabs.show_beside(0);
    let pane = front(&mut h).leaves()[0].input_id();
    let asked = |h: &Window| {
        let ask = || crate::find::asked(&h.ctx, egui::Id::NULL);
        crate::find::offer(&h.ctx, crate::find::Place::Front, ask)
    };
    let app = h.state();
    assert!(matches!(app.front_tab(), Some(Tab::Diff(_))));
    h.ctx.memory_mut(|m| m.request_focus(pane));
    app.find_in_front(&h.ctx, crate::find::Ask::Open);
    assert_eq!(asked(&h), None);
    h.ctx.memory_mut(|m| m.surrender_focus(pane));
    app.find_in_front(&h.ctx, crate::find::Ask::Open);
    assert_eq!(asked(&h), Some(crate::find::Ask::Open));
    // A step is typed into it as well.
    h.ctx.memory_mut(|m| m.request_focus(pane));
    press(&mut h, Key::F3);
    assert_eq!(shell.typed(), b"\x1bOR");
    Ok(())
}

#[test]
fn a_key_leads_out_of_a_terminal_and_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, shells) = panes(root.path())?;
    let input = front(&mut h).focused().input_id();
    let has = |h: &Window| h.ctx.memory(|m| m.has_focus(input));
    // What a screen reader says of it are the keys that do so.
    let says = |h: &Window, keys: &str| {
        let mut all = h.get_all_by_role(egui::accesskit::Role::Terminal);
        let told = format!("{keys} leaves the terminal.");
        all.all(|t| t.accesskit_node().description().as_deref() == Some(&told))
    };
    let usual = if cfg!(target_os = "macos") {
        "Cmd+F6"
    } else {
        "Ctrl+F6"
    };
    assert!(has(&h) && says(&h, usual));
    h.key_press_modifiers(Modifiers::COMMAND, Key::F6);
    h.run_steps(4);
    assert!(!has(&h));
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::F6);
    h.run_steps(4);
    assert!(has(&h));
    bind(&mut h, Command::NextRegion, Key::F9);
    assert!(says(&h, "F9"));
    press(&mut h, Key::F9);
    assert!(!has(&h));
    assert!(shells.iter().all(|shell| shell.typed().is_empty()));
    Ok(())
}

#[test]
fn escape_reaches_the_program_unless_something_lies_over_its_terminal() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, [_, shell]) = panes(root.path())?;
    let input = front(&mut h).focused().input_id();
    h.state_mut().board_open = true;
    h.run_steps(3);
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.run_steps(2);
    press(&mut h, Key::Escape);
    assert_eq!(shell.typed(), b"\x1b");
    assert!(h.state().board_open);
    // Its own menu, and the actions of a link.
    let at = h.ctx.read_response(input).unwrap().rect.center();
    h.input_mut().events.push(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(2);
    }
    assert!(egui::Popup::is_any_open(&h.ctx));
    press(&mut h, Key::Escape);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    let link = crate::terminal::Link::Url("https://example.org".into());
    h.state_mut().link_actions = Some((link, at));
    h.run_steps(2);
    press(&mut h, Key::Escape);
    assert!(h.state().link_actions.is_none());
    assert_eq!(shell.typed(), b"\x1b");
    assert!(h.state().board_open);
    Ok(())
}
