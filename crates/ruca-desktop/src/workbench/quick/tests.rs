use super::*;
use crate::workbench::tab_flow_tests::split;
use egui_kittest::{Harness, kittest::Queryable};
use rusqlite::Connection;
use std::{
    fs, io,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

struct Shell {
    id: Uuid,
    db: Connection,
    _owner: fs::File,
}

impl Shell {
    fn new(h: &Window, path: &Path) -> io::Result<Self> {
        // A directory cannot start a worker. Hold its lease and inspect its
        // real input queue instead of executing the example command.
        let sessions = &h.state().sessions;
        let old = sessions.list()?;
        assert!(sessions.start(path, &[], path).is_err());
        let id = sessions
            .list()?
            .into_iter()
            .find(|info| !old.iter().any(|s| s.id == info.id))
            .unwrap()
            .id;
        let dir = h
            .state()
            .store
            .profile_dir()
            .join("sessions")
            .join(id.to_string());
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("owner.lock"))?;
        owner.lock()?;
        let db = Connection::open(dir.join("session.sqlite3")).unwrap();
        db.execute("UPDATE session SET state='running', error=NULL, stop=0", [])
            .unwrap();
        h.ctx
            .data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), id));
        Ok(Self {
            id,
            db,
            _owner: owner,
        })
    }

    fn input(&self) -> Vec<Vec<u8>> {
        self.db
            .prepare("SELECT data FROM input ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

fn settle(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !h.state().session_starts.is_empty() {
        h.run_steps(2);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.run_steps(3);
}

fn command(label: &str, text: &str) -> QuickCommand {
    QuickCommand {
        label: label.into(),
        text: text.into(),
        ..Default::default()
    }
}

#[test]
fn each_strip_opens_a_fresh_target_and_keeps_its_own_last_command() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let mut project = command("Preview", "echo sample");
    project.append_enter = false;
    project.project = Some(
        h.state()
            .project
            .as_ref()
            .unwrap()
            .path
            .display()
            .to_string(),
    );
    let global = command("Check", "echo test");
    h.state_mut().settings.quick_commands = vec![global.clone(), project.clone()];
    h.run_steps(4);
    assert_eq!(h.get_all_by_label("New tab").count(), 2);
    let first = Shell::new(&h, &path)?;
    let left = h
        .get_all_by_label("Insert quick command · Preview")
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap();
    left.click();
    h.run_steps(2);
    settle(&mut h);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), 6);
    assert!(!tabs.in_group(tabs.front));
    assert!(tabs.list[tabs.front].has_session(first.id));
    assert_eq!(tabs.title(tabs.front), "Preview");
    assert_eq!(first.input(), [b"echo sample".to_vec()]);
    let right = h
        .get_all_by_label("More quick commands")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap();
    right.click();
    h.run_steps(3);
    let second = Shell::new(&h, &path)?;
    h.get_by_label("Check").click();
    h.run_steps(2);
    settle(&mut h);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), 7);
    assert!(tabs.in_group(tabs.front));
    assert!(tabs.list[tabs.front].has_session(second.id));
    assert_eq!(tabs.title(tabs.front), "Check");
    assert_eq!(first.input(), [b"echo sample".to_vec()]);
    assert_eq!(second.input(), [b"echo test\r".to_vec()]);
    assert_eq!(tabs.recent_quick[0].as_deref(), Some(&project));
    assert_eq!(tabs.recent_quick[1].as_deref(), Some(&global));
    h.get_by_label("Run quick command · Check");
    h.get_by_label("Insert quick command · Preview");
    h.state_mut().settings.quick_commands.remove(0);
    h.run_steps(3);
    assert_eq!(
        h.get_all_by_label("Insert quick command · Preview").count(),
        2
    );
    Ok(())
}

#[test]
fn a_cancelled_launch_and_a_rejected_shell_cannot_redirect_input_to_another_tab() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), true, true)?;
    let ctx = h.ctx.clone();
    let pending = Shell::new(&h, &path)?;
    let one = command("One", "echo one");
    let two = command("Two", "echo two");
    h.state_mut().settings.quick_commands = vec![one.clone(), two.clone()];
    h.state_mut().quick_in_group(&ctx, &path, true, one.clone());
    h.state_mut().settings.terminal_shell = path.join("does-not-exist").display().to_string();
    h.state_mut().quick_in_group(&ctx, &path, false, two);
    assert_eq!(h.state().session_starts.len(), 1);
    assert_eq!(h.state().session_starts[0].quick.as_ref(), Some(&one));
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    assert!(matches!(tabs.front(), Some(Tab::Starting(_))));
    tabs.close(tabs.front);
    settle(&mut h);
    assert!(pending.input().is_empty());
    assert_eq!(h.state().benches[&path].list.len(), 5);
    Ok(())
}

