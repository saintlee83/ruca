//! The reports are written as the hook writes them. No agent runs: the session's program is
//! this test.
use super::*;
use crate::{Desktop, Store, Tab, activity, egui, split::Split, tabs::Tabs};
use ruca_sessions::resources::birth;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

struct Fixture {
    app: Desktop,
    workspace: PathBuf,
    report: PathBuf,
    _owner: fs::File,
}

impl Fixture {
    fn new(root: &Path) -> io::Result<Self> {
        let store = Store::new(root.join("profile"));
        let folder = root.join("project");
        fs::create_dir(&folder)?;
        let workspace = store.add(&folder)?.path;
        let app = Desktop::new(store)?;
        // A folder as the worker starts nothing.
        assert!(app.sessions.start(&workspace, &[], &workspace).is_err());
        let id = app.sessions.list()?[0].id;
        let folder = root.join("profile/sessions").join(id.to_string());
        let owner = fs::File::options()
            .write(true)
            .open(folder.join("owner.lock"))?;
        owner.lock()?;
        let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);
             UPDATE session SET state='running',error=NULL,stop=0;",
        )
        .unwrap();
        let pid = std::process::id();
        db.execute(
            "INSERT INTO resource_root VALUES(0,0,?,?)",
            rusqlite::params![pid, birth(pid)],
        )
        .unwrap();
        let mut made = Self {
            app,
            workspace,
            report: folder.join("agent-report"),
            _owner: owner,
        };
        let session = made.app.sessions.open(id)?;
        let tab = Tab::Terminal(Split::Leaf(Terminal::attach(session)?));
        let tabs = Tabs::new(vec![tab], 0);
        made.app.benches.insert(made.workspace.clone(), tabs);
        Ok(made)
    }

    fn says(&self, state: &str) {
        let line = format!("{state} {} claude\n", std::process::id());
        fs::write(&self.report, line).unwrap();
        let own = fs::Permissions::from_mode(0o600);
        fs::set_permissions(&self.report, own).unwrap();
    }

    fn pane(&mut self) -> &mut Terminal {
        let tabs = self.app.benches.get_mut(&self.workspace).unwrap();
        let split = tabs.terminals_mut().next().unwrap();
        split.leaves_mut().remove(0)
    }

    /// The second's look at every pane; tells whether a window behind others asked for one.
    fn look(&mut self) -> bool {
        self.app.polled_at = Instant::now() - Duration::from_secs(5);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| self.app.poll_sessions(ctx));
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::RequestUserAttention(_)))
    }

    fn status(&mut self) -> &'static str {
        activity::status(self.pane())
    }
}

#[test]
fn a_report_decides_what_the_pane_shows_and_notifies_once() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    assert_eq!(f.pane().running_agent(), None);
    f.says("working");
    assert!(!f.look());
    assert_eq!(f.status(), "Working");
    // Started by hand in a shell, it is an agent's pane for as long as it runs.
    assert_eq!(f.pane().running_agent(), Some("claude"));
    assert!(f.app.session_marks(&f.workspace.clone()).0);
    f.says("waiting");
    assert!(f.look(), "it needs the user");
    assert_eq!(f.status(), "Needs attention");
    assert!(f.app.session_marks(&f.workspace.clone()).1, "it is unread");
    assert!(!f.look(), "told once");
    // Typing answers it; what it prints next says whether it goes on.
    f.pane().send_input(b"1")?;
    assert!(!f.look());
    assert_ne!(f.status(), "Needs attention");
    // Too short a turn to be seen working.
    f.pane().unseen = false;
    f.says("done");
    assert!(f.look(), "it finished");
    assert_eq!(f.status(), "Done");
    // Its last words are not work.
    f.pane().session.output_at = Some(Instant::now());
    f.look();
    assert_eq!(f.status(), "Done");
    // The setting is off: the pane is judged by its output again.
    f.app.settings.agent_status_hooks = false;
    f.look();
    assert_eq!(f.status(), "Working");
    assert_eq!(f.pane().running_agent(), None);
    Ok(())
}

#[test]
fn agent_needs_input_can_be_silent_and_old_reports_are() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    f.app.settings.notify_needs_input = false;
    f.says("waiting");
    assert!(!f.look());
    assert_eq!(f.status(), "Needs attention");
    // A window opened later shows the state without a second notification.
    f.app.settings.notify_needs_input = true;
    let id = f.pane().id();
    *f.pane() = Terminal::attach(f.app.sessions.open(id)?)?;
    assert!(!f.look());
    assert_eq!(f.status(), "Needs attention");
    Ok(())
}

#[test]
fn an_answer_given_before_the_question_was_read_counts() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    // The window looks once a second. Denied within it, the agent says nothing more.
    f.says("waiting");
    std::thread::sleep(Duration::from_millis(30));
    f.pane().send_input(b"\x1b")?;
    f.look();
    assert_ne!(f.status(), "Needs attention");
    // Typed before the question came up, it is no answer.
    std::thread::sleep(Duration::from_millis(30));
    f.says("waiting");
    f.look();
    assert_eq!(f.status(), "Needs attention");
    Ok(())
}

#[test]
fn a_state_does_not_outlive_its_agent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let ago = |seconds| Instant::now() - Duration::from_secs(seconds);
    f.says("working");
    f.look();
    f.pane().reported.at = ago(200);
    f.pane().session.output_at = Some(ago(60));
    f.look();
    assert_eq!(f.status(), "Working", "it still draws");
    // The report of its end was lost.
    f.pane().session.output_at = None;
    f.pane().reported.at = ago(119);
    f.look();
    assert_eq!(f.status(), "Working");
    f.pane().reported.at = ago(121);
    f.look();
    assert_ne!(f.status(), "Working");
    // Escape: no hook tells of it, and the agent falls quiet.
    f.says("working");
    f.look();
    assert_eq!(f.status(), "Working");
    f.pane().reported.at = ago(9);
    f.pane().reported.typed = Some(ago(7));
    f.look();
    assert_ne!(f.status(), "Working");
    // The next prompt is being typed: what that prints is no work of the turn before.
    f.pane().session.output_at = Some(ago(3));
    f.look();
    assert_ne!(f.status(), "Working");
    // The terminal ended.
    f.says("waiting");
    f.look();
    assert_eq!(f.status(), "Needs attention");
    let folder = f.report.parent().unwrap().to_owned();
    let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
    db.execute("UPDATE session SET state='exited',code=0", [])
        .unwrap();
    f.look();
    assert!(!f.pane().needs_you());
    Ok(())
}
