//! A pipe nobody writes to stands for a disk that does not answer: who opens it to read waits in
//! the kernel, as for a share that is gone. No terminal or agent is started.
mod forms;
mod open;
use super::*;
use crate::{Store, configure_style, navigation::ChatTarget, state};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::Uuid;
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, process::Command};

type Window = Harness<'static, Desktop>;
const SILENT: &str = "Worktree scan got no answer for beta. Retry scan";

pub(crate) struct Away {
    head: PathBuf,
    was: Vec<u8>,
}

impl Away {
    pub(crate) fn new(project: &Path) -> io::Result<Self> {
        let head = project.join(".git/HEAD");
        let was = fs::read(&head)?;
        fs::remove_file(&head)?;
        assert!(Command::new("mkfifo").arg(&head).status()?.success());
        Ok(Self { head, was })
    }

    /// For a reach probe, which reads exactly one byte. Wait for a real
    /// reader, keep it blocked through the assertions and keep the writer
    /// alive until the window has consumed the answer.
    pub(crate) fn answer_probe(self, blocked: impl FnOnce()) -> io::Result<fs::File> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut writer = loop {
            match fs::File::options()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&self.head)
            {
                Ok(writer) => break writer,
                Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "No probe opened the test pipe.",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => return Err(error),
            }
        };
        blocked();
        // New probes should see a regular HEAD even if the first one has
        // not yet returned from opening the pipe.
        let mut file = tempfile::NamedTempFile::new_in(self.head.parent().unwrap())?;
        file.write_all(&self.was)?;
        file.persist(&self.head)?;
        writer.write_all(b"x")?;
        Ok(writer)
    }

    /// The disk is back, for those that wait too.
    pub(crate) fn end(self) -> io::Result<()> {
        let pipe = self.head.with_extension("pipe");
        fs::rename(&self.head, &pipe)?;
        fs::write(&self.head, &self.was)?;
        let mut open = fs::File::options();
        // It fails when nobody waits.
        if let Ok(mut pipe) = (open.write(true))
            .custom_flags(libc::O_NONBLOCK)
            .open(&pipe)
        {
            pipe.write_all(&self.was)?;
        }
        // One of several that wait can sleep on when a pipe closes at once: seen on macOS.
        let until = Instant::now() + Duration::from_secs(60);
        while open.open(&pipe).is_ok() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        fs::remove_file(pipe)
    }
}

/// On a thread that waits as long as the one of a window. Less is too little for a busy computer to
/// answer in.
pub(crate) fn quickly<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let quick = scope.spawn(|| {
            reach::be_quick(super::LIMIT);
            work()
        });
        quick.join().unwrap()
    })
}

/// The repositories `names`, of which `last` was open last.
pub(crate) fn profile(root: &Path, names: &[&str], last: &str) -> io::Result<Store> {
    let store = Store::new(root.join("state"));
    for name in names {
        let path = root.join(name);
        let made = Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&path)
            .status()?;
        assert!(made.success());
        fs::write(path.join("notes"), "saved")?;
        store.add(&path)?;
    }
    let project = store.get(&root.join(last))?;
    let main = store.workspaces(&project, false)?.remove(0);
    store.select_workspace(&project, &main)?;
    Ok(store)
}

fn window(store: Store) -> io::Result<Window> {
    GLANCE.set(Duration::ZERO);
    let app = Desktop::new(store);
    let h = Harness::builder()
        .with_size(egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app?);
    configure_style(&h.ctx);
    Ok(h)
}