#[test]
fn a_saved_agent_prompt_opens_the_picker_and_never_becomes_shell_input() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let ctx = h.ctx.clone();
    let mut prompt = command("Explain", "Review this\nfile");
    prompt.agent = true;
    let invalid = command("Invalid", "echo a\recho b");
    h.state_mut().settings.quick_commands = vec![prompt.clone(), invalid.clone()];
    h.state_mut().quick_in_group(&ctx, &path, false, invalid);
    assert!(h.state().error.as_deref().unwrap().contains("single line"));
    h.state_mut().quick_in_group(&ctx, &path, true, prompt);
    assert_eq!(h.state().agent_launch_prompt(), Some("Review this\nfile"));
    assert!(h.state().session_starts.is_empty());
    assert_eq!(h.state().benches[&path].list.len(), 5);
    Ok(())
}

fn type_in(h: &mut Window, text: &str) {
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
}

#[test]
fn the_menu_s_search_runs_the_row_the_keys_are_on_and_never_the_press_that_opened_it()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    // One command needs no search.
    h.state_mut().settings.quick_commands = vec![command("Preview", "echo sample")];
    h.run_steps(3);
    let menu = |h: &mut Window| {
        h.get_all_by_label("More quick commands")
            .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap()
            .focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
    };
    menu(&mut h);
    h.get_by_label("Preview");
    assert!(h.query_by_label("Search quick commands").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    let mut project = command("Watch", "npm run dev");
    let here = h.state().project.as_ref().unwrap().path.clone();
    project.project = Some(here.display().to_string());
    h.state_mut().settings.quick_commands = vec![
        command("Preview", "echo sample"),
        command("Check", "npm test"),
        command("Tidy", "npm run lint"),
        project,
    ];
    h.run_steps(3);
    menu(&mut h);
    assert!(h.state().session_starts.is_empty());
    assert!(h.get_by_label("Search quick commands").is_focused());
    type_in(&mut h, "nothing of this");
    h.get_by_label("No commands match");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().session_starts.is_empty());
    // Escape gives the keyboard back, and the next visit starts over.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    let button = h
        .get_all_by_label("More quick commands")
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap();
    assert!(button.is_focused());
    assert!(h.query_by_label("Search quick commands").is_none());
    menu(&mut h);
    h.get_by_label("Preview");
    // Found in the text too, and the project's own stay ahead.
    type_in(&mut h, "NPM  run");
    let top = |label: &str| h.get_by_label(label).rect().top();
    assert!(top("Watch") < top("Tidy"));
    assert!(h.query_by_label("Preview").is_none() && h.query_by_label("Check").is_none());
    let shell = Shell::new(&h, &path)?;
    // Enter in one frame with the arrow or the letter before it: that row was never shown.
    let key = |key, pressed| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    for first in [key(egui::Key::ArrowUp, true), egui::Event::Text(" ".into())] {
        let both = [first, key(egui::Key::Enter, true)];
        h.input_mut().events.extend(both);
        h.run_steps(1);
        h.input_mut().events.push(key(egui::Key::Enter, false));
        h.run_steps(1);
        assert!(h.query_by_label("Search quick commands").is_some());
    }
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    settle(&mut h);
    assert_eq!(shell.input(), [b"npm run lint\r".to_vec()]);
    assert!(h.query_by_label("Search quick commands").is_none());
    Ok(())
}

#[test]
fn the_settings_search_edits_the_command_it_shows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    app.settings.quick_commands = vec![command("Preview", "echo"), command("Check", "npm test")];
    app.page = Page::Settings;
    app.settings_pane = crate::settings::Pane::QuickCommands;
    h.run_steps(3);
    assert_eq!(h.get_all_by_label("Edit").count(), 2);
    h.get_by_label("Search commands").focus();
    h.run_steps(2);
    type_in(&mut h, "test");
    h.get_by_label("Edit").click();
    h.run_steps(2);
    let (place, edited) = h.state().quick_edit.as_ref().unwrap();
    assert_eq!((*place, edited.name()), (Some(1), "Check"));
    h.state_mut().quick_edit = None;
    h.run_steps(2);
    h.get_by_label("Search commands").focus();
    h.run_steps(2);
    type_in(&mut h, "s");
    h.get_by_label("No commands match this search.");
    Ok(())
}

#[test]
fn the_search_says_the_command_that_enter_runs() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = split(root.path(), false, false)?;
    h.state_mut().settings.quick_commands = vec![
        command("Preview", "echo sample"),
        command("Check", "npm test"),
        command("Tidy", "npm run lint"),
    ];
    h.run_steps(3);
    h.get_all_by_label("More quick commands")
        .next()
        .unwrap()
        .focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    let said = |h: &mut Window| crate::controls::spoken::tests::heard(h, 7);
    assert_eq!(said(&mut h), ["Preview, 1 of 3"]);
    h.input_mut().events.push(egui::Event::Text("npm".into()));
    assert_eq!(said(&mut h), ["Check, 1 of 2"]);
    h.key_press(egui::Key::ArrowDown);
    assert_eq!(said(&mut h), ["Tidy, 2 of 2"]);
    h.input_mut().events.push(egui::Event::Text("x".into()));
    assert_eq!(said(&mut h), ["No commands match"]);
    Ok(())
}
