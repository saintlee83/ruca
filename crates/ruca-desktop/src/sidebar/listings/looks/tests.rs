//! Agents are played by Git in temporary repositories. No agent, shell or request is started.
use super::*;
use crate::sidebar::force_delete::tests::{Window, git, window};
use crate::{split::Split, tabs::Tab, tabs::Tabs, terminal::Terminal};
use ruca_sessions::{Uuid, chat::Provider};
use std::fs;

fn repo(root: &Path, name: &str) -> io::Result<PathBuf> {
    let path = root.join(name);
    fs::create_dir(&path)?;
    git(&path, &["init", "-q", "-b", "main"])?;
    fs::write(path.join("notes"), "saved")?;
    git(&path, &["add", "."])?;
    git(&path, &["commit", "-qm", "one"])?;
    Ok(path)
}

/// A window's state on the project `open` beside `other`, each with a worktree `<name>-topic`,
/// once all was read.
struct Fixture {
    app: Desktop,
    ctx: egui::Context,
    root: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?;
        let store = ruca_workspace::Store::new(root.join("profile"));
        for name in ["open", "other"] {
            let project = store.add(&repo(&root, name)?)?;
            let topic = format!("{name}-topic");
            store.create_worktree(&project, &topic, Some(&root.join(&topic)))?;
        }
        let mut app = Desktop::new(store)?;
        app.saves.clear();
        app.follows_disk = true;
        let mut fixture = Self {
            app,
            ctx: Default::default(),
            root,
            _temp: temp,
        };
        fixture.until(|app| {
            let asked = |row: &Listing| row.pulls_job.is_none() && row.pulls_at.is_some();
            app.listings.len() == 2 && app.listings.values().all(asked)
        });
        assert_eq!(fixture.app.workspace, Some(fixture.root.join("open")));
        fixture.rest();
        Ok(fixture)
    }

    fn until(&mut self, done: impl Fn(&Desktop) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        self.app.load_listings(&self.ctx);
        while !done(&self.app) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            self.app.load_listings(&self.ctx);
        }
    }

    /// Until nothing is read or waits for a look.
    fn rest(&mut self) {
        self.until(|app| app.readings.idle() && app.readings.looks.noticed.is_empty());
    }

    /// Has a turn end in the folder `name`, and looks. Whether a look found something.
    fn turn_ends(&mut self, name: &str) -> bool {
        self.app.ended_in(&self.root.join(name).join("deep"));
        self.rest();
        let project = self.root.join(name.trim_end_matches("-topic"));
        self.app.readings.looks.ended[&project].changed > 0
    }

    /// The names of the folders and the branches that the cards of a project show.
    fn cards(&self, project: &str) -> Vec<(String, String)> {
        let mut projects = self.app.projects.iter();
        let project = projects.find(|p| p.path == self.root.join(project));
        let of = |w: &Workspace| {
            let name = w.path.file_name().unwrap().to_string_lossy().into_owned();
            (name, w.branch.clone().unwrap_or_default())
        };
        let mut cards: Vec<_> = (self.app.listed(project.unwrap()).0.iter())
            .map(of)
            .collect();
        cards.sort();
        cards
    }
}

fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn a_turn_that_changed_git_changes_the_cards_and_another_one_does_not_ask_git() -> io::Result<()> {
    let mut f = Fixture::new()?;
    for name in ["open", "other"] {
        let (topic, new) = (format!("{name}-topic"), format!("{name}-new"));
        assert!(!f.turn_ends(&topic));
        let folder = f.root.join(&topic);
        git(&folder, &["switch", "-qc", "feature"])?;
        git(&folder, &["commit", "-qm", "two", "--allow-empty"])?;
        git(&folder, &["worktree", "add", "-q", &format!("../{new}")])?;
        assert!(f.turn_ends(&topic));
        let cards = [(name, "main"), (&new, &new), (&topic, "feature")];
        assert_eq!(f.cards(name), pairs(&cards));
        assert!(!f.turn_ends(&topic));
        // What the command line notes of the new worktree comes after Git made it.
        let project = f.app.store.get(&f.root.join(name))?;
        let store = f.app.store.clone();
        let parent = Some(folder.as_path());
        store.set_parent(&project, &f.root.join(&new), parent)?;
        assert!(f.turn_ends(&topic));
        let noted = f.app.listed(&project).1.get(&f.root.join(&new));
        assert_eq!(noted.unwrap().parent.as_deref(), parent);
        git(&folder, &["worktree", "remove", &format!("../{new}")])?;
        assert!(f.turn_ends(&topic));
        assert_eq!(f.cards(name), pairs(&[(name, "main"), (&topic, "feature")]));
        assert_eq!(f.app.workspace, Some(f.root.join("open")));
        assert!(f.app.error.is_none() && f.app.next.is_none());
    }
    Ok(())
}