fn until(h: &mut Window, what: &str, done: impl Fn(&Window) -> bool) {
    let limit = Instant::now() + Duration::from_secs(90);
    while !done(h) {
        assert!(Instant::now() < limit, "{what}");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    h.run_steps(2);
}

fn open(h: &Window, name: &str) -> bool {
    (h.state().workspace.as_ref()).is_some_and(|path| path.ends_with(name))
}

fn listed(h: &Window, name: &str) -> bool {
    let mut listings = h.state().listings.iter();
    listings.any(|(path, row)| path.ends_with(name) && !row.workspaces.is_empty())
}

fn go(h: &mut Window, name: &str) {
    let app = h.state_mut();
    let project = app.projects.iter().find(|p| p.name == name).cloned();
    let project = project.unwrap();
    app.next = Some(Navigation::Open(project.clone(), project.path));
}

#[test]
fn a_window_opens_and_lists_the_other_projects_while_the_last_one_does_not_answer() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "beta")?;
    let beta = store.get(&root.path().join("beta"))?;
    let strip = state::SavedTabs {
        tabs: vec![state::SavedTab::Browser],
        ..Default::default()
    };
    let mut saved = state::Saved::default();
    saved
        .workspaces
        .insert(beta.path.to_str().unwrap().to_owned(), strip.clone());
    saved.store(store.profile_dir())?;
    let catalog = root.path().join("state/projects.json");
    let before = fs::read(&catalog)?;

    let away = Away::new(&beta.path)?;
    let mut h = window(store)?;
    assert!(h.state().workspace.is_none());
    h.run_steps(2);
    // Not even that it is slow is known yet, and all the same the other one is there.
    until(&mut h, "alpha is listed", |h| listed(h, "alpha"));
    assert!(!listed(&h, "beta") && h.state().workspace.is_none());
    h.get_by_label("Waiting for the disk of beta");
    until(&mut h, "the list says so", |h| {
        h.query_by_label(SILENT).is_some()
    });
    h.get_by_label("Its disk does not answer");
    // Its settings page does not ask the disk, and nothing took it for an empty project.
    let hooks = h.state().project_hooks(&beta).err().unwrap();
    assert!(hooks.contains("does not answer"), "{hooks}");
    assert_eq!(fs::read(&catalog)?, before);

    go(&mut h, "alpha");
    until(&mut h, "alpha opens", |h| open(h, "alpha"));
    assert!(h.query_by_label("Waiting for the disk of beta").is_none());
    let ctx = h.ctx.clone();
    let now = h.state_mut().snapshot(&ctx);
    assert!(now.workspace_tabs(&beta.path) == Some(&strip));

    away.end()?;
    until(&mut h, "beta comes back by itself", |h| {
        listed(h, "beta") && h.query_by_label(SILENT).is_none()
    });
    assert!(open(&h, "alpha"));
    go(&mut h, "beta");
    until(&mut h, "beta opens", |h| open(h, "beta"));
    Ok(())
}

#[test]
fn a_disk_that_wakes_up_gets_its_workspace_and_page_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "beta")?;
    let saved = state::Saved {
        page: Page::Tasks,
        ..Default::default()
    };
    saved.store(store.profile_dir())?;
    let away = Away::new(&root.path().join("beta"))?;
    let mut h = window(store.clone())?;
    h.run_steps(3);
    assert!(h.state().workspace.is_none() && h.state().page == Page::Workbench);
    // Quitting now does not forget it.
    let ctx = h.ctx.clone();
    assert!(h.state_mut().snapshot(&ctx).page == Page::Tasks);
    away.end()?;
    until(&mut h, "beta opens", |h| open(h, "beta"));
    assert!(h.state().page == Page::Tasks);
    drop(h);
    // One that is gone, unlike one that is silent, leaves the first project.
    fs::rename(root.path().join("beta"), root.path().join("moved"))?;
    let mut h = window(store)?;
    until(&mut h, "alpha opens", |h| open(h, "alpha"));
    Ok(())
}

