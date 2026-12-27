//! A pipe nobody writes to stands for a disk that does not answer: who opens it to read waits in
//! the kernel, as for a share that is gone. No terminal or agent is started.
use super::*;
use crate::{Store, configure_style, state};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, process::Command};

type Window = Harness<'static, Desktop>;
const SILENT: &str = "Worktree scan got no answer for beta. Retry scan";

struct Away {
    head: PathBuf,
    was: Vec<u8>,
}

impl Away {
    fn new(project: &Path) -> io::Result<Self> {
        let head = project.join(".git/HEAD");
        let was = fs::read(&head)?;
        fs::remove_file(&head)?;
        assert!(Command::new("mkfifo").arg(&head).status()?.success());
        Ok(Self { head, was })
    }

    /// The disk is back, for those that wait too.
    fn end(self) -> io::Result<()> {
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
        fs::remove_file(pipe)
    }
}

/// The repositories `names`, of which `last` was open last.
fn profile(root: &Path, names: &[&str], last: &str) -> io::Result<Store> {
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
    assert!(h.state().next.is_none() && open(&h, "gamma"));

    go(&mut h, "beta");
    h.run_steps(3);
    assert!(open(&h, "gamma"));
    away.end()?;
    until(&mut h, "beta opens", |h| open(h, "beta"));
    assert!(h.state().explorer.is_some());
    Ok(())
}