#[test]
fn many_changes_lead_to_few_looks_and_never_to_two_at_once() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let project = f.root.join("open");
    let looks = &mut f.app.readings.looks;
    let pause = |looks: &Looks| {
        let last = &looks.ended[&project];
        last.rested() - last.at
    };
    for times in [2, 4, 8, 12, 12, 12] {
        looks.ended(&project, Duration::ZERO, true);
        assert_eq!(pause(looks), PAUSE * times);
    }
    // One that takes long rests long.
    looks.ended(&project, PAUSE, true);
    assert_eq!(pause(looks), PAUSE * WORTH);
    looks.ended(&project, Duration::ZERO, false);
    assert_eq!(pause(looks), PAUSE);
    f.rest();

    // Whatever comes while one runs is one more look after it.
    let (end, told) = std::sync::mpsc::channel::<()>();
    let job = Job::start(&f.ctx, move || {
        let _ = told.recv();
        Ok(Listing {
            unchanged: true,
            ..Default::default()
        })
    });
    let known = Arc::new(f.app.known_of(&f.app.projects[0]));
    f.app
        .readings
        .start(project.clone(), job, Default::default());
    f.app.readings.running.get_mut(&project).unwrap().look = Some(known);
    git(&project, &["switch", "-qc", "feature"])?;
    let until = Instant::now() + (GATHER + PAUSE) * 3;
    while Instant::now() < until {
        f.app.notice_open_project();
        f.app.load_listings(&f.ctx);
        assert_eq!(f.app.readings.running.len(), 1);
        assert!(f.app.readings.waiting.is_empty());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(f.cards("open")[0].1, "main");
    drop(end);
    f.rest();
    assert_eq!(f.cards("open")[0].1, "feature");
    Ok(())
}

#[test]
fn a_hidden_a_removed_and_a_silent_project_are_left_alone() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let other = f.root.join("other");
    git(&other, &["switch", "-qc", "feature"])?;
    let wait = |f: &mut Fixture| {
        let until = Instant::now() + (GATHER + PAUSE) * 3;
        while Instant::now() < until {
            f.app.load_listings(&f.ctx);
            assert!(!f.app.readings.running.contains_key(&other));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(f.cards("other")[0].1, "main");
    };
    f.app.settings.hidden_projects = vec![other.to_string_lossy().into_owned()];
    f.app.notice_projects();
    wait(&mut f);
    // It is looked at as soon as it is shown again, unless its disk does not answer.
    f.app.settings.hidden_projects.clear();
    let silent = (Instant::now(), String::new());
    f.app.readings.away.insert(other.clone(), silent);
    wait(&mut f);
    f.app.readings.away.clear();
    f.app.notice_projects();
    f.rest();
    assert_eq!(f.cards("other")[0].1, "feature");
    f.app.projects.retain(|p| p.path != other);
    f.app.readings.looks.notice(&other);
    f.rest();
    Ok(())
}