#[test]
fn a_workspace_that_does_not_answer_is_waited_for_beside_the_open_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta", "gamma"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "all are listed", |h| {
        open(h, "alpha")
            && ["alpha", "beta", "gamma"]
                .iter()
                .all(|name| listed(h, name))
    });
    let away = Away::new(&root.path().join("beta"))?;
    let editor = h.state_mut().explorer.as_mut().unwrap();
    editor.preview("notes".into())?;
    editor.documents[0].text = "typed".into();
    go(&mut h, "beta");
    h.run_steps(4);
    // Nothing is asked about, or given up, for a place that may never open.
    h.get_by_label("Waiting for the disk of beta");
    assert!(h.query_by_label("Unsaved Changes").is_none());
    assert!(open(&h, "alpha") && h.state().has_edits());
    h.state_mut().explorer.as_mut().unwrap().documents[0].discard();

    // Another one opens meanwhile.
    go(&mut h, "gamma");
    until(&mut h, "gamma opens", |h| open(h, "gamma"));
    assert!(h.query_by_label("Waiting for the disk of beta").is_none());

    // What was listed stays, and is known to be out of reach.
    h.state_mut().listings_stale = true;
    until(&mut h, "the list says so", |h| {
        h.query_by_label(SILENT).is_some()
    });
    let folder = |name| root.path().canonicalize().unwrap().join(name);
    assert!(listed(&h, "beta") && listed(&h, "alpha"));
    assert!(h.state().out_of_reach(&folder("beta")) && !h.state().out_of_reach(&folder("alpha")));

    go(&mut h, "beta");
    h.run_steps(3);
    h.get_by_label("Stop waiting").click();
    h.run_steps(3);
    assert!(h.query_by_label("Waiting for the disk of beta").is_none() && open(&h, "gamma"));

    go(&mut h, "beta");
    h.run_steps(3);
    assert!(open(&h, "gamma"));
    away.end()?;
    until(&mut h, "beta opens", |h| open(h, "beta"));
    assert!(h.state().explorer.is_some());
    Ok(())
}

#[test]
fn the_window_goes_on_as_usual_while_it_waits() -> io::Result<()> {
    const WAITS: &str = "Waiting for the disk of beta";
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta", "gamma"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "all are listed", |h| {
        open(h, "alpha") && ["beta", "gamma"].iter().all(|name| listed(h, name))
    });
    let folder = |name| root.path().canonicalize().unwrap().join(name);
    // A step in the workspace that is open asks no disk.
    let step = |name| Navigation::ChatActivity(folder(name), ChatTarget::Conversation(Uuid::nil()));
    assert!(h.state().leads_to(&step("alpha")).is_none());
    assert!(h.state().leads_to(&step("beta")).is_some());

    let away = Away::new(&folder("beta"))?;
    go(&mut h, "beta");
    h.run_steps(4);
    h.get_by_label(WAITS);
    // Nothing takes it for a dialog, and what is done here neither waits nor ends it.
    assert!(!h.state().asking());
    h.state_mut().next = Some(Navigation::File("notes".into()));
    h.run_steps(3);
    let editor = |h: &Window| h.state().explorer.as_ref().unwrap().documents.len();
    assert!(editor(&h) == 1 && h.query_by_label(WAITS).is_some());
    // It is given up after a while, as `answers` says it, and can be asked for again.
    let ctx = h.ctx.clone();
    let beta = folder("beta");
    let why = move || Err(reach::no_answer(&beta));
    h.state_mut().reach.way.as_mut().unwrap().job = Some(Job::start(&ctx, why));
    until(&mut h, "it is given up", |h| h.state().error.is_some());
    let error = h.state_mut().error.take().unwrap();
    assert!(error.ends_with("Nothing was opened."), "{error}");
    assert!(open(&h, "alpha") && h.query_by_label(WAITS).is_none());
    go(&mut h, "beta");
    h.run_steps(4);
    // The disk is back, and nothing opens under a dialog.
    let gamma = h.state().projects[2].clone();
    h.state_mut().prompt = Some(crate::sidebar::Prompt::RemoveProject(gamma.clone()));
    away.end()?;
    until(&mut h, "it answers", |h| {
        let way = h.state().reach.way.as_ref().unwrap();
        way.job.as_ref().unwrap().settle(Duration::ZERO).is_some()
    });
    let job = Job::start(&ctx, || Ok(None));
    h.state_mut().reach.way.as_mut().unwrap().job = Some(job);
    h.run_steps(5);
    assert!(open(&h, "alpha") && h.state().prompt.is_some());
    h.state_mut().prompt = None;
    until(&mut h, "beta opens", |h| open(h, "beta"));

    // What opens another one without asking its disk ends the wait, too.
    let away = Away::new(&folder("alpha"))?;
    go(&mut h, "alpha");
    h.run_steps(4);
    h.get_by_label("Waiting for the disk of alpha");
    h.state_mut().select_project(Some(gamma), None);
    away.end()?;
    h.run_steps(5);
    assert!(open(&h, "gamma") && h.state().reach.way.is_none());
    Ok(())
}

