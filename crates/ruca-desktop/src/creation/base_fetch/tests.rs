use super::*;
use crate::{
    Desktop, Form, Project,
    creation::tests::{fixture, git, preview},
    egui, toast,
};
use egui_kittest::kittest::Queryable;

struct Remote {
    _temp: tempfile::TempDir,
    app: Desktop,
    project: Project,
    remote: PathBuf,
}

impl Remote {
    /// A project whose `origin` has a commit that was not fetched yet.
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let app = fixture(temp.path())?;
        let project = app.project.clone().unwrap();
        let remote = temp.path().join("remote");
        let at = remote.to_str().unwrap();
        git(&project.path, &["clone", "-q", ".", at])?;
        git(&project.path, &["remote", "add", "origin", at])?;
        git(&project.path, &["fetch", "-q", "origin"])?;
        let made = Self {
            _temp: temp,
            app,
            project,
            remote,
        };
        made.publish()?;
        Ok(made)
    }

    fn publish(&self) -> io::Result<String> {
        git(
            &self.remote,
            &["commit", "-q", "--allow-empty", "-m", "New"],
        )?;
        git(&self.remote, &["rev-parse", "HEAD"])
    }

    fn tip(&self, name: &str) -> String {
        git(&self.project.path, &["rev-parse", name]).unwrap()
    }

    fn early(&self, source: &mut Source, base: &str, last: &mut Option<Arc<Fetch>>) {
        source.fetch_early(&self.app.store, &self.project.path, Some(base), false, last);
    }

    fn resolve(&self, source: &Source, ctx: &egui::Context) -> Option<String> {
        let store = &self.app.store;
        let base = Some("origin/main");
        source
            .resolve(store, &self.project, base, false, ctx, &Default::default())
            .unwrap()
    }
}

fn asking() -> Source {
    Source {
        refresh: true,
        ..Default::default()
    }
}