#[test]
fn a_look_from_before_an_action_does_not_undo_it() -> io::Result<()> {
    let mut f = Fixture::new()?;
    for name in ["open", "other"] {
        let path = f.root.join(name);
        let project = f.app.store.get(&path)?;
        let known = Arc::new(f.app.known_of(&project));
        let mut old = read(&f.app.store, &project)?;
        old.workspaces.push(Workspace {
            path: f.root.join("deleted"),
            branch: None,
            head: None,
            is_main: false,
        });
        let job = Job::start(&f.ctx, move || Ok(old));
        f.app.readings.start(path.clone(), job, Default::default());
        f.app.readings.running.get_mut(&path).unwrap().look = Some(known);
        // The user gives the worktree another branch meanwhile.
        let topic = f.root.join(format!("{name}-topic"));
        git(&topic, &["branch", "-q", "-m", "renamed"])?;
        let app = &mut f.app;
        let rows = match name {
            "open" => &mut app.workspaces,
            _ => &mut app.listings.get_mut(&path).unwrap().workspaces,
        };
        let row = rows.iter_mut().find(|w| w.path == topic).unwrap();
        row.branch = Some("renamed".into());
        let shown = pairs(&[(name, "main"), (&format!("{name}-topic"), "renamed")]);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !f.app.readings.idle() || !f.app.readings.looks.noticed.is_empty() {
            assert!(Instant::now() < deadline);
            f.app.load_listings(&f.ctx);
            assert_eq!(f.cards(name), shown);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

#[test]
fn a_look_shows_nothing_that_ruca_is_still_making() -> io::Result<()> {
    use crate::creation::{Opening, Progress};
    let mut f = Fixture::new()?;
    for name in ["open", "other"] {
        let path = f.root.join(name);
        let project = f.app.store.get(&path)?;
        let known = Arc::new(f.app.known_of(&project));
        let shown = f.cards(name);
        let new = f.root.join(format!("{name}-new"));
        git(&path, &["worktree", "add", "-q", new.to_str().unwrap()])?;
        let found = read(&f.app.store, &project)?;
        let job = Job::start(&f.ctx, move || Ok(found));
        f.app.readings.start(path.clone(), job, Default::default());
        f.app.readings.running.get_mut(&path).unwrap().look = Some(known);
        let (opening, argv, title) = Opening::prepare(None, None, None, vec![]);
        let (held, wait) = std::sync::mpsc::channel::<()>();
        f.app.creation = Some(crate::Creation {
            gone: vec![],
            project,
            branch: format!("{name}-new"),
            progress: Progress::default(),
            opening,
            argv,
            title,
            result: Job::start(&f.ctx, move || {
                let _ = wait.recv();
                Err(io::Error::other("ended"))
            }),
        });
        f.until(|app| app.readings.idle());
        assert_eq!(f.cards(name), shown);
        // Once it is made, the next look has it.
        drop(held);
        f.app.creation = None;
        f.rest();
        assert_eq!(f.cards(name).len(), shown.len() + 1);
    }
    Ok(())
}

#[test]
fn reading_the_rows_again_never_redirects_terminal_input_to_main() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let project = f.root.join("open");
    let topic = f.root.join("open-topic");
    f.app.select_workspace(topic.clone());
    f.app.saves.clear();
    // No shell runs. The session still identifies the tab that would receive the next key.
    assert!(f.app.sessions.start(&topic, &[], &topic).is_err());
    let id = f.app.sessions.list()?.remove(0).id;
    let terminal = Terminal::attach(f.app.sessions.open(id)?)?;
    let tabs = Tabs::new(vec![Tab::Terminal(Split::Leaf(terminal))], 0);
    f.app.benches.insert(topic.clone(), tabs);
    git(
        &project,
        &["worktree", "remove", "--force", "../open-topic"],
    )?;
    for first in [true, false] {
        // As when an automation creates a worktree of its own.
        f.app.rows_stale = true;
        f.app.listings_stale = true;
        f.until(|app| !app.rows_stale && app.rows_job.is_none() && app.readings.idle());
        assert_eq!(f.app.workspace.as_ref(), Some(&topic));
        assert!(
            matches!(f.app.front_tab(), Some(Tab::Terminal(Split::Leaf(pane))) if pane.id() == id)
        );
        assert!(f.app.next.is_none());
        assert_eq!(
            f.cards("open"),
            pairs(&[("open", "main"), ("open-topic", "open-topic")])
        );
        assert_eq!(
            f.app
                .error
                .take()
                .is_some_and(|s| s.contains("open-topic was removed")),
            first
        );
    }
    f.app.select_workspace(project.clone());
    f.app.saves.clear();
    f.rest();
    assert_eq!(f.cards("open"), pairs(&[("open", "main")]));
    Ok(())
}

#[test]
fn archiving_from_elsewhere_does_not_select_another_terminal() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let topic = f.root.join("open-topic");
    f.app.select_workspace(topic.clone());
    f.app.saves.clear();
    f.app
        .store
        .set_archived(f.app.project.as_ref().unwrap(), &topic, true)?;
    f.app.rows_stale = true;
    f.until(|app| !app.rows_stale && app.rows_job.is_none());
    assert_eq!(f.app.workspace.as_ref(), Some(&topic));
    assert!(f.app.workspaces.iter().any(|w| w.path == topic));
    assert!(f.app.archived.iter().all(|w| w.path != topic));
    assert!(
        f.app
            .error
            .as_deref()
            .is_some_and(|s| s.contains("was archived"))
    );
    f.app.select_workspace(f.root.join("open"));
    f.app.saves.clear();
    f.rest();
    assert!(f.app.archived.iter().any(|w| w.path == topic));
    Ok(())
}

#[test]
fn the_open_workspace_stays_with_its_text_until_another_one_is_opened() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let topic = f.root.join("open-topic");
    f.app.select_workspace(topic.clone());
    f.app.saves.clear();
    let explorer = f.app.explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    explorer.documents[0].text = "typed".into();
    let project = f.root.join("open");
    git(
        &project,
        &["worktree", "remove", "--force", "../open-topic"],
    )?;
    git(&project, &["switch", "-qc", "feature"])?;
    assert!(f.turn_ends("open"));
    let shown = [("open", "feature"), ("open-topic", "open-topic")];
    assert_eq!(f.cards("open"), pairs(&shown));
    assert_eq!(f.app.workspace, Some(topic));
    assert!(f.app.has_edits() && f.app.next.is_none());
    // What is typed there is written nowhere, and stays.
    let explorer = f.app.explorer.as_mut().unwrap();
    assert!(explorer.save_all(true, None, None, |_, _| ()).is_err());
    assert!(f.app.has_edits() && !f.root.join("open-topic").exists());
    // It is said once.
    let said = f.app.error.take().unwrap();
    assert!(said.contains("open-topic was removed"), "{said}");
    // Looks that find nothing new do not ask Git because of it.
    assert!(!f.turn_ends("open"));
    git(&project, &["switch", "-q", "main"])?;
    assert!(f.turn_ends("open") && f.app.error.is_none());
    f.app.explorer.as_mut().unwrap().documents[0].discard();
    f.app.select_workspace(project.clone());
    f.app.saves.clear();
    f.app.load_listings(&f.ctx);
    f.rest();
    assert_eq!(f.cards("open"), pairs(&[("open", "main")]));
    assert_eq!(f.app.workspace, Some(project));
    Ok(())
}