#[test]
fn a_disk_is_asked_again_after_a_long_question_about_unsaved_edits() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "all are listed", |h| {
        open(h, "alpha") && listed(h, "beta")
    });
    let editor = h.state_mut().explorer.as_mut().unwrap();
    editor.preview("notes".into())?;
    editor.documents[0].text = "typed".into();
    go(&mut h, "beta");
    until(&mut h, "it asks", |h| {
        h.query_by_label("Unsaved Changes").is_some()
    });
    let away = Away::new(&root.path().join("beta"))?;
    h.state_mut().reach.way.as_mut().unwrap().began -= 2 * LIMIT;
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    // The user is not left in a workspace that shows nothing.
    assert!(open(&h, "alpha") && h.state().explorer.is_some());
    h.get_by_label("Waiting for the disk of beta");
    away.end()?;
    until(&mut h, "beta opens", |h| open(h, "beta"));
    Ok(())
}

#[test]
fn a_new_workspace_is_offered_the_known_setup_while_the_disk_is_slow() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let beta = store.get(&root.path().join("beta"))?;
    let write = |script: &str| {
        let text = format!("scripts:\n  setup: {script}\n");
        fs::write(beta.path.join("orca.yaml"), text)
    };
    write("make ready")?;
    let mut h = window(store)?;
    until(&mut h, "beta is listed", |h| listed(h, "beta"));
    let offered = |h: &mut Window| {
        let app = h.state_mut();
        app.open_worktree_form_with_shell(Some(beta.clone()), true);
        let Some(crate::Form::Worktree { setup, .. }) = app.form.take() else {
            panic!("the form did not open");
        };
        setup.map(|choice| choice.script)
    };
    let away = Away::new(&beta.path)?;
    write("make again")?;
    assert_eq!(offered(&mut h).as_deref(), Some("make ready"));
    away.end()?;
    // A disk that answers says what stands there now.
    GLANCE.set(Duration::from_secs(60));
    assert_eq!(offered(&mut h).as_deref(), Some("make again"));
    Ok(())
}

#[test]
fn a_project_that_was_removed_does_not_open_when_its_disk_answers() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "all are listed", |h| {
        open(h, "alpha") && listed(h, "beta")
    });
    let beta = h.state().projects.iter().find(|p| p.name == "beta");
    let beta = beta.cloned().unwrap();
    let away = Away::new(&beta.path)?;
    go(&mut h, "beta");
    h.run_steps(4);
    h.get_by_label("Waiting for the disk of beta");
    h.state_mut().prompt = Some(crate::sidebar::Prompt::RemoveProject(beta));
    h.run_steps(3);
    let button = h.get_by_label("Remove").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(button));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: button,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    until(&mut h, "it is removed", |h| h.state().projects.len() == 1);
    assert!(h.query_by_label("Waiting for the disk of beta").is_none());
    away.end()?;
    h.run_steps(5);
    assert!(open(&h, "alpha") && h.state().reach.way.is_none());
    Ok(())
}

#[test]
fn a_notification_of_a_silent_disk_does_not_hold_the_window_up() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "all are listed", |h| {
        open(h, "alpha") && listed(h, "beta")
    });
    let beta = root.path().canonicalize()?.join("beta");
    let away = Away::new(&beta)?;
    let target = (beta, crate::activity::ThreadKey::Terminal(Uuid::nil()));
    let began = Instant::now();
    assert!(h.state_mut().open_notified(target));
    assert!(began.elapsed() < LIMIT);
    h.run_steps(4);
    h.get_by_label("Waiting for the disk of beta");
    away.end()?;
    until(&mut h, "beta opens", |h| open(h, "beta"));
    Ok(())
}