/// Until the thread that fetches has ended.
fn settle(fetch: &Arc<Fetch>, holders: usize) {
    let limit = Instant::now() + Duration::from_secs(90);
    while Arc::strong_count(fetch) > holders {
        assert!(Instant::now() < limit, "the fetch never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn create_takes_what_its_dialog_fetched_and_no_branch_of_the_user_moves() -> io::Result<()> {
    let r = Remote::new()?;
    let ctx = egui::Context::default();
    let (old, first) = (r.tip("main"), git(&r.remote, &["rev-parse", "HEAD"])?);
    let (mut source, mut last) = (asking(), None);
    r.early(&mut source, "origin/main", &mut last);
    settle(&source.fetches[0], 2);
    assert_eq!(r.tip("origin/main"), first);
    assert_eq!(r.tip("main"), old);

    // Not again, neither by the dialog in its next frames, nor by Create, nor by the next dialog.
    r.publish()?;
    r.early(&mut source, "origin/main", &mut last);
    assert_eq!(source.fetches.len(), 1);
    assert_eq!(r.resolve(&source, &ctx), Some(first.clone()));
    let mut next = asking();
    r.early(&mut next, "origin/main", &mut last);
    assert!(Arc::ptr_eq(&next.fetches[0], &source.fetches[0]));
    assert_eq!(r.tip("origin/main"), first);
    // What the user fetched meanwhile counts.
    git(&r.project.path, &["fetch", "-q", "origin"])?;
    assert_ne!(r.tip("origin/main"), first);
    assert_eq!(r.resolve(&source, &ctx), Some(r.tip("origin/main")));

    // A dialog left open for long fetches again at Create.
    let newest = r.publish()?;
    let long_ago = Instant::now().checked_sub(OWN);
    let aged = Fetch {
        project: r.project.path.clone(),
        base: Some("origin/main".into()),
        began: long_ago.expect("this computer runs for five minutes"),
        online: Arc::default(),
        done: OnceLock::from(Ok((
            "refs/remotes/origin/main".into(),
            first,
            "fetched",
            None,
        ))),
    };
    source.fetches = vec![Arc::new(aged)];
    assert_eq!(r.resolve(&source, &ctx), Some(newest));
    assert!(toast::said(&ctx).is_empty());
    Ok(())
}

#[test]
fn nothing_is_fetched_that_nobody_asked_for() -> io::Result<()> {
    let r = Remote::new()?;
    let (old, mut last) = (r.tip("origin/main"), None);
    let store = &r.app.store;
    let project = &r.project.path;
    // Both off, or nothing chosen to keep up with.
    let mut off = Source::default();
    r.early(&mut off, "origin/main", &mut last);
    off.fetch_early(store, project, None, true, &mut last);
    assert!(off.fetches.is_empty() && last.is_none());
    // A branch of the user's own, however it is written.
    let mut local = asking();
    for (known, base) in ["main", "refs/heads/main", "HEAD"].into_iter().enumerate() {
        r.early(&mut local, base, &mut last);
        settle(&local.fetches[known], 2);
        let done = local.fetches[known].done.get();
        assert!(matches!(done, Some(Ok((_, _, "local", None)))));
    }
    assert_eq!(r.tip("origin/main"), old);
    // A remote that Git leaves alone too, until it is asked for it. Create asks.
    git(project, &["config", "remote.origin.skipFetchAll", "true"])?;
    let mut skipped = asking();
    r.early(&mut skipped, "origin/main", &mut last);
    settle(&skipped.fetches[0], 2);
    assert!(skipped.fetches[0].done.get().is_none());
    assert_eq!(r.tip("origin/main"), old);
    let ctx = egui::Context::default();
    let new = git(&r.remote, &["rev-parse", "HEAD"])?;
    assert_eq!(r.resolve(&skipped, &ctx), Some(new));
    Ok(())
}

#[test]
fn create_tries_again_what_failed_before() -> io::Result<()> {
    let r = Remote::new()?;
    let ctx = egui::Context::default();
    let away = r.remote.with_file_name("away");
    std::fs::rename(&r.remote, &away)?;
    let (mut source, mut last) = (asking(), None);
    r.early(&mut source, "origin/main", &mut last);
    settle(&source.fetches[0], 2);
    std::fs::rename(&away, &r.remote)?;
    let new = git(&r.remote, &["rev-parse", "HEAD"])?;
    assert_eq!(r.resolve(&source, &ctx), Some(new));
    assert!(toast::said(&ctx).is_empty());
    Ok(())
}

#[test]
fn the_dialog_fetches_the_base_once_it_is_typed_or_right_away_the_project_s() -> io::Result<()> {
    let mut r = Remote::new()?;
    r.app.settings.refresh_local_base = true;
    r.app
        .open_worktree_form_with_shell(Some(r.project.clone()), false);
    let mut h = preview(r.app);
    h.run_steps(3);
    assert!(h.state().base_fetch.is_none(), "the project has no base");
    let field = h.get_by_label("Create From");
    field.focus();
    h.run_steps(2);
    h.get_by_label("Create From").type_text("origin/main");
    h.run_steps(3);
    assert!(h.state().base_fetch.is_none(), "it is still being typed");
    h.get_by_label("Workspace name").focus();
    h.run_steps(3);
    let fetch = h.state().base_fetch.clone().unwrap();
    assert_eq!(fetch.base.as_deref(), Some("origin/main"));

    h.state_mut().form = None;
    h.state_mut().base_fetch = None;
    let (store, path) = (h.state().store.clone(), r.project.path.clone());
    store.set_base(&path, Some("origin/main"))?;
    h.state_mut()
        .open_worktree_form_with_shell(Some(r.project), false);
    h.run_steps(3);
    let app = h.state();
    let fetch = app.base_fetch.as_ref().unwrap();
    assert_eq!(fetch.base.as_deref(), Some("origin/main"));
    let Some(Form::Worktree { source, .. }) = &app.form else {
        panic!("the dialog closed");
    };
    assert_eq!(source.fetches.len(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn who_shares_a_fetch_that_another_cancelled_fetches_again() -> io::Result<()> {
    let r = Remote::new()?;
    let new = git(&r.remote, &["rev-parse", "HEAD"])?;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let set = |address: &str| {
        let args = ["remote", "set-url", "origin", address];
        git(&r.project.path, &args).map(drop)
    };
    set(&format!("git://{}/app", server.local_addr()?))?;
    let (mut source, mut last) = (asking(), None);
    r.early(&mut source, "origin/main", &mut last);
    let _call = server.accept()?;
    set(r.remote.to_str().unwrap())?;
    let ctx = egui::Context::default();
    // As the other one does. It is the same whether this one waits by then.
    let fetch = source.fetches[0].clone();
    let (store, project) = (r.app.store.clone(), r.project.clone());
    let progress = crate::creation::Progress::default();
    let waits = std::thread::spawn(move || {
        source.resolve(
            &store,
            &project,
            Some("origin/main"),
            false,
            &ctx,
            &progress,
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    fetch.online.stop();
    assert_eq!(waits.join().unwrap()?, Some(new));
    Ok(())
}