#[test]
fn nothing_moves_under_a_press_a_menu_or_a_name_that_is_typed() -> io::Result<()> {
    let mut f = Fixture::new()?;
    git(&f.root.join("open"), &["switch", "-qc", "feature"])?;
    let topic = f.root.join("open-topic");
    let press = |pressed| egui::Event::PointerButton {
        pos: egui::pos2(9., 9.),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let frame = |app: &mut Desktop, events| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = f.ctx.run(input, |ctx| app.load_listings(ctx));
        std::thread::sleep(Duration::from_millis(5));
    };
    let app = &mut f.app;
    app.notice_open_project();
    let deadline = Instant::now() + Duration::from_secs(60);
    while app.readings.running.is_empty() {
        assert!(Instant::now() < deadline);
        frame(app, vec![]);
    }
    app.renaming = Some((topic, false, "New na".into()));
    let branch = |app: &Desktop| app.workspaces[0].branch.clone().unwrap();
    for _ in 0..100 {
        frame(app, vec![]);
    }
    assert_eq!(branch(app), "main");
    assert!(!app.readings.idle());
    // No other look begins meanwhile.
    app.readings.looks.notice(&f.root.join("other"));
    for _ in 0..100 {
        frame(app, vec![]);
    }
    assert_eq!(app.readings.running.len(), 1);
    frame(app, vec![press(true)]);
    app.renaming = None;
    for _ in 0..20 {
        frame(app, vec![]);
    }
    assert_eq!(branch(app), "main");
    frame(app, vec![press(false)]);
    assert_eq!(branch(app), "main");
    while branch(app) != "feature" {
        assert!(Instant::now() < deadline);
        frame(app, vec![]);
    }
    // The end of a press that moves the window never comes.
    git(&f.root.join("open"), &["switch", "-q", "main"])?;
    frame(app, vec![press(true)]);
    app.notice_open_project();
    for _ in 0..100 {
        frame(app, vec![]);
    }
    assert_eq!(branch(app), "feature");
    let later = egui::RawInput {
        time: Some(f.ctx.input(|i| i.time) + PRESS),
        ..Default::default()
    };
    let _ = f.ctx.run(later, |ctx| app.load_listings(ctx));
    while branch(app) != "main" {
        assert!(Instant::now() < deadline);
        frame(app, vec![]);
    }
    Ok(())
}

#[test]
fn github_is_asked_about_new_branches_and_pushes_after_a_pause() -> io::Result<()> {
    let mut f = Fixture::new()?;
    f.app.sidebar_open = true;
    let (path, folder) = (f.root.join("other"), f.root.join("other-topic"));
    git(&path, &["init", "-q", "--bare", "../remote"])?;
    git(&path, &["remote", "add", "origin", "../remote"])?;
    let asked = |f: &mut Fixture, ago: Duration| {
        let row = f.app.listings.get_mut(&path).unwrap();
        row.pulls_at = Instant::now().checked_sub(ago);
        assert!(row.pulls_at.is_some());
        (row.asked, row.news) = (row.branches(), None);
    };
    let news = |f: &Fixture| {
        let row = &f.app.listings[&path];
        (row.news, row.pulls_job.is_some())
    };
    asked(&mut f, Duration::ZERO);
    assert!(!f.turn_ends("other-topic"));
    assert_eq!(news(&f), (None, false));
    // A look leaves what the cards say of pull requests, also what Ruca put there itself.
    let row = f.app.listings.get_mut(&path).unwrap();
    Arc::make_mut(&mut row.pulls).unasked = 7;
    // Nobody else knows the commit yet, so there is time.
    git(&folder, &["commit", "-qm", "two", "--allow-empty"])?;
    assert!(f.turn_ends("other-topic"));
    assert_eq!(news(&f), (Some(PULLS_FRESH), false));
    assert_eq!(f.app.listings[&path].pulls.unasked, 7);
    git(&folder, &["push", "-q", "origin", "other-topic"])?;
    assert!(f.turn_ends("other-topic"));
    assert_eq!(news(&f), (Some(NEWS), false));
    asked(&mut f, Duration::ZERO);
    git(&folder, &["switch", "-qc", "feature"])?;
    assert!(f.turn_ends("other-topic"));
    assert_eq!(news(&f), (Some(NEWS), false));
    // Its time comes while the project is hidden, and then it is shown.
    let row = f.app.listings.get_mut(&path).unwrap();
    row.pulls_at = Some(Instant::now() - NEWS);
    f.app.settings.hidden_projects = vec![path.to_string_lossy().into_owned()];
    f.app.load_listings(&f.ctx);
    assert_eq!(news(&f), (Some(NEWS), false));
    f.app.settings.hidden_projects.clear();
    // Nor is it in view while it is folded.
    f.app.collapsed.insert(path.clone());
    f.app.load_listings(&f.ctx);
    assert_eq!(news(&f), (Some(NEWS), false));
    f.app.collapsed.clear();
    f.until(|app| app.listings[&path].news.is_none() && app.listings[&path].pulls_job.is_none());
    assert!(f.app.listings[&path].pulls_at.unwrap().elapsed() < NEWS);
    Ok(())
}

#[test]
fn the_end_of_a_command_and_of_a_turn_in_a_closed_chat_are_noticed() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let app = &mut f.app;
    app.settings.notifications = false;
    let poll = |app: &mut Desktop| {
        let past = Instant::now().checked_sub(Duration::from_secs(5));
        app.polled_at = past.unwrap();
        app.chat_watch.0 = past;
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| app.poll_sessions(ctx));
        let noticed = std::mem::take(&mut app.readings.looks.noticed);
        noticed.into_keys().collect::<Vec<_>>()
    };
    assert!(poll(app).is_empty());
    // A folder is no program, so nothing runs in this terminal.
    let topic = f.root.join("other-topic");
    assert!(app.sessions.start(&topic, &[], &topic).is_err());
    let id = app.sessions.list()?.remove(0).id;
    let mut pane = Terminal::attach(app.sessions.open(id)?)?;
    pane.poll();
    pane.working = true;
    let tabs = Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0);
    app.benches.insert(topic.clone(), tabs);
    assert_eq!(poll(app), [f.root.join("other")]);
    assert!(poll(app).is_empty());

    let chat = app.sessions.chats()?.create(&topic, Provider::Codex)?;
    let database = f.root.join("profile/sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(database).unwrap();
    let ended = app.chat_watch.1 + 1;
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created,finished)
         VALUES(?,?,'completed','Go',1,?)",
        rusqlite::params![chat.to_string(), Uuid::new_v4().to_string(), ended],
    )
    .unwrap();
    assert_eq!(poll(app), [f.root.join("other")]);
    assert!(poll(app).is_empty());
    Ok(())
}

#[test]
fn a_turn_that_was_stopped_is_noticed() -> io::Result<()> {
    let mut f = Fixture::new()?;
    let topic = f.root.join("other-topic");
    let chat = f.app.sessions.chats()?.create(&topic, Provider::Codex)?;
    let db = f.root.join("profile/sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(db).unwrap();
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','Go',?)",
        rusqlite::params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            crate::sidebar::now_ms()
        ],
    )
    .unwrap();
    let tabs = Tabs::new(vec![Tab::Conversation(chat, "Go".into())], 0);
    f.app.benches.insert(topic.clone(), tabs);
    let until = |app: &mut Desktop, working: bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while app.native_session_marks(&topic).0 != working {
            assert!(Instant::now() < deadline);
            app.poll_chat_activity(&f.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.readings.looks.noticed.keys().cloned().collect()
    };
    let noticed: Vec<PathBuf> = until(&mut f.app, true);
    assert!(noticed.is_empty());
    // It has no time at which it finished, as its worker ends with it.
    db.execute("UPDATE turns SET state='interrupted'", [])
        .unwrap();
    assert_eq!(until(&mut f.app, false), [f.root.join("other")]);
    Ok(())
}

#[test]
fn a_window_that_comes_back_looks_at_every_project_and_then_now_and_then() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, topic) = window(temp.path())?;
    crate::job::calm::settle(&mut h);
    h.state_mut().follows_disk = true;
    h.state_mut().select_workspace(topic.path.clone());
    crate::job::calm::settle(&mut h);
    // Nothing else tells of a change.
    h.state_mut().watch = None;
    let quiet = |app: &Desktop| app.readings.idle() && app.readings.looks.noticed.is_empty();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !quiet(h.state()) {
        assert!(Instant::now() < deadline);
        h.step();
    }
    let detached = |h: &Window| {
        let mut rows = h.state().workspaces.iter();
        rows.find(|w| w.is_main).unwrap().branch.is_none()
    };
    let until = |h: &mut Window, wanted: bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while detached(h) != wanted {
            assert!(Instant::now() < deadline);
            h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let main = h.state().project.clone().unwrap().path;
    h.input_mut().focused = false;
    h.run_steps(2);
    git(&main, &["switch", "-q", "--detach"])?;
    h.input_mut().focused = true;
    until(&mut h, true);
    git(&main, &["switch", "-q", "main"])?;
    h.state_mut().readings.looks.round = Instant::now().checked_sub(EVERY);
    until(&mut h, false);
    Ok(())
}
